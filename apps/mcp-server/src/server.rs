mod item_owners;

use crate::client::{
    ApiErrorClass, ListRecordsQuery, ListWorkItemsQuery, SylvodeClient, classify_api_error, is_backend_failure,
};
use crate::era::{self, CachePolicy, CacheScope, Era};
use crate::guides;
mod subscriptions;
use crate::mrtr::{self, CallContext, Env, Gate};
use crate::notes::RequestNotes;
use crate::oauth::{DelegatedGrant, ToolRefusal, gate_tool_call, is_static_guide_resource};
use crate::protocol::{
    CallToolParams, CallToolResult, JsonRpcError, JsonRpcRequest, JsonRpcResponse, ListToolsResult, ToolOutcome,
};
use crate::sealed::digest12;
use crate::tasks_ext;
use crate::tools;
use platform::config::McpToolMode;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

/// The most active tasks `resources/list` names.
const MAX_TASK_RESOURCES: usize = 50;

/// How a single `tools/call` is bound to a project agent policy.
///
/// The scope is taken from the *registered tool schema*, never from the arguments of
/// the call, because the arguments are attacker controlled: a caller that could turn
/// `work_items.delete` into a "declared project" tool simply by adding a `project_id`
/// would pick the policy that authorizes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolicyScope {
    /// The request itself is addressed by `project_id` (`/api/v1/projects/{id}/...`),
    /// so the declared value *is* the call target and is authoritative — once it has
    /// been validated as a canonical UUID.
    DeclaredProject { required: bool },
    /// The request is addressed by a resource id. The owning project is read back from
    /// the API; a `project_id` in the arguments is never the policy subject and any
    /// disagreement with the real owner refuses the call.
    OwnedBy(OwnerLookup),
    /// Nothing the call touches belongs to a project: workspace wide surfaces
    /// (workspace labels, workspace search, members, uploads) and global catalogues
    /// (project types). No project agent policy can govern these;
    /// see `report`/`README` notes and `TOOL_POLICY_SCOPES` for the full list.
    WorkspaceWide,
    /// `WorkspaceWide`, plus the call is a Flow administrative operation
    /// (`mcp-surface-v1.md`: "WorkspaceWide(admin)") — a workspace rollout flag change or a
    /// workspace-wide import or export step. Like `WorkspaceWide`, no *project* agent policy can
    /// govern these, so `resolve_policy_project_id` answers `Ok(None)` for both the same
    /// way. The variant exists as its own name, not a bool on `WorkspaceWide`, only so a
    /// tool's admin intent is visible at the `TOOL_POLICY_SCOPES` call site and in the
    /// coverage tests below.
    ///
    /// What this scope does *not* itself do: `mcp-surface-v1.md` specifies that
    /// `WorkspaceWide(admin)` "要求当前 bot 同时具有 Flow admin capability、exact tool policy
    /// 与 route workspace admin policy". `apps/api` does carry a real bot-capability model for
    /// this — `middleware::bot_auth::BotPermission::{Read,Write,Admin}`, stored per bot on
    /// `workspace_bots.permissions` — and every Flow admin REST endpoint checked here
    /// (`PUT .../features/flow`, `.../collab/verify` at `write`, the import
    /// and export admin routes) already enforces it: a bot without the right permission gets a real `403`, not
    /// a fiction, as confirmed against a live `apps/api` instance while building this change.
    /// What is missing is purely a *pre-check*: the MCP server has no endpoint that lets it
    /// introspect a caller's own bot permissions before dispatch, and no existing tool in this
    /// registry pre-filters `tools/list` by bot capability either (the only filter is
    /// `is_tool_enabled_by_policy`, which is keyed by *project* agent policy and does not apply
    /// to workspace-scoped tools at all) — so `WorkspaceWideAdmin`'s enforcement at this layer
    /// is the same defense in depth `WorkspaceWide` already does (refusing an ownership-bearing
    /// argument a workspace-wide tool cannot legitimately receive), and the real admit/refuse
    /// decision is, consistently with every other admin-gated surface in this codebase, made
    /// once by the REST endpoint the call actually reaches.
    WorkspaceWideAdmin,
    /// A read-only integrity probe whose schema selects exactly one workspace or Flow object.
    WorkspaceOrFlowObject,
    /// Every selected work item has an independently resolved project.
    WorkItemSelection,
}

/// The API read that maps a resource id to its owning project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerLookup {
    /// `record_id` / `form_id` / `attachment_id`.
    FormData,
    /// `work_item_id` -> `GET /api/v1/issues/{id}`.
    WorkItem,
    /// `identifier` -> `GET /api/v1/issues/by-identifier/{identifier}`.
    WorkItemIdentifier,
    /// `plugin_id` -> `GET /api/v1/plugins/{id}`.
    Plugin,
    /// `check_result_id` -> `GET /api/v1/check-results/{id}`.
    CheckResult,
    /// `sprint_id` -> `GET /api/v1/sprints/{id}`.
    Sprint,
    /// `comment_id` -> `GET /api/v1/comments/{id}`.
    Comment,
    /// `object_id` -> `GET /api/v2/flow/objects/{id}`.
    ///
    /// Unlike every other lookup here, the owner this returns is *optional*: a Flow object
    /// may belong to no project at all (`v0.4-flow-alpha.md`'s `flow_objects.project_id` is
    /// nullable), which `resolve_policy_project_id` handles as its own match arm rather than
    /// through the generic `resolve_owning_project` path every mandatory-owner lookup shares
    /// (`mcp-surface-v1.md` describes this as `project_id=None` falling back to
    /// `WorkspaceWide`). `mcp-surface-v1.md` also
    /// names `source_object_id` and `collection_id` as owner-bearing keys this lookup covers;
    /// only `object_id` is wired here because it is the only key any v0.4 tool declares
    /// (`objects.get`, `objects.history`) — `source_object_id` (move/link) and `collection_id`
    /// (Collections) belong to v0.5/v0.6 tools this change does not register, and adding
    /// unreachable match arms for them now would be exactly the untested surface the seven
    /// iron rules ban. Extend [`OwnerLookup::argument`] and
    /// [`McpServer::resolve_flow_object_owner`] when those tools land.
    FlowObject,
    /// `preview_id` / `job_id` -> the conversion's source Flow object owner endpoint.
    FlowConversion,
    /// `task_id` (with `attempt`) -> `GET /api/v1/ai/tasks/{id}?attempt=N`, whose view names the
    /// project. The endpoint answers only the task's own bot, so a task of another bot never
    /// resolves.
    AiTask,
}

impl OwnerLookup {
    /// The argument this lookup is keyed by, for error messages.
    const fn argument(self) -> &'static str {
        match self {
            Self::FormData => "form_id, record_id or attachment_id",
            Self::WorkItem => "work_item_id",
            Self::WorkItemIdentifier => "identifier",
            Self::Plugin => "plugin_id",
            Self::CheckResult => "check_result_id",
            Self::Sprint => "sprint_id",
            Self::Comment => "comment_id",
            Self::FlowObject => "object_id, source_object_id or collection_id",
            Self::FlowConversion => "preview_id or job_id",
            Self::AiTask => "task_id",
        }
    }
}

/// Ownership bearing arguments in resolution order. A tool without `project_id` is
/// governed through the first of these its schema declares.
///
/// `proposal_id`, `label_id` and `resource_id` are deliberately absent: proposals and
/// labels carry no project column (`migrations/0012_governance_phase1.sql`,
/// `migrations/0003_labels.sql`), and `resource_id` only ever appears next to a
/// `project_id` that already scopes the request path.
const OWNERSHIP_ARGUMENTS: [(&str, OwnerLookup); 15] = [
    ("record_id", OwnerLookup::FormData),
    ("form_id", OwnerLookup::FormData),
    ("attachment_id", OwnerLookup::FormData),
    ("work_item_id", OwnerLookup::WorkItem),
    ("identifier", OwnerLookup::WorkItemIdentifier),
    ("plugin_id", OwnerLookup::Plugin),
    ("check_result_id", OwnerLookup::CheckResult),
    ("sprint_id", OwnerLookup::Sprint),
    ("comment_id", OwnerLookup::Comment),
    ("object_id", OwnerLookup::FlowObject),
    ("source_object_id", OwnerLookup::FlowObject),
    ("collection_id", OwnerLookup::FlowObject),
    ("preview_id", OwnerLookup::FlowConversion),
    ("job_id", OwnerLookup::FlowConversion),
    ("task_id", OwnerLookup::AiTask),
];

mod policy_scopes;
use policy_scopes::TOOL_POLICY_SCOPES;

/// Scope of one registered tool. Unknown names fail closed as mandatory
/// declared-project calls before dispatch rejects them.
fn tool_policy_scope(tool_name: &str) -> PolicyScope {
    TOOL_POLICY_SCOPES
        .iter()
        .find(|(name, _)| *name == tool_name)
        .map_or(PolicyScope::DeclaredProject { required: true }, |(_, scope)| *scope)
}

/// The "exact tool policy" leg of `WorkspaceWide(admin)` (`mcp-surface-v1.md:17`: a caller
/// must hold "Flow admin capability、exact tool policy 与 route workspace admin policy";
/// "不得从配置默认 workspace、tool 名或 caller payload 推导 admin scope").
///
/// Before this change, `PolicyScope::WorkspaceWideAdmin` was enforced nowhere at runtime:
/// `McpServer::resolve_policy_project_id` answers `Ok(None)` for it exactly like plain
/// `WorkspaceWide` (no project to check a policy against), so
/// `McpServer::enforce_project_tool_policy` always trivially succeeded for the five admin
/// tools and the entire admission decision fell through to whatever the target REST route
/// itself checked. This closes that: the call is only admitted here if (a) its own registered
/// [`PolicyScope`] — never a heuristic on the tool's name or a `project_id`/`workspace_id`
/// argument — is exactly [`PolicyScope::WorkspaceWideAdmin`], the "exact tool policy" itself,
/// and (b) the caller supplied an explicit, canonical `workspace_id` of their own, so the
/// admin scope is always the workspace the caller named, never this process's
/// `mcp.workspace_id` default. Every other tool is untouched: this only fires for tools this
/// file itself has classified as workspace-admin, and it fails closed on anything else.
///
/// A free function, not a method: it needs nothing from `McpServer` itself, only the tool's
/// own registered scope and its own arguments.
fn enforce_workspace_admin_tool_policy(tool_name: &str, args: &Value) -> Result<(), String> {
    if tool_policy_scope(tool_name) != PolicyScope::WorkspaceWideAdmin {
        return Ok(());
    }
    match uuid_argument(args, "workspace_id")? {
        Some(_) => Ok(()),
        None => Err(format!(
            "Tool '{tool_name}' requires an explicit, canonical workspace_id; admin scope is never derived from \
             this process's configured default workspace"
        )),
    }
}

/// The object a form scoped call operates on. The governing project is always
/// resolved from this object through the API, never from the call arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FormScopeTarget {
    Form(String),
    Record(String),
    Attachment(String),
}

impl FormScopeTarget {
    fn cache_key(&self) -> String {
        match self {
            Self::Form(id) => format!("form:{id}"),
            Self::Record(id) => format!("record:{id}"),
            Self::Attachment(id) => format!("attachment:{id}"),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Form(id) => format!("form {id}"),
            Self::Record(id) => format!("record {id}"),
            Self::Attachment(id) => format!("attachment {id}"),
        }
    }
}

/// Picks the identifier that decides which project owns the data a form scoped call
/// touches, plus the `form_id` the caller claims it belongs to.
///
/// `record_id` wins over `form_id`: the record is the narrower object and its API
/// payload reports the real `form_id`, so a call that names both can be checked instead
/// of trusting the wider handle. Resolving through the *wider* id was the fragile part
/// of the previous version — a future tool taking both would have been governed by the
/// one the caller can pick freely.
/// Refuses a call that carries an ownership bearing argument the tool's schema does not declare.
///
/// The owner of a call is resolved from its arguments, and some resolutions pick the first of
/// several ids they find (`record_id`, then `form_id`, then `attachment_id`). An undeclared id a
/// caller adds could therefore redirect which project's agent policy is evaluated: a tool
/// addressed by `attachment_id` called with a `form_id` of a project the caller may read would be
/// governed by that project's policy and then act on the attachment. A tool only ever takes the
/// ids it declares. Tools of the Flow-only surface are not in the registry and are checked by
/// their own preparation.
fn reject_undeclared_ownership_arguments(tool_name: &str, args: &Value) -> Result<(), String> {
    let Some(definition) = tools::entry::registry_definition(tool_name) else {
        return Ok(());
    };
    let declared = definition.input_schema.get("properties").and_then(Value::as_object);
    for (argument, _) in OWNERSHIP_ARGUMENTS {
        let present = args.get(argument).is_some_and(|value| !value.is_null());
        if present && !declared.is_some_and(|properties| properties.contains_key(argument)) {
            tracing::warn!(
                tool_name = %tool_name,
                argument = %argument,
                "Refusing call: an ownership bearing argument the tool does not declare"
            );
            return Err(format!(
                "Tool '{tool_name}' does not take '{argument}'; refusing because an undeclared id could \
                 change which project policy applies"
            ));
        }
    }
    Ok(())
}

fn form_scope_target(args: &Value) -> Result<Option<(FormScopeTarget, Option<String>)>, String> {
    let declared_form_id = uuid_argument(args, "form_id")?;
    if let Some(record_id) = uuid_argument(args, "record_id")? {
        return Ok(Some((FormScopeTarget::Record(record_id), declared_form_id)));
    }
    if let Some(form_id) = declared_form_id {
        return Ok(Some((FormScopeTarget::Form(form_id), None)));
    }
    Ok(uuid_argument(args, "attachment_id")?.map(|id| (FormScopeTarget::Attachment(id), None)))
}

/// A resource's owning project, plus the owning form when the API reports one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedOwner {
    project_id: String,
    form_id: Option<String>,
}

/// Upper bound for the resource to project mapping cache.
const PROJECT_ID_CACHE_LIMIT: usize = 1_024;

/// The header a connection can name its tool mode with, next to the `?tools=` query parameter.
pub const TOOL_MODE_HEADER: &str = "x-sylvode-tool-mode";

/// The tool mode one connection asked for, or the server's own when it asked for none.
///
/// A connection asks with `?tools=` and `X-Sylvode-Tool-Mode`, each of which may be repeated.
/// `raw_query` is the request's raw query string. A value other than `search` or `full`, and any
/// two values that disagree (two parameters, two header lines, or a parameter and a header), are
/// refused rather than guessed at; an identical repeat is harmless.
pub fn requested_tool_mode(
    raw_query: Option<&str>,
    headers: &axum::http::HeaderMap,
    default: McpToolMode,
) -> Result<McpToolMode, String> {
    let parse =
        |source: &str, raw: &str| McpToolMode::parse(raw).ok_or_else(|| format!("{source} must be search or full"));
    let mut asked = Vec::new();
    // `Url` decodes the pairs; the host is a placeholder.
    let pairs = raw_query
        .and_then(|query| reqwest::Url::parse(&format!("http://mode.invalid/?{query}")).ok())
        .map(|url| {
            url.query_pairs()
                .filter(|(key, _)| key == "tools")
                .map(|(_, value)| value.into_owned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for value in &pairs {
        asked.push(parse("the tools query parameter", value)?);
    }
    for line in headers.get_all(TOOL_MODE_HEADER) {
        let text = line
            .to_str()
            .map_err(|_| "X-Sylvode-Tool-Mode is not text".to_string())?;
        asked.push(parse("X-Sylvode-Tool-Mode", text)?);
    }
    let mut modes = asked.iter().copied();
    match modes.next() {
        None => Ok(default),
        Some(first) if modes.all(|mode| mode == first) => Ok(first),
        Some(_) => Err("the requested tool modes disagree".to_string()),
    }
}

/// What a transport decided about the tool listing of the servers it builds: the mode and whether
/// `sylvode_write` may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSurface {
    pub mode: McpToolMode,
    pub allow_write_call: bool,
    /// `[mcp] listen`: the server declares `tools.listChanged` and serves `subscriptions/listen`.
    pub listen: bool,
}

impl ToolSurface {
    /// The surface of `[mcp]`: its `tool_mode` and `allow_write_call`.
    pub const fn new(mode: McpToolMode, allow_write_call: bool) -> Self {
        Self {
            mode,
            allow_write_call,
            listen: false,
        }
    }

    /// The same switches with `[mcp] listen` set.
    #[must_use]
    pub const fn with_listen(self, listen: bool) -> Self {
        Self { listen, ..self }
    }

    /// The same switches with another mode (a connection that asked for one).
    #[must_use]
    pub const fn with_mode(self, mode: McpToolMode) -> Self {
        Self { mode, ..self }
    }
}

pub struct McpServer {
    client: SylvodeClient,
    /// Maps `form:<id>` / `record:<id>` / `work_item:<id>` / ... to the owning project.
    /// Only ownership is cached, never a policy: a record cannot move between projects,
    /// but an agent policy can be edited at any time and is therefore re-read on every
    /// call. A cache hit costs zero extra requests, a miss costs exactly one lookup
    /// (two only for an attachment whose payload reports just its form).
    ///
    /// The cache is per-`McpServer`, and an `McpServer` is built per request on the
    /// networked transports — it never spans two callers. That matters beyond tidiness:
    /// ownership is resolved by *calling the API as the caller*, so an entry another
    /// caller's credential paid for would let this one skip that call and learn that a form
    /// id exists, and which project owns it, without ever proving it may look. Sharing the
    /// map across callers would turn a performance cache into an existence oracle, so the
    /// two lifetimes must not be decoupled. On stdio there is one caller for the life of the
    /// process, so the same map is simply that caller's own.
    project_id_cache: Arc<Mutex<HashMap<String, ResolvedOwner>>>,
    /// What a delegated (OAuth) caller was granted; `None` for every other caller.
    ///
    /// When present it narrows the server on every door: `tools/list` shows only the tools the
    /// scopes allow, `tools/call` refuses anything else before the policy chain runs, and
    /// `resources/*` serves only the static guides. It is fixed when the server is built for one
    /// request and cannot be changed by anything the caller sends.
    delegated: Option<DelegatedGrant>,
    /// Which tools this server lists and accepts by name. Meaningful for a plain (non-delegated,
    /// non-Flow-only) server only: a delegated server always serves the scoped registry and a
    /// Flow-only server its own definitions.
    tool_mode: McpToolMode,
    /// Whether `sylvode_write` may be used. `false` makes it answer that writes are disabled.
    write_call_allowed: bool,
    /// `[mcp] listen`: `tools.listChanged` is declared and `tools/list` may be cached for the
    /// longer time a push makes safe.
    listen: bool,
    /// The id of the bot this server's credential belongs to, asked of the API once and kept: a
    /// server serves one credential for its whole life.
    bot_id: tokio::sync::OnceCell<Option<Uuid>>,
    /// `[mcp] input_required`, the `[mcp.state]` key ring and `[server] public_url`.
    settings: Arc<crate::settings::Settings>,
    /// The principal sealed values are bound to, resolved on first use and kept: a server serves one
    /// credential for its whole life.
    principal: Arc<tokio::sync::OnceCell<String>>,
}

impl McpServer {
    /// A server for one plain caller. The mode is a required argument so that no construction
    /// site can end up with a listing nobody chose.
    pub fn new(client: SylvodeClient, tool_mode: McpToolMode) -> Self {
        Self {
            client,
            project_id_cache: Arc::new(Mutex::new(HashMap::new())),
            delegated: None,
            tool_mode,
            write_call_allowed: true,
            listen: false,
            bot_id: tokio::sync::OnceCell::new(),
            settings: crate::settings::current(),
            principal: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    /// A server for one plain caller on a transport that decided its [`ToolSurface`].
    pub fn for_surface(client: SylvodeClient, surface: ToolSurface) -> Self {
        Self::new(client, surface.mode)
            .with_write_call_allowed(surface.allow_write_call)
            .with_listen(surface.listen)
    }

    /// Sets whether the server declares push (`[mcp] listen`).
    #[must_use]
    pub const fn with_listen(mut self, listen: bool) -> Self {
        self.listen = listen;
        self
    }

    /// Sets whether `sylvode_write` may be used (`[mcp] allow_write_call`).
    #[must_use]
    pub const fn with_write_call_allowed(mut self, allowed: bool) -> Self {
        self.write_call_allowed = allowed;
        self
    }

    /// A server for one delegated caller. `client` must already act for that caller
    /// ([`SylvodeClient::acting_as_delegated`]); `grant` is what its token context allows.
    pub fn new_delegated(client: SylvodeClient, grant: DelegatedGrant) -> Self {
        Self {
            client,
            project_id_cache: Arc::new(Mutex::new(HashMap::new())),
            delegated: Some(grant),
            // Ignored: a delegated server lists the scoped registry whatever a transport asked.
            tool_mode: McpToolMode::Full,
            write_call_allowed: true,
            listen: false,
            bot_id: tokio::sync::OnceCell::new(),
            settings: crate::settings::current(),
            principal: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    /// The same server with other settings (tests, and processes that built their own).
    #[must_use]
    pub fn with_settings(mut self, settings: Arc<crate::settings::Settings>) -> Self {
        self.settings = settings;
        self
    }

    /// Why a `tools/call` with these `params` must be refused for a delegated caller, or `None`
    /// when it may proceed (or when the caller is not delegated).
    ///
    /// The transport asks this before dispatch so that it can answer with the HTTP status and
    /// challenge the refusal calls for. `call_tool` asks the same question again, so no path into
    /// a tool skips it.
    pub fn delegated_refusal(&self, params: Option<&Value>) -> Option<ToolRefusal> {
        let grant = self.delegated.as_ref()?;
        let name = params.and_then(|params| params.get("name")).and_then(Value::as_str)?;
        let arguments = params.and_then(|params| params.get("arguments"));
        gate_tool_call(grant, name, arguments).err()
    }

    /// Handles one request, placing it in its era first (`era::classify`). Used by the stdio
    /// transport and by tests; the HTTP transport classifies itself and calls
    /// [`Self::handle_request_in`].
    pub async fn handle_request(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        match era::classify(&req) {
            Ok(era) => self.handle_request_in(&era, req).await,
            Err(error) => {
                tracing::info!(method = %req.method, era = "unclassified", "Refusing an MCP request: {error:?}");
                req.id
                    .map(|id| JsonRpcResponse::error(Some(id), error.into_rpc_error()))
            }
        }
    }

    /// Handles one request of the given era. A notification never gets an answer.
    pub async fn handle_request_in(&self, era: &Era, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        let started = std::time::Instant::now();
        let details = RequestDetails::of(era, &req);
        tracing::info!(
            method = %req.method,
            era = era.label(),
            client = %client_label(era, &req),
            id_kind = id_kind(req.id.as_ref()),
            version = %details.version,
            tool = details.tool.as_deref(),
            target = details.target.as_deref(),
            rs_in = details.rs_in.as_deref(),
            task = details.task.as_deref(),
            background = details.background.then_some(true),
            "Handling MCP request"
        );

        if req.jsonrpc != "2.0" {
            return Some(JsonRpcResponse::error(
                req.id,
                JsonRpcError::invalid_request("Invalid jsonrpc version"),
            ));
        }

        // Notifications (`notifications/initialized`, `notifications/cancelled`, ...) carry no
        // answer; none of them has an effect on a per-request server.
        req.id.as_ref()?;

        let static_guide_read = req.method == "resources/read"
            && req
                .params
                .as_ref()
                .and_then(|params| params.get("uri"))
                .and_then(Value::as_str)
                .is_some_and(is_static_guide_resource);
        let method = req.method.clone();
        let notes = RequestNotes::default();
        let mut response = self.dispatch(era, req, &notes).await;
        if !era.is_modern()
            && method == "resources/list"
            && let Some(fields) = response.result.as_mut().and_then(Value::as_object_mut)
        {
            // The freshness of a bot's list is a modern-era field.
            fields.remove("ttlMs");
            fields.remove("cacheScope");
        }
        log_answer(&method, era, &response, &notes, started);
        Some(if era.is_modern() {
            // A plain caller of a server that pushes may cache the tool list for longer: it is told
            // when the list changes. Everyone else polls at the short interval.
            let tools_ttl_ms = if self.listen && self.applicable_mode().is_some() {
                era::TTL_TOOLS_LISTEN_MS
            } else {
                era::TTL_TOOLS_NO_LISTEN_MS
            };
            decorate_modern_response(
                &method,
                details.tool.as_deref(),
                static_guide_read,
                tools_ttl_ms,
                response,
            )
        } else {
            response
        })
    }

    async fn dispatch(&self, era: &Era, req: JsonRpcRequest, notes: &RequestNotes) -> JsonRpcResponse {
        let modern = era.is_modern();
        if self.client.is_flow_only() && req.method.starts_with("resources/") {
            return match req.method.as_str() {
                "resources/list" => JsonRpcResponse::success(req.id, json!({"resources":[]})),
                "resources/templates/list" => JsonRpcResponse::success(req.id, json!({"resourceTemplates":[]})),
                _ => JsonRpcResponse::error(
                    req.id,
                    JsonRpcError::method_not_found(
                        "Flow-only mode exposes registered Flow tools, not workspace resource dispatch",
                    ),
                ),
            };
        }

        match req.method.as_str() {
            "server/discover" => self.handle_discover(req.id),
            // The modern era has no handshake and no ping.
            "initialize" | "ping" if modern => JsonRpcResponse::error(
                req.id,
                JsonRpcError::method_not_found(format!("Unknown method: {}", req.method)),
            ),
            "initialize" => self.handle_initialize(req.id, req.params.as_ref()),
            "ping" => JsonRpcResponse::success(req.id, json!({})),
            "tools/list" => self.handle_list_tools(req.id, req.params, era).await,
            "tools/call" => self.handle_call_tool(req.id, req.params, era, notes).await,
            "tasks/get" | "tasks/update" | "tasks/cancel" => {
                self.handle_task_method(req.id, &req.method, req.params, era, notes)
                    .await
            }
            "resources/list" => self.handle_resources_list(req.id).await,
            "resources/templates/list" => self.handle_resources_templates_list(req.id),
            "resources/read" => self.handle_resources_read(req.id, req.params, era).await,
            _ => JsonRpcResponse::error(
                req.id,
                JsonRpcError::method_not_found(format!("Unknown method: {}", req.method)),
            ),
        }
    }

    async fn handle_list_tools(&self, id: Option<Value>, params: Option<Value>, era: &Era) -> JsonRpcResponse {
        let search_listing = self.applicable_mode() == Some(McpToolMode::Search);
        let mut static_tools = tools::catalog::annotate(if self.client.is_flow_only() {
            tools::flow_scope::definitions()
        } else if search_listing {
            tools::entry::search_mode_listing()
        } else {
            tools::get_all_tool_definitions()
        });
        if let Some(grant) = &self.delegated {
            static_tools.retain(|tool| crate::oauth_scopes::allowed(grant.scopes, &tool.name));
        }
        let requested_project_id = match extract_tools_list_project_id(params.as_ref()) {
            Ok(project_id) => project_id,
            Err(error) => return JsonRpcResponse::error(id, JsonRpcError::invalid_params(error)),
        };
        let tools = match requested_project_id {
            Some(project_id) => match self.client.get_project_agent_policy(&project_id).await {
                Ok(policy) => match tools::capabilities::extract_enabled_tool_names(&policy) {
                    Some(enabled_tool_names) => {
                        // The policy names registry tools, which the search listing does not contain.
                        let known = if search_listing {
                            tools::get_all_tool_definitions()
                        } else {
                            static_tools.clone()
                        };
                        let missing = tools::capabilities::unknown_tool_names(&known, &enabled_tool_names);
                        if !missing.is_empty() {
                            tracing::warn!(
                                project_id = %project_id,
                                missing_tools = ?missing,
                                "Project agent policy references tools not registered by this MCP server"
                            );
                        }
                        if search_listing {
                            // Entry tools are not policy subjects; the task tools are always enabled.
                            static_tools.retain(|tool| {
                                tools::entry::is_entry_tool(&tool.name) || enabled_tool_names.contains(&tool.name)
                            });
                            static_tools
                        } else {
                            tools::capabilities::filter_tool_definitions(static_tools, &enabled_tool_names)
                        }
                    }
                    None => static_tools,
                },
                Err(error) => {
                    return JsonRpcResponse::error(
                        id,
                        JsonRpcError::internal_error(format!(
                            "Failed to load project agent policy for tools/list: {error}"
                        )),
                    );
                }
            },
            None => static_tools,
        };
        let result = ListToolsResult { tools };

        match serde_json::to_value(&result) {
            Ok(mut value) => {
                // `outputSchema` is a modern-era field; the legacy listing stays as it always was.
                if era.is_modern() {
                    attach_output_schemas(&mut value);
                }
                JsonRpcResponse::success(id, value)
            }
            Err(e) => JsonRpcResponse::error(
                id,
                JsonRpcError::internal_error(format!("Failed to serialize tools: {e}")),
            ),
        }
    }

    async fn handle_call_tool(
        &self,
        id: Option<Value>,
        params: Option<Value>,
        era: &Era,
        notes: &RequestNotes,
    ) -> JsonRpcResponse {
        let Some(params) = params else {
            return JsonRpcResponse::error(id, JsonRpcError::invalid_params("Missing params"));
        };

        let call_params: CallToolParams = match serde_json::from_value(params) {
            Ok(p) => p,
            Err(e) => {
                return JsonRpcResponse::error(id, JsonRpcError::invalid_params(format!("Invalid params: {e}")));
            }
        };
        let ctx = match CallContext::for_request(era, &call_params, notes) {
            Ok(ctx) => ctx,
            Err(error) => return JsonRpcResponse::error(id, error),
        };

        let args = call_params
            .arguments
            .unwrap_or_else(|| Value::Object(serde_json::Map::default()));

        let outcome = match self.call_tool_in(&ctx, &call_params.name, args).await {
            Ok(outcome) => outcome,
            Err(error) => return JsonRpcResponse::error(id, error),
        };
        let value = match outcome {
            ToolOutcome::Complete(result) => serde_json::to_value(&result),
            ToolOutcome::InputRequired(input) => Ok(input.to_value()),
            ToolOutcome::Task(seed) => Ok(seed.to_value()),
        };
        match value {
            Ok(value) => JsonRpcResponse::success(id, value),
            Err(e) => JsonRpcResponse::error(
                id,
                JsonRpcError::internal_error(format!("Failed to serialize result: {e}")),
            ),
        }
    }

    /// `tasks/get`, `tasks/update` and `tasks/cancel` of the tasks extension: modern era only, and not
    /// on a Flow-only server, which has no drafts.
    async fn handle_task_method(
        &self,
        id: Option<Value>,
        method: &str,
        params: Option<Value>,
        era: &Era,
        notes: &RequestNotes,
    ) -> JsonRpcResponse {
        if !era.is_modern() || self.client.is_flow_only() {
            return JsonRpcResponse::error(id, JsonRpcError::method_not_found(format!("Unknown method: {method}")));
        }
        let env = Env {
            client: &self.client,
            grant: self.delegated.as_ref(),
            principal: &self.principal,
        };
        match tasks_ext::handle(&env, &self.settings, era.caps(), notes, method, params.as_ref()).await {
            Ok(result) => JsonRpcResponse::success(id, result),
            Err(error) => JsonRpcResponse::error(id, error),
        }
    }

    /// The mode that decides which names this server accepts, or `None` when mode does not apply
    /// (a delegated server, which has its scope table, and a Flow-only server).
    fn applicable_mode(&self) -> Option<McpToolMode> {
        (self.delegated.is_none() && !self.client.is_flow_only()).then_some(self.tool_mode)
    }

    /// Runs one `tools/call` for a caller outside the MCP protocol (the CLI, the catalogue witness,
    /// tests): no capability is declared, so the answer is always a finished result.
    pub async fn call_tool(&self, name: &str, args: Value) -> CallToolResult {
        let notes = RequestNotes::default();
        let ctx = CallContext::plain(&notes);
        match self.call_tool_in(&ctx, name, args).await {
            Ok(ToolOutcome::Complete(result)) => result,
            Ok(_) | Err(_) => CallToolResult::error("The call needs a client that can answer further requests"),
        }
    }

    /// Runs one `tools/call`: the delegated gate, then the mode (a name `tools/list` does not offer
    /// is refused), then the entry tools or, for a registry tool, the policy chain.
    async fn call_tool_in(&self, ctx: &CallContext<'_>, name: &str, args: Value) -> Result<ToolOutcome, JsonRpcError> {
        if let Some(grant) = &self.delegated
            && let Err(refusal) = gate_tool_call(grant, name, Some(&args))
        {
            return Ok(CallToolResult::error(refusal.message()).into());
        }
        let mode = self.applicable_mode();
        if let Some(mode) = mode
            && let Some(refusal) = tools::entry::unlisted_refusal(mode, name)
        {
            return Ok(CallToolResult::error(refusal).into());
        }
        if mode == Some(McpToolMode::Search) && tools::entry::is_entry_tool(name) {
            return self.call_entry_tool(ctx, name, args).await;
        }
        self.call_registry_tool_in(ctx, name, args).await
    }

    /// The four search mode entry tools. They are handled before the scoped client and the policy
    /// chain exist: `sylvode_overview` and `sylvode_search` read the catalogue (and, for a named
    /// project, its agent policy), and the wrappers hand their target to
    /// [`Self::call_registry_tool_in`], which applies every check of a direct call under the
    /// target's own name, so the operation log shows `work_items.update`, not `sylvode_write`.
    async fn call_entry_tool(
        &self,
        ctx: &CallContext<'_>,
        name: &str,
        args: Value,
    ) -> Result<ToolOutcome, JsonRpcError> {
        match name {
            tools::entry::OVERVIEW | tools::entry::SEARCH => Ok(self.call_catalogue_tool(name, &args).await.into()),
            _ => {
                if name == tools::entry::WRITE && !self.write_call_allowed {
                    return Ok(CallToolResult::error(tools::entry::writes_disabled_message()).into());
                }
                match tools::entry::resolve_wrapper_call(name, &args) {
                    Ok((tool, arguments)) => self.call_registry_tool_in(ctx, &tool, arguments).await,
                    Err(error) => Ok(CallToolResult::error(error).into()),
                }
            }
        }
    }

    async fn call_catalogue_tool(&self, name: &str, args: &Value) -> CallToolResult {
        let project = match tools::entry::project_argument(args) {
            Ok(project) => project,
            Err(error) => return CallToolResult::error(error),
        };
        let enabled = match &project {
            Some(project_id) => match self.enabled_tools_of(name, project_id).await {
                Ok(enabled) => enabled,
                Err(error) => return CallToolResult::error(error),
            },
            None => None,
        };
        let answer = if name == tools::entry::OVERVIEW {
            Ok(tools::entry::overview(project.as_deref(), enabled.as_ref()))
        } else {
            tools::entry::search(args, enabled.as_ref())
        };
        match answer {
            Ok(value) => CallToolResult::success(value.to_string()),
            Err(error) => CallToolResult::error(error),
        }
    }

    /// The tools a project's agent policy offers, or `None` when the policy names none and so
    /// restricts nothing. One API call, as `tools/list` with a project makes.
    async fn enabled_tools_of(&self, operation: &str, project_id: &str) -> Result<Option<BTreeSet<String>>, String> {
        let policy = self
            .client
            .recording_operation(operation)
            .get_project_agent_policy(project_id)
            .await
            .map_err(|error| format!("Failed to load project agent policy for {operation}: {error}"))?;
        if !policy.get("data").is_some_and(Value::is_object) {
            return Err(format!(
                "Refusing {operation}: the agent-policy response for project {project_id} carries no policy object"
            ));
        }
        Ok(tools::capabilities::extract_enabled_tool_names(&policy))
    }

    /// Whether `[mcp] allow_write_call = false` refuses `name`: a tool the catalogue marks as
    /// writing. The five task tools are the one exception, since a runner bot needs the task
    /// lifecycle to work. A Flow-only server also lists tools the catalogue does not know
    /// (`objects.command`, ...); those cannot be classified, so they count as writes.
    fn is_write_class(&self, name: &str) -> bool {
        if tools::tasks::is_task_tool(name) {
            return false;
        }
        tools::catalog::meta(name).map_or_else(
            || self.client.is_flow_only(),
            |entry| entry.access == tools::catalog::Access::Write,
        )
    }

    /// A registry tool through the delegated gate, the scoped client and the policy chain: the
    /// one door every direct call and every wrapper call goes through.
    async fn call_registry_tool_in(
        &self,
        ctx: &CallContext<'_>,
        name: &str,
        args: Value,
    ) -> Result<ToolOutcome, JsonRpcError> {
        if let Some(grant) = &self.delegated
            && let Err(refusal) = gate_tool_call(grant, name, Some(&args))
        {
            return Ok(CallToolResult::error(refusal.message()).into());
        }
        if !self.write_call_allowed && self.is_write_class(name) {
            return Ok(CallToolResult::error(tools::entry::writes_disabled_message()).into());
        }
        // Every registry tool takes arguments that satisfy its own schema, by every door: the wrappers
        // always validated them, and a direct call must not forward what the schema does not allow.
        if !self.client.is_flow_only()
            && let Some(definition) = tools::entry::registry_definition(name)
            && let Err(error) = tools::schema_check::validate(&definition.input_schema, &args)
        {
            return Ok(CallToolResult::error(format!("Invalid arguments for '{name}': {error}")).into());
        }
        let scoped = Self {
            client: self.client.recording_operation(name),
            project_id_cache: if self.client.is_flow_only() {
                Arc::new(Mutex::new(HashMap::new()))
            } else {
                Arc::clone(&self.project_id_cache)
            },
            delegated: self.delegated.clone(),
            tool_mode: self.tool_mode,
            write_call_allowed: self.write_call_allowed,
            listen: self.listen,
            bot_id: self.bot_id.clone(),
            settings: Arc::clone(&self.settings),
            principal: Arc::clone(&self.principal),
        };
        if scoped.client.is_flow_only() {
            let request = match tools::flow_scope::prepare(&scoped.client, name, &args).await {
                Ok(value) => value,
                Err(error) => return Ok(error.into()),
            };
            let mut projects = request
                .policy_projects
                .iter()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>();
            for target in &request.form_policy_args {
                match scoped.resolve_form_data_owner(name, target).await {
                    Ok(project) => {
                        projects.insert(project);
                    }
                    Err(error) => return Ok(CallToolResult::error(error).into()),
                }
            }
            for project in &projects {
                for policy_tool in &request.policy_tools {
                    if let Err(error) = scoped.enforce_resolved_project_policy(policy_tool, Some(project)).await {
                        return Ok(CallToolResult::error(error).into());
                    }
                }
            }
            let result = tools::flow_scope::execute(&scoped.client, request).await;
            let held = scoped.client.take_pending_approvals();
            if held.len() > 1 {
                return Ok(mrtr::approval::several(ctx, &held));
            }
            if let Some(pending) = held.first() {
                let env = Env {
                    client: &scoped.client,
                    grant: scoped.delegated.as_ref(),
                    principal: &scoped.principal,
                };
                return mrtr::approval::outcome(ctx, &env, name, &args, pending).await;
            }
            return Ok(result.into());
        }
        if let Err(error) = enforce_workspace_admin_tool_policy(name, &args) {
            return Ok(CallToolResult::error(error).into());
        }
        if let Err(error) = scoped.enforce_flow_admin_capability(name, &args).await {
            return Ok(CallToolResult::error(error).into());
        }
        match scoped.enforce_project_tool_policy(name, &args).await {
            Ok(()) => scoped.run_authorised(ctx, name, args).await,
            Err(error) => Ok(CallToolResult::error(error).into()),
        }
    }

    /// Runs a tool the policy chain admitted, with the multi round-trip steps around it: the gate
    /// (confirmation, secret entry, merged answers), the write itself, the held-write outcome, the
    /// follow-up questions and the task a draft tool continues as.
    async fn run_authorised(
        &self,
        ctx: &CallContext<'_>,
        name: &str,
        args: Value,
    ) -> Result<ToolOutcome, JsonRpcError> {
        let env = Env {
            client: &self.client,
            grant: self.delegated.as_ref(),
            principal: &self.principal,
        };
        let mut proceed = match mrtr::before_execute(ctx, &env, name, args.clone()).await? {
            Gate::Done(outcome) => return Ok(outcome),
            Gate::Proceed(proceed) => *proceed,
        };
        let executed = std::mem::take(&mut proceed.arguments);
        let result = self.execute_tool(name, executed.clone()).await;
        let held = self.client.take_pending_approvals();
        if held.len() > 1 {
            return Ok(mrtr::approval::several(ctx, &held));
        }
        if let Some(pending) = held.first() {
            return mrtr::approval::outcome(ctx, &env, name, &args, pending).await;
        }
        let outcome = mrtr::after_execute(ctx, &env, name, &args, &executed, proceed, result).await?;
        tasks_ext::maybe_task(ctx, &env, name, outcome).await
    }

    /// The "Flow admin capability" leg of `WorkspaceWide(admin)` (`mcp-surface-v1.md:17`).
    ///
    /// `apps/api` carries no capability distinct from generic workspace admin for Flow
    /// specifically — there is no `flow_admin` column or bit anywhere in `migrations/*.sql`
    /// today, only `workspace_bots.permissions`'s `read`/`write`/`admin`
    /// (`migrations/0022_bot_tokens.sql:10`) — so this leg and the "route workspace admin
    /// policy" leg the target endpoint itself enforces
    /// (`apps/api/src/flow/policy.rs`'s `require_flow_workspace_admin_access`) are, in
    /// today's data model, backed by the exact same permission bit. Rather than fabricate a
    /// second check that would silently pass on the strength of the first one's own success,
    /// this performs one genuine, separate round trip — with the caller's own forwarded
    /// credential, via `SylvodeClient::list_workspace_bots` — against real, already-admin-gated
    /// REST surface before the write is ever attempted. A caller that cannot pass this
    /// genuinely does not hold admin capability in this workspace; the write's own check
    /// downstream remains the authority of record for the "route workspace admin policy" leg.
    ///
    /// Applied only to `flow.feature_set`.
    async fn enforce_flow_admin_capability(&self, tool_name: &str, args: &Value) -> Result<(), String> {
        if tool_name != "flow.feature_set" {
            return Ok(());
        }
        // `enforce_workspace_admin_tool_policy` already refuses a missing/malformed
        // `workspace_id` for every `WorkspaceWideAdmin` tool; this re-derives it rather than
        // assume call order, so this function stays correct even if it is ever called on its
        // own.
        let Some(workspace_id) = uuid_argument(args, "workspace_id")? else {
            return Err(format!(
                "Tool '{tool_name}' requires an explicit, canonical workspace_id"
            ));
        };
        self.client
            .list_workspace_bots(&workspace_id)
            .await
            .map(|_| ())
            .map_err(|error| {
                format!(
                    "Refusing '{tool_name}': the calling bot/user does not hold Flow admin capability for workspace \
                 {workspace_id} ({error})"
                )
            })
    }

    /// Dispatches a tool *after* it has been authorized. Private on purpose: `call_tool`
    /// is the only entry point, so no transport (stdio, HTTP, CLI) can reach a tool
    /// without passing the project policy gate and the audit trail.
    // The exhaustive static dispatcher intentionally keeps every registered name in one match so
    // registry/scope tests can prove two-way coverage. Each arm is awaited immediately.
    #[allow(clippy::large_stack_frames)]
    async fn execute_tool(&self, name: &str, args: Value) -> CallToolResult {
        match name {
            // Projects
            "projects.list" => tools::projects::list_projects(&self.client, args).await,
            "projects.get" => tools::projects::get_project(&self.client, args).await,
            "projects.create" => tools::projects::create_project(&self.client, args).await,
            "projects.update" => tools::projects::update_project(&self.client, args).await,
            "projects.delete" => tools::projects::handle_delete_project(&self.client, args).await,
            "project_types.list" => tools::project_types::list_project_types(&self.client, args).await,
            "project_types.get" => tools::project_types::get_project_type(&self.client, args).await,
            // PARKED(project-resources): restore with the six registrations and the resource template; see RUNNER-WORK-PACKAGES-STAGES-3-6.md P3.2
            // "project_resources.list" => tools::project_types::list_project_resources(&self.client, args).await,
            // "project_resources.create" => tools::project_types::create_project_resource(&self.client, args).await,
            // "project_resources.update" => tools::project_types::update_project_resource(&self.client, args).await,
            // "project_resources.delete" => tools::project_types::delete_project_resource(&self.client, args).await,
            "forms.list" => tools::forms::list_forms(&self.client, args).await,
            "forms.get" => tools::forms::get_form(&self.client, args).await,
            "forms.create" => tools::forms::create_form(&self.client, args).await,
            "forms.update_schema" => tools::forms::update_form_schema(&self.client, args).await,
            "forms.duplicate" => tools::forms::duplicate_form(&self.client, args).await,
            "forms.schema_summary" => tools::forms::get_form_schema_summary(&self.client, args).await,
            "forms.field_usage" => tools::forms::get_form_field_usage(&self.client, args).await,
            "forms.field_dependencies" => tools::forms::get_form_field_dependencies(&self.client, args).await,
            "form_schema_versions.list" => tools::forms::list_form_schema_versions(&self.client, args).await,
            "form_schema_versions.get" => tools::forms::get_form_schema_version(&self.client, args).await,
            "form_permissions.get" => tools::forms::get_form_permissions(&self.client, args).await,
            "form_permissions.update" => tools::forms::update_form_permissions(&self.client, args).await,
            "form_views.list" => tools::forms::list_form_views(&self.client, args).await,
            "form_attachments.list" => tools::forms::list_form_attachments(&self.client, args).await,
            "form_attachments.create" => tools::forms::create_form_attachment(&self.client, args).await,
            "form_attachments.archive" => tools::forms::archive_form_attachment(&self.client, args).await,
            "form_attachments.restore" => tools::forms::restore_form_attachment(&self.client, args).await,
            "form_records.list" => tools::forms::list_form_records(&self.client, args).await,
            "form_records.export" => tools::forms::export_form_records(&self.client, args).await,
            "form_records.import_preview" => tools::forms::preview_import_form_records(&self.client, args).await,
            "form_records.import_commit" => tools::forms::import_form_records(&self.client, args).await,
            "form_records.get" => tools::forms::get_form_record(&self.client, args).await,
            "form_records.create" => tools::forms::create_form_record(&self.client, args).await,
            "form_records.update" => tools::forms::update_form_record(&self.client, args).await,
            "form_records.transition" => tools::forms::transition_form_record(&self.client, args).await,
            "form_records.link" => tools::forms::link_form_record(&self.client, args).await,
            "form_records.relation_targets" => tools::forms::list_form_relation_targets(&self.client, args).await,
            "form_records.children" => tools::forms::list_form_record_children(&self.client, args).await,
            "form_records.child_create" => tools::forms::create_child_form_record(&self.client, args).await,
            "form_records.child_update" => tools::forms::update_child_form_record(&self.client, args).await,
            "form_records.child_archive" => tools::forms::archive_child_form_record(&self.client, args).await,
            "form_records.child_restore" => tools::forms::restore_child_form_record(&self.client, args).await,
            "form_records.aggregate" => tools::forms::aggregate_form_records(&self.client, args).await,
            "events.tail" => tools::forms::events_tail(&self.client, args).await,
            "forms.validate_schema" => tools::forms::validate_form_schema(&self.client, args).await,
            "forms.validate_rules" => tools::forms::validate_field_rules(&self.client, args).await,
            "forms.create_schema_draft" => tools::forms::create_schema_draft(&self.client, args).await,
            "layouts.validate" => tools::layouts::validate_layout(&self.client, args).await,
            "layouts.create_draft" => tools::layouts::create_layout_draft(&self.client, args).await,
            "packages.upload" => tools::packages::upload_package(&self.client, args).await,
            "plugins.list" => tools::plugins::list_plugins(&self.client, args).await,
            "plugins.get" => tools::plugins::get_plugin(&self.client, args).await,
            "plugins.install" => tools::plugins::install_plugin(&self.client, args).await,
            "plugins.invoke" => tools::plugins::invoke_plugin(&self.client, args).await,
            "plugin_invocations.list" => tools::plugins::list_plugin_invocations(&self.client, args).await,
            "context.get_project" => tools::context::get_project_context(&self.client, args).await,
            "context.get_governance" => tools::context::get_governance_context(&self.client, args).await,
            "context.get_agent_policy" => tools::context::get_agent_policy(&self.client, args).await,

            // Work Items
            "work_items.list" => tools::work_items::list_work_items(&self.client, args).await,
            "work_items.get" => tools::work_items::get_work_item(&self.client, args).await,
            "work_items.get_by_identifier" => tools::work_items::get_work_item_by_identifier(&self.client, args).await,
            "work_items.create" => tools::work_items::create_work_item(&self.client, args).await,
            "work_items.update" => tools::work_items::update_work_item(&self.client, args).await,
            "work_items.add_label" => tools::work_items::add_label_to_work_item(&self.client, args).await,
            "work_items.remove_label" => tools::work_items::remove_label_from_work_item(&self.client, args).await,
            "work_items.list_labels" => tools::work_items::list_work_item_labels(&self.client, args).await,
            "work_items.delete" => tools::work_items::handle_delete_work_item(&self.client, args).await,
            "work_items.search" => tools::work_items::search_work_items(&self.client, args).await,
            "work_items.add_labels" => tools::work_items::add_labels_to_work_item(&self.client, args).await,
            "work_items.link_page" => tools::page_links::link_page(&self.client, args).await,
            "work_items.unlink_page" => tools::page_links::unlink_page(&self.client, args).await,
            "work_items.list_pages" => tools::page_links::list_pages(&self.client, args).await,
            "objects.list_work_items" => tools::page_links::list_work_items_of_page(&self.client, args).await,

            // Comments
            "comments.list" => tools::comments::list_comments(&self.client, args).await,
            "comments.create" => tools::comments::create_comment(&self.client, args).await,
            "comments.delete" => tools::comments::handle_delete_comment(&self.client, args).await,
            "files.upload" => tools::files::upload_file(&self.client, args).await,

            // Proposals
            "proposals.list" => tools::proposals::list_proposals(&self.client, args).await,
            "proposals.get" => tools::proposals::get_proposal(&self.client, args).await,
            "proposals.create" => tools::proposals::create_proposal(&self.client, args).await,
            "proposals.create_from_result" => tools::proposals::create_proposal_from_result(&self.client, args).await,
            "check_results.create" => tools::proposals::create_check_result(&self.client, args).await,
            "release.readiness.get" => tools::release::get_release_readiness(&self.client, args).await,

            // Members
            "members.list" => tools::members::list_members(&self.client, args).await,
            "bot_operation_logs.list" => tools::operation_logs::list_bot_operation_logs(&self.client, args).await,

            // Sprints
            "sprints.create" => tools::sprints::create_sprint(&self.client, args).await,
            "sprints.list" => tools::sprints::list_sprints(&self.client, args).await,
            "sprints.stats" => tools::sprints::sprint_stats(&self.client, args).await,
            "work_items.add_sprint" => tools::sprints::membership(&self.client, args, true).await,
            "work_items.remove_sprint" => tools::sprints::membership(&self.client, args, false).await,
            "sprints.update" => tools::sprints::update_sprint(&self.client, args).await,
            "sprints.delete" => tools::sprints::handle_delete_sprint(&self.client, args).await,

            // Milestones
            "milestones.list" => tools::milestones::list_milestones(&self.client, args).await,
            "milestones.get" => tools::milestones::get_milestone(&self.client, args).await,
            "milestones.create" => tools::milestones::create_milestone(&self.client, args).await,
            "milestones.update" => tools::milestones::update_milestone(&self.client, args).await,
            "milestones.set_items" => tools::milestones::set_items(&self.client, args).await,
            "milestones.delete" => tools::milestones::handle_delete_milestone(&self.client, args).await,

            // Labels
            "labels.create" => tools::labels::create_label(&self.client, args).await,
            "labels.list" => tools::labels::list_labels(&self.client, args).await,
            "labels.list_by_project" => tools::labels::list_project_labels(&self.client, args).await,
            "labels.update" => tools::labels::update_label(&self.client, args).await,
            "labels.delete" => tools::labels::handle_delete_label(&self.client, args).await,

            // Search
            "search.all" => tools::search::search_all(&self.client, args).await,
            // PARKED(project-resources): restore with the six registrations and the resource template; see RUNNER-WORK-PACKAGES-STAGES-3-6.md P3.2
            // "code.resources.list" => tools::scenario_tools::code_resources_list(&self.client, args).await,
            // "code.directory.get" => tools::scenario_tools::code_directory_get(&self.client, args).await,
            "code.task_context.get" => tools::scenario_tools::code_task_context_get(&self.client, args).await,
            "code.change_proposal.create" => {
                tools::scenario_tools::code_change_proposal_create(&self.client, args).await
            }
            "documents.extract_summary" => tools::scenario_tools::documents_extract_summary(&self.client, args).await,
            "documents.review_risk" => tools::scenario_tools::documents_review_risk(&self.client, args).await,
            "approval.request" => tools::scenario_tools::approval_request(&self.client, args).await,
            "inspection.report" => tools::scenario_tools::inspection_report(&self.client, args).await,
            "corrective_action.propose" => tools::scenario_tools::corrective_action_propose(&self.client, args).await,

            // Flow v0.4
            "flow.feature_get" => tools::flow_features::get_flow_feature(&self.client, args).await,
            "flow.feature_set" => tools::flow_features::set_flow_feature(&self.client, args).await,
            "objects.get" => tools::objects::get_flow_object(&self.client, args).await,
            "objects.query" => tools::objects::query_flow_objects(&self.client, args).await,
            "objects.history" => tools::objects::get_flow_object_history(&self.client, args).await,
            "objects.create" => tools::objects::create_flow_object(&self.client, args).await,
            "objects.patch" => tools::objects::patch_flow_object(&self.client, args).await,
            "objects.move" => tools::objects::move_flow_object(&self.client, args).await,
            "objects.link" => tools::objects::link_flow_objects(&self.client, args).await,
            "objects.unlink" => tools::objects::unlink_flow_objects(&self.client, args).await,
            "objects.diff" => tools::objects::diff_flow_object(&self.client, args).await,
            "objects.grants_get" => tools::objects::get_flow_object_grants(&self.client, args).await,
            "objects.grants_set" => tools::objects::set_flow_object_grants(&self.client, args).await,
            "objects.inheritance_set" => tools::objects::set_flow_object_inheritance(&self.client, args).await,
            "objects.relations" => tools::objects::list_flow_object_relations(&self.client, args).await,
            "objects.search" => tools::objects::search_flow_objects(&self.client, args).await,
            "collab.projection_lag" => tools::objects::get_flow_projection_lag(&self.client, args).await,
            "collections.describe" => tools::objects::describe_collection(&self.client, args).await,
            "collections.query" => tools::objects::query_collection(&self.client, args).await,
            "records.create" => tools::objects::create_collection_record(&self.client, args).await,
            "objects.reference" => tools::objects::reference_flow_object(&self.client, args).await,
            "objects.unreference" => tools::objects::unreference_flow_object(&self.client, args).await,
            "objects.convert_preview" => tools::objects::convert_preview(&self.client, args).await,
            "objects.convert_commit" => tools::objects::convert_commit(&self.client, args).await,
            "objects.convert_status" => tools::objects::convert_status(&self.client, args).await,
            "objects.convert_retry" => tools::objects::convert_retry(&self.client, args).await,
            "objects.export" => tools::objects::export_flow_object(&self.client, args).await,
            "objects.export_workspace" => tools::objects::export_flow_workspace(&self.client, args).await,
            "objects.import_artifact" => tools::objects::import_flow_artifact(&self.client, args).await,
            "objects.import_preview" => tools::objects::import_flow_preview(&self.client, args).await,
            "objects.import_commit" => tools::objects::import_flow_commit(&self.client, args).await,
            "objects.import_status" => tools::objects::import_flow_status(&self.client, args).await,
            "collab.status" => tools::objects::flow_collab_status(&self.client, args).await,
            "objects.integrity" => tools::objects::flow_integrity(&self.client, args).await,
            "collab.compact" => tools::objects::compact_flow_document(&self.client, args).await,
            "deliveries.replay" => tools::objects::replay_flow_deliveries(&self.client, args).await,
            "collab.rebuild_projection" => tools::objects::rebuild_flow_projection(&self.client, args).await,
            "collab.repair_quarantine" => tools::objects::repair_quarantine(&self.client, args).await,
            tools::tasks::TASK_GET => tools::tasks::get(&self.client, args).await,
            tools::tasks::TASK_ACK => tools::tasks::ack(&self.client, args).await,
            tools::tasks::TASK_PROGRESS => tools::tasks::progress(&self.client, args).await,
            tools::tasks::TASK_COMPLETE => tools::tasks::complete(&self.client, args).await,
            tools::tasks::TASK_FAIL => tools::tasks::fail(&self.client, args).await,
            "flow.comments.list" => tools::flow_social::list_comments(&self.client, args).await,
            "flow.comments.create" => tools::flow_social::create_comment(&self.client, args).await,
            "flow.comments.update" => tools::flow_social::update_comment(&self.client, args).await,
            "flow.comments.delete" => tools::flow_social::delete_comment(&self.client, args).await,
            "flow.comments.resolve" => tools::flow_social::resolve_comment(&self.client, args).await,
            "flow.shares.list" => tools::flow_social::list_share_links(&self.client, args).await,
            "flow.shares.create" => tools::flow_social::create_share_link(&self.client, args).await,
            "flow.shares.revoke" => tools::flow_social::revoke_share_link(&self.client, args).await,
            "flow.appearance.set" => tools::flow_social::set_appearance(&self.client, args).await,
            "flow.appearance.upload" => tools::flow_social::upload_appearance(&self.client, args).await,
            "objects.restore" => tools::flow_social::restore_version(&self.client, args).await,
            "flow.trash.list" => tools::flow_social::list_trash(&self.client, args).await,
            "objects.purge" => tools::flow_social::purge_object(&self.client, args).await,
            "flow.mentions.list" => tools::flow_social::list_mention_candidates(&self.client, args).await,

            // Composable Spaces, Mounts & Links
            "spaces.list" => tools::spaces::list_spaces(&self.client, args).await,
            "spaces.create" => tools::spaces::create_space(&self.client, args).await,
            "spaces.update" => tools::spaces::update_space(&self.client, args).await,
            "spaces.delete" => tools::spaces::delete_space(&self.client, args).await,
            "spaces.apply_preset" => tools::spaces::apply_preset(&self.client, args).await,
            "mounts.create" => tools::spaces::create_mount(&self.client, args).await,
            "mounts.update" => tools::spaces::update_mount(&self.client, args).await,
            "mounts.delete" => tools::spaces::delete_mount(&self.client, args).await,
            "links.list" => tools::spaces::list_links(&self.client, args).await,
            "links.create" => tools::spaces::create_link(&self.client, args).await,
            "links.delete" => tools::spaces::delete_link(&self.client, args).await,

            // Stage 3 Atomic App Assembly (`sv.assembly.v1`)
            "assembly.propose" => tools::assembly::propose_assembly(&self.client, args).await,
            "assembly.list" => tools::assembly::list_assemblies(&self.client, args).await,
            "assembly.commit" => tools::assembly::commit_assembly(&self.client, args).await,

            _ => CallToolResult::error(format!("Unknown tool: {name}")),
        }
    }

    /// Test-only door for `tools::catalog`'s HTTP method witness: runs the tool body without the
    /// policy chain so that the witness sees exactly the requests the tool itself issues.
    #[cfg(test)]
    pub(crate) async fn execute_tool_for_catalog_witness(&self, name: &str, args: Value) -> CallToolResult {
        self.execute_tool(name, args).await
    }

    /// Resolves the project whose agent policy governs this call.
    ///
    /// The scope comes from [`tool_policy_scope`], i.e. from the registered schema, not
    /// from the arguments. A tool addressed by a resource id carries no trustworthy
    /// `project_id`, so the owning project is always read back from the API; a
    /// `project_id` smuggled into the arguments is never the policy subject and any
    /// disagreement with the real owner refuses the call, because a caller naming a
    /// foreign project is itself a bypass attempt. When the owner cannot be resolved the
    /// call is refused as well (fail closed).
    async fn resolve_policy_project_id(&self, tool_name: &str, args: &Value) -> Result<Option<String>, String> {
        let scope = tool_policy_scope(tool_name);
        // Workspace wide tools have their own, stricter guard below.
        if !matches!(scope, PolicyScope::WorkspaceWide | PolicyScope::WorkspaceWideAdmin) {
            reject_undeclared_ownership_arguments(tool_name, args)?;
        }
        match scope {
            // The bulk API checks each locked item owner in the mutation transaction.
            PolicyScope::WorkItemSelection => Ok(None),
            PolicyScope::WorkspaceWide | PolicyScope::WorkspaceWideAdmin => {
                // Nothing this tool touches belongs to a project, so there is no policy
                // to evaluate. Refuse anyway if the call somehow carries an ownership
                // bearing id: that means the classification and the schema disagree, and
                // the safe reading of a disagreement is "not authorized".
                self.reject_ownership_bearing_arguments(tool_name, args)?;
                Ok(None)
            }
            PolicyScope::WorkspaceOrFlowObject => {
                match (uuid_argument(args, "workspace_id")?, uuid_argument(args, "object_id")?) {
                    (Some(_), None) => Ok(None),
                    (None, Some(_)) => {
                        let owner = self.resolve_flow_object_owner(tool_name, args).await?;
                        match &owner {
                            Some(project_id) => self.reject_foreign_project_claims(tool_name, args, project_id)?,
                            None => self.reject_any_project_claim(tool_name, args)?,
                        }
                        Ok(owner)
                    }
                    _ => Err(format!(
                        "Tool '{tool_name}' requires exactly one of workspace_id or object_id"
                    )),
                }
            }
            PolicyScope::DeclaredProject { required } => match declared_project_id(args)? {
                Some(project_id) => Ok(Some(project_id)),
                None if required => {
                    tracing::warn!(
                        tool_name = %tool_name,
                        "Refusing project scoped call: no project_id to evaluate the project agent policy against"
                    );
                    Err(format!(
                        "Tool '{tool_name}' requires a project_id, so the project agent policy cannot be evaluated \
                         without one"
                    ))
                }
                None => Ok(None),
            },
            // A Flow object may belong to no project at all, unlike every other id addressed
            // resource this file governs — see `OwnerLookup::FlowObject`'s doc comment for why
            // this cannot share the generic `OwnedBy(lookup)` arm below, whose owner is always
            // mandatory.
            PolicyScope::OwnedBy(OwnerLookup::FlowObject) => {
                let owner = self.resolve_flow_object_owner(tool_name, args).await?;
                match &owner {
                    Some(project_id) => self.reject_foreign_project_claims(tool_name, args, project_id)?,
                    None => self.reject_any_project_claim(tool_name, args)?,
                }
                Ok(owner)
            }
            PolicyScope::OwnedBy(OwnerLookup::FlowConversion) => {
                let owner = self.resolve_flow_conversion_owner(tool_name, args).await?;
                match &owner {
                    Some(project_id) => self.reject_foreign_project_claims(tool_name, args, project_id)?,
                    None => self.reject_any_project_claim(tool_name, args)?,
                }
                Ok(owner)
            }
            PolicyScope::OwnedBy(lookup) => {
                let owner = self.resolve_owning_project(tool_name, lookup, args).await?;
                self.reject_foreign_project_claims(tool_name, args, &owner)?;
                Ok(Some(owner))
            }
        }
    }

    /// Refuses a call whose schema is workspace scoped (no project agent policy applies) but
    /// which was somehow called with a project-owned resource id anyway. Shared by
    /// `WorkspaceWide` and `WorkspaceWideAdmin`, which differ only in what they address, never
    /// in this guard.
    #[allow(clippy::unused_self)]
    fn reject_ownership_bearing_arguments(&self, tool_name: &str, args: &Value) -> Result<(), String> {
        if let Some((argument, _)) = OWNERSHIP_ARGUMENTS
            .iter()
            .find(|(argument, _)| args.get(*argument).is_some_and(|value| !value.is_null()))
        {
            tracing::warn!(
                tool_name = %tool_name,
                argument = %argument,
                "Refusing workspace scoped call that carries a project owned identifier"
            );
            return Err(format!(
                "Tool '{tool_name}' is registered as workspace scoped but was called with '{argument}'; \
                 refusing because the owning project would go unchecked"
            ));
        }
        Ok(())
    }

    /// Reads a Flow object's owning project back from the API, or `None` when the object
    /// belongs to no project at all — the one owner-bearing resource in this file for which
    /// that is a legitimate, expected answer rather than a resolution failure. Not cached: a
    /// v0.4 read is one call, and `project_id_cache`'s `ResolvedOwner` is typed for a
    /// mandatory `project_id`, which a projectless Flow object does not have.
    async fn resolve_flow_object_owner(&self, tool_name: &str, args: &Value) -> Result<Option<String>, String> {
        let object_id = required_owner_argument(tool_name, OwnerLookup::FlowObject, args)?;
        let response = self
            .client
            .get_flow_object(&object_id, "")
            .await
            .map_err(|error| format!("Failed to resolve owning project for flow object {object_id}: {error}"))?;
        let data = response
            .get("data")
            .ok_or_else(|| format!("API response for flow object {object_id} carries no data"))?;
        Ok(data.get("project_id").and_then(Value::as_str).map(str::to_string))
    }

    /// Reads a task's project from the task view. The API serves the view only to the task's own
    /// bot, so a task of another bot (or any caller that is not a bot) fails here with the API's
    /// refusal and never reaches the policy check or the tool.
    async fn resolve_ai_task_owner(&self, tool_name: &str, args: &Value) -> Result<String, String> {
        let (task_id, attempt) = tools::tasks::task_target(args)
            .map_err(|error| format!("Tool '{tool_name}' cannot resolve the task's project: {error}"))?;
        let cache_key = format!("ai_task:{task_id}");
        if let Some(owner) = self.cached_project_id(&cache_key).await {
            return Ok(owner.project_id);
        }
        let response = self
            .client
            .get_ai_task(&task_id, attempt)
            .await
            .map_err(|error| format!("Failed to resolve owning project for task {task_id}: {error}"))?;
        let project_id = response
            .pointer("/data/project/id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("API response for task {task_id} carries no project id"))?;
        let owner = ResolvedOwner {
            project_id,
            form_id: None,
        };
        self.cache_project_id(cache_key, &owner).await;
        Ok(owner.project_id)
    }

    async fn resolve_flow_conversion_owner(&self, tool_name: &str, args: &Value) -> Result<Option<String>, String> {
        let conversion_id = required_owner_argument(tool_name, OwnerLookup::FlowConversion, args)?;
        let path = format!("/api/v2/flow/conversions/{conversion_id}/owner");
        let response: Value = self
            .client
            .get(&path)
            .await
            .map_err(|error| format!("Failed to resolve conversion source owner {conversion_id}: {error}"))?;
        let data = response
            .get("data")
            .ok_or_else(|| format!("API response for conversion {conversion_id} carries no data"))?;
        Ok(data.get("project_id").and_then(Value::as_str).map(str::to_string))
    }

    /// Resolves the owner of a form, record or attachment. When the caller names both a
    /// record and a form, the form claim is checked against the record's real form.
    async fn resolve_form_data_owner(&self, tool_name: &str, args: &Value) -> Result<String, String> {
        let Some((target, declared_form_id)) = form_scope_target(args)? else {
            tracing::warn!(
                tool_name = %tool_name,
                "Refusing form scoped call: no form_id, record_id or attachment_id to resolve the owning project"
            );
            return Err(format!(
                "Tool '{tool_name}' carries no form_id, record_id or attachment_id, so the owning project cannot be \
                 resolved and the project agent policy cannot be evaluated"
            ));
        };

        let owner = self.lookup_project_id(&target).await?;
        if let Some(declared_form_id) = declared_form_id {
            match owner.form_id.as_deref() {
                Some(actual) if actual.eq_ignore_ascii_case(&declared_form_id) => {}
                Some(actual) => {
                    tracing::warn!(
                        tool_name = %tool_name,
                        declared_form_id = %declared_form_id,
                        owning_form_id = %actual,
                        target = %target.describe(),
                        "Refusing call: caller supplied a form_id that does not own the record"
                    );
                    return Err(format!(
                        "Tool '{tool_name}' was called with form_id '{declared_form_id}', but {} belongs to form \
                         '{actual}'; refusing to authorize a call that names a foreign form",
                        target.describe()
                    ));
                }
                None => {
                    return Err(format!(
                        "Tool '{tool_name}' was called with form_id '{declared_form_id}', but the API response for {} \
                         reports no form_id to check it against",
                        target.describe()
                    ));
                }
            }
        }
        Ok(owner.project_id)
    }

    async fn lookup_project_id(&self, target: &FormScopeTarget) -> Result<ResolvedOwner, String> {
        let cache_key = target.cache_key();
        if let Some(owner) = self.cached_project_id(&cache_key).await {
            return Ok(owner);
        }

        let response = match target {
            FormScopeTarget::Form(id) => self.client.get_form(id).await,
            FormScopeTarget::Record(id) => self.client.get_form_record(id).await,
            FormScopeTarget::Attachment(id) => self.client.get_form_attachment(id).await,
        }
        .map_err(|error| format!("Failed to resolve owning project for {}: {error}", target.describe()))?;

        let data = response.get("data");
        let form_id = data
            .and_then(|data| data.get("form_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let project_id = if let Some(project_id) = data.and_then(|data| data.get("project_id")).and_then(Value::as_str)
        {
            project_id.to_string()
        } else {
            // Payloads that only identify the owning form (attachments) are resolved
            // one level further instead of being treated as unresolvable.
            let form_id = form_id.as_deref().ok_or_else(|| {
                format!(
                    "API response for {} carries neither project_id nor form_id",
                    target.describe()
                )
            })?;
            self.fetch_form_project_id(form_id).await?
        };

        let owner = ResolvedOwner { project_id, form_id };
        self.cache_project_id(cache_key, &owner).await;
        Ok(owner)
    }

    async fn fetch_form_project_id(&self, form_id: &str) -> Result<String, String> {
        let target = FormScopeTarget::Form(form_id.to_string());
        let cache_key = target.cache_key();
        let description = target.describe();
        if let Some(owner) = self.cached_project_id(&cache_key).await {
            return Ok(owner.project_id);
        }
        let response = self
            .client
            .get_form(form_id)
            .await
            .map_err(|error| format!("Failed to resolve owning project for {description}: {error}"))?;
        self.store_owner(cache_key, &description, &response)
            .await
            .map(|owner| owner.project_id)
    }

    /// Reads the ownership fields out of an API payload and caches them. An answer that
    /// carries no `project_id` is an error, never a silent "no policy applies".
    async fn store_owner(
        &self,
        cache_key: String,
        description: &str,
        response: &Value,
    ) -> Result<ResolvedOwner, String> {
        let data = response.get("data");
        let project_id = data
            .and_then(|data| data.get("project_id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("API response for {description} carries no project_id"))?;
        let owner = ResolvedOwner {
            project_id,
            form_id: data
                .and_then(|data| data.get("form_id"))
                .and_then(Value::as_str)
                .map(str::to_string),
        };

        self.cache_project_id(cache_key, &owner).await;
        Ok(owner)
    }

    /// Refuses a call that names any project other than the resolved owner, wherever the
    /// claim is hidden (`project_id`, `projectId`, `payload.project_id`, ...).
    #[allow(clippy::unused_self)]
    fn reject_foreign_project_claims(&self, tool_name: &str, args: &Value, owner: &str) -> Result<(), String> {
        for claimed in claimed_project_ids(args) {
            if !claimed.eq_ignore_ascii_case(owner) {
                let claimed = sanitize_for_error(&claimed);
                tracing::warn!(
                    tool_name = %tool_name,
                    declared_project_id = %claimed,
                    owning_project_id = %owner,
                    "Refusing call: caller supplied a project_id that does not own the target"
                );
                return Err(format!(
                    "Tool '{tool_name}' was called with project_id '{claimed}', but the target belongs to project \
                     '{owner}'; refusing to evaluate the project agent policy against a foreign project"
                ));
            }
        }
        Ok(())
    }

    /// For an id addressed call whose target turned out to belong to no project (a Flow
    /// object with `project_id = null`): any project claim in the payload is foreign by
    /// construction, since there is no real owner to match it against, so it is refused
    /// rather than silently ignored (`mcp-surface-v1.md`: "如 payload 任意位置出现 project
    /// claim，必须拒绝而非忽略").
    #[allow(clippy::unused_self)]
    fn reject_any_project_claim(&self, tool_name: &str, args: &Value) -> Result<(), String> {
        if let Some(claimed) = claimed_project_ids(args).into_iter().next() {
            let claimed = sanitize_for_error(&claimed);
            tracing::warn!(
                tool_name = %tool_name,
                declared_project_id = %claimed,
                "Refusing call: caller supplied a project_id for a target that belongs to no project"
            );
            return Err(format!(
                "Tool '{tool_name}' was called with project_id '{claimed}', but the target belongs to no project; \
                 refusing to evaluate a project agent policy that cannot exist"
            ));
        }
        Ok(())
    }

    async fn cached_project_id(&self, cache_key: &str) -> Option<ResolvedOwner> {
        let cache = self.project_id_cache.lock().await;
        cache.get(cache_key).cloned()
    }

    async fn cache_project_id(&self, cache_key: String, owner: &ResolvedOwner) {
        let mut cache = self.project_id_cache.lock().await;
        if cache.len() >= PROJECT_ID_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(cache_key, owner.clone());
    }

    async fn enforce_project_tool_policy(&self, tool_name: &str, args: &Value) -> Result<(), String> {
        let Some(project_id) = self.resolve_policy_project_id(tool_name, args).await? else {
            return Ok(());
        };

        self.enforce_resolved_project_policy(tool_name, Some(&project_id)).await
    }

    async fn enforce_resolved_project_policy(&self, tool_name: &str, project_id: Option<&str>) -> Result<(), String> {
        let Some(project_id) = project_id else { return Ok(()) };
        let policy = self
            .client
            .get_project_agent_policy(project_id)
            .await
            .map_err(|error| format!("Failed to load project agent policy for tools/call: {error}"))?;
        // The policy subject is a validated UUID and the client rejects anything that is
        // not a `{code, message, data}` envelope, so a response that reached this point
        // really is an agent policy. Requiring the `data` object as well keeps the gate
        // fail closed if either guarantee is ever weakened.
        if !policy.get("data").is_some_and(Value::is_object) {
            return Err(format!(
                "Refusing '{tool_name}': the agent-policy response for project {project_id} carries no policy object"
            ));
        }
        if is_tool_enabled_by_policy(&policy, tool_name) {
            Ok(())
        } else {
            Err(format!(
                "Tool '{tool_name}' is disabled by project agent policy for project {project_id}"
            ))
        }
    }

    /// Whether `agent_id` (a canonical UUID) is the bot of this server's credential. The identity
    /// is asked of the API once per session; a credential that belongs to no bot (a user token) is
    /// remembered too and owns no inbox. A failed ask is not remembered.
    async fn is_own_bot(&self, agent_id: &str) -> Result<bool, ResourceError> {
        let own = self
            .bot_id
            .get_or_try_init(|| self.client.bot_identity())
            .await
            .map_err(|error| ResourceError::from_backend("Failed to identify the calling bot", &error))?;
        Ok(own.is_some_and(|own| own.to_string() == agent_id))
    }

    /// Applies the project agent policy to one `resources/read`.
    ///
    /// The resource is mapped to the tool whose policy already governs the same payload
    /// and handed to `enforce_project_tool_policy`. Ownership resolution, foreign project
    /// rejection and the ownership cache are therefore the tool path's, not a second
    /// implementation that could drift away from it: `sylvode://forms/{id}/records` is
    /// authorized by exactly the decision `form_records.list` would have made.
    async fn enforce_resource_read_policy(&self, uri: &str) -> Result<(), ResourceError> {
        match resource_policy_subject(uri).map_err(ResourceError::Invalid)? {
            ResourceSubject::Ungoverned => Ok(()),
            ResourceSubject::Tool { tool, args } => {
                self.enforce_project_tool_policy(tool, &args).await.map_err(|error| {
                    match (tool_policy_scope(tool), ResourceError::from_policy(&error)) {
                        (PolicyScope::OwnedBy(_), ResourceError::Refused("policy")) => ResourceError::NotFound,
                        (_, error) => error,
                    }
                })
            }
        }
    }

    /// The capabilities both handshakes announce, before the per-caller additions.
    ///
    /// `subscribe` is declared by the modern handshake only, and only while `[mcp] listen` is on:
    /// the legacy transports offer no push.
    fn base_capabilities(&self, tools: &Value, subscribe: bool, list_changed: bool) -> Value {
        if self.client.is_flow_only() {
            json!({ "tools": tools })
        } else {
            json!({
                "tools": tools,
                "resources": { "subscribe": subscribe, "listChanged": list_changed }
            })
        }
    }

    /// `server/discover` (modern era): static, answers without any API call.
    ///
    /// The task protocol and the instructions are for a plain caller only: a delegated server has
    /// no task tools and a Flow-only server none of this surface.
    fn handle_discover(&self, id: Option<Value>) -> JsonRpcResponse {
        // Flow-only declares `tools` alone; every other server declares what `[mcp] listen` allows.
        let tools = if self.client.is_flow_only() {
            json!({})
        } else {
            json!({ "listChanged": self.listen })
        };
        // `resources/list` of a bot holds its inbox and tasks, which change, so a plain caller of a
        // server that pushes is told when the list does.
        let list_changed = self.listen && self.applicable_mode().is_some();
        let mut capabilities = self.base_capabilities(&tools, self.listen, list_changed);
        let mut result = json!({ "supportedVersions": era::MODERN_VERSIONS });
        // The task protocol and the instructions are for a plain caller only; the tasks extension is
        // offered whenever a key ring makes task handles possible, to a delegated caller too.
        let mut extensions = serde_json::Map::new();
        if self.applicable_mode().is_some() {
            extensions.insert(
                era::TASK_PROTOCOL_EXTENSION.to_string(),
                json!({ "version": tools::entry::TASK_PROTOCOL_VERSION }),
            );
            if let Some(fields) = result.as_object_mut() {
                fields.insert("instructions".to_string(), json!(guides::SERVER_INSTRUCTIONS));
            }
        }
        if !self.client.is_flow_only() && self.settings.tasks_enabled() {
            extensions.insert(era::TASKS_EXTENSION.to_string(), json!({}));
        }
        if !extensions.is_empty()
            && let Some(fields) = capabilities.as_object_mut()
        {
            fields.insert("extensions".to_string(), Value::Object(extensions));
        }
        if let Some(fields) = result.as_object_mut() {
            fields.insert("capabilities".to_string(), capabilities);
        }
        era::decorate_modern(
            &mut result,
            CachePolicy::Ttl {
                ms: era::TTL_DISCOVER_MS,
                scope: CacheScope::Private,
            },
        );
        JsonRpcResponse::success(id, result)
    }

    /// Legacy `initialize`: echoes the requested protocol version when it is a known one.
    fn handle_initialize(&self, id: Option<Value>, params: Option<&Value>) -> JsonRpcResponse {
        let requested = params
            .and_then(|params| params.get("protocolVersion"))
            .and_then(Value::as_str);
        let mut result = json!({
            "protocolVersion": era::negotiate_legacy(requested),
            "capabilities": self.base_capabilities(&json!({ "listChanged": false }), false, false),
            "serverInfo": era::server_info()
        });

        // The task protocol and the instructions are for a plain caller only.
        if self.applicable_mode().is_some()
            && let Some(fields) = result.as_object_mut()
        {
            if let Some(capabilities) = fields.get_mut("capabilities").and_then(Value::as_object_mut) {
                capabilities.insert(
                    "experimental".to_string(),
                    json!({ "sylvode/task-protocol": { "version": tools::entry::TASK_PROTOCOL_VERSION } }),
                );
            }
            fields.insert("instructions".to_string(), json!(guides::SERVER_INSTRUCTIONS));
        }
        JsonRpcResponse::success(id, result)
    }

    /// The resource catalogue: the three guides, and for a bot caller its inbox and its active tasks.
    ///
    /// Deliberately not policy filtered, unlike `tools/list`. The guides are fixed descriptions of a
    /// *shape*, identical for every caller and free of project data. The inbox and the tasks are the
    /// calling bot's own state: the API lists only the bot's own tasks, and `resources/read` is
    /// where the data lives, and that is gated.
    ///
    /// A bot's list changes with its tasks, so it is private to the caller and its freshness is the
    /// push interval (60 s with listen, none without); a list that could not be completed is never
    /// reused.
    async fn handle_resources_list(&self, id: Option<Value>) -> JsonRpcResponse {
        let mut resources = vec![
            json!({
                "uri": "sylvode://skills/sylvode-mcp",
                "name": "Sylvode MCP Skill",
                "description": "How to work on Sylvode tasks and data: the task procedure, finding and calling tools, conventions and recipes.",
                "mimeType": "text/markdown"
            }),
            json!({
                "uri": "sylvode://skills/sylvode-mcp/tools",
                "name": "Sylvode Tool Reference",
                "description": "Every Sylvode tool with its category, whether it reads or writes, and a one line summary.",
                "mimeType": "text/markdown"
            }),
            json!({
                "uri": "sylvode://guides/workflows",
                "name": "Common Workflow Patterns",
                "description": "Recipes: fix an assigned issue, answer a mention, vote on a proposal, find and change data.",
                "mimeType": "text/markdown"
            }),
        ];
        if self.delegated.is_some() {
            // Only the static guides.
            resources.retain(|resource| {
                resource
                    .get("uri")
                    .and_then(Value::as_str)
                    .is_some_and(is_static_guide_resource)
            });
            return JsonRpcResponse::success(id, json!({ "resources": resources }));
        }
        let mut cache: Option<u64> = None;
        if self.applicable_mode().is_some() {
            let fresh = if self.listen { 60_000 } else { 0 };
            match self.bot_id.get_or_try_init(|| self.client.bot_identity()).await {
                Ok(Some(bot)) => {
                    resources.push(json!({
                        "uri": format!("sylvode://agents/{bot}/inbox"),
                        "name": "My inbox",
                        "mimeType": "application/json"
                    }));
                    let tasks = self.active_task_resources().await;
                    cache = Some(tasks.as_ref().map_or(0, |_| fresh));
                    resources.extend(tasks.into_iter().flatten());
                }
                Ok(None) => {}
                Err(_) => cache = Some(0),
            }
        }
        let mut result = json!({ "resources": resources });
        if let (Some(ttl), Some(fields)) = (cache, result.as_object_mut()) {
            fields.insert("ttlMs".to_string(), json!(ttl));
            fields.insert("cacheScope".to_string(), json!("private"));
        }
        JsonRpcResponse::success(id, result)
    }

    /// One resource per active task of the calling bot, at most [`MAX_TASK_RESOURCES`], oldest
    /// first; `None` when the API cannot be asked.
    async fn active_task_resources(&self) -> Option<Vec<Value>> {
        let answer = self.client.list_active_ai_tasks().await.ok()?;
        let mut tasks: Vec<(String, String, String)> = answer
            .get("data")?
            .as_array()?
            .iter()
            .filter_map(|task| {
                let id = task.get("task_id").and_then(Value::as_str).and_then(canonical_uuid)?;
                let created = task
                    .get("created_at")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let status = task
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                Some((created, id, status))
            })
            .collect();
        tasks.sort();
        Some(
            tasks
                .into_iter()
                .take(MAX_TASK_RESOURCES)
                .map(|(_, id, status)| {
                    json!({
                        "uri": format!("sylvode://tasks/{id}"),
                        "name": format!("Task {id}"),
                        "description": sanitize_for_error(&status),
                        "mimeType": "application/json"
                    })
                })
                .collect(),
        )
    }

    /// The URI templates a client can expand.
    ///
    /// Not policy filtered, for the same reason as `handle_resources_list`: a template is
    /// a `{project_id}` placeholder, never a project. Expanding it lands in
    /// `handle_resources_read`, which resolves the real owner and refuses when the policy
    /// does.
    #[allow(clippy::unused_self)]
    fn handle_resources_templates_list(&self, id: Option<Value>) -> JsonRpcResponse {
        if self.delegated.is_some() {
            // Every template addresses data, and delegated callers reach data through the
            // scope-checked tools only.
            return JsonRpcResponse::success(id, json!({ "resourceTemplates": [] }));
        }
        let templates = vec![
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/issues",
                "name": "Project Issues",
                "description": "List issues for a specific project",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/forms",
                "name": "Project Forms",
                "description": "List universal forms for a specific project",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://forms/{form_id}",
                "name": "Form Schema",
                "description": "Read one universal form schema and display metadata",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://forms/{form_id}/records",
                "name": "Form Records",
                "description": "List records for one universal form",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://forms/{form_id}/events",
                "name": "Form Events",
                "description": "Read recent business events for one universal form",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://form-records/{record_id}",
                "name": "Form Record",
                "description": "Read one universal form record",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://form-records/{record_id}/events",
                "name": "Form Record Events",
                "description": "Read recent business events for one universal form record",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/context",
                "name": "Project Context",
                "description": "Read project type, resources, governance, workflow, and policy in one context payload",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/governance",
                "name": "Project Governance",
                "description": "Read governance, workflow, and recent decision context for a project",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/agent-policy",
                "name": "Project Agent Policy",
                "description": "Read effective MCP/AI action policy for a project",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/release-readiness",
                "name": "Project Release Readiness",
                "description": "Read acceptance gates, blockers, and release readiness evidence for a project",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/type",
                "name": "Project Type",
                "description": "Read project type, settings, and scenario metadata for a project",
                "mimeType": "application/json"
            }),
            // PARKED(project-resources): restore with the six registrations and the resource template; see RUNNER-WORK-PACKAGES-STAGES-3-6.md P3.2
            // json!({
            //     "uriTemplate": "sylvode://projects/{project_id}/resources",
            //     "name": "Project Resources",
            //     "description": "Read project resources of kind directory or custom",
            //     "mimeType": "application/json"
            // }),
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/recent-decisions",
                "name": "Project Recent Decisions",
                "description": "Read recent decision context available to project agents",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://projects/{project_id}/sprints",
                "name": "Project Sprints",
                "description": "List sprints for a specific project",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://issues/{identifier}",
                "name": "Issue by Identifier",
                "description": "Get issue details by human-readable identifier (e.g. PRX-42)",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://tasks/{task_id}",
                "name": "Agent Task",
                "description": "Read one task of this bot (current attempt): status, plan, progress and result",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://drafts/{draft_id}",
                "name": "Draft",
                "description": "Read one draft you may see: a proposal waiting for review or a write held for approval, with its status and result",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://agents/{agent_id}/inbox",
                "name": "Agent Inbox",
                "description": "The open tasks of this bot; agent_id is the bot's own id",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://objects/{object_id}",
                "name": "Flow Object",
                "description": "Read one Flow object's semantic JSON projection",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://objects/{object_id}/history?limit={limit}",
                "name": "Flow Object History",
                "description": "Read a bounded history page for one Flow object",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://objects/{object_id}/schema",
                "name": "Flow Object Schema",
                "description": "Read the visible schema for one Flow object",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://collections/{collection_id}/records?cursor={cursor}&limit={limit}",
                "name": "Flow Collection Records",
                "description": "Read one policy-filtered page of Collection records",
                "mimeType": "application/json"
            }),
            json!({
                "uriTemplate": "sylvode://workspaces/{workspace_id}/navigator?project_id={project_id}",
                "name": "Flow Navigator",
                "description": "Read a policy-filtered workspace or project navigator",
                "mimeType": "application/json"
            }),
        ];

        JsonRpcResponse::success(id, json!({ "resourceTemplates": templates }))
    }

    /// `resources/read`: the answer is the contents of [`Self::read_resource`], or the JSON-RPC
    /// error its failure maps to in the caller's era.
    async fn handle_resources_read(&self, id: Option<Value>, params: Option<Value>, era: &Era) -> JsonRpcResponse {
        let requested_uri = match params
            .as_ref()
            .and_then(|value| value.get("uri"))
            .and_then(Value::as_str)
        {
            Some(uri) if !uri.is_empty() => uri.to_string(),
            _ => {
                return JsonRpcResponse::error(id, JsonRpcError::invalid_params("Missing required field: uri"));
            }
        };
        match self.read_resource(&requested_uri).await {
            Ok(read) => JsonRpcResponse::success(
                id,
                json!({ "contents": [{ "uri": requested_uri, "mimeType": read.mime_type, "text": read.text }] }),
            ),
            Err(error) => JsonRpcResponse::error(id, error.into_rpc_error(&requested_uri, era.is_modern())),
        }
    }

    /// Reads one resource: the delegated gate, the project agent policy, then the arm of the URI.
    ///
    /// `uri` is the text the client sent; it is never normalised.
    async fn read_resource(&self, uri: &str) -> Result<ResourceRead, ResourceError> {
        if self.delegated.is_some() && !is_static_guide_resource(uri) {
            tracing::warn!(
                uri = %sanitize_for_error(uri),
                "Refusing resources/read: the resource is not available to connected applications"
            );
            return Err(ResourceError::Refused(REFUSED_NOT_AVAILABLE));
        }

        // `resources/read` serves the same project owned payloads `tools/call` does, so it
        // is gated by the same project agent policy. Without this the resource door is a
        // complete bypass of every capability an administrator disabled on the tool door.
        if let Err(error) = self.enforce_resource_read_policy(uri).await {
            tracing::warn!(
                uri = %sanitize_for_error(uri),
                "Refusing resources/read: the project agent policy does not authorize it"
            );
            return Err(error);
        }

        match uri {
            "sylvode://skills/sylvode-mcp" => return Ok(ResourceRead::markdown(guides::SKILL_MD)),
            "sylvode://skills/sylvode-mcp/tools" => return Ok(ResourceRead::markdown(guides::TOOLS_MD)),
            "sylvode://guides/workflows" => return Ok(ResourceRead::markdown(guides::RECIPES_MD)),
            _ => {}
        }

        if let Some((object_id, query)) = parse_flow_object_resource_uri(uri, "/history") {
            return ResourceRead::from_api(
                self.client.get_flow_object_history(object_id, query).await,
                "Failed to read Flow object history resource",
            );
        }

        if let Some((object_id, query)) = parse_flow_object_resource_uri(uri, "/schema") {
            return ResourceRead::from_api(
                self.client
                    .get::<Value>(&format!("/api/v2/flow/objects/{object_id}/schema{query}"))
                    .await,
                "Failed to read Flow object schema resource",
            );
        }

        if let Some((object_id, query)) = parse_flow_object_resource_uri(uri, "") {
            return ResourceRead::from_api(
                self.client.get_flow_object(object_id, query).await,
                "Failed to read Flow object resource",
            );
        }

        if let Some((collection_id, query)) = parse_collection_records_resource_uri(uri) {
            return ResourceRead::from_api(
                self.client
                    .get::<Value>(&format!("/api/v2/flow/collections/{collection_id}/records{query}"))
                    .await,
                "Failed to read Flow Collection records resource",
            );
        }

        if let Some((workspace_id, query)) = parse_navigator_resource_uri(uri) {
            let navigator = match self.client.flow_scope_id(workspace_id).await {
                Ok(scope) => {
                    self.client
                        .get::<Value>(&format!("/api/v2/flow/scopes/{scope}/navigator{query}"))
                        .await
                }
                Err(error) => Err(error),
            };
            return ResourceRead::from_api(navigator, "Failed to read Flow navigator resource");
        }

        if let Some(project_id) = parse_project_resource_uri(uri, "/issues") {
            return ResourceRead::from_api(
                self.client
                    .list_work_items(
                        project_id,
                        &ListWorkItemsQuery {
                            page: Some(1),
                            per_page: Some(50),
                            ..ListWorkItemsQuery::default()
                        },
                    )
                    .await,
                "Failed to read project issues resource",
            );
        }

        if let Some(project_id) = parse_project_resource_uri(uri, "/forms") {
            return ResourceRead::from_api(
                self.client.list_forms(project_id, None, None).await,
                "Failed to read project forms resource",
            );
        }

        if let Some(form_id) = parse_form_resource_uri(uri, "") {
            return ResourceRead::from_api(self.client.get_form(form_id).await, "Failed to read form resource");
        }

        if let Some(form_id) = parse_form_resource_uri(uri, "/records") {
            return ResourceRead::from_api(
                self.client
                    .list_form_records(form_id, &ListRecordsQuery::default())
                    .await,
                "Failed to read form records resource",
            );
        }

        if let Some(form_id) = parse_form_resource_uri(uri, "/events") {
            return ResourceRead::from_api(
                self.client.list_form_events(form_id, None, None, None).await,
                "Failed to read form events resource",
            );
        }

        if let Some(record_id) = parse_form_record_resource_uri(uri, "") {
            return ResourceRead::from_api(
                self.client.get_form_record(record_id).await,
                "Failed to read form record resource",
            );
        }

        if let Some(record_id) = parse_form_record_resource_uri(uri, "/events") {
            return ResourceRead::from_api(
                self.client.list_form_record_events(record_id, None, None, None).await,
                "Failed to read form record events resource",
            );
        }

        if let Some(project_id) = parse_project_resource_uri(uri, "/context") {
            return ResourceRead::from_api(
                self.client.get_project_context(project_id).await,
                "Failed to read project context",
            );
        }

        if let Some(project_id) = parse_project_resource_uri(uri, "/governance") {
            return ResourceRead::from_api(
                self.client.get_project_governance_context(project_id).await,
                "Failed to read project governance",
            );
        }

        if let Some(project_id) = parse_project_resource_uri(uri, "/agent-policy") {
            return ResourceRead::from_api(
                self.client.get_project_agent_policy(project_id).await,
                "Failed to read project agent policy",
            );
        }

        if let Some(project_id) = parse_project_resource_uri(uri, "/release-readiness") {
            return ResourceRead::from_api(
                self.client.get_project_release_readiness(project_id).await,
                "Failed to read project release readiness",
            );
        }

        if let Some(project_id) = parse_project_resource_uri(uri, "/type") {
            return ResourceRead::from_api(
                self.client.get_project(project_id).await,
                "Failed to read project type resource",
            );
        }

        // PARKED(project-resources): restore with the six registrations and the resource template; see RUNNER-WORK-PACKAGES-STAGES-3-6.md P3.2
        // if let Some(project_id) = parse_project_resource_uri(uri, "/resources") {
        //     return ResourceRead::from_api(
        //         self.client.list_project_resources(project_id).await,
        //         "Failed to read project resources",
        //     );
        // }

        if let Some(project_id) = parse_project_resource_uri(uri, "/recent-decisions") {
            return ResourceRead::from_api(
                self.client
                    .get_project_governance_context(project_id)
                    .await
                    .map(|governance| {
                        governance
                            .get("data")
                            .and_then(|data| data.get("recent_decisions"))
                            .cloned()
                            .unwrap_or_else(|| json!([]))
                    }),
                "Failed to read project recent decisions",
            );
        }

        if let Some(project_id) = parse_project_resource_uri(uri, "/sprints") {
            return ResourceRead::from_api(
                self.client.list_sprints(project_id).await,
                "Failed to read project sprints resource",
            );
        }

        if let Some(identifier) = parse_issue_identifier_uri(uri) {
            return ResourceRead::from_api(
                self.client.get_work_item_by_identifier(&identifier).await,
                "Failed to read issue resource",
            );
        }

        // Only the task's own bot may read it, and the API answers another bot's task as not
        // found; the id was validated by the policy step above.
        if let Some(task_id) = parse_task_resource_uri(uri).and_then(canonical_uuid) {
            return ResourceRead::from_api(
                self.client.get_ai_task_current(&task_id).await,
                "Failed to read task resource",
            );
        }

        // A draft: the API answers one the caller may not read, and one that does not exist, alike.
        if let Some(draft_id) = parse_draft_resource_uri(uri).and_then(canonical_uuid) {
            return ResourceRead::from_api(self.client.get_draft(&draft_id).await, "Failed to read draft resource");
        }

        // The inbox of the caller's own bot only: any other agent id is not found, without a
        // call that could tell whether that bot exists.
        if let Some(agent_id) = parse_agent_inbox_resource_uri(uri).and_then(canonical_uuid) {
            if !self.is_own_bot(&agent_id).await? {
                return Err(ResourceError::NotFound);
            }
            return ResourceRead::from_api(
                self.client.list_active_ai_tasks().await,
                "Failed to read agent inbox resource",
            );
        }

        Err(ResourceError::NotFound)
    }
}

/// `data.reason` of a refusal for a delegated caller that asks for anything but a static guide.
const REFUSED_NOT_AVAILABLE: &str = "not_available_to_connected_applications";

/// The text of one resource, as `resources/read` answers it. A read always has exactly one
/// content block, so a successful answer never carries an empty `contents` array.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResourceRead {
    mime_type: &'static str,
    text: String,
}

impl ResourceRead {
    fn markdown(text: &str) -> Self {
        Self {
            mime_type: "text/markdown",
            text: text.to_string(),
        }
    }

    /// The JSON payload of an API read, or the failure mapped to the error of a resource read.
    /// `context` names the read in the message of a backend failure.
    fn from_api(result: Result<impl std::fmt::Display, String>, context: &str) -> Result<Self, ResourceError> {
        result
            .map(|payload| Self {
                mime_type: "application/json",
                text: payload.to_string(),
            })
            .map_err(|error| ResourceError::from_backend(context, &error))
    }
}

/// Why one `resources/read` failed, before the era decides how to say it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ResourceError {
    /// No such resource: a URI shape this server does not serve, or an object the API does not
    /// know (or will not show).
    NotFound,
    /// The caller may not read it; the reason is `data.reason` of the answer.
    Refused(&'static str),
    /// An id inside the URI is not valid; the text names the field.
    Invalid(String),
    /// The backend failed; the text is the message of a `-32603` answer.
    Backend(String),
    /// The API rejected the caller's credential (`401`). A read answers it like [`Self::Backend`];
    /// a subscription check takes it as final, because a retry with the same credential cannot pass.
    Rejected(String),
}

impl ResourceError {
    /// Hidden and missing objects have the same wire error. The detail of other backend
    /// failures goes to the log. The response names only the operation that failed.
    fn from_backend(context: &str, error: &str) -> Self {
        match classify_api_error(error) {
            ApiErrorClass::NotFound | ApiErrorClass::Forbidden => Self::NotFound,
            ApiErrorClass::Unauthorized => {
                tracing::info!(context, "The API rejected the credential of a resource read");
                Self::Rejected(context.to_string())
            }
            ApiErrorClass::Other => {
                tracing::warn!(context, detail = %sanitize_for_error(error), "A resource read failed in the backend");
                Self::Backend(context.to_string())
            }
        }
    }

    /// A failure of the policy check. A lookup the API failed is classified like a read; text
    /// that is no API failure is the policy's own refusal.
    fn from_policy(error: &str) -> Self {
        match classify_api_error(error) {
            ApiErrorClass::NotFound | ApiErrorClass::Forbidden => Self::NotFound,
            ApiErrorClass::Unauthorized if is_backend_failure(error) => {
                Self::Rejected("Failed to check the access policy of the resource".to_string())
            }
            ApiErrorClass::Other if is_backend_failure(error) => {
                tracing::warn!(detail = %sanitize_for_error(error), "The resource access check failed in the backend");
                Self::Backend("Failed to check the access policy of the resource".to_string())
            }
            ApiErrorClass::Unauthorized | ApiErrorClass::Other => Self::Refused("policy"),
        }
    }

    /// The JSON-RPC error of this failure for the requested `uri`. Messages never carry the URI
    /// text; `data.uri` does, unchanged.
    fn into_rpc_error(self, uri: &str, modern: bool) -> JsonRpcError {
        match self {
            Self::NotFound if modern => JsonRpcError::resource_not_found(uri),
            Self::NotFound => JsonRpcError::resource_not_found_legacy(uri),
            Self::Refused(reason) => JsonRpcError::resource_refused(uri, reason),
            Self::Invalid(message) => JsonRpcError::invalid_params(message),
            Self::Backend(message) | Self::Rejected(message) => JsonRpcError::internal_error(message),
        }
    }
}

/// What the "Handling MCP request" line adds to the method: the protocol version, the tool, the
/// digests of the sealed values a request carries and the `background` flag. Digests only: the
/// values themselves never reach a log.
struct RequestDetails {
    version: String,
    tool: Option<String>,
    target: Option<String>,
    rs_in: Option<String>,
    task: Option<String>,
    background: bool,
}

impl RequestDetails {
    fn of(era: &Era, req: &JsonRpcRequest) -> Self {
        let params = req.params.as_ref();
        let text = |key: &str| params.and_then(|params| params.get(key)).and_then(Value::as_str);
        let version = era.modern_version().map_or_else(
            || {
                if req.method == "initialize" {
                    era::negotiate_legacy(text("protocolVersion")).to_string()
                } else {
                    "-".to_string()
                }
            },
            str::to_string,
        );
        let clean = |value: &str| sanitize_for_error(value).chars().take(64).collect::<String>();
        let tool = (req.method == "tools/call").then(|| text("name").map(clean)).flatten();
        let target = tool
            .as_deref()
            .filter(|tool| matches!(*tool, tools::entry::READ | tools::entry::WRITE))
            .and_then(|_| {
                params
                    .and_then(|params| params.get("arguments"))
                    .and_then(|arguments| arguments.get("tool"))
                    .and_then(Value::as_str)
                    .map(clean)
            });
        let background = params.is_some_and(|params| {
            params.get("background").and_then(Value::as_bool) == Some(true)
                || params
                    .get("_meta")
                    .and_then(|meta| meta.get("io.openprx/background"))
                    .and_then(Value::as_bool)
                    == Some(true)
        });
        Self {
            version,
            tool,
            target,
            rs_in: text("requestState").map(digest12),
            task: text("taskId").map(digest12),
            background,
        }
    }
}

/// The "Answered MCP request" line: the result class, the digests of what the answer carries and the
/// facts the request noted on the way.
fn log_answer(method: &str, era: &Era, response: &JsonRpcResponse, notes: &RequestNotes, started: std::time::Instant) {
    let result = response.result.as_ref();
    let class = match (&response.error, result) {
        (Some(error), _) => format!("error:{}", error.code),
        (None, Some(result)) => result
            .get("resultType")
            .and_then(Value::as_str)
            .unwrap_or("complete")
            .to_string(),
        (None, None) => "none".to_string(),
    };
    let text = |key: &str| result.and_then(|result| result.get(key)).and_then(Value::as_str);
    let is_task_method = method.starts_with("tasks/");
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let poll_ms = result
        .and_then(|result| result.get("pollIntervalMs"))
        .and_then(serde_json::Value::as_u64);
    tracing::info!(
        method = %method,
        era = era.label(),
        result = %class,
        rs_out = text("requestState").map(digest12),
        task_out = text("taskId").filter(|_| !is_task_method).map(digest12),
        status = text("status"),
        poll_ms,
        outcome = notes.get("outcome"),
        elicit = notes.get("elicit"),
        fields = notes.get("fields"),
        approval = notes.get("approval"),
        rs_check = notes.get("rs_check"),
        ms,
        "Answered MCP request"
    );
}

/// The kind of a JSON-RPC id for the request log; the id itself is never logged.
pub const fn id_kind(id: Option<&Value>) -> &'static str {
    match id {
        None => "none",
        Some(Value::String(_)) => "string",
        Some(Value::Number(_)) => "number",
        Some(_) => "other",
    }
}

/// The client name for the request log: from the modern `_meta` or the legacy `initialize`
/// parameters, sanitised and truncated.
fn client_label(era: &Era, req: &JsonRpcRequest) -> String {
    let name = match era {
        Era::Modern { client_info, .. } => client_info.as_ref().and_then(|info| info.get("name")),
        Era::Legacy if req.method == "initialize" => req
            .params
            .as_ref()
            .and_then(|params| params.get("clientInfo"))
            .and_then(|info| info.get("name")),
        Era::Legacy => None,
    };
    name.and_then(Value::as_str)
        .map_or_else(String::new, |name| sanitize_for_error(name).chars().take(64).collect())
}

/// Adds the modern fields to a successful result: `resultType`, `serverInfo`, the cache policy of
/// the method and, for `tools/call`, `structuredContent` when the first text block is JSON.
fn decorate_modern_response(
    method: &str,
    tool: Option<&str>,
    static_guide_read: bool,
    tools_ttl_ms: u64,
    mut response: JsonRpcResponse,
) -> JsonRpcResponse {
    let Some(result) = response.result.as_mut() else {
        return response;
    };
    let cache = match method {
        "server/discover" => return response,
        "tools/list" => CachePolicy::Ttl {
            ms: tools_ttl_ms,
            scope: CacheScope::Private,
        },
        // A bot's resource list carries its own freshness (private, short): leave it alone.
        "resources/list" if result.get("cacheScope").is_some() => CachePolicy::None,
        "resources/list" | "resources/templates/list" => CachePolicy::Ttl {
            ms: era::TTL_CATALOGUE_MS,
            scope: CacheScope::Public,
        },
        "resources/read" if static_guide_read => CachePolicy::Ttl {
            ms: era::TTL_CATALOGUE_MS,
            scope: CacheScope::Public,
        },
        "resources/read" => CachePolicy::Ttl {
            ms: era::TTL_BOARD_MS,
            scope: CacheScope::Private,
        },
        _ => CachePolicy::None,
    };
    if method == "tools/call" && result.get("resultType").is_none_or(|kind| kind == "complete") {
        set_structured_content(result, tool);
    }
    era::decorate_modern(result, cache);
    response
}

/// `structuredContent` of a modern `tools/call` result.
///
/// Never on an `isError` result. For a tool with an `outputSchema` it is the typed value of the first
/// text block, and only when that value satisfies the schema (a server must conform to its own
/// schema; on a mismatch it is left out and a warning logged). For every other tool it is the first
/// text block when that is a JSON object or array. A value already set (the held-write answer) stays.
fn set_structured_content(result: &mut Value, tool: Option<&str>) {
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let parsed = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| blocks.first())
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .and_then(|block| block.get("text"))
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    let structured = match tool.and_then(tools::output_schemas::output_schema) {
        Some(schema) => parsed.filter(|value| {
            let conforms = tools::schema_check::validate(&schema, value).is_ok();
            if !conforms {
                tracing::warn!(
                    tool = tool,
                    "The result does not match the tool's outputSchema; structuredContent omitted"
                );
            }
            conforms
        }),
        None => parsed.filter(|value| value.is_object() || value.is_array()),
    };
    if let (Some(structured), Some(fields)) = (structured, result.as_object_mut())
        && !fields.contains_key("structuredContent")
    {
        fields.insert("structuredContent".to_string(), structured);
    }
}

/// Adds `outputSchema` to the listed tools that declare one.
fn attach_output_schemas(listing: &mut Value) {
    let Some(entries) = listing.get_mut("tools").and_then(Value::as_array_mut) else {
        return;
    };
    for entry in entries {
        let schema = entry
            .get("name")
            .and_then(Value::as_str)
            .and_then(tools::output_schemas::output_schema);
        if let (Some(schema), Some(fields)) = (schema, entry.as_object_mut()) {
            fields.insert("outputSchema".to_string(), schema);
        }
    }
}

/// `sylvode://projects/{project_id}/<suffix>` -> the tool whose project agent policy
/// governs the very same payload.
///
/// `/recent-decisions` maps to `context.get_governance` because that is the call it is
/// served from: it reads the governance context and returns one field of it, so it can
/// carry no weaker authorization than the whole document does.
const PROJECT_RESOURCE_POLICY_TOOLS: [(&str, &str); 9] = [
    ("/issues", "work_items.list"),
    ("/forms", "forms.list"),
    ("/context", "context.get_project"),
    ("/governance", "context.get_governance"),
    ("/agent-policy", "context.get_agent_policy"),
    ("/release-readiness", "release.readiness.get"),
    ("/type", "projects.get"),
    // PARKED(project-resources): restore with the six registrations and the resource template; see RUNNER-WORK-PACKAGES-STAGES-3-6.md P3.2
    // ("/resources", "project_resources.list"),
    ("/recent-decisions", "context.get_governance"),
    ("/sprints", "sprints.list"),
];

/// `sylvode://forms/{form_id}<suffix>` -> the governing tool. The empty suffix is last
/// because it matches the bare form URI only (`parse_form_resource_uri` refuses a
/// remainder containing `/`), and reading it last keeps that intent obvious.
const FORM_RESOURCE_POLICY_TOOLS: [(&str, &str); 3] = [
    ("/records", "form_records.list"),
    ("/events", "events.tail"),
    ("", "forms.get"),
];

/// `sylvode://form-records/{record_id}<suffix>` -> the governing tool.
const FORM_RECORD_RESOURCE_POLICY_TOOLS: [(&str, &str); 2] = [("/events", "events.tail"), ("", "form_records.get")];

/// The tool that governs `sylvode://issues/{identifier}`.
const ISSUE_IDENTIFIER_POLICY_TOOL: &str = "work_items.get_by_identifier";

/// What decides whether one `resources/read` is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ResourceSubject {
    /// Served from process memory, or from a workspace wide catalogue that no project
    /// agent policy can govern — the equivalent tools are `PolicyScope::WorkspaceWide`,
    /// so there is no policy to consult and nothing project owned to leak.
    Ungoverned,
    /// Governed exactly like `tool` invoked with `args`.
    Tool { tool: &'static str, args: Value },
}

/// Classifies a `resources/read` URI into the policy subject that governs it.
///
/// The match order mirrors `handle_resources_read` one for one, and
/// `every_readable_resource_uri_is_governed_like_its_tool` pins the whole pairing, so a
/// resource cannot be served through a door this function does not recognise.
///
/// An id lifted out of a URI is only accepted once it parses as a canonical UUID. That is
/// the same guard the tool path applies to `project_id`, and for the same reason: the
/// value is interpolated into the API URL that both the policy lookup and the read
/// itself address, so a value that could reshape that URL must never reach either.
fn resource_policy_subject(uri: &str) -> Result<ResourceSubject, String> {
    // The guides are compile time constants.
    if matches!(
        uri,
        "sylvode://skills/sylvode-mcp" | "sylvode://skills/sylvode-mcp/tools" | "sylvode://guides/workflows"
    ) {
        return Ok(ResourceSubject::Ungoverned);
    }

    if let Some((object_id, _)) = parse_flow_object_resource_uri(uri, "/history") {
        return Ok(ResourceSubject::Tool {
            tool: "objects.history",
            args: json!({"object_id":canonical_resource_id(object_id,"object_id")?}),
        });
    }
    if let Some((object_id, _)) = parse_flow_object_resource_uri(uri, "/schema") {
        return Ok(ResourceSubject::Tool {
            tool: "objects.get",
            args: json!({"object_id":canonical_resource_id(object_id,"object_id")?}),
        });
    }
    if let Some((object_id, _)) = parse_flow_object_resource_uri(uri, "") {
        return Ok(ResourceSubject::Tool {
            tool: "objects.get",
            args: json!({"object_id":canonical_resource_id(object_id,"object_id")?}),
        });
    }
    if let Some((collection_id, _)) = parse_collection_records_resource_uri(uri) {
        return Ok(ResourceSubject::Tool {
            tool: "collections.query",
            args: json!({"collection_id":canonical_resource_id(collection_id,"collection_id")?}),
        });
    }
    if let Some((workspace_id, query)) = parse_navigator_resource_uri(uri) {
        let mut args = json!({"workspace_id":canonical_resource_id(workspace_id,"workspace_id")?});
        if let Some(project_id) = resource_query_parameter(query, "project_id") {
            args.as_object_mut()
                .ok_or("navigator policy arguments were not an object")?
                .insert(
                    "project_id".to_string(),
                    json!(canonical_resource_id(project_id, "project_id")?),
                );
        }
        return Ok(ResourceSubject::Tool {
            tool: "objects.query",
            args,
        });
    }

    for (suffix, tool) in PROJECT_RESOURCE_POLICY_TOOLS {
        if let Some(project_id) = parse_project_resource_uri(uri, suffix) {
            return Ok(ResourceSubject::Tool {
                tool,
                args: json!({ "project_id": canonical_resource_id(project_id, "project_id")? }),
            });
        }
    }

    for (suffix, tool) in FORM_RESOURCE_POLICY_TOOLS {
        if let Some(form_id) = parse_form_resource_uri(uri, suffix) {
            return Ok(ResourceSubject::Tool {
                tool,
                args: json!({ "form_id": canonical_resource_id(form_id, "form_id")? }),
            });
        }
    }

    for (suffix, tool) in FORM_RECORD_RESOURCE_POLICY_TOOLS {
        if let Some(record_id) = parse_form_record_resource_uri(uri, suffix) {
            return Ok(ResourceSubject::Tool {
                tool,
                args: json!({ "record_id": canonical_resource_id(record_id, "record_id")? }),
            });
        }
    }

    // A task and an inbox are the calling bot's own state: the API answers another bot's task as
    // not found and `is_own_bot` refuses another agent id, so no project policy applies. The ids
    // are still validated before they reach a URL.
    if let Some(task_id) = parse_task_resource_uri(uri) {
        canonical_resource_id(task_id, "task_id")?;
        return Ok(ResourceSubject::Ungoverned);
    }
    if let Some(agent_id) = parse_agent_inbox_resource_uri(uri) {
        canonical_resource_id(agent_id, "agent_id")?;
        return Ok(ResourceSubject::Ungoverned);
    }
    // A draft is authorised by the API read itself, as the caller.
    if let Some(draft_id) = parse_draft_resource_uri(uri) {
        canonical_resource_id(draft_id, "draft_id")?;
        return Ok(ResourceSubject::Ungoverned);
    }

    if let Some(identifier) = parse_issue_identifier_uri(uri) {
        // Validated with the allowlist the tool path uses, and the exact string that
        // passed is the one the policy is evaluated against — an identifier that only
        // becomes acceptable after trimming would authorize a different read than the
        // dispatch below performs.
        let args = json!({ "identifier": identifier.as_str() });
        if identifier_argument(&args)?.as_deref() != Some(identifier.as_str()) {
            return Err(format!(
                "Invalid params: issue identifier '{}' is not a work item identifier",
                sanitize_for_error(&identifier)
            ));
        }
        return Ok(ResourceSubject::Tool {
            tool: ISSUE_IDENTIFIER_POLICY_TOOL,
            args,
        });
    }

    // Nothing matched, so `handle_resources_read` reaches no backend for this URI and
    // answers "Unknown resource URI". There is no data access to authorize.
    Ok(ResourceSubject::Ungoverned)
}

/// A project owned id lifted out of a resource URI, or an error that refuses the read.
fn canonical_resource_id(raw: &str, field: &str) -> Result<String, String> {
    canonical_uuid(raw).ok_or_else(|| {
        format!(
            "Invalid params: {field} '{}' is not a canonical UUID",
            sanitize_for_error(raw)
        )
    })
}

fn split_resource_query(uri: &str) -> (&str, &str) {
    match uri.split_once('?') {
        Some((path, _query)) => (path, &uri[path.len()..]),
        None => (uri, ""),
    }
}

fn resource_query_parameter<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query
        .strip_prefix('?')?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(name, value)| (name == key && !value.is_empty()).then_some(value))
}

fn parse_flow_object_resource_uri<'a>(uri: &'a str, suffix: &str) -> Option<(&'a str, &'a str)> {
    let (path, query) = split_resource_query(uri);
    let object_id = path.strip_prefix("sylvode://objects/")?.strip_suffix(suffix)?;
    if object_id.is_empty() || object_id.contains('/') {
        return None;
    }
    Some((object_id, query))
}

fn parse_collection_records_resource_uri(uri: &str) -> Option<(&str, &str)> {
    let (path, query) = split_resource_query(uri);
    let collection_id = path.strip_prefix("sylvode://collections/")?.strip_suffix("/records")?;
    if collection_id.is_empty() || collection_id.contains('/') {
        return None;
    }
    Some((collection_id, query))
}

fn parse_navigator_resource_uri(uri: &str) -> Option<(&str, &str)> {
    let (path, query) = split_resource_query(uri);
    let workspace_id = path.strip_prefix("sylvode://workspaces/")?.strip_suffix("/navigator")?;
    if workspace_id.is_empty() || workspace_id.contains('/') {
        return None;
    }
    Some((workspace_id, query))
}

fn parse_project_resource_uri<'a>(uri: &'a str, suffix: &str) -> Option<&'a str> {
    let project_id = uri.strip_prefix("sylvode://projects/")?.strip_suffix(suffix)?;
    if project_id.is_empty() || project_id.contains('/') {
        return None;
    }
    Some(project_id)
}

fn parse_form_resource_uri<'a>(uri: &'a str, suffix: &str) -> Option<&'a str> {
    let form_id = uri.strip_prefix("sylvode://forms/")?.strip_suffix(suffix)?;
    if form_id.is_empty() || form_id.contains('/') {
        return None;
    }
    Some(form_id)
}

fn parse_form_record_resource_uri<'a>(uri: &'a str, suffix: &str) -> Option<&'a str> {
    let record_id = uri.strip_prefix("sylvode://form-records/")?.strip_suffix(suffix)?;
    if record_id.is_empty() || record_id.contains('/') {
        return None;
    }
    Some(record_id)
}

pub(crate) fn parse_issue_identifier_uri(uri: &str) -> Option<String> {
    let identifier = uri.strip_prefix("sylvode://issues/")?;
    if identifier.is_empty() || identifier.contains('/') {
        return None;
    }

    Some(identifier.to_string())
}

/// `sylvode://tasks/{task_id}` -> the id text as written.
pub(crate) fn parse_task_resource_uri(uri: &str) -> Option<&str> {
    let task_id = uri.strip_prefix("sylvode://tasks/")?;
    if task_id.is_empty() || task_id.contains('/') || task_id.contains('?') {
        return None;
    }
    Some(task_id)
}

/// `sylvode://drafts/{draft_id}` -> the id text as written.
pub(crate) fn parse_draft_resource_uri(uri: &str) -> Option<&str> {
    let draft_id = uri.strip_prefix("sylvode://drafts/")?;
    if draft_id.is_empty() || draft_id.contains('/') || draft_id.contains('?') {
        return None;
    }
    Some(draft_id)
}

/// `sylvode://agents/{agent_id}/inbox` -> the id text as written.
pub(crate) fn parse_agent_inbox_resource_uri(uri: &str) -> Option<&str> {
    let agent_id = uri.strip_prefix("sylvode://agents/")?.strip_suffix("/inbox")?;
    if agent_id.is_empty() || agent_id.contains('/') || agent_id.contains('?') {
        return None;
    }
    Some(agent_id)
}

/// The project whose policy filters `tools/list`. Validated as a UUID for the same
/// reason the `tools/call` gate is: the value is interpolated into the policy URL.
fn extract_tools_list_project_id(params: Option<&Value>) -> Result<Option<String>, String> {
    let Some(params) = params else {
        return Ok(None);
    };
    let Some(raw) = params
        .get("project_id")
        .or_else(|| params.get("projectId"))
        .or_else(|| params.get("context").and_then(|context| context.get("project_id")))
        .or_else(|| params.get("context").and_then(|context| context.get("projectId")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    canonical_uuid(raw).map(Some).ok_or_else(|| {
        format!(
            "Invalid params: project_id '{}' is not a canonical UUID",
            sanitize_for_error(raw)
        )
    })
}

fn string_argument(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Parses the canonical UUID text the API uses for every primary key
/// (`8-4-4-4-12` hex with hyphens; the API itself binds these as `Path<Uuid>`).
///
/// Everything else is rejected: path traversal (`../`), percent escapes, query or
/// fragment smuggling (`?`, `#`), embedded slashes, blank strings, over-long input and
/// non-hex characters. This is what stops a caller supplied id from reshaping the URL
/// it is interpolated into — `"<uuid>/work-items?pad="` used to turn the policy lookup
/// `GET /api/v1/projects/{id}/agent-policy` into a completely different, always
/// permissive request. The result is lower-cased so that two spellings of the same id
/// compare equal.
pub(crate) fn canonical_uuid(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() != 36 {
        return None;
    }
    for (index, byte) in value.bytes().enumerate() {
        let accepted = match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        };
        if !accepted {
            return None;
        }
    }
    Some(value.to_ascii_lowercase())
}

/// Trims attacker controlled text before it is echoed into an error message, so a
/// hostile id cannot inject newlines or flood the transcript.
pub(crate) fn sanitize_for_error(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect();
    if value.chars().filter(|c| !c.is_control()).count() > 64 {
        format!("{cleaned}...")
    } else {
        cleaned
    }
}

/// Reads a UUID argument. A present-but-invalid value is an error, never a silently
/// missing one: treating it as absent would drop the call back to "no policy applies".
fn uuid_argument(args: &Value, key: &str) -> Result<Option<String>, String> {
    let Some(raw) = args.get(key) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let text = raw
        .as_str()
        .ok_or_else(|| format!("Invalid input: {key} must be a string carrying a UUID"))?;
    canonical_uuid(text).map(Some).ok_or_else(|| {
        format!(
            "Invalid input: {key} '{}' is not a canonical UUID",
            sanitize_for_error(text)
        )
    })
}

/// Human readable work item identifiers (`PRX-42`) are not UUIDs, so they get their own
/// conservative character allowlist before they are used to address the API.
pub(crate) fn identifier_argument(args: &Value) -> Result<Option<String>, String> {
    let Some(identifier) = string_argument(args, "identifier") else {
        return Ok(None);
    };
    let accepted = identifier.len() <= 64
        && identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if accepted {
        Ok(Some(identifier))
    } else {
        Err(format!(
            "Invalid input: identifier '{}' is not a work item identifier",
            sanitize_for_error(&identifier)
        ))
    }
}

fn required_owner_argument(tool_name: &str, lookup: OwnerLookup, args: &Value) -> Result<String, String> {
    if lookup == OwnerLookup::FlowObject {
        for key in ["object_id", "source_object_id", "collection_id"] {
            if let Some(value) = uuid_argument(args, key)? {
                return Ok(value);
            }
        }
        return Err(format!(
            "Tool '{tool_name}' carries no {}, so the owning project cannot be resolved and the project agent policy cannot be evaluated",
            lookup.argument()
        ));
    }
    let key = lookup.argument();
    uuid_argument(args, key)?.ok_or_else(|| {
        format!(
            "Tool '{tool_name}' carries no {key}, so the owning project cannot be resolved and the project agent \
             policy cannot be evaluated"
        )
    })
}

/// The `project_id` a declared-project call is authorized against. Only the top level
/// argument counts, because that is the one the tool implementations actually send to
/// the API; a nested `payload.project_id` is caller payload, not a routing decision.
fn declared_project_id(args: &Value) -> Result<Option<String>, String> {
    if let Some(project_id) = uuid_argument(args, "project_id")? {
        return Ok(Some(project_id));
    }
    uuid_argument(args, "projectId")
}

/// Every place a caller can claim a project, used to refuse id addressed calls that
/// name someone other than the resolved owner.
fn claimed_project_ids(args: &Value) -> Vec<String> {
    ["project_id", "projectId"]
        .iter()
        .filter_map(|key| args.get(*key))
        .chain(
            args.get("payload")
                .into_iter()
                .flat_map(|payload| ["project_id", "projectId"].map(|key| payload.get(key)))
                .flatten(),
        )
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether the project agent policy lists this tool.
///
/// A policy that carries no `data.mcp.tool_registry.enabled_tools` array admits every
/// tool. That is deliberate, and it is *not* the "unconfigured projects are ungoverned"
/// hole it looks like at first read: `enabled_tools` is not a stored opt-in setting that
/// an administrator may forget to fill in. The API derives it on every request from the
/// project type's capabilities (`apps/api/src/routes/context.rs` `build_agent_policy` ->
/// `build_mcp_tool_registry`), which always emits the array — at minimum the unconditional
/// `core` group — so a live API answer always takes the `contains` branch. A project whose
/// type does not enable a capability really does get its corresponding tools refused.
///
/// The fallback therefore only fires when the field is missing altogether: an API older or
/// newer than this binary, or a policy payload reshaped in transit. Failing closed there
/// would take every tool down on a schema change rather than on a policy decision, so the
/// choice is intentional. It is also not the only line of defence: the response must be a
/// `{code: 0, ...}` envelope with a `data` object (`enforce_project_tool_policy`), the
/// project must be a canonical UUID, and id addressed tools still resolve their real owner.
fn is_tool_enabled_by_policy(policy_response: &Value, tool_name: &str) -> bool {
    tools::capabilities::extract_enabled_tool_names(policy_response).is_none_or(|enabled| enabled.contains(tool_name))
}

#[cfg(test)]
fn summarize_tool_result(result: &CallToolResult) -> Option<String> {
    let text = result.content.iter().find_map(|item| match item {
        crate::protocol::ToolContent::Text { text } => Some(text.as_str()),
        _ => None,
    })?;
    if text.chars().count() > 2_000 {
        Some(text.chars().take(2_000).collect())
    } else {
        Some(text.to_string())
    }
}

#[cfg(test)]
fn redact_tool_arguments(args: &Value) -> Value {
    match args {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let lower = key.to_ascii_lowercase();
                    let redacted = if lower.contains("token")
                        || lower.contains("secret")
                        || lower.contains("password")
                        || lower.contains("authorization")
                    {
                        Value::String("[REDACTED]".to_string())
                    } else {
                        redact_tool_arguments(value)
                    };
                    (key.clone(), redacted)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact_tool_arguments).collect()),
        _ => args.clone(),
    }
}

#[cfg(test)]
mod tests;
