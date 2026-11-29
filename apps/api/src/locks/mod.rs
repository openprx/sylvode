//! Ordered database locks for transactions that share workspace authority.
mod batch;
mod writer;
pub(crate) use batch::{IndexPublication, WorkspaceFences, begin_index_import};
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

pub async fn begin(db: &DatabaseConnection, workspace: Uuid, mode: WsMode) -> Result<Locks<W>, ApiError> {
    lock_workspace(db.begin().await?, workspace, mode).await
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
    .ok_or_else(|| ApiError::not_found("workspace not found"))?;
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
    pub async fn actor(self, actor: Uuid, session_version: i64) -> Result<Locks<A>, ApiError> {
        let plugin = crate::extensions::current().is_some();
        let human_required = plugin || crate::oauth::delegated::current().is_some();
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
        Ok(self.next())
    }
}

impl Locks<W> {
    pub(crate) async fn manager(self, actor: Uuid, version: i64) -> Result<Locks<A>, ApiError> {
        let locks = self.actor(actor, version).await?;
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

    pub async fn runners(self, ids: &[Uuid]) -> Result<Locks<S>, ApiError> {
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
}

impl<L: Before<S>> Locks<L> {
    /// Delete holds the workspace exclusively. Prelock the child objects in S order,
    /// before projects or any cascades that touch these same rows.
    pub async fn workspace_projects(self) -> Result<Locks<P>, ApiError> {
        if self.mode != WsMode::Delete {
            return Err(order_error());
        }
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

impl Locks<P> {
    pub(crate) fn deleting_workspace(&self) -> Result<Uuid, ApiError> {
        if self.mode != WsMode::Delete {
            return Err(order_error());
        }
        Ok(self.workspace)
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
        self.tx
            .query_one(sql(
                "SELECT t.key FROM project_types t JOIN projects p ON t.key=coalesce(p.type_key,'code_project')
            WHERE p.id=$1 AND t.enabled_capabilities ?| ARRAY['issues','board'] FOR SHARE OF t",
                vec![project.into()],
            ))
            .await?
            .ok_or_else(|| ApiError::Forbidden("work item tools unavailable".into()))?;
        Ok(self.next())
    }
}

impl<L: Before<R>> Locks<L> {
    pub async fn relations(self, project: Uuid) -> Result<Locks<R>, ApiError> {
        self.tx
            .execute(sql(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                vec![format!("form-relations:{project}").into()],
            ))
            .await?;
        Ok(self.next())
    }
}

impl<L: Before<F>> Locks<L> {
    pub async fn forms(self, ids: &[Uuid], autonumber: bool, exclusive: bool) -> Result<Locks<F>, ApiError> {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        for id in &ids {
            self.tx
                .execute(sql(
                    "SELECT pg_advisory_xact_lock(hashtextextended($1, 19019))",
                    vec![id.to_string().into()],
                ))
                .await?;
            if autonumber {
                self.tx
                    .execute(sql(
                        "SELECT pg_advisory_xact_lock(hashtext($1::text))",
                        vec![format!("forms.autonumber:{id}").into()],
                    ))
                    .await?;
            }
        }
        let mode = if exclusive { "FOR UPDATE" } else { "FOR SHARE" };
        self.tx
            .query_all(sql(
                format!("SELECT id FROM project_forms WHERE id=ANY($1) ORDER BY id {mode}"),
                vec![ids.into()],
            ))
            .await?;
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
                "SELECT project_id, sequence_number FROM work_items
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
        Ok(self)
    }

    pub async fn extend_records(mut self, ids: &[Uuid]) -> Result<Self, ApiError> {
        if self.last_item.is_some() || self.last_record.is_some_and(|last| ids.iter().any(|id| *id <= last)) {
            return Err(order_error());
        }
        self.tx
            .query_all(sql(
                "SELECT id FROM form_records WHERE id=ANY($1) ORDER BY id FOR UPDATE",
                vec![ids.to_vec().into()],
            ))
            .await?;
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

#[cfg(test)]
mod tests;
