//! The `InstallPreview` of contract C3 §5.2: what an installation would create and request, and
//! whether the package fits. The same shape answers a preview and the review of a pending generation.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use sv_package::Kind;
use uuid::Uuid;

use sea_orm::ConnectionTrait;

use super::store;
use super::validate::{Check, Resolution, capability_info};
use crate::drafts::prepare::jcs_digest;
use crate::error::ApiError;
use crate::packages::open::{Opened, StoredPackage};

/// The installation that already exists for the package in the scope, if any.
#[derive(Clone, Debug, Default)]
pub struct Existing {
    pub installation_id: Option<Uuid>,
    pub active_generation: Option<i32>,
    /// What the active generation requests, to flag what is new.
    pub active_requests: BTreeSet<String>,
}

/// [`Existing`] and the number the next generation of the package would get in the scope.
pub struct ExistingState {
    pub view: Existing,
    pub next_generation: i32,
}

/// The live installation of the package in the scope and what its active generation requests.
///
/// # Errors
/// A database failure.
pub async fn existing_of(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Option<Uuid>,
    package_key: &str,
) -> Result<ExistingState, ApiError> {
    let Some(row) = store::find_live(db, workspace_id, project_id, package_key).await? else {
        return Ok(ExistingState {
            view: Existing::default(),
            next_generation: 1,
        });
    };
    let generations = store::generations_of(db, row.id).await?;
    let active_requests = generations
        .iter()
        .find(|generation| Some(generation.generation) == row.active_generation && generation.status == "approved")
        .map(|generation| generation.requested_capabilities.iter().cloned().collect())
        .unwrap_or_default();
    Ok(ExistingState {
        next_generation: generations
            .iter()
            .map(|generation| generation.generation)
            .max()
            .unwrap_or(0)
            + 1,
        view: Existing {
            installation_id: Some(row.id),
            active_generation: row.active_generation,
            active_requests,
        },
    })
}

/// One `requests` entry of the manifest as the preview and its digest see it.
struct RequestRow {
    capability: String,
    selector_form: Option<String>,
    form_bind: Option<String>,
    risk: &'static str,
    confirm_required: bool,
    new: bool,
}

fn request_rows(opened: &Opened, check: &Check, existing: &Existing) -> Vec<RequestRow> {
    opened
        .package
        .manifest
        .requests
        .iter()
        .map(|request| {
            let bind = request.form.as_deref().and_then(|form| form.strip_prefix("$bind."));
            let selector_form = bind.and_then(|name| match check.resolutions.get(name) {
                Some(Resolution::Existing(id)) => Some(id.to_string()),
                _ => None,
            });
            let info = capability_info(&request.id);
            RequestRow {
                capability: request.id.clone(),
                selector_form,
                form_bind: bind.map(str::to_owned),
                risk: info.as_ref().map_or("unknown", |info| info.risk),
                // A destructive id is unticked by default and needs a confirm in the review (contract M10).
                confirm_required: info.as_ref().is_some_and(|info| info.risk == "destructive"),
                new: !existing.active_requests.contains(&request.id),
            }
        })
        .collect()
}

/// The routes of the pages that visitors would see.
fn public_routes(opened: &Opened) -> Vec<&str> {
    opened
        .package
        .manifest
        .pages
        .iter()
        .filter(|page| page.audience == "visitor")
        .map(|page| page.route.as_str())
        .collect()
}

/// What an installation would create, as the preview lists it.
fn creates(opened: &Opened, check: &Check, scope_kind: &str) -> Value {
    let manifest = &opened.package.manifest;
    let forms: Vec<&str> = check
        .resolutions
        .iter()
        .filter(|(_, resolution)| matches!(resolution, Resolution::Create))
        .map(|(name, _)| name.as_str())
        .collect();
    let placements: Vec<Value> = manifest
        .layouts
        .iter()
        .flat_map(|layout| layout.slots.iter())
        .map(|slot| json!({"slot_id": slot, "scope_kind": scope_kind}))
        .collect();
    json!({
        "forms": forms,
        "layouts": manifest.layouts.iter().map(|layout| layout.key.as_str()).collect::<Vec<_>>(),
        "placements": placements,
        "pages": manifest.pages.iter().map(|page| page.route.as_str()).collect::<Vec<_>>(),
        "site_bindings": manifest
            .site_bindings
            .iter()
            .map(|binding| json!({"binding_key": binding.binding_key, "bind": binding.bind}))
            .collect::<Vec<_>>(),
    })
}

/// Where a preview is taken: the workspace, the scope kind and its project.
pub struct DigestScope<'a> {
    pub workspace_id: Uuid,
    pub kind: &'a str,
    pub project_id: Option<Uuid>,
}

/// The digest of an install preview (`"sha256:" + hex(sha256(JCS(document)))`).
///
/// It is computed from the same values [`preview`] renders, minus the installation id, display text,
/// `errors` and the approver's grant choice. A request and an approval carry it back, so they apply
/// only to what the person saw.
///
/// # Errors
/// An internal error when the document cannot be canonicalised.
pub fn preview_digest(
    opened: &Opened,
    check: &Check,
    stored: &StoredPackage,
    scope: &DigestScope<'_>,
    generation: i32,
    existing: &Existing,
) -> Result<String, ApiError> {
    let manifest = &opened.package.manifest;
    let mut binds: Vec<Value> = check
        .binds
        .iter()
        .map(|bind| json!({"name": bind.name, "resolution": bind.resolution, "form_id": bind.form_id}))
        .collect();
    binds.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    let requests: Vec<Value> = request_rows(opened, check, existing)
        .into_iter()
        .map(|row| {
            json!({
                "capability": row.capability,
                "selector_form": row.selector_form,
                "form_bind": row.form_bind,
                "risk": row.risk,
                "confirm_required": row.confirm_required,
                "new": row.new,
            })
        })
        .collect();
    let document = json!({
        "domain": "sv.install_preview",
        "workspace_id": scope.workspace_id,
        "scope": {"kind": scope.kind, "project_id": scope.project_id},
        "generation": generation,
        "active_generation": existing.active_generation,
        "package": {
            "digest": opened.package.digest,
            "package_key": manifest.id,
            "version": manifest.version,
            "kind": kind_name(manifest.kind),
            "tier": stored.tier,
            "custom_code": opened.custom_code,
            "publisher_key_id": stored.publisher_key_id,
        },
        "binds": binds,
        "creates": creates(opened, check, scope.kind),
        "public": public_routes(opened),
        "rules": manifest.rules.iter().map(|rule| json!({"name": rule.name, "stages": rule.stages, "field_types": rule.field_types})).collect::<Vec<_>>(),
        "actions": manifest.actions.iter().map(|action| action.name.as_str()).collect::<Vec<_>>(),
        "requests": requests,
        "project_settings": manifest.project.is_some().then_some("not_applied"),
    });
    jcs_digest(&document)
}

/// Builds the preview.
#[must_use]
pub fn preview(
    opened: &Opened,
    check: &Check,
    scope_kind: &str,
    generation: i32,
    existing: &Existing,
    extras: &Value,
) -> Value {
    let manifest = &opened.package.manifest;
    let requests: Vec<Value> = request_rows(opened, check, existing)
        .into_iter()
        .map(|row| {
            json!({
                "capability": row.capability,
                "selector": {"form": row.selector_form},
                "form_bind": row.form_bind,
                "risk": row.risk,
                "default_ticked": !row.confirm_required,
                "confirm_required": row.confirm_required,
                "label_key": format!("cap.{}", row.capability),
                "new": row.new,
            })
        })
        .collect();
    let mut preview = json!({
        "package": {
            "digest": opened.package.digest,
            "package_key": manifest.id,
            "version": manifest.version,
            "kind": kind_name(manifest.kind),
            "custom_code": opened.custom_code,
        },
        "generation": generation,
        "valid": check.valid(),
        "errors": check.problems,
        "binds": check.binds,
        "creates": creates(opened, check, scope_kind),
        "actions": manifest.actions.iter().map(|action| json!({"name": action.name, "label": action.label})).collect::<Vec<_>>(),
        "rules": manifest.rules.iter().map(|rule| json!({"name": rule.name, "stages": rule.stages, "field_types": rule.field_types})).collect::<Vec<_>>(),
        "requests": requests,
        "public": public_routes(opened),
        "existing": {
            "installation_id": existing.installation_id,
            "active_generation": existing.active_generation,
        },
    });
    // A package's `project` block is applied only when a project is created from a built-in template;
    // installing into an existing project never touches its settings.
    if manifest.project.is_some()
        && let Some(target) = preview.as_object_mut()
    {
        target.insert("project_settings".to_owned(), json!("not_applied"));
    }
    if let (Some(target), Some(extra)) = (preview.as_object_mut(), extras.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    preview
}

pub const fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::FormTemplate => "form-template",
        Kind::PageTemplate => "page-template",
        Kind::App => "app",
        Kind::Plugin => "plugin",
    }
}
