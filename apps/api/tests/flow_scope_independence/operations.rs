#[tokio::test]
#[allow(
    clippy::print_stderr,
    reason = "report the platform skip without a tracing subscriber"
)]
async fn pre_change_v1_browser_package_promotes_with_old_fingerprint_and_current_projection() {
    use api::flow::package_import::*;
    use serde_json::json;
    if !cfg!(target_os = "linux") {
        eprintln!("NOT EXECUTED: the import validates in the isolated worker, which requires Linux");
        return;
    }
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let workspace = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces(id,slug,name,created_by) VALUES($1,$2,'Package destination',$3)",
        vec![workspace.into(), workspace.to_string().into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')",
        vec![workspace.into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO flow_workspace_settings(workspace_id,flow_enabled) VALUES($1,true) ON CONFLICT (workspace_id) DO UPDATE SET flow_enabled = EXCLUDED.flow_enabled",
        vec![workspace.into()],
    ))
    .await
    .unwrap();
    scope::workspace_scope(db, workspace).await.unwrap();
    let path = std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/flow-v2/browser-package-v4"
    ));
    let bytes = std::fs::read(path.join("package.zip")).unwrap();
    let contract: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("contract.json")).unwrap()).unwrap();
    let principal = ImportPrincipal {
        id: owner,
        kind: "user".into(),
        role: "owner".into(),
    };
    let (artifact, hash, _) = upload_package_artifact(
        db,
        workspace,
        &principal,
        bytes,
        Some(contract.field("package_sha256").as_str().unwrap()),
        "old-browser-upload",
    )
    .await
    .unwrap();
    let preview = preview_package_import(
        db,
        &PreviewImportRequest {
            workspace_id: workspace,
            artifact_id: artifact,
            project_map: std::collections::BTreeMap::new(),
            external_reference_policy: ExternalReferencePolicy::Reject,
            conflict_policy: ConflictPolicy::RejectExisting,
            include_history: false,
            idempotency_key: "old-browser-preview".into(),
            principal: principal.clone(),
        },
    )
    .await
    .unwrap();
    let request = CommitImportRequest {
        workspace_id: workspace,
        preview_id: preview.preview_id,
        package_sha256: hash,
        mapping_hash: preview.mapping_hash,
        conflict_policy: ConflictPolicy::RejectExisting,
        confirm: true,
        idempotency_key: "old-browser-commit".into(),
        principal,
    };
    let report = commit_package_import(db, &request).await.unwrap();
    assert_eq!(
        commit_package_import(db, &request).await.unwrap().import_id,
        report.import_id
    );
    let target = *report.object_mapping.values().next().unwrap();
    let view = scope::object_view(db, target, owner).await.unwrap();
    assert!(view.field("semantic_content").to_string().contains("Browser 😀 prose"));
    assert!(
        view.field("semantic_content")
            .field("nodes")
            .as_object()
            .unwrap()
            .keys()
            .any(|id| id.starts_with("cid:"))
    );
    assert_eq!(
        *view.field("semantic_content").field("__flow_projection_model"),
        json!(api::flow::projection::PROJECTION_MODEL_VERSION)
    );
    assert_eq!(count(db, "workspaces").await, 1);
    scratch.close().await;
}

#[tokio::test]
async fn legacy_raw_typed_packages_refuse_and_explicit_scope_kind_selection_records_warnings() {
    use api::flow::{command, export};
    use serde_json::json;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let workspace = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces(id,slug,name,created_by) VALUES($1,$2,'Package kinds',$3)",
        vec![workspace.into(), workspace.to_string().into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')",
        vec![workspace.into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO flow_workspace_settings(workspace_id,flow_enabled) VALUES($1,true) ON CONFLICT (workspace_id) DO UPDATE SET flow_enabled = EXCLUDED.flow_enabled",
        vec![workspace.into()],
    ))
    .await
    .unwrap();
    scope::workspace_scope(db, workspace).await.unwrap();
    let state = test_state(db.clone());
    let create_input = |kind: &str| command::CreateObjectInput {
        workspace_id: workspace,
        credential: api::locks::WriteCredential::Session { user: owner, version: 0, expires_at: i64::MAX, session: None },
        object_type: kind.into(),
        project_id: None,
        parent_object_id: None,
        title: format!("{kind} export"),
        idempotency_key: format!("create-{kind}"),
        message: None,
        origin: api::flow::event_origin::CommandOrigin::first_request_from(api::flow::event_origin::EventSurface::Rest),
    };
    let page = command::create_object(&state, create_input("page"))
        .await
        .unwrap()
        .object
        .id;
    let collection=command::create_object_with_collection_schema(&state,create_input("collection"),json!({"initial_fields":[{"field_id":Uuid::new_v4(),"label":"Public field","field_type":"text","config":{},"index":0}]})).await.unwrap().object.id;
    let principal = export::ExportPrincipal {
        id: owner,
        kind: "user".into(),
        role: "owner".into(),
        workspace_export_capability: false,
    };
    let request = |scope, types, key: &str| export::CreateExportRequest {
        scope,
        object_types: types,
        format: "package".into(),
        at_seq: None,
        include_history: false,
        idempotency_key: key.into(),
        source_head: "d523d7c724b4122f7b83cb30e6614a36f51a1c65".into(),
        principal: principal.clone(),
    };
    for target in [
        export::ExportScope::Object(collection),
        export::ExportScope::Workspace {
            workspace_id: workspace,
            project_id: None,
        },
    ] {
        let err = export::create_package_export(db, &request(target, None, "typed-raw-refused"))
            .await
            .unwrap_err();
        assert!(format!("{err:?}").contains("typed_package_roundtrip_unsupported"));
    }
    assert_eq!(count(db, "flow_export_jobs").await, 0);
    let target = export::ExportScope::Workspace {
        workspace_id: workspace,
        project_id: None,
    };
    let first = export::create_package_export(
        db,
        &request(target, Some(vec!["page".into(), "navigator".into()]), "selected-kinds"),
    )
    .await
    .unwrap();
    assert_eq!(
        first.warnings,
        vec![
            "object_type_filter_applied:navigator,page",
            "object_types_omitted:collection"
        ]
    );
    let retry = export::create_package_export(
        db,
        &request(
            target,
            Some(vec!["navigator".into(), "page".into(), "page".into()]),
            "selected-kinds",
        ),
    )
    .await
    .unwrap();
    assert_eq!(retry.job_id, first.job_id);
    assert_eq!(retry.warnings, first.warnings);
    assert_eq!(
        export::get_package_export(db, first.job_id, &principal)
            .await
            .unwrap()
            .warnings,
        first.warnings
    );
    let (bytes, hash, _) = export::download_package_export(db, first.job_id, &principal)
        .await
        .unwrap();
    let verified = api::flow::package::verify_package(std::io::Cursor::new(bytes), Some(&hash)).unwrap();
    assert_eq!(verified.manifest.counts.objects, 1);
    assert_eq!(verified.manifest.source.root_object_ids, vec![page.to_string()]);
    assert_eq!(verified.manifest.warnings, first.warnings);
    let view = scope::object_view(db, collection, owner).await.unwrap();
    assert!(
        !view
            .field("supported_export_formats")
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "package")
    );
    assert!(
        export::create_package_export(db, &request(target, Some(vec!["page".into()]), "selected-kinds"))
            .await
            .is_err()
    );
    drop(state);
    scratch.close().await;
}

#[tokio::test]
async fn personal_import_transport_stages_real_archive_and_obeys_workflow_and_platform_admission() {
    use axum::{
        Json,
        extract::{Path, State},
        response::IntoResponse,
    };
    use base64::Engine;
    use serde_json::json;

    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let (scope, _) = scope::personal_home(db, owner).await.unwrap();
    let state = test_state(db.clone());
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET personal_package_imports=false WHERE singleton")
        .await
        .unwrap();
    let request = axum::http::Request::builder()
        .header("content-type", "application/json")
        .body(axum::body::Body::from(
            "invalid JSON must not be parsed while workflow is disabled",
        ))
        .unwrap();
    let err = api::routes::flow::post_flow_v2_import_artifact(
        State(state.clone()),
        test_claims(owner),
        None,
        Path(scope.id),
        request,
    )
    .await
    .unwrap_err();
    assert!(format!("{err:?}").contains("personal_package_imports_disabled"));
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET personal_package_imports=true WHERE singleton")
        .await
        .unwrap();
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/flow-v2/browser-package-v4/package.zip"
    ))
    .unwrap();
    let body = json!({"source":{"kind":"inline_base64","package_base64":base64::engine::general_purpose::STANDARD.encode(bytes)},"idempotency_key":"transport-upload"});
    let request = axum::http::Request::builder()
        .header("content-type", "application/json")
        .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let response = api::routes::flow::post_flow_v2_import_artifact(
        State(state.clone()),
        test_claims(owner),
        None,
        Path(scope.id),
        request,
    )
    .await
    .unwrap()
    .into_response();
    let artifact: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let artifact_id = Uuid::parse_str(artifact.field("data").field("artifact_id").as_str().unwrap()).unwrap();
    let preview=api::routes::flow::post_flow_v2_import_preview(State(state.clone()),test_claims(owner),None,Path(scope.id),Json(serde_json::from_value(json!({"artifact_id":artifact_id,"project_mapping":{},"external_reference_policy":"reject","conflict_policy":"reject_existing","include_history":false,"idempotency_key":"transport-preview"})).unwrap())).await.unwrap().into_response();
    let preview: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(preview.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let preview = &preview.field("data");
    assert_eq!(*preview.field("mapping").field("workspace_map"), json!({}));
    assert!(
        preview
            .field("manifest_summary")
            .field("source")
            .get("scope_id")
            .is_none()
    );
    let preview_id = Uuid::parse_str(preview.field("preview_id").as_str().unwrap()).unwrap();
    let outcome=api::routes::flow::post_flow_v2_import_commit(State(state.clone()),test_claims(owner),None,Path((scope.id,preview_id)),Json(serde_json::from_value(json!({"package_sha256":preview.field("package_sha256"),"mapping_hash":preview.field("mapping_hash"),"conflict_policy":"reject_existing","confirm":true,"idempotency_key":"transport-commit"})).unwrap())).await;
    #[cfg(not(target_os = "linux"))]
    {
        let err = outcome.unwrap_err();
        assert!(format!("{err:?}").contains("unsupported_platform"));
        assert_eq!(count(db, "flow_import_jobs").await, 0);
    }
    #[cfg(target_os = "linux")]
    {
        let response = outcome.unwrap().into_response();
        let receipt: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap();
        assert_eq!(*receipt.field("data").field("status"), "completed");
    }
    assert_eq!(count(db, "workspaces").await, 0);
    assert_eq!(count(db, "workspace_members").await, 0);
    drop(state);
    scratch.close().await;
}

#[tokio::test]
async fn personal_scope_export_selects_supported_kinds_excludes_root_and_preserves_history_members() {
    use collab_core::CollabEngine;
    use serde_json::json;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let (scope, roots) = scope::personal_home(db, owner).await.unwrap();
    let created = scope::create_personal(db, owner, create(scope.id, None, "scope-package-page"))
        .await
        .unwrap();
    let object = Uuid::parse_str(created.field("object").field("id").as_str().unwrap()).unwrap();
    let document = Uuid::parse_str(created.field("object").field("document_id").as_str().unwrap()).unwrap();
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET personal_scope_package_exports=false WHERE singleton")
        .await
        .unwrap();
    assert!(
        api::flow::scope_export::create_scope(
            db,
            scope.id,
            owner,
            false,
            "scope-export",
            Some(vec!["page".into(), "navigator".into()])
        )
        .await
        .is_err()
    );
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET personal_scope_package_exports=true WHERE singleton")
        .await
        .unwrap();
    // Coherent accepted-history fixture: real CRDT bytes/frontiers and event/dispatch transaction; no worker pass is claimed.
    let mut engine = api::flow::document::load_head_engine(db, document).await.unwrap();
    let before = engine.frontier().as_bytes().to_vec();
    engine.set_title("History final title").unwrap();
    let after = engine.frontier().as_bytes().to_vec();
    let update = engine
        .export_from(&collab_core::Frontier::from_bytes(before.clone()))
        .unwrap();
    let event = Uuid::new_v4();
    let update_id = Uuid::new_v4();
    let tx = db.begin().await.unwrap();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO business_events(id,workspace_id,source_scope_kind,source_flow_scope_id,event_type,aggregate_type,aggregate_id,actor_id,source,payload,metadata) VALUES($1,NULL,'flow',$2,'flow.content.accepted','flow_document',$3,$4,'{}',$5,'{}')",vec![event.into(),scope.id.into(),document.to_string().into(),owner.into(),json!({"object_id":object,"document_id":document,"accepted_seq":1}).into()])).await.unwrap();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO collab_updates(document_id,seq,update_id,content_hash,before_frontier,after_frontier,bytes,actor_id,origin_surface,origin_client_id,projection_seq,event_id) VALUES($1,1,$2,$3,$4,$5,$6,$7,'rest','history-fixture',1,$8)",vec![document.into(),update_id.into(),api::flow::collab::bootstrap::content_hash(&update).into(),before.into(),after.clone().into(),update.clone().into(),owner.into(),event.into()])).await.unwrap();
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE collab_documents SET head_seq=1,head_frontier=$2,update_count=1,byte_count=byte_count+$3 WHERE id=$1",
        vec![
            document.into(),
            after.clone().into(),
            i64::try_from(update.len()).unwrap().into(),
        ],
    ))
    .await
    .unwrap();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE flow_object_projections SET document_seq=1,document_frontier=$2,title='History final title',state=$3 WHERE object_id=$1",vec![object.into(),after.into(),api::flow::projection::state_json(&engine.semantic_snapshot().unwrap()).unwrap().into()])).await.unwrap();
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO event_dispatch(id,event_id,workspace_id,source_flow_scope_id,event_type,document_id,accepted_seq,max_attempts) VALUES($1,$2,NULL,$3,'flow.content.accepted',$4,1,3)",vec![Uuid::new_v4().into(),event.into(),scope.id.into(),document.into()])).await.unwrap();
    tx.commit().await.unwrap();
    let mut collection = create(scope.id, None, "scope-package-typed");
    collection.object_type = "collection".into();
    scope::create_personal(db, owner, collection).await.unwrap();
    let err = api::flow::scope_export::create_scope(db, scope.id, owner, true, "scope-all-refused", None)
        .await
        .unwrap_err();
    assert!(format!("{err:?}").contains("typed_package_roundtrip_unsupported"));
    let first = api::flow::scope_export::create_scope(
        db,
        scope.id,
        owner,
        true,
        "scope-export",
        Some(vec!["page".into(), "navigator".into()]),
    )
    .await
    .unwrap();
    assert!(first.get("object_id").is_none_or(serde_json::Value::is_null));
    assert_eq!(*first.field("scope_kind"), "scope");
    let job = Uuid::parse_str(first.field("job_id").as_str().unwrap()).unwrap();
    let (bytes, hash, _) = api::flow::scope_export::download(db, job, owner).await.unwrap();
    let verified = api::flow::package::verify_package(std::io::Cursor::new(bytes.clone()), Some(&hash)).unwrap();
    assert_eq!(verified.manifest.source.scope, "scope");
    assert_eq!(verified.manifest.counts.objects, 1);
    assert_eq!(verified.manifest.counts.updates, 1);
    assert!(verified.manifest.history.included);
    assert_eq!(verified.manifest.history.snapshot_history.as_deref(), Some("retained"));
    assert!(
        !verified
            .manifest
            .source
            .root_object_ids
            .contains(&roots.first().expect("fixture element").object_id.to_string())
    );
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut snapshot = Vec::new();
    std::io::Read::read_to_end(
        &mut archive.by_name(&format!("documents/{document}/snapshot.bin")).unwrap(),
        &mut snapshot,
    )
    .unwrap();
    let mut tail = Vec::new();
    std::io::Read::read_to_end(
        &mut archive.by_name(&format!("documents/{document}/updates/1.bin")).unwrap(),
        &mut tail,
    )
    .unwrap();
    let mut restored = collab_core::LoroCollabEngine::load(&snapshot).unwrap();
    assert_ne!(restored.title().unwrap(), "History final title");
    restored.import_update(&tail).unwrap();
    assert_eq!(restored.frontier(), engine.frontier());
    assert_eq!(restored.title().unwrap(), "History final title");
    assert!(
        first
            .field("warnings")
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "object_types_omitted:collection")
    );
    assert!(
        first
            .field("warnings")
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "non_content_history_events_omitted")
    );
    assert_eq!(
        api::flow::scope_export::create_scope(
            db,
            scope.id,
            owner,
            true,
            "scope-export",
            Some(vec!["navigator".into(), "page".into()])
        )
        .await
        .unwrap()
        .field("job_id"),
        first.field("job_id")
    );
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET personal_scope_package_exports=false WHERE singleton")
        .await
        .unwrap();
    assert_eq!(api::flow::scope_export::get(db, job, owner).await.unwrap().id, job);
    assert_eq!(count(db, "workspaces").await, 0);
    assert_eq!(count(db, "workspace_members").await, 0);
    scratch.close().await;
}

#[tokio::test]
async fn personal_forms_conversion_commits_native_target_with_scoped_job_and_replay() {
    use api::flow::{
        bridge,
        event_origin::{CommandOrigin, EventSurface},
    };
    use axum::{
        Json,
        extract::{Path, State},
        response::IntoResponse,
    };
    use serde_json::json;
    use tower::ServiceExt as _;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let (personal, _) = scope::personal_home(db, owner).await.unwrap();
    let created = scope::create_personal(db, owner, create(personal.id, None, "conversion-source"))
        .await
        .unwrap();
    let source = Uuid::parse_str(created.field("object").field("id").as_str().unwrap()).unwrap();
    let frontier = scope::object_view(db, source, owner)
        .await
        .unwrap()
        .field("frontier")
        .as_str()
        .unwrap()
        .to_owned();
    let workspace = Uuid::new_v4();
    let project = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces(id,slug,name,created_by) VALUES($1,$2,'Conversion destination',$3)",
        vec![workspace.into(), workspace.to_string().into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')",
        vec![workspace.into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO flow_workspace_settings(workspace_id,flow_enabled,bridge_enabled) VALUES($1,true,true) ON CONFLICT (workspace_id) DO UPDATE SET flow_enabled = EXCLUDED.flow_enabled, bridge_enabled = EXCLUDED.bridge_enabled",
        vec![workspace.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO projects(id,workspace_id,key,name,created_by) VALUES($1,$2,'CONV','Conversion destination',$3)",
        vec![project.into(), workspace.into(), owner.into()],
    ))
    .await
    .unwrap();
    let state = test_state(db.clone());
    let preview_input = || bridge::ScopeConversionPreviewInput {
        source_object_id: source,
        source_frontier: frontier.clone(),
        target_type: "form".into(),
        mapping: json!({"target_project_id":project,"key":"converted_scope","name":"Scoped form","schema":{"version":"sv.form.schema.v2","fields":[{"field_id":"portable_subject","key":"subject","label":"Subject","type":"text","required":true}]}}),
        idempotency_key: "conversion-preview".into(),
        destination_workspace_id: workspace,
        destination_project_id: Some(project),
    };
    // Default-on since 0106; switch it off to prove the refusal.
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET personal_forms_conversion=false WHERE singleton")
        .await
        .unwrap();
    assert!(
        bridge::preview_scope_conversion(&state, owner, preview_input())
            .await
            .is_err()
    );
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET personal_forms_conversion=true WHERE singleton")
        .await
        .unwrap();
    let mut invalid = preview_input();
    invalid.idempotency_key = "invalid-field-map".into();
    *invalid
        .mapping
        .pointer_mut("/schema/fields")
        .expect("fixture has schema fields") = json!([{"key":"broken","type":"missing-field-type"}]);
    assert!(bridge::preview_scope_conversion(&state, owner, invalid).await.is_err());
    let preview = bridge::preview_scope_conversion(&state, owner, preview_input())
        .await
        .unwrap();
    assert_eq!(
        bridge::preview_scope_conversion(&state, owner, preview_input())
            .await
            .unwrap()
            .preview_id,
        preview.preview_id
    );
    let commit_input = || bridge::ConversionCommitInput {
        preview_id: preview.preview_id,
        source_frontier: frontier.clone(),
        target_schema_version: 0,
        idempotency_key: "conversion-commit".into(),
        confirm: true,
    };
    let job = bridge::commit_scope_conversion(
        &state,
        owner,
        commit_input(),
        CommandOrigin::first_request_from(EventSurface::Rest),
    )
    .await
    .unwrap();
    assert_eq!(job.status, "completed");
    assert_eq!(job.created_target_ids.len(), 1);
    assert_eq!(
        bridge::commit_scope_conversion(
            &state,
            owner,
            commit_input(),
            CommandOrigin::first_request_from(EventSurface::Rest)
        )
        .await
        .unwrap()
        .job_id,
        job.job_id
    );
    assert_eq!(
        bridge::scope_conversion_status(&state, owner, job.job_id)
            .await
            .unwrap()
            .status,
        "completed"
    );
    let target = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT workspace_id,project_id,name FROM project_forms WHERE id=$1",
            vec![job.created_target_ids.first().copied().expect("fixture element").into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(target.try_get::<Uuid>("", "workspace_id").unwrap(), workspace);
    assert_eq!(target.try_get::<Uuid>("", "project_id").unwrap(), project);
    let form_id = *job.created_target_ids.first().unwrap();
    let token = platform::auth::JwtManager::new(state.cfg.jwt_secret.expose(), 900, 3600)
        .issue_access_token(&owner.to_string(), &format!("{owner}@example.test"))
        .unwrap();
    let submission = form_router::routes(&state)
        .with_state(state.clone())
        .oneshot(
            axum::http::Request::post(format!("/api/v1/forms/{form_id}/records"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    json!({
                        "values":{"subject":"Submitted from the converted Form"},
                        "idempotency_key":"converted-runtime-submit"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(submission.status().is_success());
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT values FROM form_records WHERE form_id=$1",
            vec![form_id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        *row.try_get::<serde_json::Value>("", "values")
            .unwrap()
            .pointer("/subject")
            .expect("response has /subject"),
        "Submitted from the converted Form"
    );
    let ownership = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT scope_id,workspace_id,request_key FROM flow_conversion_jobs WHERE id=$1",
            vec![job.job_id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ownership.try_get::<Uuid>("", "scope_id").unwrap(), personal.id);
    assert_eq!(
        ownership.try_get::<String>("", "request_key").unwrap(),
        "conversion-commit"
    );
    assert_eq!(count(db, "workspaces").await, 1);
    assert_eq!(count(db, "workspace_members").await, 1);
    let sources=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT count(*) AS n FROM business_events WHERE event_type LIKE 'flow.conversion.%' AND source_flow_scope_id=$1 AND workspace_id IS NULL",vec![personal.id.into()])).await.unwrap().unwrap().try_get::<i64>("","n").unwrap();
    assert_eq!(sources, 3);

    // A native Forms INSERT failure must leave no target/lineage; retry uses the same durable job.
    let mut failed_input = preview_input();
    failed_input.idempotency_key = "conversion-failure-preview".into();
    *failed_input.mapping.get_mut("key").expect("required fixture field") = json!("converted_retry");
    let failed_preview = bridge::preview_scope_conversion(&state, owner, failed_input)
        .await
        .unwrap();
    db.execute_unprepared("CREATE FUNCTION reject_scope_conversion_target() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.key='converted_retry' THEN RAISE EXCEPTION 'synthetic target failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_scope_conversion_target BEFORE INSERT ON project_forms FOR EACH ROW EXECUTE FUNCTION reject_scope_conversion_target()").await.unwrap();
    let failed_commit = bridge::ConversionCommitInput {
        preview_id: failed_preview.preview_id,
        source_frontier: frontier.clone(),
        target_schema_version: 0,
        idempotency_key: "conversion-failed-commit".into(),
        confirm: true,
    };
    assert!(
        bridge::commit_scope_conversion(
            &state,
            owner,
            failed_commit,
            CommandOrigin::first_request_from(EventSurface::Rest)
        )
        .await
        .is_err()
    );
    let failed = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id,status FROM flow_conversion_jobs WHERE preview_id=$1",
            vec![failed_preview.preview_id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    let failed_id = failed.try_get::<Uuid>("", "id").unwrap();
    assert_eq!(failed.try_get::<String>("", "status").unwrap(), "failed");
    assert_eq!(count(db, "project_forms").await, 1);
    assert_eq!(count(db, "flow_object_lineage").await, 1);
    db.execute_unprepared(
        "DROP TRIGGER reject_scope_conversion_target ON project_forms; DROP FUNCTION reject_scope_conversion_target()",
    )
    .await
    .unwrap();
    let retry = || bridge::ConversionRetryInput {
        confirm: true,
        idempotency_key: "conversion-retry".into(),
    };
    let retried = bridge::retry_scope_conversion(
        &state,
        owner,
        failed_id,
        retry(),
        CommandOrigin::first_request_from(EventSurface::Rest),
    )
    .await
    .unwrap();
    assert_eq!(retried.status, "completed");
    assert_eq!(retried.job_id, failed_id);
    assert_eq!(
        bridge::retry_scope_conversion(
            &state,
            owner,
            failed_id,
            retry(),
            CommandOrigin::first_request_from(EventSurface::Rest)
        )
        .await
        .unwrap()
        .created_target_ids,
        retried.created_target_ids
    );
    assert_eq!(count(db, "project_forms").await, 2);
    assert_eq!(count(db, "flow_object_lineage").await, 2);
    assert!(
        bridge::retry_scope_conversion(
            &state,
            owner,
            failed_id,
            bridge::ConversionRetryInput {
                confirm: true,
                idempotency_key: "conversion-commit".into()
            },
            CommandOrigin::first_request_from(EventSurface::Rest)
        )
        .await
        .is_err()
    );

    // The v2 transport preserves an explicit real destination.
    let route_preview=api::routes::flow::post_flow_v2_conversion_preview(State(state.clone()),test_claims(owner),None,Json(json!({"source_object_id":source,"source_frontier":frontier,"target_type":"form","mapping":{"key":"converted_route","name":"Route form","schema":{"version":"sv.form.schema.v2","fields":[]}},"destination_workspace_id":workspace,"destination_project_id":project,"idempotency_key":"route-preview"}))).await.unwrap();
    let route_preview: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(route_preview.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(*route_preview.field("code"), 0, "{route_preview}");
    let route_preview_id = Uuid::parse_str(route_preview.field("data").field("preview_id").as_str().unwrap()).unwrap();
    // The route has no auth middleware here, so present the session credential the
    // record-link database tests use. Bare claims are not a write credential.
    let route_job = api::middleware::write_credential::WriteCredential::Session {
        subject: owner.to_string(),
        version: 0,
        expires: None,
        session: uuid::Uuid::new_v4(),
    }
    .scope(api::routes::flow::post_flow_v2_conversion(
        State(state.clone()),
        test_claims(owner),
        None,
        Json(bridge::ConversionCommitInput {
            preview_id: route_preview_id,
            source_frontier: frontier.clone(),
            target_schema_version: 0,
            idempotency_key: "route-commit".into(),
            confirm: true,
        }),
    ))
    .await
    .unwrap();
    let route_job: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(route_job.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(*route_job.field("data").field("status"), "completed", "{route_job}");
    let route_job_id = Uuid::parse_str(route_job.field("data").field("job_id").as_str().unwrap()).unwrap();
    let status =
        api::routes::flow::get_flow_v2_conversion(State(state.clone()), test_claims(owner), None, Path(route_job_id))
            .await
            .unwrap()
            .into_response();
    assert_eq!(status.status(), axum::http::StatusCode::OK);
    // Simulate a process crash after a durable claim, without running another target creation.
    let mut abandoned_input = preview_input();
    abandoned_input.idempotency_key = "abandoned-preview".into();
    let abandoned = bridge::preview_scope_conversion(&state, owner, abandoned_input)
        .await
        .unwrap();
    let abandoned_id = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO flow_conversion_jobs(id,workspace_id,preview_id,actor_id,actor_kind,source_object_id,source_frontier,target_type,target_schema_version,status,idempotency_key,request_key,started_at) VALUES($1,$2,$3,$4,'user',$5,$6,'form',0,'started',$7,'abandoned-claim',now()-interval '2 hours')",vec![abandoned_id.into(),workspace.into(),abandoned.preview_id.into(),owner.into(),source.into(),frontier.into(),format!("scope:{}:abandoned-claim",personal.id).into()])).await.unwrap();
    assert_eq!(
        bridge::reap_stale_conversion_jobs(&state, time::Duration::hours(1))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        bridge::reap_stale_conversion_jobs(&state, time::Duration::hours(1))
            .await
            .unwrap(),
        0
    );
    let reaped = bridge::scope_conversion_status(&state, owner, abandoned_id)
        .await
        .unwrap();
    assert_eq!(reaped.status, "failed");
    assert_eq!(reaped.error_reason.as_deref(), Some(bridge::STALE_STARTED_REASON));
    assert_eq!(count(db, "project_forms").await, 3);
    scratch.close().await;
}

/// `cross_workspace_forms_conversion` (default on) gates converting a Page of one workspace into the
/// Forms of a workspace: the switch refuses with its typed reason, and with it on the preview,
/// commit, replay and status all work for a workspace source.
#[tokio::test]
async fn workspace_page_converts_into_another_workspace_forms_when_the_switch_is_on() {
    use api::flow::{
        bridge,
        event_origin::{CommandOrigin, EventSurface},
    };
    use serde_json::json;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let mut workspaces = Vec::new();
    for name in ["Conversion source workspace", "Conversion target workspace"] {
        let workspace = Uuid::new_v4();
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO workspaces(id,slug,name,created_by) VALUES($1,$2,$3,$4)",
            vec![
                workspace.into(),
                workspace.to_string().into(),
                name.into(),
                owner.into(),
            ],
        ))
        .await
        .unwrap();
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')",
            vec![workspace.into(), owner.into()],
        ))
        .await
        .unwrap();
        workspaces.push(workspace);
    }
    let [source_workspace, destination] = workspaces[..] else {
        panic!("two workspaces were created")
    };
    assert!(workspace_flow_enabled(db, source_workspace).await);
    assert!(workspace_flow_enabled(db, destination).await);
    let project = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO projects(id,workspace_id,key,name,created_by) VALUES($1,$2,'XCONV','Cross conversion',$3)",
        vec![project.into(), destination.into(), owner.into()],
    ))
    .await
    .unwrap();
    scope::workspace_scope(db, source_workspace).await.unwrap();
    let state = test_state(db.clone());
    let created = api::flow::command::create_object(
        &state,
        api::flow::command::CreateObjectInput {
            workspace_id: source_workspace,
            credential: api::locks::WriteCredential::Session { user: owner, version: 0, expires_at: i64::MAX, session: None },
            object_type: "page".into(),
            project_id: None,
            parent_object_id: None,
            title: "Workspace conversion source".into(),
            idempotency_key: "workspace-conversion-source".into(),
            message: None,
            origin: CommandOrigin::first_request_from(EventSurface::Rest),
        },
    )
    .await
    .unwrap();
    let source = created.object.id;
    let frontier = scope::object_view(db, source, owner)
        .await
        .unwrap()
        .field("frontier")
        .as_str()
        .unwrap()
        .to_owned();
    let preview_input = |key: &str| bridge::ScopeConversionPreviewInput {
        source_object_id: source,
        source_frontier: frontier.clone(),
        target_type: "form".into(),
        mapping: json!({"target_project_id":project,"key":"converted_workspace","name":"Workspace form","schema":{"version":"sv.form.schema.v2","fields":[{"field_id":"portable_subject","key":"subject","label":"Subject","type":"text","required":true}]}}),
        idempotency_key: key.into(),
        destination_workspace_id: destination,
        destination_project_id: Some(project),
    };
    assert!(
        scope::capabilities(db).await.unwrap().cross_workspace_forms_conversion,
        "workspace Forms conversion is on by default"
    );
    db.execute_unprepared(
        "UPDATE flow_runtime_capabilities SET cross_workspace_forms_conversion=false WHERE singleton",
    )
    .await
    .unwrap();
    let refused = bridge::preview_scope_conversion(&state, owner, preview_input("workspace-conversion-off"))
        .await
        .unwrap_err();
    assert!(format!("{refused:?}").contains("scope_forms_conversion_disabled"));
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET cross_workspace_forms_conversion=true WHERE singleton")
        .await
        .unwrap();
    let preview = bridge::preview_scope_conversion(&state, owner, preview_input("workspace-conversion-preview"))
        .await
        .unwrap();
    let commit_input = || bridge::ConversionCommitInput {
        preview_id: preview.preview_id,
        source_frontier: frontier.clone(),
        target_schema_version: 0,
        idempotency_key: "workspace-conversion-commit".into(),
        confirm: true,
    };
    let job = bridge::commit_scope_conversion(
        &state,
        owner,
        commit_input(),
        CommandOrigin::first_request_from(EventSurface::Rest),
    )
    .await
    .unwrap();
    assert_eq!(job.status, "completed");
    assert_eq!(job.created_target_ids.len(), 1);
    assert_eq!(
        bridge::commit_scope_conversion(
            &state,
            owner,
            commit_input(),
            CommandOrigin::first_request_from(EventSurface::Rest)
        )
        .await
        .unwrap()
        .job_id,
        job.job_id
    );
    assert_eq!(
        bridge::scope_conversion_status(&state, owner, job.job_id)
            .await
            .unwrap()
            .status,
        "completed"
    );
    let target = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT workspace_id,project_id FROM project_forms WHERE id=$1",
            vec![job.created_target_ids.first().copied().expect("one target").into()],
        ))
        .await
        .unwrap()
        .expect("the converted form exists");
    assert_eq!(target.try_get::<Uuid>("", "workspace_id").unwrap(), destination);
    assert_eq!(target.try_get::<Uuid>("", "project_id").unwrap(), project);
    drop(state);
    scratch.close().await;
}

#[tokio::test]
async fn retention_skips_nonleaf_and_destination_deletion_preserves_personal_source() {
    use axum::{
        extract::{Path, State},
        response::IntoResponse,
    };
    use serde_json::json;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let (personal, _) = scope::personal_home(db, owner).await.unwrap();
    let parent = scope::create_personal(db, owner, create(personal.id, None, "retention-parent"))
        .await
        .unwrap();
    let parent = Uuid::parse_str(parent.field("object").field("id").as_str().unwrap()).unwrap();
    let child = scope::create_personal(db, owner, create(personal.id, Some(parent), "active-child"))
        .await
        .unwrap();
    let child = Uuid::parse_str(child.field("object").field("id").as_str().unwrap()).unwrap();
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE flow_objects SET lifecycle_status='archived',archived_at=now()-interval '40 days',permanent_cleanup_after=now()-interval '1 day' WHERE id=$1",vec![parent.into()])).await.unwrap();
    assert!(
        !api::flow::scope_purge::retention_leaf(db, parent, platform::timestamp::Timestamp::now())
            .await
            .unwrap()
    );
    assert!(scope::object_view(db, child, owner).await.is_ok());
    let leaf = scope::create_personal(db, owner, create(personal.id, None, "expired-leaf"))
        .await
        .unwrap();
    let leaf = Uuid::parse_str(leaf.field("object").field("id").as_str().unwrap()).unwrap();
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE flow_objects SET lifecycle_status='archived',archived_at=now()-interval '40 days',permanent_cleanup_after=now()-interval '1 day' WHERE id=$1",vec![leaf.into()])).await.unwrap();
    assert!(
        api::flow::scope_purge::retention_leaf(db, leaf, platform::timestamp::Timestamp::now())
            .await
            .unwrap()
    );
    assert!(
        !api::flow::scope_purge::retention_leaf(db, leaf, platform::timestamp::Timestamp::now())
            .await
            .unwrap()
    );
    let workspace = Uuid::new_v4();
    let project = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces(id,slug,name,created_by) VALUES($1,$2,'Disposable destination',$3)",
        vec![workspace.into(), workspace.to_string().into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')",
        vec![workspace.into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO flow_workspace_settings(workspace_id,flow_enabled) VALUES($1,true) ON CONFLICT (workspace_id) DO UPDATE SET flow_enabled = EXCLUDED.flow_enabled",
        vec![workspace.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO projects(id,workspace_id,key,name,created_by) VALUES($1,$2,'DEST','Destination',$3)",
        vec![project.into(), workspace.into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO flow_mounts(source_object_id,destination_workspace_id,destination_project_id,grant_level,created_by) VALUES($1,$2,$3,'view',$4)",vec![child.into(),workspace.into(),project.into(),owner.into()])).await.unwrap();
    let before = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authz_revision FROM flow_scope_settings WHERE scope_id=$1",
            vec![personal.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "authz_revision")
        .unwrap();
    let state = test_state(db.clone());
    let deleted = api::routes::workspace::delete_workspace(State(state), test_claims(owner), Path(workspace))
        .await
        .unwrap()
        .into_response();
    assert_eq!(deleted.status(), axum::http::StatusCode::OK);
    assert_eq!(count(db, "flow_mounts").await, 0);
    assert_eq!(count(db, "workspaces").await, 0);
    let source = scope::object_view(db, child, owner).await.unwrap();
    assert_eq!(*source.field("scope_id"), json!(personal.id));
    let after = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authz_revision FROM flow_scope_settings WHERE scope_id=$1",
            vec![personal.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "authz_revision")
        .unwrap();
    assert_eq!(after, before + 1);
    scratch.close().await;
}

#[tokio::test]
async fn scoped_maintenance_jobs_keep_real_ownership_and_use_shared_compaction_and_quarantine() {
    use api::flow::scope_operations as ops;
    use serde_json::json;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let (personal, _) = scope::personal_home(db, owner).await.unwrap();
    let created = scope::create_personal(db, owner, create(personal.id, None, "ops-source"))
        .await
        .unwrap();
    let object = Uuid::parse_str(created.field("object").field("id").as_str().unwrap()).unwrap();
    let input = |operation: &str, key: &str, dry_run: bool| ops::EnqueueInput {
        operation: operation.into(),
        expected_head_seq: 0,
        dry_run,
        idempotency_key: key.into(),
        confirm_quarantine: !dry_run,
    };
    let queued = ops::enqueue(db, object, owner, input("compact", "compact-plan", true))
        .await
        .unwrap();
    let operation = Uuid::parse_str(queued.field("operation_id").as_str().unwrap()).unwrap();
    assert_eq!(
        ops::enqueue(db, object, owner, input("compact", "compact-plan", true))
            .await
            .unwrap(),
        queued
    );
    assert_eq!(ops::run_compaction_jobs(db, 2).await.unwrap(), 1);
    assert_eq!(
        ops::status(db, personal.id, owner, operation)
            .await
            .unwrap()
            .field("status"),
        "completed"
    );
    let compact = ops::enqueue(db, object, owner, input("compact", "compact-execute", false))
        .await
        .unwrap();
    assert_eq!(ops::run_compaction_jobs(db, 2).await.unwrap(), 1);
    let compact_id = Uuid::parse_str(compact.field("operation_id").as_str().unwrap()).unwrap();
    assert_eq!(
        ops::status(db, personal.id, owner, compact_id)
            .await
            .unwrap()
            .field("result")
            .field("head_seq"),
        0
    );
    let document = Uuid::parse_str(queued.field("document_id").as_str().unwrap()).unwrap();
    let finding = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO flow_integrity_records(id,workspace_id,kind,subject_kind,subject_id,detected_by) VALUES($1,NULL,'synthetic_finding','collab_document',$2,'developer-fixture')",vec![finding.into(),document.to_string().into()])).await.unwrap();
    let preview = ops::enqueue(db, object, owner, input("repair_quarantine", "quarantine-plan", true))
        .await
        .unwrap();
    assert_eq!(ops::run_quarantine_jobs(db, 2).await.unwrap(), 1);
    let preview_id = Uuid::parse_str(preview.field("operation_id").as_str().unwrap()).unwrap();
    assert_eq!(
        ops::status(db, personal.id, owner, preview_id)
            .await
            .unwrap()
            .field("result")
            .field("integrity_record_count"),
        1
    );
    assert_eq!(
        ops::health(db, personal.id, owner)
            .await
            .unwrap()
            .field("open_integrity_records"),
        1
    );
    let mut unconfirmed = input("repair_quarantine", "quarantine-unconfirmed", false);
    unconfirmed.confirm_quarantine = false;
    assert!(ops::enqueue(db, object, owner, unconfirmed).await.is_err());
    let repaired = ops::enqueue(
        db,
        object,
        owner,
        input("repair_quarantine", "quarantine-execute", false),
    )
    .await
    .unwrap();
    assert_eq!(ops::run_quarantine_jobs(db, 2).await.unwrap(), 1);
    let repair_id = Uuid::parse_str(repaired.field("operation_id").as_str().unwrap()).unwrap();
    assert_eq!(
        ops::status(db, personal.id, owner, repair_id)
            .await
            .unwrap()
            .field("status"),
        "completed"
    );
    assert_eq!(
        ops::health(db, personal.id, owner)
            .await
            .unwrap()
            .field("open_integrity_records"),
        0
    );
    assert_eq!(ops::run_quarantine_jobs(db, 2).await.unwrap(), 0);
    assert!(
        ops::enqueue(db, object, owner, input("compact", "quarantine-execute", false))
            .await
            .is_err()
    );
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT workspace_id,owner_flow_scope_id,scope_id FROM flow_operation_runs WHERE id=$1",
            vec![operation.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<Option<Uuid>>("", "workspace_id").unwrap(), None);
    assert_eq!(row.try_get::<Uuid>("", "owner_flow_scope_id").unwrap(), personal.id);
    assert_eq!(row.try_get::<Uuid>("", "scope_id").unwrap(), document);
    let old = api::flow::operations::document_scope(db, document).await.unwrap_err();
    assert_eq!(old.kind(), api::error::ApiErrorKind::UnsupportedProtocol);
    let health = ops::health(db, personal.id, owner).await.unwrap();
    assert_eq!(*health.field("queue_depth"), 0);
    assert_eq!(*health.field("scope_id"), json!(personal.id));
    assert_eq!(count(db, "workspaces").await, 0);
    assert_eq!(count(db, "workspace_members").await, 0);
    // Replay the latest operation ownership migration against populated scoped rows.
    db.execute_unprepared(include_str!(
        "../../../../migrations/0091_flow_operation_scope_ownership.sql"
    ))
    .await
    .unwrap();
    assert_eq!(
        ops::status(db, personal.id, owner, operation)
            .await
            .unwrap()
            .field("status"),
        "completed"
    );
    let diagnostic = api::routes::flow::get_flow_v2_collab_diagnostics(
        axum::extract::State(test_state(db.clone())),
        test_claims(owner),
        None,
        axum::extract::Path(object),
        axum::extract::Query(serde_json::from_value(json!({"include_sizes":true})).unwrap()),
    )
    .await
    .unwrap();
    let diagnostic: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(diagnostic.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(*diagnostic.field("data").field("scope_id"), json!(personal.id));
    assert_eq!(*diagnostic.field("data").field("document_id"), json!(document));
    assert_eq!(
        diagnostic.field("data").field("format_version").as_str(),
        Some("loro-1")
    );
    assert!(
        api::routes::flow::get_flow_v2_collab_diagnostics(
            axum::extract::State(test_state(db.clone())),
            test_claims(owner),
            None,
            axum::extract::Path(object),
            axum::extract::Query(serde_json::from_value(json!({"include_sizes":false})).unwrap())
        )
        .await
        .is_err()
    );
    scratch.close().await;
}

async fn read_navigator_fixture(
    state: platform::app::AppState,
    owner: Uuid,
    scope: Uuid,
    params: serde_json::Value,
) -> serde_json::Value {
    use axum::response::IntoResponse;
    let response = api::routes::flow::get_flow_v2_navigator(
        axum::extract::State(state),
        test_claims(owner),
        None,
        axum::extract::Path(scope),
        axum::extract::Query(serde_json::from_value(params).unwrap()),
    )
    .await
    .unwrap()
    .into_response();
    serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn navigator_honors_depth_and_archived_options_without_silent_truncation() {
    use axum::extract::{Path, Query, State};
    use serde_json::json;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let (personal, _) = scope::personal_home(db, owner).await.unwrap();
    let parent = scope::create_personal(db, owner, create(personal.id, None, "nav-parent"))
        .await
        .unwrap();
    let parent = Uuid::parse_str(parent.field("object").field("id").as_str().unwrap()).unwrap();
    let child = scope::create_personal(db, owner, create(personal.id, Some(parent), "nav-child"))
        .await
        .unwrap();
    let child = Uuid::parse_str(child.field("object").field("id").as_str().unwrap()).unwrap();
    let state = test_state(db.clone());

    let shallow = read_navigator_fixture(state.clone(), owner, personal.id, json!({"depth":1})).await;
    assert_eq!(
        shallow.field("data").field("nodes").as_array().unwrap().len(),
        1,
        "{shallow}"
    );
    let deep = read_navigator_fixture(state.clone(), owner, personal.id, json!({"depth":2})).await;
    assert_eq!(deep.field("data").field("nodes").as_array().unwrap().len(), 2, "{deep}");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE flow_objects SET lifecycle_status='archived',archived_at=now() WHERE id=$1",
        vec![child.into()],
    ))
    .await
    .unwrap();
    assert_eq!(
        read_navigator_fixture(state.clone(), owner, personal.id, json!({"depth":2}))
            .await
            .field("data")
            .field("nodes")
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        read_navigator_fixture(
            state.clone(),
            owner,
            personal.id,
            json!({"depth":2,"include_archived":true})
        )
        .await
        .field("data")
        .field("nodes")
        .as_array()
        .unwrap()
        .len(),
        2
    );
    for params in [
        json!({"depth":0}),
        json!({"depth":21}),
        json!({"cursor":"ignored-before"}),
    ] {
        assert!(
            api::routes::flow::get_flow_v2_navigator(
                State(state.clone()),
                test_claims(owner),
                None,
                Path(personal.id),
                Query(serde_json::from_value(params).unwrap())
            )
            .await
            .is_err()
        );
    }
    scratch.close().await;
}

#[tokio::test]
async fn stale_model_two_navigator_refreshes_from_order_map_without_mutation() {
    use axum::{
        extract::{Path, Query, State},
        response::IntoResponse,
    };
    use collab_core::CollabEngine;
    use serde_json::{Value, json};
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let (personal, _) = scope::personal_home(db, owner).await.unwrap();
    let mut request = create(personal.id, None, "old-map-projection");
    request.object_type = "navigator".into();
    let created = scope::create_personal(db, owner, request).await.unwrap();
    let object = created
        .field("object")
        .field("id")
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let doc = scope::object_view(db, object, owner)
        .await
        .unwrap()
        .field("document_id")
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let bytes =
        include_bytes!("../../../../frontend/tests/fixtures/flow-navigator-order/browser-reedit.snapshot").to_vec();
    let engine = collab_core::LoroCollabEngine::load(&bytes).unwrap();
    let current = engine.semantic_snapshot().unwrap();
    let node = "33333333-3333-4333-8333-333333333333";
    // A stored projection from before the navigator order map was applied: the node keeps its
    // tree position instead of the order key of the map.
    let mut old = serde_json::to_value(&current).unwrap();
    *old.pointer_mut(&format!("/nodes/{node}/order_key"))
        .expect("the node has an order key") = json!("00000002");
    old.as_object_mut()
        .expect("fixture object")
        .insert("__flow_projection_model".into(), json!(2));
    assert_eq!(current.nodes.get(node).unwrap().order_key, "9");
    assert_ne!(old.field("nodes").field(node).field("order_key").as_str(), Some("9"));
    let frontier = engine.frontier().as_bytes().to_vec();
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE collab_documents SET snapshot=$2,snapshot_checksum=$3,snapshot_frontier=$4,head_frontier=$4 WHERE id=$1",vec![doc.into(),bytes.clone().into(),api::flow::collab::bootstrap::content_hash(&bytes).into(),frontier.clone().into()])).await.unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE flow_object_projections SET state=$2,document_frontier=$3 WHERE object_id=$1",
        vec![object.into(), old.clone().into(), frontier.into()],
    ))
    .await
    .unwrap();
    let response = api::routes::flow::get_flow_v2_object(
        State(test_state(db.clone())),
        test_claims(owner),
        None,
        Path(object),
        Query(serde_json::from_value(json!({})).unwrap()),
    )
    .await
    .unwrap()
    .into_response();
    let response: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(
        response
            .field("data")
            .field("semantic_content")
            .field("nodes")
            .field(node)
            .field("order_key")
            .as_str(),
        Some("9")
    );
    assert_eq!(
        *response
            .field("data")
            .field("semantic_content")
            .field("__flow_projection_model"),
        json!(api::flow::projection::PROJECTION_MODEL_VERSION)
    );
    assert_eq!(*response.field("data").field("scope_id"), json!(personal.id));
    assert!(
        !response
            .field("data")
            .field("supported_export_formats")
            .as_array()
            .expect("fixture formats")
            .iter()
            .any(|format| format == "package")
    );
    let rejected = api::flow::scope_export::create(db, object, owner, "package", None, false, "known-inner-reference")
        .await
        .expect_err("reference remapping is not implemented");
    assert_eq!(rejected.kind(), api::error::ApiErrorKind::UnsupportedFormat);
    assert_eq!(count(db, "flow_export_jobs").await, 0);
    assert_eq!(count(db, "flow_import_jobs").await, 0);
    let retained=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT d.snapshot,p.state FROM collab_documents d JOIN flow_object_projections p ON p.object_id=d.object_id WHERE d.id=$1",vec![doc.into()])).await.unwrap().unwrap();
    assert_eq!(retained.try_get::<Vec<u8>>("", "snapshot").unwrap(), bytes);
    assert_eq!(retained.try_get::<Value>("", "state").unwrap(), old);
    assert_eq!(count(db, "collab_updates").await, 0);
    assert_eq!(count(db, "workspaces").await, 0);
    assert_eq!(count(db, "workspace_members").await, 0);
    scratch.close().await;
}

#[tokio::test]
async fn real_mount_permission_changes_and_revocation_fence_existing_readers() {
    use api::flow::scope_mounts::{self, ChangeMountInput, MountInput};
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let source_owner = user(db).await;
    let member = user(db).await;
    let target_admin = user(db).await;
    let outsider = user(db).await;
    let (personal, _) = scope::personal_home(db, source_owner).await.unwrap();
    let created = scope::create_personal(db, source_owner, create(personal.id, None, "mount-change-page"))
        .await
        .unwrap();
    let object = Uuid::parse_str(created.field("object").field("id").as_str().unwrap()).unwrap();
    let workspace = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces(id,slug,name,created_by) VALUES($1,$2,'Mount target',$3)",
        vec![workspace.into(), workspace.to_string().into(), source_owner.into()],
    ))
    .await
    .unwrap();
    for (actor, role) in [(source_owner, "owner"), (member, "member"), (target_admin, "admin")] {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,$3)",
            vec![workspace.into(), actor.into(), role.into()],
        ))
        .await
        .unwrap();
    }
    db.execute_unprepared("UPDATE flow_runtime_capabilities SET external_mounts=true")
        .await
        .unwrap();
    let mount = scope_mounts::create(
        db,
        source_owner,
        object,
        MountInput {
            destination_workspace_id: workspace,
            destination_project_id: None,
            level: "edit".into(),
            idempotency_key: "mount-new".into(),
        },
    )
    .await
    .unwrap();
    let edit = scope::authorize(db, object, member, PermissionLevel::Edit)
        .await
        .unwrap();
    assert!(scope::object_view(db, object, member).await.is_ok());
    assert!(scope::object_view(db, object, outsider).await.is_err());
    let change = |key: &str| ChangeMountInput {
        expected_level: "edit".into(),
        level: "view".into(),
        idempotency_key: key.into(),
    };
    assert!(
        scope_mounts::change(db, target_admin, object, mount.id, change("forbidden"))
            .await
            .is_err()
    );
    let changed = scope_mounts::change(db, source_owner, object, mount.id, change("mount-change"))
        .await
        .unwrap();
    assert_eq!(changed.level, "view");
    assert_eq!(
        scope_mounts::change(db, source_owner, object, mount.id, change("mount-change"))
            .await
            .unwrap()
            .id,
        mount.id
    );
    assert!(
        scope_mounts::change(db, source_owner, object, mount.id, change("stale-level"))
            .await
            .is_err()
    );
    assert!(!scope::proof_current(db, &edit).await.unwrap());
    assert!(
        scope::authorize(db, object, member, PermissionLevel::Edit)
            .await
            .is_err()
    );
    let read = scope::authorize(db, object, member, PermissionLevel::View)
        .await
        .unwrap();
    api::routes::member::remove_member(
        axum::extract::State(test_state(db.clone())),
        test_claims(target_admin),
        None,
        axum::extract::Path((workspace, member)),
    )
    .await
    .unwrap();
    assert!(!scope::proof_current(db, &read).await.unwrap());
    assert!(scope::object_view(db, object, member).await.is_err());
    scope_mounts::remove(db, target_admin, object, mount.id).await.unwrap();
    scope_mounts::remove(db, target_admin, object, mount.id).await.unwrap();
    assert!(scope::object_view(db, object, target_admin).await.is_err());
    assert!(scope::object_view(db, object, source_owner).await.is_ok());
    scratch.close().await;
}

#[tokio::test]
async fn typed_names_in_personal_comments_become_mentions_with_people_to_show() {
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let owner = user(db).await;
    let commenter = user(db).await;
    for (id, name) in [(owner, "Olive Owner"), (commenter, "Cass Commenter")] {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE users SET name=$2 WHERE id=$1",
            vec![id.into(), name.into()],
        ))
        .await
        .unwrap();
    }
    let (scope, _) = scope::personal_home(db, owner).await.unwrap();
    let created = scope::create_personal(db, owner, create(scope.id, None, "typed-mention-page"))
        .await
        .unwrap();
    let object = Uuid::parse_str(created.field("object").field("id").as_str().unwrap()).unwrap();
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres,"INSERT INTO flow_object_grants(scope_id,workspace_id,object_id,principal_kind,principal_id,level,granted_by) VALUES($1,NULL,$2,'user',$3,'comment',$4)",vec![scope.id.into(),object.into(),commenter.into(),owner.into()])).await.unwrap();
    let new = |body: &str| api::flow::comments::NewComment {
        body: body.into(),
        block_id: None,
        parent_id: None,
        mentions: vec![],
    };
    // The owner is named by typing; nothing was picked.
    let comment = api::flow::scope_social::create_comment(db, object, commenter, new("over to @olive owner"), None)
        .await
        .unwrap();
    let shown = serde_json::to_value(&comment).unwrap();
    assert_eq!(
        shown.pointer("/mentions"),
        Some(
            &serde_json::json!([{"id": owner, "name": "Olive Owner", "label": "Olive Owner", "is_bot": false, "state": "active"}])
        ),
        "{shown}"
    );
    assert_eq!(
        shown.pointer("/author"),
        Some(&serde_json::json!({"id": commenter, "name": "Cass Commenter", "is_bot": false, "state": "active"}))
    );
    let note = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT user_id, content FROM notifications".to_string(),
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(note.try_get::<Uuid>("", "user_id").unwrap(), owner);
    assert_eq!(
        note.try_get::<String>("", "content").unwrap(),
        "mentioned_by:Cass Commenter"
    );
    // Stored as {id, label}; a rename shows in the list, the label stays.
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE users SET name='Olive Renamed' WHERE id=$1",
        vec![owner.into()],
    ))
    .await
    .unwrap();
    let listed = serde_json::to_value(api::flow::comments::list_comments(db, object).await.unwrap()).unwrap();
    assert_eq!(
        listed.pointer("/items/0/mentions/0/name"),
        Some(&serde_json::json!("Olive Renamed")),
        "{listed}"
    );
    let stored: serde_json::Value = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT mentions FROM flow_comments".to_string(),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "mentions")
        .unwrap();
    assert_eq!(stored, serde_json::json!([{"id": owner, "label": "Olive Owner"}]));
    // Someone who is not enabled is shown as removed, still with the name that is known.
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE users SET is_active=false WHERE id=$1",
        vec![owner.into()],
    ))
    .await
    .unwrap();
    let listed = serde_json::to_value(api::flow::comments::list_comments(db, object).await.unwrap()).unwrap();
    assert_eq!(
        listed.pointer("/items/0/mentions/0/state"),
        Some(&serde_json::json!("removed")),
        "{listed}"
    );
    // An unknown name mentions nobody; an edit without a list keeps what was mentioned.
    let edited =
        api::flow::scope_social::update_comment(db, object, comment.id, commenter, "no names here", None, None)
            .await
            .unwrap();
    assert_eq!(edited.mentions.len(), 1);
    scratch.close().await;
}

// ---- workspace bots on the scope-native routes ----

struct BotWorld {
    workspace: Uuid,
    owner: Uuid,
    project_a: Uuid,
    project_b: Uuid,
}

async fn bot_world(db: &DatabaseConnection) -> BotWorld {
    let owner = user(db).await;
    let workspace = Uuid::new_v4();
    let (project_a, project_b) = (Uuid::new_v4(), Uuid::new_v4());
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces(id,slug,name,created_by) VALUES($1,$2,'Bot world',$3)",
        vec![workspace.into(), workspace.to_string().into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')",
        vec![workspace.into(), owner.into()],
    ))
    .await
    .unwrap();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO flow_workspace_settings(workspace_id,flow_enabled) VALUES($1,true) ON CONFLICT (workspace_id) DO UPDATE SET flow_enabled = EXCLUDED.flow_enabled",
        vec![workspace.into()],
    ))
    .await
    .unwrap();
    for (id, key) in [(project_a, "BWA"), (project_b, "BWB")] {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO projects(id,workspace_id,key,name) VALUES($1,$2,$3,'Bot world project')",
            vec![id.into(), workspace.into(), key.into()],
        ))
        .await
        .unwrap();
    }
    BotWorld {
        workspace,
        owner,
        project_a,
        project_b,
    }
}

/// A bot as `bots::create` makes it: a bot user, its seat and its token row.
async fn seed_bot(
    db: &DatabaseConnection,
    world: &BotWorld,
    seat_role: &str,
    permissions: &[&str],
    project_scope: &str,
    grants: &[(Uuid, &str)],
) -> Uuid {
    let bot = user(db).await;
    for (sql, values) in [
        ("UPDATE users SET entity_type='bot' WHERE id=$1", vec![bot.into()]),
        (
            "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,$3)",
            vec![world.workspace.into(), bot.into(), seat_role.into()],
        ),
        (
            "INSERT INTO workspace_bots(id,workspace_id,name,token_hash,token_prefix,permissions,transport_surface,created_by,is_active,project_scope,default_project_level) \
             VALUES($1,$2,'flow bot',$3,'svb_test',$4::jsonb,'rest',$5,true,$6,'none')",
            vec![
                bot.into(),
                world.workspace.into(),
                format!("hash-{bot}").into(),
                serde_json::json!(permissions).to_string().into(),
                world.owner.into(),
                project_scope.into(),
            ],
        ),
    ] {
        db.execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
            .await
            .unwrap();
    }
    for (project, level) in grants {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO bot_project_grants(bot_id,project_id,level,granted_by) VALUES($1,$2,$3,$4)",
            vec![bot.into(), (*project).into(), (*level).into(), world.owner.into()],
        ))
        .await
        .unwrap();
    }
    bot
}

async fn seed_page(db: &DatabaseConnection, world: &BotWorld, project: Option<Uuid>) -> Uuid {
    use api::flow::repository as repo;
    let root = repo::ensure_navigator_root(db, world.workspace, project).await.unwrap();
    let object = Uuid::new_v4();
    let engine = collab_core::LoroCollabEngine::new_empty(1);
    repo::insert_flow_object(
        db,
        &repo::NewFlowObject {
            id: object,
            workspace_id: world.workspace,
            project_id: project,
            object_type: "page".into(),
            parent_id: Some(root),
            created_by: Some(world.owner),
            governance_metadata: serde_json::json!({}),
        },
    )
    .await
    .unwrap();
    repo::insert_collab_document(
        db,
        &repo::NewCollabDocument {
            id: Uuid::new_v4(),
            object_id: object,
            format_version: "loro-1".into(),
            snapshot: engine.export_snapshot().unwrap(),
            frontier: engine.frontier().as_bytes().to_vec(),
        },
    )
    .await
    .unwrap();
    repo::insert_projection(
        db,
        &repo::NewProjection {
            object_id: object,
            document_seq: 0,
            document_frontier: engine.frontier().as_bytes().to_vec(),
            title: "Bot page".into(),
            state: serde_json::json!({"nodes":{}}),
            plain_text: String::new(),
        },
    )
    .await
    .unwrap();
    object
}

fn bot_context(bot: Uuid, workspace: Uuid, permissions: &[&str]) -> api::middleware::bot_auth::BotAuthContext {
    api::middleware::bot_auth::BotAuthContext {
        bot_id: bot,
        workspace_id: workspace,
        permissions: permissions.iter().map(|p| (*p).to_string()).collect(),
        surface: api::flow::event_origin::EventSurface::Rest,
        tool_name: None,
        request_id: Uuid::new_v4(),
    }
}

async fn body_of(response: axum::response::Response) -> (axum::http::StatusCode, serde_json::Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn a_workspace_bot_is_judged_as_a_bot_with_the_role_of_its_token() {
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let world = bot_world(db).await;
    let page = seed_page(db, &world, None).await;
    let human_admin = user(db).await;
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'admin')",
        vec![world.workspace.into(), human_admin.into()],
    ))
    .await
    .unwrap();
    // A page that cuts its parent's grants and carries none of its own: only the human
    // administrator's rescue reaches it.
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE flow_objects SET inherit_from_parent=false WHERE id=$1",
        vec![page.into()],
    ))
    .await
    .unwrap();
    let admin_bot = seed_bot(db, &world, "admin", &["admin"], "workspace", &[]).await;
    assert!(
        scope::authorize(db, page, human_admin, PermissionLevel::View)
            .await
            .is_ok(),
        "the administrator's rescue belongs to people"
    );
    assert!(
        scope::authorize(db, page, admin_bot, PermissionLevel::View)
            .await
            .is_err(),
        "an administrator bot does not get the human rescue behind an authorization boundary"
    );
    scratch.close().await;
}

/// Case (a): a bot made with `admin`, then limited to projects, is a plain member in the scope-native
/// authorization too, whatever its seat still says: it cannot publish a page.
#[tokio::test]
async fn a_bot_switched_to_project_scope_cannot_publish_a_page_even_with_a_stale_admin_seat() {
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let world = bot_world(db).await;
    let page = seed_page(db, &world, Some(world.project_a)).await;
    let limited = seed_bot(
        db,
        &world,
        "admin",
        &["admin"],
        "projects",
        &[(world.project_a, "write")],
    )
    .await;
    let whole = seed_bot(db, &world, "admin", &["admin"], "workspace", &[]).await;

    assert!(scope::authorize(db, page, limited, PermissionLevel::Edit).await.is_ok());
    assert!(
        scope::authorize(db, page, limited, PermissionLevel::FullAccess)
            .await
            .is_err(),
        "a project-scoped bot is never an administrator"
    );
    let refused = api::flow::scope_shares::create(db, page, limited, None).await;
    assert!(refused.is_err(), "a project-scoped bot published a page: {refused:?}");
    let count: i64 = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT count(*) AS n FROM flow_share_links".to_string(),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "n")
        .unwrap();
    assert_eq!(count, 0);

    // The control: the same token without the project scope is the administrator it says it is.
    assert!(
        scope::authorize(db, page, whole, PermissionLevel::FullAccess)
            .await
            .is_ok()
    );
    assert!(api::flow::scope_shares::create(db, page, whole, None).await.is_ok());
    scratch.close().await;
}

/// Case (b): the seat of a bot never decides its role, and an owner cannot edit it.
#[tokio::test]
async fn a_membership_row_never_decides_a_bots_role_and_an_owner_cannot_edit_it() {
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let world = bot_world(db).await;
    let page = seed_page(db, &world, None).await;
    let bot = seed_bot(db, &world, "member", &["write"], "workspace", &[]).await;

    let promoted = api::routes::member::update_member_role(
        axum::extract::State(test_state(db.clone())),
        test_claims(world.owner),
        None,
        axum::extract::Path((world.workspace, bot)),
        axum::Json(api::routes::member::UpdateMemberRoleRequest {
            role: "admin".to_string(),
        }),
    )
    .await;
    let Err(error) = promoted else {
        panic!("an owner promoted a bot through the member route")
    };
    assert_eq!(error.kind(), api::error::ApiErrorKind::Forbidden, "{error:?}");
    let seat: String = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT role FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
            vec![world.workspace.into(), bot.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "role")
        .unwrap();
    assert_eq!(seat, "member");

    // Even a seat that says admin leaves the role to the token.
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE workspace_members SET role='admin' WHERE workspace_id=$1 AND user_id=$2",
        vec![world.workspace.into(), bot.into()],
    ))
    .await
    .unwrap();
    assert!(scope::authorize(db, page, bot, PermissionLevel::Edit).await.is_ok());
    assert!(
        scope::authorize(db, page, bot, PermissionLevel::FullAccess)
            .await
            .is_err(),
        "the Flow role of a bot follows its token, not its seat"
    );
    scratch.close().await;
}

/// Switching a bot to project scope also brings its seat down, so no reader of the seat sees a stale
/// administrator.
#[tokio::test]
async fn switching_a_bot_to_project_scope_brings_its_seat_down() {
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let world = bot_world(db).await;
    let bot = seed_bot(db, &world, "admin", &["admin"], "workspace", &[]).await;
    let request: api::routes::bot::ProjectAccess = serde_json::from_value(serde_json::json!({
        "project_scope": "projects", "default_level": "none", "grants": [{"project_id": world.project_a, "level": "write"}]
    }))
    .unwrap();
    api::routes::bot::put_project_access(
        axum::extract::State(test_state(db.clone())),
        test_claims(world.owner),
        None,
        axum::extract::Path((world.workspace, bot)),
        axum::Json(request),
    )
    .await
    .map_err(|e| format!("{e:?}"))
    .unwrap();
    let seat: String = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT role FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
            vec![world.workspace.into(), bot.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "role")
        .unwrap();
    assert_eq!(seat, "member");
    scratch.close().await;
}

/// F1: a bot limited to projects learns the navigator roots of its readable projects only.
#[tokio::test]
async fn the_workspace_scope_lists_only_the_roots_a_limited_bot_can_read() {
    use axum::response::IntoResponse as _;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let world = bot_world(db).await;
    for project in [Some(world.project_a), Some(world.project_b), None] {
        api::flow::repository::ensure_navigator_root(db, world.workspace, project)
            .await
            .unwrap();
    }
    let limited = seed_bot(
        db,
        &world,
        "member",
        &["write"],
        "projects",
        &[(world.project_a, "read")],
    )
    .await;
    let whole = seed_bot(db, &world, "member", &["write"], "workspace", &[]).await;
    let roots = |bot: Uuid, permissions: &'static [&'static str]| {
        let state = test_state(db.clone());
        let workspace = world.workspace;
        async move {
            let response = api::routes::flow::get_flow_v2_workspace_scope(
                axum::extract::State(state),
                test_claims(bot),
                Some(axum::Extension(bot_context(bot, workspace, permissions))),
                axum::extract::Path(workspace),
            )
            .await
            .unwrap()
            .into_response();
            let (_, body) = body_of(response).await;
            body["data"]["roots"]
                .as_array()
                .unwrap()
                .iter()
                .map(|root| root["project_id"].as_str().map(str::to_string))
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        roots(limited, &["write"]).await,
        vec![Some(world.project_a.to_string())]
    );
    assert_eq!(roots(whole, &["write"]).await.len(), 3);
    scratch.close().await;
}

/// F2: for a bot, a personal object and a missing one answer alike, and so do the scope of another
/// workspace and a missing scope.
#[tokio::test]
async fn a_bot_cannot_tell_a_personal_or_foreign_target_from_a_missing_one() {
    use axum::response::IntoResponse as _;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let world = bot_world(db).await;
    let other = bot_world(db).await;
    let bot = seed_bot(db, &world, "member", &["write"], "workspace", &[]).await;
    let personal_owner = user(db).await;
    let (home, _) = scope::personal_home(db, personal_owner).await.unwrap();
    let personal = scope::create_personal(db, personal_owner, create(home.id, None, "oracle-page"))
        .await
        .unwrap();
    let personal_object = Uuid::parse_str(personal.field("object").field("id").as_str().unwrap()).unwrap();
    let foreign_scope = scope::workspace_scope(db, other.workspace).await.unwrap().id;
    let context = || Some(axum::Extension(bot_context(bot, world.workspace, &["write"])));
    let object_answer = |object: Uuid| {
        let state = test_state(db.clone());
        async move {
            let result = api::routes::flow::get_flow_v2_object(
                axum::extract::State(state),
                test_claims(bot),
                context(),
                axum::extract::Path(object),
                axum::extract::Query(api::routes::flow::GetFlowObjectQuery {
                    at_seq: None,
                    render: None,
                }),
            )
            .await;
            body_of(match result {
                Ok(ok) => ok.into_response(),
                Err(err) => err.into_response(),
            })
            .await
        }
    };
    let personal_answer = object_answer(personal_object).await;
    let missing_answer = object_answer(Uuid::new_v4()).await;
    assert_eq!(personal_answer, missing_answer, "a personal object is distinguishable");
    assert_eq!(personal_answer.1["error_code"], "not_found", "{personal_answer:?}");

    let scope_answer = |scope_id: Uuid| {
        let state = test_state(db.clone());
        async move {
            let result = api::routes::flow::get_flow_v2_objects(
                axum::extract::State(state),
                test_claims(bot),
                context(),
                axum::extract::Path(scope_id),
                axum::extract::Query(api::routes::flow::ScopeListQuery::default()),
            )
            .await;
            body_of(match result {
                Ok(ok) => ok.into_response(),
                Err(err) => err.into_response(),
            })
            .await
        }
    };
    let foreign_answer = scope_answer(foreign_scope).await;
    let absent_answer = scope_answer(Uuid::new_v4()).await;
    assert_eq!(
        foreign_answer, absent_answer,
        "another workspace's scope is distinguishable"
    );
    assert_eq!(foreign_answer.1["error_code"], "not_found", "{foreign_answer:?}");
    scratch.close().await;
}

/// F4: the bot that made a scope-native export reads its status, and only that bot (or its owner).
#[tokio::test]
async fn the_bot_that_made_an_export_reads_its_status_and_nobody_else_does() {
    use axum::response::IntoResponse as _;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let world = bot_world(db).await;
    let page = seed_page(db, &world, Some(world.project_a)).await;
    let maker = seed_bot(db, &world, "member", &["write"], "workspace", &[]).await;
    let other = seed_bot(db, &world, "member", &["write"], "workspace", &[]).await;
    let scope = scope::workspace_scope(db, world.workspace).await.unwrap();
    let revision = scope::revision(db, scope.id).await.unwrap();
    let job = Uuid::new_v4();
    // A record export is the scope-native kind of a workspace job: it carries the record fingerprint.
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO flow_export_jobs(id,workspace_id,scope_id,object_id,scope_kind,format,include_history,actor_kind,actor_id,idempotency_key,request_hash,status,source_authz_revision,artifact_schema_revisions) \
         VALUES($1,$2,$3,$4,'object','json',false,'user',$5,'bot-export-key','hash','running',$6,$7::jsonb)",
        vec![
            job.into(),
            world.workspace.into(),
            scope.id.into(),
            page.into(),
            maker.into(),
            revision.into(),
            serde_json::json!([{"record_context_version": 1, "record_id": page, "schema_fingerprint": "fixture"}])
                .to_string()
                .into(),
        ],
    ))
    .await
    .unwrap();
    let status = |bot: Uuid| {
        let state = test_state(db.clone());
        let workspace = world.workspace;
        async move {
            let result = api::routes::flow::get_flow_v2_export(
                axum::extract::State(state),
                test_claims(bot),
                Some(axum::Extension(bot_context(bot, workspace, &["write"]))),
                axum::extract::Path(job),
            )
            .await;
            body_of(match result {
                Ok(ok) => ok.into_response(),
                Err(err) => err.into_response(),
            })
            .await
        }
    };
    // The maker is judged by the job itself (here its fixture record policy), not refused as a bot.
    let made = status(maker).await;
    assert_ne!(
        made.1["error_code"], "unsupported_protocol",
        "a bot was refused the status of its own export: {made:?}"
    );
    assert_ne!(
        made.1["error_code"], "not_found",
        "the maker did not find its export: {made:?}"
    );
    let stranger = status(other).await;
    assert_eq!(
        stranger.1["error_code"], "not_found",
        "another bot read the export: {stranger:?}"
    );
    scratch.close().await;
}

/// F3: the receipt of a workspace export points at the route that exists.
#[tokio::test]
async fn a_workspace_export_receipt_names_the_v2_artifact_route() {
    use axum::response::IntoResponse as _;
    let scratch = Scratch::new().await;
    let db = &scratch.db;
    let world = bot_world(db).await;
    seed_page(db, &world, None).await;
    let created = api::routes::flow::post_flow_workspace_export(
        axum::extract::State(test_state(db.clone())),
        test_claims(world.owner),
        None,
        axum::extract::Path(world.workspace),
        axum::Json(
            serde_json::from_value(serde_json::json!({
                "format": "package", "include_history": false, "idempotency_key": "receipt-key"
            }))
            .unwrap(),
        ),
    )
    .await
    .map_err(|e| format!("{e:?}"))
    .unwrap()
    .into_response();
    let (_, created) = body_of(created).await;
    let job = Uuid::parse_str(created["data"]["job_id"].as_str().expect("job id")).unwrap();
    let read = api::routes::flow::get_flow_v2_export(
        axum::extract::State(test_state(db.clone())),
        test_claims(world.owner),
        None,
        axum::extract::Path(job),
    )
    .await
    .map_err(|e| format!("{e:?}"))
    .unwrap()
    .into_response();
    let (_, read) = body_of(read).await;
    assert_eq!(
        read["data"]["download_url"],
        format!("/api/v2/flow/exports/{job}/artifact"),
        "{read}"
    );
    scratch.close().await;
}
