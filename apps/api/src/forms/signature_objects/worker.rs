use std::time::Duration;

use futures_util::{StreamExt, stream};
use platform::{app::AppState, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde_json::{Value, json};
use uuid::Uuid;

use super::sync_attachments;
use crate::{
    error::ApiError,
    forms::signature_media::append_signature_audit_source,
    routes::form::{find_form_with_lock, insert_form_event, render_title},
    services::object_storage::ObjectStorage,
};

fn sql(query: &str, args: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, args)
}

#[derive(FromQueryResult)]
struct Candidate {
    form_id: Uuid,
    record_id: Uuid,
}

#[derive(FromQueryResult)]
struct Claim {
    id: Uuid,
    object_key: String,
    attempts: i32,
}

pub async fn run_tick(state: &AppState) -> Result<usize, ApiError> {
    tokio::time::timeout(Duration::from_mins(1), reconcile(state))
        .await
        .map_err(|_| ApiError::Internal)?
}

async fn reconcile(state: &AppState) -> Result<usize, ApiError> {
    let db = &state.db;
    let store = ObjectStorage::from_runtime_config()?;
    let store_id = store.store_id();
    let foreign: i64 = db
        .query_one(sql(
            "SELECT count(*) AS n FROM form_signature_objects WHERE store_id<>$1 AND due_at<=now()",
            vec![store_id.clone().into()],
        ))
        .await?
        .ok_or(ApiError::Internal)?
        .try_get("", "n")?;
    if foreign > 0 {
        tracing::warn!(count = foreign, "signature cleanup awaits its originating store");
    }

    // An autocommit claim finishes before the first external DELETE. An expired lease is reclaimable.
    let claims = Claim::find_by_statement(sql(
        "WITH due AS (SELECT id FROM form_signature_objects WHERE store_id=$1 AND due_at<=now()
         ORDER BY due_at,id LIMIT 32 FOR UPDATE SKIP LOCKED)
         UPDATE form_signature_objects o SET state='deleting',attempts=attempts+1,due_at=now()+interval '5 minutes'
         FROM due WHERE o.id=due.id RETURNING o.id,o.object_key,o.attempts",
        vec![store_id.clone().into()],
    ))
    .all(db)
    .await?;
    let (finished, swept) = tokio::join!(delete_claims(db, &store, claims), sweep(state, &store_id));
    swept?;
    finished
}

// Each bounded pass resumes after the last record it visited, including skipped locks.
// The wraparound retries skipped records without letting them monopolize the first page.
type Position = (Uuid, Uuid);
static EXPIRY_AFTER: parking_lot::Mutex<Option<Position>> = parking_lot::Mutex::new(None);
static MISSING_AFTER: parking_lot::Mutex<Option<Position>> = parking_lot::Mutex::new(None);

async fn sweep(state: &AppState, store_id: &str) -> Result<(), ApiError> {
    let db = &state.db;
    for (expiry, position) in [(true, &EXPIRY_AFTER), (false, &MISSING_AFTER)] {
        let condition = if expiry {
            "o.expires_at<=now() AND r.id IS NOT NULL AND f.id IS NOT NULL".to_owned()
        } else {
            format!("r.id IS NULL OR ({}) IS NOT TRUE", super::STILL_ATTACHED)
        };
        let cursor = *position.lock();
        let candidates = Candidate::find_by_statement(sql(
            &format!(
                "SELECT DISTINCT o.form_id,o.record_id FROM form_signature_objects o
             LEFT JOIN form_records r ON r.id=o.record_id LEFT JOIN project_forms f ON f.id=o.form_id
             WHERE o.state='attached' AND o.store_id=$1 AND (r.id IS NULL OR (r.archived_at IS NULL AND f.archived_at IS NULL))
             AND ({condition}) AND ($2::uuid IS NULL OR (o.form_id,o.record_id)>($2,$3::uuid)) ORDER BY o.form_id,o.record_id LIMIT 32"
            ),
            vec![store_id.into(), cursor.map(|p| p.0).into(), cursor.map(|p| p.1).into()],
        ))
        .all(db)
        .await?;
        if candidates.is_empty() {
            *position.lock() = None;
        }
        for candidate in candidates {
            *position.lock() = Some((candidate.form_id, candidate.record_id));
            reconcile_record(state, &candidate, expiry, store_id).await?;
        }
    }

    Ok(())
}

async fn delete_claims(db: &DatabaseConnection, store: &ObjectStorage, claims: Vec<Claim>) -> Result<usize, ApiError> {
    let mut deletes = stream::iter(claims)
        .map(|claim| delete(db, store, claim))
        .buffer_unordered(8);
    let mut finished = 0;
    while let Some(result) = deletes.next().await {
        finished += result?;
    }
    Ok(finished)
}

async fn delete(db: &DatabaseConnection, store: &ObjectStorage, claim: Claim) -> Result<usize, ApiError> {
    if !matches!(
        tokio::time::timeout(Duration::from_secs(30), store.delete(&claim.object_key)).await,
        Ok(Ok(()))
    ) {
        return Ok(0);
    }
    let written = db
        .execute(sql(
            "UPDATE form_signature_objects SET state='deleted',deleted_at=coalesce(deleted_at,now()),
         confirmed_at=CASE WHEN deleted_at IS NOT NULL THEN now() END,
         due_at=CASE WHEN deleted_at IS NULL THEN now()+interval '1 day' END
         WHERE id=$1 AND state='deleting' AND attempts=$2",
            vec![claim.id.into(), claim.attempts.into()],
        ))
        .await?;
    Ok(usize::from(written.rows_affected() == 1))
}

async fn reconcile_record(state: &AppState, candidate: &Candidate, expiry: bool, store: &str) -> Result<(), ApiError> {
    let db = &state.db;
    let prepared = match crate::routes::form::find_form_with_conn(db, candidate.form_id).await {
        Ok(form) => {
            let rules = crate::extensions::rules::PreparedRules::prepare(
                state,
                form.workspace_id,
                form.project_id,
                &form.schema,
            )
            .await?;
            Some((form, rules))
        }
        Err(ApiError::NotFound(_)) => None,
        Err(err) => return Err(err),
    };
    let tx = db.begin().await?;
    if let Some((form, _)) = &prepared {
        crate::locks::lock_relation_project(&tx, form.project_id).await?;
    }
    let form = match find_form_with_lock(&tx, candidate.form_id, " FOR SHARE SKIP LOCKED").await {
        Ok(form) => Some(form),
        Err(ApiError::NotFound(_)) => {
            // SKIP LOCKED can hide an existing form. Do not take its record lock out of order.
            if tx
                .query_one(sql(
                    "SELECT 1 FROM project_forms WHERE id=$1",
                    vec![candidate.form_id.into()],
                ))
                .await?
                .is_some()
            {
                return Ok(());
            }
            None
        }
        Err(err) => return Err(err),
    };
    let id = candidate.record_id;
    let row = tx
        .query_one(sql(
            "SELECT values,source,archived_at IS NOT NULL AS archived FROM form_records
        WHERE id=$1 AND form_id=$2 FOR UPDATE SKIP LOCKED",
            vec![id.into(), candidate.form_id.into()],
        ))
        .await?;
    if let (Some(row), Some(form)) = (&row, &form) {
        if form.archived_at.is_some() || row.try_get::<bool>("", "archived")? {
            return Ok(());
        }
        let Some((snapshot, rules)) = prepared else {
            return Ok(());
        };
        if snapshot.schema_version != form.schema_version || snapshot.schema != form.schema {
            return Ok(());
        }
        let mut values: Value = row.try_get("", "values")?;
        let mut entries = Vec::new();
        let mut cleared = 0;
        if expiry {
            let rows = tx
                .query_all(sql(
                    "SELECT id,field_key,field_id,object_key,url,retention_days FROM form_signature_objects
                 WHERE record_id=$1 AND state='attached' AND expires_at<=now() AND store_id=$2 ORDER BY id FOR UPDATE",
                    vec![id.into(), store.into()],
                ))
                .await?;
            let schema = super::parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
            for object in rows {
                let url: String = object.try_get("", "url")?;
                let fields = values.as_object_mut().ok_or(ApiError::Internal)?;
                let key: String = object.try_get("", "field_key")?;
                let field_id: String = object.try_get("", "field_id")?;
                if fields.get(&key).and_then(Value::as_str) == Some(url.as_str())
                    && schema
                        .iter()
                        .any(|f| f.field_type == "signature" && f.field_id == field_id && f.key == key)
                {
                    fields.remove(&key);
                    cleared += 1;
                }
                let object_id: Uuid = object.try_get("", "id")?;
                tx.execute(sql(
                    "UPDATE form_signature_objects SET state='detached',detached_at=now(),due_at=now()
                    WHERE id=$1 AND state='attached'",
                    vec![object_id.into()],
                ))
                .await?;
                entries.push(json!({"action":"retention_delete","field_key":key,
                    "field_id":field_id,"url":url,"object_key":object.try_get::<String>("","object_key")?,
                    "retention_days":object.try_get::<i32>("","retention_days")?,"deleted_at":Timestamp::now()}));
            }
        }
        if !entries.is_empty() {
            let count = entries.len();
            let source = append_signature_audit_source(row.try_get("", "source")?, entries)?;
            if cleared > 0 {
                values = rules
                    .scope(crate::forms::relation_v2::recalculate_values(
                        &tx,
                        form,
                        id,
                        &values,
                        &crate::forms::relation_v2::ReverseDeclarations::default(),
                    ))
                    .await?;
                let title = render_title(&form.title_template, id, &values);
                crate::forms::relation_v2::persist_values(&tx, form, id, &values, &title, None).await?;
            }
            tx.execute(sql(
                "UPDATE form_records SET source=$2,schema_version=$3,updated_by=NULL,
                updated_at=greatest(clock_timestamp(),updated_at+interval '1 microsecond') WHERE id=$1",
                vec![id.into(), source.clone().into(), form.schema_version.into()],
            ))
            .await?;
            insert_form_event(&tx,form,Some(id),"form.record.signature.retention_deleted",None,source,
                json!({"record_id":id,"values":values,"deleted_count":count,"value_deleted_count":cleared,"replacement_deleted_count":0})).await?;
        }
        sync_attachments(&tx, id, &values, &form.schema, None).await?;
    } else if row.is_none()
        && tx
            .query_one(sql("SELECT 1 FROM form_records WHERE id=$1", vec![id.into()]))
            .await?
            .is_none()
    {
        // A skipped lock still has a visible record. Only a committed hard delete has none.
        sync_attachments(&tx, id, &json!({}), &Value::Null, None).await?;
    }
    tx.commit().await?;
    Ok(())
}
