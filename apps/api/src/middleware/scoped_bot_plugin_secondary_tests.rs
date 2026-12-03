//! Project and workspace plugin installations through the real authentication and handlers.
#![cfg(test)]

use std::sync::Arc;

use axum::{body::Body, http::Request, middleware::from_fn_with_state, routing::get};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use tower::ServiceExt;

use super::*;
use crate::catalogue::{Invoker, Principal, by_route};
use crate::entities::workspace_member::WorkspaceRole;
use crate::extensions::InternalCall;
use crate::extensions::install::{live, store};
use crate::routes::context::tenant_fixture::{seed_tenant, seed_work_item};

const PACKAGE_KEY: &str = "qa/secondary-scope";
const BY_IDENTIFIER: &str = "/api/v1/issues/by-identifier/{identifier}";

fn plugin_app(db: &DatabaseConnection) -> Router {
    let state = state_for(db.clone());
    // Extend the same real-handler router used by the scoped-bot secondary tests.
    app(db).merge(
        Router::new()
            .route(
                "/api/v2/flow/objects/{object_id}/work-items",
                get(crate::routes::flow::get_flow_v2_work_items)
                    .route_layer(from_fn_with_state(state.clone(), bot_or_user_auth_middleware)),
            )
            .route(
                BY_IDENTIFIER,
                get(crate::routes::issue::get_issue_by_identifier)
                    .route_layer(from_fn_with_state(state.clone(), bot_or_user_auth_middleware)),
            )
            .with_state(state),
    )
}

async fn seed_installation(s: &Scene, project: Option<Uuid>, package: Uuid, requested: &[String]) -> Uuid {
    let db = &s.c.w.state.db;
    let owner = s.c.w.owner;
    let installation = store::insert_installation(db, s.workspace, project, PACKAGE_KEY, "user", owner)
        .await
        .expect("pending installation");
    let generation = Uuid::new_v4();
    exec(
        db,
        "INSERT INTO installation_generations (id, installation_id, generation, package_row_id, status, \
         requested_capabilities, requested_by_kind, requested_by, reviewed_by, reviewed_at, request_digest) \
         VALUES ($1, $2, 1, $3, 'approved', $4, 'user', $5, $5, now(), '')",
        vec![
            generation.into(),
            installation.id.into(),
            package.into(),
            requested.to_vec().into(),
            owner.into(),
        ],
    )
    .await;
    exec(
        db,
        "INSERT INTO installation_grants (generation_id, capability, plugin_ops_digest, granted_by) \
         SELECT $1, id, plugin_ops_digest, $2 FROM capability_ids WHERE id = ANY($3)",
        vec![generation.into(), owner.into(), requested.to_vec().into()],
    )
    .await;
    exec(
        db,
        "UPDATE installations SET status = 'active', active_generation = 1 WHERE id = $1",
        vec![installation.id.into()],
    )
    .await;
    installation.id
}

/// Two installations of the same package with identical grants, differing only in project scope.
async fn plugin_installations(s: &Scene, capabilities: &[&str]) -> [(Option<Uuid>, Uuid); 2] {
    let db = &s.c.w.state.db;
    let publisher = Uuid::new_v4();
    let package = Uuid::new_v4();
    exec(
        db,
        "INSERT INTO publisher_keys (id, workspace_id, publisher, key_id, public_key) \
         VALUES ($1, $2, 'qa', 'ed25519:' || repeat('1', 32), decode(repeat('01', 32), 'hex'))",
        vec![publisher.into(), s.workspace.into()],
    )
    .await;
    let digest = sv_package::sha256_digest(&[0]);
    exec(
        db,
        "INSERT INTO package_blobs (blob_digest, size, bytes) VALUES ($1, 1, decode('00', 'hex'))",
        vec![digest.clone().into()],
    )
    .await;
    exec(
        db,
        "INSERT INTO packages (id, workspace_id, digest, blob_digest, package_key, version, kind, \
         publisher_key_id, manifest, files, custom_code, tier, created_by) \
         VALUES ($1, $2, $3, $3, $4, '1.0.0', 'plugin', $5, '{}', '[]', true, 'private', $6)",
        vec![
            package.into(),
            s.workspace.into(),
            digest.into(),
            PACKAGE_KEY.into(),
            publisher.into(),
            s.c.w.owner.into(),
        ],
    )
    .await;
    let entries = crate::catalogue::entries().copied().collect::<Vec<_>>();
    for cap in crate::catalogue::boot::capability_ids(&entries) {
        if capabilities.contains(&cap.id) {
            exec(
                db,
                "INSERT INTO capability_ids (id, risk, plugin_exposed, plugin_ops_digest) VALUES ($1, $2, $3, $4)",
                vec![
                    cap.id.into(),
                    cap.risk.as_str().into(),
                    cap.plugin_exposed.into(),
                    cap.plugin_ops_digest.into(),
                ],
            )
            .await;
        }
    }
    let requested = capabilities.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    let project = Some(s.p1);
    [
        (project, seed_installation(s, project, package, &requested).await),
        (None, seed_installation(s, None, package, &requested).await),
    ]
}

/// A host dispatch after grant loading. The internal extension is server-only; the normal
/// authentication branch rechecks the operation, target, live user and secondary cover.
async fn plugin_call(
    s: &Scene,
    installation_id: Uuid,
    method: &str,
    pattern: &str,
    path: &str,
    body: Option<Value>,
) -> Value {
    let entry = by_route(method, pattern).expect("catalogued operation");
    let installation = live::load(&s.c.w.state.db, installation_id)
        .await
        .expect("active installation")
        .view;
    assert!(
        installation
            .grants
            .iter()
            .any(|grant| grant.capability == entry.capability()),
        "missing grant for {}",
        entry.op
    );
    let generation = installation.generation;
    let version = live::actor_session(&s.c.w.state.db, s.c.w.owner, None, 0)
        .await
        .expect("actor session query")
        .expect("active actor");
    let call = InternalCall {
        op: entry.op,
        principal: Arc::new(Principal::Plugin {
            invoker: Invoker::User {
                user_id: s.c.w.owner,
                workspace_id: s.workspace,
                role: WorkspaceRole::Owner,
            },
            installation,
        }),
        actor: s.c.w.owner,
        session_version: version,
        sid: None,
        exp: 0,
        installation_id,
        generation,
        depth: 1,
        request_id: Uuid::new_v4(),
    };
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .extension(call)
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .expect("internal request");
    let response = plugin_app(&s.c.w.state.db)
        .oneshot(request)
        .await
        .expect("handler answer");
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("bounded body");
    serde_json::from_slice(&bytes).expect("API envelope")
}

fn denied(answer: &Value) {
    assert!(matches!(answer["code"].as_u64(), Some(403 | 404)), "{answer}");
}

#[tokio::test]
async fn plugin_installations_cannot_write_another_workspace_or_use_person_only_flow() {
    let scratch = scratch_or_skip!("plugin_secondary_workspace");
    let s = scene("px1", &scratch.db).await;
    let other = seed_tenant(&scratch.db, "px2").await;
    exec(
        &scratch.db,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
        vec![other.workspace_id.into(), s.c.w.owner.into()],
    )
    .await;
    let other_form = form_in(&scratch.db, other.workspace_id, other.project_id, "target_foreign").await;
    for (project, installation) in
        plugin_installations(&s, &["governance.proposals.create", "flow.conversions.read"]).await
    {
        // MF-1: the invoker is an owner in W2, but the installation belongs to W1.
        let answer = plugin_call(
            &s,
            installation,
            "POST",
            "/api/v1/proposals",
            "/api/v1/proposals",
            Some(json!({"workspace_id": other.workspace_id, "title": "foreign proposal", "description": "blocked"})),
        )
        .await;
        denied(&answer);
        // Workspace conversions follow the installation's project and grant cover (M10 §2).
        let answer = plugin_call(
            &s,
            installation,
            "POST",
            "/api/v2/flow/conversions/preview",
            "/api/v2/flow/conversions/preview",
            Some(preview_body(s.page1, s.form2, "foreign")),
        )
        .await;
        if project.is_some() {
            denied(&answer);
        } else {
            assert_eq!(answer["code"], 0, "workspace-wide grant: {answer}");
        }
        // MF-2: the cross-workspace conversion branch is person-only, even for a W2 owner.
        let mut body = preview_body(s.page1, other_form, "foreign-workspace");
        body["destination_workspace_id"] = json!(other.workspace_id);
        let answer = plugin_call(
            &s,
            installation,
            "POST",
            "/api/v2/flow/conversions/preview",
            "/api/v2/flow/conversions/preview",
            Some(body),
        )
        .await;
        denied(&answer);
    }
    assert_eq!(
        count(
            &scratch.db,
            "SELECT count(*) AS count FROM proposals WHERE workspace_id = $1 AND title = 'foreign proposal'",
            vec![other.workspace_id.into()]
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &scratch.db,
            "SELECT count(*) AS count FROM flow_conversion_previews",
            vec![]
        )
        .await,
        1,
        "only the workspace-wide same-workspace preview is permitted"
    );
    scratch.drop_self().await;
}

#[tokio::test]
async fn plugin_secondary_issue_reads_follow_the_installation_project_and_workspace() {
    let scratch = scratch_or_skip!("plugin_secondary_reads");
    let s = scene("px3", &scratch.db).await;
    let own = seed_work_item(&scratch.db, &s.c.w.tenant, "own issue").await;
    let foreign = Uuid::new_v4();
    exec(&scratch.db, "INSERT INTO work_items (id, project_id, title, state, created_by) VALUES ($1, $2, 'P2 private issue', 'todo', $3)", vec![foreign.into(), s.p2.into(), s.c.w.owner.into()]).await;
    for item in [own, foreign] {
        exec(&scratch.db, "INSERT INTO work_item_page_links (work_item_id, object_id, workspace_id, created_by) VALUES ($1, $2, $3, $4)", vec![item.into(), s.page1.into(), s.workspace.into(), s.c.w.owner.into()]).await;
    }
    let installations = plugin_installations(&s, &["flow.objects.read", "work_items.items.read"]).await;
    for (project, installation) in installations {
        // MF-3: positive control plus a linked secondary issue outside the project cover.
        let answer = plugin_call(
            &s,
            installation,
            "GET",
            "/api/v2/flow/objects/{object_id}/work-items",
            &format!("/api/v2/flow/objects/{}/work-items", s.page1),
            None,
        )
        .await;
        assert_eq!(answer["code"], 0, "{answer}");
        let text = answer.to_string();
        assert!(text.contains(&own.to_string()), "{answer}");
        assert_eq!(text.contains(&foreign.to_string()), project.is_none(), "{answer}");
    }
    let other = seed_tenant(&scratch.db, "px4").await;
    exec(
        &scratch.db,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
        vec![other.workspace_id.into(), s.c.w.owner.into()],
    )
    .await;
    exec(
        &scratch.db,
        "UPDATE projects SET key = (SELECT key FROM projects WHERE id = $1) WHERE id = $2",
        vec![s.p1.into(), other.project_id.into()],
    )
    .await;
    let other_item = seed_work_item(&scratch.db, &other, "W2 private issue").await;
    let row = scratch.db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT p.key || '-' || wi.sequence_number::text AS identifier FROM work_items wi JOIN projects p ON p.id = wi.project_id WHERE wi.id = $1", vec![own.into()])).await.expect("identifier query").expect("issue");
    let identifier: String = row.try_get("", "identifier").expect("identifier");
    for (_, installation) in installations {
        // MF-4: identical identifiers in W1 and W2 must stay pinned to W1.
        let path = format!("/api/v1/issues/by-identifier/{identifier}");
        let answer = plugin_call(&s, installation, "GET", BY_IDENTIFIER, &path, None).await;
        assert_eq!(answer["code"], 0, "{answer}");
        assert!(answer.to_string().contains(&own.to_string()), "{answer}");
        let answer = plugin_call(
            &s,
            installation,
            "GET",
            BY_IDENTIFIER,
            &format!("{path}?workspace_id={}", other.workspace_id),
            None,
        )
        .await;
        denied(&answer);
        assert!(!answer.to_string().contains(&other_item.to_string()), "{answer}");
    }
    scratch.drop_self().await;
}
