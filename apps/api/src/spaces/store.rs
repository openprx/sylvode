//! Database store and transactional operations for the composable spaces substrate.

#![allow(clippy::items_after_statements)]

use std::collections::HashSet;

use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde_json::{Value as JsonValue, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    locks::{self, WriterScope, WsMode},
    middleware::{
        bot_auth::{BotAuthContext, BotPermission, ensure_bot_permission, require_workspace_access_from_auth},
        scoped_bot::{Level as BotLevel, ProjectFilter, Secondary, caller_projects, ensure_bot_level},
    },
};

use super::{
    presets::{PresetSpaceSpec, default_locale_for_region, specs_for_preset},
    types::{
        ApplyPresetRequest, ApplyPresetResponse, CreateMountRequest, CreateSpaceLinkRequest, CreateSpaceRequest,
        CreateSpaceResponse, LinkEntityKind, LinkResponse, LinksListResponse, ListSpaceLinksQuery, ListSpacesQuery,
        MAX_SPACE_DEPTH, ModuleKind, MountMode, MountResponse, NodeKind, PresetKind, SpaceResponse, SpacesTreeResponse,
        UpdateMountRequest, UpdateSpaceRequest, backing_project_key, slugify_name, suffixed_slug, validate_icon,
        validate_json_object, validate_link_entity_id, validate_locale, validate_locales, validate_move_target,
        validate_name, validate_region_code, validate_regions, validate_relation_type, validate_slug,
    },
};

const SPACE_COLUMNS: &str = "id, workspace_id, parent_id, path, depth, node_kind, slug, name, icon, \
    inherit_acl, is_system_root, region_code, default_locale, position, properties, created_at, updated_at, archived_at";

const MOUNT_COLUMNS: &str = "id, workspace_id, space_id, module_kind, target_id, mount_mode, position, \
    enabled, regions, locales, config, created_at, updated_at";

const LINK_COLUMNS: &str = "id, workspace_id, source_kind, source_id, source_space_id, target_kind, target_id, \
    target_space_id, relation_type, metadata, created_by, created_at";

#[derive(Debug, Clone, FromQueryResult)]
struct SpaceRow {
    id: Uuid,
    workspace_id: Uuid,
    parent_id: Option<Uuid>,
    path: Vec<Uuid>,
    depth: i16,
    node_kind: String,
    slug: String,
    name: String,
    icon: String,
    inherit_acl: bool,
    is_system_root: bool,
    region_code: String,
    default_locale: Option<String>,
    position: i32,
    properties: JsonValue,
    created_at: Timestamp,
    updated_at: Timestamp,
    archived_at: Option<Timestamp>,
}

impl From<SpaceRow> for SpaceResponse {
    fn from(row: SpaceRow) -> Self {
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            parent_id: row.parent_id,
            path: row.path,
            depth: row.depth,
            node_kind: row.node_kind,
            slug: row.slug,
            name: row.name,
            icon: row.icon,
            inherit_acl: row.inherit_acl,
            is_system_root: row.is_system_root,
            region_code: row.region_code,
            default_locale: row.default_locale,
            position: row.position,
            properties: row.properties,
            created_at: row.created_at,
            updated_at: row.updated_at,
            archived_at: row.archived_at,
        }
    }
}

#[derive(Debug, Clone, FromQueryResult)]
struct MountRow {
    id: Uuid,
    workspace_id: Uuid,
    space_id: Uuid,
    module_kind: String,
    target_id: Option<Uuid>,
    mount_mode: String,
    position: i32,
    enabled: bool,
    regions: Vec<String>,
    locales: Vec<String>,
    config: JsonValue,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl From<MountRow> for MountResponse {
    fn from(row: MountRow) -> Self {
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            space_id: row.space_id,
            module_kind: row.module_kind,
            target_id: row.target_id,
            mount_mode: row.mount_mode,
            position: row.position,
            enabled: row.enabled,
            regions: row.regions,
            locales: row.locales,
            config: row.config,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Debug, Clone, FromQueryResult)]
struct LinkRow {
    id: Uuid,
    workspace_id: Uuid,
    source_kind: String,
    source_id: String,
    source_space_id: Option<Uuid>,
    target_kind: String,
    target_id: String,
    target_space_id: Option<Uuid>,
    relation_type: String,
    metadata: JsonValue,
    created_by: Option<Uuid>,
    created_at: Timestamp,
}

impl From<LinkRow> for LinkResponse {
    fn from(row: LinkRow) -> Self {
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            source_kind: row.source_kind,
            source_id: row.source_id,
            source_space_id: row.source_space_id,
            target_kind: row.target_kind,
            target_id: row.target_id,
            target_space_id: row.target_space_id,
            relation_type: row.relation_type,
            metadata: row.metadata,
            created_by: row.created_by,
            created_at: row.created_at,
        }
    }
}

#[derive(Debug, FromQueryResult)]
struct SpaceRefRow {
    id: Uuid,
    name: String,
    slug: String,
}

#[derive(Debug, FromQueryResult)]
struct IdRow {
    id: Uuid,
}

#[derive(Debug, FromQueryResult)]
struct SpaceIdRow {
    space_id: Uuid,
}

fn stmt(sql: impl Into<String>, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

fn is_unique_violation(err: &sea_orm::DbErr) -> bool {
    let (sea_orm::DbErr::Exec(runtime) | sea_orm::DbErr::Query(runtime)) = err else {
        return false;
    };
    let sea_orm::RuntimeErr::SqlxError(sea_orm::sqlx::Error::Database(database)) = runtime else {
        return false;
    };
    database.code().as_deref() == Some("23505")
}

/// Enforces secondary scoped-bot / per-project approval authorization on a non-root space.
async fn ensure_space_bot_level(
    db: &impl ConnectionTrait,
    bot_id: Option<Uuid>,
    space_id: Uuid,
    is_system_root: bool,
    needed: BotLevel,
) -> Result<(), ApiError> {
    if is_system_root {
        return Ok(());
    }
    ensure_bot_level(db, bot_id, Secondary::Project(space_id), needed).await
}

async fn load_space(db: &impl ConnectionTrait, workspace_id: Uuid, space_id: Uuid) -> Result<SpaceRow, ApiError> {
    SpaceRow::find_by_statement(stmt(
        format!("SELECT {SPACE_COLUMNS} FROM sv_spaces WHERE workspace_id = $1 AND id = $2"),
        vec![workspace_id.into(), space_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::not_found("space not found"))
}

/// Idempotently ensures the workspace's `workspace_root` space exists and returns it.
async fn ensure_workspace_root(db: &impl ConnectionTrait, workspace_id: Uuid) -> Result<SpaceRow, ApiError> {
    if let Some(root) = SpaceRow::find_by_statement(stmt(
        format!("SELECT {SPACE_COLUMNS} FROM sv_spaces WHERE workspace_id = $1 AND is_system_root = true"),
        vec![workspace_id.into()],
    ))
    .one(db)
    .await?
    {
        return Ok(root);
    }

    let root_id = Uuid::new_v4();
    db.execute(stmt(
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

    SpaceRow::find_by_statement(stmt(
        format!("SELECT {SPACE_COLUMNS} FROM sv_spaces WHERE workspace_id = $1 AND is_system_root = true"),
        vec![workspace_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::not_found("workspace not found"))
}

async fn active_slug_exists(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    slug: &str,
    exclude_id: Option<Uuid>,
) -> Result<bool, ApiError> {
    let row = if let Some(exclude) = exclude_id {
        db.query_one(stmt(
            "SELECT 1 FROM sv_spaces WHERE workspace_id = $1 AND slug = $2 AND archived_at IS NULL AND id <> $3",
            vec![workspace_id.into(), slug.into(), exclude.into()],
        ))
        .await?
    } else {
        db.query_one(stmt(
            "SELECT 1 FROM sv_spaces WHERE workspace_id = $1 AND slug = $2 AND archived_at IS NULL",
            vec![workspace_id.into(), slug.into()],
        ))
        .await?
    };
    Ok(row.is_some())
}

async fn resolve_unique_slug(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    base: &str,
    space_id: Uuid,
) -> Result<String, ApiError> {
    if !active_slug_exists(db, workspace_id, base, None).await? {
        return Ok(base.to_string());
    }
    let candidate = suffixed_slug(base, space_id);
    if !active_slug_exists(db, workspace_id, &candidate, None).await? {
        return Ok(candidate);
    }
    Ok(suffixed_slug(base, Uuid::new_v4()))
}

async fn insert_backing_project(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    space_id: Uuid,
    name: &str,
    actor_id: Uuid,
) -> Result<(), ApiError> {
    let key = backing_project_key(space_id);
    db.execute(stmt(
        "INSERT INTO projects (\
            id, workspace_id, key, name, description, type_key, type_settings, \
            workflow_id, is_backing_space, created_by, created_at, updated_at\
         ) VALUES (\
            $1, $2, $3, $4, '', NULL, '{}'::jsonb, NULL, true, $5, now(), now()\
         )",
        vec![
            space_id.into(),
            workspace_id.into(),
            key.into(),
            name.into(),
            actor_id.into(),
        ],
    ))
    .await?;
    Ok(())
}

struct NewMountInput {
    workspace_id: Uuid,
    space_id: Uuid,
    module_kind: ModuleKind,
    target_id: Option<Uuid>,
    mount_mode: MountMode,
    position: i32,
    enabled: bool,
    regions: Vec<String>,
    locales: Vec<String>,
    config: JsonValue,
}

async fn insert_mount_row(db: &impl ConnectionTrait, input: NewMountInput) -> Result<MountRow, ApiError> {
    let mount_id = Uuid::new_v4();
    let result = MountRow::find_by_statement(stmt(
        format!(
            "INSERT INTO sv_mounts (\
                id, workspace_id, space_id, module_kind, target_id, mount_mode, \
                position, enabled, regions, locales, config\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
             RETURNING {MOUNT_COLUMNS}"
        ),
        vec![
            mount_id.into(),
            input.workspace_id.into(),
            input.space_id.into(),
            input.module_kind.as_str().into(),
            input.target_id.into(),
            input.mount_mode.as_str().into(),
            input.position.into(),
            input.enabled.into(),
            input.regions.into(),
            input.locales.into(),
            input.config.into(),
        ],
    ))
    .one(db)
    .await;

    match result {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(ApiError::Internal),
        Err(err) if is_unique_violation(&err) => Err(ApiError::conflict_coded(
            "mount_already_exists",
            "this module target is already mounted in the space",
            None,
        )),
        Err(err) => Err(ApiError::Database(err)),
    }
}

/// `GET /api/v1/workspaces/{workspace_id}/spaces`
pub async fn list_spaces(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    query: ListSpacesQuery,
) -> Result<SpacesTreeResponse, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Read)?;
    }
    let _ = require_workspace_access_from_auth(state, claims, bot, workspace_id)
        .await
        .map_err(|_| ApiError::not_found("workspace not found"))?;

    let region = query
        .region
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_region_code)
        .transpose()?;
    let locale = query
        .locale
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_locale)
        .transpose()?;
    let include_archived = query.include_archived.unwrap_or(false);

    let _ = ensure_workspace_root(&state.db, workspace_id).await?;

    let mut space_where = vec!["workspace_id = $1".to_string()];
    let mut space_vals: Vec<sea_orm::Value> = vec![workspace_id.into()];
    let mut idx = 2usize;
    if !include_archived {
        space_where.push("archived_at IS NULL".to_string());
    }
    if let Some(ref region_code) = region {
        space_where.push(format!(
            "(is_system_root = true OR region_code = 'global' OR region_code = ${idx})"
        ));
        space_vals.push(region_code.clone().into());
        idx += 1;
    }
    if let Some(ref loc) = locale {
        space_where.push(format!(
            "(is_system_root = true OR default_locale IS NULL OR default_locale = ${idx})"
        ));
        space_vals.push(loc.clone().into());
    }

    let mut spaces = SpaceRow::find_by_statement(stmt(
        format!(
            "SELECT {SPACE_COLUMNS} FROM sv_spaces WHERE {} \
             ORDER BY depth ASC, position ASC, created_at ASC, id ASC",
            space_where.join(" AND ")
        ),
        space_vals,
    ))
    .all(&state.db)
    .await?;

    let bot_id = bot.map(|ctx| ctx.bot_id);
    if let ProjectFilter::Only(allowed) = caller_projects(&state.db, bot_id).await? {
        let allowed_set: HashSet<Uuid> = allowed.into_iter().collect();
        spaces.retain(|space| space.is_system_root || allowed_set.contains(&space.id));
    }

    let visible_space_ids: Vec<Uuid> = spaces.iter().map(|s| s.id).collect();
    let mounts = if visible_space_ids.is_empty() {
        Vec::new()
    } else {
        let mut mount_where = vec!["workspace_id = $1".to_string(), "space_id = ANY($2)".to_string()];
        let mut mount_vals: Vec<sea_orm::Value> = vec![workspace_id.into(), visible_space_ids.into()];
        let mut midx = 3usize;
        if let Some(ref region_code) = region {
            mount_where.push(format!("('global' = ANY(regions) OR ${midx} = ANY(regions))"));
            mount_vals.push(region_code.clone().into());
            midx += 1;
        }
        if let Some(ref loc) = locale {
            mount_where.push(format!("(cardinality(locales) = 0 OR ${midx} = ANY(locales))"));
            mount_vals.push(loc.clone().into());
        }
        MountRow::find_by_statement(stmt(
            format!(
                "SELECT {MOUNT_COLUMNS} FROM sv_mounts WHERE {} \
                 ORDER BY space_id ASC, position ASC, created_at ASC, id ASC",
                mount_where.join(" AND ")
            ),
            mount_vals,
        ))
        .all(&state.db)
        .await?
    };

    Ok(SpacesTreeResponse {
        spaces: spaces.into_iter().map(SpaceResponse::from).collect(),
        mounts: mounts.into_iter().map(MountResponse::from).collect(),
    })
}

/// `POST /api/v1/workspaces/{workspace_id}/spaces`
pub async fn create_space(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    req: CreateSpaceRequest,
) -> Result<CreateSpaceResponse, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Write)?;
    }

    let name = validate_name(&req.name)?;
    let node_kind = match req.node_kind.as_deref() {
        Some(raw) => NodeKind::parse_user_creatable(raw)?,
        None => NodeKind::Space,
    };
    let explicit_slug = req
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_slug)
        .transpose()?;
    let icon = match req.icon.as_deref() {
        Some(raw) => validate_icon(raw)?,
        None => "folder".to_string(),
    };
    let region_code = match req.region_code.as_deref() {
        Some(raw) => validate_region_code(raw)?,
        None => "global".to_string(),
    };
    let default_locale = req
        .default_locale
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_locale)
        .transpose()?;
    let properties = validate_json_object(req.properties.unwrap_or_else(|| json!({})), "properties")?;
    let inherit_acl = req.inherit_acl.unwrap_or(true);
    let position = req.position.unwrap_or(0);
    let create_backing_project = req.create_backing_project.unwrap_or(true);

    let mut initial_modules = Vec::new();
    if let Some(raw_modules) = req.modules {
        for raw in raw_modules {
            let parsed = ModuleKind::parse(&raw)?;
            if !initial_modules.contains(&parsed) {
                initial_modules.push(parsed);
            }
        }
    }

    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;
    let bot_id = bot.map(|ctx| ctx.bot_id);

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, _role) = locks.writer(claims, bot, WriterScope::Workspace).await?;

    let root = ensure_workspace_root(locks.tx(), workspace_id).await?;
    let parent_id = req.parent_id.unwrap_or(root.id);
    let locks = locks.spaces(&[parent_id]).await?;
    let tx = locks.tx();

    let parent = load_space(tx, workspace_id, parent_id).await?;
    ensure_space_bot_level(tx, bot_id, parent.id, parent.is_system_root, BotLevel::Write).await?;

    if parent.archived_at.is_some() {
        return Err(ApiError::bad_request_coded(
            "space_parent_archived",
            "cannot create a child space under an archived space",
        ));
    }
    let depth = parent.depth.saturating_add(1);
    if depth > MAX_SPACE_DEPTH {
        return Err(ApiError::bad_request_coded(
            "space_depth_exceeded",
            format!("space nesting depth cannot exceed {MAX_SPACE_DEPTH}"),
        ));
    }

    let space_id = Uuid::new_v4();
    let slug = match explicit_slug {
        Some(slug) => {
            if active_slug_exists(tx, workspace_id, &slug, None).await? {
                return Err(ApiError::conflict_coded(
                    "space_slug_conflict",
                    "an active space with this slug already exists in the workspace",
                    None,
                ));
            }
            slug
        }
        None => resolve_unique_slug(tx, workspace_id, &slugify_name(&name), space_id).await?,
    };

    if create_backing_project {
        insert_backing_project(tx, workspace_id, space_id, &name, actor_id).await?;
    }

    let mut path = parent.path;
    path.push(space_id);

    let space_result = SpaceRow::find_by_statement(stmt(
        format!(
            "INSERT INTO sv_spaces (\
                id, workspace_id, parent_id, path, depth, node_kind, slug, name, icon, \
                inherit_acl, is_system_root, region_code, default_locale, position, properties\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, false, $11, $12, $13, $14) \
             RETURNING {SPACE_COLUMNS}"
        ),
        vec![
            space_id.into(),
            workspace_id.into(),
            parent_id.into(),
            path.into(),
            depth.into(),
            node_kind.as_str().into(),
            slug.into(),
            name.into(),
            icon.into(),
            inherit_acl.into(),
            region_code.clone().into(),
            default_locale.clone().into(),
            position.into(),
            properties.into(),
        ],
    ))
    .one(tx)
    .await;

    let space = match space_result {
        Ok(Some(row)) => row,
        Ok(None) => return Err(ApiError::Internal),
        Err(err) if is_unique_violation(&err) => {
            return Err(ApiError::conflict_coded(
                "space_slug_conflict",
                "an active space with this slug already exists in the workspace",
                None,
            ));
        }
        Err(err) => return Err(ApiError::Database(err)),
    };

    let mount_regions = vec![region_code];
    let mount_locales: Vec<String> = default_locale.into_iter().collect();
    let mut mounts = Vec::with_capacity(initial_modules.len());
    for (idx, module_kind) in initial_modules.into_iter().enumerate() {
        let pos = i32::try_from(idx).unwrap_or(0);
        let mount = insert_mount_row(
            tx,
            NewMountInput {
                workspace_id,
                space_id: space.id,
                module_kind,
                target_id: None,
                mount_mode: MountMode::Owned,
                position: pos,
                enabled: true,
                regions: mount_regions.clone(),
                locales: mount_locales.clone(),
                config: json!({}),
            },
        )
        .await?;
        mounts.push(MountResponse::from(mount));
    }

    locks.commit().await?;

    Ok(CreateSpaceResponse {
        space: SpaceResponse::from(space),
        mounts,
    })
}

/// `PATCH /api/v1/workspaces/{workspace_id}/spaces/{space_id}`
pub async fn update_space(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    space_id: Uuid,
    req: UpdateSpaceRequest,
) -> Result<SpaceResponse, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Write)?;
    }

    let name = req.name.as_deref().map(validate_name).transpose()?;
    let slug = req.slug.as_deref().map(validate_slug).transpose()?;
    let icon = req.icon.as_deref().map(validate_icon).transpose()?;
    let node_kind = req
        .node_kind
        .as_deref()
        .map(NodeKind::parse_user_creatable)
        .transpose()?;
    let region_code = req.region_code.as_deref().map(validate_region_code).transpose()?;
    let default_locale = match req.default_locale {
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                Some(Some(validate_locale(trimmed)?))
            }
        }
        Some(None) => Some(None),
        None => None,
    };
    let properties = req
        .properties
        .map(|val| validate_json_object(val, "properties"))
        .transpose()?;

    let bot_id = bot.map(|ctx| ctx.bot_id);
    let mut lock_ids = vec![space_id];
    if let Some(new_parent_id) = req.parent_id {
        lock_ids.push(new_parent_id);
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, _role) = locks.writer(claims, bot, WriterScope::Workspace).await?;
    let locks = locks.spaces(&lock_ids).await?;
    let tx = locks.tx();

    let current = load_space(tx, workspace_id, space_id).await?;
    ensure_space_bot_level(tx, bot_id, current.id, current.is_system_root, BotLevel::Write).await?;

    if current.is_system_root
        && (req.parent_id.is_some()
            || node_kind.is_some()
            || slug.is_some()
            || matches!(req.archived_at, Some(Some(_))))
    {
        return Err(ApiError::bad_request_coded(
            "system_root_immutable",
            "cannot move, retype, rename slug of, or archive the workspace system root space",
        ));
    }

    if let Some(new_parent_id) = req.parent_id
        && current.parent_id != Some(new_parent_id)
    {
        let new_parent = load_space(tx, workspace_id, new_parent_id).await?;
        ensure_space_bot_level(tx, bot_id, new_parent.id, new_parent.is_system_root, BotLevel::Write).await?;
        if new_parent.archived_at.is_some() {
            return Err(ApiError::bad_request_coded(
                "space_parent_archived",
                "cannot move a space under an archived parent",
            ));
        }

        #[derive(FromQueryResult)]
        struct MaxDepthRow {
            max_depth: i16,
        }
        let max_depth = MaxDepthRow::find_by_statement(stmt(
            "SELECT COALESCE(MAX(depth), $2) AS max_depth FROM sv_spaces \
             WHERE workspace_id = $1 AND $3 = ANY(path)",
            vec![workspace_id.into(), current.depth.into(), space_id.into()],
        ))
        .one(tx)
        .await?
        .map_or(current.depth, |row| row.max_depth);

        let depth_delta = validate_move_target(space_id, current.depth, max_depth, &new_parent.path, new_parent.depth)?;
        let tail_index = i32::from(current.depth) + 1;

        tx.execute(stmt(
            "UPDATE sv_spaces \
             SET parent_id = CASE WHEN id = $2 THEN $3 ELSE parent_id END, \
                 path = $4::uuid[] || path[$5:], \
                 depth = (depth + $6)::smallint, \
                 updated_at = now() \
             WHERE workspace_id = $1 AND $2 = ANY(path)",
            vec![
                workspace_id.into(),
                space_id.into(),
                new_parent_id.into(),
                new_parent.path.into(),
                tail_index.into(),
                i32::from(depth_delta).into(),
            ],
        ))
        .await?;
    }

    if let Some(ref next_slug) = slug
        && active_slug_exists(tx, workspace_id, next_slug, Some(space_id)).await?
    {
        return Err(ApiError::conflict_coded(
            "space_slug_conflict",
            "an active space with this slug already exists in the workspace",
            None,
        ));
    }

    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<sea_orm::Value> = Vec::new();
    let mut p = 1usize;

    if let Some(ref next_name) = name {
        sets.push(format!("name = ${p}"));
        vals.push(next_name.clone().into());
        p += 1;
    }
    if let Some(ref next_slug) = slug {
        sets.push(format!("slug = ${p}"));
        vals.push(next_slug.clone().into());
        p += 1;
    }
    if let Some(ref next_icon) = icon {
        sets.push(format!("icon = ${p}"));
        vals.push(next_icon.clone().into());
        p += 1;
    }
    if let Some(next_kind) = node_kind {
        sets.push(format!("node_kind = ${p}"));
        vals.push(next_kind.as_str().into());
        p += 1;
    }
    if let Some(ref next_region) = region_code {
        sets.push(format!("region_code = ${p}"));
        vals.push(next_region.clone().into());
        p += 1;
    }
    if let Some(next_locale) = default_locale {
        sets.push(format!("default_locale = ${p}"));
        vals.push(next_locale.into());
        p += 1;
    }
    if let Some(inherit_acl) = req.inherit_acl {
        sets.push(format!("inherit_acl = ${p}"));
        vals.push(inherit_acl.into());
        p += 1;
    }
    if let Some(position) = req.position {
        sets.push(format!("position = ${p}"));
        vals.push(position.into());
        p += 1;
    }
    if let Some(props) = properties {
        sets.push(format!("properties = ${p}"));
        vals.push(props.into());
        p += 1;
    }
    if let Some(archived_at) = req.archived_at {
        sets.push(format!("archived_at = ${p}"));
        vals.push(archived_at.into());
        p += 1;
    }

    let updated = if sets.is_empty() {
        load_space(tx, workspace_id, space_id).await?
    } else {
        sets.push("updated_at = now()".to_string());
        vals.push(workspace_id.into());
        let ws_idx = p;
        vals.push(space_id.into());
        let id_idx = p + 1;
        let query = format!(
            "UPDATE sv_spaces SET {} WHERE workspace_id = ${ws_idx} AND id = ${id_idx} RETURNING {SPACE_COLUMNS}",
            sets.join(", ")
        );
        match SpaceRow::find_by_statement(stmt(query, vals)).one(tx).await {
            Ok(Some(row)) => row,
            Ok(None) => return Err(ApiError::not_found("space not found")),
            Err(err) if is_unique_violation(&err) => {
                return Err(ApiError::conflict_coded(
                    "space_slug_conflict",
                    "an active space with this slug already exists in the workspace",
                    None,
                ));
            }
            Err(err) => return Err(ApiError::Database(err)),
        }
    };

    if let Some(ref next_name) = name {
        tx.execute(stmt(
            "UPDATE projects SET name = $1, updated_at = now() \
             WHERE workspace_id = $2 AND id = $3 AND is_backing_space = true",
            vec![next_name.clone().into(), workspace_id.into(), space_id.into()],
        ))
        .await?;
    }

    locks.commit().await?;
    Ok(SpaceResponse::from(updated))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/spaces/{space_id}`
pub async fn delete_space(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    space_id: Uuid,
) -> Result<JsonValue, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }
    let bot_id = bot.map(|ctx| ctx.bot_id);

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks.writer(claims, bot, WriterScope::Workspace).await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden(
            "only workspace owners and admins can delete spaces",
        ));
    }

    let locks = locks.spaces(&[space_id]).await?;
    let tx = locks.tx();

    let space = load_space(tx, workspace_id, space_id).await?;
    ensure_space_bot_level(tx, bot_id, space.id, space.is_system_root, BotLevel::Write).await?;

    if space.is_system_root {
        return Err(ApiError::bad_request_coded(
            "system_root_protected",
            "cannot delete the workspace system root space",
        ));
    }

    // Refuse deletion if any resource owned by this space (or its subtree) is referenced by a
    // `linked` mount in a space outside this subtree.
    let referencing = SpaceRefRow::find_by_statement(stmt(
        "SELECT DISTINCT ref_space.id, ref_space.name, ref_space.slug \
         FROM sv_mounts owned_m \
         JOIN sv_spaces owned_s ON owned_s.id = owned_m.space_id \
         JOIN sv_mounts ref_m \
           ON ref_m.workspace_id = owned_m.workspace_id \
          AND ref_m.module_kind = owned_m.module_kind \
          AND ref_m.target_id = owned_m.target_id \
          AND ref_m.mount_mode = 'linked' \
         JOIN sv_spaces ref_space ON ref_space.id = ref_m.space_id \
         WHERE owned_s.workspace_id = $1 \
           AND $2 = ANY(owned_s.path) \
           AND owned_m.mount_mode = 'owned' \
           AND owned_m.target_id IS NOT NULL \
           AND NOT ($2 = ANY(ref_space.path)) \
         ORDER BY ref_space.name ASC, ref_space.id ASC",
        vec![workspace_id.into(), space_id.into()],
    ))
    .all(tx)
    .await?;

    if !referencing.is_empty() {
        let refs: Vec<JsonValue> = referencing
            .into_iter()
            .map(|r| json!({ "id": r.id, "name": r.name, "slug": r.slug }))
            .collect();
        return Err(ApiError::conflict_coded(
            "space_resources_linked",
            "cannot delete space while its owned resources are linked from other spaces",
            Some(json!({ "referencing_spaces": refs })),
        ));
    }

    let subtree_ids: Vec<Uuid> = IdRow::find_by_statement(stmt(
        "SELECT id FROM sv_spaces WHERE workspace_id = $1 AND $2 = ANY(path)",
        vec![workspace_id.into(), space_id.into()],
    ))
    .all(tx)
    .await?
    .into_iter()
    .map(|row| row.id)
    .collect();

    tx.execute(stmt(
        "DELETE FROM sv_spaces WHERE workspace_id = $1 AND id = $2",
        vec![workspace_id.into(), space_id.into()],
    ))
    .await?;

    if !subtree_ids.is_empty() {
        tx.execute(stmt(
            "DELETE FROM projects WHERE workspace_id = $1 AND id = ANY($2) AND is_backing_space = true",
            vec![workspace_id.into(), subtree_ids.clone().into()],
        ))
        .await?;
    }

    locks.commit().await?;
    Ok(json!({
        "deleted": true,
        "id": space_id,
        "deleted_space_ids": subtree_ids
    }))
}

async fn resolve_mount_source_space_id(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    module_kind: ModuleKind,
    target_id: Uuid,
) -> Result<Option<Uuid>, ApiError> {
    if let Some(row) = SpaceIdRow::find_by_statement(stmt(
        "SELECT space_id FROM sv_mounts \
         WHERE workspace_id = $1 AND module_kind = $2 AND target_id = $3 AND mount_mode = 'owned' \
         LIMIT 1",
        vec![workspace_id.into(), module_kind.as_str().into(), target_id.into()],
    ))
    .one(db)
    .await?
    {
        return Ok(Some(row.space_id));
    }

    let fallback_sql = match module_kind {
        ModuleKind::Form => {
            Some("SELECT project_id AS space_id FROM project_forms WHERE workspace_id = $1 AND id = $2")
        }
        ModuleKind::Site => Some("SELECT project_id AS space_id FROM sites WHERE workspace_id = $1 AND id = $2"),
        ModuleKind::Installation => Some(
            "SELECT project_id AS space_id FROM installations WHERE workspace_id = $1 AND id = $2 AND project_id IS NOT NULL",
        ),
        ModuleKind::Layout => Some(
            "SELECT scope_id AS space_id FROM layouts WHERE workspace_id = $1 AND id = $2 AND scope_kind = 'project'",
        ),
        _ => None,
    };

    let Some(sql) = fallback_sql else {
        return Ok(None);
    };
    let row = SpaceIdRow::find_by_statement(stmt(sql, vec![workspace_id.into(), target_id.into()]))
        .one(db)
        .await?;
    Ok(row.map(|r| r.space_id))
}

/// `POST /api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts`
pub async fn create_mount(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    space_id: Uuid,
    req: CreateMountRequest,
) -> Result<MountResponse, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Write)?;
    }

    let module_kind = ModuleKind::parse(&req.module_kind)?;
    let mount_mode = match req.mount_mode.as_deref() {
        Some(raw) => MountMode::parse(raw)?,
        None => MountMode::Owned,
    };
    let position = req.position.unwrap_or(0);
    let enabled = req.enabled.unwrap_or(true);
    let regions = match req.regions.as_deref() {
        Some(raw) => validate_regions(raw)?,
        None => vec!["global".to_string()],
    };
    let locales = match req.locales.as_deref() {
        Some(raw) => validate_locales(raw)?,
        None => Vec::new(),
    };
    let config = validate_json_object(req.config.unwrap_or_else(|| json!({})), "config")?;
    let bot_id = bot.map(|ctx| ctx.bot_id);

    let resolved_source_space_id = if mount_mode == MountMode::Linked {
        if let Some(explicit) = req.source_space_id {
            Some(explicit)
        } else if let Some(target_id) = req.target_id {
            resolve_mount_source_space_id(&state.db, workspace_id, module_kind, target_id).await?
        } else {
            None
        }
    } else {
        None
    };

    let mut lock_ids = vec![space_id];
    if let Some(src_id) = resolved_source_space_id {
        lock_ids.push(src_id);
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Guard).await?;
    let (locks, _role) = locks.writer(claims, bot, WriterScope::Workspace).await?;
    let locks = locks.spaces(&lock_ids).await?;
    let tx = locks.tx();

    let dest_space = load_space(tx, workspace_id, space_id).await?;
    ensure_space_bot_level(tx, bot_id, dest_space.id, dest_space.is_system_root, BotLevel::Write).await?;

    if mount_mode == MountMode::Linked {
        if let Some(src_id) = resolved_source_space_id {
            let src_space = load_space(tx, workspace_id, src_id).await?;
            ensure_space_bot_level(tx, bot_id, src_space.id, src_space.is_system_root, BotLevel::Read).await?;
        } else if bot_id.is_some() && req.target_id.is_some() {
            return Err(ApiError::forbidden(
                "cannot link a target whose source space cannot be verified",
            ));
        }
    }

    let mount = insert_mount_row(
        tx,
        NewMountInput {
            workspace_id,
            space_id,
            module_kind,
            target_id: req.target_id,
            mount_mode,
            position,
            enabled,
            regions,
            locales,
            config,
        },
    )
    .await?;

    locks.commit().await?;
    Ok(MountResponse::from(mount))
}

/// `PATCH /api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts/{mount_id}`
pub async fn update_mount(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    space_id: Uuid,
    mount_id: Uuid,
    req: UpdateMountRequest,
) -> Result<MountResponse, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Write)?;
    }

    let regions = req.regions.as_deref().map(validate_regions).transpose()?;
    let locales = req.locales.as_deref().map(validate_locales).transpose()?;
    let config = req.config.map(|val| validate_json_object(val, "config")).transpose()?;
    let bot_id = bot.map(|ctx| ctx.bot_id);

    let locks = locks::begin(&state.db, workspace_id, WsMode::Guard).await?;
    let (locks, _role) = locks.writer(claims, bot, WriterScope::Workspace).await?;
    let locks = locks.spaces(&[space_id]).await?;
    let tx = locks.tx();

    let space = load_space(tx, workspace_id, space_id).await?;
    ensure_space_bot_level(tx, bot_id, space.id, space.is_system_root, BotLevel::Write).await?;

    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<sea_orm::Value> = Vec::new();
    let mut p = 1usize;

    if let Some(enabled) = req.enabled {
        sets.push(format!("enabled = ${p}"));
        vals.push(enabled.into());
        p += 1;
    }
    if let Some(position) = req.position {
        sets.push(format!("position = ${p}"));
        vals.push(position.into());
        p += 1;
    }
    if let Some(regions) = regions {
        sets.push(format!("regions = ${p}"));
        vals.push(regions.into());
        p += 1;
    }
    if let Some(locales) = locales {
        sets.push(format!("locales = ${p}"));
        vals.push(locales.into());
        p += 1;
    }
    if let Some(config) = config {
        sets.push(format!("config = ${p}"));
        vals.push(config.into());
        p += 1;
    }

    let updated = if sets.is_empty() {
        MountRow::find_by_statement(stmt(
            format!("SELECT {MOUNT_COLUMNS} FROM sv_mounts WHERE workspace_id = $1 AND space_id = $2 AND id = $3"),
            vec![workspace_id.into(), space_id.into(), mount_id.into()],
        ))
        .one(tx)
        .await?
        .ok_or_else(|| ApiError::not_found("mount not found"))?
    } else {
        sets.push("updated_at = now()".to_string());
        vals.push(workspace_id.into());
        let ws_idx = p;
        vals.push(space_id.into());
        let sp_idx = p + 1;
        vals.push(mount_id.into());
        let id_idx = p + 2;
        MountRow::find_by_statement(stmt(
            format!(
                "UPDATE sv_mounts SET {} \
                 WHERE workspace_id = ${ws_idx} AND space_id = ${sp_idx} AND id = ${id_idx} \
                 RETURNING {MOUNT_COLUMNS}",
                sets.join(", ")
            ),
            vals,
        ))
        .one(tx)
        .await?
        .ok_or_else(|| ApiError::not_found("mount not found"))?
    };

    locks.commit().await?;
    Ok(MountResponse::from(updated))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts/{mount_id}`
///
/// Detaches ONLY the `sv_mounts` row (never destroys the underlying resource). Refuses with `409`
/// when detaching an `owned` target mount still referenced by `linked` mounts in other spaces.
pub async fn delete_mount(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    space_id: Uuid,
    mount_id: Uuid,
) -> Result<JsonValue, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Write)?;
    }
    let bot_id = bot.map(|ctx| ctx.bot_id);

    let locks = locks::begin(&state.db, workspace_id, WsMode::Guard).await?;
    let (locks, _role) = locks.writer(claims, bot, WriterScope::Workspace).await?;
    let locks = locks.spaces(&[space_id]).await?;
    let tx = locks.tx();

    let space = load_space(tx, workspace_id, space_id).await?;
    ensure_space_bot_level(tx, bot_id, space.id, space.is_system_root, BotLevel::Write).await?;

    let mount = MountRow::find_by_statement(stmt(
        format!("SELECT {MOUNT_COLUMNS} FROM sv_mounts WHERE workspace_id = $1 AND space_id = $2 AND id = $3"),
        vec![workspace_id.into(), space_id.into(), mount_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(|| ApiError::not_found("mount not found"))?;

    if mount.mount_mode == MountMode::Owned.as_str()
        && let Some(target_id) = mount.target_id
    {
        let referencing = SpaceRefRow::find_by_statement(stmt(
            "SELECT DISTINCT s.id, s.name, s.slug \
             FROM sv_mounts m \
             JOIN sv_spaces s ON s.id = m.space_id \
             WHERE m.workspace_id = $1 \
               AND m.module_kind = $2 \
               AND m.target_id = $3 \
               AND m.mount_mode = 'linked' \
               AND m.id <> $4 \
             ORDER BY s.name ASC, s.id ASC",
            vec![
                workspace_id.into(),
                mount.module_kind.clone().into(),
                target_id.into(),
                mount.id.into(),
            ],
        ))
        .all(tx)
        .await?;

        if !referencing.is_empty() {
            let refs: Vec<JsonValue> = referencing
                .into_iter()
                .map(|r| json!({ "id": r.id, "name": r.name, "slug": r.slug }))
                .collect();
            return Err(ApiError::conflict_coded(
                "mount_target_linked",
                "cannot detach owned mount while other spaces link to this resource",
                Some(json!({ "referencing_spaces": refs })),
            ));
        }
    }

    tx.execute(stmt(
        "DELETE FROM sv_mounts WHERE workspace_id = $1 AND space_id = $2 AND id = $3",
        vec![workspace_id.into(), space_id.into(), mount_id.into()],
    ))
    .await?;

    locks.commit().await?;
    Ok(json!({ "deleted": true, "id": mount_id }))
}

struct ScaffoldContext<'a> {
    workspace_id: Uuid,
    actor_id: Uuid,
    region_code: &'a str,
    default_locale: Option<&'a str>,
    mount_regions: Vec<String>,
    mount_locales: Vec<String>,
}

async fn scaffold_preset_nodes(
    tx: &impl ConnectionTrait,
    ctx: &ScaffoldContext<'_>,
    parent_id: Uuid,
    parent_path: &[Uuid],
    parent_depth: i16,
    specs: &[PresetSpaceSpec],
    spaces_out: &mut Vec<SpaceResponse>,
    mounts_out: &mut Vec<MountResponse>,
) -> Result<(), ApiError> {
    for (idx, spec) in specs.iter().enumerate() {
        let space_id = Uuid::new_v4();
        let depth = parent_depth.saturating_add(1);
        if depth > MAX_SPACE_DEPTH {
            return Err(ApiError::bad_request_coded(
                "space_depth_exceeded",
                format!("preset exceeds maximum space depth of {MAX_SPACE_DEPTH}"),
            ));
        }

        let slug = resolve_unique_slug(tx, ctx.workspace_id, spec.slug, space_id).await?;
        insert_backing_project(tx, ctx.workspace_id, space_id, spec.name, ctx.actor_id).await?;

        let mut path = parent_path.to_vec();
        path.push(space_id);
        let position = i32::try_from(idx).unwrap_or(0);

        let row = SpaceRow::find_by_statement(stmt(
            format!(
                "INSERT INTO sv_spaces (\
                    id, workspace_id, parent_id, path, depth, node_kind, slug, name, icon, \
                    inherit_acl, is_system_root, region_code, default_locale, position, properties\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, true, false, $10, $11, $12, '{{}}'::jsonb) \
                 RETURNING {SPACE_COLUMNS}"
            ),
            vec![
                space_id.into(),
                ctx.workspace_id.into(),
                parent_id.into(),
                path.clone().into(),
                depth.into(),
                spec.node_kind.as_str().into(),
                slug.into(),
                spec.name.into(),
                spec.icon.into(),
                ctx.region_code.into(),
                ctx.default_locale.map(str::to_string).into(),
                position.into(),
            ],
        ))
        .one(tx)
        .await?
        .ok_or(ApiError::Internal)?;

        for (midx, module_kind) in spec.modules.iter().copied().enumerate() {
            let mpos = i32::try_from(midx).unwrap_or(0);
            let mount = insert_mount_row(
                tx,
                NewMountInput {
                    workspace_id: ctx.workspace_id,
                    space_id,
                    module_kind,
                    target_id: None,
                    mount_mode: MountMode::Owned,
                    position: mpos,
                    enabled: true,
                    regions: ctx.mount_regions.clone(),
                    locales: ctx.mount_locales.clone(),
                    config: json!({}),
                },
            )
            .await?;
            mounts_out.push(MountResponse::from(mount));
        }

        spaces_out.push(SpaceResponse::from(row));

        if !spec.children.is_empty() {
            Box::pin(scaffold_preset_nodes(
                tx,
                ctx,
                space_id,
                &path,
                depth,
                spec.children,
                spaces_out,
                mounts_out,
            ))
            .await?;
        }
    }
    Ok(())
}

/// `POST /api/v1/workspaces/{workspace_id}/spaces/apply-preset`
pub async fn apply_preset(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    req: ApplyPresetRequest,
) -> Result<ApplyPresetResponse, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Write)?;
    }

    let preset = PresetKind::parse(&req.preset)?;
    let region_code = match req.region_code.as_deref() {
        Some(raw) => validate_region_code(raw)?,
        None => "global".to_string(),
    };
    let default_locale = match req.default_locale.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(validate_locale(raw)?),
        None => default_locale_for_region(&region_code).map(str::to_string),
    };
    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, _role) = locks.writer(claims, bot, WriterScope::Workspace).await?;
    let root = ensure_workspace_root(locks.tx(), workspace_id).await?;
    let locks = locks.spaces(&[root.id]).await?;
    let tx = locks.tx();

    let ctx = ScaffoldContext {
        workspace_id,
        actor_id,
        region_code: &region_code,
        default_locale: default_locale.as_deref(),
        mount_regions: vec![region_code.clone()],
        mount_locales: default_locale.clone().into_iter().collect(),
    };

    let mut spaces = Vec::new();
    let mut mounts = Vec::new();
    scaffold_preset_nodes(
        tx,
        &ctx,
        root.id,
        &root.path,
        root.depth,
        specs_for_preset(preset),
        &mut spaces,
        &mut mounts,
    )
    .await?;

    locks.commit().await?;
    Ok(ApplyPresetResponse {
        preset: preset.as_str().to_string(),
        spaces,
        mounts,
    })
}

/// `GET /api/v1/workspaces/{workspace_id}/links`
pub async fn list_links(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    query: ListSpaceLinksQuery,
) -> Result<LinksListResponse, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Read)?;
    }
    let _ = require_workspace_access_from_auth(state, claims, bot, workspace_id)
        .await
        .map_err(|_| ApiError::not_found("workspace not found"))?;

    let source_kind = query
        .source_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(LinkEntityKind::parse)
        .transpose()?;
    let target_kind = query
        .target_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(LinkEntityKind::parse)
        .transpose()?;
    let entity_kind = query
        .entity_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(LinkEntityKind::parse)
        .transpose()?;
    let relation_type = query
        .relation_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_relation_type)
        .transpose()?;
    let limit = query.limit.unwrap_or(100).clamp(1, 500);

    let mut clauses = vec!["workspace_id = $1".to_string()];
    let mut vals: Vec<sea_orm::Value> = vec![workspace_id.into()];
    let mut p = 2usize;

    if let Some(kind) = source_kind {
        clauses.push(format!("source_kind = ${p}"));
        vals.push(kind.as_str().into());
        p += 1;
    }
    if let Some(sid) = query.source_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push(format!("source_id = ${p}"));
        vals.push(sid.to_string().into());
        p += 1;
    }
    if let Some(kind) = target_kind {
        clauses.push(format!("target_kind = ${p}"));
        vals.push(kind.as_str().into());
        p += 1;
    }
    if let Some(tid) = query.target_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push(format!("target_id = ${p}"));
        vals.push(tid.to_string().into());
        p += 1;
    }
    if let (Some(ek), Some(eid)) = (
        entity_kind,
        query.entity_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        let kind_idx = p;
        let id_idx = p + 1;
        clauses.push(format!(
            "((source_kind = ${kind_idx} AND source_id = ${id_idx}) OR (target_kind = ${kind_idx} AND target_id = ${id_idx}))"
        ));
        vals.push(ek.as_str().into());
        vals.push(eid.to_string().into());
        p += 2;
    } else if let Some(ek) = entity_kind {
        clauses.push(format!("(source_kind = ${p} OR target_kind = ${p})"));
        vals.push(ek.as_str().into());
        p += 1;
    } else if let Some(eid) = query.entity_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push(format!("(source_id = ${p} OR target_id = ${p})"));
        vals.push(eid.to_string().into());
        p += 1;
    }
    if let Some(space_id) = query.space_id {
        clauses.push(format!("(source_space_id = ${p} OR target_space_id = ${p})"));
        vals.push(space_id.into());
        p += 1;
    }
    if let Some(rel) = relation_type {
        clauses.push(format!("relation_type = ${p}"));
        vals.push(rel.into());
        p += 1;
    }

    vals.push(limit.into());
    let mut links = LinkRow::find_by_statement(stmt(
        format!(
            "SELECT {LINK_COLUMNS} FROM sv_links WHERE {} \
             ORDER BY created_at DESC, id DESC LIMIT ${p}",
            clauses.join(" AND ")
        ),
        vals,
    ))
    .all(&state.db)
    .await?;

    let bot_id = bot.map(|ctx| ctx.bot_id);
    if let ProjectFilter::Only(allowed) = caller_projects(&state.db, bot_id).await? {
        let allowed_set: HashSet<Uuid> = allowed.into_iter().collect();
        links.retain(|link| {
            let src_ok = link.source_space_id.is_none_or(|id| allowed_set.contains(&id));
            let dst_ok = link.target_space_id.is_none_or(|id| allowed_set.contains(&id));
            let touches_allowed = link.source_space_id.is_some_and(|id| allowed_set.contains(&id))
                || link.target_space_id.is_some_and(|id| allowed_set.contains(&id));
            src_ok && dst_ok && touches_allowed
        });
    }

    Ok(LinksListResponse {
        links: links.into_iter().map(LinkResponse::from).collect(),
    })
}

async fn resolve_link_endpoint_space_id(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    kind: LinkEntityKind,
    entity_id: &str,
    provided_space_id: Option<Uuid>,
) -> Result<Option<Uuid>, ApiError> {
    if kind == LinkEntityKind::Space {
        let parsed = Uuid::parse_str(entity_id).map_err(|_| {
            ApiError::bad_request_coded("link_entity_id_invalid", "space entity id must be a valid UUID")
        })?;
        if let Some(provided) = provided_space_id
            && provided != parsed
        {
            return Err(ApiError::bad_request_coded(
                "link_space_mismatch",
                "space_id must match the linked space entity id",
            ));
        }
        return Ok(Some(parsed));
    }

    if let Some(provided) = provided_space_id {
        return Ok(Some(provided));
    }

    if matches!(kind, LinkEntityKind::External | LinkEntityKind::Proposal) {
        return Ok(None);
    }

    let parsed = Uuid::parse_str(entity_id)
        .map_err(|_| ApiError::bad_request_coded("link_entity_id_invalid", "entity id must be a valid UUID"))?;
    let sql = match kind {
        LinkEntityKind::WorkItem => {
            "SELECT w.project_id AS space_id FROM work_items w JOIN projects p ON p.id = w.project_id \
             WHERE p.workspace_id = $1 AND w.id = $2"
        }
        LinkEntityKind::Form => "SELECT project_id AS space_id FROM project_forms WHERE workspace_id = $1 AND id = $2",
        LinkEntityKind::FormRecord => {
            "SELECT f.project_id AS space_id FROM form_records r JOIN project_forms f ON f.id = r.form_id \
             WHERE f.workspace_id = $1 AND r.id = $2"
        }
        LinkEntityKind::FlowPage => {
            "SELECT project_id AS space_id FROM flow_objects WHERE workspace_id = $1 AND id = $2 AND project_id IS NOT NULL"
        }
        LinkEntityKind::Site => "SELECT project_id AS space_id FROM sites WHERE workspace_id = $1 AND id = $2",
        LinkEntityKind::Alert => {
            "SELECT a.project_id AS space_id FROM inbound_alerts a JOIN projects p ON p.id = a.project_id \
             WHERE p.workspace_id = $1 AND a.id = $2"
        }
        LinkEntityKind::Installation => {
            "SELECT project_id AS space_id FROM installations WHERE workspace_id = $1 AND id = $2 AND project_id IS NOT NULL"
        }
        LinkEntityKind::Space | LinkEntityKind::External | LinkEntityKind::Proposal => return Ok(None),
    };

    let row = SpaceIdRow::find_by_statement(stmt(sql, vec![workspace_id.into(), parsed.into()]))
        .one(db)
        .await?;
    Ok(row.map(|r| r.space_id))
}

/// `POST /api/v1/workspaces/{workspace_id}/links`
pub async fn create_link(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    req: CreateSpaceLinkRequest,
) -> Result<LinkResponse, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Write)?;
    }

    let source_kind = LinkEntityKind::parse(&req.source_kind)?;
    let target_kind = LinkEntityKind::parse(&req.target_kind)?;
    let source_id = validate_link_entity_id(source_kind, &req.source_id, "source_id")?;
    let target_id = validate_link_entity_id(target_kind, &req.target_id, "target_id")?;
    if source_kind == target_kind && source_id == target_id {
        return Err(ApiError::bad_request_coded(
            "link_self_reference",
            "cannot link an entity to itself",
        ));
    }
    let relation_type = validate_relation_type(&req.relation_type)?;
    let metadata = validate_json_object(req.metadata.unwrap_or_else(|| json!({})), "metadata")?;

    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;
    let bot_id = bot.map(|ctx| ctx.bot_id);

    let source_space_id =
        resolve_link_endpoint_space_id(&state.db, workspace_id, source_kind, &source_id, req.source_space_id).await?;
    let target_space_id =
        resolve_link_endpoint_space_id(&state.db, workspace_id, target_kind, &target_id, req.target_space_id).await?;

    let mut lock_ids = Vec::new();
    if let Some(sid) = source_space_id {
        lock_ids.push(sid);
    }
    if let Some(tid) = target_space_id {
        lock_ids.push(tid);
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Guard).await?;
    let (locks, _role) = locks.writer(claims, bot, WriterScope::Workspace).await?;
    let locks = locks.spaces(&lock_ids).await?;
    let tx = locks.tx();

    if let Some(sid) = source_space_id {
        let src_space = load_space(tx, workspace_id, sid).await?;
        ensure_space_bot_level(tx, bot_id, src_space.id, src_space.is_system_root, BotLevel::Write).await?;
    }
    if let Some(tid) = target_space_id {
        let dst_space = load_space(tx, workspace_id, tid).await?;
        ensure_space_bot_level(tx, bot_id, dst_space.id, dst_space.is_system_root, BotLevel::Write).await?;
    }

    let link_id = Uuid::new_v4();
    let result = LinkRow::find_by_statement(stmt(
        format!(
            "INSERT INTO sv_links (\
                id, workspace_id, source_kind, source_id, source_space_id, \
                target_kind, target_id, target_space_id, relation_type, metadata, created_by\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
             RETURNING {LINK_COLUMNS}"
        ),
        vec![
            link_id.into(),
            workspace_id.into(),
            source_kind.as_str().into(),
            source_id.into(),
            source_space_id.into(),
            target_kind.as_str().into(),
            target_id.into(),
            target_space_id.into(),
            relation_type.into(),
            metadata.into(),
            actor_id.into(),
        ],
    ))
    .one(tx)
    .await;

    let link = match result {
        Ok(Some(row)) => row,
        Ok(None) => return Err(ApiError::Internal),
        Err(err) if is_unique_violation(&err) => {
            return Err(ApiError::conflict_coded(
                "link_already_exists",
                "an identical link already exists in this workspace",
                None,
            ));
        }
        Err(err) => return Err(ApiError::Database(err)),
    };

    locks.commit().await?;
    Ok(LinkResponse::from(link))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/links/{link_id}`
pub async fn delete_link(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
    link_id: Uuid,
) -> Result<JsonValue, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Write)?;
    }
    let bot_id = bot.map(|ctx| ctx.bot_id);

    let existing = LinkRow::find_by_statement(stmt(
        format!("SELECT {LINK_COLUMNS} FROM sv_links WHERE workspace_id = $1 AND id = $2"),
        vec![workspace_id.into(), link_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("link not found"))?;

    let mut lock_ids = Vec::new();
    if let Some(sid) = existing.source_space_id {
        lock_ids.push(sid);
    }
    if let Some(tid) = existing.target_space_id {
        lock_ids.push(tid);
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Guard).await?;
    let (locks, _role) = locks.writer(claims, bot, WriterScope::Workspace).await?;
    let locks = locks.spaces(&lock_ids).await?;
    let tx = locks.tx();

    let link = LinkRow::find_by_statement(stmt(
        format!("SELECT {LINK_COLUMNS} FROM sv_links WHERE workspace_id = $1 AND id = $2"),
        vec![workspace_id.into(), link_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(|| ApiError::not_found("link not found"))?;

    if let Some(sid) = link.source_space_id {
        let src_space = load_space(tx, workspace_id, sid).await?;
        ensure_space_bot_level(tx, bot_id, src_space.id, src_space.is_system_root, BotLevel::Write).await?;
    }
    if let Some(tid) = link.target_space_id {
        let dst_space = load_space(tx, workspace_id, tid).await?;
        ensure_space_bot_level(tx, bot_id, dst_space.id, dst_space.is_system_root, BotLevel::Write).await?;
    }

    tx.execute(stmt(
        "DELETE FROM sv_links WHERE workspace_id = $1 AND id = $2",
        vec![workspace_id.into(), link_id.into()],
    ))
    .await?;

    locks.commit().await?;
    Ok(json!({ "deleted": true, "id": link_id }))
}
