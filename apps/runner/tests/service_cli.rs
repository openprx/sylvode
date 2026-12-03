//! End-to-end tests for `sylvode-runner service` (`--dry-run`, validation, help).

#![cfg(unix)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_sylvode-runner");

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sylvode-runner-service-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write_valid_config(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(
            &path,
            "[server]\nlisten = \"127.0.0.1:9090\"\n\n[security]\nwebhook_secrets = [\"test-secret-0123456789abcdef\"]\nallow_unsigned = false\n",
        )
        .unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn service_install_dry_run_renders_without_touching_home() {
    let dir = TempDir::new("dryrun");
    let home = dir.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let cfg = dir.write_valid_config("runner.toml");
    let abs_cfg = std::fs::canonicalize(&cfg).unwrap();

    let output = Command::new(BIN)
        .args([
            "service",
            "install",
            "--dry-run",
            "--config",
            cfg.to_str().unwrap(),
            "--name",
            "lead",
        ])
        .env("HOME", &home)
        .env("USER", "tester")
        .output()
        .expect("run sylvode-runner");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("# Target: "), "{stdout}");
    assert!(stdout.contains(abs_cfg.to_str().unwrap()), "{stdout}");

    #[cfg(target_os = "macos")]
    {
        assert!(stdout.contains("dev.sylvode.runner.lead"), "{stdout}");
        assert!(stdout.contains("<key>AbandonProcessGroup</key>"), "{stdout}");
        assert!(stdout.contains("<key>LimitLoadToSessionType</key>"), "{stdout}");
        assert!(!home.join("Library/LaunchAgents").exists());
    }
    #[cfg(target_os = "linux")]
    {
        assert!(stdout.contains("sylvode-runner-lead.service"), "{stdout}");
        assert!(stdout.contains("KillMode=process"), "{stdout}");
        assert!(stdout.contains("StartLimitIntervalSec=120"), "{stdout}");
        assert!(!home.join(".config/systemd/user").exists());
    }
}

#[test]
fn service_install_rejects_invalid_config_and_invalid_instance() {
    let dir = TempDir::new("invalid");
    let bad_cfg = dir.0.join("bad.toml");
    std::fs::write(&bad_cfg, "not valid toml ====\n").unwrap();

    let out = Command::new(BIN)
        .args(["service", "install", "--dry-run", "--config", bad_cfg.to_str().unwrap()])
        .output()
        .expect("run");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("invalid runner configuration"), "{stderr}");

    let good_cfg = dir.write_valid_config("good.toml");
    let out = Command::new(BIN)
        .args([
            "service",
            "install",
            "--dry-run",
            "--config",
            good_cfg.to_str().unwrap(),
            "--name",
            "BAD_NAME",
        ])
        .output()
        .expect("run");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("invalid instance name"), "{stderr}");
}

#[test]
fn service_help_succeeds() {
    let out = Command::new(BIN).args(["service", "--help"]).output().expect("run");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("sylvode-runner service <ACTION>"), "{stdout}");
}
