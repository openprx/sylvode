//! Sprint membership mutations. The caller holds the sprint and item locks until commit.
use platform::{app::AppState, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::json;
use uuid::Uuid;

use crate::{
    error::ApiError,
    services::issues::write_activity,
    webhook_trigger::{TriggerContext, WebhookEvent, trigger_webhooks},
};

pub(crate) fn sql(query: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, values)
}

#[derive(Clone, Copy)]
pub(crate) struct MoveScope {
    pub workspace: Uuid,
    pub project: Uuid,
    pub actor: Uuid,
}

pub(crate) struct Change {
    item: Uuid,
    ids: Vec<Uuid>,
}

pub(crate) async fn add(
    tx: &DatabaseTransaction,
    sprint: Uuid,
    item: Uuid,
    actor: Uuid,
    via: &str,
    from: Option<Uuid>,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let result = tx
        .execute(sql(
            "INSERT INTO sprint_items(sprint_id,work_item_id,added_at,added_by,added_via,carried_from_sprint_id)
        VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (sprint_id,work_item_id) WHERE removed_at IS NULL DO NOTHING",
            vec![
                sprint.into(),
                item.into(),
                now.into(),
                actor.into(),
                via.into(),
                from.into(),
            ],
        ))
        .await?;
    if result.rows_affected() == 0 {
        return Ok(false);
    }
    write_activity(
        tx,
        item,
        actor,
        "sprint_added",
        &json!({"sprint_id":sprint, "added_via":via, "carried_from":from}),
        now,
    )
    .await?;
    Ok(true)
}

pub(crate) struct Removal<'a> {
    pub outcome: &'a str,
    pub target: Option<Uuid>,
    pub finished_at_close: Option<bool>,
}

pub(crate) async fn close(
    tx: &DatabaseTransaction,
    sprint: Uuid,
    item: Uuid,
    actor: Uuid,
    removal: Removal<'_>,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let Removal {
        outcome,
        target,
        finished_at_close,
    } = removal;
    let result = tx
        .execute(sql(
            "UPDATE sprint_items SET removed_at=$3,removed_by=$4,outcome=$5,carried_to_sprint_id=$6,finished_at_close=$7
        WHERE sprint_id=$1 AND work_item_id=$2 AND removed_at IS NULL",
            vec![
                sprint.into(),
                item.into(),
                now.into(),
                actor.into(),
                outcome.into(),
                target.into(),
                finished_at_close.into(),
            ],
        ))
        .await?;
    if result.rows_affected() == 0 {
        return Ok(false);
    }
    let action = if target.is_some() {
        "sprint_carried"
    } else {
        "sprint_removed"
    };
    write_activity(
        tx,
        item,
        actor,
        action,
        &json!({"sprint_id":sprint,"outcome":outcome,"carried_to":target}),
        now,
    )
    .await?;
    if let Some(to) = target {
        add(tx, to, item, actor, "carried", Some(sprint), now).await?;
    }
    Ok(true)
}

pub(crate) async fn changed(tx: &DatabaseTransaction, item: Uuid, now: Timestamp) -> Result<Change, ApiError> {
    tx.execute(sql(
        "UPDATE work_items SET updated_at=$2 WHERE id=$1",
        vec![item.into(), now.into()],
    ))
    .await?;
    let ids = tx
        .query_all(sql(
            "SELECT sprint_id FROM sprint_items WHERE work_item_id=$1 AND removed_at IS NULL ORDER BY sprint_id",
            vec![item.into()],
        ))
        .await?
        .iter()
        .map(|r| r.try_get("", "sprint_id"))
        .collect::<Result<_, _>>()?;
    Ok(Change { item, ids })
}

pub(crate) fn emit(state: &AppState, scope: MoveScope, changes: Vec<Change>) {
    for change in changes {
        trigger_webhooks(
            state.clone(),
            TriggerContext {
                event: WebhookEvent::IssueUpdated,
                workspace_id: scope.workspace,
                project_id: scope.project,
                actor_id: scope.actor,
                issue_id: Some(change.item),
                comment_id: None,
                label_id: None,
                sprint_id: None,
                changes: Some(json!({"sprint_ids": change.ids})),
                mentions: Vec::new(),
                extra_data: None,
            },
        );
    }
}
