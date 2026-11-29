use super::*;
use crate::forms::endpoints::{ValidateRecordRequest, validate_form_record};
use crate::routes::form::{create_form_record, export_form_records, update_form_record};
use axum::{extract::Query, response::IntoResponse};

async fn data(response: impl IntoResponse) -> Value {
    let body = axum::body::to_bytes(response.into_response().into_body(), 100_000)
        .await
        .expect("response body");
    let wire: Value = serde_json::from_slice(&body).expect("JSON response");
    assert_eq!(wire["code"], 0, "{wire}");
    wire["data"].clone()
}

fn session(user: Uuid) -> WriteCredential {
    WriteCredential::Session {
        subject: user.to_string(),
        version: 0,
        expires: None,
    }
}

async fn preview(
    state: &AppState,
    user: Uuid,
    form: Uuid,
    record: Option<Uuid>,
    values: Value,
) -> Result<Value, ApiError> {
    let response = validate_form_record(
        State(state.clone()),
        Extension(claims_for(user)),
        None,
        Path(form),
        Json(ValidateRecordRequest {
            mode: None,
            record_id: record,
            values,
            schema: None,
        }),
    )
    .await?;
    Ok(data(response).await)
}

fn customer() -> Value {
    json!({"field_id":"fld_customer","key":"customer","type":"relation","relation":{"form_key":"customers"}})
}

#[tokio::test]
async fn preview_and_create_check_submitted_member_before_and_after_scalar_rules() {
    let scratch = scratch_or_skip!("submitted_visibility");
    let state = state_for(&scratch);
    let user = create_user(&state, "writer").await;
    let tenant = create_tenant(&state, "visibility", user, "owner").await;
    let target = create_form(&state, tenant, "customers", order_schema()).await;
    let member = create_record(&state, tenant, target, user).await;
    let mut field = customer();
    field["conditional"] = json!({"hidden_when":{"logic":"any","conditions":[{"field":"status","equals":"DRAFT"},{"field":"status","equals":"closed"}]}});
    let form = create_form(
        &state,
        tenant,
        "orders",
        json!({"fields":[
        {"field_id":"fld_status","key":"status","type":"text","rules":{"normalize":[{"op":"lower"}]}},field]}),
    )
    .await;
    for (status, allowed) in [("DRAFT", false), ("CLOSED", false), ("Published", true)] {
        let values = json!({"status":status,"customer":member});
        let checked = preview(&state, user, form, None, values.clone()).await;
        let response = session(user)
            .scope(Box::pin(create_form_record(
                State(state.clone()),
                Extension(claims_for(user)),
                None,
                Path(form),
                Json(serde_json::from_value(json!({"values":values})).expect("create request")),
            )))
            .await;
        if allowed {
            assert_eq!(checked.expect("preview")["valid"], true);
            let created = data(response.expect("create")).await;
            assert_eq!(created["values"]["customer"]["id"], json!(member));
        } else {
            assert!(matches!(
                checked,
                Err(ApiError::Coded {
                    code: "relation_not_writable",
                    ..
                })
            ));
            assert!(matches!(
                response,
                Err(ApiError::Coded {
                    code: "relation_not_writable",
                    ..
                })
            ));
        }
    }
    scratch.drop_self().await;
}

#[tokio::test]
async fn unrelated_edit_carries_a_required_relation_added_after_record_creation() {
    let scratch = scratch_or_skip!("required_gap");
    let state = state_for(&scratch);
    let user = create_user(&state, "writer").await;
    let tenant = create_tenant(&state, "gap", user, "member").await;
    let form = create_form(&state, tenant, "orders", order_schema()).await;
    let record = create_record(&state, tenant, form, user).await;
    let mut field = customer();
    field["required"] = json!(true);
    state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE project_forms SET schema=jsonb_insert(schema,'{fields,-1}',$2,true),schema_version=schema_version+1 WHERE id=$1",
        [form.into(),field.into()])).await.expect("add required field");
    set_member_policy(
        &state,
        tenant,
        form,
        json!({"actions":{"record.update":true},"fields":{"customer":{"write":false}}}),
    )
    .await;
    let values = json!({"status":"approved"});
    assert_eq!(
        preview(&state, user, form, Some(record), values.clone())
            .await
            .expect("preview")["valid"],
        true
    );
    let request = serde_json::from_value(json!({"values":values})).expect("update request");
    let updated = session(user)
        .scope(Box::pin(update_form_record(
            State(state.clone()),
            Extension(claims_for(user)),
            None,
            Path(record),
            Json(request),
        )))
        .await
        .expect("update");
    assert_eq!(data(updated).await["values"]["status"], "approved");
    assert_eq!(link_count(&state, record).await, 0);
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM form_permissions WHERE form_id=$1",
            [form.into()],
        ))
        .await
        .expect("allow explicit operation");
    let clear = json!({"customer":null});
    let checked = preview(&state, user, form, Some(record), clear.clone()).await;
    let request = serde_json::from_value(json!({"values":clear})).expect("clear request");
    let write = session(user)
        .scope(Box::pin(update_form_record(
            State(state.clone()),
            Extension(claims_for(user)),
            None,
            Path(record),
            Json(request),
        )))
        .await;
    assert!(matches!(
        checked,
        Err(ApiError::Coded {
            code: "relation_cardinality",
            ..
        })
    ));
    assert!(matches!(
        write,
        Err(ApiError::Coded {
            code: "relation_cardinality",
            ..
        })
    ));
    scratch.drop_self().await;
}

#[tokio::test]
async fn fresh_archived_export_keeps_source_title_and_only_projects_active_members() {
    let scratch = scratch_or_skip!("archived_export");
    let state = state_for(&scratch);
    let user = create_user(&state, "owner").await;
    let tenant = create_tenant(&state, "exports", user, "owner").await;
    let target = create_form(&state, tenant, "customers", order_schema()).await;
    let form = create_form(
        &state,
        tenant,
        "orders",
        json!({"fields":[{"field_id":"fld_status","key":"status","type":"text"},customer()]}),
    )
    .await;
    let source = create_record(&state, tenant, form, user).await;
    let member = create_record(&state, tenant, target, user).await;
    state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO form_record_links(workspace_id,project_id,source_record_id,relation_key,field_id,target_id,target_type,relation_type)
         VALUES($1,$2,$3,'customer','fld_customer',$4,'form_record','relation')",
        [tenant.0.into(),tenant.1.into(),source.into(),member.to_string().into()])).await.expect("membership");
    state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE form_records SET archived_at=now(),title='Archived order',values='{\"status\":\"done\"}' WHERE id=$1",[source.into()])).await.expect("archive source");
    for (columns, target_active) in [("status", true), ("status,customer", true), ("status,customer", false)] {
        if !target_active {
            state
                .db
                .execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "UPDATE form_records SET archived_at=now() WHERE id=$1",
                    [member.into()],
                ))
                .await
                .expect("archive target");
        }
        let query = serde_json::from_value(json!({"format":"csv","include_archived":true,"columns":columns}))
            .expect("export query");
        let response = export_form_records(
            State(state.clone()),
            Extension(claims_for(user)),
            None,
            Path(form),
            Query(query),
        )
        .await
        .expect("export");
        let result = data(response).await;
        assert_eq!(result["rows"][0]["title"], "Archived order");
        assert_eq!(result["rows"][0]["values"]["status"], "done");
        let csv = result["csv"].as_str().expect("CSV");
        assert!(csv.contains("Archived order"));
        if columns.contains("customer") {
            let title = format!("record {member}");
            assert_eq!(
                result["rows"][0]["values"]["customer"],
                if target_active { title.as_str() } else { "" }
            );
            assert_eq!(csv.contains(&title), target_active);
        }
    }
    scratch.drop_self().await;
}
