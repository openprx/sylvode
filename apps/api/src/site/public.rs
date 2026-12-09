//! Handlers of the public site API `/api/site/v1/{slug}` (contract C3 section 6.6).
//!
//! Every handler runs behind [`super::http::guard`], which has already resolved the site, checked
//! origin and CSRF, the body size and the address rate; the handler resolves the caller from the
//! site cookies, passes the catalogue's route check, and applies the binding projection.

use std::collections::{BTreeSet, HashMap};

use axum::{
    Extension,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use platform::app::AppState;
use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DatabaseTransaction, TransactionTrait};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::access::require_site_layout_viewable;
use super::http::{Bucket, ClientAddress, HOUR, SiteError, SiteJson, WINDOWS, empty_object, ok, set_cookie};
use super::layouts;
use super::projection::{Audience, ReadProjection, effective_read, field_items};
use super::records::{self, Binding, ListRequest, MAX_PER_PAGE};
use super::session::{self, Caller, operator_required};
use super::store::{self, SiteRow};
use crate::catalogue::SiteRole;
use crate::forms::native_create::{CreateActor, NativeRecordCreateRequest, create_record_as, finish_record_creation};
use crate::forms::rules::external::RuleCaller;
use crate::oauth::rate::{self, LoginBuckets, LoginKeys, RateError, RateKey};
use crate::response::PaginatedData;
use crate::routes::form::UpdateRecordRequest;

async fn caller(state: &AppState, site: SiteRow, headers: &HeaderMap, op: &str) -> Result<Caller, SiteError> {
    let caller = Caller::load(state, site, headers).await?;
    caller.admit(op)?;
    Ok(caller)
}

/// A visitor can discover the read projection once its row scope is available to them.
fn discovery_read<'a>(caller: &Caller, binding: &'a Binding) -> Result<Option<&'a ReadProjection>, SiteError> {
    let read = binding.projection.read(Audience::Visitor).filter(|read| {
        caller.operator.is_some()
            || read
                .visitor_terms(&binding.fields, &binding.form.schema, caller.visitor_id)
                .is_some()
    });
    if caller.operator.is_none() && read.is_none() && binding.projection.visitor.submit.is_none() {
        return Err(SiteError::not_found());
    }
    Ok(read)
}

/// `GET /manifest`
pub async fn manifest(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
) -> Result<Response, SiteError> {
    let (caller, tx) = Caller::read_snapshot(&state, site, &headers, "site.manifest.read").await?;
    let body = manifest_body(&tx, &caller).await?;
    tx.commit().await?;
    Ok(ok(StatusCode::OK, body))
}

async fn manifest_body(tx: &DatabaseTransaction, caller: &Caller) -> Result<Value, SiteError> {
    let operator = caller.operator.as_ref();
    let mut pages = Vec::new();
    for page in store::list_pages(tx, caller.site.id).await? {
        if page.audience == "operator" && operator.is_none() {
            continue;
        }
        let Some(layout) = store::load_page_layout(tx, &caller.site, &page).await? else {
            continue;
        };
        if require_site_layout_viewable(tx, caller, &layout).await.is_err() {
            continue;
        }
        pages.push(json!({
            "route": page.route,
            "audience": page.audience,
            "nav": page.nav,
            "layout_key": layout.layout_key,
        }));
    }
    let mut bindings = Vec::new();
    for row in store::list_bindings(tx, caller.site.id).await? {
        let Ok(binding) = Binding::from_row(tx, caller, row).await else {
            continue;
        };
        let Ok(read) = discovery_read(caller, &binding) else {
            continue;
        };
        let visitor_read = read
            .map(|read| effective_read(read, &binding.fields, &binding.form.title_template, &BTreeSet::new()))
            .unwrap_or_default();
        let operator_block = match operator {
            Some(operator) => {
                let access = records::read_access(tx, caller, &binding).await.ok().flatten();
                let read = access.map(|access| access.read).unwrap_or_default();
                let update = records::operator_excluded(tx, &binding, operator)
                    .await
                    .map_or_else(|_| Vec::new(), |excluded| records::update_fields(&binding, &excluded));
                json!({
                    "read_fields": read.fields,
                    "update_fields": update,
                    "filter_fields": read.filter,
                    "sort_fields": read.sort,
                })
            }
            None => Value::Null,
        };
        bindings.push(json!({
            "key": binding.row.binding_key,
            "title": binding.form.name,
            "visitor": {
                "scope": read.map(|r| &r.scope),
                "read_fields": visitor_read.fields,
                "can_submit": binding.projection.visitor.submit.is_some(),
                "submit_fields": records::submit_fields(&binding),
                "filter_fields": visitor_read.filter,
                "sort_fields": visitor_read.sort,
            },
            "operator": operator_block,
        }));
    }
    let site = &caller.site;
    let visitor_account = caller.visitor_session.as_ref().is_some_and(|(_, account)| *account);
    let visitor_email = if visitor_account && let Some(visitor_id) = caller.visitor_id {
        store::visitor_account_email(tx, site.id, visitor_id).await?
    } else {
        None
    };
    Ok(json!({
        "site": {
            "slug": site.slug,
            "title": site.title,
            "theme": site.settings.get("theme").cloned().unwrap_or(Value::Null),
        },
        "visitor_account": visitor_account,
        "visitor_email": visitor_email,
        "operator": operator.map(|operator| json!({
            "user_id": operator.user_id,
            "display_name": operator.display_name,
            "role": operator.role.as_str(),
        })),
        "pages": pages,
        "bindings": bindings,
    }))
}

#[derive(Debug, Deserialize)]
pub struct PageQuery {
    route: String,
}

const SITE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

fn canonical_query<S: std::hash::BuildHasher>(query: &HashMap<String, String, S>) -> String {
    let mut pairs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    pairs.sort_unstable();
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// `GET /pages?route=`: the page whose route matches the path (a static route before a
/// parameter route), its route parameters and its layout with `binding:<key>` sources.
pub async fn page(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Query(query): Query<PageQuery>,
) -> Result<Response, SiteError> {
    let caller = caller(&state, site, &headers, "site.pages.read").await?;
    let site_id = caller.site.id;
    let is_visitor = caller.operator.is_none();
    let page_cache_key = if is_visitor {
        let meta_ep = state.cache().epoch(&format!("site_meta:{site_id}")).await;
        let layout_ep = state.cache().epoch("site_layouts:global").await;
        let key = format!("site_page:{site_id}:m{meta_ep}:g{layout_ep}:{}", query.route);
        if let Some(cached) = state.cache().get_json::<Value>(&key).await {
            return Ok(ok(StatusCode::OK, cached));
        }
        Some(key)
    } else {
        None
    };
    let pages = store::list_pages(&state.db, site_id).await?;
    let (page, params) = layouts::match_route(&pages, &query.route).ok_or_else(SiteError::not_found)?;
    if page.audience == "operator" && caller.operator.is_none() {
        return Err(operator_required());
    }
    let layout = store::load_page_layout(&state.db, &caller.site, page)
        .await?
        .ok_or_else(SiteError::not_found)?;
    require_site_layout_viewable(&state.db, &caller, &layout)
        .await
        .map_err(|_| SiteError::not_found())?;
    let bindings = layouts::binding_keys(&state.db, site_id).await?;
    layouts::validate_site_layout(&layout.spec, bindings).map_err(SiteError::from)?;
    let body = json!({
        "route": page.route,
        "audience": page.audience,
        "params": params,
        "layout": layouts::with_binding_refs(&layout.spec),
    });
    if let Some(cache_key) = page_cache_key
        && page.audience == "visitor"
    {
        state.cache().set_json(&cache_key, &body, SITE_CACHE_TTL).await;
    }
    Ok(ok(StatusCode::OK, body))
}

/// `GET /bindings/{b}/fields`: the fields of the caller's audiences. Anonymous: the visitor's
/// read and submit fields only.
pub async fn fields(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_slug, key)): Path<(String, String)>,
) -> Result<Response, SiteError> {
    let site_id = site.id;
    let pre_caller = caller(&state, site.clone(), &headers, "site.fields.read").await?;
    let fields_cache_key = if pre_caller.operator.is_none() {
        let meta_ep = state.cache().epoch(&format!("site_meta:{site_id}")).await;
        let ck = format!("site_fields:{site_id}:m{meta_ep}:{key}");
        if let Some(cached) = state.cache().get_json::<Value>(&ck).await {
            return Ok(ok(StatusCode::OK, cached));
        }
        Some(ck)
    } else {
        None
    };
    let (caller, tx) = Caller::read_snapshot(&state, site, &headers, "site.fields.read").await?;
    let binding = Binding::load(&tx, &caller, &key).await?;
    let mut keys: Vec<String> = Vec::new();
    let mut add = |list: Vec<String>| {
        for key in list {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    };
    if let Some(read) = discovery_read(&caller, &binding)? {
        add(effective_read(read, &binding.fields, &binding.form.title_template, &BTreeSet::new()).fields);
    }
    add(records::submit_fields(&binding));
    if let Some(operator) = &caller.operator {
        if let Some(access) = records::read_access(&tx, &caller, &binding).await? {
            add(access.read.fields);
        }
        let excluded = records::operator_excluded(&tx, &binding, operator).await?;
        add(records::update_fields(&binding, &excluded));
    }
    let mut fields = field_items(&keys, &binding.fields);
    let mut targets = HashMap::new();
    for item in fields.iter_mut().filter_map(Value::as_object_mut) {
        let Some(relation) =
            crate::forms::relation_v2::fields(&binding.form.schema).find(|f| f.get("key") == item.get("key"))
        else {
            continue;
        };
        let Some(target) = relation.pointer("/relation/form_key").and_then(Value::as_str) else {
            continue;
        };
        let keys = match targets.entry(target) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let scope = crate::forms::relation_v2::relation_read_scope(
                    &tx,
                    &records::reader(&caller),
                    &binding.form,
                    target,
                )
                .await?;
                entry.insert(scope.map(|s| s.binding_keys).unwrap_or_default())
            }
        };
        item.insert("target_bindings".to_owned(), json!(keys));
        item.insert(
            "cardinality".to_owned(),
            json!(
                relation
                    .pointer("/relation/cardinality")
                    .and_then(Value::as_str)
                    .unwrap_or("one")
            ),
        );
    }
    tx.commit().await?;
    let body = json!({ "fields": fields });
    if let Some(ck) = fields_cache_key {
        state.cache().set_json(&ck, &body, SITE_CACHE_TTL).await;
    }
    Ok(ok(StatusCode::OK, body))
}

/// `GET /bindings/{b}/records?page=&per_page=&filter[<field>]=&sort=<field>|-<field>`
#[allow(clippy::implicit_hasher)]
pub async fn list_records(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_slug, key)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, SiteError> {
    let request = list_request(&query)?;
    let site_id = site.id;
    let pre_caller = caller(&state, site.clone(), &headers, "site.records.read/list").await?;
    let query_key = canonical_query(&query);
    let meta_ep = if pre_caller.operator.is_none() {
        let ep = state.cache().epoch(&format!("site_meta:{site_id}")).await;
        let pub_meta_key = format!("site_pub_meta:{site_id}:m{ep}:{key}");
        if let Some(form_id) = state.cache().get_json::<Uuid>(&pub_meta_key).await {
            let form_ep = state.cache().epoch(&format!("form:{form_id}")).await;
            let list_key = format!("site_pub_list:{site_id}:{key}:f{form_ep}:m{ep}:{query_key}");
            if let Some(cached) = state.cache().get_json::<Value>(&list_key).await {
                return Ok(ok(StatusCode::OK, cached));
            }
        }
        Some(ep)
    } else {
        None
    };

    let (caller, tx) = Caller::read_snapshot(&state, site, &headers, "site.records.read/list").await?;
    let binding = Binding::load(&tx, &caller, &key).await?;
    let Some(access) = records::read_access(&tx, &caller, &binding).await? else {
        return Err(SiteError::not_found());
    };
    let is_public_visitor = caller.operator.is_none() && access.is_public();
    let form_id = binding.form.id;
    let (items, total) = records::list(&tx, &caller, &binding, &access, &request).await?;
    let per_page = i64::try_from(request.per_page).unwrap_or(i64::MAX);
    let page = i64::try_from(request.page).unwrap_or(1);
    tx.commit().await?;
    let payload = PaginatedData {
        items,
        total,
        page,
        per_page,
        total_pages: if total == 0 {
            0
        } else {
            (total + per_page - 1) / per_page
        },
    };
    if is_public_visitor
        && let Some(ep) = meta_ep
        && let Ok(val) = serde_json::to_value(&payload)
    {
        let pub_meta_key = format!("site_pub_meta:{site_id}:m{ep}:{key}");
        let form_ep = state.cache().epoch(&format!("form:{form_id}")).await;
        let list_key = format!("site_pub_list:{site_id}:{key}:f{form_ep}:m{ep}:{query_key}");
        state.cache().set_json(&pub_meta_key, &form_id, SITE_CACHE_TTL).await;
        state.cache().set_json(&list_key, &val, SITE_CACHE_TTL).await;
    }
    Ok(ok(StatusCode::OK, payload))
}

fn bad_query(message: &str) -> SiteError {
    SiteError::new(StatusCode::BAD_REQUEST, "query_invalid", message.to_string())
}

fn list_request<S: std::hash::BuildHasher>(query: &HashMap<String, String, S>) -> Result<ListRequest, SiteError> {
    let number = |name: &str, default: u64| -> Result<u64, SiteError> {
        query.get(name).map_or(Ok(default), |value| {
            value
                .parse::<u64>()
                .map_err(|_| bad_query("page and per_page are positive integers"))
        })
    };
    let page = number("page", 1)?.max(1);
    let per_page = number("per_page", 20)?.clamp(1, MAX_PER_PAGE);
    let mut filters = Vec::new();
    let mut ranges = Vec::new();
    for (name, value) in query {
        if let Some(field) = name.strip_prefix("filter[").and_then(|rest| rest.strip_suffix(']')) {
            filters.push((field.to_string(), value.clone()));
        } else if let Some((key, lower)) = ["min", "max"].into_iter().find_map(|bound| {
            name.strip_prefix(&format!("{bound}["))
                .and_then(|s| s.strip_suffix(']'))
                .map(|key| (key, bound == "min"))
        }) {
            ranges.push((key.to_owned(), lower, value.clone()));
        } else if !matches!(name.as_str(), "page" | "per_page" | "sort" | "mine") {
            return Err(bad_query("unknown query parameter"));
        }
    }
    filters.sort();
    let sort = query.get("sort").filter(|value| !value.is_empty()).map(|value| {
        value
            .strip_prefix('-')
            .map_or_else(|| (value.clone(), false), |field| (field.to_string(), true))
    });
    Ok(ListRequest {
        page,
        per_page,
        filters,
        mine: query.get("mine").is_some_and(|s| s == "true"),
        ranges,
        sort,
    })
}

/// `GET /bindings/{b}/records/{id}`
pub async fn get_record(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Query(page): Query<crate::forms::relation_v2::ReversePage>,
    Path((_slug, key, id)): Path<(String, String, Uuid)>,
) -> Result<Response, SiteError> {
    let (caller, tx) = Caller::read_snapshot(&state, site, &headers, "site.records.read").await?;
    let binding = Binding::load(&tx, &caller, &key).await?;
    let access = records::read_access(&tx, &caller, &binding)
        .await?
        .ok_or_else(SiteError::not_found)?;
    let record = records::get(&tx, &caller, &binding, &access, id, page.reverse_offset).await?;
    tx.commit().await?;
    Ok(ok(StatusCode::OK, record))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitRequest {
    values: Map<String, Value>,
}

/// `POST /bindings/{b}/records`: a visitor (or an operator) submits the visitor's submit fields.
pub async fn submit_record(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    Extension(address): Extension<ClientAddress>,
    headers: HeaderMap,
    Path((_slug, key)): Path<(String, String)>,
    SiteJson(body): SiteJson<SubmitRequest>,
) -> Result<Response, SiteError> {
    let caller = caller(&state, site, &headers, "site.records.submit").await?;
    let binding = Binding::load(&state.db, &caller, &key).await?;
    let Some(submit) = binding.projection.visitor.submit.clone() else {
        return Err(SiteError::new(
            StatusCode::FORBIDDEN,
            "submit_not_allowed",
            "this binding takes no submissions",
        ));
    };
    let allowed = records::submit_fields(&binding);
    records::ensure_writable(&body.values, &allowed)?;
    if caller.operator.is_none()
        && let Some(visitor) = caller.visitor_id
    {
        let recent = store::visitor_submissions_last_hour(&state.db, binding.form.id, caller.site.id, visitor).await?;
        if recent >= i64::from(submit.max_per_hour) {
            return Err(SiteError::rate_limited(HOUR.as_secs()));
        }
    }
    WINDOWS
        .hit(
            Bucket::Submit,
            format!("{}:{}:{}", caller.site.id, binding.row.binding_key, address.0),
            submit.max_per_hour,
        )
        .map_err(SiteError::rate_limited)?;

    let operator_role = caller
        .operator
        .as_ref()
        .map(|operator| operator.workspace_role.clone())
        .unwrap_or_default();
    // An operator submits under their own form policy too: `record.create` is required.
    if caller.operator.is_some()
        && !crate::forms::permissions::form_action_allowed(&state, binding.form.id, &operator_role, "record.create")
            .await?
    {
        return Err(SiteError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "you may not create these records",
        ));
    }
    // The form's plugin rules are loaded before the transaction opens.
    let rules = crate::extensions::rules::PreparedRules::prepare(
        &state,
        binding.form.workspace_id,
        binding.form.project_id,
        &binding.form.schema,
    )
    .await?;
    let values = Value::Object(body.values);
    let guard = records::BindingWrite {
        binding: &binding,
        caller: &caller,
        session_hash: session::operator_hash(&headers),
    };
    let actor_id = caller.operator.as_ref().map(|op| op.user_id).or(caller.visitor_id);
    if caller.operator.is_some() {
        crate::forms::permissions::ensure_field_write_policy_allows(&state, binding.form.id, &operator_role, &values)
            .await?;
    }
    let rule_caller = RuleCaller {
        actor_id: caller.operator.as_ref().map(|op| op.user_id),
        role: caller
            .operator
            .as_ref()
            .map_or_else(|| "site_visitor".to_owned(), |op| op.workspace_role.clone()),
        is_bot: false,
    };
    let staged = crate::forms::native_create::prepare_record_create(
        &state,
        &binding.form,
        actor_id,
        &rule_caller,
        if caller.operator.is_some() {
            &operator_role
        } else {
            "member"
        },
        crate::forms::rules::external::Writer::Site,
        &values,
        None,
        &[],
    )
    .await?;
    let audit_tx = crate::forms::deferred_audits::WriteTransaction::new(&state.db, state.db.begin().await?);
    let result = audit_tx
        .scope(Box::pin(async {
            let tx = audit_tx.connection()?;
            crate::forms::signature_objects::guard_writer(
                tx,
                binding.form.workspace_id,
                caller.operator.as_ref().map(|op| op.user_id),
            )
            .await?;
            let locked_operator = guard.lock(tx).await?;
            let claim_bindings = crate::locks::lock_claim_bindings(tx, caller.site.id, &binding.form.key).await?;
            crate::locks::lock_relation_forms(tx, &[binding.form.id]).await?;
            let locked = crate::routes::form::find_form_with_lock(tx, binding.form.id, " FOR SHARE").await?;
            if locked.archived_at.is_some() || locked.schema_version != binding.form.schema_version {
                return Err(SiteError::not_found());
            }
            let mut new_cookie = None;
            let (actor, mut source);
            if let Some(operator) = &caller.operator {
                source = json!({
                    "kind": "site",
                    "site_id": caller.site.id,
                    "binding": binding.row.binding_key,
                    "operator_id": operator.user_id,
                });
                actor = CreateActor {
                    caller: rule_caller,
                    binding: Some(&guard),
                    claim_bindings: &claim_bindings,
                    policy_role: Some(operator_role.as_str()),
                    hook_role: operator_role.as_str(),
                    created_by: Some(operator.user_id),
                    audit_kind: "site_operator",
                    audit_id: operator.user_id,
                };
            } else {
                let visitor_id = if let Some(visitor) = caller.visitor_id {
                    visitor
                } else {
                    let token = session::new_token();
                    let visitor = store::insert_visitor(tx, caller.site.id, &token.hash).await?;
                    new_cookie = Some(session::visitor_cookie(&token.value, &caller.site));
                    visitor
                };
                source = json!({
                    "kind": "site",
                    "site_id": caller.site.id,
                    "binding": binding.row.binding_key,
                    "visitor_actor": visitor_id,
                    "submission": true,
                });
                if crate::forms::relation_v2::owner::definition(&locked.schema).is_none() {
                    source
                        .as_object_mut()
                        .ok_or(crate::error::ApiError::Internal)?
                        .insert("site_visitor_id".to_owned(), json!(visitor_id));
                    tx.execute_unprepared("SET LOCAL sv.site_writer = 'on'").await?;
                }
                actor = CreateActor {
                    caller: rule_caller,
                    binding: Some(&guard),
                    claim_bindings: &claim_bindings,
                    policy_role: None,
                    // Legacy formula hooks check their patch against a role policy; a visitor gets the
                    // least privileged workspace role's.
                    hook_role: "member",
                    created_by: None,
                    audit_kind: "site_visitor",
                    audit_id: visitor_id,
                };
            }
            let visitor = (actor.audit_kind == "site_visitor").then_some(actor.audit_id);
            let creation = rules
                .scope(session::scope_writer(
                    locked_operator.as_ref(),
                    visitor.map(|id| (caller.site.id, id)),
                    Box::pin(create_record_as(
                        &state,
                        tx,
                        &binding.form,
                        actor,
                        NativeRecordCreateRequest {
                            inline_parent: None,
                            staged,
                            values,
                            title: None,
                            source,
                            idempotency_key: None,
                        },
                    )),
                ))
                .await
                .map_err(|error| records::redact_field_errors(error.into(), &allowed))?;
            let visible = guard
                .project_write_values(tx, creation.record_id, creation.values.clone(), visitor, None)
                .await?;
            Ok::<_, SiteError>((creation, visible, new_cookie))
        }))
        .await;
    let (creation, visible, new_cookie) = audit_tx.finish(result).await?;
    let record = finish_record_creation(&state, &binding.form, &creation).await?;
    state.cache().bump_epoch(&format!("form:{}", binding.form.id)).await;
    let mut response = ok(StatusCode::CREATED, json!({ "id": record.id, "values": visible }));
    if let Some(cookie) = new_cookie {
        set_cookie(&mut response, &cookie);
    }
    Ok(response)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    values: Map<String, Value>,
    expected_updated_at: Timestamp,
}

/// `PATCH /bindings/{b}/records/{id}`: an operator updates the operator's update fields.
pub async fn update_record(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_slug, key, id)): Path<(String, String, Uuid)>,
    SiteJson(body): SiteJson<UpdateRequest>,
) -> Result<Response, SiteError> {
    record_action(state, site, headers, key, id, Some(body), None).await
}

pub async fn transition_record(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_slug, binding, id, key)): Path<(String, String, Uuid, String)>,
) -> Result<Response, SiteError> {
    record_action(state, site, headers, binding, id, None, Some(&key)).await
}

async fn record_action(
    state: AppState,
    site: SiteRow,
    headers: HeaderMap,
    key: String,
    id: Uuid,
    body: Option<UpdateRequest>,
    transition: Option<&str>,
) -> Result<Response, SiteError> {
    let caller = caller(
        &state,
        site,
        &headers,
        if transition.is_some() {
            "site.records.update/transition"
        } else {
            "site.records.update"
        },
    )
    .await?;
    let binding = Binding::load(&state.db, &caller, &key).await?;
    let (actor_id, role, allowed, source) = if let Some(operator) = &caller.operator {
        let excluded = records::operator_excluded(&state.db, &binding, operator).await?;
        (
            operator.user_id,
            operator.workspace_role.as_str(),
            records::update_fields(&binding, &excluded),
            json!({"kind":"site","site_id":caller.site.id,"binding":binding.row.binding_key,"operator_id":operator.user_id}),
        )
    } else {
        let visitor = caller.visitor_id.ok_or_else(SiteError::not_found)?;
        (
            visitor,
            "member",
            records::submit_fields(&binding),
            json!({"kind":"site","site_id":caller.site.id,"binding":binding.row.binding_key,"visitor_actor":visitor}),
        )
    };
    let (values, expected) = match body {
        Some(body) => (Value::Object(body.values), Some(body.expected_updated_at)),
        None => (
            crate::forms::relation_v2::transitions::patch(
                &binding.form.schema,
                transition.ok_or(crate::error::ApiError::Internal)?,
            )?,
            None,
        ),
    };
    records::ensure_writable(values.as_object().ok_or(crate::error::ApiError::Internal)?, &allowed)?;
    let access = records::read_access(&state.db, &caller, &binding)
        .await?
        .ok_or_else(SiteError::not_found)?;
    let record = records::load_for_update(&state, &caller, &binding, &access, id).await?;
    if caller.operator.is_some()
        && !crate::forms::permissions::form_action_allowed(&state, binding.form.id, role, "record.update").await?
    {
        return Err(SiteError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "you may not update these records",
        ));
    }
    let updated = session::scope_writer(
        caller.operator.as_ref(),
        caller.visitor_id.map(|v| (caller.site.id, v)),
        Box::pin(crate::routes::form::update_record_for_site(
            &state,
            &binding.form,
            &records::BindingWrite {
                binding: &binding,
                caller: &caller,
                session_hash: session::operator_hash(&headers),
            },
            record,
            actor_id,
            role,
            UpdateRecordRequest {
                values: Some(values),
                title: None,
                source: Some(source),
                idempotency_key: None,
                expected_updated_at: expected,
                expected_schema_version: Some(binding.form.schema_version),
            },
            transition,
        )),
    )
    .await
    .map_err(|error| records::redact_field_errors(error.into(), &allowed))?;
    state.cache().bump_epoch(&format!("form:{}", binding.form.id)).await;
    Ok(ok(
        StatusCode::OK,
        json!({
            "id": updated.id,
            "values": updated.values,
            "updated_at": updated.updated_at,
        }),
    ))
}

/// Archive an owned record through a visitor's readable, writable binding.
pub async fn delete_record(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_slug, key, id)): Path<(String, String, Uuid)>,
) -> Result<Response, SiteError> {
    let caller = caller(&state, site, &headers, "site.records.delete").await?;
    let visitor = caller
        .visitor_id
        .filter(|_| caller.operator.is_none())
        .ok_or_else(SiteError::not_found)?;
    let binding = Binding::load(&state.db, &caller, &key).await?;
    if binding.projection.visitor.submit.is_none() {
        return Err(SiteError::not_found());
    }
    let access = records::read_access(&state.db, &caller, &binding)
        .await?
        .ok_or_else(SiteError::not_found)?;
    let record = records::load_for_update(&state, &caller, &binding, &access, id).await?;
    let guard = records::BindingWrite {
        binding: &binding,
        caller: &caller,
        session_hash: None,
    };
    session::scope_writer(
        None,
        Some((caller.site.id, visitor)),
        Box::pin(crate::routes::form::archive_record_for_visitor(&state, &guard, record)),
    )
    .await
    .map_err(|error| {
        use crate::error::{ApiError, ApiErrorKind};
        if matches!(error.kind(), ApiErrorKind::Forbidden | ApiErrorKind::NotFound)
            || matches!(error, ApiError::VersionConflict(_))
        {
            SiteError::not_found()
        } else {
            SiteError::from(error)
        }
    })?;
    state.cache().bump_epoch(&format!("form:{}", binding.form.id)).await;
    Ok(ok(StatusCode::OK, empty_object()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    pub(super) email: String,
    pub(super) password: String,
}

/// A refused login rate hit: `429` with `Retry-After`, or the store error.
pub(super) fn rate_refusal(error: RateError) -> SiteError {
    match error {
        RateError::Limited(limited) => SiteError::rate_limited(limited.retry_after_secs),
        RateError::Store(error) => error.into(),
    }
}

pub(super) fn login_failed() -> SiteError {
    SiteError::new(StatusCode::UNAUTHORIZED, "login_failed", "the sign-in failed")
}

/// `POST /auth/operator/login`: the console credential check, then membership of the site's
/// workspace and a site role. Every failure is `401 login_failed`.
pub async fn login(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    Extension(address): Extension<ClientAddress>,
    headers: HeaderMap,
    SiteJson(body): SiteJson<LoginRequest>,
) -> Result<Response, SiteError> {
    Caller::anonymous(site.clone()).admit("site.sessions.create")?;
    let plain_http = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|origin| origin.starts_with("http://"));
    if plain_http && !crate::config::runtime().site.cookie_insecure {
        return Err(SiteError::new(
            StatusCode::FORBIDDEN,
            "https_required",
            "operator sign-in needs HTTPS",
        ));
    }
    let email = body.email.trim().to_lowercase();
    // The console login model on separate site buckets: attempts per address and per (account,
    // address) pair, failures per account only, known pairs not stopped by the account cap; the
    // limits follow `[auth] rate_limit_scale`. The address is the request's rate-limit key
    // (IPv4 whole, IPv6 by /64).
    let keys = LoginKeys {
        ip: RateKey::from_text(&address.0),
        pair: RateKey::from_text(&format!("{email}\n{}", address.0)),
        account: RateKey::from_text(&email),
    };
    let known = rate::login_admit(&state.db, LoginBuckets::SITE, &keys)
        .await
        .map_err(rate_refusal)?;
    let row = match crate::routes::auth::check_login_credentials(&state, &email, body.password).await {
        Ok(row) => row,
        Err(crate::error::ApiError::Database(error)) => return Err(error.into()),
        Err(error) => {
            if matches!(error, crate::error::ApiError::Unauthorized(_)) {
                rate::login_failed(&state.db, LoginBuckets::SITE, &keys, known)
                    .await
                    .map_err(rate_refusal)?;
            }
            return Err(login_failed());
        }
    };
    let user_id = row
        .try_get::<String>("", "id")
        .ok()
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(login_failed)?;
    let session_version = row.try_get::<i64>("", "session_version").map_err(|_| login_failed())?;
    let display_name = row.try_get::<String>("", "name").unwrap_or_default();
    // A right password without site access counts as a failure too: otherwise the account cap
    // would tell a caller which guess was the console password (the site buckets are site-only).
    let member = store::workspace_role(&state.db, site.workspace_id, user_id)
        .await?
        .is_some();
    let role = if member {
        store::load_role(&state.db, site.id, user_id)
            .await?
            .and_then(|row| SiteRole::parse(&row.role))
    } else {
        None
    };
    let Some(role) = role else {
        rate::login_failed(&state.db, LoginBuckets::SITE, &keys, known)
            .await
            .map_err(rate_refusal)?;
        return Err(login_failed());
    };
    rate::login_succeeded(&state.db, LoginBuckets::SITE, &keys).await;
    let token = session::new_token();
    store::insert_session(
        &state.db,
        &token.hash,
        site.id,
        user_id,
        session_version,
        session::OPERATOR_ABSOLUTE_SECS,
    )
    .await?;
    let mut response = ok(
        StatusCode::OK,
        json!({ "operator": { "user_id": user_id, "display_name": display_name, "role": role.as_str() } }),
    );
    set_cookie(&mut response, &session::operator_cookie(&token.value, &site));
    Ok(response)
}

/// `POST /auth/logout`: ends the operator session of the cookie, if any.
pub async fn logout(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    SiteJson(_body): SiteJson<Value>,
) -> Result<Response, SiteError> {
    Caller::anonymous(site.clone()).admit("site.sessions.delete")?;
    if let Some(hash) = session::operator_hash(&headers) {
        store::delete_session(&state.db, &hash).await?;
    }
    let mut response = ok(StatusCode::OK, empty_object());
    if let Some(hash) = session::cookie_hash(&headers, session::ACCOUNT_COOKIE)
        && super::visitors::end_session(&state, site.id, hash).await?
    {
        set_cookie(&mut response, &session::cookie(session::ACCOUNT_COOKIE, "", &site, 0));
    }
    set_cookie(&mut response, &session::clear_operator_cookie(&site));
    Ok(response)
}

pub async fn payment_start(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_, binding, id, field)): Path<(String, String, Uuid, String)>,
) -> Result<Response, SiteError> {
    payment_action(
        state,
        site,
        headers,
        binding,
        id,
        field,
        crate::forms::payments::Command::Start,
    )
    .await
}
pub async fn payment_mock(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_, binding, id, field)): Path<(String, String, Uuid, String)>,
    SiteJson(body): SiteJson<crate::forms::payments::Callback>,
) -> Result<Response, SiteError> {
    payment_action(
        state,
        site,
        headers,
        binding,
        id,
        field,
        crate::forms::payments::Command::Settle(body.outcome),
    )
    .await
}
async fn payment_action(
    state: AppState,
    site: SiteRow,
    headers: HeaderMap,
    key: String,
    id: Uuid,
    field: String,
    cmd: crate::forms::payments::Command,
) -> Result<Response, SiteError> {
    use crate::forms::payments::{Command, run};
    let op = match cmd {
        Command::Start => "site.records.update/payment_start",
        Command::Settle(_) => "site.records.update/payment_mock",
    };
    let caller = caller(&state, site, &headers, op).await?;
    let binding = Binding::load(&state.db, &caller, &key).await?;
    let access = records::read_access(&state.db, &caller, &binding)
        .await?
        .ok_or_else(SiteError::not_found)?;
    if !access.read.allows(&field) {
        return Err(SiteError::not_found());
    }
    records::load_for_update(&state, &caller, &binding, &access, id).await?;
    let guard = records::BindingWrite {
        binding: &binding,
        caller: &caller,
        session_hash: session::operator_hash(&headers),
    };
    let value = session::scope_writer(
        caller.operator.as_ref(),
        caller.visitor_id.map(|v| (caller.site.id, v)),
        Box::pin(run(
            &state,
            &binding.form,
            id,
            &field,
            records::reader(&caller),
            Some(&guard),
            cmd,
        )),
    )
    .await
    .map_err(SiteError::payment)?;
    Ok(ok(StatusCode::OK, value))
}

#[cfg(test)]
#[path = "discovery_snapshot_tests.rs"]
mod discovery_snapshot_tests;
