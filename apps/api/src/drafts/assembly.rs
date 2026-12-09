//! AI 1-Sentence Atomic App Assembly (`sv.assembly.v1`).
//!
//! Agents (or workspace admins) propose a declarative `sv.assembly.v1` blueprint containing nested
//! spaces, module mounts, forms (with optional CEL rules and transitions), and cross-space links.
//! [`preflight_assembly`] performs zero-trust validation and computes a deterministic SHA-256
//! digest and public-exposure summary. Proposing stores a workspace-level `app_assembly` row in
//! `artefact_drafts` (`project_id = NULL`, `status = 'pending'`) without mutating any live state.
//!
//! Committing (`POST /api/v1/workspaces/{workspace_id}/assemblies/{draft_id}/commit`) requires
//! `WorkspaceAdminSeat` + `BotPermission::Admin` and executes the entire blueprint (spaces,
//! backing projects, mounts, forms, links, and marking the draft `'committed'`) inside ONE single
//! `WsMode::Fence` `PostgreSQL` transaction so any error rolls back 100% cleanly.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    error::ApiError,
    forms::{
        native_create::{NativeFormCreateRequest, create_form_in_transaction},
        schema::{ensure_schema_field_ids, normalize_key, validate_schema},
    },
    locks::{self, WriterScope, WsMode},
    middleware::bot_auth::{BotAuthContext, BotPermission, ensure_bot_permission, require_workspace_access_from_auth},
    response::ApiResponse,
    spaces::types::{
        MAX_SPACE_DEPTH, ModuleKind, MountMode, NodeKind, backing_project_key, validate_icon, validate_locale,
        validate_name, validate_region_code, validate_relation_type, validate_slug,
    },
};

/// Declarative schema identifier for Stage 3 app assembly blueprints.
pub const ASSEMBLY_SCHEMA_V1: &str = "sv.assembly.v1";
/// Draft kind stored in `artefact_drafts.kind`.
pub const KIND_APP_ASSEMBLY: &str = "app_assembly";

/// Hard upper bounds enforced during zero-trust preflight.
pub const MAX_ASSEMBLY_SPACES: usize = 24;
pub const MAX_ASSEMBLY_FORMS: usize = 64;
pub const MAX_ASSEMBLY_LINKS: usize = 128;
pub const MAX_ASSEMBLY_SPEC_BYTES: usize = 380_000;
pub const MAX_ASSEMBLY_FIELDS_PER_FORM: usize = 200;
pub const MAX_ASSEMBLY_TRANSITIONS_PER_FORM: usize = 200;
pub const MAX_ASSEMBLY_CEL_EXPRESSIONS: usize = 256;
pub const MAX_ASSEMBLY_CEL_EXPR_LEN: usize = 2_048;
const MAX_ASSEMBLY_CEL_DEPTH: usize = 16;
const ASSEMBLY_CREATIONS_PER_MINUTE: i64 = 30;
const MAX_PENDING_ASSEMBLIES_PER_AUTHOR: i64 = 20;
const MAX_PENDING_ASSEMBLIES_PER_WORKSPACE: i64 = 50;

const VALID_PAYMENT_PROVIDERS: [&str; 4] = ["stripe", "adyen", "wechat", "alipay"];
const PUBLIC_MODULES: [&str; 1] = ["site"];

fn default_region_code() -> String {
    "global".to_owned()
}

fn default_node_kind() -> String {
    "space".to_owned()
}

/// Declarative space specification inside an `sv.assembly.v1` blueprint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssemblySpaceSpec {
    #[serde(default)]
    pub parent_slug: Option<String>,
    pub slug: String,
    pub name: String,
    #[serde(default = "default_node_kind")]
    pub node_kind: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub modules: Vec<String>,
}

/// Declarative form specification inside an `sv.assembly.v1` blueprint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssemblyFormSpec {
    pub space_slug: String,
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub fields: Vec<Value>,
    #[serde(default)]
    pub transitions: Option<Vec<Value>>,
}

/// Declarative cross-space link specification inside an `sv.assembly.v1` blueprint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssemblyLinkSpec {
    pub source_space_slug: String,
    pub target_space_slug: String,
    pub relation_type: String,
}

/// Top-level `sv.assembly.v1` blueprint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppAssemblyBlueprint {
    pub schema: String,
    pub title: String,
    pub summary: String,
    #[serde(default = "default_region_code")]
    pub region_code: String,
    #[serde(default)]
    pub default_locale: Option<String>,
    #[serde(default)]
    pub spaces: Vec<AssemblySpaceSpec>,
    #[serde(default)]
    pub forms: Vec<AssemblyFormSpec>,
    #[serde(default)]
    pub links: Vec<AssemblyLinkSpec>,
    #[serde(default)]
    pub payment_provider: Option<String>,
}

/// Summary of public storefront / payment exposure detected in a blueprint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublicExposureReport {
    pub has_public_sites: bool,
    pub public_modules: Vec<String>,
    pub requested_payment_provider: Option<String>,
}

/// Zero-trust preflight analysis returned on propose and verified on commit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreflightReport {
    pub spaces_count: usize,
    pub forms_count: usize,
    pub mounts_count: usize,
    pub links_count: usize,
    pub public_exposure: PublicExposureReport,
    pub warnings: Vec<String>,
    pub digest: String,
}

/// Request payload for `POST /api/v1/workspaces/{workspace_id}/assemblies/propose`.
/// Accepts either `{ "blueprint": { ... }, "note"?: "..." }` or a bare `AppAssemblyBlueprint`.
#[derive(Debug, Clone)]
pub struct ProposeAssemblyRequest {
    pub blueprint: AppAssemblyBlueprint,
    pub note: Option<String>,
}

impl<'de> Deserialize<'de> for ProposeAssemblyRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        if value.get("blueprint").is_some() {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Envelope {
                blueprint: AppAssemblyBlueprint,
                #[serde(default)]
                note: Option<String>,
            }
            let env: Envelope = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            Ok(Self {
                blueprint: env.blueprint,
                note: env.note,
            })
        } else {
            let blueprint: AppAssemblyBlueprint = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            Ok(Self { blueprint, note: None })
        }
    }
}

/// Query parameters for `GET /api/v1/workspaces/{workspace_id}/assemblies`.
#[derive(Debug, Default, Deserialize)]
pub struct ListAssembliesQuery {
    #[serde(default)]
    pub status: Option<String>,
}

/// Optional request body for `POST /api/v1/workspaces/{workspace_id}/assemblies/{draft_id}/commit`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitAssemblyRequest {
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

/// Normalized validated blueprint ready for atomic execution.
struct NormalizedBlueprint {
    title: String,
    summary: String,
    region_code: String,
    default_locale: Option<String>,
    /// Spaces ordered topologically (parents always precede children).
    ordered_spaces: Vec<NormalizedSpace>,
    forms: Vec<NormalizedForm>,
    links: Vec<NormalizedLink>,
    payment_provider: Option<String>,
    preflight: PreflightReport,
}

struct NormalizedSpace {
    parent_slug: Option<String>,
    slug: String,
    name: String,
    node_kind: NodeKind,
    icon: String,
    modules: Vec<ModuleKind>,
}

struct NormalizedForm {
    space_slug: String,
    key: String,
    name: String,
    schema: Value,
}

struct NormalizedLink {
    source_space_slug: String,
    target_space_slug: String,
    relation_type: String,
}

fn validate_cel_expr(expr: &str, env: sv_rules::Env, path: &str, cel_count: &mut usize) -> Result<(), ApiError> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.len() > MAX_ASSEMBLY_CEL_EXPR_LEN {
        return Err(ApiError::bad_request_coded(
            "assembly_cel_too_long",
            format!("CEL expression at {path} exceeds maximum length of {MAX_ASSEMBLY_CEL_EXPR_LEN} bytes"),
        ));
    }
    *cel_count = cel_count.saturating_add(1);
    if *cel_count > MAX_ASSEMBLY_CEL_EXPRESSIONS {
        return Err(ApiError::bad_request_coded(
            "assembly_cel_limit_exceeded",
            format!("blueprint cannot declare more than {MAX_ASSEMBLY_CEL_EXPRESSIONS} CEL expressions"),
        ));
    }
    sv_rules::compile(trimmed, env).map_err(|err| {
        ApiError::bad_request_coded(
            "assembly_cel_invalid",
            format!("invalid CEL expression at {path}: {} ({})", err.code, err.path),
        )
    })?;
    Ok(())
}

fn validate_cel_in_value(value: &Value, path: &str, depth: usize, cel_count: &mut usize) -> Result<(), ApiError> {
    if depth > MAX_ASSEMBLY_CEL_DEPTH {
        return Err(ApiError::bad_request_coded(
            "assembly_nesting_too_deep",
            format!("blueprint JSON nesting at {path} exceeds maximum depth of {MAX_ASSEMBLY_CEL_DEPTH}"),
        ));
    }
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let child_path = format!("{path}.{k}");
                if let Some(expr) = v.as_str() {
                    match k.as_str() {
                        "visible_if" | "required_if" | "read_only_if" | "condition" | "guard" | "when" | "validate" => {
                            validate_cel_expr(expr, sv_rules::Env::FieldRule, &child_path, cel_count)?;
                        }
                        "formula" | "delta" | "default_expr" => {
                            validate_cel_expr(expr, sv_rules::Env::Computed, &child_path, cel_count)?;
                        }
                        "cel" | "expr" if sv_rules::compile(expr.trim(), sv_rules::Env::Computed).is_err() => {
                            validate_cel_expr(expr, sv_rules::Env::FieldRule, &child_path, cel_count)?;
                        }
                        "cel" | "expr" => {
                            // Count even expressions that compiled cleanly as Computed.
                            validate_cel_expr(expr, sv_rules::Env::Computed, &child_path, cel_count)?;
                        }
                        _ => {}
                    }
                } else {
                    validate_cel_in_value(v, &child_path, depth.saturating_add(1), cel_count)?;
                }
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                validate_cel_in_value(item, &format!("{path}[{idx}]"), depth.saturating_add(1), cel_count)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), canonicalize_json(v));
            }
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

fn validate_and_normalize(blueprint: &AppAssemblyBlueprint) -> Result<NormalizedBlueprint, ApiError> {
    if blueprint.schema.trim() != ASSEMBLY_SCHEMA_V1 {
        return Err(ApiError::bad_request_coded(
            "assembly_schema_invalid",
            format!("blueprint schema must be '{ASSEMBLY_SCHEMA_V1}'"),
        ));
    }
    let title = validate_name(&blueprint.title)?;
    let summary = blueprint.summary.trim().to_owned();
    if summary.chars().count() > 2000 {
        return Err(ApiError::bad_request_coded(
            "assembly_summary_invalid",
            "summary cannot exceed 2000 characters",
        ));
    }
    let region_code = validate_region_code(&blueprint.region_code)?;
    let default_locale = blueprint
        .default_locale
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_locale)
        .transpose()?;

    let payment_provider = match blueprint
        .payment_provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let lower = raw.to_ascii_lowercase();
            if !VALID_PAYMENT_PROVIDERS.contains(&lower.as_str()) {
                return Err(ApiError::bad_request_coded(
                    "assembly_payment_provider_invalid",
                    "payment_provider must be one of: stripe, adyen, wechat, alipay",
                ));
            }
            Some(lower)
        }
        None => None,
    };

    if blueprint.spaces.is_empty() {
        return Err(ApiError::bad_request_coded(
            "assembly_spaces_empty",
            "blueprint must declare at least one space",
        ));
    }
    if blueprint.spaces.len() > MAX_ASSEMBLY_SPACES {
        return Err(ApiError::bad_request_coded(
            "assembly_spaces_limit_exceeded",
            format!("blueprint cannot declare more than {MAX_ASSEMBLY_SPACES} spaces"),
        ));
    }
    if blueprint.forms.len() > MAX_ASSEMBLY_FORMS {
        return Err(ApiError::bad_request_coded(
            "assembly_forms_limit_exceeded",
            format!("blueprint cannot declare more than {MAX_ASSEMBLY_FORMS} forms"),
        ));
    }
    if blueprint.links.len() > MAX_ASSEMBLY_LINKS {
        return Err(ApiError::bad_request_coded(
            "assembly_links_limit_exceeded",
            format!("blueprint cannot declare more than {MAX_ASSEMBLY_LINKS} links"),
        ));
    }

    let mut raw_spaces: Vec<NormalizedSpace> = Vec::with_capacity(blueprint.spaces.len());
    let mut slug_to_idx: HashMap<String, usize> = HashMap::with_capacity(blueprint.spaces.len());
    let mut mounts_count: usize = 0;
    let mut public_modules_set: BTreeSet<String> = BTreeSet::new();

    for space in &blueprint.spaces {
        let slug = validate_slug(&space.slug)?;
        if slug_to_idx.contains_key(&slug) {
            return Err(ApiError::bad_request_coded(
                "assembly_duplicate_space_slug",
                format!("duplicate space slug '{slug}' in blueprint"),
            ));
        }
        let parent_slug = space
            .parent_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(validate_slug)
            .transpose()?;
        if parent_slug.as_deref() == Some(slug.as_str()) {
            return Err(ApiError::bad_request_coded(
                "assembly_space_cycle",
                format!("space '{slug}' cannot be its own parent"),
            ));
        }
        let name = validate_name(&space.name)?;
        let node_kind = NodeKind::parse_user_creatable(&space.node_kind)?;
        let icon = match space.icon.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => validate_icon(raw)?,
            None => "folder".to_owned(),
        };
        let mut modules = Vec::new();
        for raw_mod in &space.modules {
            let parsed = ModuleKind::parse(raw_mod)?;
            if !modules.contains(&parsed) {
                if PUBLIC_MODULES.contains(&parsed.as_str()) {
                    public_modules_set.insert(parsed.as_str().to_owned());
                }
                modules.push(parsed);
            }
        }
        mounts_count += modules.len();
        slug_to_idx.insert(slug.clone(), raw_spaces.len());
        raw_spaces.push(NormalizedSpace {
            parent_slug,
            slug,
            name,
            node_kind,
            icon,
            modules,
        });
    }

    // Validate parent references, detect cycles, enforce max depth <= 16, and topologically sort.
    let mut depth_of: Vec<Option<i16>> = vec![None; raw_spaces.len()];
    for idx in 0..raw_spaces.len() {
        let mut chain: Vec<usize> = Vec::new();
        let mut cursor = idx;
        loop {
            if let Some(known_depth) = depth_of.get(cursor).copied().flatten() {
                let mut d = known_depth;
                for &node in chain.iter().rev() {
                    d = d.saturating_add(1);
                    if d > MAX_SPACE_DEPTH {
                        return Err(ApiError::bad_request_coded(
                            "space_depth_exceeded",
                            format!("space nesting depth cannot exceed {MAX_SPACE_DEPTH}"),
                        ));
                    }
                    if let Some(slot) = depth_of.get_mut(node) {
                        *slot = Some(d);
                    }
                }
                break;
            }
            if chain.contains(&cursor) {
                return Err(ApiError::bad_request_coded(
                    "assembly_space_cycle",
                    "cycle detected in blueprint space parent_slug references",
                ));
            }
            chain.push(cursor);
            let parent = raw_spaces.get(cursor).and_then(|s| s.parent_slug.as_deref());
            match parent {
                None => {
                    // Workspace root is depth 0; top-level space is depth 1.
                    let mut d: i16 = 0;
                    for &node in chain.iter().rev() {
                        d = d.saturating_add(1);
                        if d > MAX_SPACE_DEPTH {
                            return Err(ApiError::bad_request_coded(
                                "space_depth_exceeded",
                                format!("space nesting depth cannot exceed {MAX_SPACE_DEPTH}"),
                            ));
                        }
                        if let Some(slot) = depth_of.get_mut(node) {
                            *slot = Some(d);
                        }
                    }
                    break;
                }
                Some(parent_slug) => {
                    let Some(&parent_idx) = slug_to_idx.get(parent_slug) else {
                        return Err(ApiError::bad_request_coded(
                            "assembly_parent_not_found",
                            format!("parent_slug '{parent_slug}' does not match any space in the blueprint"),
                        ));
                    };
                    cursor = parent_idx;
                }
            }
        }
    }

    let mut order: Vec<usize> = (0..raw_spaces.len()).collect();
    order.sort_by_key(|&idx| (depth_of.get(idx).copied().flatten().unwrap_or(0), idx));
    let mut ordered_spaces: Vec<NormalizedSpace> = Vec::with_capacity(raw_spaces.len());
    let mut by_index: HashMap<usize, NormalizedSpace> = raw_spaces.into_iter().enumerate().collect();
    for idx in order {
        if let Some(space) = by_index.remove(&idx) {
            ordered_spaces.push(space);
        }
    }

    // Validate forms + field schemas + bounded CEL expressions.
    let mut forms: Vec<NormalizedForm> = Vec::with_capacity(blueprint.forms.len());
    let mut seen_form_keys: HashSet<(String, String)> = HashSet::with_capacity(blueprint.forms.len());
    let mut cel_count: usize = 0;
    for (fidx, form) in blueprint.forms.iter().enumerate() {
        let space_slug = validate_slug(&form.space_slug)?;
        if !slug_to_idx.contains_key(&space_slug) {
            return Err(ApiError::bad_request_coded(
                "assembly_form_space_not_found",
                format!("form '{}' references unknown space_slug '{space_slug}'", form.key),
            ));
        }
        let key =
            normalize_key(&form.key).map_err(|msg| ApiError::bad_request_coded("assembly_form_key_invalid", msg))?;
        if !seen_form_keys.insert((space_slug.clone(), key.clone())) {
            return Err(ApiError::bad_request_coded(
                "assembly_duplicate_form_key",
                format!("duplicate form key '{key}' in space '{space_slug}'"),
            ));
        }
        let name = validate_name(&form.name)?;
        if form.fields.len() > MAX_ASSEMBLY_FIELDS_PER_FORM {
            return Err(ApiError::bad_request_coded(
                "assembly_form_fields_limit_exceeded",
                format!("form '{key}' cannot declare more than {MAX_ASSEMBLY_FIELDS_PER_FORM} fields"),
            ));
        }
        if let Some(transitions) = &form.transitions {
            if transitions.len() > MAX_ASSEMBLY_TRANSITIONS_PER_FORM {
                return Err(ApiError::bad_request_coded(
                    "assembly_form_transitions_limit_exceeded",
                    format!("form '{key}' cannot declare more than {MAX_ASSEMBLY_TRANSITIONS_PER_FORM} transitions"),
                ));
            }
            for (tr_idx, tr) in transitions.iter().enumerate() {
                if !tr.is_object() {
                    return Err(ApiError::bad_request_coded(
                        "assembly_transition_invalid",
                        format!("forms[{fidx}].transitions[{tr_idx}] must be a JSON object"),
                    ));
                }
            }
        }

        // Run structural schema validation BEFORE compiling arbitrary CEL expressions.
        let mut schema_obj = Map::new();
        schema_obj.insert("version".to_owned(), json!("sv.form.schema.v2"));
        schema_obj.insert("fields".to_owned(), Value::Array(form.fields.clone()));
        if let Some(transitions) = &form.transitions
            && !transitions.is_empty()
        {
            schema_obj.insert("transitions".to_owned(), Value::Array(transitions.clone()));
        }
        let schema = ensure_schema_field_ids(Value::Object(schema_obj))
            .map_err(|msg| ApiError::bad_request_coded("assembly_form_schema_invalid", msg))?;
        validate_schema(&schema).map_err(|msg| ApiError::bad_request_coded("assembly_form_schema_invalid", msg))?;

        for (fld_idx, field) in form.fields.iter().enumerate() {
            validate_cel_in_value(field, &format!("forms[{fidx}].fields[{fld_idx}]"), 0, &mut cel_count)?;
        }
        if let Some(transitions) = &form.transitions {
            for (tr_idx, tr) in transitions.iter().enumerate() {
                validate_cel_in_value(tr, &format!("forms[{fidx}].transitions[{tr_idx}]"), 0, &mut cel_count)?;
            }
        }

        forms.push(NormalizedForm {
            space_slug,
            key,
            name,
            schema,
        });
    }

    // Validate links between blueprint spaces.
    let mut links: Vec<NormalizedLink> = Vec::with_capacity(blueprint.links.len());
    let mut seen_links: HashSet<(String, String, String)> = HashSet::with_capacity(blueprint.links.len());
    for link in &blueprint.links {
        let source_space_slug = validate_slug(&link.source_space_slug)?;
        let target_space_slug = validate_slug(&link.target_space_slug)?;
        if !slug_to_idx.contains_key(&source_space_slug) {
            return Err(ApiError::bad_request_coded(
                "assembly_link_space_not_found",
                format!("link source_space_slug '{source_space_slug}' does not exist in blueprint"),
            ));
        }
        if !slug_to_idx.contains_key(&target_space_slug) {
            return Err(ApiError::bad_request_coded(
                "assembly_link_space_not_found",
                format!("link target_space_slug '{target_space_slug}' does not exist in blueprint"),
            ));
        }
        if source_space_slug == target_space_slug {
            return Err(ApiError::bad_request_coded(
                "assembly_self_link",
                "a space cannot link to itself",
            ));
        }
        let relation_type = validate_relation_type(&link.relation_type)?;
        if !seen_links.insert((
            source_space_slug.clone(),
            target_space_slug.clone(),
            relation_type.clone(),
        )) {
            return Err(ApiError::bad_request_coded(
                "assembly_duplicate_link",
                format!("duplicate link ({source_space_slug} -> {target_space_slug}, {relation_type})"),
            ));
        }
        links.push(NormalizedLink {
            source_space_slug,
            target_space_slug,
            relation_type,
        });
    }

    let public_modules: Vec<String> = public_modules_set.into_iter().collect();
    let has_public_sites = !public_modules.is_empty();
    let mut warnings = Vec::new();
    if has_public_sites {
        warnings.push(
            "Blueprint mounts public storefront module(s) (`site`); review public exposure before publishing."
                .to_owned(),
        );
    }
    if let Some(provider) = &payment_provider {
        warnings.push(format!(
            "Blueprint requests payment provider '{provider}'; configure encrypted gateway credentials and webhook signing secret before accepting live payments."
        ));
    }

    let public_exposure = PublicExposureReport {
        has_public_sites,
        public_modules,
        requested_payment_provider: payment_provider.clone(),
    };

    let digest_input = canonicalize_json(&json!({
        "schema": ASSEMBLY_SCHEMA_V1,
        "title": title,
        "summary": summary,
        "region_code": region_code,
        "default_locale": default_locale,
        "spaces": ordered_spaces.iter().map(|s| json!({
            "parent_slug": s.parent_slug,
            "slug": s.slug,
            "name": s.name,
            "node_kind": s.node_kind.as_str(),
            "icon": s.icon,
            "modules": s.modules.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "forms": blueprint.forms,
        "links": links.iter().map(|l| json!({
            "source_space_slug": l.source_space_slug,
            "target_space_slug": l.target_space_slug,
            "relation_type": l.relation_type,
        })).collect::<Vec<_>>(),
        "public_exposure": public_exposure,
    }));
    let canonical_bytes = serde_json::to_vec(&digest_input).map_err(|_| ApiError::Internal)?;
    let digest = hex::encode(Sha256::digest(&canonical_bytes));

    let preflight = PreflightReport {
        spaces_count: ordered_spaces.len(),
        forms_count: forms.len(),
        mounts_count,
        links_count: links.len(),
        public_exposure,
        warnings,
        digest,
    };

    Ok(NormalizedBlueprint {
        title,
        summary,
        region_code,
        default_locale,
        ordered_spaces,
        forms,
        links,
        payment_provider,
        preflight,
    })
}

/// Zero-trust preflight validation and digest computation for an `sv.assembly.v1` blueprint.
pub fn preflight_assembly(blueprint: &AppAssemblyBlueprint) -> Result<PreflightReport, ApiError> {
    Ok(validate_and_normalize(blueprint)?.preflight)
}

#[derive(Debug, FromQueryResult)]
struct AssemblyDraftRow {
    id: Uuid,
    workspace_id: Uuid,
    spec: Value,
    validation: Value,
    author_kind: String,
    author_id: Uuid,
    author_name: Option<String>,
    note: Option<String>,
    status: String,
    result: Option<Value>,
    created_at: Timestamp,
    reviewed_at: Option<Timestamp>,
}

#[derive(Debug, FromQueryResult)]
struct RootSpaceRow {
    id: Uuid,
    path: Vec<Uuid>,
    depth: i16,
}

async fn ensure_workspace_root_in_tx(tx: &DatabaseTransaction, workspace_id: Uuid) -> Result<RootSpaceRow, ApiError> {
    if let Some(root) = RootSpaceRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, path, depth FROM sv_spaces WHERE workspace_id = $1 AND is_system_root = true",
        vec![workspace_id.into()],
    ))
    .one(tx)
    .await?
    {
        return Ok(root);
    }

    let root_id = Uuid::new_v4();
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO sv_spaces (\
            id, workspace_id, parent_id, path, depth, node_kind, slug, name, icon, \
            inherit_acl, is_system_root, region_code, default_locale, position, properties\
         ) VALUES (\
            $1, $2, NULL, ARRAY[$1]::uuid[], 0, 'workspace_root', '_root', 'Workspace Root', \
            'workspace', true, true, 'global', NULL, 0, '{}'::jsonb\
         ) ON CONFLICT DO NOTHING",
        vec![root_id.into(), workspace_id.into()],
    ))
    .await?;

    RootSpaceRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, path, depth FROM sv_spaces WHERE workspace_id = $1 AND is_system_root = true",
        vec![workspace_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(|| ApiError::not_found("workspace not found"))
}

fn format_assembly_item(row: &AssemblyDraftRow) -> Value {
    let title = row
        .spec
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Untitled Assembly")
        .to_owned();
    let summary = row.spec.get("summary").and_then(Value::as_str).unwrap_or("").to_owned();
    json!({
        "draft_id": row.id,
        "workspace_id": row.workspace_id,
        "status": row.status,
        "title": title,
        "summary": summary,
        "author_kind": row.author_kind,
        "author_id": row.author_id,
        "author_name": row.author_name,
        "note": row.note,
        "preflight": row.validation,
        "blueprint": row.spec,
        "result": row.result,
        "created_at": row.created_at.to_rfc3339(),
        "reviewed_at": row.reviewed_at.map(Timestamp::to_rfc3339),
    })
}

#[derive(Debug, FromQueryResult)]
struct BotScopeRow {
    project_scope: String,
    is_runner: bool,
}

#[derive(Debug, FromQueryResult)]
struct CountRow {
    total: i64,
}

async fn ensure_workspace_wide_bot(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    bot_ctx: Option<&BotAuthContext>,
) -> Result<(), ApiError> {
    let Some(bot) = bot_ctx else {
        return Ok(());
    };
    let row = BotScopeRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT wb.project_scope, EXISTS(SELECT 1 FROM bot_runners br WHERE br.bot_id = wb.id) AS is_runner \
         FROM workspace_bots wb \
         WHERE wb.id = $1 AND wb.workspace_id = $2",
        vec![bot.bot_id.into(), workspace_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::forbidden("bot does not belong to this workspace"))?;
    if row.is_runner || row.project_scope != "all" {
        return Err(ApiError::forbidden(
            "project-scoped bots cannot access workspace app assemblies",
        ));
    }
    Ok(())
}

async fn count_pending_assemblies_workspace(db: &impl ConnectionTrait, workspace_id: Uuid) -> Result<i64, ApiError> {
    Ok(CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS total FROM artefact_drafts \
         WHERE workspace_id = $1 AND kind = 'app_assembly' AND status = 'pending'",
        vec![workspace_id.into()],
    ))
    .one(db)
    .await?
    .map_or(0, |r| r.total))
}

async fn count_pending_assemblies_author(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    author_kind: &str,
    author_id: Uuid,
) -> Result<i64, ApiError> {
    Ok(CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS total FROM artefact_drafts \
         WHERE workspace_id = $1 AND kind = 'app_assembly' AND status = 'pending' \
           AND author_kind = $2 AND author_id = $3",
        vec![workspace_id.into(), author_kind.to_owned().into(), author_id.into()],
    ))
    .one(db)
    .await?
    .map_or(0, |r| r.total))
}

/// `POST /api/v1/workspaces/{workspace_id}/assemblies/propose`
pub async fn propose_assembly(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Json(req): Json<ProposeAssemblyRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot_ctx = bot.as_ref().map(|Extension(ctx)| ctx);
    if let Some(b) = bot_ctx {
        ensure_bot_permission(b, BotPermission::Write)?;
    }
    ensure_workspace_wide_bot(&state.db, workspace_id, bot_ctx).await?;
    let (_actor_id, role, _is_bot) = require_workspace_access_from_auth(&state, &claims, bot_ctx, workspace_id).await?;
    if !matches!(role.as_str(), "owner" | "admin" | "member") {
        return Err(ApiError::forbidden("viewers cannot propose app assemblies"));
    }

    if let Some(note) = &req.note
        && note.chars().count() > 2000
    {
        return Err(ApiError::bad_request_coded(
            "note_too_long",
            "note cannot exceed 2000 characters",
        ));
    }

    let blueprint_json = serde_json::to_value(&req.blueprint).map_err(|_| ApiError::Internal)?;
    if serde_json::to_vec(&blueprint_json).map_or(true, |bytes| bytes.len() > MAX_ASSEMBLY_SPEC_BYTES) {
        return Err(ApiError::bad_request_coded(
            "draft_too_large",
            "the assembly blueprint exceeds the maximum allowed size",
        ));
    }

    let (author_kind, author_id) = match bot_ctx {
        Some(b) => ("bot", b.bot_id),
        None => (
            "user",
            Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_owned()))?,
        ),
    };

    // Enforce rate and pending quotas BEFORE compiling CEL expressions so throttled callers cannot
    // burn CPU during validation.
    if super::store::count_last_minute(&state.db, author_kind, author_id).await? >= ASSEMBLY_CREATIONS_PER_MINUTE {
        return Err(super::handlers::rate_limited("too many drafts in the last minute"));
    }
    if count_pending_assemblies_author(&state.db, workspace_id, author_kind, author_id).await?
        >= MAX_PENDING_ASSEMBLIES_PER_AUTHOR
        || count_pending_assemblies_workspace(&state.db, workspace_id).await? >= MAX_PENDING_ASSEMBLIES_PER_WORKSPACE
    {
        return Err(super::handlers::rate_limited(
            "too many pending app assembly drafts; review or withdraw existing ones first",
        ));
    }

    let normalized = validate_and_normalize(&req.blueprint)?;

    let draft_id = Uuid::new_v4();
    let preflight_json = serde_json::to_value(&normalized.preflight).map_err(|_| ApiError::Internal)?;
    let target_json = json!({
        "schema": ASSEMBLY_SCHEMA_V1,
        "title": normalized.title,
        "summary": normalized.summary,
        "region_code": normalized.region_code,
        "payment_provider": normalized.payment_provider,
    });

    let tx = state.db.begin().await?;
    super::store::lock_author(&tx, author_id).await?;
    super::store::lock_author(&tx, workspace_id).await?;
    if super::store::count_last_minute(&tx, author_kind, author_id).await? >= ASSEMBLY_CREATIONS_PER_MINUTE {
        return Err(super::handlers::rate_limited("too many drafts in the last minute"));
    }
    if count_pending_assemblies_author(&tx, workspace_id, author_kind, author_id).await?
        >= MAX_PENDING_ASSEMBLIES_PER_AUTHOR
        || count_pending_assemblies_workspace(&tx, workspace_id).await? >= MAX_PENDING_ASSEMBLIES_PER_WORKSPACE
    {
        return Err(super::handlers::rate_limited(
            "too many pending app assembly drafts; review or withdraw existing ones first",
        ));
    }
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO artefact_drafts \
         (id, workspace_id, project_id, kind, target, spec, author_kind, author_id, note, \
          validation, capability_diff, review_digest, status) \
         VALUES ($1, $2, NULL, $3, $4, $5, $6, $7, $8, $9, '[]'::jsonb, $10, 'pending')",
        vec![
            draft_id.into(),
            workspace_id.into(),
            KIND_APP_ASSEMBLY.to_owned().into(),
            target_json.into(),
            blueprint_json.clone().into(),
            author_kind.to_owned().into(),
            author_id.into(),
            req.note.into(),
            preflight_json.into(),
            normalized.preflight.digest.clone().into(),
        ],
    ))
    .await?;
    tx.commit().await?;

    Ok(ApiResponse::success(json!({
        "draft_id": draft_id,
        "status": "pending",
        "preflight": normalized.preflight,
        "blueprint": blueprint_json,
    })))
}

/// `GET /api/v1/workspaces/{workspace_id}/assemblies`
pub async fn list_assemblies(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Query(query): Query<ListAssembliesQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let bot_ctx = bot.as_ref().map(|Extension(ctx)| ctx);
    if let Some(b) = bot_ctx {
        ensure_bot_permission(b, BotPermission::Read)?;
    }
    ensure_workspace_wide_bot(&state.db, workspace_id, bot_ctx).await?;
    require_workspace_access_from_auth(&state, &claims, bot_ctx, workspace_id).await?;

    let status_filter = query.status.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let (sql, values) = match status_filter {
        None => (
            "SELECT d.id, d.workspace_id, d.spec, d.validation, d.author_kind, d.author_id, \
                    CASE d.author_kind \
                      WHEN 'bot' THEN (SELECT b.name::text FROM workspace_bots b WHERE b.id = d.author_id) \
                      ELSE (SELECT u.name::text FROM users u WHERE u.id = d.author_id) END AS author_name, \
                    d.note, d.status, d.result, d.created_at, d.reviewed_at \
             FROM artefact_drafts d \
             WHERE d.workspace_id = $1 AND d.kind = 'app_assembly' \
               AND d.status IN ('pending', 'approved', 'committed') \
             ORDER BY d.created_at DESC \
             LIMIT 100",
            vec![workspace_id.into()],
        ),
        Some("all") => (
            "SELECT d.id, d.workspace_id, d.spec, d.validation, d.author_kind, d.author_id, \
                    CASE d.author_kind \
                      WHEN 'bot' THEN (SELECT b.name::text FROM workspace_bots b WHERE b.id = d.author_id) \
                      ELSE (SELECT u.name::text FROM users u WHERE u.id = d.author_id) END AS author_name, \
                    d.note, d.status, d.result, d.created_at, d.reviewed_at \
             FROM artefact_drafts d \
             WHERE d.workspace_id = $1 AND d.kind = 'app_assembly' \
             ORDER BY d.created_at DESC \
             LIMIT 100",
            vec![workspace_id.into()],
        ),
        Some(status @ ("pending" | "approved" | "committed" | "rejected" | "cancelled")) => (
            "SELECT d.id, d.workspace_id, d.spec, d.validation, d.author_kind, d.author_id, \
                    CASE d.author_kind \
                      WHEN 'bot' THEN (SELECT b.name::text FROM workspace_bots b WHERE b.id = d.author_id) \
                      ELSE (SELECT u.name::text FROM users u WHERE u.id = d.author_id) END AS author_name, \
                    d.note, d.status, d.result, d.created_at, d.reviewed_at \
             FROM artefact_drafts d \
             WHERE d.workspace_id = $1 AND d.kind = 'app_assembly' AND d.status = $2 \
             ORDER BY d.created_at DESC \
             LIMIT 100",
            vec![workspace_id.into(), status.to_owned().into()],
        ),
        Some(_) => {
            return Err(ApiError::bad_request_coded(
                "assembly_status_invalid",
                "status must be one of: pending, approved, committed, rejected, cancelled, all",
            ));
        }
    };

    let rows = AssemblyDraftRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .all(&state.db)
        .await?;

    let assemblies: Vec<Value> = rows.iter().map(format_assembly_item).collect();
    Ok(ApiResponse::success(json!({ "assemblies": assemblies })))
}

/// `POST /api/v1/workspaces/{workspace_id}/assemblies/{draft_id}/commit`
///
/// Executes the entire `sv.assembly.v1` blueprint atomically inside ONE `WsMode::Fence`
/// `PostgreSQL` transaction. Any error rolls back 100% cleanly with zero partial residue.
pub async fn commit_assembly(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, draft_id)): Path<(Uuid, Uuid)>,
    body: Option<Json<CommitAssemblyRequest>>,
) -> Result<impl IntoResponse, ApiError> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let bot_ctx = bot.as_ref().map(|Extension(ctx)| ctx);
    if let Some(b) = bot_ctx {
        ensure_bot_permission(b, BotPermission::Admin)?;
    }
    if let Some(comment) = &req.comment
        && comment.chars().count() > 2000
    {
        return Err(ApiError::bad_request_coded(
            "comment_too_long",
            "comment cannot exceed 2000 characters",
        ));
    }

    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_owned()))?;

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks.writer(&claims, bot_ctx, WriterScope::WorkspaceAdminSeat).await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let root = ensure_workspace_root_in_tx(locks.tx(), workspace_id).await?;
    let locks = locks.spaces(&[root.id]).await?;
    let tx = locks.tx();

    let draft = locks::lock_draft_in_workspace(tx, workspace_id, draft_id)
        .await?
        .filter(|d| d.kind == KIND_APP_ASSEMBLY)
        .ok_or_else(|| ApiError::not_found("assembly draft not found"))?;

    if draft.status == "committed" {
        return Err(ApiError::conflict_coded(
            "assembly_already_committed",
            "this assembly blueprint has already been committed",
            None,
        ));
    }
    if draft.status != "pending" && draft.status != "approved" {
        return Err(ApiError::conflict_coded(
            "assembly_not_committable",
            "only pending or approved assembly blueprints can be committed",
            Some(json!({ "status": draft.status })),
        ));
    }

    let blueprint: AppAssemblyBlueprint = serde_json::from_value(draft.spec.clone()).map_err(|err| {
        ApiError::bad_request_coded("assembly_blueprint_corrupt", format!("invalid stored blueprint: {err}"))
    })?;
    let normalized = validate_and_normalize(&blueprint)?;

    let Some(expected_digest) = req.digest.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ApiError::bad_request_coded(
            "assembly_digest_required",
            "preflight digest is required to commit an assembly",
        ));
    };
    if normalized.preflight.digest != draft.review_digest {
        return Err(ApiError::conflict_coded(
            "assembly_digest_mismatch",
            "stored assembly blueprint does not match its reviewed digest",
            Some(json!({ "expected_digest": normalized.preflight.digest })),
        ));
    }
    if expected_digest != draft.review_digest {
        return Err(ApiError::conflict_coded(
            "assembly_digest_mismatch",
            "the provided preflight digest does not match this blueprint",
            Some(json!({ "expected_digest": normalized.preflight.digest })),
        ));
    }

    // 1. Create spaces, backing projects, and mounts in topological parent-first order.
    let mut created_spaces_by_slug: HashMap<String, (Uuid, Vec<Uuid>, i16)> =
        HashMap::with_capacity(normalized.ordered_spaces.len());
    let mut spaces_out: Vec<Value> = Vec::with_capacity(normalized.ordered_spaces.len());
    let mut mounts_out: Vec<Value> = Vec::with_capacity(normalized.preflight.mounts_count);

    let mount_regions = vec![normalized.region_code.clone()];
    let mount_locales: Vec<String> = normalized.default_locale.clone().into_iter().collect();

    for (pos_idx, space) in normalized.ordered_spaces.iter().enumerate() {
        let slug_exists = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM sv_spaces WHERE workspace_id = $1 AND slug = $2 AND archived_at IS NULL",
                vec![workspace_id.into(), space.slug.clone().into()],
            ))
            .await?
            .is_some();
        if slug_exists {
            return Err(ApiError::conflict_coded(
                "space_slug_conflict",
                format!(
                    "an active space with slug '{}' already exists in the workspace",
                    space.slug
                ),
                None,
            ));
        }

        let (parent_id, parent_path, parent_depth) = match space.parent_slug.as_deref() {
            Some(pslug) => created_spaces_by_slug.get(pslug).cloned().ok_or(ApiError::Internal)?,
            None => (root.id, root.path.clone(), root.depth),
        };
        let depth = parent_depth.saturating_add(1);
        if depth > MAX_SPACE_DEPTH {
            return Err(ApiError::bad_request_coded(
                "space_depth_exceeded",
                format!("space nesting depth cannot exceed {MAX_SPACE_DEPTH}"),
            ));
        }

        let space_id = Uuid::new_v4();
        let mut path = parent_path;
        path.push(space_id);

        // Backing project row (`is_backing_space = true`).
        let project_key = backing_project_key(space_id);
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO projects (\
                id, workspace_id, key, name, description, type_key, type_settings, \
                workflow_id, is_backing_space, created_by, created_at, updated_at\
             ) VALUES (\
                $1, $2, $3, $4, '', NULL, '{}'::jsonb, NULL, true, $5, now(), now()\
             )",
            vec![
                space_id.into(),
                workspace_id.into(),
                project_key.into(),
                space.name.clone().into(),
                actor_id.into(),
            ],
        ))
        .await?;

        let position = i32::try_from(pos_idx).unwrap_or(0);
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sv_spaces (\
                id, workspace_id, parent_id, path, depth, node_kind, slug, name, icon, \
                inherit_acl, is_system_root, region_code, default_locale, position, properties\
             ) VALUES (\
                $1, $2, $3, $4, $5, $6, $7, $8, $9, true, false, $10, $11, $12, '{}'::jsonb\
             )",
            vec![
                space_id.into(),
                workspace_id.into(),
                parent_id.into(),
                path.clone().into(),
                depth.into(),
                space.node_kind.as_str().to_owned().into(),
                space.slug.clone().into(),
                space.name.clone().into(),
                space.icon.clone().into(),
                normalized.region_code.clone().into(),
                normalized.default_locale.clone().into(),
                position.into(),
            ],
        ))
        .await?;

        for (midx, module_kind) in space.modules.iter().copied().enumerate() {
            let mount_id = Uuid::new_v4();
            let mpos = i32::try_from(midx).unwrap_or(0);
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO sv_mounts (\
                    id, workspace_id, space_id, module_kind, target_id, mount_mode, \
                    position, enabled, regions, locales, config\
                 ) VALUES ($1, $2, $3, $4, NULL, $5, $6, true, $7, $8, '{}'::jsonb)",
                vec![
                    mount_id.into(),
                    workspace_id.into(),
                    space_id.into(),
                    module_kind.as_str().to_owned().into(),
                    MountMode::Owned.as_str().to_owned().into(),
                    mpos.into(),
                    mount_regions.clone().into(),
                    mount_locales.clone().into(),
                ],
            ))
            .await?;
            mounts_out.push(json!({
                "id": mount_id,
                "space_id": space_id,
                "module_kind": module_kind.as_str(),
            }));
        }

        created_spaces_by_slug.insert(space.slug.clone(), (space_id, path, depth));
        spaces_out.push(json!({
            "id": space_id,
            "slug": space.slug,
            "name": space.name,
            "node_kind": space.node_kind.as_str(),
            "parent_id": parent_id,
            "depth": depth,
        }));
    }

    // 2. Create project_forms inside the same transaction via the native forms create pipeline.
    let mut forms_out: Vec<Value> = Vec::with_capacity(normalized.forms.len());
    for form in &normalized.forms {
        let Some((space_id, _, _)) = created_spaces_by_slug.get(&form.space_slug) else {
            return Err(ApiError::Internal);
        };
        let created = create_form_in_transaction(
            tx,
            NativeFormCreateRequest {
                form_id: None,
                workspace_id,
                project_id: *space_id,
                key: form.key.clone(),
                name: form.name.clone(),
                description: String::new(),
                icon: None,
                color: None,
                title_template: None,
                schema: form.schema.clone(),
                detail_layout: json!({}),
                created_by: if bot_ctx.is_some() { None } else { Some(actor_id) },
                source: json!({
                    "type": if bot_ctx.is_some() { "bot" } else { "user" },
                    "actor_id": actor_id,
                    "origin": "app_assembly",
                    "draft_id": draft_id,
                }),
                change_summary: format!("assembled via sv.assembly.v1 draft {draft_id}"),
            },
        )
        .await?;
        forms_out.push(json!({
            "id": created.id,
            "space_id": space_id,
            "space_slug": form.space_slug,
            "key": created.key,
            "name": created.name,
        }));
    }

    // 3. Create sv_links between the newly assembled spaces.
    let mut links_out: Vec<Value> = Vec::with_capacity(normalized.links.len());
    for link in &normalized.links {
        let Some((source_space_id, _, _)) = created_spaces_by_slug.get(&link.source_space_slug) else {
            return Err(ApiError::Internal);
        };
        let Some((target_space_id, _, _)) = created_spaces_by_slug.get(&link.target_space_slug) else {
            return Err(ApiError::Internal);
        };
        let link_id = Uuid::new_v4();
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sv_links (\
                id, workspace_id, source_kind, source_id, source_space_id, \
                target_kind, target_id, target_space_id, relation_type, metadata, created_by\
             ) VALUES ($1, $2, 'space', $3, $4, 'space', $5, $6, $7, '{}'::jsonb, $8)",
            vec![
                link_id.into(),
                workspace_id.into(),
                source_space_id.to_string().into(),
                Some(*source_space_id).into(),
                target_space_id.to_string().into(),
                Some(*target_space_id).into(),
                link.relation_type.clone().into(),
                if bot_ctx.is_some() {
                    None::<Uuid>
                } else {
                    Some(actor_id)
                }
                .into(),
            ],
        ))
        .await?;
        links_out.push(json!({
            "id": link_id,
            "source_space_id": source_space_id,
            "target_space_id": target_space_id,
            "relation_type": link.relation_type,
        }));
    }

    // 4. Mark draft as committed and persist the commit result inside the same transaction.
    let commit_result = json!({
        "draft_id": draft_id,
        "status": "committed",
        "digest": normalized.preflight.digest,
        "spaces": spaces_out,
        "forms": forms_out,
        "mounts": mounts_out,
        "links": links_out,
    });

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE artefact_drafts \
         SET status = 'committed', \
             reviewed_by = $1, \
             reviewed_at = now(), \
             review_comment = COALESCE($2, review_comment), \
             result = $3 \
         WHERE id = $4 AND workspace_id = $5",
        vec![
            actor_id.into(),
            req.comment.into(),
            commit_result.clone().into(),
            draft_id.into(),
            workspace_id.into(),
        ],
    ))
    .await?;

    locks.commit().await?;
    Ok(ApiResponse::success(commit_result))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn sample_blueprint() -> AppAssemblyBlueprint {
        AppAssemblyBlueprint {
            schema: ASSEMBLY_SCHEMA_V1.to_owned(),
            title: "Neighborhood Coffee Shop".to_owned(),
            summary: "Online menu storefront, orders form, and kitchen ops".to_owned(),
            region_code: "global".to_owned(),
            default_locale: Some("en".to_owned()),
            spaces: vec![
                AssemblySpaceSpec {
                    parent_slug: None,
                    slug: "coffee-hq".to_owned(),
                    name: "Coffee HQ".to_owned(),
                    node_kind: "store".to_owned(),
                    icon: Some("store".to_owned()),
                    modules: vec!["forms".to_owned(), "site".to_owned()],
                },
                AssemblySpaceSpec {
                    parent_slug: Some("coffee-hq".to_owned()),
                    slug: "kitchen-ops".to_owned(),
                    name: "Kitchen Ops".to_owned(),
                    node_kind: "space".to_owned(),
                    icon: None,
                    modules: vec!["work_items".to_owned(), "board".to_owned()],
                },
            ],
            forms: vec![AssemblyFormSpec {
                space_slug: "coffee-hq".to_owned(),
                key: "orders".to_owned(),
                name: "Coffee Orders".to_owned(),
                fields: vec![
                    json!({"key": "customer_name", "label": "Customer", "type": "text", "required": true}),
                    json!({"key": "cups", "label": "Cups", "type": "number", "required": true}),
                ],
                transitions: Some(vec![
                    json!({"key": "confirm", "from": "new", "to": "confirmed", "guard": "record.cups > 0"}),
                ]),
            }],
            links: vec![AssemblyLinkSpec {
                source_space_slug: "coffee-hq".to_owned(),
                target_space_slug: "kitchen-ops".to_owned(),
                relation_type: "fulfills_in".to_owned(),
            }],
            payment_provider: Some("stripe".to_owned()),
        }
    }

    #[test]
    fn preflight_validates_blueprint_and_produces_deterministic_digest() {
        let bp = sample_blueprint();
        let report_a = preflight_assembly(&bp).expect("valid preflight");
        let report_b = preflight_assembly(&bp).expect("deterministic preflight");
        assert_eq!(report_a, report_b);
        assert_eq!(report_a.spaces_count, 2);
        assert_eq!(report_a.forms_count, 1);
        assert_eq!(report_a.mounts_count, 4);
        assert_eq!(report_a.links_count, 1);
        assert!(report_a.public_exposure.has_public_sites);
        assert_eq!(report_a.public_exposure.public_modules, ["site"]);
        assert_eq!(
            report_a.public_exposure.requested_payment_provider.as_deref(),
            Some("stripe")
        );
        assert_eq!(report_a.digest.len(), 64);
        assert!(!report_a.warnings.is_empty());
    }

    #[test]
    fn preflight_rejects_bad_cel_cycles_and_excess_spaces() {
        let mut bad_cel = sample_blueprint();
        bad_cel.forms[0].transitions = Some(vec![json!({"key": "bad", "guard": "record.cups >>>"})]);
        assert!(preflight_assembly(&bad_cel).is_err());

        let mut cyclic = sample_blueprint();
        cyclic.spaces[0].parent_slug = Some("kitchen-ops".to_owned());
        assert!(preflight_assembly(&cyclic).is_err());

        let mut too_many = sample_blueprint();
        too_many.spaces = (0..25)
            .map(|i| AssemblySpaceSpec {
                parent_slug: None,
                slug: format!("space-{i}"),
                name: format!("Space {i}"),
                node_kind: "space".to_owned(),
                icon: None,
                modules: vec![],
            })
            .collect();
        too_many.forms.clear();
        too_many.links.clear();
        assert!(preflight_assembly(&too_many).is_err());

        let mut bad_provider = sample_blueprint();
        bad_provider.payment_provider = Some("unknown_pay".to_owned());
        assert!(preflight_assembly(&bad_provider).is_err());

        // Excess fields in a single form rejected before CEL compilation.
        let mut too_many_fields = sample_blueprint();
        too_many_fields.forms[0].fields = (0..=MAX_ASSEMBLY_FIELDS_PER_FORM)
            .map(|i| json!({"key": format!("f_{i}"), "label": format!("F {i}"), "type": "text"}))
            .collect();
        too_many_fields.forms[0].transitions = None;
        assert!(preflight_assembly(&too_many_fields).is_err());

        // Excess CEL expressions across blueprint rejected.
        let mut too_many_cel = sample_blueprint();
        too_many_cel.forms = (0..2)
            .map(|form_idx| AssemblyFormSpec {
                space_slug: "coffee-hq".to_owned(),
                key: format!("form_{form_idx}"),
                name: format!("Form {form_idx}"),
                fields: (0..140)
                    .map(|i| {
                        json!({
                            "key": format!("f_{i}"),
                            "label": format!("F {i}"),
                            "type": "text",
                            "conditional": { "visible_if": "true" }
                        })
                    })
                    .collect(),
                transitions: None,
            })
            .collect();
        assert!(preflight_assembly(&too_many_cel).is_err());
    }
}
