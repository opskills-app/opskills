# OpSkills documentation

The reference for running and using OpSkills. Each file covers one subject, with its
API where there is one.

- New here? Read [Install and run OpSkills](install.md), then
  [Writing runbooks](runbooks.md).
- Prefer to follow along with screenshots? The
  [guides on the website](https://opskills.app/guides/) go through the same subjects
  step by step.
- Upgrading? Each version's notes, with any breaking changes, are in
  [releases/](releases/).

## Contents

### Install and configure

| Document | What it covers |
|---|---|
| [Install and run OpSkills](install.md) | Running it with Docker or the Debian package, your first runbook, upgrades, backups, sending email, HTTPS behind a reverse proxy, troubleshooting |
| [Configuration](configuration.md) | Every setting, as a config file key and as an environment variable; what is set in the web app instead; the data directory; health checks |

### Runbooks and runs

| Document | What it covers |
|---|---|
| [Writing runbooks](runbooks.md) | Step types (command, copy a file, call a runbook, HTTP request, approval), inputs, values in commands, step outputs, what a failed step does, a limit for the whole run, schedules, webhooks, notifications, rollouts over several hosts, output |
| [Runbook templates](templates.md) | Starting a runbook from a template: what a template is, what the templates need on a host, where they come from and how they are checked, servers without internet access |
| [Run a command without a runbook](commands.md) | One command, once, on the hosts you choose; who may do it; what is kept; saving it as a runbook |
| [Runbooks as files](runbook-files.md) | A runbook as a YAML file: slugs, exporting, importing as a check and then for real, what is and isn't in a file, the format, importing from a pipeline |
| [Git sync](git-sync.md) | A workspace's runbooks from a Git repository: who can run what, connecting, signing in with a token or an SSH key, reviewing and applying changes, removed files, the webhook address, troubleshooting |
| [Run history](history.md) | The Runs page: finding runs, statistics, deleting runs, how long runs are kept |
| [Output storage](output-storage.md) | Where the output of ended runs is kept: files in the data folder or an S3-compatible bucket; deleting output; backups |

### Hosts

| Document | What it covers |
|---|---|
| [Hosts and the OpSkills agent](hosts.md) | How the agent works, adding one host or many, running a runbook on hosts, online and offline, removing a host, troubleshooting |
| [Hosts over SSH](ssh.md) | Reaching machines without the agent: setup, pinned host keys, how a step runs, requirements, troubleshooting |
| [Inventory](inventory.md) | Hosts from a list, a URL, a program or a plugin; attributes; rules that tag hosts |
| [Plugins](plugins.md) | Installing a plugin, steps from plugins (like Ansible's) and how they reach hosts, how OpSkills trusts a plugin, servers without internet access, writing your own |

### People and access

| Document | What it covers |
|---|---|
| [Users and roles](users.md) | What each role can do, the first admin, adding people, passwords, API tokens |
| [Workspaces](workspaces.md) | A separate space per team: its runbooks, runs, vault, hosts and members; which workspaces may run on the OpSkills server |
| [Workspace archives](workspace-archives.md) | A workspace as one file: what is in it, taking it to another server or starting a new workspace from it, secrets by name or with their values under a passphrase, what an import does and never does, the files |
| [Sign-in with your identity provider](sign-in.md) | Single sign-on over OpenID Connect (Okta, Microsoft Entra ID, Google Workspace, Keycloak and others), who can sign in, what to do when it doesn't work |
| [Vault](vault.md) | Secrets for runbooks: names and folders, using them in steps, shared secrets, who can do what, backups |
| [Audit log](audit.md) | What is recorded, who did it, finding entries, how long they are kept |

### Operate and integrate

| Document | What it covers |
|---|---|
| [Pause new runs, and stop the server safely](maintenance.md) | Pausing new runs for the server or one workspace, what a pause does, upgrading without losing runs, what a stop does to runs, letting the server wait when it stops |
| [Metrics](metrics.md) | Prometheus metrics: turning them on, scraping, what is measured, useful queries |
| [API](api.md) | Calling the HTTP API with a token, how API changes are handled, the list of endpoints |
| [Security](security.md) | The security model: what to decide before opening it to a network, signing in, roles, what runs on the server and the wall around it, the vault, hosts and agents, the web app |
| [Development](development.md) | The repository's layout, building the server and the web app from source, release builds, CI, pull requests |

### Release notes

[releases/](releases/) has one file per version, `v<version>.md`: what is new, what
changed, and the breaking changes, when there are any, to read before upgrading. The
same notes are on the [Releases page](https://github.com/opskills-app/opskills/releases),
with the downloads.

## Elsewhere in the repository

| File | What it is |
|---|---|
| [README.md](../README.md) | What OpSkills is, and a quick start |
| [SECURITY.md](../SECURITY.md) | How to report a vulnerability |
| [RELEASING.md](../RELEASING.md) | How a release is made |
| [CLA.md](../CLA.md) | The contributor license agreement |
| [deploy/](../deploy/) | Ready-made ways to install the agent on many hosts: a script over SSH, an Ansible playbook, cloud-init |
