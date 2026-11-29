//! Credential evidence carried from authentication to the record transaction and queued imports.
use std::future::Future;

use platform::auth::JwtClaims;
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

    pub(crate) async fn scope<F: Future>(self, future: F) -> F::Output {
        PRESENTED.scope(self, future).await
    }
}
