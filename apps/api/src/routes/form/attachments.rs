use super::{
    ApiError, ApiResponse, AppState, AttachmentDownloadQuery, AttachmentSignedDownloadResponse, BTreeSet,
    BotAuthContext, ConnectionTrait, CreateAttachmentRequest, DbBackend, Duration, Extension, FieldType,
    FormAttachmentResponse, FromQueryResult, IntoResponse, Json, JwtClaims, ListAttachmentsQuery, PaginatedData, Path,
    Query, Redirect, State, Statement, Timestamp, TransactionTrait, UploadObjectOwner, Uuid,
    attachment_signed_url_ttl_minutes, constant_time_eq, count_query, ensure_attachment_media, field_type,
    find_attachment, find_form, find_record, insert_form_event, json, normalize_key, parse_fields, require_form_action,
    required_trimmed, resolve_upload_object_owner, sign_attachment_download, total_pages, upload_object_key_from_path,
    validate_attachment_create_policy,
};

/// Object keys an attachment registration would bind to `workspace_id`.
///
/// `storage_key`, `url` and `thumbnail_url` arrive straight from the client and are exactly the
/// columns the upload download check reads back to decide which workspace owns an object. Without
/// this check a member could register an attachment row pointing at another tenant's object and
/// make the download check resolve to their own workspace ("claiming" someone else's file).
pub(super) fn attachment_claimed_object_keys(
    storage_key: &str,
    url: &str,
    thumbnail_url: Option<&str>,
) -> BTreeSet<String> {
    let mut claimed = BTreeSet::new();
    claimed.insert(storage_key.to_string());
    if let Some(object_key) = upload_object_key_from_path(url) {
        claimed.insert(object_key);
    }
    if let Some(object_key) = thumbnail_url.and_then(upload_object_key_from_path) {
        claimed.insert(object_key);
    }
    claimed
}

/// Reject an attachment registration that points at an object another workspace already owns.
async fn ensure_attachment_objects_claimable(
    state: &AppState,
    workspace_id: Uuid,
    storage_key: &str,
    url: &str,
    thumbnail_url: Option<&str>,
) -> Result<(), ApiError> {
    for object_key in attachment_claimed_object_keys(storage_key, url, thumbnail_url) {
        match resolve_upload_object_owner(state, &object_key).await? {
            UploadObjectOwner::Unowned => {}
            UploadObjectOwner::Owned(owner_workspace_id) if owner_workspace_id == workspace_id => {}
            UploadObjectOwner::Owned(_) | UploadObjectOwner::Ambiguous => {
                return Err(ApiError::Forbidden(
                    "attachment references an upload object owned by another workspace".to_string(),
                ));
            }
        }
    }
    Ok(())
}

pub async fn create_form_attachment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<CreateAttachmentRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, _role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.update").await?;
    let field_key = normalize_key(&req.field_key).map_err(ApiError::BadRequest)?;
    let field = parse_fields(&form.schema)
        .map_err(ApiError::BadRequest)?
        .into_iter()
        .find(|field| field.key == field_key)
        .ok_or_else(|| ApiError::BadRequest("field_key does not exist in form schema".to_string()))?;
    if !field_type(&field.field_type).is_some_and(FieldType::holds_files) {
        return Err(ApiError::BadRequest(
            "field_key must reference an attachment or image field".to_string(),
        ));
    }
    if let Some(record_id) = req.record_id {
        let record = find_record(&state, record_id).await?;
        if record.form_id != form.id {
            return Err(ApiError::BadRequest("record_id does not belong to form".to_string()));
        }
    }
    let file_name = required_trimmed(&req.file_name, "file_name")?;
    let storage_key = required_trimmed(&req.storage_key, "storage_key")?;
    let content_type = req.content_type.as_deref().map_or("", str::trim).to_string();
    let url = req.url.as_deref().map_or("", str::trim).to_string();
    let byte_size = req.byte_size.unwrap_or_default();
    if byte_size < 0 {
        return Err(ApiError::BadRequest("byte_size must be non-negative".to_string()));
    }
    validate_attachment_create_policy(&form.schema, &field.key, &file_name, &content_type, byte_size, &url)?;
    ensure_attachment_objects_claimable(
        &state,
        form.workspace_id,
        &storage_key,
        &url,
        req.thumbnail_url.as_deref(),
    )
    .await?;
    let media = ensure_attachment_media(
        &form.schema,
        &field.key,
        &file_name,
        &content_type,
        &url,
        req.thumbnail_url,
    )
    .await?;
    let attachment_id = Uuid::new_v4();
    let created_by = if is_bot { None } else { Some(actor_id) };
    let tx = state.db.begin().await?;

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            INSERT INTO form_attachments (
                id, workspace_id, project_id, form_id, record_id, field_id, field_key,
                file_name, content_type, byte_size, storage_key, url, thumbnail_url, media_metadata, created_by,
                created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, now(), now())
        ",
        vec![
            attachment_id.into(),
            form.workspace_id.into(),
            form.project_id.into(),
            form.id.into(),
            req.record_id.into(),
            field.field_id.into(),
            field.key.into(),
            file_name.into(),
            content_type.into(),
            byte_size.into(),
            storage_key.into(),
            url.into(),
            media.thumbnail_url.into(),
            media.media_metadata.into(),
            created_by.into(),
        ],
    ))
    .await?;
    insert_form_event(
        &tx,
        &form,
        req.record_id,
        "form.attachment.created",
        created_by,
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({ "attachment_id": attachment_id, "field_key": field_key }),
    )
    .await?;
    tx.commit().await?;

    let attachment = find_attachment(&state, attachment_id).await?;
    Ok(ApiResponse::success(attachment))
}

pub async fn list_form_attachments(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<ListAttachmentsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * per_page;
    let mut where_parts = vec!["form_id = $1".to_string()];
    let mut values = vec![form_id.into()];
    let mut idx = 2;
    if !query.include_archived.unwrap_or(false) {
        where_parts.push("archived_at IS NULL".to_string());
    }
    if let Some(record_id) = query.record_id {
        where_parts.push(format!("record_id = ${idx}"));
        values.push(record_id.into());
        idx += 1;
    }
    if let Some(field_key) = query.field_key {
        let field_key = normalize_key(&field_key).map_err(ApiError::BadRequest)?;
        where_parts.push(format!("field_key = ${idx}"));
        values.push(field_key.into());
        idx += 1;
    }
    let where_sql = where_parts.join(" AND ");
    let total = count_query(
        &state.db,
        &format!("SELECT COUNT(*)::bigint AS count FROM form_attachments WHERE {where_sql}"),
        values.clone(),
    )
    .await?;
    values.push(per_page.into());
    values.push(offset.into());
    let items = FormAttachmentResponse::find_by_statement(Statement::from_sql_and_values(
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
                LIMIT ${idx} OFFSET ${}
            ",
            idx + 1
        ),
        values,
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

/// GET /api/v1/form-attachments/:attachment_id - Read one attachment, archived or not, with the
/// form and project it belongs to.
pub async fn get_form_attachment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(attachment_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let attachment = find_attachment(&state, attachment_id).await?;
    let form = find_form(&state, attachment.form_id).await?;
    require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    Ok(ApiResponse::success(attachment))
}

pub async fn create_form_attachment_signed_url(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(attachment_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let attachment = find_attachment(&state, attachment_id).await?;
    if attachment.archived_at.is_some() {
        return Err(ApiError::NotFound("form attachment not found".to_string()));
    }
    let form = find_form(&state, attachment.form_id).await?;
    require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    let ttl_minutes = attachment_signed_url_ttl_minutes(&form.schema, &attachment.field_key);
    let expires_at = Timestamp::now() + Duration::minutes(ttl_minutes);
    let expires = expires_at.unix_timestamp();
    let signature = sign_attachment_download(state.cfg.jwt_secret.expose(), attachment_id, expires)?;
    Ok(ApiResponse::success(AttachmentSignedDownloadResponse {
        url: format!("/api/v1/form-attachments/{attachment_id}/download?expires={expires}&signature={signature}"),
        expires_at,
    }))
}

pub async fn download_signed_form_attachment(
    State(state): State<AppState>,
    Path(attachment_id): Path<Uuid>,
    Query(query): Query<AttachmentDownloadQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let attachment = find_attachment(&state, attachment_id).await?;
    if attachment.archived_at.is_some() {
        return Err(ApiError::NotFound("form attachment not found".to_string()));
    }
    if query.expires < Timestamp::now().unix_timestamp() {
        return Err(ApiError::Unauthorized("attachment download link expired".to_string()));
    }
    let expected = sign_attachment_download(state.cfg.jwt_secret.expose(), attachment_id, query.expires)?;
    if !constant_time_eq(expected.as_bytes(), query.signature.as_bytes()) {
        return Err(ApiError::Unauthorized(
            "invalid attachment download signature".to_string(),
        ));
    }
    if attachment.url.trim().is_empty() {
        return Err(ApiError::NotFound("attachment URL not found".to_string()));
    }
    Ok(Redirect::temporary(&attachment.url))
}

pub async fn archive_form_attachment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(attachment_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let attachment = find_attachment(&state, attachment_id).await?;
    let form = find_form(&state, attachment.form_id).await?;
    let (actor_id, _role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.update").await?;
    let actor_id = if is_bot { None } else { Some(actor_id) };
    let tx = state.db.begin().await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_attachments SET archived_at = COALESCE(archived_at, now()), updated_at = now() WHERE id = $1",
        vec![attachment_id.into()],
    ))
    .await?;
    insert_form_event(
        &tx,
        &form,
        attachment.record_id,
        "form.attachment.archived",
        actor_id,
        json!({ "type": if is_bot { "bot" } else { "user" } }),
        json!({ "attachment_id": attachment_id, "field_key": attachment.field_key }),
    )
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::ok())
}

pub async fn restore_form_attachment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(attachment_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let attachment = find_attachment(&state, attachment_id).await?;
    let form = find_form(&state, attachment.form_id).await?;
    let (actor_id, _role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.update").await?;
    let actor_id = if is_bot { None } else { Some(actor_id) };
    let tx = state.db.begin().await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_attachments SET archived_at = NULL, updated_at = now() WHERE id = $1",
        vec![attachment_id.into()],
    ))
    .await?;
    insert_form_event(
        &tx,
        &form,
        attachment.record_id,
        "form.attachment.restored",
        actor_id,
        json!({ "type": if is_bot { "bot" } else { "user" } }),
        json!({ "attachment_id": attachment_id, "field_key": attachment.field_key }),
    )
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::success(find_attachment(&state, attachment_id).await?))
}
