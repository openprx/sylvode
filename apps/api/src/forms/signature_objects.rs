//! Signature bytes are staged outside the write transaction. Only committed ledger rows confer ownership.
use std::{collections::BTreeMap, time::Duration};

use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    schema::parse_fields,
    signature_media::{decode_signature_data_url, ensure_stored_signature_url, signature_sha256_hex},
};
use crate::{error::ApiError, routes::form::FormResponse, services::object_storage::ObjectStorage};

mod worker;
pub use worker::run_tick;

struct Object {
    id: Uuid,
    digest: String,
    key: String,
    backend: String,
    size: i64,
    url: String,
}

pub struct Staged {
    pub record_id: Uuid,
    objects: BTreeMap<String, Object>,
}

const fn changed() -> ApiError {
    ApiError::VersionConflict("signature_stage_conflict")
}

pub async fn prepare(
    db: &DatabaseConnection,
    form: &FormResponse,
    record_id: Uuid,
    actor: Option<Uuid>,
    values: &Value,
    existing: Option<&Value>,
) -> Result<Staged, ApiError> {
    let mut objects = BTreeMap::new();
    let mut drawings = Vec::new();
    for field in parse_fields(&form.schema).map_err(ApiError::BadRequest)? {
        if field.field_type != "signature" {
            continue;
        }
        let Some(value) = values.get(&field.key).and_then(Value::as_str) else {
            continue;
        };
        let Some(bytes) = decode_signature_data_url(value)? else {
            ensure_stored_signature_url(value, existing.and_then(|v| v.get(&field.key)))?;
            continue;
        };
        drawings.push((field, bytes));
    }
    if drawings.is_empty() {
        return Ok(Staged { record_id, objects });
    }
    let store = ObjectStorage::from_runtime_config()?;
    for (field, bytes) in drawings {
        let id = Uuid::new_v4();
        let key = format!("signatures/signature-{}-{id}.png", field.key);
        let url = format!("/api/v1/uploads/{key}");
        let digest = signature_sha256_hex(&bytes);
        let size = i64::try_from(bytes.len()).map_err(|_| ApiError::Internal)?;
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO form_signature_objects
                (id,workspace_id,project_id,form_id,record_id,field_id,field_key,store_id,object_key,url,sha256,byte_size,created_by)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
            [
                id.into(), form.workspace_id.into(), form.project_id.into(), form.id.into(), record_id.into(),
                field.field_id.into(), field.key.clone().into(), store.store_id().into(), key.clone().into(),
                url.clone().into(), digest.clone().into(), size.into(), actor.into(),
            ],
        )).await?;
        let reference = tokio::time::timeout(Duration::from_mins(2), store.put(&key, &bytes))
            .await
            .map_err(|_| ApiError::Internal)??;
        objects.insert(
            field.key,
            Object {
                id,
                digest,
                key,
                backend: reference.backend,
                size,
                url,
            },
        );
    }
    Ok(Staged { record_id, objects })
}

impl Staged {
    pub(super) const fn empty(record_id: Uuid) -> Self {
        Self {
            record_id,
            objects: BTreeMap::new(),
        }
    }

    pub async fn attach(
        &self,
        tx: &DatabaseTransaction,
        form: &FormResponse,
        values: &mut Value,
        existing: Option<&Value>,
    ) -> Result<Vec<Value>, ApiError> {
        let mut pending = Vec::with_capacity(self.objects.len());
        for field in parse_fields(&form.schema).map_err(ApiError::BadRequest)? {
            if field.field_type != "signature" {
                continue;
            }
            let Some(value) = values.get(&field.key).and_then(Value::as_str) else {
                continue;
            };
            let Some(bytes) = decode_signature_data_url(value)? else {
                ensure_stored_signature_url(value, existing.and_then(|v| v.get(&field.key)))?;
                continue;
            };
            let obj = self.objects.get(&field.key).ok_or_else(changed)?;
            if obj.digest != signature_sha256_hex(&bytes) {
                return Err(changed());
            }
            let mut entry = json!({"action":"materialize","field_key":field.key,"field_id":field.field_id,
                "file_name":obj.key.strip_prefix("signatures/"),"url":obj.url,"object_key":obj.key,
                "storage_backend":obj.backend,"content_type":"image/png","byte_size":obj.size,"sha256":obj.digest,
                "materialized_at":Timestamp::now()});
            let mut retention = None;
            if let Some(config) = field.signature {
                let metadata = entry.as_object_mut().ok_or(ApiError::Internal)?;
                retention = config
                    .retention_days
                    .map(i32::try_from)
                    .transpose()
                    .map_err(|_| ApiError::Internal)?;
                if let Some(reason_key) = config.reason_field {
                    let reason = values
                        .get(&reason_key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if config.reason_required && reason.is_none() {
                        return Err(ApiError::BadRequest(format!(
                            "signature reason field is required for {}: {reason_key}",
                            field.key
                        )));
                    }
                    metadata.insert("reason_field".into(), json!(reason_key));
                    metadata.insert("reason_required".into(), json!(config.reason_required));
                    if let Some(reason) = reason {
                        metadata.insert("reason".into(), json!(reason));
                    }
                }
                if let Some(consent) = config.consent_statement {
                    metadata.insert("consent_statement".into(), json!(consent));
                }
            }
            pending.push((obj, field.key, field.field_id, retention, entry));
        }
        if pending.len() != self.objects.len() {
            return Err(changed());
        }
        if pending.is_empty() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::with_capacity(pending.len());
        let mut fields = Vec::with_capacity(pending.len());
        let mut audit = Vec::with_capacity(pending.len());
        for (obj, key, field_id, retention, entry) in pending {
            ids.push(obj.id);
            let previous_url = existing.and_then(|v| v.get(&key)).and_then(Value::as_str);
            fields.push(
                json!({"id":obj.id,"field_id":field_id,"field_key":key,"days":retention,"previous_url":previous_url}),
            );
            *values.get_mut(&key).ok_or_else(changed)? = json!(obj.url);
            audit.push(entry);
        }
        let attached = tx
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "WITH locked AS (
                SELECT o.id, f.days, prior.object_key AS previous_key FROM form_signature_objects o
                JOIN jsonb_to_recordset($4) AS f(id uuid, field_id text, field_key text, days integer, previous_url text)
                  ON (o.id,o.field_id,o.field_key) = (f.id,f.field_id,f.field_key)
                LEFT JOIN form_signature_objects prior ON prior.url=f.previous_url AND prior.record_id=o.record_id
                  AND prior.form_id=o.form_id AND prior.field_id=f.field_id AND prior.field_key=f.field_key
                  AND prior.state='attached'
                WHERE o.record_id=$1 AND o.form_id=$2 AND o.id=ANY($3) AND o.state='staged'
                ORDER BY o.id FOR UPDATE OF o
             )
             UPDATE form_signature_objects o SET state='attached', attached_at=statement_timestamp(),
                    retention_days=locked.days, expires_at=statement_timestamp()+make_interval(days=>locked.days),
                    due_at=NULL
             FROM locked WHERE o.id=locked.id AND o.state='staged' RETURNING o.field_key,locked.previous_key",
                [
                    self.record_id.into(),
                    form.id.into(),
                    ids.into(),
                    Value::Array(fields).into(),
                ],
            ))
            .await?;
        if attached.len() != audit.len() {
            return Err(changed());
        }
        let mut predecessors = BTreeMap::new();
        for row in attached {
            if let Some(previous_key) = row.try_get::<Option<String>>("", "previous_key")? {
                predecessors.insert(row.try_get::<String>("", "field_key")?, previous_key);
            }
        }
        for entry in &mut audit {
            let key = entry
                .get("field_key")
                .and_then(Value::as_str)
                .ok_or(ApiError::Internal)?;
            if let Some(previous_key) = predecessors.remove(key) {
                entry
                    .as_object_mut()
                    .ok_or(ApiError::Internal)?
                    .insert("previous_object_key".into(), json!(previous_key));
            }
        }
        Ok(audit)
    }
}

// Ordinary reconciliation follows the stored top-level values even after a schema edit.
const STILL_ATTACHED: &str = "EXISTS (SELECT FROM jsonb_each(r.values) v WHERE v.value=to_jsonb(o.url))";

pub async fn sync_attachments(
    tx: &DatabaseTransaction,
    record_id: Uuid,
    values: &Value,
    locked_schema: &Value,
    previous: Option<&Value>,
) -> Result<(), ApiError> {
    // A clear releases the object that occupied this signature field under the record lock.
    // Previously replaced objects can still have independent copies elsewhere in the record.
    let mut cleared = Vec::new();
    if let Some(previous) = previous {
        for field in parse_fields(locked_schema).map_err(ApiError::BadRequest)? {
            if field.field_type == "signature"
                && values
                    .get(&field.key)
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty())
                && let Some(url) = previous.get(&field.key).and_then(Value::as_str)
            {
                cleared.push(json!({"field_id":field.field_id, "field_key":field.key, "url":url}));
            }
        }
    }
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "WITH missing AS (
            SELECT o.id FROM form_signature_objects o,
                (SELECT $2::jsonb AS values) r
            WHERE o.record_id=$1 AND o.state='attached' AND (({STILL_ATTACHED}) IS NOT TRUE
                OR EXISTS (SELECT FROM jsonb_to_recordset($3) AS c(field_id text, field_key text, url text)
                           WHERE (c.field_id,c.field_key,c.url)=(o.field_id,o.field_key,o.url)))
            ORDER BY o.id FOR UPDATE OF o)
         UPDATE form_signature_objects o SET state='detached',detached_at=statement_timestamp(),
             due_at=statement_timestamp()+make_interval(days=>retention_days)
         FROM missing WHERE o.id=missing.id"
        ),
        [record_id.into(), values.clone().into(), Value::Array(cleared).into()],
    ))
    .await?;
    Ok(())
}

fn denied() -> ApiError {
    ApiError::forbidden("record write permission changed")
}

/// Acquire the workspace authority guard and the human actor lock before any binding or form lock.
pub async fn guard_writer(tx: &DatabaseTransaction, workspace: Uuid, human: Option<Uuid>) -> Result<(), ApiError> {
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id FROM workspaces WHERE id=$1 FOR SHARE",
        [workspace.into()],
    ))
    .await?
    .ok_or_else(denied)?;
    if let Some(id) = human {
        tx.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM users WHERE id=$1 AND is_active FOR SHARE",
            [id.into()],
        ))
        .await?
        .ok_or_else(denied)?;
    }
    Ok(())
}

pub async fn writer_role(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    actor: Uuid,
    is_bot: bool,
) -> Result<String, ApiError> {
    use crate::middleware::write_credential::WriteCredential;
    use crate::middleware::{
        bot_auth::{BotPermission, bot_permissions_allow, bot_role_from_permissions, effective_bot_permissions},
        scoped_bot::{Level, Secondary, ensure_bot_level},
    };
    let credential = WriteCredential::current()?;
    if is_bot {
        let WriteCredential::Bot { fingerprint, transport } = credential else {
            return Err(denied());
        };
        let row = db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT permissions, project_scope, default_project_level, EXISTS (SELECT FROM bot_runners WHERE bot_id=b.id) AS runner
             FROM workspace_bots b WHERE id=$1 AND workspace_id=$2 AND is_active AND (expires_at IS NULL OR expires_at>statement_timestamp())
             AND encode(sha256(convert_to(b.token_hash,'UTF8')),'hex')=$3 AND transport_surface=$4
             AND NOT EXISTS (SELECT FROM users WHERE id=b.id AND NOT is_active)", [actor.into(),form.workspace_id.into(),fingerprint.into(),transport.into()]
        )).await?.ok_or_else(denied)?;
        ensure_bot_level(db, Some(actor), Secondary::Form(form.id), Level::Write).await?;
        let permissions = effective_bot_permissions(
            &row.try_get("", "permissions")?,
            row.try_get("", "runner")?,
            &row.try_get::<String>("", "project_scope")?,
            &row.try_get::<String>("", "default_project_level")?,
        );
        if !bot_permissions_allow(&permissions, BotPermission::Write) {
            return Err(denied());
        }
        return Ok(bot_role_from_permissions(&permissions));
    }
    ensure_bot_level(db, None, Secondary::Form(form.id), Level::Write).await?;
    let (version, expires, site_deadline) = match &credential {
        WriteCredential::Session {
            subject,
            version,
            expires,
        } if subject == &actor.to_string() => (Some(*version), *expires, None),
        WriteCredential::SiteSession {
            user_id,
            version,
            expires_at,
            idle_expires_at,
        } if *user_id == actor => (Some(*version), None, Some((*expires_at).min(*idle_expires_at))),
        WriteCredential::Plugin {
            actor: invoker,
            version,
            installation,
            generation,
            capability,
            approver,
            ..
        } if *invoker == actor => {
            use crate::extensions::{PluginCover, install::live};
            let loaded = live::load(db, *installation).await.map_err(|error| match error {
                live::LoadError::Unavailable => ApiError::Internal,
                live::LoadError::Refused(_) => denied(),
            })?;
            if loaded.view.generation != *generation
                || !loaded.view.requested.contains(capability)
                || !PluginCover::new(&loaded.view, capability).allows(form.workspace_id, form.project_id, Some(form.id))
                || (*approver
                    && (loaded.approver != Some(actor)
                        || !live::approver_is_admin(db, form.workspace_id, actor)
                            .await
                            .map_err(|_| ApiError::Internal)?))
            {
                return Err(denied());
            }
            (Some(*version), None, None)
        }
        WriteCredential::Delegated { .. } => (None, None, None),
        _ => return Err(denied()),
    };
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT m.role FROM workspace_members m JOIN users u ON u.id=m.user_id
         WHERE workspace_id=$1 AND user_id=$2 AND u.is_active
           AND ($3::bigint IS NULL OR u.session_version=$3)
           AND ($4::bigint IS NULL OR to_timestamp($4::double precision)>statement_timestamp())
           AND ($5::timestamptz IS NULL OR $5 > clock_timestamp())",
            [
                form.workspace_id.into(),
                actor.into(),
                version.into(),
                expires.into(),
                site_deadline.into(),
            ],
        ))
        .await?
        .ok_or_else(denied)?;
    if let WriteCredential::Delegated { grant, token } = credential {
        db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM oauth_grants g JOIN users u ON u.id=g.user_id JOIN oauth_tokens t ON t.grant_id=g.id WHERE g.id=$1 AND g.user_id=$2
             AND g.workspace_id=$3 AND g.status='active' AND g.expires_at>statement_timestamp() AND g.user_session_version=u.session_version
             AND (project_mode='all' OR EXISTS (SELECT FROM oauth_grant_projects WHERE grant_id=g.id AND project_id=$4))
             AND t.id=$5 AND t.revoked_at IS NULL AND t.expires_at>statement_timestamp()",
            [
                grant.into(),
                actor.into(),
                form.workspace_id.into(),
                form.project_id.into(),token.into(),
            ],
        ))
        .await?
        .ok_or_else(denied)?;
        return Ok("member".into());
    }
    Ok(row.try_get("", "role")?)
}

pub async fn authorize_write(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    actor: Uuid,
    role: &str,
    is_bot: bool,
    action: &str,
    created_by: Option<Uuid>,
) -> Result<(), ApiError> {
    use super::permissions::{ensure_record_scope_allows_created_by_with_conn, form_action_allowed_with_conn};
    if writer_role(db, form, actor, is_bot).await? != role
        || !form_action_allowed_with_conn(db, form.id, role, action).await?
    {
        return Err(denied());
    }
    ensure_record_scope_allows_created_by_with_conn(db, form.id, role, actor, created_by).await
}

pub async fn check_changed_fields(
    db: &DatabaseTransaction,
    form: &FormResponse,
    role: &str,
    before: &Value,
    after: &Value,
) -> Result<(), ApiError> {
    let mut changed = serde_json::Map::new();
    for key in [before, after]
        .into_iter()
        .filter_map(Value::as_object)
        .flat_map(|v| v.keys())
    {
        if before.get(key) != after.get(key) {
            changed.insert(key.clone(), Value::Null);
        }
    }
    super::permissions::ensure_field_write_policy_allows_with_conn(db, form.id, role, &Value::Object(changed)).await
}
