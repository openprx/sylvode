use super::{AuthorityFence, sql};
use crate::error::ApiError;
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, Statement, TransactionTrait};
use uuid::Uuid;

/// A global publisher or index may revoke material in multiple
/// tenants. Every later update is scoped to a member of this exact locked set.
pub struct WorkspaceFences {
    tx: DatabaseTransaction,
    ids: Vec<Uuid>,
}
impl WorkspaceFences {
    pub(crate) async fn for_index(
        coordination: &DatabaseTransaction,
        source: &str,
        keys: Vec<String>,
        digests: Vec<String>,
    ) -> Result<Self, ApiError> {
        let affected = sql(
            "SELECT w.id FROM workspaces w WHERE w.id IN (
            SELECT workspace_id FROM publisher_keys WHERE origin=$1 AND key_id=ANY($2) AND status='active'
            UNION SELECT workspace_id FROM packages WHERE origin->>'source'=$3 AND digest=ANY($4))
            ORDER BY w.id FOR NO KEY UPDATE OF w",
            vec![
                format!("index:{source}").into(),
                keys.into(),
                source.into(),
                digests.into(),
            ],
        );
        Self::acquire(coordination, affected).await
    }

    pub(crate) async fn for_builtin(db: &DatabaseConnection, keep: Option<&str>) -> Result<Self, ApiError> {
        let affected = sql(
            "SELECT w.id FROM workspaces w WHERE EXISTS (
            SELECT 1 FROM installations i JOIN installation_generations g ON g.installation_id=i.id
            JOIN packages p ON p.id=g.package_row_id JOIN publisher_keys k ON k.id=p.publisher_key_id
            WHERE i.workspace_id=w.id AND k.workspace_id IS NULL AND k.publisher='sv' AND k.key_id IS DISTINCT FROM $1)
            ORDER BY w.id FOR NO KEY UPDATE OF w",
            vec![keep.map(str::to_owned).into()],
        );
        Self::acquire(db, affected).await
    }

    async fn acquire(db: &(impl TransactionTrait + Sync), affected: Statement) -> Result<Self, ApiError> {
        let tx = db.begin().await?;
        let ids = tx
            .query_all(affected)
            .await?
            .iter()
            .map(|row| row.try_get("", "id"))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { tx, ids })
    }

    pub(crate) fn get(&self, workspace: Uuid) -> Option<AuthorityFence<'_>> {
        self.ids.binary_search(&workspace).ok().map(|_| AuthorityFence {
            tx: &self.tx,
            workspace,
        })
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = AuthorityFence<'_>> {
        self.ids.iter().map(|&workspace| AuthorityFence {
            tx: &self.tx,
            workspace,
        })
    }
    pub(crate) const fn tx(&self) -> &DatabaseTransaction {
        &self.tx
    }
    pub(crate) async fn commit(self) -> Result<(), ApiError> {
        Ok(self.tx.commit().await?)
    }
}
