//! End-to-end tests for `mcp-server service` (`--dry-run`, transport validation, config check).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_mcp-server");

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sylvode-mcp-service-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write_valid_config(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(
            &path,
            "[mcp]\napi_url = \"http://127.0.0.1:8080\"\nbind_addr = \"127.0.0.1:8090\"\ntransport = \"http\"\n",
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
fn service_install_dry_run_renders_http_and_sse() {
    let dir = TempDir::new("dryrun");
    let home = dir.0.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let cfg = dir.write_valid_config("sylvode-mcp.toml");
    let abs_cfg = std::fs::canonicalize(&cfg).unwrap();

    let output = Command::new(BIN)
        .args([
            "service",
            "install",
            "--dry-run",
            "--config",
            cfg.to_str().unwrap(),
            "--name",
            "edge",
        ])
        .env("HOME", &home)
        .env("USER", "tester")
        .output()
        .expect("run mcp-server");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("# Target: "), "{stdout}");
    assert!(stdout.contains("serve"), "{stdout}");
    assert!(stdout.contains("--transport"), "{stdout}");
    assert!(stdout.contains("http"), "{stdout}");
    assert!(stdout.contains(abs_cfg.to_str().unwrap()), "{stdout}");

    #[cfg(target_os = "macos")]
    {
        assert!(stdout.contains("dev.sylvode.mcp.edge"), "{stdout}");
        assert!(!stdout.contains("AbandonProcessGroup"), "{stdout}");
        assert!(!home.join("Library/LaunchAgents").exists());
    }
    #[cfg(target_os = "linux")]
    {
        assert!(stdout.contains("sylvode-mcp-edge.service"), "{stdout}");
        assert!(!stdout.contains("KillMode=process"), "{stdout}");
        assert!(stdout.contains("TimeoutStopSec=15"), "{stdout}");
        assert!(!home.join(".config/systemd/user").exists());
    }
}

#[test]
fn service_install_rejects_stdio_and_missing_config() {
    let dir = TempDir::new("reject");
    let cfg = dir.write_valid_config("sylvode-mcp.toml");

    let out = Command::new(BIN)
        .args([
            "service",
            "install",
            "--dry-run",
            "--transport",
            "stdio",
            "--config",
            cfg.to_str().unwrap(),
        ])
        .output()
        .expect("run mcp-server");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("stdio"), "{stderr}");

    let out = Command::new(BIN)
        .args(["service", "install", "--dry-run"])
        .output()
        .expect("run mcp-server");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--config"), "{stderr}");
}
