#!/usr/bin/env bash
# One-click installer for sylvode-runner (and optional mcp-server) with built-in
# OS-native service registration (Linux systemd / macOS launchd).
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/openprx/sylvode/main/scripts/install-runner.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/openprx/sylvode/main/scripts/install-runner.sh | bash -s -- \
#     --with-mcp --config /srv/sylvode-runner/config.toml
#
# Environment variable equivalents:
#   SYLVODE_REPO            GitHub repository (default: openprx/sylvode)
#   SYLVODE_RUNNER_VERSION  Release tag or "latest" (default: latest)
#   SYLVODE_BIN_DIR         Destination directory for binaries
#   SYLVODE_BASE_URL        Override download base URL (for mirrors / offline bundles)

set -euo pipefail
umask 022

REPO="${SYLVODE_REPO:-openprx/sylvode}"
VERSION="${SYLVODE_RUNNER_VERSION:-latest}"
BIN_DIR="${SYLVODE_BIN_DIR:-}"
BASE_URL="${SYLVODE_BASE_URL:-}"
WITH_MCP=0
CONFIG_PATH=""
INIT_CONFIG_PATH=""
NO_SERVICE=0
SERVICE_NAME=""
SERVICE_SCOPE="user"
SERVICE_USER=""
WORKING_DIR=""
NO_START=0
SKIP_DOCTOR=0
DRY_RUN=0

TMP_DIR=""

cleanup() {
  if [[ -n "$TMP_DIR" && -d "$TMP_DIR" ]]; then
    rm -rf "$TMP_DIR"
  fi
}
trap cleanup EXIT

usage() {
  cat <<'EOF'
Install sylvode-runner (and optionally mcp-server) from GitHub Releases and
optionally register it as an OS-native auto-restarting service (systemd / launchd).

Usage:
  install-runner.sh [OPTIONS]

Options:
  --version TAG          Release tag (e.g. v0.6.0) or "latest" [default: latest]
  --repo OWNER/REPO      GitHub repository [default: openprx/sylvode]
  --base-url URL         Download archives directly from URL instead of GitHub Releases
  --bin-dir DIR          Install directory [default: $HOME/.local/bin, or /usr/local/bin for system/root]
  --with-mcp             Also install mcp-server from the matching Sylvode server archive
  --config PATH          Existing runner TOML config; registers & starts OS service
  --init-config PATH     Create a minimal starter config at PATH (0600) if missing and exit
  --no-service           Install binary only; do not register the OS service
  --service-name INST    Optional service instance name (^[a-z0-9][a-z0-9-]{0,31}$)
  --scope user|system    OS service scope [default: user]
  --service-user USER    OS user for --scope system
  --working-dir DIR      Working directory override for the installed service
  --no-start             Install and enable the service without starting it
  --skip-doctor          Skip `sylvode-runner doctor --as-service` after service install
  --dry-run              Print resolved platform, URLs, and actions without making changes
  -h, --help             Show this help and exit

Examples:
  # Install sylvode-runner + mcp-server into ~/.local/bin
  install-runner.sh --with-mcp

  # Install and register as a user service (auto-start + auto-restart)
  install-runner.sh --with-mcp --config ~/.config/sylvode-runner/config.toml

  # System-wide service (run with sudo)
  sudo install-runner.sh --with-mcp --scope system --service-user sylvode \
    --config /srv/sylvode-runner/config.toml
EOF
}

log() {
  printf '[install-runner] %s\n' "$*"
}

warn() {
  printf '[install-runner] warning: %s\n' "$*" >&2
}

die() {
  printf '[install-runner] error: %s\n' "$*" >&2
  exit 1
}

require_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    die "required command not found: $1"
  fi
}

normalize_version() {
  local raw="$1"
  if [[ "$raw" == "latest" ]]; then
    printf 'latest'
    return 0
  fi
  if [[ "$raw" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z._-]+)?$ ]]; then
    raw="v${raw}"
  fi
  if [[ ! "$raw" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z._-]+)?$ ]]; then
    die "invalid --version '${raw}'; expected 'latest' or 'vX.Y.Z'"
  fi
  printf '%s' "$raw"
}

validate_scope() {
  case "$1" in
    user|system) ;;
    *) die "invalid --scope '$1'; expected 'user' or 'system'" ;;
  esac
}

validate_instance_name() {
  if [[ ! "$1" =~ ^[a-z0-9][a-z0-9-]{0,31}$ ]]; then
    die "invalid --service-name '$1'; must match ^[a-z0-9][a-z0-9-]{0,31}$"
  fi
}

detect_platform() {
  local os arch os_slug arch_slug
  os="$(uname -s)"
  arch="$(uname -m)"

  case "$os" in
    Linux) os_slug="linux" ;;
    Darwin) os_slug="macos" ;;
    *) die "unsupported operating system '${os}'; sylvode-runner supports Linux and macOS only" ;;
  esac

  case "$arch" in
    x86_64|amd64) arch_slug="amd64" ;;
    aarch64|arm64) arch_slug="arm64" ;;
    *) die "unsupported CPU architecture '${arch}'; supported architectures are amd64 and arm64" ;;
  esac

  printf '%s-%s' "$os_slug" "$arch_slug"
}

resolve_latest_version() {
  local effective_url tag api_body
  # Prefer the GitHub /releases/latest redirect to avoid unauthenticated API rate limits.
  if effective_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest" 2>/dev/null)"; then
    tag="${effective_url##*/}"
    if [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z._-]+)?$ ]]; then
      printf '%s' "$tag"
      return 0
    fi
  fi

  api_body="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest")" || \
    die "failed to resolve latest release for ${REPO}; pass --version vX.Y.Z explicitly"
  tag="$(printf '%s' "$api_body" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  if [[ -z "$tag" ]]; then
    die "could not parse tag_name from GitHub release metadata; pass --version vX.Y.Z explicitly"
  fi
  normalize_version "$tag"
}

sha256_file() {
  local path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$path" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$path" | awk '{print $1}'
  else
    die "neither sha256sum nor shasum is available to verify archive checksums"
  fi
}

verify_checksum() {
  local archive="$1" sha_file="$2" expected actual
  expected="$(awk 'NF >= 1 {print $1; exit}' "$sha_file" | tr '[:upper:]' '[:lower:]')"
  if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
    die "invalid SHA-256 checksum file: ${sha_file}"
  fi
  actual="$(sha256_file "$archive" | tr '[:upper:]' '[:lower:]')"
  if [[ "$actual" != "$expected" ]]; then
    die "SHA-256 mismatch for $(basename "$archive"): expected ${expected}, got ${actual}"
  fi
}

download_verified_archive() {
  local asset_name="$1" out_dir="$2"
  local archive_path="${out_dir}/${asset_name}"
  local sha_path="${archive_path}.sha256"

  log "Downloading ${asset_name}..."
  curl -fsSL "${DOWNLOAD_BASE}/${asset_name}" -o "$archive_path" || \
    die "failed to download ${DOWNLOAD_BASE}/${asset_name}"
  curl -fsSL "${DOWNLOAD_BASE}/${asset_name}.sha256" -o "$sha_path" || \
    die "failed to download ${DOWNLOAD_BASE}/${asset_name}.sha256"

  verify_checksum "$archive_path" "$sha_path"
  log "Verified SHA-256 for ${asset_name}"
}

install_binary_atomic() {
  local src="$1" dest_dir="$2" name="$3"
  local tmp_dest="${dest_dir}/.${name}.tmp.$$"
  local final_dest="${dest_dir}/${name}"

  if [[ ! -d "$dest_dir" ]]; then
    mkdir -p "$dest_dir" || die "failed to create install directory: ${dest_dir}"
  fi
  if [[ ! -w "$dest_dir" ]]; then
    die "install directory '${dest_dir}' is not writable; re-run with sudo or pass --bin-dir \"\$HOME/.local/bin\""
  fi

  cp "$src" "$tmp_dest"
  chmod 0755 "$tmp_dest"
  mv -f "$tmp_dest" "$final_dest"
  log "Installed ${name} -> ${final_dest}"
}

write_starter_config() {
  local target="$1"
  local parent
  if [[ -e "$target" ]]; then
    log "Config already exists at ${target}; leaving it untouched."
    return 0
  fi
  parent="$(dirname "$target")"
  mkdir -p "$parent"
  (
    umask 077
    cat >"$target" <<'EOF'
# Sylvode runner starter configuration.
# Replace placeholder values before running `sylvode-runner service install`.

[server]
listen = "127.0.0.1:9090"

[security]
# Replace with a 32+ character random hex secret matching your Sylvode bot/webhook config.
webhook_secrets = ["REPLACE_WITH_WEBHOOK_SECRET"]
allow_unsigned = false
max_delivery_age_secs = 300

[runtime]
cli_max_concurrency = 1
http_timeout_secs = 15

[ai_task_callback]
enabled = true
api_url = "https://sylvode.example.com"

# Paste the [[ai_task_callback.bots]] and [[agents]] blocks generated by your
# Sylvode project's Bot Connection page below.
EOF
  )
  chmod 0600 "$target"
  log "Created starter config at ${target} (mode 0600)."
}

parse_args() {
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --version)
        [[ $# -ge 2 ]] || die "--version requires a value"
        VERSION="$2"
        shift 2
        ;;
      --repo)
        [[ $# -ge 2 ]] || die "--repo requires a value"
        REPO="$2"
        shift 2
        ;;
      --base-url)
        [[ $# -ge 2 ]] || die "--base-url requires a value"
        BASE_URL="$2"
        shift 2
        ;;
      --bin-dir)
        [[ $# -ge 2 ]] || die "--bin-dir requires a value"
        BIN_DIR="$2"
        shift 2
        ;;
      --with-mcp)
        WITH_MCP=1
        shift
        ;;
      --config)
        [[ $# -ge 2 ]] || die "--config requires a value"
        CONFIG_PATH="$2"
        shift 2
        ;;
      --init-config)
        [[ $# -ge 2 ]] || die "--init-config requires a value"
        INIT_CONFIG_PATH="$2"
        shift 2
        ;;
      --no-service)
        NO_SERVICE=1
        shift
        ;;
      --service-name)
        [[ $# -ge 2 ]] || die "--service-name requires a value"
        SERVICE_NAME="$2"
        shift 2
        ;;
      --scope)
        [[ $# -ge 2 ]] || die "--scope requires a value"
        SERVICE_SCOPE="$2"
        shift 2
        ;;
      --service-user)
        [[ $# -ge 2 ]] || die "--service-user requires a value"
        SERVICE_USER="$2"
        shift 2
        ;;
      --working-dir)
        [[ $# -ge 2 ]] || die "--working-dir requires a value"
        WORKING_DIR="$2"
        shift 2
        ;;
      --no-start)
        NO_START=1
        shift
        ;;
      --skip-doctor)
        SKIP_DOCTOR=1
        shift
        ;;
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        die "unknown option: $1 (run with --help for usage)"
        ;;
    esac
  done
}

main() {
  parse_args "$@"

  VERSION="$(normalize_version "$VERSION")"
  validate_scope "$SERVICE_SCOPE"
  if [[ -n "$SERVICE_NAME" ]]; then
    validate_instance_name "$SERVICE_NAME"
  fi
  if [[ -n "$SERVICE_USER" && "$SERVICE_SCOPE" != "system" ]]; then
    die "--service-user is only valid with --scope system"
  fi
  if [[ -n "$CONFIG_PATH" && -n "$INIT_CONFIG_PATH" ]]; then
    die "--config and --init-config cannot be used together"
  fi

  local platform
  platform="$(detect_platform)"

  if [[ -z "$BIN_DIR" ]]; then
    if [[ "$SERVICE_SCOPE" == "system" || "$(id -u)" -eq 0 ]]; then
      BIN_DIR="/usr/local/bin"
    else
      if [[ -z "${HOME:-}" ]]; then
        die "HOME is not set; pass --bin-dir explicitly"
      fi
      BIN_DIR="${HOME}/.local/bin"
    fi
  fi

  local runner_asset="sylvode-runner-${platform}.tar.gz"
  local server_asset="sylvode-${platform}.tar.gz"

  if [[ -n "$BASE_URL" ]]; then
    DOWNLOAD_BASE="${BASE_URL%/}"
  else
    if [[ "$VERSION" == "latest" ]]; then
      if [[ "$DRY_RUN" -eq 1 ]]; then
        DOWNLOAD_BASE="https://github.com/${REPO}/releases/latest/download"
      else
        require_cmd curl
        VERSION="$(resolve_latest_version)"
        DOWNLOAD_BASE="https://github.com/${REPO}/releases/download/${VERSION}"
      fi
    else
      DOWNLOAD_BASE="https://github.com/${REPO}/releases/download/${VERSION}"
    fi
  fi

  local service_cmd=()
  if [[ -n "$CONFIG_PATH" && "$NO_SERVICE" -eq 0 ]]; then
    service_cmd=("${BIN_DIR}/sylvode-runner" service install --config "$CONFIG_PATH" --scope "$SERVICE_SCOPE")
    if [[ -n "$SERVICE_NAME" ]]; then
      service_cmd+=(--name "$SERVICE_NAME")
    fi
    if [[ -n "$SERVICE_USER" ]]; then
      service_cmd+=(--user "$SERVICE_USER")
    fi
    if [[ -n "$WORKING_DIR" ]]; then
      service_cmd+=(--working-dir "$WORKING_DIR")
    fi
    if [[ "$NO_START" -eq 1 ]]; then
      service_cmd+=(--no-start)
    fi
  fi

  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf 'Platform:     %s\n' "$platform"
    printf 'Version:      %s\n' "$VERSION"
    printf 'Bin dir:      %s\n' "$BIN_DIR"
    printf 'Runner URL:   %s/%s\n' "$DOWNLOAD_BASE" "$runner_asset"
    if [[ "$WITH_MCP" -eq 1 ]]; then
      printf 'MCP URL:      %s/%s\n' "$DOWNLOAD_BASE" "$server_asset"
    fi
    if [[ -n "$INIT_CONFIG_PATH" ]]; then
      printf 'Init config:  %s\n' "$INIT_CONFIG_PATH"
    fi
    if [[ ${#service_cmd[@]} -gt 0 ]]; then
      printf 'Service cmd:  %s\n' "${service_cmd[*]}"
    fi
    exit 0
  fi

  require_cmd curl
  require_cmd tar

  TMP_DIR="$(mktemp -d)"

  download_verified_archive "$runner_asset" "$TMP_DIR"
  mkdir -p "${TMP_DIR}/runner"
  tar -xzf "${TMP_DIR}/${runner_asset}" -C "${TMP_DIR}/runner"
  if [[ ! -f "${TMP_DIR}/runner/sylvode-runner" ]]; then
    die "archive ${runner_asset} did not contain sylvode-runner"
  fi
  install_binary_atomic "${TMP_DIR}/runner/sylvode-runner" "$BIN_DIR" "sylvode-runner"

  if [[ "$WITH_MCP" -eq 1 ]]; then
    download_verified_archive "$server_asset" "$TMP_DIR"
    mkdir -p "${TMP_DIR}/server"
    tar -xzf "${TMP_DIR}/${server_asset}" -C "${TMP_DIR}/server" mcp-server
    if [[ ! -f "${TMP_DIR}/server/mcp-server" ]]; then
      die "archive ${server_asset} did not contain mcp-server"
    fi
    install_binary_atomic "${TMP_DIR}/server/mcp-server" "$BIN_DIR" "mcp-server"
  fi

  # Ensure the newly installed bin dir is visible to `service install` PATH capture and `doctor`.
  case ":${PATH}:" in
    *":${BIN_DIR}:"*) ;;
    *)
      export PATH="${BIN_DIR}:${PATH}"
      warn "${BIN_DIR} is not in your shell PATH; add 'export PATH=\"${BIN_DIR}:\$PATH\"' to your shell profile."
      ;;
  esac

  local installed_version
  installed_version="$("${BIN_DIR}/sylvode-runner" --version 2>&1 || true)"
  log "Installed version: ${installed_version}"

  if [[ -n "$INIT_CONFIG_PATH" ]]; then
    write_starter_config "$INIT_CONFIG_PATH"
    printf '\nNext steps:\n'
    printf '  1. Edit %s with your webhook secret and bot blocks.\n' "$INIT_CONFIG_PATH"
    printf '  2. Validate: %s config check --config %s\n' "${BIN_DIR}/sylvode-runner" "$INIT_CONFIG_PATH"
    printf '  3. Enable auto-start & auto-restart service:\n'
    printf '     %s service install --config %s\n' "${BIN_DIR}/sylvode-runner" "$INIT_CONFIG_PATH"
    exit 0
  fi

  if [[ ${#service_cmd[@]} -gt 0 ]]; then
    if [[ ! -f "$CONFIG_PATH" ]]; then
      die "config file not found: ${CONFIG_PATH}"
    fi
    log "Validating runner configuration..."
    "${BIN_DIR}/sylvode-runner" config check --config "$CONFIG_PATH"
    log "Installing OS-native service (auto-start + auto-restart)..."
    "${service_cmd[@]}"

    if [[ "$SKIP_DOCTOR" -eq 0 ]]; then
      log "Running prerequisite check (--as-service)..."
      if ! "${BIN_DIR}/sylvode-runner" doctor --as-service --config "$CONFIG_PATH"; then
        warn "sylvode-runner doctor reported missing prerequisites; review the rows above."
      fi
    fi

    printf '\nUseful commands:\n'
    printf '  %s service status\n' "${BIN_DIR}/sylvode-runner"
    printf '  %s service logs -f\n' "${BIN_DIR}/sylvode-runner"
    printf '  %s service restart\n' "${BIN_DIR}/sylvode-runner"
  else
    printf '\nTo register sylvode-runner as an auto-restarting OS service once your config is ready:\n'
    printf '  %s service install --config /path/to/config.toml\n' "${BIN_DIR}/sylvode-runner"
  fi
}

main "$@"
