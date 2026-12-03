//! Approving a generation (contract C1 §6, C3 §5.3): one transaction that creates what the package
//! brings, stores the grants the administrator chose and makes the generation the active one.
//!
//! Approving a subset is allowed: a capability that is not granted simply does not work, and the
//! feature that needs it degrades. Approving the active generation again replaces its grants, which
//! is how an id whose operations changed (a different `plugin_ops_digest`) is honoured again.

use std::collections::{BTreeMap, BTreeSet};

use platform::app::AppState;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::artefacts::{PlacementScope, create_layouts, create_pages, create_site_bindings};
use super::review;
use super::store::{self, GenerationRow, InstallationRow};
use super::validate::{self, Check, Problem, Resolution};
use crate::catalogue::{Refusal, RefusalCode};
use crate::error::ApiError;
use crate::extensions::rules;
use crate::forms::native_create::{NativeFormCreateRequest, create_form_in_transaction};
use crate::packages::open;

/// One grant of the approve body.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantInput {
    pub capability: String,
    #[serde(default)]
    pub selector: Value,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApproveRequest {
    pub generation: i32,
    #[serde(default)]
    pub grants: Vec<GrantInput>,
    /// The destructive capabilities the administrator confirmed (`confirm_required` in the review);
    /// a destructive grant whose id is not here is refused.
    #[serde(default)]
    pub confirm: Vec<String>,
}

fn refuse(code: RefusalCode) -> ApiError {
    Refusal::new(code, None).into()
}

/// The `$bind.<name>` a grant selector may use in place of a form id: the approval substitutes the
/// form the bind resolves to (the created form's id for a `create` bind).
fn bind_name(text: &str) -> Option<&str> {
    text.strip_prefix("$bind.")
}

/// A grant after validation: the capability, its normalised selector, and the id's digest now.
pub type ValidGrant = (String, Value, String);

/// Validates the grants of an approval against the generation and the scope.
///
/// # Errors
/// `grant_not_requested`, `grant_not_plugin_exposed` or `grant_selector_invalid`; a database failure.
pub async fn validate_grants(
    db: &impl ConnectionTrait,
    installation: &InstallationRow,
    generation: &GenerationRow,
    grants: &[GrantInput],
    forms_of_binds: &BTreeMap<String, Uuid>,
) -> Result<Vec<ValidGrant>, ApiError> {
    let requested: BTreeSet<&str> = generation.requested_capabilities.iter().map(String::as_str).collect();
    let mut out: Vec<ValidGrant> = Vec::new();
    for grant in grants {
        if !requested.contains(grant.capability.as_str()) {
            return Err(refuse(RefusalCode::GrantNotRequested));
        }
        let exposed = validate::capability_info(&grant.capability).is_some_and(|info| info.plugin_exposed);
        let digest = store::current_digest(db, &grant.capability).await?;
        let (true, Some(digest)) = (exposed, digest) else {
            return Err(refuse(RefusalCode::GrantNotPluginExposed));
        };
        let selector = normalise_selector(db, installation, &grant.selector, forms_of_binds).await?;
        if !out
            .iter()
            .any(|(capability, known, _)| *capability == grant.capability && *known == selector)
        {
            out.push((grant.capability.clone(), selector, digest));
        }
    }
    Ok(out)
}

/// A destructive grant needs its capability id in `confirm`: the review's `confirm_required` is
/// held on the server, so a client that skips the confirm step cannot approve one.
///
/// # Errors
/// `grant_confirm_required`.
fn ensure_confirmed(grants: &[ValidGrant], confirm: &[String]) -> Result<(), ApiError> {
    let unconfirmed = grants.iter().any(|(capability, _, _)| {
        validate::capability_info(capability).is_some_and(|info| info.risk == "destructive")
            && !confirm.contains(capability)
    });
    if unconfirmed {
        return Err(refuse(RefusalCode::GrantConfirmRequired));
    }
    Ok(())
}

async fn normalise_selector(
    db: &impl ConnectionTrait,
    installation: &InstallationRow,
    selector: &Value,
    forms_of_binds: &BTreeMap<String, Uuid>,
) -> Result<Value, ApiError> {
    let invalid = || refuse(RefusalCode::GrantSelectorInvalid);
    let object = match selector {
        Value::Null => return Ok(json!({})),
        Value::Object(object) => object,
        _ => return Err(invalid()),
    };
    let mut out = serde_json::Map::new();
    for (key, value) in object {
        let text = value.as_str().ok_or_else(invalid)?;
        match key.as_str() {
            "project" => {
                let project = Uuid::parse_str(text).map_err(|_| invalid())?;
                let inside = match installation.project_id {
                    Some(own) => own == project,
                    None => project_in_workspace(db, installation.workspace_id, project).await?,
                };
                if !inside {
                    return Err(invalid());
                }
                out.insert("project".to_owned(), json!(project));
            }
            "form" => {
                let form = match bind_name(text) {
                    Some(name) => *forms_of_binds.get(name).ok_or_else(invalid)?,
                    None => Uuid::parse_str(text).map_err(|_| invalid())?,
                };
                if !form_in_scope(db, installation, form).await? {
                    return Err(invalid());
                }
                out.insert("form".to_owned(), json!(form));
            }
            _ => return Err(invalid()),
        }
    }
    Ok(Value::Object(out))
}

async fn project_in_workspace(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Uuid,
) -> Result<bool, ApiError> {
    Ok(db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM projects WHERE id = $1 AND workspace_id = $2",
            vec![project_id.into(), workspace_id.into()],
        ))
        .await?
        .is_some())
}

async fn form_in_scope(
    db: &impl ConnectionTrait,
    installation: &InstallationRow,
    form_id: Uuid,
) -> Result<bool, ApiError> {
    Ok(db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM project_forms WHERE id = $1 AND workspace_id = $2 AND ($3::uuid IS NULL OR project_id = $3)",
            vec![
                form_id.into(),
                installation.workspace_id.into(),
                installation.project_id.into(),
            ],
        ))
        .await?
        .is_some())
}

/// What an approval needs before it writes: the stored package, its verified bytes and the checks.
struct Prepared<'a> {
    workspace_id: Uuid,
    stored: &'a open::StoredPackage,
    opened: &'a open::Opened,
    checked: Check,
    /// The review digest of the generation as it is now.
    digest: String,
    /// The active generation the digest was computed from, before the installation lock.
    active_generation: Option<i32>,
}

/// Validate mutable review inputs on the held connection. Package bytes are immutable
/// by digest and were verified before opening the transaction.
async fn prepare<'a>(
    conn: &impl ConnectionTrait,
    installation: &InstallationRow,
    request: &ApproveRequest,
    stored: &'a open::StoredPackage,
    opened: &'a open::Opened,
    package_problems: &[Problem],
) -> Result<Prepared<'a>, ApiError> {
    let generation = store::generation(conn, installation.id, request.generation)
        .await?
        .filter(|generation| generation.package_row_id == stored.id)
        .ok_or_else(|| refuse(RefusalCode::InstallationGenerationStale))?;
    let checked = validate::check_scope(
        conn,
        installation.workspace_id,
        installation.project_id,
        opened,
        &generation.bind_map,
        package_problems,
    )
    .await?;
    if !checked.valid() {
        return Err(validate::invalid(&checked.problems));
    }
    let manifest = &opened.package.manifest;
    // A schema that names a rule of this package passes its save check while the forms are created.
    rules::stage(
        installation.workspace_id,
        installation.project_id,
        &manifest.id,
        &manifest.rules,
    );
    let existing = review::existing_of(
        conn,
        installation.workspace_id,
        installation.project_id,
        &installation.package_key,
    )
    .await?;
    let digest = review::preview_digest(
        opened,
        &checked,
        stored,
        &review::DigestScope {
            workspace_id: installation.workspace_id,
            kind: &installation.scope_kind,
            project_id: installation.project_id,
        },
        generation.generation,
        &existing.view,
    )?;
    Ok(Prepared {
        workspace_id: installation.workspace_id,
        stored,
        opened,
        checked,
        digest,
        active_generation: existing.view.active_generation,
    })
}

/// Rebuilds the plugin rule registry from what the database now holds.
pub async fn refresh_rules(state: &AppState) {
    if let Err(error) = rules::refresh(&state.db).await {
        tracing::warn!(target: "sv::extensions", %error, "the plugin rule registry was not refreshed");
    }
}

/// Approves `request.generation` of the installation as `admin`, for the review whose digest is
/// `preview_digest`.
///
/// # Errors
/// `installation_revoked`, `installation_generation_stale`, `installation_preview_stale`, `installation_package_revoked`,
/// `install_invalid` (the package no longer fits), the grant refusals, `form_key_taken`,
/// `layout_key_taken`, `slot_occupied`, or a database failure.
pub async fn approve(
    state: &AppState,
    admin: Uuid,
    claims: &platform::auth::JwtClaims,
    installation_id: Uuid,
    request: &ApproveRequest,
    preview_digest: &str,
) -> Result<(), ApiError> {
    let outcome = async {
        let workspace = store::load_installation(&state.db, installation_id)
            .await?
            .ok_or_else(|| ApiError::not_found("installation not found"))?
            .workspace_id;
        let generation = store::generation(&state.db, installation_id, request.generation)
            .await?
            .ok_or_else(|| refuse(RefusalCode::InstallationGenerationStale))?;
        let stored = open::find_by_row(&state.db, workspace, generation.package_row_id)
            .await?
            .ok_or_else(|| ApiError::not_found("package not found"))?;
        if !stored.installable || stored.key_status != "active" {
            return Err(refuse(RefusalCode::InstallationPackageRevoked));
        }
        let opened = open::open(&state.db, workspace, &stored).await?;
        let package_problems = validate::check_package(&opened).await;
        let locks = crate::locks::begin(&state.db, workspace, crate::locks::WsMode::Fence)
            .await?
            .manager(admin, claims)
            .await?;

        lock_key(locks.tx(), &stored).await?;
        let (locks, installation) = locks.installation(installation_id).await?;
        let installation = installation.ok_or_else(|| ApiError::not_found("installation not found"))?;
        let prepared = prepare(locks.tx(), &installation, request, &stored, &opened, &package_problems).await?;
        write(
            &locks.fence()?,
            admin,
            &installation,
            request,
            &prepared,
            Some(preview_digest),
        )
        .await?;
        locks.commit().await?;
        Ok(())
    }
    .await;
    // The registry is rebuilt from what the database now holds, whatever the outcome was.
    refresh_rules(state).await;
    outcome
}

/// [`approve`] inside a transaction the caller opened and commits.
///
/// The installation and its generation may be rows of that transaction. The caller rebuilds the rule registry afterwards
/// ([`refresh_rules`]), whatever the outcome was.
///
/// # Errors
/// As [`approve`].
pub(super) async fn approve_in(
    fence: &crate::locks::AuthorityFence<'_>,
    admin: Uuid,
    installation: &InstallationRow,
    request: &ApproveRequest,
    stored: &open::StoredPackage,
    opened: &open::Opened,
    package_problems: &[Problem],
) -> Result<(), ApiError> {
    let prepared = prepare(fence.tx(), installation, request, stored, opened, package_problems).await?;
    write(fence, admin, installation, request, &prepared, None).await
}

/// Takes the share lock on the package's publisher key.
///
/// Refuses `installation_package_revoked` when the key is no longer active. This is the first lock of every writer that also locks the
/// installation.
///
/// # Errors
/// `installation_package_revoked`, or a database failure.
pub async fn lock_key(tx: &impl ConnectionTrait, stored: &open::StoredPackage) -> Result<(), ApiError> {
    if crate::packages::keys_lock_active(tx, stored.publisher_key_id).await? {
        Ok(())
    } else {
        Err(refuse(RefusalCode::InstallationPackageRevoked))
    }
}

/// Refuses `installation_package_revoked` unless the package's key is active and the package still
/// installable.
///
/// Holds a share lock on the key until the transaction ends. A writer that locks the
/// installation calls [`lock_key`] before locking it; the lock taken here is then already held.
///
/// # Errors
/// `installation_package_revoked`, or a database failure.
pub async fn ensure_key_active(
    tx: &impl ConnectionTrait,
    workspace_id: Uuid,
    stored: &open::StoredPackage,
) -> Result<(), ApiError> {
    let locked = crate::packages::keys_lock_active(tx, stored.publisher_key_id).await?;
    // The package row is read under a share lock: the index revocation sync updates `installable`
    // under the row lock, after it locked the installations, so an approve or enable that holds the
    // installation lock either sees the flag already cleared or finishes before the sync starts.
    // Lock order stays: publisher key, installation, package row.
    let installable = open::installable_locked(tx, workspace_id, stored.id).await?;
    if locked && installable {
        Ok(())
    } else {
        Err(refuse(RefusalCode::InstallationPackageRevoked))
    }
}

async fn write(
    fence: &crate::locks::AuthorityFence<'_>,
    admin: Uuid,
    installation: &InstallationRow,
    request: &ApproveRequest,
    prepared: &Prepared<'_>,
    approved_digest: Option<&str>,
) -> Result<(), ApiError> {
    let tx = fence.tx();
    let installation_id = installation.id;
    if !super::live::approver_is_admin(tx, fence.workspace(), admin)
        .await
        .map_err(|_| ApiError::Internal)?
    {
        return Err(refuse(RefusalCode::InstallationAdminOnly));
    }
    if prepared.workspace_id != fence.workspace() {
        return Err(ApiError::Internal);
    }
    let Prepared {
        workspace_id: _,
        stored,
        opened,
        checked,
        digest,
        active_generation,
        ..
    } = prepared;
    ensure_key_active(tx, installation.workspace_id, stored).await?;
    if installation.status == "revoked" {
        return Err(refuse(RefusalCode::InstallationRevoked));
    }
    let generation = store::generation(tx, installation_id, request.generation)
        .await?
        .ok_or_else(|| refuse(RefusalCode::InstallationGenerationStale))?;
    let reapproval = generation.status == "approved" && installation.active_generation == Some(generation.generation);
    if generation.status != "pending" && !reapproval {
        return Err(refuse(RefusalCode::InstallationGenerationStale));
    }
    // The generation names the row; the digest proves the approver saw its content as it is now.
    if let Some(approved) = approved_digest {
        // The digest covers the active generation; another approval may have moved it since the
        // digest was computed, before this lock.
        if approved != digest || installation.active_generation != *active_generation {
            return Err(ApiError::conflict_coded(
                "installation_preview_stale",
                "the installation changed since it was previewed; preview again",
                Some(json!({ "preview_digest": digest })),
            ));
        }
        store::set_approved_digest(tx, generation.id, approved).await?;
    }

    // Forms of `create` binds first: a grant selector may name them.
    let mut forms_of_binds: BTreeMap<String, Uuid> = BTreeMap::new();
    for (name, resolution) in &checked.resolutions {
        if let Resolution::Existing(id) = resolution {
            forms_of_binds.insert(name.clone(), *id);
        }
    }
    let mut bind_map = generation.bind_map.clone();
    if !reapproval {
        for template in &checked.templates {
            // `validate::check` accepts a `create` bind only in a project scope.
            let project_id = installation.project_id.ok_or_else(ApiError::internal)?;
            let taken = tx
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT 1 FROM project_forms WHERE project_id = $1 AND key = $2",
                    vec![project_id.into(), template.key.clone().into()],
                ))
                .await?
                .is_some();
            if taken {
                return Err(ApiError::conflict_coded(
                    "form_key_taken",
                    "the project already has a form with the key the package creates",
                    None,
                ));
            }
            let form_id = Uuid::new_v4();
            create_form_in_transaction(
                tx,
                NativeFormCreateRequest {
                    form_id: Some(form_id),
                    workspace_id: installation.workspace_id,
                    project_id,
                    key: template.key.clone(),
                    name: template.name.clone(),
                    description: template.description.clone(),
                    icon: template.icon.clone(),
                    color: template.color.clone(),
                    title_template: template.title_template.clone(),
                    schema: template.schema.clone(),
                    detail_layout: template.detail_layout.clone(),
                    created_by: Some(admin),
                    source: json!({
                        "type": "user",
                        "actor_id": admin,
                        "origin": "package_install",
                        "installation": installation_id,
                        "generation": generation.generation,
                    }),
                    change_summary: "created by a package installation".to_string(),
                },
            )
            .await?;
            forms_of_binds.insert(template.bind.clone(), form_id);
            // A form the package created is an ordinary form from now on: the bind names it.
            if let Some(binds) = bind_map.as_object_mut() {
                binds.insert(template.bind.clone(), json!({ "form_id": form_id }));
            }
        }
    }
    let grants = validate_grants(tx, installation, &generation, &request.grants, &forms_of_binds).await?;
    ensure_confirmed(&grants, &request.confirm)?;

    if !reapproval {
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE installation_generations SET bind_map = $2 WHERE id = $1",
            vec![generation.id.into(), bind_map.into()],
        ))
        .await?;
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE installation_generations SET status = 'superseded' \
             WHERE installation_id = $1 AND status = 'approved' AND generation <> $2",
            vec![installation_id.into(), generation.generation.into()],
        ))
        .await?;
    }
    store::review_generation(tx, generation.id, "approved", admin).await?;
    // `active` unless an administrator disabled it; a lost approver or a revoked key is cured by this
    // approval (the package verified again above).
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE installations SET active_generation = $2, \
           status = CASE WHEN status = 'disabled' AND disabled_reason = 'admin' THEN 'disabled' ELSE 'active' END, \
           disabled_reason = CASE WHEN status = 'disabled' AND disabled_reason = 'admin' THEN 'admin' ELSE NULL END, \
           updated_at = now() \
         WHERE id = $1",
        vec![installation_id.into(), generation.generation.into()],
    ))
    .await?;
    store::replace_grants(fence, generation.id, &grants, admin).await?;
    if !reapproval {
        let scope = PlacementScope {
            workspace_id: installation.workspace_id,
            project_id: installation.project_id,
        };
        let layouts = create_layouts(
            tx,
            &opened.package.manifest,
            &opened.package.files,
            scope,
            installation_id,
            generation.generation,
            admin,
        )
        .await?;
        create_pages(
            tx,
            &opened.package.manifest,
            &layouts,
            scope,
            installation_id,
            generation.generation,
            admin,
        )
        .await?;
        create_site_bindings(
            tx,
            &opened.package.manifest,
            &forms_of_binds,
            scope,
            installation_id,
            admin,
        )
        .await?;
    }
    Ok(())
}
