# Shared by the repository scripts and the standalone MCP skill.
SV_BOT_TOKEN_PATTERN='^svb_[0-9a-f]{64}$'

sv_require_bot_token() {
  local name=$1 label=${2:-$1} LC_ALL=C
  if ! [[ ${!name:-} =~ $SV_BOT_TOKEN_PATTERN ]]; then
    printf 'Invalid bot token in %s\n' "$label" >&2
    exit 2
  fi
}

sv_random_bot_token() {
  local hex
  hex="$(openssl rand -hex 32)" || return 1
  printf 'svb_%s' "$hex"
}

sv_bootstrap_bot_token() {
  printf 'svb_%064d' 0
}
