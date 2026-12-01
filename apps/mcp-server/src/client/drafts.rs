//! Reads and the one write of the draft routes the task extension and the approval flow use.

use super::{SylvodeClient, urlencoding};
use serde_json::{Value, json};

impl SylvodeClient {
    /// `GET /api/v1/drafts/{id}` as the caller. The API answers a draft the caller may not read, and
    /// one that does not exist, with the same 404.
    pub async fn get_draft(&self, draft_id: &str) -> Result<Value, String> {
        self.get(&format!("/api/v1/drafts/{}", urlencoding::encode(draft_id)))
            .await
    }

    /// `POST /api/v1/drafts/{id}/withdraw` as the caller: the author cancels a pending draft. `200`
    /// when it is now (or already) cancelled, `409` when it is no longer pending.
    pub async fn withdraw_draft(&self, draft_id: &str) -> Result<Value, String> {
        self.post(
            &format!("/api/v1/drafts/{}/withdraw", urlencoding::encode(draft_id)),
            &json!({}),
        )
        .await
    }
}
