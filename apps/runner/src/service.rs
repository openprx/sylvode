//! Built-in cross-platform (`systemd` / `launchd`) service management for `sylvode-runner`.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sv_service::{InstallOptions, LogsOptions, Scope, ServiceSpec};

const SERVICE_BASE: &str = "sylvode-runner";
const LABEL_BASE: &str = "dev.sylvode.runner";
const DESCRIPTION: &str = "Sylvode Runner Service";
const TIMEOUT_STOP_SECS: u32 = 90;
const DEFAULT_CONFIG_PATH: &str = "config.toml";

/// Help text for `sylvode-runner service`.
pub const SERVICE_HELP: &str = "\
Manage sylvode-runner as an OS-native service (Linux systemd / macOS launchd).

Usage: sylvode-runner service <ACTION> [OPTIONS]

Actions:
  install      Render, write, enable/bootstrap, and start the service
  uninstall    Stop, disable/bootout, and remove the service file
  start        Start the installed service
  stop         Stop the installed service
  restart      Restart the installed service
  status       Show OS service status
  logs         Show or follow service logs

Options:
  --config PATH        Path to runner TOML config [default: config.toml] (install)
  --working-dir DIR    Working directory override [default: parent of --config] (install)
  --name INST          Optional instance name (^[a-z0-9][a-z0-9-]{0,31}$)
  --scope user|system  Service scope [default: user]
  --user USER          OS user for --scope system (install)
  --no-start           Install and enable without starting (install)
  --dry-run            Print rendered service definition and target path without writing (install)
  -f, --follow         Follow log output (logs)
  -n LINES             Number of log lines to display [default: 100] (logs)
  -h, --help           Print this help and exit
";

/// Subcommand action under `sylvode-runner service`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Uninstall,
    Start,
    Stop,
    Restart,
    Status,
    Logs,
}

/// Parsed arguments for `sylvode-runner service`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceArgs {
    pub action: Action,
    pub config_path: String,
    pub working_dir: Option<PathBuf>,
    pub name: Option<String>,
    pub scope: Scope,
    pub user: Option<String>,
    pub no_start: bool,
    pub dry_run: bool,
    pub follow: bool,
    pub lines: usize,
}

/// Parses arguments following `sylvode-runner service`.
///
/// Returns `Ok(None)` when `-h` or `--help` is requested.
pub fn parse_args(rest: &[OsString]) -> Result<Option<ServiceArgs>, String> {
    if rest.is_empty() || rest.iter().any(|item| item == "-h" || item == "--help") {
        return Ok(None);
    }

    let mut items = rest.iter();
    let action = match items.next().and_then(|item| item.to_str()) {
        Some("install") => Action::Install,
        Some("uninstall") => Action::Uninstall,
        Some("start") => Action::Start,
        Some("stop") => Action::Stop,
        Some("restart") => Action::Restart,
        Some("status") => Action::Status,
        Some("logs") => Action::Logs,
        Some(other) => {
            return Err(format!(
                "unknown service action `{other}`; expected install, uninstall, start, stop, restart, status, or logs"
            ));
        }
        None => return Ok(None),
    };

    let mut args = ServiceArgs {
        action,
        config_path: DEFAULT_CONFIG_PATH.to_string(),
        working_dir: None,
        name: None,
        scope: Scope::User,
        user: None,
        no_start: false,
        dry_run: false,
        follow: false,
        lines: 100,
    };

    while let Some(item) = items.next() {
        let text = item
            .to_str()
            .ok_or_else(|| "arguments must be valid UTF-8".to_string())?;
        let mut value = |flag: &str| -> Result<String, String> {
            items
                .next()
                .and_then(|v| v.to_str())
                .map(str::to_string)
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match text {
            "--config" => args.config_path = value("--config")?,
            "--working-dir" => args.working_dir = Some(PathBuf::from(value("--working-dir")?)),
            "--name" => args.name = Some(value("--name")?),
            "--scope" => {
                let raw = value("--scope")?;
                args.scope = Scope::parse(&raw).map_err(|e| e.to_string())?;
            }
            "--user" => args.user = Some(value("--user")?),
            "--no-start" => args.no_start = true,
            "--dry-run" => args.dry_run = true,
            "-f" | "--follow" => args.follow = true,
            "-n" | "--lines" => {
                let raw = value(text)?;
                args.lines = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid line count `{raw}` for `{text}`"))?;
            }
            other => return Err(format!("unknown option `{other}` for `service`")),
        }
    }

    Ok(Some(args))
}

fn write_stdout(text: &str) -> ExitCode {
    let mut stdout = std::io::stdout().lock();
    if stdout.write_all(text.as_bytes()).and_then(|()| stdout.flush()).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn write_stderr_line(text: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{text}");
}

fn identity_spec(args: &ServiceArgs) -> ServiceSpec {
    ServiceSpec {
        service_base: SERVICE_BASE.to_string(),
        label_base: LABEL_BASE.to_string(),
        description: DESCRIPTION.to_string(),
        binary: PathBuf::from("/usr/local/bin/sylvode-runner"),
        args: Vec::new(),
        working_dir: PathBuf::from("/"),
        env: Vec::new(),
        timeout_stop_secs: TIMEOUT_STOP_SECS,
        preserve_tmux_process_group: true,
        instance: args.name.clone(),
        scope: args.scope,
        user: args.user.clone(),
        log_dir: None,
    }
}

fn build_install_spec(args: &ServiceArgs) -> Result<(ServiceSpec, PathBuf), String> {
    let abs_config = std::fs::canonicalize(&args.config_path)
        .map_err(|e| format!("failed to resolve config path `{}`: {e}", args.config_path))?;
    let abs_config_str = abs_config
        .to_str()
        .ok_or_else(|| format!("config path is not valid UTF-8: `{}`", abs_config.display()))?
        .to_string();

    // Validate the runner configuration before installing the service.
    crate::config::Config::load(&abs_config_str)
        .map_err(|e| format!("invalid runner configuration `{abs_config_str}`: {e}"))?;

    let binary = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| format!("failed to resolve current executable path: {e}"))?;

    let working_dir = match &args.working_dir {
        Some(dir) => std::fs::canonicalize(dir)
            .map_err(|e| format!("failed to resolve --working-dir `{}`: {e}", dir.display()))?,
        None => abs_config
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("config path `{}` has no parent directory", abs_config.display()))?,
    };

    let spec = ServiceSpec {
        service_base: SERVICE_BASE.to_string(),
        label_base: LABEL_BASE.to_string(),
        description: DESCRIPTION.to_string(),
        binary,
        args: vec![abs_config_str],
        working_dir,
        env: sv_service::capture_env(true),
        timeout_stop_secs: TIMEOUT_STOP_SECS,
        preserve_tmux_process_group: true,
        instance: args.name.clone(),
        scope: args.scope,
        user: args.user.clone(),
        log_dir: None,
    };

    Ok((spec, abs_config))
}

/// Executes `sylvode-runner service <action>`.
pub fn run(args: &ServiceArgs) -> ExitCode {
    match args.action {
        Action::Install => {
            let (spec, abs_config) = match build_install_spec(args) {
                Ok(pair) => pair,
                Err(e) => {
                    write_stderr_line(&format!("error: {e}"));
                    return ExitCode::FAILURE;
                }
            };
            let outcome = match sv_service::install(
                &spec,
                &InstallOptions {
                    no_start: args.no_start,
                    dry_run: args.dry_run,
                },
            ) {
                Ok(outcome) => outcome,
                Err(e) => {
                    write_stderr_line(&format!("error: {e}"));
                    return ExitCode::FAILURE;
                }
            };

            if outcome.dry_run {
                let text = format!("# Target: {}\n{}", outcome.target_path.display(), outcome.rendered);
                return write_stdout(&text);
            }

            let mut out = format!(
                "Installed service `{}` at {}\n",
                outcome.service_name,
                outcome.target_path.display()
            );
            if outcome.unchanged {
                out.push_str("Service definition was already up to date.\n");
            }
            if outcome.started {
                out.push_str("Service started.\n");
            } else {
                out.push_str("Service installed without starting (--no-start).\n");
            }
            for warning in &outcome.warnings {
                let _ = writeln!(out, "warning: {warning}");
            }
            let _ = writeln!(
                out,
                "Hint: verify prerequisites in the service environment with:\n  sylvode-runner doctor --as-service --config {}",
                abs_config.display()
            );
            write_stdout(&out)
        }
        Action::Uninstall => {
            let spec = identity_spec(args);
            match sv_service::uninstall(&spec) {
                Ok(path) => write_stdout(&format!("Removed service file {}\n", path.display())),
                Err(e) => {
                    write_stderr_line(&format!("error: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
        Action::Start => {
            let spec = identity_spec(args);
            match sv_service::start(&spec) {
                Ok(()) => write_stdout("Service started.\n"),
                Err(e) => {
                    write_stderr_line(&format!("error: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
        Action::Stop => {
            let spec = identity_spec(args);
            match sv_service::stop(&spec) {
                Ok(()) => write_stdout("Service stopped.\n"),
                Err(e) => {
                    write_stderr_line(&format!("error: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
        Action::Restart => {
            let spec = identity_spec(args);
            match sv_service::restart(&spec) {
                Ok(()) => write_stdout("Service restarted.\n"),
                Err(e) => {
                    write_stderr_line(&format!("error: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
        Action::Status => {
            let spec = identity_spec(args);
            match sv_service::status(&spec) {
                Ok(status) => {
                    let _ = write_stdout(&status.output);
                    let code = u8::try_from(status.exit_code).unwrap_or(1);
                    ExitCode::from(code)
                }
                Err(e) => {
                    write_stderr_line(&format!("error: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
        Action::Logs => {
            let spec = identity_spec(args);
            let opts = LogsOptions {
                follow: args.follow,
                lines: args.lines,
            };
            match sv_service::logs(&spec, &opts) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    write_stderr_line(&format!("error: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parse_service_install_options() {
        let parsed = parse_args(&os_args(&[
            "install",
            "--config",
            "/etc/sylvode/runner.toml",
            "--name",
            "lead",
            "--scope",
            "system",
            "--user",
            "sylvode",
            "--no-start",
            "--dry-run",
        ]))
        .unwrap()
        .expect("args");
        assert_eq!(parsed.action, Action::Install);
        assert_eq!(parsed.config_path, "/etc/sylvode/runner.toml");
        assert_eq!(parsed.name.as_deref(), Some("lead"));
        assert_eq!(parsed.scope, Scope::System);
        assert_eq!(parsed.user.as_deref(), Some("sylvode"));
        assert!(parsed.no_start);
        assert!(parsed.dry_run);
    }

    #[test]
    fn parse_service_logs_and_help() {
        let parsed = parse_args(&os_args(&["logs", "-f", "-n", "50", "--name", "prod"]))
            .unwrap()
            .expect("args");
        assert_eq!(parsed.action, Action::Logs);
        assert!(parsed.follow);
        assert_eq!(parsed.lines, 50);
        assert_eq!(parsed.name.as_deref(), Some("prod"));

        assert_eq!(parse_args(&os_args(&["--help"])).unwrap(), None);
        assert_eq!(parse_args(&os_args(&[])).unwrap(), None);
        assert!(parse_args(&os_args(&["bogus"])).is_err());
    }
}
