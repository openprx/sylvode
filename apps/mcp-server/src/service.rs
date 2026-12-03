//! Built-in cross-platform (`systemd` / `launchd`) service management for `mcp-server`.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use platform::config::{McpTransport, SylvodeConfig};
use sv_service::{InstallOptions, LogsOptions, Scope, ServiceSpec};

use crate::cli::{GlobalArgs, ServiceAction, ServiceCmd, ServiceScope, Transport};

const SERVICE_BASE: &str = "sylvode-mcp";
const LABEL_BASE: &str = "dev.sylvode.mcp";
const DESCRIPTION: &str = "Sylvode MCP Server";
const TIMEOUT_STOP_SECS: u32 = 15;

impl From<ServiceScope> for Scope {
    fn from(scope: ServiceScope) -> Self {
        match scope {
            ServiceScope::User => Self::User,
            ServiceScope::System => Self::System,
        }
    }
}

fn identity_spec(name: Option<String>, scope: Scope, user: Option<String>) -> ServiceSpec {
    ServiceSpec {
        service_base: SERVICE_BASE.to_string(),
        label_base: LABEL_BASE.to_string(),
        description: DESCRIPTION.to_string(),
        binary: PathBuf::from("/usr/local/bin/mcp-server"),
        args: Vec::new(),
        working_dir: PathBuf::from("/"),
        env: Vec::new(),
        timeout_stop_secs: TIMEOUT_STOP_SECS,
        preserve_tmux_process_group: false,
        instance: name,
        scope,
        user,
        log_dir: None,
    }
}

fn write_stdout(text: &str) -> anyhow::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    stdout.flush()?;
    Ok(())
}

/// Runs `mcp-server service <action>`.
///
/// Returns `Ok(exit_code)` so `status` can propagate the OS service manager's exit code.
pub fn run(global: &GlobalArgs, cmd: &ServiceCmd) -> anyhow::Result<i32> {
    match &cmd.action {
        ServiceAction::Install {
            transport,
            working_dir,
            name,
            scope,
            user,
            no_start,
            dry_run,
        } => {
            let transport_str = match transport {
                Transport::Http => "http",
                Transport::Sse => "sse",
                Transport::Stdio => {
                    anyhow::bail!(
                        "transport `stdio` cannot be installed as a persistent service: \
                         stdio is spawned per-client over stdin/stdout. Use `--transport http` or `--transport sse`."
                    );
                }
            };

            let config_path = global
                .config
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("`mcp-server service install` requires `--config <PATH>`"))?;
            let abs_config = std::fs::canonicalize(config_path)
                .map_err(|e| anyhow::anyhow!("failed to resolve --config `{}`: {e}", config_path.display()))?;
            let abs_config_str = abs_config
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("config path is not valid UTF-8: `{}`", abs_config.display()))?
                .to_string();

            // Validate configuration before installing the service.
            let mut config = SylvodeConfig::load(Some(&abs_config))?;
            config.mcp.transport = McpTransport::from(*transport);
            let _ = config.mcp_runtime()?;

            let binary = std::env::current_exe()
                .and_then(std::fs::canonicalize)
                .map_err(|e| anyhow::anyhow!("failed to resolve current executable path: {e}"))?;

            let resolved_working_dir = match working_dir {
                Some(dir) => std::fs::canonicalize(dir)
                    .map_err(|e| anyhow::anyhow!("failed to resolve --working-dir `{}`: {e}", dir.display()))?,
                None => abs_config
                    .parent()
                    .map(Path::to_path_buf)
                    .ok_or_else(|| anyhow::anyhow!("config path `{}` has no parent directory", abs_config.display()))?,
            };

            let spec = ServiceSpec {
                service_base: SERVICE_BASE.to_string(),
                label_base: LABEL_BASE.to_string(),
                description: DESCRIPTION.to_string(),
                binary,
                args: vec![
                    "serve".to_string(),
                    "--transport".to_string(),
                    transport_str.to_string(),
                    "--config".to_string(),
                    abs_config_str,
                ],
                working_dir: resolved_working_dir,
                env: sv_service::capture_env(false),
                timeout_stop_secs: TIMEOUT_STOP_SECS,
                preserve_tmux_process_group: false,
                instance: name.clone(),
                scope: (*scope).into(),
                user: user.clone(),
                log_dir: None,
            };

            let outcome = sv_service::install(
                &spec,
                &InstallOptions {
                    no_start: *no_start,
                    dry_run: *dry_run,
                },
            )?;

            if outcome.dry_run {
                write_stdout(&format!(
                    "# Target: {}\n{}",
                    outcome.target_path.display(),
                    outcome.rendered
                ))?;
                return Ok(0);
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
            write_stdout(&out)?;
            Ok(0)
        }
        ServiceAction::Uninstall { name, scope } => {
            let spec = identity_spec(name.clone(), (*scope).into(), None);
            let path = sv_service::uninstall(&spec)?;
            write_stdout(&format!("Removed service file {}\n", path.display()))?;
            Ok(0)
        }
        ServiceAction::Start { name, scope } => {
            let spec = identity_spec(name.clone(), (*scope).into(), None);
            sv_service::start(&spec)?;
            write_stdout("Service started.\n")?;
            Ok(0)
        }
        ServiceAction::Stop { name, scope } => {
            let spec = identity_spec(name.clone(), (*scope).into(), None);
            sv_service::stop(&spec)?;
            write_stdout("Service stopped.\n")?;
            Ok(0)
        }
        ServiceAction::Restart { name, scope } => {
            let spec = identity_spec(name.clone(), (*scope).into(), None);
            sv_service::restart(&spec)?;
            write_stdout("Service restarted.\n")?;
            Ok(0)
        }
        ServiceAction::Status { name, scope } => {
            let spec = identity_spec(name.clone(), (*scope).into(), None);
            let status = sv_service::status(&spec)?;
            write_stdout(&status.output)?;
            Ok(status.exit_code)
        }
        ServiceAction::Logs {
            name,
            scope,
            follow,
            lines,
        } => {
            let spec = identity_spec(name.clone(), (*scope).into(), None);
            sv_service::logs(
                &spec,
                &LogsOptions {
                    follow: *follow,
                    lines: *lines,
                },
            )?;
            Ok(0)
        }
    }
}
