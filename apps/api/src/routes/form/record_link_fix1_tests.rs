#![cfg(test)]
use super::*;
use crate::forms::{
    native_create::{NativeFormCreateRequest, create_form_in_transaction},
    read_policy::QueryReadGuard,
    record_query::{append_record_filter_expression_sql, query_filter_expression, relation_filter_authorizer},
    relation_v2::{self, Reader},
    rules::external::Writer,
    schema::parse_fields,
    validation::{caller, validate_create, write_context},
};
use crate::routes::form::FormResponse;
use sea_orm::TransactionTrait;
use std::collections::BTreeSet;

pub(super) async fn assert_filter_counts(
    state: &AppState,
    source: &FormResponse,
    id: Uuid,
    plugin: &Reader<'_>,
    user: Uuid,
) {
    let fields = parse_fields(&source.schema).expect("schema");
    let denied = BTreeSet::new();
    let guard = QueryReadGuard {
        denied_read_fields: &denied,
        title_excluded_fields: &denied,
        title_template: &source.title_template,
    };
    for key in ["customer", "  CuStOmEr  "] {
        let expr = query_filter_expression(Some(key), Some("eq".into()), Some(id.to_string()));
        for (reader, allowed) in [
            (plugin.clone(), false),
            (Reader::ConsoleUser { role: "admin", user }, true),
        ] {
            let mut clauses = vec!["form_records.form_id=$1".into()];
            let mut args = vec![source.id.into()];
            let result = append_record_filter_expression_sql(
                relation_filter_authorizer(&state.db, reader, source),
                &fields,
                guard,
                expr.as_ref(),
                &mut clauses,
                &mut args,
                &mut 2,
            )
            .await;
            if allowed {
                result.expect("authorized operand");
                let sql = format!(
                    "SELECT count(*) AS count FROM form_records WHERE {}",
                    clauses.join(" AND ")
                );
                let row = state
                    .db
                    .query_one(Statement::from_sql_and_values(DbBackend::Postgres, sql, args))
                    .await
                    .expect("count")
                    .expect("aggregate");
                assert_eq!(row.try_get::<i64>("", "count").expect("total"), 1);
            } else {
                assert!(matches!(
                    result,
                    Err(ApiError::Coded {
                        code: "relation_not_readable",
                        ..
                    })
                ));
                assert_eq!(clauses.len(), 1);
                assert_eq!(args.len(), 1);
            }
        }
    }
}

fn relation() -> Value {
    json!({"field_id":"fld_customer","key":"customer","type":"relation","relation":{"form_key":"customers","cardinality":"one"}})
}

#[tokio::test]
async fn read_only_one_refuses_clear_and_keeps_membership() {
    let scratch = scratch_or_skip!("readonly_clear");
    let state = state_for(&scratch);
    let user = create_user(&state, "writer").await;
    let tenant = create_tenant(&state, "readonly", user, "admin").await;
    let mut field = relation();
    field["read_only"] = json!(true);
    let id = create_form(
        &state,
        tenant,
        "orders",
        json!({"version":"sv.form.schema.v2","fields":[field]}),
    )
    .await;
    let target = create_form(&state, tenant, "customers", order_schema()).await;
    let customer = create_record(&state, tenant, target, user).await;
    let order = create_record(&state, tenant, id, user).await;
    state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "INSERT INTO form_record_links(workspace_id,project_id,source_record_id,relation_key,field_id,target_id,target_type,relation_type)
         VALUES($1,$2,$3,'customer','fld_customer',$4,'form_record','relation')",
        [tenant.0.into(),tenant.1.into(),order.into(),customer.to_string().into()])).await.expect("membership");
    let form = crate::routes::form::find_form(&state, id).await.expect("form");
    let ctx = write_context(
        &form,
        Some(order),
        caller(user, "admin", false),
        Writer::Update,
        BTreeSet::new(),
    );
    let tx = state.db.begin().await.expect("transaction");
    let result = WriteCredential::session(&claims_for(user))
        .expect("session")
        .scope(relation_v2::write(
            &tx,
            &Reader::System,
            &form,
            &ctx,
            relation_v2::WriteMode::Update(&json!({})),
            &json!({"customer":null}),
            json!({}),
            &BTreeSet::new(),
        ))
        .await;
    assert!(matches!(
        result,
        Err(ApiError::Coded {
            code: "relation_not_writable",
            ..
        })
    ));
    assert!(
        tx.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM form_record_links WHERE source_record_id=$1 AND target_id=$2",
            [order.into(), customer.to_string().into()]
        ))
        .await
        .expect("member")
        .is_some()
    );
    tx.rollback().await.expect("release");
    scratch.drop_self().await;
}

#[tokio::test]
async fn required_relation_uses_final_scalar_in_create_and_preview() {
    let scratch = scratch_or_skip!("required_after_rules");
    let state = state_for(&scratch);
    let user = create_user(&state, "writer").await;
    let tenant = create_tenant(&state, "required", user, "admin").await;
    let mut field = relation();
    field["required"] = json!(true);
    field["conditional"] = json!({"hidden_when":{"field":"status","equals":"DRAFT"}});
    let schema = json!({"version":"sv.form.schema.v2","fields":[
        {"field_id":"fld_status","key":"status","type":"text","rules":{"normalize":[{"op":"lower"}]}},field]});
    let id = create_form(&state, tenant, "orders", schema).await;
    let form = crate::routes::form::find_form(&state, id).await.expect("form");
    let ctx = write_context(
        &form,
        Some(Uuid::new_v4()),
        caller(user, "admin", false),
        Writer::Create,
        BTreeSet::new(),
    );
    let input = json!({"status":"DRAFT"});
    let tx = state.db.begin().await.expect("transaction");
    let checked = BTreeSet::new();
    let result = WriteCredential::session(&claims_for(user))
        .expect("session")
        .scope(relation_v2::write(
            &tx,
            &Reader::System,
            &form,
            &ctx,
            relation_v2::WriteMode::Create(relation_v2::Claims::default()),
            &input,
            input.clone(),
            &checked,
        ))
        .await;
    assert!(matches!(
        result,
        Err(ApiError::Coded {
            code: "relation_cardinality",
            ..
        })
    ));
    let values = validate_create(&tx, &form, &ctx, input.clone(), &checked)
        .await
        .expect("scalar rules");
    assert_eq!(values["status"], "draft");
    assert!(matches!(
        relation_v2::plan(&tx, &Reader::System, &form, None, &input, &input)
            .await
            .expect("plan")
            .expect("initial scalar normalization")
            .validate_final(&values),
        Err(ApiError::Coded {
            code: "relation_cardinality",
            ..
        })
    ));
    tx.rollback().await.expect("release");
    scratch.drop_self().await;
}

#[tokio::test]
async fn schema_writes_reserve_forward_and_reverse_names_on_the_target() {
    use crate::forms::{
        native_update::{NativeFormSchemaUpdate, update_form_schema_in_transaction},
        secrets::schema::SchemaCaller,
    };
    let scratch = scratch_or_skip!("reverse_names");
    let state = state_for(&scratch);
    let user = create_user(&state, "designer").await;
    let (workspace, project) = create_tenant(&state, "names", user, "admin").await;
    let tx = state.db.begin().await.expect("transaction");
    let create = |key: &str, schema: Value| NativeFormCreateRequest {
        form_id: None,
        workspace_id: workspace,
        project_id: project,
        key: key.into(),
        name: key.into(),
        description: String::new(),
        icon: None,
        color: None,
        title_template: Some("{id}".into()),
        schema,
        detail_layout: json!({}),
        created_by: Some(user),
        source: json!({}),
        change_summary: "create".into(),
    };
    let schema = |fields: Value| json!({"version":"sv.form.schema.v2","fields":fields});
    let target = create_form_in_transaction(
        &tx,
        create(
            "customers",
            schema(json!([{"field_id":"fld_name","key":"\tNaMe\t","type":"text"}])),
        ),
    )
    .await
    .expect("target");
    let source = |key: &str| {
        let mut field = relation();
        field["relation"]["reverse"] = json!({"key":key,"label":"Orders","display":"list"});
        schema(json!([field]))
    };
    for (form, key, ok) in [
        ("orders", "name", false),
        ("orders", "orders", true),
        ("invoices", "orders", false),
    ] {
        let result = create_form_in_transaction(&tx, create(form, source(key))).await;
        if ok {
            result.expect("unique reverse");
        } else {
            assert!(matches!(
                result,
                Err(ApiError::Coded {
                    code: "relation_configuration",
                    ..
                })
            ));
        }
    }
    crate::locks::lock_relation_forms(&tx, &[target.id])
        .await
        .expect("lock target");
    let result = update_form_schema_in_transaction(
        &tx,
        NativeFormSchemaUpdate {
            form_id: target.id,
            schema: Some(schema(
                json!([{"field_id":"fld_orders","key":"\u{2003}OrDeRs\t","type":"text"}]),
            )),
            changed_fields: vec!["schema"],
            expected_schema_version: Some(target.schema_version),
            actor_id: Some(user),
            secret_caller: SchemaCaller::for_request(user, false),
            source: json!({}),
            change_summary: "update".into(),
        },
    )
    .await;
    assert!(matches!(
        result,
        Err(ApiError::Coded {
            code: "relation_configuration",
            ..
        })
    ));
    tx.rollback().await.expect("release");
    scratch.drop_self().await;
}

#[tokio::test]
async fn migration_clears_every_value_at_a_canonical_reused_relation_key() {
    use crate::forms::record_export::ExportRecordsResponse;
    let Some(scratch) = scratch_before("relation_key_reused", Some("0159")).await else {
        return;
    };
    let state = state_for(&scratch);
    let user = create_user(&state, "designer").await;
    let tenant = create_tenant(&state, "history", user, "admin").await;
    // Both declarations use non-canonical spellings; values are stored under the parser's `customer`.
    let current_schema =
        json!({"version":"sv.form.schema.v2","fields":[{"key":" Customer","field_id":"fld_text","type":"text"}]});
    let id = create_form(&state, tenant, "orders", current_schema).await;
    let mut old_relation = relation();
    old_relation["key"] = json!("Customer");
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE project_forms SET schema_version=2,title_template='{customer}' WHERE id=$1",
            [id.into()],
        ))
        .await
        .expect("scalar template");
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO form_schema_versions(form_id,version,schema) VALUES($1,1,$2)",
            [id.into(), json!({"fields":[old_relation]}).into()],
        ))
        .await
        .expect("written schema");
    let target = Uuid::new_v4();
    let rows = [
        (1, json!({"customer":{"record_id":target,"title":"retired customer"}})),
        (2, json!({"customer":{"record_id":target,"title":"retired customer"}})),
        (2, json!({"customer":target.to_string()})),
        (2, json!({"customer":"current scalar"})),
    ];
    let mut records = Vec::new();
    for (version, values) in rows {
        let record = create_record(&state, tenant, id, user).await;
        state
            .db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE form_records SET schema_version=$2,values=$3,title='retired customer' WHERE id=$1",
                [record.into(), version.into(), values.into()],
            ))
            .await
            .expect("written row");
        state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO form_record_field_index(record_id,form_id,project_id,field_key,value_text) VALUES($1,$2,$3,'customer',$4)",
            [record.into(),id.into(),tenant.1.into(),"indexed".into()])).await.expect("written index");
        records.push(record);
    }
    state
        .db
        .execute_unprepared(include_str!("../../../../../migrations/0159_relation_links.sql"))
        .await
        .expect("convert 0159");
    // The current read and export paths read the owner principal introduced in 0160.
    state
        .db
        .execute_unprepared(include_str!("../../../../../migrations/0160_form_record_owner.sql"))
        .await
        .expect("apply 0160 before current readback");
    for &record in &records {
        let row=state.db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT values ? 'customer' AS cell,title,EXISTS(SELECT FROM form_record_field_index i WHERE i.record_id=r.id) AS indexed FROM form_records r WHERE id=$1",
            [record.into()])).await.expect("read").expect("record");
        assert!(!row.try_get::<bool>("", "cell").expect("cell"));
        assert!(!row.try_get::<bool>("", "indexed").expect("index"));
        assert_eq!(row.try_get::<String>("", "title").expect("title"), record.to_string());
    }
    let form = crate::routes::form::find_form(&state, id).await.expect("form");
    assert_eq!(form.schema["fields"][0]["key"], "customer");
    assert_eq!(form.title_template, "{customer}");
    let history = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT schema#>>'{fields,0,key}' AS key FROM form_schema_versions WHERE form_id=$1 AND version=1",
            [id.into()],
        ))
        .await
        .expect("history")
        .expect("version");
    assert_eq!(history.try_get::<String>("", "key").expect("key"), "customer");
    let scope = relation_v2::relation_read_scope(&state.db, &Reader::System, &form, &form.key)
        .await
        .expect("reader")
        .expect("scope");
    assert_eq!(
        scope
            .count(&state.db, "r.values ? 'customer'", vec![])
            .await
            .expect("searchable values"),
        0
    );
    // A stored job still has its original rendered title and CSV, even in a title-only export.
    for columns in [json!([]), json!([{"key":"customer","label":"Customer"}])] {
        let mut result: ExportRecordsResponse=serde_json::from_value(json!({
            "form_id":id,"file_name":"orders.csv","format":"csv","columns":columns,
            "export_policy":{"scope":"all","view_id":null,"include_archived":false,"row_limit":1,"row_count":1,"truncated":false},
            "rows":[{"record_id":records[1],"title":"retired customer","values": if columns.as_array().is_some_and(Vec::is_empty) {json!({})} else {json!({"customer":"retired customer"})}}],
            "csv":"retired customer"
        })).expect("stored export");
        crate::routes::form::job_relations::export(&state, &form, &Reader::System, &mut result, false, true, "zh")
            .await
            .expect("readback");
        assert!(result.csv.as_deref().expect("CSV").starts_with("\u{feff}标题"));
        assert!(
            !serde_json::to_string(&result)
                .expect("wire response")
                .contains("retired customer")
        );
    }
    scratch.drop_self().await;
}
