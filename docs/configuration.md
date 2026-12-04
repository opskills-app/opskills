# Configuration

OpSkills runs without any configuration. When you do need to change something, there are
two ways, and they can be mixed:

- **The config file**: one TOML file, `/etc/opskills/opskills.toml` (the Debian package
  installs it). Pass another path with `--config` or `OPSKILLS_CONFIG`.
- **Environment variables**: any setting can be overridden with a variable named
  `OPSKILLS_<SECTION>__<KEY>`, which is the usual way to configure the container. For
  example, `server.public_url` is `OPSKILLS_SERVER__PUBLIC_URL`.

```toml
# /etc/opskills/opskills.toml
[server]
public_url = "https://opskills.example.com"

[runs]
max_concurrent = 8
```

```bash
# The same, for the container
docker run -d --name opskills \
  -e OPSKILLS_SERVER__PUBLIC_URL=https://opskills.example.com \
  -e OPSKILLS_RUNS__MAX_CONCURRENT=8 \
  ...
```

Restart OpSkills after a change. `opskills config` checks the settings and prints the
ones in effect, without passwords or tokens.

## Settings

### Server and data

| Setting | Environment variable | Default |
|---|---|---|
| `server.listen` | `OPSKILLS_SERVER__LISTEN` | `0.0.0.0:8080` in the container, `127.0.0.1:8080` in the package |
| `server.public_url` | `OPSKILLS_SERVER__PUBLIC_URL` | not set |
| `data.dir` | `OPSKILLS_DATA__DIR` | `/var/lib/opskills` |
| `logs.format` | `OPSKILLS_LOGS__FORMAT` | `json` (or `pretty`) |
| `logs.level` | `OPSKILLS_LOGS__LEVEL` | `info` (a level, or a filter like `opskills=debug,info`) |

Set `server.public_url` to the address people and hosts use to reach the server. The
Hosts page puts it in the enrollment commands, webhook URLs and the sign-in redirect URL
use it, and an `https://` address marks the session cookie `Secure`. See
[HTTPS behind a reverse proxy](install.md#https-behind-a-reverse-proxy).

### Sign-in, runs and the audit log

| Setting | Environment variable | Default |
|---|---|---|
| `auth.session_hours` | `OPSKILLS_AUTH__SESSION_HOURS` | `8` (how long a sign-in lasts) |
| `runs.max_concurrent` | `OPSKILLS_RUNS__MAX_CONCURRENT` | `4` (runs at the same time; others wait in the queue) |
| `runs.max_file_mb` | `OPSKILLS_RUNS__MAX_FILE_MB` | `32` (the largest [file a run can be given](runbooks.md#file-inputs), in megabytes; 1 to 32) |
| `runs.stop_wait_seconds` | `OPSKILLS_RUNS__STOP_WAIT_SECONDS` | `0` (on a stop, [wait this long](maintenance.md#let-the-server-wait-when-it-stops) for the runs that are going; up to 86400) |
| `audit.retention_days` | `OPSKILLS_AUDIT__RETENTION_DAYS` | `90` (days of [audit log](audit.md) to keep, 1 to 90) |

### Hosts

| Setting | Environment variable | Default |
|---|---|---|
| `hosts.packages_dir` | `OPSKILLS_HOSTS__PACKAGES_DIR` | `/usr/share/opskills/packages` |
| `ssh.client` | `OPSKILLS_SSH__CLIENT` | `ssh` (the client for [hosts over SSH](ssh.md)) |
| `ssh.keyscan` | `OPSKILLS_SSH__KEYSCAN` | `ssh-keyscan` (fetches host keys) |
| `ssh.connect_timeout_seconds` | `OPSKILLS_SSH__CONNECT_TIMEOUT_SECONDS` | `15` |
| `git.client` | `OPSKILLS_GIT__CLIENT` | `git` (the program that fetches a workspace's runbooks, for [Git sync](git-sync.md)) |
| `git.timeout_seconds` | `OPSKILLS_GIT__TIMEOUT_SECONDS` | `120` (how long one fetch may take) |
| `git.ca_file` | `OPSKILLS_GIT__CA_FILE` | The system's authorities (a file of certificate authorities for `https://` repositories) |
| `git.allow_local` | `OPSKILLS_GIT__ALLOW_LOCAL` | `false` (`true` allows repositories on the server's own disk) |

The agent packages offered on the Hosts page come from `hosts.packages_dir` when they're
there (the container image includes them), and otherwise from the GitHub release of the
same version.

### Email

| Setting | Environment variable | Default |
|---|---|---|
| `email.smtp_host` | `OPSKILLS_EMAIL__SMTP_HOST` | not set (email notifications off) |
| `email.smtp_port` | `OPSKILLS_EMAIL__SMTP_PORT` | `587` |
| `email.security` | `OPSKILLS_EMAIL__SECURITY` | `starttls` (or `tls`, or `none` for a relay on your own network) |
| `email.username`, `email.password` | `OPSKILLS_EMAIL__USERNAME`, `OPSKILLS_EMAIL__PASSWORD` | not set (no sign-in) |
| `email.from` | `OPSKILLS_EMAIL__FROM` | not set; required with `smtp_host`, like `OpSkills <opskills@example.com>` |

Email can also be set up in the web app, under **Settings > Server > Email**; the config file
wins when both are set. See [Sending email](install.md#sending-email).

### Plugins

| Setting | Environment variable | Default |
|---|---|---|
| `plugins.catalog_url` | `OPSKILLS_PLUGINS__CATALOG_URL` | the official catalog of [plugins](plugins.md) and [runbook templates](templates.md) |
| `plugins.catalog_key` | `OPSKILLS_PLUGINS__CATALOG_KEY` | the official catalog's public key |
| `plugins.dir` | `OPSKILLS_PLUGINS__DIR` | not set (a folder of hand-managed plugins) |

### Isolation

| Setting | Environment variable | Default |
|---|---|---|
| `isolation.mode` | `OPSKILLS_ISOLATION__MODE` | `auto` |

What the server starts for a workspace (steps and commands on the server, plugin steps,
and notifications, inventory sources and connection checks from plugins) is walled off
from the server's data with Linux's Landlock: it can't open the data directory or the
config file, or trace or signal the server. `auto` uses the wall where the kernel has
it (Linux 5.13 or later with Landlock turned on, as in most current distributions and
Docker hosts) and warns in the log and in **Settings > Server > Workspaces** where it
doesn't; `required` refuses to start those processes without it; `off` never uses it.
Inside the wall, set-user-ID programs such as `sudo` don't raise a process's rights,
and when the system's temporary folder holds the data directory, `TMPDIR` points to the
process's own work folder. See [What runs on the server](security.md#what-runs-on-the-server).

### Metrics

| Setting | Environment variable | Default |
|---|---|---|
| `metrics.enabled` | `OPSKILLS_METRICS__ENABLED` | `false` |
| `metrics.token` | `OPSKILLS_METRICS__TOKEN` | not set; required when metrics are on, at least 16 characters |
| `metrics.listen` | `OPSKILLS_METRICS__LISTEN` | not set (`/metrics` on `server.listen`); an address of its own, like `127.0.0.1:9101` |
| `metrics.runbook_labels` | `OPSKILLS_METRICS__RUNBOOK_LABELS` | `false`; also count runs per runbook, by name |

See [Metrics](metrics.md).

## Settings in the web app

Some things are set in the web app instead, by a server admin under **Settings**, and
kept with the server's data:

| What | Where | Address | Guide |
|---|---|---|---|
| Sign-in with your identity provider | Settings > Users and sign-in > Sign-in | `/#/settings/access/sign-in` | [Sign-in](sign-in.md) |
| Users | Settings > Users and sign-in > Users | `/#/settings/access/users` | [Users and roles](users.md) |
| Workspaces | Settings > Server > Workspaces | `/#/settings/server/workspaces` | [Workspaces](workspaces.md) |
| Email | Settings > Server > Email | `/#/settings/server/email` | [Sending email](install.md#sending-email) |
| How long runs are kept | Settings > Server > Run history default, and Settings > Workspace > Run history | `/#/settings/server/run-history-default` | [Run history](history.md) |
| Pausing new runs | Settings > Server > Maintenance | `/#/settings/server/maintenance` | [Pause new runs](maintenance.md) |
| Where ended runs' output goes | Settings > Server > Output storage | `/#/settings/server/output-storage` | [Output storage](output-storage.md) |
| Plugins | Settings > Plugins | `/#/settings/plugins` | [Plugins](plugins.md) |
| A workspace's plugin connections (its Admins) | Settings > Workspace > Connections | `/#/settings/workspace/connections` | [Plugins](plugins.md#connections) |

### Finding a setting

From 0.40.0 the Settings page is in groups, with a tab for each:

| Tab | What it holds | Who sees it |
|---|---|---|
| **Account** | Your password, your API tokens | Everyone |
| **Workspace** | The workspace's name, pausing it, runbooks from Git, its run history, its archive | Everyone; most cards are for the workspace's Admins |
| **Members** | Who is in the workspace, and what each role can do | Everyone |
| **Server** | Maintenance, workspaces, email, the run history default, output storage | Server admins |
| **Users and sign-in** | Users, everyone's API tokens, sign-in with an identity provider | Server admins |
| **Plugins** | Installed plugins and the catalog | Server admins |

**All** shows every group, each under its name.

- **Search.** The field under the tabs looks through every group, by a setting's name
  and by words it goes by: `smtp` finds Email, `sso` finds Sign-in, `new workspace`
  finds Workspaces.
- **A link to each card.** Every card has an address of its own, like
  `https://opskills.example.com/#/settings/server/email`, and each tab has one too
  (`/#/settings/server`). The link icon beside a card's title opens that address and
  copies it, to send to someone or to keep as a bookmark. Someone who isn't allowed to
  see the card gets the settings they do have.
- **The command palette** (Ctrl+K, or Cmd+K on a Mac) lists the settings as
  **Settings > Server > Email** and so on, and finds them by the same words.

## The data directory

The data directory (`data.dir`) holds these files, each readable only by the server:

| File | What it is |
|---|---|
| `server-id` | The server's unique ID |
| `master.key` | The vault's 256-bit encryption key |
| `admin.hash` | The admin password, stored as an Argon2id hash |
| `opskills.redb` | The database: runbooks, runs, the output of runs still going, sessions, hosts and the encrypted vault |
| `output/` | Ended runs' output, one compressed file per run, unless it goes to a bucket (see [Output storage](output-storage.md)) |
| `plugins/` | Plugins installed from **Settings > Plugins** |
| `work/` | Temporary folders of the runs going now |

Back up the whole directory: without `master.key`, vault secrets can't be decrypted.

## Health checks

- `opskills healthcheck` exits 0 when the local server is healthy. The container image
  uses it as its health check.
- HTTP probes are at `/healthz` and `/readyz`.
