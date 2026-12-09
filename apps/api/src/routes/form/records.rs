use super::{
    AggregateQuery, ApiError, ApiResponse, AppState, BTreeSet, BotAuthContext, CarriedError, ChildDecimalRow,
    ChildRecordMutationResponse, ChildRecordRelationQuery, ChildRecordResponse, ChildRecordRow, ConnectionTrait,
    CreateChildRecordRequest, CreateRecordCommentRequest, CreateRecordRequest, DatabaseTransaction, DbBackend, Decimal,
    EventScope, Extension, FormAggregateResponse, FormField, FormResponse, FromQueryResult, FromStr, HashMap,
    IdempotencyQuery, InsertRecordCommentInput, IntoResponse, Json, JwtClaims, ListChildrenQuery, ListEventsQuery,
    ListRecordCommentsQuery, Outlet, OutletRule, PaginatedData, ParentRecordRow, Path, Query, QueryKind, ReaderContext,
    RecalculatePreviewRequest, RecalculatePreviewResponse, RecalculatedRecordResponse, RecordDetailResponse,
    RecordResponse, RuleCaller, RulePolicy, Staged, State, Statement, TransactionTrait, UpdateChildRecordRequest,
    UpdateRecordRequest, Uuid, Value, Writer, annotate_signature_audit_entries, append_signature_audit_source,
    apply_defaults, caller, carried_summary, changed_field_keys, count_query, count_record_comments,
    denied_read_field_keys, denied_read_field_keys_with_conn, ensure_field_read_policy_allows,
    ensure_field_write_policy_allows, ensure_field_write_policy_allows_with_conn, ensure_json_object,
    ensure_read_only_untouched, ensure_record_scope_allows_owner, evaluate_calculated_values, field_type,
    filter_values_for_read_policy, find_form, find_idempotent_record, find_link, find_parent_child_link, find_record,
    find_record_comment, form_record_scope, insert_form_event, insert_form_event_with_changes,
    insert_form_event_with_idempotency, insert_record_comment, json, list_business_events, list_record_comments,
    lock_form_record, merge_values_for_calculation, normalize_aggregate, normalize_key,
    normalize_optional_child_form_key, normalize_optional_idempotency_key, normalize_optional_relation_key,
    normalize_permission_subject_id, overlay_calculated_values, parse_fields, present_record, record_comment_page,
    render_title, require_form_action, required_record_comment_body, role_is_form_admin,
    role_record_scope_predicate_sql, run_event_handler_hooks, run_field_validator_hooks_with_conn,
    signature_audit_source_for_reader, signature_lifecycle_summary, signature_objects,
    signature_workflow_verification_summary, sync_attachments, total_pages, validate_create_report,
    validate_parent_child_relation, validate_recalculated, verify_signature_audit_source, with_stored_signature_media,
    write_context,
};
use crate::forms::relation_v2::{self, PendingRefresh};
use futures_util::FutureExt;

pub async fn aggregate_form_records(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<AggregateQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    let field_key = normalize_key(&query.field_key).map_err(ApiError::BadRequest)?;
    ensure_field_read_policy_allows(&state, form.id, &role, &field_key).await?;
    let aggregate = normalize_aggregate(query.aggregate.as_deref().unwrap_or("sum"))?;
    let field = parse_fields(&form.schema)
        .map_err(ApiError::BadRequest)?
        .into_iter()
        .find(|field| field.key == field_key)
        .ok_or_else(|| ApiError::BadRequest("field_key does not exist in form schema".to_string()))?;
    crate::forms::rules::ensure_queryable(&field, Outlet::Group)?;
    if !field_type(&field.field_type)
        .is_some_and(|ty| ty.outlet(Outlet::Group) != OutletRule::Reject && ty.query_kind() == Some(QueryKind::Decimal))
    {
        return Err(ApiError::BadRequest(
            "aggregate field must be amount, number, or integer".to_string(),
        ));
    }

    let aggregate_expr = match aggregate.as_str() {
        "sum" => "SUM(value_decimal)::text",
        "avg" => "AVG(value_decimal)::text",
        "min" => "MIN(value_decimal)::text",
        "max" => "MAX(value_decimal)::text",
        "count" => "COUNT(value_decimal)::text",
        _ => return Err(ApiError::BadRequest("unsupported aggregate".to_string())),
    };
    let amount = field.amount.as_ref();
    let mut values: Vec<sea_orm::Value> = vec![
        form_id.into(),
        field_key.into(),
        field.field_type.into(),
        aggregate.into(),
        amount.map(|config| config.currency.clone()).into(),
        amount
            .map(|config| i32::try_from(config.scale).unwrap_or(i32::MAX))
            .into(),
    ];
    // Aggregates must honour the same row-level scope as the record list, otherwise `owned` scope
    // leaks other members' values through sums and counts.
    let scope_sql = if form_record_scope(&state, form.id, &role).await? == "owned" {
        values.push(actor_id.into());
        format!(
            "\n              AND form_records.owner_principal = jsonb_build_object('kind','user','id',${}::uuid)",
            values.len()
        )
    } else {
        String::new()
    };
    let sql = format!(
        r"
            SELECT
                $1::uuid AS form_id,
                $2::text AS field_key,
                $3::text AS field_type,
                $4::text AS aggregate,
                {aggregate_expr} AS decimal,
                COUNT(value_decimal)::bigint AS count,
                $5::text AS currency,
                $6::integer AS scale
            FROM form_record_field_index
            JOIN form_records ON form_records.id = form_record_field_index.record_id
            WHERE form_record_field_index.form_id = $1
              AND form_record_field_index.field_key = $2
              AND form_record_field_index.value_decimal IS NOT NULL
              AND form_records.archived_at IS NULL{scope_sql}
        "
    );
    let row =
        FormAggregateResponse::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, &sql, values))
            .one(&state.db)
            .await?
            .ok_or_else(|| ApiError::Internal)?;

    Ok(ApiResponse::success(row))
}

pub async fn create_form_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<CreateRecordRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    let record = Box::pin(create_record_for_form(&state, &form, actor_id, &role, is_bot, req)).await?;
    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    Ok(ApiResponse::success(
        present_record(
            crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
            &state,
            record,
            &read_policy,
        )
        .await?,
    ))
}

/// Creates the record. The legacy plugin hook slots are taken before the transaction opens, so no
/// hook waits for a slot while it is open (AUD-L1.1-F1).
pub(super) async fn create_record_for_form(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    req: CreateRecordRequest,
) -> Result<RecordResponse, ApiError> {
    create_record_with_parent(state, form, actor_id, role, is_bot, req, None)
        .await
        .map(|(record, _)| record)
}

struct ParentLink {
    parent: PreparedParent,
    relation: String,
    metadata: Value,
    id: Uuid,
}

async fn create_record_with_parent(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    req: CreateRecordRequest,
    parent: Option<ParentLink>,
) -> Result<(RecordResponse, Vec<RecalculatedParent>), ApiError> {
    let slots = crate::plugins::hooks::HookSlots::reserve(state, form.workspace_id, form.project_id).await?;
    let rules =
        crate::extensions::rules::PreparedRules::prepare(state, form.workspace_id, form.project_id, &form.schema)
            .await?;
    rules
        .scope(slots.scope(Box::pin(create_record_for_form_in_slots(
            state, form, actor_id, role, is_bot, req, parent,
        ))))
        .await
}

async fn create_record_for_form_in_slots(
    state: &AppState,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    req: CreateRecordRequest,
    parent: Option<ParentLink>,
) -> Result<(RecordResponse, Vec<RecalculatedParent>), ApiError> {
    let idempotency_key = normalize_optional_idempotency_key(req.idempotency_key)?;
    if let Some(source) = &req.source {
        crate::forms::validation::ensure_no_site_origin(source)?;
    }
    let source = ensure_json_object(
        req.source
            .unwrap_or_else(|| crate::extensions::provenance_source(is_bot, actor_id)),
        "source",
    )?;
    if !req.deferred_secret_fields.is_empty() && !is_bot {
        return Err(ApiError::BadRequest(
            "deferred_secret_fields is only accepted for bot or MCP requests".to_string(),
        ));
    }
    signature_objects::authorize_form_action(&state.db, form, actor_id, role, is_bot, "record.create").await?;
    ensure_field_write_policy_allows(state, form.id, role, &req.values).await?;
    let staged = crate::forms::native_create::prepare_record_create(
        state,
        form,
        Some(actor_id),
        &caller(actor_id, role, is_bot),
        role,
        crate::forms::validation::writer_for_source(&source, Writer::Create),
        &req.values,
        idempotency_key.as_deref(),
        &req.deferred_secret_fields,
    )
    .await?;
    let tx = crate::forms::deferred_audits::WriteTransaction::new(&state.db, state.db.begin().await?);
    let conn = tx.connection()?;
    signature_objects::guard_writer(conn, form.workspace_id, (!is_bot).then_some(actor_id)).await?;
    let result = tx
        .scope(Box::pin(async {
            let family = parent
                .as_ref()
                .map(|link| std::slice::from_ref(&link.parent))
                .unwrap_or_default();
            let forms = std::iter::once(form.id)
                .chain(family.iter().map(|p| p.form.id))
                .collect::<Vec<_>>();
            crate::locks::lock_relation_forms(conn, &forms).await?;
            if let Some(link) = &parent {
                validate_parent_child_relation(&link.parent.form.schema, &form.key, &link.relation)?;
            }
            let (creation, mut rollups) = crate::forms::native_create::create_for_family(
                state,
                conn,
                form,
                actor_id,
                role,
                is_bot,
                crate::forms::native_create::NativeRecordCreateRequest {
                    staged,
                    inline_parent: parent
                        .as_ref()
                        .map(|link| (link.parent.staged.record_id, link.relation.clone())),
                    values: req.values,
                    title: req.title,
                    source,
                    idempotency_key,
                },
            )
            .await?;
            let family = if let Some(link) = parent {
                rollups.actor = (!is_bot).then_some(actor_id);
                vec![create_parent_child_link(conn, link, creation.record_id, actor_id, is_bot).await?]
            } else {
                Vec::new()
            };
            let parents = refresh_prepared_parents(state, conn, actor_id, is_bot, family, rollups).await?;
            Ok::<_, ApiError>((creation, parents))
        }))
        .await;
    let (creation, parents) = tx.finish(result).await?;
    let record = crate::forms::native_create::finish_record_creation(state, form, &creation).await?;
    state.cache().bump_epoch(&format!("form:{}", form.id)).await;
    Ok((record, parents))
}

pub async fn preview_form_record_recalculation(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Json(req): Json<RecalculatePreviewRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.create").await?;
    ensure_field_write_policy_allows(&state, form.id, &role, &req.values).await?;
    let relation_input = req.values.clone();
    ensure_read_only_untouched(&form.schema, &req.values, None, &BTreeSet::new())?;
    let (mut with_defaults, defaulted) = apply_defaults(&form.schema, req.values, &caller(actor_id, &role, is_bot))?;
    let reader = crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?;
    let relation_plan =
        crate::forms::relation_v2::plan(&state.db, &reader, &form, None, &relation_input, &with_defaults).await??;
    let proposed = relation_plan
        .preview(&state.db, &reader, &form, None, &mut with_defaults)
        .await?;
    let calculated = calculate_values(&state, &form, None, with_defaults).await?;
    let denied_read_fields = denied_read_field_keys(&state, form.id, &role).await?;
    let ctx = write_context(
        &form,
        None,
        caller(actor_id, &role, is_bot),
        Writer::Preview,
        denied_read_fields.clone(),
    );
    let output = crate::extensions::rules::PreparedRules::around(
        &state,
        form.workspace_id,
        form.project_id,
        &form.schema,
        validate_create_report(
            &state.db,
            &form,
            &ctx,
            calculated.clone(),
            &defaulted,
            RulePolicy::CarryDerived,
            Some(&proposed),
        ),
    )
    .await??
    .map_err(crate::forms::rules::FieldErrors::into_api_error)?;
    relation_plan.validate_final(&output.values)?;
    let mut calculated = calculated;
    if let Some(map) = calculated.as_object_mut() {
        for key in form
            .schema
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|f| f.get("type").and_then(Value::as_str) == Some("computed"))
            .filter_map(|f| f.get("key").and_then(Value::as_str))
        {
            if let Some(value) = output.values.get(key) {
                map.insert(key.to_owned(), value.clone());
            }
        }
    }
    crate::forms::relation_v2::strip(&form.schema, &mut calculated);
    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    Ok(ApiResponse::success(RecalculatePreviewResponse {
        form_id,
        schema_version: form.schema_version,
        values: read_policy.values(calculated),
        normalized_values: read_policy.values(output.values),
        carried: CarriedError::for_reader(output.carried, None, &denied_read_fields),
    }))
}

pub async fn get_form_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Query(page): Query<crate::forms::relation_v2::ReversePage>,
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
    state.cache().bump_epoch(&format!("form:{}", form.id)).await;
    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(claims);
    if let Some(Extension(bot_ctx)) = bot {
        extensions.insert(bot_ctx);
    }
    // Flow titles are read with the signed-in person's own Flow rights, which a connected
    // application's grant does not include: it sees the record and no Flow lineage.
    let flow_lineage = if crate::oauth::delegated::current().is_some() {
        crate::flow::bridge::RecordFlowLineage::default()
    } else {
        crate::flow::bridge::record_flow_lineage(&state, &extensions, record.workspace_id, record.id).await?
    };
    Ok(ApiResponse::success(RecordDetailResponse {
        record: super::present_records_page(
            crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
            &state,
            vec![record],
            &read_policy,
            page.reverse_offset,
        )
        .await?
        .pop()
        .ok_or(ApiError::Internal)?,
        flow_lineage,
    }))
}

pub async fn verify_form_record_signature_audit(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    ensure_record_scope_allows_owner(
        &state,
        form.id,
        &role,
        actor_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    let denied_read_fields = denied_read_field_keys(&state, form.id, &role).await?;
    let readable_source = signature_audit_source_for_reader(&record.source, &denied_read_fields);
    let readable_values = filter_values_for_read_policy(record.values.clone(), &denied_read_fields);
    let (verification, replacements) =
        verify_signature_audit_source(&state.db, record_id, &denied_read_fields, &readable_source).await?;
    let lifecycle = signature_lifecycle_summary(
        &form.schema,
        &readable_values,
        &readable_source,
        &denied_read_fields,
        &replacements,
    )?;
    let workflow = signature_workflow_verification_summary(&verification, &lifecycle);
    Ok(ApiResponse::success(json!({
        "form_id": form.id,
        "record_id": record.id,
        "signature_audit": verification.result,
        "signature_lifecycle": lifecycle,
        "signature_workflow_verification": workflow
    })))
}

pub async fn recalculate_form_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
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
    let updated_by = if is_bot { None } else { Some(actor_id) };
    let source =
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id, "operation": "recalculate" });
    // The plugin rules are loaded before the transaction opens.
    let rules =
        crate::extensions::rules::PreparedRules::prepare(&state, form.workspace_id, form.project_id, &form.schema)
            .await?;
    let staged = signature_objects::prepare(
        &state.db,
        &form,
        record_id,
        Some(actor_id),
        &record.values,
        Some(&record.values),
    )
    .await?;
    let parents = prepare_parents(&state, record_id, actor_id, is_bot).await?;
    let owner = crate::forms::deferred_audits::WriteTransaction::new(&state.db, state.db.begin().await?);
    let tx = owner.connection()?;
    signature_objects::guard_writer(tx, form.workspace_id, (!is_bot).then_some(actor_id)).await?;
    let plan = lock_family(tx, &form, record_id, &parents, false).await?;
    let record = lock_form_record(tx, &form, record_id, false).await?;
    signature_objects::authorize_write(
        tx,
        &form,
        actor_id,
        &role,
        is_bot,
        "record.update",
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    let calculated = calculate_values_with_existing(tx, &form, Some(record_id), None, record.values.clone()).await?;
    let with_autonumber = apply_autonumber_values(tx, &form, Some(&record.values), calculated).await?;
    let denied_read_fields = denied_read_field_keys_with_conn(tx, form.id, &role).await?;
    let ctx = write_context(
        &form,
        Some(record_id),
        caller(actor_id, &role, is_bot),
        Writer::Recalculate,
        denied_read_fields.clone(),
    );
    let recalculated = owner
        .scope(
            rules
                .clone()
                .scope(validate_recalculated(tx, &form, &ctx, with_autonumber, &record.values)),
        )
        .await?;
    let mut carried = CarriedError::for_reader(recalculated.carried, Some(record_id), &BTreeSet::new());
    log_carried(form.id, &carried);
    let mut values = recalculated.values;
    signature_objects::check_changed_fields(tx, &form, &role, &record.values, &values).await?;
    let entries = annotate_signature_audit_entries(
        staged.attach(tx, &form, &mut values, Some(&record.values)).await?,
        if is_bot { "bot" } else { "user" },
        actor_id,
        "record.recalculate",
        form.id,
        record_id,
        form.schema_version,
    );
    let source = append_signature_audit_source(
        with_stored_signature_media(source, record.source.get("signature_media").cloned()),
        entries,
    )?;
    sync_attachments(tx, record_id, &values, &form.schema, Some(&record.values)).await?;
    persist_recalculation(tx, &form, record_id, &values, &source, updated_by).await?;
    let event_payload = json!({ "record_id": record_id, "values": values });
    insert_form_event(
        tx,
        &form,
        Some(record_id),
        "form.record.recalculated",
        updated_by,
        source,
        event_payload.clone(),
    )
    .await?;
    let rollups = PendingRefresh::from_plan(plan, (!is_bot).then_some(actor_id))?;
    let result = owner
        .scope(rules.scope(Box::pin(refresh_record_family(
            &state, tx, record_id, actor_id, is_bot, parents, rollups,
        ))))
        .await;
    let parents = owner.finish(result).await?;
    run_event_handler_hooks(
        &state,
        form.workspace_id,
        form.project_id,
        form.id,
        &form.key,
        Some(record_id),
        "form.record.recalculated",
        event_payload,
    )
    .await;
    carried.retain(|item| !denied_read_fields.contains(&item.error.key));
    carried.extend(parents_carried_for_reader(&state, parents, &role).await?);

    let record = find_record(&state, record_id).await?;
    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    Ok(ApiResponse::success(RecalculatedRecordResponse {
        record: present_record(
            crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
            &state,
            record,
            &read_policy,
        )
        .await?,
        carried,
    }))
}

/// Logs carried rule failures by record, field key and code (never values).
fn log_carried(form_id: Uuid, carried: &[CarriedError]) {
    if !carried.is_empty() {
        tracing::warn!(
            form_id = %form_id,
            carried = %carried_summary(carried),
            "recalculated values carry field rule failures; stored as computed"
        );
    }
}

pub async fn list_form_events(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<ListEventsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let form = find_form(&state, form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    let owned_by = if form_record_scope(&state, form.id, &role).await? == "owned" {
        Some(actor_id)
    } else {
        None
    };
    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    list_business_events(
        &form,
        &crate::forms::relation_v2::Reader::console(&role, actor_id, bot.is_some())?,
        &state,
        EventScope::Form {
            project_id: form.project_id,
            form_id,
            owned_by,
        },
        query,
        &read_policy,
    )
    .await
}

pub async fn list_form_record_events(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Query(query): Query<ListEventsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    ensure_record_scope_allows_owner(
        &state,
        form.id,
        &role,
        actor_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    state.cache().bump_epoch(&format!("form:{}", form.id)).await;
    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    list_business_events(
        &form,
        &crate::forms::relation_v2::Reader::console(&role, actor_id, bot.is_some())?,
        &state,
        EventScope::Record {
            project_id: record.project_id,
            record_id,
        },
        query,
        &read_policy,
    )
    .await
}

pub async fn list_form_record_comments(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Query(query): Query<ListRecordCommentsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    ensure_record_scope_allows_owner(
        &state,
        form.id,
        &role,
        actor_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    let page = record_comment_page(&query);
    let total = count_record_comments(&state, record_id).await?;
    let items = list_record_comments(&state, record_id, &page).await?;

    Ok(ApiResponse::success(PaginatedData {
        items,
        total,
        page: page.page,
        per_page: page.per_page,
        total_pages: total_pages(total, page.per_page),
    }))
}

pub async fn create_form_record_comment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Json(req): Json<CreateRecordCommentRequest>,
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
    let body = required_record_comment_body(&req)?;
    let metadata = ensure_json_object(req.metadata.unwrap_or_else(|| json!({})), "metadata")?;
    let comment_id = Uuid::new_v4();
    let author_id = if is_bot { None } else { Some(actor_id) };
    let tx = state.db.begin().await?;

    insert_record_comment(
        &tx,
        InsertRecordCommentInput {
            comment_id,
            workspace_id: form.workspace_id,
            project_id: form.project_id,
            form_id: form.id,
            record_id,
            author_id,
            body: body.clone(),
            metadata: metadata.clone(),
        },
    )
    .await?;
    insert_form_event(
        &tx,
        &form,
        Some(record_id),
        "form.record.comment.created",
        author_id,
        crate::extensions::provenance_source(is_bot, actor_id),
        json!({ "record_id": record_id, "comment_id": comment_id, "body": body }),
    )
    .await?;
    tx.commit().await?;

    let comment = find_record_comment(&state, comment_id).await?;
    Ok(ApiResponse::success(comment))
}

pub async fn update_form_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Json(req): Json<UpdateRecordRequest>,
) -> Result<impl IntoResponse, ApiError> {
    update_action(state, claims, bot, record_id, Some(req), None).await
}

pub async fn transition_form_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((id, key)): Path<(Uuid, String)>,
) -> Result<impl IntoResponse, ApiError> {
    update_action(state, claims, bot, id, None, Some(&key)).await
}

async fn update_action(
    state: AppState,
    claims: JwtClaims,
    bot: Option<Extension<BotAuthContext>>,
    record_id: Uuid,
    req: Option<UpdateRecordRequest>,
    transition: Option<&str>,
) -> Result<impl IntoResponse + use<>, ApiError> {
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
    let req = match req {
        Some(req) => req,
        None => UpdateRecordRequest {
            values: Some(crate::forms::relation_v2::transitions::patch(
                &form.schema,
                transition.ok_or(ApiError::Internal)?,
            )?),
            source: None,
            title: None,
            idempotency_key: None,
            expected_updated_at: None,
            expected_schema_version: Some(form.schema_version),
        },
    };
    let (record, _) = Box::pin(update_record_for_form(
        &state, &form, record, actor_id, &role, is_bot, req, transition,
    ))
    .await?;
    state.cache().bump_epoch(&format!("form:{}", form.id)).await;
    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    Ok(ApiResponse::success(
        present_record(
            crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
            &state,
            record,
            &read_policy,
        )
        .await?,
    ))
}

async fn update_record_for_form(
    state: &AppState,
    form: &FormResponse,
    record: RecordResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    req: UpdateRecordRequest,
    transition: Option<&str>,
) -> Result<(RecordResponse, Vec<RecalculatedParent>), ApiError> {
    if let Some(source) = &req.source {
        crate::forms::validation::ensure_no_site_origin(source)?;
    }
    // The legacy plugin hook slots are taken before the transaction opens (AUD-L1.1-F1).
    let updated = {
        let slots = crate::plugins::hooks::HookSlots::reserve(state, form.workspace_id, form.project_id).await?;
        let rules =
            crate::extensions::rules::PreparedRules::prepare(state, form.workspace_id, form.project_id, &form.schema)
                .await?;
        rules
            .scope(slots.scope(Box::pin(update_record_for_form_internal(
                state,
                form,
                record,
                actor_id,
                role,
                is_bot,
                req,
                UpdateBinding::Console(transition),
            ))))
            .await?
    };
    state.cache().bump_epoch(&format!("form:{}", form.id)).await;
    Ok(updated)
}

pub async fn update_record_for_plugin(
    state: &AppState,
    form: &FormResponse,
    record: RecordResponse,
    actor_id: Uuid,
    role: &str,
    req: UpdateRecordRequest,
    plugin: &crate::routes::plugin_package::ApplyCommit,
) -> Result<RecordResponse, ApiError> {
    // `req.source` here is built by the server (`plugin_package` apply), never by a client, so the
    // reserved-source check of the client entry points does not apply.
    let slots = crate::plugins::hooks::HookSlots::reserve(state, form.workspace_id, form.project_id).await?;
    Box::pin(crate::extensions::rules::PreparedRules::around(
        state,
        form.workspace_id,
        form.project_id,
        &form.schema,
        slots.scope(update_record_for_form_internal(
            state,
            form,
            record,
            actor_id,
            role,
            false,
            req,
            UpdateBinding::Plugin(plugin),
        )),
    ))
    .await?
    .map(|(record, _)| record)
}

/// A record update by an operator of a public site (contract C3 section 6.6): the native update
/// path under the operator's own user and workspace role, with the site as `source`.
pub async fn update_record_for_site(
    state: &AppState,
    form: &FormResponse,
    site: &crate::site::BindingWrite<'_>,
    record: RecordResponse,
    actor_id: Uuid,
    role: &str,
    req: UpdateRecordRequest,
    transition: Option<&str>,
) -> Result<RecordResponse, ApiError> {
    // The site operator update opens its transaction inside; its plugin rules are loaded first.
    Box::pin(crate::extensions::rules::PreparedRules::around(
        state,
        form.workspace_id,
        form.project_id,
        &form.schema,
        update_record_for_form_internal(
            state,
            form,
            record,
            actor_id,
            role,
            false,
            req,
            UpdateBinding::Site(site, transition),
        ),
    ))
    .await?
    .map(|(record, _)| record)
}

async fn update_record_for_form_internal(
    state: &AppState,
    form: &FormResponse,
    record: RecordResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    mut req: UpdateRecordRequest,
    binding: UpdateBinding<'_>,
) -> Result<(RecordResponse, Vec<RecalculatedParent>), ApiError> {
    if let Some(input) = &req.values {
        crate::forms::relation_v2::check_output_input(&form.schema, input)?;
    }
    let idempotency_key = normalize_optional_idempotency_key(req.idempotency_key.take())?;
    let record_id = record.id;
    let source = ensure_json_object(
        req.source
            .take()
            .unwrap_or_else(|| crate::extensions::provenance_source(is_bot, actor_id)),
        "source",
    )?;
    binding
        .authorize(&state.db, form, actor_id, role, is_bot, &record, req.values.as_ref())
        .await?;
    let user_id = (!is_bot && binding.visitor().is_none()).then_some(actor_id);
    // A replay still goes through the locked policy checks. Its original drawing needs no new object.
    let replay = find_idempotent_record(&state.db, form, idempotency_key.as_deref(), "form.record.updated")
        .await?
        .is_some();
    if !replay
        && (req.expected_updated_at.is_some_and(|t| t != record.updated_at)
            || req.expected_schema_version.is_some_and(|v| v != form.schema_version))
    {
        return Err(ApiError::VersionConflict("record_version_conflict"));
    }
    let formula = if let Some(mut values) = req.values.clone().filter(|_| !replay) {
        let secrets = crate::forms::secrets::lift::lift(&form.schema, &mut values)?;
        secrets.gate(
            crate::forms::validation::writer_for_source(&source, Writer::Update),
            matches!(binding, UpdateBinding::Plugin(_)),
        )?;
        let denied = denied_read_field_keys(state, form.id, role).await?;
        ensure_read_only_untouched(&form.schema, &values, Some(&record.values), &denied)?;
        crate::forms::relation_v2::strip(&form.schema, &mut values);
        Some(
            crate::plugins::hooks::prepare_formula_hooks(
                state,
                form.workspace_id,
                form.project_id,
                form.id,
                &form.key,
                role,
                values,
            )
            .await?,
        )
    } else {
        None
    };
    let staged = signature_objects::prepare(
        &state.db,
        form,
        record_id,
        user_id,
        formula.as_ref().map_or(&Value::Null, |f| &f.values),
        Some(&record.values),
    )
    .await?;
    let parents = if replay {
        Vec::new()
    } else {
        prepare_parents(state, record_id, actor_id, is_bot).await?
    };
    let input = RecordUpdateInput {
        staged,
        formula,
        req,
        source,
        idempotency_key,
        binding,
        parents,
    };
    let (transaction, plugin_plan) = if let UpdateBinding::Plugin(plugin) = binding {
        let forms = std::iter::once(form.id)
            .chain(input.parents.iter().map(|p| p.form.id))
            .collect::<Vec<_>>();
        let locks = plugin.begin(&state.db, &forms).await?;
        crate::extensions::rules::PreparedRules::revalidate(locks.tx()).await?;
        let reader = relation_v2::Reader::console(role, actor_id, is_bot)?;
        let plan = input.plan(locks.tx(), form, &reader, record_id).await?;
        (locks.records(&plan.records).await?.into_transaction(), Some(plan))
    } else {
        let tx = state.db.begin().await?;
        signature_objects::guard_writer(&tx, form.workspace_id, user_id).await?;
        (tx, None)
    };
    let owner = crate::forms::deferred_audits::WriteTransaction::new(&state.db, transaction);
    let tx = owner.connection()?;
    let locked_operator = match binding {
        UpdateBinding::Site(site, _) => site.lock(tx).await?,
        _ => None,
    };
    let write = async {
        let result = write_record_update(state, tx, form, actor_id, role, is_bot, &input, plugin_plan).await?;
        let (event, parents) = if let Some((event, rollups)) = result {
            let parents = refresh_record_family(state, tx, record_id, actor_id, is_bot, input.parents, rollups).await?;
            (Some(event), parents)
        } else {
            (None, Vec::new())
        };
        let mut updated = super::find_record_with_lock(tx, record_id, "").await?;
        if let UpdateBinding::Site(site, _) = input.binding {
            updated.values = site
                .project_write_values(
                    tx,
                    updated.id,
                    updated.values,
                    binding.visitor().map(|(_, id)| id),
                    Some((updated.created_at, updated.updated_at)),
                )
                .await?;
        }
        Ok::<_, ApiError>((updated, event, parents))
    };
    let result = owner
        .scope(crate::site::scope_writer(
            locked_operator.as_ref(),
            binding.visitor(),
            Box::pin(write),
        ))
        .await;
    let (updated, event, parents) = owner.finish(result).await?;
    let Some(event_payload) = event else {
        return Ok((updated, Vec::new()));
    };
    run_event_handler_hooks(
        state,
        form.workspace_id,
        form.project_id,
        form.id,
        &form.key,
        Some(record_id),
        "form.record.updated",
        event_payload,
    )
    .await;

    Ok((updated, parents))
}

#[derive(Clone, Copy)]
enum UpdateBinding<'a> {
    Console(Option<&'a str>),
    Plugin(&'a crate::routes::plugin_package::ApplyCommit),
    Site(&'a crate::site::BindingWrite<'a>, Option<&'a str>),
}

impl<'a> UpdateBinding<'a> {
    const fn transition(self) -> Option<&'a str> {
        match self {
            Self::Console(key) | Self::Site(_, key) => key,
            Self::Plugin(_) => None,
        }
    }
    fn visitor(self) -> Option<(Uuid, Uuid)> {
        if let Self::Site(site, _) = self
            && site.caller.operator.is_none()
        {
            return Some((site.caller.site.id, site.caller.visitor_id?));
        }
        None
    }
    fn reader(self, role: &str, actor: Uuid, bot: bool) -> Result<crate::forms::relation_v2::Reader<'_>, ApiError> {
        if let Self::Site(site, _) = self {
            if let Some((site, visitor)) = self.visitor() {
                return Ok(crate::forms::relation_v2::Reader::SiteVisitor {
                    site,
                    visitor: Some(visitor),
                });
            }
            return Ok(crate::forms::relation_v2::Reader::SiteOperator {
                site: site.caller.site.id,
                role,
                user: actor,
            });
        }
        crate::forms::relation_v2::Reader::console(role, actor, bot)
    }
    async fn authorize(
        self,
        db: &impl ConnectionTrait,
        form: &FormResponse,
        actor: Uuid,
        role: &str,
        bot: bool,
        record: &RecordResponse,
        patch: Option<&Value>,
    ) -> Result<(), ApiError> {
        if let Some((site, visitor)) = self.visitor() {
            use crate::middleware::write_credential::WriteCredential;
            if !matches!(WriteCredential::current()?, WriteCredential::SiteVisitor{site:s,visitor:v} if (s,v)==(site,visitor))
            {
                return Err(ApiError::not_found("record not found"));
            }
            if let Some(key) = self.transition() {
                return crate::forms::relation_v2::transitions::owner_allows(
                    &form.schema,
                    &self.reader(role, actor, bot)?,
                    &record.values,
                    key,
                )
                .then_some(())
                .ok_or_else(|| ApiError::not_found("record not found"));
            }
            return crate::forms::relation_v2::owner::require_action(
                db,
                &self.reader(role, actor, bot)?,
                form,
                record,
                "update",
            )
            .await;
        }
        signature_objects::authorize_write(
            db,
            form,
            actor,
            role,
            bot,
            "record.update",
            crate::forms::relation_v2::owner::user(&form.schema, &record.values),
        )
        .await?;
        if let Some(patch) = patch {
            ensure_field_write_policy_allows_with_conn(db, form.id, role, patch).await?;
        }
        Ok(())
    }
}

struct RecordUpdateInput<'a> {
    staged: Staged,
    formula: Option<crate::plugins::hooks::PreparedFormula>,
    req: UpdateRecordRequest,
    source: Value,
    idempotency_key: Option<String>,
    binding: UpdateBinding<'a>,
    parents: Vec<PreparedParent>,
}

impl RecordUpdateInput<'_> {
    async fn plan(
        &self,
        tx: &DatabaseTransaction,
        form: &FormResponse,
        reader: &relation_v2::Reader<'_>,
        id: Uuid,
    ) -> Result<relation_v2::WritePlan, ApiError> {
        let family = self.parents.iter().map(|p| p.staged.record_id).collect::<Vec<_>>();
        let input = self.req.values.as_ref();
        relation_v2::plan_write(
            tx,
            form,
            reader,
            relation_v2::Source::Edit(id, self.formula.as_ref().map_or(&Value::Null, |f| &f.values)),
            relation_v2::Family::Prepared(&family),
            input,
        )
        .await
    }
}

async fn write_record_update(
    state: &AppState,
    tx: &DatabaseTransaction,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    input: &RecordUpdateInput<'_>,
    plugin_plan: Option<relation_v2::WritePlan>,
) -> Result<Option<(Value, PendingRefresh)>, ApiError> {
    let staged = &input.staged;
    let req = &input.req;
    let source = &input.source;
    let plugin = match input.binding {
        UpdateBinding::Plugin(commit) => Some(commit),
        _ => None,
    };
    let record_id = staged.record_id;
    let updated_by = (!is_bot && input.binding.visitor().is_none()).then_some(actor_id);
    let apply = if let Some(plugin) = plugin {
        plugin.should_apply(tx).await?
    } else {
        true
    };
    let plan = if let Some(plan) = plugin_plan {
        plan
    } else {
        let forms = std::iter::once(form.id)
            .chain(input.parents.iter().map(|p| p.form.id))
            .collect::<Vec<_>>();
        crate::locks::lock_relation_forms(tx, &forms).await?;
        let reader = input.binding.reader(role, actor_id, is_bot)?;
        let plan = input.plan(tx, form, &reader, record_id).await?;
        crate::locks::lock_record_rows(tx, &plan.records).await?;
        plan
    };
    let mut record = lock_form_record(tx, form, record_id, !matches!(input.binding, UpdateBinding::Console(_))).await?;
    if let UpdateBinding::Site(site, _) = input.binding {
        site.check_locked_read(&record.values)?;
        site.update_projection(tx, req.values.as_ref().ok_or(ApiError::Internal)?)
            .await?;
    }
    input
        .binding
        .authorize(tx, form, actor_id, role, is_bot, &record, req.values.as_ref())
        .await?;
    if !apply {
        return Ok(None);
    }
    if let Some(prior) =
        find_idempotent_record(tx, form, input.idempotency_key.as_deref(), "form.record.updated").await?
    {
        if prior.id != record_id {
            return Err(ApiError::Conflict("idempotency key belongs to another record".into()));
        }
        return Ok(None);
    }
    if req.expected_updated_at.is_some_and(|t| t != record.updated_at)
        || req.expected_schema_version.is_some_and(|v| v != form.schema_version)
    {
        return Err(ApiError::VersionConflict("record_version_conflict"));
    }
    let previous_values = record.values.clone();

    let mut signature_audit_entries = Vec::new();
    let mut secret_writes = crate::forms::secrets::lift::SecretWrites::default();
    let mut relation_changes = crate::forms::relation_v2::Changes::default();
    let values = match req.values.clone() {
        Some(mut values) => {
            // Secret values leave `values` here; nothing below sees them.
            secret_writes = crate::forms::secrets::lift::lift(&form.schema, &mut values)?;
            secret_writes.gate(
                crate::forms::validation::writer_for_source(source, Writer::Update),
                plugin.is_some(),
            )?;
            let denied_read_fields = denied_read_field_keys_with_conn(tx, form.id, role).await?;
            ensure_read_only_untouched(&form.schema, &values, Some(&record.values), &denied_read_fields)?;
            let submitted_denied = values
                .as_object()
                .map(|submitted| {
                    submitted
                        .keys()
                        .filter(|key| denied_read_fields.contains(*key))
                        .cloned()
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default();
            let formula = input
                .formula
                .as_ref()
                .ok_or(ApiError::VersionConflict("record_version_conflict"))?;
            formula.recheck(tx, form, role).await?;
            let values_with_formula = formula.values.clone();
            let ctx = write_context(
                form,
                Some(record_id),
                if input.binding.visitor().is_some() {
                    crate::forms::rules::external::RuleCaller {
                        actor_id: None,
                        role: "site_visitor".into(),
                        is_bot: false,
                    }
                } else {
                    caller(actor_id, role, is_bot)
                },
                crate::forms::validation::writer_for_source(source, Writer::Update),
                denied_read_fields,
            );
            let reader = input.binding.reader(role, actor_id, is_bot)?;
            let (normalized, changes) = crate::forms::relation_v2::write(
                tx,
                &reader,
                form,
                &ctx,
                input
                    .binding
                    .transition()
                    .map_or(crate::forms::relation_v2::WriteMode::Update(&record.values), |key| {
                        crate::forms::relation_v2::WriteMode::Transition(&record.values, key)
                    }),
                &values,
                values_with_formula,
                &submitted_denied,
            )
            .boxed()
            .await?;
            relation_changes = changes;
            let secret_errors = secret_writes.check(&form.schema, &normalized.values, Some(&record.values))?;
            if !secret_errors.is_empty() {
                return Err(secret_errors.into_api_error());
            }
            if !normalized.unmet_required_fields.is_empty() {
                // Required fields that were already empty before this write. The update is allowed
                // through so the record stays repairable, but the gap is recorded rather than
                // silently accepted as a satisfied constraint.
                tracing::warn!(
                    form_id = %form.id,
                    record_id = %record_id,
                    fields = %normalized.unmet_required_fields.join(","),
                    "record updated while required fields stay unmet from before this write"
                );
            }
            let mut values = normalized.values;
            signature_audit_entries = annotate_signature_audit_entries(
                staged.attach(tx, form, &mut values, Some(&record.values)).await?,
                if input.binding.visitor().is_some() {
                    "site_visitor"
                } else if is_bot {
                    "bot"
                } else {
                    "user"
                },
                actor_id,
                "record.update",
                form.id,
                record_id,
                form.schema_version,
            );
            values
        }
        None => record.values,
    };
    sync_attachments(tx, record_id, &values, &form.schema, Some(&previous_values)).await?;
    // `signature_media` is server-owned: the client's copy is dropped and the stored trail kept.
    let source = with_stored_signature_media(
        source.clone(),
        record.source.get_mut("signature_media").map(Value::take),
    );
    let source = append_signature_audit_source(source, signature_audit_entries)?;
    run_field_validator_hooks_with_conn(
        tx,
        state,
        form.workspace_id,
        form.project_id,
        form.id,
        &form.key,
        &form.schema,
        &values,
    )
    .await?;
    let title = req.title.clone().filter(|value| !value.trim().is_empty()).map_or_else(
        || render_title(&form.title_template, record_id, &values),
        crate::forms::read_policy::cap_title,
    );

    let written = tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            UPDATE form_records
            SET source = $1, schema_version = $2, updated_by = $3, updated_at = GREATEST(clock_timestamp(), updated_at + interval '1 microsecond')
            WHERE id = $4
              AND (NOT $7::bool OR archived_at IS NULL)
              AND ($5::timestamptz IS NULL OR updated_at=$5)
              AND ($6::int IS NULL OR EXISTS(SELECT 1 FROM project_forms f WHERE f.id=form_records.form_id AND f.schema_version=$6))
        ",
        vec![
            source.clone().into(),
            form.schema_version.into(),
            updated_by.into(),
            record_id.into(),
            req.expected_updated_at.into(),
            req.expected_schema_version.into(),
            plugin.is_some().into(),
        ],
    ))
    .await?;
    if written.rows_affected() != 1 {
        return Err(ApiError::VersionConflict("record_version_conflict"));
    }
    crate::forms::relation_v2::persist_values(
        tx,
        form,
        record_id,
        &values,
        &title,
        relation_changes.transition_keys.as_ref(),
    )
    .await?;
    let rollups = relation_changes.apply(tx, plan, form, record_id, updated_by).await?;
    let secret_changes = crate::forms::secrets::write::apply(
        tx,
        crate::forms::secrets::write::Target {
            workspace_id: form.workspace_id,
            project_id: form.project_id,
            form_id: form.id,
            record_id,
        },
        crate::forms::secrets::write::actor(actor_id, is_bot),
        secret_writes,
    )
    .await?;
    let mut event_payload = json!({ "record_id": record_id, "values": values });
    crate::forms::secrets::write::add_to_payload(&mut event_payload, &secret_changes);
    insert_form_event_with_changes(
        tx,
        form,
        Some(record_id),
        "form.record.updated",
        updated_by,
        source,
        event_payload.clone(),
        input.idempotency_key.clone(),
        Some(changed_field_keys(&previous_values, &values)),
    )
    .await?;
    let table_change_payload = order_table_change_payload(&form.key, record_id, &previous_values, &values);
    if let Some(payload) = table_change_payload {
        insert_form_event(
            tx,
            form,
            Some(record_id),
            "order.table_changed",
            updated_by,
            json!({ "type": "system", "origin_event": "form.record.updated" }),
            payload,
        )
        .await?;
    }
    if let Some(plugin) = plugin {
        plugin.finish(tx, &previous_values, &values).await?;
    }
    Ok(Some((event_payload, rollups)))
}

fn order_table_change_payload(
    form_key: &str,
    record_id: Uuid,
    previous_values: &Value,
    values: &Value,
) -> Option<Value> {
    if form_key != "order" {
        return None;
    }
    let previous_table = previous_values.get("table_id")?;
    let next_table = values.get("table_id")?;
    if previous_table == next_table {
        return None;
    }
    Some(json!({
        "record_id": record_id,
        "previous_table_id": previous_table,
        "table_id": next_table,
        "values": values
    }))
}

pub async fn delete_form_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Query(query): Query<IdempotencyQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.delete").await?;
    ensure_record_scope_allows_owner(
        &state,
        form.id,
        &role,
        actor_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    set_record_archived(
        &state,
        &form,
        record,
        actor_id,
        ArchiveCaller::Console { role: &role, is_bot },
        true,
        query.idempotency_key,
    )
    .await?;
    state.cache().bump_epoch(&format!("form:{}", form.id)).await;
    Ok(ApiResponse::ok())
}

pub async fn restore_form_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Query(query): Query<IdempotencyQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (actor_id, role, is_bot) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "record.delete").await?;
    ensure_record_scope_allows_owner(
        &state,
        form.id,
        &role,
        actor_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    let restored = set_record_archived(
        &state,
        &form,
        record,
        actor_id,
        ArchiveCaller::Console { role: &role, is_bot },
        false,
        query.idempotency_key,
    )
    .await?;
    state.cache().bump_epoch(&format!("form:{}", form.id)).await;
    let read_policy = ReaderContext::new(&role).policy(&state.db, (&form).into()).await?;
    Ok(ApiResponse::success(
        present_record(
            crate::forms::relation_v2::Reader::console(&role, actor_id, is_bot)?,
            &state,
            restored,
            &read_policy,
        )
        .await?,
    ))
}

enum ArchiveCaller<'a> {
    Console { role: &'a str, is_bot: bool },
    Visitor(&'a crate::site::BindingWrite<'a>),
}

pub async fn archive_record_for_visitor(
    state: &AppState,
    site: &crate::site::BindingWrite<'_>,
    record: RecordResponse,
) -> Result<(), ApiError> {
    use crate::middleware::write_credential::WriteCredential;
    let visitor = match WriteCredential::current()? {
        WriteCredential::SiteVisitor { site: id, visitor }
            if id == site.caller.site.id
                && Some(visitor) == site.caller.visitor_id
                && site.caller.operator.is_none() =>
        {
            visitor
        }
        _ => return Err(ApiError::not_found("record not found")),
    };
    set_record_archived(
        state,
        &site.binding.form,
        record,
        visitor,
        ArchiveCaller::Visitor(site),
        true,
        None,
    )
    .await
    .map(|_| ())
}

async fn set_record_archived(
    state: &AppState,
    form: &FormResponse,
    record: RecordResponse,
    actor_id: Uuid,
    caller: ArchiveCaller<'_>,
    archive: bool,
    idempotency_key: Option<String>,
) -> Result<RecordResponse, ApiError> {
    let is_bot = matches!(caller, ArchiveCaller::Console { is_bot: true, .. });
    let user_id = matches!(caller, ArchiveCaller::Console { is_bot: false, .. }).then_some(actor_id);
    let idempotency_key = normalize_optional_idempotency_key(idempotency_key)?;
    let event = if archive {
        "form.record.archived"
    } else {
        "form.record.restored"
    };
    let parents = if find_idempotent_record(&state.db, form, idempotency_key.as_deref(), event)
        .await?
        .is_some()
    {
        Vec::new()
    } else {
        prepare_parents(state, record.id, actor_id, is_bot).await?
    };
    // A restore recalculates the record and its rollup parents: their rules load before the transaction.
    let rules =
        crate::extensions::rules::PreparedRules::prepare(state, form.workspace_id, form.project_id, &form.schema)
            .await?;
    let owner = crate::forms::deferred_audits::WriteTransaction::new(&state.db, state.db.begin().await?);
    let tx = owner.connection()?;
    signature_objects::guard_writer(tx, form.workspace_id, user_id).await?;
    if let ArchiveCaller::Visitor(site) = &caller {
        site.lock(tx).await?;
    }
    let plan = lock_family(tx, form, record.id, &parents, true).await?;
    let record = lock_form_record(tx, form, record.id, matches!(caller, ArchiveCaller::Visitor(_))).await?;
    let source = match caller {
        ArchiveCaller::Console { role, is_bot } => {
            signature_objects::authorize_write(
                tx,
                form,
                actor_id,
                role,
                is_bot,
                "record.delete",
                crate::forms::relation_v2::owner::user(&form.schema, &record.values),
            )
            .await?;
            json!({ "type": if is_bot { "bot" } else { "user" } })
        }
        ArchiveCaller::Visitor(site) => {
            let reader = crate::forms::relation_v2::Reader::SiteVisitor {
                site: site.caller.site.id,
                visitor: Some(actor_id),
            };
            site.check_locked_read(&record.values)?;
            crate::forms::relation_v2::owner::require_action(tx, &reader, form, &record, "delete").await?;
            json!({"kind":"site","site_id":site.caller.site.id,"binding":site.binding.row.binding_key,"visitor_actor":actor_id})
        }
    };
    if let Some(prior) = find_idempotent_record(tx, form, idempotency_key.as_deref(), event).await? {
        if prior.id != record.id {
            return Err(ApiError::Conflict("idempotency key belongs to another record".into()));
        }
        return owner.finish(Ok(record)).await;
    }
    if archive && record.archived_at.is_none() {
        ensure_required_child_tables_keep_a_row(tx, record.id).await?;
    }
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET archived_at = CASE WHEN $2 THEN COALESCE(archived_at, now()) END, updated_at=now() WHERE id=$1",
        [record.id.into(), archive.into()],
    )).await?;
    let title = if !archive && record.archived_at.is_some() {
        rules
            .clone()
            .scope(Box::pin(relation_v2::restore_values(tx, form, &record, user_id)))
            .await?
    } else {
        record.title.clone()
    };
    insert_form_event_with_idempotency(
        tx,
        form,
        Some(record.id),
        event,
        user_id,
        source,
        json!({ "record_id": record.id, "title": title }),
        idempotency_key,
    )
    .await?;
    let rollups = PendingRefresh::from_plan(plan, user_id)?;
    let result = owner
        .scope(rules.scope(Box::pin(refresh_record_family(
            state, tx, record.id, actor_id, is_bot, parents, rollups,
        ))))
        .await;
    owner.finish(result).await?;
    find_record(state, record.id).await
}

pub async fn list_record_children(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Query(query): Query<ListChildrenQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (actor_id, role, _) =
        require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &form, "form.view").await?;
    ensure_record_scope_allows_owner(
        &state,
        form.id,
        &role,
        actor_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * per_page;

    let mut where_parts = vec![
        "links.source_record_id = $1".to_string(),
        "links.target_type = 'form_record'".to_string(),
        "links.relation_type = 'parent_child'".to_string(),
        "child.archived_at IS NULL".to_string(),
    ];
    let mut values: Vec<sea_orm::Value> = vec![record_id.into()];
    // A forged link row must never expose a record from another tenant.
    values.push(record.workspace_id.into());
    where_parts.push(format!("child.workspace_id = ${}", values.len()));
    values.push(record.project_id.into());
    where_parts.push(format!("child.project_id = ${}", values.len()));
    // Bots resolve to a workspace role and are scoped like any other holder of that role
    // (`forms::permissions::role_is_form_admin`).
    if !role_is_form_admin(&role) {
        values.push(actor_id.into());
        let actor_idx = values.len();
        values.push(normalize_permission_subject_id(&role)?.into());
        let role_idx = values.len();
        where_parts.push(role_record_scope_predicate_sql("child", actor_idx, role_idx)?);
    }
    if let Some(relation_key) = normalize_optional_relation_key(query.relation_key.as_deref())? {
        values.push(relation_key.into());
        where_parts.push(format!("links.relation_key = ${}", values.len()));
    }
    if let Some(child_form_key) = normalize_optional_child_form_key(query.child_form_key.as_deref())? {
        values.push(child_form_key.into());
        where_parts.push(format!("child_form.key = ${}", values.len()));
    }

    let total_sql = format!(
        r"
            SELECT COUNT(*)::bigint AS count
            FROM form_record_links links
            JOIN form_records child ON child.id::text = links.target_id
            JOIN project_forms child_form ON child_form.id = child.form_id
            WHERE {}
        ",
        where_parts.join(" AND ")
    );
    let total = count_query(&state.db, &total_sql, values.clone()).await?;
    values.push(per_page.into());
    values.push(offset.into());
    let limit_idx = values.len() - 1;
    let offset_idx = values.len();
    let sql = format!(
        r"
            SELECT links.id AS link_id, links.relation_key, links.relation_type,
                   child.id AS record_id, child.workspace_id, child.project_id, child.form_id,
                   child.title, child.values, child.source, child.schema_version,
                   child.created_by, child.updated_by, child.archived_at, child.created_at, child.updated_at
            FROM form_record_links links
            JOIN form_records child ON child.id::text = links.target_id
            JOIN project_forms child_form ON child_form.id = child.form_id
            WHERE {}
            ORDER BY links.created_at DESC
            LIMIT ${limit_idx} OFFSET ${offset_idx}
        ",
        where_parts.join(" AND ")
    );
    let rows = ChildRecordRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .all(&state.db)
        .await?;
    let mut links = Vec::with_capacity(rows.len());
    let mut by_form: HashMap<Uuid, Vec<RecordResponse>> = HashMap::new();
    for row in rows {
        let record = RecordResponse {
            id: row.record_id,
            workspace_id: row.workspace_id,
            project_id: row.project_id,
            form_id: row.form_id,
            title: row.title,
            values: row.values,
            source: row.source,
            schema_version: row.schema_version,
            created_by: row.created_by,
            updated_by: row.updated_by,
            archived_at: row.archived_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
            owned_by_me: false,
            secrets: crate::forms::secrets::markers::RecordSecrets::default(),
        };
        links.push((row.link_id, row.relation_key, row.relation_type, row.record_id));
        by_form.entry(row.form_id).or_default().push(record);
    }
    let mut visible: HashMap<Uuid, Vec<RecordResponse>> = HashMap::new();
    for (id, records) in by_form {
        let child_form = find_form(&state, id).await?;
        let (_, child_role, is_bot) =
            require_form_action(&state, &claims, bot.as_ref().map(|b| &b.0), &child_form, "form.view").await?;
        let policy = ReaderContext::new(&child_role)
            .policy(&state.db, (&child_form).into())
            .await?;
        let reader = crate::forms::relation_v2::Reader::console(&child_role, actor_id, is_bot)?;
        for record in super::present_records(reader, &state, records, &policy).await? {
            visible.entry(record.id).or_default().push(record);
        }
    }
    let items = links
        .into_iter()
        .map(|(link_id, relation_key, relation_type, record_id)| {
            Ok(ChildRecordResponse {
                link_id,
                relation_key,
                relation_type,
                record: visible
                    .get_mut(&record_id)
                    .and_then(Vec::pop)
                    .ok_or(ApiError::Internal)?,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;

    Ok(ApiResponse::success(PaginatedData {
        items,
        total,
        page,
        per_page,
        total_pages: total_pages(total, per_page),
    }))
}

pub async fn create_child_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(record_id): Path<Uuid>,
    Json(req): Json<CreateChildRecordRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let parent_record = find_record(&state, record_id).await?;
    let parent_form = find_form(&state, parent_record.form_id).await?;
    let (actor_id, parent_role, is_bot) = require_form_action(
        &state,
        &claims,
        bot.as_ref().map(|b| &b.0),
        &parent_form,
        "record.update",
    )
    .await?;
    ensure_record_scope_allows_owner(
        &state,
        parent_form.id,
        &parent_role,
        actor_id,
        crate::forms::relation_v2::owner::user(&parent_form.schema, &parent_record.values),
    )
    .await?;
    let child_form = resolve_child_form(
        &state,
        parent_form.workspace_id,
        parent_form.project_id,
        req.child_form_id,
        req.child_form_key.as_deref(),
    )
    .await?;
    let (_, child_role, _) = require_form_action(
        &state,
        &claims,
        bot.as_ref().map(|b| &b.0),
        &child_form,
        "record.create",
    )
    .await?;
    let relation_key = validate_parent_child_relation(&parent_form.schema, &child_form.key, &req.relation_key)?;
    let metadata = ensure_json_object(req.metadata.unwrap_or_else(|| json!({})), "metadata")?;
    let link_id = Uuid::new_v4();
    let parent = ParentLink {
        parent: prepare_parent(&state, record_id, actor_id, is_bot).await?,
        relation: relation_key,
        metadata,
        id: link_id,
    };
    let (child_record, parents) = Box::pin(create_record_with_parent(
        &state,
        &child_form,
        actor_id,
        &child_role,
        is_bot,
        CreateRecordRequest {
            values: req.values,
            title: req.title,
            source: req.source,
            idempotency_key: None,
            deferred_secret_fields: Vec::new(),
        },
        Some(parent),
    ))
    .await?;
    let link = find_link(&state, link_id).await?;
    let read_policy = ReaderContext::new(&child_role)
        .policy(&state.db, (&child_form).into())
        .await?;

    let carried = parents_carried_for_reader(&state, parents, &child_role).await?;
    Ok(ApiResponse::success(ChildRecordMutationResponse {
        link,
        record: present_record(
            crate::forms::relation_v2::Reader::console(&child_role, actor_id, is_bot)?,
            &state,
            child_record,
            &read_policy,
        )
        .await?,
        carried,
    }))
}

pub async fn update_child_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((record_id, child_record_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdateChildRecordRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let parent_record = find_record(&state, record_id).await?;
    let parent_form = find_form(&state, parent_record.form_id).await?;
    let (actor_id, _, is_bot) = require_form_action(
        &state,
        &claims,
        bot.as_ref().map(|b| &b.0),
        &parent_form,
        "record.update",
    )
    .await?;
    let child_record = find_record(&state, child_record_id).await?;
    let child_form = find_form(&state, child_record.form_id).await?;
    let (_, child_role, _) = require_form_action(
        &state,
        &claims,
        bot.as_ref().map(|b| &b.0),
        &child_form,
        "record.update",
    )
    .await?;
    ensure_record_scope_allows_owner(
        &state,
        child_form.id,
        &child_role,
        actor_id,
        crate::forms::relation_v2::owner::user(&child_form.schema, &child_record.values),
    )
    .await?;
    let relation_key = match req.relation_key.as_deref() {
        Some(relation_key) => Some(validate_parent_child_relation(
            &parent_form.schema,
            &child_form.key,
            relation_key,
        )?),
        None => None,
    };
    let link = find_parent_child_link(&state, record_id, child_record_id, relation_key.as_deref()).await?;
    let (updated, parents) = Box::pin(update_record_for_form(
        &state,
        &child_form,
        child_record,
        actor_id,
        &child_role,
        is_bot,
        UpdateRecordRequest {
            values: req.values,
            title: req.title,
            source: req.source,
            idempotency_key: None,
            expected_updated_at: None,
            expected_schema_version: None,
        },
        None,
    ))
    .await?;
    let read_policy = ReaderContext::new(&child_role)
        .policy(&state.db, (&child_form).into())
        .await?;

    let carried = parents_carried_for_reader(&state, parents, &child_role).await?;
    Ok(ApiResponse::success(ChildRecordMutationResponse {
        link,
        record: present_record(
            crate::forms::relation_v2::Reader::console(&child_role, actor_id, is_bot)?,
            &state,
            updated,
            &read_policy,
        )
        .await?,
        carried,
    }))
}

pub async fn archive_child_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((record_id, child_record_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<ChildRecordRelationQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let parent_record = find_record(&state, record_id).await?;
    let parent_form = find_form(&state, parent_record.form_id).await?;
    let (actor_id, parent_role, is_bot) = require_form_action(
        &state,
        &claims,
        bot.as_ref().map(|b| &b.0),
        &parent_form,
        "record.update",
    )
    .await?;
    ensure_record_scope_allows_owner(
        &state,
        parent_form.id,
        &parent_role,
        actor_id,
        crate::forms::relation_v2::owner::user(&parent_form.schema, &parent_record.values),
    )
    .await?;
    let child_record = find_record(&state, child_record_id).await?;
    let child_form = find_form(&state, child_record.form_id).await?;
    let (_, child_role, _) = require_form_action(
        &state,
        &claims,
        bot.as_ref().map(|b| &b.0),
        &child_form,
        "record.delete",
    )
    .await?;
    ensure_record_scope_allows_owner(
        &state,
        child_form.id,
        &child_role,
        actor_id,
        crate::forms::relation_v2::owner::user(&child_form.schema, &child_record.values),
    )
    .await?;
    let relation_key = match query.relation_key.as_deref() {
        Some(relation_key) => Some(validate_parent_child_relation(
            &parent_form.schema,
            &child_form.key,
            relation_key,
        )?),
        None => None,
    };
    let link = find_parent_child_link(&state, record_id, child_record_id, relation_key.as_deref()).await?;
    let archived = set_record_archived(
        &state,
        &child_form,
        child_record,
        actor_id,
        ArchiveCaller::Console {
            role: &child_role,
            is_bot,
        },
        true,
        None,
    )
    .await?;
    let read_policy = ReaderContext::new(&child_role)
        .policy(&state.db, (&child_form).into())
        .await?;

    Ok(ApiResponse::success(ChildRecordMutationResponse {
        link,
        record: present_record(
            crate::forms::relation_v2::Reader::console(&child_role, actor_id, is_bot)?,
            &state,
            archived,
            &read_policy,
        )
        .await?,
        carried: Vec::new(),
    }))
}

pub async fn restore_child_record(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((record_id, child_record_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<ChildRecordRelationQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let parent_record = find_record(&state, record_id).await?;
    let parent_form = find_form(&state, parent_record.form_id).await?;
    let (actor_id, parent_role, is_bot) = require_form_action(
        &state,
        &claims,
        bot.as_ref().map(|b| &b.0),
        &parent_form,
        "record.update",
    )
    .await?;
    ensure_record_scope_allows_owner(
        &state,
        parent_form.id,
        &parent_role,
        actor_id,
        crate::forms::relation_v2::owner::user(&parent_form.schema, &parent_record.values),
    )
    .await?;
    let child_record = find_record(&state, child_record_id).await?;
    let child_form = find_form(&state, child_record.form_id).await?;
    let (_, child_role, _) = require_form_action(
        &state,
        &claims,
        bot.as_ref().map(|b| &b.0),
        &child_form,
        "record.delete",
    )
    .await?;
    ensure_record_scope_allows_owner(
        &state,
        child_form.id,
        &child_role,
        actor_id,
        crate::forms::relation_v2::owner::user(&child_form.schema, &child_record.values),
    )
    .await?;
    let relation_key = match query.relation_key.as_deref() {
        Some(relation_key) => Some(validate_parent_child_relation(
            &parent_form.schema,
            &child_form.key,
            relation_key,
        )?),
        None => None,
    };
    let link = find_parent_child_link(&state, record_id, child_record_id, relation_key.as_deref()).await?;
    let restored = set_record_archived(
        &state,
        &child_form,
        child_record,
        actor_id,
        ArchiveCaller::Console {
            role: &child_role,
            is_bot,
        },
        false,
        None,
    )
    .await?;
    let read_policy = ReaderContext::new(&child_role)
        .policy(&state.db, (&child_form).into())
        .await?;

    Ok(ApiResponse::success(ChildRecordMutationResponse {
        link,
        record: present_record(
            crate::forms::relation_v2::Reader::console(&child_role, actor_id, is_bot)?,
            &state,
            restored,
            &read_policy,
        )
        .await?,
        carried: Vec::new(),
    }))
}

async fn resolve_child_form(
    state: &AppState,
    workspace_id: Uuid,
    project_id: Uuid,
    child_form_id: Option<Uuid>,
    child_form_key: Option<&str>,
) -> Result<FormResponse, ApiError> {
    if let Some(child_form_id) = child_form_id {
        let form = find_form(state, child_form_id).await?;
        if form.workspace_id != workspace_id || form.project_id != project_id || form.archived_at.is_some() {
            return Err(ApiError::NotFound("child form not found".to_string()));
        }
        return Ok(form);
    }
    let child_form_key = child_form_key
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::BadRequest("child_form_id or child_form_key is required".to_string()))?;
    let child_form_key = normalize_key(child_form_key).map_err(ApiError::BadRequest)?;
    FormResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, project_id, key, name, description, icon, color,
                   title_template, schema, detail_layout, schema_version, created_by, archived_at, created_at, updated_at
            FROM project_forms
            WHERE workspace_id = $1 AND project_id = $2 AND key = $3 AND archived_at IS NULL
        ",
        vec![workspace_id.into(), project_id.into(), child_form_key.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("child form not found".to_string()))
}

async fn create_parent_child_link(
    tx: &DatabaseTransaction,
    link: ParentLink,
    child_record_id: Uuid,
    actor_id: Uuid,
    is_bot: bool,
) -> Result<PreparedParent, ApiError> {
    let ParentLink {
        parent,
        relation: relation_key,
        metadata,
        id: link_id,
    } = link;
    let parent_id = parent.staged.record_id;
    let created_by = (!is_bot).then_some(actor_id);
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            INSERT INTO form_record_links (
                id, workspace_id, project_id, source_record_id, target_type,
                target_id, relation_key, relation_type, metadata, created_by, created_at
            )
            VALUES ($1, $2, $3, $4, 'form_record', $5, $6, 'parent_child', $7, $8, now())
        ",
        vec![
            link_id.into(),
            parent.form.workspace_id.into(),
            parent.form.project_id.into(),
            parent_id.into(),
            child_record_id.to_string().into(),
            relation_key.clone().into(),
            metadata.into(),
            created_by.into(),
        ],
    ))
    .await?;
    insert_form_event(
        tx,
        &parent.form,
        Some(parent_id),
        "form.record.child_created",
        created_by,
        json!({ "type": if is_bot { "bot" } else { "user" }, "actor_id": actor_id }),
        json!({
            "link_id": link_id,
            "parent_record_id": parent_id,
            "child_record_id": child_record_id,
            "relation_key": relation_key
        }),
    )
    .await?;
    Ok(parent)
}

pub async fn calculate_values(
    state: &AppState,
    form: &FormResponse,
    record_id: Option<Uuid>,
    values: Value,
) -> Result<Value, ApiError> {
    calculate_values_with_existing(&state.db, form, record_id, None, values).await
}

/// Runs the calculation pipeline against the record as it will look after the write.
///
/// Formula arguments are resolved from the stored record merged with the caller's payload, so a
/// partial update — the only kind a caller with `read:false` on a formula input can send — no longer
/// fails with `formula field 'x' is missing`. Only the values the calculation changed are folded
/// back onto the caller's payload, so nothing downstream mistakes a stored value for a submitted
/// one: the field-level write policy is checked before this against the raw payload, autonumber
/// still resolves its own carry-over from `existing_values`, and normalization still sees exactly
/// the keys the caller mentioned plus the calculated fields.
pub async fn calculate_values_with_existing<C: ConnectionTrait>(
    db: &C,
    form: &FormResponse,
    record_id: Option<Uuid>,
    existing_values: Option<&Value>,
    values: Value,
) -> Result<Value, ApiError> {
    calculate_with_declarations(
        db,
        form,
        record_id,
        existing_values,
        values,
        &crate::forms::relation_v2::ReverseDeclarations::default(),
    )
    .await
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static TRACK_EVALUATIONS: (Uuid,std::cell::Cell<usize>);
}

pub async fn calculate_with_declarations<C: ConnectionTrait>(
    db: &C,
    form: &FormResponse,
    record_id: Option<Uuid>,
    existing_values: Option<&Value>,
    values: Value,
    declarations: &crate::forms::relation_v2::ReverseDeclarations,
) -> Result<Value, ApiError> {
    #[cfg(test)]
    let _ = TRACK_EVALUATIONS.try_with(|(tracked, count)| {
        if record_id == Some(*tracked) {
            count.set(count.get() + 1);
        }
    });
    let seeded = merge_values_for_calculation(&form.schema, &values, existing_values).map_err(ApiError::BadRequest)?;
    let mut input = seeded.clone();
    Box::pin(crate::forms::relation_v2::rollup_values(
        db,
        form,
        record_id,
        &mut input,
        declarations,
    ))
    .await?;
    let calculated = evaluate_calculated_values(&form.schema, input).map_err(|e| match e.as_str() {
        "decimal overflow" => crate::forms::relation_v2::Refusal::DecimalOverflow.error(),
        "formula divide by zero" => crate::forms::relation_v2::Refusal::DecimalDivideByZero.error(),
        _ => ApiError::BadRequest(e),
    })?;
    let calculated = apply_child_aggregates(db, form, record_id, calculated).await?;
    overlay_calculated_values(values, &seeded, &calculated).map_err(ApiError::BadRequest)
}

pub async fn apply_autonumber_values(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    existing_values: Option<&Value>,
    values: Value,
) -> Result<Value, ApiError> {
    let mut output = values
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::BadRequest("values must be a JSON object".to_string()))?;
    let autonumber_fields = autonumber_schema_fields(&form.schema);
    if autonumber_fields.is_empty() {
        return Ok(Value::Object(output));
    }

    for field in autonumber_fields {
        if let Some(existing) = existing_values.and_then(|item| item.get(&field.key))
            && !existing.is_null()
        {
            output.insert(field.key, existing.clone());
            continue;
        }
        let next_number = next_autonumber_ordinal(tx, form.id, &field.key).await? + 1;
        output.insert(
            field.key,
            Value::String(format!("{}{:0width$}", field.prefix, next_number, width = field.width)),
        );
    }

    Ok(Value::Object(output))
}

#[derive(Debug, Clone)]
struct AutonumberSchemaField {
    key: String,
    prefix: String,
    width: usize,
}

pub fn autonumber_keys(schema: &Value) -> Vec<String> {
    autonumber_schema_fields(schema).into_iter().map(|f| f.key).collect()
}

fn autonumber_schema_fields(schema: &Value) -> Vec<AutonumberSchemaField> {
    schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|field| {
            let object = field.as_object()?;
            if object.get("type").and_then(Value::as_str) != Some("autonumber") {
                return None;
            }
            let key = object.get("key").and_then(Value::as_str)?.trim();
            if key.is_empty() {
                return None;
            }
            let config = object.get("autonumber").and_then(Value::as_object);
            let prefix = config
                .and_then(|item| item.get("prefix"))
                .and_then(Value::as_str)
                .map_or_else(|| "AUTO-".to_string(), str::to_string);
            let width = config
                .and_then(|item| item.get("width"))
                .and_then(Value::as_u64)
                .unwrap_or(6)
                .clamp(1, 18) as usize;
            Some(AutonumberSchemaField {
                key: key.to_string(),
                prefix,
                width,
            })
        })
        .collect()
}

async fn next_autonumber_ordinal(tx: &DatabaseTransaction, form_id: Uuid, field_key: &str) -> Result<i64, ApiError> {
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT COALESCE(
                MAX(NULLIF(regexp_replace(values ->> $2, '\D', '', 'g'), '')::bigint),
                0
            )::bigint AS count
            FROM form_records
            WHERE form_id = $1
              AND values ? $2
        ",
        vec![form_id.into(), field_key.to_string().into()],
    ))
    .await?
    .ok_or_else(|| ApiError::Internal)?
    .try_get::<i64>("", "count")
    .map_err(ApiError::from)
}

async fn apply_child_aggregates<C: ConnectionTrait>(
    db: &C,
    form: &FormResponse,
    record_id: Option<Uuid>,
    values: Value,
) -> Result<Value, ApiError> {
    let Some(parent_record_id) = record_id else {
        return Ok(values);
    };
    let mut output = values
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::BadRequest("values must be a JSON object".to_string()))?;
    let fields = parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
    let schema_fields = form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    for field in fields {
        let Some(field_schema) = schema_fields
            .iter()
            .find(|item| item.get("key").and_then(Value::as_str) == Some(field.key.as_str()))
        else {
            continue;
        };
        let Some(formula) = field_schema.get("formula").and_then(Value::as_object) else {
            continue;
        };
        let Some(op) = formula.get("op").and_then(Value::as_str) else {
            continue;
        };
        if !op.starts_with("child_") {
            continue;
        }
        let relation_key = formula
            .get("relation_key")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::BadRequest("child aggregate formula requires relation_key".to_string()))
            .and_then(|value| normalize_key(value).map_err(ApiError::BadRequest))?;
        let child_field = formula.get("field").and_then(Value::as_str).map(str::to_string);
        let aggregate = child_aggregate_decimal(
            db,
            (form.workspace_id, form.project_id),
            parent_record_id,
            &relation_key,
            child_field.as_deref(),
            op,
        )
        .await?;
        let field_value = child_aggregate_field_value(&field, aggregate)?;
        output.insert(field.key.clone(), field_value);
    }

    Ok(Value::Object(output))
}

/// Child rows are restricted to the parent's workspace and project so a forged link row can never
/// pull a decimal value out of another tenant.
pub(super) const CHILD_AGGREGATE_COUNT_SQL: &str = r"
    SELECT COUNT(*)::bigint AS count
    FROM form_record_links links
    JOIN form_records child
      ON links.target_id ~ '^[0-9a-fA-F-]{36}$'
     AND child.id = links.target_id::uuid
    WHERE links.source_record_id = $1
      AND links.target_type = 'form_record'
      AND links.relation_type = 'parent_child'
      AND links.relation_key = $2
      AND child.workspace_id = $3
      AND child.project_id = $4
      AND child.archived_at IS NULL
";

pub(super) const CHILD_AGGREGATE_DECIMAL_SQL: &str = r"
    SELECT field_index.value_decimal::text AS decimal
    FROM form_record_links links
    JOIN form_records child
      ON links.target_id ~ '^[0-9a-fA-F-]{36}$'
     AND child.id = links.target_id::uuid
    JOIN form_record_field_index field_index
      ON field_index.record_id = child.id
     AND field_index.field_key = $3
    WHERE links.source_record_id = $1
      AND links.target_type = 'form_record'
      AND links.relation_type = 'parent_child'
      AND links.relation_key = $2
      AND child.workspace_id = $4
      AND child.project_id = $5
      AND child.archived_at IS NULL
      AND field_index.value_decimal IS NOT NULL
";

async fn child_aggregate_decimal<C: ConnectionTrait>(
    db: &C,
    tenant: (Uuid, Uuid),
    parent_record_id: Uuid,
    relation_key: &str,
    child_field: Option<&str>,
    op: &str,
) -> Result<Decimal, ApiError> {
    let (workspace_id, project_id) = tenant;
    if op == "child_count" && child_field.is_none() {
        let count = count_query(
            db,
            CHILD_AGGREGATE_COUNT_SQL,
            vec![
                parent_record_id.into(),
                relation_key.to_string().into(),
                workspace_id.into(),
                project_id.into(),
            ],
        )
        .await?;
        return Ok(Decimal::from(count));
    }
    let child_field = child_field
        .ok_or_else(|| ApiError::BadRequest("child aggregate formula requires field".to_string()))
        .and_then(|value| normalize_key(value).map_err(ApiError::BadRequest))?;
    let rows = ChildDecimalRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        CHILD_AGGREGATE_DECIMAL_SQL,
        vec![
            parent_record_id.into(),
            relation_key.to_string().into(),
            child_field.into(),
            workspace_id.into(),
            project_id.into(),
        ],
    ))
    .all(db)
    .await?;
    let decimals = rows
        .into_iter()
        .filter_map(|row| row.decimal)
        .map(|value| Decimal::from_str(value.trim()).map_err(|_| ApiError::Internal))
        .collect::<Result<Vec<_>, _>>()?;

    match op {
        "child_sum" => Ok(decimals.into_iter().sum()),
        "child_count" => Ok(Decimal::from(decimals.len())),
        "child_min" => Ok(decimals.into_iter().min().unwrap_or(Decimal::ZERO)),
        "child_max" => Ok(decimals.into_iter().max().unwrap_or(Decimal::ZERO)),
        _ => Err(ApiError::BadRequest("unsupported child aggregate op".to_string())),
    }
}

fn child_aggregate_field_value(field: &FormField, value: Decimal) -> Result<Value, ApiError> {
    field_type(&field.field_type)
        .ok_or(ApiError::Internal)?
        .aggregate_output(field, value)
        .map_err(ApiError::BadRequest)
}

#[derive(Debug, FromQueryResult)]
struct ParentRequiredChildTableRow {
    relation_key: String,
    parent_record_id: Uuid,
    parent_schema: Value,
    remaining_children: i64,
}

/// Every parent this record hangs under as a `parent_child` row, with the parent's schema and the
/// number of *other* live child rows sharing the same `relation_key`. Sibling counting excludes the
/// record being archived and already archived rows, so `remaining_children = 0` means archiving
/// empties that child table.
pub(super) const PARENT_REQUIRED_CHILD_TABLES_SQL: &str = r"
    SELECT links.relation_key,
           links.source_record_id AS parent_record_id,
           parent_form.schema AS parent_schema,
           (
               SELECT COUNT(*)::bigint
               FROM form_record_links sibling_links
               JOIN form_records sibling
                 ON sibling_links.target_id ~ '^[0-9a-fA-F-]{36}$'
                AND sibling.id = sibling_links.target_id::uuid
               WHERE sibling_links.source_record_id = links.source_record_id
                 AND sibling_links.relation_key = links.relation_key
                 AND sibling_links.target_type = 'form_record'
                 AND sibling_links.relation_type = 'parent_child'
                 AND sibling.id <> child.id
                 AND sibling.archived_at IS NULL
                 AND sibling.workspace_id = parent.workspace_id
                 AND sibling.project_id = parent.project_id
           ) AS remaining_children
    FROM form_record_links links
    JOIN form_records parent ON parent.id = links.source_record_id
    JOIN project_forms parent_form ON parent_form.id = parent.form_id
    JOIN form_records child
      ON links.target_id ~ '^[0-9a-fA-F-]{36}$'
     AND child.id = links.target_id::uuid
    WHERE links.target_type = 'form_record'
      AND links.relation_type = 'parent_child'
      AND links.target_id = $1
      AND parent.archived_at IS NULL
      AND parent.workspace_id = child.workspace_id
      AND parent.project_id = child.project_id
";

/// Whether `relation_key` names a required `child_table` on the parent schema that archiving would
/// leave with no rows. Kept separate from the query so the rule itself is testable without a
/// database.
pub(super) fn required_child_table_would_be_emptied(
    parent_schema: &Value,
    relation_key: &str,
    remaining_children: i64,
) -> Result<bool, ApiError> {
    if remaining_children > 0 {
        return Ok(false);
    }
    let fields = parse_fields(parent_schema).map_err(ApiError::BadRequest)?;
    Ok(fields
        .iter()
        .any(|field| field.key == relation_key && field.required && field.field_type == "child_table"))
}

/// Enforces required `child_table` fields at the only operation that can violate them.
///
/// A child table's rows are separate records linked by `form_record_links`, never values on the
/// parent, so "this child table has at least one row" cannot be checked while normalizing the
/// parent's values — a parent has no rows the instant it is created, and normalization runs again
/// on every later write including the recalculation triggered by adding the first row. What can be
/// checked is the row count, and the only request that can drive it to zero is archiving the last
/// row, so that request is where the constraint is enforced.
async fn ensure_required_child_tables_keep_a_row(
    tx: &DatabaseTransaction,
    child_record_id: Uuid,
) -> Result<(), ApiError> {
    let parents = ParentRequiredChildTableRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        PARENT_REQUIRED_CHILD_TABLES_SQL,
        vec![child_record_id.to_string().into()],
    ))
    .all(tx)
    .await?;
    for parent in parents {
        if required_child_table_would_be_emptied(
            &parent.parent_schema,
            &parent.relation_key,
            parent.remaining_children,
        )? {
            return Err(ApiError::BadRequest(format!(
                "field '{}' requires at least one child row on record {}",
                parent.relation_key, parent.parent_record_id
            )));
        }
    }
    Ok(())
}

/// Parents to recalculate after a child record changed. The child is joined on its uuid primary key
/// (guarded by a uuid shaped `target_id`) like the child aggregates are, so the lookup stays
/// indexable instead of casting every `form_records.id` to text.
pub(super) const RECALCULATE_PARENT_RECORDS_SQL: &str = r"
    SELECT DISTINCT links.source_record_id
    FROM form_record_links links
    JOIN form_records parent ON parent.id = links.source_record_id
    JOIN form_records child
      ON links.target_id ~ '^[0-9a-fA-F-]{36}$'
     AND child.id = links.target_id::uuid
    WHERE links.target_type = 'form_record'
      AND links.relation_type = 'parent_child'
      AND links.target_id = $1
      AND parent.workspace_id = child.workspace_id
      AND parent.project_id = child.project_id
    ORDER BY links.source_record_id LIMIT 2001
";

/// The outcome of one parent recalculation: its form and the rule failures it carried.
pub struct RecalculatedParent {
    form_id: Uuid,
    carried: Vec<CarriedError>,
}

/// The carried items of recalculated parents, without fields the reader may not read there.
async fn parents_carried_for_reader(
    state: &AppState,
    parents: Vec<RecalculatedParent>,
    role: &str,
) -> Result<Vec<CarriedError>, ApiError> {
    let mut carried = Vec::new();
    for parent in parents.into_iter().filter(|parent| !parent.carried.is_empty()) {
        let denied = denied_read_field_keys(state, parent.form_id, role).await?;
        carried.extend(
            parent
                .carried
                .into_iter()
                .filter(|item| !denied.contains(&item.error.key)),
        );
    }
    Ok(carried)
}

async fn parent_ids(db: &impl ConnectionTrait, child: Uuid) -> Result<Vec<Uuid>, ApiError> {
    let rows = ParentRecordRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        RECALCULATE_PARENT_RECORDS_SQL,
        [child.to_string().into()],
    ))
    .all(db)
    .await?;
    if rows.len() > relation_v2::MAX_ANCESTORS {
        return Err(relation_v2::Refusal::WorkLimit.error());
    }
    Ok(rows.into_iter().map(|row| row.source_record_id).collect())
}

pub(super) struct PreparedParent {
    form: FormResponse,
    staged: Staged,
    pub(super) rules: crate::extensions::rules::PreparedRules,
    role: String,
}

async fn prepare_parents(
    state: &AppState,
    child: Uuid,
    actor: Uuid,
    is_bot: bool,
) -> Result<Vec<PreparedParent>, ApiError> {
    let mut parents = Vec::new();
    for id in parent_ids(&state.db, child).await? {
        parents.push(prepare_parent(state, id, actor, is_bot).await?);
    }
    Ok(parents)
}

// Acquire all form locks before record locks and use a common order for overlapping families.
// Binding callers have already locked the project and binding.
pub(super) async fn lock_family(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    child: Uuid,
    parents: &[PreparedParent],
    membership: bool,
) -> Result<relation_v2::WritePlan, ApiError> {
    let forms = std::iter::once(form.id)
        .chain(parents.iter().map(|p| p.form.id))
        .collect::<Vec<_>>();
    let family = parents.iter().map(|p| p.staged.record_id).collect::<Vec<_>>();
    crate::locks::lock_relation_forms(tx, &forms).await?;
    let source = if membership {
        relation_v2::Source::Membership(child)
    } else {
        relation_v2::Source::Recalculate(child)
    };
    let plan = relation_v2::plan_write(
        tx,
        form,
        &relation_v2::Reader::System,
        source,
        relation_v2::Family::Prepared(&family),
        None,
    )
    .await?;
    crate::locks::lock_record_rows(tx, &plan.records).await?;
    Ok(plan)
}

/// Before the new legacy edge exists, seed its parent with the outputs that membership changes.
pub(super) async fn plan_parent_link(
    tx: &DatabaseTransaction,
    child_form: &FormResponse,
    child: Uuid,
    parent: &PreparedParent,
    relation: &str,
) -> Result<PendingRefresh, ApiError> {
    let id = parent.staged.record_id;
    crate::locks::lock_relation_forms(tx, &[child_form.id, parent.form.id]).await?;
    let mut plan = relation_v2::plan_write(
        tx,
        &parent.form,
        &relation_v2::Reader::System,
        relation_v2::Source::Create(None),
        relation_v2::Family::NewLink(id, relation),
        None,
    )
    .await?;
    plan.records.push(child);
    crate::locks::lock_record_rows(tx, &plan.records).await?;
    PendingRefresh::from_plan(plan, None)
}

async fn refresh_record_family(
    state: &AppState,
    tx: &DatabaseTransaction,
    child: Uuid,
    actor: Uuid,
    is_bot: bool,
    parents: Vec<PreparedParent>,
    rollups: PendingRefresh,
) -> Result<Vec<RecalculatedParent>, ApiError> {
    if !parent_ids(tx, child)
        .await?
        .into_iter()
        .eq(parents.iter().map(|p| p.staged.record_id))
    {
        return Err(ApiError::VersionConflict("record_version_conflict"));
    }
    refresh_prepared_parents(state, tx, actor, is_bot, parents, rollups).await
}

pub(super) async fn refresh_prepared_parents(
    state: &AppState,
    tx: &DatabaseTransaction,
    actor: Uuid,
    is_bot: bool,
    parents: Vec<PreparedParent>,
    mut rollups: PendingRefresh,
) -> Result<Vec<RecalculatedParent>, ApiError> {
    let mut results = Vec::with_capacity(parents.len());
    let mut prepared: HashMap<_, _> = parents.into_iter().map(|p| (p.staged.record_id, p)).collect();
    for id in std::mem::take(&mut rollups.order) {
        if let Some(parent) = prepared.remove(&id) {
            results.push(recalculate_parent(state, tx, parent, actor, is_bot, Some(&mut rollups)).await?);
        } else {
            rollups.refresh(tx, state, id).await?;
        }
    }
    Ok(results)
}

pub(super) async fn prepare_parent(
    state: &AppState,
    record_id: Uuid,
    actor_id: Uuid,
    is_bot: bool,
) -> Result<PreparedParent, ApiError> {
    let record = find_record(state, record_id).await?;
    let form = find_form(state, record.form_id).await?;
    let role = signature_objects::writer_role(&state.db, &form, actor_id, is_bot).await?;
    signature_objects::authorize_write(
        &state.db,
        &form,
        actor_id,
        &role,
        is_bot,
        "record.update",
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    // A parent recalculated after a child write: its plugin rules are loaded before its transaction.
    let rules =
        crate::extensions::rules::PreparedRules::prepare(state, form.workspace_id, form.project_id, &form.schema)
            .await?;
    let staged = signature_objects::prepare(
        &state.db,
        &form,
        record_id,
        Some(actor_id),
        &record.values,
        Some(&record.values),
    )
    .await?;
    Ok(PreparedParent {
        form,
        staged,
        rules,
        role,
    })
}

pub(super) async fn recalculate_parent(
    state: &AppState,
    tx: &DatabaseTransaction,
    parent: PreparedParent,
    actor_id: Uuid,
    is_bot: bool,
    rollups: Option<&mut PendingRefresh>,
) -> Result<RecalculatedParent, ApiError> {
    let PreparedParent {
        form,
        role,
        rules,
        staged,
    } = parent;
    let record_id = staged.record_id;
    let updated_by = (!is_bot).then_some(actor_id);
    let event_type = "form.record.child_aggregate.updated";
    let source = json!({ "type": "system", "operation": event_type });
    let record = lock_form_record(tx, &form, record_id, false).await?;
    signature_objects::authorize_write(
        tx,
        &form,
        actor_id,
        &role,
        is_bot,
        "record.update",
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    let counter = if let Some(rollups) = rollups {
        rules.clone().scope(rollups.counter_values(tx, &form, &record)).await?
    } else {
        None
    };
    let is_counter = counter.is_some();
    let (mut values, carried) = if let Some(values) = counter {
        crate::plugins::hooks::run_field_validator_hooks_with_conn(
            tx,
            state,
            form.workspace_id,
            form.project_id,
            form.id,
            &form.key,
            &form.schema,
            &values,
        )
        .await?;
        (values, Vec::new())
    } else {
        let calculated =
            calculate_values_with_existing(tx, &form, Some(record_id), None, record.values.clone()).await?;
        let with_autonumber = apply_autonumber_values(tx, &form, Some(&record.values), calculated).await?;
        let ctx = write_context(
            &form,
            Some(record_id),
            RuleCaller::system(),
            Writer::Recalculate,
            BTreeSet::new(),
        );
        let recalculated = rules
            .scope(validate_recalculated(tx, &form, &ctx, with_autonumber, &record.values))
            .await?;
        let carried = CarriedError::for_reader(recalculated.carried, Some(record_id), &BTreeSet::new());
        log_carried(form.id, &carried);
        (recalculated.values, carried)
    };
    signature_objects::check_changed_fields(tx, &form, &role, &record.values, &values).await?;
    let entries = annotate_signature_audit_entries(
        staged.attach(tx, &form, &mut values, Some(&record.values)).await?,
        if is_bot { "bot" } else { "user" },
        actor_id,
        "record.recalculate",
        form.id,
        record_id,
        form.schema_version,
    );
    let source = append_signature_audit_source(
        with_stored_signature_media(source, record.source.get("signature_media").cloned()),
        entries,
    )?;
    sync_attachments(tx, record_id, &values, &form.schema, Some(&record.values)).await?;
    persist_recalculation(tx, &form, record_id, &values, &source, updated_by).await?;
    if is_counter {
        relation_v2::counter_event(tx, &form, &record, &values, updated_by).await?;
    } else {
        let event_payload = json!({ "record_id": record_id, "values": values });
        insert_form_event(
            tx,
            &form,
            Some(record_id),
            event_type,
            updated_by,
            source,
            event_payload,
        )
        .await?;
    }
    Ok(RecalculatedParent {
        form_id: form.id,
        carried,
    })
}

async fn persist_recalculation(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record_id: Uuid,
    values: &Value,
    source: &Value,
    updated_by: Option<Uuid>,
) -> Result<(), ApiError> {
    let title = render_title(&form.title_template, record_id, values);
    crate::forms::relation_v2::persist_values(tx, form, record_id, values, &title, None).await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET source=$2,schema_version=$3,updated_by=$4,updated_at=now() WHERE id=$1",
        [
            record_id.into(),
            source.clone().into(),
            form.schema_version.into(),
            updated_by.into(),
        ],
    ))
    .await?;
    Ok(())
}
