//! Credential evidence carried from authentication to the record transaction and queued imports.
use std::future::Future;

use platform::{auth::JwtClaims, timestamp::Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ApiError;

#[derive(Clone, Serialize, Deserialize)]
pub enum WriteCredential {
    Session {
        subject: String,
        version: i64,
        expires: Option<i64>,
        /// The console sign-in (JWT `sid`). Required: a persisted credential from before sign-in
        /// ids does not deserialize, so its queued work fails closed.
        session: Uuid,
    },
    #[serde(skip)]
    SiteVisitor {
        site: Uuid,
        visitor: Uuid,
    },
    #[serde(skip)]
    SiteSession {
        user_id: Uuid,
        version: i64,
        expires_at: Timestamp,
        idle_expires_at: Timestamp,
    },
    Plugin {
        actor: Uuid,
        version: i64,
        installation: Uuid,
        generation: i32,
        capability: String,
        approver: bool,
        cover: crate::extensions::PluginCover,
        #[serde(default)]
        sid: Option<Uuid>,
        #[serde(default)]
        exp: Option<i64>,
    },
    Bot {
        fingerprint: String,
        transport: String,
    },
    Delegated {
        grant: Uuid,
        token: Uuid,
    },
}

tokio::task_local! {
    static PRESENTED: WriteCredential;
}

impl WriteCredential {
    pub(crate) fn session(claims: &JwtClaims) -> Result<Self, ApiError> {
        let session = crate::routes::auth::session_id(claims)?
            .ok_or_else(|| ApiError::Unauthorized("invalid access token".to_string()))?;
        Ok(Self::Session {
            subject: claims.sub.clone(),
            version: claims.sv,
            expires: Some(i64::try_from(claims.exp).map_err(|_| ApiError::Internal)?),
            session,
        })
    }

    pub(crate) fn current() -> Result<Self, ApiError> {
        if let Ok(plugin @ Self::Plugin { .. }) = PRESENTED.try_with(Clone::clone) {
            return Ok(plugin);
        }
        if let Some(context) = crate::oauth::delegated::current() {
            return Ok(Self::Delegated {
                grant: context.grant_id,
                token: context.token_id,
            });
        }
        PRESENTED
            .try_with(Clone::clone)
            .map_err(|_| ApiError::forbidden("missing record write credential"))
    }

    /// The credential authentication installed for this task.
    ///
    /// Conversion commit and retry require it and refuse with
    /// `missing record write credential` when it is absent. A direct caller presents
    /// one with [`Self::scope`] before the handler. Bare `JwtClaims` are not a credential:
    /// they do not record that the token was an access token.
    pub(crate) fn presented_for_write() -> Result<Self, ApiError> {
        Self::current()
    }

    pub async fn scope<F: Future>(self, future: F) -> F::Output {
        if let Self::Plugin {
            actor,
            installation,
            generation,
            cover,
            approver,
            ..
        } = &self
        {
            let marker = crate::extensions::PluginCall {
                installation_id: *installation,
                generation: *generation,
                actor_kind: "user",
                actor_id: *actor,
                approver: approver.then_some(*actor),
            };
            return crate::extensions::scope_plugin_write(cover.clone(), marker, PRESENTED.scope(self, future)).await;
        }
        PRESENTED.scope(self, future).await
    }
}
