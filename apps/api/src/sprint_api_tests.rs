//! Sprint rules through the real router: the lifecycle, parallel active sprints, dates, names,
//! permissions and reading one sprint. Uses the fixture of `item_api_tests` (`alice` owns the
//! workspace, `bob` is a member, `carol` belongs to another workspace) against a scratch
//! `PostgreSQL` (skipped without `SYLVODE_TEST_DATABASE_URL`).
#![allow(
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::doc_markdown
)]

use super::item_api_tests::{Answer, Api};
use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

impl Api {
    pub(super) fn sprints_uri(&self) -> String {
        format!("/api/v1/projects/{}/sprints", self.project)
    }

    /// Creates a sprint as alice; panics unless it is accepted.
    pub(super) async fn new_sprint(&self, name: &str, extra: Value) -> Uuid {
        let mut body = json!({ "name": name });
        if let (Some(target), Some(source)) = (body.as_object_mut(), extra.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
        let answer = self.post(&self.sprints_uri(), self.alice, body).await;
        assert_eq!(answer.code(), Some(0), "create sprint {name}: {}", answer.body);
        Uuid::parse_str(answer.data()["id"].as_str().expect("id")).expect("uuid")
    }

    pub(super) async fn set_status(&self, sprint: Uuid, user: Uuid, status: &str) -> Answer {
        let mut body = json!({"status":status});
        if status == "completed" {
            body["unfinished"] = json!({"mode":"backlog"});
        }
        self.put(&format!("/api/v1/sprints/{sprint}"), user, body).await
    }

    pub(super) async fn sprint_status(&self, sprint: Uuid) -> String {
        let answer = self.get(&format!("/api/v1/sprints/{sprint}"), self.alice).await;
        answer.data()["status"].as_str().expect("status").to_string()
    }
}

#[tokio::test]
async fn create_refuses_end_before_start() {
    let Some(api) = Api::new("sprint_create_dates").await else {
        return;
    };
    let refused = api
        .post(
            &api.sprints_uri(),
            api.alice,
            json!({"name": "backwards", "start_date": "2030-02-10", "end_date": "2030-02-01"}),
        )
        .await;
    assert_eq!(refused.code(), Some(400), "{}", refused.body);
    assert_eq!(refused.body["message"], json!("end_date must not be before start_date"));
    assert_eq!(refused.body["error_code"], json!("sprint_end_before_start"));
    // The same day is fine.
    api.new_sprint("one day", json!({"start_date": "2030-02-01", "end_date": "2030-02-01"}))
        .await;
    api.finish().await;
}

#[tokio::test]
async fn edit_refuses_end_before_stored_start() {
    let Some(api) = Api::new("sprint_edit_dates").await else {
        return;
    };
    let sprint = api.new_sprint("dated", json!({"start_date": "2030-02-10"})).await;
    let uri = format!("/api/v1/sprints/{sprint}");
    let refused = api.put(&uri, api.alice, json!({"end_date": "2030-02-01"})).await;
    assert_eq!(refused.code(), Some(400), "{}", refused.body);
    // The other way round: a start after the stored end.
    let ended = api.put(&uri, api.alice, json!({"end_date": "2030-02-20"})).await;
    assert_eq!(ended.code(), Some(0), "{}", ended.body);
    let refused = api.put(&uri, api.alice, json!({"start_date": "2030-03-01"})).await;
    assert_eq!(refused.code(), Some(400), "{}", refused.body);
    api.finish().await;
}

#[tokio::test]
async fn clearing_a_date_is_allowed() {
    let Some(api) = Api::new("sprint_clear_date").await else {
        return;
    };
    let sprint = api
        .new_sprint("cleared", json!({"start_date": "2030-02-01", "end_date": "2030-02-10"}))
        .await;
    let uri = format!("/api/v1/sprints/{sprint}");
    let cleared = api.put(&uri, api.alice, json!({"end_date": null})).await;
    assert_eq!(cleared.code(), Some(0), "{}", cleared.body);
    assert!(cleared.data()["end_date"].is_null(), "{}", cleared.body);
    assert_eq!(cleared.data()["start_date"], json!("2030-02-01"));
    let both = api
        .put(&uri, api.alice, json!({"start_date": null, "end_date": null}))
        .await;
    assert_eq!(both.code(), Some(0), "{}", both.body);
    assert!(both.data()["start_date"].is_null());
    // `null` on a field that cannot be cleared is refused.
    let refused = api.put(&uri, api.alice, json!({"name": null})).await;
    assert_eq!(refused.code(), Some(400), "{}", refused.body);
    assert_eq!(refused.body["message"], json!("name cannot be null"));
    api.finish().await;
}

#[tokio::test]
async fn unknown_fields_are_refused() {
    let Some(api) = Api::new("sprint_unknown_field").await else {
        return;
    };
    let created = api
        .post(&api.sprints_uri(), api.alice, json!({"name": "x", "goal": "ship"}))
        .await;
    assert_eq!(created.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", created.body);
    let sprint = api.new_sprint("typed", json!({})).await;
    let updated = api
        .put(&format!("/api/v1/sprints/{sprint}"), api.alice, json!({"goal": "ship"}))
        .await;
    assert_eq!(updated.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", updated.body);
    api.finish().await;
}

#[tokio::test]
async fn allowed_transitions_succeed() {
    let Some(api) = Api::new("sprint_transitions_ok").await else {
        return;
    };
    let ran = api.new_sprint("ran", json!({})).await;
    for status in ["active", "completed"] {
        let answer = api.set_status(ran, api.alice, status).await;
        assert_eq!(answer.code(), Some(0), "-> {status}: {}", answer.body);
        assert_eq!(answer.data()["status"], json!(status));
    }
    let dropped = api.new_sprint("dropped", json!({})).await;
    assert_eq!(api.set_status(dropped, api.alice, "cancelled").await.code(), Some(0));
    let stopped = api.new_sprint("stopped", json!({})).await;
    assert_eq!(api.set_status(stopped, api.alice, "active").await.code(), Some(0));
    assert_eq!(api.set_status(stopped, api.alice, "cancelled").await.code(), Some(0));
    assert_eq!(api.sprint_status(stopped).await, "cancelled");
    api.finish().await;
}

#[tokio::test]
async fn refused_transitions_answer_400() {
    let Some(api) = Api::new("sprint_transitions_refused").await else {
        return;
    };
    let completed = api.new_sprint("completed", json!({})).await;
    api.set_status(completed, api.alice, "active").await;
    api.set_status(completed, api.alice, "completed").await;
    let cancelled = api.new_sprint("cancelled", json!({})).await;
    api.set_status(cancelled, api.alice, "cancelled").await;
    let active = api.new_sprint("active", json!({})).await;
    api.set_status(active, api.alice, "active").await;
    let planned = api.new_sprint("planned", json!({})).await;

    for (sprint, from, to) in [
        (active, "active", "planned"),
        (planned, "planned", "completed"),
        (completed, "completed", "active"),
        (completed, "completed", "cancelled"),
        (completed, "completed", "planned"),
        (cancelled, "cancelled", "planned"),
        (cancelled, "cancelled", "active"),
    ] {
        let answer = api.set_status(sprint, api.alice, to).await;
        assert_eq!(answer.code(), Some(400), "{from} -> {to}: {}", answer.body);
        assert_eq!(
            answer.body["message"],
            json!(format!("sprint status cannot change from {from} to {to}"))
        );
        assert_eq!(answer.body["error_code"], json!("invalid_update"));
        assert_eq!(api.sprint_status(sprint).await, from, "{from} -> {to} changed it");
    }
    let unknown = api.set_status(planned, api.alice, "bogus").await;
    assert_eq!(unknown.code(), Some(400), "{}", unknown.body);
    api.finish().await;
}

#[tokio::test]
async fn creating_completed_or_cancelled_is_refused() {
    let Some(api) = Api::new("sprint_create_status").await else {
        return;
    };
    for status in ["completed", "cancelled", "bogus"] {
        let answer = api
            .post(&api.sprints_uri(), api.alice, json!({"name": status, "status": status}))
            .await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    api.finish().await;
}

#[tokio::test]
async fn same_status_is_a_noop_without_event() {
    let Some(api) = Api::new("sprint_same_status").await else {
        return;
    };
    api.add_webhook_for(r#"["sprint.started","sprint.completed"]"#).await;
    let sprint = api.new_sprint("noop", json!({})).await;
    assert_eq!(api.set_status(sprint, api.alice, "active").await.code(), Some(0));
    api.payloads("sprint.started", 1).await;
    let again = api.set_status(sprint, api.alice, "active").await;
    assert_eq!(again.code(), Some(0));
    api.payloads("sprint.started", 1).await;
    // Name, description and dates stay editable in every status.
    let edited = api
        .put(
            &format!("/api/v1/sprints/{sprint}"),
            api.bob,
            json!({"description": "edited while active", "end_date": "2031-01-01"}),
        )
        .await;
    assert_eq!(edited.code(), Some(0), "{}", edited.body);
    api.finish().await;
}

#[tokio::test]
async fn concurrent_starts_leave_both_active() {
    let Some(api) = Api::new("sprint_concurrent_start").await else {
        return;
    };
    let a = api.new_sprint("A", json!({})).await;
    let b = api.new_sprint("B", json!({})).await;
    let (first, second) = tokio::join!(
        api.set_status(a, api.alice, "active"),
        api.set_status(b, api.alice, "active")
    );
    assert_eq!((first.code(), second.code()), (Some(0), Some(0)));
    assert_eq!(api.sprint_status(a).await, "active");
    assert_eq!(api.sprint_status(b).await, "active");
    api.finish().await;
}

#[tokio::test]
async fn cy1_lifecycle_requires_admin() {
    tokio::time::timeout(std::time::Duration::from_mins(1), async {
        let Some(api) = Api::new("cy1_lifecycle").await else {
            return;
        };
        let created = api
            .post(&api.sprints_uri(), api.bob, json!({"name": "by a member"}))
            .await;
        assert_eq!(created.code(), Some(0), "{}", created.body);
        let sprint = Uuid::parse_str(created.data()["id"].as_str().expect("id")).expect("uuid");
        let uri = format!("/api/v1/sprints/{sprint}");
        let renamed = api.put(&uri, api.bob, json!({"name": "renamed by a member"})).await;
        assert_eq!(renamed.code(), Some(0), "{}", renamed.body);
        let item = api.sprint_item("Unfinished", sprint, "todo").await;
        let finished = api.sprint_item("Finished", sprint, "done").await;
        let started = api.set_status(sprint, api.bob, "active").await;
        assert_eq!(started.code(), Some(403), "{}", started.body);
        assert_eq!(api.sprint_status(sprint).await, "planned");
        let deleted = api.call(Method::DELETE, &uri, api.bob, None).await;
        assert_eq!(deleted.code(), Some(403), "{}", deleted.body);
        assert_eq!(api.get(&uri, api.alice).await.code(), Some(0), "still there");
        assert_eq!(api.set_status(sprint, api.alice, "active").await.code(), Some(0));
        for status in ["completed", "cancelled"] {
            let answer = api.set_status(sprint, api.bob, status).await;
            assert_eq!(answer.code(), Some(403), "{}", answer.body);
            assert_eq!(api.sprint_status(sprint).await, "active");
        }
        let next = api.new_sprint("Next", json!({})).await;
        assert_eq!(api.set_status(next, api.alice, "active").await.code(), Some(0));
        let closed = api
            .complete(sprint, json!({"unfinished":{"mode":"sprint","target_sprint_id":next}}))
            .await;
        assert_eq!(closed.code(), Some(0), "{}", closed.body);
        assert_eq!(api.sprint_of(item).await, Some(next));
        assert_eq!(api.sprint_of(finished).await, None);
        let stats = api.get(&format!("{uri}/stats"), api.bob).await;
        assert_eq!(stats.data()["committed_at_start"], 2, "{}", stats.body);
        assert_eq!(stats.data()["completed"], 1);
        let retro = api.get(&format!("{uri}/retro"), api.bob).await;
        assert_eq!(retro.data()["planned"], 2, "{}", retro.body);
        assert_eq!(retro.data()["carried_over"][0]["target_sprint_id"], json!(next));
        assert_eq!(api.set_status(next, api.alice, "cancelled").await.code(), Some(0));
        api.finish().await;
    })
    .await
    .expect("bounded lifecycle regression");
}

#[tokio::test]
async fn names_are_unique_ignoring_case() {
    let Some(api) = Api::new("sprint_names").await else {
        return;
    };
    let bug = api.new_sprint("Bug Bash", json!({})).await;
    let twin = api
        .post(&api.sprints_uri(), api.alice, json!({"name": "bug bash"}))
        .await;
    assert_eq!(twin.code(), Some(409), "{}", twin.body);
    assert_eq!(twin.body["error_code"], json!("sprint_name_taken"));
    let other = api.new_sprint("Other", json!({})).await;
    let renamed = api
        .put(
            &format!("/api/v1/sprints/{other}"),
            api.alice,
            json!({"name": "BUG BASH"}),
        )
        .await;
    assert_eq!(renamed.code(), Some(409), "{}", renamed.body);
    // Renaming a sprint to its own name in another case is its own business.
    let own = api
        .put(
            &format!("/api/v1/sprints/{bug}"),
            api.alice,
            json!({"name": "BUG BASH"}),
        )
        .await;
    assert_eq!(own.code(), Some(0), "{}", own.body);
    api.finish().await;
}

#[tokio::test]
async fn get_sprint_returns_the_sprint_and_404_for_unknown() {
    let Some(api) = Api::new("sprint_get").await else {
        return;
    };
    let sprint = api.new_sprint("readable", json!({"description": "d"})).await;
    let got = api.get(&format!("/api/v1/sprints/{sprint}"), api.bob).await;
    assert_eq!(got.code(), Some(0), "{}", got.body);
    assert_eq!(got.data()["id"], json!(sprint));
    assert_eq!(got.data()["name"], json!("readable"));
    assert_eq!(got.data()["description"], json!("d"));
    let missing = api.get(&format!("/api/v1/sprints/{}", Uuid::new_v4()), api.bob).await;
    assert_eq!(missing.code(), Some(404), "{}", missing.body);
    api.finish().await;
}

#[tokio::test]
async fn get_sprint_is_404_for_non_member() {
    let Some(api) = Api::new("sprint_get_outsider").await else {
        return;
    };
    let sprint = api.new_sprint("private", json!({})).await;
    let got = api.get(&format!("/api/v1/sprints/{sprint}"), api.carol).await;
    assert_eq!(got.code(), Some(404), "{}", got.body);
    api.finish().await;
}

impl Api {
    /// An item of the sprint in the given workflow state.
    pub(super) async fn sprint_item(&self, title: &str, sprint: Uuid, state: &str) -> Uuid {
        self.create_item(title, json!({"sprints": [sprint], "state": state}))
            .await
    }

    /// The sprint of each item (`None` for the backlog).
    pub(super) async fn sprint_of(&self, item: Uuid) -> Option<Uuid> {
        let answer = self.get(&format!("/api/v1/issues/{item}"), self.alice).await;
        answer.data()["sprints"]
            .as_array()
            .expect("history")
            .iter()
            .find(|row| row["current"] == true)
            .and_then(|row| row["id"].as_str())
            .map(|id| Uuid::parse_str(id).expect("uuid"))
    }

    pub(super) async fn complete(&self, sprint: Uuid, extra: Value) -> Answer {
        let mut body = json!({"status": "completed","unfinished":{"mode":"backlog"}});
        if let (Some(target), Some(source)) = (body.as_object_mut(), extra.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
        self.put(&format!("/api/v1/sprints/{sprint}"), self.alice, body).await
    }
}

#[tokio::test]
async fn completing_moves_unfinished_items_to_backlog() {
    let Some(api) = Api::new("sprint_complete_backlog").await else {
        return;
    };
    let sprint = api.new_sprint("S1", json!({})).await;
    assert_eq!(api.set_status(sprint, api.alice, "active").await.code(), Some(0));
    let finished = api.sprint_item("done one", sprint, "done").await;
    let open = api.sprint_item("open one", sprint, "todo").await;
    let started = api.sprint_item("started one", sprint, "in_progress").await;

    let answer = api.complete(sprint, json!({})).await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    assert_eq!(answer.data()["rollover"]["moved_count"], json!(2), "{}", answer.body);
    assert!(
        answer.data()["rollover"]["target_sprint_id"].is_null(),
        "{}",
        answer.body
    );
    assert_eq!(api.sprint_of(finished).await, None, "the finished membership closes");
    assert_eq!(api.sprint_of(open).await, None);
    assert_eq!(api.sprint_of(started).await, None);
    for item in [open, started] {
        let moves = api.activity_details(item, "sprint_removed").await;
        assert_eq!(moves.len(), 1, "{moves:?}");
        assert_eq!(moves[0]["sprint_id"], json!(sprint));
        assert!(moves[0]["carried_to"].is_null(), "{moves:?}");
    }
    assert_eq!(
        api.activity_details(finished, "sprint_removed").await[0]["outcome"],
        "completed"
    );
    // A later read of the sprint has no rollover field.
    let read = api.get(&format!("/api/v1/sprints/{sprint}"), api.alice).await;
    assert!(read.data().get("rollover").is_none(), "{}", read.body);
    api.finish().await;
}

#[tokio::test]
async fn completing_moves_unfinished_items_to_a_planned_sprint() {
    let Some(api) = Api::new("sprint_complete_rollover").await else {
        return;
    };
    let sprint = api.new_sprint("S1", json!({})).await;
    assert_eq!(api.set_status(sprint, api.alice, "active").await.code(), Some(0));
    let next = api.new_sprint("S2", json!({})).await;
    let finished = api.sprint_item("done one", sprint, "done").await;
    let open = api.sprint_item("open one", sprint, "todo").await;

    let answer = api
        .complete(sprint, json!({"unfinished": {"mode":"sprint","target_sprint_id":next}}))
        .await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    assert_eq!(answer.data()["rollover"]["moved_count"], json!(1), "{}", answer.body);
    assert_eq!(answer.data()["rollover"]["target_sprint_id"], json!(next));
    assert_eq!(api.sprint_of(open).await, Some(next));
    assert_eq!(api.sprint_of(finished).await, None);
    let moves = api.activity_details(open, "sprint_carried").await;
    assert_eq!(moves[0]["carried_to"], json!(next), "{moves:?}");
    // An explicit null is the backlog.
    let item = api.sprint_item("another", next, "todo").await;
    api.set_status(next, api.alice, "active").await;
    let answer = api.complete(next, json!({"unfinished": {"mode":"backlog"}})).await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    assert_eq!(answer.data()["rollover"]["moved_count"], json!(2), "{}", answer.body);
    assert_eq!(api.sprint_of(item).await, None);
    api.finish().await;
}

#[tokio::test]
async fn rollover_to_an_unavailable_sprint_is_refused() {
    let Some(api) = Api::new("sprint_rollover_refused").await else {
        return;
    };
    let sprint = api.new_sprint("S1", json!({})).await;
    assert_eq!(api.set_status(sprint, api.alice, "active").await.code(), Some(0));
    let item = api.sprint_item("stays", sprint, "todo").await;
    let completed = api.new_sprint("old", json!({})).await;
    api.set_status(completed, api.alice, "cancelled").await;
    // A sprint of another project.
    let other_project = Uuid::new_v4();
    super::item_api_tests::exec(
        &api.db,
        "INSERT INTO projects (id, workspace_id, key, name, created_by, type_key) \
         VALUES ($1, $2, 'OTH', 'other', $3, 'code_project')",
        vec![other_project.into(), api.ws.into(), api.alice.into()],
    )
    .await;
    let foreign = Uuid::new_v4();
    super::item_api_tests::exec(
        &api.db,
        "INSERT INTO sprints (id, project_id, name) VALUES ($1, $2, 'foreign')",
        vec![foreign.into(), other_project.into()],
    )
    .await;
    for (label, target) in [
        ("itself (active)", sprint),
        ("a cancelled sprint", completed),
        ("a foreign sprint", foreign),
        ("an unknown sprint", Uuid::new_v4()),
    ] {
        let answer = api
            .complete(
                sprint,
                json!({"unfinished": {"mode":"sprint","target_sprint_id":target}}),
            )
            .await;
        assert_eq!(answer.code(), Some(403), "{label}: {}", answer.body);
        assert_eq!(answer.body["message"], json!("sprint items unavailable"));
    }
    // Nothing happened: still active, the item still in it.
    assert_eq!(api.sprint_status(sprint).await, "active");
    assert_eq!(api.sprint_of(item).await, Some(sprint));
    api.finish().await;
}

#[tokio::test]
async fn rollover_without_completion_is_400() {
    let Some(api) = Api::new("sprint_rollover_alone").await else {
        return;
    };
    let sprint = api.new_sprint("S1", json!({})).await;
    let next = api.new_sprint("S2", json!({})).await;
    let uri = format!("/api/v1/sprints/{sprint}");
    for body in [
        json!({"unfinished": {"mode":"sprint","target_sprint_id":next}}),
        json!({"name": "renamed", "unfinished": {"mode":"sprint","target_sprint_id":next}}),
        json!({"status": "active", "unfinished": {"mode":"sprint","target_sprint_id":next}}),
    ] {
        let answer = api.put(&uri, api.alice, body.clone()).await;
        assert_eq!(answer.code(), Some(400), "{body}: {}", answer.body);
        assert_eq!(
            answer.body["message"],
            json!("unfinished requires a closing transition")
        );
    }
    assert_eq!(api.sprint_status(sprint).await, "planned");
    api.finish().await;
}

#[tokio::test]
async fn cancelling_moves_unfinished_items() {
    let Some(api) = Api::new("sprint_cancel_moves").await else {
        return;
    };
    let planned = api.new_sprint("planned one", json!({})).await;
    let next = api.new_sprint("next", json!({})).await;
    let open = api.sprint_item("open", planned, "todo").await;
    let finished = api.sprint_item("finished", planned, "done").await;
    let answer = api
        .put(
            &format!("/api/v1/sprints/{planned}"),
            api.alice,
            json!({"status": "cancelled", "unfinished": {"mode":"sprint","target_sprint_id":next}}),
        )
        .await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    assert_eq!(answer.data()["rollover"]["moved_count"], json!(1), "{}", answer.body);
    assert_eq!(api.sprint_of(open).await, Some(next));
    assert_eq!(api.sprint_of(finished).await, None);
    // An active sprint cancelled without a target sends its unfinished items to the backlog.
    api.set_status(next, api.alice, "active").await;
    let answer = api.set_status(next, api.alice, "cancelled").await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    assert_eq!(answer.data()["rollover"]["moved_count"], json!(1), "{}", answer.body);
    assert_eq!(api.sprint_of(open).await, None);
    api.finish().await;
}

#[tokio::test]
async fn finished_means_terminal_or_done_or_completed_category() {
    let Some(api) = Api::new("sprint_finished_rule").await else {
        return;
    };
    // A project workflow with a `completed`-category state, a terminal state in the `active`
    // category and two states that are not finished.
    let workflow = Uuid::new_v4();
    super::item_api_tests::exec(
        &api.db,
        "INSERT INTO workflows (id, workspace_id, name) VALUES ($1, $2, 'custom')",
        vec![workflow.into(), api.ws.into()],
    )
    .await;
    for (position, (key, category, initial, terminal)) in [
        ("open", "active", true, false),
        ("doing", "active", false, false),
        ("shipped", "completed", false, false),
        ("dropped", "active", false, true),
        ("accepted", "done", false, false),
    ]
    .into_iter()
    .enumerate()
    {
        super::item_api_tests::exec(
            &api.db,
            "INSERT INTO workflow_states (workflow_id, key, display_name, category, position, is_initial, is_terminal) \
             VALUES ($1, $2, $2, $3, $4, $5, $6)",
            vec![
                workflow.into(),
                key.into(),
                category.into(),
                i32::try_from(position + 1).expect("small").into(),
                initial.into(),
                terminal.into(),
            ],
        )
        .await;
    }
    super::item_api_tests::exec(
        &api.db,
        "UPDATE projects SET workflow_id = $1 WHERE id = $2",
        vec![workflow.into(), api.project.into()],
    )
    .await;
    let sprint = api.new_sprint("S1", json!({})).await;
    assert_eq!(api.set_status(sprint, api.alice, "active").await.code(), Some(0));
    let mut stays = Vec::new();
    for state in ["shipped", "dropped", "accepted"] {
        stays.push(api.sprint_item(state, sprint, state).await);
    }
    let moves = [
        api.sprint_item("open", sprint, "open").await,
        api.sprint_item("doing", sprint, "doing").await,
    ];
    let answer = api.complete(sprint, json!({})).await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    assert_eq!(answer.data()["rollover"]["moved_count"], json!(2), "{}", answer.body);
    for item in stays {
        assert_eq!(
            api.activity_details(item, "sprint_removed").await[0]["outcome"],
            "completed"
        );
    }
    for item in moves {
        assert_eq!(api.sprint_of(item).await, None);
    }
    api.finish().await;
}

#[tokio::test]
async fn only_a_planned_sprint_without_history_can_be_deleted() {
    let Some(api) = Api::new("sprint_delete_moves").await else {
        return;
    };
    let empty = api.new_sprint("empty", json!({})).await;
    assert_eq!(
        api.call(Method::DELETE, &format!("/api/v1/sprints/{empty}"), api.alice, None)
            .await
            .code(),
        Some(0)
    );
    let sprint = api.new_sprint("keep history", json!({})).await;
    let item = api.sprint_item("member", sprint, "todo").await;
    let uri = format!("/api/v1/sprints/{sprint}");
    assert_eq!(api.call(Method::DELETE, &uri, api.alice, None).await.code(), Some(400));
    let remove = format!("/api/v1/work-items/{item}/sprints/{sprint}");
    assert_eq!(api.call(Method::DELETE, &remove, api.alice, None).await.code(), Some(0));
    assert_eq!(api.call(Method::DELETE, &uri, api.alice, None).await.code(), Some(400));
    let issue = api.get(&format!("/api/v1/issues/{item}"), api.alice).await;
    assert_eq!(issue.data()["sprints"][0]["outcome"], "removed");
    api.finish().await;
}

#[tokio::test]
async fn completion_emits_sprint_completed_with_rollover_then_issue_updated_per_item() {
    let Some(api) = Api::new("sprint_complete_events").await else {
        return;
    };
    api.add_webhook_for(r#"["sprint.completed","issue.updated"]"#).await;
    let sprint = api.new_sprint("S1", json!({})).await;
    assert_eq!(api.set_status(sprint, api.alice, "active").await.code(), Some(0));
    let next = api.new_sprint("S2", json!({})).await;
    let first = api.sprint_item("first", sprint, "todo").await;
    let second = api.sprint_item("second", sprint, "in_progress").await;
    let done = api.sprint_item("done", sprint, "done").await;

    let answer = api
        .complete(sprint, json!({"unfinished": {"mode":"sprint","target_sprint_id":next}}))
        .await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);

    let completed = api.payloads("sprint.completed", 1).await;
    assert_eq!(
        completed[0]["data"]["rollover"],
        json!({"moved_count": 2, "target_sprint_id": next}),
        "{}",
        completed[0]
    );
    assert_eq!(completed[0]["data"]["sprint"]["status"], json!("completed"));
    let updated = api.payloads("issue.updated", 3).await;
    let mut moved: Vec<(String, Value)> = updated
        .iter()
        .map(|payload| {
            (
                payload["data"]["issue"]["id"].as_str().expect("id").to_string(),
                payload["data"]["changes"]["sprint_ids"].clone(),
            )
        })
        .collect();
    moved.sort_by(|a, b| a.0.cmp(&b.0));
    let mut expected = vec![
        (first.to_string(), json!([next])),
        (second.to_string(), json!([next])),
        (done.to_string(), json!([])),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(moved, expected);
    // Starting the next sprint sends no completion and no item event.
    api.finish().await;
}

#[tokio::test]
async fn the_list_carries_the_progress_of_each_sprint() {
    let Some(api) = Api::new("sprint_list_progress").await else {
        return;
    };
    let busy = api.new_sprint("busy", json!({})).await;
    let empty = api.new_sprint("empty", json!({})).await;
    for (title, state) in [("a", "todo"), ("b", "in_progress"), ("c", "done"), ("d", "done")] {
        api.create_item(title, json!({"sprints":[busy], "state": state})).await;
    }
    // An item in no sprint counts for nobody.
    api.create_item("loose", json!({"state": "done"})).await;
    let answer = api.get(&api.sprints_uri(), api.alice).await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    let progress_of = |sprint: Uuid| {
        answer.data()["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|s| s["id"] == json!(sprint))
            .map(|s| s["progress"].clone())
            .expect("the sprint is listed")
    };
    assert_eq!(progress_of(busy), json!({"total": 4, "done": 2}), "{}", answer.body);
    assert_eq!(progress_of(empty), json!({"total": 0, "done": 0}), "{}", answer.body);
    // One sprint read has no progress block.
    let one = api.get(&format!("/api/v1/sprints/{busy}"), api.alice).await;
    assert!(one.data().get("progress").is_none(), "{}", one.body);
    api.finish().await;
}

async fn membership_bot(api: &Api) -> api::services::bots::CreatedBot {
    use api::services::bots::{self, NewBot};
    let locks = api::locks::begin(&api.db, api.ws, api::locks::WsMode::Fence)
        .await
        .expect("workspace fence");
    let bot = bots::create(
        &locks.fence().expect("fence"),
        NewBot {
            workspace_id: api.ws,
            created_by: api.alice,
            name: "cycles",
            permissions: vec!["read".into(), "write".into()],
            transport_surface: "rest".into(),
            expires_at: None,
        },
    )
    .await
    .expect("create bot");
    locks.commit().await.expect("commit");
    bot
}

async fn membership_call(
    api: &Api,
    bot: &api::services::bots::CreatedBot,
    method: Method,
    path: String,
    body: Value,
) -> Value {
    use axum::{
        body::Body,
        http::{Request, header},
    };
    use tower::ServiceExt as _;
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {}", bot.issued_token()))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let router = api.router.clone();

    let response = router.oneshot(request).await.expect("router");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.expect("body");
    serde_json::from_slice::<Value>(&bytes).expect("envelope")
}

#[tokio::test]
async fn cy1_membership_requires_project_write() {
    tokio::time::timeout(std::time::Duration::from_mins(1), async {
        use super::item_api_tests::exec;
        let Some(api) = Api::new("cy1_membership").await else {
            return;
        };
        let item = api.create_item("Scope", json!({})).await;
        let sprint = api.new_sprint("First", json!({})).await;
        let other = api.new_sprint("Parallel", json!({"add_work_item_id":item})).await;
        let bot = membership_bot(&api).await;
        exec(
            &api.db,
            "UPDATE workspace_bots SET project_scope='projects',default_project_level='read' WHERE id=$1",
            vec![bot.id.into()],
        )
        .await;
        let call = |method, path, body| membership_call(&api, &bot, method, path, body);
        let uri = format!("/api/v1/work-items/{item}/sprints");
        let refused = json!({"code":403,"message":"sprint items unavailable","error_code":"forbidden","data":null});
        for (method, path, body) in [
            (Method::POST, uri.clone(), json!({"sprint_id":sprint})),
            (Method::DELETE, format!("{uri}/{other}"), Value::Null),
            (
                Method::POST,
                format!("/api/v1/sprints/{sprint}/items"),
                json!({"add":[item]}),
            ),
        ] {
            let reply = call(method, path, body).await;
            assert_eq!(reply, refused);
        }
        assert_eq!(api.sprint_of(item).await, Some(other));
        exec(
            &api.db,
            "INSERT INTO bot_project_grants(bot_id,project_id,level) VALUES($1,$2,'write')",
            vec![bot.id.into(), api.project.into()],
        )
        .await;
        let missing = call(Method::POST, uri.clone(), json!({"sprint_id":Uuid::new_v4()})).await;
        assert_eq!(missing, refused);
        let reply = call(Method::POST, uri.clone(), json!({"sprint_id":sprint})).await;
        assert_eq!(reply["code"], 0, "{reply}");
        let answer = api.get(&format!("/api/v1/issues/{item}"), api.bob).await;
        assert_eq!(
            answer.data()["sprints"]
                .as_array()
                .expect("memberships")
                .iter()
                .filter(|row| row["current"] == true)
                .count(),
            2
        );
        let reply = call(Method::DELETE, format!("{uri}/{sprint}"), Value::Null).await;
        assert_eq!(reply["code"], 0, "{reply}");
        let history = api.get(&format!("/api/v1/issues/{item}"), api.bob).await;
        assert_eq!(history.data()["sprints"][0]["id"], json!(other));
        assert_eq!(history.data()["sprints"][1]["outcome"], "removed");
        api.finish().await;
    })
    .await
    .expect("bounded project authority regression");
}

#[tokio::test]
async fn cy1_bot_expiry_and_policy_change_while_membership_waits_for_guard() {
    tokio::time::timeout(std::time::Duration::from_mins(1), membership_guard_refusals())
        .await
        .expect("bounded workspace guard wait");
}

async fn membership_guard_refusals() {
    use api::locks::{WsMode, begin};
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    use std::time::Duration;

    let Some(api) = Api::new("cy1_guard_refusals").await else {
        return;
    };
    let item = api.create_item("Guarded", json!({})).await;
    let sprint = api.new_sprint("Guarded", json!({})).await;
    let bot = membership_bot(&api).await;
    let call = || {
        membership_call(
            &api,
            &bot,
            Method::POST,
            format!("/api/v1/work-items/{item}/sprints"),
            json!({"sprint_id": sprint}),
        )
    };

    for expiry in [false, true] {
        // Arm a real deadline before the request authenticates. The policy case
        // instead removes write permission in the transaction holding the fence.
        if expiry {
            super::item_api_tests::exec(&api.db,
                    "UPDATE workspace_bots SET permissions='[\"read\",\"write\"]', expires_at=clock_timestamp()+interval '5 seconds' WHERE id=$1",
                    vec![bot.id.into()]).await;
        }
        let holder = begin(&api.db, api.ws, WsMode::Fence).await.expect("workspace fence");
        let release = async {
            let blocker: i32 = holder
                .tx()
                .query_one(Statement::from_string(
                    DbBackend::Postgres,
                    "SELECT pg_backend_pid() AS pid",
                ))
                .await
                .expect("holder")
                .expect("pid row")
                .try_get("", "pid")
                .expect("pid");
            let blocked = Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                     AND query='SELECT id FROM workspaces WHERE id=$1 FOR SHARE'
                     AND $1=ANY(pg_blocking_pids(pid))",
                [blocker.into()],
            );
            while api.db.query_one(blocked.clone()).await.expect("wait graph").is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if expiry {
                let expired = Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT 1 FROM workspace_bots WHERE id=$1 AND expires_at<=clock_timestamp()",
                    [bot.id.into()],
                );
                assert!(
                    holder
                        .tx()
                        .query_one(expired.clone())
                        .await
                        .expect("deadline")
                        .is_none(),
                    "request must already be waiting while the token is valid"
                );
                while holder
                    .tx()
                    .query_one(expired.clone())
                    .await
                    .expect("deadline")
                    .is_none()
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } else {
                holder
                    .tx()
                    .execute(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        "UPDATE workspace_bots SET permissions='[\"read\"]' WHERE id=$1",
                        [bot.id.into()],
                    ))
                    .await
                    .expect("remove write");
            }
            holder.commit().await.expect("release guard waiter");
        };
        let (waited, ()) = tokio::join!(call(), release);
        let ordinary = call().await;
        let expected = if expiry {
            json!({"code":401,"error_code":"unauthenticated","message":"bot token has expired","data":null})
        } else {
            json!({"code":403,"error_code":"forbidden","message":"sprint items unavailable","data":null})
        };
        assert_eq!(waited, expected);
        assert_eq!(ordinary, expected);
        assert_eq!(api.sprint_of(item).await, None);
    }
    api.finish().await;
}
