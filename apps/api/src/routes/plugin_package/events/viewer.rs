//! Binding visibility and record decisions use the same database predicate.
use super::super::{
    extension::{GrantFacts, actor, effective_grants, readable_form_keys},
    stored_manifest_v3,
};
use super::{expired, member, refusal, statement};
use crate::{
    error::ApiError,
    forms::{
        permissions::{form_action_allowed_with_conn, form_record_scope_with_conn},
        read_policy::title_display_value,
        reader_context::ReaderContext,
    },
    plugins::package_v3::events::{EventKind, placeholders},
    response::ApiResponse,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use parking_lot::Mutex;
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{AccessMode, ConnectionTrait, DatabaseTransaction, IsolationLevel, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::LazyLock,
    time::{Duration, Instant},
};
use uuid::Uuid;

const VISIBLE:&str=" FROM sv_plugin_event_bindings v
 JOIN workspace_members m ON m.workspace_id=v.workspace_id AND m.user_id=$2
 JOIN users u ON u.id=m.user_id AND u.is_active AND u.entity_type='human' AND u.session_version=$3
 JOIN form_plugin_event_rules r ON (r.project_id,r.key,r.form_id,r.binding_generation)=(v.project_id,v.key,v.form_id,v.generation)
 AND r.subscription=v.sub->>'id' AND r.enabled AND (v.sub->'on') ? r.write
 AND (r.field IS NULL OR ((v.sub->'fields') ? r.field AND (v.read_spec->'fields') ? r.field))
 LEFT JOIN form_plugin_user_preferences pref ON pref.user_id=m.user_id AND pref.project_id=v.project_id AND pref.key=v.key
 AND pref.contribution_id=v.contribution->>'id' ";
const FILTER: &str = " v.workspace_id=$1 AND NOT coalesce(pref.hidden,false) ";

#[derive(Deserialize)]
pub(super) struct Tuple {
    pub project_id: Uuid,
    pub key: String,
    pub package_id: Uuid,
    pub generation: i64,
    pub rule: Uuid,
    pub record_id: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    items: Vec<Tuple>,
}
pub(super) type BindingId = (Uuid, String);
#[derive(Serialize)]
struct Background {
    project_id: Uuid,
    key: String,
    package_id: Uuid,
    generation: i64,
    name: String,
    version: String,
    package_sha256: String,
    web_sha256: String,
    contribution: Value,
    grants: Vec<String>,
    preference: Value,
    subscriptions: Vec<Value>,
    kinds: Vec<EventKind>,
}

pub(super) type Scopes = BTreeMap<BindingId, BTreeSet<Uuid>>;

/// Only the identities previously announced to this stream are needed for invalidation.
pub(super) async fn visible_scopes(state: &AppState, claims: &JwtClaims, ws: Uuid) -> Result<Scopes, ApiError> {
    let sql = format!("SELECT DISTINCT v.project_id,v.key,v.form_id,m.role {VISIBLE} WHERE {FILTER}");
    let rows = state
        .db
        .query_all(statement(
            &sql,
            vec![ws.into(), actor(claims)?.into(), claims.sv.into()],
        ))
        .await?;
    let mut scopes = Scopes::new();
    for row in rows {
        let form = row.try_get("", "form_id")?;
        if !form_action_allowed_with_conn(&state.db, form, &row.try_get::<String>("", "role")?, "form.view").await? {
            continue;
        }
        scopes
            .entry((row.try_get("", "project_id")?, row.try_get("", "key")?))
            .or_default()
            .insert(form);
    }
    Ok(scopes)
}

async fn visible(
    state: &AppState,
    claims: &JwtClaims,
    ws: Uuid,
    include_hidden: bool,
) -> Result<BTreeMap<BindingId, Background>, ApiError> {
    if expired(claims) {
        return Ok(BTreeMap::new());
    }
    let sql = format!(
        "SELECT DISTINCT v.project_id,v.key,v.package_id,v.generation,v.version,v.grants,v.manifest,v.package_sha256,
        v.contribution,v.sub,m.role,coalesce(pref.hidden,false) AS hidden {VISIBLE}
        WHERE v.workspace_id=$1 AND ($4 OR NOT coalesce(pref.hidden,false)) ORDER BY v.project_id,v.key,v.sub"
    );
    let rows = state
        .db
        .query_all(statement(
            &sql,
            vec![
                ws.into(),
                actor(claims)?.into(),
                claims.sv.into(),
                include_hidden.into(),
            ],
        ))
        .await?;
    let mut items = BTreeMap::<BindingId, Background>::new();
    for row in rows {
        let project_id = row.try_get::<Uuid>("", "project_id")?;
        let key = row.try_get::<String>("", "key")?;
        let manifest = stored_manifest_v3(&row.try_get("", "manifest")?)?;
        let sub = row.try_get::<Value>("", "sub")?;
        let id = sub.get("id").and_then(Value::as_str).ok_or_else(ApiError::internal)?;
        let contribution: Value = row.try_get("", "contribution")?;
        let grants = if let Some(existing) = items.get(&(project_id, key.clone())) {
            existing.grants.clone()
        } else {
            let role = row.try_get::<String>("", "role")?;
            let keys = manifest.reads.iter().map(|r| r.form_key.clone()).collect();
            let readable = readable_form_keys(state, project_id, &role, &keys).await?;
            let facts = GrantFacts {
                readable_forms: &readable,
                record_form: None,
                amount_readable: false,
                amount_writable: false,
            };
            let background = contribution
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| manifest.contribution(id))
                .ok_or_else(ApiError::internal)?;
            effective_grants(
                &row.try_get::<Vec<String>>("", "grants")?,
                &manifest,
                background,
                &facts,
            )
        };
        let read = sub.get("read").and_then(Value::as_str).ok_or_else(ApiError::internal)?;
        if !grants.contains(&format!("read:{read}")) {
            continue;
        }
        let item = items.entry((project_id, key.clone())).or_insert(Background {
            project_id,
            key,
            package_id: row.try_get("", "package_id")?,
            generation: row.try_get("", "generation")?,
            version: row.try_get("", "version")?,
            name: manifest.name,
            package_sha256: row.try_get("", "package_sha256")?,
            web_sha256: manifest.entry.sha256,
            contribution,
            grants,
            preference: json!({"hidden":row.try_get::<bool>("","hidden")?}),
            subscriptions: Vec::new(),
            kinds: Vec::new(),
        });
        item.subscriptions.push(json!({"id":id,"read":sub.get("read")}));
        item.kinds
            .extend(manifest.kinds.into_iter().filter(|k| k.subscription == id));
    }
    Ok(items)
}

/// Enrichment uses the live subscription and the same rule field boundary before the ordinary
/// plugin read applies its per-record scope and projects the requested fields.
pub(in crate::routes::plugin_package) async fn background_read(
    tx: &sea_orm::DatabaseTransaction,
    claims: &JwtClaims,
    ws: Uuid,
    project: Uuid,
    key: &str,
    read: &str,
) -> Result<bool, ApiError> {
    if expired(claims) {
        return Ok(false);
    }
    let sql = format!(
        "SELECT DISTINCT v.form_id,m.role,r.field {VISIBLE} WHERE {FILTER}
        AND v.project_id=$4 AND v.key=$5 AND v.read_spec->>'id'=$6 AND sv_pe_field_current(r,v.schema)"
    );
    let rows = tx
        .query_all(statement(
            &sql,
            vec![
                ws.into(),
                actor(claims)?.into(),
                claims.sv.into(),
                project.into(),
                key.into(),
                read.into(),
            ],
        ))
        .await?;
    for row in rows {
        let field = row.try_get::<Option<String>>("", "field")?;
        let role = row.try_get::<String>("", "role")?;
        let form = row.try_get::<Uuid>("", "form_id")?;
        let denied = crate::forms::permissions::denied_read_field_keys_with_conn(tx, form, &role).await?;
        if field.is_none_or(|key| !denied.contains(&key)) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(in crate::routes::plugin_package) async fn background_entry(
    state: &AppState,
    claims: &JwtClaims,
    project: Uuid,
    key: &str,
    id: &str,
) -> Result<(), ApiError> {
    let ws = state
        .db
        .query_one(statement(
            "SELECT workspace_id FROM projects WHERE id=$1",
            vec![project.into()],
        ))
        .await?
        .ok_or_else(super::super::contribution_unavailable)?
        .try_get("", "workspace_id")?;
    let items = visible(state, claims, ws, false).await?;
    if items
        .get(&(project, key.to_string()))
        .and_then(|v| v.contribution.get("id"))
        .and_then(Value::as_str)
        != Some(id)
    {
        return Err(super::super::contribution_unavailable());
    }
    Ok(())
}

#[derive(Deserialize, Default)]
pub struct DiscoveryOptions {
    #[serde(default)]
    include_hidden: bool,
}
pub async fn discovery(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path(ws): Path<Uuid>,
    Query(options): Query<DiscoveryOptions>,
) -> Result<Response, ApiError> {
    if !member(&state, ws, actor(&claims)?).await? {
        return Ok(refusal(StatusCode::FORBIDDEN, "not_a_member"));
    }
    let items: Vec<_> = visible(&state, &claims, ws, options.include_hidden)
        .await?
        .into_values()
        .collect();
    Ok(ApiResponse::success(json!({"workspace_id":ws,"items":items})).into_response())
}

pub(super) async fn snapshot(state: &AppState) -> Result<DatabaseTransaction, ApiError> {
    Ok(state
        .db
        .begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadOnly))
        .await?)
}

pub(super) async fn viewer_may_receive(
    tx: &DatabaseTransaction,
    claims: &JwtClaims,
    ws: Uuid,
    item: &Tuple,
) -> Result<Option<Value>, ApiError> {
    let sql=format!("SELECT m.role,v.form_id,r.field,r.kind,v.manifest,v.read_spec,v.schema,rec.created_by,rec.title,rec.values
        {VISIBLE} JOIN form_records rec ON rec.id=$8 AND rec.workspace_id=v.workspace_id AND rec.form_id=v.form_id AND rec.project_id=v.project_id AND rec.archived_at IS NULL
        WHERE {FILTER} AND v.project_id=$4 AND v.key=$5 AND v.package_id=$6 AND v.generation=$7 AND r.id=$9 AND sv_pe_field_current(r,v.schema)");
    let user = actor(claims)?;
    let Some(row) = tx
        .query_one(statement(
            &sql,
            vec![
                ws.into(),
                user.into(),
                claims.sv.into(),
                item.project_id.into(),
                item.key.clone().into(),
                item.package_id.into(),
                item.generation.into(),
                item.record_id.into(),
                item.rule.into(),
            ],
        ))
        .await?
    else {
        return Ok(None);
    };
    let role = row.try_get::<String>("", "role")?;
    let form = row.try_get::<Uuid>("", "form_id")?;
    if !form_action_allowed_with_conn(tx, form, &role, "form.view").await? {
        return Ok(None);
    }
    if form_record_scope_with_conn(tx, form, &role).await? == "owned"
        && row.try_get::<Option<Uuid>>("", "created_by")? != Some(user)
    {
        return Ok(None);
    }
    let Some(policy) = ReaderContext::new(&role).policy_by_id(tx, form).await? else {
        return Ok(None);
    };
    if row
        .try_get::<Option<String>>("", "field")?
        .is_some_and(|f| policy.excluded_fields().contains(&f))
    {
        return Ok(None);
    }
    let manifest = stored_manifest_v3(&row.try_get("", "manifest")?)?;
    let key = row.try_get::<String>("", "kind")?;
    let Some(kind) = manifest.kinds.iter().find(|k| k.key == key) else {
        return Ok(None);
    };
    let read = row.try_get::<Value>("", "read_spec")?;
    let schema = row.try_get::<Value>("", "schema")?;
    let values = row.try_get::<Value>("", "values")?;
    let title = policy.title(item.record_id, row.try_get("", "title")?, &values);
    let mut formatted = Map::new();
    for field in kind
        .templates
        .iter()
        .flat_map(|t| std::iter::once(&t.en).chain(&t.zh))
        .filter_map(|t| placeholders(t))
        .flatten()
    {
        if policy.excluded_fields().contains(field)
            || !read
                .get("fields")
                .and_then(Value::as_array)
                .is_some_and(|fs| fs.iter().any(|f| f.as_str() == Some(field)))
        {
            continue;
        }
        let definition = schema
            .get("fields")
            .and_then(Value::as_array)
            .and_then(|fs| fs.iter().find(|f| f.get("key").and_then(Value::as_str) == Some(field)));
        let Some(ty) = definition.and_then(|f| f.get("type")).and_then(Value::as_str) else {
            continue;
        };
        if !super::super::extension::READABLE_FIELD_TYPES.contains(&ty) {
            continue;
        }
        if let Some(v) = values.get(field) {
            let display = if ty == "amount" {
                let currency = definition
                    .and_then(|d| v.get("currency").or_else(|| d.pointer("/amount/currency")))
                    .and_then(Value::as_str)
                    .unwrap_or("CNY");
                let prefix = match currency {
                    "CNY" | "JPY" => "¥",
                    "USD" => "$",
                    "EUR" => "€",
                    other => other,
                };
                let decimal = v
                    .get("decimal")
                    .and_then(Value::as_str)
                    .or_else(|| v.as_str())
                    .unwrap_or_default();
                format!("{prefix}{decimal}")
            } else {
                title_display_value(v)
            };
            formatted.insert(field.to_owned(), Value::String(display));
        }
    }
    Ok(Some(json!({"allowed":true,"title":title,"values":formatted})))
}

/// Compare the versions behind allowed decisions at publication in one fresh statement.
/// A relation in a title can depend on another form's schema and role policy in its project.
async fn authority_versions<C: ConnectionTrait>(
    db: &C,
    ws: Uuid,
    user: Uuid,
    sv: i64,
    allowed: &[&Tuple],
) -> Result<Value, ApiError> {
    let records: Vec<_> = allowed.iter().map(|i| i.record_id).collect();
    let rules: Vec<_> = allowed.iter().map(|i| i.rule).collect();
    let sql = format!(
        "WITH live AS (
           SELECT DISTINCT v.project_id, v.form_id, r.id AS rule, rec.id AS record, v.package_id, v.generation,
             jsonb_path_exists(v.schema, '$.fields[*] ? (@.type == \"relation\")') AS has_relations,
             r.xmin::text AS rule_version, rec.xmin::text AS record_version, m.xmin::text AS member_version
           {VISIBLE}
           JOIN unnest($4::uuid[], $5::uuid[]) requested(record_id,rule_id) ON requested.rule_id=r.id
           JOIN form_records rec ON rec.id=requested.record_id AND rec.project_id=v.project_id
             AND rec.form_id=v.form_id AND rec.workspace_id=v.workspace_id AND rec.archived_at IS NULL
           WHERE {FILTER} AND sv_pe_field_current(r,v.schema)
         ), policies AS (
           SELECT f.id, f.xmin::text AS form_version, p.xmin::text AS policy_version
           FROM project_forms f JOIN workspace_members m ON m.workspace_id=f.workspace_id AND m.user_id=$2
           LEFT JOIN form_permissions p ON p.form_id=f.id AND p.subject_type='role' AND p.subject_id=lower(trim(m.role))
           WHERE f.id IN (SELECT form_id FROM live)
              OR f.project_id IN (SELECT project_id FROM live WHERE has_relations)
         )
         SELECT jsonb_build_array(
           (SELECT jsonb_agg(to_jsonb(live) ORDER BY rule,record) FROM live),
           (SELECT md5(string_agg(concat_ws('/',id,form_version,policy_version),',' ORDER BY id)) FROM policies)
         ) AS versions"
    );
    db.query_one(statement(
        &sql,
        vec![ws.into(), user.into(), sv.into(), records.into(), rules.into()],
    ))
    .await?
    .ok_or_else(ApiError::internal)?
    .try_get("", "versions")
    .map_err(Into::into)
}

type CheckWindows = HashMap<Uuid, VecDeque<Instant>>;
static CHECKS: LazyLock<Mutex<CheckWindows>> = LazyLock::new(Mutex::default);
fn admit(user: Uuid) -> bool {
    let mut users = CHECKS.lock();
    let window = Duration::from_secs(10);
    users.retain(|_, q| q.back().is_some_and(|t| t.elapsed() < window));
    let q = users.entry(user).or_default();
    while q.front().is_some_and(|t| t.elapsed() >= window) {
        q.pop_front();
    }
    if q.len() >= 30 {
        return false;
    }
    q.push_back(Instant::now());
    drop(users);
    true
}
pub async fn check(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path(ws): Path<Uuid>,
    Json(body): Json<Check>,
) -> Result<Response, ApiError> {
    let user = actor(&claims)?;
    super::super::enabled()?;
    super::super::require_extensions()?;
    if !admit(user) {
        return Ok(refusal(StatusCode::TOO_MANY_REQUESTS, "rate_limited"));
    }
    if body.items.len() > 16 {
        return Err(ApiError::invalid_update("at most 16 event tuples are allowed"));
    }
    let tx = snapshot(&state).await?;
    let mut items = Vec::with_capacity(body.items.len());
    let mut allowed = Vec::new();
    for item in &body.items {
        let decision = viewer_may_receive(&tx, &claims, ws, item).await?;
        if decision.is_some() {
            allowed.push(item);
        }
        items.push(decision.unwrap_or_else(|| json!({"allowed":false})));
    }
    let versions = if allowed.is_empty() {
        None
    } else {
        Some(authority_versions(&tx, ws, user, claims.sv, &allowed).await?)
    };
    tx.commit().await?;
    if let Some(versions) = versions
        && authority_versions(&state.db, ws, user, claims.sv, &allowed).await? != versions
    {
        items.fill(json!({"allowed":false}));
    }
    if expired(&claims)
        || crate::routes::auth::load_live_user_session(&state, &claims)
            .await
            .is_err()
    {
        return Ok(refusal(StatusCode::UNAUTHORIZED, "unauthenticated"));
    }
    Ok(ApiResponse::success(json!({"items":items})).into_response())
}
