//! macOS `launchd` plist renderer and modern `launchctl` domain controller.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use crate::{InstallOptions, InstallOutcome, StatusOutput};
use crate::{LogsOptions, Scope, ServiceError, ServiceSpec};

/// Escapes `value` for safe inclusion in XML text nodes and attribute values.
pub fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Computes the target `.plist` file path for `spec`.
pub fn plist_path(spec: &ServiceSpec, home_dir: Option<&Path>) -> Result<PathBuf, ServiceError> {
    let filename = format!("{}.plist", spec.macos_label());
    match spec.scope {
        Scope::User => {
            let home = home_dir.ok_or(ServiceError::MissingEnv("HOME"))?;
            Ok(home.join("Library/LaunchAgents").join(filename))
        }
        Scope::System => Ok(PathBuf::from("/Library/LaunchDaemons").join(filename)),
    }
}

/// Resolves the macOS log directory for `spec`.
pub fn log_dir(spec: &ServiceSpec, home_dir: Option<&Path>) -> Result<PathBuf, ServiceError> {
    if let Some(dir) = &spec.log_dir {
        return Ok(dir.clone());
    }
    match spec.scope {
        Scope::User => {
            let home = home_dir.ok_or(ServiceError::MissingEnv("HOME"))?;
            Ok(home.join("Library/Logs/sylvode"))
        }
        Scope::System => Ok(PathBuf::from("/var/log/sylvode")),
    }
}

/// Returns `(stdout_log_path, stderr_log_path)` for `spec` inside `log_dir`.
pub fn log_paths(spec: &ServiceSpec, log_dir: &Path) -> (PathBuf, PathBuf) {
    let stem = spec.log_stem();
    (
        log_dir.join(format!("{stem}.out.log")),
        log_dir.join(format!("{stem}.err.log")),
    )
}

/// Renders a macOS `launchd` XML property list for `spec`.
pub fn render_plist(spec: &ServiceSpec, resolved_log_dir: &Path) -> Result<String, ServiceError> {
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
    let (stdout_path, stderr_path) = log_paths(spec, resolved_log_dir);
    let stdout_str = stdout_path.to_str().ok_or_else(|| {
        ServiceError::InvalidInput(format!(
            "stdout log path is not valid UTF-8: `{}`",
            stdout_path.display()
        ))
    })?;
    let stderr_str = stderr_path.to_str().ok_or_else(|| {
        ServiceError::InvalidInput(format!(
            "stderr log path is not valid UTF-8: `{}`",
            stderr_path.display()
        ))
    })?;

    let label = spec.macos_label();

    let mut out = String::new();
    let _ = writeln!(out, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _ = writeln!(
        out,
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">"
    );
    let _ = writeln!(out, "<plist version=\"1.0\">");
    let _ = writeln!(out, "<dict>");

    let _ = writeln!(out, "    <key>Label</key>");
    let _ = writeln!(out, "    <string>{}</string>", xml_escape(&label));

    let _ = writeln!(out, "    <key>ProgramArguments</key>");
    let _ = writeln!(out, "    <array>");
    let _ = writeln!(out, "        <string>{}</string>", xml_escape(binary));
    for arg in &spec.args {
        let _ = writeln!(out, "        <string>{}</string>", xml_escape(arg));
    }
    let _ = writeln!(out, "    </array>");

    let _ = writeln!(out, "    <key>WorkingDirectory</key>");
    let _ = writeln!(out, "    <string>{}</string>", xml_escape(working_dir));

    if spec.scope == Scope::System
        && let Some(user) = spec.user.as_deref()
    {
        let _ = writeln!(out, "    <key>UserName</key>");
        let _ = writeln!(out, "    <string>{}</string>", xml_escape(user));
    }

    if !spec.env.is_empty() {
        let _ = writeln!(out, "    <key>EnvironmentVariables</key>");
        let _ = writeln!(out, "    <dict>");
        for (key, value) in &spec.env {
            let _ = writeln!(out, "        <key>{}</key>", xml_escape(key));
            let _ = writeln!(out, "        <string>{}</string>", xml_escape(value));
        }
        let _ = writeln!(out, "    </dict>");
    }

    let _ = writeln!(out, "    <key>KeepAlive</key>");
    let _ = writeln!(out, "    <dict>");
    let _ = writeln!(out, "        <key>SuccessfulExit</key>");
    let _ = writeln!(out, "        <false/>");
    let _ = writeln!(out, "    </dict>");

    let _ = writeln!(out, "    <key>ThrottleInterval</key>");
    let _ = writeln!(out, "    <integer>5</integer>");

    let _ = writeln!(out, "    <key>RunAtLoad</key>");
    let _ = writeln!(out, "    <true/>");

    if spec.preserve_tmux_process_group {
        let _ = writeln!(out, "    <key>AbandonProcessGroup</key>");
        let _ = writeln!(out, "    <true/>");
        if spec.scope == Scope::User {
            let _ = writeln!(out, "    <key>LimitLoadToSessionType</key>");
            let _ = writeln!(out, "    <string>Aqua</string>");
            let _ = writeln!(out, "    <key>ProcessType</key>");
            let _ = writeln!(out, "    <string>Interactive</string>");
        }
    }

    let _ = writeln!(out, "    <key>StandardOutPath</key>");
    let _ = writeln!(out, "    <string>{}</string>", xml_escape(stdout_str));

    let _ = writeln!(out, "    <key>StandardErrorPath</key>");
    let _ = writeln!(out, "    <string>{}</string>", xml_escape(stderr_str));

    let _ = writeln!(out, "</dict>");
    let _ = writeln!(out, "</plist>");

    Ok(out)
}

/// Returns the modern `launchctl` domain specifier (`gui/<uid>` or `system`).
pub fn launchd_domain(scope: Scope, uid: u32) -> String {
    match scope {
        Scope::User => format!("gui/{uid}"),
        Scope::System => "system".to_string(),
    }
}

/// Returns the modern `launchctl` service target (`<domain>/<label>`).
pub fn service_target(scope: Scope, uid: u32, label: &str) -> String {
    format!("{}/{label}", launchd_domain(scope, uid))
}

/// Builds arguments for `launchctl bootout <domain>/<label>`.
pub fn bootout_args(scope: Scope, uid: u32, label: &str) -> Vec<String> {
    vec!["bootout".to_string(), service_target(scope, uid, label)]
}

/// Builds arguments for `launchctl bootstrap <domain> <plist>`.
pub fn bootstrap_args(scope: Scope, uid: u32, plist: &Path) -> Vec<String> {
    vec![
        "bootstrap".to_string(),
        launchd_domain(scope, uid),
        plist.to_string_lossy().into_owned(),
    ]
}

/// Builds arguments for `launchctl kickstart [-k] <domain>/<label>`.
pub fn kickstart_args(scope: Scope, uid: u32, label: &str, kill_running: bool) -> Vec<String> {
    let mut args = vec!["kickstart".to_string()];
    if kill_running {
        args.push("-k".to_string());
    }
    args.push(service_target(scope, uid, label));
    args
}

/// Builds arguments for `launchctl kill SIGTERM <domain>/<label>`.
pub fn kill_args(scope: Scope, uid: u32, label: &str) -> Vec<String> {
    vec![
        "kill".to_string(),
        "SIGTERM".to_string(),
        service_target(scope, uid, label),
    ]
}

/// Builds arguments for `launchctl print <domain>/<label>`.
pub fn print_args(scope: Scope, uid: u32, label: &str) -> Vec<String> {
    vec!["print".to_string(), service_target(scope, uid, label)]
}

/// Builds arguments for `tail` over macOS log files.
pub fn tail_args(files: &[PathBuf], opts: &LogsOptions) -> Vec<String> {
    let mut args = vec!["-n".to_string(), opts.lines.to_string()];
    if opts.follow {
        args.push("-f".to_string());
    }
    for file in files {
        args.push(file.to_string_lossy().into_owned());
    }
    args
}

#[cfg(target_os = "macos")]
fn current_uid() -> Result<u32, ServiceError> {
    let output = std::process::Command::new("id")
        .arg("-u")
        .output()
        .map_err(|source| ServiceError::Io {
            action: "determine current UID via `id -u`",
            path: None,
            source,
        })?;
    if !output.status.success() {
        return Err(ServiceError::CommandFailed {
            program: "id",
            args: vec!["-u".to_string()],
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.trim().parse::<u32>().map_err(|err| {
        ServiceError::InvalidInput(format!("failed to parse UID from `id -u` (`{}`): {err}", text.trim()))
    })
}

#[cfg(target_os = "macos")]
fn run_launchctl(args: &[String]) -> Result<(), ServiceError> {
    let output = std::process::Command::new("launchctl")
        .args(args)
        .output()
        .map_err(|source| ServiceError::Io {
            action: "run launchctl",
            path: None,
            source,
        })?;
    if !output.status.success() {
        return Err(ServiceError::CommandFailed {
            program: "launchctl",
            args: args.to_vec(),
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(())
}

/// Installs (or dry-runs) a `launchd` plist on macOS using the modern `launchctl` domain API.
#[cfg(target_os = "macos")]
pub fn install(spec: &ServiceSpec, opts: &InstallOptions) -> Result<InstallOutcome, ServiceError> {
    spec.validate()?;
    let home = if spec.scope == Scope::User {
        Some(crate::home_dir()?)
    } else {
        None
    };
    let target_path = plist_path(spec, home.as_deref())?;
    let resolved_log_dir = log_dir(spec, home.as_deref())?;
    let rendered = render_plist(spec, &resolved_log_dir)?;
    let label = spec.macos_label();

    if opts.dry_run {
        return Ok(InstallOutcome {
            target_path,
            rendered,
            service_name: label,
            dry_run: true,
            started: false,
            unchanged: false,
            warnings: Vec::new(),
        });
    }

    let uid = if spec.scope == Scope::User { current_uid()? } else { 0 };

    std::fs::create_dir_all(&resolved_log_dir).map_err(|source| ServiceError::Io {
        action: "create log directory",
        path: Some(resolved_log_dir.clone()),
        source,
    })?;

    let unchanged = std::fs::read_to_string(&target_path).is_ok_and(|existing| existing == rendered);
    if !unchanged {
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ServiceError::Io {
                action: "create LaunchAgents/LaunchDaemons directory",
                path: Some(parent.to_path_buf()),
                source,
            })?;
        }
        std::fs::write(&target_path, &rendered).map_err(|source| ServiceError::Io {
            action: "write launchd plist",
            path: Some(target_path.clone()),
            source,
        })?;
    }

    // Ignore bootout failure when the service is not currently loaded.
    let _ = run_launchctl(&bootout_args(spec.scope, uid, &label));
    run_launchctl(&bootstrap_args(spec.scope, uid, &target_path))?;

    let started = if opts.no_start {
        false
    } else {
        run_launchctl(&kickstart_args(spec.scope, uid, &label, true))?;
        true
    };

    Ok(InstallOutcome {
        target_path,
        rendered,
        service_name: label,
        dry_run: false,
        started,
        unchanged,
        warnings: Vec::new(),
    })
}

/// Boots out and removes the `launchd` plist on macOS.
#[cfg(target_os = "macos")]
pub fn uninstall(spec: &ServiceSpec) -> Result<PathBuf, ServiceError> {
    spec.validate_identity()?;
    let home = if spec.scope == Scope::User {
        Some(crate::home_dir()?)
    } else {
        None
    };
    let target_path = plist_path(spec, home.as_deref())?;
    let label = spec.macos_label();
    let uid = if spec.scope == Scope::User { current_uid()? } else { 0 };

    let _ = run_launchctl(&bootout_args(spec.scope, uid, &label));
    if target_path.exists() {
        std::fs::remove_file(&target_path).map_err(|source| ServiceError::Io {
            action: "remove launchd plist",
            path: Some(target_path.clone()),
            source,
        })?;
    }
    Ok(target_path)
}

/// Starts the `launchd` service (bootstrapping from the plist first if not yet loaded).
#[cfg(target_os = "macos")]
pub fn start(spec: &ServiceSpec) -> Result<(), ServiceError> {
    spec.validate_identity()?;
    let home = if spec.scope == Scope::User {
        Some(crate::home_dir()?)
    } else {
        None
    };
    let label = spec.macos_label();
    let uid = if spec.scope == Scope::User { current_uid()? } else { 0 };

    let kickstart = kickstart_args(spec.scope, uid, &label, false);
    if run_launchctl(&kickstart).is_ok() {
        return Ok(());
    }
    let path = plist_path(spec, home.as_deref())?;
    if path.exists() {
        run_launchctl(&bootstrap_args(spec.scope, uid, &path))?;
        run_launchctl(&kickstart)
    } else {
        Err(ServiceError::InvalidInput(format!(
            "service `{label}` is not installed (missing `{}`)",
            path.display()
        )))
    }
}

/// Stops the `launchd` service by sending `SIGTERM`.
#[cfg(target_os = "macos")]
pub fn stop(spec: &ServiceSpec) -> Result<(), ServiceError> {
    spec.validate_identity()?;
    let label = spec.macos_label();
    let uid = if spec.scope == Scope::User { current_uid()? } else { 0 };
    run_launchctl(&kill_args(spec.scope, uid, &label))
}

/// Restarts the `launchd` service via `launchctl kickstart -k`.
#[cfg(target_os = "macos")]
pub fn restart(spec: &ServiceSpec) -> Result<(), ServiceError> {
    spec.validate_identity()?;
    let label = spec.macos_label();
    let uid = if spec.scope == Scope::User { current_uid()? } else { 0 };
    run_launchctl(&kickstart_args(spec.scope, uid, &label, true))
}

/// Queries `launchctl print <domain>/<label>`.
#[cfg(target_os = "macos")]
pub fn status(spec: &ServiceSpec) -> Result<StatusOutput, ServiceError> {
    spec.validate_identity()?;
    let label = spec.macos_label();
    let uid = if spec.scope == Scope::User { current_uid()? } else { 0 };
    let args = print_args(spec.scope, uid, &label);
    let output = std::process::Command::new("launchctl")
        .args(&args)
        .output()
        .map_err(|source| ServiceError::Io {
            action: "run launchctl print",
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

/// Tails the `.out.log` and `.err.log` files for the `launchd` service.
#[cfg(target_os = "macos")]
pub fn logs(spec: &ServiceSpec, opts: &LogsOptions) -> Result<(), ServiceError> {
    spec.validate_identity()?;
    let home = if spec.scope == Scope::User {
        Some(crate::home_dir()?)
    } else {
        None
    };
    let resolved_log_dir = log_dir(spec, home.as_deref())?;
    let (stdout_path, stderr_path) = log_paths(spec, &resolved_log_dir);
    let existing: Vec<PathBuf> = [stdout_path.clone(), stderr_path.clone()]
        .into_iter()
        .filter(|path| path.exists())
        .collect();
    if existing.is_empty() {
        return Err(ServiceError::InvalidInput(format!(
            "no log files found at `{}` or `{}`",
            stdout_path.display(),
            stderr_path.display()
        )));
    }
    let args = tail_args(&existing, opts);
    let status = std::process::Command::new("tail")
        .args(&args)
        .status()
        .map_err(|source| ServiceError::Io {
            action: "run tail",
            path: None,
            source,
        })?;
    if !status.success() {
        return Err(ServiceError::CommandFailed {
            program: "tail",
            args,
            code: status.code(),
            stderr: String::new(),
        });
    }
    Ok(())
}
