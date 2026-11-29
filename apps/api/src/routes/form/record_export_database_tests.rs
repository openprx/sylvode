use super::record_link_database_tests::{
    TEST_DATABASE_URL_ENV, claims_for, create_form, create_tenant, create_user, scratch, set_member_policy, state_for,
};
use super::{ExportRecordsQuery, export_form_records};
use axum::extract::{Extension, Path, Query, State};
use axum::response::IntoResponse;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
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

async fn json_of(response: impl IntoResponse) -> Value {
    let bytes = axum::body::to_bytes(response.into_response().into_body(), 1024 * 1024)
        .await
        .expect("the body is readable");
    serde_json::from_slice(&bytes).expect("the body is JSON")
}

async fn insert_record(
    state: &platform::app::AppState,
    tenant: (Uuid, Uuid),
    form_id: Uuid,
    created_by: Uuid,
    title: &str,
    values: Value,
) -> Uuid {
    let record_id = Uuid::new_v4();
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                INSERT INTO form_records (id, workspace_id, project_id, form_id, title, values, created_by)
                VALUES ($1, $2, $3, $4, $5, $6, $7)
            ",
            vec![
                record_id.into(),
                tenant.0.into(),
                tenant.1.into(),
                form_id.into(),
                title.into(),
                values.into(),
                created_by.into(),
            ],
        ))
        .await
        .expect("the record is created");
    record_id
}

/// The shared exporter, against rows it did not invent: a member whose scope is `owned` asks for
/// one record they created, one record someone else created, and an id that does not exist.
/// `note` is denied to members. Removing the scope predicate from the exporter puts the other
/// person's row in the file.
#[tokio::test]
async fn record_ids_never_return_unreadable_records_or_fields() {
    let scratch = scratch_or_skip!("export_scope");
    let state = state_for(&scratch);
    let admin = create_user(&state, "admin").await;
    let tenant = create_tenant(&state, "export", admin, "owner").await;
    let member = create_user(&state, "member").await;
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
            vec![tenant.0.into(), member.into()],
        ))
        .await
        .expect("the membership is created");
    let form_id = create_form(
        &state,
        tenant,
        "delivery",
        json!({
            "fields": [
                {"field_id": "fld_name", "key": "name", "type": "text", "label": "Name"},
                {"field_id": "fld_note", "key": "note", "type": "text", "label": "Note"}
            ]
        }),
    )
    .await;
    set_member_policy(
        &state,
        tenant,
        form_id,
        json!({
            "actions": {"form.view": true, "record.export": true},
            "record_scope": "owned",
            "fields": {"note": {"read": false}}
        }),
    )
    .await;

    let readable = insert_record(
        &state,
        tenant,
        form_id,
        member,
        "visible-row",
        json!({"name": "Ada", "note": "DENY-NOTE"}),
    )
    .await;
    let hidden = insert_record(
        &state,
        tenant,
        form_id,
        admin,
        "hidden-scope-row",
        json!({"name": "Zoe", "note": "OTHER-NOTE"}),
    )
    .await;
    let missing = Uuid::new_v4();

    let response = export_form_records(
        State(state),
        Extension(claims_for(member)),
        None,
        Path(form_id),
        Query(ExportRecordsQuery {
            view_id: None,
            columns: Some("name,note".to_string()),
            format: Some("csv".to_string()),
            scope: None,
            include_archived: None,
            limit: None,
            record_ids: Some(format!("{readable},{hidden},{missing}")),
            locale: Some("en".to_string()),
            filter: None,
        }),
    )
    .await
    .expect("the export runs");
    let body = json_of(response).await;
    let csv = body["data"]["csv"].as_str().unwrap_or("");
    let row_ids: Vec<&str> = body["data"]["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|row| row["record_id"].as_str())
        .collect();
    let column_keys: Vec<&str> = body["data"]["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .filter_map(|column| column["key"].as_str())
        .collect();

    assert_eq!(body["code"], 0);
    assert_eq!(body["data"]["export_policy"]["row_count"], 1);
    assert_eq!(row_ids, vec![readable.to_string()]);
    assert_eq!(column_keys, vec!["name"]);
    assert!(csv.contains(&readable.to_string()), "{csv}");
    assert!(!csv.contains(&hidden.to_string()), "{csv}");
    assert!(csv.contains("Ada"), "{csv}");
    assert!(!csv.contains("hidden-scope-row"), "{csv}");
    assert!(!csv.contains("Zoe"), "{csv}");
    assert!(!csv.contains("DENY-NOTE"), "{csv}");
    assert!(!csv.contains("OTHER-NOTE"), "{csv}");
    assert!(!csv.contains("note"), "{csv}");
    let encoded = body.to_string();
    assert!(!encoded.contains(&hidden.to_string()));
    assert!(!encoded.contains(&missing.to_string()));
    assert!(!encoded.to_ascii_lowercase().contains("denied"));

    scratch.drop_self().await;
}
