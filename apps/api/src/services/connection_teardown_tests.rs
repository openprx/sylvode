//! Deleting a workspace, a project or a bot's user while a project bot connection exists: every
//! foreign key accepts the order, and nothing connection-related is left behind.
#![cfg(test)]
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use sea_orm::{ConnectionTrait, TransactionTrait};
use uuid::Uuid;

use super::bot_connection_tests::{W, connect, existing_bot, expect_connect, new_bot, second_project, world};
use crate::routes::context::tenant_fixture::{count, state_for};
use crate::scratch_or_skip;

async fn rows(db: &sea_orm::DatabaseConnection, table: &str, column: &str, id: Uuid) -> i64 {
    count(
        db,
        &format!("SELECT COUNT(*)::bigint AS count FROM {table} WHERE {column}::text = $1::text"),
        vec![id.into()],
    )
    .await
}

async fn connected(db: &sea_orm::DatabaseConnection, tag: &str) -> (W, Uuid, Uuid, Uuid) {
    let w = world(db, tag).await;
    let p1 = w.tenant.project_id;
    let p2 = second_project(db, &w, &format!("T{tag}")).await;
    let first = expect_connect(&w, p1, new_bot("Teardown bot")).await;
    let bot = first.connection.bot.id;
    expect_connect(&w, p2, existing_bot(bot)).await;
    (w, bot, p1, p2)
}

#[tokio::test]
async fn deleting_a_workspace_with_connections_leaves_no_connection_rows() {
    let scratch = scratch_or_skip!("teardown_ws");
    let db = &scratch.db;
    let (w, bot, _p1, _p2) = connected(db, "w1").await;
    let ws = w.tenant.workspace_id;
    let locks = crate::locks::begin(db, ws, crate::locks::WsMode::Delete)
        .await
        .expect("begin")
        .workspace_projects()
        .await
        .expect("project locks");
    crate::services::teardown::delete_workspace_content(&locks)
        .await
        .expect("the workspace deletes");
    locks.commit().await.expect("commit");
    for table in ["bot_runners", "webhooks", "workspace_bots", "workspace_members"] {
        assert_eq!(rows(db, table, "workspace_id", ws).await, 0, "{table}");
    }
    assert_eq!(rows(db, "project_bot_connections", "bot_id", bot).await, 0);
    assert_eq!(rows(db, "ai_participants", "id", bot).await, 0);
    scratch.drop_self().await;
}

#[tokio::test]
async fn deleting_projects_one_by_one_releases_the_bot_with_the_last() {
    let scratch = scratch_or_skip!("teardown_project");
    let db = &scratch.db;
    let (w, bot, p1, p2) = connected(db, "p1").await;
    for (project, last) in [(p1, false), (p2, true)] {
        let locks = crate::services::bot_connections::lock_project_teardown(
            crate::locks::begin(db, w.tenant.workspace_id, crate::locks::WsMode::Fence)
                .await
                .expect("workspace fence"),
            project,
        )
        .await
        .expect("begin");
        crate::services::teardown::delete_project_content(&locks, project)
            .await
            .expect("project content goes");
        locks
            .tx()
            .execute(sea_orm::Statement::from_sql_and_values(
                sea_orm::DbBackend::Postgres,
                "DELETE FROM projects WHERE id = $1",
                vec![project.into()],
            ))
            .await
            .expect("the project row deletes");
        locks.commit().await.expect("commit");
        assert_eq!(rows(db, "project_bot_connections", "project_id", project).await, 0);
        assert_eq!(
            rows(db, "bot_runners", "bot_id", bot).await,
            i64::from(!last),
            "runner row, last={last}"
        );
        assert_eq!(
            rows(db, "webhooks", "bot_user_id", bot).await,
            i64::from(!last),
            "managed webhook, last={last}"
        );
    }
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS count FROM workspace_bots WHERE id = $1 AND is_active",
            vec![bot.into()],
        )
        .await,
        0,
        "the token is revoked with the last project"
    );
    let _ = w;
    scratch.drop_self().await;
}

#[tokio::test]
async fn a_bot_user_with_connections_is_disabled_by_the_admin_route_and_never_hard_deleted() {
    let scratch = scratch_or_skip!("teardown_user");
    let db = &scratch.db;
    let (_w, bot, _p1, _p2) = connected(db, "u1").await;
    // The application disables an account; it never removes the row (`routes::admin::delete_user`).
    crate::routes::admin::delete_user(axum::extract::State(state_for(db.clone())), axum::extract::Path(bot))
        .await
        .expect("the admin route disables the bot user");
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS count FROM users WHERE id = $1 AND NOT is_active",
            vec![bot.into()],
        )
        .await,
        1
    );
    // A hard delete of the row is refused by the managed webhook's reference, so no credential is
    // ever orphaned by it; the connection rows stay whole.
    let hard = sea_orm::ConnectionTrait::execute(
        db,
        sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            "DELETE FROM users WHERE id = $1",
            vec![bot.into()],
        ),
    )
    .await;
    assert!(hard.is_err(), "the webhook keeps pointing at its bot");
    assert_eq!(rows(db, "bot_runners", "bot_id", bot).await, 1);
    assert_eq!(rows(db, "project_bot_connections", "bot_id", bot).await, 2);
    scratch.drop_self().await;
}

/// Connect and project deletion take the project row first, so connecting a bot to a project that is
/// being deleted waits instead of deadlocking.
#[tokio::test]
async fn releasing_a_project_locks_the_project_row_before_the_connection_rows() {
    let scratch = scratch_or_skip!("teardown_lock");
    let db = &scratch.db;
    let (w, _bot, p1, _p2) = connected(db, "l1").await;
    let locks = crate::services::bot_connections::lock_project_teardown(
        crate::locks::begin(db, w.tenant.workspace_id, crate::locks::WsMode::Fence)
            .await
            .expect("workspace fence"),
        p1,
    )
    .await
    .expect("begin");
    crate::services::bot_connections::release_for_project(&locks, p1)
        .await
        .expect("release");
    // Another writer cannot take the project row while the release is open.
    let other = db.begin().await.expect("begin");
    let attempt = other
        .execute(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            "SELECT id FROM projects WHERE id = $1 FOR NO KEY UPDATE NOWAIT",
            vec![p1.into()],
        ))
        .await;
    assert!(attempt.is_err(), "the project row is locked by the release");
    drop(other);
    locks.commit().await.expect("commit");
    scratch.drop_self().await;
}

#[tokio::test]
async fn connecting_while_the_project_is_deleted_does_not_deadlock() {
    let scratch = scratch_or_skip!("teardown_race");
    let db = &scratch.db;
    for round in 0..5 {
        let w = world(db, &format!("rc{round}")).await;
        let p1 = w.tenant.project_id;
        let p2 = second_project(db, &w, &format!("RC{round}")).await;
        let first = expect_connect(&w, p1, new_bot("Race bot")).await;
        let bot = first.connection.bot.id;
        let connect_task = connect(&w, p2, existing_bot(bot));
        let delete_task = async {
            let locks = crate::services::bot_connections::lock_project_teardown(
                crate::locks::begin(db, w.tenant.workspace_id, crate::locks::WsMode::Fence)
                    .await
                    .expect("workspace fence"),
                p2,
            )
            .await
            .expect("begin");
            let released = crate::services::teardown::delete_project_content(&locks, p2).await;
            let deleted = match released {
                Ok(_) => locks
                    .tx()
                    .execute(sea_orm::Statement::from_sql_and_values(
                        sea_orm::DbBackend::Postgres,
                        "DELETE FROM projects WHERE id = $1",
                        vec![p2.into()],
                    ))
                    .await
                    .map(|_| ()),
                Err(err) => return Err(format!("{err:?}")),
            };
            deleted.map_err(|err| err.to_string())?;
            locks.commit().await.map_err(|err| err.to_string())
        };
        let (connected, deleted) = tokio::join!(connect_task, delete_task);
        // Either order is fine; a database deadlock is not.
        if let Err(err) = &connected {
            let text = format!("{err:?}");
            assert!(!text.to_lowercase().contains("deadlock"), "connect: {text}");
        }
        if let Err(text) = &deleted {
            assert!(!text.to_lowercase().contains("deadlock"), "delete: {text}");
        }
    }
    scratch.drop_self().await;
}

/// Exercise both schedules with two transactions. The holder observes the database's
/// wait edge before committing, so a scheduler that runs the futures serially cannot pass.
#[tokio::test]
async fn workspace_fence_and_guard_writer_serialize_in_both_orders() {
    use crate::locks::{WsMode, advance_epoch, begin};
    use crate::routes::context::tenant_fixture::{seed_tenant, seed_work_item};
    use sea_orm::{DbBackend, Statement};

    let scratch = scratch_or_skip!("workspace_lock_order");
    let db = &scratch.db;
    let tenant = seed_tenant(db, "fg").await;
    let item = seed_work_item(db, &tenant, "Guarded edit").await;
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        for (first, second) in [(WsMode::Guard, WsMode::Fence), (WsMode::Fence, WsMode::Guard)] {
            let holder = begin(db, tenant.workspace_id, first).await?;
            let finish = |locks: crate::locks::Locks<crate::locks::W>, mode| async move {
                if mode == WsMode::Guard {
                    let actor = locks.actor(tenant.member_id, 0).await?;
                    let data = actor.item(tenant.project_id, item).await?;
                    data.tx()
                        .execute(Statement::from_sql_and_values(
                            DbBackend::Postgres,
                            "UPDATE work_items SET updated_at=clock_timestamp() WHERE id=$1",
                            [item.into()],
                        ))
                        .await?;
                    data.commit().await
                } else {
                    advance_epoch(&locks.fence()?).await?;
                    locks
                        .tx()
                        .execute(Statement::from_sql_and_values(
                            DbBackend::Postgres,
                            "UPDATE workspace_members SET role='admin' WHERE workspace_id=$1 AND user_id=$2",
                            [tenant.workspace_id.into(), tenant.member_id.into()],
                        ))
                        .await?;
                    locks.commit().await
                }
            };
            let release = async {
                wait_for_blocked_transaction(holder.tx()).await?;
                finish(holder, first).await
            };
            let wait = async { finish(begin(db, tenant.workspace_id, second).await?, second).await };
            tokio::try_join!(release, wait)?;
        }
        Ok::<(), crate::error::ApiError>(())
    })
    .await;
    scratch.drop_self().await;
    result
        .expect("both orders must complete within five seconds")
        .expect("both transactions must commit without a deadlock");
}

async fn wait_for_blocked_transaction(tx: &sea_orm::DatabaseTransaction) -> Result<(), crate::error::ApiError> {
    let wait_edge = sea_orm::Statement::from_string(
        sea_orm::DbBackend::Postgres,
        "SELECT 1 FROM pg_locks WHERE NOT granted AND pg_backend_pid()=ANY(pg_blocking_pids(pid)) LIMIT 1",
    );
    while tx.query_one(wait_edge.clone()).await?.is_none() {
        tokio::task::yield_now().await;
    }
    Ok(())
}
