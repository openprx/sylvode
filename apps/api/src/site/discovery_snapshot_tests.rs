#![cfg(test)]

use super::*;
use crate::routes::context::tenant_fixture::{exec, seed_tenant, state_for};
use axum::response::IntoResponse;
use sea_orm::DatabaseConnection;
use std::time::Duration;

#[tokio::test]
async fn b5_manifest_keeps_publication_and_binding_grants_in_one_snapshot() {
    let scratch = crate::scratch_or_skip!("b5_manifest_snapshot");
    let result = tokio::time::timeout(Duration::from_secs(30), check_discovery(&scratch.db)).await;
    scratch.drop_self().await;
    result.expect("discovery finishes within the deadline");
}

async fn check_discovery(db: &DatabaseConnection) {
    let tenant = seed_tenant(db, "a").await;
    let site = store::insert_site(
        db,
        store::NewSite {
            workspace_id: tenant.workspace_id,
            project_id: tenant.project_id,
            slug: "snapshot-shop",
            title: &json!({"en":"Shop"}),
            created_by: Some(tenant.member_id),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let site = store::set_status(db, site.id, "published").await.unwrap().unwrap();
    let form = Uuid::new_v4();
    exec(
        db,
        "INSERT INTO project_forms(id,workspace_id,project_id,key,name,schema)
              VALUES ($1,$2,$3,'items','Items',$4)",
        vec![
            form.into(),
            tenant.workspace_id.into(),
            tenant.project_id.into(),
            json!({"fields":[
                {"field_id":"fld_name","key":"name","type":"text"},
                {"field_id":"fld_notes","key":"notes","type":"text"},
                {"field_id":"fld_owner","key":"owner","type":"owner","owner_can":{"read":true}}
            ]})
            .into(),
        ],
    )
    .await;
    let grant = |scope: &str, field: &str| json!({"visitor":{"read":{"scope":scope,"fields":[field]}}});
    for (key, projection) in [("catalog", grant("public", "name")), ("preview", grant("own", "notes"))] {
        store::insert_binding(db, site.id, key, form, &projection)
            .await
            .unwrap()
            .unwrap();
    }

    let state = state_for(db.clone());
    let headers = HeaderMap::new();
    let (caller, snapshot) = Caller::read_snapshot(&state, site.clone(), &headers, "site.manifest.read")
        .await
        .unwrap();

    // Commit the draft and both projection changes after admission, before the manifest reads any bindings.
    let edit = db.begin().await.unwrap();
    store::set_status(&edit, site.id, "draft").await.unwrap().unwrap();
    for (key, projection) in [("catalog", grant("own", "name")), ("preview", grant("public", "notes"))] {
        store::replace_binding(&edit, site.id, key, form, &projection)
            .await
            .unwrap()
            .unwrap();
    }
    edit.commit().await.unwrap();

    let body = manifest_body(&snapshot, &caller).await.unwrap();
    snapshot.commit().await.unwrap();
    let bindings = body["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0]["key"], "catalog");
    assert_eq!(bindings[0]["visitor"]["read_fields"], json!(["name"]));

    // Even with the middleware's earlier site row, a new discovery snapshot sees the draft.
    let manifest = manifest(State(state.clone()), Extension(site.clone()), headers.clone()).await;
    assert_eq!(manifest.into_response().status(), StatusCode::NOT_FOUND);
    let fields = fields(
        State(state),
        Extension(site.clone()),
        headers,
        Path((site.slug, "preview".to_owned())),
    )
    .await;
    assert_eq!(fields.into_response().status(), StatusCode::NOT_FOUND);
}
