# OpSkills

**Runbooks your whole team can run.**

OpSkills turns the operational procedures you repeat (restarts, certificate
rotations, failover drills, cleanups) into safe, self-service runbooks. They run
across your hosts by hand, on a schedule, from a webhook, or through the API,
with live output, approvals and a full audit trail.

Website: [opskills.app](https://opskills.app)

> **Status:** v0.25.0 preview. Sign in, keep secrets in an encrypted vault, enroll
> your Linux hosts with the OpSkills agent (`.deb` and `.rpm`), write runbooks with
> inputs, retries, file copies and calls to other runbooks, and run them on the
> server or on your hosts, by hand, on a schedule, from a webhook or with an API
> token, with output streaming live to your browser, and hear how runs went by email
> or in chat. Give each team its own workspace, each person their own user with a
> role in each workspace (Viewer, Operator, Editor or Admin), and see who changed what
> in the audit log. Keep secrets in folders, share some with chosen workspaces, and
> let people sign in with your identity provider (Okta, Entra ID, Google). Pull hosts
> and attributes from a list, a URL or a program, tag hosts by rules, and reach hosts
> without the agent over SSH with pinned host keys. Install plugins like Amazon EC2
> inventory from Settings.

## Install

**Step-by-step guide: [docs/install.md](docs/install.md)** covers both options,
plus logs, configuration, upgrades, backups, removal and troubleshooting.

Runbooks run shell commands on the OpSkills server, so both quick starts below keep
OpSkills reachable from your own machine only. See [Security](#security) before
opening it to a network.

### Docker

```bash
docker run -d --name opskills \
  -p 127.0.0.1:8080:8080 \
  -v opskills-data:/var/lib/opskills \
  --restart unless-stopped \
  opskills/opskills:0.25.0
docker logs opskills 2>&1 | grep 'Admin password'
```

Open http://localhost:8080 and sign in as `admin` with that password. The image
is small (Alpine based), runs as a non-root user, includes the agent packages the
Hosts page offers, and supports `linux/amd64` and `linux/arm64`. With Docker Compose,
use the included [`compose.yaml`](compose.yaml): `docker compose up -d`.

### Debian and Ubuntu

```bash
curl -LO https://github.com/opskills-app/opskills/releases/download/v0.25.0/opskills_0.25.0_amd64.deb
sudo apt install ./opskills_0.25.0_amd64.deb
sudo systemctl start opskills
sudo journalctl -u opskills | grep 'Admin password'
```

Then open http://localhost:8080 on that machine and sign in as `admin`. Use `opskills_0.25.0_arm64.deb`
on ARM servers (`dpkg --print-architecture` tells you which). All downloads and
checksums are on the [releases page](https://github.com/opskills-app/opskills/releases/latest).
The package installs a sandboxed systemd service that runs as the `opskills`
system user.

### First start

On first start OpSkills creates, in its data directory (`/var/lib/opskills`):

- a unique server ID,
- a 256-bit encryption key, and
- the user `admin` with a generated password, printed **once** to the log. Sign in
  with it as `admin`; OpSkills then asks you to choose your own password.

These files, and the database `opskills.redb`, are readable only by the server.

## Using OpSkills

1. **Sign in** as `admin` with the password from the first start, and choose your
   own. Add your team under **Settings > Users**, each with a role
   ([Users and roles](docs/users.md)).
2. **Create a runbook**: give it a name, then add steps. A step runs a shell
   command, copies a file (from text or a vault secret), or calls another runbook.
   Start from an example (Hello world, Check disk space, System health) or from
   scratch. Add **inputs** for the values that change between runs, like a
   service name, and use them as `{{ inputs.service }}` in a step.
3. **Press Run.** Fill in the inputs, if any. The run page streams each step's
   output live, shows a timeline of the steps, and lets you cancel.
4. **Keep credentials in the vault**, not in commands: add a secret such as
   `DB_PASSWORD` under **Vault**, pick it in the runbook, and use `"$DB_PASSWORD"`
   in a step.
5. **Add hosts** to run on other machines: on **Hosts**, press **Add host**,
   download the agent package, and paste the commands it shows on the machine.
   Then pick hosts, host tags or a filter like `tags:web !name:db-*` under
   **Run on** in a runbook, and choose a rollout.
6. **Automate it**: add a schedule, a webhook for CI or GitHub, or an API token,
   and a notification so people hear when a run fails or runs long. For work that
   mustn't overlap, like backups, let the runbook run **one at a time**; turn a
   runbook **off** to stop everything from starting it.

How steps run:

- With `/bin/sh`. On the OpSkills server they run as the user the server runs as
  (`opskills` for the package and the container), with that user's permissions and
  nothing more. On an enrolled host they run as root through the OpSkills agent.
- One after another, in a fresh temporary folder per run. On several hosts, each
  host runs all the steps; hosts go one by one (the default), in parallel up to a
  limit, or in batches, optionally after a canary host and with a pause between
  waves.
- A step can wait for approval: the run pauses until enough of the right people
  approve (never the one who started it, unless allowed), and one rejection or no
  answer in time stops it. See [Wait for approval](docs/runbooks.md#wait-for-approval).
- A step that exits with a non-zero code, times out or can't start fails. It can be
  retried (with a wait between tries) or set to continue on error. Otherwise the run
  stops and the rest is skipped, or, if the runbook says so, the remaining steps
  still run and then the run fails.
- Each step has a timeout (10 minutes by default, set per runbook and per step, in
  seconds or like `10m`). A step still running at its timeout, or when you cancel,
  is stopped along with any processes it started.
- `{{ inputs.name }}`, `{{ host.name }}` and other run values in a command become
  single, quoted shell words. `$OPSKILLS_RUN_ID`, `$OPSKILLS_STEP`,
  `$OPSKILLS_HOST_NAME` and one `$OPSKILLS_INPUT_<NAME>` per input are set. Other
  environment variables of the server are not passed on.
- A run keeps up to 20,000 output lines; a runbook can set a lower limit that drops
  further output or stops the run.
- The run page searches the whole output with a match count, shows only errors (stderr
  and why a step failed), one step or one host, and downloads what's shown as text.
  A runbook can keep stdout and stderr in their exact order, and hide more text (like
  `password=\S+`) with regular expressions.
- The Runs page filters the whole history by period, runbook, status, trigger and text,
  and shows the success rate, typical and slowest durations and runs per day. Editors
  delete runs, Admins many at once. Runs are kept until deleted, unless an Admin sets
  how long to keep them (and their output, which can go sooner). See
  [Run history](docs/history.md).
- Prometheus metrics, off by default: runs by status and trigger with a duration
  histogram, runs going now, hosts online, failing inventory sources, notifications,
  schedules and webhooks. A scrape must send a token, and metrics can have an address
  of their own. See [Metrics](docs/metrics.md).
- Ended runs' output moves out of the database into one compressed file per run, or,
  when a server admin sets one up, into an S3-compatible bucket (AWS S3, MinIO, R2,
  B2), with the keys in the vault. See [Output storage](docs/output-storage.md).

The full guide to step types, inputs, run values, step options and failure handling is
[docs/runbooks.md](docs/runbooks.md).
- Up to `runs.max_concurrent` runs execute at once (4 by default); others wait in
  the queue.

Runs, their output and their status survive restarts. A run that was in progress
when the server stopped is marked as failed.

## Hosts

A host is a Linux machine with the **OpSkills agent**, enrolled with your server.
The full guide is [docs/hosts.md](docs/hosts.md).

- **Packages**: `.deb` for Debian and Ubuntu, `.rpm` for RHEL, Rocky, Alma,
  Fedora and Amazon Linux, for `amd64`/`x86_64` and `arm64`/`aarch64`. Download them
  from the Hosts page (served by your OpSkills server) or the
  [releases page](https://github.com/opskills-app/opskills/releases/latest). The
  agent is a static binary with no dependencies, installed as a systemd service.
- **Enrollment**: **Add host** creates a one-time token (valid 24 hours) and shows
  the exact commands:

  ```bash
  curl -fLO https://opskills.example.com/downloads/opskills-agent_0.25.0_amd64.deb
  sudo apt install ./opskills-agent_0.25.0_amd64.deb
  sudo opskills-agent enroll --server https://opskills.example.com --token <token> --tags web,prod
  sudo systemctl enable --now opskills-agent
  ```

- **Many hosts**: `/install-agent.sh` on your server installs, enrolls and starts the
  agent in one line, and [`deploy/`](deploy/) has a tested SSH script, an Ansible
  playbook and a cloud-init example. See
  [Deploy agents to many hosts](docs/hosts.md#deploy-agents-to-many-hosts).
- **Connection**: the agent connects **out** to the server over HTTPS and asks for
  work, so hosts need no open ports, no SSH keys and no inbound firewall rules. A
  host is online while its agent is in touch; steps for an offline host fail.
- **Targets**: a runbook runs on the OpSkills server (the default), or on chosen
  hosts, every host with a tag, or hosts matching a filter like `tags:web env:prod`.
  Output is labelled with the host it came from, and cancel and timeouts reach the
  agent.
- **Inventory**: hosts get attributes (`env: prod`) from Admins and from inventory
  sources (a list, a URL like your CMDB, or a program), and tags from rules. Filters
  and commands (`{{ host.attr.env }}`) use them. A source that fails keeps its last
  hosts and says so. See [Inventory](docs/inventory.md).
- **Over SSH**: hosts without the agent can be reached with the OpenSSH client, using a
  key or password from the vault. Host keys are pinned on first contact (or checked
  against keys the source gives), and a changed key is refused until an Admin accepts
  it. See [Hosts over SSH](docs/ssh.md).
- **Plugins**: server admins install official plugins, like **Amazon EC2** inventory,
  from **Settings > Plugins**; OpSkills checks the signed catalog and each download.
  Plugins are Apache-2.0, in [opskills-app/plugins](https://github.com/opskills-app/plugins).
  See [Plugins](docs/plugins.md).
- **Removing a host** revokes its credential at once; its agent stops. Uninstall the
  package with `sudo apt purge opskills-agent` or `sudo dnf remove opskills-agent`.

## Vault

- Secrets are encrypted with **AES-256-GCM** using the server's own 256-bit key
  (`master.key` in the data directory). Each value has a fresh random nonce and is
  bound to its name. Plaintext is never written to disk or to the log.
- Values are **write-only**: the API and the web app never show a value again. You
  can replace a value, edit the kind and description, or move or delete a secret that
  no runbook uses.
- Secrets can be in folders, like `prod/db/DB_PASSWORD`, and each workspace has its
  own vault. Server admins can share a secret with chosen workspaces, which use it as
  `shared/...`. See [Vault](docs/vault.md).
- A runbook lists the secrets it needs. Each one is an environment variable in
  every step of that runbook's runs, named after its last part (`$DB_PASSWORD`), and
  nowhere else. For steps on a host, the server sends the values to that host's
  agent with the step and they're never written to the host's disk.
- Any secret value (and each line of a multi-line one, like an SSH key) that shows
  up in a run's output is replaced with `••••••` before it's shown or stored.
- Keep `master.key` with your backups: without it the vault can't be decrypted.

## Security

- Every API call needs a signed-in session (an HttpOnly, SameSite=Strict cookie) or
  an API token. With a session, every change also needs the `X-OpSkills-Request: 1`
  header, which blocks cross-site request forgery.
- Each user has a role in each workspace they belong to (Viewer, Operator, Editor,
  Admin), checked on every request; server admins manage accounts and workspaces. Every
  API route has an access rule; a route without one is refused, and anything in a
  workspace you don't belong to answers 404. See [Users and roles](docs/users.md) and
  [Workspaces](docs/workspaces.md).
- People can sign in with your identity provider over OpenID Connect (authorization
  code with PKCE; the ID token's signature, issuer, audience, expiry and nonce are
  checked). Accounts are linked by the provider's id, not by email, and identity
  headers from a proxy are never trusted. Passwords can be limited to server admins.
  See [Sign-in with your identity provider](docs/sign-in.md).
- API tokens (`osk_...`) are shown once and stored only as a SHA-256 hash. They can
  expire, are revoked instantly, and can't manage tokens, users, members or sign-ins. A
  token acts with its owner's current roles, and runs record which token started them.
  Keep tokens in your CI's secret store.
- Every change is written to the audit log with who made it and how (a user, a
  token, a schedule, a webhook or an agent) and its workspace; server admins and each
  workspace's Admins read it on the **Audit log** page.
  Secret values never appear in it. See [Audit log](docs/audit.md).
- Passwords are hashed with argon2id. Generated passwords (first start, new users,
  resets) must be replaced at the next sign-in. Failed sign-ins are slowed down.
- Runbooks run commands with the server user's permissions, and as **root** on
  enrolled hosts. Anyone with the Editor or Admin role can run any command on those
  machines, so give those roles only to people you'd trust with root there.
- Each agent has its own credential, stored on the server only as a SHA-256 hash.
  Enrollment tokens work once and expire after 24 hours. Agents can only take
  steps for their own host.
- Agents and the server talk over the address you give at enrollment. Use HTTPS
  (see `server.public_url` below) whenever hosts are outside a trusted network:
  steps, output and secrets travel over that connection.
- The package listens on `127.0.0.1` by default. To reach OpSkills from other
  machines, put it behind a reverse proxy with HTTPS and set
  `server.public_url = "https://..."` so the session cookie is marked `Secure`, or
  use an SSH tunnel. [HTTPS behind a reverse proxy](docs/install.md#https-behind-a-reverse-proxy)
  has tested examples.
- The web app's pages can't be framed by other sites and load nothing from elsewhere
  (`X-Frame-Options`, a `Content-Security-Policy`), and API answers are marked
  `no-store`, so browsers and proxies don't keep them.

### Reporting a vulnerability

Please report security problems privately, as described in [SECURITY.md](SECURITY.md),
not in a public issue.

## Configuration

Settings live in one TOML file, `/etc/opskills/opskills.toml` (pass another path
with `--config`). Any setting can be overridden with an environment variable named
`OPSKILLS_<SECTION>__<KEY>`:

| Setting | Environment variable | Default |
|---|---|---|
| `server.listen` | `OPSKILLS_SERVER__LISTEN` | `0.0.0.0:8080` in the container, `127.0.0.1:8080` in the package |
| `server.public_url` | `OPSKILLS_SERVER__PUBLIC_URL` | not set |
| `data.dir` | `OPSKILLS_DATA__DIR` | `/var/lib/opskills` |
| `logs.format` | `OPSKILLS_LOGS__FORMAT` | `json` (or `pretty`) |
| `logs.level` | `OPSKILLS_LOGS__LEVEL` | `info` |
| `auth.session_hours` | `OPSKILLS_AUTH__SESSION_HOURS` | `8` |
| `runs.max_concurrent` | `OPSKILLS_RUNS__MAX_CONCURRENT` | `4` |
| `audit.retention_days` | `OPSKILLS_AUDIT__RETENTION_DAYS` | `90` |
| `hosts.packages_dir` | `OPSKILLS_HOSTS__PACKAGES_DIR` | `/usr/share/opskills/packages` |
| `metrics.enabled`, `metrics.token`, `metrics.listen` | `OPSKILLS_METRICS__ENABLED`, `..._TOKEN`, `..._LISTEN` | off; see [Metrics](docs/metrics.md) |

The agent packages offered on the Hosts page come from `hosts.packages_dir` when
they're there (the container image includes them), and otherwise from the GitHub
release of the same version. Set `server.public_url` to the address hosts use to
reach the server; the Hosts page puts it in the enrollment commands.

`opskills config` prints the effective settings. `opskills healthcheck` exits 0
when the local server is healthy. HTTP probes are at `/healthz` and `/readyz`.

## API

The web app uses the same HTTP API you can call yourself, under `/api/v1`. Scripts
and CI use an **API token**: create one under **Settings > API tokens** (it's shown
once) and send it as a Bearer token:

```bash
curl -X POST -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  https://ops.example.com/api/v1/runbooks/<id>/runs
```

Lists and creates work in the workspace named by `?workspace=<id>`, or in Default
without one ([Workspaces](docs/workspaces.md#api)).

**API changes.** Until 1.0, a minor release can change the API, and every change that
can break a script is listed under **Breaking changes** in its
[release notes](docs/releases). From 1.0 on, a replaced field stays for at least one
release before it's removed.


| Endpoint | What it does |
|---|---|
| `GET /system` | Version, server ID, and whether setup is done (no sign-in needed) |
| `POST /auth/login`, `POST /auth/logout`, `GET /auth/me` | Sign in and out, and who you are, with your workspaces and role in each |
| `GET /auth/oidc/start`, `GET /auth/oidc/callback` | Sign in with the identity provider; see [Sign-in](docs/sign-in.md) |
| `GET`, `PUT /settings/sign-in`, `POST /settings/sign-in/test` | The identity provider and password settings (server admins) |
| `POST /auth/password` | Change your password: `{"current_password", "new_password"}`; signed-in sessions only |
| `GET /me/tokens`, `POST /me/tokens`, `DELETE /me/tokens/{id}` | List, create (the value is returned once) and revoke your API tokens; signed-in sessions only |
| `GET /users`, `POST /users`, `PUT`, `DELETE /users/{name}`, `POST /users/{name}/reset-password` | Manage accounts and server admins (server admins, sessions only); see [Users and roles](docs/users.md#api) |
| `GET /tokens`, `DELETE /tokens/{id}` | Everyone's API tokens (server admins, sessions only) |
| `GET`, `POST /workspaces`, `GET`, `PUT`, `DELETE /workspaces/{slug}` | Workspaces; members under `/workspaces/{slug}/members`. See [Workspaces](docs/workspaces.md#api) |
| `GET /audit?q=&action=&actor=&workspace=&before=&limit=` | The audit log, newest first (server admins); `next` continues it. `GET /workspaces/{slug}/audit` for a workspace's Admins. See [Audit log](docs/audit.md) |
| `GET /runbooks`, `POST /runbooks` | List and create runbooks |
| `GET`, `PUT`, `DELETE /runbooks/{id}` | Read, replace and delete a runbook. `enabled: false` turns it off; `one_at_a_time: true` refuses a start while a run of it is still going ([both](docs/runbooks.md#on-and-off-and-one-run-at-a-time)) |
| `GET /runbooks/{id}/schedules` | Each schedule's next times, last run and last error |
| `POST /schedules/preview` | The next times a cron expression fires in a time zone: `{"cron": "0 3 * * *", "timezone": "UTC"}` |
| `GET`, `POST /runbooks/{id}/webhooks` | List a runbook's webhooks with recent deliveries, and create one (the URL, and signing secret if any, are returned once) |
| `PUT`, `DELETE /webhooks/{id}` | Change and delete a webhook; turning signing on returns a new secret once |
| `POST /webhooks/{id}/rotate` | Give a webhook a new URL; the old one stops working |
| `POST /hooks/{token}` | Called by other systems: start a run from a JSON body (no sign-in; see [Webhooks](docs/runbooks.md#webhooks)) |
| `GET`, `PUT`, `DELETE /settings/email` | Email (SMTP) settings: `{"smtp_host", "smtp_port", "security", "username", "password_secret", "from"}`, where `password_secret` names a shared secret, like `shared/smtp/SMTP_PASSWORD`. Read-only when set in the config file |
| `GET /notifications/settings` | Whether email is set up, where (`config`, `settings` or `off`), and the sender |
| `POST /notifications/test` | Send a test message: `{"webhook": "https://...", "headers": [...], "auth": {...}, "body": "..."}` or `{"email": ["a@example.com"]}` |
| `GET /runs/{id}/notifications` | The notifications sent about a run and whether each got through |
| `POST /runbooks/{id}/runs` | Start a run; body `{"inputs": {...}}` when the runbook has inputs. `409` when the runbook is off, or runs one at a time and a run is still going |
| `GET /runs`, `GET /runs/{id}` | List runs, newest first, filtered by `runbook_id`, `status`, `trigger`, `user`, `host`, `since`, `until`, `q` and paged with `before`; read one. See [Run history](docs/history.md#api) |
| `GET /runs/stats` | Counts, success rate, durations and runs per day for the same filters |
| `DELETE /runs/{id}`, `POST /runs/delete` | Delete a finished run (Editors), or many (Admins) |
| `GET`, `PUT`, `DELETE /settings/output-storage`, `POST /settings/output-storage/test` | Where ended runs' output is kept, and an S3-compatible bucket (server admins); see [Output storage](docs/output-storage.md) |
| `GET /workspaces/{slug}/history`, `PUT /workspaces/{slug}/retention`, `GET`, `PUT /settings/retention` | Space used and how long runs are kept, per workspace (Admins) and the server default (server admins) |
| `GET /runs/{id}/logs` | Output lines, filtered by `step`, `host`, `stream`, `errors`, `q`, and paged with `after`, `before` or `tail`; see [Output](docs/runbooks.md#reading-output-through-the-api) |
| `GET /runs/{id}/logs.txt` | The same lines as a text file (`raw=true` for the text alone) |
| `GET /runs/{id}/events` | Live run updates and output as Server-Sent Events |
| `POST /runs/{id}/cancel` | Cancel a queued or running run |
| `POST /runs/{id}/retry` | Run again on the hosts that didn't finish; body `{"inputs": {...}}` for secret inputs |
| `POST /runs/{id}/approve`, `POST /runs/{id}/reject` | Answer an [approval step](docs/runbooks.md#wait-for-approval), with `{"comment": "..."}`; signed-in people only, not API tokens |
| `GET /secrets`, `POST /secrets` | List secrets (never values), with the shared ones the workspace can use, and add one |
| `PUT`, `DELETE /secrets/{name}` | Replace a value, edit or move a secret, and delete one; `{name}` is the full name, like `prod/db/DB_PASSWORD` |
| `GET`, `POST /shared-secrets`, `PUT`, `DELETE /shared-secrets/{name}` | Shared secrets and who they're shared with (server admins); see [Vault](docs/vault.md#api) |
| `GET /hosts?filter=` | List hosts, starting with the OpSkills server itself, with those inventory sources list, or the hosts a filter matches |
| `PUT`, `DELETE /hosts/{id}` | Rename, tag or set attributes on a host, and remove one (Admin in all its workspaces) |
| `PUT`, `DELETE /hosts/{id}/workspaces/{slug}` | Share a host with another workspace, or take it out of one |
| `POST /hosts/enrollment-tokens` | Create a one-time enrollment token |
| `GET`, `POST /inventory/sources`, `GET`, `PUT`, `DELETE /inventory/sources/{id}` | Inventory sources (Admin; program sources need a server admin); see [Inventory](docs/inventory.md#api) |
| `POST /inventory/sources/{id}/refresh` | Refresh a source now; `{"accept_empty": true}` takes an empty list |
| `PUT /workspaces/{slug}/tag-rules` | Replace the workspace's tag rules |
| `POST /hosts/{id}/ssh/test`, `GET /hosts/{id}/ssh/keys`, `POST /hosts/{id}/ssh/accept` | Hosts over SSH: test the connection, see and accept host keys (Admin); see [Hosts over SSH](docs/ssh.md#api) |
| `GET /plugins`, `POST /plugins/install`, `POST /plugins/upload`, `DELETE /plugins/{name}` | Plugins and the official catalog (server admins); `GET /plugins/available` for a workspace's Admins. See [Plugins](docs/plugins.md#api) |
| `GET /hosts/packages` | Agent packages for this version |
| `GET /downloads/{file}` | Download an agent package (no sign-in needed) |
| `GET /install-agent.sh` | One-line agent installer for this version (no sign-in needed) |

Agents use their own endpoints under `/api/v1/agent/` with a per-host credential;
see [notes/02-architecture.md](notes/02-architecture.md).

Errors are JSON with `title`, `status` and a readable `detail`.

## Roadmap

- **Runbooks as code**: YAML files you can keep in Git and review like any other change.
- **Approval gates**: pause a run until the right person signs off.
- **One small binary**: written in Rust, no runtime dependencies, secure defaults on first start.

## Repository layout

| Path | What it is |
|---|---|
| [`server/`](server/) | The `opskills` server and agent in Rust, with [packaging](server/packaging/): the server `.deb` and the agent `.deb` and `.rpm` |
| [`ui/`](ui/) | The web app: React, TypeScript, Vite and Tailwind CSS, built into the server |
| [`web/`](web/) | The opskills.app website, deployed to Cloudflare Workers |
| [`docs/`](docs/) | User documentation: [install and run](docs/install.md), [hosts and the agent](docs/hosts.md), [inventory](docs/inventory.md), [hosts over SSH](docs/ssh.md), [plugins](docs/plugins.md), [writing runbooks](docs/runbooks.md); [release notes](docs/releases/) |
| [`deploy/`](deploy/) | Deploying agents to many hosts: SSH script, Ansible playbook, cloud-init |
| [`notes/`](notes/) | Design documents: [packaging and configuration](notes/01-packaging-and-config.md), [architecture](notes/02-architecture.md) |
| [`compose.yaml`](compose.yaml) | Run the published image with Docker Compose |
| [`Dockerfile`](Dockerfile) | Builds the container image and all packages from source |
| [`RELEASING.md`](RELEASING.md) | How releases and the website are built and published by GitHub Actions |

## Development

Requirements: Node.js 24 (the version in `.nvmrc`; with nvm, run `nvm use`) and
stable Rust.

### Server

The server embeds the built web app, so build the UI first:

```bash
(cd ui && npm install && npm run build)
cd server
cargo test
OPSKILLS_DATA__DIR=./data OPSKILLS_LOGS__FORMAT=pretty cargo run
```

### Web app

```bash
cd ui
npm install
npm run dev        # http://localhost:5173
npm run build      # production build in ui/dist
npm run typecheck
```

Press `Cmd+K` (or `Ctrl+K`) to open the command palette. Add `?theme=light` or
`?theme=dark` to the URL to force a theme.

### Release builds

Everything builds from source in Docker, for both `amd64` and `arm64`:

```bash
# Server .deb and agent .deb/.rpm packages into ./dist
docker buildx build --target packages --output type=local,dest=dist .

# Container image
docker buildx build --platform linux/amd64,linux/arm64 -t opskills .
```

The binaries are static (musl), cross-compiled with
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild), which uses Zig as
the C compiler and linker. The agent packages are built with
[nFPM](https://nfpm.goreleaser.com/). Both tools are downloaded and checksum-verified
inside the build.

### Continuous delivery

[`.github/workflows/docker.yml`](.github/workflows/docker.yml) builds the image for
both architectures on every pull request, running all tests inside the build, and
publishes to [Docker Hub](https://hub.docker.com/r/opskills/opskills):

| Event | Image tags |
|---|---|
| Pull request | Built and tested, not published |
| Merge to `main` | `edge`, `sha-<commit>` |
| Version tag `vX.Y.Z` | `X.Y.Z`, `X.Y`, `latest` |

It needs the repository variable `DOCKERHUB_USERNAME` and the secret
`DOCKERHUB_TOKEN` (a Docker Hub access token with read and write access).

### Pull requests and merging

`main` is protected by two repository rulesets:

- **Always, for everyone:** no force pushes or deletion, and the `image` check
  (the build and all tests) must pass before a merge.
- **Maintainers approve, owners merge:** changes land only through squash-merged
  pull requests that a member of the organization's maintainers team approves. A
  new push dismisses earlier approvals, and only organization owners can merge.
  Owners can merge their own pull requests by bypassing the approval rule.

### Website

```bash
cd web
npm install
npm run dev        # local preview
npm run deploy     # deploy to Cloudflare (requires `npx wrangler login`)
```

`opskills.app` serves the site. `getopskills.com` and `opskills.dev` redirect to it.

## License

OpSkills is open source under the [GNU Affero General Public License v3.0 only](LICENSE)
(`AGPL-3.0-only`). See [NOTICE](NOTICE).

**No warranty.** OpSkills is free software, distributed in the hope that it will be
useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY
or FITNESS FOR A PARTICULAR PURPOSE. It is provided "as is", and you run it at your own
risk: test runbooks before you point them at machines that matter. Sections 15 and 16
of the [license](LICENSE) have the full terms.

- Running OpSkills for your own team, changed or not, needs nothing more than the license
  already gives you. Your runbooks, scripts and API integrations are yours and aren't
  covered by it.
- If you run a **modified** version for other people over a network, you must offer them
  the source code of your version. The app's **Source code** link helps with that.
- Versions up to and including 0.10.0 were released under the Apache License 2.0 and stay
  available under it.
- The maintainers can also license OpSkills under separate commercial terms, for use
  without the AGPL's obligations. Contact [admin@megahash.net](mailto:admin@megahash.net).

## Contributing

Contributions are welcome. Before your first pull request is merged, you'll be asked to
agree to the [Contributor License Agreement](CLA.md). It lets the project keep offering
OpSkills under the AGPL and under commercial terms; you keep the copyright to your work.
