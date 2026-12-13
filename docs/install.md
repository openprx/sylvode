# Installing Sylvode

A Sylvode deployment consists of these parts:

| Part | What it is |
|---|---|
| `api` | The HTTP API. Applies database migrations at startup. Spawns `collab-isolated-apply-worker` for every Flow collaborative write. |
| `collab-isolated-apply-worker` | Helper executable of the API. Must sit in the same directory as `api`. |
| `worker` | Background jobs: bot task delivery, form jobs, governance settlement, Flow event delivery and maintenance, retention. |
| `mcp-server` | The MCP server for AI assistants. Optional. |
| `sylvode` | The command line for workspace and Flow commands. Optional; see [integrations/cli.md](integrations/cli.md). |
| Web UI | Static files built from `frontend/`, served by nginx, which also forwards `/api` to the API. |
| PostgreSQL 18 | The only database. |
| `sylvode-runner` | Optional. Runs AI agents for bots; see [apps/runner/README.md](../apps/runner/README.md). |

What each process does at runtime is described in [operations.md](operations.md); every
configuration key in [configuration.md](configuration.md).

## Requirements

- PostgreSQL 18. The Compose stack runs the `postgres:18` image.
- A Linux server for Flow. On every other platform the API serves projects, forms, MCP and Flow
  reads, but refuses every Flow collaborative write and object diff (error `server_rejected`,
  reason `isolated_apply_unsupported_platform`) and logs a warning at startup. The macOS archives
  are therefore suitable for development and evaluation without Flow editing only. There is no
  Windows server: Windows is supported for the client tools (`sylvode` and `mcp-server`) only.
- The `worker` running next to the API. Without it no background job runs.

## Choosing a method

| Method | Use it when |
|---|---|
| [Docker Compose](#docker-compose) | You want the whole stack on one host with generated configuration. The script builds the server binaries on the host, so it needs a Rust toolchain unless you supply prebuilt binaries. |
| [Release archives](#release-archives) | You run the binaries under your own process supervisor and your own PostgreSQL and web server. |
| [Building from source](#building-from-source) | You build the binaries and the web UI yourself. |

## Docker Compose

### What you need

- Docker with the Compose plugin, or Podman with a Compose provider.
- `python3` 3.11 or newer and `curl` (used by `scripts/start.sh`).
- A Rust toolchain (see [Building from source](#building-from-source)), unless you run the script
  with `--no-build` and place prebuilt Linux binaries in `target/release`.

### Start the stack

```bash
git clone https://github.com/openprx/sylvode.git
cd sylvode
bash scripts/start.sh
```

`scripts/start.sh` does the following:

1. Creates `.env` from `.env.example` when it is missing (mode 600) and generates
   `POSTGRES_PASSWORD` when it is unset.
2. Generates `config/sylvode.compose.toml` (read by `api` and `worker`) and
   `config/sylvode.compose.mcp.toml` (read by `mcp-server`) when they are missing. Existing files
   are never rewritten. The first holds a generated `auth.jwt_secret` and the database URL; the
   second holds only `[logging]` and `[mcp]`, with a placeholder bot token and no workspace id.
3. Validates the three files and stops with a list of problems if any value is unusable.
4. Builds the release binaries with `cargo build --workspace --release`.
5. Builds the images and starts the services, then waits until the API, the MCP server and the web
   UI answer.

Both generated configuration files contain secrets. They are created with mode 644 so the
container user (uid 1000) can read the bind mount; restrict access to the `config/` directory
instead. The script warns when the files or `./uploads` are not owned by uid 1000, because the
containers then cannot read the configuration or write uploads.

| Option | Effect |
|---|---|
| (none) | Build the binaries and start the stack. |
| `--check-config` | Generate missing files, validate them, and exit without touching Docker. |
| `--pull` | Pull the latest base images before building. |
| `--no-build` | Use the binaries already in `target/release` (`api`, `collab-isolated-apply-worker`, `worker`, `mcp-server`). They must be built against a glibc no newer than the runtime image's. |

### Services and ports

| Service | Published at | Notes |
|---|---|---|
| `frontend` | `127.0.0.1:3000` | The web UI. Its nginx forwards `/api` and `/uploads` to the API, so browsers need only this port. |
| `api` | `127.0.0.1:8081` | Listens on 8080 inside the network (`server.bind_addr = "0.0.0.0:8080"` in the generated file). |
| `mcp-server` | `127.0.0.1:8090` | Serves the `http` transport. Every request needs its caller's workspace bot token; only `/health` answers without one. |
| `worker` | not published | Opens no listener. |
| `postgres` | not published | Reachable only inside the Compose network. |
| `runner` | `127.0.0.1:9090` | Only with the `connectors` profile; see below. |

Change the bind host and ports with the variables in `.env` (`SYLVODE_BIND_HOST`,
`SYLVODE_API_PORT`, `SYLVODE_FRONTEND_PORT`, `SYLVODE_MCP_PORT`, `SYLVODE_RUNNER_PORT`); see
[configuration.md](configuration.md#docker-compose-variables). Keep the bind host at `127.0.0.1`
and put a reverse proxy that terminates TLS in front of the web UI; see
[operations.md](operations.md#reverse-proxy).

### Live editing origins

The generated file lists the addresses the stack's web UI is published at in
`flow.collab_allowed_origins`. Browsers send the origin exactly as typed, and live editing sessions
from any other origin are refused. Once users reach the web UI through a domain or a reverse proxy,
replace the list with that origin, for example:

```toml
[flow]
collab_allowed_origins = ["https://sylvode.example.com"]
```

Then restart the API: `docker compose restart api`.

### Serving the web UI over plain HTTP

HTTPS is recommended for every deployment that is reached from another machine. To serve HTTPS on a
private network, see [HTTPS on a private network](#https-on-a-private-network). If you serve the web
UI over plain `http://` on an address other than `localhost` (for example `http://sylvode.example.com:3000`
on a trusted LAN), browsers treat the page as an insecure context and hide a few features that
exist only on HTTPS and on `localhost`. What that means:

What works:

- Sign-in and all pages, only if the authentication cookies are allowed without `Secure`: browsers
  do not store a `Secure` cookie that arrives over plain HTTP outside `localhost`, so set
  `auth.allow_insecure_cookies = true`. The API accepts that only while `server.bind_addr` is a
  loopback host, so the plain HTTP address has to be a proxy or port forward on the same machine
  in front of the API; see [configuration.md](configuration.md).
- Flow live editing. The browser builds its identifiers from `crypto.getRandomValues`, which exists
  in every context. List the origin exactly as typed, `http://` and port included, in
  `flow.collab_allowed_origins`, or live editing is refused.
- Copy buttons. The browser's Clipboard API is missing there, so the page copies through a hidden
  text field. If the browser still refuses, the page says so and asks you to select the text and
  copy it yourself.
- Integrity checks that hash content in the browser (workspace package downloads and plugin panels).
  Web Crypto is missing there, so the same SHA-256 runs in script. The result is identical.

What is limited:

- Nothing protects the traffic. Passwords, access tokens, session cookies and every document cross
  the network in clear text, and anyone who can alter the traffic can also alter the pages and the
  checksums the integrity checks compare against. Use plain HTTP only on a network you trust.
- Plugin panels run in sandboxed frames that inherit the insecure context, so a plugin that uses a
  browser feature limited to HTTPS (for example `crypto.randomUUID` or Web Crypto) fails there.
  The plugin templates of the plugin creator do not need either.
- If the live editing connection cannot be established, the page shows "Live editing could not
  start" with a Try again button. On a plain HTTP deployment the usual causes are an origin missing
  from `flow.collab_allowed_origins` and a proxy that does not forward WebSocket upgrades.

### The MCP server in Compose

The generated MCP file carries a random placeholder `bot_token` so the container starts, and no
`workspace_id`: the compose service serves `http`, where every client authenticates with its own
workspace bot token and the server acts in the workspace that token belongs to, so one service
serves any number of workspaces. Only the `stdio` transport and the `sylvode` command line need
`workspace_id` in the file. See [apps/mcp-server/README.md](../apps/mcp-server/README.md). The demo
script below fills in a bot token and workspace for the demo workspace.

### The optional runner

The runner service belongs to the `connectors` profile and is not started by default:

```bash
docker compose --profile connectors up -d runner
```

The service runs with `init: true` and `stop_grace_period: 45s`, as the runner's container
guidance asks. By default it mounts `config/sylvode-runner.example.toml`. Copy it to a file of your own, set real
secrets, and point `SYLVODE_RUNNER_CONFIG` at it. When no image named `SYLVODE_RUNNER_IMAGE` is
present, Compose builds it from `apps/runner`; `docker compose pull runner` fetches the published
one. Configuration and operation are described in
[apps/runner/README.md](../apps/runner/README.md).

### Useful commands

| Task | Command |
|---|---|
| Follow the logs | `docker compose logs -f` |
| Stop the stack | `docker compose down` |
| Restart services | `docker compose restart` |
| Check the configuration | `bash scripts/start.sh --check-config` |

## Release archives

Each release publishes these archives, each with a `.sha256` file:

| File | Contents |
|---|---|
| `sylvode-linux-amd64.tar.gz`, `sylvode-linux-arm64.tar.gz` | `api`, `collab-isolated-apply-worker`, `worker`, `mcp-server`, `sylvode` |
| `sylvode-macos-amd64.tar.gz`, `sylvode-macos-arm64.tar.gz` | the same executables for macOS (no Flow editing, see [Requirements](#requirements)) |
| `sylvode-cli-windows-amd64.zip` | `mcp-server.exe` and `sylvode.exe` only: the client tools, no server binaries |
| `sylvode-frontend.tar.gz` | `build/` (the web UI) and `nginx.conf` |
| `sylvode-runner-<platform>.tar.gz` | `sylvode-runner`, for Linux and macOS on amd64 and arm64 |

The runner is also published as the container image `ghcr.io/openprx/sylvode-runner:<version>`
(the release version without the `v`, and `latest`) for linux/amd64 and linux/arm64.

### Install the server binaries

```bash
sha256sum -c sylvode-linux-amd64.tar.gz.sha256
sudo mkdir -p /srv/sylvode/bin /srv/sylvode/config /srv/sylvode/uploads
sudo tar -xzf sylvode-linux-amd64.tar.gz -C /srv/sylvode/bin
```

Keep `collab-isolated-apply-worker` in the same directory as `api`; the API looks for it there.
To place it elsewhere, set `COLLAB_ISOLATED_APPLY_WORKER_PATH` for the `api` process.

### Prepare the database and the configuration

Create a PostgreSQL 18 database and role for Sylvode. The API creates the schema itself on its
first start.

Copy [config/sylvode.example.toml](../config/sylvode.example.toml) to
`/srv/sylvode/config/sylvode.toml` and set at least:

```toml
[server]
bind_addr = "127.0.0.1:8081"

[database]
url = "postgres://sylvode:change-this-password@localhost:5432/sylvode"

[auth]
jwt_secret = "replace_with_output_of_openssl_rand_hex_32"

[storage]
backend = "local"
dir = "/srv/sylvode/uploads"

[flow]
collab_allowed_origins = ["https://sylvode.example.com"]
```

Every `replace_with_*` value of the example is refused on purpose, so the file does not start
until each one is filled in or removed. Make the file readable only by the account that runs
Sylvode, since it holds the database password and the signing key. The MCP server can use the same
file or a separate one that carries only `[logging]` and `[mcp]`.

### Run the processes

Run each process under your process supervisor, from a working directory of your choice:

```bash
/srv/sylvode/bin/api --config /srv/sylvode/config/sylvode.toml
/srv/sylvode/bin/worker --config /srv/sylvode/config/sylvode.toml
/srv/sylvode/bin/mcp-server serve --config /srv/sylvode/config/sylvode.toml --transport http --bind-addr 127.0.0.1:8090
```

Start the API first on a new or upgraded database: it applies the migrations, the worker does not.
The flags select the `http` transport, which `mcp.transport` can also set. On `http` the MCP server
needs no `mcp.workspace_id`: each request acts in the workspace of its caller's bot token (the
`stdio` transport still needs the key). The worker accepts `--concurrency <n>` (default 4), the batch size multiplier of its jobs.
`api --build-info` prints the build provenance as JSON and exits.

Relative paths in the file, such as the default `storage.dir = "./uploads"`, resolve against the
working directory, so the API and the worker must share one working directory or use absolute
paths.

### Serve the web UI

```bash
sha256sum -c sylvode-frontend.tar.gz.sha256
tar -xzf sylvode-frontend.tar.gz
```

`build/` is a static single-page application. `nginx.conf` is the configuration the web UI image
uses: it serves the files from `/usr/share/nginx/html`, forwards `/api` (including WebSocket
upgrades), `/uploads`, the OAuth discovery documents and the event stream to the API, sets the
security headers and redacts credentials from the access log. It is written for the Compose
network:

- It proxies to `api:8080`. Change `set $api_upstream api:8080;` to the address of your API.
- It includes `/etc/nginx/conf.d/resolver.conf`, which the container writes at startup with a
  `resolver` line. Create that file with a `resolver` line for your host, or remove the `include`
  when the upstream is an IP address.
- It listens on port 80 without TLS. Terminate TLS in front of it or add it to the server block. On a private network, see
  [HTTPS on a private network](#https-on-a-private-network).

See [frontend/README.md](../frontend/README.md) and [operations.md](operations.md#reverse-proxy).

### Install the runner

Run the one-click installer on Linux or macOS (verifies the release SHA-256 checksum, installs
`sylvode-runner` and optionally `mcp-server`, and registers the auto-restarting `systemd` or
`launchd` service when `--config` is passed):

```bash
curl -fsSL https://raw.githubusercontent.com/openprx/sylvode/main/scripts/install-runner.sh | \
  bash -s -- --with-mcp --config /srv/sylvode-runner/config.toml
```

Or unpack `sylvode-runner-<platform>.tar.gz` / use the container image directly; see
[apps/runner/README.md](../apps/runner/README.md) for all options and configuration details.

## Building from source

### Server binaries

The Rust toolchain version (`1.100.1`) is pinned in `rust-toolchain.toml`; `rustup` installs it on first use.
On Debian or Ubuntu the build also needs `pkg-config` and `libssl-dev`.

```bash
cargo build --workspace --release
```

The executables are written to `target/release`: `api`, `collab-isolated-apply-worker`, `worker`,
`mcp-server`, `sylvode` and `sylvode-runner`. The database migrations are compiled into `api`, so
no other file needs to be shipped with it.

The Compose images built from `Dockerfile.prebuilt` copy these binaries into a Debian image that
installs `ca-certificates`, `libpq5` and `curl`.

### Web UI

See [frontend/README.md](../frontend/README.md). In short:

```bash
cd frontend
bun install --frozen-lockfile
bun run build
```

The result is in `frontend/build/`.

## HTTPS on a private network

### When to use this

Use this when people and runners reach the server over WireGuard or a LAN, by IP address or a
private DNS name, and there is no public DNS name for ACME. `deploy/tls/sylvode-tls.sh` creates a
private certificate authority (CA) that can vouch only for the names of your server, issues the
server certificate and renews it. Clients install that CA once. For a public domain use the
automatic certificates of your proxy instead (`deploy/caddy/Caddyfile`).

The proxy (nginx, Caddy, anything else) terminates TLS. The API keeps speaking plain HTTP behind it.

### What you need

- OpenSSL 3.0 or newer on the server. On macOS install Homebrew `openssl@3` and pass
  `--openssl /opt/homebrew/opt/openssl@3/bin/openssl` (or set `OPENSSL`). The script refuses
  LibreSSL (`/usr/bin/openssl` on macOS) for everything except `fingerprint` and `status`, because
  LibreSSL 3.3 rejects valid certificates under an IP name constraint.
- A reverse proxy and root on the server; administrator rights on each client.
- The scripts. They are in `deploy/tls/` of the repository at the release tag you run; they are
  not part of the release archives. Copy what you need, for example
  `install -m 0755 deploy/tls/sylvode-tls.sh /usr/local/sbin/`. Each script prints its usage with
  `--help` (`Get-Help .\trust-client.ps1` on Windows).

### Create the CA

```bash
sylvode-tls.sh init-ca --ip 100.64.0.10                    # by IP address
sylvode-tls.sh init-ca --ip 100.64.0.10 --dns sylvode.lan  # IP address and a private name
```

The CA certificate carries a critical name constraint: it can vouch for the listed names and
nothing else. A DNS name also covers its subdomains (`sylvode.lan` also covers `a.sylvode.lan`), so
choose a dedicated name. Without a DNS name the CA is limited to the reserved placeholder
`invalid`; without an IP address, to `255.255.255.255`. Write IPv6 addresses in the compressed
form of RFC 5952 every time. Repeating the command with the same names changes nothing; other
names need [rotate-ca](#add-a-name-replace-or-retire-the-ca).

Residual: the constraint covers IP addresses and DNS names only, the two types browsers and
rustls use for a server's identity. The CA key could also sign a certificate with a URI or e-mail
name (for example `URI:spiffe://other.example/x`); a verifier that trusts the operating-system store
and checks such names would accept it. The key stays 0400 in a 0700 directory, so guard it as
described below. Adding `invalid` placeholders for those types is not done: not every client
tolerates unknown critical constraint types.

An existing key directory (`ca/`, or `next/` during a rotation) is reused only when it is a real
directory, owned by the user running the script, with mode 0700; otherwise `init-ca` and
`rotate-ca` stop with exit 3 and write nothing.

Files, under `/var/lib/sylvode-tls` for root (`--dir` or `SYLVODE_TLS_DIR` change it):

| Path | Mode | Content |
|---|---|---|
| `ca.crt` | 0644 | the CA certificate: this is what clients get |
| `ca.names` | 0644 | the permitted names |
| `ca/ca.key` | 0400, directory 0700 | the CA private key, unencrypted so that renewal can run unattended |
| `server/` | 0755 | default output of `issue` |
| `retired/` | 0755 | retired CA certificates (no keys) |

Never copy `ca/ca.key`, and do not leave it in backups you cannot trust: whoever has it can mint
certificates for the listed names. The script never prints it.

### Issue the server certificate

```bash
sylvode-tls.sh issue
```

This writes `server/server.key` (0600), `server/server.crt`, `server/fullchain.pem` (certificate,
then CA) and `server/issue.conf` (what `renew` needs). Names default to every name of the CA; the
certificate is valid 397 days (`--days`, at most 825).

- `--owner USER[:GROUP]` makes that user the owner of `server.key`, for a proxy that does not read
  it as root. nginx reads the key in its master process as root and needs no owner. Caddy needs
  `--owner caddy:caddy`. A rootless container needs the host account that maps to the container
  user.
- `--out` must be a root-controlled path. The script refuses any directory (and any parent) that
  is not owned by root or the invoking user, or that is group- or world-writable, because root
  writing into a directory another user controls can be redirected by symlink swaps. Do not put
  the files under a service user's home. Mount or read them from the root-controlled path.

### Configure the proxy

```bash
sylvode-tls.sh config-hint                      # Sylvode, nginx and Caddy
sylvode-tls.sh config-hint --proxy nginx --upstream 127.0.0.1:3000 --port 443
```

The output is copy-paste text with no secret in it. The nginx part belongs inside the `http {}`
context (for example `/etc/nginx/conf.d/sylvode-tls.conf`); it listens on 443, redirects port 80,
passes WebSocket upgrades, does not buffer the event stream and removes `ticket` and `signature`
from the access log. The Caddy part is a site block with the same properties.

- Docker Compose: run the proxy on the host in front of `127.0.0.1:3000` (the web UI). Keep the
  Compose stack as it is.
- Release archives: the web UI's own `nginx.conf` listens on port 80. Either put a proxy in front
  of it, or add a `listen 443 ssl` server with the certificate paths to it.
- A proxy in a container sees other paths: set `--cert-path` and `--key-path` to the paths inside
  the container and mount the `server/` directory read-only.
- Ports below 1024 need privileges. Rootless containers need
  `net.ipv4.ip_unprivileged_port_start=443` (which lets every local user bind ports 443 to 1023)
  or a redirect from 443 to a higher port.

### Configure Sylvode

`config-hint` prints the Sylvode part first. In `sylvode.toml`:

```toml
[server]
public_url = "https://100.64.0.10"

[flow]
collab_allowed_origins = ["https://100.64.0.10"]
```

Remove `allow_insecure_cookies = true` from `[auth]`: over HTTPS the authentication cookies must
carry `Secure`. When the OAuth authorization server is enabled, set `[oauth] issuer` and
`[mcp] oauth_issuer` to the same origin, and `oauth_resource` to the exact HTTPS URL that receives
MCP JSON-RPC posts. Restart the API.

### Renew automatically

`renew` renews when fewer than 60 days remain (`--threshold-days`), when the certificate is not
signed by the current CA, when its key does not match, or when a name is no longer permitted;
otherwise it does nothing. `--exec CMD` runs after a new certificate was written and receives the
file paths in `SYLVODE_TLS_OUT`, `SYLVODE_TLS_CERT`, `SYLVODE_TLS_KEY`, `SYLVODE_TLS_FULLCHAIN` and
`SYLVODE_TLS_NOT_AFTER`. If the hook fails, `renew` exits 5 and runs it again on the next call, so
a proxy that missed a reload picks the certificate up later. `renew --check` changes nothing and
exits 10 when renewal is due, which suits monitoring.
Keep the threshold lower than the certificate lifetime: with `--days` given explicitly `renew`
refuses a higher threshold, and a stored lifetime that is not above the threshold makes every run
renew and reload.

A systemd timer, `/etc/systemd/system/sylvode-tls-renew.service`:

```ini
[Unit]
Description=Renew the Sylvode intranet TLS certificate when it is due
After=network-online.target

[Service]
Type=oneshot
UMask=0077
NoNewPrivileges=yes
PrivateTmp=yes
ExecStart=/usr/local/sbin/sylvode-tls.sh renew --exec "systemctl reload nginx"
```

`/etc/systemd/system/sylvode-tls-renew.timer`:

```ini
[Unit]
Description=Daily check of the Sylvode intranet TLS certificate

[Timer]
OnCalendar=daily
RandomizedDelaySec=1h
Persistent=true

[Install]
WantedBy=timers.target
```

Enable it with `systemctl daemon-reload && systemctl enable --now sylvode-tls-renew.timer`. Or use
cron, `/etc/cron.d/sylvode-tls`:

```
17 3 * * * root /usr/local/sbin/sylvode-tls.sh renew --quiet --exec "systemctl reload nginx" >>/var/log/sylvode-tls.log 2>&1
```

Reload commands: nginx `systemctl reload nginx` or `nginx -s reload`; Caddy
`caddy reload --config /etc/caddy/Caddyfile --force` (without `--force` Caddy keeps the old
certificate); a container proxy `podman exec <name> nginx -s reload` or `docker exec <name> nginx -s reload`.

Known limitation: the certificate's start time is the signing time, so a client whose clock runs
behind rejects a freshly renewed certificate for the length of its clock skew.

### Trust the CA on client machines

Copy `ca.crt` (it is public) to the client. Read the fingerprint on the server and pass it to the
trust script, or compare it over a second channel such as a phone call:

```bash
sylvode-tls.sh fingerprint
```

Never `sha256sum` the PEM file: the fingerprint is computed over the DER certificate.

| Client | Command |
|---|---|
| macOS (Safari, Chrome, Edge, `curl`, runner, `mcp-server`, `sylvode` CLI) | `sudo trust-client.sh install ca.crt --fingerprint <hex>` |
| Linux (`curl`, `wget`, git, Python, Sylvode binaries) | `sudo trust-client.sh install ca.crt --fingerprint <hex>` |
| Linux, Chrome, Chromium, Firefox | additionally, as the desktop user: `trust-client.sh install ca.crt --fingerprint <hex> --target user` (needs `certutil`; close Firefox first) |
| Windows (Edge, Chrome, Sylvode binaries, PowerShell) | elevated: `powershell -NoProfile -ExecutionPolicy Bypass -File .\trust-client.ps1 -Action Install -CertPath .\ca.crt -Fingerprint <hex>` |

The scripts refuse a certificate that is not a CA or that has no critical name constraint; there
is no override. They print the permitted names first. `--yes` (`-Yes`) skips the prompt and needs
the fingerprint. `--dry-run` shows what would run. Only the first certificate in the file is
checked, and only that certificate, re-encoded into a private temporary directory, is passed to
the system tools. `--dry-run` therefore prints a temporary path for it. `remove` and `check` take the same file. The
Windows script is unsigned: take it from the tagged repository. Only the Debian family is covered
by the acceptance tests; other Linux families are best effort.

Other clients:

- Firefox on macOS and Windows reads the operating system store when
  `security.enterprise_roots.enabled` is true (the default in current releases).
- Node.js (MCP clients, editors): set `NODE_EXTRA_CA_CERTS=/path/to/ca.crt` in the environment of
  the process (read at start-up). Recent releases also accept `NODE_USE_SYSTEM_CA=1`.
- Python `requests` and `httpx` (bundled `certifi`): set `REQUESTS_CA_BUNDLE` or `SSL_CERT_FILE`
  to the system bundle or to the CA file.
- Java: `keytool -importcert -cacerts -alias sylvode-ca -file ca.crt`.
- The Sylvode runner, `mcp-server` and `sylvode` CLI need nothing beyond the operating system
  store. Change `api_url` (runner) and `--api-url` to the `https://` origin.

### Check the result

```bash
curl --cacert /var/lib/sylvode-tls/ca.crt -I https://100.64.0.10/health
curl -I https://100.64.0.10/health          # on a client that trusts the CA, without --cacert
sylvode-tls.sh status
```

The sign-in response must carry `Set-Cookie` with `Secure; HttpOnly`, and the browser console must
report `window.isSecureContext === true`.

### Add a name, replace or retire the CA

The names are fixed in the CA, so adding or removing a name, a CA that nears its expiry, or a
suspected leak of the CA key means a new CA:

```bash
sylvode-tls.sh rotate-ca --ip 100.64.0.10 --dns sylvode.lan   # writes next.crt; current CA untouched
# install next.crt on every client (trust-client.sh install next.crt --fingerprint ...)
sylvode-tls.sh rotate-ca --promote                           # next becomes current; old key deleted
sylvode-tls.sh renew --exec "systemctl reload nginx"         # or wait for the timer: reissues the leaf
trust-client.sh remove /var/lib/sylvode-tls/retired/<file>   # on clients, when the old CA can go
sylvode-tls.sh rotate-ca --abort                             # instead of --promote: discard
```

`issue` and `renew` warn when the CA expires within 400 days, and never issue a certificate that
outlives the CA.

### If a key may have leaked

There is no revocation. Replace keys instead:

- Server key: `sylvode-tls.sh issue --force --exec "systemctl reload nginx"` makes a new key. If an
  attacker could be on the network path, treat it as a CA leak.
- CA key: `rotate-ca`, then `rotate-ca --promote` at once, `renew --force --exec ...`, install the
  new CA on clients and remove the old one (`trust-client.sh remove`, `trust-client.ps1 -Action
  Remove`). Until the old CA is removed, it can vouch for the listed names only.
- Lost CA key: `init-ca` refuses an inconsistent state. Move the directory away, run `init-ca`
  again and redistribute the new CA.

### Reference

| Subcommand | Options (defaults) |
|---|---|
| `init-ca` | `--ip`, `--dns` (repeatable, at least one), `--ca-days` (3650; 30-7300), `--ca-name` |
| `issue` | `--ip`, `--dns` (default all CA names), `--out` (`DIR/server`), `--owner`, `--days` (397; 1-825), `--force`, `--exec` |
| `renew` | `--out`, `--threshold-days` (60; 1-400), `--days` (from `issue.conf`), `--owner`, `--force`, `--check`, `--exec` |
| `rotate-ca` | names and `--ca-days`, `--ca-name` as `init-ca`; `--promote`; `--abort` |
| `fingerprint` | `--cert` (`DIR/ca.crt`) |
| `status` | `--out`, `--threshold-days` (60) |
| `config-hint` | `--out`, `--name`, `--port` (443), `--http-port` (80; 0 = no redirect), `--upstream` (`127.0.0.1:3000`), `--proxy` (`all`), `--cert-path`, `--key-path` |

Every subcommand also takes `--dir` (`SYLVODE_TLS_DIR`, else `/var/lib/sylvode-tls` for root, else
`~/.local/share/sylvode-tls`), `--openssl` (`OPENSSL`) and `--quiet`.

Exit codes: 0 success; 1 unexpected failure; 2 usage error or invalid name; 3 refused by policy
(name outside the CA, different names, insecure path or permissions, state conflict, expired CA);
4 prerequisite missing (OpenSSL, CA, nothing to renew, `--owner` as non-root); 5 certificate
written but the `--exec` hook failed; 6 another instance holds the lock; 10 `renew --check`:
renewal is due. `trust-client` uses 0, 1, 2, 3 (refused or not confirmed) and 4 (prerequisite
missing).

## The first administrator account

A new instance has no accounts. While it has none, the login page shows a **Set up this server**
link to the first-run page (`/auth/setup`, **Create the administrator account**). Anyone who can reach
the server can use it: enter a name, an email address and a password (at least 8 characters) twice.
The account it creates is the instance administrator. The page and the link disappear as soon as the
instance has an account: the page then redirects to the login page.

The same step can be made through the API. On an empty database, the first account registered
through the endpoint becomes the instance administrator:

```bash
curl -X POST http://localhost:8081/api/v1/auth/register \
  -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"choose-a-long-password","name":"Admin"}'
```

The password must be at least 8 characters. `GET /api/v1/auth/setup-status` (no sign-in needed)
answers whether the instance still needs its first account. Registrations are serialised, so two simultaneous
first registrations cannot both become administrators. Once an account exists, the same endpoint
refuses callers that are not signed in as an administrator; an administrator creates further
accounts in the web UI on the instance administration's **Users** page (`/admin/users`) with
**Create User**, or with an administrator token on the same endpoint.

## Demo data

`scripts/bootstrap-restaurant-demo.sh` creates a demo through the public API: a user, a workspace,
a restaurant ordering project and sample form records. It needs `node` and `python3`.

```bash
bash scripts/bootstrap-restaurant-demo.sh
```

On an empty database the demo user is the first account and therefore becomes the instance
administrator. If accounts already exist, set `SYLVODE_DEMO_EMAIL` and `SYLVODE_DEMO_PASSWORD` to
an existing account. When `config/sylvode.compose.mcp.toml` exists, the script writes the demo
bot's token and workspace id into it and recreates the `mcp-server` service. It refuses an API
URL other than localhost unless `SYLVODE_DEMO_ALLOW_REMOTE=1` is set. `--help` lists every
variable. It is a local onboarding helper, not a way to seed production data.

## Upgrading

1. Read the release's section in [CHANGELOG.md](../CHANGELOG.md).
2. Back up the database (see [operations.md](operations.md#backup-and-restore)).
3. Replace the binaries, keeping `collab-isolated-apply-worker` beside `api`, and replace the web UI
   files.
4. Restart the API first. It applies any new migrations at startup and refuses to start if one
   fails. Then restart the worker and the MCP
   server.

With Compose, update the checkout and run `bash scripts/start.sh` again. It keeps the existing
`.env` and configuration files, rebuilds the binaries and images, and recreates the services.

