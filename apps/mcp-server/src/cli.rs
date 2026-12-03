//! The command line of the `mcp-server` and `sylvode` executables.
//!
//! `projects`, `work-items`, `comments`, `labels`, `sprints`, `search`, `files`,
//! `operation-logs` and `tools` are defined exactly once, here, as [`BusinessCommands`], and run
//! by exactly one handler, [`run_business`]. `sylvode` mounts them through [`BusinessCli`];
//! `mcp-server` offers only `serve` and `doctor` through [`Cli`].

// Argument objects are assembled by key; allow indexing for this module.
#![allow(clippy::indexing_slicing)]

use std::io::Write;
use std::path::PathBuf;

use clap::builder::PossibleValuesParser;
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use platform::config::{
    MCP_BOT_TOKEN_REQUIRED, McpConfig, McpRuntime, McpToolMode, McpTransport, Secret, SylvodeConfig,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::client::{
    ClientConfig, SylvodeClient, TRANSPORT_LABEL_CLI, TRANSPORT_LABEL_CLI_TOOLS_CALL, transport_label,
};
use crate::protocol::{CallToolResult, ToolContent};
use crate::server::{McpServer, ToolSurface};
use crate::tools::work_items::WORK_ITEM_PRIORITIES;

/// Tracing target of the MCP server and of the workspace commands, and the scope of the
/// default `[logging]` filter.
///
/// The module path `tracing` stamps on every event is `mcp_server`, so a filter written
/// against the binary's hyphenated name would silence the whole process.
pub const SERVICE_NAME: &str = "mcp_server";

/// Configuration key carrying the identity `stdio` and the CLI subcommands act as.
const BOT_TOKEN_KEY: &str = "mcp.bot_token";

#[derive(Debug, Clone, ValueEnum, Default)]
pub enum OutputFormat {
    #[default]
    Json,
    Table,
}

/// Sylvode MCP server.
#[derive(Debug, Parser)]
#[command(name = "mcp-server", about = "Sylvode MCP server", long_about = None, version)]
#[command(arg_required_else_help = true, subcommand_required = false)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,

    /// Print this binary's one-row `sylvode.doctor.v1` report (version, task protocol, tool mode)
    /// and exit. Reads no secrets and probes nothing; installers and `sylvode-runner doctor` use it.
    #[arg(long)]
    pub check: bool,

    #[command(flatten)]
    pub global: GlobalArgs,
}

/// The workspace command groups as `sylvode` mounts them: [`BusinessCommands`] and
/// [`GlobalArgs`].
///
/// Build the parser with [`business_cli_command`], which only adjusts help prose that names
/// the program.
#[derive(Debug, Parser)]
#[command(name = "sylvode", about = "Sylvode workspace commands", long_about = None, version)]
#[command(arg_required_else_help = true)]
pub struct BusinessCli {
    #[command(subcommand)]
    pub command: BusinessCommands,

    #[command(flatten)]
    pub global: GlobalArgs,
}

/// The options every workspace command and `serve` accept, wherever they appear on the line.
#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Path to the configuration file [default: config/sylvode.toml]
    ///
    /// Global because every subcommand needs it: the settings it carries are read before
    /// the subcommand is dispatched, so `mcp-server projects list --config <path>` has to
    /// parse exactly like `mcp-server serve --config <path>`.
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Output format
    #[arg(long, value_enum, global = true, default_value_t = OutputFormat::Json)]
    pub format: OutputFormat,

    /// API URL (overrides `mcp.api_url`)
    #[arg(long, global = true)]
    pub api_url: Option<String>,

    /// Bot authentication token (overrides `mcp.bot_token`)
    ///
    /// Used by the CLI subcommands and by `serve --transport stdio`. The `http` and `sse`
    /// transports ignore it: they act as whoever calls them, never as a configured bot.
    #[arg(long, global = true)]
    pub bot_token: Option<String>,

    /// Workspace ID (overrides `mcp.workspace_id`)
    #[arg(long, global = true)]
    pub workspace_id: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Run the MCP server (default mode)
    Serve(ServeArgs),
    /// Check the prerequisites of this MCP server: configuration, tmux, agent CLIs, runner, API
    Doctor(DoctorArgs),
    /// Install, control, and inspect mcp-server as an OS-native service (systemd / launchd)
    Service(ServiceCmd),
}

/// The nine workspace command groups mounted by `sylvode`.
#[derive(Debug, Subcommand)]
pub enum BusinessCommands {
    /// Manage projects
    Projects(ProjectsCmd),
    /// Manage work items
    #[command(name = "work-items")]
    WorkItems(WorkItemsCmd),
    /// Manage comments
    Comments(CommentsCmd),
    /// Manage labels
    Labels(LabelsCmd),
    /// Manage sprints
    Sprints(SprintsCmd),
    /// Global workspace search
    Search(SearchArgs),
    /// Upload files
    Files(FilesCmd),
    /// Inspect metadata-only bot operation records
    #[command(name = "operation-logs")]
    OperationLogs(OperationLogsCmd),
    /// Call any MCP tool by name
    Tools(ToolsCmd),
}

/// The top-level names of [`BusinessCommands`], in declaration order.
pub const BUSINESS_GROUPS: [&str; 9] = [
    "projects",
    "work-items",
    "comments",
    "labels",
    "sprints",
    "search",
    "files",
    "operation-logs",
    "tools",
];

/// Help prose of the shared options that names `mcp-server serve`, and what `sylvode`, which has
/// no `serve`, says in its place. Pairs of (legacy text, `sylvode` text), applied before the
/// program name itself is replaced.
const SERVE_PROSE: [(&str, &str); 2] = [
    (
        "has to parse exactly like `mcp-server serve --config <path>`.",
        "has to parse exactly like `sylvode --config <path> projects list`.",
    ),
    (
        "Used by the CLI subcommands and by `serve --transport stdio`. The `http` and `sse` transports ignore it: \
         they act as whoever calls them, never as a configured bot.",
        "Every sylvode command acts as this bot.",
    ),
];

/// `mcp-server` help prose as `sylvode` prints it.
///
/// The sentences about `serve` are rewritten (see [`SERVE_PROSE`]) and the program is renamed.
/// The only differences ADR-0020 D5 allows between the two executables' help are these, so the
/// equality tests compare through this function.
pub fn sylvode_help_prose(legacy: &str) -> String {
    SERVE_PROSE
        .iter()
        .fold(legacy.to_string(), |text, (from, to)| text.replace(from, to))
        .replace("mcp-server", "sylvode")
}

/// The `sylvode` parser for the workspace command groups.
///
/// Identical to [`BusinessCli::command`] except for the help prose of the shared options, which
/// [`sylvode_help_prose`] rewrites so that it names `sylvode` and never the `serve` subcommand
/// `sylvode` does not have.
pub fn business_cli_command() -> clap::Command {
    let rewrite = |arg: clap::Arg| {
        let long = arg.get_long_help().map(|help| sylvode_help_prose(&help.to_string()));
        match long {
            Some(help) => arg.long_help(help),
            None => arg,
        }
    };
    BusinessCli::command()
        .mut_arg("config", rewrite)
        .mut_arg("bot_token", rewrite)
}

/// Parses `args` with [`business_cli_command`], exiting the way [`Parser::parse_from`] does on
/// a usage error or a help request.
pub fn parse_business_cli<I, T>(args: I) -> BusinessCli
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let mut command = business_cli_command();
    let mut matches = command.clone().get_matches_from(args);
    BusinessCli::from_arg_matches_mut(&mut matches)
        .map_err(|error| error.format(&mut command))
        .unwrap_or_else(|error| error.exit())
}

// ---- Serve ----

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Transport {
    Http,
    Sse,
    Stdio,
}

/// The tool listing of `serve --tools`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ToolsMode {
    /// The entry tools and the task tools; everything else through `sylvode_search`, `sylvode_read`
    /// and `sylvode_write`.
    Search,
    /// Every tool, callable by name.
    Full,
}

impl From<ToolsMode> for McpToolMode {
    fn from(mode: ToolsMode) -> Self {
        match mode {
            ToolsMode::Search => Self::Search,
            ToolsMode::Full => Self::Full,
        }
    }
}

impl From<Transport> for McpTransport {
    fn from(transport: Transport) -> Self {
        match transport {
            Transport::Http => Self::Http,
            Transport::Sse => Self::Sse,
            Transport::Stdio => Self::Stdio,
        }
    }
}

// Both fields are optional rather than defaulted by `clap`: a clap default is
// indistinguishable from a value the operator typed, so defaulting here would silently
// override whatever `[mcp]` says. `None` means "the configuration file decides", and the
// file's own fallbacks are `mcp.transport = stdio` and `DEFAULT_MCP_BIND_ADDR`.
#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Expose only bounded Flow tools; no default workspace or configured identity on HTTP/SSE.
    #[arg(long)]
    pub flow_only: bool,
    /// Explicit global-user credential for Flow-only stdio (prefer --access-token-file).
    #[arg(long, value_parser=crate::flow_runtime::parse_access_token, hide_default_value=true)]
    pub access_token: Option<Secret>,
    /// Private file containing the global-user bearer for Flow-only stdio.
    #[arg(long)]
    pub access_token_file: Option<PathBuf>,
    /// Transport protocol (overrides `mcp.transport`) [default: stdio]
    #[arg(long, value_enum)]
    pub transport: Option<Transport>,
    /// Bind address for HTTP/SSE transports (overrides `mcp.bind_addr`) [default: 127.0.0.1:8090]
    #[arg(long)]
    pub bind_addr: Option<String>,
    /// Tools to list (overrides `mcp.tool_mode`) [default: search]. Not valid with --flow-only.
    #[arg(long, value_enum)]
    pub tools: Option<ToolsMode>,
}

/// The agent CLIs `doctor --cli` accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DoctorCli {
    Claude,
    Codex,
    Opencode,
}

impl From<DoctorCli> for sylvode_prereq::Cli {
    fn from(cli: DoctorCli) -> Self {
        match cli {
            DoctorCli::Claude => Self::Claude,
            DoctorCli::Codex => Self::Codex,
            DoctorCli::Opencode => Self::Opencode,
        }
    }
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Print the report as JSON instead of a table
    #[arg(long)]
    pub json: bool,
    /// Agent CLIs to check, including whether the MCP server is registered in them
    #[arg(long = "cli", value_enum, num_args = 1.., value_name = "CLI")]
    pub clis: Vec<DoctorCli>,
    /// Evaluate programs on the PATH a service unit would have, not the shell's
    #[arg(long)]
    pub as_service: bool,
}

// ---- Service ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum ServiceScope {
    #[default]
    User,
    System,
}

#[derive(Debug, Args)]
pub struct ServiceCmd {
    #[command(subcommand)]
    pub action: ServiceAction,
}

#[derive(Debug, Subcommand)]
pub enum ServiceAction {
    /// Render, write, enable/bootstrap, and start the MCP server service
    Install {
        /// Transport protocol for the persistent service (`http` or `sse`; `stdio` is rejected)
        #[arg(long, value_enum, default_value_t = Transport::Http)]
        transport: Transport,
        /// Working directory override [default: parent directory of --config]
        #[arg(long, value_name = "DIR")]
        working_dir: Option<PathBuf>,
        /// Optional instance name (`^[a-z0-9][a-z0-9-]{0,31}$`)
        #[arg(long, value_name = "INST")]
        name: Option<String>,
        /// Service scope (`user` or `system`)
        #[arg(long, value_enum, default_value_t = ServiceScope::User)]
        scope: ServiceScope,
        /// OS user for `--scope system`
        #[arg(long, value_name = "USER")]
        user: Option<String>,
        /// Install and enable without starting
        #[arg(long)]
        no_start: bool,
        /// Print target path and rendered service definition without touching disk
        #[arg(long)]
        dry_run: bool,
    },
    /// Stop, disable/bootout, and remove the service file
    Uninstall {
        /// Optional instance name
        #[arg(long, value_name = "INST")]
        name: Option<String>,
        /// Service scope (`user` or `system`)
        #[arg(long, value_enum, default_value_t = ServiceScope::User)]
        scope: ServiceScope,
    },
    /// Start the installed service
    Start {
        /// Optional instance name
        #[arg(long, value_name = "INST")]
        name: Option<String>,
        /// Service scope (`user` or `system`)
        #[arg(long, value_enum, default_value_t = ServiceScope::User)]
        scope: ServiceScope,
    },
    /// Stop the installed service
    Stop {
        /// Optional instance name
        #[arg(long, value_name = "INST")]
        name: Option<String>,
        /// Service scope (`user` or `system`)
        #[arg(long, value_enum, default_value_t = ServiceScope::User)]
        scope: ServiceScope,
    },
    /// Restart the installed service
    Restart {
        /// Optional instance name
        #[arg(long, value_name = "INST")]
        name: Option<String>,
        /// Service scope (`user` or `system`)
        #[arg(long, value_enum, default_value_t = ServiceScope::User)]
        scope: ServiceScope,
    },
    /// Show OS service status
    Status {
        /// Optional instance name
        #[arg(long, value_name = "INST")]
        name: Option<String>,
        /// Service scope (`user` or `system`)
        #[arg(long, value_enum, default_value_t = ServiceScope::User)]
        scope: ServiceScope,
    },
    /// Show or follow service logs
    Logs {
        /// Optional instance name
        #[arg(long, value_name = "INST")]
        name: Option<String>,
        /// Service scope (`user` or `system`)
        #[arg(long, value_enum, default_value_t = ServiceScope::User)]
        scope: ServiceScope,
        /// Follow log output continuously
        #[arg(short = 'f', long)]
        follow: bool,
        /// Number of trailing lines to show
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
    },
}

// ---- Projects ----

#[derive(Debug, Args)]
pub struct ProjectsCmd {
    #[command(subcommand)]
    pub action: ProjectsAction,
}

#[derive(Debug, Subcommand)]
pub enum ProjectsAction {
    /// List all projects in the workspace
    List,
    /// Get a project by UUID
    Get {
        /// Project UUID
        id: String,
    },
    /// Create a new project
    Create {
        /// Project key: uppercase letters and digits only, e.g. PROJ or API2
        #[arg(long)]
        key: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        description: Option<String>,
    },
}

// ---- Work Items ----

#[derive(Debug, Args)]
pub struct WorkItemsCmd {
    #[command(subcommand)]
    pub action: WorkItemsAction,
}

#[derive(Debug, Subcommand)]
pub enum WorkItemsAction {
    /// List work items in a project
    List {
        #[arg(long)]
        project: String,
        /// Filter by workflow state key (for example `todo`)
        #[arg(long)]
        state: Option<String>,
    },
    /// Get a work item by UUID or identifier (e.g. PRX-42)
    Get { id: String },
    /// Create a work item
    Create {
        #[arg(long)]
        project: String,
        #[arg(long)]
        title: String,
        /// Initial workflow state key [default: the project workflow's initial state]
        #[arg(long)]
        state: Option<String>,
        /// Priority
        #[arg(long, default_value = "medium", value_parser = PossibleValuesParser::new(WORK_ITEM_PRIORITIES))]
        priority: String,
        #[arg(long)]
        description: Option<String>,
    },
    /// Search work items by query
    Search {
        #[arg(long)]
        query: String,
    },
    /// Update a work item
    Update {
        /// Work item UUID
        id: String,
        /// New workflow state key
        #[arg(long)]
        state: Option<String>,
        /// New priority
        #[arg(long, value_parser = PossibleValuesParser::new(WORK_ITEM_PRIORITIES))]
        priority: Option<String>,
        #[arg(long)]
        title: Option<String>,
    },
}

// ---- Comments ----

#[derive(Debug, Args)]
pub struct CommentsCmd {
    #[command(subcommand)]
    pub action: CommentsAction,
}

#[derive(Debug, Subcommand)]
pub enum CommentsAction {
    /// List comments on a work item
    List {
        #[arg(long)]
        work_item: String,
    },
    /// Create a comment on a work item
    Create {
        #[arg(long)]
        work_item: String,
        #[arg(long)]
        content: String,
    },
}

// ---- Labels ----

#[derive(Debug, Args)]
pub struct LabelsCmd {
    #[command(subcommand)]
    pub action: LabelsAction,
}

#[derive(Debug, Subcommand)]
pub enum LabelsAction {
    /// List labels (workspace-wide, or project-specific with --project)
    List {
        #[arg(long)]
        project: Option<String>,
    },
}

// ---- Sprints ----

#[derive(Debug, Args)]
pub struct SprintsCmd {
    #[command(subcommand)]
    pub action: SprintsAction,
}

#[derive(Debug, Subcommand)]
pub enum SprintsAction {
    /// List sprints for a project
    List {
        #[arg(long)]
        project: String,
    },
}

// ---- Search ----

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Search query
    pub query: String,
}

// ---- Files ----

#[derive(Debug, Args)]
pub struct FilesCmd {
    #[command(subcommand)]
    pub action: FilesAction,
}

#[derive(Debug, Subcommand)]
pub enum FilesAction {
    /// Upload a local file to a project with a single-use slot
    Upload {
        /// Path to the file to upload
        file: std::path::PathBuf,
        #[arg(long)]
        project_id: uuid::Uuid,
    },
}

// ---- Bot Operation Logs ----

#[derive(Debug, Args)]
pub struct OperationLogsCmd {
    #[command(subcommand)]
    pub action: OperationLogsAction,
}

#[derive(Debug, Subcommand)]
pub enum OperationLogsAction {
    /// List operation records in reverse chronological order
    List {
        #[arg(long)]
        bot_id: Option<String>,
        #[arg(long)]
        tool_name: Option<String>,
        #[arg(long)]
        outcome: Option<String>,
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: u64,
    },
}

// ---- Generic Tools ----

#[derive(Debug, Args)]
pub struct ToolsCmd {
    #[command(subcommand)]
    pub action: ToolsAction,
}

#[derive(Debug, Subcommand)]
pub enum ToolsAction {
    /// Call any MCP tool with a JSON object argument payload
    Call {
        /// Tool name, for example forms.list or plugins.invoke
        #[arg(long)]
        name: String,
        /// JSON object passed as MCP tool arguments
        #[arg(long, default_value = "{}")]
        args_json: String,
    },
}

// ---- Output formatting ----

/// Distinct non-zero exit code when a write is held for workspace-admin approval (`202 approval_required`).
/// Matches `cli_app::error::exit::APPROVAL_REQUIRED`.
pub const APPROVAL_REQUIRED_EXIT: i32 = 12;

/// Formats a held-write approval outcome for stdout (`--format json`) or stderr (`--format table`).
fn format_held_write(format: &OutputFormat, held: &crate::mrtr::approval::HeldWriteInfo) -> String {
    match format {
        OutputFormat::Json => json!({
            "ok": false,
            "approval_required": true,
            "draft_id": held.draft_id,
            "draft_ids": held.draft_ids,
            "status": held.status,
            "expires_at": held.expires_at,
            "review_path": held.review_path,
            "message": held.message,
        })
        .to_string(),
        OutputFormat::Table => format!("Error [approval_required]: {}", held.message),
    }
}

/// Writes one tool result the way every workspace command reports it.
///
/// A failed call prints its message on stderr and exits 1. A stderr that cannot be written
/// (closed, full) must not change that exit code, so the write error is dropped: stderr is the
/// only channel it could be reported on, and `eprintln!` would panic and exit 101 instead.
///
/// A held write (`202 approval_required`) emits valid JSON on stdout under `--format json` (or a
/// human message on stderr under `--format table`) and exits [`APPROVAL_REQUIRED_EXIT`], so
/// scripts never mistake an unapplied draft for success.
///
/// A successful call prints on stdout. stdout is the command's machine contract, so a result
/// that could not be delivered there (a full device, a reader that went away) is an error the
/// caller returns, and the process exits 1 instead of reporting success or panicking.
pub fn print_result(format: &OutputFormat, result: &CallToolResult) -> anyhow::Result<()> {
    if let Some(held) = crate::mrtr::approval::held_write_from_result(result) {
        let rendered = format_held_write(format, &held);
        match format {
            OutputFormat::Json => {
                let mut stdout = std::io::stdout().lock();
                let written = writeln!(stdout, "{rendered}").and_then(|()| stdout.flush());
                drop(written);
            }
            OutputFormat::Table => {
                let mut stderr = std::io::stderr().lock();
                let written = writeln!(stderr, "{rendered}").and_then(|()| stderr.flush());
                drop(written);
            }
        }
        std::process::exit(APPROVAL_REQUIRED_EXIT);
    }

    let text = result
        .content
        .iter()
        .find_map(|c| match c {
            ToolContent::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or("");

    if result.is_error == Some(true) {
        let mut stderr = std::io::stderr().lock();
        let written = writeln!(stderr, "{text}").and_then(|()| stderr.flush());
        drop(written);
        std::process::exit(1);
    }

    let mut stdout = std::io::stdout().lock();
    write_success(&mut stdout, format, text)
        .and_then(|()| stdout.flush())
        .map_err(|error| anyhow::anyhow!("failed to write the result to stdout: {error}"))
}

/// Renders a successful result's text in `format` onto `out`.
fn write_success(out: &mut impl Write, format: &OutputFormat, text: &str) -> std::io::Result<()> {
    match format {
        OutputFormat::Json => writeln!(out, "{text}"),
        OutputFormat::Table => match serde_json::from_str::<Value>(text) {
            Ok(value) => write_table(out, &value),
            Err(_) => writeln!(out, "{text}"),
        },
    }
}

fn write_table(out: &mut impl Write, value: &Value) -> std::io::Result<()> {
    match value {
        Value::Array(arr) if !arr.is_empty() => {
            if let Some(Value::Object(first)) = arr.first() {
                let keys: Vec<String> = first.keys().cloned().collect();
                let mut widths: Vec<usize> = keys.iter().map(String::len).collect();
                for item in arr {
                    if let Value::Object(obj) = item {
                        for (width, key) in widths.iter_mut().zip(keys.iter()) {
                            let s = fmt_val(obj.get(key).unwrap_or(&Value::Null));
                            *width = (*width).max(s.len().min(60));
                        }
                    }
                }
                // header
                for (key, width) in keys.iter().zip(widths.iter()) {
                    write!(out, "{key:<width$}  ")?;
                }
                writeln!(out)?;
                // separator
                for w in &widths {
                    write!(out, "{:-<w$}  ", "")?;
                }
                writeln!(out)?;
                // rows
                for item in arr {
                    if let Value::Object(obj) = item {
                        for (key, width) in keys.iter().zip(widths.iter()) {
                            let s = fmt_val(obj.get(key).unwrap_or(&Value::Null));
                            let truncated = truncate_display(s, 59);
                            write!(out, "{truncated:<width$}  ")?;
                        }
                        writeln!(out)?;
                    }
                }
            } else {
                for item in arr {
                    writeln!(out, "{}", fmt_val(item))?;
                }
            }
        }
        Value::Array(_) => writeln!(out, "(empty)")?,
        Value::Object(obj) => {
            let max_key = obj.keys().map(String::len).max().unwrap_or(0);
            for (key, val) in obj {
                writeln!(out, "{key:<max_key$}  {}", fmt_val(val))?;
            }
        }
        _ => writeln!(out, "{}", fmt_val(value))?,
    }
    Ok(())
}

/// Truncate a string to at most `max_bytes` bytes on a char boundary, appending `…` if truncated.
fn truncate_display(s: String, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s;
    }
    // Find char boundary just before max_bytes
    let end = s
        .char_indices()
        .take_while(|(i, _)| *i < max_bytes)
        .last()
        .map_or(0, |(i, c)| i + c.len_utf8());
    let prefix = s.get(..end).unwrap_or(&s);
    format!("{prefix}…")
}

fn fmt_val(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

// ---- Dispatch ----

/// The subcommand path a command line selected, as typed: `projects list`, `search`.
///
/// Runs one workspace command end to end: configuration, identity, the tool call and its
/// output. The single handler behind every [`BusinessCommands`] variant in both executables.
pub async fn run_business(global: &GlobalArgs, command: &BusinessCommands) -> anyhow::Result<()> {
    let mcp = prepare_runtime(global, None)?;
    // A CLI subcommand is a local process with no caller to act on behalf of, so it speaks to
    // the API as the configured identity and cannot run without one.
    let client =
        build_client(&mcp, Some(configured_bot_token(&mcp)?))?.with_transport_label(business_transport_label(command));
    run_cli_command(command, &global.format, client, mcp.allow_write_call).await
}

/// The transport surface a workspace command declares to the API (`mcp-surface-v1.md`,
/// "Transport → actor/origin"): `tools call` is the `cli_tools_call` escape hatch, every native
/// command is `cli`. The API binds a bot token to one surface, so a token made for `cli` does not
/// serve `tools call` and the other way round.
const fn business_transport_label(command: &BusinessCommands) -> &'static str {
    match command {
        BusinessCommands::Tools(_) => TRANSPORT_LABEL_CLI_TOOLS_CALL,
        BusinessCommands::Projects(_)
        | BusinessCommands::WorkItems(_)
        | BusinessCommands::Comments(_)
        | BusinessCommands::Labels(_)
        | BusinessCommands::Sprints(_)
        | BusinessCommands::Search(_)
        | BusinessCommands::Files(_)
        | BusinessCommands::OperationLogs(_) => TRANSPORT_LABEL_CLI,
    }
}

/// Loads the configuration, installs the logger and layers the command-line overrides onto
/// `[mcp]`, returning the validated runtime settings.
///
/// Shared by `serve` and the workspace commands so that both resolve configuration in exactly
/// one way.
pub fn prepare_runtime(global: &GlobalArgs, serve: Option<&ServeArgs>) -> anyhow::Result<McpRuntime> {
    // The file is the only source of configuration; nothing below reads the environment.
    let mut config = SylvodeConfig::load(global.config.as_deref())?;
    // stdio frames JSON-RPC on stdout, so the log stream is reserved to stderr no
    // matter what the file asks for.
    // Logged here, under this crate's target, because that is the target the default filter
    // enables; emitted inside `platform` it was filtered out.
    if let Some(overridden) = platform::logging::init_reserving_stdout(&config.logging, SERVICE_NAME)? {
        tracing::warn!(
            configured = overridden.configured.as_str(),
            effective = overridden.effective.as_str(),
            "{}",
            platform::logging::StreamOverride::MESSAGE
        );
    }

    apply_cli_overrides(&mut config.mcp, global, serve)?;

    // Lazy validation: `[mcp]` is optional for the other binaries, so the fields this one
    // cannot run without are reported here, all of them in one pass.
    Ok(config.mcp_runtime()?)
}

/// The configured identity, or the refusal that names the key which supplies it.
///
/// Reported here rather than at load time because an `http`/`sse` deployment is *expected*
/// to have no `mcp.bot_token`: it never speaks to the API as itself.
pub fn configured_bot_token(mcp: &McpRuntime) -> anyhow::Result<sv_credential::BotToken> {
    mcp.bot_token
        .clone()
        .ok_or_else(|| anyhow::anyhow!("{MCP_BOT_TOKEN_REQUIRED} (missing {BOT_TOKEN_KEY})"))
}

/// Builds the API client every request of one transport starts from.
///
/// `credential` is `None` for the networked transports. That is the structural half of the
/// invariant this server rests on: there is no server-side identity in the process for a
/// networked request to fall back to, so a request that somehow reached a tool without a
/// caller credential fails closed instead of quietly acting as a workspace bot.
pub fn build_client(mcp: &McpRuntime, credential: Option<sv_credential::BotToken>) -> anyhow::Result<SylvodeClient> {
    SylvodeClient::new(ClientConfig {
        base_url: mcp.api_url.clone(),
        credential: credential.map(crate::client::OutboundCredential::bot),
        workspace_id: mcp.workspace_id.map(|id| id.to_string()),
        transport_label: transport_label(mcp.transport),
    })
    .map_err(|e| anyhow::anyhow!(e))
}

/// Layers the CLI overrides onto the file's `[mcp]` section.
///
/// A flag wins over the file: the file is the deployment's configuration, a flag is a
/// deliberate one-off. A value that arrives through a flag has not passed the file's
/// validation, so it is checked here — against the same rules, reported against the flag
/// that carried it. Values that came from the file are left alone: they are already
/// validated, and checking them twice is how one bad value grows two different messages.
pub(crate) fn apply_cli_overrides(
    mcp: &mut McpConfig,
    global: &GlobalArgs,
    serve: Option<&ServeArgs>,
) -> anyhow::Result<()> {
    if let Some(api_url) = global.api_url.as_deref() {
        mcp.api_url = Some(checked_api_url(api_url)?);
    }
    if let Some(bot_token) = global.bot_token.as_deref() {
        mcp.bot_token = Some(checked_bot_token(bot_token)?);
    }
    if let Some(workspace_id) = global.workspace_id.as_deref() {
        mcp.workspace_id = Some(checked_workspace_id(workspace_id)?);
    }
    if let Some(serve) = serve {
        if let Some(transport) = serve.transport {
            mcp.transport = transport.into();
        }
        if let Some(bind_addr) = serve.bind_addr.as_deref() {
            mcp.bind_addr = Some(checked_bind_addr(bind_addr)?);
        }
        if let Some(tools) = serve.tools {
            mcp.tool_mode = tools.into();
        }
    }
    Ok(())
}

/// Validates an `--api-url`, mirroring the rules `mcp.api_url` is held to.
fn checked_api_url(value: &str) -> anyhow::Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains("${") {
        anyhow::bail!("--api-url must be a concrete URL, not a placeholder");
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|error| anyhow::anyhow!("--api-url is not a valid URL: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        anyhow::bail!("--api-url must start with http:// or https://");
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        anyhow::bail!("--api-url names no host");
    }
    Ok(trimmed.to_string())
}

/// Validates a `--bot-token`, mirroring the rules `mcp.bot_token` is held to.
///
/// The token itself is never echoed, not even its prefix.
fn checked_bot_token(value: &str) -> anyhow::Result<sv_credential::BotToken> {
    sv_credential::BotToken::parse(value.trim()).map_err(|e| anyhow::anyhow!("--bot-token: {e}"))
}

/// Validates a `--workspace-id`, mirroring the rules `mcp.workspace_id` is held to.
fn checked_workspace_id(value: &str) -> anyhow::Result<Uuid> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains("${") || trimmed.contains("replace_with") {
        anyhow::bail!("--workspace-id must be a concrete UUID, not a placeholder");
    }
    let parsed =
        Uuid::parse_str(trimmed).map_err(|error| anyhow::anyhow!("--workspace-id is not a valid UUID: {error}"))?;
    if parsed.is_nil() {
        anyhow::bail!("--workspace-id must not be the nil UUID placeholder");
    }
    Ok(parsed)
}

/// Validates a `--bind-addr`, mirroring the rules `mcp.bind_addr` is held to.
///
/// A host without a port is refused rather than completed with one: an invented port would
/// put the listener somewhere the operator did not ask for and did not publish.
fn checked_bind_addr(value: &str) -> anyhow::Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains("${") {
        anyhow::bail!("--bind-addr must be a concrete host:port, not a placeholder");
    }
    if trimmed.chars().any(char::is_whitespace) {
        anyhow::bail!("--bind-addr must not contain whitespace");
    }
    let (host, port) = split_host_port(trimmed)
        .ok_or_else(|| anyhow::anyhow!("--bind-addr must be host:port, e.g. 127.0.0.1:8090"))?;
    if host.is_empty() {
        anyhow::bail!("--bind-addr names no host");
    }
    match port.parse::<u16>() {
        Ok(0) | Err(_) => anyhow::bail!("--bind-addr has an invalid port {port}, expected 1-65535"),
        Ok(_) => Ok(trimmed.to_string()),
    }
}

/// Splits an authority into host and port, tolerating a bracketed IPv6 literal.
fn split_host_port(authority: &str) -> Option<(&str, &str)> {
    if let Some(end) = authority.rfind(']') {
        let port = authority.get(end + 1..)?.strip_prefix(':')?;
        return Some((authority.get(..=end)?, port));
    }
    authority.rsplit_once(':')
}

/// Runs one workspace command through the same server a transport builds, so `[mcp]
/// allow_write_call = false` refuses a write command here exactly as it does on a transport.
async fn run_cli_command(
    command: &BusinessCommands,
    format: &OutputFormat,
    client: SylvodeClient,
    allow_write_call: bool,
) -> anyhow::Result<()> {
    let api_origin = client.base_url.clone();
    let server = McpServer::for_surface(client, ToolSurface::new(McpToolMode::Full, allow_write_call));

    // Files upload requires async disk I/O before calling execute_tool, handle it separately
    if let BusinessCommands::Files(files_cmd) = command {
        let result = run_file_upload(files_cmd, &server, &api_origin).await?;
        return print_result(format, &result);
    }

    let (tool_name, args) = tool_invocation(command)?;
    let result = server.call_tool(tool_name, args).await;
    print_result(format, &result)
}

/// The MCP tool a workspace command calls and the arguments it passes, built from the parsed
/// command line alone. `files upload` reads the file first and is built by
/// [`run_file_upload`] instead.
fn tool_invocation(command: &BusinessCommands) -> anyhow::Result<(&str, Value)> {
    let invocation = match command {
        BusinessCommands::Projects(cmd) => match &cmd.action {
            ProjectsAction::List => ("projects.list", json!({})),
            ProjectsAction::Get { id } => ("projects.get", json!({ "project_id": id })),
            ProjectsAction::Create { key, name, description } => {
                let mut body = json!({ "key": key, "name": name });
                if let Some(desc) = description {
                    body["description"] = json!(desc);
                }
                ("projects.create", body)
            }
        },

        BusinessCommands::WorkItems(cmd) => match &cmd.action {
            WorkItemsAction::List { project, state } => {
                let mut args = json!({ "project_id": project });
                if let Some(s) = state {
                    args["state"] = json!(s);
                }
                ("work_items.list", args)
            }
            WorkItemsAction::Get { id } => {
                // Heuristic: 36-char hex with dashes is UUID, else treat as identifier
                if id.len() == 36 && id.chars().filter(|&c| c == '-').count() == 4 {
                    ("work_items.get", json!({ "work_item_id": id }))
                } else {
                    ("work_items.get_by_identifier", json!({ "identifier": id }))
                }
            }
            WorkItemsAction::Create {
                project,
                title,
                state,
                priority,
                description,
            } => {
                // No state unless one was asked for: the API then applies the project
                // workflow's initial state, exactly as the `work_items.create` tool does.
                let mut args = json!({
                    "project_id": project,
                    "title": title,
                    "priority": priority,
                });
                if let Some(state) = state {
                    args["state"] = json!(state);
                }
                if let Some(desc) = description {
                    args["description"] = json!(desc);
                }
                ("work_items.create", args)
            }
            WorkItemsAction::Search { query } => ("work_items.search", json!({ "query": query })),
            WorkItemsAction::Update {
                id,
                state,
                priority,
                title,
            } => {
                let mut args = json!({ "work_item_id": id });
                if let Some(s) = state {
                    args["state"] = json!(s);
                }
                if let Some(p) = priority {
                    args["priority"] = json!(p);
                }
                if let Some(t) = title {
                    args["title"] = json!(t);
                }
                ("work_items.update", args)
            }
        },

        BusinessCommands::Comments(cmd) => match &cmd.action {
            CommentsAction::List { work_item } => ("comments.list", json!({ "work_item_id": work_item })),
            CommentsAction::Create { work_item, content } => (
                "comments.create",
                json!({ "work_item_id": work_item, "content": content }),
            ),
        },

        BusinessCommands::Labels(cmd) => match &cmd.action {
            LabelsAction::List { project } => project.as_ref().map_or_else(
                || ("labels.list", json!({})),
                |pid| ("labels.list_by_project", json!({ "project_id": pid })),
            ),
        },

        BusinessCommands::Sprints(cmd) => match &cmd.action {
            SprintsAction::List { project } => ("sprints.list", json!({ "project_id": project })),
        },

        BusinessCommands::Search(search_args) => ("search.all", json!({ "query": search_args.query })),

        // Files is handled above via `run_file_upload`, which returns before this match.
        BusinessCommands::Files(_) => anyhow::bail!("files is handled by run_file_upload before this match"),

        BusinessCommands::OperationLogs(cmd) => match &cmd.action {
            OperationLogsAction::List {
                bot_id,
                tool_name,
                outcome,
                cursor,
                limit,
            } => {
                let mut args = json!({ "limit": limit });
                if let Some(value) = bot_id {
                    args["bot_id"] = json!(value);
                }
                if let Some(value) = tool_name {
                    args["tool_name"] = json!(value);
                }
                if let Some(value) = outcome {
                    args["outcome"] = json!(value);
                }
                if let Some(value) = cursor {
                    args["cursor"] = json!(value);
                }
                ("bot_operation_logs.list", args)
            }
        },

        BusinessCommands::Tools(cmd) => match &cmd.action {
            ToolsAction::Call { name, args_json } => (name.as_str(), parse_tool_args_json(args_json)?),
        },
    };
    Ok(invocation)
}

fn parse_tool_args_json(args_json: &str) -> anyhow::Result<Value> {
    let value = serde_json::from_str::<Value>(args_json)
        .map_err(|error| anyhow::anyhow!("Invalid --args-json payload: {error}"))?;
    if value.is_object() {
        Ok(value)
    } else {
        Err(anyhow::anyhow!("--args-json must be a JSON object"))
    }
}

#[derive(serde::Deserialize)]
struct CliUploadSlot {
    file_id: Uuid,
    upload_token: String,
    content_type: String,
}

/// Request the slot through the policy-checked MCP entry point, then stream the open file.
async fn run_file_upload(cmd: &FilesCmd, server: &McpServer, api_origin: &str) -> anyhow::Result<CallToolResult> {
    use crate::protocol::ToolContent;
    use tokio::io::AsyncReadExt as _;
    let FilesAction::Upload { file: path, project_id } = &cmd.action;
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("Invalid filename"))?;
    let file = tokio::fs::File::open(path).await?;
    let metadata = file.metadata().await?;
    anyhow::ensure!(metadata.is_file(), "Expected a regular file");
    let size = metadata.len();
    let result = server
        .call_tool(
            "files.upload",
            json!({"project_id":project_id,"filename":filename,"size_bytes":size}),
        )
        .await;
    if result.is_error == Some(true) || crate::mrtr::approval::held_write_from_result(&result).is_some() {
        return Ok(result);
    }
    let Some(ToolContent::Text { text }) = result.content.first() else {
        anyhow::bail!("Missing upload slot");
    };
    let slot: CliUploadSlot = serde_json::from_str(text)?;
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_mins(6))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file.take(size)));
    let resp = client
        .put(format!("{api_origin}/api/v1/upload-slots/{}", slot.file_id))
        .header("X-Upload-Token", slot.upload_token)
        .header(reqwest::header::CONTENT_TYPE, slot.content_type)
        .header(reqwest::header::CONTENT_LENGTH, size)
        .body(body)
        .send()
        .await?;
    let status = resp.status();
    let payload: Value = resp.json().await?;
    if status != reqwest::StatusCode::CREATED {
        return Ok(CallToolResult::error(format!("Upload failed ({status}): {payload}")));
    }
    Ok(CallToolResult::success(payload.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{
        BUSINESS_GROUPS, BusinessCli, BusinessCommands, Cli, Commands, McpTransport, OperationLogsAction, SERVE_PROSE,
        ToolsAction, Transport, business_cli_command, checked_api_url, checked_bind_addr, checked_bot_token,
        checked_workspace_id, parse_tool_args_json, tool_invocation,
    };
    use clap::{CommandFactory, Parser};
    use platform::config::{DEFAULT_MCP_API_URL, McpConfig, McpToolMode};
    use serde_json::json;

    /// `--priority` accepts exactly what the `work_items.*` tools accept, in both executables:
    /// the help used to offer `none`, which the tool schema and the API refuse.
    #[test]
    fn work_item_priorities_are_the_tool_schema_enum_in_both_parsers() {
        use crate::tools::work_items::{WORK_ITEM_PRIORITIES, create_work_item_tool, update_work_item_tool};

        for tool in [create_work_item_tool(), update_work_item_tool()] {
            assert_eq!(
                tool.input_schema.pointer("/properties/priority/enum"),
                Some(&json!(WORK_ITEM_PRIORITIES)),
                "{}",
                tool.name
            );
        }
        let parsers = [("sylvode", business_cli_command())];
        for (program, parser) in parsers {
            for action in ["create", "update"] {
                let mut parser = parser.clone();
                parser.build();
                let command = parser
                    .find_subcommand("work-items")
                    .and_then(|group| group.find_subcommand(action))
                    .unwrap_or_else(|| panic!("{program} has no work-items {action}"));
                let offered: Vec<String> = command
                    .get_arguments()
                    .find(|arg| arg.get_id() == "priority")
                    .unwrap_or_else(|| panic!("{program} work-items {action} has no --priority"))
                    .get_possible_values()
                    .iter()
                    .map(|value| value.get_name().to_string())
                    .collect();
                assert_eq!(offered, WORK_ITEM_PRIORITIES, "{program} work-items {action}");

                let target = if action == "create" { "--project" } else { "WI-1" };
                let mut line = vec![program, "work-items", action, target];
                if action == "create" {
                    line.extend(["p", "--title", "t"]);
                }
                line.extend(["--priority", "none"]);
                assert!(
                    parser.clone().try_get_matches_from(&line).is_err(),
                    "{program} accepted --priority none"
                );
            }
        }
    }

    /// `work-items create` sends no state unless `--state` names one, so the API applies the
    /// project workflow's initial state, as the `work_items.create` tool does.
    #[test]
    fn work_items_create_sends_a_state_only_when_asked() {
        let parse = |extra: &[&str]| {
            let mut line = vec!["sylvode", "work-items", "create", "--project", "p", "--title", "t"];
            line.extend_from_slice(extra);
            let cli = BusinessCli::try_parse_from(line).unwrap_or_else(|error| panic!("{error}"));
            tool_invocation(&cli.command)
                .unwrap_or_else(|error| panic!("{error}"))
                .1
        };
        let without = parse(&[]);
        assert_eq!(without.get("state"), None, "{without}");
        assert_eq!(without.get("priority"), Some(&json!("medium")));
        assert_eq!(parse(&["--state", "triage"]).get("state"), Some(&json!("triage")));
    }

    #[test]
    fn parses_generic_tool_call_command() {
        let cli = BusinessCli::try_parse_from([
            "sylvode",
            "tools",
            "call",
            "--name",
            "forms.list",
            "--args-json",
            r#"{"project_id":"project-1"}"#,
        ])
        .expect("generic tools call command should parse");

        match cli.command {
            BusinessCommands::Tools(cmd) => match cmd.action {
                ToolsAction::Call { name, args_json } => {
                    assert_eq!(name, "forms.list");
                    assert_eq!(
                        parse_tool_args_json(&args_json).unwrap(),
                        json!({ "project_id": "project-1" })
                    );
                }
            },
            _ => panic!("expected tools command"),
        }
    }

    #[test]
    fn parses_operation_log_filters() {
        let cli = BusinessCli::try_parse_from([
            "sylvode",
            "operation-logs",
            "list",
            "--tool-name",
            "forms.list",
            "--outcome",
            "error",
            "--limit",
            "25",
        ])
        .expect("operation log command should parse");

        match cli.command {
            BusinessCommands::OperationLogs(command) => match command.action {
                OperationLogsAction::List {
                    tool_name,
                    outcome,
                    limit,
                    ..
                } => {
                    assert_eq!(tool_name.as_deref(), Some("forms.list"));
                    assert_eq!(outcome.as_deref(), Some("error"));
                    assert_eq!(limit, 25);
                }
            },
            _ => panic!("expected operation-logs command"),
        }
    }

    /// The leaf subcommand paths under `command`, as typed: `projects create`, `search`.
    fn leaf_paths(command: &clap::Command, prefix: &str, out: &mut Vec<String>) {
        let mut children = command
            .get_subcommands()
            .filter(|child| child.get_name() != "help")
            .peekable();
        if children.peek().is_none() {
            out.push(prefix.to_string());
            return;
        }
        for child in children {
            let path = if prefix.is_empty() {
                child.get_name().to_string()
            } else {
                format!("{prefix} {}", child.get_name())
            };
            leaf_paths(child, &path, out);
        }
    }

    /// Every workspace subcommand, given only the arguments its parser requires, passes every
    /// field its MCP tool's input schema requires. `projects create` once offered no `--key`
    /// while `projects.create` requires it, so the command could never succeed.
    ///
    /// `files upload` builds its arguments from the file it reads (`run_file_upload`), and
    /// `tools call` passes a caller-supplied payload to a caller-chosen tool; both are listed
    /// so that a new subcommand cannot slip past this test unlisted.
    #[test]
    fn every_workspace_subcommand_passes_its_tools_required_fields() {
        const PROJECT: &str = "22222222-2222-4222-8222-222222222222";
        const WORK_ITEM: &str = "33333333-3333-4333-8333-333333333333";
        let minimal: Vec<(&str, Vec<&str>)> = vec![
            ("projects list", vec![]),
            ("projects get", vec![PROJECT]),
            ("projects create", vec!["--key", "DEMO", "--name", "Demo"]),
            ("work-items list", vec!["--project", PROJECT]),
            ("work-items get", vec![WORK_ITEM]),
            ("work-items create", vec!["--project", PROJECT, "--title", "T"]),
            ("work-items search", vec!["--query", "q"]),
            ("work-items update", vec![WORK_ITEM]),
            ("comments list", vec!["--work-item", WORK_ITEM]),
            ("comments create", vec!["--work-item", WORK_ITEM, "--content", "c"]),
            ("labels list", vec![]),
            ("sprints list", vec!["--project", PROJECT]),
            ("search", vec!["q"]),
            ("operation-logs list", vec![]),
        ];
        let built_elsewhere = ["files upload", "tools call"];

        let mut leaves = Vec::new();
        leaf_paths(&BusinessCli::command(), "", &mut leaves);
        let mut listed: Vec<String> = minimal
            .iter()
            .map(|(path, _)| (*path).to_string())
            .chain(built_elsewhere.iter().map(ToString::to_string))
            .collect();
        leaves.sort();
        listed.sort();
        assert_eq!(leaves, listed, "every workspace subcommand must be listed here");

        let definitions = crate::get_all_tool_definitions();
        let mut extra = vec![
            ("labels list", vec!["--project", PROJECT]),
            ("work-items get", vec!["PRX-1"]),
        ];
        let mut cases = minimal;
        cases.append(&mut extra);
        for (path, args) in cases {
            let mut line = vec!["sylvode"];
            line.extend(path.split(' '));
            line.extend(args.iter().copied());
            let cli = BusinessCli::try_parse_from(&line).unwrap_or_else(|error| panic!("{line:?}: {error}"));
            let (tool, arguments) = tool_invocation(&cli.command).unwrap_or_else(|error| panic!("{line:?}: {error}"));
            let definition = definitions
                .iter()
                .find(|definition| definition.name == tool)
                .unwrap_or_else(|| panic!("{line:?} calls {tool}, which is not registered"));
            let required = definition.input_schema["required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            for field in required {
                let field = field.as_str().unwrap_or_default();
                assert!(
                    arguments.get(field).is_some(),
                    "{line:?} calls {tool} without its required field `{field}`: {arguments}"
                );
            }
        }
    }

    /// Every help screen of `command` and its subcommands, short and long.
    fn help_screens(command: &mut clap::Command, path: &str, out: &mut Vec<(String, String)>) {
        out.push((path.to_string(), command.render_help().to_string()));
        out.push((path.to_string(), command.render_long_help().to_string()));
        for child in command.get_subcommands_mut() {
            let child_path = format!("{path} {}", child.get_name());
            help_screens(child, &child_path, out);
        }
    }

    /// Help text is shown verbatim: a doc comment that escapes a bracket for Markdown
    /// (`\[default: …\]`) prints its backslashes to the user. Every help screen of both
    /// executables is checked, including the `sylvode` overview and its Flow groups.
    #[test]
    fn no_help_screen_shows_a_markdown_escape() {
        let mut screens = Vec::new();
        let mut server = Cli::command();
        server.build();
        help_screens(&mut server, "mcp-server", &mut screens);
        let mut business = business_cli_command();
        business.build();
        help_screens(&mut business, "sylvode", &mut screens);
        let mut flow = <crate::cli_app::command::Cli as CommandFactory>::command();
        flow.build();
        help_screens(&mut flow, "sylvode", &mut screens);
        let mut overview = crate::cli_app::entry::overview_command();
        overview.build();
        help_screens(&mut overview, "sylvode", &mut screens);

        assert!(screens.len() > 100, "only {} help screens were rendered", screens.len());
        for (path, help) in &screens {
            assert!(!help.contains('\\'), "`{path} --help` shows a backslash:\n{help}");
        }
        let config_help = screens
            .iter()
            .find(|(path, _)| path == "sylvode projects list")
            .map(|(_, help)| help.as_str())
            .unwrap_or_default();
        assert!(config_help.contains("[default: config/sylvode.toml]"), "{config_help}");
    }

    #[test]
    fn generic_tool_args_must_be_json_object() {
        assert!(parse_tool_args_json(r#"{"project_id":"project-1"}"#).is_ok());
        assert!(parse_tool_args_json("[]").is_err());
        assert!(parse_tool_args_json("{not-json}").is_err());
    }

    /// `--tools` is optional so that `[mcp] tool_mode` decides when it is absent, and a flag wins
    /// over the file in both directions.
    #[test]
    fn the_tools_flag_defers_to_the_file_when_absent_and_overrides_it_when_given() {
        let serve = |extra: &[&str]| {
            let mut args = vec!["mcp-server", "serve"];
            args.extend(extra);
            match Cli::try_parse_from(args)
                .expect("serve should parse")
                .command
                .expect("a subcommand")
            {
                Commands::Serve(args) => args,
                Commands::Doctor(_) | Commands::Service(_) => panic!("expected serve command"),
            }
        };
        assert_eq!(serve(&[]).tools, None);
        assert_eq!(serve(&["--tools", "full"]).tools, Some(super::ToolsMode::Full));
        assert_eq!(serve(&["--tools", "search"]).tools, Some(super::ToolsMode::Search));
        assert!(Cli::try_parse_from(["mcp-server", "serve", "--tools", "everything"]).is_err());

        let global = Cli::try_parse_from(["mcp-server", "serve"])
            .expect("bare serve parses")
            .global;
        for (configured, flag, expected) in [
            (McpToolMode::Search, None, McpToolMode::Search),
            (McpToolMode::Full, None, McpToolMode::Full),
            (McpToolMode::Search, Some("full"), McpToolMode::Full),
            (McpToolMode::Full, Some("search"), McpToolMode::Search),
        ] {
            let mut mcp = McpConfig {
                tool_mode: configured,
                ..McpConfig::default()
            };
            let args = flag.map_or_else(|| serve(&[]), |flag| serve(&["--tools", flag]));
            super::apply_cli_overrides(&mut mcp, &global, Some(&args)).expect("overrides apply");
            assert_eq!(mcp.tool_mode, expected, "{configured:?} with {flag:?}");
        }
    }

    /// An unspecified `--bind-addr` must stay `None` so `[mcp] bind_addr` still decides.
    /// A clap default here would look exactly like an operator supplied value and would
    /// override the file on every single run.
    #[test]
    fn an_unspecified_transport_and_bind_address_defer_to_the_configuration_file() {
        let cli = Cli::try_parse_from(["mcp-server", "serve", "--transport", "http"])
            .expect("serve http command should parse");

        match cli.command.expect("a subcommand") {
            Commands::Serve(args) => {
                assert!(matches!(args.transport, Some(Transport::Http)));
                assert_eq!(args.bind_addr, None);
            }
            Commands::Doctor(_) | Commands::Service(_) => panic!("expected serve command"),
        }

        let bare = Cli::try_parse_from(["mcp-server", "serve"]).expect("bare serve should parse");
        match bare.command.expect("a subcommand") {
            Commands::Serve(args) => {
                assert!(args.transport.is_none());
                assert!(args.bind_addr.is_none());
            }
            Commands::Doctor(_) | Commands::Service(_) => panic!("expected serve command"),
        }
    }

    /// `--config` is global, so it has to parse after any subcommand, not just after
    /// `serve`. It used to be possible to declare it on `serve` alone, which made
    /// `mcp-server projects list --config <path>` fail to parse.
    #[test]
    fn the_config_flag_parses_on_every_subcommand() {
        let config = Some(std::path::Path::new("/etc/sylvode.toml"));
        let serve = Cli::try_parse_from(["mcp-server", "serve", "--config", "/etc/sylvode.toml"])
            .unwrap_or_else(|error| panic!("serve should parse: {error}"));
        assert_eq!(serve.global.config.as_deref(), config);
        for args in [
            vec!["sylvode", "projects", "list", "--config", "/etc/sylvode.toml"],
            vec!["sylvode", "work-items", "get", "PRX-1", "--config", "/etc/sylvode.toml"],
            vec!["sylvode", "search", "anything", "--config", "/etc/sylvode.toml"],
            vec![
                "sylvode",
                "tools",
                "call",
                "--name",
                "forms.list",
                "--config",
                "/etc/sylvode.toml",
            ],
            vec!["sylvode", "--config", "/etc/sylvode.toml", "projects", "list"],
        ] {
            let cli =
                BusinessCli::try_parse_from(&args).unwrap_or_else(|error| panic!("{args:?} should parse: {error}"));
            assert_eq!(
                cli.global.config.as_deref(),
                config,
                "{args:?} did not carry the config path"
            );
        }
    }

    #[test]
    fn transport_flags_map_onto_the_configuration_enum() {
        assert_eq!(McpTransport::from(Transport::Stdio), McpTransport::Stdio);
        assert_eq!(McpTransport::from(Transport::Http), McpTransport::Http);
        assert_eq!(McpTransport::from(Transport::Sse), McpTransport::Sse);
    }

    /// `BUSINESS_GROUPS` is what `sylvode` routes on, so it has to name exactly the groups the
    /// enum defines. `mcp-server` has `serve` and `doctor` only: a workspace command typed
    /// after it is an unknown command.
    #[test]
    fn the_business_group_list_matches_the_parser() {
        let sylvode: Vec<String> = BusinessCli::command()
            .get_subcommands()
            .map(|command| command.get_name().to_string())
            .collect();
        assert_eq!(sylvode, BUSINESS_GROUPS);
        let server: Vec<String> = Cli::command()
            .get_subcommands()
            .map(|command| command.get_name().to_string())
            .filter(|name| name != "help")
            .collect();
        assert_eq!(server, ["serve", "doctor", "service"]);
        for own in ["serve", "doctor", "service"] {
            assert!(BusinessCli::command().find_subcommand(own).is_none(), "{own}");
        }
        for group in BUSINESS_GROUPS {
            assert!(
                Cli::try_parse_from(["mcp-server", group]).is_err(),
                "mcp-server accepted {group}"
            );
        }
    }

    /// The `sylvode` parser renames the program in help prose and never mentions `serve`, which
    /// it does not have, while `mcp-server`'s help keeps both.
    #[test]
    fn the_sylvode_parser_names_itself_and_never_serve_in_the_shared_option_help() {
        let mut screens = Vec::new();
        let mut business = business_cli_command();
        business.build();
        help_screens(&mut business, "sylvode", &mut screens);
        // The root screen is never shown: `sylvode` and `sylvode --help` print the overview that
        // `bin/sylvode.rs` builds, and only `sylvode <group> ...` reaches this parser.
        for (path, help) in screens.iter().filter(|(path, _)| path != "sylvode") {
            let mentions_serve = help
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .any(|word| word == "serve");
            assert!(!mentions_serve, "{path} help mentions serve:\n{help}");
            assert!(!help.contains("mcp-server"), "{path} help names mcp-server:\n{help}");
        }
        let mut command = business_cli_command();
        let help = command.render_long_help().to_string();
        assert!(help.contains("`sylvode projects list --config <path>`"), "{help}");
        assert!(help.contains("Every sylvode command acts as this bot."), "{help}");

        let legacy = Cli::command().render_long_help().to_string();
        assert!(legacy.contains("`mcp-server serve --config <path>`"), "{legacy}");
        assert!(legacy.contains("`serve --transport stdio`"), "{legacy}");
        for (from, _) in SERVE_PROSE {
            assert!(
                legacy.contains(from),
                "SERVE_PROSE no longer matches mcp-server's help: {from}"
            );
        }
    }

    #[test]
    fn accepts_concrete_cli_overrides() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(checked_api_url(" http://api:8080 ")?, "http://api:8080");
        assert_eq!(
            checked_bot_token(sv_credential::test_support::shaped(7))?,
            sv_credential::BotToken::parse(sv_credential::test_support::shaped(7))?
        );
        assert_eq!(
            checked_workspace_id("550e8400-e29b-41d4-a716-446655440000")?.to_string(),
            "550e8400-e29b-41d4-a716-446655440000"
        );
        assert_eq!(checked_bind_addr("0.0.0.0:8090")?, "0.0.0.0:8090");
        assert_eq!(checked_bind_addr("[::1]:8090")?, "[::1]:8090");
        Ok(())
    }

    #[test]
    fn the_api_url_default_still_targets_the_compose_api_port() {
        assert_eq!(DEFAULT_MCP_API_URL, "http://localhost:8081");
    }

    /// The shell templates a compose file used to interpolate are values, not configuration:
    /// reaching the process unexpanded means the deployment is broken, so they are refused
    /// rather than used as a hostname or a token.
    #[test]
    fn rejects_unexpanded_shell_templates_on_the_command_line() {
        assert!(checked_api_url("${SYLVODE_API_URL:-http://api:8080}").is_err());
        assert!(checked_bot_token("${SYLVODE_BOT_TOKEN:?set SYLVODE_BOT_TOKEN}").is_err());
        assert!(checked_workspace_id("${SYLVODE_WORKSPACE_ID:?set SYLVODE_WORKSPACE_ID}").is_err());
        assert!(checked_bind_addr("${SYLVODE_MCP_BIND_ADDR}").is_err());
    }

    #[test]
    fn rejects_placeholder_token_and_nil_workspace_on_the_command_line() {
        assert!(
            checked_bot_token(&format!(
                "{}replace_with_workspace_bot_token",
                sv_credential::BOT_TOKEN_PREFIX
            ))
            .is_err()
        );
        assert!(checked_bot_token("some_other_prefix_token").is_err());
        assert!(checked_bot_token("").is_err());
        assert!(checked_workspace_id("00000000-0000-0000-0000-000000000000").is_err());
        assert!(checked_workspace_id("not-a-uuid").is_err());
    }

    /// A `--bot-token` failure must not print the token it rejected.
    #[test]
    fn a_rejected_bot_token_is_never_echoed() {
        let Err(error) = checked_bot_token("nope_secret_material_here") else {
            panic!("a token without the svb_ prefix must be refused");
        };
        assert!(!error.to_string().contains("secret_material"), "{error}");
    }

    #[test]
    fn rejects_api_urls_that_are_not_absolute_http_urls() {
        assert!(checked_api_url("ftp://api:8080").is_err());
        assert!(checked_api_url("api:8080").is_err());
        assert!(checked_api_url("").is_err());
    }

    #[test]
    fn rejects_bind_addresses_without_a_usable_port() {
        assert!(checked_bind_addr("0.0.0.0").is_err());
        assert!(checked_bind_addr("0.0.0.0:0").is_err());
        assert!(checked_bind_addr("0.0.0.0:not-a-port").is_err());
        assert!(checked_bind_addr(":8090").is_err());
        assert!(checked_bind_addr("0.0.0.0 :8090").is_err());
    }

    #[test]
    fn approval_held_write_formats_valid_json_and_human_table_text() {
        use super::{OutputFormat, format_held_write};
        use crate::mrtr::approval::held_write_from_result;
        use crate::protocol::CallToolResult;

        let draft_id = "22222222-2222-4222-8222-222222222222";
        let result = CallToolResult::success(format!(
            "NOT APPLIED YET: held for approval (draft {draft_id}). Do not repeat the call; a workspace admin \
             reviews it in Sylvode. Read sylvode://drafts/{draft_id} for the outcome."
        ));
        let held = held_write_from_result(&result).expect("held write must be detected");
        assert_eq!(held.draft_id.as_deref(), Some(draft_id));
        assert_eq!(held.status, "pending");

        let json_out = format_held_write(&OutputFormat::Json, &held);
        let parsed: serde_json::Value =
            serde_json::from_str(&json_out).expect("JSON mode must emit valid JSON for held writes");
        assert_eq!(parsed["ok"], json!(false));
        assert_eq!(parsed["approval_required"], json!(true));
        assert_eq!(parsed["draft_id"], json!(draft_id));
        assert_eq!(parsed["status"], json!("pending"));

        let table_out = format_held_write(&OutputFormat::Table, &held);
        assert!(table_out.contains("approval_required"), "{table_out}");
        assert!(table_out.contains(draft_id), "{table_out}");
    }

    #[tokio::test]
    async fn approval_held_file_upload_returns_held_result_instead_of_serde_error()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{FilesAction, FilesCmd, run_file_upload};
        use crate::mrtr::approval::held_write_from_result;
        use crate::server::{McpServer, ToolSurface};
        use axum::{
            Json, Router,
            http::StatusCode,
            routing::{get, post},
        };

        let project_id = "33333333-3333-4333-8333-333333333333";
        let draft_id = "44444444-4444-4444-8444-444444444444";
        let router = Router::new()
            .route(
                &format!("/api/v1/projects/{project_id}/agent-policy"),
                get(|| async {
                    Json(json!({
                        "code": 0,
                        "data": { "mcp": { "tool_registry": { "enabled_tools": ["files.upload"] } } }
                    }))
                }),
            )
            .route(
                &format!("/api/v1/projects/{project_id}/upload-slots"),
                post(move || async move {
                    (
                        StatusCode::ACCEPTED,
                        Json(json!({
                            "code": 0,
                            "message": "approval_required",
                            "data": {
                                "approval": {
                                    "draft_id": draft_id,
                                    "status": "pending",
                                    "review_path": "/workspace/ws/projects/p/settings/drafts?draft=44444444-4444-4444-8444-444444444444"
                                }
                            }
                        })),
                    )
                }),
            );
        let base_url = crate::client::test_api::spawn(router).await?;
        let client = crate::client::test_api::client(base_url.clone())?;
        let server = McpServer::for_surface(client, ToolSurface::new(McpToolMode::Full, true));

        let project_uuid = uuid::Uuid::parse_str(project_id)?;
        let file_path = std::env::temp_dir().join(format!("sylvode-cli-upload-test-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&file_path, b"hello")?;
        let cmd = FilesCmd {
            action: FilesAction::Upload {
                file: file_path.clone(),
                project_id: project_uuid,
            },
        };
        let result = run_file_upload(&cmd, &server, &base_url).await;
        let _ = std::fs::remove_file(&file_path);
        let result = result?;
        let held = held_write_from_result(&result).expect("file upload 202 must return held-write result");
        assert_eq!(held.draft_id.as_deref(), Some(draft_id));
        Ok(())
    }
}
