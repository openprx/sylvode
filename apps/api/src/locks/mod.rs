//! Ordered database locks for transactions that share workspace authority.
//!
//! The Flow epoch is the first row at S, after W and the optional account pin at A.
//! A Flow transaction that later inserts workspace/project FKs pins W before its epoch.
//! Runner management and teardown reserve the epoch for update before child or project locks.
mod batch;
mod redemption;
mod sprints;
mod stage2;
mod stage3;
mod stage4;
pub(crate) use redemption::Redemption;
pub use stage2::{
    ClaimedPluginJobRow, LockedPaymentIntent, claim_due_plugin_jobs, lock_installation_in_workspace,
    lock_payment_intent_for_settlement,
};
pub use stage3::{
    LockedAiTaskRow, LockedDraftRow, LockedFormRecordRow, lock_ai_task_in_workspace, lock_draft_in_workspace,
    lock_form_record_in_workspace,
};
pub use stage4::{
    ConsumedSsoAuthState, LockedSsoProviderRow, LockedUserRow, consume_sso_auth_state, lock_sso_provider_in_workspace,
    lock_user_for_revocation,
};
mod writer;
pub(crate) use batch::{IndexPublication, WorkspaceFences, begin_index_import};
pub use writer::WriteCredential;
pub(crate) use writer::{WriterScope, WriterTarget};

use std::marker::PhantomData;

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, QueryResult, Statement, TransactionTrait,
    Value,
};
use uuid::Uuid;

use crate::error::ApiError;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WsMode {
    Key,
    Guard,
    Fence,
    Delete,
}
#[derive(Clone, Copy)]
pub enum ProjMode {
    Key,
    Share,
    Update,
}

pub struct W;
pub struct A;
pub struct S;
pub struct P;
pub struct C;
pub struct R;
pub struct F;
pub struct D;

pub trait Before<L>: Send + Sync {}
macro_rules! before {
    ($level:ty => $($later:ty),+) => { $(impl Before<$later> for $level {})+ };
}
before!(W => A,S,P,C,R,F,D);
before!(A => S,P,C,R,F,D);
before!(S => P,C,R,F,D);
before!(P => C,R,F,D);
before!(C => R,F,D);
before!(R => F,D);
before!(F => D);

pub struct Locks<L> {
    tx: DatabaseTransaction,
    workspace: Uuid,
    mode: WsMode,
    level: PhantomData<L>,
    last_record: Option<Uuid>,
    last_item: Option<(Uuid, i32)>,
}

pub struct AuthorityFence<'a> {
    tx: &'a DatabaseTransaction,
    workspace: Uuid,
}

impl AuthorityFence<'_> {
    pub(crate) const fn tx(&self) -> &DatabaseTransaction {
        self.tx
    }
    pub(crate) const fn workspace(&self) -> Uuid {
        self.workspace
    }
}

fn sql(query: impl Into<String>, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, values)
}

/// Flow transactions that own their connection must call this as their first statement
/// to lock W before the authorization epoch. It gives no authority guarantee.
pub(crate) async fn flow_order_guard(conn: &impl ConnectionTrait, workspace: Uuid) -> Result<(), ApiError> {
    conn.query_one(sql(
        "SELECT id FROM workspaces WHERE id=$1 FOR SHARE",
        vec![workspace.into()],
    ))
    .await?
    .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    Ok(())
}

/// Acquire the workspace authority guard and the human actor lock before any binding or form lock.
pub async fn guard_writer(tx: &DatabaseTransaction, workspace: Uuid, human: Option<Uuid>) -> Result<(), ApiError> {
    let denied = || ApiError::forbidden("record write permission changed");
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id FROM workspaces WHERE id=$1 FOR SHARE",
        [workspace.into()],
    ))
    .await?
    .ok_or_else(denied)?;
    guard_writer_actor(tx, human).await
}

pub(crate) async fn guard_writer_actor(tx: &DatabaseTransaction, human: Option<Uuid>) -> Result<(), ApiError> {
    let denied = || ApiError::forbidden("record write permission changed");
    if let Some(id) = human {
        match crate::middleware::write_credential::WriteCredential::current() {
            Ok(crate::middleware::write_credential::WriteCredential::Session {
                version,
                expires,
                session,
                ..
            }) => {
                tx.query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT id FROM users WHERE id=$1 AND is_active AND session_version=$2 FOR SHARE",
                    [id.into(), version.into()],
                ))
                .await?
                .ok_or_else(denied)?;
                if !crate::routes::auth::hold_console_sign_in(tx, Some(session)).await? {
                    return Err(denied());
                }
                if let Some(expires_at) = expires {
                    tx.query_one(sql(
                        "SELECT 1 WHERE $1::bigint > extract(epoch FROM clock_timestamp())",
                        vec![expires_at.into()],
                    ))
                    .await?
                    .ok_or_else(denied)?;
                }
            }
            Ok(crate::middleware::write_credential::WriteCredential::Plugin { version, sid, exp, .. }) => {
                tx.query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT id FROM users WHERE id=$1 AND is_active AND entity_type='human' AND session_version=$2 FOR SHARE",
                    [id.into(), version.into()],
                ))
                .await?
                .ok_or_else(denied)?;
                if !crate::routes::auth::hold_console_sign_in(tx, sid).await? {
                    return Err(denied());
                }
                if let Some(expires_at) = exp
                    && expires_at != 0
                {
                    tx.query_one(sql(
                        "SELECT 1 WHERE $1::bigint > extract(epoch FROM clock_timestamp())",
                        vec![expires_at.into()],
                    ))
                    .await?
                    .ok_or_else(denied)?;
                }
            }
            Ok(crate::middleware::write_credential::WriteCredential::SiteSession {
                version,
                expires_at,
                idle_expires_at,
                ..
            }) => {
                tx.query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT id FROM users WHERE id=$1 AND is_active AND session_version=$2 FOR SHARE",
                    [id.into(), version.into()],
                ))
                .await?
                .ok_or_else(denied)?;
                tx.query_one(sql(
                    "SELECT 1 WHERE $1 > clock_timestamp() AND $2 > clock_timestamp()",
                    vec![expires_at.into(), idle_expires_at.into()],
                ))
                .await?
                .ok_or_else(denied)?;
            }
            _ => {
                tx.query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT id FROM users WHERE id=$1 AND is_active FOR SHARE",
                    [id.into()],
                ))
                .await?
                .ok_or_else(denied)?;
            }
        }
    }
    Ok(())
}

pub async fn begin(db: &DatabaseConnection, workspace: Uuid, mode: WsMode) -> Result<Locks<W>, ApiError> {
    lock_workspace(db.begin().await?, workspace, mode).await
}

fn workspace_not_found() -> ApiError {
    ApiError::not_found("workspace not found")
}

async fn lock_workspace(tx: DatabaseTransaction, workspace: Uuid, mode: WsMode) -> Result<Locks<W>, ApiError> {
    let strength = match mode {
        WsMode::Key => "FOR KEY SHARE",
        WsMode::Guard => "FOR SHARE",
        WsMode::Fence => "FOR NO KEY UPDATE",
        WsMode::Delete => "FOR UPDATE",
    };
    tx.query_one(sql(
        format!("SELECT id FROM workspaces WHERE id=$1 {strength}"),
        vec![workspace.into()],
    ))
    .await?
    .ok_or_else(workspace_not_found)?;
    Ok(Locks {
        tx,
        workspace,
        mode,
        level: PhantomData,
        last_record: None,
        last_item: None,
    })
}

fn order_error() -> ApiError {
    tracing::error!("lock_order");
    ApiError::Internal
}

impl<L> Locks<L> {
    pub const fn workspace(&self) -> Uuid {
        self.workspace
    }
    pub const fn tx(&self) -> &DatabaseTransaction {
        &self.tx
    }
    pub fn fence(&self) -> Result<AuthorityFence<'_>, ApiError> {
        if matches!(self.mode, WsMode::Fence | WsMode::Delete) {
            Ok(AuthorityFence {
                tx: &self.tx,
                workspace: self.workspace,
            })
        } else {
            Err(order_error())
        }
    }
    pub(crate) fn into_transaction(self) -> DatabaseTransaction {
        self.tx
    }
    pub async fn commit(self) -> Result<(), ApiError> {
        Ok(self.tx.commit().await?)
    }
    fn next<T>(self) -> Locks<T> {
        Locks {
            tx: self.tx,
            workspace: self.workspace,
            mode: self.mode,
            level: PhantomData,
            last_record: self.last_record,
            last_item: self.last_item,
        }
    }
}

impl Locks<W> {
    pub async fn actor(self, actor: Uuid, claims: &platform::auth::JwtClaims) -> Result<Locks<A>, ApiError> {
        self.claimed_actor(actor, claims, false).await
    }

    pub(crate) async fn human(self, actor: Uuid, claims: &platform::auth::JwtClaims) -> Result<Locks<A>, ApiError> {
        self.claimed_actor(actor, claims, true).await
    }

    async fn claimed_actor(
        self,
        actor: Uuid,
        claims: &platform::auth::JwtClaims,
        human: bool,
    ) -> Result<Locks<A>, ApiError> {
        let WriteCredential::Session {
            user,
            version,
            expires_at,
            session,
        } = WriteCredential::from_auth(claims, None)?
        else {
            return Err(ApiError::Internal);
        };
        if user != actor {
            return Err(ApiError::Unauthorized("invalid access token".into()));
        }
        self.session_actor(actor, version, expires_at, session, human).await
    }

    async fn session_actor(
        self,
        actor: Uuid,
        session_version: i64,
        expires_at: i64,
        session: Option<Uuid>,
        human_only: bool,
    ) -> Result<Locks<A>, ApiError> {
        let plugin = crate::extensions::current().is_some();
        let human_required = human_only || plugin || crate::oauth::delegated::current().is_some();
        let refused = || {
            if plugin {
                ApiError::Forbidden("forbidden".into())
            } else {
                ApiError::Unauthorized("invalid access token".into())
            }
        };
        self.tx
            .query_one(sql(
                "SELECT id FROM users WHERE id=$1 AND is_active AND session_version=$2 AND (NOT $3 OR entity_type='human') FOR SHARE",
                vec![actor.into(), session_version.into(), human_required.into()],
            ))
            .await?
            .ok_or_else(refused)?;
        // The console sign-in is held too: a sign-out commits before this write or after it.
        if !crate::routes::auth::hold_console_sign_in(&self.tx, session).await? {
            return Err(refused());
        }
        // A wait on the global account row can itself outlast a presented JWT.
        // Internal plugin calls have a pinned session version and no JWT lifetime.
        if !plugin || expires_at != 0 {
            self.tx
                .query_one(sql(
                    "SELECT 1 WHERE $1::bigint > extract(epoch FROM clock_timestamp())",
                    vec![expires_at.into()],
                ))
                .await?
                .ok_or_else(refused)?;
        }
        Ok(self.next())
    }
}

impl Locks<W> {
    pub(crate) async fn manager(self, actor: Uuid, claims: &platform::auth::JwtClaims) -> Result<Locks<A>, ApiError> {
        let locks = self.human(actor, claims).await?;
        locks
            .tx
            .query_one(sql(
                "SELECT 1 FROM workspace_members WHERE workspace_id=$1 AND user_id=$2 AND role IN ('owner','admin')",
                vec![locks.workspace.into(), actor.into()],
            ))
            .await?
            .ok_or_else(|| ApiError::forbidden("workspace administrator access required"))?;
        Ok(locks)
    }
}

impl<L: Before<S>> Locks<L> {
    /// Approval and enable acquire the global publisher key before this installation.
    pub(crate) async fn installation(
        self,
        id: Uuid,
    ) -> Result<(Locks<S>, Option<crate::extensions::install::store::InstallationRow>), ApiError> {
        use crate::extensions::install::store::{INSTALLATION_COLUMNS, InstallationRow};
        use sea_orm::FromQueryResult;
        let row = InstallationRow::find_by_statement(sql(
            format!("SELECT {INSTALLATION_COLUMNS} FROM installations WHERE workspace_id=$1 AND id=$2 FOR UPDATE"),
            vec![self.workspace.into(), id.into()],
        ))
        .one(&self.tx)
        .await?;
        Ok((self.next(), row))
    }

    async fn reserve_epoch(&self) -> Result<(), ApiError> {
        self.fence()?;
        self.tx
            .query_one(sql(
                "SELECT workspace_id FROM flow_workspace_settings WHERE workspace_id=$1 FOR UPDATE",
                vec![self.workspace.into()],
            ))
            .await?;
        Ok(())
    }

    pub async fn runners(self, ids: &[Uuid]) -> Result<Locks<S>, ApiError> {
        self.reserve_epoch().await?;
        if !ids.is_empty() {
            self.tx
                .query_all(sql(
                    "SELECT bot_id FROM bot_runners WHERE workspace_id=$1 AND bot_id=ANY($2)
                 ORDER BY bot_id FOR UPDATE",
                    vec![self.workspace.into(), ids.to_vec().into()],
                ))
                .await?;
        }
        Ok(self.next())
    }
    pub async fn milestone(self, id: Option<Uuid>, exclusive: bool) -> Result<Locks<S>, ApiError> {
        if let Some(id) = id {
            let mode = if exclusive { "FOR UPDATE" } else { "FOR SHARE" };
            self.tx
                .query_one(sql(
                    format!("SELECT id FROM milestones WHERE workspace_id=$1 AND id=$2 {mode}"),
                    vec![self.workspace.into(), id.into()],
                ))
                .await?
                .ok_or_else(|| {
                    if exclusive {
                        ApiError::not_found("milestone not found")
                    } else {
                        ApiError::BadRequest(crate::routes::milestone::NOT_ASSIGNABLE.into())
                    }
                })?;
        }
        Ok(self.next())
    }
}

impl<L: Before<P>> Locks<L> {
    pub async fn projects(self, ids: &[Uuid], mode: ProjMode) -> Result<Locks<P>, ApiError> {
        let strength = match mode {
            ProjMode::Key => "FOR KEY SHARE",
            ProjMode::Share => "FOR SHARE",
            ProjMode::Update => "FOR UPDATE",
        };
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let count = ids.len();
        let rows = self
            .tx
            .query_all(sql(
                format!("SELECT id FROM projects WHERE workspace_id=$1 AND id=ANY($2) ORDER BY id {strength}"),
                vec![self.workspace.into(), ids.into()],
            ))
            .await?;
        if rows.len() != count {
            return Err(ApiError::not_found("project not found"));
        }
        Ok(self.next())
    }

    /// Lock `sv_spaces` rows in ascending UUID order (`ORDER BY id FOR UPDATE`) so cross-space
    /// moves, mounts, and links acquire locks deterministically without deadlocking.
    pub async fn spaces(self, ids: &[Uuid]) -> Result<Locks<P>, ApiError> {
        self.spaces_with_backing_project(ids, None).await
    }

    /// Lock an optional backing `projects` row (`FOR UPDATE`, if present) followed by `sv_spaces`
    /// rows in ascending UUID order (`ORDER BY id FOR UPDATE`), preserving the `P` lock order
    /// (`projects` before `sv_spaces`) when syncing a renamed space to its backing project.
    pub async fn spaces_with_backing_project(
        self,
        space_ids: &[Uuid],
        backing_project_id: Option<Uuid>,
    ) -> Result<Locks<P>, ApiError> {
        if let Some(pid) = backing_project_id {
            self.tx
                .query_one(sql(
                    "SELECT id FROM projects WHERE workspace_id=$1 AND id=$2 AND is_backing_space=true FOR UPDATE",
                    vec![self.workspace.into(), pid.into()],
                ))
                .await?;
        }
        if !space_ids.is_empty() {
            let mut ids = space_ids.to_vec();
            ids.sort_unstable();
            ids.dedup();
            let count = ids.len();
            let rows = self
                .tx
                .query_all(sql(
                    "SELECT id FROM sv_spaces WHERE workspace_id=$1 AND id=ANY($2) ORDER BY id FOR UPDATE",
                    vec![self.workspace.into(), ids.into()],
                ))
                .await?;
            if rows.len() != count {
                return Err(ApiError::not_found("space not found"));
            }
        }
        Ok(self.next())
    }
}

impl<L: Before<S>> Locks<L> {
    /// Delete holds the workspace exclusively. Prelock the child objects in S order,
    /// before projects or any cascades that touch these same rows.
    pub async fn workspace_projects(self) -> Result<Locks<WorkspaceTeardown>, ApiError> {
        if self.mode != WsMode::Delete {
            return Err(order_error());
        }
        self.reserve_epoch().await?;
        for query in [
            "SELECT id FROM installations WHERE workspace_id=$1 ORDER BY id FOR UPDATE",
            "SELECT bot_id FROM bot_runners WHERE workspace_id=$1 ORDER BY bot_id FOR UPDATE",
            "SELECT id FROM milestones WHERE workspace_id=$1 ORDER BY id FOR UPDATE",
        ] {
            self.tx.query_all(sql(query, vec![self.workspace.into()])).await?;
        }
        self.tx
            .query_all(sql(
                "SELECT id FROM projects WHERE workspace_id=$1 ORDER BY id FOR UPDATE",
                vec![self.workspace.into()],
            ))
            .await?;
        Ok(self.next())
    }
}

/// Only `workspace_projects` constructs this level, after Delete and all ordered S/P rows.
pub struct WorkspaceTeardown;

/// The project id and the transaction that holds its runners and project UPDATE lock.
pub struct ProjectTeardown {
    locks: Locks<P>,
    project: Uuid,
}

impl ProjectTeardown {
    pub const fn project(&self) -> Uuid {
        self.project
    }
    pub const fn tx(&self) -> &DatabaseTransaction {
        self.locks.tx()
    }
    pub fn fence(&self) -> Result<AuthorityFence<'_>, ApiError> {
        self.locks.fence()
    }
    pub async fn commit(self) -> Result<(), ApiError> {
        self.locks.commit().await
    }
}

/// Transaction holding the Flow epoch, connected `bot_runners` at S, backing `projects` at P,
/// and `sv_spaces` subtree locks in ascending order for space subtree teardown.
pub struct SpacesTeardown {
    locks: Locks<P>,
}

impl SpacesTeardown {
    pub const fn tx(&self) -> &DatabaseTransaction {
        self.locks.tx()
    }
    pub fn fence(&self) -> Result<AuthorityFence<'_>, ApiError> {
        self.locks.fence()
    }
    pub async fn commit(self) -> Result<(), ApiError> {
        self.locks.commit().await
    }
}

impl<L: Before<S>> Locks<L> {
    pub async fn project_teardown(self, project: Uuid) -> Result<ProjectTeardown, ApiError> {
        self.fence()?;
        let rows = self
            .tx
            .query_all(sql(
                "SELECT bot_id FROM project_bot_connections WHERE project_id=$1",
                vec![project.into()],
            ))
            .await?;
        let ids = rows
            .iter()
            .map(|row| row.try_get("", "bot_id"))
            .collect::<Result<Vec<Uuid>, _>>()?;
        let locks = self.runners(&ids).await?.projects(&[project], ProjMode::Update).await?;
        Ok(ProjectTeardown { locks, project })
    }

    /// Acquire teardown locks for a space subtree and all of its backing projects in strict
    /// lock order: Flow epoch + `bot_runners` at S, then backing `projects` (`ORDER BY id FOR UPDATE`)
    /// at P, then `sv_spaces` (`ORDER BY id FOR UPDATE`).
    pub async fn spaces_teardown(
        self,
        space_ids: &[Uuid],
        backing_project_ids: &[Uuid],
    ) -> Result<SpacesTeardown, ApiError>
    where
        L: Before<P>,
    {
        self.fence()?;
        let mut proj_ids = backing_project_ids.to_vec();
        proj_ids.sort_unstable();
        proj_ids.dedup();

        let locks = if proj_ids.is_empty() {
            self.spaces(space_ids).await?
        } else {
            let bot_rows = self
                .tx
                .query_all(sql(
                    "SELECT DISTINCT bot_id FROM project_bot_connections WHERE project_id=ANY($1) ORDER BY bot_id",
                    vec![proj_ids.clone().into()],
                ))
                .await?;
            let bot_ids = bot_rows
                .iter()
                .map(|row| row.try_get("", "bot_id"))
                .collect::<Result<Vec<Uuid>, _>>()?;
            let locks = self
                .runners(&bot_ids)
                .await?
                .projects(&proj_ids, ProjMode::Update)
                .await?;
            if !space_ids.is_empty() {
                let mut sp_ids = space_ids.to_vec();
                sp_ids.sort_unstable();
                sp_ids.dedup();
                let count = sp_ids.len();
                let rows = locks
                    .tx
                    .query_all(sql(
                        "SELECT id FROM sv_spaces WHERE workspace_id=$1 AND id=ANY($2) ORDER BY id FOR UPDATE",
                        vec![locks.workspace.into(), sp_ids.into()],
                    ))
                    .await?;
                if rows.len() != count {
                    return Err(ApiError::not_found("space not found"));
                }
            }
            locks
        };

        Ok(SpacesTeardown { locks })
    }
}

impl<L: Before<C>> Locks<L> {
    pub async fn binding(self, project: Uuid, key: &str) -> Result<Locks<C>, ApiError> {
        self.tx
            .query_one(sql(
                "SELECT key FROM form_plugin_bindings WHERE project_id=$1 AND key=$2 FOR UPDATE",
                vec![project.into(), key.into()],
            ))
            .await?;
        Ok(self.next())
    }
    pub async fn tool_policy(self, project: Uuid) -> Result<Locks<C>, ApiError> {
        self.work_item_policies(&[project]).await
    }

    pub(crate) async fn work_item_policies(self, projects: &[Uuid]) -> Result<Locks<C>, ApiError> {
        let rows = self
            .tx
            .query_all(sql(
                "SELECT t.enabled_capabilities FROM projects p
             JOIN project_types t ON t.key=coalesce(p.type_key,'code_project')
             WHERE p.id=ANY($1) ORDER BY t.key, p.id FOR SHARE OF t",
                vec![projects.to_vec().into()],
            ))
            .await?;
        if rows.len() != projects.len() {
            return Err(ApiError::Forbidden("work item tools unavailable".into()));
        }
        for row in rows {
            if !crate::routes::context::enables_work_item_tools(&row.try_get("", "enabled_capabilities")?) {
                return Err(ApiError::Forbidden("work item tools unavailable".into()));
            }
        }
        Ok(self.next())
    }
}

// Issuance and claim both change how many live slots an actor has. Serialize those
// decisions across their workspaces, after the workspace guard and before any slot row.
impl<L: Before<R>> Locks<L> {
    pub(crate) async fn upload_quota(self, actor: Uuid) -> Result<Locks<R>, ApiError> {
        self.tx
            .execute(sql(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                vec![format!("upload-quota:{actor}").into()],
            ))
            .await?;
        Ok(self.next())
    }
}

impl Locks<R> {
    /// Lock only immediately available local rows so concurrent sweeps can share the workspace.
    pub(crate) async fn expired_uploads(&self) -> Result<Vec<QueryResult>, ApiError> {
        Ok(self
            .tx
            .query_all(sql(
                "DELETE FROM upload_slots WHERE id IN (
                 SELECT id FROM upload_slots WHERE workspace_id=$1 AND state<>'complete'
                     AND expires_at < statement_timestamp()-interval '1 hour'
                 ORDER BY expires_at, id LIMIT 20 FOR UPDATE SKIP LOCKED
             ) RETURNING object_key, thumbnail_key",
                vec![self.workspace.into()],
            ))
            .await?)
    }
}

impl<L: Before<R>> Locks<L> {
    pub async fn relations(self, project: Uuid) -> Result<Locks<R>, ApiError> {
        lock_relation_project(&self.tx, project).await?;
        Ok(self.next())
    }
}

/// Pin the site grants used for generated checkout patches at C, before the relation fence.
pub(crate) async fn lock_claim_bindings(
    tx: &DatabaseTransaction,
    site: Uuid,
    order_key: &str,
) -> Result<Vec<crate::site::store::BindingRow>, ApiError> {
    use sea_orm::FromQueryResult;
    Ok(crate::site::store::BindingRow::find_by_statement(sql(
        "SELECT b.* FROM site_bindings b JOIN project_forms f ON f.id=b.form_id
         WHERE b.site_id=$1 AND EXISTS (SELECT FROM jsonb_array_elements(f.schema->'fields') d
            WHERE d#>>'{relation,form_key}'=$2 AND d#>'{relation,claim}' IS NOT NULL)
         ORDER BY b.binding_key FOR SHARE OF b",
        vec![site.into(), order_key.into()],
    ))
    .all(tx)
    .await?)
}

pub(crate) async fn lock_form_policy(tx: &DatabaseTransaction, id: Uuid) -> Result<(), ApiError> {
    tx.execute(sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 19019))",
        vec![id.to_string().into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn lock_form_rows(tx: &DatabaseTransaction, ids: &[Uuid], exclusive: bool) -> Result<(), ApiError> {
    let mode = if exclusive { "FOR UPDATE" } else { "FOR SHARE" };
    tx.query_all(sql(
        format!("SELECT id FROM project_forms WHERE id=ANY($1) ORDER BY id {mode}"),
        vec![ids.to_vec().into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn try_record_rows(tx: &DatabaseTransaction, ids: &[Uuid]) -> Result<bool, ApiError> {
    let rows = tx
        .query_all(sql(
            "SELECT id FROM form_records WHERE id=ANY($1) ORDER BY id FOR UPDATE SKIP LOCKED",
            vec![ids.to_vec().into()],
        ))
        .await?;
    Ok(rows.len() == ids.len())
}

pub(crate) async fn lock_record_rows(tx: &DatabaseTransaction, ids: &[Uuid]) -> Result<(), ApiError> {
    tx.query_all(sql(
        "SELECT id FROM form_records WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        vec![ids.to_vec().into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn lock_relation_project(tx: &DatabaseTransaction, project: Uuid) -> Result<(), ApiError> {
    tx.execute(sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
        vec![format!("form-relations:{project}").into()],
    ))
    .await?;
    Ok(())
}

/// Timers leave a busy project's records for a later tick, before entering F or D.
pub(crate) async fn try_timer_form(tx: &DatabaseTransaction, project: Uuid, form: Uuid) -> Result<bool, ApiError> {
    let acquired = tx
        .query_one(sql(
            "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0)) AS acquired",
            vec![format!("form-relations:{project}").into()],
        ))
        .await?
        .ok_or(ApiError::Internal)?
        .try_get::<bool>("", "acquired")?;
    if acquired {
        lock_forms(tx, &[form], true, true).await?;
    }
    Ok(acquired)
}

/// Forms and Flow callers that already own the transaction acquire every R fence before entering F.
pub(crate) async fn lock_relation_forms(tx: &DatabaseTransaction, ids: &[Uuid]) -> Result<(), ApiError> {
    let projects = tx
        .query_all(sql(
            "SELECT DISTINCT project_id FROM project_forms WHERE id=ANY($1) ORDER BY project_id",
            vec![ids.to_vec().into()],
        ))
        .await?;
    for row in projects {
        lock_relation_project(tx, row.try_get("", "project_id")?).await?;
    }
    lock_forms(tx, ids, true, true).await
}

async fn lock_forms(tx: &DatabaseTransaction, ids: &[Uuid], autonumber: bool, exclusive: bool) -> Result<(), ApiError> {
    // Discover both endpoints before F. Claims change the reverse source, rollups the target.
    let family = "WITH RECURSIVE family(id) AS (
        SELECT unnest($1::uuid[]) UNION SELECT adjacent.id FROM family
        JOIN project_forms here ON here.id=family.id
        JOIN project_forms adjacent ON adjacent.project_id=here.project_id AND adjacent.archived_at IS NULL
        WHERE EXISTS (SELECT FROM jsonb_array_elements(here.schema->'fields') d
            WHERE d->>'type'='relation' AND d#>>'{relation,form_key}'=adjacent.key AND (d ? 'effects' OR EXISTS (
                SELECT FROM jsonb_array_elements(adjacent.schema->'fields') agg
                WHERE agg#>>'{formula,op}' LIKE 'rollup!_%' ESCAPE '!'
                  AND agg#>>'{formula,reverse}'=d#>>'{relation,reverse,key}')))
        OR EXISTS (SELECT FROM jsonb_array_elements(adjacent.schema->'fields') d
            WHERE d->>'type'='relation' AND d#>>'{relation,form_key}'=here.key AND d#>'{relation,claim}' IS NOT NULL)
        OR EXISTS (SELECT FROM form_records subject JOIN form_counter_applications a ON a.subject_id=subject.id
            AND NOT a.reversed AND cardinality(a.reverse_states)>0 JOIN form_records t ON t.id=a.target_id
            WHERE subject.form_id=here.id AND t.form_id=adjacent.id)
        OR EXISTS (SELECT FROM form_records c JOIN form_record_links l ON l.target_id=c.id::text
            AND l.relation_type='parent_child' AND l.target_type='form_record'
            JOIN form_records p ON p.id=l.source_record_id WHERE c.form_id=here.id AND p.form_id=adjacent.id
            AND EXISTS (SELECT FROM jsonb_array_elements(adjacent.schema->'fields') d
                WHERE lower(btrim(d#>>'{formula,relation_key}'))=l.relation_key AND d#>>'{formula,op}' IN ('child_sum','child_count','child_min','child_max')))
        ) SELECT id FROM family ORDER BY id";
    let rows = tx.query_all(sql(family, vec![ids.to_vec().into()])).await?;
    let ids = rows
        .iter()
        .map(|r| r.try_get::<Uuid>("", "id"))
        .collect::<Result<Vec<_>, _>>()?;
    for id in &ids {
        lock_form_policy(tx, *id).await?;
        if autonumber {
            tx.execute(sql(
                "SELECT pg_advisory_xact_lock(hashtext($1::text))",
                vec![format!("forms.autonumber:{id}").into()],
            ))
            .await?;
        }
    }
    lock_form_rows(tx, &ids, exclusive).await
}

impl<L: Before<F>> Locks<L> {
    pub async fn forms(self, ids: &[Uuid], autonumber: bool, exclusive: bool) -> Result<Locks<F>, ApiError> {
        lock_forms(&self.tx, ids, autonumber, exclusive).await?;
        Ok(self.next())
    }
}

impl<L: Before<D>> Locks<L> {
    pub async fn records(self, ids: &[Uuid]) -> Result<Locks<D>, ApiError> {
        self.next::<D>().extend_records(ids).await
    }
    pub async fn item(self, project: Uuid, id: Uuid) -> Result<Locks<D>, ApiError> {
        self.next::<D>().work_items(&[project], &[id]).await
    }
    pub(crate) async fn selected_items(
        self,
        projects: &[Uuid],
        ids: &[Uuid],
    ) -> Result<(Locks<D>, Vec<QueryResult>), ApiError> {
        let mut data = self.next::<D>();
        let rows = data.lock_work_items(projects, ids).await?;
        Ok((data, rows))
    }
    pub async fn milestone_items(self, milestone: Uuid) -> Result<(Locks<D>, Vec<QueryResult>), ApiError> {
        let rows = self
            .tx
            .query_all(sql(
                "SELECT id, project_id, sequence_number FROM work_items WHERE milestone_id=$1
             ORDER BY project_id, sequence_number FOR UPDATE",
                vec![milestone.into()],
            ))
            .await?;
        let mut data = self.next::<D>();
        data.last_item = rows
            .last()
            .map(|row| Ok::<_, sea_orm::DbErr>((row.try_get("", "project_id")?, row.try_get("", "sequence_number")?)))
            .transpose()?;
        Ok((data, rows))
    }
}

impl Locks<F> {
    pub(crate) async fn share_record(self, id: Uuid) -> Result<Locks<D>, ApiError> {
        self.tx
            .query_one(sql(
                "SELECT id FROM form_records WHERE id=$1 FOR SHARE",
                vec![id.into()],
            ))
            .await?
            .ok_or_else(|| ApiError::not_found("active Form record not found"))?;
        let mut data = self.next::<D>();
        data.last_record = Some(id);
        Ok(data)
    }
}

impl Locks<D> {
    pub async fn work_items(mut self, projects: &[Uuid], ids: &[Uuid]) -> Result<Self, ApiError> {
        self.lock_work_items(projects, ids).await?;
        Ok(self)
    }

    async fn lock_work_items(&mut self, projects: &[Uuid], ids: &[Uuid]) -> Result<Vec<QueryResult>, ApiError> {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let expected = ids.len();
        let (project, sequence) = self.last_item.unzip();
        // The lower bound is part of the locking predicate: never wait on a key
        // below the watermark even if another transaction just moved the item.
        let rows = self
            .tx
            .query_all(sql(
                "SELECT id, project_id, sequence_number, milestone_id FROM work_items
             WHERE project_id=ANY($1) AND id=ANY($2)
               AND ($3::uuid IS NULL OR (project_id,sequence_number)>($3,$4::integer))
             ORDER BY project_id,sequence_number FOR UPDATE",
                vec![projects.to_vec().into(), ids.into(), project.into(), sequence.into()],
            ))
            .await?;
        if rows.len() != expected {
            return Err(if self.last_item.is_some() {
                order_error()
            } else {
                ApiError::not_found("issue not found")
            });
        }
        if let Some(last) = rows.last() {
            self.last_item = Some((last.try_get("", "project_id")?, last.try_get("", "sequence_number")?));
        }
        Ok(rows)
    }

    pub async fn extend_records(mut self, ids: &[Uuid]) -> Result<Self, ApiError> {
        if self.last_item.is_some() || self.last_record.is_some_and(|last| ids.iter().any(|id| *id <= last)) {
            return Err(order_error());
        }
        lock_record_rows(&self.tx, ids).await?;
        if let Some(last) = ids.iter().max() {
            self.last_record = Some(*last);
        }
        Ok(self)
    }
}

/// Advances the Flow epoch if this workspace has been provisioned.
pub async fn advance_epoch(fence: &AuthorityFence<'_>) -> Result<Option<i64>, ApiError> {
    use sea_orm::FromQueryResult;
    #[derive(FromQueryResult)]
    struct Row {
        authz_epoch: i64,
    }
    let conn = fence.tx;
    let workspace_id = fence.workspace;
    let row = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "WITH advanced AS (\
             UPDATE flow_workspace_settings SET authz_epoch = authz_epoch + 1 \
              WHERE workspace_id = $1 RETURNING workspace_id, authz_epoch\
         ), logged AS (\
             INSERT INTO flow_authz_revocations (workspace_id, authz_epoch, subtree_root_ids) \
             SELECT workspace_id, authz_epoch, '{}'::uuid[] FROM advanced \
             RETURNING workspace_id, authz_epoch\
         ) \
         SELECT authz_epoch, pg_notify(\
             'sylvode_flow_authz',\
             json_build_object('workspace_id', workspace_id, 'authz_epoch', authz_epoch)::text\
         ) AS notified FROM logged",
        vec![workspace_id.into()],
    ))
    .one(conn)
    .await?;
    Ok(row.map(|row| row.authz_epoch))
}

pub(crate) async fn project_workspace(db: &DatabaseConnection, project: Uuid) -> Result<Uuid, ApiError> {
    Ok(db
        .query_one(sql(
            "SELECT workspace_id FROM projects WHERE id=$1",
            vec![project.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))?
        .try_get("", "workspace_id")?)
}

/// Claim one due storage journal row. Cleanup never takes workspace or project locks.
pub(crate) async fn next_pending_upload(
    tx: &DatabaseTransaction,
    store: &str,
) -> Result<Option<(String, Option<String>)>, ApiError> {
    tx.query_one(sql(
        "SELECT object_key,thumbnail_key FROM pending_multipart_uploads
        WHERE store_id=$1 AND cleanup_after <= now() ORDER BY cleanup_after,object_key
        LIMIT 1 FOR UPDATE SKIP LOCKED",
        vec![store.into()],
    ))
    .await?
    .map(|row| Ok((row.try_get("", "object_key")?, row.try_get("", "thumbnail_key")?)))
    .transpose()
}

#[cfg(test)]
mod tests;
