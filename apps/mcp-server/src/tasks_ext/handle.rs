//! The task handle: the `taskId` of the tasks extension.
//!
//! A sealed value (`svt1.<kid>.…`, see `sealed`) that names a draft, the principal it was issued to
//! and the tool that created it. It is unguessable and key-bound, and it is only ever opened for the
//! principal it was issued to; every failure looks the same to the client.

use crate::sealed::{KeyRing, Purpose, now_ms};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The longest `taskId` accepted.
pub const MAX_TASK_ID_LEN: usize = 512;

#[derive(Serialize, Deserialize)]
struct Payload {
    v: u8,
    /// The source of the task; only `draft` exists.
    s: String,
    id: String,
    p: String,
    t: String,
    c: u64,
    e: u64,
    /// Whether the draft is a write held for approval (`bot_write`) rather than a proposal.
    h: bool,
}

/// What an opened handle says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub draft_id: Uuid,
    pub tool: String,
    pub created_ms: u64,
    pub expires_ms: u64,
    pub held: bool,
}

/// Seals a handle for `draft_id`, issued to `principal`.
pub fn seal(ring: &KeyRing, principal: &str, opened: &Opened) -> Option<String> {
    let payload = Payload {
        v: 1,
        s: "draft".to_string(),
        id: opened.draft_id.to_string(),
        p: principal.to_string(),
        t: opened.tool.clone(),
        c: opened.created_ms,
        e: opened.expires_ms,
        h: opened.held,
    };
    ring.seal(Purpose::TaskHandle, &serde_json::to_vec(&payload).ok()?).ok()
}

/// Opens `handle` for `principal`. `None` for every failure: too long, not a handle, altered, of
/// another purpose, issued to someone else, or expired.
pub fn open(ring: &KeyRing, principal: &str, handle: &str) -> Option<Opened> {
    if handle.len() > MAX_TASK_ID_LEN {
        return None;
    }
    let bytes = ring.open(Purpose::TaskHandle, handle).ok()?;
    let payload: Payload = serde_json::from_slice(&bytes).ok()?;
    if payload.v != 1 || payload.s != "draft" || payload.p != principal || payload.e <= now_ms() {
        return None;
    }
    Some(Opened {
        draft_id: Uuid::parse_str(&payload.id).ok()?,
        tool: payload.t,
        created_ms: payload.c,
        expires_ms: payload.e,
        held: payload.h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(expires_in: u64) -> Opened {
        Opened {
            draft_id: Uuid::from_u128(5),
            tool: "layouts.create_draft".to_string(),
            created_ms: now_ms(),
            expires_ms: now_ms() + expires_in,
            held: false,
        }
    }

    #[test]
    fn a_handle_opens_for_its_principal_only() {
        let ring = KeyRing::ephemeral().expect("ring");
        let handle = seal(&ring, "b:1", &opened(60_000)).expect("handle");
        assert!(handle.starts_with("svt1.") && handle.len() < 400, "{}", handle.len());
        assert_eq!(
            open(&ring, "b:1", &handle).map(|o| o.draft_id),
            Some(Uuid::from_u128(5))
        );
        assert!(open(&ring, "b:2", &handle).is_none());
    }

    #[test]
    fn expired_foreign_and_oversized_handles_do_not_open() {
        let ring = KeyRing::ephemeral().expect("ring");
        let expired = seal(
            &ring,
            "b:1",
            &Opened {
                expires_ms: 1,
                ..opened(0)
            },
        )
        .expect("handle");
        assert!(open(&ring, "b:1", &expired).is_none());
        let other = KeyRing::ephemeral().expect("ring");
        let foreign = seal(&other, "b:1", &opened(60_000)).expect("handle");
        assert!(open(&ring, "b:1", &foreign).is_none());
        assert!(open(&ring, "b:1", &"x".repeat(MAX_TASK_ID_LEN + 1)).is_none());
        assert!(open(&ring, "b:1", "").is_none());
    }

    #[test]
    fn a_request_state_is_not_a_handle() {
        let ring = KeyRing::ephemeral().expect("ring");
        let state = ring.seal(Purpose::RequestState, b"{}").expect("sealed");
        assert!(open(&ring, "b:1", &state).is_none());
    }
}
