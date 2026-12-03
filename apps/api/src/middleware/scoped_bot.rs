//! What the token of a scoped bot may reach.
//!
//! Two kinds of bot are scoped. A runner bot (it has a `bot_runners` row, made by a project bot
//! connection) holds a token that lives on a host running command-line agents over issue text: it
//! may write in the projects where it has an enabled connection and reach nothing else. A
//! project-scoped bot (`workspace_bots.project_scope = 'projects'`) holds a level per project, from
//! `bot_project_grants`, and a default level for every other project. Every route is classified in
//! the catalogue ([`bot_class`](crate::catalogue::bot_class), derived from the entry of the route), and a request is allowed only by its
//! class and the bot's level in the project it targets.
//!
//! * `NoProject`: the route names no project and its handler limits the bot to what it owns (the
//!   task protocol, whose handlers require the bot to be the task's participant, and catalogues);
//! * `Project(find)`: the route's target resolves to a project, found the way the permission layer
//!   finds it for that route family (the project in the path, an issue, a form, a record, a Flow
//!   object, a proposal, ...); allowed only when the bot's level in that project reaches the level
//!   the request needs (`read` for a safe method, `comment` for a route flagged as a comment route,
//!   `write` for any other), refused when the target is missing, unresolvable or in another
//!   workspace. A runner bot is at `write` in a project with an enabled connection and at nothing
//!   elsewhere; a project-scoped bot is at its grant, else its default level;
//! * `Own`: the resource belongs to the bot itself (its notifications, its uploads, its personal
//!   Flow space, a proposal it authored that no project claims yet); the handler filters by the
//!   caller;
//! * `Admin`: workspace administration (members, roles, bots, tokens, webhooks, connections and
//!   execution settings, workspace settings, project creation and deletion, alert sources and
//!   rules, ...): refused;
//! * `Filtered`: a safe read whose handler enforces visibility, such as a list limited to
//!   [`readable_projects`] or a download authorized against the object's owner;
//! * `Refused`: everything else that spans projects or belongs to none (workspace-wide listings,
//!   workspace-scoped Flow, trust scores, ...): refused, except that a project-scoped bot whose
//!   default level is at least `read` may make safe requests to them.
//!
//! The middleware resolves one target per route. A handler that touches another object, project or
//! form (a move destination, a copy source, a reference target, a conversion target, the far end of a
//! relation) calls [`ensure_bot_level`] for it, which holds a scoped bot to its level in that
//! object's project as well; the test `every_id_of_a_bot_reachable_body_is_accounted_for` fails
//! until each id of a request body is the resolved target, checked, or exempt with a reason.
//!
//! A route that is not in the table is refused, so a new route is closed to a scoped bot until it
//! is classified on purpose; the boot check of the catalogue refuses to start the API until then. All
//! refusals answer one 403 that does not say which part failed. A bot that is neither a runner bot
//! nor project-scoped is not touched.
use axum::{
    body::Body,
    extract::{FromRequestParts, MatchedPath, RawPathParams},
    http::request::Parts,
};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use uuid::Uuid;

use crate::catalogue::{Find, bot_class};
use crate::error::ApiError;
use crate::oauth::delegated::parse_identifier;
use crate::services::ai_task_service::runner_bot_block;

/// What a route is to a scoped bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    NoProject,
    Project(Find),
    Own,
    Admin,
    /// Safe methods only; the handler limits the rows to the projects the bot can read.
    Filtered,
    Refused,
}

impl Class {
    /// The name used in documents and test output.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::NoProject => "no project",
            Self::Project(_) => "project-resolved",
            Self::Own => "own resource",
            Self::Admin => "admin",
            Self::Filtered => "filtered",
            Self::Refused => "refused",
        }
    }
}

/// One route a bot can reach, as the catalogue derives it from the entry (`catalogue::bot_routes`).
#[derive(Clone, Copy, Debug)]
pub struct RunnerRoute {
    pub method: &'static str,
    /// The router's matched path template, exactly as registered in the router files.
    pub pattern: &'static str,
    pub class: Class,
    /// The route comments (creates, edits, deletes or resolves a comment): a scoped bot needs the
    /// `comment` level in the project instead of `write`. Only meaningful for unsafe methods.
    pub comment: bool,
}

/// What every refusal says, whether the route is closed, or the bot's level in the project is too low
/// or the project does not exist: it never tells which.
pub const REFUSAL: &str = "this bot may not do this in this project";

/// A scoped bot's level in one project, in increasing order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    None,
    Read,
    Comment,
    Write,
}

impl Level {
    /// The stored name; an unknown name is no access.
    #[must_use]
    pub fn parse(name: &str) -> Self {
        match name {
            "read" => Self::Read,
            "comment" => Self::Comment,
            "write" => Self::Write,
            _ => Self::None,
        }
    }
}

/// How a bot's reach is limited, as the bot authentication loads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotAccess {
    /// Neither a runner bot nor project-scoped: the token's permissions are the only limit.
    Workspace,
    /// A project bot connection made the bot.
    Runner,
    /// Project-scoped: a grant per project, else `default`.
    Projects { default: Level },
}

impl BotAccess {
    /// From the stored columns: a bot with a `bot_runners` row is a runner bot whatever its scope.
    #[must_use]
    pub fn from_row(runner: bool, project_scope: &str, default_level: &str) -> Self {
        if runner {
            Self::Runner
        } else if project_scope == "projects" {
            Self::Projects {
                default: Level::parse(default_level),
            }
        } else {
            Self::Workspace
        }
    }
}

/// The level a request needs: `read` for a safe method, `comment` for a comment route, else `write`.
const fn required_level(safe: bool, comment: bool) -> Level {
    if safe {
        Level::Read
    } else if comment {
        Level::Comment
    } else {
        Level::Write
    }
}

/// The bot's level in `project_id`.
async fn level_in_project(
    db: &impl ConnectionTrait,
    access: BotAccess,
    bot_id: Uuid,
    project_id: Uuid,
) -> Result<Level, ApiError> {
    match access {
        BotAccess::Workspace => Ok(Level::Write),
        BotAccess::Runner => Ok(if runner_bot_block(db, project_id, bot_id).await?.is_none() {
            Level::Write
        } else {
            Level::None
        }),
        BotAccess::Projects { default } => {
            #[derive(FromQueryResult)]
            struct Grant {
                level: String,
            }
            let grant: Option<Grant> = one(
                db,
                "SELECT level FROM bot_project_grants WHERE bot_id = $1 AND project_id = $2",
                vec![bot_id.into(), project_id.into()],
            )
            .await?;
            Ok(grant.map_or(default, |grant| Level::parse(&grant.level)))
        }
    }
}

/// The level of the bot `bot_id` in `project_id`, from its stored access: for a handler that must
/// decide per project what a scoped bot may read beyond the project the route names.
///
/// # Errors
/// A database failure.
pub async fn bot_level_in_project(db: &DatabaseConnection, bot_id: Uuid, project_id: Uuid) -> Result<Level, ApiError> {
    #[derive(FromQueryResult)]
    struct AccessRow {
        runner: bool,
        project_scope: String,
        default_project_level: String,
    }
    let row: Option<AccessRow> = one(
        db,
        "SELECT project_scope, default_project_level, \
                EXISTS (SELECT 1 FROM bot_runners r WHERE r.bot_id = workspace_bots.id) AS runner \
         FROM workspace_bots WHERE id = $1",
        vec![bot_id.into()],
    )
    .await?;
    match row {
        Some(row) => {
            let access = BotAccess::from_row(row.runner, &row.project_scope, &row.default_project_level);
            level_in_project(db, access, bot_id, project_id).await
        }
        None => Ok(Level::None),
    }
}

/// An object, project or form a handler touches beyond the one target the middleware resolved for
/// the route (a move destination, a copy source, a reference target, a conversion target).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Secondary {
    Project(Uuid),
    Form(Uuid),
    FormRecord(Uuid),
    FlowObject(Uuid),
}

/// Refuses the caller unless it holds `needed` in the project that owns `target`.
///
/// For every additional object a handler touches beyond the middleware's single resolved target.
/// `bot_id` is `Some` when the caller is a bot (`None` for a person: no effect). A bot that is
/// neither a runner bot nor project-scoped is not limited. For any other bot the owning project
/// must be in the bot's workspace and the bot's level there must reach `needed`; a Flow object
/// outside any project passes only when it is in the bot's own personal space; a target that does
/// not exist is refused. The refusal is the same 403 the middleware answers.
///
/// # Errors
/// `Forbidden` with [`REFUSAL`], or a database failure.
pub async fn ensure_bot_level(
    db: &impl ConnectionTrait,
    bot_id: Option<Uuid>,
    target: Secondary,
    needed: Level,
) -> Result<(), ApiError> {
    #[derive(FromQueryResult)]
    struct AccessRow {
        workspace_id: Uuid,
        runner: bool,
        project_scope: String,
        default_project_level: String,
    }
    let Some(bot_id) = bot_id else {
        return match crate::extensions::current_cover() {
            Some(cover) => ensure_plugin_cover(db, &cover, target).await,
            None => Ok(()),
        };
    };
    let row: Option<AccessRow> = one(
        db,
        "SELECT workspace_id, project_scope, default_project_level, \
                EXISTS (SELECT 1 FROM bot_runners r WHERE r.bot_id = workspace_bots.id) AS runner \
         FROM workspace_bots WHERE id = $1",
        vec![bot_id.into()],
    )
    .await?;
    let refuse = || ApiError::Forbidden(REFUSAL.to_string());
    let Some(row) = row else {
        return Err(refuse());
    };
    let access = BotAccess::from_row(row.runner, &row.project_scope, &row.default_project_level);
    let check_approval = needed > Level::Read && !crate::middleware::bot_auth::write_approval_cleared();
    let approval_rules = if check_approval {
        let rules = super::write_approval::load_rules(db, bot_id).await?;
        if rules.iter().any(|rule| rule.required) {
            Some(rules)
        } else {
            None
        }
    } else {
        None
    };
    if access == BotAccess::Workspace && approval_rules.is_none() {
        return Ok(());
    }
    let resolved = match target {
        Secondary::Project(id) => project_target(
            one(
                db,
                "SELECT workspace_id, id AS project_id FROM projects WHERE id = $1",
                vec![id.into()],
            )
            .await?,
        ),
        Secondary::Form(id) => project_target(
            one(
                db,
                "SELECT workspace_id, project_id FROM project_forms WHERE id = $1",
                vec![id.into()],
            )
            .await?,
        ),
        Secondary::FormRecord(id) => project_target(
            one(
                db,
                "SELECT f.workspace_id, f.project_id FROM form_records r JOIN project_forms f ON f.id = r.form_id \
                 WHERE r.id = $1",
                vec![id.into()],
            )
            .await?,
        ),
        Secondary::FlowObject(id) => flow_object(db, &id.to_string(), bot_id).await?,
    };
    if access == BotAccess::Workspace {
        if let (
            Some(rules),
            Target::Project {
                workspace_id,
                project_id,
            },
        ) = (&approval_rules, resolved)
            && workspace_id == row.workspace_id
            && super::write_approval::secondary_write_blocked(rules, project_id, false)
        {
            return Err(super::write_approval::unsupported());
        }
        return Ok(());
    }
    match resolved {
        Target::Own => Ok(()),
        Target::Project {
            workspace_id,
            project_id,
        } if workspace_id == row.workspace_id && level_in_project(db, access, bot_id, project_id).await? >= needed => {
            if let Some(rules) = &approval_rules
                && super::write_approval::secondary_write_blocked(rules, project_id, false)
            {
                return Err(super::write_approval::unsupported());
            }
            Ok(())
        }
        _ => Err(refuse()),
    }
}

/// The plugin call's counterpart of the bot check in [`ensure_bot_level`]: the object must lie in the
/// workspace and project the call's grants cover (a form selector: in that form). A personal-space
/// Flow object, an object that does not exist and an object outside any project are refused.
async fn ensure_plugin_cover(
    db: &impl ConnectionTrait,
    cover: &crate::extensions::PluginCover,
    target: Secondary,
) -> Result<(), ApiError> {
    #[derive(FromQueryResult)]
    #[allow(clippy::struct_field_names)] // column names of the query
    struct FormRow {
        workspace_id: Uuid,
        project_id: Option<Uuid>,
        form_id: Uuid,
    }
    let form = |row: Option<FormRow>| row.and_then(|row| Some((row.workspace_id, row.project_id?, Some(row.form_id))));
    let resolved = match target {
        Secondary::Project(id) => match project_target(
            one(
                db,
                "SELECT workspace_id, id AS project_id FROM projects WHERE id = $1",
                vec![id.into()],
            )
            .await?,
        ) {
            Target::Project {
                workspace_id,
                project_id,
            } => Some((workspace_id, project_id, None)),
            _ => None,
        },
        Secondary::Form(id) => form(
            one(
                db,
                "SELECT workspace_id, project_id, id AS form_id FROM project_forms WHERE id = $1",
                vec![id.into()],
            )
            .await?,
        ),
        Secondary::FormRecord(id) => form(
            one(
                db,
                "SELECT f.workspace_id, f.project_id, f.id AS form_id FROM form_records r \
                 JOIN project_forms f ON f.id = r.form_id WHERE r.id = $1",
                vec![id.into()],
            )
            .await?,
        ),
        // The nil id owns no personal space: only project objects resolve.
        Secondary::FlowObject(id) => match flow_object(db, &id.to_string(), Uuid::nil()).await? {
            Target::Project {
                workspace_id,
                project_id,
            } => Some((workspace_id, project_id, None)),
            _ => None,
        },
    };
    match resolved {
        Some((workspace_id, project_id, form_id)) if cover.allows(workspace_id, project_id, form_id) => Ok(()),
        _ => Err(ApiError::Forbidden(REFUSAL.to_string())),
    }
}

/// The projects a handler of a `Filtered` route may show to a caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectFilter {
    /// No limit beyond the caller's workspace: a bot that is neither a runner bot nor project-scoped.
    All,
    /// Only these projects.
    Only(Vec<Uuid>),
}

impl ProjectFilter {
    /// The ids to bind as `ANY($n)`, `None` when there is no limit.
    #[must_use]
    pub fn ids(&self) -> Option<Vec<Uuid>> {
        match self {
            Self::All => None,
            Self::Only(ids) => Some(ids.clone()),
        }
    }

    /// Whether `project_id` may be shown.
    #[must_use]
    pub fn allows(&self, project_id: Uuid) -> bool {
        match self {
            Self::All => true,
            Self::Only(ids) => ids.contains(&project_id),
        }
    }
}

/// The projects the bot `bot_id` can read, from its stored access.
///
/// A runner bot reads the projects where it has an enabled connection; a project-scoped bot reads the projects whose grant, else its
/// default level, is at least `read`; any other bot is not limited.
///
/// # Errors
/// A database failure.
pub async fn readable_projects(db: &impl ConnectionTrait, bot_id: Uuid) -> Result<ProjectFilter, ApiError> {
    #[derive(FromQueryResult)]
    struct AccessRow {
        runner: bool,
        project_scope: String,
    }
    #[derive(FromQueryResult)]
    struct Id {
        id: Uuid,
    }
    let row: Option<AccessRow> = one(
        db,
        "SELECT project_scope, \
                EXISTS (SELECT 1 FROM bot_runners r WHERE r.bot_id = workspace_bots.id) AS runner \
         FROM workspace_bots WHERE id = $1",
        vec![bot_id.into()],
    )
    .await?;
    let Some(row) = row else {
        return Ok(ProjectFilter::Only(Vec::new()));
    };
    let sql = if row.runner {
        "SELECT project_id AS id FROM project_bot_connections WHERE bot_id = $1 AND enabled"
    } else if row.project_scope == "projects" {
        "SELECT p.id FROM projects p JOIN workspace_bots b ON b.workspace_id = p.workspace_id \
         WHERE b.id = $1 AND COALESCE( \
               (SELECT g.level FROM bot_project_grants g WHERE g.bot_id = b.id AND g.project_id = p.id), \
               b.default_project_level) IN ('read', 'comment', 'write')"
    } else {
        return Ok(ProjectFilter::All);
    };
    let ids = Id::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        vec![bot_id.into()],
    ))
    .all(db)
    .await
    .map_err(ApiError::internal_database_failure)?;
    Ok(ProjectFilter::Only(ids.into_iter().map(|row| row.id).collect()))
}

/// The projects a handler may show the caller of the request: a bot's readable projects, a plugin
/// call's covered projects, and everything for a person. `bot_id` is `Some` for a bot caller.
///
/// # Errors
/// A database failure.
pub async fn caller_projects(db: &impl ConnectionTrait, bot_id: Option<Uuid>) -> Result<ProjectFilter, ApiError> {
    match bot_id {
        Some(bot_id) => readable_projects(db, bot_id).await,
        None => match crate::extensions::current_cover() {
            None => Ok(ProjectFilter::All),
            Some(cover) => plugin_projects(db, &cover).await,
        },
    }
}

/// The projects a plugin call's cover reaches, always inside the installation's workspace: "all
/// projects" means all projects of that workspace, never the other workspaces of the user.
async fn plugin_projects(
    db: &impl ConnectionTrait,
    cover: &crate::extensions::PluginCover,
) -> Result<ProjectFilter, ApiError> {
    #[derive(FromQueryResult)]
    struct Id {
        id: Uuid,
    }
    let in_workspace = Id::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id FROM projects WHERE workspace_id = $1",
        vec![cover.workspace_id().into()],
    ))
    .all(db)
    .await
    .map_err(ApiError::internal_database_failure)?
    .into_iter()
    .map(|row| row.id);
    Ok(ProjectFilter::Only(match cover.projects() {
        ProjectFilter::All => in_workspace.collect(),
        ProjectFilter::Only(ids) => in_workspace.filter(|id| ids.contains(id)).collect(),
    }))
}

/// The largest body read to find the project of a request that names it there.
const MAX_BODY_FOR_TARGET: usize = 2 * 1024 * 1024;

/// What a target resolved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Project {
        workspace_id: Uuid,
        project_id: Uuid,
    },
    /// The bot's own resource that belongs to no project.
    Own,
    /// No such target, or one that belongs to neither a project nor the bot.
    None,
}

#[derive(FromQueryResult)]
struct Author {
    author_id: String,
}

#[derive(Debug, FromQueryResult)]
struct ProjectRow {
    workspace_id: Uuid,
    project_id: Option<Uuid>,
}

#[derive(Debug, FromQueryResult)]
#[allow(clippy::struct_field_names, reason = "the columns of the query")]
struct FlowObjectRow {
    workspace_id: Option<Uuid>,
    project_id: Option<Uuid>,
    owner_user_id: Option<Uuid>,
}

fn param<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

#[allow(
    clippy::needless_pass_by_value,
    clippy::missing_const_for_fn,
    reason = "called with a fresh query result"
)]
fn project_target(row: Option<ProjectRow>) -> Target {
    match row {
        Some(ProjectRow {
            workspace_id,
            project_id: Some(project_id),
        }) => Target::Project {
            workspace_id,
            project_id,
        },
        _ => Target::None,
    }
}

#[derive(FromQueryResult)]
struct Present {
    #[allow(dead_code, reason = "only whether the row exists matters")]
    present: i32,
}

async fn one<T: FromQueryResult>(
    db: &impl ConnectionTrait,
    sql: &str,
    values: Vec<sea_orm::Value>,
) -> Result<Option<T>, ApiError> {
    T::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .one(db)
        .await
        .map_err(ApiError::internal_database_failure)
}

async fn flow_object(db: &impl ConnectionTrait, object_id: &str, bot_id: Uuid) -> Result<Target, ApiError> {
    let row: Option<FlowObjectRow> = one(
        db,
        "SELECT o.workspace_id, o.project_id, s.owner_user_id \
         FROM flow_objects o JOIN flow_scopes s ON s.id = o.scope_id WHERE o.id::text = $1",
        vec![object_id.to_string().into()],
    )
    .await?;
    Ok(match row {
        Some(FlowObjectRow {
            workspace_id: Some(workspace_id),
            project_id: Some(project_id),
            ..
        }) => Target::Project {
            workspace_id,
            project_id,
        },
        Some(FlowObjectRow {
            project_id: None,
            owner_user_id: Some(owner),
            ..
        }) if owner == bot_id => Target::Own,
        _ => Target::None,
    })
}

async fn flow_scope(db: &DatabaseConnection, scope_id: &str, bot_id: Uuid) -> Result<Target, ApiError> {
    #[derive(FromQueryResult)]
    struct Owner {
        owner_user_id: Option<Uuid>,
    }
    let row: Option<Owner> = one(
        db,
        "SELECT owner_user_id FROM flow_scopes WHERE id::text = $1",
        vec![scope_id.to_string().into()],
    )
    .await?;
    Ok(if row.and_then(|row| row.owner_user_id) == Some(bot_id) {
        Target::Own
    } else {
        Target::None
    })
}

async fn proposal(db: &DatabaseConnection, proposal_id: &str, bot_id: Uuid) -> Result<Target, ApiError> {
    #[derive(FromQueryResult)]
    struct Linked {
        workspace_id: Uuid,
        project_id: Uuid,
    }
    let linked = Linked::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT DISTINCT p.workspace_id, wi.project_id \
         FROM proposal_issue_links pil JOIN work_items wi ON wi.id = pil.issue_id \
         JOIN projects p ON p.id = wi.project_id WHERE pil.proposal_id = $1",
        vec![proposal_id.to_string().into()],
    ))
    .all(db)
    .await
    .map_err(ApiError::internal_database_failure)?;
    if let [only] = linked.as_slice() {
        return Ok(Target::Project {
            workspace_id: only.workspace_id,
            project_id: only.project_id,
        });
    }
    if !linked.is_empty() {
        return Ok(Target::None);
    }
    let author: Option<Author> = one(
        db,
        "SELECT author_id FROM proposals WHERE id = $1",
        vec![proposal_id.to_string().into()],
    )
    .await?;
    Ok(if author.is_some_and(|row| row.author_id == bot_id.to_string()) {
        Target::Own
    } else {
        Target::None
    })
}

/// Finds the target of a request.
pub async fn resolve(
    db: &DatabaseConnection,
    find: Find,
    params: &[(String, String)],
    query: Option<&str>,
    body: Option<&serde_json::Value>,
    bot_id: Uuid,
    workspace_id: Uuid,
) -> Result<Target, ApiError> {
    let Some(first) = (match find {
        Find::Project(name)
        | Find::Issue(name)
        | Find::IssueIdentifier(name)
        | Find::Comment(name)
        | Find::Table(_, name)
        | Find::Proposal(name)
        | Find::ProposalComment(name)
        | Find::Decision(name)
        | Find::FlowObject(name)
        | Find::FlowScope(name)
        | Find::FlowVia(_, _, _, name) => param(params, name).map(str::to_owned),
        Find::Query(name) => query_value(query, name),
        Find::Body | Find::Conversion => Some(String::new()),
    }) else {
        return Ok(Target::None);
    };
    match find {
        Find::Project(_) => Ok(project_target(
            one(
                db,
                "SELECT workspace_id, id AS project_id FROM projects WHERE id::text = $1",
                vec![first.into()],
            )
            .await?,
        )),
        Find::Query(_) => {
            // The same row, found by the query value.
            Ok(project_target(
                one(
                    db,
                    "SELECT workspace_id, id AS project_id FROM projects WHERE id::text = $1",
                    vec![first.into()],
                )
                .await?,
            ))
        }
        Find::Issue(_) => Ok(project_target(
            one(
                db,
                "SELECT p.workspace_id, w.project_id FROM work_items w JOIN projects p ON p.id = w.project_id \
                 WHERE w.id::text = $1",
                vec![first.into()],
            )
            .await?,
        )),
        Find::IssueIdentifier(_) => {
            let Some((prefix, sequence)) = parse_identifier(&first) else {
                return Ok(Target::None);
            };
            Ok(project_target(
                one(
                    db,
                    "SELECT p.workspace_id, wi.project_id FROM work_items wi JOIN projects p ON p.id = wi.project_id \
                     WHERE p.workspace_id = $1 AND UPPER(p.key) = UPPER($2) AND wi.sequence_number = $3",
                    vec![workspace_id.into(), prefix.to_string().into(), sequence.into()],
                )
                .await?,
            ))
        }
        Find::Comment(_) => Ok(project_target(
            one(
                db,
                "SELECT p.workspace_id, w.project_id FROM comments c JOIN work_items w ON w.id = c.work_item_id \
                 JOIN projects p ON p.id = w.project_id WHERE c.id::text = $1",
                vec![first.into()],
            )
            .await?,
        )),
        // A held write of this bot that belongs to no project is the bot's own: it can read it (and
        // so follow its approval) whatever project levels it holds. Everyone else's view is the
        // draft handler's.
        Find::Table("artefact_drafts", _)
            if one::<Present>(
                db,
                "SELECT 1 AS present FROM artefact_drafts WHERE id::text = $1 AND project_id IS NULL \
                 AND kind = 'bot_write' AND author_kind = 'bot' AND author_id = $2",
                vec![first.clone().into(), bot_id.into()],
            )
            .await?
            .is_some() =>
        {
            Ok(Target::Own)
        }
        Find::Table(table, _) => Ok(project_target(
            one(
                db,
                &format!(
                    "SELECT p.workspace_id, p.id AS project_id FROM {table} x JOIN projects p ON p.id = x.project_id \
                     WHERE x.id::text = $1"
                ),
                vec![first.into()],
            )
            .await?,
        )),
        Find::Proposal(_) => proposal(db, &first, bot_id).await,
        Find::ProposalComment(_) => {
            #[derive(FromQueryResult)]
            struct Owner {
                proposal_id: String,
            }
            let row: Option<Owner> = one(
                db,
                "SELECT proposal_id FROM proposal_comments WHERE id::text = $1",
                vec![first.into()],
            )
            .await?;
            match row {
                Some(row) => proposal(db, &row.proposal_id, bot_id).await,
                None => Ok(Target::None),
            }
        }
        Find::Decision(_) => {
            #[derive(FromQueryResult)]
            struct Owner {
                proposal_id: String,
            }
            let row: Option<Owner> = one(
                db,
                "SELECT proposal_id FROM decisions WHERE id::text = $1",
                vec![first.into()],
            )
            .await?;
            match row {
                Some(row) => proposal(db, &row.proposal_id, bot_id).await,
                None => Ok(Target::None),
            }
        }
        Find::FlowObject(_) => flow_object(db, &first, bot_id).await,
        Find::FlowScope(_) => flow_scope(db, &first, bot_id).await,
        Find::FlowVia(table, id_col, object_col, _) => {
            #[derive(FromQueryResult)]
            struct Object {
                object_id: Option<Uuid>,
            }
            let row: Option<Object> = one(
                db,
                &format!("SELECT {object_col} AS object_id FROM {table} WHERE {id_col}::text = $1"),
                vec![first.into()],
            )
            .await?;
            match row.and_then(|row| row.object_id) {
                Some(object) => flow_object(db, &object.to_string(), bot_id).await,
                None => Ok(Target::None),
            }
        }
        Find::Body => {
            let field = |name: &str| body.and_then(|body| body.get(name)).and_then(serde_json::Value::as_str);
            if let Some(project) = field("project_id") {
                return Ok(project_target(
                    one(
                        db,
                        "SELECT workspace_id, id AS project_id FROM projects WHERE id::text = $1",
                        vec![project.to_string().into()],
                    )
                    .await?,
                ));
            }
            if let Some(parent) = field("parent_object_id") {
                return flow_object(db, parent, bot_id).await;
            }
            if let Some(scope) = field("scope_id") {
                return flow_scope(db, scope, bot_id).await;
            }
            Ok(Target::None)
        }
        Find::Conversion => {
            let field = |name: &str| body.and_then(|body| body.get(name)).and_then(serde_json::Value::as_str);
            match (field("source_object_id"), field("preview_id")) {
                (Some(source), None) => flow_object(db, source, bot_id).await,
                (None, Some(preview)) => {
                    Box::pin(resolve(
                        db,
                        Find::FlowVia("flow_conversion_previews", "id", "source_object_id", "preview_id"),
                        &[("preview_id".to_string(), preview.to_string())],
                        None,
                        None,
                        bot_id,
                        workspace_id,
                    ))
                    .await
                }
                _ => Ok(Target::None),
            }
        }
    }
}

fn query_value(query: Option<&str>, name: &str) -> Option<String> {
    query?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_string())
}

/// Whether the bot `bot_id` of `workspace_id` may make this request; returns the body to hand on
/// (re-buffered when it had to be read to find the target). `Ok` for a bot that is not scoped.
pub async fn authorize(
    db: &DatabaseConnection,
    bot_id: Uuid,
    workspace_id: Uuid,
    access: BotAccess,
    method: &str,
    parts: &mut Parts,
    body: Body,
) -> Result<Body, ApiError> {
    if access == BotAccess::Workspace {
        return Ok(body);
    }
    let refuse = || ApiError::Forbidden(REFUSAL.to_string());
    let matched = parts
        .extensions
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_owned());
    let safe = crate::catalogue::is_read_only(method, matched.as_deref());
    let Some((class, comment)) = matched.as_deref().and_then(|pattern| bot_class(method, pattern)) else {
        return Err(refuse());
    };
    let find = match class {
        Class::NoProject | Class::Own => return Ok(body),
        Class::Admin => return Err(refuse()),
        Class::Filtered => return if safe { Ok(body) } else { Err(refuse()) },
        Class::Refused => {
            return match access {
                BotAccess::Projects { default } if safe && default >= Level::Read => Ok(body),
                _ => Err(refuse()),
            };
        }
        Class::Project(find) => find,
    };
    let (body, json) = if matches!(find, Find::Body | Find::Conversion) {
        let bytes = axum::body::to_bytes(body, MAX_BODY_FOR_TARGET)
            .await
            .map_err(|_| refuse())?;
        let json = serde_json::from_slice::<serde_json::Value>(&bytes).ok();
        (Body::from(bytes), json)
    } else {
        (body, None)
    };
    let params: Vec<(String, String)> = RawPathParams::from_request_parts(parts, &())
        .await
        .map(|raw| {
            raw.iter()
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect()
        })
        .unwrap_or_default();
    let query = parts.uri.query().map(str::to_owned);
    match resolve(db, find, &params, query.as_deref(), json.as_ref(), bot_id, workspace_id).await? {
        Target::Own => Ok(body),
        Target::Project {
            workspace_id: target_workspace,
            project_id,
        } if target_workspace == workspace_id
            && level_in_project(db, access, bot_id, project_id).await? >= required_level(safe, comment) =>
        {
            Ok(body)
        }
        _ => Err(refuse()),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::{BotAccess, Class, Level};
    use crate::catalogue::{Find, bot_class, bot_routes};
    use std::collections::{BTreeMap, BTreeSet};

    /// The stored columns decide the kind of bot; a runner row wins; an unknown level is no access.
    #[test]
    fn bot_access_is_read_from_the_columns() {
        assert_eq!(BotAccess::from_row(false, "workspace", "none"), BotAccess::Workspace);
        assert_eq!(BotAccess::from_row(true, "workspace", "none"), BotAccess::Runner);
        assert_eq!(BotAccess::from_row(true, "projects", "read"), BotAccess::Runner);
        assert_eq!(
            BotAccess::from_row(false, "projects", "comment"),
            BotAccess::Projects {
                default: Level::Comment
            }
        );
        assert_eq!(
            BotAccess::from_row(false, "projects", "surprise"),
            BotAccess::Projects { default: Level::None }
        );
        assert!(Level::None < Level::Read && Level::Read < Level::Comment && Level::Comment < Level::Write);
    }

    /// The comment routes are exactly the unsafe routes on a comment resource, and none is a read.
    #[test]
    fn the_comment_routes_are_the_unsafe_comment_routes() {
        let flagged: BTreeSet<(&str, &str)> = bot_routes()
            .filter(|entry| entry.comment)
            .map(|entry| (entry.method, entry.pattern))
            .collect();
        for (method, pattern) in [
            ("POST", "/api/v1/issues/{issue_id}/comments"),
            ("PUT", "/api/v1/comments/{id}"),
            ("DELETE", "/api/v1/comments/{id}"),
            ("POST", "/api/v1/proposals/{id}/comments"),
            ("POST", "/api/v1/form-records/{record_id}/comments"),
            ("POST", "/api/v2/flow/objects/{object_id}/comments"),
            ("PATCH", "/api/v2/flow/objects/{object_id}/comments/{comment_id}"),
        ] {
            assert!(flagged.contains(&(method, pattern)), "{method} {pattern}");
        }
        for entry in bot_routes() {
            let comment_resource = entry.pattern.contains("comments") || entry.pattern.contains("proposal-comments");
            assert_eq!(
                entry.comment,
                comment_resource && entry.method != "GET",
                "{} {}",
                entry.method,
                entry.pattern
            );
            if entry.comment {
                assert!(
                    matches!(entry.class, Class::Project(_)),
                    "{} {}",
                    entry.method,
                    entry.pattern
                );
            }
        }
        assert_eq!(flagged.len(), 11);
    }

    /// The class of the routes that decide the shape of the rule, asserted one by one, and the
    /// count per class (printed with `--nocapture`).
    #[test]
    fn the_classes_of_the_routes_that_matter() {
        use Class::{Admin, Filtered, NoProject, Own, Refused};
        let class = |method: &str, pattern: &str| {
            bot_class(method, pattern)
                .unwrap_or_else(|| panic!("{method} {pattern} is not classified"))
                .0
        };
        let project = |class: Class| matches!(class, Class::Project(_));
        // No project: the task protocol and catalogues.
        for (method, pattern) in [
            ("POST", "/api/v1/ai/tasks/{task_id}/complete"),
            ("GET", "/api/v1/ai/tasks/active"),
            ("PUT", "/api/v1/ai/runner/report"),
            ("GET", "/api/v1/project-types"),
        ] {
            assert_eq!(class(method, pattern), NoProject, "{method} {pattern}");
        }
        // Own: notifications and the personal Flow home.
        for (method, pattern) in [
            ("GET", "/api/v1/notifications"),
            ("GET", "/api/v2/flow/home"),
            ("GET", "/api/v1/auth/me"),
            ("GET", "/api/v1/bot/change-hints"),
        ] {
            assert_eq!(class(method, pattern), Own, "{method} {pattern}");
        }
        // Admin: workspace administration, connections, alert sources and rules, creation and deletion.
        for (method, pattern) in [
            ("POST", "/api/v1/workspaces/{workspace_id}/members"),
            ("PATCH", "/api/v1/workspaces/{workspace_id}/members/{user_id}"),
            ("POST", "/api/v1/workspaces/{workspace_id}/bots"),
            ("POST", "/api/v1/workspaces/{workspace_id}/webhooks"),
            ("POST", "/api/v1/workspaces/{workspace_id}/projects"),
            ("DELETE", "/api/v1/projects/{id}"),
            ("POST", "/api/v1/projects/{project_id}/bot-connections"),
            ("GET", "/api/v1/projects/{project_id}/bot-connections"),
            ("GET", "/api/v1/projects/{project_id}/bot-connections/{bot_id}"),
            ("PATCH", "/api/v1/projects/{project_id}/bot-connections/{bot_id}"),
            ("DELETE", "/api/v1/projects/{project_id}/bot-connections/{bot_id}"),
            ("POST", "/api/v1/projects/{project_id}/bot-connections/{bot_id}/disable"),
            ("POST", "/api/v1/projects/{project_id}/bot-connections/{bot_id}/enable"),
            ("POST", "/api/v1/projects/{project_id}/bot-connections/{bot_id}/rotate"),
            ("POST", "/api/v1/projects/{project_id}/inbound-sources"),
            ("POST", "/api/v1/projects/{project_id}/alert-rules"),
            ("PUT", "/api/v1/workspaces/{workspace_id}/features/flow"),
        ] {
            assert_eq!(class(method, pattern), Admin, "{method} {pattern}");
        }
        // Refused: workspace-wide listings and anything that belongs to no project.
        for (method, pattern) in [
            ("GET", "/api/v1/proposals"),
            ("GET", "/api/v1/workspaces/{workspace_id}/activities"),
            ("GET", "/api/v2/flow/block-share-placements"),
            ("POST", "/api/v2/flow/collab/tickets"),
            ("GET", "/api/v2/flow/scopes/{scope_id}/projection-lag"),
            ("GET", "/api/v2/flow/scopes/{scope_id}/navigator"),
        ] {
            assert_eq!(class(method, pattern), Refused, "{method} {pattern}");
        }
        // The workspace's Flow scope is the one lookup every workspace Flow route starts from: the
        // handler answers the bot's own workspace only.
        assert_eq!(class("GET", "/api/v2/flow/workspaces/{workspace_id}/scope"), NoProject);
        // Filtered: the handler checks which rows or uploaded objects the bot may read.
        for (method, pattern) in [
            ("GET", "/api/v1/workspaces/{workspace_id}/projects"),
            ("GET", "/api/v1/search"),
            ("GET", "/api/v1/my/issues"),
            ("GET", "/api/v1/my/activities"),
            ("GET", "/api/v1/projects/{project_id}/uploads/{file_name}"),
            ("GET", "/api/v1/uploads/{file_name}"),
        ] {
            assert_eq!(class(method, pattern), Filtered, "{method} {pattern}");
        }
        // Filtered routes are reads: a Filtered route with an unsafe method would be refused.
        for entry in bot_routes().filter(|entry| entry.class == Filtered) {
            assert_eq!(entry.method, "GET", "{} {}", entry.method, entry.pattern);
        }
        // Project-resolved: every route whose target is a project's resource.
        for (method, pattern) in [
            ("GET", "/api/v1/projects/{id}"),
            ("POST", "/api/v1/projects/{project_id}/upload-slots"),
            ("POST", "/api/v1/projects/{project_id}/issues"),
            ("POST", "/api/v1/issues/{issue_id}/comments"),
            ("PATCH", "/api/v1/forms/{form_id}"),
            ("POST", "/api/v1/form-records/{record_id}/comments"),
            ("POST", "/api/v1/proposals/{id}/votes"),
            ("GET", "/api/v1/projects/{project_id}/board"),
            ("POST", "/api/v2/flow/objects/{object_id}/commands"),
            ("POST", "/api/v2/flow/objects"),
            ("POST", "/api/v2/flow/conversions"),
            ("GET", "/api/v2/flow/records/{record_id}/context"),
        ] {
            assert!(project(class(method, pattern)), "{method} {pattern}");
        }
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for entry in bot_routes() {
            *counts.entry(entry.class.name()).or_default() += 1;
        }
        // The count per class of each area is asserted next to its table (`catalogue/areas/<area>.rs`).
        for name in [
            "no project",
            "project-resolved",
            "own resource",
            "admin",
            "filtered",
            "refused",
        ] {
            assert!(counts.get(name).copied().unwrap_or(0) > 0, "no route is {name}");
        }
        // The workspace Flow reads that take the project from the query: allowed only for a named project.
        for pattern in [
            "/api/v2/flow/scopes/{scope_id}/objects",
            "/api/v2/flow/scopes/{scope_id}/search",
            "/api/v2/flow/scopes/{scope_id}/trash",
        ] {
            assert_eq!(
                class("GET", pattern),
                Class::Project(Find::Query("project_id")),
                "GET {pattern}"
            );
        }
        assert_eq!(
            class("POST", "/api/v1/upload"),
            Class::Project(Find::Query("project_id"))
        );
        // Every resolver the table uses is exercised by the database test; list them here so a new one
        // is noticed.
        let finds: BTreeSet<String> = bot_routes()
            .filter_map(|entry| match entry.class {
                Class::Project(find) => Some(match find {
                    Find::Table(table, _) => format!("table {table}"),
                    Find::FlowVia(table, ..) => format!("flow via {table}"),
                    other => format!("{other:?}").split('(').next().unwrap_or_default().to_string(),
                }),
                _ => None,
            })
            .collect();
        assert!(finds.contains("Body") && finds.contains("Proposal") && finds.contains("FlowObject"));
    }
}
