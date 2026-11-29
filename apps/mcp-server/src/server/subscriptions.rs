use super::{ISSUE_IDENTIFIER_POLICY_TOOL, McpServer, ResourceError, canonical_uuid};
use crate::listen::{SubKey, Subscribable, Verdict};
use serde_json::Value;
use uuid::Uuid;

impl McpServer {
    /// Decides one subscription of a listen request as the caller: the read policy of the URI must
    /// pass and the object must be one the caller may read now. A refusal, an unknown object and
    /// another bot's object all come out as [`Verdict::Denied`], so a caller learns nothing it
    /// could not learn by reading. Only a failure of the API itself is [`Verdict::Unavailable`].
    pub async fn subscription_verdict(&self, uri: &str, subscribable: &Subscribable) -> Verdict {
        // Defence in depth: a Flow-only server offers no resources, so it decides no subscription.
        if self.delegated.is_some() || self.client.is_flow_only() {
            return Verdict::Denied;
        }
        if !matches!(subscribable, Subscribable::Issue(_))
            && let Err(error) = self.enforce_resource_read_policy(uri).await
        {
            return verdict_of_error(&error);
        }
        match subscribable {
            Subscribable::Task(task_id) => match self.client.get_ai_task_current(&task_id.to_string()).await {
                Ok(_) => Verdict::Granted(SubKey::Task(*task_id)),
                Err(error) => verdict_of_error(&ResourceError::from_backend(
                    "Failed to check a task subscription",
                    &error,
                )),
            },
            Subscribable::Issue(identifier) => self.issue_subscription(identifier).await,
            Subscribable::Inbox(agent_id) => match self.is_own_bot(&agent_id.to_string()).await {
                Ok(true) => Verdict::Granted(SubKey::Inbox),
                Ok(false) => Verdict::Denied,
                Err(error) => verdict_of_error(&error),
            },
        }
    }

    /// One authorized issue lookup supplies both its current project for the policy
    /// check and its subscription key. A second lookup could observe a different owner.
    async fn issue_subscription(&self, identifier: &str) -> Verdict {
        let item = match self.client.get_work_item_by_identifier(identifier).await {
            Ok(item) => item,
            Err(error) => {
                return verdict_of_error(&ResourceError::from_backend(
                    "Failed to check an issue subscription",
                    &error,
                ));
            }
        };
        let Some(project) = item
            .pointer("/data/project_id")
            .and_then(Value::as_str)
            .and_then(canonical_uuid)
        else {
            return Verdict::Denied;
        };
        let Some(id) = item
            .pointer("/data/id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Verdict::Denied;
        };
        match self
            .enforce_resolved_project_policy(ISSUE_IDENTIFIER_POLICY_TOOL, Some(&project))
            .await
        {
            Ok(()) => Verdict::Granted(SubKey::Issue(id)),
            Err(error) => verdict_of_error(&ResourceError::from_policy(&error)),
        }
    }
}

/// How a failed check counts as a verdict: only a backend failure leaves the question open. A
/// rejected credential is final, so the stream that holds the URI completes instead of retrying.
const fn verdict_of_error(error: &ResourceError) -> Verdict {
    match error {
        ResourceError::Backend(_) => Verdict::Unavailable,
        ResourceError::NotFound
        | ResourceError::Refused(_)
        | ResourceError::Invalid(_)
        | ResourceError::Rejected(_) => Verdict::Denied,
    }
}
