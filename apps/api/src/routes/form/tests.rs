use super::attachments::attachment_claimed_object_keys;
use super::jobs::{
    AttachmentPackageArtifact, ensure_can_read_job_result, ensure_link_target_scope,
    import_records_request_from_uploaded_file, job_listing_owner_filter, summarize_job_result,
    write_attachment_package_artifact,
};
use super::records::{
    CHILD_AGGREGATE_COUNT_SQL, CHILD_AGGREGATE_DECIMAL_SQL, PARENT_REQUIRED_CHILD_TABLES_SQL,
    RECALCULATE_PARENT_RECORDS_SQL, required_child_table_would_be_emptied,
};
use super::{
    BusinessEventResponse, EventScope, ImportRecordsFileRequest, filter_event_response_values,
    owned_record_event_predicate, push_event_scope_filters, total_pages,
};
use crate::{
    error::ApiError,
    forms::attachment_package::{ZipEntry, attachment_package_artifact_key, build_stored_zip},
    services::object_storage::{test_object_storage, test_should_create_bucket},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

fn denied_fields(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|key| (*key).to_string()).collect()
}

fn policy_denying(keys: &[&str]) -> crate::forms::read_policy::RecordReadPolicy {
    crate::forms::read_policy::RecordReadPolicy::new(String::new(), denied_fields(keys), BTreeSet::new())
}

#[test]
fn event_values_lose_relation_snapshots_even_without_denied_fields() {
    let event = business_event(
        "form.record.created",
        json!({"record_id": "r1", "values": {"customer": {"record_id": "c1", "title": "Ada 9000"}, "name": "x"}}),
        json!({"type": "user"}),
    );
    let policy =
        crate::forms::read_policy::RecordReadPolicy::new(String::new(), BTreeSet::new(), denied_fields(&["customer"]));

    let filtered = filter_event_response_values(event, &policy);

    assert_eq!(
        filtered.payload.pointer("/values/customer"),
        Some(&json!({"record_id": "c1"}))
    );
    assert_eq!(filtered.payload.pointer("/values/name"), Some(&json!("x")));
}

fn view_with(config: Value, created_by: Option<Uuid>) -> super::ViewResponse {
    let now = platform::timestamp::Timestamp::now();
    super::ViewResponse {
        id: Uuid::new_v4(),
        workspace_id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        form_id: Uuid::new_v4(),
        key: "mine".to_string(),
        name: "Mine".to_string(),
        view_type: "grid".to_string(),
        config,
        created_by,
        archived_at: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn view_audience_defaults_to_shared() {
    assert_eq!(super::view_audience(&json!({})), super::ViewAudience::Shared);
    assert_eq!(
        super::view_audience(&json!({"visibility": "shared"})),
        super::ViewAudience::Shared
    );
    assert_eq!(
        super::view_audience(&json!({"visibility": "private"})),
        super::ViewAudience::Private
    );
}

#[test]
fn personal_views_need_only_form_view() {
    use super::{ViewAudience, view_write_action};
    assert_eq!(view_write_action(ViewAudience::Private, false), "form.view");
    assert_eq!(view_write_action(ViewAudience::Shared, false), "form.design");
    assert_eq!(view_write_action(ViewAudience::Shared, true), "form.design");
    assert_eq!(view_write_action(ViewAudience::Private, true), "form.design");
}

#[test]
fn private_views_cannot_be_default_or_bot_owned() {
    use super::{ViewAudience, ensure_private_view_shape};
    assert!(ensure_private_view_shape(ViewAudience::Private, false, false).is_ok());
    assert!(matches!(
        ensure_private_view_shape(ViewAudience::Private, true, false),
        Err(ApiError::BadRequest(_))
    ));
    assert!(matches!(
        ensure_private_view_shape(ViewAudience::Private, false, true),
        Err(ApiError::BadRequest(_))
    ));
    assert!(ensure_private_view_shape(ViewAudience::Shared, true, true).is_ok());
}

#[test]
fn a_private_view_is_readable_by_its_creator_only() {
    let owner = Uuid::new_v4();
    let other = Uuid::new_v4();
    let private = view_with(json!({"visibility": "private"}), Some(owner));
    assert!(super::ensure_view_readable(&private, owner, false).is_ok());
    assert!(matches!(
        super::ensure_view_readable(&private, other, false),
        Err(ApiError::NotFound(_))
    ));
    // A bot never owns a private view, even if its actor id were to collide.
    assert!(matches!(
        super::ensure_view_readable(&private, owner, true),
        Err(ApiError::NotFound(_))
    ));
    let orphaned = view_with(json!({"visibility": "private"}), None);
    assert!(super::ensure_view_readable(&orphaned, other, false).is_err());
    let shared = view_with(json!({"visibility": "shared"}), Some(owner));
    assert!(super::ensure_view_readable(&shared, other, false).is_ok());
    assert!(super::ensure_view_readable(&shared, other, true).is_ok());
}

#[test]
fn total_pages_keeps_full_i64_precision() {
    assert_eq!(total_pages(i64::MAX, 100), i64::MAX / 100 + 1);
    assert_eq!(total_pages(0, 100), 0);
}

fn parent_schema_with_child_table(required: bool) -> Value {
    json!({
        "fields": [
            {
                "field_id": "fld_line_items",
                "key": "line_items",
                "type": "child_table",
                "required": required
            },
            {"field_id": "fld_notes", "key": "notes", "type": "child_table"}
        ]
    })
}

#[test]
fn archiving_the_last_row_of_a_required_child_table_is_refused() {
    let schema = parent_schema_with_child_table(true);

    assert!(
        required_child_table_would_be_emptied(&schema, "line_items", 0).expect("a well formed schema must parse"),
        "the required child table would be left with no rows"
    );
}

#[test]
fn archiving_a_child_row_is_allowed_while_siblings_or_requiredness_remain_absent() {
    let required = parent_schema_with_child_table(true);
    let optional = parent_schema_with_child_table(false);

    // A sibling row keeps the constraint satisfied.
    assert!(!required_child_table_would_be_emptied(&required, "line_items", 1).expect("schema must parse"));
    // An optional child table may be emptied.
    assert!(!required_child_table_would_be_emptied(&optional, "line_items", 0).expect("schema must parse"));
    // A relation key that is not a required child table on this parent is none of our business.
    assert!(!required_child_table_would_be_emptied(&required, "notes", 0).expect("schema must parse"));
}

#[test]
fn the_required_child_table_query_counts_live_siblings_only() {
    // The guard must not count the record being archived, already archived rows, rows under a
    // different relation key, or rows belonging to a different parent.
    assert!(PARENT_REQUIRED_CHILD_TABLES_SQL.contains("sibling.id <> child.id"));
    assert!(PARENT_REQUIRED_CHILD_TABLES_SQL.contains("sibling.archived_at IS NULL"));
    assert!(PARENT_REQUIRED_CHILD_TABLES_SQL.contains("sibling_links.relation_key = links.relation_key"));
    assert!(PARENT_REQUIRED_CHILD_TABLES_SQL.contains("sibling_links.source_record_id = links.source_record_id"));
    // Tenancy: a forged link must not drag in another workspace's rows.
    assert!(PARENT_REQUIRED_CHILD_TABLES_SQL.contains("parent.workspace_id = child.workspace_id"));
    assert!(PARENT_REQUIRED_CHILD_TABLES_SQL.contains("sibling.workspace_id = parent.workspace_id"));
}

#[test]
fn rejects_record_link_targets_outside_the_source_tenant() {
    let workspace_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();

    assert!(ensure_link_target_scope(workspace_id, project_id, workspace_id, project_id).is_ok());
    assert!(matches!(
        ensure_link_target_scope(workspace_id, project_id, Uuid::new_v4(), project_id),
        Err(ApiError::NotFound(_))
    ));
    assert!(matches!(
        ensure_link_target_scope(workspace_id, project_id, workspace_id, Uuid::new_v4()),
        Err(ApiError::NotFound(_))
    ));
}

#[test]
fn child_aggregate_queries_stay_inside_the_parent_tenant() {
    for sql in [CHILD_AGGREGATE_COUNT_SQL, CHILD_AGGREGATE_DECIMAL_SQL] {
        assert!(
            sql.contains("child.workspace_id = $"),
            "missing workspace filter: {sql}"
        );
        assert!(sql.contains("child.project_id = $"), "missing project filter: {sql}");
    }
}

#[test]
fn record_link_joins_never_cast_a_record_id_to_text() {
    for sql in [
        CHILD_AGGREGATE_COUNT_SQL,
        CHILD_AGGREGATE_DECIMAL_SQL,
        RECALCULATE_PARENT_RECORDS_SQL,
    ] {
        assert!(
            !sql.contains("child.id::text"),
            "casting the record id to text drops the primary key index: {sql}"
        );
        assert!(
            sql.contains("child.id = links.target_id::uuid"),
            "child records must be joined on their uuid primary key: {sql}"
        );
        assert!(
            sql.contains("links.target_id ~ '^[0-9a-fA-F-]{36}$'"),
            "the uuid cast must stay guarded: {sql}"
        );
    }
}

#[test]
fn job_results_are_readable_only_by_their_creator_or_a_form_admin() {
    let creator = Uuid::new_v4();
    let other_member = Uuid::new_v4();

    assert!(ensure_can_read_job_result(Some(creator), creator, "member").is_ok());
    assert!(ensure_can_read_job_result(Some(creator), other_member, "admin").is_ok());
    assert!(ensure_can_read_job_result(Some(creator), other_member, "owner").is_ok());
    // A member bot is no longer exempt: it reads another principal's job no more than a person.
    assert!(matches!(
        ensure_can_read_job_result(Some(creator), other_member, "member"),
        Err(ApiError::NotFound(_))
    ));
    assert!(matches!(
        ensure_can_read_job_result(None, other_member, "member"),
        Err(ApiError::NotFound(_))
    ));
}

#[test]
fn job_listings_are_restricted_to_jobs_the_member_created() {
    let actor_id = Uuid::new_v4();
    let mut member_values: Vec<sea_orm::Value> = vec![Uuid::new_v4().into()];
    assert_eq!(
        job_listing_owner_filter(actor_id, "member", false, &mut member_values),
        " AND created_by = $2"
    );
    assert_eq!(member_values.len(), 2);

    let mut admin_values: Vec<sea_orm::Value> = vec![Uuid::new_v4().into()];
    assert!(job_listing_owner_filter(actor_id, "admin", false, &mut admin_values).is_empty());
    assert_eq!(admin_values.len(), 1);

    let mut bot_values: Vec<sea_orm::Value> = vec![Uuid::new_v4().into()];
    let bot_filter = job_listing_owner_filter(actor_id, "member", true, &mut bot_values);
    assert!(bot_filter.contains("created_by IS NULL"));
    assert!(bot_filter.contains("'actor_id' = ($2::uuid)::text"));
    assert_eq!(bot_values.len(), 2);
}

#[test]
fn job_listing_results_drop_bulk_export_payloads() {
    let summary = summarize_job_result(Some(json!({
        "form_id": "01234567-89ab-cdef-0123-456789abcdef",
        "file_name": "records.csv",
        "export_policy": {"row_count": 2, "truncated": false},
        "columns": [{"key": "salary"}],
        "rows": [{"values": {"salary": "9000"}}],
        "csv": "salary\n9000\n"
    })))
    .expect("completed jobs keep a summary");

    assert!(summary.get("rows").is_none());
    assert!(summary.get("csv").is_none());
    assert!(summary.get("columns").is_none());
    assert_eq!(summary.get("file_name").and_then(Value::as_str), Some("records.csv"));
    assert_eq!(summary.get("result_omitted").and_then(Value::as_bool), Some(true));
    assert!(summarize_job_result(None).is_none());

    let metadata_only =
        summarize_job_result(Some(json!({"file_name": "records.csv"}))).expect("completed jobs keep a summary");
    assert_eq!(
        metadata_only.get("result_omitted").and_then(Value::as_bool),
        Some(false)
    );
}

fn business_event(event_type: &str, payload: Value, source: Value) -> BusinessEventResponse {
    BusinessEventResponse {
        id: Uuid::new_v4(),
        workspace_id: Uuid::new_v4(),
        project_id: Some(Uuid::new_v4()),
        event_type: event_type.to_string(),
        aggregate_type: "form_record".to_string(),
        aggregate_id: Uuid::new_v4().to_string(),
        actor_id: None,
        source,
        payload,
        metadata: json!({"form_id": "f1", "values": {"salary": "9000"}}),
        correlation_id: None,
        causation_id: None,
        idempotency_key: None,
        created_at: platform::timestamp::Timestamp::now(),
    }
}

#[test]
fn event_responses_apply_field_level_read_permissions() {
    let event = business_event(
        "form.record.updated",
        json!({"record_id": "r1", "values": {"salary": "9000", "name": "Ada"}}),
        json!({"type": "user", "values": {"salary": "9000"}}),
    );

    let filtered = filter_event_response_values(event, &policy_denying(&["salary"]));

    assert!(filtered.payload.pointer("/values/salary").is_none());
    assert_eq!(
        filtered.payload.pointer("/values/name").and_then(Value::as_str),
        Some("Ada")
    );
    assert!(filtered.metadata.pointer("/values/salary").is_none());
    assert!(filtered.source.pointer("/values/salary").is_none());
}

#[test]
fn archived_record_events_do_not_leak_the_rendered_title() {
    let event = business_event(
        "form.record.archived",
        json!({"record_id": "r1", "title": "Ada earns 9000"}),
        json!({"type": "user"}),
    );

    let filtered = filter_event_response_values(event, &policy_denying(&["salary"]));

    assert!(filtered.payload.get("title").is_none());
    assert_eq!(filtered.payload.get("record_id").and_then(Value::as_str), Some("r1"));
}

#[test]
fn signature_audit_sources_do_not_leak_signature_values() {
    let event = business_event(
        "form.record.updated",
        json!({"record_id": "r1", "values": {"name": "Ada"}}),
        json!({
            "type": "user",
            "signature_media": {"entries": [{
                "field_key": "signature",
                "url": "/api/v1/uploads/signatures/signature-signature-1.png",
                "reason": "approved"
            }]}
        }),
    );

    let filtered = filter_event_response_values(event, &policy_denying(&["signature"]));

    assert!(filtered.source.get("signature_media").is_none());
    assert!(!filtered.source.to_string().contains("approved"));
}

#[test]
fn order_table_change_events_do_not_leak_top_level_field_values() {
    let event = business_event(
        "order.table_changed",
        json!({
            "record_id": "r1",
            "previous_table_id": "T1",
            "table_id": "T2",
            "values": {"table_id": "T2"}
        }),
        json!({"type": "system"}),
    );

    let filtered = filter_event_response_values(event, &policy_denying(&["table_id"]));

    assert!(filtered.payload.get("table_id").is_none());
    assert!(filtered.payload.get("previous_table_id").is_none());
    assert!(filtered.payload.pointer("/values/table_id").is_none());
}

#[test]
fn form_event_listings_are_restricted_to_records_the_member_owns() {
    let actor_id = Uuid::new_v4();
    let mut where_parts = Vec::new();
    let mut values = Vec::new();
    let mut idx = 1;

    push_event_scope_filters(
        EventScope::Form {
            project_id: Uuid::new_v4(),
            form_id: Uuid::new_v4(),
            owned_by: Some(actor_id),
        },
        &mut where_parts,
        &mut values,
        &mut idx,
    );

    assert_eq!(where_parts.len(), 3, "owned scope must add an ownership predicate");
    assert!(
        where_parts
            .iter()
            .any(|part| part.contains("owned_record.owner_principal = jsonb_build_object('kind','user','id',$4::uuid)"))
    );
    assert_eq!(values.len(), 4);
    assert_eq!(idx, 5);
}

#[test]
fn form_event_listings_stay_unfiltered_for_members_that_may_read_every_record() {
    let mut where_parts = Vec::new();
    let mut values = Vec::new();
    let mut idx = 1;

    push_event_scope_filters(
        EventScope::Form {
            project_id: Uuid::new_v4(),
            form_id: Uuid::new_v4(),
            owned_by: None,
        },
        &mut where_parts,
        &mut values,
        &mut idx,
    );

    assert_eq!(where_parts.len(), 2);
    assert!(!where_parts.iter().any(|part| part.contains("owned_record")));
    assert_eq!(values.len(), 2);
}

#[test]
fn owned_record_event_predicate_binds_the_expected_placeholders() {
    let predicate = owned_record_event_predicate(3, 4);

    assert!(predicate.contains("owned_record.form_id = $3"));
    assert!(predicate.contains("owned_record.owner_principal = jsonb_build_object('kind','user','id',$4::uuid)"));
    assert!(predicate.contains("metadata->>'record_id' IS NULL"));
    assert!(!predicate.contains("$FORM_ID"));
    assert!(!predicate.contains("$ACTOR_ID"));
}

#[test]
fn attachment_claims_cover_every_column_the_download_check_reads_back() {
    let claimed = attachment_claimed_object_keys(
        "form-records/r1/photo/1-photo.png",
        "/api/v1/uploads/victim-object.png",
        Some("/uploads/thumbnails/victim-thumb.png"),
    );

    assert!(claimed.contains("form-records/r1/photo/1-photo.png"));
    assert!(claimed.contains("victim-object.png"));
    assert!(claimed.contains("thumbnails/victim-thumb.png"));
}

#[test]
fn attachment_claims_ignore_external_urls() {
    let claimed = attachment_claimed_object_keys("storage/key.png", "https://cdn.example.com/key.png", None);

    assert_eq!(claimed.len(), 1);
    assert!(claimed.contains("storage/key.png"));
}

#[tokio::test]
#[ignore = "requires a reachable S3-compatible service such as MinIO and SYLVODE_TEST_CONFIG pointing at an s3 configuration file"]
async fn attachment_package_artifact_round_trips_against_minio_when_configured() {
    let storage = test_object_storage().expect("SYLVODE_TEST_CONFIG should describe the s3 backend");
    assert_eq!(storage.reference("acceptance/probe.zip").backend, "s3");
    if test_should_create_bucket() {
        storage
            .create_bucket_for_test()
            .await
            .expect("bucket create should succeed");
    }

    let job_id = Uuid::new_v4();
    let zip = build_stored_zip(&[
        ZipEntry {
            path: "manifest.json".to_string(),
            data: br#"{"bundle_format":"sylvode.form.attachments.package.v1","attachment_count":1}"#.to_vec(),
        },
        ZipEntry {
            path: "files/example.txt".to_string(),
            data: b"package artifact acceptance".to_vec(),
        },
    ])
    .expect("zip package should build");
    let package = AttachmentPackageArtifact {
        file_name: "minio_package_acceptance.zip".to_string(),
        zip: zip.clone(),
        attachment_count: 1,
        binary_file_count: 1,
    };

    let result = write_attachment_package_artifact(job_id, package)
        .await
        .expect("package artifact should write");
    assert_eq!(result["file_name"], "minio_package_acceptance.zip");
    assert_eq!(result["content_type"], "application/zip");
    assert_eq!(result["byte_size"], zip.len());
    assert_eq!(result["attachment_count"], 1);
    assert_eq!(result["binary_file_count"], 1);
    assert_eq!(
        result["download_url"],
        format!("/api/v1/form-attachment-package-jobs/{job_id}/download")
    );
    assert_eq!(result["artifact_storage"]["backend"], "s3");
    let stored_file_name = result["stored_file_name"]
        .as_str()
        .expect("stored file name should be recorded");
    let artifact_key = result["artifact_storage_key"]
        .as_str()
        .expect("artifact key should be recorded");
    assert_eq!(artifact_key, attachment_package_artifact_key(stored_file_name));
    assert_eq!(result["artifact_storage"]["key"], artifact_key);
    assert!(result["expires_at"].as_str().is_some());

    let stored = storage
        .get(artifact_key)
        .await
        .expect("package artifact should be readable from MinIO");
    assert_eq!(stored, zip);
    storage
        .delete(artifact_key)
        .await
        .expect("package artifact cleanup should succeed");
}

#[tokio::test]
#[ignore = "requires SYLVODE_TEST_DATABASE_URL and SYLVODE_TEST_CONFIG pointing at a reachable S3-compatible store"]
async fn import_file_artifact_round_trips_against_minio_when_configured() {
    let scratch = crate::scratch_or_skip!("minio_import");
    let storage = test_object_storage().expect("SYLVODE_TEST_CONFIG should describe the s3 backend");
    assert_eq!(storage.reference("acceptance/probe.csv").backend, "s3");
    if test_should_create_bucket() {
        storage
            .create_bucket_for_test()
            .await
            .expect("bucket create should succeed");
    }

    let file_name = format!("minio-import-{}.csv", Uuid::new_v4());
    let file_url = format!("/api/v1/uploads/{file_name}");
    let csv = b"title,sku_name,quantity\nFirst line,Apple,2\nSecond line,Banana,3\n";
    storage
        .put(&file_name, csv)
        .await
        .expect("import file upload should succeed");

    let state = crate::routes::context::tenant_fixture::state_for(scratch.db.clone());
    let tenant = crate::routes::context::tenant_fixture::seed_tenant(&state.db, "import").await;
    crate::routes::context::tenant_fixture::exec(
        &state.db,
        "INSERT INTO multipart_uploads (object_key, workspace_id, project_id, uploader_id, uploader_kind, size_bytes, content_type)
         VALUES ($1,$2,$3,$4,'user',$5,'text/csv; charset=utf-8')",
        vec![
            file_name.clone().into(),
            tenant.workspace_id.into(),
            tenant.project_id.into(),
            tenant.member_id.into(),
            i64::try_from(csv.len()).expect("small fixture").into(),
        ],
    )
    .await;
    let mut form = test_form_response(json!({
        "version": "sv.form.schema.v2",
        "fields": [
            {"field_id": "fld_sku_name_001", "key": "sku_name", "label": "SKU", "type": "text"},
            {"field_id": "fld_quantity_001", "key": "quantity", "label": "Quantity", "type": "number"}
        ]
    }));
    form.workspace_id = tenant.workspace_id;
    form.project_id = tenant.project_id;
    let request = import_records_request_from_uploaded_file(
        &state,
        &form,
        ImportRecordsFileRequest {
            file_url: Some(file_url.clone()),
            upload_url: None,
            mapping_template_id: None,
            idempotency_key: Some("minio-import-acceptance".to_string()),
        },
        tenant.member_id,
        "member",
        false,
    )
    .await
    .expect("import file should be read and parsed");

    assert_eq!(request.idempotency_key.as_deref(), Some("minio-import-acceptance"));
    assert_eq!(request.rows.len(), 2);
    assert_eq!(request.rows[0].row_number, Some(1));
    assert_eq!(request.rows[0].title.as_deref(), Some("First line"));
    assert_eq!(request.rows[0].values["sku_name"], "Apple");
    assert_eq!(request.rows[0].values["quantity"], "2");
    assert_eq!(request.rows[0].source.as_ref().unwrap()["origin"], "import_file");
    assert_eq!(request.rows[0].source.as_ref().unwrap()["file_url"], file_url);
    assert_eq!(request.rows[1].title.as_deref(), Some("Second line"));
    assert_eq!(request.rows[1].values["sku_name"], "Banana");

    storage
        .delete(&file_name)
        .await
        .expect("import artifact cleanup should succeed");
    scratch.drop_self().await;
}

fn test_form_response(schema: serde_json::Value) -> super::FormResponse {
    let now = platform::timestamp::Timestamp::now();
    super::FormResponse {
        id: Uuid::new_v4(),
        workspace_id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        key: "order_line".to_string(),
        name: "Order Line".to_string(),
        description: String::new(),
        icon: None,
        color: None,
        title_template: "{title}".to_string(),
        schema,
        detail_layout: json!({}),
        schema_version: 1,
        created_by: None,
        archived_at: None,
        created_at: now,
        updated_at: now,
    }
}
