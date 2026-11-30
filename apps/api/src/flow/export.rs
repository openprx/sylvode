//! Authorization-fenced Flow package export application service.

use crate::flow::json_value::FlowJson;
use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;

use base64::Engine as _;
use collab_core::{CollabEngine, LoroCollabEngine};
use platform::timestamp::Timestamp;
use sea_orm::{AccessMode, ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, IsolationLevel, Statement};
use sea_orm::{TransactionTrait, Value as DbValue};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::Duration;
use uuid::Uuid;

use crate::error::{ApiError, ApiErrorKind};

use super::collab::authz::{self, PermissionLevel};
use super::event_policy::{
    flow_event_has_public_payload, redact_flow_event_metadata_for_delivery, redact_flow_event_payload_for_delivery,
};
use super::package::{
    ENGINE_CRATE_VERSION, ENGINE_NAME, ENGINE_WIRE_FORMAT_VERSION, ExportPackageManifest, ExportPolicy, PackageCounts,
    PackageEngine, PackageHistory, PackageMemberInput, PackageProducer, PackageProject, PackageSource, build_package,
    verify_package,
};

const EXPORT_ARTIFACT_TTL_MINUTES: i64 = 30;

/// `policy_rejected.details.reason` for a package export of a Record under field secrecy
/// (`error-mapping-v1.md`, 2026-10-10).
const FIELD_SECRECY_REASON: &str = "field_secrecy";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    Object(Uuid),
    Workspace {
        workspace_id: Uuid,
        project_id: Option<Uuid>,
    },
}

impl ExportScope {
    const fn workspace_id_hint(self) -> Option<Uuid> {
        match self {
            Self::Object(_) => None,
            Self::Workspace { workspace_id, .. } => Some(workspace_id),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExportPrincipal {
    pub id: Uuid,
    pub kind: String,
    pub role: String,
    pub workspace_export_capability: bool,
}

#[derive(Debug, Clone)]
pub struct CreateExportRequest {
    pub object_types: Option<Vec<String>>,
    pub scope: ExportScope,
    pub format: String,
    pub at_seq: Option<i64>,
    pub include_history: bool,
    pub idempotency_key: String,
    pub source_head: String,
    pub principal: ExportPrincipal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportJobReceipt {
    pub job_id: Uuid,
    pub status: String,
    pub format: String,
    pub workspace_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_id: Option<Uuid>,
    pub package_schema: String,
    pub checksum: String,
    pub size: u64,
    pub expires_at: String,
    /// The stable error code of a `failed` job; absent for every other status. A failed job has
    /// no artifact, so its `checksum` is empty and its `size` is 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, FromQueryResult)]
struct ExportObjectRow {
    id: Uuid,
    workspace_id: Uuid,
    project_id: Option<Uuid>,
    parent_id: Option<Uuid>,
    object_type: String,
    lifecycle_status: String,
    governance_metadata: Value,
    document_id: Uuid,
    engine: String,
    format_version: String,
    snapshot: Vec<u8>,
    snapshot_checksum: String,
    snapshot_frontier: Vec<u8>,
    snapshot_seq: i64,
    head_frontier: Vec<u8>,
    head_seq: i64,
    projection_seq: i64,
    projection_frontier: Vec<u8>,
    title: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    archived_at: Option<Timestamp>,
}

#[derive(Debug, FromQueryResult)]
struct ExportUpdateRow {
    seq: i64,
    content_hash: String,
    before_frontier: Vec<u8>,
    after_frontier: Vec<u8>,
    bytes: Vec<u8>,
}

#[derive(Debug, FromQueryResult)]
struct ExportRelationRow {
    id: Uuid,
    relation_type: String,
    source_object_id: Uuid,
    target_object_id: Uuid,
    position_key: String,
    properties: Value,
    created_at: Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct ExportLineageRow {
    source_kind: String,
    source_id: Uuid,
    source_content_hash: String,
    target_object_id: Option<Uuid>,
    target_document_id: Option<Uuid>,
    result: String,
    imported_at: Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct ExportEventRow {
    id: Uuid,
    event_type: String,
    aggregate_type: String,
    aggregate_id: String,
    actor_id: Option<Uuid>,
    source: Value,
    payload: Value,
    metadata: Value,
    created_at: Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct ExistingJob {
    id: Uuid,
    workspace_id: Uuid,
    object_id: Option<Uuid>,
    format: String,
    request_hash: String,
    status: String,
    package_sha256: Option<String>,
    size_bytes: Option<i64>,
    expires_at: Option<Timestamp>,
    error: Option<String>,
    warnings: Value,
}

#[derive(Debug, FromQueryResult)]
struct ExportAccessRow {
    id: Uuid,
    workspace_id: Uuid,
    object_id: Option<Uuid>,
    format: String,
    actor_kind: String,
    actor_id: Uuid,
    status: String,
    package_sha256: Option<String>,
    size_bytes: Option<i64>,
    expires_at: Option<Timestamp>,
    error: Option<String>,
    package_bytes: Option<Vec<u8>>,
    source_authz_revision: Option<i64>,
    artifact_resource_ids: Vec<Uuid>,
    artifact_schema_revisions: Value,
    warnings: Value,
}

pub async fn create_package_export(
    db: &DatabaseConnection,
    request: &CreateExportRequest,
) -> Result<ExportJobReceipt, ApiError> {
    validate_request(request)?;
    let request_hash = request_hash(request)?;
    if let Some(workspace_id) = request.scope.workspace_id_hint()
        && let Some(existing) = find_existing_job(db, workspace_id, request, &request_hash).await?
    {
        return Ok(existing);
    }

    let mut authorized_workspace = None;
    let mut recorded_warnings = Vec::new();
    match render_export(db, request, &mut authorized_workspace, &mut recorded_warnings).await {
        Ok((workspace_id, bytes, checksum, snapshot)) => {
            persist_export(
                db,
                request,
                workspace_id,
                &request_hash,
                bytes,
                checksum,
                snapshot,
                recorded_warnings,
            )
            .await
        }
        Err(error) => match (authorized_workspace, export_failure_code(&error)) {
            (Some(workspace_id), Some(code)) => {
                tracing::warn!(error = %error, code, "flow export job failed");
                persist_failed_export(db, request, workspace_id, &request_hash, code, recorded_warnings).await
            }
            _ => Err(error),
        },
    }
}

/// The stable code recorded on a `failed` export job (`rest-api-v1.md`: `GET /flow/exports/{job_id}`
/// `error?` is required in the `failed` terminal state). Only failures of an accepted, authorized
/// job become a failed job: integrity failures while rendering the package and server-side
/// refusals. Request, permission and precondition errors keep answering the request directly, and
/// database errors stay retryable rather than turning into a terminal job.
const fn export_failure_code(error: &ApiError) -> Option<&'static str> {
    match error.kind() {
        kind @ (ApiErrorKind::ChecksumMismatch | ApiErrorKind::ServerRejected) => Some(kind.stable_code()),
        _ => None,
    }
}

/// Renders the export bytes. `authorized_workspace` is set once the caller has passed every
/// scope and permission check, so only failures after that point can be recorded as a job.
async fn render_export(
    db: &DatabaseConnection,
    request: &CreateExportRequest,
    authorized_workspace: &mut Option<Uuid>,
    recorded_warnings: &mut Vec<String>,
) -> Result<(Uuid, Vec<u8>, String, WorkspaceArtifactSnapshot), ApiError> {
    let tx = db
        .begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadWrite))
        .await?;
    let objects = load_scope(&tx, request.scope, request.object_types.as_deref()).await?;
    let first = objects
        .first()
        .ok_or_else(|| ApiError::not_found("Flow export scope is empty".to_string()))?;
    let workspace_id = first.workspace_id;
    if request
        .scope
        .workspace_id_hint()
        .is_some_and(|expected| expected != workspace_id)
        || objects.iter().any(|row| row.workspace_id != workspace_id)
    {
        return Err(ApiError::not_found("Flow export scope is empty".to_string()));
    }

    lock_authorization_epoch(&tx, workspace_id).await?;
    let mut effective = request.clone();
    effective.principal.role = workspace_principal_role(&tx, workspace_id, &request.principal).await?;
    effective.principal.workspace_export_capability &= effective.principal.role == "admin";
    enforce_scope_principal(&effective, workspace_id)?;
    let object_ids: Vec<Uuid> = objects.iter().map(|row| row.id).collect();
    authorize_all(&tx, workspace_id, &object_ids, &request.principal, "export").await?;
    if request.include_history {
        authorize_all(&tx, workspace_id, &object_ids, &request.principal, "history export").await?;
    }
    if request.format == "package" {
        let unsupported = objects
            .iter()
            .filter(|o| matches!(o.object_type.as_str(), "collection" | "record"))
            .map(|o| o.object_type.clone())
            .collect::<Vec<_>>();
        if !unsupported.is_empty() {
            return Err(super::package::typed_raw_refusal(&unsupported));
        }
    }
    *authorized_workspace = Some(workspace_id);

    // `rest-api-v1.md` v0.6 "导出与字段保密" / `ADR-0018` NR-7: the same secret-Record decision the
    // records query and every other Record representation apply. A package would ship the Loro
    // snapshot (the unredacted values), so an object package of a secret Record is refused and a
    // workspace package skips its document and names it in `warnings[]`.
    let record_ids: Vec<Uuid> = objects
        .iter()
        .filter(|row| row.object_type == "record")
        .map(|row| row.id)
        .collect();
    let mut secret = super::collections::secret_record_ids(&tx, &record_ids).await?;
    for object in &objects {
        if object.object_type == "collection" && super::collections::has_collection_secrecy(&tx, object.id).await? {
            secret.insert(object.id);
        }
    }
    let mut warnings = selection_warnings(&tx, request).await?;
    let objects = if secret.is_empty() {
        objects
    } else if request.format == "package" {
        if matches!(request.scope, ExportScope::Object(_)) {
            return Err(ApiError::policy_rejected_with_details(
                "a package export cannot include a Record under field secrecy",
                json!({ "reason": FIELD_SECRECY_REASON }),
            ));
        }
        warnings = secret
            .iter()
            .map(|record_id| format!("secret_record_excluded:{record_id}"))
            .collect();
        objects.into_iter().filter(|row| !secret.contains(&row.id)).collect()
    } else {
        objects
    };
    recorded_warnings.clone_from(&warnings);
    let object_ids: Vec<Uuid> = objects.iter().map(|row| row.id).collect();

    let selected: HashSet<Uuid> = object_ids.iter().copied().collect();
    let mut members = Vec::new();
    let mut through_seq_by_document = BTreeMap::new();
    let mut update_count = 0u64;
    let mut rendered_object = None;
    for object in &objects {
        if request.at_seq.is_some_and(|at_seq| at_seq != object.head_seq) {
            return Err(ApiError::stale_frontier(
                "at_seq is not the current accepted head",
                Some(object.head_seq),
                None,
            ));
        }
        let updates = load_updates(&tx, object).await?;
        let engine = reconstruct_and_verify(object, &updates)?;
        if request.format != "package" {
            // A secret Record exports the records query's redacted content: `{}` for the semantic
            // content and no plain text (decided here, not left to what the projection happens to
            // hold).
            let redacted = secret.contains(&object.id);
            let canonical = engine
                .semantic_snapshot()
                .map_err(|_| ApiError::checksum_mismatch("accepted export semantics cannot be decoded"))?;
            let semantic_content = if redacted {
                super::collections::redacted_semantic_content()
            } else {
                super::projection::state_json(&canonical).map_err(|_| ApiError::internal())?
            };
            let canonical_plain = super::projection::plain_text(&canonical);
            let plain_text = if redacted { "" } else { canonical_plain.as_str() };
            rendered_object = Some(render_object_text_export(
                object.id,
                &object.object_type,
                &object.title,
                &semantic_content,
                object.head_seq,
                &base64::engine::general_purpose::STANDARD.encode(&object.head_frontier),
                plain_text,
                &request.format,
            )?);
            continue;
        }
        super::package::require_supported_snapshot(&engine)?;
        let semantic_hash = super::package::RAW_PACKAGE_SEMANTIC_MODEL.semantic_hash(&engine)?;
        let exported_snapshot = if request.include_history {
            object.snapshot.clone()
        } else {
            engine
                .export_snapshot()
                .map_err(|_| ApiError::checksum_mismatch("canonical head snapshot cannot be exported"))?
        };
        let object_json = json!({
            "source_object_id": object.id,
            "source_workspace_id": object.workspace_id,
            "object_type": object.object_type,
            "lifecycle_status": object.lifecycle_status,
            "project_id": object.project_id,
            "parent_object_id": object.parent_id.filter(|parent| selected.contains(parent)),
            "governance_metadata": object.governance_metadata,
            "source_document_id": object.document_id,
            "engine": object.engine,
            "format_version": object.format_version,
            "accepted_seq": object.head_seq,
            "accepted_frontier": base64::engine::general_purpose::STANDARD.encode(&object.head_frontier),
            "semantic_hash": semantic_hash,
            "snapshot_sha256": sha256_hex(&exported_snapshot),
            "projection_seq": object.projection_seq,
            "created_at": object.created_at.to_rfc3339(),
            "updated_at": object.updated_at.to_rfc3339(),
            "archived_at": object.archived_at.map(platform::timestamp::Timestamp::to_rfc3339),
        });
        members.push(PackageMemberInput {
            path: format!("objects/{}/object.json", object.id),
            kind: "object".to_string(),
            bytes: canonical_json(&object_json)?,
        });
        members.push(PackageMemberInput {
            path: format!("documents/{}/snapshot.bin", object.document_id),
            kind: "snapshot".to_string(),
            bytes: exported_snapshot,
        });
        if request.include_history {
            for update in updates {
                update_count = update_count.saturating_add(1);
                members.push(PackageMemberInput {
                    path: format!("documents/{}/updates/{}.bin", object.document_id, update.seq),
                    kind: "update".to_string(),
                    bytes: update.bytes,
                });
            }
        }
        through_seq_by_document.insert(object.document_id.to_string(), object.head_seq);
    }

    if request.format != "package" {
        let bytes = rendered_object.ok_or_else(ApiError::internal)?;
        let checksum = sha256_hex(&bytes);
        let snapshot = capture_workspace_artifact_snapshot(&tx, workspace_id, &object_ids).await?;
        tx.commit().await?;
        return Ok((workspace_id, bytes, checksum, snapshot));
    }

    let relations = load_relations(&tx, workspace_id, &object_ids).await?;
    let external_ids: Vec<Uuid> = relations
        .iter()
        .flat_map(|row| [row.source_object_id, row.target_object_id])
        .filter(|id| !selected.contains(id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    authorize_all(
        &tx,
        workspace_id,
        &external_ids,
        &request.principal,
        "relation endpoint export",
    )
    .await?;
    let relation_jsonl = canonical_jsonl(relations.iter().map(|row| {
        json!({
            "source_relation_id": row.id,
            "relation_type": row.relation_type,
            "source": {"kind": if selected.contains(&row.source_object_id) {"internal"} else {"external"}, "source_object_id": row.source_object_id},
            "target": {"kind": if selected.contains(&row.target_object_id) {"internal"} else {"external"}, "source_object_id": row.target_object_id},
            "position_key": row.position_key,
            "properties": row.properties,
            "created_at": row.created_at.to_rfc3339(),
        })
    }))?;
    members.push(PackageMemberInput {
        path: "relations/relations.jsonl".to_string(),
        kind: "relation".to_string(),
        bytes: relation_jsonl,
    });

    let lineage = load_lineage(&tx, &object_ids).await?;
    let lineage_jsonl = canonical_jsonl(lineage.iter().map(|row| {
        json!({
            "source_kind": row.source_kind,
            "source_id": row.source_id,
            "source_content_hash": row.source_content_hash,
            "target_object_id": row.target_object_id,
            "target_document_id": row.target_document_id,
            "result": row.result,
            "imported_at": row.imported_at.to_rfc3339(),
        })
    }))?;
    members.push(PackageMemberInput {
        path: "lineage/lineage.jsonl".to_string(),
        kind: "lineage".to_string(),
        bytes: lineage_jsonl,
    });

    let events = if request.include_history {
        load_history_events(&tx, workspace_id, &object_ids).await?
    } else {
        Vec::new()
    };
    if request.include_history {
        let event_jsonl = canonical_jsonl(events.iter().map(|row| {
            let surface = row.source.get("surface").and_then(Value::as_str);
            json!({
                "source_event_id": row.id,
                "event_type": row.event_type,
                "aggregate_type": row.aggregate_type,
                "aggregate_id": row.aggregate_id,
                "actor": row.actor_id,
                "origin": surface,
                "payload": redact_flow_event_payload_for_delivery(&row.event_type, &row.payload),
                "metadata": redact_flow_event_metadata_for_delivery(&row.metadata),
                "created_at": row.created_at.to_rfc3339(),
            })
        }))?;
        members.push(PackageMemberInput {
            path: "history/events.jsonl".to_string(),
            kind: "event".to_string(),
            bytes: event_jsonl,
        });
    }

    let projects = load_projects(&tx, workspace_id, &objects).await?;
    let roots = selected_roots(&objects, &selected);
    let now = Timestamp::now();
    let manifest = ExportPackageManifest {
        schema: super::package::PACKAGE_SCHEMA.to_string(),
        package_id: Uuid::new_v4().to_string(),
        created_at: now.to_rfc3339(),
        producer: PackageProducer {
            product: "sylvode".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            source_head: request.source_head.clone(),
        },
        source: PackageSource {
            workspace_id: Some(workspace_id.to_string()),
            scope_id: None,
            scope: match request.scope {
                ExportScope::Object(_) => "object",
                ExportScope::Workspace { .. } => "workspace",
            }
            .to_string(),
            root_object_ids: roots.iter().map(ToString::to_string).collect(),
        },
        flow_schema_version: super::package::FLOW_SCHEMA_VERSION,
        engine: PackageEngine {
            name: ENGINE_NAME.to_string(),
            crate_version: ENGINE_CRATE_VERSION.to_string(),
            wire_format_version: ENGINE_WIRE_FORMAT_VERSION,
            semantic_model: Some(super::package::RAW_PACKAGE_SEMANTIC_MODEL.wire_name().to_owned()),
        },
        history: PackageHistory {
            included: request.include_history,
            snapshot_history: None,
            through_seq_by_document,
        },
        counts: PackageCounts {
            objects: u64::try_from(objects.len()).unwrap_or(u64::MAX),
            documents: u64::try_from(objects.len()).unwrap_or(u64::MAX),
            updates: update_count,
            relations: u64::try_from(relations.len()).unwrap_or(u64::MAX),
            lineage: u64::try_from(lineage.len()).unwrap_or(u64::MAX),
            events: u64::try_from(events.len()).unwrap_or(u64::MAX),
        },
        members: Vec::new(),
        export_policy: ExportPolicy {
            complete: true,
            permission_snapshot_at: now.to_rfc3339(),
        },
        projects,
        warnings,
    };
    let package = build_package(manifest, members)?;
    verify_package(Cursor::new(&package.bytes), Some(&package.package_sha256))?;
    let mut resources = object_ids.clone();
    resources.extend(external_ids);
    resources.sort_unstable();
    resources.dedup();
    let snapshot = capture_workspace_artifact_snapshot(&tx, workspace_id, &resources).await?;
    tx.commit().await?;

    Ok((workspace_id, package.bytes, package.package_sha256, snapshot))
}

/// One accepted object serializer shared by workspace and scope-native textual exports.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_object_text_export(
    id: Uuid,
    kind: &str,
    title: &str,
    semantic: &Value,
    seq: i64,
    frontier: &str,
    plain_text: &str,
    format: &str,
) -> Result<Vec<u8>, ApiError> {
    match format {
        "json" => canonical_json(
            &json!({"object_id":id,"object_type":kind,"title":title,"semantic_content":semantic,"seq":seq,"frontier":frontier}),
        ),
        "markdown" => {
            let snapshot: collab_core::SemanticSnapshot =
                serde_json::from_value(semantic.clone()).map_err(|_| ApiError::internal())?;
            Ok(super::projection::render_markdown_for_object(title, &snapshot, id).into_bytes())
        }
        "csv" => Ok(format!(
            "object_id,object_type,title,plain_text\n{},{},{},{}\n",
            csv_cell(&id.to_string()),
            csv_cell(kind),
            csv_cell(title),
            csv_cell(plain_text)
        )
        .into_bytes()),
        _ => Err(ApiError::unsupported_format(
            "object text export supports json,markdown,csv",
        )),
    }
}

pub async fn get_package_export(
    db: &DatabaseConnection,
    job_id: Uuid,
    principal: &ExportPrincipal,
) -> Result<ExportJobReceipt, ApiError> {
    let row = export_access_row(db, job_id).await?;
    authorize_export_access(db, &row, principal).await?;
    access_receipt(&row)
}

pub async fn download_package_export(
    db: &DatabaseConnection,
    job_id: Uuid,
    principal: &ExportPrincipal,
) -> Result<(Vec<u8>, String, String), ApiError> {
    let row = export_access_row(db, job_id).await?;
    authorize_export_access(db, &row, principal).await?;
    if row.expires_at.is_none_or(|expires| expires <= Timestamp::now()) {
        return Err(ApiError::not_found("export artifact expired".to_string()));
    }
    Ok((
        row.package_bytes
            .ok_or_else(|| ApiError::not_found("export artifact not found".to_string()))?,
        row.package_sha256.ok_or_else(ApiError::internal)?,
        row.format,
    ))
}

async fn export_access_row(db: &DatabaseConnection, job_id: Uuid) -> Result<ExportAccessRow, ApiError> {
    ExportAccessRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT j.id,j.workspace_id,j.object_id,j.format,j.actor_kind,j.actor_id,j.status,j.package_sha256,j.size_bytes,j.expires_at,j.error,j.warnings,a.package_bytes,j.source_authz_revision,j.artifact_resource_ids,j.artifact_schema_revisions \
         FROM flow_export_jobs j LEFT JOIN flow_package_artifacts a ON a.id=j.artifact_id WHERE j.id=$1",
        vec![job_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::not_found("export job not found".to_string()))
}

async fn authorize_export_access(
    db: &DatabaseConnection,
    row: &ExportAccessRow,
    principal: &ExportPrincipal,
) -> Result<(), ApiError> {
    let initiating = row.actor_kind == principal.kind && row.actor_id == principal.id;
    let tx = db.begin().await?;
    lock_authorization_epoch(&tx, row.workspace_id).await?;
    let current_role = workspace_principal_role(&tx, row.workspace_id, principal).await?;
    if !(initiating || principal.kind == "user" && matches!(current_role.as_str(), "owner" | "admin")) {
        return Err(ApiError::not_found("export job not found"));
    }
    if let Some(object_id) = row.object_id {
        authorize_all(&tx, row.workspace_id, &[object_id], principal, "export download").await?;
    } else if !((principal.kind == "user" && matches!(current_role.as_str(), "owner" | "admin"))
        || (principal.kind == "bot" && principal.workspace_export_capability && current_role == "admin"))
    {
        return Err(ApiError::forbidden(
            "workspace export permission is required".to_string(),
        ));
    }
    validate_workspace_artifact_policy(&tx, row, principal).await?;
    tx.commit().await?;
    Ok(())
}

fn access_receipt(row: &ExportAccessRow) -> Result<ExportJobReceipt, ApiError> {
    stored_receipt(StoredJob {
        id: row.id,
        workspace_id: row.workspace_id,
        object_id: row.object_id,
        format: &row.format,
        status: &row.status,
        package_sha256: row.package_sha256.as_deref(),
        size_bytes: row.size_bytes,
        expires_at: row.expires_at,
        error: row.error.as_deref(),
        warnings: &row.warnings,
    })
}

#[derive(Clone, Copy)]
struct StoredJob<'a> {
    id: Uuid,
    workspace_id: Uuid,
    object_id: Option<Uuid>,
    format: &'a str,
    status: &'a str,
    package_sha256: Option<&'a str>,
    size_bytes: Option<i64>,
    expires_at: Option<Timestamp>,
    error: Option<&'a str>,
    warnings: &'a Value,
}

/// One receipt shape for a stored job. A `completed` job must carry its artifact facts; a `failed`
/// job must carry its error code and has no artifact.
fn stored_receipt(job: StoredJob<'_>) -> Result<ExportJobReceipt, ApiError> {
    let failed = job.status == "failed";
    let (checksum, size, error) = if failed {
        (
            String::new(),
            0,
            Some(job.error.ok_or_else(ApiError::internal)?.to_string()),
        )
    } else {
        (
            job.package_sha256.ok_or_else(ApiError::internal)?.to_string(),
            u64::try_from(job.size_bytes.ok_or_else(ApiError::internal)?).map_err(|_| ApiError::internal())?,
            None,
        )
    };
    Ok(ExportJobReceipt {
        job_id: job.id,
        status: job.status.to_string(),
        format: job.format.to_string(),
        workspace_id: job.workspace_id,
        object_id: job.object_id,
        package_schema: if job.format == "package" { "v1" } else { "" }.to_string(),
        checksum,
        size,
        expires_at: job.expires_at.ok_or_else(ApiError::internal)?.to_rfc3339(),
        error,
        warnings: serde_json::from_value(job.warnings.clone()).map_err(|_| ApiError::internal())?,
    })
}

fn validate_request(request: &CreateExportRequest) -> Result<(), ApiError> {
    if let Some(kinds) = request.object_types.as_ref()
        && (!matches!(request.scope, ExportScope::Workspace { .. })
            || kinds.is_empty()
            || kinds.iter().any(|k| !matches!(k.as_str(), "page" | "navigator")))
    {
        return Err(ApiError::invalid_update_with_details(
            "object_types must be a nonempty Page/Navigator scope selection",
            json!({"reason":"invalid_package_object_types"}),
        ));
    }
    if request.idempotency_key.is_empty() || request.idempotency_key.len() > 128 {
        return Err(ApiError::invalid_update("idempotency_key must contain 1..128 bytes"));
    }
    if !matches!(request.principal.kind.as_str(), "user" | "bot") {
        return Err(ApiError::unauthenticated("unsupported principal kind"));
    }
    if !matches!(request.format.as_str(), "json" | "markdown" | "csv" | "package") {
        return Err(ApiError::invalid_update(
            "format must be json, markdown, csv, or package".to_string(),
        ));
    }
    if matches!(request.scope, ExportScope::Workspace { .. }) && request.format != "package" {
        return Err(ApiError::invalid_update(
            "workspace export format must be package".to_string(),
        ));
    }
    if request.format != "package" && request.include_history {
        return Err(ApiError::invalid_update(
            "include_history is only valid for package exports".to_string(),
        ));
    }
    Ok(())
}

fn enforce_scope_principal(request: &CreateExportRequest, _workspace_id: Uuid) -> Result<(), ApiError> {
    if matches!(request.scope, ExportScope::Workspace { .. }) {
        let permitted = if request.principal.kind == "user" {
            matches!(request.principal.role.as_str(), "owner" | "admin")
        } else {
            request.principal.workspace_export_capability
        };
        if !permitted {
            return Err(ApiError::forbidden(
                "workspace package export permission denied".to_string(),
            ));
        }
    }
    Ok(())
}

async fn lock_authorization_epoch<C: ConnectionTrait>(conn: &C, workspace_id: Uuid) -> Result<(), ApiError> {
    crate::locks::flow_order_guard(conn, workspace_id).await?;
    let row = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authz_epoch FROM flow_workspace_settings WHERE workspace_id=$1 AND flow_enabled=true FOR SHARE",
            vec![workspace_id.into()],
        ))
        .await?;
    if row.is_none() {
        return Err(ApiError::feature_disabled("Flow is disabled for this workspace"));
    }
    Ok(())
}

async fn authorize_all<C: ConnectionTrait>(
    conn: &C,
    workspace_id: Uuid,
    object_ids: &[Uuid],
    principal: &ExportPrincipal,
    action: &str,
) -> Result<(), ApiError> {
    let role = workspace_principal_role(conn, workspace_id, principal).await?;
    let levels =
        authz::effective_permissions(conn, workspace_id, object_ids, &principal.kind, principal.id, &role).await?;
    if levels.len() != object_ids.len() || levels.iter().any(|(_, level)| *level < PermissionLevel::View) {
        return Err(ApiError::forbidden(format!("{action} permission denied")));
    }
    Ok(())
}

async fn load_scope<C: ConnectionTrait>(
    conn: &C,
    scope: ExportScope,
    object_types: Option<&[String]>,
) -> Result<Vec<ExportObjectRow>, ApiError> {
    let base = "SELECT fo.id,fo.workspace_id,fo.project_id,fo.parent_id,fo.object_type,fo.lifecycle_status, \
        fo.governance_metadata,cd.id AS document_id,cd.engine,cd.format_version,cd.snapshot, \
        cd.snapshot_checksum,cd.snapshot_frontier,cd.snapshot_seq,cd.head_frontier,cd.head_seq, \
        fp.document_seq AS projection_seq,fp.document_frontier AS projection_frontier, \
        fp.title,fp.state AS projection_state,fp.plain_text, \
        fo.created_at,fo.updated_at,fo.archived_at \
        FROM flow_objects fo JOIN collab_documents cd ON cd.object_id=fo.id \
        JOIN flow_object_projections fp ON fp.object_id=fo.id";
    let (sql, values): (String, Vec<DbValue>) = match scope {
        ExportScope::Object(object_id) => (
            format!(
                "{base} WHERE fo.id=$1 AND NOT flow_is_system_navigator_root(fo.object_type,fo.parent_id,fo.governance_metadata) ORDER BY fo.id"
            ),
            vec![object_id.into()],
        ),
        ExportScope::Workspace {
            workspace_id,
            project_id,
        } => (
            format!(
                "{base} WHERE fo.workspace_id=$1 AND ($2::uuid IS NULL OR fo.project_id=$2) AND ($3::text[] IS NULL OR fo.object_type=ANY($3)) \
                 AND NOT flow_is_system_navigator_root(fo.object_type,fo.parent_id,fo.governance_metadata) ORDER BY fo.id"
            ),
            vec![
                workspace_id.into(),
                project_id.into(),
                object_types.map(<[String]>::to_vec).into(),
            ],
        ),
    };
    ExportObjectRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .all(conn)
        .await
        .map_err(Into::into)
}

async fn load_updates<C: ConnectionTrait>(
    conn: &C,
    object: &ExportObjectRow,
) -> Result<Vec<ExportUpdateRow>, ApiError> {
    ExportUpdateRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT seq,content_hash,before_frontier,after_frontier,bytes \
         FROM collab_updates WHERE document_id=$1 AND seq>$2 AND seq<=$3 ORDER BY seq",
        vec![
            object.document_id.into(),
            object.snapshot_seq.into(),
            object.head_seq.into(),
        ],
    ))
    .all(conn)
    .await
    .map_err(Into::into)
}

fn reconstruct_and_verify(object: &ExportObjectRow, updates: &[ExportUpdateRow]) -> Result<LoroCollabEngine, ApiError> {
    if sha256_hex(&object.snapshot) != object.snapshot_checksum {
        return Err(ApiError::checksum_mismatch(
            "canonical snapshot checksum mismatch during export",
        ));
    }
    let mut engine = LoroCollabEngine::load(&object.snapshot)
        .map_err(|_| ApiError::checksum_mismatch("canonical snapshot cannot be decoded during export"))?;
    if !engine.matches_frontier(&object.snapshot_frontier) {
        return Err(ApiError::checksum_mismatch(
            "canonical snapshot frontier mismatch during export",
        ));
    }
    let expected_count = object.head_seq.saturating_sub(object.snapshot_seq);
    if usize::try_from(expected_count).unwrap_or(usize::MAX) != updates.len() {
        return Err(ApiError::checksum_mismatch(
            "canonical update tail has a sequence gap during export",
        ));
    }
    // Version-vector equality (a retained chain may mix legacy and canonical byte orders); an
    // undecodable frontier never matches, so it surfaces as the typed `checksum_mismatch` below.
    let same = |left: &[u8], right: &[u8]| matches!(LoroCollabEngine::frontiers_equivalent(left, right), Ok(true));
    let mut expected_seq = object.snapshot_seq.saturating_add(1);
    let mut retained_frontier = object.snapshot_frontier.as_slice();
    for update in updates {
        if update.seq != expected_seq
            || !same(&update.before_frontier, retained_frontier)
            || sha256_hex(&update.bytes) != update.content_hash
            || update.bytes.len() > 65_536
        {
            return Err(ApiError::checksum_mismatch(
                "canonical update tail is inconsistent during export",
            ));
        }
        engine
            .import_update(&update.bytes)
            .map_err(|_| ApiError::checksum_mismatch("canonical update cannot be decoded during export"))?;
        if !engine.matches_frontier(&update.after_frontier) {
            return Err(ApiError::checksum_mismatch(
                "canonical update frontier mismatch during export",
            ));
        }
        retained_frontier = &update.after_frontier;
        expected_seq = expected_seq.saturating_add(1);
    }
    if !same(retained_frontier, &object.head_frontier)
        || object.projection_seq != object.head_seq
        || !same(&object.projection_frontier, &object.head_frontier)
    {
        return Err(ApiError::checksum_mismatch(
            "canonical head and projection frontier disagree during export",
        ));
    }
    Ok(engine)
}

async fn load_relations<C: ConnectionTrait>(
    conn: &C,
    workspace_id: Uuid,
    object_ids: &[Uuid],
) -> Result<Vec<ExportRelationRow>, ApiError> {
    ExportRelationRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id,relation_type,source_object_id,target_object_id,position_key,properties,created_at \
         FROM flow_relations WHERE workspace_id=$1 AND (source_object_id=ANY($2) OR target_object_id=ANY($2)) \
         ORDER BY id",
        vec![workspace_id.into(), object_ids.to_vec().into()],
    ))
    .all(conn)
    .await
    .map_err(Into::into)
}

async fn load_lineage<C: ConnectionTrait>(conn: &C, object_ids: &[Uuid]) -> Result<Vec<ExportLineageRow>, ApiError> {
    ExportLineageRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT source_kind,source_id,source_content_hash,target_object_id,target_document_id,result,imported_at \
         FROM flow_import_lineage WHERE target_object_id=ANY($1) ORDER BY source_kind,source_id",
        vec![object_ids.to_vec().into()],
    ))
    .all(conn)
    .await
    .map_err(Into::into)
}

async fn load_history_events<C: ConnectionTrait>(
    conn: &C,
    workspace_id: Uuid,
    object_ids: &[Uuid],
) -> Result<Vec<ExportEventRow>, ApiError> {
    let rows = ExportEventRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT DISTINCT be.id,be.event_type,be.aggregate_type,be.aggregate_id,be.actor_id,be.source,be.payload,be.metadata,be.created_at \
         FROM business_events be JOIN flow_objects fo ON fo.workspace_id=be.workspace_id \
           AND (be.aggregate_id=fo.id::text OR be.payload->>'object_id'=fo.id::text) \
         WHERE be.workspace_id=$1 AND fo.id=ANY($2) AND be.event_type<>'flow.command.rejected' ORDER BY be.created_at,be.id",
        vec![workspace_id.into(), object_ids.to_vec().into()],
    ))
    .all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|row| flow_event_has_public_payload(&row.event_type))
        .collect())
}

/// The source projects referenced by the exported objects, ordered by id, for the optional
/// `projects` manifest field. Only projects of the export's own workspace are read.
async fn load_projects<C: ConnectionTrait>(
    conn: &C,
    workspace_id: Uuid,
    objects: &[ExportObjectRow],
) -> Result<Vec<PackageProject>, ApiError> {
    #[derive(FromQueryResult)]
    struct ProjectRow {
        id: Uuid,
        name: String,
    }
    let project_ids: Vec<Uuid> = objects
        .iter()
        .filter_map(|row| row.project_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if project_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = ProjectRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id,name FROM projects WHERE workspace_id=$1 AND id=ANY($2) ORDER BY id",
        vec![workspace_id.into(), project_ids.into()],
    ))
    .all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| PackageProject {
            source_project_id: row.id.to_string(),
            title: row.name,
        })
        .collect())
}

fn selected_roots(objects: &[ExportObjectRow], selected: &HashSet<Uuid>) -> Vec<Uuid> {
    let mut roots: Vec<Uuid> = objects
        .iter()
        .filter(|row| row.parent_id.is_none_or(|parent| !selected.contains(&parent)))
        .map(|row| row.id)
        .collect();
    roots.sort_unstable();
    roots
}

fn canonical_json(value: &Value) -> Result<Vec<u8>, ApiError> {
    serde_jcs::to_vec(value).map_err(|_| ApiError::internal())
}

fn canonical_jsonl(values: impl Iterator<Item = Value>) -> Result<Vec<u8>, ApiError> {
    let mut output = Vec::new();
    for value in values {
        output.extend_from_slice(&canonical_json(&value)?);
        output.push(b'\n');
    }
    Ok(output)
}

fn request_hash(request: &CreateExportRequest) -> Result<String, ApiError> {
    let scope = match request.scope {
        ExportScope::Object(object_id) => json!({"kind":"object","object_id":object_id}),
        ExportScope::Workspace {
            workspace_id,
            project_id,
        } => json!({"kind":"workspace","workspace_id":workspace_id,"project_id":project_id}),
    };
    let mut body = json!({
        "scope": scope,
        "format": request.format,
        "at_seq": request.at_seq,
        "include_history": request.include_history,
    });
    if let Some(kinds) = request.object_types.as_ref() {
        let mut kinds = kinds.clone();
        kinds.sort();
        kinds.dedup();
        *body.field_mut("object_types")? = json!(kinds);
    }
    Ok(sha256_hex(&canonical_json(&body)?))
}

async fn find_existing_job(
    db: &DatabaseConnection,
    workspace_id: Uuid,
    request: &CreateExportRequest,
    request_hash: &str,
) -> Result<Option<ExportJobReceipt>, ApiError> {
    let row = ExistingJob::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id,workspace_id,object_id,format,request_hash,status,package_sha256,size_bytes,expires_at,error,warnings \
         FROM flow_export_jobs WHERE workspace_id=$1 AND actor_kind=$2 AND actor_id=$3 AND idempotency_key=$4",
        vec![
            workspace_id.into(),
            request.principal.kind.clone().into(),
            request.principal.id.into(),
            request.idempotency_key.clone().into(),
        ],
    ))
    .one(db)
    .await?;
    row.map(|row| existing_receipt(&row, request_hash)).transpose()
}

fn existing_receipt(row: &ExistingJob, request_hash: &str) -> Result<ExportJobReceipt, ApiError> {
    if row.request_hash != request_hash {
        return Err(ApiError::idempotency_key_body_drift(
            "export idempotency key body drift",
        ));
    }
    stored_receipt(StoredJob {
        id: row.id,
        workspace_id: row.workspace_id,
        object_id: row.object_id,
        format: &row.format,
        status: &row.status,
        package_sha256: row.package_sha256.as_deref(),
        size_bytes: row.size_bytes,
        expires_at: row.expires_at,
        error: row.error.as_deref(),
        warnings: &row.warnings,
    })
}

async fn persist_export(
    db: &DatabaseConnection,
    request: &CreateExportRequest,
    workspace_id: Uuid,
    request_hash: &str,
    bytes: Vec<u8>,
    package_sha256: String,
    snapshot: WorkspaceArtifactSnapshot,
    warnings: Vec<String>,
) -> Result<ExportJobReceipt, ApiError> {
    let tx = db.begin().await?;
    validate_workspace_snapshot(&tx, workspace_id, &request.principal, &snapshot).await?;
    let mut effective = request.clone();
    effective.principal.role = workspace_principal_role(&tx, workspace_id, &request.principal).await?;
    effective.principal.workspace_export_capability &= effective.principal.role == "admin";
    enforce_scope_principal(&effective, workspace_id)?;
    let job_id = Uuid::new_v4();
    let artifact_id = Uuid::new_v4();
    let expires_at = Timestamp::now() + Duration::minutes(EXPORT_ARTIFACT_TTL_MINUTES);
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO flow_package_artifacts \
         (id,workspace_id,actor_kind,actor_id,purpose,package_sha256,size_bytes,package_bytes,expires_at) \
         VALUES ($1,$2,$3,$4,'export',$5,$6,$7,$8)",
        vec![
            artifact_id.into(),
            workspace_id.into(),
            request.principal.kind.clone().into(),
            request.principal.id.into(),
            package_sha256.clone().into(),
            i64::try_from(size).unwrap_or(i64::MAX).into(),
            bytes.into(),
            expires_at.into(),
        ],
    ))
    .await?;
    let object_id = match request.scope {
        ExportScope::Object(id) => Some(id),
        ExportScope::Workspace { .. } => None,
    };
    let project_id = match request.scope {
        ExportScope::Workspace { project_id, .. } => project_id,
        ExportScope::Object(_) => None,
    };
    let inserted = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO flow_export_jobs \
             (id,workspace_id,object_id,project_id,scope_kind,format,at_seq,include_history,actor_kind,actor_id, \
              idempotency_key,request_hash,status,artifact_id,package_sha256,size_bytes,expires_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'completed',$13,$14,$15,$16) \
             ON CONFLICT (workspace_id,actor_kind,actor_id,idempotency_key) DO NOTHING",
            vec![
                job_id.into(),
                workspace_id.into(),
                object_id.into(),
                project_id.into(),
                match request.scope {
                    ExportScope::Object(_) => "object",
                    ExportScope::Workspace { .. } => "workspace",
                }
                .into(),
                request.format.clone().into(),
                request.at_seq.into(),
                request.include_history.into(),
                request.principal.kind.clone().into(),
                request.principal.id.into(),
                request.idempotency_key.clone().into(),
                request_hash.to_string().into(),
                artifact_id.into(),
                package_sha256.clone().into(),
                i64::try_from(size).unwrap_or(i64::MAX).into(),
                expires_at.into(),
            ],
        ))
        .await?;
    if inserted.rows_affected() == 0 {
        tx.rollback().await?;
        return find_existing_job(db, workspace_id, request, request_hash)
            .await?
            .ok_or_else(ApiError::internal);
    }
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,"UPDATE flow_export_jobs SET source_authz_revision=$2,artifact_resource_ids=$3,artifact_schema_revisions=$4 WHERE id=$1",vec![job_id.into(),snapshot.epoch.into(),snapshot.resources.into(),snapshot.schemas.into()])).await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE flow_export_jobs SET warnings=$2,object_types=$3 WHERE id=$1",
        vec![
            job_id.into(),
            json!(warnings).into(),
            request.object_types.clone().into(),
        ],
    ))
    .await?;
    tx.commit().await?;
    Ok(ExportJobReceipt {
        job_id,
        status: "completed".to_string(),
        format: request.format.clone(),
        workspace_id,
        object_id,
        package_schema: if request.format == "package" { "v1" } else { "" }.to_string(),
        checksum: package_sha256,
        size,
        expires_at: expires_at.to_rfc3339(),
        error: None,
        warnings,
    })
}

/// Records an accepted export that failed while rendering as a `failed` job carrying the stable
/// `error` code, so the job, its idempotent replay and `GET /flow/exports/{job_id}` all report the
/// same terminal state. No artifact is stored.
async fn persist_failed_export(
    db: &DatabaseConnection,
    request: &CreateExportRequest,
    workspace_id: Uuid,
    request_hash: &str,
    code: &'static str,
    warnings: Vec<String>,
) -> Result<ExportJobReceipt, ApiError> {
    let job_id = Uuid::new_v4();
    let expires_at = Timestamp::now() + Duration::minutes(EXPORT_ARTIFACT_TTL_MINUTES);
    let (object_id, project_id, scope_kind) = match request.scope {
        ExportScope::Object(id) => (Some(id), None, "object"),
        ExportScope::Workspace { project_id, .. } => (None, project_id, "workspace"),
    };
    let inserted = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO flow_export_jobs \
             (id,workspace_id,object_id,project_id,scope_kind,format,at_seq,include_history,actor_kind,actor_id, \
              idempotency_key,request_hash,status,error,expires_at,warnings,object_types) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'failed',$13,$14,$15,$16) \
             ON CONFLICT (workspace_id,actor_kind,actor_id,idempotency_key) DO NOTHING",
            vec![
                job_id.into(),
                workspace_id.into(),
                object_id.into(),
                project_id.into(),
                scope_kind.into(),
                request.format.clone().into(),
                request.at_seq.into(),
                request.include_history.into(),
                request.principal.kind.clone().into(),
                request.principal.id.into(),
                request.idempotency_key.clone().into(),
                request_hash.to_string().into(),
                code.into(),
                expires_at.into(),
                json!(warnings).into(),
                request.object_types.clone().into(),
            ],
        ))
        .await?;
    if inserted.rows_affected() == 0 {
        return find_existing_job(db, workspace_id, request, request_hash)
            .await?
            .ok_or_else(ApiError::internal);
    }
    Ok(ExportJobReceipt {
        job_id,
        status: "failed".to_string(),
        format: request.format.clone(),
        workspace_id,
        object_id,
        package_schema: if request.format == "package" { "v1" } else { "" }.to_string(),
        checksum: String::new(),
        size: 0,
        expires_at: expires_at.to_rfc3339(),
        error: Some(code.to_string()),
        warnings,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(crate) fn csv_cell(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

struct WorkspaceArtifactSnapshot {
    epoch: i64,
    resources: Vec<Uuid>,
    schemas: Value,
}
async fn capture_workspace_artifact_snapshot<C: ConnectionTrait>(
    db: &C,
    workspace: Uuid,
    resources: &[Uuid],
) -> Result<WorkspaceArtifactSnapshot, ApiError> {
    let epoch = authz::read_epoch(db, workspace).await?;
    let rows=db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT c.collection_id,c.schema_seq FROM flow_collection_projections c WHERE c.collection_id=ANY($1) OR c.collection_id IN(SELECT r.collection_id FROM flow_record_projections r WHERE r.record_id=ANY($1)) ORDER BY c.collection_id",vec![resources.to_vec().into()])).await?;
    let mut schemas = Vec::new();
    for row in rows {
        schemas.push(json!({"collection_id":row.try_get::<Uuid>("","collection_id")?,"schema_seq":row.try_get::<i64>("","schema_seq")?}));
    }
    Ok(WorkspaceArtifactSnapshot {
        epoch,
        resources: resources.to_vec(),
        schemas: json!(schemas),
    })
}
async fn workspace_principal_role<C: ConnectionTrait>(
    db: &C,
    workspace: Uuid,
    principal: &ExportPrincipal,
) -> Result<String, ApiError> {
    if principal.kind == "user" {
        return Ok(db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT role FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
                vec![workspace.into(), principal.id.into()],
            ))
            .await?
            .and_then(|r| r.try_get::<String>("", "role").ok())
            .unwrap_or_else(|| "__flow_guest".into()));
    }
    let row=db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT permissions FROM workspace_bots WHERE id=$1 AND workspace_id=$2 AND is_active AND (expires_at IS NULL OR expires_at>now())",vec![principal.id.into(),workspace.into()])).await?.ok_or_else(||ApiError::forbidden("export bot authorization is no longer active"))?;
    let permissions: Vec<String> =
        serde_json::from_value(row.try_get::<Value>("", "permissions")?).map_err(|_| ApiError::internal())?;
    Ok(crate::middleware::bot_auth::bot_role_from_permissions(&permissions))
}
fn stale_artifact_authority() -> ApiError {
    ApiError::policy_rejected_with_details(
        "export authorization changed; create a new export request",
        json!({"reason":"export_authority_changed","new_request_required":true,"action":"regenerate_export"}),
    )
}
async fn validate_workspace_snapshot<C: ConnectionTrait>(
    db: &C,
    workspace: Uuid,
    principal: &ExportPrincipal,
    snapshot: &WorkspaceArtifactSnapshot,
) -> Result<(), ApiError> {
    authz::fence_epoch_for_share(db, workspace, snapshot.epoch)
        .await
        .map_err(|_| stale_artifact_authority())?;
    let mut expected = BTreeMap::new();
    for schema in snapshot.schemas.as_array().ok_or_else(stale_artifact_authority)? {
        let id = schema
            .get("collection_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(stale_artifact_authority)?;
        let seq = schema
            .get("schema_seq")
            .and_then(Value::as_i64)
            .ok_or_else(stale_artifact_authority)?;
        expected.insert(id, seq);
    }
    if !expected.is_empty() {
        let rows=db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT collection_id,schema_seq FROM flow_collection_projections WHERE collection_id=ANY($1) ORDER BY collection_id FOR SHARE",vec![expected.keys().copied().collect::<Vec<_>>().into()])).await?;
        if rows.len() != expected.len() {
            return Err(stale_artifact_authority());
        }
        for row in rows {
            if expected.get(&row.try_get::<Uuid>("", "collection_id")?) != Some(&row.try_get::<i64>("", "schema_seq")?)
            {
                return Err(stale_artifact_authority());
            }
        }
    }
    authorize_all(db, workspace, &snapshot.resources, principal, "export artifact")
        .await
        .map_err(|_| stale_artifact_authority())?;
    Ok(())
}
async fn validate_workspace_artifact_policy<C: ConnectionTrait>(
    db: &C,
    row: &ExportAccessRow,
    principal: &ExportPrincipal,
) -> Result<(), ApiError> {
    if row.status == "failed" {
        return Ok(());
    } // No bytes exist; historical failure metadata stays readable.
    if let Some(epoch) = row.source_authz_revision {
        return validate_workspace_snapshot(
            db,
            row.workspace_id,
            principal,
            &WorkspaceArtifactSnapshot {
                epoch,
                resources: row.artifact_resource_ids.clone(),
                schemas: row.artifact_schema_revisions.clone(),
            },
        )
        .await;
    }
    // The ONLY old-row exception is a single workspace Page's textual export. It never expands
    // linked/child content or contains typed fields, so current Page ACL is the full data policy.
    if matches!(row.format.as_str(), "json" | "markdown" | "csv")
        && let Some(object) = row.object_id
    {
        let page = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT object_type='page' AS page FROM flow_objects WHERE id=$1 AND workspace_id=$2",
                vec![object.into(), row.workspace_id.into()],
            ))
            .await?
            .and_then(|r| r.try_get::<bool>("", "page").ok())
            .unwrap_or(false);
        if page {
            authorize_all(db, row.workspace_id, &[object], principal, "workspace Page text export").await?;
            return Ok(());
        }
    }
    Err(stale_artifact_authority())
}

async fn selection_warnings<C: ConnectionTrait>(
    db: &C,
    request: &CreateExportRequest,
) -> Result<Vec<String>, ApiError> {
    let Some(kinds) = request.object_types.as_ref() else {
        return Ok(Vec::new());
    };
    let mut kinds = kinds.clone();
    kinds.sort();
    kinds.dedup();
    let mut warnings = vec![format!("object_type_filter_applied:{}", kinds.join(","))];
    if let ExportScope::Workspace {
        workspace_id,
        project_id,
    } = request.scope
    {
        let rows=db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT DISTINCT o.object_type FROM flow_objects o JOIN collab_documents d ON d.object_id=o.id JOIN flow_object_projections p ON p.object_id=o.id WHERE o.workspace_id=$1 AND ($2::uuid IS NULL OR o.project_id=$2) AND NOT flow_is_system_navigator_root(o.object_type,o.parent_id,o.governance_metadata) AND NOT(o.object_type=ANY($3)) ORDER BY o.object_type",vec![workspace_id.into(),project_id.into(),kinds.into()])).await?;
        let omitted = rows
            .into_iter()
            .map(|r| r.try_get::<String>("", "object_type").map_err(ApiError::from))
            .collect::<Result<Vec<_>, _>>()?;
        if !omitted.is_empty() {
            warnings.push(format!("object_types_omitted:{}", omitted.join(",")));
        }
    }
    Ok(warnings)
}

pub(crate) fn workspace_object_request_hash(
    object: Uuid,
    format: &str,
    at_seq: Option<i64>,
    include_history: bool,
) -> Result<String, ApiError> {
    Ok(sha256_hex(&canonical_json(
        &json!({"scope":{"kind":"object","object_id":object},"format":format,"at_seq":at_seq,"include_history":include_history}),
    )?))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::items_after_statements,
    clippy::print_stderr
)]
mod tests {
    use super::*;
    use crate::flow::command::{
        CreateObjectInput, ExecuteCommandInput, SetFlowFeatureInput, create_object, execute_command, set_flow_feature,
    };
    use crate::flow::event_origin::{CommandOrigin, EventSurface};
    use crate::routes::context::tenant_fixture::{exec, scratch, seed_tenant};
    use platform::{
        app::AppState,
        config::{AppConfig, Secret},
    };
    use sea_orm::DatabaseConnection;
    use std::io::Read as _;

    fn state_for(db: DatabaseConnection) -> AppState {
        AppState {
            cfg: AppConfig {
                app_name: "flow-export-test".to_string(),
                bind_addr: "127.0.0.1:0".to_string(),
                database_url: Secret::new("postgres://unused/unused"),
                jwt_secret: Secret::new("flow-export-test-secret"),
                jwt_access_ttl_seconds: 900,
                jwt_refresh_ttl_seconds: 3600,
                allow_insecure_cookies: false,
                collab_allowed_origins: Vec::new(),
            },
            db,
            flow_permission_cache: platform::app::FlowPermissionCacheSlot::default(),
        }
    }

    fn principal(id: Uuid, role: &str) -> ExportPrincipal {
        ExportPrincipal {
            id,
            kind: "user".to_string(),
            role: role.to_string(),
            workspace_export_capability: false,
        }
    }

    async fn artifact_bytes(db: &DatabaseConnection, job_id: Uuid) -> Vec<u8> {
        #[derive(FromQueryResult)]
        struct Row {
            package_bytes: Vec<u8>,
        }
        Row::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT a.package_bytes FROM flow_export_jobs j \
             JOIN flow_package_artifacts a ON a.id=j.artifact_id WHERE j.id=$1",
            vec![job_id.into()],
        ))
        .one(db)
        .await
        .unwrap()
        .expect("export artifact exists")
        .package_bytes
    }

    fn package_entry(package: &[u8], path: &str) -> Vec<u8> {
        let mut archive = zip::ZipArchive::new(Cursor::new(package)).unwrap();
        let mut entry = archive.by_name(path).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        bytes
    }

    async fn fixture(label: &str) -> Option<(crate::routes::context::tenant_fixture::Scratch, AppState, Uuid, Uuid)> {
        let scratch = scratch(label).await?;
        let tenant = seed_tenant(&scratch.db, label).await;
        exec(
            &scratch.db,
            "UPDATE workspace_members SET role='owner' WHERE workspace_id=$1 AND user_id=$2",
            vec![tenant.workspace_id.into(), tenant.member_id.into()],
        )
        .await;
        let state = state_for(scratch.db.clone());
        set_flow_feature(
            &state,
            SetFlowFeatureInput {
                workspace_id: tenant.workspace_id,
                actor_id: tenant.member_id,
                actor_is_bot: false,
                enabled: Some(true),
                default_member_level: Some("edit".to_string()),
                bridge_enabled: None,
                idempotency_key: format!("enable-{label}"),
                origin: CommandOrigin::first_request_from(EventSurface::Rest),
            },
        )
        .await
        .expect("Flow feature enables through production service");
        #[derive(FromQueryResult)]
        struct Root {
            id: Uuid,
        }
        let navigator = Root::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM flow_objects WHERE workspace_id=$1 AND object_type='navigator' AND parent_id IS NULL",
            vec![tenant.workspace_id.into()],
        ))
        .one(&scratch.db)
        .await
        .unwrap()
        .expect("workspace trigger creates navigator")
        .id;
        let page = create_object(
            &state,
            CreateObjectInput {
                workspace_id: tenant.workspace_id,
                credential: crate::locks::WriteCredential::Session {
                    user: tenant.member_id,
                    version: 0,
                    expires_at: i64::MAX,
                    session: None,
                },
                object_type: "page".to_string(),
                project_id: None,
                parent_object_id: Some(navigator),
                title: "export source".to_string(),
                idempotency_key: format!("create-{label}"),
                message: None,
                origin: CommandOrigin::first_request_from(EventSurface::Rest),
            },
        )
        .await
        .expect("page created through production service")
        .object
        .id;
        execute_command(
            &state,
            ExecuteCommandInput {
                object_id: page,
                actor_id: tenant.member_id,
                principal_kind: "user".to_string(),
                role: "owner".to_string(),
                command_type: "set_title".to_string(),
                payload: json!({"title":"accepted head title"}),
                expected_frontier: None,
                idempotency_key: format!("update-{label}"),
                message: Some("export history marker".to_string()),
                origin_client_id: "flow-export-test".to_string(),
                origin: CommandOrigin::first_request_from(EventSurface::Rest),
            },
        )
        .await
        .expect("nonzero accepted tail created through production command");
        Some((scratch, state, tenant.workspace_id, tenant.member_id))
    }

    #[tokio::test]
    async fn workspace_and_object_exports_reconstruct_exact_head_and_freeze_idempotency() {
        let Some((scratch, _state, workspace_id, owner_id)) = fixture("flow_export_roundtrip").await else {
            eprintln!("SKIPPED (no database): set SYLVODE_TEST_DATABASE_URL to run this test");
            return;
        };
        #[derive(FromQueryResult)]
        struct Page {
            object_id: Uuid,
            document_id: Uuid,
            head_seq: i64,
            head_frontier: Vec<u8>,
        }
        let page = Page::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT fo.id AS object_id,cd.id AS document_id,cd.head_seq,cd.head_frontier \
             FROM flow_objects fo JOIN collab_documents cd ON cd.object_id=fo.id \
             WHERE fo.workspace_id=$1 AND fo.object_type='page'",
            vec![workspace_id.into()],
        ))
        .one(&scratch.db)
        .await
        .unwrap()
        .unwrap();
        assert_eq!(page.head_seq, 1, "fixture must cross the snapshot/tail branch");

        let request = CreateExportRequest {
            object_types: None,
            scope: ExportScope::Workspace {
                workspace_id,
                project_id: None,
            },
            format: "package".to_string(),
            at_seq: None,
            include_history: false,
            idempotency_key: "workspace-package".to_string(),
            source_head: "0123456789abcdef0123456789abcdef01234567".to_string(),
            principal: principal(owner_id, "owner"),
        };
        let receipt = create_package_export(&scratch.db, &request).await.unwrap();
        let replay = create_package_export(&scratch.db, &request).await.unwrap();
        assert_eq!(receipt.job_id, replay.job_id);
        assert_eq!(receipt.checksum, replay.checksum);
        let package = artifact_bytes(&scratch.db, receipt.job_id).await;
        let verified = verify_package(Cursor::new(&package), Some(&receipt.checksum)).unwrap();
        assert_eq!(verified.manifest.counts.objects, 1);
        assert_eq!(verified.manifest.counts.documents, 1);
        assert_eq!(verified.manifest.counts.updates, 0);
        assert!(!verified.manifest.history.included);
        assert_eq!(
            verified.manifest.history.through_seq_by_document[&page.document_id.to_string()],
            page.head_seq
        );
        let exported_snapshot = package_entry(&package, &format!("documents/{}/snapshot.bin", page.document_id));
        let engine = LoroCollabEngine::load(&exported_snapshot).unwrap();
        assert!(engine.matches_frontier(&page.head_frontier));
        let object: Value = serde_json::from_slice(&package_entry(
            &package,
            &format!("objects/{}/object.json", page.object_id),
        ))
        .unwrap();
        assert_eq!(object["accepted_seq"], page.head_seq);
        assert_eq!(
            object["accepted_frontier"],
            base64::engine::general_purpose::STANDARD.encode(&page.head_frontier)
        );
        assert_eq!(
            super::super::package::semantic_model(&verified.manifest).unwrap(),
            super::super::package::PackageSemanticModel::V4,
        );
        assert_eq!(
            object["semantic_hash"],
            engine.package_semantic_snapshot_v4().unwrap().semantic_hash(),
            "exported metadata must fingerprint the reconstructed accepted head with its declared reader"
        );
        assert!(
            zip::ZipArchive::new(Cursor::new(&package))
                .unwrap()
                .file_names()
                .all(|name| !name.expect("zip entry name is utf-8").contains("/updates/")),
            "history=false exports a compact head snapshot without tail members"
        );

        let drift = CreateExportRequest {
            object_types: None,
            include_history: true,
            ..request.clone()
        };
        assert!(matches!(
            create_package_export(&scratch.db, &drift).await,
            Err(ref e) if e.kind() == crate::error::ApiErrorKind::InvalidUpdate
        ));

        let object_request = CreateExportRequest {
            object_types: None,
            scope: ExportScope::Object(page.object_id),
            format: "package".to_string(),
            at_seq: None,
            include_history: true,
            idempotency_key: "object-history-package".to_string(),
            source_head: request.source_head,
            principal: principal(owner_id, "owner"),
        };
        let object_receipt = create_package_export(&scratch.db, &object_request).await.unwrap();
        let history_package = artifact_bytes(&scratch.db, object_receipt.job_id).await;
        let history = verify_package(Cursor::new(&history_package), Some(&object_receipt.checksum)).unwrap();
        assert_eq!(history.manifest.counts.objects, 1);
        assert_eq!(history.manifest.counts.updates, 1);
        assert!(history.manifest.history.included);
        assert!(!package_entry(&history_package, "history/events.jsonl").is_empty());
        assert!(
            zip::ZipArchive::new(Cursor::new(&history_package))
                .unwrap()
                .by_name(&format!("documents/{}/updates/1.bin", page.document_id))
                .is_ok()
        );

        for (format, expected_prefix) in [
            ("json", b"{".as_slice()),
            ("markdown", b"# ".as_slice()),
            ("csv", b"object_id,".as_slice()),
        ] {
            let request = CreateExportRequest {
                object_types: None,
                scope: ExportScope::Object(page.object_id),
                format: format.to_string(),
                at_seq: Some(page.head_seq),
                include_history: false,
                idempotency_key: format!("object-{format}"),
                source_head: "0123456789abcdef0123456789abcdef01234567".to_string(),
                principal: principal(owner_id, "owner"),
            };
            let receipt = create_package_export(&scratch.db, &request).await.unwrap();
            assert_eq!(receipt.format, format);
            let (bytes, checksum, persisted_format) =
                download_package_export(&scratch.db, receipt.job_id, &request.principal)
                    .await
                    .unwrap();
            assert_eq!(persisted_format, format);
            assert_eq!(checksum, sha256_hex(&bytes));
            assert!(
                bytes.starts_with(expected_prefix),
                "{format} export has the expected wire shape"
            );
        }

        let stale = CreateExportRequest {
            object_types: None,
            scope: ExportScope::Object(page.object_id),
            format: "json".to_string(),
            at_seq: Some(page.head_seq + 1),
            include_history: false,
            idempotency_key: "object-stale-seq".to_string(),
            source_head: "0123456789abcdef0123456789abcdef01234567".to_string(),
            principal: principal(owner_id, "owner"),
        };
        assert!(matches!(
            create_package_export(&scratch.db, &stale).await,
            Err(ref e) if e.kind() == crate::error::ApiErrorKind::StaleFrontier
        ));

        scratch.drop_self().await;
    }

    #[tokio::test]
    async fn workspace_export_requires_admin_and_object_export_rechecks_effective_permission() {
        let Some((scratch, _state, workspace_id, _owner_id)) = fixture("flow_export_auth").await else {
            eprintln!("SKIPPED (no database): set SYLVODE_TEST_DATABASE_URL to run this test");
            return;
        };
        #[derive(FromQueryResult)]
        struct Page {
            id: Uuid,
        }
        let page = Page::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM flow_objects WHERE workspace_id=$1 AND object_type='page'",
            vec![workspace_id.into()],
        ))
        .one(&scratch.db)
        .await
        .unwrap()
        .unwrap();
        let other = seed_tenant(&scratch.db, "export_unprivileged").await;
        exec(
            &scratch.db,
            "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES ($1,$2,'member')",
            vec![workspace_id.into(), other.member_id.into()],
        )
        .await;
        let workspace_request = CreateExportRequest {
            object_types: None,
            scope: ExportScope::Workspace {
                workspace_id,
                project_id: None,
            },
            format: "package".to_string(),
            at_seq: None,
            include_history: false,
            idempotency_key: "denied-workspace".to_string(),
            source_head: "0123456789abcdef0123456789abcdef01234567".to_string(),
            principal: principal(other.member_id, "owner"),
        };
        assert!(matches!(
            create_package_export(&scratch.db, &workspace_request).await,
            Err(ref e) if e.kind() == crate::error::ApiErrorKind::Forbidden
        ));

        exec(
            &scratch.db,
            "DELETE FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
            vec![workspace_id.into(), other.member_id.into()],
        )
        .await;

        let guest_request = CreateExportRequest {
            object_types: None,
            scope: ExportScope::Object(page.id),
            format: "package".to_string(),
            at_seq: None,
            include_history: false,
            idempotency_key: "denied-object".to_string(),
            source_head: workspace_request.source_head,
            principal: principal(other.member_id, "owner"),
        };
        assert!(matches!(
            create_package_export(&scratch.db, &guest_request).await,
            Err(ref e) if e.kind() == crate::error::ApiErrorKind::Forbidden
        ));
        let count = scratch
            .db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT COUNT(*)::bigint AS count FROM flow_export_jobs",
                vec![],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "count")
            .unwrap();
        assert_eq!(count, 0, "denied exports leave no job or artifact");

        scratch.drop_self().await;
    }
}
