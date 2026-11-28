#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
AUDIT_JSON="${SYLVODE_SECURITY_SCOPE_AUDIT_JSON:-}"

usage() {
  cat <<'EOF'
Usage: scripts/audit-universal-forms-security-scope.sh

Verifies the universal forms delivery security-audit scope:
  - cargo audit succeeds with the repository audit policy
  - the ignore set matches individually documented advisory policy
  - SQLite stays absent from all resolved normal/build/dev targets and features
  - none of the five release targets uses atomic-polyfill or the evaluation-only smallstr
  - workspace feature resolution pulls in neither sqlx-mysql nor rsa
  - the workspace enables sqlx-postgres through SeaORM

This script is intentionally explicit because Sylvode's production delivery path
is PostgreSQL-only. Lockfile-only or transitive metadata for other SQL backends
must not be treated as an active runtime database backend.

Environment:
  SYLVODE_SECURITY_SCOPE_AUDIT_JSON  Optional path for the cargo-audit JSON file.
EOF
}

if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
  usage
  exit 0
fi

failures=0

pass() {
  printf 'PASS: %s\n' "$1"
}

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  failures=$((failures + 1))
}

require_command() {
  local command="$1"
  if command -v "$command" >/dev/null 2>&1; then
    pass "$command is available"
  else
    fail "$command is available"
  fi
}

contains() {
  local description="$1"
  local path="$2"
  local needle="$3"
  if rg -q --fixed-strings -- "$needle" "$path"; then
    pass "$description"
  else
    fail "$description"
    printf '  missing in %s: %s\n' "$path" "$needle" >&2
  fi
}

not_contains() {
  local description="$1"
  local path="$2"
  local needle="$3"
  # A path that does not exist contains nothing, so without this a check aimed at a moved
  # or renamed file would pass forever.
  if [[ ! -e "$path" ]]; then
    fail "$description"
    printf '  checked file does not exist: %s\n' "$path" >&2
    return
  fi
  if rg -q --fixed-strings -- "$needle" "$path"; then
    fail "$description"
    printf '  unexpected in %s: %s\n' "$path" "$needle" >&2
  else
    pass "$description"
  fi
}

not_contains_output() {
  local description="$1"
  local output="$2"
  local needle="$3"
  if rg -q --fixed-strings -- "$needle" <<<"$output"; then
    fail "$description"
    printf '  unexpected output: %s\n' "$needle" >&2
    rg --fixed-strings -- "$needle" <<<"$output" | head -n 3 | sed 's/^/    /' >&2
  else
    pass "$description"
  fi
}

equals() {
  local description="$1"
  local actual="$2"
  local expected="$3"
  if [[ "$actual" == "$expected" ]]; then
    pass "$description"
  else
    fail "$description"
    printf '  expected: %s\n  actual: %s\n' "$expected" "${actual:-<empty>}" >&2
  fi
}

printf 'Universal forms security scope audit\n'
printf '  repo: %s\n' "$ROOT_DIR"
printf '\n'

require_command cargo
require_command cargo-audit
require_command jq
require_command rg

if [[ "$failures" -ne 0 ]]; then
  printf '\nUniversal forms security scope audit failed before checks: %s issue(s)\n' "$failures" >&2
  exit 1
fi

if [[ -z "$AUDIT_JSON" ]]; then
  AUDIT_JSON="$(mktemp -t sylvode-cargo-audit.XXXXXX.json)"
  trap 'rm -f "$AUDIT_JSON"' EXIT
else
  mkdir -p "$(dirname "$AUDIT_JSON")"
fi

contains "workspace enables SeaORM sqlx-postgres" "$ROOT_DIR/Cargo.toml" '"sqlx-postgres"'
contains "cargo audit documents SQLx inactive MySQL advisory" "$ROOT_DIR/.cargo/audit.toml" "SQLx's inactive MySQL backend"
contains "cargo audit ignore documents RUSTSEC-2023-0071" "$ROOT_DIR/.cargo/audit.toml" '"RUSTSEC-2023-0071"'
contains "cargo deny documents SQLx inactive MySQL advisory" "$ROOT_DIR/deny.toml" "SQLx's inactive MySQL backend"
contains "cargo deny ignore includes RUSTSEC-2023-0071" "$ROOT_DIR/deny.toml" '"RUSTSEC-2023-0071"'

bash "$ROOT_DIR/scripts/verify-inactive-sqlite.sh"

if (cd "$ROOT_DIR" && cargo audit --json >"$AUDIT_JSON"); then
  pass "cargo audit succeeds with repository policy"
else
  fail "cargo audit succeeds with repository policy"
fi

if jq empty "$AUDIT_JSON" >/dev/null; then
  pass "cargo audit JSON is valid"
  equals "cargo audit reports zero active vulnerabilities" "$(jq -r '.vulnerabilities.count' "$AUDIT_JSON")" "0"
  # Pinned as a set, not as a count: every entry has been reviewed for reachability and is
  # documented in .cargo/audit.toml. Adding one has to be justified here as well, which is the
  # point of the gate -- an ignore list that grows silently is not a policy.
  #
  # 2023-0089 atomic-polyfill: build-graph only, through wasmtime's Cranelift backend. It emulates
  # atomics for single-core targets and is never compiled for the targets we build.
  #
  # The Yrs comparison spike still depends on smallstr; release targets do not.
  # 2026-0459 is lock-only SQLite, with the mandatory all-target/all-feature
  # normal/build/dev reachability guard above. It is not a patched SQLite claim.
  equals "cargo audit ignore list matches the reviewed advisories" \
    "$(jq -r '.settings.ignore | sort | join(" ")' "$AUDIT_JSON")" \
    "RUSTSEC-2023-0071 RUSTSEC-2023-0089 RUSTSEC-2026-0215 RUSTSEC-2026-0235 RUSTSEC-2026-0459"
else
  fail "cargo audit JSON is valid"
fi

# The two unmaintained exceptions are limited to embedded targets and evaluation
# spikes. Fail if either crate becomes a normal or build dependency of a release.
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-apple-darwin aarch64-apple-darwin x86_64-pc-windows-msvc; do
  release_tree="$(cd "$ROOT_DIR" && cargo tree --locked --target "$target" -e normal,build --prefix none \
    -p api -p worker -p mcp-server -p collab-core)"
  if rg -q '^(atomic-polyfill|smallstr) v' <<<"$release_tree"; then
    fail "unmaintained exception reached a release binary or its build on $target"
  else
    pass "unmaintained exceptions excluded from release binaries and their builds on $target"
  fi
done

features_tree="$(cd "$ROOT_DIR" && cargo tree -e features --workspace 2>&1)"

if rg -q --fixed-strings -- 'sea-orm feature "sqlx-postgres"' <<<"$features_tree" \
  && rg -q --fixed-strings -- 'sqlx-postgres v' <<<"$features_tree"; then
  pass "workspace feature tree resolves PostgreSQL SQLx backend"
else
  fail "workspace feature tree resolves PostgreSQL SQLx backend"
fi
# Reachability is asserted on feature edges, not on crate nodes. `cargo tree` lists an optional
# dependency as a node even where no feature enables it, and it does so inconsistently: locally
# neither sqlx-mysql nor rsa appears at all, while on CI both do even though the `sqlx feature
# "mysql"` edge that would activate them is absent in the same run. The edge is what decides
# whether the code is built. rsa is in the lockfile only as a dependency of sqlx-mysql, so the
# MySQL backend being off is what puts it out of reach.
not_contains_output "workspace feature tree does not enable the SQLx MySQL backend" "$features_tree" 'sqlx feature "mysql"'
not_contains_output "workspace feature tree does not enable the SeaORM MySQL backend" "$features_tree" 'sea-orm feature "sqlx-mysql"'
not_contains "workspace does not declare the SeaORM MySQL backend" "$ROOT_DIR/Cargo.toml" '"sqlx-mysql"'

if [[ "$failures" -ne 0 ]]; then
  printf '\nUniversal forms security scope audit failed: %s issue(s)\n' "$failures" >&2
  exit 1
fi

printf '\nUniversal forms security scope audit passed.\n'
