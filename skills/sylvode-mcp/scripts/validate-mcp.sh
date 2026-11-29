#!/bin/bash
# Quick smoke test for Sylvode MCP server connectivity
# Usage: ./validate-mcp.sh [http://localhost:8090] [project-uuid]
# Calls the server as a workspace bot. The token is read from mcp.bot_token in the TOML
# configuration file, by default config/sylvode.compose.mcp.toml in the repository root; override
# the file with SYLVODE_CONFIG_FILE, or the token itself with SYLVODE_MCP_BOT_TOKEN.

MCP_URL="${1:-http://localhost:8090}"
PROJECT_ID="${2:-}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib/bot_token.sh" || exit 2
CONFIG_FILE="${SYLVODE_CONFIG_FILE:-$SCRIPT_DIR/../../../config/sylvode.compose.mcp.toml}"

# Reads one dotted key out of the TOML configuration file, using the tomllib parser in python3
# (3.11+) rather than a grep that would mis-handle quoting and section scoping. Prints nothing
# when the file or the key is absent, so the caller decides whether that is fatal. The value goes
# to stdout only, never to the log.
read_config_value() {
  local key="$1"
  local file="$2"
  [ -f "$file" ] || return 0
  SYLVODE_CONFIG_KEY="$key" SYLVODE_CONFIG_PATH="$file" python3 -c '
import os
import sys
import tomllib

try:
    with open(os.environ["SYLVODE_CONFIG_PATH"], "rb") as handle:
        data = tomllib.load(handle)
except (OSError, tomllib.TOMLDecodeError):
    raise SystemExit(0)

node = data
for part in os.environ["SYLVODE_CONFIG_KEY"].split("."):
    if not isinstance(node, dict) or part not in node:
        raise SystemExit(0)
    node = node[part]
if isinstance(node, str):
    sys.stdout.write(node.strip())
'
}

# /mcp/rpc, /sse and /messages are served as the caller that made the request: there is no shared
# inbound secret, every request presents its own workspace bot token in `Authorization: Bearer
# svb_...`, and the MCP server forwards that token to the API, which authenticates it. /health is
# exempt and stays unauthenticated.
#
# mcp.bot_token is the natural source here: it is already a workspace bot token of this
# deployment — the identity the stdio transport runs as — so this smoke test can call the HTTP
# transport as somebody without credentials of its own, an API round trip, or a second account.
# SYLVODE_MCP_BOT_TOKEN overrides it for whoever wants to validate as a different bot.
if [[ -n ${SYLVODE_MCP_BOT_TOKEN+x} ]]; then
  sv_require_bot_token SYLVODE_MCP_BOT_TOKEN || exit 2
  MCP_BOT_TOKEN="$SYLVODE_MCP_BOT_TOKEN"
else
  MCP_BOT_TOKEN="$(read_config_value mcp.bot_token "$CONFIG_FILE")"
fi
if [ -z "$MCP_BOT_TOKEN" ]; then
  echo "❌ No MCP caller bot token available"
  echo "   The MCP server rejects /mcp/rpc without 'Authorization: Bearer <svb_ bot token>'."
  echo "   Set mcp.bot_token in $CONFIG_FILE, or export SYLVODE_MCP_BOT_TOKEN."
  echo "   Create one under Workspace → Members → Bot Tokens, or run"
  echo "   scripts/bootstrap-restaurant-demo.sh, which mints one and writes it into that file."
  exit 1
fi
sv_require_bot_token MCP_BOT_TOKEN || exit 2
case "$MCP_BOT_TOKEN" in
  # What scripts/start.sh generates so the container passes validation and starts. It names no
  # account, so every authenticated call below would come back 401 without an explanation.
  "$(sv_bootstrap_bot_token)")
    echo "❌ mcp.bot_token in $CONFIG_FILE is still the bootstrap placeholder scripts/start.sh wrote"
    echo "   It belongs to no workspace, so the API rejects it. Run"
    echo "   scripts/bootstrap-restaurant-demo.sh to replace it with a real bot token, or export"
    echo "   SYLVODE_MCP_BOT_TOKEN."
    exit 1
    ;;
esac

EXPECTED_TOOL_COUNT="$(python3 "$SCRIPT_DIR/expected-tool-count.py")"

echo "Testing MCP at $MCP_URL ..."

# tools/list
TOOLS_RESPONSE=$(curl -s -X POST "$MCP_URL/mcp/rpc?tools=full" \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer $MCP_BOT_TOKEN" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}')

TOOLS=$(printf '%s' "$TOOLS_RESPONSE" | \
  python3 -c "import sys,json; print(len(json.load(sys.stdin)['result']['tools']))" 2>/dev/null)

if [ "${TOOLS:-0}" -eq "$EXPECTED_TOOL_COUNT" ] 2>/dev/null; then
  echo "✅ tools/list: $TOOLS tools available"
else
  echo "❌ tools/list expected exactly $EXPECTED_TOOL_COUNT tools, got ${TOOLS:-0}"
  exit 1
fi

EXPECTED_NAMES="$(python3 "$SCRIPT_DIR/expected-tool-count.py" --names | tr '\n' ' ')"
MISSING=$(printf '%s' "$TOOLS_RESPONSE" | EXPECTED_NAMES="$EXPECTED_NAMES" python3 -c 'import json, os, sys
required = set(os.environ["EXPECTED_NAMES"].split())
payload = json.load(sys.stdin)
names = {tool["name"] for tool in payload["result"]["tools"]}
print(",".join(sorted(required - names)))' 2>/dev/null)

if [ -z "$MISSING" ]; then
  echo "✅ project type/resource, universal forms, plugin, connector, and invocation tools: present"
else
  echo "❌ missing project type/resource, universal forms, plugin, connector, or invocation tools: $MISSING"
  exit 1
fi

if [ -n "$PROJECT_ID" ]; then
  PROJECT_TOOLS_RESPONSE=$(curl -s -X POST "$MCP_URL/mcp/rpc?tools=full" \
    -H "Content-Type: application/json" \
    -H "Authorization: Bearer $MCP_BOT_TOKEN" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{\"project_id\":\"$PROJECT_ID\"}}")

  PROJECT_TOOLS=$(printf '%s' "$PROJECT_TOOLS_RESPONSE" | \
    python3 -c "import sys,json; print(len(json.load(sys.stdin)['result']['tools']))" 2>/dev/null)

  # Every project, whatever its type, is offered the context tools.
  CONTEXT_NAMES="$(python3 "$SCRIPT_DIR/expected-tool-count.py" --names --category context | tr '\n' ' ')"
  PROJECT_MISSING=$(printf '%s' "$PROJECT_TOOLS_RESPONSE" | EXPECTED_NAMES="$CONTEXT_NAMES" python3 -c 'import json, os, sys
required = set(os.environ["EXPECTED_NAMES"].split())
payload = json.load(sys.stdin)
names = {tool["name"] for tool in payload["result"]["tools"]}
print(",".join(sorted(required - names)))' 2>/dev/null)

  if [ "$PROJECT_TOOLS" -gt 0 ] 2>/dev/null && [ -z "$PROJECT_MISSING" ]; then
    echo "✅ project-aware tools/list: $PROJECT_TOOLS tools enabled for $PROJECT_ID"
  else
    echo "❌ project-aware tools/list failed for $PROJECT_ID"
    echo "$PROJECT_TOOLS_RESPONSE"
    exit 1
  fi
fi

# projects.list
RESULT=$(curl -s -X POST "$MCP_URL/mcp/rpc?tools=full" \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer $MCP_BOT_TOKEN" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"projects.list","arguments":{}}}')

# The JSON-RPC envelope is what says whether the call worked; the API payload it wraps is rendered
# as text and its shape is not this script's business. A failed tool call comes back as a normal
# result with isError set, which is also how a rejected caller bot token arrives here, so that flag
# is the check. Grepping the body for a pretty-printed '"code": 0' matched neither.
if RESULT_ERROR=$(printf '%s' "$RESULT" | python3 -c '
import json
import sys

payload = json.load(sys.stdin)
if payload.get("error"):
    print(json.dumps(payload["error"], ensure_ascii=False), file=sys.stderr)
    raise SystemExit(1)
result = payload.get("result")
if not isinstance(result, dict):
    print("tools/call response is missing result", file=sys.stderr)
    raise SystemExit(1)
if result.get("isError") is True or result.get("is_error") is True:
    print(json.dumps(result.get("content", []), ensure_ascii=False), file=sys.stderr)
    raise SystemExit(1)
' 2>&1); then
  echo "✅ projects.list: success"
else
  echo "❌ projects.list failed"
  echo "$RESULT_ERROR"
  exit 1
fi

# health
HEALTH=$(curl -s "$MCP_URL/health")
if [ -n "$HEALTH" ]; then
  echo "✅ health: $HEALTH"
else
  echo "⚠️  health endpoint not responding"
fi

echo "Done."
