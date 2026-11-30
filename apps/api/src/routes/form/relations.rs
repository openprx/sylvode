use super::records::{plan_parent_link, prepare_parent, refresh_prepared_parents};
use super::{
    ApiError, ApiResponse, AppState, BotAuthContext, ConnectionTrait, CreateLinkRequest, DbBackend, Extension,
    FromQueryResult, IntoResponse, Json, JwtClaims, LinkResponse, PaginatedData, Path, Query, RelationTargetResponse,
    RelationTargetsQuery, State, Statement, TransactionTrait, Uuid, ensure_json_object,
    ensure_record_scope_allows_owner, find_form, find_link, find_record, insert_form_event, json, lock_form_record,
    normalize_key, normalize_relation_type, normalize_target_type, relation_target_config, require_form_action,
    signature_objects, title_display_value, total_pages, validate_optional_parent_child_relation,
};

pub async fn create_record_link(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Json(req): Json<CreateLinkRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.update").await?;
    ensure_record_scope_allows_owner(
        &state,
        form.id,
        &role,
        actor_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    let target_type = normalize_target_type(&req.target_type)?;
    let relation_type = normalize_relation_type(&req.relation_type)?;
    let relation_key = normalize_key(&req.relation_key).map_err(ApiError::BadRequest)?;
    let metadata = ensure_json_object(req.metadata.unwrap_or_else(|| json!({})), "metadata")?;
    if relation_type == "relation"
        && crate::forms::relation_v2::fields(&form.schema)
            .any(|f| f["key"] == relation_key || metadata.get("relation_field") == f.get("key"))
    {
        return Err(crate::forms::relation_v2::Refusal::NotWritable.error());
    }
    let mut child_target = None;
    let target_id = if target_type == "form_record" {
        let target_record_id = Uuid::parse_str(req.target_id.trim()).map_err(|_| {
            if relation_type == "parent_child" {
                ApiError::BadRequest("target_id must be a form record id".into())
            } else {
                crate::forms::relation_v2::Refusal::NotReadable.error()
            }
        })?;
        if relation_type == "parent_child" {
            let target_record = find_record(&state, target_record_id).await?;
            super::jobs::ensure_link_target_scope(
                record.workspace_id,
                record.project_id,
                target_record.workspace_id,
                target_record.project_id,
            )?;
            let target_form = find_form(&state, target_record.form_id).await?;
            let (_, target_role, _) =
                require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &target_form, "form.view").await?;
            ensure_record_scope_allows_owner(
                &state,
                target_form.id,
                &target_role,
                actor_id,
                crate::forms::relation_v2::owner::user(&target_form.schema, &target_record.values),
            )
            .await?;

            validate_optional_parent_child_relation(&form.schema, &target_form.key, &relation_key)?;
            child_target = Some((target_form, target_record.id, target_role));
        }
        target_record_id.to_string()
    } else {
        req.target_id
    };
    let link_id = Uuid::new_v4();
    let created_by = if is_bot { None } else { Some(actor_id) };
    let parent = if relation_type == "parent_child" && target_type == "form_record" {
        Some(prepare_parent(&state, record_id, actor_id, is_bot).await?)
    } else {
        None
    };
    let owner = crate::forms::deferred_audits::WriteTransaction::new(&state.db, state.db.begin().await?);
    let tx = owner.connection()?;
    signature_objects::guard_writer(tx, form.workspace_id, (!is_bot).then_some(actor_id)).await?;
    let rollups = if let (Some(parent), Some((child_form, child, child_role))) = (&parent, child_target) {
        let mut plan = plan_parent_link(tx, &child_form, child, parent, &relation_key).await?;
        plan.actor = created_by;
        let locked = lock_form_record(tx, &child_form, child, false).await?;
        signature_objects::authorize_write(
            tx,
            &child_form,
            actor_id,
            &child_role,
            is_bot,
            "form.view",
            crate::forms::relation_v2::owner::user(&child_form.schema, &locked.values),
        )
        .await?;
        validate_optional_parent_child_relation(&form.schema, &child_form.key, &relation_key)?;
        Some(plan)
    } else {
        None
    };

    if parent.is_none() {
        crate::locks::lock_relation_forms(tx, &[form.id]).await?;
        crate::locks::lock_record_rows(tx, &[record_id]).await?;
        let locked = lock_form_record(tx, &form, record_id, true).await?;
        signature_objects::authorize_write(
            tx,
            &form,
            actor_id,
            &role,
            is_bot,
            "record.update",
            crate::forms::relation_v2::owner::user(&form.schema, &locked.values),
        )
        .await?;
        if target_type == "form_record" {
            let id = target_id
                .parse()
                .map_err(|_| crate::forms::relation_v2::Refusal::NotReadable.error())?;
            crate::forms::relation_v2::resolve_record(
                tx,
                &crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
                &form,
                id,
            )
            .await?;
        }
    }
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
                INSERT INTO form_record_links (
                    id, workspace_id, project_id, source_record_id, target_type,
                    target_id, relation_key, relation_type, metadata, created_by, created_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, now())
            ",
        vec![
            link_id.into(),
            record.workspace_id.into(),
            record.project_id.into(),
            record_id.into(),
            target_type.clone().into(),
            target_id.into(),
            relation_key.into(),
            relation_type.clone().into(),
            metadata.into(),
            created_by.into(),
        ],
    ))
    .await?;

    insert_form_event(
        tx,
        &form,
        Some(record_id),
        "form.record.linked",
        created_by,
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({ "link_id": link_id }),
    )
    .await?;
    if let Some((parent, rollups)) = parent.zip(rollups) {
        let rules = parent.rules.clone();
        owner
            .scope(rules.scope(Box::pin(refresh_prepared_parents(
                &state,
                tx,
                actor_id,
                is_bot,
                vec![parent],
                rollups,
            ))))
            .await?;
    }
    owner.finish(Ok::<_, ApiError>(())).await?;
    let link = find_link(&state, link_id).await?;
    Ok(ApiResponse::success(link))
}

pub async fn list_record_links(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    ensure_record_scope_allows_owner(
        &state,
        form.id,
        &role,
        actor_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    let links = LinkResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, source_record_id, target_type,
                   target_id, relation_key, relation_type, metadata, created_by, created_at
            FROM form_record_links
            WHERE source_record_id = $1 AND field_id IS NULL
            ORDER BY created_at DESC
        ",
        vec![record_id.into()],
    ))
    .all(&state.db)
    .await?;
    let reader = crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?;
    let mut visible = Vec::with_capacity(links.len());
    for link in links {
        if link.target_type == "form_record" && link.relation_type != "parent_child" {
            let Ok(target) = link.target_id.parse() else { continue };
            match crate::forms::relation_v2::resolve_record(&state.db, &reader, &form, target).await {
                Ok(_) => {}
                Err(ApiError::Coded {
                    code: "relation_not_readable",
                    ..
                }) => continue,
                Err(error) => return Err(error),
            }
        }
        visible.push(link);
    }
    Ok(ApiResponse::success(visible))
}

pub async fn list_relation_targets(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<RelationTargetsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor, role, bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    if let Some(key) = query.field_key.as_deref() {
        crate::forms::permissions::ensure_field_read_policy_allows(&state, form.id, &role, key).await?;
    }
    let reader = crate::forms::relation_v2::Reader::console(&role, actor, bot)?;
    let config = relation_target_config(&form.schema, query.field_key.as_deref(), query.form_key.as_deref())?;
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(20).clamp(1, 100);
    let mut items = Vec::new();
    let mut total = 0;
    if let Some(scope) =
        crate::forms::relation_v2::relation_read_scope(&state.db, &reader, &form, &config.form_key).await?
    {
        let search = "($9::text IS NULL OR ($11 AND r.title ILIKE $9) OR EXISTS(SELECT FROM jsonb_each_text(r.values) v WHERE v.key=ANY($10) AND v.value ILIKE $9))";
        let pattern = query
            .q
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|q| format!("%{q}%"));
        let keys = scope
            .readable
            .iter()
            .filter(|k| !crate::forms::relation_v2::fields(&scope.form.schema).any(|f| f["key"] == k.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        let mut params = vec![pattern.into(), keys.into(), scope.search_stored_title().into()];
        total = scope.count(&state.db, search, params.clone()).await?;
        params.extend([per_page.into(), (page - 1).saturating_mul(per_page).into()]);
        for row in scope
            .records(
                &state.db,
                search,
                params,
                "ORDER BY r.updated_at DESC,r.id LIMIT $12 OFFSET $13",
            )
            .await?
        {
            let title = scope.title(&row).unwrap_or_default();
            let mut values = row.values;
            if let Some(m) = values.as_object_mut() {
                m.retain(|k, _| scope.readable.contains(k));
            }
            let display = config
                .display_field
                .as_ref()
                .and_then(|k| values.get(k))
                .map_or_else(|| title.clone(), title_display_value);
            items.push(RelationTargetResponse {
                record_id: row.id,
                form_id: scope.form.id,
                form_key: scope.form.key.clone(),
                form_name: scope.form.name.clone(),
                title,
                display,
                values,
                updated_at: row.updated_at,
            });
        }
    }
    Ok(ApiResponse::success(PaginatedData {
        items,
        total,
        page,
        per_page,
        total_pages: total_pages(total, per_page),
    }))
}
