//! The activity log, comments and agent tasks of a work item: every change writes its entry, and
//! the lists come newest first in pages. Real router, scratch `PostgreSQL` database (skipped without
//! `SYLVODE_TEST_DATABASE_URL`).
#![allow(clippy::indexing_slicing, clippy::too_many_lines)]

use crate::item_api_tests::{Api, exec};
use axum::http::Method;
use serde_json::{Value, json};

const ATTACHED: &str = "SELECT COUNT(*)::bigint AS n FROM work_item_labels WHERE work_item_id = $1";

fn actions(list: &Value) -> Vec<String> {
    list["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|entry| entry["action"].as_str().expect("action").to_string())
        .collect()
}

#[tokio::test]
async fn every_change_of_a_work_item_writes_its_activity() {
    let Some(api) = Api::new("detail_every_activity").await else {
        return;
    };
    let issue = api.create_item("First title", json!({})).await;
    let label = api.create_label("urgent").await;
    let sprint = api.create_sprint("S1").await;

    let edit = api
        .put(
            &format!("/api/v1/issues/{issue}"),
            api.alice,
            json!({
                "title": "Second title",
                "description": "new text",
                "priority": "high",
                "state": "in_progress",
                "assignee_id": api.bob,
                "due_at": "2030-01-01T00:00:00Z",
            }),
        )
        .await;
    assert_eq!(edit.code(), Some(0), "{}", edit.body);

    assert_eq!(
        api.post(
            &format!("/api/v1/work-items/{issue}/sprints"),
            api.alice,
            json!({"sprint_id":sprint})
        )
        .await
        .code(),
        Some(0)
    );
    let label_uri = format!("/api/v1/issues/{issue}/labels/{label}");
    assert_eq!(api.post(&label_uri, api.alice, json!({})).await.code(), Some(0));
    // Attaching again changes nothing and writes nothing.
    assert_eq!(api.post(&label_uri, api.alice, json!({})).await.code(), Some(0));
    assert_eq!(
        api.call(Method::DELETE, &label_uri, api.alice, None).await.code(),
        Some(0)
    );
    let batch = api
        .post(
            &format!("/api/v1/issues/{issue}/labels/batch"),
            api.alice,
            json!({ "label_ids": [label] }),
        )
        .await;
    assert_eq!(batch.code(), Some(0), "{}", batch.body);

    let comment = api
        .post(
            &format!("/api/v1/issues/{issue}/comments"),
            api.bob,
            json!({ "content": "hello" }),
        )
        .await;
    assert_eq!(comment.code(), Some(0), "{}", comment.body);
    let comment_id = comment.data()["id"].as_str().expect("comment id").to_string();
    let edited = api
        .put(
            &format!("/api/v1/comments/{comment_id}"),
            api.bob,
            json!({ "content": "hello again" }),
        )
        .await;
    assert_eq!(edited.code(), Some(0), "{}", edited.body);
    let deleted = api
        .call(Method::DELETE, &format!("/api/v1/comments/{comment_id}"), api.bob, None)
        .await;
    assert_eq!(deleted.code(), Some(0), "{}", deleted.body);

    let list = api
        .get(&format!("/api/v1/issues/{issue}/activities?per_page=100"), api.alice)
        .await;
    assert_eq!(list.code(), Some(0), "{}", list.body);
    let mut seen = actions(list.data());
    seen.sort();
    let mut expected = vec![
        "created",
        "title_changed",
        "description_changed",
        "priority_changed",
        "status_changed",
        "assigned",
        "sprint_added",
        "due_date_changed",
        "label_added",
        "label_removed",
        "label_added",
        "comment_added",
        "comment_edited",
        "comment_deleted",
    ];
    expected.sort_unstable();
    assert_eq!(seen, expected, "{}", list.data());

    let labels = api.activity_details(issue, "label_added").await;
    assert_eq!(labels.len(), 2);
    assert_eq!(labels[0]["label_name"], "urgent");
    assert_eq!(labels[0]["label_id"], label.to_string());
    let added = api.activity_details(issue, "comment_added").await;
    assert_eq!(added[0]["comment_id"], comment_id);
    let title = api.activity_details(issue, "title_changed").await;
    assert_eq!(title[0], json!({"from": "First title", "to": "Second title"}));
    api.finish().await;
}

#[tokio::test]
async fn comments_are_newest_first_and_paged() {
    let Some(api) = Api::new("detail_comment_paging").await else {
        return;
    };
    let issue = api.create_item("Talk", json!({})).await;
    for n in 1..=25 {
        let answer = api
            .post(
                &format!("/api/v1/issues/{issue}/comments"),
                api.alice,
                json!({ "content": format!("c{n}") }),
            )
            .await;
        assert_eq!(answer.code(), Some(0), "{}", answer.body);
    }
    let first = api.get(&format!("/api/v1/issues/{issue}/comments"), api.alice).await;
    let data = first.data();
    assert_eq!((data["total"].as_i64(), data["page"].as_i64()), (Some(25), Some(1)));
    assert_eq!(
        (data["per_page"].as_i64(), data["total_pages"].as_i64()),
        (Some(20), Some(2))
    );
    let items = data["items"].as_array().expect("items");
    assert_eq!(items.len(), 20);
    assert_eq!(items[0]["body"], "c25", "the newest comment is first");
    assert_eq!(items[19]["body"], "c6");
    let second = api
        .get(&format!("/api/v1/issues/{issue}/comments?page=2"), api.alice)
        .await;
    let items = second.data()["items"].as_array().expect("items");
    assert_eq!(items.len(), 5);
    assert_eq!(items[0]["body"], "c5");
    assert_eq!(items[4]["body"], "c1");
    api.finish().await;
}

#[tokio::test]
async fn comment_cursor_reads_ties_once_across_inserts() {
    use uuid::Uuid;

    let Some(api) = Api::new("detail_comment_cursor").await else {
        return;
    };
    let issue = api.create_item("Busy thread", json!({})).await;
    let base = format!("/api/v1/issues/{issue}/comments");
    // The first 45 comments share an instant, spanning both page boundaries. The later
    // inserts have smaller UUIDs so sorting only by id cannot pass this test.
    let seed = "INSERT INTO comments (id, work_item_id, body, created_at) \
                SELECT lpad(to_hex(n), 32, '0')::uuid, $1, n::text, $4::text::timestamptz \
                FROM generate_series($2::int, $3::int) AS n ORDER BY n DESC";
    let instant = "2026-01-01T00:00:00.123456Z";
    exec(
        &api.db,
        seed,
        vec![issue.into(), 101.into(), 145.into(), instant.into()],
    )
    .await;
    let mut uri = format!("{base}?order=asc&per_page=20");
    let mut comment_ids = Vec::new();
    for (i, size) in [20, 20, 8].into_iter().enumerate() {
        let answer = api.get(&uri, api.alice).await;
        assert_eq!(answer.code(), Some(0), "{}", answer.body);
        let data = answer.data();
        assert_eq!(data["total"], if i == 0 { 45 } else { 48 });
        assert_eq!(data["per_page"], 20);
        assert!(data.get("page").is_none() && data.get("total_pages").is_none());
        let items = data["items"].as_array().expect("items");
        assert_eq!(items.len(), size);
        comment_ids.extend(
            items
                .iter()
                .map(|row| Uuid::parse_str(row["id"].as_str().expect("id")).expect("UUID")),
        );
        if i == 0 {
            exec(
                &api.db,
                seed,
                vec![issue.into(), 1.into(), 3.into(), "2026-01-02T00:00:00Z".into()],
            )
            .await;
        }
        if i < 2 {
            let cursor = data["next_cursor"].as_str().expect("more rows follow");
            uri = format!("{base}?cursor={cursor}&per_page=20");
            if i == 0 {
                let conflict = api.get(&format!("{uri}&page=1"), api.alice).await;
                assert_eq!(conflict.code(), Some(400), "{}", conflict.body);
                assert!(conflict.body["message"].as_str().expect("reason").contains("page"));
            }
        } else {
            assert!(data.get("next_cursor").is_none());
        }
    }
    assert_eq!(
        comment_ids,
        (101..=145).chain(1..=3).map(Uuid::from_u128).collect::<Vec<_>>()
    );

    let anchor = Uuid::from_u128(144);
    let after = api.get(&format!("{base}?after={anchor}&order=asc"), api.alice).await;
    assert_eq!(after.data()["items"][0]["body"], "145");
    assert_eq!(after.data()["items"].as_array().expect("remaining").len(), 4);
    let newer = api
        .get(&format!("{base}?created_after={instant}&order=asc"), api.alice)
        .await;
    assert_eq!(newer.data()["total"], 48);
    assert_eq!(newer.data()["items"].as_array().expect("newer").len(), 3);
    let older = api.get(&format!("{base}?created_after={instant}"), api.alice).await;
    assert_eq!(older.data()["items"], json!([]));
    let between_ticks = api
        .get(
            &format!("{base}?created_after=2026-01-01T00:00:00.123456001Z&per_page=100"),
            api.alice,
        )
        .await;
    assert_eq!(
        between_ticks.data()["items"]
            .as_array()
            .expect("lower tick included")
            .len(),
        45
    );
    for filter in [format!("after={anchor}"), format!("created_after={instant}")] {
        let conflict = api.get(&format!("{base}?page=1&{filter}"), api.alice).await;
        assert_eq!(conflict.code(), Some(400), "{}", conflict.body);
    }
    let earlier = api.get(&format!("{base}?after={anchor}&per_page=1"), api.alice).await;
    assert_eq!(earlier.data()["items"][0]["body"], "143");
    let cursor = earlier.data()["next_cursor"].as_str().expect("older rows");
    let continuation = api.get(&format!("{base}?cursor={cursor}&per_page=1"), api.alice).await;
    assert_eq!(continuation.data()["items"][0]["body"], "142");

    let other = api.create_item("Other thread", json!({})).await;
    let foreign = api
        .get(&format!("/api/v1/issues/{other}/comments?after={anchor}"), api.alice)
        .await;
    let missing = api
        .get(&format!("/api/v1/issues/{}/comments", Uuid::nil()), api.alice)
        .await;
    assert_eq!(missing.code(), Some(404), "{}", missing.body);
    assert_eq!((foreign.status, foreign.body), (missing.status, missing.body));
    api.finish().await;
}

#[tokio::test]
async fn activity_is_newest_first_and_paged_beyond_one_hundred_entries() {
    let Some(api) = Api::new("detail_activity_paging").await else {
        return;
    };
    let issue = api.create_item("Busy", json!({})).await;
    exec(
        &api.db,
        "INSERT INTO activities (id, workspace_id, project_id, issue_id, user_id, action, detail, created_at, \
                resource_type, resource_id, event_type, actor_id, payload) \
         SELECT gen_random_uuid(), $2, $3, $1, $4, 'status_changed', jsonb_build_object('n', n), \
                now() + make_interval(mins => n), 'issue', $1, 'status_changed', $4, '{}'::jsonb \
         FROM generate_series(1, 120) AS n",
        vec![issue.into(), api.ws.into(), api.project.into(), api.alice.into()],
    )
    .await;
    let first = api.get(&format!("/api/v1/issues/{issue}/activities"), api.alice).await;
    let data = first.data();
    assert_eq!(data["per_page"], 30);
    assert_eq!(data["total"], 121, "120 rows and the creation");
    assert_eq!(data["total_pages"], 5);
    let items = data["items"].as_array().expect("items");
    assert_eq!(items.len(), 30);
    assert_eq!(items[0]["detail"]["n"], 120, "the newest entry is first");
    let last = api
        .get(&format!("/api/v1/issues/{issue}/activities?page=5"), api.alice)
        .await;
    let items = last.data()["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["action"], "created", "the oldest entry is last");
    api.finish().await;
}

/// A label change and its activity row commit together: when the row cannot be written, the label
/// is neither attached nor detached.
#[tokio::test]
async fn a_failed_activity_write_rolls_back_the_single_label_change() {
    let Some(api) = Api::new("detail_label_atomic").await else {
        return;
    };
    let issue = api.create_item("Atomic", json!({})).await;
    let label = api.create_label("flaky").await;
    let uri = format!("/api/v1/issues/{issue}/labels/{label}");

    exec(
        &api.db,
        "CREATE FUNCTION refuse_activity() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'activity refused'; END $$",
        vec![],
    )
    .await;
    exec(
        &api.db,
        "CREATE TRIGGER refuse_label_added BEFORE INSERT ON activities FOR EACH ROW \
         WHEN (NEW.action = 'label_added') EXECUTE FUNCTION refuse_activity()",
        vec![],
    )
    .await;
    let refused = api.post(&uri, api.alice, json!({})).await;
    assert_ne!(refused.code(), Some(0), "the attach fails: {}", refused.body);
    assert_eq!(api.db_count(ATTACHED, issue).await, 0, "the label was not attached");
    exec(&api.db, "DROP TRIGGER refuse_label_added ON activities", vec![]).await;

    assert_eq!(api.post(&uri, api.alice, json!({})).await.code(), Some(0));
    assert_eq!(api.db_count(ATTACHED, issue).await, 1);
    exec(
        &api.db,
        "CREATE TRIGGER refuse_label_removed BEFORE INSERT ON activities FOR EACH ROW \
         WHEN (NEW.action = 'label_removed') EXECUTE FUNCTION refuse_activity()",
        vec![],
    )
    .await;
    let refused = api.call(Method::DELETE, &uri, api.alice, None).await;
    assert_ne!(refused.code(), Some(0), "the detach fails: {}", refused.body);
    assert_eq!(api.db_count(ATTACHED, issue).await, 1, "the label is still attached");
    api.finish().await;
}
