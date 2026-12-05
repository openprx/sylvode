//! Transaction-aware Forms creation services shared by HTTP and cross-module bridges.
//!
//! Callers supply an existing transaction so a bridge can commit the native Forms record,
//! its native events, and its own lineage atomically. Validation and plugin hooks stay identical
//! to direct Forms creation; this module is deliberately independent of Axum extractors.

use crate::middleware::write_credential::WriteCredential;
use futures_util::FutureExt;
use std::collections::BTreeSet;

use platform::app::AppState;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    forms::{
        permissions::{denied_read_field_keys_with_conn, ensure_field_write_policy_allows_with_conn},
        rules::{
            SchemaScope, apply_defaults, ensure_read_only_untouched, ensure_title_template,
            external::{RuleCaller, Writer},
        },
        schema::{ensure_schema_field_ids, ensure_valid_schema, normalize_key},
        secrets::{
            lift::lift,
            write::{
                Target as SecretTarget, actor as secret_actor, add_to_payload as add_secret_changes,
                apply as write_secrets,
            },
        },
        signature_media::{
            annotate_signature_audit_entries, append_signature_audit_source, without_client_signature_media,
        },
        validation::{caller, write_context, writer_for_source},
    },
    plugins::hooks::{prepare_formula_hooks, run_event_handler_hooks, run_field_validator_hooks_with_conn},
    routes::form::{
        FormResponse, RecordResponse, ensure_json_object, find_form_with_conn, find_record,
        insert_form_event_with_idempotency, insert_schema_version, render_title,
    },
};

pub struct NativeFormCreateRequest {
    pub form_id: Option<Uuid>,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub key: String,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub title_template: Option<String>,
    pub schema: Value,
    pub detail_layout: Value,
    pub created_by: Option<Uuid>,
    pub source: Value,
    pub change_summary: String,
}

/// The 409 for a form key the project already uses (archived forms keep their key).
#[must_use]
pub fn form_key_taken() -> ApiError {
    ApiError::conflict_coded(
        "form_key_taken",
        "a form with this key already exists in the project (an archived one still holds its key)",
        None,
    )
}

/// Maps the unique violations of form keys and view keys to the 409 they stand for.
///
/// A check before the write answers the common case where one exists; this catches every create
/// path and two requests racing. Any other database error passes through unchanged.
#[must_use]
pub fn key_violation(err: sea_orm::DbErr) -> ApiError {
    let text = err.to_string();
    if text.contains("project_forms_project_id_key_key") {
        form_key_taken()
    } else if text.contains("form_views_form_id_key_key") {
        ApiError::conflict_coded(
            "form_view_key_taken",
            "a view with this key already exists on the form (an archived one still holds its key)",
            None,
        )
    } else {
        ApiError::from(err)
    }
}

/// Runs the native Forms form-create validation, insert, event, and schema-version pipeline.
pub async fn create_form_in_transaction(
    tx: &DatabaseTransaction,
    req: NativeFormCreateRequest,
) -> Result<FormResponse, ApiError> {
    let key = normalize_key(&req.key).map_err(ApiError::BadRequest)?;
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest("name is required".to_string()));
    }
    let schema = ensure_schema_field_ids(req.schema).map_err(ApiError::BadRequest)?;
    ensure_valid_schema(
        &schema,
        Some(SchemaScope {
            workspace_id: req.workspace_id,
            project_id: req.project_id,
        }),
    )?;
    ensure_title_template(req.title_template.as_deref().unwrap_or("{id}"), &schema)?;
    crate::forms::secrets::schema::ensure_creatable(&schema)?;
    let detail_layout = ensure_json_object(req.detail_layout, "detail_layout")?;
    let form_id = req.form_id.unwrap_or_else(Uuid::new_v4);
    let source = ensure_json_object(req.source, "source")?;
    crate::locks::lock_relation_project(tx, req.project_id).await?;
    super::relation_v2::check_reverse_keys(tx, req.project_id, form_id, &key, &schema).await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO project_forms \
         (id, workspace_id, project_id, key, name, description, icon, color, title_template, schema, \
          detail_layout, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        vec![
            form_id.into(),
            req.workspace_id.into(),
            req.project_id.into(),
            key.into(),
            name.to_string().into(),
            req.description.into(),
            req.icon.into(),
            req.color.into(),
            req.title_template.unwrap_or_else(|| "{id}".to_string()).into(),
            schema.into(),
            detail_layout.into(),
            req.created_by.into(),
        ],
    ))
    .await
    .map_err(key_violation)?;
    let form = find_form_with_conn(tx, form_id).await?;
    insert_form_event_with_idempotency(
        tx,
        &form,
        None,
        "form.created",
        req.created_by,
        source,
        json!({"form_id":form.id,"key":form.key,"name":form.name}),
        None,
    )
    .await?;
    insert_schema_version(tx, &form, req.created_by, &req.change_summary).await?;
    Ok(form)
}

pub(crate) struct PreparedCreate {
    pub(crate) signatures: super::signature_objects::Staged,
    values: Option<CreateValues>,
}

struct CreateValues {
    caller: RuleCaller,
    formula: crate::plugins::hooks::PreparedFormula,
    secrets: crate::forms::secrets::lift::SecretWrites,
    defaulted: BTreeSet<String>,
}

/// Check for a committed create before evaluating defaults or touching the object store.
/// Phase C repeats the receipt lookup and authorization on the locked connection.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_record_create(
    state: &AppState,
    form: &FormResponse,
    actor: Option<Uuid>,
    caller: &RuleCaller,
    hook_role: &str,
    writer: Writer,
    submitted: &Value,
    key: Option<&str>,
    deferred_secret_fields: &[String],
) -> Result<PreparedCreate, ApiError> {
    super::relation_v2::check_output_input(&form.schema, submitted)?;
    let record_id = Uuid::new_v4();
    if let Some(key) = key
        && state
            .db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM business_events WHERE workspace_id=$1 AND idempotency_key=$2",
                [form.workspace_id.into(), key.into()],
            ))
            .await?
            .is_some()
    {
        return Ok(PreparedCreate {
            signatures: super::signature_objects::Staged::empty(record_id),
            values: None,
        });
    }
    let mut submitted = submitted.clone();
    let mut secrets = lift(&form.schema, &mut submitted)?;
    secrets.gate(writer, false)?;
    ensure_read_only_untouched(&form.schema, &submitted, None, &BTreeSet::new())?;
    super::relation_v2::strip(&form.schema, &mut submitted);
    let (values, defaulted) = apply_defaults(&form.schema, submitted, caller)?;
    let errors = secrets.check_with_deferred(&form.schema, &values, None, deferred_secret_fields)?;
    if !errors.is_empty() {
        return Err(errors.into_api_error());
    }
    let formula = prepare_formula_hooks(
        state,
        form.workspace_id,
        form.project_id,
        form.id,
        &form.key,
        hook_role,
        values,
    )
    .await?;
    let signatures =
        super::signature_objects::prepare(&state.db, form, record_id, actor, &formula.values, None).await?;
    Ok(PreparedCreate {
        signatures,
        values: Some(CreateValues {
            caller: caller.clone(),
            formula,
            defaulted,
            secrets,
        }),
    })
}

/// The id of the new record is always generated here: no caller supplies one, so a create can't collide with an existing record.
pub struct NativeRecordCreateRequest {
    pub(crate) staged: PreparedCreate,
    pub(crate) inline_parent: Option<(Uuid, String)>,
    pub values: Value,
    pub title: Option<String>,
    pub source: Value,
    pub idempotency_key: Option<String>,
}

pub struct NativeRecordCreation {
    pub record_id: Uuid,
    pub values: Value,
    pub created_by: Option<Uuid>,
    pub event_payload: Value,
    pub was_created: bool,
    pub was_merged: bool,
}

/// Who a record create runs for.
pub struct CreateActor<'a> {
    pub(crate) binding: Option<&'a crate::site::BindingWrite<'a>>,
    pub(crate) claim_bindings: &'a [crate::site::store::BindingRow],
    /// The rule caller: CEL `user` and the principal plugin rules are told about.
    pub caller: RuleCaller,
    /// The workspace role whose form field policy applies (stage 1, read-denied keys); `None` when
    /// the caller has already limited the fields to its own allow-list (a site visitor's
    /// projection, contract C3 section 6.1).
    pub policy_role: Option<&'a str>,
    /// The role legacy plugin hooks run under.
    pub hook_role: &'a str,
    /// `form_records.created_by`; `None` for a site visitor.
    pub created_by: Option<Uuid>,
    /// The actor kind and id recorded in signature audit entries.
    pub audit_kind: &'static str,
    pub audit_id: Uuid,
}

/// Runs the complete native Forms record-create pipeline inside the caller's transaction.
pub async fn create_record_in_transaction(
    state: &AppState,
    tx: &DatabaseTransaction,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    req: NativeRecordCreateRequest,
) -> Result<NativeRecordCreation, ApiError> {
    let (creation, rollups) = Box::pin(create_for_family(state, tx, form, actor_id, role, is_bot, req)).await?;
    Box::pin(rollups.finish(tx, state)).await?;
    Ok(creation)
}

pub(crate) async fn create_for_family(
    state: &AppState,
    tx: &DatabaseTransaction,
    form: &FormResponse,
    actor_id: Uuid,
    role: &str,
    is_bot: bool,
    req: NativeRecordCreateRequest,
) -> Result<(NativeRecordCreation, super::relation_v2::PendingRefresh), ApiError> {
    let actor = CreateActor {
        caller: caller(actor_id, role, is_bot),
        binding: None,
        claim_bindings: &[],
        policy_role: Some(role),
        hook_role: role,
        created_by: Some(actor_id),
        audit_kind: if is_bot { "bot" } else { "user" },
        audit_id: actor_id,
    };
    Box::pin(create_with_changes(state, tx, form, actor, req)).await
}

/// [`create_record_in_transaction`] for an explicit actor (the public site's visitors and
/// operators).
pub async fn create_record_as(
    state: &AppState,
    tx: &DatabaseTransaction,
    form: &FormResponse,
    actor: CreateActor<'_>,
    req: NativeRecordCreateRequest,
) -> Result<NativeRecordCreation, ApiError> {
    let (creation, rollups) = Box::pin(create_with_changes(state, tx, form, actor, req)).await?;
    Box::pin(rollups.finish(tx, state)).await?;
    Ok(creation)
}

async fn create_with_changes(
    state: &AppState,
    tx: &DatabaseTransaction,
    form: &FormResponse,
    actor: CreateActor<'_>,
    req: NativeRecordCreateRequest,
) -> Result<(NativeRecordCreation, super::relation_v2::PendingRefresh), ApiError> {
    // Schema saves lock this row FOR UPDATE before checking/removing stored secrets. Keep the
    // caller's schema stable through the insert, refusing a revision that changed before the lock.
    let locked = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT schema,schema_version FROM project_forms WHERE id = $1 FOR SHARE",
            vec![form.id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::not_found("form not found"))?;
    if locked.try_get::<i32>("", "schema_version")? != form.schema_version
        || locked.try_get::<Value>("", "schema")? != form.schema
    {
        return Err(ApiError::VersionConflict("record_version_conflict"));
    }

    let writer = writer_for_source(&req.source, Writer::Create);
    let record_id = req.staged.signatures.record_id;
    let created_by = actor.created_by;
    // `signature_media` is server-owned: a client's copy is dropped, the server adds its own below.
    let source = without_client_signature_media(ensure_json_object(req.source, "source")?);
    let reader = if let Some(binding) = actor.binding {
        if actor.policy_role.is_none() {
            super::relation_v2::Reader::SiteVisitor {
                site: binding.caller.site.id,
                visitor: Some(actor.audit_id),
            }
        } else {
            super::relation_v2::Reader::SiteOperator {
                site: binding.caller.site.id,
                role: actor.hook_role,
                user: actor.audit_id,
            }
        }
    } else {
        super::relation_v2::Reader::console(actor.hook_role, actor.audit_id, actor.caller.is_bot)?
    };
    if let super::relation_v2::Reader::SiteVisitor {
        site,
        visitor: Some(visitor),
    } = &reader
        && !matches!(
            WriteCredential::current()?,
            WriteCredential::SiteVisitor { site: bound_site, visitor: bound_visitor }
                if bound_site == *site && bound_visitor == *visitor
        )
    {
        return Err(super::relation_v2::Refusal::NotWritable.error());
    }
    let principal_kind = crate::extensions::current().map_or_else(
        || actor.audit_kind.to_owned(),
        |plugin| format!("plugin:{}", plugin.installation_id),
    );
    let receipt_sql = "SELECT r.record_id FROM business_events e
        LEFT JOIN form_create_receipts r ON r.event_id=e.id AND r.principal_kind=$3 AND r.principal_id=$4
        WHERE e.workspace_id=$1 AND e.idempotency_key=$2";
    if let Some(key) = req.idempotency_key.as_deref()
        && let Some(receipt) = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                receipt_sql,
                [
                    form.workspace_id.into(),
                    key.into(),
                    principal_kind.as_str().into(),
                    actor.audit_id.into(),
                ],
            ))
            .await?
    {
        let denied = || ApiError::Conflict("idempotency key unavailable".into());
        let id = receipt.try_get::<Option<Uuid>>("", "record_id")?.ok_or_else(denied)?;
        let scope = super::relation_v2::relation_read_scope(tx, &reader, form, &form.key)
            .await?
            .ok_or_else(denied)?;
        let record = scope
            .records(tx, "r.id=$9", vec![id.into()], "")
            .await?
            .pop()
            .ok_or_else(denied)?;
        if let Some(role) = actor.policy_role {
            super::signature_objects::authorize_write(
                tx,
                form,
                actor.audit_id,
                role,
                actor.audit_kind == "bot",
                "record.create",
                super::relation_v2::owner::user(&form.schema, &record.values),
            )
            .await?;
            ensure_field_write_policy_allows_with_conn(tx, form.id, role, &req.values).await?;
        }
        let plan = super::relation_v2::plan_write(
            tx,
            form,
            &reader,
            super::relation_v2::Source::Create(None),
            super::relation_v2::Family::inline(req.inline_parent.as_ref()),
            None,
        )
        .await?;
        crate::locks::lock_record_rows(tx, &plan.records).await?;
        return Ok((
            NativeRecordCreation {
                record_id: record.id,
                values: record.values.clone(),
                created_by: record.created_by,
                event_payload: json!({"record_id":record.id,"values":record.values}),
                was_created: false,
                was_merged: false,
            },
            super::relation_v2::PendingRefresh::from_plan(plan, created_by)?,
        ));
    }

    let unique = form.schema.get("unique").is_some();
    if unique {
        tx.execute_unprepared("SAVEPOINT unique_create").await?;
    }
    let claims = super::relation_v2::plan_claims(tx, &reader, form, record_id, actor.claim_bindings).await?;
    let plan = super::relation_v2::plan_write(
        tx,
        form,
        &reader,
        super::relation_v2::Source::Create(Some(&claims)),
        super::relation_v2::Family::inline(req.inline_parent.as_ref()),
        Some(&req.values),
    )
    .await?;
    // A duplicate create merges into an existing row. Plan that row's ancestors now, in the same
    // write budget, so an oversized merge is refused before the tentative insert below.
    let probe = if unique {
        super::relation_v2::unique::probe(tx, form, &reader, &req.values).await?
    } else {
        None
    };
    let merge_plan = if let Some((target, field)) = probe {
        let patch = json!({ (field): Value::Null });
        let planned = super::relation_v2::plan_write(
            tx,
            form,
            &reader,
            super::relation_v2::Source::Edit(target, &patch),
            super::relation_v2::Family::inline(req.inline_parent.as_ref()),
            Some(&patch),
        )
        .await?;
        Some((target, planned))
    } else {
        None
    };
    let mut rows = plan.records.clone();
    rows.extend(
        merge_plan
            .iter()
            .flat_map(|(_, planned)| planned.records.iter().copied()),
    );
    rows.sort_unstable();
    rows.dedup();
    crate::locks::lock_record_rows(tx, &rows).await?;
    // Insert the new, private row before touching the ledger. A refusal rolls it back with the attachments.
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO form_records (id,workspace_id,project_id,form_id,source,schema_version,created_by,updated_by)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$7)",
        [
            record_id.into(),
            form.workspace_id.into(),
            form.project_id.into(),
            form.id.into(),
            source.clone().into(),
            form.schema_version.into(),
            created_by.into(),
        ],
    ))
    .await
    .map_err(key_violation)?;
    if let Some(binding) = actor.binding {
        binding.check_submit_fields(&req.values)?;
    }
    if let Some(role) = actor.policy_role {
        super::signature_objects::authorize_form_action(
            tx,
            form,
            actor.audit_id,
            role,
            actor.audit_kind == "bot",
            "record.create",
        )
        .await?;
        ensure_field_write_policy_allows_with_conn(tx, form.id, role, &req.values).await?;
    }
    let CreateValues {
        caller: prepared_caller,
        formula,
        defaulted,
        secrets: secret_writes,
    } = req
        .staged
        .values
        .ok_or(ApiError::VersionConflict("record_version_conflict"))?;
    if prepared_caller != actor.caller {
        return Err(ApiError::VersionConflict("record_version_conflict"));
    }
    secret_writes.gate(writer, false)?;
    formula.recheck(tx, form, actor.hook_role).await?;
    let values_with_formula = formula.values;
    let denied_read_fields = match actor.policy_role {
        Some(role) => denied_read_field_keys_with_conn(tx, form.id, role).await?,
        None => BTreeSet::new(),
    };
    let mut ctx = write_context(form, Some(record_id), actor.caller, writer, denied_read_fields);
    let (normalized, changed) = super::relation_v2::write(
        tx,
        &reader,
        form,
        &ctx,
        super::relation_v2::WriteMode::Create(claims),
        &req.values,
        values_with_formula,
        &defaulted,
    )
    .boxed()
    .await?;
    let mut normalized = normalized.values;
    if unique {
        if let Some((existing, field)) = super::relation_v2::unique::conflict(tx, form, record_id, &normalized).await? {
            tx.execute_unprepared("ROLLBACK TO SAVEPOINT unique_create").await?;
            let merged = super::relation_v2::unique::merge(
                tx,
                state,
                form,
                &reader,
                &mut ctx,
                actor.binding,
                super::relation_v2::unique::Merge {
                    planned: merge_plan,
                    id: existing,
                    inline_parent: req.inline_parent,
                    key: field,
                    incoming: &normalized,
                    source: &source,
                    receipt: req.idempotency_key.clone(),
                },
            )
            .await?;
            if let Some(key) = req.idempotency_key {
                record_receipt(tx, form, existing, key, principal_kind, actor.audit_id).await?;
            }
            tx.execute_unprepared("RELEASE SAVEPOINT unique_create").await?;
            return Ok(merged);
        }
        tx.execute_unprepared("RELEASE SAVEPOINT unique_create").await?;
    }
    let signature_audit_entries = annotate_signature_audit_entries(
        req.staged.signatures.attach(tx, form, &mut normalized, None).await?,
        actor.audit_kind,
        actor.audit_id,
        "record.create",
        form.id,
        record_id,
        form.schema_version,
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
        &normalized,
    )
    .await?;
    let title = req.title.filter(|value| !value.trim().is_empty()).map_or_else(
        || render_title(&form.title_template, record_id, &normalized),
        crate::forms::read_policy::cap_title,
    );

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET source=$2 WHERE id=$1",
        [record_id.into(), source.clone().into()],
    ))
    .await?;
    super::signature_objects::sync_attachments(tx, record_id, &normalized, &form.schema, None).await?;
    super::relation_v2::persist_values(tx, form, record_id, &normalized, &title, None).await?;
    let rollups = changed.apply(tx, plan, form, record_id, created_by).await?;
    let secret_changes = write_secrets(
        tx,
        SecretTarget {
            workspace_id: form.workspace_id,
            project_id: form.project_id,
            form_id: form.id,
            record_id,
        },
        secret_actor(actor.audit_id, actor.audit_kind == "bot"),
        secret_writes,
    )
    .await?;
    let mut event_payload = json!({"record_id":record_id,"values":normalized});
    add_secret_changes(&mut event_payload, &secret_changes);
    insert_form_event_with_idempotency(
        tx,
        form,
        Some(record_id),
        "form.record.created",
        created_by,
        source,
        event_payload.clone(),
        req.idempotency_key.clone(),
    )
    .await?;
    if let Some(key) = req.idempotency_key {
        record_receipt(tx, form, record_id, key, principal_kind, actor.audit_id).await?;
    }

    Ok((
        NativeRecordCreation {
            record_id,
            values: normalized,
            created_by,
            event_payload,
            was_created: true,
            was_merged: false,
        },
        rollups,
    ))
}

async fn record_receipt(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record_id: Uuid,
    key: String,
    principal_kind: String,
    actor_id: Uuid,
) -> Result<(), ApiError> {
    let sql = "INSERT INTO form_create_receipts(event_id,record_id,principal_kind,principal_id)
            SELECT id,$3,$4,$5 FROM business_events WHERE workspace_id=$1 AND idempotency_key=$2 AND aggregate_id=$3::uuid::text";
    let args = [
        form.workspace_id.into(),
        key.into(),
        record_id.into(),
        principal_kind.into(),
        actor_id.into(),
    ];
    let n = tx
        .execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, args))
        .await?
        .rows_affected();
    if n != 1 {
        return Err(ApiError::Internal);
    }
    Ok(())
}

/// Runs native post-commit hooks only after the caller atomically commits its transaction.
pub async fn finish_record_creation(
    state: &AppState,
    form: &FormResponse,
    creation: &NativeRecordCreation,
) -> Result<RecordResponse, ApiError> {
    if creation.was_created || creation.was_merged {
        run_event_handler_hooks(
            state,
            form.workspace_id,
            form.project_id,
            form.id,
            &form.key,
            Some(creation.record_id),
            if creation.was_merged {
                "form.record.updated"
            } else {
                "form.record.created"
            },
            creation.event_payload.clone(),
        )
        .await;
    }
    find_record(state, creation.record_id).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use sea_orm::DbErr;

    use super::key_violation;
    use crate::error::ApiError;

    fn unique(constraint: &str) -> DbErr {
        DbErr::Custom(format!(
            "duplicate key value violates unique constraint \"{constraint}\""
        ))
    }

    fn coded(err: &ApiError) -> Option<(i32, &'static str)> {
        match err {
            ApiError::Coded { status, code, .. } => Some((*status, *code)),
            _ => None,
        }
    }

    #[test]
    fn a_taken_form_key_is_a_409_form_key_taken() {
        let err = key_violation(unique("project_forms_project_id_key_key"));
        assert_eq!(coded(&err), Some((409, "form_key_taken")));
    }

    #[test]
    fn a_taken_view_key_is_a_409_form_view_key_taken() {
        let err = key_violation(unique("form_views_form_id_key_key"));
        assert_eq!(coded(&err), Some((409, "form_view_key_taken")));
    }

    #[test]
    fn any_other_database_error_stays_a_database_error() {
        let err = key_violation(unique("form_records_other_key"));
        assert!(matches!(err, ApiError::Database(_)));
    }
}
