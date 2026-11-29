use super::{Locks, W, WsMode, order_error, sql};
use crate::error::ApiError;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use uuid::Uuid;

pub enum Redemption<'a> {
    Code(&'a str),
    Refresh(&'a str),
}

impl Locks<W> {
    /// The user and client are global decision rows. Pin them before locking the grant
    /// and its artifact. The caller reads liveness in a fresh statement after all waits.
    pub(crate) async fn lock_grant_state(&self, grant: Uuid) -> Result<(), ApiError> {
        if self.mode != WsMode::Fence {
            return Err(order_error());
        }
        let tx = self.tx();
        for query in [
            "SELECT u.id FROM users u JOIN oauth_grants g ON g.user_id=u.id WHERE g.id=$1 FOR SHARE OF u",
            "SELECT c.client_id FROM oauth_clients c JOIN oauth_grants g ON g.client_id=c.client_id WHERE g.id=$1 FOR SHARE OF c",
            "SELECT id FROM oauth_grants WHERE id=$1 FOR NO KEY UPDATE",
        ] {
            tx.query_one(sql(query, vec![grant.into()])).await?;
        }
        Ok(())
    }
    pub(crate) async fn lock_redemption(
        self,
        grant: Uuid,
        artifact: Redemption<'_>,
    ) -> Result<DatabaseTransaction, ApiError> {
        self.lock_grant_state(grant).await?;
        let tx = self.tx();
        let (query, hash) = match artifact {
            Redemption::Code(hash) => (
                "SELECT code_hash FROM oauth_authorization_codes WHERE code_hash=$1 AND grant_id=$2 FOR UPDATE",
                hash,
            ),
            Redemption::Refresh(hash) => (
                "SELECT id FROM oauth_tokens WHERE token_hash=$1 AND kind='refresh' AND grant_id=$2 FOR UPDATE",
                hash,
            ),
        };
        tx.query_one(sql(query, vec![hash.into(), grant.into()])).await?;
        Ok(self.into_transaction())
    }
}
