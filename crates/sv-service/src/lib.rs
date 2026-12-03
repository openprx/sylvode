//! Cross-platform (`Linux systemd` and `macOS launchd`) service management for Sylvode binaries.
//!
//! This crate has zero external dependencies and provides deterministic rendering plus
//! OS-native lifecycle control (`install`, `uninstall`, `start`, `stop`, `restart`, `status`,
//! `logs`) for both `sylvode-runner` and `mcp-server`.

pub mod launchd;
pub mod systemd;

use std::fmt;
use std::path::{Path, PathBuf};

/// Scope of an installed service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// Per-user service (`systemd --user` on Linux, `~/Library/LaunchAgents` on macOS).
    #[default]
    User,
    /// System-wide service (`/etc/systemd/system` on Linux, `/Library/LaunchDaemons` on macOS).
    System,
}

impl Scope {
    /// Parses `"user"` or `"system"` (ASCII case-insensitive).
    pub fn parse(raw: &str) -> Result<Self, ServiceError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "user" => Ok(Self::User),
            "system" => Ok(Self::System),
            other => Err(ServiceError::InvalidInput(format!(
                "invalid scope `{other}`; expected `user` or `system`"
            ))),
        }
    }

    /// Canonical lowercase name of this scope.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::System => "system",
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Target operating system service manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// Linux `systemd`.
    Linux,
    /// macOS `launchd`.
    MacOs,
}

impl Platform {
    /// Detects the host platform at compile time.
    pub const fn current() -> Result<Self, ServiceError> {
        #[cfg(target_os = "linux")]
        {
            Ok(Self::Linux)
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self::MacOs)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Err(ServiceError::UnsupportedPlatform)
        }
    }
}

/// Errors produced while validating, rendering, or controlling a service.
#[derive(Debug)]
pub enum ServiceError {
    /// Service management is only supported on Linux (`systemd`) and macOS (`launchd`).
    UnsupportedPlatform,
    /// An argument, path, instance name, or specification field failed validation.
    InvalidInput(String),
    /// A required environment variable (such as `HOME`) is missing.
    MissingEnv(&'static str),
    /// Filesystem I/O failed.
    Io {
        action: &'static str,
        path: Option<PathBuf>,
        source: std::io::Error,
    },
    /// An external service-manager command (`systemctl`, `launchctl`, `journalctl`, `tail`) failed.
    CommandFailed {
        program: &'static str,
        args: Vec<String>,
        code: Option<i32>,
        stderr: String,
    },
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                f.write_str("service management is only supported on Linux (systemd) and macOS (launchd)")
            }
            Self::InvalidInput(msg) => f.write_str(msg),
            Self::MissingEnv(name) => write!(f, "required environment variable `{name}` is not set"),
            Self::Io { action, path, source } => match path {
                Some(path) => write!(f, "failed to {action} `{}`: {source}", path.display()),
                None => write!(f, "failed to {action}: {source}"),
            },
            Self::CommandFailed {
                program,
                args,
                code,
                stderr,
            } => {
                let code_desc = code.map_or_else(|| "terminated by signal".to_string(), |c| format!("exit {c}"));
                let detail = stderr.trim();
                if detail.is_empty() {
                    write!(f, "`{program} {}` failed ({code_desc})", args.join(" "))
                } else {
                    write!(f, "`{program} {}` failed ({code_desc}): {detail}", args.join(" "))
                }
            }
        }
    }
}

impl std::error::Error for ServiceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Full specification of a managed Sylvode service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    /// Base service name on Linux (e.g. `"sylvode-runner"` or `"sylvode-mcp"`).
    pub service_base: String,
    /// Base reverse-DNS label on macOS (e.g. `"dev.sylvode.runner"` or `"dev.sylvode.mcp"`).
    pub label_base: String,
    /// Human-readable description placed in the unit file.
    pub description: String,
    /// Absolute path to the executable binary.
    pub binary: PathBuf,
    /// Arguments passed after the binary.
    pub args: Vec<String>,
    /// Working directory for the service process.
    pub working_dir: PathBuf,
    /// Environment variables baked into the service definition.
    pub env: Vec<(String, String)>,
    /// Stop timeout in seconds (`TimeoutStopSec` on Linux).
    pub timeout_stop_secs: u32,
    /// Preserve detached child process groups such as tmux servers (`KillMode=process` on Linux,
    /// `AbandonProcessGroup=true` and `Aqua`/`Interactive` user session keys on macOS).
    pub preserve_tmux_process_group: bool,
    /// Optional validated instance suffix (`^[a-z0-9][a-z0-9-]{0,31}$`).
    pub instance: Option<String>,
    /// User-level or system-wide service scope.
    pub scope: Scope,
    /// Optional OS user name for `Scope::System` services.
    pub user: Option<String>,
    /// Optional log directory override (used on macOS launchd).
    pub log_dir: Option<PathBuf>,
}

impl ServiceSpec {
    /// Returns the Linux systemd unit name, e.g. `sylvode-runner.service` or
    /// `sylvode-runner-prod.service`.
    pub fn linux_unit_name(&self) -> String {
        self.instance.as_deref().map_or_else(
            || format!("{}.service", self.service_base),
            |inst| format!("{}-{inst}.service", self.service_base),
        )
    }

    /// Returns the macOS launchd label, e.g. `dev.sylvode.runner` or `dev.sylvode.runner.prod`.
    pub fn macos_label(&self) -> String {
        self.instance
            .as_deref()
            .map_or_else(|| self.label_base.clone(), |inst| format!("{}.{inst}", self.label_base))
    }

    /// Returns the filename stem used for macOS log files (`<stem>.out.log`, `<stem>.err.log`).
    pub fn log_stem(&self) -> String {
        self.instance.as_deref().map_or_else(
            || self.service_base.clone(),
            |inst| format!("{}-{inst}", self.service_base),
        )
    }

    /// Returns the platform-appropriate identifier (unit name on Linux, label on macOS).
    pub fn service_name(&self, platform: Platform) -> String {
        match platform {
            Platform::Linux => self.linux_unit_name(),
            Platform::MacOs => self.macos_label(),
        }
    }

    /// Validates identifiers, paths, and options that are independent of `install`.
    pub fn validate_identity(&self) -> Result<(), ServiceError> {
        if self.service_base.trim().is_empty() {
            return Err(ServiceError::InvalidInput("service_base must not be empty".to_string()));
        }
        if self.label_base.trim().is_empty() {
            return Err(ServiceError::InvalidInput("label_base must not be empty".to_string()));
        }
        if let Some(inst) = self.instance.as_deref() {
            validate_instance_name(inst)?;
        }
        if let Some(user) = self.user.as_deref() {
            if self.scope == Scope::User {
                return Err(ServiceError::InvalidInput(
                    "--user is only valid with --scope system".to_string(),
                ));
            }
            validate_os_user(user)?;
        }
        Ok(())
    }

    /// Validates every field required to render and install a service definition.
    pub fn validate(&self) -> Result<(), ServiceError> {
        self.validate_identity()?;
        reject_newlines("description", &self.description)?;
        if !self.binary.is_absolute() {
            return Err(ServiceError::InvalidInput(format!(
                "binary path must be absolute: `{}`",
                self.binary.display()
            )));
        }
        reject_path_newlines("binary", &self.binary)?;
        if !self.working_dir.is_absolute() {
            return Err(ServiceError::InvalidInput(format!(
                "working directory must be absolute: `{}`",
                self.working_dir.display()
            )));
        }
        reject_path_newlines("working_dir", &self.working_dir)?;
        for arg in &self.args {
            reject_newlines("argument", arg)?;
        }
        for (key, value) in &self.env {
            validate_env_key(key)?;
            reject_newlines("environment value", value)?;
        }
        if let Some(dir) = &self.log_dir {
            if !dir.is_absolute() {
                return Err(ServiceError::InvalidInput(format!(
                    "log directory must be absolute: `{}`",
                    dir.display()
                )));
            }
            reject_path_newlines("log_dir", dir)?;
        }
        Ok(())
    }
}

/// Options for [`install`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InstallOptions {
    /// Write and enable/bootstrap the service without starting it.
    pub no_start: bool,
    /// Render the service definition and target path without touching disk or calling the OS manager.
    pub dry_run: bool,
}

/// Options for [`logs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogsOptions {
    /// Follow log output continuously (`-f`).
    pub follow: bool,
    /// Number of trailing lines to show (`-n`).
    pub lines: usize,
}

impl Default for LogsOptions {
    fn default() -> Self {
        Self {
            follow: false,
            lines: 100,
        }
    }
}

/// Result returned by [`install`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    /// Path to the systemd unit or launchd plist.
    pub target_path: PathBuf,
    /// Rendered unit or plist contents.
    pub rendered: String,
    /// Service name (Linux unit name or macOS label).
    pub service_name: String,
    /// True when `--dry-run` was requested and nothing was written.
    pub dry_run: bool,
    /// True when the service was started as part of install.
    pub started: bool,
    /// True when the existing unit/plist already matched byte-for-byte.
    pub unchanged: bool,
    /// Non-fatal operational warnings (such as disabled systemd user linger).
    pub warnings: Vec<String>,
}

/// Result returned by [`status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusOutput {
    /// Raw stdout+stderr output from `systemctl status` or `launchctl print`.
    pub output: String,
    /// Exit code reported by the service manager (`0` when active/loaded).
    pub exit_code: i32,
}

/// Validates an instance name against `^[a-z0-9][a-z0-9-]{0,31}$`.
pub fn validate_instance_name(name: &str) -> Result<(), ServiceError> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return Err(ServiceError::InvalidInput(format!(
            "invalid instance name `{name}`: must be 1 to 32 lowercase ASCII letters, digits, or hyphens"
        )));
    }
    let Some(&first) = bytes.first() else {
        return Err(ServiceError::InvalidInput(
            "instance name must not be empty".to_string(),
        ));
    };
    if !matches!(first, b'a'..=b'z' | b'0'..=b'9') {
        return Err(ServiceError::InvalidInput(format!(
            "invalid instance name `{name}`: must start with a lowercase letter or digit"
        )));
    }
    if !bytes.iter().all(|&b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-')) {
        return Err(ServiceError::InvalidInput(format!(
            "invalid instance name `{name}`: only lowercase ASCII letters, digits, and `-` are allowed"
        )));
    }
    Ok(())
}

/// Validates an OS username for `Scope::System` services.
pub fn validate_os_user(user: &str) -> Result<(), ServiceError> {
    if user.is_empty() || user.len() > 64 {
        return Err(ServiceError::InvalidInput(format!(
            "invalid OS user `{user}`: must be 1 to 64 characters"
        )));
    }
    if !user
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(ServiceError::InvalidInput(format!(
            "invalid OS user `{user}`: only ASCII letters, digits, `_`, `-`, and `.` are allowed"
        )));
    }
    Ok(())
}

fn validate_env_key(key: &str) -> Result<(), ServiceError> {
    if key.is_empty()
        || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || key.bytes().next().is_some_and(|b| b.is_ascii_digit())
    {
        return Err(ServiceError::InvalidInput(format!(
            "invalid environment variable name `{key}`"
        )));
    }
    Ok(())
}

fn reject_newlines(field: &str, value: &str) -> Result<(), ServiceError> {
    if value.contains('\n') || value.contains('\r') || value.contains('\0') {
        return Err(ServiceError::InvalidInput(format!(
            "{field} must not contain newline or NUL characters"
        )));
    }
    Ok(())
}

fn reject_path_newlines(field: &str, path: &Path) -> Result<(), ServiceError> {
    let text = path
        .to_str()
        .ok_or_else(|| ServiceError::InvalidInput(format!("{field} path is not valid UTF-8: `{}`", path.display())))?;
    reject_newlines(field, text)
}

/// Captures standard service environment variables from the current process.
///
/// Captures `PATH`, `HOME`, `USER`, `LANG` (defaulting to `en_US.UTF-8`), and `TMUX_TMPDIR`
/// when `preserve_tmux_process_group` is true and the variable is set.
pub fn capture_env(preserve_tmux_process_group: bool) -> Vec<(String, String)> {
    let mut env = Vec::new();
    for key in ["PATH", "HOME", "USER"] {
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            env.push((key.to_string(), val));
        }
    }
    let lang = std::env::var("LANG")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "en_US.UTF-8".to_string());
    env.push(("LANG".to_string(), lang));

    if preserve_tmux_process_group
        && let Ok(val) = std::env::var("TMUX_TMPDIR")
        && !val.is_empty()
    {
        env.push(("TMUX_TMPDIR".to_string(), val));
    }
    env
}

/// Resolves the current user's `HOME` directory from the environment.
pub fn home_dir() -> Result<PathBuf, ServiceError> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or(ServiceError::MissingEnv("HOME"))
}

/// Renders the service definition and computes its target path for `platform` without touching disk.
pub fn render(spec: &ServiceSpec, platform: Platform) -> Result<(PathBuf, String), ServiceError> {
    spec.validate()?;
    let home = if spec.scope == Scope::User {
        Some(home_dir()?)
    } else {
        None
    };
    match platform {
        Platform::Linux => {
            let path = systemd::unit_path(spec, home.as_deref())?;
            let rendered = systemd::render_unit(spec)?;
            Ok((path, rendered))
        }
        Platform::MacOs => {
            let path = launchd::plist_path(spec, home.as_deref())?;
            let log_dir = launchd::log_dir(spec, home.as_deref())?;
            let rendered = launchd::render_plist(spec, &log_dir)?;
            Ok((path, rendered))
        }
    }
}

/// Installs (or dry-runs) the service on the current host platform.
pub fn install(spec: &ServiceSpec, opts: &InstallOptions) -> Result<InstallOutcome, ServiceError> {
    #[cfg(target_os = "linux")]
    {
        systemd::install(spec, opts)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::install(spec, opts)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (spec, opts);
        Err(ServiceError::UnsupportedPlatform)
    }
}

/// Stops, disables/boots out, and removes the service file on the current host platform.
pub fn uninstall(spec: &ServiceSpec) -> Result<PathBuf, ServiceError> {
    #[cfg(target_os = "linux")]
    {
        systemd::uninstall(spec)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::uninstall(spec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = spec;
        Err(ServiceError::UnsupportedPlatform)
    }
}

/// Starts the installed service on the current host platform.
pub fn start(spec: &ServiceSpec) -> Result<(), ServiceError> {
    #[cfg(target_os = "linux")]
    {
        systemd::start(spec)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::start(spec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = spec;
        Err(ServiceError::UnsupportedPlatform)
    }
}

/// Stops the installed service on the current host platform.
pub fn stop(spec: &ServiceSpec) -> Result<(), ServiceError> {
    #[cfg(target_os = "linux")]
    {
        systemd::stop(spec)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::stop(spec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = spec;
        Err(ServiceError::UnsupportedPlatform)
    }
}

/// Restarts the installed service on the current host platform.
pub fn restart(spec: &ServiceSpec) -> Result<(), ServiceError> {
    #[cfg(target_os = "linux")]
    {
        systemd::restart(spec)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::restart(spec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = spec;
        Err(ServiceError::UnsupportedPlatform)
    }
}

/// Queries service status on the current host platform.
pub fn status(spec: &ServiceSpec) -> Result<StatusOutput, ServiceError> {
    #[cfg(target_os = "linux")]
    {
        systemd::status(spec)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::status(spec)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = spec;
        Err(ServiceError::UnsupportedPlatform)
    }
}

/// Streams or prints service logs on the current host platform.
pub fn logs(spec: &ServiceSpec, opts: &LogsOptions) -> Result<(), ServiceError> {
    #[cfg(target_os = "linux")]
    {
        systemd::logs(spec, opts)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::logs(spec, opts)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (spec, opts);
        Err(ServiceError::UnsupportedPlatform)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn sample_runner_spec(scope: Scope) -> ServiceSpec {
        ServiceSpec {
            service_base: "sylvode-runner".to_string(),
            label_base: "dev.sylvode.runner".to_string(),
            description: "Sylvode Runner Service".to_string(),
            binary: PathBuf::from("/usr/local/bin/sylvode-runner"),
            args: vec!["/srv/sylvode/runner.toml".to_string()],
            working_dir: PathBuf::from("/srv/sylvode"),
            env: vec![
                ("PATH".to_string(), "/usr/local/bin:/usr/bin:/bin".to_string()),
                ("HOME".to_string(), "/srv/sylvode".to_string()),
                ("USER".to_string(), "sylvode".to_string()),
                ("LANG".to_string(), "en_US.UTF-8".to_string()),
                ("TMUX_TMPDIR".to_string(), "/tmp/tmux-sylvode".to_string()),
            ],
            timeout_stop_secs: 90,
            preserve_tmux_process_group: true,
            instance: None,
            scope,
            user: (scope == Scope::System).then(|| "sylvode".to_string()),
            log_dir: None,
        }
    }

    fn sample_mcp_spec(scope: Scope) -> ServiceSpec {
        ServiceSpec {
            service_base: "sylvode-mcp".to_string(),
            label_base: "dev.sylvode.mcp".to_string(),
            description: "Sylvode MCP Server".to_string(),
            binary: PathBuf::from("/usr/local/bin/mcp-server"),
            args: vec![
                "serve".to_string(),
                "--transport".to_string(),
                "http".to_string(),
                "--config".to_string(),
                "/etc/sylvode/sylvode-mcp.toml".to_string(),
            ],
            working_dir: PathBuf::from("/etc/sylvode"),
            env: vec![
                ("PATH".to_string(), "/usr/local/bin:/usr/bin:/bin".to_string()),
                ("LANG".to_string(), "en_US.UTF-8".to_string()),
            ],
            timeout_stop_secs: 15,
            preserve_tmux_process_group: false,
            instance: Some("prod-1".to_string()),
            scope,
            user: None,
            log_dir: None,
        }
    }

    #[test]
    fn instance_name_validation_rules() {
        for valid in ["a", "0", "prod", "runner-1", "a-b-c-01234567890123456789012345"] {
            assert!(validate_instance_name(valid).is_ok(), "should accept `{valid}`");
        }
        let too_long = "a".repeat(33);
        for invalid in [
            "",
            "-leading",
            "Upper",
            "has_underscore",
            "has.dot",
            "has space",
            "a/b",
            too_long.as_str(),
        ] {
            assert!(validate_instance_name(invalid).is_err(), "should reject `{invalid}`");
        }
    }

    #[test]
    fn service_names_include_optional_instance() {
        let mut spec = sample_runner_spec(Scope::User);
        assert_eq!(spec.linux_unit_name(), "sylvode-runner.service");
        assert_eq!(spec.macos_label(), "dev.sylvode.runner");
        assert_eq!(spec.log_stem(), "sylvode-runner");

        spec.instance = Some("lead".to_string());
        assert_eq!(spec.linux_unit_name(), "sylvode-runner-lead.service");
        assert_eq!(spec.macos_label(), "dev.sylvode.runner.lead");
        assert_eq!(spec.log_stem(), "sylvode-runner-lead");
    }

    #[test]
    fn user_flag_rejected_on_user_scope() {
        let mut spec = sample_runner_spec(Scope::User);
        spec.user = Some("sylvode".to_string());
        let err = spec.validate().expect_err("must reject --user on user scope");
        assert!(err.to_string().contains("--scope system"), "{err}");
    }

    #[test]
    fn relative_paths_and_newlines_are_rejected() {
        let mut spec = sample_runner_spec(Scope::User);
        spec.binary = PathBuf::from("relative/bin");
        assert!(spec.validate().is_err());

        let mut spec = sample_runner_spec(Scope::User);
        spec.args.push("line1\nExecStart=/evil".to_string());
        assert!(spec.validate().is_err());
    }

    #[test]
    fn systemd_unit_rendering_user_and_system_and_kill_mode() {
        let runner_user = sample_runner_spec(Scope::User);
        let unit = systemd::render_unit(&runner_user).unwrap();
        assert!(unit.contains("[Unit]\n"));
        assert!(unit.contains("After=network-online.target\n"));
        assert!(unit.contains("Wants=network-online.target\n"));
        // StartLimit* must be in [Unit], NOT [Service]
        let unit_section = unit.split("[Service]").next().unwrap();
        let service_section = unit
            .split("[Service]")
            .nth(1)
            .unwrap()
            .split("[Install]")
            .next()
            .unwrap();
        assert!(unit_section.contains("StartLimitIntervalSec=120\n"), "{unit}");
        assert!(unit_section.contains("StartLimitBurst=5\n"), "{unit}");
        assert!(!service_section.contains("StartLimit"), "{unit}");
        assert!(service_section.contains("KillMode=process\n"), "{unit}");
        assert!(service_section.contains("TimeoutStopSec=90\n"), "{unit}");
        assert!(!service_section.contains("User="), "{unit}");
        assert!(unit.contains("WantedBy=default.target\n"), "{unit}");

        let runner_system = sample_runner_spec(Scope::System);
        let sys_unit = systemd::render_unit(&runner_system).unwrap();
        assert!(sys_unit.contains("User=sylvode\n"), "{sys_unit}");
        assert!(sys_unit.contains("WantedBy=multi-user.target\n"), "{sys_unit}");

        let mcp_user = sample_mcp_spec(Scope::User);
        let mcp_unit = systemd::render_unit(&mcp_user).unwrap();
        assert!(!mcp_unit.contains("KillMode=process"), "{mcp_unit}");
        assert!(mcp_unit.contains("TimeoutStopSec=15\n"), "{mcp_unit}");
        assert!(
            mcp_unit.contains(
                "ExecStart=\"/usr/local/bin/mcp-server\" \"serve\" \"--transport\" \"http\" \"--config\" \"/etc/sylvode/sylvode-mcp.toml\"\n"
            ),
            "{mcp_unit}"
        );
    }

    #[test]
    fn systemd_escaping_handles_special_characters() {
        let odd = r#"/srv/odd dir & 100% $HOME \ "q""#;
        assert_eq!(
            systemd::systemd_quoted_escape(odd),
            r#"/srv/odd dir & 100%% $HOME \\ \"q\""#
        );
        assert_eq!(
            systemd::systemd_arg_escape(odd),
            r#"/srv/odd dir & 100%% $$HOME \\ \"q\""#
        );
        assert_eq!(systemd::systemd_path_escape(odd), r#"/srv/odd dir & 100%% $HOME \ "q""#);

        let mut spec = sample_runner_spec(Scope::User);
        spec.binary = PathBuf::from(odd);
        spec.args = vec![odd.to_string()];
        spec.working_dir = PathBuf::from(odd);
        let unit = systemd::render_unit(&spec).unwrap();
        assert!(
            unit.contains(r#"ExecStart="/srv/odd dir & 100%% $HOME \\ \"q\"" "/srv/odd dir & 100%% $$HOME \\ \"q\"""#),
            "{unit}"
        );
        assert!(
            unit.contains("WorkingDirectory=/srv/odd dir & 100%% $HOME \\ \"q\"\n"),
            "{unit}"
        );
    }

    #[test]
    fn launchd_plist_rendering_user_system_and_xml_escaping() {
        let runner_user = sample_runner_spec(Scope::User);
        let log_dir = PathBuf::from("/var/log/sylvode-test");
        let plist = launchd::render_plist(&runner_user, &log_dir).unwrap();
        assert!(plist.contains("<key>Label</key>\n    <string>dev.sylvode.runner</string>"));
        assert!(plist.contains("<key>AbandonProcessGroup</key>\n    <true/>"));
        assert!(plist.contains("<key>LimitLoadToSessionType</key>\n    <string>Aqua</string>"));
        assert!(plist.contains("<key>ProcessType</key>\n    <string>Interactive</string>"));
        assert!(
            plist.contains(
                "<key>StandardOutPath</key>\n    <string>/var/log/sylvode-test/sylvode-runner.out.log</string>"
            )
        );
        assert!(plist.contains(
            "<key>StandardErrorPath</key>\n    <string>/var/log/sylvode-test/sylvode-runner.err.log</string>"
        ));
        assert!(plist.contains("<key>TMUX_TMPDIR</key>"));
        assert!(!plist.contains("<key>UserName</key>"));

        let runner_sys = sample_runner_spec(Scope::System);
        let sys_plist = launchd::render_plist(&runner_sys, &log_dir).unwrap();
        assert!(sys_plist.contains("<key>UserName</key>\n    <string>sylvode</string>"));
        assert!(sys_plist.contains("<key>AbandonProcessGroup</key>\n    <true/>"));
        // LimitLoadToSessionType=Aqua and ProcessType=Interactive are user-scope only
        assert!(!sys_plist.contains("LimitLoadToSessionType"));
        assert!(!sys_plist.contains("ProcessType"));

        let mcp_user = sample_mcp_spec(Scope::User);
        let mcp_plist = launchd::render_plist(&mcp_user, &log_dir).unwrap();
        assert!(mcp_plist.contains("<key>Label</key>\n    <string>dev.sylvode.mcp.prod-1</string>"));
        assert!(!mcp_plist.contains("AbandonProcessGroup"));
        assert!(!mcp_plist.contains("LimitLoadToSessionType"));
        assert!(!mcp_plist.contains("ProcessType"));
        assert!(
            mcp_plist.contains("<string>sylvode-mcp-prod-1.out.log</string>")
                || mcp_plist.contains("/sylvode-mcp-prod-1.out.log</string>")
        );

        // XML escaping
        assert_eq!(
            launchd::xml_escape(r#"a & b < c > d "e" 'f'"#),
            "a &amp; b &lt; c &gt; d &quot;e&quot; &apos;f&apos;"
        );
    }

    #[test]
    fn command_argument_builders() {
        assert_eq!(
            systemd::systemctl_args(Scope::User, &["restart", "sylvode-runner.service"]),
            vec!["--user", "restart", "sylvode-runner.service"]
        );
        assert_eq!(
            systemd::systemctl_args(Scope::System, &["restart", "sylvode-runner.service"]),
            vec!["restart", "sylvode-runner.service"]
        );
        assert_eq!(
            systemd::journalctl_args(
                Scope::User,
                "sylvode-mcp.service",
                &LogsOptions {
                    follow: true,
                    lines: 50,
                }
            ),
            vec!["--user", "-u", "sylvode-mcp.service", "-n", "50", "-f"]
        );

        assert_eq!(launchd::launchd_domain(Scope::User, 501), "gui/501");
        assert_eq!(launchd::launchd_domain(Scope::System, 0), "system");
        assert_eq!(
            launchd::bootstrap_args(Scope::User, 501, Path::new("/var/tmp/dev.sylvode.runner.plist")),
            vec!["bootstrap", "gui/501", "/var/tmp/dev.sylvode.runner.plist"]
        );
        assert_eq!(
            launchd::kickstart_args(Scope::User, 501, "dev.sylvode.runner", true),
            vec!["kickstart", "-k", "gui/501/dev.sylvode.runner"]
        );
        assert_eq!(
            launchd::bootout_args(Scope::System, 0, "dev.sylvode.mcp"),
            vec!["bootout", "system/dev.sylvode.mcp"]
        );
    }
}
