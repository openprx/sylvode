// Public and framework-facing signatures remain stable during this behavior-neutral cleanup.
#![allow(clippy::needless_pass_by_value)]

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{HeaderName, HeaderValue, header},
    response::{IntoResponse, Redirect, Response},
};
use hmac::{Hmac, Mac};
use platform::timestamp::Timestamp;
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;
use time::Duration;
use uuid::Uuid;

use crate::{
    error::ApiError,
    events::{BusinessEventInput, insert_business_event},
    forms::{
        attachment_media::{
            attachment_signed_url_ttl_minutes, ensure_attachment_media, server_owned_upload_file_name,
            validate_attachment_create_policy,
        },
        attachment_package::{
            ZipEntry, attachment_package_artifact_key, attachment_package_job_result_string, build_stored_zip,
            sanitize_file_stem, sanitize_zip_file_name,
        },
        calculation::{evaluate_calculated_values, merge_values_for_calculation, overlay_calculated_values},
        event_redaction::{redact_event_metadata, redact_event_payload, redact_event_source},
        job_context::{add_form_job_worker_context, form_job_requester, form_job_worker_context},
        native_create::{form_key_taken, key_violation},
        permissions::{
            append_record_scope_sql, denied_read_field_keys, denied_read_field_keys_with_conn,
            ensure_field_read_policy_allows, ensure_field_write_policy_allows,
            ensure_field_write_policy_allows_with_conn, ensure_record_scope_allows_owner,
            filter_values_for_read_policy, form_action_allowed, form_permissions_response, form_record_scope,
            list_form_permission_policies, normalize_permission_subject_id, normalize_permission_subject_type,
            role_is_form_admin, role_record_scope_predicate_sql, validate_permission_action,
            validate_permission_policy,
        },
        read_policy::{RecordReadPolicy, render_record_title, title_display_value},
        reader_context::{FormReadInput, ReaderContext},
        record_comments::{
            CreateRecordCommentRequest, InsertRecordCommentInput, ListRecordCommentsQuery, count_record_comments,
            find_record_comment, insert_record_comment, list_record_comments, record_comment_page,
            required_record_comment_body,
        },
        record_export::{
            CreateExportJobRequest, ExportColumnResponse, ExportRecordRowResponse, ExportRecordsPolicyResponse,
            ExportRecordsQuery, ExportRecordsResponse, build_records_csv_localized, create_export_job_input,
            export_columns_for_reader, export_columns_from_config, export_field_text, export_id_sql,
            export_ids_in_scope, export_locale, export_record_ids, export_records_format,
            export_records_include_archived, export_records_limit, export_records_query_from_job, export_records_scope,
            export_rows_for_reader, export_title_header, intersect_export_keys,
        },
        record_import::{
            CreateImportJobRequest, ImportMappingTemplateConfig, ImportRecordInput, ImportRecordPreviewRow,
            ImportRecordsFileRequest, ImportRecordsPreviewResponse, ImportRecordsRequest,
            ListImportMappingTemplatesQuery, SaveImportMappingTemplateRequest, create_import_job_input,
            import_rows_from_file_text, json_string_array, normalize_import_mapping_template_request,
        },
        record_query::{
            RecordQueryConfig, WorkingFilter, append_record_filter_expression_sql, query_filter_expression,
            record_filter_expression_from_config, record_sort_sql, working_filter,
        },
        relations::{
            ChildRecordRelationQuery, ChildRecordRow, CreateChildRecordRequest, CreateLinkRequest, LinkResponse,
            ListChildrenQuery, RelationTargetResponse, RelationTargetsQuery, UpdateChildRecordRequest, find_link,
            find_parent_child_link, normalize_optional_child_form_key, normalize_optional_relation_key,
            normalize_relation_type, normalize_target_type, relation_target_config,
            validate_optional_parent_child_relation, validate_parent_child_relation,
        },
        rules::{
            CarriedError, RulePolicy, SCHEMA_VERSION, SchemaScope, apply_defaults, carried_summary,
            ensure_read_only_untouched, ensure_title_template,
            external::{RuleCaller, Writer},
        },
        schema::{FormField, ensure_schema_field_ids, ensure_valid_schema, normalize_key, parse_fields},
        schema_insights::{
            SchemaInsightInput, find_schema_field, form_field_dependencies, form_field_usage, form_schema_summary,
        },
        signature_media::{
            annotate_signature_audit_entries, append_signature_audit_source, record_source_for_reader,
            signature_audit_source_for_reader, signature_lifecycle_summary, signature_workflow_verification_summary,
            verify_signature_audit_source, with_stored_signature_media,
        },
        signature_objects::{self, Staged, sync_attachments},
        types::{FieldType, Outlet, OutletRule, QueryKind, field_outlet, field_type},
        validation::{caller, validate_create_report, validate_recalculated, write_context},
    },
    middleware::bot_auth::{BotAuthContext, require_workspace_access_from_auth},
    plugins::hooks::{
        run_event_handler_hooks, run_field_validator_hooks, run_field_validator_hooks_with_conn, run_formula_hooks,
    },
    response::{ApiResponse, PaginatedData},
    routes::upload::{UploadScope, resolve_upload_object_owner, upload_object_key_from_path},
    services::object_storage::ObjectStorage,
};
use rust_decimal::Decimal;

pub use crate::forms::payments::{settle as settle_mock_payment, start as start_form_payment};

mod relations;
pub use relations::{create_record_link, list_record_links, list_relation_targets};
mod records;
use records::create_record_for_form;
pub use records::{
    aggregate_form_records, archive_child_record, create_child_record, create_form_record, create_form_record_comment,
    delete_form_record, get_form_record, list_form_events, list_form_record_comments, list_form_record_events,
    list_record_children, preview_form_record_recalculation, recalculate_form_record, restore_child_record,
    restore_form_record, transition_form_record, update_child_record, update_form_record,
    verify_form_record_signature_audit,
};
pub(crate) use records::{
    apply_autonumber_values, archive_record_for_visitor, autonumber_keys, calculate_values,
    calculate_values_with_existing, calculate_with_declarations, update_record_for_plugin, update_record_for_site,
};
mod job_relations;
mod jobs;
use jobs::record_query_config_from_view;
pub use jobs::{
    MAX_WORKER_CONCURRENCY, create_form_attachment_package_job, create_form_export_job, create_form_import_job,
    delete_form_import_mapping_template, download_form_attachment_package_job, export_form_attachment_package,
    export_form_records, get_form_attachment_package_job, get_form_export_job, get_form_import_job,
    import_form_records, import_form_records_from_file, list_form_attachment_package_jobs, list_form_export_jobs,
    list_form_import_jobs, list_form_import_mapping_templates, preview_import_form_records,
    preview_import_form_records_from_file, process_pending_form_jobs_from_worker, save_form_import_mapping_template,
};
mod attachments;
pub use attachments::{
    archive_form_attachment, create_form_attachment, create_form_attachment_signed_url,
    download_signed_form_attachment, get_form_attachment, list_form_attachments, restore_form_attachment,
};

const MAX_IMPORT_FILE_BYTES: usize = 2 * 1024 * 1024;
const ATTACHMENT_PACKAGE_JOB_RETENTION_HOURS: i64 = 24;

#[derive(Debug, Deserialize)]
pub struct ListFormsQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ListRecordsQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    pub view_id: Option<Uuid>,
    pub sort: Option<String>,
    pub filter_field: Option<String>,
    pub filter_op: Option<String>,
    pub filter_value: Option<String>,
    /// Working filter JSON. Absent keeps the saved view's filter. `null` clears it.
    #[serde(default)]
    pub filter: Option<String>,
    /// Comma-separated record ids. Absent means no id filter. Present and empty means zero rows.
    #[serde(default)]
    pub record_ids: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ExportAttachmentPackageQuery {
    pub view_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertFormPermissionPolicy {
    pub subject_type: String,
    pub subject_id: String,
    pub policy: Value,
}

#[derive(Debug, Deserialize)]
pub struct UpdateFormPermissionsRequest {
    pub policies: Vec<UpsertFormPermissionPolicy>,
}

#[derive(Debug, Deserialize)]
pub struct ListAttachmentsQuery {
    pub record_id: Option<Uuid>,
    pub field_key: Option<String>,
    pub include_archived: Option<bool>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct AttachmentDownloadQuery {
    pub expires: i64,
    pub signature: String,
}

#[derive(Debug, Serialize)]
pub struct AttachmentSignedDownloadResponse {
    pub url: String,
    pub expires_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Deserialize)]
pub struct ListEventsQuery {
    pub event_type: Option<String>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct IdempotencyQuery {
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AggregateQuery {
    pub field_key: String,
    pub aggregate: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateFormRequest {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub title_template: Option<String>,
    pub schema: Option<Value>,
    pub detail_layout: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct DuplicateFormRequest {
    pub key: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateFormRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub title_template: Option<String>,
    pub schema: Option<Value>,
    pub detail_layout: Option<Value>,
    pub expected_schema_version: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct CreateRecordRequest {
    pub values: Value,
    pub title: Option<String>,
    pub source: Option<Value>,
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub deferred_secret_fields: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateRecordRequest {
    pub values: Option<Value>,
    pub title: Option<String>,
    pub source: Option<Value>,
    pub idempotency_key: Option<String>,
    pub expected_updated_at: Option<platform::timestamp::Timestamp>,
    pub expected_schema_version: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct RecalculatePreviewRequest {
    pub values: Value,
}

#[derive(Debug, Deserialize)]
pub struct CreateAttachmentRequest {
    pub field_key: String,
    pub record_id: Option<Uuid>,
    pub file_name: String,
    pub content_type: Option<String>,
    pub byte_size: Option<i64>,
    pub storage_key: String,
    pub url: Option<String>,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, FromQueryResult)]
struct ChildDecimalRow {
    decimal: Option<String>,
}

#[derive(Debug, FromQueryResult)]
struct ParentRecordRow {
    source_record_id: Uuid,
}

#[derive(Debug, FromQueryResult)]
struct RecordIdRow {
    id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct CreateViewRequest {
    pub key: String,
    pub name: String,
    pub view_type: String,
    pub config: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateViewRequest {
    pub name: Option<String>,
    pub view_type: Option<String>,
    pub config: Option<Value>,
    pub expected_updated_at: Option<platform::timestamp::Timestamp>,
}

#[derive(Debug, Serialize, FromQueryResult, Clone)]
pub struct FormResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub key: String,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub title_template: String,
    pub schema: Value,
    pub detail_layout: Value,
    pub schema_version: i32,
    pub created_by: Option<Uuid>,
    pub archived_at: Option<platform::timestamp::Timestamp>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult, Clone)]
pub struct FormSchemaVersionResponse {
    pub id: Uuid,
    pub form_id: Uuid,
    pub version: i32,
    pub schema: Value,
    pub detail_layout: Value,
    pub changed_by: Option<Uuid>,
    pub change_summary: String,
    pub created_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct RecordResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub title: String,
    pub values: Value,
    pub source: Value,
    pub schema_version: Option<i32>,
    pub created_by: Option<Uuid>,
    pub updated_by: Option<Uuid>,
    pub archived_at: Option<platform::timestamp::Timestamp>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
    /// Status markers of the record's `secret` fields the reader may read (never a value).
    #[sea_orm(skip)]
    pub secrets: crate::forms::secrets::markers::RecordSecrets,
    #[sea_orm(skip)]
    pub owned_by_me: bool,
}

/// `GET /form-records/{record_id}`: the record plus its read-only Flow lineage.
#[derive(Debug, Serialize)]
pub struct RecordDetailResponse {
    #[serde(flatten)]
    pub record: RecordResponse,
    pub flow_lineage: crate::flow::bridge::RecordFlowLineage,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct CreateAttachmentPackageJobRequest {
    pub view_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct ImportRecordsResponse {
    pub form_id: Uuid,
    pub schema_version: i32,
    pub total_rows: usize,
    pub created_count: usize,
    pub invalid_rows: usize,
    pub rows: Vec<ImportRecordPreviewRow>,
    pub records: Vec<RecordResponse>,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct ViewResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub key: String,
    pub name: String,
    pub view_type: String,
    pub config: Value,
    pub created_by: Option<Uuid>,
    pub archived_at: Option<platform::timestamp::Timestamp>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize)]
pub struct ChildRecordResponse {
    pub link_id: Uuid,
    pub relation_key: String,
    pub relation_type: String,
    pub record: RecordResponse,
}

#[derive(Debug, Serialize)]
pub struct ChildRecordMutationResponse {
    pub link: LinkResponse,
    pub record: RecordResponse,
    /// Rule failures the parent's recalculation carried (stored as computed).
    pub carried: Vec<CarriedError>,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct BusinessEventResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Option<Uuid>,
    pub event_type: String,
    pub aggregate_type: String,
    pub aggregate_id: String,
    pub actor_id: Option<Uuid>,
    pub source: Value,
    pub payload: Value,
    pub metadata: Value,
    pub correlation_id: Option<Uuid>,
    pub causation_id: Option<Uuid>,
    pub idempotency_key: Option<String>,
    pub created_at: platform::timestamp::Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct IdempotencyReceiptRow {
    event_type: String,
    aggregate_id: String,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct FormAggregateResponse {
    pub form_id: Uuid,
    pub field_key: String,
    pub field_type: String,
    pub aggregate: String,
    pub decimal: Option<String>,
    pub count: i64,
    pub currency: Option<String>,
    pub scale: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct RecalculatePreviewResponse {
    pub form_id: Uuid,
    pub schema_version: i32,
    pub values: Value,
    pub normalized_values: Value,
    /// Rule failures of server-written fields, reported instead of refused.
    pub carried: Vec<CarriedError>,
}

/// A recalculated record and the rule failures its derived values carry.
#[derive(Debug, Serialize)]
pub struct RecalculatedRecordResponse {
    #[serde(flatten)]
    pub record: RecordResponse,
    pub carried: Vec<CarriedError>,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct FormAttachmentResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub record_id: Option<Uuid>,
    pub field_id: String,
    pub field_key: String,
    pub file_name: String,
    pub content_type: String,
    pub byte_size: i64,
    pub storage_key: String,
    pub url: String,
    pub thumbnail_url: Option<String>,
    pub media_metadata: Value,
    pub created_by: Option<Uuid>,
    pub archived_at: Option<platform::timestamp::Timestamp>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult, Clone)]
pub struct FormImportMappingTemplateResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub name: String,
    pub header_signature: String,
    pub headers: Value,
    pub selections: Value,
    pub transforms: Value,
    pub shared: bool,
    pub created_by: Option<Uuid>,
    pub archived_at: Option<platform::timestamp::Timestamp>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult, Clone)]
pub struct FormImportJobResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub status: String,
    pub input: Value,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub created_by: Option<Uuid>,
    pub started_at: Option<platform::timestamp::Timestamp>,
    pub completed_at: Option<platform::timestamp::Timestamp>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult, Clone)]
pub struct FormExportJobResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub status: String,
    pub input: Value,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub created_by: Option<Uuid>,
    pub started_at: Option<platform::timestamp::Timestamp>,
    pub completed_at: Option<platform::timestamp::Timestamp>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult, Clone)]
pub struct FormAttachmentPackageJobResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub status: String,
    pub input: Value,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub created_by: Option<Uuid>,
    pub started_at: Option<platform::timestamp::Timestamp>,
    pub completed_at: Option<platform::timestamp::Timestamp>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct ProjectWorkspace {
    workspace_id: Uuid,
}

pub async fn list_project_forms(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<ListFormsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let project = find_project_workspace(&state, project_id).await?;
    let (actor, role, is_bot) =
        require_workspace_access_from_auth(&state, &claims, bot.as_ref().map(|b| &b.0), project.workspace_id).await?;
    let can_bypass_form_view = role_is_form_admin(&role);
    let permission_subject_id = normalize_permission_subject_id(&role)?;
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * per_page;

    let total = count_query(
        &state.db,
        r"
            SELECT COUNT(*)::bigint AS count
            FROM project_forms
            WHERE workspace_id = $1 AND project_id = $2
              AND archived_at IS NULL
              AND (
                  $3::boolean
                  OR COALESCE((
                      SELECT (form_permissions.policy -> 'actions' ->> 'form.view')::boolean
                      FROM form_permissions
                      WHERE form_permissions.form_id = project_forms.id
                        AND form_permissions.subject_type = 'role'
                        AND form_permissions.subject_id = $4
                      LIMIT 1
                  ), true)
              )
        ",
        vec![
            project.workspace_id.into(),
            project_id.into(),
            can_bypass_form_view.into(),
            permission_subject_id.clone().into(),
        ],
    )
    .await?;
    let items = FormResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, key, name, description, icon, color,
                   title_template, schema, detail_layout, schema_version, created_by, archived_at, created_at, updated_at
            FROM project_forms
            WHERE workspace_id = $1 AND project_id = $2
              AND archived_at IS NULL
              AND (
                  $5::boolean
                  OR COALESCE((
                      SELECT (form_permissions.policy -> 'actions' ->> 'form.view')::boolean
                      FROM form_permissions
                      WHERE form_permissions.form_id = project_forms.id
                        AND form_permissions.subject_type = 'role'
                        AND form_permissions.subject_id = $6
                      LIMIT 1
                  ), true)
              )
            ORDER BY updated_at DESC
            LIMIT $3 OFFSET $4
        ",
        vec![
            project.workspace_id.into(),
            project_id.into(),
            per_page.into(),
            offset.into(),
            can_bypass_form_view.into(),
            permission_subject_id.into(),
        ],
    ))
    .all(&state.db)
    .await?;

    let mut details = Vec::with_capacity(items.len());
    let reader = crate::forms::relation_v2::Reader::console(&role, actor, is_bot)?;
    for item in items {
        details.push(form_detail(&state.db, item, &reader).await?);
    }
    Ok(ApiResponse::success(PaginatedData {
        items: details,
        total,
        page,
        per_page,
        total_pages: total_pages(total, per_page),
    }))
}

pub async fn create_project_form(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
    Json(req): Json<CreateFormRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let (workspace_id, actor_id) =
        ensure_project_actor(&state, &claims, bot.as_ref().map(|b| &b.0), project_id).await?;
    let source = json!({ "type": if actor_id.is_some() { "user" } else { "bot" }, "actor_id": actor_id });
    let tx = state.db.begin().await?;
    let form = crate::forms::native_create::create_form_in_transaction(
        &tx,
        crate::forms::native_create::NativeFormCreateRequest {
            form_id: None,
            workspace_id,
            project_id,
            key: req.key,
            name: req.name,
            description: req.description.unwrap_or_default(),
            icon: req.icon,
            color: req.color,
            title_template: req.title_template,
            schema: req
                .schema
                .unwrap_or_else(|| json!({"version":SCHEMA_VERSION,"fields":[]})),
            detail_layout: req.detail_layout.unwrap_or_else(|| json!({})),
            created_by: actor_id,
            source,
            change_summary: "initial schema".to_string(),
        },
    )
    .await?;
    tx.commit().await?;

    Ok(ApiResponse::success(form))
}

pub async fn duplicate_form(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<DuplicateFormRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let source_form = find_form(&state, form_id).await?;
    let (actor_id, _, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &source_form, "form.design").await?;
    let key = match req.key.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        Some(key) => {
            let key = normalize_key(key).map_err(ApiError::BadRequest)?;
            ensure_form_key_available(&state, source_form.project_id, &key).await?;
            key
        }
        None => next_duplicate_form_key(&state, source_form.project_id, &source_form.key).await?,
    };
    let name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map_or_else(|| format!("{} Copy", source_form.name), str::to_string);
    let description = req.description.unwrap_or_else(|| source_form.description.clone());
    crate::forms::secrets::schema::ensure_creatable(&source_form.schema)?;
    let new_form_id = Uuid::new_v4();
    let source = json!({
        "type": if is_bot { "bot" } else { "user" },
        "actor_id": actor_id,
        "origin": "duplicate_form",
        "source_form_id": source_form.id
    });
    let tx = state.db.begin().await?;

    crate::forms::signature_objects::guard_writer(&tx, source_form.workspace_id, (!is_bot).then_some(actor_id)).await?;
    crate::locks::lock_relation_project(&tx, source_form.project_id).await?;
    crate::forms::relation_v2::check_reverse_keys(&tx, source_form.project_id, new_form_id, &key, &source_form.schema)
        .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            INSERT INTO project_forms (
                id, workspace_id, project_id, key, name, description, icon, color,
                title_template, schema, detail_layout, created_by, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, now(), now())
        ",
        vec![
            new_form_id.into(),
            source_form.workspace_id.into(),
            source_form.project_id.into(),
            key.into(),
            name.into(),
            description.into(),
            source_form.icon.clone().into(),
            source_form.color.clone().into(),
            source_form.title_template.clone().into(),
            source_form.schema.clone().into(),
            source_form.detail_layout.clone().into(),
            if is_bot { None::<Uuid> } else { Some(actor_id) }.into(),
        ],
    ))
    .await
    .map_err(key_violation)?;
    let duplicated_form = find_form_with_conn(&tx, new_form_id).await?;
    let copied_view_count = duplicate_form_views(
        &tx,
        &source_form,
        &duplicated_form,
        if is_bot { None } else { Some(actor_id) },
    )
    .await?;
    insert_form_event(
        &tx,
        &duplicated_form,
        None,
        "form.duplicated",
        if is_bot { None } else { Some(actor_id) },
        source,
        json!({
            "form_id": duplicated_form.id,
            "key": duplicated_form.key,
            "name": duplicated_form.name,
            "source_form_id": source_form.id,
            "source_form_key": source_form.key,
            "copied_view_count": copied_view_count
        }),
    )
    .await?;
    insert_schema_version(
        &tx,
        &duplicated_form,
        if is_bot { None } else { Some(actor_id) },
        "duplicated form baseline schema",
    )
    .await?;
    tx.commit().await?;

    Ok(ApiResponse::success(duplicated_form))
}

#[derive(Serialize)]
struct FormDetail {
    #[serde(flatten)]
    form: FormResponse,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    lookup_types: BTreeMap<String, String>,
}

async fn form_detail(
    db: &impl ConnectionTrait,
    form: FormResponse,
    reader: &crate::forms::relation_v2::Reader<'_>,
) -> Result<FormDetail, ApiError> {
    let lookup_types = if form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|f| f.get("type").and_then(Value::as_str) == Some("lookup"))
        && let Some(scope) = crate::forms::relation_v2::relation_read_scope(db, reader, &form, &form.key).await?
    {
        crate::forms::relation_v2::reader_definitions(db, reader, &form, &scope.denied)
            .await?
            .into_iter()
            .filter_map(|(k, def)| Some((k, def.get("type")?.as_str()?.to_owned())))
            .collect()
    } else {
        BTreeMap::new()
    };
    Ok(FormDetail { form, lookup_types })
}

pub async fn get_form(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    Ok(ApiResponse::success(
        form_detail(
            &state.db,
            form,
            &crate::forms::relation_v2::Reader::console(&role, actor, is_bot)?,
        )
        .await?,
    ))
}

pub async fn update_form(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<UpdateFormRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, _, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.design").await?;

    // Plain columns are written here; the schema and the version bump go through the shared write.
    let mut set_parts = Vec::new();
    let mut values = Vec::new();
    let mut changed_fields = Vec::new();
    let mut version_bump = false;
    let mut new_schema = None;
    let new_title = req.title_template.clone();
    let mut idx = 1;
    macro_rules! push_set {
        ($column:literal, $value:expr) => {{
            set_parts.push(format!("{} = ${}", $column, idx));
            values.push($value);
            idx += 1;
        }};
    }

    if let Some(name) = req.name {
        let name = required_trimmed(&name, "name")?;
        changed_fields.push("name");
        push_set!("name", name.into());
    }
    if let Some(description) = req.description {
        changed_fields.push("description");
        push_set!("description", description.into());
    }
    if let Some(icon) = req.icon {
        changed_fields.push("icon");
        push_set!("icon", icon.into());
    }
    if let Some(color) = req.color {
        changed_fields.push("color");
        push_set!("color", color.into());
    }
    if let Some(title_template) = req.title_template {
        changed_fields.push("title_template");
        push_set!("title_template", title_template.into());
    }
    if let Some(schema) = req.schema {
        let schema = ensure_schema_field_ids(schema).map_err(ApiError::BadRequest)?;
        // Checked before the bot gate so an invalid schema is refused, never stored as a draft.
        ensure_valid_schema(
            &schema,
            Some(SchemaScope {
                workspace_id: form.workspace_id,
                project_id: form.project_id,
            }),
        )?;
        changed_fields.push("schema");
        version_bump = true;
        new_schema = Some(schema);
    }
    if let Some(detail_layout) = req.detail_layout {
        changed_fields.push("detail_layout");
        version_bump = true;
        push_set!(
            "detail_layout",
            ensure_json_object(detail_layout, "detail_layout")?.into()
        );
    }
    if set_parts.is_empty() && new_schema.is_none() {
        return Ok(ApiResponse::success(form).into_response());
    }
    let tx = state.db.begin().await?;
    crate::forms::signature_objects::guard_writer(&tx, form.workspace_id, (!is_bot).then_some(actor_id)).await?;
    crate::locks::lock_relation_forms(&tx, &[form.id]).await?;
    let form = find_form_with_conn(&tx, form_id).await?;
    if new_title.is_some() || new_schema.is_some() {
        ensure_title_template(
            new_title.as_deref().unwrap_or(&form.title_template),
            new_schema.as_ref().unwrap_or(&form.schema),
        )?;
    }
    // LEAD BOT-SCHEMA: a bot's schema or title template save that changes what visitors of a
    // published site get needs a person: a schema save is stored as a draft, a title template
    // change (no draft kind holds it) is refused. An uncomparable result counts as a change.
    if crate::extensions::automated(is_bot) && (new_schema.is_some() || new_title.is_some()) {
        let old_title = form.title_template.as_str();
        let after_title = new_title.as_deref().unwrap_or(old_title);
        let after_schema = new_schema.as_ref().unwrap_or(&form.schema);
        let gated = crate::site::public_site_text_changes(
            &tx,
            form_id,
            (&form.schema, old_title),
            (after_schema, after_title),
        )
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%form_id, %error, "visitor output of a bot form save not comparable; treating it as changed");
            true
        });
        if gated {
            let Some(schema) = &new_schema else {
                return Err(ApiError::conflict_coded(
                    "public_site_text_requires_human",
                    "a published site shows this form's title; a person changes the title template",
                    None,
                ));
            };
            if changed_fields.iter().any(|field| *field != "schema") {
                return Err(ApiError::conflict_coded(
                    "public_site_text_mixed_save",
                    "this schema change needs a person's review; send the schema alone to store it as a draft",
                    None,
                ));
            }
            crate::forms::relation_v2::check_reverse_keys(&tx, form.project_id, form.id, &form.key, schema).await?;
            drop(tx);
            let bot_id = bot.as_ref().map(|bot| bot.0.bot_id).ok_or(ApiError::Internal)?;
            let draft_id = crate::drafts::handlers::create_form_schema_draft(
                &state,
                bot_id,
                (form.workspace_id, form.project_id, form.id, form.schema_version),
                schema.clone(),
            )
            .await?;
            return Ok(ApiResponse::success(
                json!({ "draft_id": draft_id, "status": "pending", "reason": "public_site_text" }),
            )
            .into_response());
        }
    }
    let event_actor = if is_bot { None } else { Some(actor_id) };
    let source = json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id });
    if !set_parts.is_empty() {
        set_parts.push("updated_at = GREATEST(clock_timestamp(), updated_at + interval '1 microsecond')".to_string());
        values.push(form_id.into());
        let sql = format!("UPDATE project_forms SET {} WHERE id = ${idx}", set_parts.join(", "));
        let written = tx
            .execute(Statement::from_sql_and_values(DbBackend::Postgres, &sql, values))
            .await?;
        if written.rows_affected() != 1 {
            return Err(ApiError::VersionConflict("form_schema_version_conflict"));
        }
    }
    let updated_form = if version_bump {
        crate::forms::native_update::update_form_schema_in_transaction(
            &tx,
            crate::forms::native_update::NativeFormSchemaUpdate {
                form_id,
                schema: new_schema.clone(),
                changed_fields,
                expected_schema_version: req.expected_schema_version,
                actor_id: event_actor,
                secret_caller: crate::forms::secrets::schema::SchemaCaller::for_request(actor_id, is_bot),
                source,
                change_summary: "schema updated".to_owned(),
            },
        )
        .await?
    } else {
        let updated_form = find_form_with_conn(&tx, form_id).await?;
        insert_form_event(
            &tx,
            &updated_form,
            None,
            "form.updated",
            event_actor,
            source,
            json!({
                "form_id": updated_form.id,
                "key": updated_form.key,
                "changed_fields": changed_fields
            }),
        )
        .await?;
        updated_form
    };
    tx.commit().await?;

    // Site bindings whose projection loses or changes fields: a warning, never a refusal. The save
    // has succeeded, so a failure here is logged and the warnings are left out.
    let warnings = match &new_schema {
        Some(schema) => crate::site::projection_affected(
            &state.db,
            form_id,
            (&form.title_template, &updated_form.title_template),
            &form.schema,
            schema,
        )
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%form_id, %error, "projection_affected warnings not computed");
            Vec::new()
        }),
        None => Vec::new(),
    };
    if warnings.is_empty() {
        return Ok(ApiResponse::success(updated_form).into_response());
    }
    let mut body = serde_json::to_value(&updated_form).map_err(|_| ApiError::Internal)?;
    if let Some(object) = body.as_object_mut() {
        object.insert("warnings".to_string(), Value::Array(warnings));
    }
    Ok(ApiResponse::success(body).into_response())
}

pub async fn delete_form(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, _, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.design").await?;
    let tx = state.db.begin().await?;
    crate::forms::signature_objects::guard_writer(&tx, form.workspace_id, (!is_bot).then_some(actor_id)).await?;
    crate::locks::lock_relation_forms(&tx, &[form.id]).await?;
    // LEAD BOT-SCHEMA: a bot does not archive a form a published site serves.
    if crate::extensions::automated(is_bot) && crate::site::form_on_published_site(&tx, form_id).await? {
        return Err(ApiError::conflict_coded(
            "form_on_published_site",
            "a published site serves this form; a person archives it",
            None,
        ));
    }
    insert_form_event(
        &tx,
        &form,
        None,
        "form.archived",
        if is_bot { None } else { Some(actor_id) },
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({ "form_id": form.id, "key": form.key, "name": form.name }),
    )
    .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE project_forms SET archived_at = COALESCE(archived_at, now()), updated_at = now() WHERE id = $1",
        vec![form_id.into()],
    ))
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::ok())
}

pub async fn restore_form(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, _, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.design").await?;
    let tx = state.db.begin().await?;
    crate::forms::signature_objects::guard_writer(&tx, form.workspace_id, (!is_bot).then_some(actor_id)).await?;
    crate::locks::lock_relation_forms(&tx, &[form.id]).await?;
    let form = find_form_with_conn(&tx, form_id).await?;
    crate::forms::relation_v2::check_reverse_keys(&tx, form.project_id, form.id, &form.key, &form.schema).await?;
    // LEAD BOT-SCHEMA: restoring puts the form back on its published sites; a person does that.
    if crate::extensions::automated(is_bot) && crate::site::form_on_published_site(&tx, form_id).await? {
        return Err(ApiError::conflict_coded(
            "form_on_published_site",
            "a published site would serve this form again; a person restores it",
            None,
        ));
    }
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE project_forms SET archived_at = NULL, updated_at = now() WHERE id = $1",
        vec![form_id.into()],
    ))
    .await?;
    let restored = find_form_with_conn(&tx, form_id).await?;
    insert_form_event(
        &tx,
        &restored,
        None,
        "form.restored",
        if is_bot { None } else { Some(actor_id) },
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({ "form_id": restored.id, "key": restored.key, "name": restored.name }),
    )
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::success(restored))
}

pub async fn create_form_view(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<CreateViewRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    let key = normalize_key(&req.key).map_err(ApiError::BadRequest)?;
    let name = required_trimmed(&req.name, "name")?;
    let view_type = normalize_view_type(&req.view_type)?;
    let config = normalize_view_config(req.config.unwrap_or_else(|| json!({})))?;
    let mark_default = config_marks_default(&config);
    let audience = view_audience(&config);
    ensure_private_view_shape(audience, mark_default, is_bot)?;
    ensure_view_write_allowed(&state, &form, &role, view_write_action(audience, mark_default)).await?;
    let view_id = Uuid::new_v4();
    let tx = state.db.begin().await?;
    if mark_default {
        clear_default_form_views(&tx, form.id, None).await?;
    }

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
                INSERT INTO form_views (
                    id, workspace_id, project_id, form_id, key, name, view_type,
                    config, created_by, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now(), now())
            ",
        vec![
            view_id.into(),
            form.workspace_id.into(),
            form.project_id.into(),
            form.id.into(),
            key.into(),
            name.into(),
            view_type.into(),
            config.into(),
            if is_bot { None::<Uuid> } else { Some(actor_id) }.into(),
        ],
    ))
    .await
    .map_err(key_violation)?;

    let view = find_view_with_conn(&tx, view_id).await?;
    insert_form_event(
        &tx,
        &form,
        None,
        "form.view.created",
        if is_bot { None } else { Some(actor_id) },
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({
            "form_id": form.id,
            "view_id": view.id,
            "key": view.key,
            "view_type": view.view_type
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::success(view))
}

pub async fn list_form_views(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, _, _) = require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    // A private view belongs to its creator alone: not to form admins, not to bots. Bot-created
    // views have no `created_by`, so they can never match here.
    let views = ViewResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, key, name, view_type,
                   config, created_by, archived_at, created_at, updated_at
            FROM form_views
            WHERE form_id = $1
              AND archived_at IS NULL
              AND (
                  COALESCE(config->>'visibility', 'shared') <> 'private'
                  OR created_by = $2
              )
            ORDER BY (config->>'is_default' = 'true') DESC,
                     created_at ASC
        ",
        vec![form_id.into(), actor_id.into()],
    ))
    .all(&state.db)
    .await?;
    Ok(ApiResponse::success(views))
}

pub async fn update_form_view(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(view_id): Path<Uuid>,
    Json(req): Json<UpdateViewRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let view = find_view(&state, view_id).await?;
    let form = find_form(&state, view.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    ensure_view_readable(&view, actor_id, is_bot)?;
    let next_config = req.config.map(normalize_view_config).transpose()?;
    let current_audience = view_audience(&view.config);
    let (next_audience, next_default) = next_config.as_ref().map_or_else(
        || (current_audience, config_marks_default(&view.config)),
        |config| (view_audience(config), config_marks_default(config)),
    );
    if next_config.is_some() {
        ensure_private_view_shape(next_audience, next_default, is_bot)?;
    }
    if current_audience == ViewAudience::Shared
        && next_audience == ViewAudience::Private
        && (is_bot || view.created_by != Some(actor_id))
    {
        return Err(ApiError::Forbidden(
            "only the creator of a view can make it private".to_string(),
        ));
    }
    let required_action = if current_audience == ViewAudience::Shared {
        "form.design"
    } else {
        view_write_action(next_audience, next_default)
    };
    ensure_view_write_allowed(&state, &form, &role, required_action).await?;
    if let Some(expected_updated_at) = req.expected_updated_at
        && expected_updated_at != view.updated_at
    {
        return Err(ApiError::VersionConflict("form_view_version_conflict"));
    }
    let mut set_parts = Vec::new();
    let mut values = Vec::new();
    let mut changed_fields = Vec::new();
    let mut idx = 1;
    macro_rules! push_set {
        ($column:literal, $value:expr) => {{
            set_parts.push(format!("{} = ${}", $column, idx));
            values.push($value);
            idx += 1;
        }};
    }

    if let Some(name) = req.name {
        changed_fields.push("name");
        push_set!("name", required_trimmed(&name, "name")?.into());
    }
    if let Some(view_type) = req.view_type {
        changed_fields.push("view_type");
        push_set!("view_type", normalize_view_type(&view_type)?.into());
    }
    let mut mark_default = false;
    if let Some(config) = next_config {
        changed_fields.push("config");
        mark_default = config_marks_default(&config);
        push_set!("config", config.into());
    }
    if set_parts.is_empty() {
        return Ok(ApiResponse::success(view));
    }

    set_parts.push("updated_at = GREATEST(clock_timestamp(), updated_at + interval '1 microsecond')".to_string());
    values.push(view_id.into());
    let mut sql = format!("UPDATE form_views SET {} WHERE id = ${idx}", set_parts.join(", "));
    if let Some(expected) = req.expected_updated_at {
        idx += 1;
        std::fmt::Write::write_fmt(&mut sql, format_args!(" AND updated_at=${idx}")).map_err(|_| ApiError::Internal)?;
        values.push(expected.into());
    }
    let tx = state.db.begin().await?;
    if mark_default {
        clear_default_form_views(&tx, form.id, Some(view_id)).await?;
    }
    let written = tx
        .execute(Statement::from_sql_and_values(DbBackend::Postgres, &sql, values))
        .await?;
    if written.rows_affected() != 1 {
        return Err(ApiError::VersionConflict("form_view_version_conflict"));
    }
    let updated = find_view_with_conn(&tx, view_id).await?;
    insert_form_event(
        &tx,
        &form,
        None,
        "form.view.updated",
        if is_bot { None } else { Some(actor_id) },
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({
            "form_id": form.id,
            "view_id": updated.id,
            "key": updated.key,
            "view_type": updated.view_type,
            "changed_fields": changed_fields
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::success(updated))
}

pub async fn delete_form_view(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(view_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let view = find_view(&state, view_id).await?;
    let form = find_form(&state, view.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    ensure_view_readable(&view, actor_id, is_bot)?;
    let required_action = view_write_action(view_audience(&view.config), config_marks_default(&view.config));
    ensure_view_write_allowed(&state, &form, &role, required_action).await?;
    let tx = state.db.begin().await?;
    insert_form_event(
        &tx,
        &form,
        None,
        "form.view.archived",
        if is_bot { None } else { Some(actor_id) },
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({
            "form_id": form.id,
            "view_id": view.id,
            "key": view.key,
            "view_type": view.view_type
        }),
    )
    .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_views SET archived_at = COALESCE(archived_at, now()), updated_at = now() WHERE id = $1",
        vec![view_id.into()],
    ))
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::ok())
}

pub async fn list_form_records(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<ListRecordsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1)
        .checked_mul(per_page)
        .ok_or_else(|| ApiError::BadRequest("page is out of range".to_string()))?;
    let fields = parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
    let mut values: Vec<sea_orm::Value> = vec![form_id.into()];
    let mut joins = Vec::new();
    let mut where_parts = vec![
        "form_records.form_id = $1".to_string(),
        "form_records.archived_at IS NULL".to_string(),
    ];
    let mut next_idx = 2;
    append_record_scope_sql(
        &state,
        form.id,
        &role,
        actor_id,
        &mut where_parts,
        &mut values,
        &mut next_idx,
    )
    .await?;

    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    let read_guard = read_policy.query_guard();
    let working = match working_filter(query.filter.as_deref())? {
        WorkingFilter::Saved => query_filter_expression(
            query.filter_field.as_deref(),
            query.filter_op.clone(),
            query.filter_value.clone(),
        )
        .map_or(WorkingFilter::Saved, WorkingFilter::Replace),
        working => working,
    };
    let view_query = record_query_config_from_view(&state, form_id, query.view_id, actor_id, working).await?;
    let sort = query.sort.as_deref().or(view_query.sort.as_deref());
    append_record_filter_expression_sql(
        crate::forms::record_query::relation_filter_authorizer(
            &state.db,
            crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
            &form,
        ),
        &fields,
        read_guard,
        view_query.filter_expression.as_ref(),
        &mut where_parts,
        &mut values,
        &mut next_idx,
    )
    .await?;
    let requested_ids = export_record_ids(query.record_ids.as_deref())?;
    if let Some(ids) = requested_ids
        && let Some(predicate) = export_id_sql(Some(ids.as_slice()), next_idx)
    {
        where_parts.push(predicate);
        if !ids.is_empty() {
            values.push(ids.into());
            next_idx += 1;
        }
    }

    let (sort_join, order_by, sort_value) = record_sort_sql(sort, &fields, read_guard, next_idx)?;
    if let Some(join) = sort_join {
        joins.push(join);
        if let Some(value) = sort_value {
            values.push(value.into());
        }
    }
    let join_sql = if joins.is_empty() {
        String::new()
    } else {
        format!(" {}", joins.join(" "))
    };
    let where_sql = where_parts.join(" AND ");
    let total = count_query(
        &state.db,
        &format!("SELECT COUNT(*)::bigint AS count FROM form_records{join_sql} WHERE {where_sql}"),
        values.clone(),
    )
    .await?;
    let mut item_values = values;
    item_values.push(per_page.into());
    item_values.push(offset.into());
    let limit_idx = item_values.len() - 1;
    let offset_idx = item_values.len();
    let items = RecordResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
            SELECT form_records.id, form_records.workspace_id, form_records.project_id,
                   form_records.form_id, form_records.title, form_records.values,
                   form_records.source, form_records.schema_version, form_records.created_by,
                   form_records.updated_by, form_records.archived_at, form_records.created_at,
                   form_records.updated_at
            FROM form_records
            {join_sql}
            WHERE {where_sql}
            ORDER BY {order_by}
            LIMIT ${limit_idx} OFFSET ${offset_idx}
        "
        ),
        item_values,
    ))
    .all(&state.db)
    .await?;
    let items = present_records(
        crate::forms::relation_v2::Reader::console(&role, actor_id, bot.is_some())?,
        &state,
        items,
        &read_policy,
    )
    .await?;

    Ok(ApiResponse::success(PaginatedData {
        items,
        total,
        page,
        per_page,
        total_pages: total_pages(total, per_page),
    }))
}

pub async fn get_form_schema_summary(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.design").await?;
    Ok(ApiResponse::success(
        form_schema_summary(&state, form_id, form.schema_version, &form.schema).await?,
    ))
}

pub async fn get_form_field_usage(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.design").await?;
    let input = schema_insight_input(&form);
    Ok(ApiResponse::success(form_field_usage(&state, &input).await?))
}

pub async fn get_form_field_dependencies(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.design").await?;
    let input = schema_insight_input(&form);
    Ok(ApiResponse::success(form_field_dependencies(&state, &input).await?))
}

pub async fn list_form_schema_versions(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.design").await?;
    let items = FormSchemaVersionResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, form_id, version, schema, detail_layout, changed_by, change_summary, created_at
            FROM form_schema_versions
            WHERE form_id = $1
            ORDER BY version DESC
        ",
        vec![form_id.into()],
    ))
    .all(&state.db)
    .await?;

    Ok(ApiResponse::success(items))
}

pub async fn get_form_schema_version(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((form_id, version)): Path<(Uuid, i32)>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.design").await?;
    let item = FormSchemaVersionResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, form_id, version, schema, detail_layout, changed_by, change_summary, created_at
            FROM form_schema_versions
            WHERE form_id = $1 AND version = $2
        ",
        vec![form_id.into(), version.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("form schema version not found".to_string()))?;

    Ok(ApiResponse::success(item))
}

pub async fn get_form_permissions(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (_, role, is_bot) =
        require_workspace_access_from_auth(&state, &claims, bot.as_ref().map(|b| &b.0), form.workspace_id).await?;
    let policies = list_form_permission_policies(&state, form.id).await?;
    let mut response = form_permissions_response(form.id, role, is_bot, policies);
    crate::forms::permissions::add_reveal_defaults(&mut response, &form.schema);
    Ok(ApiResponse::success(response))
}

pub async fn update_form_permissions(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<UpdateFormPermissionsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_workspace_access_from_auth(&state, &claims, bot.as_ref().map(|b| &b.0), form.workspace_id).await?;
    ensure_form_permission_manager(&role)?;
    if req.policies.len() > 20 {
        return Err(ApiError::BadRequest(
            "permissions policy update cannot exceed 20 rows".to_string(),
        ));
    }

    let locks = crate::locks::begin(&state.db, form.workspace_id, crate::locks::WsMode::Fence)
        .await?
        .relations(form.project_id)
        .await?
        .forms(&[form.id], true, true)
        .await?;
    let tx = locks.tx();
    let form = find_form_with_conn(tx, form.id).await?;
    let mut updated_subjects = Vec::new();
    for policy in req.policies {
        let subject_type = normalize_permission_subject_type(&policy.subject_type)?;
        let subject_id = normalize_permission_subject_id(&policy.subject_id)?;
        let policy = validate_permission_policy(policy.policy)?;
        // Owned scope compares the record owner (F7). Without an owner field nobody would own a
        // record, so the scope is refused rather than saved as an empty view.
        if crate::forms::permissions::permission_policy_record_scope(&policy) == "owned"
            && crate::forms::relation_v2::owner::definition(&form.schema).is_none()
        {
            return Err(ApiError::bad_request_coded(
                "owner_field_required",
                "owned record scope requires an owner field on the form",
            ));
        }
        let previous = crate::forms::permissions::stored_policy(tx, form.id, &subject_id).await?;
        crate::forms::permissions::ensure_reveal_grants(
            &form.schema,
            &policy,
            previous.as_ref(),
            crate::extensions::automated(is_bot),
        )?;
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                INSERT INTO form_permissions (
                    workspace_id, project_id, form_id, subject_type, subject_id, policy, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, now(), now())
                ON CONFLICT (form_id, subject_type, subject_id)
                DO UPDATE SET policy = EXCLUDED.policy, updated_at = now()
            ",
            vec![
                form.workspace_id.into(),
                form.project_id.into(),
                form.id.into(),
                subject_type.clone().into(),
                subject_id.clone().into(),
                policy.into(),
            ],
        ))
        .await?;
        updated_subjects.push(format!("{subject_type}:{subject_id}"));
    }
    insert_form_event(
        tx,
        &form,
        None,
        "form.permissions.updated",
        if is_bot { None } else { Some(actor_id) },
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({ "form_id": form.id, "updated_subjects": updated_subjects }),
    )
    .await?;
    locks.commit().await?;

    let policies = list_form_permission_policies(&state, form.id).await?;
    let mut response = form_permissions_response(form.id, role, is_bot, policies);
    crate::forms::permissions::add_reveal_defaults(&mut response, &form.schema);
    Ok(ApiResponse::success(response))
}

fn schema_insight_input(form: &FormResponse) -> SchemaInsightInput<'_> {
    SchemaInsightInput {
        form_id: form.id,
        form_key: &form.key,
        schema_version: form.schema_version,
        schema: &form.schema,
        detail_layout: &form.detail_layout,
        title_template: &form.title_template,
    }
}

pub(crate) async fn require_form_action(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    form: &FormResponse,
    action: &str,
) -> Result<(Uuid, String, bool), ApiError> {
    validate_permission_action(action)?;
    let (actor_id, role, is_bot) = require_workspace_access_from_auth(state, claims, bot, form.workspace_id).await?;
    if !form_action_allowed(state, form.id, &role, action).await? {
        return Err(ApiError::Forbidden(format!("form permission denied: {action}")));
    }
    Ok((actor_id, role, is_bot))
}

fn ensure_form_permission_manager(role: &str) -> Result<(), ApiError> {
    if role_is_form_admin(role) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            "only workspace owners and admins can manage form permissions".to_string(),
        ))
    }
}

/// Applies field read permissions to a record before it leaves the API: denied values are
/// stripped, the title is rendered again from readable fields only, signature audit entries of
/// denied fields leave `source`, and relation snapshots of restricted target forms lose their title.
/// [`filter_record_response_values`] and the secret markers the reader may see.
async fn present_record(
    reader: crate::forms::relation_v2::Reader<'_>,
    state: &AppState,
    record: RecordResponse,
    policy: &RecordReadPolicy,
) -> Result<RecordResponse, ApiError> {
    let mut records = present_records(reader, state, vec![record], policy).await?;
    records.pop().ok_or(ApiError::Internal)
}

/// [`present_record`] for records of one form, with one batched marker query.
async fn present_records(
    reader: crate::forms::relation_v2::Reader<'_>,
    state: &AppState,
    records: Vec<RecordResponse>,
    policy: &RecordReadPolicy,
) -> Result<Vec<RecordResponse>, ApiError> {
    present_records_page(reader, state, records, policy, 0).await
}

async fn present_records_page(
    reader: crate::forms::relation_v2::Reader<'_>,
    state: &AppState,
    records: Vec<RecordResponse>,
    policy: &RecordReadPolicy,
    reverse_offset: u32,
) -> Result<Vec<RecordResponse>, ApiError> {
    let mut records = records;
    if let Some(first) = records.first() {
        let form = find_form(state, first.form_id).await?;
        let declarations = crate::forms::relation_v2::reverses(&state.db, &form).await?;
        for record in &mut records {
            record.owned_by_me = crate::forms::relation_v2::owner::principal(&reader)
                .zip(
                    crate::forms::relation_v2::owner::definition(&form.schema)
                        .and_then(|f| f["key"].as_str())
                        .and_then(|k| record.values.get(k)),
                )
                .is_some_and(|(principal, stored)| &principal == stored);
            filter_record_response_values(record, policy);
            crate::forms::relation_v2::present_page(
                &state.db,
                &reader,
                &form,
                record.id,
                &mut record.values,
                policy.denied_read_fields(),
                &declarations,
                reverse_offset,
            )
            .await?;
        }
    }
    if policy.secret_fields().is_empty() {
        return Ok(records);
    }
    let ids = records.iter().map(|record| record.id).collect::<Vec<_>>();
    let mut markers = crate::forms::secrets::markers::load(&state.db, policy.secret_fields(), &ids).await?;
    for record in &mut records {
        record.secrets = markers.remove(&record.id).unwrap_or_default();
    }
    Ok(records)
}

fn filter_record_response_values(record: &mut RecordResponse, policy: &RecordReadPolicy) {
    record.title = policy.title(record.id, std::mem::take(&mut record.title), &record.values);
    record.values = policy.values(record.values.take());
    record.source = record_source_for_reader(record.source.take(), policy.denied_read_fields());
}

impl<'a> From<&'a FormResponse> for FormReadInput<'a> {
    fn from(form: &'a FormResponse) -> Self {
        FormReadInput {
            id: form.id,
            workspace_id: form.workspace_id,
            project_id: form.project_id,
            title_template: &form.title_template,
            schema: &form.schema,
        }
    }
}

/// Applies field level read permissions to an event before it leaves the API.
///
/// The payload is pruned to what its event type declares in `forms::event_redaction`; source and
/// metadata are pruned to the keys that are generated server side. Anything undeclared is withheld
/// because event payloads carry field values in shapes a key name list cannot enumerate (rendered
/// titles, bare values at the top level, signature audit trails).
fn filter_event_response_values(
    mut event: BusinessEventResponse,
    read_policy: &RecordReadPolicy,
) -> BusinessEventResponse {
    event.payload = redact_event_payload(&event.event_type, event.payload, read_policy);
    event.metadata = redact_event_metadata(event.metadata, read_policy);
    event.source = redact_event_source(event.source, read_policy);
    event
}

pub(crate) async fn ensure_project_actor(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    project_id: Uuid,
) -> Result<(Uuid, Option<Uuid>), ApiError> {
    let project = find_project_workspace(state, project_id).await?;
    let (actor_id, _, is_bot) = require_workspace_access_from_auth(state, claims, bot, project.workspace_id).await?;
    Ok((project.workspace_id, if is_bot { None } else { Some(actor_id) }))
}

async fn find_project_workspace(state: &AppState, project_id: Uuid) -> Result<ProjectWorkspace, ApiError> {
    ProjectWorkspace::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT workspace_id FROM projects WHERE id = $1",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("project not found".to_string()))
}

pub(crate) async fn find_form(state: &AppState, form_id: Uuid) -> Result<FormResponse, ApiError> {
    find_form_with_conn(&state.db, form_id).await
}

pub(crate) async fn find_form_with_conn<C>(db: &C, form_id: Uuid) -> Result<FormResponse, ApiError>
where
    C: ConnectionTrait,
{
    find_form_with_lock(db, form_id, "").await
}

/// Reads the form and locks its row until the transaction ends. Lock order for a schema or
/// permission write: the form row, then the `form_permissions` rows.
pub(crate) async fn find_form_for_update<C>(db: &C, form_id: Uuid) -> Result<FormResponse, ApiError>
where
    C: ConnectionTrait,
{
    find_form_with_lock(db, form_id, " FOR UPDATE").await
}

pub(crate) async fn find_form_with_lock<C>(db: &C, form_id: Uuid, lock: &str) -> Result<FormResponse, ApiError>
where
    C: ConnectionTrait,
{
    let sql = format!(
        "SELECT id, workspace_id, project_id, key, name, description, icon, color, \
                title_template, schema, detail_layout, schema_version, created_by, archived_at, created_at, updated_at \
         FROM project_forms WHERE id = $1{lock}"
    );
    FormResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        &sql,
        vec![form_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::NotFound("form not found".to_string()))
}

pub(crate) async fn find_record(state: &AppState, record_id: Uuid) -> Result<RecordResponse, ApiError> {
    find_record_with_lock(&state.db, record_id, "").await
}

async fn lock_form_record(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record_id: Uuid,
    require_active: bool,
) -> Result<RecordResponse, ApiError> {
    // Schema validation and the record CAS observe one stable form revision. Designer UPDATEs
    // take the conflicting row lock; no parent/schema token is silently refreshed for a draft.
    let locked = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT schema,schema_version,archived_at FROM project_forms WHERE id=$1 FOR SHARE",
            vec![form.id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::NotFound("form not found".into()))?;
    if locked.try_get::<Value>("", "schema")? != form.schema
        || locked.try_get::<i32>("", "schema_version")? != form.schema_version
        || (require_active
            && locked
                .try_get::<Option<platform::timestamp::Timestamp>>("", "archived_at")?
                .is_some())
    {
        return Err(ApiError::VersionConflict("record_version_conflict"));
    }

    let record = find_record_with_lock(tx, record_id, " FOR UPDATE").await?;
    if record.form_id != form.id || (require_active && record.archived_at.is_some()) {
        return Err(ApiError::not_found("record not found"));
    }
    Ok(record)
}

pub(crate) async fn find_record_with_lock<C: ConnectionTrait>(
    db: &C,
    record_id: Uuid,
    lock: &str,
) -> Result<RecordResponse, ApiError> {
    RecordResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
            SELECT id, workspace_id, project_id, form_id, title, values, source,
                   schema_version, created_by, updated_by, archived_at, created_at, updated_at
            FROM form_records
            WHERE id = $1{lock}
        "
        ),
        vec![record_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::NotFound("form record not found".to_string()))
}

async fn find_view(state: &AppState, view_id: Uuid) -> Result<ViewResponse, ApiError> {
    find_view_with_conn(&state.db, view_id).await
}

async fn find_view_with_conn<C>(db: &C, view_id: Uuid) -> Result<ViewResponse, ApiError>
where
    C: ConnectionTrait,
{
    ViewResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, key, name, view_type,
                   config, created_by, archived_at, created_at, updated_at
            FROM form_views
            WHERE id = $1
        ",
        vec![view_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::NotFound("form view not found".to_string()))
}

async fn find_attachment(state: &AppState, attachment_id: Uuid) -> Result<FormAttachmentResponse, ApiError> {
    FormAttachmentResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, record_id, field_id, field_key,
                   file_name, content_type, byte_size, storage_key, url, thumbnail_url,
                   COALESCE(media_metadata, '{}'::jsonb) AS media_metadata, created_by,
                   archived_at, created_at, updated_at
            FROM form_attachments
            WHERE id = $1
        ",
        vec![attachment_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("form attachment not found".to_string()))
}

async fn find_import_mapping_template(
    state: &AppState,
    template_id: Uuid,
) -> Result<FormImportMappingTemplateResponse, ApiError> {
    find_import_mapping_template_with_conn(&state.db, template_id).await
}

async fn find_import_mapping_template_with_conn<C>(
    db: &C,
    template_id: Uuid,
) -> Result<FormImportMappingTemplateResponse, ApiError>
where
    C: ConnectionTrait,
{
    FormImportMappingTemplateResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, name, header_signature,
                   headers, selections, transforms, shared, created_by,
                   archived_at, created_at, updated_at
            FROM form_import_mapping_templates
            WHERE id = $1
        ",
        vec![template_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::NotFound("import mapping template not found".to_string()))
}

async fn find_import_job(state: &AppState, job_id: Uuid) -> Result<FormImportJobResponse, ApiError> {
    FormImportJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, status, input - 'write_credential' AS input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_import_jobs
            WHERE id = $1
        ",
        vec![job_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("import job not found".to_string()))
}

async fn find_export_job(state: &AppState, job_id: Uuid) -> Result<FormExportJobResponse, ApiError> {
    FormExportJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, status, input - 'relation_reader' AS input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_export_jobs
            WHERE id = $1
        ",
        vec![job_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("export job not found".to_string()))
}

async fn find_attachment_package_job(
    state: &AppState,
    job_id: Uuid,
) -> Result<FormAttachmentPackageJobResponse, ApiError> {
    FormAttachmentPackageJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, status, input - 'relation_reader' AS input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_attachment_package_jobs
            WHERE id = $1
        ",
        vec![job_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("attachment package job not found".to_string()))
}

type HmacSha256 = Hmac<Sha256>;

fn sign_attachment_download(secret: &str, attachment_id: Uuid, expires: i64) -> Result<String, ApiError> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| ApiError::Internal)?;
    mac.update(format!("{attachment_id}:{expires}").as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right.iter())
        .fold(0_u8, |diff, (left, right)| diff | (left ^ right))
        == 0
}

fn normalize_optional_idempotency_key(value: Option<String>) -> Result<Option<String>, ApiError> {
    match value {
        Some(value) => {
            let value = value.trim().to_string();
            if value.is_empty() {
                return Err(ApiError::BadRequest("idempotency_key cannot be empty".to_string()));
            }
            if value.len() > 255 {
                return Err(ApiError::BadRequest(
                    "idempotency_key cannot exceed 255 characters".to_string(),
                ));
            }
            Ok(Some(value))
        }
        None => Ok(None),
    }
}

pub(crate) async fn find_idempotent_record<C: ConnectionTrait>(
    db: &C,
    form: &FormResponse,
    idempotency_key: Option<&str>,
    expected_event_type: &str,
) -> Result<Option<RecordResponse>, ApiError> {
    let Some(idempotency_key) = idempotency_key else {
        return Ok(None);
    };
    let receipt = IdempotencyReceiptRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT event_type, aggregate_id
            FROM business_events
            WHERE workspace_id = $1 AND idempotency_key = $2
            ORDER BY created_at ASC
            LIMIT 1
        ",
        vec![form.workspace_id.into(), idempotency_key.to_string().into()],
    ))
    .one(db)
    .await?;
    let Some(receipt) = receipt else {
        return Ok(None);
    };
    if receipt.event_type != expected_event_type {
        return Err(ApiError::Conflict(format!(
            "idempotency key already used for {}",
            receipt.event_type
        )));
    }
    let record_id = Uuid::from_str(&receipt.aggregate_id)
        .map_err(|_| ApiError::Conflict("idempotency receipt does not reference a form record".to_string()))?;
    let record = find_record_with_lock(db, record_id, "").await?;
    if record.form_id != form.id {
        return Err(ApiError::Conflict(
            "idempotency key already used for another form".to_string(),
        ));
    }
    Ok(Some(record))
}

#[derive(Debug, Clone, Copy)]
enum EventScope {
    Form {
        project_id: Uuid,
        form_id: Uuid,
        /// Set when the actor's record scope is `owned`: form level events stay visible, record
        /// events are restricted to records the actor created.
        owned_by: Option<Uuid>,
    },
    Record {
        project_id: Uuid,
        record_id: Uuid,
    },
}

/// Restricts a form scoped event listing to records the actor created. Events that carry no record
/// (form and view lifecycle events) stay visible because they expose no record data.
const OWNED_RECORD_EVENT_SQL: &str = r"
    (metadata->>'record_id' IS NULL
     OR EXISTS (
        SELECT 1
          FROM form_records owned_record
         WHERE owned_record.form_id = $FORM_ID
           AND owned_record.owner_principal = jsonb_build_object('kind','user','id',$ACTOR_ID::uuid)
           AND owned_record.id::text = metadata->>'record_id'
     ))
";

/// Binds `OWNED_RECORD_EVENT_SQL` to concrete placeholder positions. Only code generated
/// placeholder numbers are interpolated; the form id and actor id stay bound values.
fn owned_record_event_predicate(form_id_idx: usize, actor_id_idx: usize) -> String {
    OWNED_RECORD_EVENT_SQL
        .replace("$FORM_ID", &format!("${form_id_idx}"))
        .replace("$ACTOR_ID", &format!("${actor_id_idx}"))
}

/// Translate an event listing scope into bound where clauses.
///
/// A form scope with `owned_by` set also restricts record events to the actor's own records, which
/// the record scoped listing enforces through `ensure_record_scope_allows_owner`.
fn push_event_scope_filters(
    scope: EventScope,
    where_parts: &mut Vec<String>,
    values: &mut Vec<sea_orm::Value>,
    idx: &mut usize,
) {
    match scope {
        EventScope::Form {
            project_id,
            form_id,
            owned_by,
        } => {
            where_parts.push(format!("project_id = ${idx}"));
            values.push(project_id.into());
            *idx += 1;
            where_parts.push(format!("metadata->>'form_id' = ${idx}"));
            values.push(form_id.to_string().into());
            *idx += 1;
            if let Some(actor_id) = owned_by {
                where_parts.push(owned_record_event_predicate(*idx, *idx + 1));
                values.push(form_id.into());
                values.push(actor_id.into());
                *idx += 2;
            }
        }
        EventScope::Record { project_id, record_id } => {
            where_parts.push(format!("project_id = ${idx}"));
            values.push(project_id.into());
            *idx += 1;
            where_parts.push(format!("aggregate_id = ${idx}"));
            values.push(record_id.to_string().into());
            *idx += 1;
        }
    }
}

async fn list_business_events(
    form: &FormResponse,
    reader: &crate::forms::relation_v2::Reader<'_>,
    state: &AppState,
    scope: EventScope,
    query: ListEventsQuery,
    read_policy: &RecordReadPolicy,
) -> Result<Json<ApiResponse<PaginatedData<BusinessEventResponse>>>, ApiError> {
    if let Some(event_type) = query.event_type.as_deref() {
        normalize_event_type(event_type)?;
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * per_page;
    let mut where_parts = Vec::new();
    let mut values = Vec::new();
    let mut idx = 1;

    push_event_scope_filters(scope, &mut where_parts, &mut values, &mut idx);

    if let Some(event_type) = query.event_type {
        where_parts.push(format!("event_type = ${idx}"));
        values.push(normalize_event_type(&event_type)?.into());
        idx += 1;
    }

    let where_sql = format!("WHERE {}", where_parts.join(" AND "));
    let total = count_query(
        &state.db,
        &format!("SELECT COUNT(*)::bigint AS count FROM business_events {where_sql}"),
        values.clone(),
    )
    .await?;

    values.push(per_page.into());
    values.push(offset.into());
    let sql = format!(
        r"
            SELECT id, workspace_id, project_id, event_type, aggregate_type, aggregate_id,
                   actor_id, source, payload, metadata, correlation_id, causation_id,
                   idempotency_key, created_at
            FROM business_events
            {where_sql}
            ORDER BY created_at DESC
            LIMIT ${idx} OFFSET ${}
        ",
        idx + 1
    );
    let items =
        BusinessEventResponse::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, &sql, values))
            .all(&state.db)
            .await?;
    let keys = crate::forms::event_redaction::historical_relation_keys(&state.db, form).await?;
    let mut visible = Vec::with_capacity(items.len());
    for mut event in items {
        crate::forms::event_redaction::filter_relation_history(
            &state.db,
            form,
            reader,
            &keys,
            &event.event_type,
            &mut event.payload,
        )
        .await?;
        visible.push(filter_event_response_values(event, read_policy));
    }
    let items = visible;
    Ok(ApiResponse::success(PaginatedData {
        items,
        total,
        page,
        per_page,
        total_pages: total_pages(total, per_page),
    }))
}

pub(crate) async fn insert_form_event<C>(
    db: &C,
    form: &FormResponse,
    record_id: Option<Uuid>,
    event_type: &str,
    actor_id: Option<Uuid>,
    source: Value,
    payload: Value,
) -> Result<(), ApiError>
where
    C: ConnectionTrait,
{
    insert_form_event_with_idempotency(db, form, record_id, event_type, actor_id, source, payload, None).await
}

pub(crate) async fn insert_form_event_with_idempotency<C>(
    db: &C,
    form: &FormResponse,
    record_id: Option<Uuid>,
    event_type: &str,
    actor_id: Option<Uuid>,
    source: Value,
    payload: Value,
    idempotency_key: Option<String>,
) -> Result<(), ApiError>
where
    C: ConnectionTrait,
{
    // A created record changed every field it has a value for; an update says which fields it changed.
    let changed_fields = (event_type == "form.record.created").then(|| {
        payload
            .get("values")
            .and_then(Value::as_object)
            .map(|values| values.keys().cloned().collect())
            .unwrap_or_default()
    });
    insert_form_event_with_changes(
        db,
        form,
        record_id,
        event_type,
        actor_id,
        source,
        payload,
        idempotency_key,
        changed_fields,
    )
    .await
}

/// [`insert_form_event_with_idempotency`] with the keys of the changed fields given. The four
/// record events a webhook can subscribe to (`form.record.created|updated|archived|restored`) also
/// get the `event_dispatch` row the event dispatcher delivers from; the keys travel in the event's
/// metadata and are what a receiver is told, never the values.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert_form_event_with_changes<C>(
    db: &C,
    form: &FormResponse,
    record_id: Option<Uuid>,
    event_type: &str,
    actor_id: Option<Uuid>,
    source: Value,
    payload: Value,
    idempotency_key: Option<String>,
    changed_fields: Option<Vec<String>>,
) -> Result<(), ApiError>
where
    C: ConnectionTrait,
{
    let aggregate_id = record_id.unwrap_or(form.id).to_string();
    let aggregate_type = if record_id.is_some() {
        format!("form.{}", form.key)
    } else {
        "form".to_string()
    };

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            INSERT INTO form_events (
                id, workspace_id, project_id, form_id, record_id, event_type,
                actor_id, source, payload, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now())
        ",
        vec![
            Uuid::new_v4().into(),
            form.workspace_id.into(),
            form.project_id.into(),
            form.id.into(),
            record_id.into(),
            event_type.to_string().into(),
            actor_id.into(),
            source.clone().into(),
            payload.clone().into(),
        ],
    ))
    .await?;
    let mut metadata = json!({
        "form_id": form.id,
        "form_key": form.key,
        "record_id": record_id
    });
    if let (Some(mut fields), Some(object)) = (changed_fields, metadata.as_object_mut()) {
        // A secret changed without a trace in `values`: its key is named, never its value.
        if let Some(changes) = payload.get("secret_changes").and_then(Value::as_array) {
            fields.extend(
                changes
                    .iter()
                    .filter_map(|change| change.get("key")?.as_str().map(str::to_owned)),
            );
            fields.sort();
            fields.dedup();
        }
        object.insert("changed_fields".to_string(), json!(fields));
    }
    let event_id = insert_business_event(
        db,
        BusinessEventInput {
            workspace_id: form.workspace_id,
            project_id: Some(form.project_id),
            event_type: event_type.to_string(),
            aggregate_type: aggregate_type.clone(),
            aggregate_id: aggregate_id.clone(),
            actor_id,
            source,
            payload: payload.clone(),
            metadata,
            correlation_id: None,
            causation_id: None,
            idempotency_key: idempotency_key.clone(),
        },
    )
    .await?;
    if crate::forms::event_redaction::is_delivered_form_event(event_type) {
        crate::flow::repository::insert_event_dispatch(
            db,
            event_id,
            form.workspace_id,
            event_type,
            crate::config::runtime().flow.dispatch_max_attempts,
        )
        .await?;
    }
    if form.key == "print_job" && event_type == "form.record.created" {
        insert_business_event(
            db,
            BusinessEventInput {
                workspace_id: form.workspace_id,
                project_id: Some(form.project_id),
                event_type: "print_job.created".to_string(),
                aggregate_type,
                aggregate_id,
                actor_id,
                source: json!({
                    "type": "system",
                    "origin_event": event_type
                }),
                payload,
                metadata: json!({
                    "form_id": form.id,
                    "form_key": form.key,
                    "record_id": record_id,
                    "derived_from": event_type
                }),
                correlation_id: None,
                causation_id: None,
                idempotency_key: idempotency_key.map(|key| format!("{key}:print_job.created")),
            },
        )
        .await?;
    }
    Ok(())
}

/// The keys whose value differs between two `{field_key: value}` maps, in key order.
pub(crate) fn changed_field_keys(before: &Value, after: &Value) -> Vec<String> {
    let empty = serde_json::Map::new();
    let before = before.as_object().unwrap_or(&empty);
    let after = after.as_object().unwrap_or(&empty);
    let mut keys: Vec<String> = after
        .iter()
        .filter(|(key, value)| before.get(*key) != Some(*value))
        .map(|(key, _)| key.clone())
        .chain(before.keys().filter(|key| !after.contains_key(*key)).cloned())
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

pub(crate) async fn insert_schema_version<C>(
    db: &C,
    form: &FormResponse,
    changed_by: Option<Uuid>,
    change_summary: &str,
) -> Result<(), ApiError>
where
    C: ConnectionTrait,
{
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            INSERT INTO form_schema_versions (
                form_id, version, schema, detail_layout, changed_by, change_summary, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, now())
            ON CONFLICT (form_id, version) DO UPDATE
            SET schema = EXCLUDED.schema,
                detail_layout = EXCLUDED.detail_layout,
                changed_by = EXCLUDED.changed_by,
                change_summary = EXCLUDED.change_summary
        ",
        vec![
            form.id.into(),
            form.schema_version.into(),
            form.schema.clone().into(),
            form.detail_layout.clone().into(),
            changed_by.into(),
            change_summary.to_string().into(),
        ],
    ))
    .await?;
    Ok(())
}

async fn count_query(db: &impl ConnectionTrait, sql: &str, values: Vec<sea_orm::Value>) -> Result<i64, ApiError> {
    db.query_one(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .await?
        .ok_or_else(|| ApiError::Internal)?
        .try_get::<i64>("", "count")
        .map_err(ApiError::from)
}

async fn duplicate_form_views(
    tx: &DatabaseTransaction,
    source_form: &FormResponse,
    duplicated_form: &FormResponse,
    created_by: Option<Uuid>,
) -> Result<i64, ApiError> {
    let views = ViewResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, key, name, view_type,
                   config, created_by, archived_at, created_at, updated_at
            FROM form_views
            WHERE form_id = $1
              AND archived_at IS NULL
              AND (
                  COALESCE(config->>'visibility', 'shared') <> 'private'
                  OR created_by = $2
              )
            ORDER BY created_at ASC
        ",
        // Other people's private views stay with them: copying one would hand it to the caller.
        vec![source_form.id.into(), created_by.into()],
    ))
    .all(tx)
    .await?;
    for view in &views {
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                INSERT INTO form_views (
                    id, workspace_id, project_id, form_id, key, name, view_type,
                    config, created_by, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now(), now())
            ",
            vec![
                Uuid::new_v4().into(),
                duplicated_form.workspace_id.into(),
                duplicated_form.project_id.into(),
                duplicated_form.id.into(),
                view.key.clone().into(),
                view.name.clone().into(),
                view.view_type.clone().into(),
                view.config.clone().into(),
                created_by.into(),
            ],
        ))
        .await?;
    }
    i64::try_from(views.len()).map_err(|_| ApiError::Internal)
}

async fn next_duplicate_form_key(state: &AppState, project_id: Uuid, source_key: &str) -> Result<String, ApiError> {
    let base = normalize_key(&format!("{source_key}_copy")).map_err(ApiError::BadRequest)?;
    if !form_key_exists(state, project_id, &base).await? {
        return Ok(base);
    }
    for suffix in 2..1000 {
        let candidate = format!("{base}_{suffix}");
        if !form_key_exists(state, project_id, &candidate).await? {
            return Ok(candidate);
        }
    }
    Err(ApiError::BadRequest(
        "could not allocate a duplicate form key".to_string(),
    ))
}

async fn ensure_form_key_available(state: &AppState, project_id: Uuid, key: &str) -> Result<(), ApiError> {
    if form_key_exists(state, project_id, key).await? {
        Err(form_key_taken())
    } else {
        Ok(())
    }
}

async fn form_key_exists(state: &AppState, project_id: Uuid, key: &str) -> Result<bool, ApiError> {
    Ok(count_query(
        &state.db,
        "SELECT COUNT(*)::bigint AS count FROM project_forms WHERE project_id = $1 AND key = $2",
        vec![project_id.into(), key.to_string().into()],
    )
    .await?
        > 0)
}

fn required_trimmed(value: &str, field: &str) -> Result<String, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ApiError::BadRequest(format!("{field} is required")));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn ensure_json_object(value: Value, field: &str) -> Result<Value, ApiError> {
    if value.is_object() {
        Ok(value)
    } else {
        Err(ApiError::BadRequest(format!("{field} must be a JSON object")))
    }
}

fn normalize_view_type(raw: &str) -> Result<String, ApiError> {
    match raw.trim() {
        "grid" | "detail" | "kanban" | "calendar" | "card" | "timeline" | "pivot" | "gantt" => {
            Ok(raw.trim().to_string())
        }
        _ => Err(ApiError::BadRequest("unsupported view_type".to_string())),
    }
}

fn config_marks_default(config: &Value) -> bool {
    config.get("is_default").and_then(Value::as_bool).unwrap_or(false)
}

fn normalize_view_config(value: Value) -> Result<Value, ApiError> {
    let mut config = ensure_json_object(value, "config")?;
    let visibility = match config
        .get("visibility")
        .and_then(Value::as_str)
        .unwrap_or("shared")
        .trim()
    {
        "" | "shared" => "shared",
        "private" => "private",
        _ => {
            return Err(ApiError::BadRequest(
                "view config visibility must be shared or private".to_string(),
            ));
        }
    };
    if let Some(object) = config.as_object_mut() {
        object.insert("visibility".to_string(), Value::String(visibility.to_string()));
    }
    Ok(config)
}

fn view_config_is_private(config: &Value) -> bool {
    config
        .get("visibility")
        .and_then(Value::as_str)
        .is_some_and(|value| value.trim() == "private")
}

/// Who a saved view is for, read from `config.visibility` (absent means shared).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewAudience {
    /// Only the creator can list, read, change or delete it.
    Private,
    /// Everyone who can view the form's records sees it.
    Shared,
}

fn view_audience(config: &Value) -> ViewAudience {
    if view_config_is_private(config) {
        ViewAudience::Private
    } else {
        ViewAudience::Shared
    }
}

/// The form action a view write needs once the caller is known to be able to view the form.
///
/// A personal view (private and not the default) is a reading aid, so anyone who can view the
/// records may keep one. Anything other people will see — a shared view, or the form's default —
/// is form design.
fn view_write_action(audience: ViewAudience, marks_default: bool) -> &'static str {
    if audience == ViewAudience::Private && !marks_default {
        "form.view"
    } else {
        "form.design"
    }
}

/// Rejects private view configs that cannot work: a default view is chosen for everyone, and a
/// private view needs an owning user (bot writes carry no `created_by`).
fn ensure_private_view_shape(audience: ViewAudience, marks_default: bool, is_bot: bool) -> Result<(), ApiError> {
    if audience != ViewAudience::Private {
        return Ok(());
    }
    if marks_default {
        return Err(ApiError::BadRequest(
            "a private view cannot be the default view".to_string(),
        ));
    }
    if is_bot {
        return Err(ApiError::BadRequest(
            "a private view needs a user owner; bots can only write shared views".to_string(),
        ));
    }
    Ok(())
}

/// A private view does not exist for anyone but its creator. Answering "not found" rather than
/// "forbidden" keeps other people's personal views from being probed by id.
fn ensure_view_readable(view: &ViewResponse, actor_id: Uuid, is_bot: bool) -> Result<(), ApiError> {
    if view_audience(&view.config) == ViewAudience::Shared || (!is_bot && view.created_by == Some(actor_id)) {
        return Ok(());
    }
    Err(ApiError::NotFound("form view not found".to_string()))
}

async fn ensure_view_write_allowed(
    state: &AppState,
    form: &FormResponse,
    role: &str,
    action: &str,
) -> Result<(), ApiError> {
    if action == "form.view" || form_action_allowed(state, form.id, role, action).await? {
        return Ok(());
    }
    Err(ApiError::Forbidden(format!("form permission denied: {action}")))
}

/// Archives the private views a removed workspace member created in that workspace. They are
/// visible to their creator alone, so once the creator has left nobody can see, use or clean them
/// up. Soft, like every view delete; shared views stay with the team.
pub(crate) async fn archive_departed_member_private_views(
    tx: &DatabaseTransaction,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<(), ApiError> {
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            UPDATE form_views
            SET archived_at = now(), updated_at = now()
            WHERE workspace_id = $1
              AND created_by = $2
              AND archived_at IS NULL
              AND config->>'visibility' = 'private'
        ",
        vec![workspace_id.into(), user_id.into()],
    ))
    .await?;
    Ok(())
}

async fn clear_default_form_views(
    tx: &DatabaseTransaction,
    form_id: Uuid,
    except_view_id: Option<Uuid>,
) -> Result<(), ApiError> {
    let mut sql = r"
        UPDATE form_views
        SET config = jsonb_set(config, '{is_default}', 'false'::jsonb, true),
            updated_at = now()
        WHERE form_id = $1
          AND archived_at IS NULL
    "
    .to_string();
    let mut values = vec![form_id.into()];
    if let Some(view_id) = except_view_id {
        sql.push_str(" AND id <> $2");
        values.push(view_id.into());
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, &sql, values))
        .await?;
    Ok(())
}

fn normalize_aggregate(raw: &str) -> Result<String, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sum" | "avg" | "min" | "max" | "count" => Ok(raw.trim().to_ascii_lowercase()),
        _ => Err(ApiError::BadRequest("unsupported aggregate".to_string())),
    }
}

fn normalize_event_type(raw: &str) -> Result<String, ApiError> {
    let event_type = raw.trim().to_ascii_lowercase();
    if event_type.is_empty() || event_type.len() > 160 {
        return Err(ApiError::BadRequest("invalid event_type".to_string()));
    }
    if !event_type.split('.').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && part.chars().next().is_some_and(|first| first.is_ascii_lowercase())
    }) {
        return Err(ApiError::BadRequest("invalid event_type".to_string()));
    }
    Ok(event_type)
}

/// The stored title of a record: the single-pass renderer with every field readable.
pub(crate) fn render_title(template: &str, record_id: Uuid, values: &Value) -> String {
    render_record_title(template, record_id, values, &BTreeSet::new())
}

fn total_pages(total: i64, per_page: i64) -> i64 {
    if total == 0 {
        0
    } else {
        total / per_page + i64::from(total % per_page != 0)
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests;

/// The generic record link endpoint against a real `PostgreSQL` server.
///
/// The endpoint used to require the parent form to declare a field named after the link's
/// `relation_key`, which rejected the shipped restaurant scenario: its `order` form keeps no child
/// table field because the `order_line` form holds the parent id. Only a real database shows that
/// the link is now written, that a declared field is still honoured, and that the tenant, target and
/// permission checks the same code path carries were not relaxed with it.
///
/// Set `SYLVODE_TEST_DATABASE_URL` to a maintenance connection string, for example
/// `postgres://user:pw@127.0.0.1:5432/postgres`. Without it these tests report that they were
/// skipped instead of pretending to pass.
#[cfg(test)]
#[allow(clippy::indexing_slicing)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]
mod record_link_database_tests;

/// Personal ("only me") views: who may write them, and that nobody but the creator ever sees one.
/// DB-backed like `record_link_database_tests`; skipped when `SYLVODE_TEST_DATABASE_URL` is unset.
#[cfg(test)]
#[allow(clippy::indexing_slicing)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]
mod form_view_database_tests;

/// `record_ids` on the shared exporter: one readable row, one out-of-scope row, a missing id and
/// a denied field. Skipped when `SYLVODE_TEST_DATABASE_URL` is unset.
#[cfg(test)]
#[allow(clippy::indexing_slicing)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]
mod record_export_database_tests;
