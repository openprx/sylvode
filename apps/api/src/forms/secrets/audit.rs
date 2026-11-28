//! The append-only trail of secret handling (`form_secret_audit`).
//!
//! A row cannot carry a value by construction: the event is an enum, `detail` takes only
//! [`DetailValue`] (fixed reason codes, ids, counts and flags), and the one free text, the user
//! agent, loses control characters and is cut to 256 characters. Triggers refuse UPDATE, DELETE
//! and TRUNCATE on the table.

use std::net::IpAddr;

use sea_orm::{ConnectionTrait, DbBackend, DbErr, Statement};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::store::ActorKind;
pub use crate::oauth::audit::{DetailValue, sanitize_user_agent};

/// The events of the trail (`form_secret_audit_event_check`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditEvent {
    Set,
    Replaced,
    Cleared,
    Revealed,
    RevealDenied,
    RevealRateLimited,
    RevealUnavailable,
    FieldRemoved,
}

impl AuditEvent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Replaced => "replaced",
            Self::Cleared => "cleared",
            Self::Revealed => "revealed",
            Self::RevealDenied => "reveal_denied",
            Self::RevealRateLimited => "reveal_rate_limited",
            Self::RevealUnavailable => "reveal_unavailable",
            Self::FieldRemoved => "field_removed",
        }
    }
}

/// Who acted (`form_secret_audit.actor_kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditActor {
    Principal { kind: ActorKind, id: Uuid },
    System,
}

impl AuditActor {
    const fn kind_str(self) -> &'static str {
        match self {
            Self::Principal { kind, .. } => kind.as_str(),
            Self::System => "system",
        }
    }

    const fn id(self) -> Option<Uuid> {
        match self {
            Self::Principal { id, .. } => Some(id),
            Self::System => None,
        }
    }
}

/// One audit row, built with the `with_*` methods and written with [`write`].
#[derive(Clone, Debug)]
pub struct AuditRecord {
    pub event: AuditEvent,
    pub actor: AuditActor,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub record_id: Option<Uuid>,
    pub field_id: String,
    pub field_key: String,
    pub client_ip: Option<IpAddr>,
    pub user_agent: Option<String>,
    pub request_id: Option<Uuid>,
    detail: Map<String, Value>,
}

impl AuditRecord {
    pub fn new(
        event: AuditEvent,
        actor: AuditActor,
        scope: (Uuid, Uuid, Uuid),
        field_id: &str,
        field_key: &str,
    ) -> Self {
        let (workspace_id, project_id, form_id) = scope;
        Self {
            event,
            actor,
            workspace_id,
            project_id,
            form_id,
            record_id: None,
            field_id: field_id.to_owned(),
            field_key: field_key.to_owned(),
            client_ip: None,
            user_agent: None,
            request_id: None,
            detail: Map::new(),
        }
    }

    #[must_use]
    pub const fn with_record(mut self, record_id: Uuid) -> Self {
        self.record_id = Some(record_id);
        self
    }

    #[must_use]
    pub const fn with_client_ip(mut self, ip: IpAddr) -> Self {
        self.client_ip = Some(ip);
        self
    }

    /// Stores the user agent without control characters, cut to 256 characters.
    #[must_use]
    pub fn with_user_agent(mut self, user_agent: &str) -> Self {
        self.user_agent = Some(sanitize_user_agent(user_agent)).filter(|text| !text.is_empty());
        self
    }

    #[must_use]
    pub const fn with_request_id(mut self, request_id: Uuid) -> Self {
        self.request_id = Some(request_id);
        self
    }

    /// Stamps the address, user agent and request id of the request being served.
    #[must_use]
    pub fn with_origin(self, origin: &super::transport::Origin) -> Self {
        let record = self.with_client_ip(origin.client_ip).with_request_id(origin.request_id);
        match &origin.user_agent {
            Some(agent) => record.with_user_agent(agent),
            None => record,
        }
    }

    #[must_use]
    pub fn with_detail(mut self, key: &'static str, value: DetailValue) -> Self {
        self.detail.insert(key.to_owned(), detail_json(value));
        self
    }
}

fn detail_json(value: DetailValue) -> Value {
    match value {
        DetailValue::Code(text) => Value::String(text.to_owned()),
        DetailValue::Id(id) => Value::String(id.to_string()),
        DetailValue::Count(count) => Value::from(count),
        DetailValue::Flag(flag) => Value::Bool(flag),
    }
}

const INSERT_SQL: &str = "INSERT INTO form_secret_audit \
     (id, workspace_id, project_id, form_id, record_id, field_id, field_key, event, actor_kind, actor_id, \
      client_ip, user_agent, request_id, detail) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, CAST(CAST($11 AS text) AS inet), $12, $13, $14)";

/// Appends the record. A failure is a failure of the step the row describes: the caller writes it
/// in the transaction of the change or the read it audits.
pub async fn write<C: ConnectionTrait>(conn: &C, record: &AuditRecord) -> Result<(), DbErr> {
    conn.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        INSERT_SQL,
        vec![
            Uuid::new_v4().into(),
            record.workspace_id.into(),
            record.project_id.into(),
            record.form_id.into(),
            record.record_id.into(),
            record.field_id.clone().into(),
            record.field_key.clone().into(),
            record.event.as_str().into(),
            record.actor.kind_str().into(),
            record.actor.id().into(),
            record.client_ip.map(|ip| ip.to_string()).into(),
            record.user_agent.clone().into(),
            record.request_id.into(),
            Value::Object(record.detail.clone()).into(),
        ],
    ))
    .await?;
    Ok(())
}
