use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use platform::timestamp::Timestamp;
use sea_orm::{DatabaseConnection, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{COMMENTS_PER_PAGE, CommentResponse, MAX_COMMENTS_PER_PAGE};
use crate::error::ApiError;
use crate::response::{PageQuery, PaginatedData, Paging};

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Order {
    Asc,
    #[default]
    Desc,
}

impl Order {
    pub(super) const fn sql_direction(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }

    pub(super) const fn sql_comparison(self) -> &'static str {
        match self {
            Self::Asc => ">",
            Self::Desc => "<",
        }
    }
}

// Field order is also the database's lexicographic order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, FromQueryResult, Serialize, Deserialize)]
pub(super) struct CommentPosition {
    pub created_at: Timestamp,
    pub id: Uuid,
}

#[derive(Serialize, Deserialize)]
pub(super) struct CommentCursor {
    #[serde(flatten)]
    position: CommentPosition,
    order: Order,
}

impl CommentCursor {
    pub(super) fn encode(created_at: Timestamp, id: Uuid, order: Order) -> Result<String, ApiError> {
        let cursor = Self {
            position: CommentPosition { created_at, id },
            order,
        };
        Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor).map_err(|_| ApiError::internal())?))
    }

    fn decode(raw: &str) -> Result<Self, ApiError> {
        let invalid = || ApiError::BadRequest("invalid comment cursor".to_owned());
        let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| invalid())?;
        serde_json::from_slice(&bytes).map_err(|_| invalid())
    }
}

pub(super) fn issue_not_found() -> ApiError {
    ApiError::NotFound("issue not found".to_owned())
}

#[derive(Deserialize)]
pub struct CommentListQuery {
    page: Option<i64>,
    per_page: Option<i64>,
    order: Option<Order>,
    created_after: Option<String>,
    after: Option<Uuid>,
    cursor: Option<String>,
}

pub(super) struct Window {
    pub paging: Paging,
    pub page_mode: bool,
    pub order: Order,
    pub position: Option<CommentPosition>,
    pub created_after: Option<Timestamp>,
    pub time_comparison: &'static str,
}

impl CommentListQuery {
    pub(super) async fn resolve(self, db: &DatabaseConnection, issue_id: Uuid) -> Result<Window, ApiError> {
        let anchored = self.after.is_some() || self.cursor.is_some() || self.created_after.is_some();
        if self.page.is_some() && anchored {
            return Err(ApiError::BadRequest(
                "page cannot be combined with cursor, after or created_after".into(),
            ));
        }
        let cursor = self.cursor.as_deref().map(CommentCursor::decode).transpose()?;
        let cursor_order = cursor.as_ref().map(|c| c.order);
        if self.order.zip(cursor_order).is_some_and(|(a, b)| a != b) {
            return Err(ApiError::BadRequest("order does not match the comment cursor".into()));
        }
        let order = self.order.or(cursor_order).unwrap_or_default();
        let mut position = cursor.map(|c| c.position);
        if let Some(id) = self.after {
            let anchor = CommentPosition::find_by_statement(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT created_at, id FROM comments WHERE work_item_id = $1 AND id = $2",
                [issue_id.into(), id.into()],
            ))
            .one(db)
            .await?
            .ok_or_else(issue_not_found)?;
            position = Some(match (order, position) {
                (Order::Asc, Some(p)) => p.max(anchor),
                (Order::Desc, Some(p)) => p.min(anchor),
                (_, None) => anchor,
            });
        }
        let created_after = self
            .created_after
            .as_deref()
            .map(Timestamp::parse_rfc3339)
            .transpose()
            .map_err(|_| ApiError::BadRequest("created_after must be an RFC 3339 timestamp".into()))?;
        // PostgreSQL stores microseconds. An instant between two ticks also includes its lower
        // tick on a descending read, while an exact tick is exclusive in both directions.
        let nanos = created_after.map_or(0, |t| {
            (t - Timestamp::UNIX_EPOCH).subsec_nanoseconds().rem_euclid(1_000)
        });
        Ok(Window {
            paging: PageQuery {
                page: self.page,
                per_page: self.per_page,
            }
            .resolve(COMMENTS_PER_PAGE, MAX_COMMENTS_PER_PAGE),
            page_mode: self.page.is_some() || (!anchored && self.order.is_none()),
            order,
            position,
            created_after: created_after.map(|t| t - time::Duration::nanoseconds(i64::from(nanos))),
            time_comparison: if order == Order::Desc && nanos != 0 {
                "<="
            } else {
                order.sql_comparison()
            },
        })
    }
}

#[derive(Serialize)]
pub(super) struct CommentPage {
    items: Vec<CommentResponse>,
    total: i64,
    per_page: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_pages: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

impl CommentPage {
    pub(super) fn new(page: PaginatedData<CommentResponse>, page_mode: bool, next_cursor: Option<String>) -> Self {
        Self {
            items: page.items,
            total: page.total,
            per_page: page.per_page,
            page: page_mode.then_some(page.page),
            total_pages: page_mode.then_some(page.total_pages),
            next_cursor,
        }
    }
}
