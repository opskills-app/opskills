# API

The web app uses the same HTTP API you can call yourself, under `/api/v1`. Scripts
and CI use an **API token**: create one under **Settings > Account > API tokens** (it's shown
once) and send it as a Bearer token:

```bash
curl -X POST -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  https://ops.example.com/api/v1/runbooks/<id>/runs
```

Lists and creates work in the workspace named by `?workspace=<id>`, or in Default
without one ([Workspaces](workspaces.md#api)).

Errors are JSON with `title`, `status` and a readable `detail`.

A browser session works too: sign in with `POST /auth/login`, keep the cookie, and send
the header `X-OpSkills-Request: 1` with every change. Some endpoints, marked below, take
signed-in sessions only.

## API changes

Until 1.0, a minor release can change the API, and every change that can break a script
is listed under **Breaking changes** in its [release notes](releases/). From 1.0 on, a
replaced field stays for at least one release before it's removed.

## Endpoints

Paths are under `/api/v1`. Rows link to the guide with the details.

| Endpoint | What it does |
|---|---|
| `GET /system` | Version, server ID, and whether setup is done (no sign-in needed) |
| `POST /auth/login`, `POST /auth/logout`, `GET /auth/me` | Sign in and out, and who you are, with your workspaces and role in each |
| `GET /auth/oidc/start`, `GET /auth/oidc/callback` | Sign in with the identity provider; see [Sign-in](sign-in.md) |
| `GET`, `PUT /settings/sign-in`, `POST /settings/sign-in/test` | The identity provider and password settings (server admins) |
| `POST /auth/password` | Change your password: `{"current_password", "new_password"}`; signed-in sessions only |
| `GET /me/tokens`, `POST /me/tokens`, `DELETE /me/tokens/{id}` | List, create (the value is returned once) and revoke your API tokens; signed-in sessions only |
| `GET /users`, `POST /users`, `PUT`, `DELETE /users/{name}`, `POST /users/{name}/reset-password` | Manage accounts and server admins (server admins, sessions only); see [Users and roles](users.md#api) |
| `GET /tokens`, `DELETE /tokens/{id}` | Everyone's API tokens (server admins, sessions only) |
| `GET`, `POST /workspaces`, `GET`, `PUT`, `DELETE /workspaces/{slug}` | Workspaces; members under `/workspaces/{slug}/members`. See [Workspaces](workspaces.md#api) |
| `GET`, `POST /workspaces/{slug}/export`, `POST /workspaces/{slug}/import`, `POST /workspace-archives` | A workspace as one file: get its archive (its Admins; with the vault's values under a passphrase, server admins signed in), import one into a workspace, or make a new workspace from one (server admins). `?check=true` says what would happen and changes nothing; without it, the archive goes in whole or not at all. See [Workspace archives](workspace-archives.md#api) |
| `GET /audit?q=&action=&actor=&workspace=&before=&limit=` | The audit log, newest first (server admins); `next` continues it. `GET /workspaces/{slug}/audit` for a workspace's Admins. See [Audit log](audit.md) |
| `GET /runbooks`, `POST /runbooks` | List and create runbooks |
| `GET`, `PUT`, `DELETE /runbooks/{id}` | Read, replace and delete a runbook. `enabled: false` turns it off; `one_at_a_time: true` refuses a start while a run of it is still going ([both](runbooks.md#on-and-off-and-one-run-at-a-time)). `slug` is the runbook's [slug](runbook-files.md#the-slug-how-a-file-finds-its-runbook): left out, it comes from the name, or stays as it is |
| `GET /runbooks/{id}/export`, `GET /runbooks/export` | A runbook, or every runbook of the workspace, as a YAML [file](runbook-files.md) |
| `GET /runbook-templates`, `GET /runbook-templates/{id}` | The [runbook templates](templates.md#api) from the signed catalog, and one of them as a runbook `POST /runbooks` takes (Editors) |
| `POST /runbooks/import` | Import runbook files (Editors): `?check=true` says what would happen and changes nothing; without it, either every runbook goes in or none does. See [Runbooks as files](runbook-files.md#import-from-a-script-or-a-pipeline) |
| `GET /workspaces/{slug}/git`, `PUT`, `DELETE /workspaces/{slug}/git/settings`, `POST /workspaces/{slug}/git/fetch`, `GET /workspaces/{slug}/git/changes`, `POST /workspaces/{slug}/git/apply` | Take a workspace's runbooks from a Git repository: connect it (Admins), fetch, see what a commit would change and apply it (Editors). See [Git sync](git-sync.md#api) |
| `GET /runbooks/{id}/schedules` | Each schedule's next times, last run and last error |
| `POST /schedules/preview` | The next times a cron expression fires in a time zone: `{"cron": "0 3 * * *", "timezone": "UTC"}` |
| `GET`, `POST /runbooks/{id}/webhooks` | List a runbook's webhooks with recent deliveries, and create one (the URL, and signing secret if any, are returned once) |
| `PUT`, `DELETE /webhooks/{id}` | Change and delete a webhook; turning signing on returns a new secret once |
| `POST /webhooks/{id}/rotate` | Give a webhook a new URL; the old one stops working |
| `POST /hooks/{token}` | Called by other systems: start a run from a JSON body (no sign-in; see [Webhooks](runbooks.md#webhooks)) |
| `GET`, `PUT`, `DELETE /settings/email` | Email (SMTP) settings: `{"smtp_host", "smtp_port", "security", "username", "password_secret", "from"}`, where `password_secret` names a shared secret, like `shared/smtp/SMTP_PASSWORD`. Read-only when set in the config file |
| `GET /notifications/settings` | Whether email is set up, where (`config`, `settings` or `off`), and the sender |
| `POST /notifications/test` | Send a test message: `{"webhook": "https://...", "headers": [...], "auth": {...}, "body": "..."}`, `{"email": ["a@example.com"]}`, or `{"plugin": {...}, "inputs": {...}}`; a plugin's answer has its `message` |
| `GET /runs/{id}/notifications` | The notifications sent about a run and whether each got through |
| `POST /runbooks/{id}/runs` | Start a run; body `{"inputs": {...}}` when the runbook has inputs. `409` when the runbook is off, or runs one at a time and a run is still going |
| `POST /runbooks/{id}/files?name=<file name>` | Send a file for one of the runbook's [file inputs](runbooks.md#file-inputs): the body is the file. Answers `201` with the `id` to give as the input's value. `413` when it is too large, `409` when the runbook has no file input |
| `POST /runs/adhoc` | Run a command now, without a runbook (Editors): `{"command": "df -h /", "targets": {"filter": "tags:web"}}`. See [Run a command](commands.md#api) |
| `GET /runs`, `GET /runs/{id}` | List runs, newest first, filtered by `runbook_id`, `status`, `trigger`, `user`, `host`, `since`, `until`, `q` and paged with `before`; read one. See [Run history](history.md#api) |
| `GET /runs/stats` | Counts, success rate, durations and runs per day for the same filters |
| `DELETE /runs/{id}`, `POST /runs/delete` | Delete a finished run (Editors), or many (Admins) |
| `GET`, `PUT`, `DELETE /settings/output-storage`, `POST /settings/output-storage/test` | Where ended runs' output is kept, and an S3-compatible bucket (server admins); see [Output storage](output-storage.md) |
| `GET /pause`, `GET`, `POST /system/pause`, `POST /system/resume`, `GET`, `POST /workspaces/{slug}/pause`, `POST /workspaces/{slug}/resume` | Pause and resume new runs, for the server (server admins) or a workspace (its Admins). While paused, a start answers `503`. See [Pause new runs](maintenance.md#api) |
| `GET /workspaces/{slug}/history`, `PUT /workspaces/{slug}/retention`, `GET`, `PUT /settings/retention` | Space used and how long runs are kept, per workspace (Admins) and the server default (server admins) |
| `GET /runs/{id}/logs` | Output lines, filtered by `step`, `host`, `stream`, `errors`, `q`, `quiet`, and paged with `after`, `before` or `tail`; see [Output](runbooks.md#reading-output-through-the-api) |
| `GET /runs/{id}/logs.txt` | The same lines as a text file (`raw=true` for the text alone) |
| `GET /runs/{id}/events` | Live run updates and output as Server-Sent Events |
| `POST /runs/{id}/cancel` | Cancel a queued or running run |
| `POST /runs/{id}/retry` | Run again on the hosts that didn't finish; body `{"inputs": {...}}` for secret inputs |
| `POST /runs/{id}/approve`, `POST /runs/{id}/reject` | Answer an [approval step](runbooks.md#wait-for-approval), with `{"comment": "..."}`; signed-in people only, not API tokens |
| `GET /secrets`, `POST /secrets` | List secrets (never values), with the shared ones the workspace can use, and add one |
| `PUT`, `DELETE /secrets/{name}` | Replace a value, edit or move a secret, and delete one; `{name}` is the full name, like `prod/db/DB_PASSWORD` |
| `GET`, `POST /shared-secrets`, `PUT`, `DELETE /shared-secrets/{name}` | Shared secrets and who they're shared with (server admins); see [Vault](vault.md#api) |
| `GET /hosts?filter=` | List hosts, starting with the OpSkills server itself, with those inventory sources list, or the hosts a filter matches |
| `PUT`, `DELETE /hosts/{id}` | Rename, tag or set attributes on a host, and remove one (Admin in all its workspaces) |
| `PUT`, `DELETE /hosts/{id}/workspaces/{slug}` | Share a host with another workspace, or take it out of one |
| `POST /hosts/enrollment-tokens` | Create a one-time enrollment token |
| `GET`, `POST /inventory/sources`, `GET`, `PUT`, `DELETE /inventory/sources/{id}` | Inventory sources (Admin; program sources need a server admin); see [Inventory](inventory.md#api) |
| `POST /inventory/sources/{id}/refresh` | Refresh a source now; `{"accept_empty": true}` takes an empty list |
| `PUT /workspaces/{slug}/tag-rules` | Replace the workspace's tag rules |
| `POST /hosts/{id}/ssh/test`, `GET /hosts/{id}/ssh/keys`, `POST /hosts/{id}/ssh/accept` | Hosts over SSH: test the connection, see and accept host keys (Admin); see [Hosts over SSH](ssh.md#api) |
| `GET /plugins`, `POST /plugins/install`, `POST /plugins/upload`, `DELETE /plugins/{name}` | Plugins and the official catalog (server admins); `GET /plugins/available` for a workspace's Admins; `GET /plugins/steps` and `GET /plugins/notifications`, the steps and notifications plugins provide, for anyone who can read runbooks. See [Plugins](plugins.md#api) |
| `GET`, `POST /connections`, `GET`, `PUT`, `DELETE /connections/{name}`, `POST /connections/{name}/check` | A workspace's plugin connections: anyone in it reads them, its Admins change and check them. See [Plugins](plugins.md#connections) |
| `GET /hosts/packages` | Agent packages for this version |

A few paths are at the server's root, not under `/api/v1`, and need no sign-in:

| Path | What it does |
|---|---|
| `GET /downloads/{file}` | Download an agent package |
| `GET /install-agent.sh` | One-line agent installer for this version |
| `GET /healthz`, `GET /readyz` | Health probes |
| `GET /metrics` | Prometheus metrics, when turned on, with their own token; see [Metrics](metrics.md) |

Agents use their own endpoints under `/api/v1/agent/` with a per-host credential;
see [notes/02-architecture.md](../notes/02-architecture.md).
A plugin's step that reaches hosts calls `POST /api/v1/bridge/exec` with the token
OpSkills gives it while it runs; see [Plugins](plugins.md#your-own-plugins).
