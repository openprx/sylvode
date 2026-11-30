use super::{
    ATTACHMENT_PACKAGE_JOB_RETENTION_HOURS, ApiError, ApiResponse, AppState, BTreeMap, BTreeSet, BotAuthContext,
    ConnectionTrait, CreateAttachmentPackageJobRequest, CreateExportJobRequest, CreateImportJobRequest,
    CreateRecordRequest, DbBackend, Duration, ExportAttachmentPackageQuery, ExportColumnResponse,
    ExportRecordRowResponse, ExportRecordsPolicyResponse, ExportRecordsQuery, ExportRecordsResponse, Extension,
    FieldType, FormAttachmentPackageJobResponse, FormAttachmentResponse, FormExportJobResponse, FormField,
    FormImportJobResponse, FormImportMappingTemplateResponse, FormResponse, FromQueryResult, HeaderName, HeaderValue,
    ImportMappingTemplateConfig, ImportRecordInput, ImportRecordPreviewRow, ImportRecordsFileRequest,
    ImportRecordsPreviewResponse, ImportRecordsRequest, ImportRecordsResponse, IntoResponse, Json, JwtClaims,
    ListImportMappingTemplatesQuery, MAX_IMPORT_FILE_BYTES, ObjectStorage, Outlet, OutletRule, Path, Query,
    ReaderContext, RecordIdRow, RecordQueryConfig, RecordReadPolicy, RecordResponse, Response, RulePolicy,
    SaveImportMappingTemplateRequest, State, Statement, Timestamp, TransactionTrait, Uuid, Value, ViewResponse,
    WorkingFilter, Writer, ZipEntry, add_form_job_worker_context, append_record_filter_expression_sql,
    append_record_scope_sql, apply_defaults, attachment_package_artifact_key, attachment_package_job_result_string,
    build_records_csv_localized, build_stored_zip, calculate_values, caller, create_export_job_input,
    create_import_job_input, create_record_for_form, denied_read_field_keys, ensure_field_write_policy_allows,
    ensure_json_object, ensure_read_only_untouched, ensure_view_readable, export_columns_for_reader,
    export_columns_from_config, export_field_text, export_id_sql, export_ids_in_scope, export_locale,
    export_record_ids, export_records_format, export_records_include_archived, export_records_limit,
    export_records_query_from_job, export_records_scope, export_rows_for_reader, export_title_header, field_outlet,
    field_type, find_attachment_package_job, find_export_job, find_form, find_import_job, find_import_mapping_template,
    find_import_mapping_template_with_conn, find_schema_field, find_view, form_job_requester, form_job_worker_context,
    header, import_rows_from_file_text, insert_form_event, intersect_export_keys, json, json_string_array,
    normalize_import_mapping_template_request, normalize_optional_idempotency_key, parse_fields, present_records,
    record_filter_expression_from_config, record_sort_sql, render_title, require_form_action, role_is_form_admin,
    run_field_validator_hooks, run_formula_hooks, sanitize_file_stem, sanitize_zip_file_name,
    server_owned_upload_file_name, signature_objects, validate_create_report, working_filter, write_context,
};
use crate::middleware::write_credential::WriteCredential;

pub async fn export_form_records(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<ExportRecordsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    let mut response = export_records_for_form(&state, &form, actor_id, &role, is_bot, &query).await?;
    super::job_relations::export(
        &state,
        &form,
        &crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
        &mut response,
        is_bot || role_is_form_admin(&role),
        false,
        export_locale(query.locale.as_deref()),
    )
    .await?;
    Ok(ApiResponse::success(response))
}

pub async fn list_form_export_jobs(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    let mut values: Vec<sea_orm::Value> = vec![form_id.into()];
    let owner_filter = job_listing_owner_filter(actor_id, &role, is_bot, &mut values);
    let jobs = FormExportJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
            SELECT id, workspace_id, project_id, form_id, status, input - 'relation_reader' AS input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_export_jobs
            WHERE form_id = $1{owner_filter}
            ORDER BY created_at DESC
            LIMIT 100
        "
        ),
        values,
    ))
    .all(&state.db)
    .await?;
    let jobs = jobs
        .into_iter()
        .map(|mut job| {
            job.result = summarize_job_result(job.result);
            job
        })
        .collect::<Vec<_>>();
    Ok(ApiResponse::success(jobs))
}

pub async fn get_form_export_job(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(job_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let mut job = find_export_job(&state, job_id).await?;
    let form = find_form(&state, job.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    ensure_can_read_job_result(form_job_requester(&job.input, job.created_by), actor_id, &role)?;
    if job.status == "completed"
        && let Some(raw) = job.result.take()
    {
        let mut result = serde_json::from_value(raw).map_err(|_| ApiError::Internal)?;
        super::job_relations::export(
            &state,
            &form,
            &crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
            &mut result,
            is_bot || role_is_form_admin(&role),
            true,
            export_locale(job.input.get("locale").and_then(Value::as_str)),
        )
        .await?;
        job.result = Some(json!(result));
    }
    Ok(ApiResponse::success(job))
}

pub async fn create_form_export_job(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<CreateExportJobRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    let mut input = add_form_job_worker_context(create_export_job_input(&req)?, actor_id, &role, is_bot)?;
    capture_plugin_reader(&mut input)?;
    let query = export_records_query_from_job(req)?;
    // A secret column named explicitly is refused before the job row exists.
    let fields = parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
    export_column_keys(&state, form.id, &fields, &query, actor_id).await?;
    let job_id = insert_export_job(&state, &form, actor_id, is_bot, input).await?;
    let job = find_export_job(&state, job_id).await?;
    spawn_form_export_job(state.clone(), form, actor_id, role, is_bot, job_id, query);
    Ok(ApiResponse::success(job))
}

fn spawn_form_export_job(
    state: AppState,
    form: FormResponse,
    actor_id: Uuid,
    role: String,
    is_bot: bool,
    job_id: Uuid,
    query: ExportRecordsQuery,
) {
    tokio::spawn(async move {
        if let Err(error) = run_form_export_job(state, form, actor_id, role, is_bot, job_id, query).await {
            tracing::warn!(job_id = %job_id, error = %error, "form export job failed before status update");
        }
    });
}

// Read jobs run in a new task and may be reclaimed after restart. Carry the authorized
// installation scope in server-owned job input, hidden from all API responses.
fn capture_plugin_reader(input: &mut Value) -> Result<(), ApiError> {
    if crate::extensions::current().is_some() {
        let credential = WriteCredential::current()?;
        if !matches!(credential, WriteCredential::Plugin { .. }) {
            return Err(ApiError::forbidden("missing plugin scope"));
        }
        input
            .as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert("relation_reader".into(), json!(credential));
    }
    Ok(())
}

async fn with_job_reader<T>(
    state: &AppState,
    sql: &str,
    id: Uuid,
    future: impl std::future::Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(DbBackend::Postgres, sql, [id.into()]))
        .await?
        .ok_or(ApiError::Internal)?;
    let Some(raw) = row.try_get::<Option<Value>>("", "reader")? else {
        return future.await;
    };
    let credential: WriteCredential = serde_json::from_value(raw).map_err(|_| ApiError::Internal)?;
    if !matches!(credential, WriteCredential::Plugin { .. }) {
        return Err(ApiError::Internal);
    }
    credential.scope(future).await
}

async fn run_form_export_job(
    state: AppState,
    form: FormResponse,
    actor_id: Uuid,
    role: String,
    is_bot: bool,
    job_id: Uuid,
    query: ExportRecordsQuery,
) -> Result<(), ApiError> {
    if !claim_export_job_running(&state, job_id).await? {
        return Ok(());
    }
    let export_result = match with_job_reader(
        &state,
        "SELECT input->'relation_reader' AS reader FROM form_export_jobs WHERE id=$1",
        job_id,
        export_records_for_form(&state, &form, actor_id, &role, is_bot, &query),
    )
    .await
    {
        Ok(result) => serde_json::to_value(result).map_err(|_| ApiError::Internal),
        Err(error) => Err(error),
    };
    match export_result {
        Ok(result) => {
            update_export_job_completed(&state, job_id, result).await?;
        }
        Err(error) => {
            update_export_job_failed(&state, job_id, error.to_string()).await?;
        }
    }
    Ok(())
}

async fn export_records_for_form(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    query: &ExportRecordsQuery,
) -> Result<ExportRecordsResponse, ApiError> {
    let fields = parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
    let denied_read_fields = denied_read_field_keys(state, form.id, role).await?;
    let export_scope = export_records_scope(query.scope.as_deref())?;
    let include_archived = export_records_include_archived(
        query.include_archived.unwrap_or(false),
        is_bot || role_is_form_admin(role),
    )?;
    let row_limit = export_records_limit(query.limit)?;
    let selected_keys = export_column_keys(state, form.id, &fields, query, actor_id)
        .await?
        .into_iter()
        .filter(|key| !denied_read_fields.contains(key))
        .collect::<Vec<_>>();
    let filter_view = if export_scope == "view" { query.view_id } else { None };
    let view_query = record_query_config_from_view(
        state,
        form.id,
        filter_view,
        actor_id,
        working_filter(query.filter.as_deref())?,
    )
    .await?;
    let selected_fields = selected_keys
        .iter()
        .map(|key| find_schema_field(&fields, key))
        .collect::<Result<Vec<_>, _>>()?;
    let columns = selected_fields
        .iter()
        .map(|field| ExportColumnResponse {
            key: field.key.clone(),
            label: field.label.clone(),
            numeric: field_type(&field.field_type).is_some_and(FieldType::numeric),
        })
        .collect::<Vec<_>>();

    let mut values: Vec<sea_orm::Value> = vec![form.id.into()];
    let mut joins = Vec::new();
    let mut where_parts = vec!["form_records.form_id = $1".to_string()];
    if !include_archived {
        where_parts.push("form_records.archived_at IS NULL".to_string());
    }
    let mut next_idx = 2;
    append_record_scope_sql(
        state,
        form.id,
        role,
        actor_id,
        &mut where_parts,
        &mut values,
        &mut next_idx,
    )
    .await?;
    let read_policy = ReaderContext::new(role).policy(&state.db, form.into()).await?;
    let read_guard = read_policy.query_guard();
    append_record_filter_expression_sql(
        crate::forms::record_query::relation_filter_authorizer(
            &state.db,
            crate::forms::relation_v2::Reader::console(role, actor_id, is_bot)?,
            form,
        ),
        &fields,
        read_guard,
        view_query.filter_expression.as_ref(),
        &mut where_parts,
        &mut values,
        &mut next_idx,
    )
    .await?;
    // Ids the caller cannot read never match: the scope clause above stays, and this only
    // intersects it. A missing id is omitted, not reported.
    let requested_ids = export_record_ids(query.record_ids.as_deref())?;
    if let Some(ids) = requested_ids.clone()
        && let Some(predicate) = export_id_sql(Some(ids.as_slice()), next_idx)
    {
        where_parts.push(predicate);
        if !ids.is_empty() {
            values.push(ids.into());
            next_idx += 1;
        }
    }
    let (sort_join, order_by, sort_value) = record_sort_sql(view_query.sort.as_deref(), &fields, read_guard, next_idx)?;
    if let Some(join) = sort_join {
        joins.push(join);
        if let Some(value) = sort_value {
            values.push(value.into());
        }
    }
    values.push(row_limit.into());
    let limit_idx = values.len();
    let join_sql = if joins.is_empty() {
        String::new()
    } else {
        format!(" {}", joins.join(" "))
    };
    let where_sql = where_parts.join(" AND ");

    let records = RecordResponse::find_by_statement(Statement::from_sql_and_values(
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
                LIMIT ${limit_idx}
            "
        ),
        values,
    ))
    .all(&state.db)
    .await?;

    let locale = export_locale(query.locale.as_deref());
    let rows = records
        .iter()
        .map(|record| {
            let readable_values = read_policy.values(record.values.clone());
            let mut values = BTreeMap::new();
            for field in &selected_fields {
                let display = readable_values
                    .get(&field.key)
                    .map(|value| export_field_text(&field.field_type, value, locale))
                    .unwrap_or_default();
                values.insert(field.key.clone(), display);
            }
            ExportRecordRowResponse {
                record_id: record.id,
                title: read_policy.title(record.id, record.title.clone(), &record.values),
                values,
            }
        })
        .collect::<Vec<_>>();
    let in_scope = rows.iter().map(|row| row.record_id).collect::<Vec<_>>();
    let allowed = export_ids_in_scope(requested_ids.as_deref(), &in_scope);
    let columns = export_columns_for_reader(columns, &denied_read_fields);
    let rows = export_rows_for_reader(rows, &allowed, &columns);
    let format = export_records_format(query.format.as_deref())?;
    let csv = (format == "csv").then(|| build_records_csv_localized(&columns, &rows, export_title_header(locale)));
    let extension = if format == "json" { "json" } else { "csv" };
    let row_count = rows.len();

    Ok(ExportRecordsResponse {
        form_id: form.id,
        format: format.to_string(),
        file_name: format!("{}_records.{extension}", sanitize_file_stem(&form.key)),
        export_policy: ExportRecordsPolicyResponse {
            scope: export_scope.to_string(),
            view_id: query.view_id,
            include_archived,
            row_limit,
            row_count,
            truncated: i64::try_from(row_count).unwrap_or(i64::MAX) >= row_limit,
        },
        columns,
        rows,
        csv,
    })
}

pub async fn export_form_attachment_package(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<ExportAttachmentPackageQuery>,
) -> Result<Response, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    let package = build_attachment_package_for_form(&state, &form, actor_id, &role, query.view_id).await?;
    attachment_package_response(
        &package.file_name,
        package.attachment_count,
        package.binary_file_count,
        package.zip,
    )
}

/// Names of the attachment-package count headers (ADR-0020 D3), sent on every package download.
const ATTACHMENT_COUNT_HEADER: HeaderName = HeaderName::from_static("x-sylvode-attachment-count");
const ATTACHMENT_FILE_COUNT_HEADER: HeaderName = HeaderName::from_static("x-sylvode-attachment-file-count");

/// The ZIP download response shared by the synchronous export and the package-job download.
fn attachment_package_response(
    file_name: &str,
    attachment_count: impl std::fmt::Display,
    binary_file_count: impl std::fmt::Display,
    zip: Vec<u8>,
) -> Result<Response, ApiError> {
    let content_disposition =
        HeaderValue::from_str(&format!("attachment; filename=\"{file_name}\"")).map_err(|_| ApiError::Internal)?;
    let attachment_count = HeaderValue::from_str(&attachment_count.to_string()).map_err(|_| ApiError::Internal)?;
    let binary_file_count = HeaderValue::from_str(&binary_file_count.to_string()).map_err(|_| ApiError::Internal)?;

    let mut response = zip.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    headers.insert(header::CONTENT_DISPOSITION, content_disposition);
    headers.insert(ATTACHMENT_COUNT_HEADER, attachment_count);
    headers.insert(ATTACHMENT_FILE_COUNT_HEADER, binary_file_count);
    Ok(response)
}

pub async fn list_form_attachment_package_jobs(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    let mut values: Vec<sea_orm::Value> = vec![form_id.into()];
    let owner_filter = job_listing_owner_filter(actor_id, &role, is_bot, &mut values);
    let jobs = FormAttachmentPackageJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
            SELECT id, workspace_id, project_id, form_id, status, input - 'relation_reader' AS input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_attachment_package_jobs
            WHERE form_id = $1{owner_filter}
            ORDER BY created_at DESC
            LIMIT 100
        "
        ),
        values,
    ))
    .all(&state.db)
    .await?;
    let jobs = jobs
        .into_iter()
        .map(|mut job| {
            job.result = summarize_job_result(job.result);
            job
        })
        .collect::<Vec<_>>();
    Ok(ApiResponse::success(jobs))
}

pub async fn get_form_attachment_package_job(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(job_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let job = find_attachment_package_job(&state, job_id).await?;
    let form = find_form(&state, job.form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    ensure_can_read_job_result(form_job_requester(&job.input, job.created_by), actor_id, &role)?;
    Ok(ApiResponse::success(job))
}

pub async fn download_form_attachment_package_job(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(job_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let job = find_attachment_package_job(&state, job_id).await?;
    let form = find_form(&state, job.form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    ensure_can_read_job_result(form_job_requester(&job.input, job.created_by), actor_id, &role)?;
    if job.status != "completed" {
        return Err(ApiError::BadRequest(
            "attachment package job is not completed".to_string(),
        ));
    }
    let result = job
        .result
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("attachment package job result is missing".to_string()))?;
    let stored_file_name = attachment_package_job_result_string(result, "stored_file_name")?;
    let file_name = attachment_package_job_result_string(result, "file_name")?;
    let expires_at = attachment_package_job_result_string(result, "expires_at")?;
    let expires_at = platform::timestamp::Timestamp::parse_rfc3339(&expires_at)
        .map_err(|_| ApiError::BadRequest("attachment package job expiry is invalid".to_string()))?;
    let artifact_key = attachment_package_artifact_key(&stored_file_name);
    let object_storage = ObjectStorage::from_runtime_config()?;
    if Timestamp::now() > expires_at {
        let _ = object_storage.delete(&artifact_key).await;
        return Err(ApiError::BadRequest(
            "attachment package job artifact expired".to_string(),
        ));
    }

    let zip = object_storage
        .get(&artifact_key)
        .await
        .map_err(|_| ApiError::NotFound("attachment package job artifact not found".to_string()))?;
    let attachment_count = result
        .get("attachment_count")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let binary_file_count = result
        .get("binary_file_count")
        .and_then(Value::as_u64)
        .unwrap_or_default();

    attachment_package_response(&file_name, attachment_count, binary_file_count, zip)
}

pub async fn create_form_attachment_package_job(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<CreateAttachmentPackageJobRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.export").await?;
    let mut input = add_form_job_worker_context(
        serde_json::to_value(&req).map_err(|_| ApiError::Internal)?,
        actor_id,
        &role,
        is_bot,
    )?;
    capture_plugin_reader(&mut input)?;
    let query = ExportAttachmentPackageQuery { view_id: req.view_id };
    let job_id = insert_attachment_package_job(&state, &form, actor_id, is_bot, input).await?;
    let job = find_attachment_package_job(&state, job_id).await?;
    spawn_form_attachment_package_job(state.clone(), form, actor_id, role, job_id, query);
    Ok(ApiResponse::success(job))
}

fn spawn_form_attachment_package_job(
    state: AppState,
    form: FormResponse,
    actor_id: Uuid,
    role: String,
    job_id: Uuid,
    query: ExportAttachmentPackageQuery,
) {
    tokio::spawn(async move {
        if let Err(error) = run_form_attachment_package_job(state, form, actor_id, role, job_id, query).await {
            tracing::warn!(job_id = %job_id, error = %error, "form attachment package job failed before status update");
        }
    });
}

async fn run_form_attachment_package_job(
    state: AppState,
    form: FormResponse,
    actor_id: Uuid,
    role: String,
    job_id: Uuid,
    query: ExportAttachmentPackageQuery,
) -> Result<(), ApiError> {
    if !claim_attachment_package_job_running(&state, job_id).await? {
        return Ok(());
    }
    let package_result = match with_job_reader(
        &state,
        "SELECT input->'relation_reader' AS reader FROM form_attachment_package_jobs WHERE id=$1",
        job_id,
        build_attachment_package_for_form(&state, &form, actor_id, &role, query.view_id),
    )
    .await
    {
        Ok(package) => write_attachment_package_artifact(job_id, package).await,
        Err(error) => Err(error),
    };
    match package_result {
        Ok(result) => {
            update_attachment_package_job_completed(&state, job_id, result).await?;
        }
        Err(error) => {
            update_attachment_package_job_failed(&state, job_id, error.to_string()).await?;
        }
    }
    Ok(())
}

async fn build_attachment_package_for_form(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    view_id: Option<Uuid>,
) -> Result<AttachmentPackageArtifact, ApiError> {
    let fields = parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
    let denied_read_fields = denied_read_field_keys(state, form.id, role).await?;
    let read_policy = ReaderContext::new(role).policy(&state.db, form.into()).await?;
    let record_ids =
        visible_form_record_ids_for_export(state, form, &fields, &read_policy, actor_id, role, view_id).await?;
    let attachments = form_attachments_for_package(state, form.id, Some(&record_ids), &denied_read_fields).await?;
    let (entries, binary_file_count) = attachment_package_entries(form, view_id, &attachments).await?;
    let zip = build_stored_zip(&entries)?;
    let file_name = format!("{}_attachments.zip", sanitize_file_stem(&form.key));
    Ok(AttachmentPackageArtifact {
        file_name,
        zip,
        attachment_count: attachments.len(),
        binary_file_count,
    })
}

pub async fn preview_import_form_records(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<ImportRecordsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    let previews = preview_import_rows(&state, &form, actor_id, &role, is_bot, &req.rows).await?;
    Ok(ApiResponse::success(import_preview_response(&form, previews)))
}

pub async fn import_form_records(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<ImportRecordsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    Ok(ApiResponse::success(
        Box::pin(import_form_record_rows(&state, &form, actor_id, &role, is_bot, req)).await?,
    ))
}

pub async fn preview_import_form_records_from_file(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<ImportRecordsFileRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    let import_req = import_records_request_from_uploaded_file(&state, &form, req, actor_id, &role, is_bot).await?;
    let previews = preview_import_rows(&state, &form, actor_id, &role, is_bot, &import_req.rows).await?;
    Ok(ApiResponse::success(import_preview_response(&form, previews)))
}

pub async fn import_form_records_from_file(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<ImportRecordsFileRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    let import_req = import_records_request_from_uploaded_file(&state, &form, req, actor_id, &role, is_bot).await?;
    Ok(ApiResponse::success(
        Box::pin(import_form_record_rows(
            &state, &form, actor_id, &role, is_bot, import_req,
        ))
        .await?,
    ))
}

pub async fn list_form_import_mapping_templates(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<ListImportMappingTemplatesQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    let can_view_all = is_bot || role_is_form_admin(&role);
    let mut values: Vec<sea_orm::Value> = vec![form.id.into(), actor_id.into(), can_view_all.into()];
    let mut where_parts = vec![
        "form_id = $1".to_string(),
        "archived_at IS NULL".to_string(),
        "(shared = true OR created_by = $2 OR $3 = true)".to_string(),
    ];
    if let Some(signature) = query
        .header_signature
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        values.push(signature.to_string().into());
        where_parts.push(format!("header_signature = ${}", values.len()));
    }
    let where_sql = where_parts.join(" AND ");
    let items = FormImportMappingTemplateResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
                SELECT id, workspace_id, project_id, form_id, name, header_signature,
                       headers, selections, transforms, shared, created_by,
                       archived_at, created_at, updated_at
                FROM form_import_mapping_templates
                WHERE {where_sql}
                ORDER BY updated_at DESC
                LIMIT 100
            "
        ),
        values,
    ))
    .all(&state.db)
    .await?;
    Ok(ApiResponse::success(items))
}

pub async fn save_form_import_mapping_template(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<SaveImportMappingTemplateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    let fields = parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
    let normalized = normalize_import_mapping_template_request(req, &fields)?;
    let tx = state.db.begin().await?;
    let template_id = if let Some(template_id) = normalized.id {
        let existing = find_import_mapping_template_with_conn(&tx, template_id).await?;
        if existing.form_id != form.id {
            return Err(ApiError::BadRequest("template_id does not belong to form".to_string()));
        }
        ensure_can_manage_import_mapping_template(&existing, actor_id, &role, is_bot)?;
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_import_mapping_templates
                SET name = $1, header_signature = $2, headers = $3, selections = $4,
                    transforms = $5, shared = $6, updated_at = now()
                WHERE id = $7
            ",
            vec![
                normalized.name.into(),
                normalized.header_signature.into(),
                normalized.headers.into(),
                normalized.selections.into(),
                normalized.transforms.into(),
                normalized.shared.into(),
                template_id.into(),
            ],
        ))
        .await?;
        template_id
    } else {
        let template_id = Uuid::new_v4();
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                INSERT INTO form_import_mapping_templates (
                    id, workspace_id, project_id, form_id, name, header_signature,
                    headers, selections, transforms, shared, created_by, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, now(), now())
            ",
            vec![
                template_id.into(),
                form.workspace_id.into(),
                form.project_id.into(),
                form.id.into(),
                normalized.name.into(),
                normalized.header_signature.into(),
                normalized.headers.into(),
                normalized.selections.into(),
                normalized.transforms.into(),
                normalized.shared.into(),
                if is_bot { None::<Uuid> } else { Some(actor_id) }.into(),
            ],
        ))
        .await?;
        template_id
    };
    let template = find_import_mapping_template_with_conn(&tx, template_id).await?;
    insert_form_event(
        &tx,
        &form,
        None,
        "form.import_mapping_template.saved",
        if is_bot { None } else { Some(actor_id) },
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({
            "template_id": template.id,
            "header_signature": template.header_signature,
            "shared": template.shared
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::success(template))
}

pub async fn delete_form_import_mapping_template(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(template_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let template = find_import_mapping_template(&state, template_id).await?;
    if template.archived_at.is_some() {
        return Err(ApiError::NotFound("import mapping template not found".to_string()));
    }
    let form = find_form(&state, template.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    ensure_can_manage_import_mapping_template(&template, actor_id, &role, is_bot)?;
    let tx = state.db.begin().await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_import_mapping_templates SET archived_at = now(), updated_at = now() WHERE id = $1",
        vec![template_id.into()],
    ))
    .await?;
    insert_form_event(
        &tx,
        &form,
        None,
        "form.import_mapping_template.archived",
        if is_bot { None } else { Some(actor_id) },
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({
            "template_id": template.id,
            "header_signature": template.header_signature,
            "shared": template.shared
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::success(json!({ "id": template_id })))
}

pub async fn list_form_import_jobs(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    let mut values: Vec<sea_orm::Value> = vec![form_id.into()];
    let owner_filter = job_listing_owner_filter(actor_id, &role, is_bot, &mut values);
    let jobs = FormImportJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
            SELECT id, workspace_id, project_id, form_id, status, input - 'write_credential' AS input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_import_jobs
            WHERE form_id = $1{owner_filter}
            ORDER BY created_at DESC
            LIMIT 100
        "
        ),
        values,
    ))
    .all(&state.db)
    .await?;
    let historical = crate::forms::event_redaction::historical_relation_keys(&state.db, &form).await?;
    let jobs = jobs
        .into_iter()
        .map(|mut job| {
            super::job_relations::remove_keys(job.input.get_mut("rows"), "values", &historical);
            job.result = summarize_job_result(job.result);
            job
        })
        .collect::<Vec<_>>();
    Ok(ApiResponse::success(jobs))
}

pub async fn get_form_import_job(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(job_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let mut job = find_import_job(&state, job_id).await?;
    let form = find_form(&state, job.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    ensure_can_read_job_result(form_job_requester(&job.input, job.created_by), actor_id, &role)?;
    super::job_relations::import_result(
        &state,
        &form,
        &crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
        &mut job.input,
        job.result.as_mut(),
    )
    .await?;
    Ok(ApiResponse::success(job))
}

pub async fn create_form_import_job(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<CreateImportJobRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    // A secret column is refused before any job row or input is stored.
    match &req.rows {
        Some(rows) if !rows.is_empty() => {
            crate::forms::secrets::lift::ensure_rows_importable(&form.schema, rows.iter().map(|row| &row.values))?;
        }
        _ => ensure_import_file_has_no_secret_column(&state, &form, &req, actor_id, &role, is_bot).await?,
    }
    let credential = WriteCredential::current()?;
    let mut input = add_form_job_worker_context(create_import_job_input(&req)?, actor_id, &role, is_bot)?;
    input
        .as_object_mut()
        .ok_or(ApiError::Internal)?
        .insert("write_credential".into(), json!(credential));
    let job_id = insert_import_job(&state, &form, actor_id, is_bot, input).await?;
    let job = find_import_job(&state, job_id).await?;
    spawn_form_import_job(state.clone(), form, actor_id, role, is_bot, job_id, req, credential);
    Ok(ApiResponse::success(job))
}

fn spawn_form_import_job(
    state: AppState,
    form: FormResponse,
    actor_id: Uuid,
    role: String,
    is_bot: bool,
    job_id: Uuid,
    req: CreateImportJobRequest,
    credential: WriteCredential,
) {
    tokio::spawn(async move {
        if let Err(error) = credential
            .scope(Box::pin(run_form_import_job(
                state, form, actor_id, role, is_bot, job_id, req,
            )))
            .await
        {
            tracing::warn!(job_id = %job_id, error = %error, "form import job failed before status update");
        }
    });
}

async fn run_form_import_job(
    state: AppState,
    form: FormResponse,
    actor_id: Uuid,
    role: String,
    is_bot: bool,
    job_id: Uuid,
    req: CreateImportJobRequest,
) -> Result<(), ApiError> {
    if !claim_import_job_running(&state, job_id).await? {
        return Ok(());
    }
    let import_req_result = async {
        signature_objects::authorize_form_action(&state.db, &form, actor_id, &role, is_bot, "record.create").await?;
        import_records_request_from_job(&state, &form, req, actor_id, &role, is_bot).await
    }
    .await;
    let import_result = match import_req_result {
        Ok(import_req) => match Box::pin(import_form_record_rows(
            &state, &form, actor_id, &role, is_bot, import_req,
        ))
        .await
        {
            Ok(mut result) => {
                for record in &mut result.records {
                    crate::forms::relation_v2::strip(&form.schema, &mut record.values);
                    if let Some(values) = record.values.as_object_mut() {
                        values.retain(|key, _| {
                            form.schema
                                .get("fields")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                                .any(|f| f["key"] == key.as_str())
                        });
                    }
                }
                serde_json::to_value(result).map_err(|_| ApiError::Internal)
            }
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    match import_result {
        Ok(result) => {
            update_import_job_completed(&state, job_id, result).await?;
        }
        Err(error) => {
            update_import_job_failed(&state, job_id, error.to_string()).await?;
        }
    }
    Ok(())
}

/// Upper bound for worker parallelism and its derived form-job page size.
pub const MAX_WORKER_CONCURRENCY: u16 = 64;

pub async fn process_pending_form_jobs_from_worker(state: AppState, concurrency: usize) -> Result<usize, ApiError> {
    let workers = concurrency.clamp(1, usize::from(MAX_WORKER_CONCURRENCY));
    let limit = workers
        .checked_mul(3)
        .and_then(|size| i64::try_from(size).ok())
        .ok_or(ApiError::Internal)?;
    let mut processed = 0;
    processed += Box::pin(process_pending_form_import_jobs_from_worker(&state, limit)).await?;
    processed += process_pending_form_export_jobs_from_worker(&state, limit).await?;
    processed += Box::pin(process_pending_form_attachment_package_jobs_from_worker(&state, limit)).await?;
    processed += cleanup_expired_attachment_package_artifacts_from_worker(&state, limit).await?;
    processed += Box::pin(signature_objects::run_tick(&state)).await?;
    Ok(processed)
}

async fn process_pending_form_import_jobs_from_worker(state: &AppState, limit: i64) -> Result<usize, ApiError> {
    let jobs = FormImportJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, status, input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_import_jobs
            WHERE status = 'queued'
            ORDER BY created_at
            LIMIT $1
        ",
        vec![limit.into()],
    ))
    .all(&state.db)
    .await?;
    let mut processed = 0;
    for job in jobs {
        if Box::pin(process_form_import_job_from_worker(state, job)).await? {
            processed += 1;
        }
    }
    Ok(processed)
}

async fn process_form_import_job_from_worker(state: &AppState, job: FormImportJobResponse) -> Result<bool, ApiError> {
    let req = match serde_json::from_value::<CreateImportJobRequest>(job.input.clone()) {
        Ok(req) => req,
        Err(error) => {
            return fail_import_job_if_claimed(state, job.id, format!("invalid import job input: {error}")).await;
        }
    };
    let (actor_id, role, is_bot) = match form_job_worker_context(&job.input, job.created_by) {
        Ok(context) => context,
        Err(error) => return fail_import_job_if_claimed(state, job.id, error.to_string()).await,
    };
    let form = match find_form(state, job.form_id).await {
        Ok(form) => form,
        Err(error) => return fail_import_job_if_claimed(state, job.id, error.to_string()).await,
    };
    let Some(credential) = job
        .input
        .get("write_credential")
        .and_then(|value| serde_json::from_value::<WriteCredential>(value.clone()).ok())
        // Only a plugin or site session was issued without JWT expiry. Neither is a user import token.
        .filter(|credential| !matches!(credential, WriteCredential::Session { expires: None, .. }))
    else {
        return fail_import_job_if_claimed(state, job.id, "missing import write credential".into()).await;
    };
    credential
        .scope(Box::pin(run_form_import_job(
            state.clone(),
            form,
            actor_id,
            role,
            is_bot,
            job.id,
            req,
        )))
        .await?;
    Ok(true)
}

async fn process_pending_form_export_jobs_from_worker(state: &AppState, limit: i64) -> Result<usize, ApiError> {
    let jobs = FormExportJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, status, input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_export_jobs
            WHERE status = 'queued'
            ORDER BY created_at
            LIMIT $1
        ",
        vec![limit.into()],
    ))
    .all(&state.db)
    .await?;
    let mut processed = 0;
    for job in jobs {
        if process_form_export_job_from_worker(state, job).await? {
            processed += 1;
        }
    }
    Ok(processed)
}

async fn process_form_export_job_from_worker(state: &AppState, job: FormExportJobResponse) -> Result<bool, ApiError> {
    let req = match serde_json::from_value::<CreateExportJobRequest>(job.input.clone()) {
        Ok(req) => req,
        Err(error) => {
            return fail_export_job_if_claimed(state, job.id, format!("invalid export job input: {error}")).await;
        }
    };
    let query = match export_records_query_from_job(req) {
        Ok(query) => query,
        Err(error) => return fail_export_job_if_claimed(state, job.id, error.to_string()).await,
    };
    let (actor_id, role, is_bot) = match form_job_worker_context(&job.input, job.created_by) {
        Ok(context) => context,
        Err(error) => return fail_export_job_if_claimed(state, job.id, error.to_string()).await,
    };
    let form = match find_form(state, job.form_id).await {
        Ok(form) => form,
        Err(error) => return fail_export_job_if_claimed(state, job.id, error.to_string()).await,
    };
    run_form_export_job(state.clone(), form, actor_id, role, is_bot, job.id, query).await?;
    Ok(true)
}

async fn process_pending_form_attachment_package_jobs_from_worker(
    state: &AppState,
    limit: i64,
) -> Result<usize, ApiError> {
    let jobs = FormAttachmentPackageJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, status, input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_attachment_package_jobs
            WHERE status = 'queued'
            ORDER BY created_at
            LIMIT $1
        ",
        vec![limit.into()],
    ))
    .all(&state.db)
    .await?;
    let mut processed = 0;
    for job in jobs {
        if process_form_attachment_package_job_from_worker(state, job).await? {
            processed += 1;
        }
    }
    Ok(processed)
}

async fn process_form_attachment_package_job_from_worker(
    state: &AppState,
    job: FormAttachmentPackageJobResponse,
) -> Result<bool, ApiError> {
    let req = match serde_json::from_value::<CreateAttachmentPackageJobRequest>(job.input.clone()) {
        Ok(req) => req,
        Err(error) => {
            return fail_attachment_package_job_if_claimed(
                state,
                job.id,
                format!("invalid attachment package job input: {error}"),
            )
            .await;
        }
    };
    let (actor_id, role, _) = match form_job_worker_context(&job.input, job.created_by) {
        Ok(context) => context,
        Err(error) => return fail_attachment_package_job_if_claimed(state, job.id, error.to_string()).await,
    };
    let form = match find_form(state, job.form_id).await {
        Ok(form) => form,
        Err(error) => return fail_attachment_package_job_if_claimed(state, job.id, error.to_string()).await,
    };
    run_form_attachment_package_job(
        state.clone(),
        form,
        actor_id,
        role,
        job.id,
        ExportAttachmentPackageQuery { view_id: req.view_id },
    )
    .await?;
    Ok(true)
}

async fn fail_import_job_if_claimed(state: &AppState, job_id: Uuid, error: String) -> Result<bool, ApiError> {
    if !claim_import_job_running(state, job_id).await? {
        return Ok(false);
    }
    update_import_job_failed(state, job_id, error).await?;
    Ok(true)
}

async fn fail_export_job_if_claimed(state: &AppState, job_id: Uuid, error: String) -> Result<bool, ApiError> {
    if !claim_export_job_running(state, job_id).await? {
        return Ok(false);
    }
    update_export_job_failed(state, job_id, error).await?;
    Ok(true)
}

async fn fail_attachment_package_job_if_claimed(
    state: &AppState,
    job_id: Uuid,
    error: String,
) -> Result<bool, ApiError> {
    if !claim_attachment_package_job_running(state, job_id).await? {
        return Ok(false);
    }
    update_attachment_package_job_failed(state, job_id, error).await?;
    Ok(true)
}

async fn cleanup_expired_attachment_package_artifacts_from_worker(
    state: &AppState,
    limit: i64,
) -> Result<usize, ApiError> {
    let jobs = FormAttachmentPackageJobResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, form_id, status, input, result, error,
                   created_by, started_at, completed_at, created_at, updated_at
            FROM form_attachment_package_jobs
            WHERE status = 'completed'
              AND result IS NOT NULL
              AND result ? 'stored_file_name'
              AND result ? 'expires_at'
              AND NOT (result ? 'artifact_deleted_at')
              AND (result->>'expires_at')::timestamptz <= now()
            ORDER BY completed_at NULLS LAST, created_at
            LIMIT $1
        ",
        vec![limit.into()],
    ))
    .all(&state.db)
    .await?;
    let mut cleaned = 0;
    for job in jobs {
        cleanup_expired_attachment_package_artifact(state, job).await?;
        cleaned += 1;
    }
    Ok(cleaned)
}

async fn cleanup_expired_attachment_package_artifact(
    state: &AppState,
    job: FormAttachmentPackageJobResponse,
) -> Result<(), ApiError> {
    let mut result = job
        .result
        .ok_or_else(|| ApiError::BadRequest("attachment package job result is missing".to_string()))?;
    let stored_file_name = attachment_package_job_result_string(&result, "stored_file_name")?;
    let cleanup_error = ObjectStorage::from_runtime_config()?
        .delete(&attachment_package_artifact_key(&stored_file_name))
        .await
        .err()
        .map(|error| error.to_string());
    let object = result
        .as_object_mut()
        .ok_or_else(|| ApiError::BadRequest("attachment package job result must be an object".to_string()))?;
    object.insert("artifact_deleted_at".to_string(), json!(Timestamp::now()));
    object.insert("artifact_deleted_by".to_string(), json!("worker"));
    if let Some(error) = cleanup_error {
        object.insert("artifact_cleanup_error".to_string(), json!(error));
    } else {
        object.remove("artifact_cleanup_error");
    }
    update_attachment_package_job_result(state, job.id, result).await
}

async fn import_form_record_rows(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    req: ImportRecordsRequest,
) -> Result<ImportRecordsResponse, ApiError> {
    let previews = preview_import_rows(state, form, actor_id, role, is_bot, &req.rows).await?;
    let invalid_rows = previews.iter().filter(|row| !row.valid).count();
    if invalid_rows > 0 {
        return Ok(ImportRecordsResponse {
            form_id: form.id,
            schema_version: form.schema_version,
            total_rows: previews.len(),
            created_count: 0,
            invalid_rows,
            rows: previews,
            records: Vec::new(),
        });
    }

    let mut created = Vec::new();
    let batch_idempotency_key = normalize_optional_idempotency_key(req.idempotency_key)?;
    for (index, row) in req.rows.into_iter().enumerate() {
        let row_number = row.row_number.unwrap_or(index + 1);
        if let Some(source) = &row.source {
            crate::forms::validation::ensure_no_site_origin(source)?;
        }
        let source = row.source.unwrap_or_else(|| {
            json!({
                "type": if is_bot { "bot" } else { "user" },
                "actor_id": actor_id,
                "origin": "import",
                "row_number": row_number
            })
        });
        let row_idempotency_key = normalize_optional_idempotency_key(row.idempotency_key)?.or_else(|| {
            batch_idempotency_key
                .as_ref()
                .map(|key| format!("{key}:row:{row_number}"))
        });
        let record = Box::pin(create_record_for_form(
            state,
            form,
            actor_id,
            role,
            is_bot,
            CreateRecordRequest {
                values: row.values,
                title: row.title,
                source: Some(source),
                idempotency_key: row_idempotency_key,
            },
        ))
        .await?;
        created.push(record);
    }
    let read_policy = ReaderContext::new(role).policy(&state.db, form.into()).await?;
    let created = present_records(
        crate::forms::relation_v2::Reader::console(role, actor_id, is_bot)?,
        state,
        created,
        &read_policy,
    )
    .await?;

    Ok(ImportRecordsResponse {
        form_id: form.id,
        schema_version: form.schema_version,
        total_rows: previews.len(),
        created_count: created.len(),
        invalid_rows: 0,
        rows: previews,
        records: created,
    })
}

async fn export_column_keys(
    state: &AppState,
    form_id: Uuid,
    fields: &[FormField],
    query: &ExportRecordsQuery,
    actor_id: Uuid,
) -> Result<Vec<String>, ApiError> {
    let mut server_keys = Vec::new();
    if let Some(view_id) = query.view_id {
        let view = find_readable_view(state, form_id, view_id, actor_id).await?;
        server_keys.extend(export_columns_from_config(&view.config));
    }
    if server_keys.is_empty() {
        server_keys.extend(
            fields
                .iter()
                .filter(|field| field_outlet(field, Outlet::Export) == OutletRule::Value)
                .take(8)
                .map(|field| field.key.clone()),
        );
    }

    let mut seen = BTreeSet::new();
    let mut projection = Vec::new();
    for key in server_keys {
        let field = find_schema_field(fields, &key)?;
        // A secret stored on a view is dropped. It is not something a caller can add back.
        if field_outlet(field, Outlet::Export) != OutletRule::Value {
            continue;
        }
        if seen.insert(field.key.clone()) {
            projection.push(field.key.clone());
        }
    }

    let narrowed = if let Some(columns) = query.columns.as_deref() {
        let mut wanted = Vec::new();
        for key in columns.split(',').map(str::trim).filter(|value| !value.is_empty()) {
            let field = find_schema_field(fields, key)?;
            // Naming a secret is refused. A non-secret key outside the projection only narrows.
            if field_outlet(field, Outlet::Export) != OutletRule::Value {
                return Err(ApiError::bad_request_coded(
                    "field_not_exportable",
                    "a secret field cannot be exported",
                ));
            }
            wanted.push(field.key.clone());
        }
        Some(wanted)
    } else {
        None
    };
    Ok(intersect_export_keys(&projection, narrowed.as_deref()))
}

/// Loads a view a caller names by id for reading records or exporting: it must belong to the form,
/// be live, and — when private — belong to the caller.
async fn find_readable_view(
    state: &AppState,
    form_id: Uuid,
    view_id: Uuid,
    actor_id: Uuid,
) -> Result<ViewResponse, ApiError> {
    let view = find_view(state, view_id).await?;
    if view.form_id != form_id {
        return Err(ApiError::BadRequest("view_id does not belong to form".to_string()));
    }
    ensure_view_readable(&view, actor_id, false)?;
    if view.archived_at.is_some() {
        return Err(ApiError::BadRequest("view is archived".to_string()));
    }
    Ok(view)
}

pub(super) async fn record_query_config_from_view(
    state: &AppState,
    form_id: Uuid,
    view_id: Option<Uuid>,
    actor_id: Uuid,
    working: WorkingFilter,
) -> Result<RecordQueryConfig, ApiError> {
    let view = match view_id {
        Some(id) => Some(find_readable_view(state, form_id, id, actor_id).await?),
        None => None,
    };
    let filter_expression = match working {
        WorkingFilter::Saved => view
            .as_ref()
            .map(|view| record_filter_expression_from_config(&view.config))
            .transpose()?
            .flatten(),
        WorkingFilter::Cleared => None,
        WorkingFilter::Replace(expression) => Some(expression),
    };
    let mut config = RecordQueryConfig {
        filter_expression,
        sort: None,
    };
    let Some(view) = view else {
        return Ok(config);
    };
    if let Some(sort) = view.config.get("sort").and_then(Value::as_object)
        && let Some(field) = sort.get("field").and_then(Value::as_str).map(str::trim)
        && !field.is_empty()
    {
        let direction = match sort.get("direction").and_then(Value::as_str) {
            Some("desc") => "desc",
            _ => "asc",
        };
        config.sort = Some(format!("{field}:{direction}"));
    }
    Ok(config)
}

async fn visible_form_record_ids_for_export(
    state: &AppState,
    form: &FormResponse,
    fields: &[FormField],
    read_policy: &RecordReadPolicy,
    actor_id: Uuid,
    role: &str,
    view_id: Option<Uuid>,
) -> Result<Vec<Uuid>, ApiError> {
    let view_query = record_query_config_from_view(state, form.id, view_id, actor_id, WorkingFilter::Saved).await?;
    let mut values: Vec<sea_orm::Value> = vec![form.id.into()];
    let mut joins = Vec::new();
    let mut where_parts = vec![
        "form_records.form_id = $1".to_string(),
        "form_records.archived_at IS NULL".to_string(),
    ];
    let mut next_idx = 2;
    append_record_scope_sql(
        state,
        form.id,
        role,
        actor_id,
        &mut where_parts,
        &mut values,
        &mut next_idx,
    )
    .await?;
    let read_guard = read_policy.query_guard();
    append_record_filter_expression_sql(
        crate::forms::record_query::relation_filter_authorizer(
            &state.db,
            crate::forms::relation_v2::Reader::console(role, actor_id, false)?,
            form,
        ),
        fields,
        read_guard,
        view_query.filter_expression.as_ref(),
        &mut where_parts,
        &mut values,
        &mut next_idx,
    )
    .await?;
    let (sort_join, order_by, sort_value) = record_sort_sql(view_query.sort.as_deref(), fields, read_guard, next_idx)?;
    if let Some(join) = sort_join {
        joins.push(join);
        if let Some(value) = sort_value {
            values.push(value.into());
        }
    }
    values.push(5000_i64.into());
    let limit_idx = values.len();
    let join_sql = if joins.is_empty() {
        String::new()
    } else {
        format!(" {}", joins.join(" "))
    };
    let where_sql = where_parts.join(" AND ");
    let rows = RecordIdRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
                SELECT form_records.id
                FROM form_records
                {join_sql}
                WHERE {where_sql}
                ORDER BY {order_by}
                LIMIT ${limit_idx}
            "
        ),
        values,
    ))
    .all(&state.db)
    .await?;
    Ok(rows.into_iter().map(|row| row.id).collect())
}

async fn form_attachments_for_package(
    state: &AppState,
    form_id: Uuid,
    record_ids: Option<&[Uuid]>,
    denied_read_fields: &BTreeSet<String>,
) -> Result<Vec<FormAttachmentResponse>, ApiError> {
    if record_ids.is_some_and(<[Uuid]>::is_empty) {
        return Ok(Vec::new());
    }

    let mut values: Vec<sea_orm::Value> = vec![form_id.into()];
    let mut where_parts = vec!["form_id = $1".to_string(), "archived_at IS NULL".to_string()];
    let mut idx = 2;
    if let Some(record_ids) = record_ids {
        let placeholders = record_ids
            .iter()
            .map(|record_id| {
                let placeholder = format!("${idx}");
                values.push((*record_id).into());
                idx += 1;
                placeholder
            })
            .collect::<Vec<_>>()
            .join(", ");
        where_parts.push(format!("record_id IN ({placeholders})"));
    }
    if !denied_read_fields.is_empty() {
        let placeholders = denied_read_fields
            .iter()
            .map(|field_key| {
                let placeholder = format!("${idx}");
                values.push(field_key.clone().into());
                idx += 1;
                placeholder
            })
            .collect::<Vec<_>>()
            .join(", ");
        where_parts.push(format!("field_key NOT IN ({placeholders})"));
    }
    values.push(5000_i64.into());
    let limit_idx = values.len();
    let where_sql = where_parts.join(" AND ");

    FormAttachmentResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
                SELECT id, workspace_id, project_id, form_id, record_id, field_id, field_key,
                       file_name, content_type, byte_size, storage_key, url, thumbnail_url,
                       COALESCE(media_metadata, '{{}}'::jsonb) AS media_metadata, created_by,
                       archived_at, created_at, updated_at
                FROM form_attachments
                WHERE {where_sql}
                ORDER BY created_at DESC
                LIMIT ${limit_idx}
            "
        ),
        values,
    ))
    .all(&state.db)
    .await
    .map_err(ApiError::from)
}

async fn attachment_package_entries(
    form: &FormResponse,
    view_id: Option<Uuid>,
    attachments: &[FormAttachmentResponse],
) -> Result<(Vec<ZipEntry>, usize), ApiError> {
    let mut entries = Vec::new();
    let mut manifest_attachments = Vec::new();
    let mut binary_file_count = 0;
    let object_storage = ObjectStorage::from_runtime_config()?;

    for attachment in attachments {
        let safe_name = sanitize_zip_file_name(&attachment.file_name);
        let file_path = format!("files/{}-{safe_name}", attachment.id);
        let link_path = format!("links/{}.url.txt", attachment.id);
        let mut package_path = None;
        let package_status;
        if let Some(upload_file_name) = server_owned_upload_file_name(&attachment.url) {
            if let Ok(data) = object_storage.get(upload_file_name).await {
                entries.push(ZipEntry {
                    path: file_path.clone(),
                    data,
                });
                package_path = Some(file_path);
                package_status = "included";
                binary_file_count += 1;
            } else {
                entries.push(ZipEntry {
                    path: link_path.clone(),
                    data: format!("{}\n", attachment.url).into_bytes(),
                });
                package_path = Some(link_path);
                package_status = "missing_server_file";
            }
        } else if attachment.url.trim().is_empty() {
            package_status = "metadata_only";
        } else {
            entries.push(ZipEntry {
                path: link_path.clone(),
                data: format!("{}\n", attachment.url).into_bytes(),
            });
            package_path = Some(link_path);
            package_status = "external_url";
        }

        manifest_attachments.push(json!({
            "id": attachment.id,
            "record_id": attachment.record_id,
            "field_key": attachment.field_key,
            "file_name": attachment.file_name,
            "content_type": attachment.content_type,
            "byte_size": attachment.byte_size,
            "storage_key": attachment.storage_key,
            "url": attachment.url,
            "thumbnail_url": attachment.thumbnail_url,
            "media_metadata": attachment.media_metadata,
            "package_path": package_path,
            "package_status": package_status,
            "created_at": attachment.created_at,
        }));
    }

    let manifest = json!({
        "bundle_format": "sylvode.form.attachments.package.v1",
        "form_id": form.id,
        "form_key": form.key,
        "view_id": view_id,
        "exported_at": Timestamp::now(),
        "attachment_count": attachments.len(),
        "binary_file_count": binary_file_count,
        "attachments": manifest_attachments,
    });
    entries.insert(
        0,
        ZipEntry {
            path: "manifest.json".to_string(),
            data: serde_json::to_vec_pretty(&manifest).map_err(|_| ApiError::Internal)?,
        },
    );
    Ok((entries, binary_file_count))
}

pub(super) struct AttachmentPackageArtifact {
    pub(super) file_name: String,
    pub(super) zip: Vec<u8>,
    pub(super) attachment_count: usize,
    pub(super) binary_file_count: usize,
}

pub(super) async fn write_attachment_package_artifact(
    job_id: Uuid,
    package: AttachmentPackageArtifact,
) -> Result<Value, ApiError> {
    let object_storage = ObjectStorage::from_runtime_config()?;
    let stored_file_name = format!("{}-{}", Uuid::new_v4(), package.file_name);
    let artifact_storage_key = attachment_package_artifact_key(&stored_file_name);
    let byte_size = package.zip.len();
    let artifact_storage = object_storage.put(&artifact_storage_key, &package.zip).await?;
    let generated_at = Timestamp::now();
    let expires_at = generated_at + Duration::hours(ATTACHMENT_PACKAGE_JOB_RETENTION_HOURS);
    Ok(json!({
        "file_name": package.file_name,
        "stored_file_name": stored_file_name,
        "artifact_storage_key": artifact_storage_key,
        "artifact_storage": artifact_storage,
        "download_url": format!("/api/v1/form-attachment-package-jobs/{job_id}/download"),
        "content_type": "application/zip",
        "byte_size": byte_size,
        "attachment_count": package.attachment_count,
        "binary_file_count": package.binary_file_count,
        "generated_at": generated_at,
        "expires_at": expires_at,
    }))
}

/// Result keys that are safe to expose in a job listing. Everything else (exported rows, rendered
/// CSV, imported records, per row previews) stays out of list responses.
const JOB_RESULT_SUMMARY_KEYS: [&str; 16] = [
    "form_id",
    "format",
    "file_name",
    "export_policy",
    "schema_version",
    "total_rows",
    "created_count",
    "invalid_rows",
    "attachment_count",
    "binary_file_count",
    "byte_size",
    "content_type",
    "download_url",
    "expires_at",
    "stored_file_name",
    "artifact_storage",
];

/// A record link may only point at a record inside the same tenant boundary as its source record.
/// Cross tenant targets are reported as missing so the endpoint cannot be used to probe foreign ids.
pub(super) fn ensure_link_target_scope(
    source_workspace_id: Uuid,
    source_project_id: Uuid,
    target_workspace_id: Uuid,
    target_project_id: Uuid,
) -> Result<(), ApiError> {
    if source_workspace_id == target_workspace_id && source_project_id == target_project_id {
        return Ok(());
    }
    Err(ApiError::NotFound("link target record not found".to_string()))
}

/// Async job results are computed with the creating actor's field and record permissions, so they may
/// only be read back by that actor (or by a form administrator).
/// A job and its result are readable by the principal that requested it and by form admins.
///
/// Bots follow the same rule: a bot resolves to `admin` only when its token carries the `admin`
/// permission, otherwise it reads its own jobs (`requester` from [`form_job_requester`]) only.
pub(super) fn ensure_can_read_job_result(requester: Option<Uuid>, actor_id: Uuid, role: &str) -> Result<(), ApiError> {
    if role_is_form_admin(role) || requester == Some(actor_id) {
        return Ok(());
    }
    Err(ApiError::NotFound("form job not found".to_string()))
}

/// Reduces a job result to its metadata so that listing jobs never ships bulk record data.
pub(super) fn summarize_job_result(result: Option<Value>) -> Option<Value> {
    let result = result?;
    let Some(entries) = result.as_object() else {
        return Some(json!({ "result_omitted": true }));
    };
    let mut summary = serde_json::Map::new();
    let mut omitted = false;
    for (key, value) in entries {
        if JOB_RESULT_SUMMARY_KEYS.contains(&key.as_str()) {
            summary.insert(key.clone(), value.clone());
        } else {
            omitted = true;
        }
    }
    summary.insert("result_omitted".to_string(), json!(omitted));
    Some(Value::Object(summary))
}

/// Restricts a job listing to the jobs the actor requested, unless the actor administers the form.
/// A bot's jobs carry no `created_by`; they are matched through the recorded worker context, the
/// same way [`form_job_requester`] attributes them.
pub(super) fn job_listing_owner_filter(
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    values: &mut Vec<sea_orm::Value>,
) -> String {
    if role_is_form_admin(role) {
        return String::new();
    }
    values.push(actor_id.into());
    let idx = values.len();
    if is_bot {
        format!(
            " AND created_by IS NULL AND input->'worker_context'->>'is_bot' = 'true' \
             AND input->'worker_context'->>'actor_id' = (${idx}::uuid)::text"
        )
    } else {
        format!(" AND created_by = ${idx}")
    }
}

fn ensure_can_manage_import_mapping_template(
    template: &FormImportMappingTemplateResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
) -> Result<(), ApiError> {
    if is_bot || role_is_form_admin(role) || template.created_by == Some(actor_id) {
        return Ok(());
    }
    Err(ApiError::Forbidden("cannot manage import mapping template".to_string()))
}

async fn insert_export_job(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    is_bot: bool,
    input: Value,
) -> Result<Uuid, ApiError> {
    let job_id = Uuid::new_v4();
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                INSERT INTO form_export_jobs (
                    id, workspace_id, project_id, form_id, status, input,
                    created_by, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, 'queued', $5, $6, now(), now())
            ",
            vec![
                job_id.into(),
                form.workspace_id.into(),
                form.project_id.into(),
                form.id.into(),
                input.into(),
                if is_bot { None::<Uuid> } else { Some(actor_id) }.into(),
            ],
        ))
        .await?;
    Ok(job_id)
}

async fn claim_export_job_running(state: &AppState, job_id: Uuid) -> Result<bool, ApiError> {
    let result = state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_export_jobs
                SET status = 'running', started_at = COALESCE(started_at, now()),
                    updated_at = now()
                WHERE id = $1
                  AND status = 'queued'
            ",
            vec![job_id.into()],
        ))
        .await?;
    Ok(result.rows_affected() > 0)
}

async fn update_export_job_completed(state: &AppState, job_id: Uuid, result: Value) -> Result<(), ApiError> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_export_jobs
                SET status = 'completed', result = $1, error = NULL,
                    completed_at = now(), updated_at = now()
                WHERE id = $2
            ",
            vec![result.into(), job_id.into()],
        ))
        .await?;
    Ok(())
}

async fn update_export_job_failed(state: &AppState, job_id: Uuid, error: String) -> Result<(), ApiError> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_export_jobs
                SET status = 'failed', error = $1, completed_at = now(), updated_at = now()
                WHERE id = $2
            ",
            vec![error.into(), job_id.into()],
        ))
        .await?;
    Ok(())
}

async fn insert_attachment_package_job(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    is_bot: bool,
    input: Value,
) -> Result<Uuid, ApiError> {
    let job_id = Uuid::new_v4();
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                INSERT INTO form_attachment_package_jobs (
                    id, workspace_id, project_id, form_id, status, input,
                    created_by, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, 'queued', $5, $6, now(), now())
            ",
            vec![
                job_id.into(),
                form.workspace_id.into(),
                form.project_id.into(),
                form.id.into(),
                input.into(),
                if is_bot { None::<Uuid> } else { Some(actor_id) }.into(),
            ],
        ))
        .await?;
    Ok(job_id)
}

async fn claim_attachment_package_job_running(state: &AppState, job_id: Uuid) -> Result<bool, ApiError> {
    let result = state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_attachment_package_jobs
                SET status = 'running', started_at = COALESCE(started_at, now()),
                    updated_at = now()
                WHERE id = $1
                  AND status = 'queued'
            ",
            vec![job_id.into()],
        ))
        .await?;
    Ok(result.rows_affected() > 0)
}

async fn update_attachment_package_job_completed(
    state: &AppState,
    job_id: Uuid,
    result: Value,
) -> Result<(), ApiError> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_attachment_package_jobs
                SET status = 'completed', result = $1, error = NULL,
                    completed_at = now(), updated_at = now()
                WHERE id = $2
            ",
            vec![result.into(), job_id.into()],
        ))
        .await?;
    Ok(())
}

async fn update_attachment_package_job_result(state: &AppState, job_id: Uuid, result: Value) -> Result<(), ApiError> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_attachment_package_jobs
                SET result = $1, updated_at = now()
                WHERE id = $2
                  AND status = 'completed'
                  AND NOT (COALESCE(result, '{}'::jsonb) ? 'artifact_deleted_at')
            ",
            vec![result.into(), job_id.into()],
        ))
        .await?;
    Ok(())
}

async fn update_attachment_package_job_failed(state: &AppState, job_id: Uuid, error: String) -> Result<(), ApiError> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_attachment_package_jobs
                SET status = 'failed', error = $1, completed_at = now(), updated_at = now()
                WHERE id = $2
            ",
            vec![error.into(), job_id.into()],
        ))
        .await?;
    Ok(())
}

async fn import_records_request_from_job(
    state: &AppState,
    form: &FormResponse,
    req: CreateImportJobRequest,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
) -> Result<ImportRecordsRequest, ApiError> {
    if let Some(rows) = req.rows {
        if rows.is_empty() {
            return Err(ApiError::BadRequest("import rows are required".to_string()));
        }
        return Ok(ImportRecordsRequest {
            rows,
            idempotency_key: req.idempotency_key,
        });
    }
    import_records_request_from_uploaded_file(
        state,
        form,
        ImportRecordsFileRequest {
            file_url: req.file_url,
            upload_url: req.upload_url,
            mapping_template_id: req.mapping_template_id,
            idempotency_key: req.idempotency_key,
        },
        actor_id,
        role,
        is_bot,
    )
    .await
}

/// Reads the import file of a job request far enough to find a mapping to a secret field; any
/// other problem with the file is left to the job, which reports it as before.
async fn ensure_import_file_has_no_secret_column(
    state: &AppState,
    form: &FormResponse,
    req: &CreateImportJobRequest,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
) -> Result<(), ApiError> {
    let file = ImportRecordsFileRequest {
        file_url: req.file_url.clone(),
        upload_url: req.upload_url.clone(),
        mapping_template_id: req.mapping_template_id,
        idempotency_key: None,
    };
    match import_records_request_from_uploaded_file(state, form, file, actor_id, role, is_bot).await {
        Ok(parsed) => {
            crate::forms::secrets::lift::ensure_rows_importable(&form.schema, parsed.rows.iter().map(|row| &row.values))
        }
        Err(
            error @ ApiError::Coded {
                code: "field_not_importable",
                ..
            },
        ) => Err(error),
        Err(_) => Ok(()),
    }
}

async fn insert_import_job(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    is_bot: bool,
    input: Value,
) -> Result<Uuid, ApiError> {
    let job_id = Uuid::new_v4();
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                INSERT INTO form_import_jobs (
                    id, workspace_id, project_id, form_id, status, input,
                    created_by, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, 'queued', $5, $6, now(), now())
            ",
            vec![
                job_id.into(),
                form.workspace_id.into(),
                form.project_id.into(),
                form.id.into(),
                input.into(),
                if is_bot { None::<Uuid> } else { Some(actor_id) }.into(),
            ],
        ))
        .await?;
    Ok(job_id)
}

async fn claim_import_job_running(state: &AppState, job_id: Uuid) -> Result<bool, ApiError> {
    let result = state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_import_jobs
                SET status = 'running', started_at = COALESCE(started_at, now()),
                    updated_at = now()
                WHERE id = $1
                  AND status = 'queued'
            ",
            vec![job_id.into()],
        ))
        .await?;
    Ok(result.rows_affected() > 0)
}

async fn update_import_job_completed(state: &AppState, job_id: Uuid, result: Value) -> Result<(), ApiError> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_import_jobs
                SET status = 'completed', result = $1, error = NULL,
                    completed_at = now(), updated_at = now()
                WHERE id = $2
            ",
            vec![result.into(), job_id.into()],
        ))
        .await?;
    Ok(())
}

async fn update_import_job_failed(state: &AppState, job_id: Uuid, error: String) -> Result<(), ApiError> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                UPDATE form_import_jobs
                SET status = 'failed', error = $1, completed_at = now(), updated_at = now()
                WHERE id = $2
            ",
            vec![error.into(), job_id.into()],
        ))
        .await?;
    Ok(())
}

async fn import_records_request_from_uploaded_file(
    state: &AppState,
    form: &FormResponse,
    req: ImportRecordsFileRequest,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
) -> Result<ImportRecordsRequest, ApiError> {
    if req.mapping_template_id.is_none() {
        return import_records_request_from_uploaded_file_without_mapping(form, req).await;
    }
    let file_url = req
        .file_url
        .or(req.upload_url)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::BadRequest("file_url is required".to_string()))?;
    let file_name = server_owned_upload_file_name(&file_url)
        .ok_or_else(|| ApiError::BadRequest("file_url must reference a server-owned upload".to_string()))?;
    let data = ObjectStorage::from_runtime_config()?
        .get(file_name)
        .await
        .map_err(|_| ApiError::NotFound("import file not found".to_string()))?;
    let mapping = req.mapping_template_id.map(|template_id| async move {
        import_mapping_template_config_for_import(state, form, template_id, actor_id, role, is_bot).await
    });
    let mapping = if let Some(mapping) = mapping {
        Some(mapping.await?)
    } else {
        None
    };
    import_records_request_from_file_data(form, file_url, data, mapping.as_ref(), req.idempotency_key)
}

pub(super) async fn import_records_request_from_uploaded_file_without_mapping(
    form: &FormResponse,
    req: ImportRecordsFileRequest,
) -> Result<ImportRecordsRequest, ApiError> {
    let file_url = req
        .file_url
        .or(req.upload_url)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::BadRequest("file_url is required".to_string()))?;
    let file_name = server_owned_upload_file_name(&file_url)
        .ok_or_else(|| ApiError::BadRequest("file_url must reference a server-owned upload".to_string()))?;
    let data = ObjectStorage::from_runtime_config()?
        .get(file_name)
        .await
        .map_err(|_| ApiError::NotFound("import file not found".to_string()))?;
    import_records_request_from_file_data(form, file_url, data, None, req.idempotency_key)
}

fn import_records_request_from_file_data(
    form: &FormResponse,
    file_url: String,
    data: Vec<u8>,
    mapping: Option<&ImportMappingTemplateConfig>,
    idempotency_key: Option<String>,
) -> Result<ImportRecordsRequest, ApiError> {
    if data.len() > MAX_IMPORT_FILE_BYTES {
        return Err(ApiError::BadRequest("import file must be 2MB or smaller".to_string()));
    }
    let text = String::from_utf8(data)
        .map_err(|_| ApiError::BadRequest("import file must be valid UTF-8 text".to_string()))?;
    let fields = parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
    let rows = import_rows_from_file_text(&fields, &text, &file_url, mapping)?;
    Ok(ImportRecordsRequest { rows, idempotency_key })
}

async fn import_mapping_template_config_for_import(
    state: &AppState,
    form: &FormResponse,
    template_id: Uuid,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
) -> Result<ImportMappingTemplateConfig, ApiError> {
    let template = find_import_mapping_template(state, template_id).await?;
    if template.archived_at.is_some() {
        return Err(ApiError::NotFound("import mapping template not found".to_string()));
    }
    if template.form_id != form.id {
        return Err(ApiError::BadRequest(
            "mapping_template_id does not belong to form".to_string(),
        ));
    }
    if !template.shared && !is_bot && !role_is_form_admin(role) && template.created_by != Some(actor_id) {
        return Err(ApiError::Forbidden(
            "cannot use private import mapping template".to_string(),
        ));
    }
    Ok(ImportMappingTemplateConfig {
        header_signature: template.header_signature,
        headers: json_string_array(&template.headers, "headers")?,
        selections: json_string_array(&template.selections, "selections")?,
        transforms: json_string_array(&template.transforms, "transforms")?,
    })
}

async fn preview_import_rows(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    rows: &[ImportRecordInput],
) -> Result<Vec<ImportRecordPreviewRow>, ApiError> {
    if rows.is_empty() {
        return Err(ApiError::BadRequest("import rows are required".to_string()));
    }
    if rows.len() > 500 {
        return Err(ApiError::BadRequest(
            "import rows cannot exceed 500 per request".to_string(),
        ));
    }
    crate::forms::secrets::lift::ensure_rows_importable(&form.schema, rows.iter().map(|row| &row.values))?;

    let read_policy = ReaderContext::new(role).policy(&state.db, form.into()).await?;
    let mut previews = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let row_number = row.row_number.unwrap_or(index + 1);
        let preview = match preview_import_row(state, form, actor_id, role, is_bot, row).await {
            Ok((title, values)) => ImportRecordPreviewRow {
                row_number,
                valid: true,
                title: Some(read_policy.title(Uuid::new_v4(), title, &values)),
                normalized_values: Some(read_policy.values(values)),
                error: None,
                errors: Vec::new(),
            },
            Err(error) => ImportRecordPreviewRow {
                row_number,
                valid: false,
                title: row.title.clone(),
                normalized_values: None,
                errors: import_row_errors(&error, index),
                error: Some(error.to_string()),
            },
        };
        previews.push(preview);
    }
    Ok(previews)
}

/// The field errors of a refused import row with `row` set (0-based); empty for other refusals.
fn import_row_errors(error: &ApiError, row: usize) -> Vec<Value> {
    let ApiError::Coded {
        code: crate::forms::rules::VALIDATION_FAILED,
        details: Some(details),
        ..
    } = error
    else {
        return Vec::new();
    };
    details
        .get("errors")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let mut item = item.clone();
                    if let Some(object) = item.as_object_mut() {
                        object.insert("row".to_string(), json!(row));
                    }
                    item
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn preview_import_row(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    row: &ImportRecordInput,
) -> Result<(String, Value), ApiError> {
    ensure_field_write_policy_allows(state, form.id, role, &row.values).await?;
    ensure_read_only_untouched(&form.schema, &row.values, None, &BTreeSet::new())?;
    if let Some(source) = row.source.clone() {
        ensure_json_object(source, "source")?;
    }
    let (row_values, defaulted) = apply_defaults(&form.schema, row.values.clone(), &caller(actor_id, role, is_bot))?;
    let mut row_values = row_values;
    crate::forms::relation_v2::strip(&form.schema, &mut row_values);
    let mut values_with_formula = run_formula_hooks(
        state,
        form.workspace_id,
        form.project_id,
        form.id,
        &form.key,
        role,
        row_values,
    )
    .await?;
    let reader = crate::forms::relation_v2::Reader::console(role, actor_id, is_bot)?;
    let relation_plan =
        crate::forms::relation_v2::plan(&state.db, &reader, form, None, &row.values, &values_with_formula).await??;
    let proposed = relation_plan
        .preview(&state.db, &reader, form, None, &mut values_with_formula)
        .await?;
    let calculated = calculate_values(state, form, None, values_with_formula).await?;
    let denied_read_fields = denied_read_field_keys(state, form.id, role).await?;
    let ctx = write_context(
        form,
        None,
        caller(actor_id, role, is_bot),
        Writer::Import,
        denied_read_fields,
    );
    let calculated = crate::extensions::rules::PreparedRules::around(
        state,
        form.workspace_id,
        form.project_id,
        &form.schema,
        validate_create_report(
            &state.db,
            form,
            &ctx,
            calculated,
            &defaulted,
            RulePolicy::Refuse,
            Some(&proposed),
        ),
    )
    .await??
    .map_err(crate::forms::rules::FieldErrors::into_api_error)?
    .values;
    relation_plan.validate_final(&calculated)?;
    run_field_validator_hooks(
        state,
        form.workspace_id,
        form.project_id,
        form.id,
        &form.key,
        &form.schema,
        &calculated,
    )
    .await?;
    let preview_id = Uuid::new_v4();
    let title = row.title.clone().filter(|value| !value.trim().is_empty()).map_or_else(
        || render_title(&form.title_template, preview_id, &calculated),
        crate::forms::read_policy::cap_title,
    );
    Ok((title, calculated))
}

fn import_preview_response(form: &FormResponse, rows: Vec<ImportRecordPreviewRow>) -> ImportRecordsPreviewResponse {
    let valid_rows = rows.iter().filter(|row| row.valid).count();
    let total_rows = rows.len();
    ImportRecordsPreviewResponse {
        form_id: form.id,
        schema_version: form.schema_version,
        total_rows,
        valid_rows,
        invalid_rows: total_rows.saturating_sub(valid_rows),
        rows,
    }
}
