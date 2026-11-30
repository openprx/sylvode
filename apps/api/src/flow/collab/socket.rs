//! Socket writes and the terminal authorization decision share a short critical section.
//! Transport readiness and flushing can wait without holding the subscription lock.
use std::{future::poll_fn, sync::Arc};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::SinkExt;
use parking_lot::Mutex;
use sea_orm::DatabaseConnection;
use tokio::sync::oneshot;
use uuid::Uuid;

use super::ticket::check_console_sign_in;
use crate::error::ApiErrorKind;

pub(super) type AuthorizationClose = Arc<Mutex<Option<CloseFrame>>>;

pub(in crate::flow) struct SessionSocket {
    raw: WebSocket,
    document_id: Uuid,
    pub(super) authorization_close: AuthorizationClose,
}

impl SessionSocket {
    pub(in crate::flow) fn new(raw: WebSocket, document_id: Uuid) -> Self {
        Self {
            raw,
            document_id,
            authorization_close: AuthorizationClose::default(),
        }
    }

    pub(in crate::flow) async fn recv(&mut self) -> Option<Result<Message, axum::Error>> {
        self.raw.recv().await
    }

    pub(in crate::flow) async fn send(&mut self, message: Message) -> Result<(), axum::Error> {
        poll_fn(|cx| self.raw.poll_ready_unpin(cx)).await?;
        {
            let terminal = self.authorization_close.lock();
            match (&*terminal, message) {
                (Some(close), Message::Close(_)) => self.raw.start_send_unpin(Message::Close(Some(close.clone())))?,
                (Some(_), _) => return Ok(()),
                (None, message) => self.raw.start_send_unpin(message)?,
            }
        }
        self.raw.flush().await
    }

    /// Covers the upgrade and the admission of each Open, independently of the poll schedule.
    pub(in crate::flow) async fn sign_in_is_live(&mut self, db: &DatabaseConnection, session: Uuid) -> bool {
        if let Err(error) = check_console_sign_in(db, session).await {
            self.close_for_sign_in(error).await;
            return false;
        }
        true
    }

    pub(in crate::flow) async fn close_for_sign_in(&mut self, error: crate::error::ApiError) {
        if error.kind() == ApiErrorKind::Unauthenticated {
            let _ = self
                .send(Message::Close(Some(CloseFrame {
                    code: 4403,
                    reason: "authorization revoked".into(),
                })))
                .await;
        } else {
            tracing::warn!(%error, "collab handshake sign-in lookup failed");
            super::session::reject_drain_and_close(
                self,
                self.document_id,
                super::frame::DrainSignal::new(super::limits::CONNECTION_LIMIT_RETRY_AFTER_MS),
            )
            .await;
        }
    }
}

/// The actor is polled concurrently with this future from upgrade through bootstrap. Once
/// the steady-state poll takes ownership, cancel even an in-flight pre-Open database check.
pub(in crate::flow) async fn until_handshake_revoked(
    db: &DatabaseConnection,
    session: Uuid,
    ready: oneshot::Receiver<()>,
    interval: std::time::Duration,
) -> crate::error::ApiError {
    tokio::select! {
        biased;
        _ = ready => std::future::pending().await,
        error = async {
            loop {
                tokio::time::sleep(interval).await;
                if let Err(error) = check_console_sign_in(db, session).await {
                    return error;
                }
            }
        } => error,
    }
}
