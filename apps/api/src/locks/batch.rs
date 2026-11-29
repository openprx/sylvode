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
    async fn for_index(
        publication: IndexPublication,
        keys: Vec<String>,
        digests: Vec<String>,
    ) -> Result<Self, ApiError> {
        let source = publication.source;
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
        Self::acquire(publication.tx, affected).await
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
        Self::acquire(db.begin().await?, affected).await
    }

    async fn acquire(tx: DatabaseTransaction, affected: Statement) -> Result<Self, ApiError> {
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
    pub(crate) fn into_transaction(self) -> DatabaseTransaction {
        self.tx
    }
    pub(crate) async fn commit(self) -> Result<(), ApiError> {
        Ok(self.tx.commit().await?)
    }
}

/// Index publication and import acquire the source advisory lock from a fresh pool
/// transaction before any workspace. No workspace holder subsequently waits for a source.
/// An exclusive publisher can discover its complete workspace set once; imports hold
/// the shared side through their final eligibility check and package commit.
const INDEX_NAMESPACE: i32 = 0x5349_4458;

pub struct IndexPublication {
    tx: DatabaseTransaction,
    source: String,
}

impl IndexPublication {
    pub(crate) async fn begin(db: &DatabaseConnection, source: &str) -> Result<Self, ApiError> {
        let tx = db.begin().await?;
        tx.execute(sql(
            "SELECT pg_advisory_xact_lock($1, hashtext($2))",
            vec![INDEX_NAMESPACE.into(), source.into()],
        ))
        .await?;
        Ok(Self {
            tx,
            source: source.to_owned(),
        })
    }
    pub(crate) async fn owns_claim(&self, token: Uuid) -> Result<bool, ApiError> {
        Ok(self
            .tx
            .query_one(sql(
                "SELECT 1 FROM package_index_refresh_claims WHERE source_id = $1 AND token = $2 FOR UPDATE",
                vec![self.source.as_str().into(), token.into()],
            ))
            .await?
            .is_some())
    }
    pub(crate) const fn tx(&self) -> &DatabaseTransaction {
        &self.tx
    }
    pub(crate) fn into_transaction(self) -> DatabaseTransaction {
        self.tx
    }
    pub(crate) async fn workspaces(self, keys: Vec<String>, digests: Vec<String>) -> Result<WorkspaceFences, ApiError> {
        WorkspaceFences::for_index(self, keys, digests).await
    }
}

pub async fn begin_index_import(
    db: &DatabaseConnection,
    source: &str,
    workspace: Uuid,
) -> Result<super::Locks<super::W>, ApiError> {
    let tx = db.begin().await?;
    tx.execute(sql(
        "SELECT pg_advisory_xact_lock_shared($1, hashtext($2))",
        vec![INDEX_NAMESPACE.into(), source.into()],
    ))
    .await?;
    super::lock_workspace(tx, workspace, super::WsMode::Fence).await
}

impl AuthorityFence<'_> {
    /// Pin publisher keys before the installations whose index packages will be disabled.
    pub(crate) async fn index_packages(&self, source_id: &str, digests: &[String]) -> Result<(), ApiError> {
        self.tx()
            .execute(sql(
                "SELECT k.id FROM publisher_keys k WHERE k.id IN (SELECT p.publisher_key_id FROM packages p \
         WHERE p.origin ->> 'source' = $1 AND p.digest = ANY($2) AND p.workspace_id=$3) \
         ORDER BY k.id FOR SHARE OF k",
                vec![source_id.into(), digests.to_vec().into(), self.workspace().into()],
            ))
            .await?;
        self.tx()
            .execute(sql(
                "SELECT i.id FROM installations i WHERE EXISTS (SELECT 1 FROM installation_generations g \
         JOIN packages p ON p.id = g.package_row_id WHERE g.installation_id = i.id \
         AND p.origin ->> 'source' = $1 AND p.digest = ANY($2) AND p.workspace_id=$3) \
         ORDER BY i.id FOR UPDATE OF i",
                vec![source_id.into(), digests.to_vec().into(), self.workspace().into()],
            ))
            .await?;
        Ok(())
    }
}
