//! Site page layouts (contract C3 sections 1.3 and 6.2, M10).
//!
//! Validation in site context, the `binding:<key>` form references the site app reads, route
//! matching, and the hooks the layout routes call (site-context validation and the published-site rule for bot writes).

use std::collections::{BTreeMap, BTreeSet};

use platform::app::AppState;
use sea_orm::ConnectionTrait;
use serde_json::{Map, Value, json};
use sv_layout::{Context, LayoutError, Options, Validated};
use uuid::Uuid;

use super::projection::{Audience, Projection, effective_read, site_fields};

use super::admin::page_spec;
use super::drafts::PageTarget;
use super::store::{self, PageRow};
use crate::error::ApiError;

/// The binding keys of a site.
pub(crate) async fn binding_keys(db: &impl ConnectionTrait, site_id: Uuid) -> Result<BTreeSet<String>, ApiError> {
    Ok(store::list_bindings(db, site_id)
        .await?
        .into_iter()
        .map(|binding| binding.binding_key)
        .collect())
}

/// Sort and filter fields one binding's projection exposes to one audience.
pub(crate) struct QueryAllow {
    filter: BTreeSet<String>,
    sort: BTreeSet<String>,
}

/// Validates a layout for a site with these bindings: only `submit` to a binding and route
/// `navigate`, every data source on a binding (`$bind.<key>` or `form:<key>`).
///
/// This pass does not know the binding projections. [`validate_site_layout_for`] also refuses a
/// query sort or filter on a field the page audience's projection does not expose.
///
/// # Errors
/// `layout_invalid` with every error and its path.
pub(crate) fn validate_site_layout(spec: &Value, bindings: BTreeSet<String>) -> Result<Validated, ApiError> {
    match structural(spec, bindings) {
        Ok(validated) => Ok(validated),
        Err(errors) => Err(invalid_layout(&errors)),
    }
}

/// [`validate_site_layout`] plus the projection check: each query sort must be in `allows.sort`
/// and each query filter in `allows.filter` for that binding. A binding of the site with no
/// entry exposes nothing.
///
/// # Errors
/// `layout_invalid` with every structural error and every projection error.
pub(crate) fn validate_site_layout_against(
    spec: &Value,
    bindings: BTreeSet<String>,
    allows: &BTreeMap<String, QueryAllow>,
) -> Result<Validated, ApiError> {
    let projection = query_field_issues(spec, &bindings, allows);
    match structural(spec, bindings) {
        Ok(validated) if projection.is_empty() => Ok(validated),
        Ok(_) => Err(invalid_layout(&projection)),
        Err(mut errors) => {
            errors.extend(projection);
            Err(invalid_layout(&errors))
        }
    }
}

/// Validates `spec` for `site_id` against the projection of `audience` (`visitor` or `operator`).
///
/// # Errors
/// `layout_invalid`, or the database error of reading the site's bindings.
pub(crate) async fn validate_site_layout_for(
    db: &impl ConnectionTrait,
    site_id: Uuid,
    audience: &str,
    spec: &Value,
) -> Result<Validated, ApiError> {
    let mut audiences = BTreeSet::new();
    audiences.insert(audience.to_string());
    validate_site_layout_for_audiences(db, site_id, &audiences, spec).await
}

/// Validates `spec` against every audience in `audiences` (a visitor page and an operator page
/// that share the layout must both be able to run its queries). An empty set checks the visitor
/// projection, which is what an anonymous visitor runs.
///
/// # Errors
/// `layout_invalid`, or the database error of reading the site's bindings.
pub(crate) async fn validate_site_layout_for_audiences(
    db: &impl ConnectionTrait,
    site_id: Uuid,
    audiences: &BTreeSet<String>,
    spec: &Value,
) -> Result<Validated, ApiError> {
    let bindings = binding_keys(db, site_id).await?;
    let names: Vec<&str> = if audiences.is_empty() {
        vec!["visitor"]
    } else {
        audiences.iter().map(String::as_str).collect()
    };
    let mut maps = Vec::with_capacity(names.len());
    for audience in names {
        maps.push(query_allows(db, site_id, audience).await?);
    }
    let allows = intersect_allows(&maps);
    validate_site_layout_against(spec, bindings, &allows)
}

/// Refuses a layout save when a page already shows the layout and its query sort or filter is
/// outside that page's projection. A layout no page shows is left to the page save.
///
/// # Errors
/// `layout_invalid` for the first site whose pages cannot run the query.
pub(crate) async fn refuse_shown_layout_queries(
    db: &impl ConnectionTrait,
    layout_id: Uuid,
    spec: &Value,
) -> Result<(), ApiError> {
    for site_id in store::sites_showing_layout(db, layout_id).await? {
        let mut audiences = BTreeSet::new();
        for page in store::list_pages(db, site_id).await? {
            if page.layout_id == layout_id {
                audiences.insert(page.audience);
            }
        }
        validate_site_layout_for_audiences(db, site_id, &audiences, spec).await?;
    }
    Ok(())
}

/// The sort and filter fields each exposed binding grants `audience`.
///
/// # Errors
/// The database error of reading the bindings, or a form schema that cannot be read.
pub(crate) async fn query_allows(
    db: &impl ConnectionTrait,
    site_id: Uuid,
    audience: &str,
) -> Result<BTreeMap<String, QueryAllow>, ApiError> {
    let audience = match audience {
        "operator" => Audience::Operator,
        _ => Audience::Visitor,
    };
    let mut out = BTreeMap::new();
    for binding in store::exposed_bindings_of_site(db, site_id).await? {
        let fields = site_fields(&binding.schema)?;
        let projection = Projection::stored(&binding.projection);
        let read = projection
            .read(audience)
            .map(|read| effective_read(read, &fields, &binding.title_template, &BTreeSet::new()));
        let (filter, sort) = match read {
            Some(read) => (read.filter, read.sort),
            None => (BTreeSet::new(), BTreeSet::new()),
        };
        out.insert(binding.binding_key, QueryAllow { filter, sort });
    }
    Ok(out)
}

/// Projection problems of a layout spec, in the layout validator's shape (`path`, `code`,
/// `message`). The path points at the sort or filter entry. A field is outside the projection
/// when that binding's allow-list does not contain it; a site binding with no allow-list
/// exposes nothing.
pub(crate) fn query_field_issues(
    spec: &Value,
    bindings: &BTreeSet<String>,
    allows: &BTreeMap<String, QueryAllow>,
) -> Vec<Value> {
    let mut issues = Vec::new();
    let Some(data) = spec.get("data").and_then(Value::as_object) else {
        return issues;
    };
    for (name, source) in data {
        if source.get("source").and_then(Value::as_str) != Some("query") {
            continue;
        }
        let Some(key) = source.get("form").and_then(Value::as_str).and_then(binding_of) else {
            continue;
        };
        if allows.get(key).is_none() && !bindings.contains(key) {
            continue;
        }
        let allow = allows.get(key);
        let source_path = join_pointer("/data", name);
        for (list, kind, allowed) in [
            ("sort", source.get("sort"), allow.map(|allow| &allow.sort)),
            ("filter", source.get("filter"), allow.map(|allow| &allow.filter)),
        ] {
            let Some(entries) = kind.and_then(Value::as_array) else {
                continue;
            };
            for (index, entry) in entries.iter().enumerate() {
                let Some(field) = entry.get("field").and_then(Value::as_str) else {
                    continue;
                };
                if allowed.is_some_and(|fields| fields.contains(field)) {
                    continue;
                }
                issues.push(json!({
                    "path": format!("{source_path}/{list}/{index}"),
                    "code": "field_not_filterable",
                    "message": "this field cannot be filtered or sorted here",
                }));
            }
        }
    }
    issues
}

fn intersect_allows(maps: &[BTreeMap<String, QueryAllow>]) -> BTreeMap<String, QueryAllow> {
    let Some(first) = maps.first() else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (key, allow) in first {
        let mut filter = allow.filter.clone();
        let mut sort = allow.sort.clone();
        for map in maps.iter().skip(1) {
            if let Some(next) = map.get(key) {
                filter.retain(|field| next.filter.contains(field));
                sort.retain(|field| next.sort.contains(field));
            } else {
                filter.clear();
                sort.clear();
            }
        }
        out.insert(key.clone(), QueryAllow { filter, sort });
    }
    out
}

fn structural(spec: &Value, bindings: BTreeSet<String>) -> Result<Validated, Vec<Value>> {
    let opts = Options {
        slot: None,
        context: Context::Site { bindings },
    };
    let checked = serde_json::to_vec(spec).map_or_else(
        |_| sv_layout::validate(spec, &opts),
        |bytes| sv_layout::validate_bytes(&bytes, &opts),
    );
    match checked {
        Ok(validated) => Ok(validated),
        Err(errors) => Err(errors.iter().map(layout_error_value).collect()),
    }
}

fn layout_error_value(error: &LayoutError) -> Value {
    serde_json::to_value(error).unwrap_or_else(|_| {
        json!({
            "path": error.path,
            "code": error.code.as_str(),
            "message": error.message,
        })
    })
}

fn invalid_layout(errors: &[Value]) -> ApiError {
    ApiError::Coded {
        status: 400,
        code: "layout_invalid",
        message: "the layout does not validate for this site".to_string(),
        details: Some(json!({ "errors": errors })),
    }
}

fn join_pointer(base: &str, seg: &str) -> String {
    format!("{base}/{}", seg.replace('~', "~0").replace('/', "~1"))
}

/// The binding key a data source's form reference names, if any.
pub(super) fn binding_of(form: &str) -> Option<&str> {
    form.strip_prefix("$bind.").or_else(|| form.strip_prefix("form:"))
}

/// The layout as the site app reads it: every data source's `form` is `binding:<key>`.
pub(crate) fn with_binding_refs(spec: &Value) -> Value {
    let mut spec = spec.clone();
    if let Some(data) = spec.get_mut("data").and_then(Value::as_object_mut) {
        for source in data.values_mut() {
            if let Some(form) = source.get_mut("form")
                && let Some(key) = form.as_str().and_then(binding_of).map(str::to_owned)
            {
                *form = Value::String(format!("binding:{key}"));
            }
        }
    }
    spec
}

/// The page whose route matches `path`, with the route parameters. A static route wins over a
/// route with parameters; the route pattern itself also matches.
pub(crate) fn match_route<'a>(pages: &'a [PageRow], path: &str) -> Option<(&'a PageRow, Map<String, Value>)> {
    let path = if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path
    };
    let wanted: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let mut best: Option<(&PageRow, Map<String, Value>)> = None;
    for page in pages {
        if page.route == path {
            return Some((page, Map::new()));
        }
        let pattern: Vec<&str> = page.route.split('/').filter(|part| !part.is_empty()).collect();
        if pattern.len() != wanted.len() {
            continue;
        }
        let mut params = Map::new();
        let matched = pattern.iter().zip(&wanted).all(|(part, segment)| {
            part.strip_prefix(':').map_or_else(
                || part == segment,
                |name| {
                    params.insert(name.to_string(), Value::String((*segment).to_string()));
                    true
                },
            )
        });
        if matched && best.as_ref().is_none_or(|(_, current)| params.len() < current.len()) {
            best = Some((page, params));
        }
    }
    best
}

/// The binding keys of site `site_id` for validating a layout in its context (the layout
/// validator's `site_id`), after the caller's read access to the site's project was checked.
pub async fn site_context_bindings(
    db: &impl ConnectionTrait,
    site_id: Uuid,
) -> Result<(Uuid, BTreeSet<String>), ApiError> {
    let site = store::load_site(db, site_id)
        .await?
        .ok_or_else(|| ApiError::not_found("site not found"))?;
    Ok((site.project_id, binding_keys(db, site_id).await?))
}

/// The published-site rule for a bot's layout edit (LEAD C3-6, contract C3 section 3).
///
/// When a page
/// of a published site shows the layout, the edit is not applied but stored as a `site_page` draft
/// (`op: update` of the first such page, with `layout_id` and the new `layout_spec`, which the
/// approval writes into the layout in place, and the base: the page as it is and
/// `expected_version`).
///
/// Returns the draft id when it was stored; a person, or a layout no published page shows, gets
/// `None` and the edit applies directly. `tx` is the caller's write transaction: the sites of the
/// pages found stay share-locked in it, so a concurrent publish cannot slip between this decision
/// and the direct write.
///
/// # Errors
/// `version_conflict` when `expected_version` is not the layout's version; the draft's errors.
pub async fn draft_bot_layout_update_on_published_site(
    state: &AppState,
    tx: &impl ConnectionTrait,
    author: Option<(&'static str, Uuid)>,
    layout_id: Uuid,
    spec: &Value,
    expected_version: i32,
) -> Result<Option<Uuid>, ApiError> {
    let Some(author) = author else {
        return Ok(None);
    };
    let Some(page) = store::published_pages_with_layout(tx, layout_id, true)
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let layout = store::load_layout(&state.db, layout_id)
        .await?
        .ok_or_else(|| ApiError::not_found("layout not found"))?;
    if layout.version != expected_version {
        return Err(ApiError::conflict_coded(
            "version_conflict",
            "the layout changed since it was read",
            Some(json!({ "current_version": layout.version })),
        ));
    }
    let site = store::load_site(&state.db, page.site_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    let target = PageTarget::update(site.id, &page, expected_version);
    let spec = page_spec(
        &page.route,
        &page.audience,
        page.nav.as_ref(),
        Some(page.position),
        Some(layout_id),
        Some(spec.clone()),
    );
    let draft_id = crate::drafts::handlers::create_site_page_draft(
        state,
        author,
        site.workspace_id,
        site.project_id,
        &target,
        spec,
    )
    .await?;
    Ok(Some(draft_id))
}

/// A bot may not archive a layout that a page of a published site shows: the contract has no
/// draft for it (a page without its layout), so the archive is refused and left to a person.
///
/// # Errors
/// `layout_on_published_site` for such a bot archive.
pub async fn refuse_bot_layout_archive_on_published_site(
    db: &impl ConnectionTrait,
    is_bot: bool,
    layout_id: Uuid,
) -> Result<(), ApiError> {
    if crate::extensions::automated(is_bot) && store::layout_on_published_site(db, layout_id).await? {
        return Err(ApiError::conflict_coded(
            "layout_on_published_site",
            "a page of a published site shows this layout; a person archives it",
            None,
        ));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn page(route: &str) -> PageRow {
        PageRow {
            id: Uuid::new_v4(),
            site_id: Uuid::nil(),
            route: route.to_string(),
            layout_id: Uuid::nil(),
            audience: "visitor".to_string(),
            nav: None,
            position: 0,
            installation_id: None,
            generation: None,
        }
    }

    #[test]
    fn routes_match_static_first_then_parameters() {
        let pages = vec![page("/requests/:id"), page("/requests/new"), page("/")];
        let (found, params) = match_route(&pages, "/requests/new").unwrap();
        assert_eq!(found.route, "/requests/new");
        assert!(params.is_empty());
        let (found, params) = match_route(&pages, "/requests/42/").unwrap();
        assert_eq!(found.route, "/requests/:id");
        assert_eq!(params["id"], "42");
        assert_eq!(match_route(&pages, "/").unwrap().0.route, "/");
        assert!(match_route(&pages, "/other").is_none());
    }

    #[test]
    fn form_references_become_binding_references() {
        let spec = json!({"data": {"a": {"source": "query", "form": "$bind.requests"},
                                   "b": {"source": "form", "form": "form:notes"},
                                   "c": {"source": "plugin"}}});
        let out = with_binding_refs(&spec);
        assert_eq!(out["data"]["a"]["form"], "binding:requests");
        assert_eq!(out["data"]["b"]["form"], "binding:notes");
        assert!(out["data"]["c"].get("form").is_none());
    }

    /// The page layout of the RT3 runbook: a visitor form and the visitor's own requests.
    #[test]
    fn the_runbook_layout_validates_for_its_site() {
        let spec = json!({
            "schema": "sv.layout.v1", "key": "desk.new", "title": {"en": "New request"},
            "data": {
                "form": {"source": "form", "form": "$bind.requests", "fields": ["title", "description", "contact_phone"]},
                "mine": {"source": "query", "form": "$bind.requests", "fields": ["title", "status", "created_at"],
                         "sort": [{"field": "created_at", "dir": "desc"}], "page_size": 20}
            },
            "actions": {"send": {"kind": "submit", "data": "form", "mode": "create"}},
            "root": {"type": "stack", "children": [
                {"type": "form", "props": {"data": "form", "submit": "send"}},
                {"type": "table", "props": {"rows": "$data.mine.items", "columns": [{"field": "title"}, {"field": "status"}]}}
            ]}
        });
        assert!(validate_site_layout(&spec, BTreeSet::from(["requests".to_string()])).is_ok());
        assert_eq!(with_binding_refs(&spec)["data"]["mine"]["form"], "binding:requests");
    }

    #[test]
    fn site_layouts_refuse_invoke_and_foreign_sources() {
        let spec = json!({
            "schema": "sv.layout.v1", "key": "site.home", "title": {"en": "Home"},
            "data": {"mine": {"source": "query", "form": "$bind.other", "fields": ["title"]}},
            "actions": {"close": {"kind": "invoke", "package": "a/b", "export": "x"}},
            "root": {"type": "stack", "children": []}
        });
        let ApiError::Coded {
            details: Some(details),
            code,
            ..
        } = validate_site_layout(&spec, BTreeSet::from(["requests".to_string()])).unwrap_err()
        else {
            panic!("a coded error");
        };
        assert_eq!(code, "layout_invalid");
        let text = details.to_string();
        assert!(
            text.contains("binding_missing") && text.contains("action_not_allowed_on_site"),
            "{text}"
        );
    }
}
