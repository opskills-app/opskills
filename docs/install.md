# Install and run OpSkills

This guide walks through running OpSkills **v0.25.1** with Docker or with the
Debian package, running your first runbook, and everyday tasks: logs,
configuration, upgrades, backups and removal.

> **About the v0.25.1 preview.** You sign in, keep secrets in an encrypted vault ([Vault](vault.md)),
> write runbooks (with inputs, retries, file copies and calls to other runbooks)
> and run them, with output streaming live. Each step is a shell
> command that runs on the OpSkills server itself, or on Linux hosts you enroll
> with the OpSkills agent ([docs/hosts.md](hosts.md)). Runs can also start on a
> schedule, from a webhook or from scripts with an API token. Runs can notify people
> by email or webhook. Each team can have its own workspace, and each person their
> own user with a role in each ([Users and roles](users.md), [Workspaces](workspaces.md)).
> Hosts can also come from an inventory source, with attributes and tag rules
> ([Inventory](inventory.md)), and be reached over SSH ([Hosts over SSH](ssh.md)).
> Because runbooks run commands,
> the steps below keep OpSkills reachable from your own machine only.

**Choose one:**

- [Option A: Docker](#option-a-docker) for Mac, Windows or Linux, in about two minutes.
- [Option B: Debian or Ubuntu package](#option-b-debian-or-ubuntu-package) to run it as a system service on a Linux server.

## What you need

| | |
|---|---|
| **Server** | One Linux machine or container host, `amd64` or `arm64`. OpSkills is a single program with its database built in: no Java, no database server, nothing else to install. For the package: Debian 12 or newer, or Ubuntu 22.04 or newer |
| **Size** | Small: 1 CPU and 512 MB of memory run a team's runbooks. Steps that run on the server itself need whatever they use. Disk grows with run output; [retention](history.md#how-long-runs-are-kept) and [a bucket](output-storage.md) keep it in check |
| **Ports** | One, `8080` by default, for the web app, the API and agents. Hosts with the agent connect out to it, so they need no open ports. [Metrics](metrics.md) can have a port of their own |
| **Hosts** | Linux, `amd64` or `arm64`, with systemd, for the agent ([Hosts](hosts.md)). Or any machine with an SSH server ([Hosts over SSH](ssh.md)) |
| **Browser** | A current Chrome, Edge, Firefox or Safari |
| **Access** | The server doesn't need root; the package runs it as its own `opskills` user. The agent runs as root on its host, so steps can do what operations need |

To use OpSkills from other machines, give it HTTPS: see
[HTTPS behind a reverse proxy](#https-behind-a-reverse-proxy).

OpSkills is free software under the AGPL-3.0 and comes with **no warranty**: it is
provided "as is", and you run it at your own risk
([license terms](../README.md#license)).

---

## Option A: Docker

Works on any machine with Docker: Docker Desktop on macOS or Windows, or Docker
Engine on Linux. The image supports Intel/AMD (`amd64`) and ARM (`arm64`) and is
about 7 MB to download.

### Step 1. Check that Docker is running

```bash
docker version
```

You should see both a **Client** and a **Server** section. If the server part
fails, start Docker Desktop (or `sudo systemctl start docker` on Linux).

### Step 2. Download the image

```bash
docker pull opskills/opskills:0.25.1
```

### Step 3. Start OpSkills

```bash
docker run -d --name opskills \
  -p 127.0.0.1:8080:8080 \
  -v opskills-data:/var/lib/opskills \
  --restart unless-stopped \
  opskills/opskills:0.25.1
```

What each part does:

| Part | Meaning |
|---|---|
| `-d --name opskills` | Run in the background as a container named `opskills` |
| `-p 127.0.0.1:8080:8080` | Make it reachable at port 8080 **on this machine only** |
| `-v opskills-data:/var/lib/opskills` | Keep its data in a Docker volume, so it survives restarts and upgrades |
| `--restart unless-stopped` | Start it again after a reboot or a crash |

### Step 4. Save the admin password

```bash
docker logs opskills 2>&1 | grep 'Admin password'
```

`opskills` is the container's name from Step 3. If you named it differently, use that
name instead; `docker ps` lists your containers.

The password is printed **only on the first start**. You sign in with it, so
store it in your password manager.

### Step 5. Check that it's healthy

```bash
docker ps --filter name=opskills
```

After about 15 seconds the **STATUS** column shows `Up ... (healthy)`. You can
also ask it directly:

```bash
curl http://localhost:8080/healthz
```

which prints `ok`.

### Step 6. Sign in

Go to **http://localhost:8080** in your browser and sign in as `admin` with the
password from step 4. OpSkills asks you to choose your own password; after that the
generated one no longer works. Then [run your first runbook](#your-first-runbook),
and add your team under **Settings > Users** ([Users and roles](users.md)).

The image is based on Alpine Linux, so runbook steps can use the BusyBox tools it
includes (`df`, `free`, `ps`, `uptime`, `wget` and more).

### Using Docker Compose instead

The repository includes a ready-made [`compose.yaml`](../compose.yaml):

```bash
curl -LO https://raw.githubusercontent.com/opskills-app/opskills/main/compose.yaml
docker compose up -d
docker compose logs opskills | grep 'Admin password'
```

Then open http://localhost:8080. Stop it with `docker compose down` (your data
stays in the `opskills-data` volume; add `-v` to delete it too).

### Everyday Docker tasks

| Task | Command |
|---|---|
| Follow the logs | `docker logs -f opskills` |
| Stop / start | `docker stop opskills` / `docker start opskills` |
| Use a different port, for example 9000 | Recreate it with `-p 127.0.0.1:9000:8080` |
| Readable logs instead of JSON | Recreate it with `-e OPSKILLS_LOGS__FORMAT=pretty` |
| Show version and server ID | `curl http://localhost:8080/api/v1/system` |

**Upgrade to a newer version.** Your data lives in the volume, so you can replace
the container safely:

```bash
docker pull opskills/opskills:<new-version>
docker rm -f opskills
docker run -d --name opskills -p 127.0.0.1:8080:8080 \
  -v opskills-data:/var/lib/opskills --restart unless-stopped \
  opskills/opskills:<new-version>
```

The server keeps its ID and doesn't create a new password.

**Back up the data** (writes `opskills-data.tgz` to the current folder):

```bash
docker run --rm -v opskills-data:/data -v "$PWD":/backup \
  busybox tar czf /backup/opskills-data.tgz -C /data .
```

**Remove OpSkills completely:**

```bash
docker rm -f opskills
docker volume rm opskills-data
```

---

## Option B: Debian or Ubuntu package

For servers running Debian 12 or newer, or Ubuntu 22.04 or newer, with systemd.
The package installs OpSkills as a sandboxed system service that runs as its own
`opskills` user.

### Step 1. Find your architecture

```bash
dpkg --print-architecture
```

This prints `amd64` (Intel/AMD) or `arm64` (ARM). The commands below use
`amd64`; replace it with `arm64` if that's what you got.

### Step 2. Download the package and its checksums

```bash
curl -LO https://github.com/opskills-app/opskills/releases/download/v0.25.1/opskills_0.25.1_amd64.deb
curl -LO https://github.com/opskills-app/opskills/releases/download/v0.25.1/SHA256SUMS
```

### Step 3. Verify the download

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

You should see `opskills_0.25.1_amd64.deb: OK`. If it says `FAILED`, delete the
file and download it again.

### Step 4. Install

```bash
sudo apt install ./opskills_0.25.1_amd64.deb
```

The `./` matters: it tells apt to install this file rather than search online.
The service is enabled to start at boot, but isn't started yet.

### Step 5. Start the service

```bash
sudo systemctl start opskills
systemctl status opskills
```

Look for `Active: active (running)`. Press `q` to leave the status view.

### Step 6. Save the admin password

```bash
sudo journalctl -u opskills | grep 'Admin password'
```

It's printed **only on the first start**. You sign in with it, so store it in
your password manager.

### Step 7. Sign in

On the server itself, open **http://localhost:8080** and sign in as `admin` with
the password from step 6, then choose your own password.

To open it from your laptop while it stays private to the server, use an SSH
tunnel:

```bash
ssh -L 8080:localhost:8080 you@your-server
```

Leave that session open and go to **http://localhost:8080** on your laptop.
Then [run your first runbook](#your-first-runbook).

Runbook steps run as the `opskills` system user inside the service's sandbox. They
can read most of the system and write only to their own temporary folder, so they
can't change system files or restart services.

### Everyday service tasks

| Task | Command |
|---|---|
| Follow the logs | `sudo journalctl -u opskills -f` |
| Stop / start / restart | `sudo systemctl stop opskills` (or `start`, `restart`) |
| Show the effective settings | `sudo opskills config --config /etc/opskills/opskills.toml` |
| Show version and server ID | `curl http://localhost:8080/api/v1/system` |

**Change settings.** Edit `/etc/opskills/opskills.toml`, then restart:

```bash
sudo nano /etc/opskills/opskills.toml
sudo systemctl restart opskills
```

For example, to accept connections from other hosts change `listen` to
`"0.0.0.0:8080"`. Until sign-in arrives, only do this on a trusted network or
behind a firewall.

**Upgrade.** Download the new `.deb` and install it the same way. Your config and
data are kept, and a running service restarts on the new version:

```bash
sudo apt install ./opskills_<new-version>_amd64.deb
```

**Back up the data:**

```bash
sudo tar czf opskills-backup.tgz -C /var/lib opskills
```

**Remove OpSkills.**

```bash
sudo apt remove opskills   # removes the program, keeps config and data
sudo apt purge opskills    # removes the program, config, data and the opskills user
```

---

## Your first runbook

1. Sign in, then select **New runbook** (top right or on the Overview page).
2. Choose an example, such as **Check disk space**, or type your own: a name, then
   one or more steps. Each step has a name and a shell command, for example
   `df -h`.
3. Select **Create runbook**. You land on the runbook's page.
4. Select **Run now**. The run page opens and streams each step's output as it
   runs. Select a step on the left to show only its output, or use **Find in
   output** to search.
5. When it finishes, the run shows **Succeeded** or **Failed** with each step's
   exit code. **Run again** starts a new run; past runs stay under **Runs**.

Good to know:

- Steps run in order. The first step that exits with a non-zero code stops the run
  and the remaining steps are skipped.
- Each step has a timeout, 10 minutes unless you change it in the runbook. A step
  still running at its timeout is stopped and the run fails.
- **Cancel run** stops the current step, including any processes it started.
- Each run gets a fresh temporary folder as its working directory. Steps can read
  `$OPSKILLS_RUN_ID` and `$OPSKILLS_STEP`.
- New runbooks run on the OpSkills server. To run on other machines, add them on
  the **Hosts** page and pick them under **Run on**; see
  [Hosts and the OpSkills agent](hosts.md).

### Using a secret

1. Open **Vault** and select **Add secret**. Give it a name such as `DB_PASSWORD`,
   choose its kind, and paste the value. After saving, the value can't be viewed
   again.
2. Edit the runbook and select `DB_PASSWORD` under **Secrets**.
3. Use it in a step, in double quotes: `pg_dump --password="$DB_PASSWORD" ...`.

The value is available only to runbooks that list it. If it appears in a run's
output, it shows as `••••••`. To rotate it, select **Replace value** in the vault;
runs that start afterwards use the new value. A secret that a runbook still uses
can't be deleted.

---

## Configuration reference

Settings live in one TOML file (`/etc/opskills/opskills.toml` for the package).
Any setting can be overridden with an environment variable named
`OPSKILLS_<SECTION>__<KEY>`, which is the usual way to configure the container.

| Setting | Environment variable | Default |
|---|---|---|
| `server.listen` | `OPSKILLS_SERVER__LISTEN` | `0.0.0.0:8080` in the container, `127.0.0.1:8080` in the package |
| `server.public_url` | `OPSKILLS_SERVER__PUBLIC_URL` | not set |
| `data.dir` | `OPSKILLS_DATA__DIR` | `/var/lib/opskills` |
| `logs.format` | `OPSKILLS_LOGS__FORMAT` | `json` (or `pretty`) |
| `logs.level` | `OPSKILLS_LOGS__LEVEL` | `info` |
| `auth.session_hours` | `OPSKILLS_AUTH__SESSION_HOURS` | `8` (how long a sign-in lasts) |
| `runs.max_concurrent` | `OPSKILLS_RUNS__MAX_CONCURRENT` | `4` (runs at the same time; others wait) |
| `audit.retention_days` | `OPSKILLS_AUDIT__RETENTION_DAYS` | `90` (days of [audit log](audit.md) to keep, 1 to 90) |
| `hosts.packages_dir` | `OPSKILLS_HOSTS__PACKAGES_DIR` | `/usr/share/opskills/packages` (agent packages offered for download) |
| `email.smtp_host` | `OPSKILLS_EMAIL__SMTP_HOST` | not set (email notifications off) |
| `email.smtp_port` | `OPSKILLS_EMAIL__SMTP_PORT` | `587` |
| `email.security` | `OPSKILLS_EMAIL__SECURITY` | `starttls` (or `tls`, or `none` for a relay on your own network) |
| `email.username`, `email.password` | `OPSKILLS_EMAIL__USERNAME`, `OPSKILLS_EMAIL__PASSWORD` | not set (no sign-in) |
| `email.from` | `OPSKILLS_EMAIL__FROM` | not set; required with `smtp_host`, like `OpSkills <opskills@example.com>` |
| `ssh.connect_timeout_seconds` | `OPSKILLS_SSH__CONNECT_TIMEOUT_SECONDS` | `15` (for [hosts over SSH](ssh.md); also `ssh.client`, `ssh.keyscan`) |
| `plugins.catalog_url` | `OPSKILLS_PLUGINS__CATALOG_URL` | the official [plugin](plugins.md) catalog |
| `plugins.catalog_key` | `OPSKILLS_PLUGINS__CATALOG_KEY` | the official catalog's public key |
| `plugins.dir` | `OPSKILLS_PLUGINS__DIR` | not set (a folder of hand-managed plugins) |
| `metrics.enabled`, `metrics.token` | `OPSKILLS_METRICS__ENABLED`, `OPSKILLS_METRICS__TOKEN` | off; when on, a scrape token is required (see [Metrics](metrics.md)) |
| `metrics.listen` | `OPSKILLS_METRICS__LISTEN` | not set (`/metrics` on `server.listen`); an address of its own, like `127.0.0.1:9101` |

The data directory holds these files, each readable only by the server:
`server-id`, `master.key` (the vault's encryption key), `admin.hash` (the admin
password, stored as an Argon2id hash), `opskills.redb` (runbooks, runs, the output of
runs still going, sessions, hosts and the encrypted vault) and `output/` (ended runs'
output, one compressed file per run, unless it goes to a bucket: see
[Output storage](output-storage.md)). Back up the whole directory: without
`master.key`, vault secrets can't be decrypted.

### Sending email

Email notifications go through an SMTP server you already use: your mail
provider's, a relay, or the SMTP endpoint of a service like Amazon SES, SendGrid,
Mailgun or Postmark.

The easy way is **Settings > Email** in OpSkills: enter the server, port, security
and sender, and pick the password from the vault (add it there first, for example
as `SMTP_PASSWORD`; the settings only store its name). **Send a test** checks it.

Or set it in the config file, which takes priority over the Settings page (the
page then shows it read-only). Add an `[email]` section:

```toml
[email]
smtp_host = "smtp.example.com"
smtp_port = 587
security = "starttls"
username = "opskills@example.com"
password = "app-password"
from = "OpSkills <opskills@example.com>"
```

Or, with Docker, the matching environment variables:

```bash
-e OPSKILLS_EMAIL__SMTP_HOST=smtp.example.com \
-e OPSKILLS_EMAIL__USERNAME=opskills@example.com \
-e OPSKILLS_EMAIL__PASSWORD=app-password \
-e OPSKILLS_EMAIL__FROM='OpSkills <opskills@example.com>'
```

Use `security = "tls"` with port 465. `opskills config` shows the settings without
the password. The package's config file can be read only by root and the `opskills`
user; runbook steps on the server run as that user, so anyone who can edit runbooks
could read the password, as they could the vault key. Either way, give OpSkills its
own mailbox or app password. After changing the config file, restart OpSkills.

## HTTPS behind a reverse proxy

OpSkills speaks plain HTTP and is meant to sit behind a proxy that adds HTTPS when
other machines use it. Three things matter:

1. Set `server.public_url` to the address people and hosts use, like
   `https://opskills.example.com`. The session cookie is then marked `Secure`, and the
   commands and links OpSkills shows (agent install, webhooks, notifications, sign-in
   with your identity provider) use that address.
2. Keep OpSkills itself on `127.0.0.1` (the package's default) or on a private network,
   so the proxy is the only way in.
3. Don't let the proxy buffer or cut long requests: a run's live output is a stream,
   and agents hold a request open for up to 25 seconds while they wait for work.

**Caddy** gets and renews the certificate by itself:

```
opskills.example.com {
	reverse_proxy 127.0.0.1:8080
}
```

**nginx**, with your own certificate:

```nginx
server {
    listen 443 ssl;
    server_name opskills.example.com;
    ssl_certificate     /etc/ssl/opskills/fullchain.pem;
    ssl_certificate_key /etc/ssl/opskills/privkey.pem;

    client_max_body_size 100m;          # plugin uploads

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_set_header Host $host;
        proxy_http_version 1.1;
        proxy_buffering off;            # live output is a stream
        proxy_read_timeout 300s;        # agents wait up to 25 seconds for work
    }
}
```

Both were tested with sign-in, a run's live output arriving line by line, and an
agent's waiting request. Agents and the identity provider check the certificate, so
it must be one they trust: a public one, or your own authority installed on the hosts.

OpSkills already sends the headers that stop other sites from framing its pages or
loading anything into them, and marks API answers as not to be stored. Add
`Strict-Transport-Security` at the proxy once HTTPS works.

## Troubleshooting

**Port 8080 is already in use.** Pick another port: `-p 127.0.0.1:9000:8080` for
Docker, or `listen = "127.0.0.1:9000"` in the config file for the package.

**The password command prints nothing.**
- The name after `docker logs` must be your container's name. `docker ps` lists them;
  with a wrong name, `docker logs` says `No such container`.
- The password is printed only when the data folder or volume is new. If you started
  with a volume from an earlier install, sign in with the password you saved then, or
  reset it as below.

**I forgot my password.** Ask an admin to reset it under **Settings > Users**.

**I lost the admin password.** If no other admin can reset it, delete `admin.hash`
and restart. A new password is printed once, the user `admin` gets it with the Admin
role (and must choose their own at sign-in), and everyone who was signed in is signed
out.

- Docker:
  ```bash
  docker run --rm -v opskills-data:/data busybox rm /data/admin.hash
  docker restart opskills
  docker logs opskills 2>&1 | grep 'Admin password' | tail -1
  ```
- Package:
  ```bash
  sudo systemctl stop opskills
  sudo rm /var/lib/opskills/admin.hash
  sudo systemctl start opskills
  sudo journalctl -u opskills | grep 'Admin password' | tail -1
  ```

**The service won't start.** Check the reason with
`sudo journalctl -u opskills -n 50`. A typo in the config file is reported with the
exact setting, and `sudo opskills config --config /etc/opskills/opskills.toml`
checks the file without starting the server.

**A step fails with `command not found` (exit code 127).** The command isn't
installed where OpSkills runs. In the container, only BusyBox tools are available.
On a server, install the package that provides it (for example `procps` for
`uptime`, `free` and `ps`).

**A step fails with `Permission denied`.** Steps run as the `opskills` user, with
that user's permissions. The Debian service also blocks writes outside its own
folders. Running commands as other users or on other hosts comes in a later
release.

**I can't sign in.** Check that the username is `admin` and paste the password
exactly as printed. After several wrong attempts each try is slowed down by a few
seconds.

**The container shows `unhealthy`.** Read `docker logs opskills`. If you set
`OPSKILLS_SERVER__LISTEN`, keep the address `0.0.0.0` inside the container and
limit access with the `-p 127.0.0.1:...` mapping instead.
