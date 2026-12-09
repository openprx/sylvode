//! One static profile per CLI: the facts about its screen that `detect.rs` reads (prompt glyph,
//! placeholder texts, the marker of a pasted message, the dialogs it shows). Everything that
//! differs between the CLIs and is a fact of the CLI itself lives here; what the operator may
//! change lives in `[runner.cli.<name>]` (see `config.rs`).

use super::detect::Dialog;

/// What the runner knows about one CLI.
pub struct CliProfile {
    /// `claude`, `codex`, `opencode`, `agy` or `prx`.
    pub name: &'static str,
    /// Whether the CLI may run on the tmux channel.
    pub tmux: bool,
    /// The glyphs that start the input line.
    pub prompt_glyphs: &'static [char],
    /// Whether a numbered option of a dialog (`› 1. Yes`) is drawn with a prompt glyph and must
    /// not be taken for the input line.
    pub options_use_prompt_glyph: bool,
    /// Texts that count as an empty input line when they are not drawn faint.
    pub placeholders: &'static [&'static str],
    /// How a message pasted into the input line starts when the CLI shows it (the CLI may
    /// collapse a large paste into a marker of its own).
    pub pasted_markers: &'static [&'static str],
    /// A text of the footer or banner that says permission checks are off (compared lower case).
    pub footer_bypass: Option<&'static str>,
    /// How the CLI is asked which MCP server it has.
    pub mcp_probe: Option<McpProbe>,
    /// The blocking dialog on a screen of plain text (no escape sequences), by the texts
    /// verified for this CLI.
    pub dialogs: fn(&str) -> Option<Dialog>,
}

/// How a CLI reports its MCP servers and which file names the bot's MCP setup in its arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpProbe {
    /// `claude mcp get sylvode`; the arguments carry `--mcp-config <bot>.claude.json`.
    ClaudeMcpGet,
    /// `codex mcp get sylvode --json`; the arguments carry `<bot>.toml`.
    CodexMcpGetJson,
    /// `agy mcp list`; the arguments carry `--settings <bot>.agy.json`.
    AgyMcpList,
}

impl McpProbe {
    /// The file of the bot that the CLI's arguments name when the runner started it.
    pub fn args_file(self, bot_id: &str) -> String {
        match self {
            Self::ClaudeMcpGet => format!("{bot_id}.claude.json"),
            Self::CodexMcpGetJson => format!("{bot_id}.toml"),
            Self::AgyMcpList => format!("{bot_id}.agy.json"),
        }
    }

    /// The arguments of the probe call, after the program.
    pub const fn command(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeMcpGet => &["mcp", "get", "sylvode"],
            Self::CodexMcpGetJson => &["mcp", "get", "sylvode", "--json"],
            Self::AgyMcpList => &["mcp", "list"],
        }
    }
}

impl CliProfile {
    /// Whether the text of the input line starts like a message the runner pasted.
    pub fn has_pasted_marker(&self, input: &str) -> bool {
        self.pasted_markers.iter().any(|marker| input.starts_with(marker))
    }
}

/// claude.
pub static CLAUDE: CliProfile = CliProfile {
    name: "claude",
    tmux: true,
    prompt_glyphs: &['>', '\u{276f}'],
    options_use_prompt_glyph: false,
    placeholders: &[],
    pasted_markers: &["[Sylvode"],
    footer_bypass: Some("bypass permissions on"),
    mcp_probe: Some(McpProbe::ClaudeMcpGet),
    dialogs: claude_dialogs,
};

/// codex (texts from the live captures of codex 0.171.0).
pub static CODEX: CliProfile = CliProfile {
    name: "codex",
    tmux: true,
    prompt_glyphs: &['\u{203a}'],
    options_use_prompt_glyph: true,
    // The placeholder is drawn faint; this is the non-faint fallback of the same composer.
    placeholders: &["Ask a follow-up question"],
    pasted_markers: &["[Sylvode", "[Pasted Content "],
    footer_bypass: Some("permissions: yolo mode"),
    mcp_probe: Some(McpProbe::CodexMcpGetJson),
    dialogs: codex_dialogs,
};

/// opencode.
pub static OPENCODE: CliProfile = CliProfile {
    name: "opencode",
    tmux: true,
    prompt_glyphs: &['>', '\u{276f}', '\u{203a}'],
    options_use_prompt_glyph: true,
    placeholders: &["Ask anything...", "Type a message..."],
    pasted_markers: &["[Sylvode", "[Pasted"],
    footer_bypass: None,
    mcp_probe: None,
    dialogs: opencode_dialogs,
};

/// agy (Antigravity CLI, verified against live captures of agy 1.5.23).
pub static AGY: CliProfile = CliProfile {
    name: "agy",
    tmux: true,
    prompt_glyphs: &['>', '\u{276f}', '\u{203a}'],
    options_use_prompt_glyph: true,
    placeholders: &[
        "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
        "Accept-edits mode: file edits auto-approved (shift+tab to cycle)",
        "Plan mode: research & plan only (shift+tab to cycle)",
        "Ask anything",
        "Type a message",
    ],
    pasted_markers: &["[Sylvode", "[Pasted"],
    footer_bypass: None,
    mcp_probe: Some(McpProbe::AgyMcpList),
    dialogs: agy_dialogs,
};

/// prx (OpenPRX CLI, `prx chat`, verified against live captures of prx 0.9.0).
pub static PRX: CliProfile = CliProfile {
    name: "prx",
    tmux: true,
    prompt_glyphs: &['\u{203a}', '>', '\u{276f}'],
    options_use_prompt_glyph: true,
    placeholders: &["Ask anything", "Type a message", "Send a message", "输入消息", "请输入"],
    pasted_markers: &["[Sylvode", "[Pasted"],
    footer_bypass: Some("完全自主"),
    mcp_probe: None,
    dialogs: prx_dialogs,
};

/// Generic fallback profile for additional built-in CLI presets and any custom operator CLI.
pub static GENERIC: CliProfile = CliProfile {
    name: "generic",
    tmux: true,
    prompt_glyphs: &['>', '\u{276f}', '\u{203a}'],
    options_use_prompt_glyph: true,
    placeholders: &["Ask anything", "Type a message", "Send a message"],
    pasted_markers: &["[Sylvode", "[Pasted"],
    footer_bypass: None,
    mcp_probe: None,
    dialogs: generic_dialogs,
};

/// The profile of the CLI called `name`. Built-in native profiles (`claude`, `codex`, `opencode`,
/// `agy`, `prx`) return their verified profile; all other valid CLI identifiers fall back to
/// [`GENERIC`].
pub fn profile(name: &str) -> Option<&'static CliProfile> {
    [&CLAUDE, &CODEX, &OPENCODE, &AGY, &PRX]
        .into_iter()
        .find(|p| p.name == name)
        .or_else(|| super::config::is_valid_cli_name(name).then_some(&GENERIC))
}

fn prx_dialogs(screen: &str) -> Option<Dialog> {
    if screen.contains("usage limit") || screen.contains("quota exceeded") || screen.contains("rate limit exceeded") {
        Some(Dialog::UsageLimit)
    } else if screen.contains("Please log in")
        || screen.contains("Please sign in")
        || screen.contains("Select login method")
        || screen.contains("未登录")
    {
        Some(Dialog::NotLoggedIn)
    } else if screen.contains("Trust this folder") || screen.contains("Do you trust this directory") {
        Some(Dialog::Trust)
    } else if screen.contains("需要审批")
        || screen.contains("Approve command")
        || screen.contains("Permission required")
    {
        Some(Dialog::CommandPermission)
    } else {
        None
    }
}

fn generic_dialogs(screen: &str) -> Option<Dialog> {
    if screen.contains("usage limit") || screen.contains("quota exceeded") || screen.contains("rate limit exceeded") {
        Some(Dialog::UsageLimit)
    } else if screen.contains("Please log in")
        || screen.contains("Please sign in")
        || screen.contains("Select login method")
    {
        Some(Dialog::NotLoggedIn)
    } else if screen.contains("Trust this folder") || screen.contains("Do you trust this directory") {
        Some(Dialog::Trust)
    } else if screen.contains("Permission required") || screen.contains("Approve command") {
        Some(Dialog::CommandPermission)
    } else {
        None
    }
}

fn opencode_dialogs(screen: &str) -> Option<Dialog> {
    if screen.contains("usage limit") || screen.contains("rate limit exceeded") {
        Some(Dialog::UsageLimit)
    } else if screen.contains("Select a provider")
        || screen.contains("Connect a provider")
        || screen.contains("Please log in")
    {
        Some(Dialog::NotLoggedIn)
    } else if screen.contains("Trust this folder") || screen.contains("Do you trust this directory") {
        Some(Dialog::Trust)
    } else if screen.contains("Permission required") || screen.contains("Allow once") {
        Some(Dialog::CommandPermission)
    } else {
        None
    }
}

fn agy_dialogs(screen: &str) -> Option<Dialog> {
    if screen.contains("usage limit") || screen.contains("quota exceeded") {
        Some(Dialog::UsageLimit)
    } else if screen.contains("Sign in to")
        || screen.contains("Please sign in")
        || screen.contains("Select login method")
    {
        Some(Dialog::NotLoggedIn)
    } else if screen.contains("Do you trust the contents of this project?")
        || screen.contains("Yes, I trust this folder")
        || screen.contains("Trust this folder")
        || screen.contains("Do you trust this workspace")
    {
        Some(Dialog::Trust)
    } else if screen.contains("Permission required")
        || screen.contains("Approve command")
        || screen.contains("Allow tool")
    {
        Some(Dialog::CommandPermission)
    } else {
        None
    }
}

fn claude_dialogs(screen: &str) -> Option<Dialog> {
    if screen.contains("Is this a project you created or one you trust") || screen.contains("Yes, I trust this folder")
    {
        Some(Dialog::Trust)
    } else if screen.contains("Bypass Permissions mode") && screen.contains("Yes, I accept") {
        Some(Dialog::BypassConfirm)
    } else if screen.contains("Select login method") || screen.contains("Please run /login") {
        Some(Dialog::NotLoggedIn)
    } else {
        None
    }
}

fn codex_dialogs(screen: &str) -> Option<Dialog> {
    if screen.contains("usage limit") {
        Some(Dialog::UsageLimit)
    } else if screen.contains("Welcome to Codex, OpenAI's command-line coding agent") {
        Some(Dialog::NotLoggedIn)
    } else if screen.contains("Trust this folder?") && screen.contains("1. Trust and continue") {
        Some(Dialog::Trust)
    } else if screen.contains("Hooks need review") {
        Some(Dialog::HooksReview)
    } else if screen.contains("Would you like to run the following command?") {
        Some(Dialog::CommandPermission)
    } else if asks_mcp_tool_approval(screen) {
        Some(Dialog::McpApproval)
    } else if screen.contains("enter select \u{b7} esc back") {
        Some(Dialog::Chooser)
    } else {
        None
    }
}

/// `Allow the <server> MCP server to run tool` on one line.
fn asks_mcp_tool_approval(screen: &str) -> bool {
    screen.lines().any(|line| {
        line.find("Allow the ")
            .is_some_and(|at| line[at + "Allow the ".len()..].contains(" MCP server to run tool"))
    })
}
