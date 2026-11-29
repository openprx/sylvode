use super::{
    ApiError, AppState, BridgeActor, ConnectionTrait, ConversionJobResponse, ConversionRun, DbBackend,
    PolicyConfiguration, Statement, TARGET_SCHEMA_CHANGED_REASON, TransactionTrait, Uuid, Value, authz, bridge_enabled,
    bridge_policy_rejected, conversion_event, conversion_failure, conversion_fault, conversion_warnings,
    current_frontier, denied_permission_state, ensure_mapping_outlets, fail_conversion_job, form_schema, json,
    load_job, lock_and_reauthorize_source, policy_rejected_reason, project_exists, record_create_rejected, repository,
    scoped_conversion_actor, target_permission, target_view,
};

/// Runs a claimed job. Any failure after the claim leaves the job `failed` with a stable `error`
/// (`rest-api-v1.md` v0.7, 2026-10-10) and still answers the caller with the typed error, whose
/// `details` add `job_id` and the job's actual `job_status` so the caller can open and retry it.
pub(super) async fn execute_claimed(
    state: &AppState,
    source: repository::ObjectViewRow,
    actor: BridgeActor,
    run: ConversionRun,
) -> Result<ConversionJobResponse, ApiError> {
    match with_target_rules(state, &run, Box::pin(run_conversion(state, source, actor, &run))).await {
        Ok(job) => Ok(job),
        Err(error) => {
            let (typed, code) = conversion_failure(run.job_id, error);
            // `details.job_status` is the status the job row really has once this answer is sent.
            let job_status = match fail_conversion_job(state, &run, code).await {
                Ok(true) => Some("failed".to_string()),
                // The job had already left `started` (the run committed before failing, or another
                // request moved it on): report the status it really has.
                Ok(false) => match load_job(&state.db, run.job_id).await {
                    Ok(job) => Some(job.status),
                    Err(load_error) => {
                        tracing::error!(
                            job_id = %run.job_id,
                            error = ?load_error,
                            "flow conversion job status could not be read after a failed run"
                        );
                        None
                    }
                },
                // Nothing was written: the job is still `started`, and the periodic sweep fails it
                // once it is stale.
                Err(record_error) => {
                    tracing::error!(
                        job_id = %run.job_id,
                        error = ?record_error,
                        "flow conversion failure could not be recorded; the job stays started"
                    );
                    Some("started".to_string())
                }
            };
            let typed = typed.with_detail("job_id", json!(run.job_id));
            Err(match job_status {
                Some(status) => typed.with_detail("job_status", json!(status)),
                None => typed,
            })
        }
    }
}

/// Runs `future` (a conversion run) with the plugin rules of its target form prepared, like every
/// other record writer: the rules are loaded before the run's transaction opens, so no rule does
/// I/O or compiles while the transaction and its locks are held. The schema is read unlocked here;
/// the run re-reads it under the form lock and refuses a schema version other than the preview's,
/// so a write that commits ran against the schema these rules were prepared from. A conversion that
/// creates a form, or whose target form is gone (the run refuses it), needs no rules.
pub(super) async fn with_target_rules<F>(
    state: &AppState,
    run: &ConversionRun,
    future: F,
) -> Result<ConversionJobResponse, ApiError>
where
    F: std::future::Future<Output = Result<ConversionJobResponse, ApiError>>,
{
    let target = match run.preview.target_form_id {
        Some(form_id) => form_schema(&state.db, run.preview.workspace_id, form_id).await?,
        None => None,
    };
    let rules = match target {
        Some((project_id, _, schema)) => {
            crate::extensions::rules::PreparedRules::prepare(state, run.preview.workspace_id, project_id, &schema)
                .await?
        }
        None => crate::extensions::rules::PreparedRules::default(),
    };
    rules.scope(future).await
}

async fn prepare_signatures(
    state: &AppState,
    run: &ConversionRun,
    actor: &BridgeActor,
) -> Result<Option<crate::forms::native_create::PreparedCreate>, ApiError> {
    let Some(id) = run.preview.target_form_id else {
        return Ok(None);
    };
    let form = crate::routes::form::find_form(state, id).await?;
    if form.workspace_id != run.preview.workspace_id || form.project_id != run.preview.target_project_id {
        return Err(ApiError::policy_rejected("target form changed before commit"));
    }
    // This unlocked read runs before the locked recheck in `write_conversion`. A schema move
    // already visible here must use the same `details.reason`, or a retry answers
    // `policy_rejected` with the reason missing.
    if form.schema_version != run.target_schema_version {
        return Err(policy_rejected_reason(
            "target schema version changed before commit",
            TARGET_SCHEMA_CHANGED_REASON,
            None,
        ));
    }
    let values = run.preview.mapping.get("values").cloned().unwrap_or_else(|| json!({}));
    crate::forms::signature_objects::authorize_write(
        &state.db,
        &form,
        actor.id,
        &actor.role,
        actor.is_bot,
        "record.create",
        (!actor.is_bot).then_some(actor.id),
    )
    .await?;
    crate::forms::permissions::ensure_field_write_policy_allows(state, id, &actor.role, &values).await?;
    crate::forms::native_create::prepare_record_create(
        state,
        &form,
        Some(actor.id),
        &crate::forms::validation::caller(actor.id, &actor.role, actor.is_bot),
        &actor.role,
        crate::forms::rules::external::Writer::FlowConversion,
        &values,
        Some(&format!("forms-conversion-target:{}", run.idempotency_key)),
    )
    .await
    .map(Some)
}

async fn run_conversion(
    state: &AppState,
    source: repository::ObjectViewRow,
    mut actor: BridgeActor,
    run: &ConversionRun,
) -> Result<ConversionJobResponse, ApiError> {
    let preview = &run.preview;
    let staged = prepare_signatures(state, run, &actor).await?;
    let tx = state.db.begin().await?;
    if staged.is_some() {
        crate::forms::signature_objects::guard_writer(
            &tx,
            run.preview.workspace_id,
            (!actor.is_bot).then_some(actor.id),
        )
        .await?;
    }
    if !bridge_enabled(&tx, preview.workspace_id).await? {
        return Err(bridge_policy_rejected(
            "forms bridge conversion is not permitted",
            &denied_permission_state(PolicyConfiguration::Unconfigured),
        ));
    }
    lock_and_reauthorize_source(&tx, &source, &mut actor, Some(&preview.permission_snapshot)).await?;
    let source = repository::fetch_object_view(&tx, source.id)
        .await?
        .ok_or_else(|| ApiError::not_found("flow object not found".to_string()))?;
    let frontier = current_frontier(&source);
    if !crate::flow::frontier::same_base64(&frontier, &run.source_frontier)? {
        return Err(ApiError::stale_frontier(
            "source frontier changed",
            Some(source.document_seq),
            Some(&frontier),
        ));
    }

    Box::pin(finish_conversion(
        state,
        tx,
        source.id,
        source.projection_title,
        actor,
        run,
        staged,
    ))
    .await
}

// Both scope-native and workspace entry points use the same native Forms mutation transaction.
async fn finish_conversion(
    state: &AppState,
    tx: sea_orm::DatabaseTransaction,
    source_id: Uuid,
    source_title: String,
    actor: BridgeActor,
    run: &ConversionRun,
    staged: Option<crate::forms::native_create::PreparedCreate>,
) -> Result<ConversionJobResponse, ApiError> {
    let audit_tx = crate::forms::deferred_audits::WriteTransaction::new(&state.db, tx);
    let result = audit_tx
        .scope(write_conversion(
            state,
            audit_tx.connection()?,
            source_id,
            source_title,
            actor,
            run,
            staged,
        ))
        .await;
    let native_record = audit_tx.finish(result).await?;

    if let Some((form, creation)) = native_record.as_ref() {
        crate::forms::native_create::finish_record_creation(state, form, creation).await?;
    }
    if conversion_fault(run.preview.id, "after_commit_before_response") {
        return Err(ApiError::internal());
    }
    load_job(&state.db, run.job_id).await
}

async fn write_conversion(
    state: &AppState,
    tx: &sea_orm::DatabaseTransaction,
    source_id: Uuid,
    source_title: String,
    actor: BridgeActor,
    run: &ConversionRun,
    staged: Option<crate::forms::native_create::PreparedCreate>,
) -> Result<
    Option<(
        crate::routes::form::FormResponse,
        crate::forms::native_create::NativeRecordCreation,
    )>,
    ApiError,
> {
    let preview = &run.preview;
    let job_id = run.job_id;
    let idempotency_key = run.idempotency_key.as_str();
    let origin = &run.origin;
    let started_event = run.started_event;
    let (schema, permission) = if let Some(form_id) = preview.target_form_id {
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 19019))",
            vec![form_id.to_string().into()],
        ))
        .await?;
        let form = crate::routes::form::find_form_with_conn(tx, form_id).await?;
        crate::routes::form::lock_autonumbers(tx, &[&form]).await?;
        crate::routes::form::find_form_with_lock(tx, form_id, " FOR SHARE").await?;
        let target = target_view(tx, preview.workspace_id, "form", form_id)
            .await?
            .ok_or_else(|| ApiError::policy_rejected("target form changed before commit"))?;
        let permission = target_permission(tx, &actor, &target).await?;
        let permission = match permission {
            Some(decision) if decision.allows("record.create") => decision,
            Some(decision) => return Err(record_create_rejected(&decision.state)),
            None => {
                return Err(bridge_policy_rejected(
                    "target record creation is not permitted",
                    &denied_permission_state(PolicyConfiguration::Explicit),
                ));
            }
        };
        let (_, version, schema) = form_schema(tx, preview.workspace_id, form_id)
            .await?
            .ok_or_else(|| ApiError::policy_rejected("target form changed before commit"))?;
        if version != run.target_schema_version {
            return Err(policy_rejected_reason(
                "target schema version changed before commit",
                TARGET_SCHEMA_CHANGED_REASON,
                Some(&permission.state),
            ));
        }
        (Some(schema), Some(permission))
    } else {
        if !matches!(actor.role.as_str(), "owner" | "admin")
            || !project_exists(tx, preview.workspace_id, preview.target_project_id).await?
        {
            return Err(bridge_policy_rejected(
                "target form creation is not permitted",
                &denied_permission_state(PolicyConfiguration::Explicit),
            ));
        }
        (None, None)
    };

    if let Some(schema) = schema.as_ref() {
        ensure_mapping_outlets(schema, &preview.mapping)?;
    }
    let warnings = schema
        .as_ref()
        .map(|schema| conversion_warnings(schema, &preview.mapping))
        .unwrap_or_default();
    if conversion_fault(preview.id, "before_target_create") {
        return Err(ApiError::internal());
    }

    let mut native_record = None;
    let (target_id, target_version) = if let Some(form_id) = preview.target_form_id {
        let values = preview.mapping.get("values").cloned().unwrap_or_else(|| json!({}));
        if let Some(decision) = permission.as_ref()
            && values
                .as_object()
                .is_some_and(|object| object.keys().any(|key| !decision.field_allows(key, "write")))
        {
            return Err(ApiError::policy_rejected(
                "mapped values include a field that is not writable",
            ));
        }
        let title = preview
            .mapping
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| Some(source_title.clone()));
        let form = crate::routes::form::find_form_with_conn(tx, form_id).await?;
        let creation = crate::forms::native_create::create_record_in_transaction(
            state,
            tx,
            &form,
            actor.id,
            &actor.role,
            actor.is_bot,
            crate::forms::native_create::NativeRecordCreateRequest {
                staged: staged.ok_or_else(ApiError::internal)?,
                values,
                title,
                source: json!({
                    "type":"flow_conversion",
                    "source_object_id":source_id,
                    "correlation_id":origin.correlation_id,
                }),
                idempotency_key: Some(format!("forms-conversion-target:{idempotency_key}")),
            },
        )
        .await?;
        let target_id = creation.record_id;
        native_record = Some((form, creation));
        (target_id, run.target_schema_version)
    } else {
        let target_id = Uuid::new_v4();
        let key = preview
            .mapping
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or("converted_flow");
        let name = preview
            .mapping
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&source_title);
        let form = crate::forms::native_create::create_form_in_transaction(
            tx,
            crate::forms::native_create::NativeFormCreateRequest {
                form_id: Some(target_id),
                workspace_id: preview.workspace_id,
                project_id: preview.target_project_id,
                key: key.to_string(),
                name: name.to_string(),
                description: String::new(),
                icon: None,
                color: None,
                title_template: None,
                schema: preview
                    .mapping
                    .get("schema")
                    .cloned()
                    .unwrap_or_else(|| json!({"version":"sv.form.schema.v2","fields":[]})),
                detail_layout: json!({}),
                created_by: (!actor.is_bot).then_some(actor.id),
                source: json!({
                    "type":"flow_conversion",
                    "source_object_id":source_id,
                    "correlation_id":origin.correlation_id,
                }),
                change_summary: "created from Flow conversion".to_string(),
            },
        )
        .await?;
        (target_id, form.schema_version)
    };
    if conversion_fault(preview.id, "after_target_create_before_lineage") {
        return Err(ApiError::internal());
    }

    let lineage_id = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO flow_object_lineage \
         (id, workspace_id, source_object_id, source_frontier, target_type, target_id, target_version, relation, created_by) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,'derived_from',$8)",
        vec![lineage_id.into(), preview.workspace_id.into(), preview.source_object_id.into(), run.source_frontier.clone().into(),
            preview.target_type.clone().into(), target_id.into(), target_version.into(), actor.id.into()],
    )).await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE flow_conversion_jobs SET status='completed', lineage_id=$2, created_target_ids=ARRAY[$3]::uuid[], \
         warnings=$4, error_code=NULL, error_reason=NULL, updated_at=now() WHERE id=$1",
        vec![
            job_id.into(),
            lineage_id.into(),
            target_id.into(),
            json!(warnings).into(),
        ],
    ))
    .await?;
    conversion_event(
        tx,
        preview,
        job_id,
        "flow.conversion.completed",
        origin,
        &format!("conversion-completed:{idempotency_key}"),
        Some(started_event),
        json!({"job_id":job_id,"source_object_id":preview.source_object_id,"target_type":preview.target_type,
            "target_id":target_id,"lineage_id":lineage_id}),
    )
    .await?;
    Ok(native_record)
}

pub(super) async fn run_scope_conversion(
    state: &AppState,
    user: Uuid,
    run: &ConversionRun,
) -> Result<ConversionJobResponse, ApiError> {
    let (identity, proof, actor) = scoped_conversion_actor(state, user, &run.preview, true).await?;
    let epoch = authz::read_epoch(&state.db, run.preview.workspace_id).await?;
    let staged = prepare_signatures(state, run, &actor).await?;
    let tx = state.db.begin().await?;
    if staged.is_some() {
        crate::forms::signature_objects::guard_writer(
            &tx,
            run.preview.workspace_id,
            (!actor.is_bot).then_some(actor.id),
        )
        .await?;
    }
    crate::flow::scope::fence_many_with_workspaces(&tx, &[proof], &[(run.preview.workspace_id, epoch)]).await?;
    if !bridge_enabled(&tx, run.preview.workspace_id).await? {
        return Err(ApiError::policy_rejected("destination Forms bridge is disabled"));
    }
    // Re-read destination role under the authority fence, not from the preflight snapshot.
    let mut actor = actor;
    actor.role = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT role FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
            vec![run.preview.workspace_id.into(), user.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::not_found("conversion destination not found"))?
        .try_get("", "role")?;
    let head=tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT d.head_seq,d.head_frontier,p.title FROM flow_objects o JOIN collab_documents d ON d.object_id=o.id JOIN flow_object_projections p ON p.object_id=o.id WHERE o.id=$1 FOR SHARE OF d",
        vec![identity.id.into()])).await?.ok_or_else(||ApiError::not_found("conversion source not found"))?;
    use base64::Engine as _;
    let frontier = base64::engine::general_purpose::STANDARD.encode(head.try_get::<Vec<u8>>("", "head_frontier")?);
    if !crate::flow::frontier::same_base64(&frontier, &run.source_frontier)? {
        return Err(ApiError::stale_frontier(
            "source frontier changed",
            Some(head.try_get("", "head_seq")?),
            Some(&frontier),
        ));
    }
    let title = head.try_get("", "title")?;
    Box::pin(finish_conversion(state, tx, identity.id, title, actor, run, staged)).await
}
