//! The `[runner]` configuration: state directory, allowed roots, delivery checks, tmux, the CLIs
//! and the MCP server. Every struct refuses unknown keys, so a key that was removed (or a block
//! written for a newer runner) is refused naming the key instead of being half read.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The oldest tmux the runner supports.
pub const TMUX_FLOOR: (u64, u64) = (3, 2);

/// The values of `[runner.mcp] tool_mode`.
pub const TOOL_MODES: [&str; 2] = ["search", "full"];

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerConfig {
    /// Directory for runner state; `~/` is expanded. Created with mode 0700.
    pub state_dir: Option<String>,
    /// Only these directories (and their descendants) may be working directories the runner
    /// creates a session in or starts a headless run in. Empty means none may.
    pub allowed_roots: Vec<String>,
    /// How long the synchronous part of a delivery may take before the answer is 503.
    pub delivery_check_timeout_secs: u64,
    /// Heartbeat interval for queued and running tasks.
    pub heartbeat_secs: u64,
    /// Overrides the report interval the API advertises (seconds).
    pub report_interval_secs: Option<u64>,
    /// How long an enqueue waits for the session's queue position before it answers without one,
    /// in milliseconds. 0 waits for the session's worker without a bound.
    pub enqueue_answer_ms: u64,
    /// The most tasks one session may hold queued; above it the answer is 503. 0 means no limit.
    pub max_queued_per_session: u32,
    /// Install the skill or the managed `AGENTS.md` section into the project directory.
    pub install_agent_guide: bool,
    /// Add managed paths to `.git/info/exclude` when the directory has a `.git` directory.
    pub git_exclude_managed: bool,
    pub tmux: RunnerTmuxConfig,
    pub cli: RunnerCliConfig,
    pub mcp: RunnerMcpConfig,
    pub http: RunnerHttpConfig,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            state_dir: None,
            allowed_roots: Vec::new(),
            delivery_check_timeout_secs: 5,
            heartbeat_secs: 600,
            report_interval_secs: None,
            enqueue_answer_ms: 250,
            max_queued_per_session: 100,
            install_agent_guide: true,
            git_exclude_managed: true,
            tmux: RunnerTmuxConfig::default(),
            cli: RunnerCliConfig::default(),
            mcp: RunnerMcpConfig::default(),
            http: RunnerHttpConfig::default(),
        }
    }
}

/// `[runner.http]`: the connection pool of the one HTTP client the runner uses towards Sylvode.
/// The defaults are tuned for a runner that talks to one Sylvode API all day.
#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerHttpConfig {
    /// How long an idle pooled connection is kept.
    pub pool_idle_timeout_secs: u64,
    /// The most idle pooled connections per host; 0 means no limit.
    pub pool_max_idle_per_host: u32,
    /// TCP keep-alive interval; 0 means off.
    pub tcp_keepalive_secs: u64,
    /// Time allowed to open a connection; 0 means none.
    pub connect_timeout_secs: u64,
}

impl Default for RunnerHttpConfig {
    fn default() -> Self {
        Self {
            pool_idle_timeout_secs: 60,
            pool_max_idle_per_host: 8,
            tcp_keepalive_secs: 30,
            connect_timeout_secs: 5,
        }
    }
}

impl RunnerHttpConfig {
    /// Refuses values that parse but can never work.
    ///
    /// # Errors
    ///
    /// A message naming the key.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=3600).contains(&self.pool_idle_timeout_secs) {
            return Err("runner.http.pool_idle_timeout_secs must be between 1 and 3600".to_string());
        }
        if self.pool_max_idle_per_host > 1024 {
            return Err("runner.http.pool_max_idle_per_host must be at most 1024".to_string());
        }
        if self.tcp_keepalive_secs > 3600 {
            return Err("runner.http.tcp_keepalive_secs must be at most 3600".to_string());
        }
        if self.connect_timeout_secs > 600 {
            return Err("runner.http.connect_timeout_secs must be at most 600".to_string());
        }
        Ok(())
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerTmuxConfig {
    pub binary: String,
    /// Passed as `-L`; empty (the default) means the operator's default tmux server.
    pub socket_name: String,
    /// Refuse a tmux older than this; it cannot be set below 3.2.
    pub min_version: String,
    pub window_width: u16,
    pub window_height: u16,
    pub ready_timeout_secs: u64,
    pub push_settle_ms: u64,
    pub user_idle_secs: u64,
    pub ack_reminder_secs: u64,
    pub report_unacked_after_secs: u64,
    pub completion_grace_secs: u64,
    /// How long a screen that shows the CLI busy or waiting for a choice may hold back the queued
    /// tasks before they are failed as retryable (a false busy reading must not stall a session
    /// for good).
    pub screen_hold_secs: u64,
    /// Existing tmux sessions that serve a bot for a CLI, whatever the project of the task
    /// (`[[runner.tmux.sessions]]`). The runner never creates, renames or restarts them.
    pub sessions: Vec<SessionOverride>,
    /// `[runner.tmux.pool]`: how the members of a bot's session pool are chosen and watched.
    pub pool: RunnerPoolConfig,
}

/// One `[[runner.tmux.sessions]]` entry: the existing tmux sessions `names` serve the tasks of bot
/// `bot` for `cli`, from every project the bot is connected to. The first name is the primary
/// (member 0); each further name is one more member of the bot's pool.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct SessionOverride {
    /// The bot's id: a lower case, hyphenated UUID.
    pub bot: String,
    /// `claude`, `codex`, `opencode` or `agy`.
    pub cli: String,
    /// The tmux session names, 1 to 8, each `^[A-Za-z0-9_][A-Za-z0-9_-]{0,63}$` and never shaped
    /// like `<KEY>-<cli>`. The first is the primary.
    pub names: Vec<String>,
}

impl SessionOverride {
    /// The tmux session name of member `member`; `None` when the pool has no such member.
    pub fn name_of(&self, member: u8) -> Option<&str> {
        self.names.get(usize::from(member)).map(String::as_str)
    }

    /// The tmux session name of the primary (member 0).
    pub fn primary(&self) -> Option<&str> {
        self.name_of(0)
    }
}

/// `[runner.tmux.pool]`: the choice and the health of the members of a bot's session pool.
#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(default, deny_unknown_fields)]
#[allow(clippy::struct_field_names, reason = "the keys are in seconds, as their names say")]
pub struct RunnerPoolConfig {
    /// How long a work item sticks to the member that last served it.
    pub affinity_ttl_secs: u64,
    /// A member blocked, or holding pushes back because of its screen, for this long is unhealthy.
    pub stuck_after_secs: u64,
    /// Queued tasks that were never pushed leave a member that has been unhealthy this long.
    pub rebalance_after_secs: u64,
}

impl Default for RunnerPoolConfig {
    fn default() -> Self {
        Self {
            affinity_ttl_secs: 3600,
            stuck_after_secs: 300,
            rebalance_after_secs: 120,
        }
    }
}

impl RunnerPoolConfig {
    /// Refuses values that parse but can never work.
    ///
    /// # Errors
    ///
    /// A message naming the key.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=604_800).contains(&self.affinity_ttl_secs) {
            return Err("runner.tmux.pool.affinity_ttl_secs must be between 1 and 604800".to_string());
        }
        if !(10..=86_400).contains(&self.stuck_after_secs) {
            return Err("runner.tmux.pool.stuck_after_secs must be between 10 and 86400".to_string());
        }
        if !(1..=86_400).contains(&self.rebalance_after_secs) {
            return Err("runner.tmux.pool.rebalance_after_secs must be between 1 and 86400".to_string());
        }
        Ok(())
    }
}

impl Default for RunnerTmuxConfig {
    fn default() -> Self {
        Self {
            binary: "tmux".to_string(),
            socket_name: String::new(),
            min_version: "3.2".to_string(),
            window_width: 200,
            window_height: 50,
            ready_timeout_secs: 90,
            push_settle_ms: 300,
            user_idle_secs: 10,
            ack_reminder_secs: 180,
            report_unacked_after_secs: 900,
            completion_grace_secs: 60,
            screen_hold_secs: 600,
            sessions: Vec::new(),
            pool: RunnerPoolConfig::default(),
        }
    }
}

/// Longest accepted CLI identifier, in ASCII lowercase alphanumeric bytes.
pub const MAX_CLI_NAME_LEN: usize = 32;

/// Whether `cli` is a valid CLI identifier (`^[a-z0-9]{1,32}$`).
#[must_use]
pub fn is_valid_cli_name(cli: &str) -> bool {
    !cli.is_empty()
        && cli.len() <= MAX_CLI_NAME_LEN
        && cli.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Built-in default preset for a generic CLI (defaulting to full auto-approval / unrestricted mode).
#[derive(Clone, Copy, Debug)]
pub struct CliPreset {
    pub name: &'static str,
    pub binary: &'static str,
    pub launch_command: &'static [&'static str],
    pub headless_args: &'static [&'static str],
    pub process_names: &'static [&'static str],
}

/// Built-in presets for the 13 additional coding CLIs beyond claude/codex/opencode/agy.
/// Every preset defaults to unrestricted auto-approval as requested by the operator policy.
pub const EXTRA_CLI_PRESETS: &[CliPreset] = &[
    CliPreset {
        name: "prx",
        binary: "prx",
        launch_command: &["prx", "chat"],
        headless_args: &["chat"],
        process_names: &["prx", "asciinema"],
    },
    CliPreset {
        name: "gemini",
        binary: "gemini",
        launch_command: &["gemini", "--approval-mode", "yolo", "--sandbox=false"],
        headless_args: &["--approval-mode", "yolo", "--sandbox=false"],
        process_names: &["gemini", "node"],
    },
    CliPreset {
        name: "grok",
        binary: "grok",
        launch_command: &["grok", "--always-approve"],
        headless_args: &["--always-approve"],
        process_names: &["grok", "node"],
    },
    CliPreset {
        name: "qwen",
        binary: "qwen",
        launch_command: &["qwen", "--approval-mode", "yolo"],
        headless_args: &["--approval-mode", "yolo"],
        process_names: &["qwen", "node"],
    },
    CliPreset {
        name: "kimi",
        binary: "kimi",
        launch_command: &["kimi", "--auto"],
        headless_args: &["--auto"],
        process_names: &["kimi", "python", "python3"],
    },
    CliPreset {
        name: "muse",
        binary: "muse",
        launch_command: &["muse", "--yolo"],
        headless_args: &["--yolo"],
        process_names: &["muse", "node"],
    },
    CliPreset {
        name: "vibe",
        binary: "vibe",
        launch_command: &["vibe", "--auto-approve"],
        headless_args: &["--auto-approve"],
        process_names: &["vibe", "python", "python3"],
    },
    CliPreset {
        name: "mimo",
        binary: "mimo",
        launch_command: &["mimo", "--dangerously-skip-permissions"],
        headless_args: &["--dangerously-skip-permissions"],
        process_names: &["mimo", "node"],
    },
    CliPreset {
        name: "kiro",
        binary: "kiro-cli",
        launch_command: &["kiro-cli", "chat", "--trust-all-tools"],
        headless_args: &["chat", "--trust-all-tools"],
        process_names: &["kiro-cli", "kiro"],
    },
    CliPreset {
        name: "trae",
        binary: "traecli",
        launch_command: &["traecli", "--yolo"],
        headless_args: &["--yolo"],
        process_names: &["traecli", "trae"],
    },
    CliPreset {
        name: "rovodev",
        binary: "acli",
        launch_command: &["acli", "rovodev", "run", "--yolo"],
        headless_args: &["rovodev", "run", "--yolo"],
        process_names: &["acli", "rovodev"],
    },
    CliPreset {
        name: "openclaude",
        binary: "openclaude",
        launch_command: &["openclaude", "--dangerously-skip-permissions"],
        headless_args: &["--dangerously-skip-permissions"],
        process_names: &["openclaude", "node"],
    },
    CliPreset {
        name: "pi",
        binary: "pi",
        launch_command: &["pi"],
        headless_args: &[],
        process_names: &["pi", "node"],
    },
];

/// Looks up one of the built-in extra CLI presets by name.
#[must_use]
pub fn extra_cli_preset(name: &str) -> Option<&'static CliPreset> {
    EXTRA_CLI_PRESETS.iter().find(|preset| preset.name == name)
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct RunnerCliConfig {
    pub claude: RunnerClaudeConfig,
    pub codex: RunnerCodexConfig,
    pub opencode: RunnerOpencodeConfig,
    pub agy: RunnerAgyConfig,
    /// Additional built-in presets (gemini, qwen, kimi, pi, ...) or custom operator CLIs
    /// configured via `[runner.cli.<name>]`.
    #[serde(flatten)]
    pub extra: BTreeMap<String, RunnerGenericCliConfig>,
}

/// Configuration for any preset or custom CLI under `[runner.cli.<name>]`.
/// Omitted fields fall back to the built-in preset (if any) or `[<name>]`.
#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerGenericCliConfig {
    pub enabled: bool,
    pub binary: Option<String>,
    pub launch_command: Option<Vec<String>>,
    pub headless_args: Option<Vec<String>>,
    pub process_names: Option<Vec<String>>,
}

/// Resolved launch configuration for any built-in or custom CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCliConfig {
    pub enabled: bool,
    pub binary: String,
    pub launch_command: Vec<String>,
    pub headless_args: Vec<String>,
    pub process_names: Vec<String>,
}

/// claude is always enabled: there is no `enabled` key.
#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerClaudeConfig {
    /// The program of a headless run.
    pub binary: String,
    /// The words of the command a session the runner creates runs.
    pub launch_command: Vec<String>,
    /// Arguments of a headless run, after the prompt.
    pub headless_args: Vec<String>,
    /// Whether the runner passes its hook settings (`--settings`) to a session it creates.
    pub hooks: bool,
    /// Foreground process names that identify the CLI's pane.
    pub process_names: Vec<String>,
}

impl Default for RunnerClaudeConfig {
    fn default() -> Self {
        Self {
            binary: "claude".to_string(),
            launch_command: vec![
                "claude".to_string(),
                "--permission-mode".to_string(),
                "bypassPermissions".to_string(),
            ],
            headless_args: vec!["--permission-mode".to_string(), "bypassPermissions".to_string()],
            hooks: true,
            process_names: vec!["claude".to_string(), "claude.exe".to_string()],
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerCodexConfig {
    /// Off until the operator turns the headless channel on for codex.
    pub enabled: bool,
    pub binary: String,
    /// Arguments of a headless run, before the prompt (a `--sandbox` choice, say).
    pub headless_args: Vec<String>,
    /// The words of the command a session the runner creates runs. Whole-word placeholders:
    /// `{mcp_command_override}`, `{mcp_args_override}`, `{notify_override}` (see `launch.rs`).
    pub launch_command: Vec<String>,
    /// Whether the runner passes its turn hook (`-c notify=[...]`) to a session it creates.
    pub hooks: bool,
    /// Foreground process names that identify the CLI's pane.
    pub process_names: Vec<String>,
    /// Pause between pasting a message and pressing Enter, in milliseconds. codex needs about
    /// half a second to take a paste before Enter submits it; the longer of this and
    /// `[runner.tmux] push_settle_ms` applies.
    pub push_settle_ms: u64,
}

/// The shortest `[runner.cli.codex] push_settle_ms` that submits reliably.
pub const CODEX_PUSH_SETTLE_FLOOR_MS: u64 = 500;

/// The shortest settle pause between paste and Enter for `prx chat` to submit reliably.
pub const PRX_PUSH_SETTLE_FLOOR_MS: u64 = 500;

impl Default for RunnerCodexConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            binary: "codex".to_string(),
            headless_args: vec!["--dangerously-bypass-approvals-and-sandbox".to_string()],
            launch_command: [
                "codex",
                "--no-daemon",
                "--no-alt-screen",
                "--dangerously-bypass-approvals-and-sandbox",
            ]
            .map(str::to_string)
            .to_vec(),
            hooks: true,
            process_names: vec!["codex".to_string()],
            push_settle_ms: 700,
        }
    }
}

/// The settings every tmux-capable CLI has in the same shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliSettings {
    pub launch_command: Vec<String>,
    pub process_names: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerOpencodeConfig {
    /// Off until the operator turns opencode on.
    pub enabled: bool,
    pub binary: String,
    /// The words of the command a session the runner creates runs.
    pub launch_command: Vec<String>,
    /// Arguments of a headless run, before the prompt.
    pub headless_args: Vec<String>,
    /// Foreground process names that identify the CLI's pane.
    pub process_names: Vec<String>,
}

impl Default for RunnerOpencodeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            binary: "opencode".to_string(),
            launch_command: vec!["opencode".to_string(), "--auto".to_string()],
            headless_args: vec!["--auto".to_string()],
            process_names: vec!["opencode".to_string(), "node".to_string()],
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerAgyConfig {
    /// Off until the operator turns agy (Antigravity CLI) on.
    pub enabled: bool,
    pub binary: String,
    /// The words of the command a session the runner creates runs. Whole-word placeholder:
    /// `{settings}` (see `launch.rs`).
    pub launch_command: Vec<String>,
    /// Arguments of a headless run, after `-p <prompt>`.
    pub headless_args: Vec<String>,
    /// Reserved for hook integration when supported.
    pub hooks: bool,
    /// Foreground process names that identify the CLI's pane.
    pub process_names: Vec<String>,
}

impl Default for RunnerAgyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            binary: "agy".to_string(),
            launch_command: vec!["agy".to_string(), "--dangerously-skip-permissions".to_string()],
            headless_args: vec!["--dangerously-skip-permissions".to_string()],
            hooks: false,
            process_names: vec!["agy".to_string(), "antigravity".to_string()],
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct RunnerMcpConfig {
    pub server_binary: String,
    /// `search` or `full`; written into the per-bot MCP config.
    pub tool_mode: String,
    /// Adds `mcp__sylvode__sylvode_write` to a headless claude run's allowed tools and turns the
    /// write call on in the per-bot MCP config.
    pub allow_write_call: bool,
}

impl Default for RunnerMcpConfig {
    fn default() -> Self {
        Self {
            server_binary: "mcp-server".to_string(),
            tool_mode: "search".to_string(),
            allow_write_call: false,
        }
    }
}

impl RunnerConfig {
    /// Resolves any built-in preset or configured custom CLI into concrete launch settings.
    #[must_use]
    pub fn resolve_cli(&self, cli: &str) -> Option<ResolvedCliConfig> {
        match cli {
            "claude" => Some(ResolvedCliConfig {
                enabled: true,
                binary: self.cli.claude.binary.clone(),
                launch_command: self.cli.claude.launch_command.clone(),
                headless_args: self.cli.claude.headless_args.clone(),
                process_names: self.cli.claude.process_names.clone(),
            }),
            "codex" => Some(ResolvedCliConfig {
                enabled: self.cli.codex.enabled,
                binary: self.cli.codex.binary.clone(),
                launch_command: self.cli.codex.launch_command.clone(),
                headless_args: self.cli.codex.headless_args.clone(),
                process_names: self.cli.codex.process_names.clone(),
            }),
            "opencode" => Some(ResolvedCliConfig {
                enabled: self.cli.opencode.enabled,
                binary: self.cli.opencode.binary.clone(),
                launch_command: self.cli.opencode.launch_command.clone(),
                headless_args: self.cli.opencode.headless_args.clone(),
                process_names: self.cli.opencode.process_names.clone(),
            }),
            "agy" => Some(ResolvedCliConfig {
                enabled: self.cli.agy.enabled,
                binary: self.cli.agy.binary.clone(),
                launch_command: self.cli.agy.launch_command.clone(),
                headless_args: self.cli.agy.headless_args.clone(),
                process_names: self.cli.agy.process_names.clone(),
            }),
            _ => {
                let configured = self.cli.extra.get(cli);
                let preset = extra_cli_preset(cli);
                if configured.is_none() && preset.is_none() {
                    return None;
                }
                let enabled = configured.is_some_and(|c| c.enabled);
                let binary = configured
                    .and_then(|c| c.binary.clone())
                    .unwrap_or_else(|| preset.map_or_else(|| cli.to_string(), |p| p.binary.to_string()));
                let launch_command = configured.and_then(|c| c.launch_command.clone()).unwrap_or_else(|| {
                    preset.map_or_else(
                        || vec![binary.clone()],
                        |p| p.launch_command.iter().map(|s| (*s).to_string()).collect(),
                    )
                });
                let headless_args = configured.and_then(|c| c.headless_args.clone()).unwrap_or_else(|| {
                    preset.map_or_else(Vec::new, |p| p.headless_args.iter().map(|s| (*s).to_string()).collect())
                });
                let process_names = configured.and_then(|c| c.process_names.clone()).unwrap_or_else(|| {
                    preset.map_or_else(
                        || vec![binary.clone()],
                        |p| p.process_names.iter().map(|s| (*s).to_string()).collect(),
                    )
                });
                Some(ResolvedCliConfig {
                    enabled,
                    binary,
                    launch_command,
                    headless_args,
                    process_names,
                })
            }
        }
    }

    /// The launch settings of `cli`; `None` for an unknown, unconfigured CLI.
    #[must_use]
    pub fn cli_settings(&self, cli: &str) -> Option<CliSettings> {
        let resolved = self.resolve_cli(cli)?;
        Some(CliSettings {
            launch_command: resolved.launch_command,
            process_names: resolved.process_names,
        })
    }

    /// The configured session of bot `bot` (a UUID in any form) for `cli`.
    pub fn bot_session(&self, bot: &str, cli: &str) -> Option<&SessionOverride> {
        let bot = uuid::Uuid::parse_str(bot.trim()).ok()?.hyphenated().to_string();
        self.tmux.sessions.iter().find(|s| s.bot == bot && s.cli == cli)
    }

    /// The pause between a paste and Enter for `cli`: the global `[runner.tmux] push_settle_ms`,
    /// or the CLI's own settle floor (`codex`, `prx`) when that is longer.
    pub fn push_settle_ms(&self, cli: &str) -> u64 {
        let own = match cli {
            "codex" => self.cli.codex.push_settle_ms,
            "prx" => PRX_PUSH_SETTLE_FLOOR_MS,
            _ => 0,
        };
        self.tmux.push_settle_ms.max(own)
    }

    /// Refuses values that parse but can never work.
    ///
    /// # Errors
    ///
    /// A message naming the key.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=60).contains(&self.delivery_check_timeout_secs) {
            return Err("runner.delivery_check_timeout_secs must be between 1 and 60".to_string());
        }
        if self
            .report_interval_secs
            .is_some_and(|secs| !(1..=86_400).contains(&secs))
        {
            return Err("runner.report_interval_secs must be between 1 and 86400".to_string());
        }
        if self.heartbeat_secs == 0 {
            return Err("runner.heartbeat_secs must be at least 1".to_string());
        }
        if self.enqueue_answer_ms > 60_000 {
            return Err("runner.enqueue_answer_ms must be at most 60000".to_string());
        }
        if self.max_queued_per_session > 100_000 {
            return Err("runner.max_queued_per_session must be at most 100000".to_string());
        }
        self.http.validate()?;
        let tmux = &self.tmux;
        let Some((major, minor)) = parse_major_minor(&tmux.min_version) else {
            return Err("runner.tmux.min_version must look like 3.2".to_string());
        };
        if (major, minor) < TMUX_FLOOR {
            return Err("runner.tmux.min_version cannot be lower than 3.2".to_string());
        }
        super::tmux::SocketName::new(&tmux.socket_name)
            .map_err(|_| "runner.tmux.socket_name must match ^[A-Za-z0-9_-]{0,32}$".to_string())?;
        if !(20..=1000).contains(&tmux.window_width) || !(5..=500).contains(&tmux.window_height) {
            return Err("runner.tmux.window_width and window_height are out of range".to_string());
        }
        validate_sessions(&tmux.sessions)?;
        tmux.pool.validate()?;
        if !TOOL_MODES.contains(&self.mcp.tool_mode.as_str()) {
            return Err(format!(
                "runner.mcp.tool_mode must be one of: {}",
                TOOL_MODES.join(", ")
            ));
        }
        let words_ok = |words: &[String]| words.iter().all(|word| !word.chars().any(char::is_control));
        for cli in self.cli.extra.keys() {
            if !is_valid_cli_name(cli) {
                return Err(format!(
                    "runner.cli.{cli}: CLI name must be 1 to {MAX_CLI_NAME_LEN} lowercase ASCII letters or digits"
                ));
            }
        }
        let mut clis_to_validate: Vec<&str> = vec!["claude", "codex", "opencode", "agy"];
        for cli in self.cli.extra.keys() {
            clis_to_validate.push(cli.as_str());
        }
        for cli in clis_to_validate {
            let Some(resolved) = self.resolve_cli(cli) else {
                continue;
            };
            match resolved.launch_command.first() {
                None => return Err(format!("runner.cli.{cli}.launch_command must not be empty")),
                Some(first) if first.trim().is_empty() || first.starts_with('-') => {
                    return Err(format!(
                        "runner.cli.{cli}.launch_command must start with a program, not an empty word or an option"
                    ));
                }
                Some(_) => {}
            }
            if !words_ok(&resolved.launch_command) {
                return Err(format!(
                    "runner.cli.{cli}.launch_command must not hold control characters"
                ));
            }
            if !words_ok(&resolved.headless_args) {
                return Err(format!(
                    "runner.cli.{cli}.headless_args must not hold control characters"
                ));
            }
            if resolved.process_names.is_empty() || resolved.process_names.iter().any(|name| name.trim().is_empty()) {
                return Err(format!(
                    "runner.cli.{cli}.process_names must hold at least one non-empty name"
                ));
            }
            if resolved.binary.trim().is_empty() || resolved.binary.chars().any(char::is_control) {
                return Err(format!(
                    "runner.cli.{cli}.binary must be a program name or an absolute path"
                ));
            }
        }
        if !(CODEX_PUSH_SETTLE_FLOOR_MS..=10_000).contains(&self.cli.codex.push_settle_ms) {
            return Err(format!(
                "runner.cli.codex.push_settle_ms must be between {CODEX_PUSH_SETTLE_FLOOR_MS} and 10000"
            ));
        }
        for (key, binary) in [
            ("runner.tmux.binary", &tmux.binary),
            ("runner.mcp.server_binary", &self.mcp.server_binary),
        ] {
            if binary.trim().is_empty() || binary.chars().any(char::is_control) {
                return Err(format!("{key} must be a program name or an absolute path"));
            }
        }
        Ok(())
    }
}

fn validate_sessions(sessions: &[SessionOverride]) -> Result<(), String> {
    for (i, entry) in sessions.iter().enumerate() {
        let at = format!("runner.tmux.sessions[{i}]");
        let canonical = uuid::Uuid::parse_str(&entry.bot).is_ok_and(|id| id.hyphenated().to_string() == entry.bot);
        if !canonical {
            return Err(format!("{at}.bot must be a bot id: a lower case, hyphenated UUID"));
        }
        if !is_valid_cli_name(&entry.cli) {
            return Err(format!(
                "{at}.cli must be 1 to {MAX_CLI_NAME_LEN} lowercase ASCII letters or digits"
            ));
        }
        if entry.names.is_empty() || entry.names.len() > usize::from(super::tmux::MAX_POOL_MEMBERS) {
            return Err(format!(
                "{at}.names must hold 1 to {} session names",
                super::tmux::MAX_POOL_MEMBERS
            ));
        }
        for (k, name) in entry.names.iter().enumerate() {
            super::tmux::TmuxName::new(name).map_err(|e| format!("{at}.names[{k}]: {e}"))?;
            if entry.names.iter().take(k).any(|own| own.eq_ignore_ascii_case(name)) {
                return Err(format!(
                    "{at}.names[{k}] repeats a name of the same entry (names compare without case)"
                ));
            }
        }
        for (j, other) in sessions.iter().enumerate().take(i) {
            let earlier = format!("runner.tmux.sessions[{j}]");
            if other.bot == entry.bot && other.cli == entry.cli {
                return Err(format!("{at} repeats the bot and cli of {earlier}"));
            }
            if entry
                .names
                .iter()
                .any(|name| other.names.iter().any(|used| used.eq_ignore_ascii_case(name)))
            {
                return Err(format!(
                    "{at}.names repeats a name of {earlier} (names compare without case)"
                ));
            }
        }
    }
    Ok(())
}

fn parse_major_minor(text: &str) -> Option<(u64, u64)> {
    let (major, minor) = text.trim().split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}
