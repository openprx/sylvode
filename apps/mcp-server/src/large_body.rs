//! Who may send a request body above 2 MiB to the HTTP transports.
//!
//! A large body holds one of a few process-wide permits for up to two minutes, so the permit must
//! not be free for anyone who can type `Bearer x`. A large-body request is admitted only when
//!
//! * its client address holds no other large-body request (one per address; a client whose address
//!   cannot be told, behind a trusted proxy that sent no `X-Real-IP`, shares one slot), and
//! * the API confirms that the caller may submit a package, within [`VERIFY_TIMEOUT`].
//!
//! The check runs before a byte of the body is read. A credential the API refuses counts against the
//! client address in the same [`RefusalLimiter`] the listen hubs use, so made-up tokens cannot make
//! the API do unbounded work either.

use crate::client::SylvodeClient;
use crate::listen::{Client, RefusalLimiter};
use crate::oauth::Caller;
use parking_lot::Mutex;
use reqwest::StatusCode;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Longest the API is given to say whether a token is valid.
pub const VERIFY_TIMEOUT: Duration = Duration::from_secs(10);
/// `Retry-After` of a refusal for a busy address.
pub const RETRY_AFTER_SECS: u64 = 30;

/// Why a large body was not admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The address already has a large body in flight, or has had too many credentials refused.
    Busy,
    /// The API does not vouch for the credential.
    Unauthorized,
    /// An authenticated caller cannot submit packages.
    Forbidden,
    /// The API could not be asked in time.
    Unavailable,
}

/// The per-address bookkeeping of large-body requests.
#[derive(Default)]
pub struct LargeBodies {
    holders: Mutex<HashSet<Client>>,
    limiter: RefusalLimiter,
}

/// A client address's place among the large-body requests; released when dropped.
pub struct AddressSlot {
    owner: Arc<LargeBodies>,
    client: Client,
}

impl Drop for AddressSlot {
    fn drop(&mut self) {
        self.owner.holders.lock().remove(&self.client);
    }
}

impl LargeBodies {
    /// Takes the one place `client` may hold, or `None` when it holds it already.
    pub fn reserve(self: &Arc<Self>, client: Client) -> Option<AddressSlot> {
        let client = client.grouped();
        self.holders.lock().insert(client).then(|| AddressSlot {
            owner: Arc::clone(self),
            client,
        })
    }

    /// Whether `caller` may be admitted: only the package submission capability qualifies.
    /// The caller holds the client's [`AddressSlot`], so one client has one check at a time.
    pub async fn verify(&self, client: Client, caller: &Caller, api: &SylvodeClient) -> Result<(), Refusal> {
        let Some(token) = caller.clone().into_legacy() else {
            return Err(Refusal::Forbidden);
        };
        if api.is_flow_only() {
            return Err(Refusal::Forbidden);
        }
        let attempt = self.limiter.admit(client).ok_or(Refusal::Busy)?;
        match tokio::time::timeout(VERIFY_TIMEOUT, api.package_upload_status(&token)).await {
            Ok(Ok(StatusCode::NO_CONTENT)) => {
                attempt.give_back();
                Ok(())
            }
            Ok(Ok(StatusCode::FORBIDDEN)) => Err(Refusal::Forbidden),
            Ok(Ok(StatusCode::UNAUTHORIZED)) => Err(Refusal::Unauthorized),
            _ => {
                attempt.give_back();
                Err(Refusal::Unavailable)
            }
        }
    }
}
