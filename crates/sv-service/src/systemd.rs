//! Linux `systemd` unit renderer and lifecycle controller.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use crate::{InstallOptions, InstallOutcome, StatusOutput};
use crate::{LogsOptions, Scope, ServiceError, ServiceSpec};

/// Escapes `value` for inclusion inside a double-quoted `systemd` directive value
/// (such as `Environment="..."` or the executable path of `ExecStart="..."`).
///
/// Escapes `\`, `"`, and `%` (specifier prefix).
pub fn systemd_quoted_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            other => out.push(other),
        }
    }
    out
}

/// Escapes `value` for inclusion as a double-quoted argument in `ExecStart=`.
///
/// In addition to [`systemd_quoted_escape`], doubles `$` so `systemd` does not perform
/// environment variable expansion on the argument.
pub fn systemd_arg_escape(value: &str) -> String {
    systemd_quoted_escape(value).replace('$', "$$")
}

/// Escapes `value` for unquoted path directives such as `WorkingDirectory=`.
pub fn systemd_path_escape(value: &str) -> String {
    value.replace('%', "%%")
}

/// Computes the target `.service` file path for `spec`.
pub fn unit_path(spec: &ServiceSpec, home_dir: Option<&Path>) -> Result<PathBuf, ServiceError> {
    let unit = spec.linux_unit_name();
    match spec.scope {
        Scope::User => {
            let home = home_dir.ok_or(ServiceError::MissingEnv("HOME"))?;
            Ok(home.join(".config/systemd/user").join(unit))
        }
        Scope::System => Ok(PathBuf::from("/etc/systemd/system").join(unit)),
    }
}

/// Renders a complete `systemd` unit file for `spec`.
pub fn render_unit(spec: &ServiceSpec) -> Result<String, ServiceError> {
    spec.validate()?;

    let binary = spec.binary.to_str().ok_or_else(|| {
        ServiceError::InvalidInput(format!("binary path is not valid UTF-8: `{}`", spec.binary.display()))
    })?;
    let working_dir = spec.working_dir.to_str().ok_or_else(|| {
        ServiceError::InvalidInput(format!(
            "working directory is not valid UTF-8: `{}`",
            spec.working_dir.display()
        ))
    })?;

    let mut exec = format!("\"{}\"", systemd_quoted_escape(binary));
    for arg in &spec.args {
        let _ = write!(exec, " \"{}\"", systemd_arg_escape(arg));
    }

    let wanted_by = match spec.scope {
        Scope::User => "default.target",
        Scope::System => "multi-user.target",
    };

    let mut out = String::new();
    let _ = writeln!(out, "[Unit]");
    let _ = writeln!(out, "Description={}", spec.description);
    let _ = writeln!(out, "After=network-online.target");
    let _ = writeln!(out, "Wants=network-online.target");
    let _ = writeln!(out, "StartLimitIntervalSec=120");
    let _ = writeln!(out, "StartLimitBurst=5");
    let _ = writeln!(out);
    let _ = writeln!(out, "[Service]");
    let _ = writeln!(out, "Type=simple");
    if spec.scope == Scope::System
        && let Some(user) = spec.user.as_deref()
    {
        let _ = writeln!(out, "User={user}");
    }
    let _ = writeln!(out, "WorkingDirectory={}", systemd_path_escape(working_dir));
    let _ = writeln!(out, "ExecStart={exec}");
    for (key, value) in &spec.env {
        let pair = format!("{key}={value}");
        let _ = writeln!(out, "Environment=\"{}\"", systemd_quoted_escape(&pair));
    }
    let _ = writeln!(out, "TimeoutStopSec={}", spec.timeout_stop_secs);
    let _ = writeln!(out, "Restart=on-failure");
    let _ = writeln!(out, "RestartSec=5");
    if spec.preserve_tmux_process_group {
        let _ = writeln!(out, "KillMode=process");
    }
    let _ = writeln!(out, "StandardOutput=journal");
    let _ = writeln!(out, "StandardError=journal");
    let _ = writeln!(out);
    let _ = writeln!(out, "[Install]");
    let _ = writeln!(out, "WantedBy={wanted_by}");

    Ok(out)
}

/// Builds argument list for `systemctl`.
pub fn systemctl_args(scope: Scope, sub: &[&str]) -> Vec<String> {
    let mut args = Vec::with_capacity(sub.len() + usize::from(scope == Scope::User));
    if scope == Scope::User {
        args.push("--user".to_string());
    }
    args.extend(sub.iter().map(|s| (*s).to_string()));
    args
}

/// Builds argument list for `journalctl`.
pub fn journalctl_args(scope: Scope, unit: &str, opts: &LogsOptions) -> Vec<String> {
    let mut args = Vec::new();
    if scope == Scope::User {
        args.push("--user".to_string());
    }
    args.push("-u".to_string());
    args.push(unit.to_string());
    args.push("-n".to_string());
    args.push(opts.lines.to_string());
    if opts.follow {
        args.push("-f".to_string());
    }
    args
}

#[cfg(target_os = "linux")]
fn run_systemctl(scope: Scope, sub: &[&str]) -> Result<(), ServiceError> {
    let args = systemctl_args(scope, sub);
    let output = std::process::Command::new("systemctl")
        .args(&args)
        .output()
        .map_err(|source| ServiceError::Io {
            action: "run systemctl",
            path: None,
            source,
        })?;
    if !output.status.success() {
        return Err(ServiceError::CommandFailed {
            program: "systemctl",
            args,
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_user_linger_warning() -> Option<String> {
    let user = std::env::var("USER").ok().filter(|u| !u.is_empty())?;
    let output = std::process::Command::new("loginctl")
        .args(["show-user", &user, "-p", "Linger"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.lines().any(|line| line.trim().eq_ignore_ascii_case("Linger=no")) {
        return Some(format!(
            "systemd user linger is disabled for `{user}`; the service will stop on logout. \
             Enable it with: sudo loginctl enable-linger {user}"
        ));
    }
    None
}

/// Installs (or dry-runs) a `systemd` unit on Linux.
#[cfg(target_os = "linux")]
pub fn install(spec: &ServiceSpec, opts: &InstallOptions) -> Result<InstallOutcome, ServiceError> {
    spec.validate()?;
    let home = if spec.scope == Scope::User {
        Some(crate::home_dir()?)
    } else {
        None
    };
    let target_path = unit_path(spec, home.as_deref())?;
    let rendered = render_unit(spec)?;
    let unit = spec.linux_unit_name();

    if opts.dry_run {
        return Ok(InstallOutcome {
            target_path,
            rendered,
            service_name: unit,
            dry_run: true,
            started: false,
            unchanged: false,
            warnings: Vec::new(),
        });
    }

    let unchanged = std::fs::read_to_string(&target_path).is_ok_and(|existing| existing == rendered);
    if !unchanged {
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ServiceError::Io {
                action: "create unit directory",
                path: Some(parent.to_path_buf()),
                source,
            })?;
        }
        std::fs::write(&target_path, &rendered).map_err(|source| ServiceError::Io {
            action: "write systemd unit",
            path: Some(target_path.clone()),
            source,
        })?;
    }

    run_systemctl(spec.scope, &["daemon-reload"])?;
    run_systemctl(spec.scope, &["enable", &unit])?;

    let started = if opts.no_start {
        false
    } else {
        run_systemctl(spec.scope, &["restart", &unit])?;
        true
    };

    let mut warnings = Vec::new();
    if spec.scope == Scope::User
        && let Some(warning) = check_user_linger_warning()
    {
        warnings.push(warning);
    }

    Ok(InstallOutcome {
        target_path,
        rendered,
        service_name: unit,
        dry_run: false,
        started,
        unchanged,
        warnings,
    })
}

/// Stops, disables, removes the unit file, and reloads `systemd`.
#[cfg(target_os = "linux")]
pub fn uninstall(spec: &ServiceSpec) -> Result<PathBuf, ServiceError> {
    spec.validate_identity()?;
    let home = if spec.scope == Scope::User {
        Some(crate::home_dir()?)
    } else {
        None
    };
    let target_path = unit_path(spec, home.as_deref())?;
    let unit = spec.linux_unit_name();

    let _ = run_systemctl(spec.scope, &["stop", &unit]);
    let _ = run_systemctl(spec.scope, &["disable", &unit]);

    if target_path.exists() {
        std::fs::remove_file(&target_path).map_err(|source| ServiceError::Io {
            action: "remove systemd unit",
            path: Some(target_path.clone()),
            source,
        })?;
    }

    run_systemctl(spec.scope, &["daemon-reload"])?;
    Ok(target_path)
}

/// Starts the `systemd` unit.
#[cfg(target_os = "linux")]
pub fn start(spec: &ServiceSpec) -> Result<(), ServiceError> {
    spec.validate_identity()?;
    let unit = spec.linux_unit_name();
    run_systemctl(spec.scope, &["start", &unit])
}

/// Stops the `systemd` unit.
#[cfg(target_os = "linux")]
pub fn stop(spec: &ServiceSpec) -> Result<(), ServiceError> {
    spec.validate_identity()?;
    let unit = spec.linux_unit_name();
    run_systemctl(spec.scope, &["stop", &unit])
}

/// Restarts the `systemd` unit.
#[cfg(target_os = "linux")]
pub fn restart(spec: &ServiceSpec) -> Result<(), ServiceError> {
    spec.validate_identity()?;
    let unit = spec.linux_unit_name();
    run_systemctl(spec.scope, &["restart", &unit])
}

/// Queries `systemctl status --no-pager` for the unit.
#[cfg(target_os = "linux")]
pub fn status(spec: &ServiceSpec) -> Result<StatusOutput, ServiceError> {
    spec.validate_identity()?;
    let unit = spec.linux_unit_name();
    let args = systemctl_args(spec.scope, &["status", "--no-pager", &unit]);
    let output = std::process::Command::new("systemctl")
        .args(&args)
        .output()
        .map_err(|source| ServiceError::Io {
            action: "run systemctl status",
            path: None,
            source,
        })?;
    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    let err = String::from_utf8_lossy(&output.stderr);
    if !err.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&err);
    }
    Ok(StatusOutput {
        output: combined,
        exit_code: output.status.code().unwrap_or(1),
    })
}

/// Streams or prints logs via `journalctl`.
#[cfg(target_os = "linux")]
pub fn logs(spec: &ServiceSpec, opts: &LogsOptions) -> Result<(), ServiceError> {
    spec.validate_identity()?;
    let unit = spec.linux_unit_name();
    let args = journalctl_args(spec.scope, &unit, opts);
    let status = std::process::Command::new("journalctl")
        .args(&args)
        .status()
        .map_err(|source| ServiceError::Io {
            action: "run journalctl",
            path: None,
            source,
        })?;
    if !status.success() {
        return Err(ServiceError::CommandFailed {
            program: "journalctl",
            args,
            code: status.code(),
            stderr: String::new(),
        });
    }
    Ok(())
}
