#![cfg(test)]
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
        session: uuid::Uuid::new_v4(),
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
        let query = serde_json::from_value(json!({"format":"csv","include_archived":true,"columns":columns,"locale":"zh","record_ids":source.to_string()}))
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
        assert!(csv.starts_with("\u{feff}标题"));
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
    // An archived source form keeps the authorized stored title as well.
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE project_forms SET archived_at=now() WHERE id=$1",
            [form.into()],
        ))
        .await
        .expect("archive form");
    let query = serde_json::from_value(json!({"format":"csv","include_archived":true,"columns":"status"}))
        .expect("export query");
    let response = export_form_records(
        State(state.clone()),
        Extension(claims_for(user)),
        None,
        Path(form),
        Query(query),
    )
    .await
    .expect("export archived form");
    let result = data(response).await;
    assert_eq!(result["rows"][0]["title"], "Archived order");
    assert!(result["csv"].as_str().expect("CSV").contains("Archived order"));
    scratch.drop_self().await;
}

#[tokio::test]
async fn preview_and_create_refuse_a_member_hidden_once_the_autonumber_is_assigned() {
    let scratch = scratch_or_skip!("autonumber_visibility");
    let state = state_for(&scratch);
    let user = create_user(&state, "writer").await;
    let tenant = create_tenant(&state, "autonumber", user, "owner").await;
    let target = create_form(&state, tenant, "customers", order_schema()).await;
    let member = create_record(&state, tenant, target, user).await;
    let mut field = customer();
    field["conditional"] = json!({"hidden_when":{"field":"no","operator":"not_empty"}});
    let form = create_form(
        &state,
        tenant,
        "orders",
        json!({"fields":[{"field_id":"fld_order_no","key":"no","type":"autonumber"},field]}),
    )
    .await;
    let values = json!({"customer":member});
    let checked = preview(&state, user, form, None, values.clone()).await;
    assert!(
        matches!(
            checked,
            Err(ApiError::Coded {
                code: "relation_not_writable",
                ..
            })
        ),
        "{checked:?}"
    );
    let response = session(user)
        .scope(Box::pin(create_form_record(
            State(state.clone()),
            Extension(claims_for(user)),
            None,
            Path(form),
            Json(serde_json::from_value(json!({"values":values})).expect("create request")),
        )))
        .await;
    assert!(matches!(
        response,
        Err(ApiError::Coded {
            code: "relation_not_writable",
            ..
        })
    ));
    scratch.drop_self().await;
}

async fn waiter_behind(state: &AppState, blocker: i32) -> i32 {
    loop {
        let row = state
            .db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT pid FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid))",
                [blocker.into()],
            ))
            .await
            .expect("lock wait graph");
        if let Some(row) = row {
            return row.try_get("", "pid").expect("waiting backend");
        }
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn form_graph_import_and_workspace_reference_take_project_fence_before_page() {
    use crate::flow::{
        bridge, command,
        event_origin::{CommandOrigin, EventSurface},
        portable_graph_package as graph,
    };
    use sea_orm::TransactionTrait;
    let scratch = scratch_or_skip!("import_reference");
    let state = state_for(&scratch);
    let user = create_user(&state, "owner").await;
    let (workspace, project) = create_tenant(&state, "graph", user, "owner").await;
    state
        .db
        .execute_unprepared("UPDATE flow_runtime_capabilities SET portable_graph_packages_enabled=true WHERE singleton")
        .await
        .expect("enable graph");
    let origin = || CommandOrigin::first_request_from(EventSurface::Rest);
    let page = command::create_object_with_editor_model(
        &state,
        command::CreateObjectInput {
            workspace_id: workspace,
            project_id: Some(project),
            credential: crate::locks::WriteCredential::from_auth(&claims_for(user), None).expect("owner credential"),
            object_type: "page".into(),
            parent_object_id: None,
            title: "Destination".into(),
            idempotency_key: "page".into(),
            message: None,
            origin: origin(),
        },
        5,
    )
    .await
    .expect("managed page")
    .object
    .id;
    let form = create_form(
        &state,
        (workspace, project),
        "orders",
        json!({"version":"sv.form.schema.v2","fields":[
        {"key":"title","field_id":"fld_title","type":"text"}]}),
    )
    .await;
    let package = graph::export(
        &state.db,
        user,
        page,
        serde_json::from_value(json!({"page_ids":[page],"form_ids":[form],"include_history":false}))
            .expect("selection"),
    )
    .await
    .expect("export form graph");
    let review = graph::preview(&state.db, user, page, &package, false)
        .await
        .expect("package review");
    let digest = review["package_sha256"].as_str().expect("digest");

    // Pause the importer at its Page lock. The reference must queue behind the import's
    // project fence, while this key-share lock allows a reference FK insert to proceed.
    let gate = state.db.begin().await.expect("page gate");
    let blocker = gate
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pg_backend_pid() AS pid FROM flow_objects WHERE id=$1 FOR KEY SHARE",
            [page.into()],
        ))
        .await
        .expect("lock")
        .expect("page")
        .try_get("", "pid")
        .expect("backend");
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(claims_for(user));
    let reference = bridge::CreateReferenceInput {
        target_type: "form".into(),
        target_id: form,
        display: json!({}),
        idempotency_key: "reference".into(),
    };
    let concurrent = async {
        tokio::try_join!(
            graph::import(&state.db, user, page, &package, digest, "import"),
            async {
                let importer = waiter_behind(&state, blocker).await;
                let (receipt, ()) = tokio::try_join!(
                    bridge::create_reference(&state, &extensions, page, reference, origin()),
                    async {
                        waiter_behind(&state, importer).await;
                        gate.commit().await?;
                        Ok::<(), ApiError>(())
                    }
                )?;
                Ok(receipt)
            }
        )
    };
    let (import, receipt) = tokio::time::timeout(std::time::Duration::from_secs(5), Box::pin(concurrent))
        .await
        .expect("both writers complete in lock order")
        .expect("both writes accepted");
    assert_eq!(import["forms"][0]["source_form_id"], json!(form));
    assert_eq!(receipt.source_object_id, page);
    assert_eq!(receipt.target_id, form);
    scratch.drop_self().await;
}
