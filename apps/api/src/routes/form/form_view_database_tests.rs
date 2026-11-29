use super::record_link_database_tests::{
    TEST_DATABASE_URL_ENV, claims_for, create_form, create_tenant, create_user, scratch, set_member_policy, state_for,
};
use super::{
    CreateViewRequest, ListRecordsQuery, UpdateViewRequest, create_form_view, delete_form_view, list_form_records,
    list_form_views, update_form_view,
};
use crate::error::ApiError;
use axum::extract::{Extension, Json, Path, Query, State};
use axum::response::IntoResponse;
use platform::app::AppState;
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

macro_rules! scratch_or_skip {
    ($label:expr) => {
        match scratch($label).await {
            Some(scratch) => scratch,
            None => {
                eprintln!("skipped: {} is not set", TEST_DATABASE_URL_ENV);
                return;
            }
        }
    };
}

struct Fixture {
    state: AppState,
    tenant: (Uuid, Uuid),
    form_id: Uuid,
    admin: Uuid,
    member: Uuid,
    other_member: Uuid,
}

/// A workspace owner (form admin), two plain members, and a form whose member policy may view
/// records but not design the form.
async fn fixture(state: AppState) -> Fixture {
    let admin = create_user(&state, "admin").await;
    let tenant = create_tenant(&state, "views", admin, "owner").await;
    let member = create_user(&state, "member").await;
    let other_member = create_user(&state, "other").await;
    for user in [member, other_member] {
        state
            .db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
                vec![tenant.0.into(), user.into()],
            ))
            .await
            .expect("the membership is created");
    }
    let form_id = create_form(
        &state,
        tenant,
        "delivery",
        json!({"fields": [{"field_id": "fld_due_date", "key": "due", "type": "date"}]}),
    )
    .await;
    set_member_policy(
        &state,
        tenant,
        form_id,
        json!({"actions": {"form.view": true, "form.design": false, "record.create": true}}),
    )
    .await;
    Fixture {
        state,
        tenant,
        form_id,
        admin,
        member,
        other_member,
    }
}

async fn json_of(response: impl IntoResponse) -> Value {
    let bytes = axum::body::to_bytes(response.into_response().into_body(), 1024 * 1024)
        .await
        .expect("the body is readable");
    serde_json::from_slice(&bytes).expect("the body is JSON")
}

async fn create(f: &Fixture, user: Uuid, key: &str, config: Value) -> Result<Uuid, ApiError> {
    let response = create_form_view(
        State(f.state.clone()),
        Extension(claims_for(user)),
        None,
        Path(f.form_id),
        Json(CreateViewRequest {
            key: key.to_string(),
            name: key.to_string(),
            view_type: "grid".to_string(),
            config: Some(config),
        }),
    )
    .await?;
    let body = json_of(response).await;
    let id = body["data"]["id"].as_str().expect("the created view has an id");
    Ok(Uuid::parse_str(id).expect("the view id is a UUID"))
}

async fn update(
    f: &Fixture,
    user: Uuid,
    view_id: Uuid,
    name: Option<&str>,
    config: Option<Value>,
) -> Result<(), ApiError> {
    update_form_view(
        State(f.state.clone()),
        Extension(claims_for(user)),
        None,
        Path(view_id),
        Json(UpdateViewRequest {
            name: name.map(str::to_string),
            view_type: None,
            config,
            expected_updated_at: None,
        }),
    )
    .await
    .map(|_| ())
}

async fn delete(f: &Fixture, user: Uuid, view_id: Uuid) -> Result<(), ApiError> {
    delete_form_view(State(f.state.clone()), Extension(claims_for(user)), None, Path(view_id))
        .await
        .map(|_| ())
}

async fn listed_keys(f: &Fixture, user: Uuid) -> Vec<String> {
    let response = list_form_views(
        State(f.state.clone()),
        Extension(claims_for(user)),
        None,
        Path(f.form_id),
    )
    .await
    .expect("the views are listed");
    json_of(response).await["data"]
        .as_array()
        .expect("the list is an array")
        .iter()
        .filter_map(|view| view["key"].as_str().map(str::to_string))
        .collect()
}

async fn records_with_view(f: &Fixture, user: Uuid, view_id: Uuid) -> Result<(), ApiError> {
    let query: ListRecordsQuery = serde_json::from_value(json!({"view_id": view_id})).expect("the query deserializes");
    list_form_records(
        State(f.state.clone()),
        Extension(claims_for(user)),
        None,
        Path(f.form_id),
        Query(query),
    )
    .await
    .map(|_| ())
}

#[derive(Debug, FromQueryResult)]
struct ArchivedRow {
    archived: bool,
}

async fn archived(state: &AppState, view_id: Uuid) -> bool {
    ArchivedRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT archived_at IS NOT NULL AS archived FROM form_views WHERE id = $1",
        vec![view_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("the view is readable")
    .is_some_and(|row| row.archived)
}

#[tokio::test]
async fn a_member_without_design_keeps_a_personal_view_nobody_else_sees() {
    let scratch = scratch_or_skip!("view_personal");
    let f = fixture(state_for(&scratch)).await;

    let view = create(
        &f,
        f.member,
        "mine",
        json!({"visibility": "private", "is_default": false}),
    )
    .await
    .expect("a member who can view records may save a private view");

    assert!(listed_keys(&f, f.member).await.contains(&"mine".to_string()));
    assert!(!listed_keys(&f, f.other_member).await.contains(&"mine".to_string()));
    assert!(
        !listed_keys(&f, f.admin).await.contains(&"mine".to_string()),
        "a form admin must not list someone else's private view"
    );

    let own = records_with_view(&f, f.member, view).await;
    assert!(own.is_ok(), "{own:?}");
    assert!(matches!(
        records_with_view(&f, f.admin, view).await,
        Err(ApiError::NotFound(_))
    ));
    assert!(matches!(
        update(&f, f.admin, view, Some("x"), None).await,
        Err(ApiError::NotFound(_))
    ));
    assert!(matches!(
        delete(&f, f.other_member, view).await,
        Err(ApiError::NotFound(_))
    ));

    update(
        &f,
        f.member,
        view,
        Some("Mine, sorted"),
        Some(json!({"visibility": "private", "sort": {"field": "due", "direction": "desc"}})),
    )
    .await
    .expect("the owner may rename and update a private view");
    delete(&f, f.member, view)
        .await
        .expect("the owner may delete a private view");

    scratch.drop_self().await;
}

#[tokio::test]
async fn sharing_or_defaulting_still_needs_design() {
    let scratch = scratch_or_skip!("view_share_rules");
    let f = fixture(state_for(&scratch)).await;

    assert!(matches!(
        create(&f, f.member, "for_all", json!({"visibility": "shared"})).await,
        Err(ApiError::Forbidden(_))
    ));
    assert!(matches!(
        create(&f, f.member, "no_visibility", json!({})).await,
        Err(ApiError::Forbidden(_))
    ));
    assert!(matches!(
        create(
            &f,
            f.member,
            "my_default",
            json!({"visibility": "private", "is_default": true})
        )
        .await,
        Err(ApiError::BadRequest(_))
    ));

    let view = create(&f, f.member, "mine", json!({"visibility": "private"}))
        .await
        .expect("the private view is created");
    assert!(
        matches!(
            update(&f, f.member, view, None, Some(json!({"visibility": "shared"}))).await,
            Err(ApiError::Forbidden(_))
        ),
        "a member without design must not turn a private view shared"
    );

    let shared = create(&f, f.admin, "team", json!({"visibility": "shared"}))
        .await
        .expect("an admin may create a shared view");
    assert!(matches!(
        update(&f, f.member, shared, Some("renamed"), None).await,
        Err(ApiError::Forbidden(_))
    ));
    assert!(matches!(
        delete(&f, f.member, shared).await,
        Err(ApiError::Forbidden(_))
    ));

    let own_shared = create(&f, f.admin, "admins", json!({"visibility": "shared"}))
        .await
        .expect("the shared view is created");
    update(&f, f.admin, own_shared, None, Some(json!({"visibility": "private"})))
        .await
        .expect("the creator may make a shared view private");
    assert!(!listed_keys(&f, f.member).await.contains(&"admins".to_string()));

    scratch.drop_self().await;
}

#[tokio::test]
async fn only_the_creator_can_make_a_shared_view_private() {
    let scratch = scratch_or_skip!("view_privatize");
    let f = fixture(state_for(&scratch)).await;
    let second_admin = create_user(&f.state, "admin2").await;
    f.state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'admin')",
            vec![f.tenant.0.into(), second_admin.into()],
        ))
        .await
        .expect("the membership is created");
    let shared = create(&f, f.admin, "team", json!({"visibility": "shared"}))
        .await
        .expect("the shared view is created");
    assert!(matches!(
        update(&f, second_admin, shared, None, Some(json!({"visibility": "private"}))).await,
        Err(ApiError::Forbidden(_))
    ));
    scratch.drop_self().await;
}

#[tokio::test]
async fn leaving_the_workspace_archives_personal_views_only() {
    let scratch = scratch_or_skip!("view_member_leaves");
    let f = fixture(state_for(&scratch)).await;
    set_member_policy_design(&f).await;
    let private = create(&f, f.member, "mine", json!({"visibility": "private"}))
        .await
        .expect("the private view is created");
    let shared = create(&f, f.member, "team", json!({"visibility": "shared"}))
        .await
        .expect("a designer member may create a shared view");

    crate::routes::member::remove_member(
        State(f.state.clone()),
        Extension(claims_for(f.admin)),
        None,
        Path((f.tenant.0, f.member)),
    )
    .await
    .expect("the owner removes the member");

    assert!(
        archived(&f.state, private).await,
        "the leaver's private view is archived"
    );
    assert!(!archived(&f.state, shared).await, "views the team can see are kept");
    scratch.drop_self().await;
}

async fn set_member_policy_design(f: &Fixture) {
    f.state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE form_permissions SET policy = $2 WHERE form_id = $1 AND subject_id = 'member'",
            vec![
                f.form_id.into(),
                json!({"actions": {"form.view": true, "form.design": true}}).into(),
            ],
        ))
        .await
        .expect("the member policy is updated");
}
