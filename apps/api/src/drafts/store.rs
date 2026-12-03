//! SQL access to `artefact_drafts`.

use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde_json::Value;
use uuid::Uuid;

use crate::error::ApiError;

/// Days a package upload draft may wait for a person before it expires.
const UPLOAD_TTL_DAYS: i32 = 7;

const COLUMNS: &str = "d.id, d.workspace_id, d.project_id, d.kind, d.target, d.spec, d.author_kind, d.author_id, \
     CASE d.author_kind \
       WHEN 'bot' THEN (SELECT b.name::text FROM workspace_bots b WHERE b.id = d.author_id) \
       ELSE (SELECT u.name::text FROM users u WHERE u.id = d.author_id) END AS author_name, \
     d.note, d.validation, d.capability_diff, d.status, d.reviewed_by, d.reviewed_at, \
     d.review_comment, d.result, d.created_at, d.source, d.expires_at";

#[derive(Debug, Clone, FromQueryResult)]
pub(super) struct DraftRow {
    pub(super) id: Uuid,
    pub(super) workspace_id: Uuid,
    /// Empty for a `package_upload` draft, which belongs to the workspace.
    pub(super) project_id: Option<Uuid>,
    pub(super) kind: String,
    pub(super) target: Value,
    pub(super) spec: Value,
    pub(super) author_kind: String,
    pub(super) author_id: Uuid,
    pub(super) author_name: Option<String>,
    pub(super) note: Option<String>,
    pub(super) validation: Value,
    pub(super) capability_diff: Value,
    pub(super) status: String,
    pub(super) reviewed_by: Option<Uuid>,
    pub(super) reviewed_at: Option<Timestamp>,
    pub(super) review_comment: Option<String>,
    pub(super) result: Option<Value>,
    pub(super) created_at: Timestamp,
    /// The plugin call that wrote the draft (`installation_id`, `generation`, `package_key`); `None`
    /// for a draft a person or a bot wrote directly. The author is still the invoking person.
    pub(super) source: Option<Value>,
    /// When a pending draft stops being approvable (`bot_write` drafts); `None` for the other kinds.
    pub(super) expires_at: Option<Timestamp>,
}

impl DraftRow {
    /// The project of a draft kind that has one; a stored draft that lacks it is a server error.
    pub(super) fn project(&self) -> Result<Uuid, ApiError> {
        self.project_id.ok_or_else(ApiError::internal)
    }
}

/// The values of a new draft.
pub(super) struct NewDraft<'a> {
    pub(super) workspace_id: Uuid,
    pub(super) project_id: Option<Uuid>,
    pub(super) kind: &'a str,
    pub(super) target: &'a Value,
    pub(super) spec: &'a Value,
    pub(super) author_kind: &'a str,
    pub(super) author_id: Uuid,
    pub(super) note: Option<&'a str>,
    pub(super) validation: &'a Value,
    pub(super) capability_diff: &'a Value,
    pub(super) review_digest: &'a str,
    pub(super) source: Option<&'a Value>,
    /// Hours the pending draft stays approvable; `None` for a draft that does not expire.
    pub(super) expires_in_hours: Option<i32>,
    /// What identifies one pending held write of one bot (`bot_write` drafts).
    pub(super) request_digest: Option<&'a str>,
}

#[derive(FromQueryResult)]
struct Count {
    total: i64,
}

#[derive(FromQueryResult)]
struct Id {
    id: Uuid,
}

/// Serialises the creations of one author for the rest of the transaction, so the quota checks
/// that follow cannot be raced past.
pub(super) async fn lock_author(db: &impl ConnectionTrait, author_id: Uuid) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
        vec![format!("artefact_draft_author:{author_id}").into()],
    ))
    .await?;
    Ok(())
}

pub(super) async fn count_pending(
    db: &impl ConnectionTrait,
    project_id: Uuid,
    author_kind: &str,
    author_id: Uuid,
) -> Result<i64, ApiError> {
    Ok(Count::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS total FROM artefact_drafts \
         WHERE project_id = $1 AND author_kind = $2 AND author_id = $3 AND status = 'pending'",
        vec![project_id.into(), author_kind.to_owned().into(), author_id.into()],
    ))
    .one(db)
    .await?
    .map_or(0, |row| row.total))
}

/// Drafts of one author created in the last minute, across projects.
pub(super) async fn count_last_minute(
    db: &impl ConnectionTrait,
    author_kind: &str,
    author_id: Uuid,
) -> Result<i64, ApiError> {
    Ok(Count::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS total FROM artefact_drafts \
         WHERE author_kind = $1 AND author_id = $2 AND created_at > now() - interval '1 minute'",
        vec![author_kind.to_owned().into(), author_id.into()],
    ))
    .one(db)
    .await?
    .map_or(0, |row| row.total))
}

/// Marks the older pending drafts of the same author for the same target `superseded` (for a
/// `site_page` draft: `site::drafts::PageTarget::identity`). Only drafts of the same source count:
/// a plugin installation's drafts replace that installation's, and a draft written directly
/// replaces only drafts written directly, so a plugin never retires the person's own draft.
pub(super) async fn supersede(
    db: &impl ConnectionTrait,
    project_id: Option<Uuid>,
    kind: &str,
    author_kind: &str,
    author_id: Uuid,
    identity: &str,
    source_installation: Option<Uuid>,
) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE artefact_drafts SET status = 'superseded' \
         WHERE project_id IS NOT DISTINCT FROM $1::uuid AND kind = $2 AND author_kind = $3 AND author_id = $4 \
           AND status = 'pending' AND CASE kind \
              WHEN 'form_schema' THEN COALESCE(target->>'form_id', 'new:' || (target->>'key')) \
              WHEN 'layout' THEN (target->>'slot_id') || '/' || (target->>'scope_kind') || '/' || (target->>'scope_id') \
              WHEN 'site_page' THEN (target->>'site_id') || '/' || COALESCE( \
                (target->>'page_id') || CASE WHEN spec->'layout_id' IS NOT NULL AND spec->'layout_spec' IS NOT NULL \
                                          THEN '/layout' ELSE '' END, \
                CASE WHEN target->>'op' = 'create' THEN 'create:' || COALESCE(spec->>'route', '') ELSE 'title' END) \
              WHEN 'package_upload' THEN (target->>'package_key') || '@' || (target->>'version') \
              ELSE target::text END = $5 \
           AND (source->>'installation_id') IS NOT DISTINCT FROM $6::text",
        vec![
            project_id.into(),
            kind.to_owned().into(),
            author_kind.to_owned().into(),
            author_id.into(),
            identity.to_owned().into(),
            source_installation.map(|id| id.to_string()).into(),
        ],
    ))
    .await?;
    if kind == "package_upload" {
        delete_closed_blobs(db).await?;
    }
    Ok(())
}

/// Removes the kept bytes of every upload draft that is no longer pending.
async fn delete_closed_blobs(db: &impl ConnectionTrait) -> Result<(), ApiError> {
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        "DELETE FROM package_upload_blobs b USING artefact_drafts d WHERE b.draft_id = d.id AND d.status <> 'pending'",
    ))
    .await?;
    Ok(())
}

/// Pending package upload drafts of a workspace, whoever submitted them.
pub(super) async fn count_pending_uploads(db: &impl ConnectionTrait, workspace_id: Uuid) -> Result<i64, ApiError> {
    Ok(Count::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS total FROM artefact_drafts \
         WHERE workspace_id = $1 AND kind = 'package_upload' AND status = 'pending'",
        vec![workspace_id.into()],
    ))
    .one(db)
    .await?
    .map_or(0, |row| row.total))
}

/// Pending package upload drafts of one bot in a workspace.
pub(super) async fn count_pending_uploads_of_bot(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    bot_id: Uuid,
) -> Result<i64, ApiError> {
    Ok(Count::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS total FROM artefact_drafts \
         WHERE workspace_id = $1 AND kind = 'package_upload' AND status = 'pending' \
           AND author_kind = 'bot' AND author_id = $2",
        vec![workspace_id.into(), bot_id.into()],
    ))
    .one(db)
    .await?
    .map_or(0, |row| row.total))
}

/// Closes the workspace's pending package upload drafts older than [`UPLOAD_TTL_DAYS`] days as
/// rejected and deletes their kept bytes. Runs when uploads are submitted or listed.
pub(super) async fn expire_uploads(db: &impl ConnectionTrait, workspace_id: Uuid) -> Result<(), ApiError> {
    let expired = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE artefact_drafts SET status = 'rejected', reviewed_at = now(), \
               review_comment = 'expired: not approved in time' \
             WHERE workspace_id = $1 AND kind = 'package_upload' AND status = 'pending' \
               AND created_at < now() - make_interval(days => $2::int)",
            vec![workspace_id.into(), UPLOAD_TTL_DAYS.into()],
        ))
        .await?;
    if expired.rows_affected() > 0 {
        delete_closed_blobs(db).await?;
    }
    Ok(())
}

/// Closes every pending draft of the workspace whose approval window has passed as `expired`
/// (`bot_write` drafts; nothing else carries an `expires_at`). Runs whenever drafts are listed or
/// reviewed, so an expired hold can never be approved.
pub(super) async fn expire_pending(db: &impl ConnectionTrait, workspace_id: Uuid) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE artefact_drafts SET status = 'expired', reviewed_at = now() \
         WHERE workspace_id = $1 AND status = 'pending' AND expires_at IS NOT NULL AND expires_at <= now()",
        vec![workspace_id.into()],
    ))
    .await?;
    Ok(())
}

/// [`expire_pending`] for one draft.
pub(super) async fn expire_one(db: &impl ConnectionTrait, id: Uuid) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE artefact_drafts SET status = 'expired', reviewed_at = now() \
         WHERE id = $1 AND status = 'pending' AND expires_at IS NOT NULL AND expires_at <= now()",
        vec![id.into()],
    ))
    .await?;
    Ok(())
}

/// Withdraws a pending draft: exactly one of a withdrawal and a review wins the `pending` row.
/// Returns whether this call changed it.
pub(super) async fn withdraw(db: &impl ConnectionTrait, id: Uuid) -> Result<bool, ApiError> {
    let changed = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE artefact_drafts SET status = 'cancelled', reviewed_at = now() \
             WHERE id = $1 AND status = 'pending'",
            vec![id.into()],
        ))
        .await?
        .rows_affected()
        > 0;
    if changed {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM package_upload_blobs WHERE draft_id = $1",
            vec![id.into()],
        ))
        .await?;
    }
    Ok(changed)
}

/// Pending held writes of one bot, in every project.
pub(super) async fn count_pending_bot_writes(db: &impl ConnectionTrait, bot_id: Uuid) -> Result<i64, ApiError> {
    Ok(Count::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS total FROM artefact_drafts \
         WHERE kind = 'bot_write' AND author_id = $1 AND status = 'pending'",
        vec![bot_id.into()],
    ))
    .one(db)
    .await?
    .map_or(0, |row| row.total))
}

/// The pending held write of `bot_id` with this request digest, if any.
pub(super) async fn pending_bot_write(
    db: &impl ConnectionTrait,
    bot_id: Uuid,
    request_digest: &str,
) -> Result<Option<Uuid>, ApiError> {
    Ok(Id::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id FROM artefact_drafts \
         WHERE kind = 'bot_write' AND author_id = $1 AND request_digest = $2 AND status = 'pending'",
        vec![bot_id.into(), request_digest.to_owned().into()],
    ))
    .one(db)
    .await?
    .map(|row| row.id))
}

/// The approval moves a pending draft to `approved` for exactly one reviewer, and only while its
/// window is open. `None`: another review or a withdrawal won, or the draft expired.
pub(super) async fn approve_pending(
    db: &impl ConnectionTrait,
    id: Uuid,
    reviewer: Uuid,
    comment: Option<&str>,
) -> Result<bool, ApiError> {
    Ok(db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE artefact_drafts \
             SET status = 'approved', reviewed_by = $2, reviewed_at = now(), review_comment = $3 \
             WHERE id = $1 AND status = 'pending' AND (expires_at IS NULL OR expires_at > now())",
            vec![id.into(), reviewer.into(), comment.map(str::to_owned).into()],
        ))
        .await?
        .rows_affected()
        > 0)
}

/// Stores the outcome of a replay; a failed replay moves the draft to `failed`. Only an
/// `approved` draft takes a result.
pub(super) async fn store_replay_result(
    db: &impl ConnectionTrait,
    id: Uuid,
    succeeded: bool,
    result: &Value,
) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE artefact_drafts SET result = $2, status = CASE WHEN $3 THEN 'approved' ELSE 'failed' END \
         WHERE id = $1 AND status = 'approved'",
        vec![id.into(), result.clone().into(), succeeded.into()],
    ))
    .await?;
    Ok(())
}

/// Whether a pending package upload draft is older than [`UPLOAD_TTL_DAYS`] days.
pub(super) async fn upload_expired(db: &impl ConnectionTrait, id: Uuid) -> Result<bool, ApiError> {
    #[derive(FromQueryResult)]
    struct Expired {
        expired: bool,
    }
    Ok(Expired::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT created_at < now() - make_interval(days => $2::int) AS expired FROM artefact_drafts WHERE id = $1",
        vec![id.into(), UPLOAD_TTL_DAYS.into()],
    ))
    .one(db)
    .await?
    .is_some_and(|row| row.expired))
}

/// Keeps the uploaded bytes of a pending `package_upload` draft.
pub(super) async fn put_upload_blob(
    db: &impl ConnectionTrait,
    draft_id: Uuid,
    workspace_id: Uuid,
    blob_digest: &str,
    bytes: &[u8],
) -> Result<(), ApiError> {
    let size = i64::try_from(bytes.len()).map_err(|_| ApiError::internal())?;
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO package_upload_blobs (draft_id, workspace_id, blob_digest, size, bytes) \
         VALUES ($1, $2, $3, $4, $5)",
        vec![
            draft_id.into(),
            workspace_id.into(),
            blob_digest.to_owned().into(),
            size.into(),
            bytes.to_vec().into(),
        ],
    ))
    .await?;
    Ok(())
}

/// The kept bytes of a pending `package_upload` draft.
pub(super) async fn upload_blob(db: &impl ConnectionTrait, draft_id: Uuid) -> Result<Option<Vec<u8>>, ApiError> {
    #[derive(FromQueryResult)]
    struct Bytes {
        bytes: Vec<u8>,
    }
    Ok(Bytes::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT bytes FROM package_upload_blobs WHERE draft_id = $1",
        vec![draft_id.into()],
    ))
    .one(db)
    .await?
    .map(|row| row.bytes))
}

pub(super) async fn insert(db: &impl ConnectionTrait, draft: &NewDraft<'_>) -> Result<DraftRow, ApiError> {
    let created = Id::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO artefact_drafts \
           (workspace_id, project_id, kind, target, spec, author_kind, author_id, note, validation, \
            capability_diff, review_digest, source, expires_at, request_digest) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, \
                 CASE WHEN $13::int IS NULL THEN NULL ELSE now() + make_interval(hours => $13::int) END, $14)
         RETURNING id",
        vec![
            draft.workspace_id.into(),
            draft.project_id.into(),
            draft.kind.to_owned().into(),
            draft.target.clone().into(),
            draft.spec.clone().into(),
            draft.author_kind.to_owned().into(),
            draft.author_id.into(),
            draft.note.map(str::to_owned).into(),
            draft.validation.clone().into(),
            draft.capability_diff.clone().into(),
            draft.review_digest.to_owned().into(),
            draft.source.cloned().into(),
            draft.expires_in_hours.into(),
            draft.request_digest.map(str::to_owned).into(),
        ],
    ))
    .one(db)
    .await?
    .ok_or_else(ApiError::internal)?;
    load(db, created.id, false).await?.ok_or_else(ApiError::internal)
}

/// Loads one draft; `lock` takes the row lock a review needs.
pub(super) async fn load(db: &impl ConnectionTrait, id: Uuid, lock: bool) -> Result<Option<DraftRow>, ApiError> {
    let suffix = if lock { " FOR UPDATE OF d" } else { "" };
    Ok(DraftRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT {COLUMNS} FROM artefact_drafts d WHERE d.id = $1{suffix}"),
        vec![id.into()],
    ))
    .one(db)
    .await?)
}

/// What a list asks for.
pub(super) struct ListFilter<'a> {
    pub(super) workspace_id: Uuid,
    pub(super) project_id: Option<Uuid>,
    /// `None`: no limit beyond the workspace.
    pub(super) readable_projects: Option<Vec<Uuid>>,
    pub(super) status: Option<&'a str>,
    pub(super) kind: Option<&'a str>,
    /// Owners and admins see every form's drafts.
    pub(super) can_bypass_form_view: bool,
    /// The caller's role as a permission subject id.
    pub(super) role_subject: String,
    /// The bot asking, who sees its own package upload drafts and no other bot's.
    pub(super) viewer_bot: Option<Uuid>,
    /// A person with an owner or admin role: sees every package upload draft. Never true for a
    /// bot, whatever permissions it holds.
    pub(super) review_uploads: bool,
}

pub(super) async fn list(
    db: &impl ConnectionTrait,
    filter: &ListFilter<'_>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<DraftRow>, i64), ApiError> {
    // The form a draft is about: the one a form_schema draft changes, or the one a layout is placed on.
    const FORM_OF: &str = "(CASE WHEN d.kind = 'form_schema' THEN d.target->>'form_id' \
         WHEN d.kind = 'layout' AND d.target->>'scope_kind' = 'form' THEN d.target->>'scope_id' END)";
    let where_clause = format!(
        "d.workspace_id = $1 \
         AND ($2::uuid IS NULL OR d.project_id = $2) \
         AND ($3::uuid[] IS NULL OR d.project_id = ANY($3)) \
         AND ($4::text IS NULL OR d.status = $4) \
         AND ($5::text IS NULL OR d.kind = $5) \
         AND ($6::boolean OR {FORM_OF} IS NULL OR COALESCE(( \
               SELECT (fp.policy -> 'actions' ->> 'form.view')::boolean FROM form_permissions fp \
               WHERE fp.form_id = {FORM_OF}::uuid AND fp.subject_type = 'role' \
                 AND fp.subject_id = $7 LIMIT 1), true)) \
         AND (d.kind NOT IN ('package_upload', 'bot_write') OR $9::boolean \
              OR ($8::uuid IS NOT NULL AND d.author_kind = 'bot' AND d.author_id = $8))"
    );
    let values = || -> Vec<sea_orm::Value> {
        vec![
            filter.workspace_id.into(),
            filter.project_id.into(),
            filter.readable_projects.clone().into(),
            filter.status.map(str::to_owned).into(),
            filter.kind.map(str::to_owned).into(),
            filter.can_bypass_form_view.into(),
            filter.role_subject.clone().into(),
            filter.viewer_bot.into(),
            filter.review_uploads.into(),
        ]
    };
    let total = Count::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT COUNT(*)::bigint AS total FROM artefact_drafts d WHERE {where_clause}"),
        values(),
    ))
    .one(db)
    .await?
    .map_or(0, |row| row.total);
    let mut page_values = values();
    page_values.push(limit.into());
    page_values.push(offset.into());
    let rows = DraftRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "SELECT {COLUMNS} FROM artefact_drafts d WHERE {where_clause} \
             ORDER BY d.created_at DESC, d.id LIMIT $10 OFFSET $11"
        ),
        page_values,
    ))
    .all(db)
    .await?;
    Ok((rows, total))
}

/// Stores the report, diff and digest a review recomputed.
pub(super) async fn refresh_review(
    db: &impl ConnectionTrait,
    id: Uuid,
    validation: &Value,
    capability_diff: &Value,
    review_digest: &str,
) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE artefact_drafts SET validation = $2, capability_diff = $3, review_digest = $4 WHERE id = $1",
        vec![
            id.into(),
            validation.clone().into(),
            capability_diff.clone().into(),
            review_digest.to_owned().into(),
        ],
    ))
    .await?;
    Ok(())
}

/// Closes a pending draft as `approved` or `rejected`.
pub(super) async fn close(
    db: &impl ConnectionTrait,
    id: Uuid,
    status: &str,
    reviewer: Uuid,
    comment: Option<&str>,
    result: Option<&Value>,
) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE artefact_drafts \
         SET status = $2, reviewed_by = $3, reviewed_at = now(), review_comment = $4, result = $5 \
         WHERE id = $1 AND status = 'pending'",
        vec![
            id.into(),
            status.to_owned().into(),
            reviewer.into(),
            comment.map(str::to_owned).into(),
            result.cloned().into(),
        ],
    ))
    .await?;
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "DELETE FROM package_upload_blobs WHERE draft_id = $1",
        vec![id.into()],
    ))
    .await?;
    Ok(())
}

/// The package key of an installation, for the source a plugin's draft records.
pub(super) async fn installation_package_key(
    db: &impl ConnectionTrait,
    installation_id: Uuid,
) -> Result<Option<String>, ApiError> {
    #[derive(FromQueryResult)]
    struct Key {
        package_key: String,
    }
    Ok(Key::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT package_key FROM installations WHERE id = $1",
        vec![installation_id.into()],
    ))
    .one(db)
    .await?
    .map(|row| row.package_key))
}

/// The live schema and version of a form of a project; `None` when there is no such form.
pub(super) async fn form_live(
    db: &impl ConnectionTrait,
    form_id: Uuid,
    project_id: Uuid,
) -> Result<Option<(i32, Value)>, ApiError> {
    #[derive(FromQueryResult)]
    struct Live {
        schema_version: i32,
        schema: Value,
    }
    Ok(Live::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT schema_version, schema FROM project_forms WHERE id = $1 AND project_id = $2",
        vec![form_id.into(), project_id.into()],
    ))
    .one(db)
    .await?
    .map(|live| (live.schema_version, live.schema)))
}

/// The schema a form had at `version`.
pub(super) async fn form_version_schema(
    db: &impl ConnectionTrait,
    form_id: Uuid,
    version: i32,
) -> Result<Option<Value>, ApiError> {
    #[derive(FromQueryResult)]
    struct Stored {
        schema: Value,
    }
    Ok(Stored::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT schema FROM form_schema_versions WHERE form_id = $1 AND version = $2",
        vec![form_id.into(), version.into()],
    ))
    .one(db)
    .await?
    .map(|stored| stored.schema))
}

/// The enabled placements of a slot at a scope as `(layout id, layout version)`, in a stable order.
pub(super) async fn slot_occupants(
    db: &impl ConnectionTrait,
    slot_id: &str,
    scope_kind: &str,
    scope_id: Uuid,
) -> Result<Vec<(Uuid, i32)>, ApiError> {
    #[derive(FromQueryResult)]
    struct Occupant {
        layout_id: Uuid,
        version: i32,
    }
    Ok(Occupant::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT p.layout_id, l.version FROM layout_placements p JOIN layouts l ON l.id = p.layout_id \
         WHERE p.slot_id = $1 AND p.scope_kind = $2 AND p.scope_id = $3 AND p.enabled \
         ORDER BY p.position, p.id",
        vec![slot_id.to_owned().into(), scope_kind.to_owned().into(), scope_id.into()],
    ))
    .all(db)
    .await?
    .into_iter()
    .map(|row| (row.layout_id, row.version))
    .collect())
}

/// The package fields an upload draft shows, as they are stored for a package row.
pub(super) struct StoredPackage {
    pub(super) value: Value,
    pub(super) version: String,
}

/// The newest package of a workspace with this key, projected to the fields of an upload draft's
/// spec. Reads the size of the blob, never its bytes.
pub(super) async fn latest_package(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    package_key: &str,
) -> Result<Option<StoredPackage>, ApiError> {
    #[derive(FromQueryResult)]
    struct Row {
        digest: String,
        blob_digest: String,
        package_key: String,
        version: String,
        kind: String,
        publisher: Option<Value>,
        custom_code: bool,
        size_bytes: i64,
        file_count: i64,
        summary: Option<Value>,
    }
    Ok(Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT p.digest, p.blob_digest, p.package_key, p.version, p.kind, p.manifest->'publisher' AS publisher, \
                p.custom_code, b.size AS size_bytes, jsonb_array_length(p.files)::bigint AS file_count, \
                p.manifest->'summary' AS summary \
         FROM packages p JOIN package_blobs b ON b.blob_digest = p.blob_digest \
         WHERE p.workspace_id = $1 AND p.package_key = $2 \
         ORDER BY p.created_at DESC, p.id DESC LIMIT 1",
        vec![workspace_id.into(), package_key.to_owned().into()],
    ))
    .one(db)
    .await?
    .map(|row| StoredPackage {
        version: row.version.clone(),
        value: serde_json::json!({
            "digest": row.digest,
            "blob_digest": row.blob_digest,
            "package_key": row.package_key,
            "version": row.version,
            "kind": row.kind,
            "publisher": row.publisher.unwrap_or(Value::Null),
            "custom_code": row.custom_code,
            "size_bytes": row.size_bytes,
            "file_count": row.file_count,
            "summary": row.summary.unwrap_or(Value::Null),
        }),
    }))
}
