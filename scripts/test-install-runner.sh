#!/usr/bin/env bash
# Offline unit and integration tests for scripts/install-runner.sh.
# Uses a local file:// fixture mirror and mock binaries so CI never needs network access.

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
INSTALLER="${ROOT_DIR}/scripts/install-runner.sh"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

pass() {
  printf 'PASS: %s\n' "$1"
}

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

assert_contains() {
  local haystack="$1" needle="$2" label="$3"
  if [[ "$haystack" != *"$needle"* ]]; then
    fail "${label}: expected output to contain '${needle}', got:\n${haystack}"
  fi
}

assert_fails() {
  local label="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    fail "${label}: expected non-zero exit code"
  fi
  pass "$label"
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

detect_platform() {
  local os arch os_slug arch_slug
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Linux) os_slug="linux" ;;
    Darwin) os_slug="macos" ;;
    *) fail "unsupported test OS: $os" ;;
  esac
  case "$arch" in
    x86_64|amd64) arch_slug="amd64" ;;
    aarch64|arm64) arch_slug="arm64" ;;
    *) fail "unsupported test arch: $arch" ;;
  esac
  printf '%s-%s' "$os_slug" "$arch_slug"
}

PLATFORM="$(detect_platform)"

# 1. Syntax & help check
bash -n "$INSTALLER"
help_out="$(bash "$INSTALLER" --help)"
assert_contains "$help_out" "Install sylvode-runner" "--help usage text"
pass "syntax and --help"

# 2. Dry-run and version normalization
dry_out="$(bash "$INSTALLER" --dry-run --version 0.6.0 --with-mcp --bin-dir "${WORK}/bin" --config "${WORK}/runner.toml" --service-name lead --no-start)"
assert_contains "$dry_out" "Platform:     ${PLATFORM}" "dry-run platform"
assert_contains "$dry_out" "Version:      v0.6.0" "dry-run normalized version"
assert_contains "$dry_out" "https://github.com/openprx/sylvode/releases/download/v0.6.0/sylvode-runner-${PLATFORM}.tar.gz" "dry-run runner URL"
assert_contains "$dry_out" "https://github.com/openprx/sylvode/releases/download/v0.6.0/sylvode-${PLATFORM}.tar.gz" "dry-run mcp URL"
assert_contains "$dry_out" "Service cmd:  ${WORK}/bin/sylvode-runner service install --config ${WORK}/runner.toml --scope user --name lead --no-start" "dry-run service command"
pass "dry-run and version normalization"

# 3. Validation failures
assert_fails "reject invalid version" bash "$INSTALLER" --dry-run --version "not-a-version"
assert_fails "reject invalid scope" bash "$INSTALLER" --dry-run --scope "invalid"
assert_fails "reject invalid service-name" bash "$INSTALLER" --dry-run --service-name "Bad_Name!"
assert_fails "reject service-user with user scope" bash "$INSTALLER" --dry-run --service-user "sylvode"
assert_fails "reject config + init-config together" bash "$INSTALLER" --dry-run --config "${WORK}/a.toml" --init-config "${WORK}/b.toml"

# 4. Build local release fixture archives + SHA-256 files
MIRROR="${WORK}/mirror"
SRC="${WORK}/src"
LOG_FILE="${WORK}/invocations.log"
mkdir -p "$MIRROR" "$SRC"

cat >"${SRC}/sylvode-runner" <<EOF
#!/usr/bin/env bash
printf '%s\n' "\$*" >> "${LOG_FILE}"
case "\${1:-}" in
  --version) printf 'sylvode-runner 0.6.0-test\n' ;;
  config) printf 'configuration ok\n' ;;
  service) printf 'Installed mock service\n' ;;
  doctor) printf 'summary: 7 ok, 0 warn, 0 fail\n' ;;
  *) exit 0 ;;
esac
EOF
chmod 0755 "${SRC}/sylvode-runner"

cat >"${SRC}/mcp-server" <<'EOF'
#!/usr/bin/env bash
printf 'mcp-server 0.6.0-test\n'
EOF
chmod 0755 "${SRC}/mcp-server"

RUNNER_ARCHIVE="sylvode-runner-${PLATFORM}.tar.gz"
SERVER_ARCHIVE="sylvode-${PLATFORM}.tar.gz"
tar -czf "${MIRROR}/${RUNNER_ARCHIVE}" -C "$SRC" sylvode-runner
tar -czf "${MIRROR}/${SERVER_ARCHIVE}" -C "$SRC" mcp-server
printf '%s  %s\n' "$(sha256_of "${MIRROR}/${RUNNER_ARCHIVE}")" "$RUNNER_ARCHIVE" >"${MIRROR}/${RUNNER_ARCHIVE}.sha256"
printf '%s  %s\n' "$(sha256_of "${MIRROR}/${SERVER_ARCHIVE}")" "$SERVER_ARCHIVE" >"${MIRROR}/${SERVER_ARCHIVE}.sha256"

# 5. End-to-end install with --with-mcp and --config -> service install + doctor
BIN_DIR="${WORK}/install-bin"
CFG="${WORK}/runner.toml"
printf '[server]\nlisten = "127.0.0.1:9090"\n' >"$CFG"

bash "$INSTALLER" \
  --base-url "file://${MIRROR}" \
  --version v0.6.0 \
  --bin-dir "$BIN_DIR" \
  --with-mcp \
  --config "$CFG" \
  --service-name prod \
  --working-dir "$WORK" \
  --no-start >/dev/null

[[ -x "${BIN_DIR}/sylvode-runner" ]] || fail "sylvode-runner was not installed executable"
[[ -x "${BIN_DIR}/mcp-server" ]] || fail "mcp-server was not installed executable"
invocations="$(cat "$LOG_FILE")"
assert_contains "$invocations" "--version" "version check invoked"
assert_contains "$invocations" "config check --config ${CFG}" "config check invoked"
assert_contains "$invocations" "service install --config ${CFG} --scope user --name prod --working-dir ${WORK} --no-start" "service install invoked"
assert_contains "$invocations" "doctor --as-service --config ${CFG}" "doctor --as-service invoked"
pass "verified install + mcp-server + service install + doctor"

# 6. --no-service skips service install
: >"$LOG_FILE"
bash "$INSTALLER" \
  --base-url "file://${MIRROR}" \
  --version v0.6.0 \
  --bin-dir "$BIN_DIR" \
  --config "$CFG" \
  --no-service >/dev/null
if grep -q "service install" "$LOG_FILE"; then
  fail "--no-service should not invoke service install"
fi
pass "--no-service skips service registration"

# 7. --init-config writes 0600 starter config when absent and preserves existing file
INIT_CFG="${WORK}/init/config.toml"
bash "$INSTALLER" \
  --base-url "file://${MIRROR}" \
  --version v0.6.0 \
  --bin-dir "$BIN_DIR" \
  --init-config "$INIT_CFG" >/dev/null
[[ -f "$INIT_CFG" ]] || fail "--init-config did not create starter config"
grep -q 'REPLACE_WITH_WEBHOOK_SECRET' "$INIT_CFG" || fail "starter config missing placeholder secret"
printf '# custom-user-edit\n' >"$INIT_CFG"
bash "$INSTALLER" \
  --base-url "file://${MIRROR}" \
  --version v0.6.0 \
  --bin-dir "$BIN_DIR" \
  --init-config "$INIT_CFG" >/dev/null
grep -q '# custom-user-edit' "$INIT_CFG" || fail "--init-config overwrote existing config"
pass "--init-config creates starter config and preserves existing file"

# 8. Tampered archive must fail SHA-256 verification and leave destination untouched
TAMPERED_MIRROR="${WORK}/tampered"
mkdir -p "$TAMPERED_MIRROR"
cp "${MIRROR}/${RUNNER_ARCHIVE}" "${TAMPERED_MIRROR}/${RUNNER_ARCHIVE}"
printf '0000000000000000000000000000000000000000000000000000000000000000  %s\n' "$RUNNER_ARCHIVE" \
  >"${TAMPERED_MIRROR}/${RUNNER_ARCHIVE}.sha256"
TAMPERED_BIN="${WORK}/tampered-bin"
assert_fails "reject checksum mismatch" bash "$INSTALLER" \
  --base-url "file://${TAMPERED_MIRROR}" \
  --version v0.6.0 \
  --bin-dir "$TAMPERED_BIN"
[[ ! -e "${TAMPERED_BIN}/sylvode-runner" ]] || fail "checksum failure should not leave installed binary"

printf 'All install-runner.sh tests passed.\n'
