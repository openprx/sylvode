use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    response::IntoResponse,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

use crate::{
    catalogue::{Refusal, RefusalCode},
    error::{ApiError, ApiErrorKind},
    events::{BusinessEventInput, insert_business_event},
    middleware::bot_auth::{BotAuthContext, require_workspace_access_from_auth},
    plugins::{
        limits,
        manifest::parse_manifest,
        package_v3::plugin_error,
        redact,
        runtime::{
            MAX_MODULE_BYTES, PluginFailureKind, PluginInvocationStatus, PluginModuleError, PluginRuntimeError,
            PluginRuntimeOutput, invoke_wasm_plugin, validate_wasm_module_blocking,
        },
    },
    response::{ApiResponse, PaginatedData},
};

#[derive(Debug, Deserialize)]
pub struct ListPluginsQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct InstallPluginRequest {
    pub manifest: Value,
    pub wasm_base64: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdatePluginRequest {
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct InvokePluginRequest {
    pub hook_kind: String,
    #[serde(default)]
    pub input: Value,
}

#[derive(Debug, Serialize, FromQueryResult, Clone)]
pub struct PluginResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub key: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub manifest: Value,
    pub wasm_sha256: Option<String>,
    pub status: String,
    pub installed_by: Option<Uuid>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct PluginRuntimeRow {
    id: Uuid,
    workspace_id: Uuid,
    project_id: Uuid,
    key: String,
    manifest: Value,
    wasm_bytes: Option<Vec<u8>>,
    status: String,
}

/// One invocation as the API answers it: the digests and sizes of what ran, never the values.
#[derive(Debug, Serialize, FromQueryResult)]
pub struct PluginInvocationResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Option<Uuid>,
    pub plugin_id: Option<Uuid>,
    pub plugin_key: String,
    pub hook_kind: String,
    pub status: String,
    pub input_digest: Option<String>,
    pub input_size: Option<i64>,
    pub output_digest: Option<String>,
    pub output_size: Option<i64>,
    /// A fixed code, never the guest's text.
    pub error_code: Option<String>,
    pub duration_ms: i64,
    pub fuel_consumed: Option<i64>,
    pub created_at: platform::timestamp::Timestamp,
}

/// The answer of an invocation: the live output goes to the caller, and the row that is kept is
/// described by its digests.
#[derive(Debug, Serialize)]
pub struct PluginInvokeResponse {
    #[serde(flatten)]
    pub invocation: PluginInvocationResponse,
    pub output: Value,
}

/// The columns of [`PluginInvocationResponse`]; the stored `input` and `output` hold
/// `{"digest","size"}` objects, and rows blanked by migration 0133 have neither.
const INVOCATION_COLUMNS: &str = r"id, workspace_id, project_id, plugin_id, plugin_key, hook_kind, status,
        input->>'digest' AS input_digest,
        CASE WHEN jsonb_typeof(input->'size') = 'number' THEN (input->>'size')::bigint END AS input_size,
        output->>'digest' AS output_digest,
        CASE WHEN jsonb_typeof(output->'size') = 'number' THEN (output->>'size')::bigint END AS output_size,
        error_message AS error_code, duration_ms, fuel_consumed, created_at";

#[derive(Debug, FromQueryResult)]
struct CountRow {
    count: i64,
}

#[derive(Debug, FromQueryResult)]
struct ProjectWorkspace {
    workspace_id: Uuid,
}

pub async fn list_project_plugins(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<ListPluginsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let workspace_id = ensure_project_access(&state, &claims, bot.as_ref().map(|b| &b.0), project_id).await?;
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * per_page;

    let total = count_query(
        &state,
        "SELECT COUNT(*)::bigint AS count FROM plugins WHERE workspace_id = $1 AND project_id = $2",
        vec![workspace_id.into(), project_id.into()],
    )
    .await?;
    let items = PluginResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"SELECT id, workspace_id, project_id, key, name, version, description, manifest,
                  wasm_sha256, status, installed_by, created_at, updated_at
             FROM plugins
            WHERE workspace_id = $1 AND project_id = $2
            ORDER BY key ASC, version DESC
            LIMIT $3 OFFSET $4",
        vec![workspace_id.into(), project_id.into(), per_page.into(), offset.into()],
    ))
    .all(&state.db)
    .await?;

    Ok(ApiResponse::success(PaginatedData {
        items,
        total,
        page,
        per_page,
        total_pages: total_pages(total, per_page),
    }))
}

pub async fn install_project_plugin(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
    Json(req): Json<InstallPluginRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let (workspace_id, actor_id) =
        ensure_project_admin(&state, &claims, bot.as_ref().map(|b| &b.0), project_id).await?;
    let manifest = parse_manifest(&req.manifest)?;
    let manifest_value = serde_json::to_value(&manifest).map_err(|_| ApiError::Internal)?;
    let (wasm_bytes, wasm_sha256) = decode_and_validate_wasm(req.wasm_base64.as_deref()).await?;
    let status = normalize_plugin_status(req.status.as_deref())?;

    let tx = state.db.begin().await?;
    // Activating a version disables the other active version of the key, in the same transaction.
    if status == "active" {
        disable_other_active_versions(&tx, project_id, &manifest.key, None, actor_id).await?;
    }
    let row = PluginResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"INSERT INTO plugins (
                workspace_id, project_id, key, name, version, description, manifest,
                wasm_bytes, wasm_sha256, status, installed_by
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            RETURNING id, workspace_id, project_id, key, name, version, description, manifest,
                      wasm_sha256, status, installed_by, created_at, updated_at",
        vec![
            workspace_id.into(),
            project_id.into(),
            manifest.key.clone().into(),
            manifest.name.clone().into(),
            manifest.version.clone().into(),
            manifest.description.clone().into(),
            manifest_value.into(),
            wasm_bytes.into(),
            wasm_sha256.into(),
            status.into(),
            Some(actor_id).into(),
        ],
    ))
    .one(&tx)
    .await
    .map_err(map_plugin_insert_error)?
    .ok_or(ApiError::Internal)?;
    insert_plugin_event(
        &tx,
        &row,
        "plugin.installed",
        Some(actor_id),
        json!({ "type": "user", "actor_id": actor_id }),
        json!({
            "plugin_id": row.id,
            "plugin_key": row.key,
            "version": row.version,
            "status": row.status,
            "wasm_sha256": row.wasm_sha256
        }),
    )
    .await?;
    tx.commit().await?;

    Ok(ApiResponse::success(row))
}

pub async fn get_plugin(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(plugin_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let row = get_plugin_response(&state, plugin_id).await?;
    require_workspace_access_from_auth(&state, &claims, bot.as_ref().map(|b| &b.0), row.workspace_id).await?;
    Ok(ApiResponse::success(row))
}

pub async fn update_plugin(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(plugin_id): Path<Uuid>,
    Json(req): Json<UpdatePluginRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let existing = get_plugin_response(&state, plugin_id).await?;
    let actor_id = require_legacy_admin(&state, &claims, bot.as_ref().map(|b| &b.0), existing.workspace_id).await?;
    let status = normalize_plugin_status(req.status.as_deref())?;

    if status == "active" {
        let stored = get_plugin_runtime_row(&state, plugin_id).await?;
        let stored_hash = stored
            .wasm_bytes
            .as_ref()
            .map(|wasm| format!("{:x}", Sha256::digest(wasm)));
        if stored.manifest != existing.manifest || stored_hash != existing.wasm_sha256 {
            return Err(ApiError::Conflict("plugin changed during activation".into()));
        }
        parse_manifest(&stored.manifest)?;
        if let Some(wasm) = stored.wasm_bytes {
            validate_plugin_wasm(wasm.into()).await?;
        }
    }
    let tx = state.db.begin().await?;
    if status == "active" {
        // Compilation finished before the transaction. Lock and recheck the stored identity
        // before disabling another version or changing this plugin's status.
        tx.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"SELECT role FROM workspace_members WHERE workspace_id=$1 AND user_id=$2
                  AND role IN ('owner','admin') FOR SHARE",
            vec![existing.workspace_id.into(), actor_id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Conflict("plugin management permission changed".into()))?;
        PluginResponse::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"SELECT id, workspace_id, project_id, key, name, version, description, manifest,
                      wasm_sha256, status, installed_by, created_at, updated_at
                 FROM plugins
                WHERE id=$1 AND manifest=$2 AND wasm_sha256 IS NOT DISTINCT FROM $3
                  AND updated_at=$4 FOR UPDATE",
            vec![
                plugin_id.into(),
                existing.manifest.clone().into(),
                existing.wasm_sha256.clone().into(),
                existing.updated_at.into(),
            ],
        ))
        .one(&tx)
        .await?
        .ok_or_else(|| ApiError::Conflict("plugin changed during activation".into()))?;
        disable_other_active_versions(&tx, existing.project_id, &existing.key, Some(plugin_id), actor_id).await?;
    }
    let row = PluginResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        // The admin who activates a plugin becomes its installer, so the trail names someone who
        // could have activated it (a plugin disabled by migration 0133 kept a member's id).
        r"UPDATE plugins
              SET status = $2, updated_at = now(),
                  installed_by = CASE WHEN $2 = 'active' THEN $3 ELSE installed_by END
            WHERE id = $1
            RETURNING id, workspace_id, project_id, key, name, version, description, manifest,
                      wasm_sha256, status, installed_by, created_at, updated_at",
        vec![plugin_id.into(), status.into(), actor_id.into()],
    ))
    .one(&tx)
    .await?
    .ok_or_else(|| ApiError::NotFound("plugin not found".to_string()))?;
    insert_plugin_event(
        &tx,
        &row,
        "plugin.updated",
        Some(actor_id),
        json!({ "type": "user", "actor_id": actor_id }),
        json!({
            "plugin_id": row.id,
            "plugin_key": row.key,
            "previous_status": existing.status,
            "status": row.status
        }),
    )
    .await?;
    tx.commit().await?;

    Ok(ApiResponse::success(row))
}

pub async fn invoke_plugin(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(plugin_id): Path<Uuid>,
    Json(req): Json<InvokePluginRequest>,
) -> Result<impl IntoResponse, ApiError> {
    // Schedule the run before this handler awaits anything. A client disconnect drops the
    // handler; awaiting the database lookup first meant that drop happened before `spawn`, so
    // no `plugin_invocations` row was ever written. Dropping the join handle detaches the task.
    // The guest is then bounded by its own deadline, and the row is written when that task ends.
    let plugin_id_for_log = plugin_id;
    let invocation = tokio::spawn(invoke_plugin_detached(state, claims, bot, plugin_id, req))
        .await
        .map_err(|err| {
            tracing::error!(plugin_id = %plugin_id_for_log, error = %err, "plugin invocation task failed");
            ApiError::Internal
        })??;
    Ok(ApiResponse::success(invocation))
}

async fn invoke_plugin_detached(
    state: AppState,
    claims: JwtClaims,
    bot: Option<Extension<BotAuthContext>>,
    plugin_id: Uuid,
    req: InvokePluginRequest,
) -> Result<PluginInvokeResponse, ApiError> {
    let mut row = get_plugin_runtime_row(&state, plugin_id).await?;
    let (actor_id, _, is_bot) =
        require_workspace_access_from_auth(&state, &claims, bot.as_ref().map(|b| &b.0), row.workspace_id).await?;
    if row.status != "active" {
        return Err(ApiError::BadRequest("plugin is not active".to_string()));
    }
    let manifest = parse_manifest(&row.manifest)?;
    let hook_kind = normalize_hook_kind(&req.hook_kind)?;
    if !manifest.capabilities.hooks.iter().any(|hook| hook.kind == hook_kind)
        && !manifest.capabilities.tools.iter().any(|tool| tool.name == hook_kind)
    {
        return Err(ApiError::BadRequest(
            "plugin manifest does not declare this hook/tool".to_string(),
        ));
    }
    let Some(wasm_bytes) = row.wasm_bytes.take() else {
        let tx = state.db.begin().await?;
        // Nothing ran, so nothing was spent: zero time, no fuel figure.
        let invocation = insert_invocation(
            &tx,
            &row,
            NewInvocation {
                hook_kind: &hook_kind,
                status: PluginInvocationStatus::Failed,
                input: req.input,
                output: json!({}),
                error_code: Some(redact::ERROR_NO_MODULE),
                duration_ms: 0,
                fuel_consumed: None,
            },
        )
        .await?;
        insert_plugin_invoked_event(
            &tx,
            &row,
            &invocation,
            if is_bot { None } else { Some(actor_id) },
            json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        )
        .await?;
        tx.commit().await?;
        return Ok(PluginInvokeResponse {
            invocation,
            output: json!({}),
        });
    };

    let input = json!({
        "hook_kind": hook_kind,
        "plugin_key": row.key,
        "payload": req.input,
    });
    let permit = limits::try_acquire(row.id)?;
    let result = invoke_wasm_plugin(wasm_bytes, input.clone(), limits::clamp(&manifest.capabilities.runtime)).await;
    drop(permit);
    let tx = state.db.begin().await?;
    let (invocation, live_output) = match result {
        Ok(output) => {
            let live_output = output.output.clone();
            (
                insert_success_invocation(&tx, &row, &hook_kind, input, output).await?,
                live_output,
            )
        }
        Err(err) => (
            insert_failed_invocation(&tx, &row, &hook_kind, input, err).await?,
            json!({}),
        ),
    };
    insert_plugin_invoked_event(
        &tx,
        &row,
        &invocation,
        Some(actor_id),
        json!({ "type": "user", "actor_id": actor_id }),
    )
    .await?;
    tx.commit().await?;
    Ok(PluginInvokeResponse {
        invocation,
        output: live_output,
    })
}

pub async fn list_plugin_invocations(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(plugin_id): Path<Uuid>,
    Query(query): Query<ListPluginsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let plugin = get_plugin_response(&state, plugin_id).await?;
    let (_, role, _) =
        require_workspace_access_from_auth(&state, &claims, bot.as_ref().map(|b| &b.0), plugin.workspace_id).await?;
    if !is_workspace_admin(&role) {
        return Err(legacy_admin_only());
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * per_page;
    let total = count_query(
        &state,
        "SELECT COUNT(*)::bigint AS count FROM plugin_invocations WHERE plugin_id = $1",
        vec![plugin_id.into()],
    )
    .await?;
    let items = PluginInvocationResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "SELECT {INVOCATION_COLUMNS}
             FROM plugin_invocations
            WHERE plugin_id = $1
            ORDER BY created_at DESC
            LIMIT $2 OFFSET $3"
        ),
        vec![plugin_id.into(), per_page.into(), offset.into()],
    ))
    .all(&state.db)
    .await?;

    Ok(ApiResponse::success(PaginatedData {
        items,
        total,
        page,
        per_page,
        total_pages: total_pages(total, per_page),
    }))
}

async fn ensure_project_access(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    project_id: Uuid,
) -> Result<Uuid, ApiError> {
    Ok(ensure_project_actor(state, claims, bot, project_id).await?.0)
}

fn legacy_admin_only() -> ApiError {
    Refusal::new(RefusalCode::LegacyPluginAdminOnly, None).into()
}

fn is_workspace_admin(role: &str) -> bool {
    matches!(role, "owner" | "admin")
}

/// The acting user of an install or an update: a workspace owner or admin user. Every bot and every
/// member is refused `legacy_plugin_admin_only`, whatever the bot's permission.
async fn require_legacy_admin(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
) -> Result<Uuid, ApiError> {
    let (actor_id, role, is_bot) = require_workspace_access_from_auth(state, claims, bot, workspace_id).await?;
    if is_bot || !is_workspace_admin(&role) {
        return Err(legacy_admin_only());
    }
    Ok(actor_id)
}

async fn ensure_project_admin(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    project_id: Uuid,
) -> Result<(Uuid, Uuid), ApiError> {
    let row = ProjectWorkspace::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT workspace_id FROM projects WHERE id = $1",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("project not found".to_string()))?;
    let actor_id = require_legacy_admin(state, claims, bot, row.workspace_id).await?;
    Ok((row.workspace_id, actor_id))
}

async fn ensure_project_actor(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    project_id: Uuid,
) -> Result<(Uuid, Uuid, bool), ApiError> {
    let row = ProjectWorkspace::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT workspace_id FROM projects WHERE id = $1",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("project not found".to_string()))?;
    let (actor_id, _, is_bot) = require_workspace_access_from_auth(state, claims, bot, row.workspace_id).await?;
    Ok((row.workspace_id, actor_id, is_bot))
}

async fn get_plugin_response(state: &AppState, plugin_id: Uuid) -> Result<PluginResponse, ApiError> {
    PluginResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"SELECT id, workspace_id, project_id, key, name, version, description, manifest,
                  wasm_sha256, status, installed_by, created_at, updated_at
             FROM plugins
            WHERE id = $1",
        vec![plugin_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("plugin not found".to_string()))
}

async fn get_plugin_runtime_row(state: &AppState, plugin_id: Uuid) -> Result<PluginRuntimeRow, ApiError> {
    PluginRuntimeRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"SELECT id, workspace_id, project_id, key, manifest, wasm_bytes, status
             FROM plugins
            WHERE id = $1",
        vec![plugin_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("plugin not found".to_string()))
}

async fn insert_success_invocation<C>(
    db: &C,
    plugin: &PluginRuntimeRow,
    hook_kind: &str,
    input: Value,
    output: PluginRuntimeOutput,
) -> Result<PluginInvocationResponse, ApiError>
where
    C: ConnectionTrait,
{
    insert_invocation(
        db,
        plugin,
        NewInvocation {
            hook_kind,
            status: PluginInvocationStatus::Completed,
            input,
            output: output.output,
            error_code: None,
            duration_ms: i64::try_from(output.duration_ms).unwrap_or(i64::MAX),
            fuel_consumed: output.fuel_consumed.and_then(|value| i64::try_from(value).ok()),
        },
    )
    .await
}

/// Records a run that produced no output: `timeout` for an expired deadline, `failed` for
/// anything else, with the elapsed time and whatever fuel the store knew it had burnt.
async fn insert_failed_invocation<C>(
    db: &C,
    plugin: &PluginRuntimeRow,
    hook_kind: &str,
    input: Value,
    error: PluginRuntimeError,
) -> Result<PluginInvocationResponse, ApiError>
where
    C: ConnectionTrait,
{
    insert_invocation(
        db,
        plugin,
        NewInvocation {
            hook_kind,
            status: error.kind.into(),
            input,
            output: json!({}),
            error_code: Some(match error.kind {
                PluginFailureKind::Timeout => redact::ERROR_TIMEOUT,
                PluginFailureKind::Failed => redact::ERROR_FAILED,
            }),
            duration_ms: i64::try_from(error.duration_ms).unwrap_or(i64::MAX),
            fuel_consumed: error.fuel_consumed.and_then(|value| i64::try_from(value).ok()),
        },
    )
    .await
}

/// One `plugin_invocations` row, as written.
struct NewInvocation<'a> {
    hook_kind: &'a str,
    status: PluginInvocationStatus,
    input: Value,
    output: Value,
    error_code: Option<&'static str>,
    duration_ms: i64,
    fuel_consumed: Option<i64>,
}

async fn insert_invocation<C>(
    db: &C,
    plugin: &PluginRuntimeRow,
    invocation: NewInvocation<'_>,
) -> Result<PluginInvocationResponse, ApiError>
where
    C: ConnectionTrait,
{
    PluginInvocationResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "INSERT INTO plugin_invocations (
                workspace_id, project_id, plugin_id, plugin_key, hook_kind, status,
                input, output, error_message, duration_ms, fuel_consumed
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            RETURNING {INVOCATION_COLUMNS}"
        ),
        vec![
            plugin.workspace_id.into(),
            plugin.project_id.into(),
            plugin.id.into(),
            plugin.key.clone().into(),
            invocation.hook_kind.to_string().into(),
            invocation.status.as_str().into(),
            redact::digest_object(&invocation.input).into(),
            redact::digest_object(&invocation.output).into(),
            invocation.error_code.into(),
            invocation.duration_ms.into(),
            invocation.fuel_consumed.into(),
        ],
    ))
    .one(db)
    .await?
    .ok_or(ApiError::Internal)
}

async fn insert_plugin_invoked_event<C>(
    db: &C,
    plugin: &PluginRuntimeRow,
    invocation: &PluginInvocationResponse,
    actor_id: Option<Uuid>,
    source: Value,
) -> Result<(), ApiError>
where
    C: ConnectionTrait,
{
    insert_business_event(
        db,
        BusinessEventInput {
            workspace_id: plugin.workspace_id,
            project_id: Some(plugin.project_id),
            event_type: "plugin.invoked".to_string(),
            aggregate_type: "plugin".to_string(),
            aggregate_id: plugin.id.to_string(),
            actor_id,
            source,
            payload: json!({
                "plugin_id": plugin.id,
                "plugin_key": plugin.key,
                "invocation_id": invocation.id,
                "hook_kind": invocation.hook_kind,
                "status": invocation.status,
                "duration_ms": invocation.duration_ms,
                "fuel_consumed": invocation.fuel_consumed
            }),
            metadata: json!({
                "plugin_id": plugin.id,
                "plugin_key": plugin.key,
                "invocation_id": invocation.id,
                "hook_kind": invocation.hook_kind
            }),
            correlation_id: None,
            causation_id: None,
            idempotency_key: None,
        },
    )
    .await?;
    Ok(())
}

async fn insert_plugin_event<C>(
    db: &C,
    plugin: &PluginResponse,
    event_type: &str,
    actor_id: Option<Uuid>,
    source: Value,
    payload: Value,
) -> Result<(), ApiError>
where
    C: ConnectionTrait,
{
    insert_business_event(
        db,
        BusinessEventInput {
            workspace_id: plugin.workspace_id,
            project_id: Some(plugin.project_id),
            event_type: event_type.to_string(),
            aggregate_type: "plugin".to_string(),
            aggregate_id: plugin.id.to_string(),
            actor_id,
            source,
            payload,
            metadata: json!({
                "plugin_id": plugin.id,
                "plugin_key": plugin.key,
                "version": plugin.version
            }),
            correlation_id: None,
            causation_id: None,
            idempotency_key: None,
        },
    )
    .await?;
    Ok(())
}

async fn count_query(state: &AppState, sql: &str, values: Vec<sea_orm::Value>) -> Result<i64, ApiError> {
    let row = CountRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .one(&state.db)
        .await?;
    Ok(row.map_or(0, |item| item.count))
}

const fn total_pages(total: i64, per_page: i64) -> i64 {
    if total == 0 {
        0
    } else {
        (total + per_page - 1) / per_page
    }
}

fn normalize_plugin_status(value: Option<&str>) -> Result<String, ApiError> {
    match value.unwrap_or("active").trim() {
        "active" | "disabled" | "failed" => Ok(value.unwrap_or("active").trim().to_string()),
        other => Err(ApiError::BadRequest(format!("unsupported plugin status: {other}"))),
    }
}

fn normalize_hook_kind(value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ApiError::BadRequest("hook_kind is required".to_string()));
    }
    Ok(value.to_string())
}

/// The longest `wasm_base64` that can decode to a module within [`MAX_MODULE_BYTES`].
const MAX_MODULE_BASE64_LEN: usize = MAX_MODULE_BYTES.div_ceil(3) * 4;

/// Decodes `wasm_base64`, refuses a module over [`MAX_MODULE_BYTES`] before decoding or
/// compiling it, and validates the module on a blocking thread.
async fn decode_and_validate_wasm(value: Option<&str>) -> Result<(Option<Vec<u8>>, Option<String>), ApiError> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok((None, None));
    };
    if value.len() > MAX_MODULE_BASE64_LEN {
        return Err(ApiError::BadRequest(format!(
            "wasm_base64 is {} characters; plugin modules are limited to {MAX_MODULE_BYTES} bytes",
            value.len()
        )));
    }
    let bytes: Arc<[u8]> = STANDARD
        .decode(value.as_bytes())
        .map_err(|err| ApiError::BadRequest(format!("wasm_base64 is invalid: {err}")))?
        .into();
    validate_plugin_wasm(Arc::clone(&bytes)).await?;
    let hash = Sha256::digest(&bytes);
    Ok((Some(bytes.to_vec()), Some(format!("{hash:x}"))))
}

/// Validates upload or stored core-plugin bytes off the async executor, with typed ABI refusal.
pub(super) async fn validate_plugin_wasm(bytes: Arc<[u8]>) -> Result<(), ApiError> {
    validate_wasm_module_blocking(bytes).await.map_err(|error| match error {
        PluginModuleError::InvalidModule(message) => ApiError::BadRequest(message),
        PluginModuleError::AbiUnsupported => plugin_error(
            ApiErrorKind::UnsupportedProtocol,
            "plugin_abi_unsupported",
            &error.to_string(),
        ),
    })
}

/// Disables the other active versions of a plugin key (all of them when `except` is `None`) and
/// records a `plugin.updated` event for each, so at most one version of a key is active and the
/// hooks never run two.
async fn disable_other_active_versions<C: ConnectionTrait>(
    tx: &C,
    project_id: Uuid,
    key: &str,
    except: Option<Uuid>,
    actor_id: Uuid,
) -> Result<(), ApiError> {
    let disabled = PluginResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"UPDATE plugins
              SET status = 'disabled', updated_at = now()
            WHERE project_id = $1 AND key = $2 AND status = 'active'
              AND ($3::uuid IS NULL OR id <> $3)
            RETURNING id, workspace_id, project_id, key, name, version, description, manifest,
                      wasm_sha256, status, installed_by, created_at, updated_at",
        vec![project_id.into(), key.to_string().into(), except.into()],
    ))
    .all(tx)
    .await?;
    for row in disabled {
        insert_plugin_event(
            tx,
            &row,
            "plugin.updated",
            Some(actor_id),
            json!({ "type": "user", "actor_id": actor_id }),
            json!({
                "plugin_id": row.id,
                "plugin_key": row.key,
                "previous_status": "active",
                "status": row.status
            }),
        )
        .await?;
    }
    Ok(())
}

fn map_plugin_insert_error(err: sea_orm::DbErr) -> ApiError {
    let text = err.to_string();
    if text.contains("plugins_project_key_version_unique") {
        ApiError::Conflict("plugin key/version already installed for this project".to_string())
    } else if text.contains("plugins_one_active_version") {
        ApiError::Conflict("another version of this plugin is being activated; try again".to_string())
    } else {
        ApiError::Database(err)
    }
}

#[cfg(test)]
mod tests {
    use super::{ApiError, MAX_MODULE_BYTES, STANDARD, decode_and_validate_wasm, normalize_plugin_status};
    use base64::Engine as _;

    #[test]
    fn normalizes_plugin_status() {
        assert_eq!(normalize_plugin_status(None).expect("status"), "active");
        assert_eq!(normalize_plugin_status(Some("disabled")).expect("status"), "disabled");
        assert!(normalize_plugin_status(Some("deleted")).is_err());
    }

    #[tokio::test]
    async fn rejects_invalid_wasm_base64() {
        assert!(decode_and_validate_wasm(Some("not wasm")).await.is_err());
    }

    #[tokio::test]
    async fn stored_and_uploaded_retired_abis_have_the_same_typed_refusal() {
        let retired_namespace = ["open", "pr"].concat();
        let wasm = wat::parse_str(format!(
            r#"(module
                (memory (export "memory") 1)
                (func (export "{retired_namespace}_alloc") (param i32) (result i32) i32.const 0)
                (func (export "{retired_namespace}_invoke") (param i32 i32) (result i64) i64.const 0)
                (func $start unreachable) (start $start))"#
        ))
        .expect("valid retired ABI fixture");
        let stored = super::validate_plugin_wasm(wasm.clone().into()).await;
        let uploaded = decode_and_validate_wasm(Some(&STANDARD.encode(wasm))).await;
        for error in [
            stored.expect_err("stored ABI refused"),
            uploaded.expect_err("upload ABI refused"),
        ] {
            let ApiError::Typed { kind, details, .. } = error else {
                panic!("ABI refusal must be typed: {error:?}");
            };
            assert_eq!(kind, crate::error::ApiErrorKind::UnsupportedProtocol);
            assert_eq!(details.expect("refusal details")["reason"], "plugin_abi_unsupported");
        }
    }

    /// An install whose module is over the size limit is refused from its encoded length, before
    /// anything is decoded or compiled; one at the limit is decoded and validated as usual.
    #[tokio::test]
    async fn refuses_a_module_over_the_size_limit_at_install() {
        let oversized = STANDARD.encode(vec![0_u8; MAX_MODULE_BYTES + 1]);
        let Err(ApiError::BadRequest(message)) = decode_and_validate_wasm(Some(&oversized)).await else {
            panic!("an oversized module must be refused");
        };
        assert!(
            message.contains("plugin modules are limited to 4194304 bytes"),
            "{message}"
        );

        let at_limit = STANDARD.encode(vec![0_u8; MAX_MODULE_BYTES]);
        let Err(ApiError::BadRequest(message)) = decode_and_validate_wasm(Some(&at_limit)).await else {
            panic!("zero bytes are not a module");
        };
        assert!(message.starts_with("invalid wasm module"), "{message}");

        let valid = STANDARD.encode(include_bytes!("../../tests/fixtures/plugin-abi-v1.wasm"));
        let (bytes, hash) = decode_and_validate_wasm(Some(&valid))
            .await
            .expect("a small module is accepted");
        assert!(bytes.is_some() && hash.is_some());
    }
}

#[cfg(test)]
pub(super) use invocation_record_database_tests::wait_for_invocation;

/// What `plugin_invocations` records for each way a plugin run can end, through the real invoke
/// route and the real automatic hook path, against a migrated scratch database.
#[cfg(test)]
mod invocation_record_database_tests {
    use super::{
        InvokePluginRequest, get_plugin_runtime_row, insert_failed_invocation, insert_plugin_invoked_event,
        invoke_plugin,
    };
    use crate::plugins::hooks::run_event_handler_hooks;
    use crate::plugins::runtime::{PluginFailureKind, PluginRuntimeError};
    use crate::routes::context::tenant_fixture::{Tenant, exec, seed_tenant};
    use crate::scratch_or_skip;
    use axum::extract::{Extension, Json, Path, State};
    use axum::response::IntoResponse;
    use platform::{
        app::AppState,
        auth::{JwtClaims, TokenType},
        config::{AppConfig, Secret},
    };
    use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement, TransactionTrait};
    use serde_json::{Value, json};
    use uuid::Uuid;

    fn state_for(db: DatabaseConnection) -> AppState {
        AppState {
            cfg: AppConfig {
                app_name: "plugin-invocation-test".to_string(),
                bind_addr: "127.0.0.1:0".to_string(),
                database_url: Secret::new("postgres://unused/unused"),
                jwt_secret: Secret::new("plugin-invocation-test-secret"),
                jwt_access_ttl_seconds: 900,
                jwt_refresh_ttl_seconds: 3600,
                allow_insecure_cookies: false,
                collab_allowed_origins: Vec::new(),
            },
            db,
            flow_permission_cache: platform::app::FlowPermissionCacheSlot::default(),
        }
    }

    fn claims_for(user_id: Uuid) -> JwtClaims {
        JwtClaims {
            sub: user_id.to_string(),
            email: format!("{user_id}@tenant.test"),
            token_type: TokenType::Access,
            iat: 0,
            exp: 0,
            sv: 0,
            sid: Some(uuid::Uuid::new_v4().to_string()),
        }
    }

    /// A guest whose `sylvode_invoke` loops forever.
    fn spin_forever_wasm() -> Vec<u8> {
        wat::parse_str(
            r#"
            (module
              (memory (export "memory") 1)
              (func (export "sylvode_alloc") (param i32) (result i32) i32.const 0)
              (func (export "sylvode_invoke") (param i32) (param i32) (result i64)
                (loop $again
                  br $again)
                i64.const 0))
            "#,
        )
        .expect("wat should compile")
    }

    /// A guest that counts down from `iterations`, then traps on `unreachable`.
    fn count_down_then_trap_wasm(iterations: u64) -> Vec<u8> {
        wat::parse_str(format!(
            r#"
            (module
              (memory (export "memory") 1)
              (func (export "sylvode_alloc") (param i32) (result i32) i32.const 0)
              (func (export "sylvode_invoke") (param i32) (param i32) (result i64)
                (local $n i64)
                i64.const {iterations}
                local.set $n
                (loop $again
                  local.get $n
                  i64.const 1
                  i64.sub
                  local.tee $n
                  i64.const 0
                  i64.gt_s
                  br_if $again)
                unreachable))
            "#
        ))
        .expect("wat should compile")
    }

    /// Installs an active plugin with one `event_handler` hook, straight into the table, so
    /// that even bytes the install route would refuse can be stored.
    async fn install(
        db: &DatabaseConnection,
        tenant: &Tenant,
        key: &str,
        wasm: Vec<u8>,
        timeout_ms: u64,
        fuel: u64,
    ) -> Uuid {
        let plugin_id = Uuid::new_v4();
        let manifest = json!({
            "key": key,
            "name": key,
            "version": "1.0.0",
            "capabilities": {
                "hooks": [{"kind": "event_handler", "event_type": "record.created"}],
                "runtime": {"timeout_ms": timeout_ms, "fuel": fuel, "memory_bytes": 1_048_576}
            }
        });
        exec(
            db,
            "INSERT INTO plugins (id, workspace_id, project_id, key, name, version, manifest, wasm_bytes, status) \
             VALUES ($1, $2, $3, $4, $4, '1.0.0', $5, $6, 'active')",
            vec![
                plugin_id.into(),
                tenant.workspace_id.into(),
                tenant.project_id.into(),
                key.into(),
                manifest.into(),
                wasm.into(),
            ],
        )
        .await;
        plugin_id
    }

    #[derive(Debug, FromQueryResult)]
    struct Recorded {
        status: String,
        error_message: Option<String>,
        duration_ms: i64,
        fuel_consumed: Option<i64>,
        event_status: Option<String>,
        event_duration_ms: Option<i64>,
        event_fuel_consumed: Option<i64>,
    }

    /// The single invocation row of `plugin_id`, with the status its `plugin.invoked` event carries.
    async fn recorded(db: &DatabaseConnection, plugin_id: Uuid) -> Recorded {
        let rows = Recorded::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT i.status, i.error_message, i.duration_ms, i.fuel_consumed, \
                    (SELECT e.payload->>'status' FROM business_events e \
                      WHERE e.event_type = 'plugin.invoked' AND e.aggregate_id = $1::text) AS event_status, \
                    (SELECT (e.payload->>'duration_ms')::bigint FROM business_events e \
                      WHERE e.event_type = 'plugin.invoked' AND e.aggregate_id = $1::text) AS event_duration_ms, \
                    (SELECT (e.payload->>'fuel_consumed')::bigint FROM business_events e \
                      WHERE e.event_type = 'plugin.invoked' AND e.aggregate_id = $1::text) AS event_fuel_consumed \
               FROM plugin_invocations i WHERE i.plugin_id = $1",
            vec![plugin_id.into()],
        ))
        .all(db)
        .await
        .expect("invocations load");
        assert_eq!(
            rows.len(),
            1,
            "expected exactly one invocation of {plugin_id}: {rows:?}"
        );
        rows.into_iter().next().expect("one row")
    }

    async fn invoke(state: &AppState, tenant: &Tenant, plugin_id: Uuid) -> Value {
        let response = invoke_plugin(
            State(state.clone()),
            Extension(claims_for(tenant.member_id)),
            None,
            Path(plugin_id),
            Json(InvokePluginRequest {
                hook_kind: "event_handler".to_string(),
                input: json!({}),
            }),
        )
        .await
        .expect("the invoke route records the outcome")
        .into_response();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("the response body is readable");
        serde_json::from_slice(&bytes).expect("the response body is JSON")
    }

    /// Waits for the independent audit writer to persist an invocation of this plugin.
    pub(in crate::routes) async fn wait_for_invocation(db: &DatabaseConnection, plugin_id: Uuid) {
        let started = std::time::Instant::now();
        loop {
            let row = db
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT 1 FROM plugin_invocations WHERE plugin_id = $1",
                    vec![plugin_id.into()],
                ))
                .await
                .expect("the invocation query runs");
            if row.is_some() {
                return;
            }
            // The guest keeps running after the request is dropped, then writes the row.
            // On a loaded CI runner that write has been observed later than 20s.
            assert!(
                started.elapsed() < std::time::Duration::from_mins(1),
                "no invocation of {plugin_id} was recorded"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    async fn cancel_pending_record<T>(db: &DatabaseConnection, request: impl std::future::Future<Output = T>) {
        let tx = db.begin().await.expect("open audit barrier");
        tx.execute_unprepared("LOCK TABLE plugin_invocations IN ACCESS EXCLUSIVE MODE")
            .await
            .expect("lock invocation table");
        let mut request = Box::pin(request);
        let waiting = async {
            loop {
                let pending = db
                    .query_one(Statement::from_string(
                        DbBackend::Postgres,
                        "SELECT 1 FROM pg_locks l JOIN pg_class c ON c.oid=l.relation
                     WHERE l.database=(SELECT oid FROM pg_database WHERE datname=current_database())
                       AND c.relname='plugin_invocations' AND c.relnamespace='public'::regnamespace
                       AND l.mode='RowExclusiveLock' AND NOT l.granted",
                    ))
                    .await
                    .expect("query invocation lock");
                if pending.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            _ = &mut request => panic!("request finished before it could be cancelled"),
            result = tokio::time::timeout(std::time::Duration::from_secs(20), waiting) => {
                result.expect("the detached task reached its audit insert");
            }
        }
        drop(request);
        tx.commit().await.expect("release invocation audit barrier");
    }

    fn assert_cancelled_run_recorded(row: &Recorded) {
        // Cancellation drops the HTTP waiter. The detached runtime still records whichever
        // configured bound the guest hits first, which varies with available CPU.
        match row.status.as_str() {
            "timeout" => assert_eq!(row.event_status.as_deref(), Some("timeout"), "{row:?}"),
            "failed" => {
                assert_eq!(row.event_status.as_deref(), Some("failed"), "{row:?}");
                assert_eq!(row.fuel_consumed, Some(50_000_000), "{row:?}");
                assert_eq!(row.error_message.as_deref(), Some("plugin_failed"), "{row:?}");
            }
            _ => panic!("a cancelled runaway guest must record a resource limit: {row:?}"),
        }
    }

    /// A client disconnect drops the handler while a result is pending. The detached task
    /// still persists the guest's execution deadline or fuel outcome and its event.
    #[tokio::test]
    async fn a_cancelled_invocation_is_still_recorded() {
        let scratch = scratch_or_skip!("plugin_cancelled_record");
        let state = state_for(scratch.db.clone());
        let tenant = seed_tenant(&scratch.db, "pc").await;
        let plugin_id = install(
            &scratch.db,
            &tenant,
            "cancelled",
            spin_forever_wasm(),
            300,
            1_000_000_000,
        )
        .await;

        cancel_pending_record(&scratch.db, invoke(&state, &tenant, plugin_id)).await;
        wait_for_invocation(&scratch.db, plugin_id).await;
        let row = recorded(&scratch.db, plugin_id).await;

        assert_cancelled_run_recorded(&row);
        scratch.drop_self().await;
    }

    /// The same for the automatic hook path: the write that triggered the hook is cancelled.
    #[tokio::test]
    async fn a_cancelled_hook_run_is_still_recorded() {
        let scratch = scratch_or_skip!("plugin_cancelled_hook_record");
        let state = state_for(scratch.db.clone());
        let tenant = seed_tenant(&scratch.db, "pk").await;
        let plugin_id = install(
            &scratch.db,
            &tenant,
            "hookcancel",
            spin_forever_wasm(),
            300,
            1_000_000_000,
        )
        .await;

        cancel_pending_record(
            &scratch.db,
            run_event_handler_hooks(
                &state,
                tenant.workspace_id,
                tenant.project_id,
                Uuid::new_v4(),
                "orders",
                None,
                "record.created",
                json!({}),
            ),
        )
        .await;
        wait_for_invocation(&scratch.db, plugin_id).await;
        let row = recorded(&scratch.db, plugin_id).await;

        assert_cancelled_run_recorded(&row);
        scratch.drop_self().await;
    }

    /// The containment caps old-system fuel at 50M, which a spinning guest burns in roughly 100 ms,
    /// so a deadline test must expire well before that to reach the deadline rather than fuel.
    const DEADLINE_FIRST_MS: i64 = 20;

    /// Fuel is unknown if the deadline expires while queued or compiling. If a store existed,
    /// its fuel figure can also be zero when the deadline prevented any guest work.
    fn assert_timeout_cost(row: &Recorded) {
        assert!(
            row.fuel_consumed.is_none_or(|fuel| (0..=50_000_000).contains(&fuel)),
            "timeout cost must respect the runtime fuel cap: {row:?}"
        );
        assert_eq!(row.event_duration_ms, Some(row.duration_ms), "{row:?}");
        assert_eq!(row.event_fuel_consumed, row.fuel_consumed, "{row:?}");
    }

    /// A deadline expiry is stored as `timeout`, with the elapsed wall time and the runtime's
    /// optional fuel figure. Compilation and blocking-thread scheduling count toward the deadline.
    #[tokio::test]
    async fn a_deadline_expiry_is_recorded_as_timeout_with_its_real_cost() {
        let scratch = scratch_or_skip!("plugin_timeout_record");
        let state = state_for(scratch.db.clone());
        let tenant = seed_tenant(&scratch.db, "pt").await;
        let plugin_id = install(
            &scratch.db,
            &tenant,
            "spinner",
            spin_forever_wasm(),
            DEADLINE_FIRST_MS.unsigned_abs(),
            1_000_000_000,
        )
        .await;

        let body = invoke(&state, &tenant, plugin_id).await;
        let row = recorded(&scratch.db, plugin_id).await;

        assert_eq!(row.status, "timeout", "{row:?}");
        assert_eq!(row.error_message.as_deref(), Some("plugin_timeout"));
        assert!(row.duration_ms >= DEADLINE_FIRST_MS, "{row:?}");
        assert_timeout_cost(&row);
        assert_eq!(row.event_status.as_deref(), Some("timeout"), "{row:?}");
        assert_eq!(body.pointer("/data/status"), Some(&json!("timeout")), "{body}");
        assert_eq!(
            body.pointer("/data/duration_ms"),
            Some(&json!(row.duration_ms)),
            "{body}"
        );
        assert_eq!(
            body.pointer("/data/fuel_consumed"),
            Some(&json!(row.fuel_consumed)),
            "{body}"
        );
        scratch.drop_self().await;
    }

    /// Pin cost preservation independently of whether CI schedules a guest before its deadline.
    #[tokio::test]
    async fn timeout_persistence_preserves_unknown_zero_and_consumed_fuel() {
        let scratch = scratch_or_skip!("plugin_timeout_cost");
        let state = state_for(scratch.db.clone());
        let tenant = seed_tenant(&scratch.db, "pcost").await;
        for (key, fuel) in [("unknown", None), ("zero", Some(0)), ("consumed", Some(12_345))] {
            let plugin_id = install(&scratch.db, &tenant, key, spin_forever_wasm(), 20, 1_000_000).await;
            let plugin = get_plugin_runtime_row(&state, plugin_id).await.expect("stored plugin");
            let error = PluginRuntimeError {
                kind: PluginFailureKind::Timeout,
                message: "wasm execution timeout after 20ms".to_string(),
                duration_ms: 27,
                fuel_consumed: fuel,
            };

            let tx = scratch.db.begin().await.expect("start invocation transaction");
            let invocation = insert_failed_invocation(&tx, &plugin, "event_handler", json!({}), error)
                .await
                .expect("persist timeout");
            insert_plugin_invoked_event(
                &tx,
                &plugin,
                &invocation,
                Some(tenant.member_id),
                json!({"type": "user", "actor_id": tenant.member_id}),
            )
            .await
            .expect("persist invocation event");
            tx.commit().await.expect("commit timeout");
            let row = recorded(&scratch.db, plugin_id).await;

            assert_eq!(row.status, "timeout", "{row:?}");
            assert_eq!(row.error_message.as_deref(), Some("plugin_timeout"), "{row:?}");
            assert_eq!(row.duration_ms, 27, "{row:?}");
            assert_eq!(
                row.fuel_consumed,
                fuel.map(i64::try_from).transpose().expect("fuel fits"),
                "{row:?}"
            );
            assert_eq!(row.event_status.as_deref(), Some("timeout"), "{row:?}");
            assert_eq!(row.event_duration_ms, Some(row.duration_ms), "{row:?}");
            assert_eq!(row.event_fuel_consumed, row.fuel_consumed, "{row:?}");
        }
        scratch.drop_self().await;
    }

    /// A guest trap after real work stays `failed`, but keeps its elapsed time and its fuel;
    /// fuel exhaustion records the whole budget as consumed; a module that never compiled has no
    /// fuel to report.
    #[tokio::test]
    async fn failures_record_elapsed_time_and_known_fuel() {
        let scratch = scratch_or_skip!("plugin_failure_record");
        let state = state_for(scratch.db.clone());
        let tenant = seed_tenant(&scratch.db, "pf").await;

        let trapping = install(
            &scratch.db,
            &tenant,
            "trapper",
            count_down_then_trap_wasm(50_000_000),
            30_000,
            1_000_000_000,
        )
        .await;
        invoke(&state, &tenant, trapping).await;
        let row = recorded(&scratch.db, trapping).await;
        assert_eq!(row.status, "failed", "{row:?}");
        assert_eq!(row.error_message.as_deref(), Some("plugin_failed"), "{row:?}");
        assert!(row.duration_ms > 0, "{row:?}");
        assert!(row.fuel_consumed.is_some_and(|fuel| fuel >= 50_000_000), "{row:?}");
        assert_eq!(row.event_status.as_deref(), Some("failed"), "{row:?}");

        let exhausted = install(&scratch.db, &tenant, "exhausted", spin_forever_wasm(), 30_000, 10).await;
        invoke(&state, &tenant, exhausted).await;
        let row = recorded(&scratch.db, exhausted).await;
        assert_eq!(row.status, "failed", "{row:?}");
        assert_eq!(row.error_message.as_deref(), Some("plugin_failed"), "{row:?}");
        assert_eq!(row.fuel_consumed, Some(10), "{row:?}");

        let broken = install(
            &scratch.db,
            &tenant,
            "broken",
            b"not a wasm module".to_vec(),
            30_000,
            10,
        )
        .await;
        invoke(&state, &tenant, broken).await;
        let row = recorded(&scratch.db, broken).await;
        assert_eq!(row.status, "failed", "{row:?}");
        assert_eq!(row.error_message.as_deref(), Some("plugin_failed"), "{row:?}");
        assert_eq!(row.fuel_consumed, None, "{row:?}");
        scratch.drop_self().await;
    }

    /// The automatic hook path records the same truth as the invoke route.
    #[tokio::test]
    async fn an_automatic_hook_timeout_is_recorded_as_timeout() {
        let scratch = scratch_or_skip!("plugin_hook_timeout_record");
        let state = state_for(scratch.db.clone());
        let tenant = seed_tenant(&scratch.db, "ph").await;
        let plugin_id = install(
            &scratch.db,
            &tenant,
            "hookspin",
            spin_forever_wasm(),
            DEADLINE_FIRST_MS.unsigned_abs(),
            1_000_000_000,
        )
        .await;

        run_event_handler_hooks(
            &state,
            tenant.workspace_id,
            tenant.project_id,
            Uuid::new_v4(),
            "orders",
            None,
            "record.created",
            json!({}),
        )
        .await;
        let row = recorded(&scratch.db, plugin_id).await;

        assert_eq!(row.status, "timeout", "{row:?}");
        assert_eq!(row.error_message.as_deref(), Some("plugin_timeout"));
        assert!(row.duration_ms >= DEADLINE_FIRST_MS, "{row:?}");
        assert_timeout_cost(&row);
        assert_eq!(row.event_status.as_deref(), Some("timeout"), "{row:?}");
        scratch.drop_self().await;
    }
}
