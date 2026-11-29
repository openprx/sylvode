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
        Ok(Self::Session {
            subject: claims.sub.clone(),
            version: claims.sv,
            expires: Some(i64::try_from(claims.exp).map_err(|_| ApiError::Internal)?),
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

    /// The credential a conversion record write re-checks inside its transaction.
    ///
    /// Authentication installs one (user session, site session, bot, plugin, or delegated
    /// grant). A handler reached without that middleware still has the user session on
    /// `claims`. A bot fingerprint cannot be rebuilt from claims, so a bot with nothing
    /// presented is refused.
    pub(crate) fn presented_for_write(claims: &JwtClaims, bot: bool) -> Result<Self, ApiError> {
        if let Ok(credential) = Self::current() {
            return Ok(credential);
        }
        if bot {
            return Err(ApiError::forbidden("missing record write credential"));
        }
        Self::session(claims)
    }

    pub(crate) async fn scope<F: Future>(self, future: F) -> F::Output {
        if let Self::Plugin {
            actor,
            installation,
            generation,
            cover,
            ..
        } = &self
        {
            let marker = crate::extensions::PluginCall {
                installation_id: *installation,
                generation: *generation,
                actor_kind: "user",
                actor_id: *actor,
            };
            return crate::extensions::scope_plugin_write(cover.clone(), marker, PRESENTED.scope(self, future)).await;
        }
        PRESENTED.scope(self, future).await
    }
}
