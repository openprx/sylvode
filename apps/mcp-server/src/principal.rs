//! Who a sealed value belongs to. A `requestState` or task handle is bound to the principal that
//! received it, so it is useless to anyone else.
//!
//! * bot (HTTP or stdio): `b:<bot_id>`, stable across token rotation;
//! * delegated (OAuth) caller: `d:<grant_id>:<subject>`;
//! * user token: `u:<user_id>`.

use crate::client::SylvodeClient;
use crate::oauth::DelegatedGrant;

/// Resolves the principal of one server. A delegated caller needs no API call; a bot is asked of the
/// API once (the client caches it); a user token costs one `auth/me` read.
pub async fn resolve(client: &SylvodeClient, grant: Option<&DelegatedGrant>) -> Result<String, String> {
    if let Some(grant) = grant {
        return Ok(format!("d:{}:{}", grant.grant_id, grant.subject));
    }
    if let Some(bot) = client.bot_identity().await? {
        return Ok(format!("b:{bot}"));
    }
    let user = client.caller_user_id().await?;
    Ok(format!("u:{user}"))
}
