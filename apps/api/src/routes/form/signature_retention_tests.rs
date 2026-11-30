use super::*;
use crate::{
    forms::signature_objects::run_tick,
    routes::form::{create_record_for_form, find_form},
    services::object_storage::ObjectStorage,
};

#[tokio::test]
async fn retention_preserves_the_other_records_signature() {
    let scratch = scratch_or_skip!("signature_retention_ownership");
    let state = state_for(&scratch);
    tokio::time::timeout(std::time::Duration::from_secs(30), Box::pin(check_ownership(&state)))
        .await
        .expect("bounded signature writes and retention");
    scratch.drop_self().await;
}

async fn signed_record(state: &AppState, label: &str, source: Value) -> crate::routes::form::RecordResponse {
    let user = create_user(state, label).await;
    let tenant = create_tenant(state, label, user, "owner").await;
    let schema = json!({"fields":[{"key":"approval","field_id":"fld_approval","type":"signature",
        "signature":{"retention_days":7}}]});
    let form = find_form(state, create_form(state, tenant, "approvals", schema).await)
        .await
        .expect("signature form");
    let request = serde_json::from_value(json!({
        "values":{"approval":"data:image/png;base64,c2lnbmF0dXJl"}, "source":source
    }))
    .expect("signature request");
    WriteCredential::Session {
        subject: user.to_string(),
        version: 0,
        expires: None,
        session: Uuid::new_v4(),
    }
    .scope(Box::pin(create_record_for_form(
        state, &form, user, "owner", false, request,
    )))
    .await
    .expect("native record write")
}

async fn check_ownership(state: &AppState) {
    let store = ObjectStorage::from_runtime_config().expect("local object store");
    let other = signed_record(state, "other", json!({})).await;
    let key = other
        .source
        .pointer("/signature_media/entries/0/object_key")
        .and_then(Value::as_str)
        .expect("materialized key");
    let own = signed_record(
        state,
        "own",
        json!({
            "signature_media":{"entries":[{"object_key":key}]}
        }),
    )
    .await;
    let entries = own
        .source
        .pointer("/signature_media/entries")
        .and_then(Value::as_array)
        .expect("server trail");
    assert_eq!(entries.len(), 1);
    let own_key = entries
        .first()
        .and_then(|v| v.get("object_key"))
        .and_then(Value::as_str)
        .expect("own key");
    assert_ne!(own_key, key);

    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE form_signature_objects SET expires_at=now() WHERE record_id=$1",
            [own.id.into()],
        ))
        .await
        .expect("advance this signature's expiry");
    run_tick(state).await.expect("expire signature");
    assert_eq!(run_tick(state).await.expect("delete expired object"), 1);
    assert!(store.get(own_key).await.is_err());
    let preserved = store.get(key).await.expect("other signature survives retention");
    store.delete(key).await.expect("remove fixture");
    assert_eq!(preserved, b"signature");
}
