# Plugins

Plugins add to OpSkills without a new OpSkills release. Each one is a small program that
runs on the OpSkills server. A plugin can provide:

- **Runbook steps**, like the **Ansible** plugin's "Run a playbook". See
  [Steps from plugins](#steps-from-plugins).
- **Inventory sources**, like **Amazon EC2**, which lists your EC2 instances as hosts.
  See [Inventory](inventory.md).
- **Notifications**, like a comment on an issue when a run fails. See
  [Notifications from plugins](#notifications-from-plugins).

A plugin that works with another service can also take its site and sign-in from a
**connection**, saved once for the workspace. See [Connections](#connections).

| Official plugin | Provides | |
|---|---|---|
| Ansible | Steps that run playbooks and modules on a runbook's hosts, through OpSkills' agents and SSH hosts; an inventory source for Ansible inventories | [Guide](https://github.com/opskills-app/plugins/tree/main/ansible) |
| Amazon EC2 | An inventory source for EC2 instances | [Guide](https://github.com/opskills-app/plugins/tree/main/ec2) |
| Google Cloud | An inventory source for Compute Engine instances | [Guide](https://github.com/opskills-app/plugins/tree/main/gcp) |
| Azure | An inventory source for Azure virtual machines | [Guide](https://github.com/opskills-app/plugins/tree/main/azure) |
| Kubernetes | Steps that apply manifests, roll out, run jobs and drain nodes, talking to the cluster's API itself; an inventory source for a cluster's nodes | [Guide](https://github.com/opskills-app/plugins/tree/main/kubernetes) |

Official plugins live in their own repository,
[opskills-app/plugins](https://github.com/opskills-app/plugins), under the Apache-2.0
license, and are released on their own schedule.

## Install a plugin

**Settings > Plugins** (server admins) lists what's installed and the official plugins
you can add.

1. Select **Install** next to a plugin. OpSkills downloads the build for its platform
   (Linux amd64 or arm64), checks it, and installs it.
2. What it provides is there to use: Editors pick its steps in the runbook editor
   (**Plugin** in a step's type switch) and its notifications under a runbook's
   **Notifications** (**Plugin**), and Workspace Admins add its inventory sources under
   **Hosts > Inventory sources > Add source > Plugin**. Each form shows the plugin's own
   settings; secret settings are vault secrets.

When a newer version that runs on your OpSkills is out, the plugin shows **Update to**.
Sources use the new version from their next refresh, and steps from the next run that
reaches them. **Remove** works once no source and no runbook (with a step or a
notification) uses the plugin, and no workspace has a [connection](#connections) for it.

## Steps from plugins

A plugin's step is a step like any other: it has a name and an id, a timeout, retries
and "continue on error", its output is in the run with secrets hidden, and it can hand
values to later steps. What differs:

- **The plugin's program runs on the OpSkills server,** as the user OpSkills runs as,
  walled off from the server's data
  ([What runs on the server](security.md#what-runs-on-the-server)), whichever hosts the
  runbook targets; or on a host you pick, see
  [Running a plugin on a host](#running-a-plugin-on-a-host). In a workspace that
  [may not run on the server](workspaces.md#running-on-the-opskills-server), a plugin
  step must pick a host. It is run once for each
  host of the run, or, for
  steps made that way (Ansible's), **once for the hosts that go together**: all of the
  run's hosts when the rollout is "all at once", each batch when it runs in batches, one
  host at a time otherwise. In a run with such a step, "N at a time" means the hosts go
  in groups of N. A group's hosts meet at the step: it runs when each has reached it, or
  failed or was skipped before it.
- **Each host still has its own result.** Such a step tells OpSkills which hosts failed,
  so only those fail, and **Retry** runs it again for them alone. Its output is under
  the first host of the group, and each host of the group has its
  [outputs](runbooks.md#step-outputs).
- **Once for the whole run,** for steps made that way, like opening or closing a
  ticket: the step waits until every host has got there. The steps before it are done
  on every host first, as the rollout says (one at a time, in batches, with a canary);
  then it runs once, for all of the run's hosts; then the hosts go on with the steps
  after it, as the rollout says again. So "open the change, deploy, close the change"
  closes the change after the last host. The first host whose conditions hold runs it,
  and the others take its result and its outputs; their logs say where the output is.
  The step's retries are made by the host that runs it, and the others take how the
  last one went: if it failed, it isn't run again, and the hosts fail with it (or, when
  the rollout stops at a failed host, don't go on). When the rollout stops before the
  step, because a host failed, the step doesn't run.
- **Settings in place of a command.** Text settings can use the runbook's values
  (`{{ inputs.version }}`, `{{ host.name }}`, step outputs) and its secrets as
  `{{ secrets.NAME }}`; a step that runs once for several hosts, or for the run, can't use
  what each host has its own value of (`{{ host.* }}`, step outputs). It can use
  [shared values](runbooks.md#values-every-host-can-read), and the outputs of an earlier
  step that ran once for the whole run, which every host has the same: a step that
  closes a ticket can name `{{ steps.open.outputs.key }}` of the step that opened it. A
  secret setting is one of the
  runbook's secrets. The plugin sees only the secrets its settings name, not the
  runbook's others.
- **Reaching the hosts.** A plugin can ask OpSkills to run commands on the hosts for it
  (Ansible does): through the agent on enrolled hosts, as root; over SSH on the hosts
  OpSkills reaches that way, as the SSH user or as root with sudo, with the host keys it
  has pinned; on the server itself, as OpSkills' own user. The plugin gets no key or
  password. It can reach the hosts its step runs for and no others, only while the step
  runs. Turn on **Reach every host of the workspace** in the step to let it also reach
  the workspace's other hosts, for example so an Ansible task can be delegated to a load
  balancer. Enrolled hosts need an agent of 0.32.0 or later for this; an older one is
  named, with what to do.

### Running a plugin on a host

A step's **Run the plugin on** says where the plugin's program runs: the OpSkills server,
or one of the workspace's hosts with the agent. The hosts the step is *for* stay the
runbook's targets; this is only where the program itself runs. It is how Ansible runs
without installing Ansible on the OpSkills server: pick a host that has it.

- **OpSkills sends the plugin to that host** the first time, to `~/.opskills/plugins` of
  the agent's user (root), and finds it there afterwards; an updated plugin is sent
  again and replaces the old one. The host must be the same kind of machine as the
  OpSkills server (both amd64, or both arm64), since the plugin installed on the server
  is what gets sent, and its agent must be 0.33.0 or later. A run says so when either
  isn't the case.
- **The program runs there as a step would:** as root, through the agent, in a folder of
  its own that is removed afterwards, with its settings (and the secrets they name) in
  its environment. Paths in the settings are paths on that host.
- **A plugin that reaches hosts still does it through OpSkills.** From that host it calls
  the OpSkills server at the address the host's agent uses, with the step's token, so
  the host needs no way of its own to the other hosts.
- **Choosing a host gives no new power:** an Editor can already run commands as root on
  every host of the workspace.

In a runbook's file or the API, such a step reads (with `"on": "<host id>"` to run the
plugin on a host; in a file the host goes by its name):

```json
{"name": "Deploy", "plugin": {"name": "ansible", "step": "playbook",
  "settings": {"PLAYBOOK": "site.yml", "PROJECT_DIR": "/srv/ansible",
               "EXTRA_VARS": "version: \"{{ inputs.version }}\""},
  "all_hosts": false}}
```

Saving a runbook checks that the plugin is installed and has the step, and that the
settings fit. A run whose plugin has since been removed fails at that step and says so.

Installed plugins live in the data folder (`<data dir>/plugins`), so they stay through
upgrades of OpSkills and of its Docker image.

## Notifications from plugins

A runbook's [notifications](runbooks.md#notifications) go by email, to a webhook, or
through a plugin, which can do more than send a message: open an issue when a run
fails, comment on the one a run was for, close it when the run succeeds. In the editor,
under **Notifications**, pick **Plugin**, then the plugin's notification, its
[connection](#connections) (if the plugin has them) and its settings.

- **Settings can use the run's values.** Text settings take the placeholders a
  [custom webhook body](runbooks.md#notifications) takes, like `{{ run.status }}`,
  `{{ run.url }}`, `{{ run.inputs.ticket }}` and `{{ run.shared.NAME }}` (a value the
  run's steps shared), so an issue key can come from an input or from a step. A secret
  goes in one of the plugin's secret settings, and is one of the runbook's secrets.
- **It runs on the OpSkills server** when the run gets there: started, succeeded,
  failed, running long, or waiting for approval. The plugin's program has an empty
  folder of its own and 60 seconds; it doesn't hold up the run.
- **The run's page says how it went.** Each notification is listed with what the
  plugin said it did, like "Created ACME-123", or, when it failed, the reason it gave,
  with secret values hidden.
- **Nothing is tried twice.** Opening an issue twice is worse than not at all, so
  OpSkills doesn't repeat a plugin's notification that failed; the plugin retries what
  it knows is safe to retry.
- **Send a test** sends it for real, with example values and the event `test`; the
  runbook's input defaults stand in for its inputs.

In a runbook's file or the API, such a notification reads:

```json
{"on": ["failed"], "plugin": {"name": "acme-desk", "notify": "comment", "connection": "acme-desk-prod",
  "settings": {"ISSUE": "{{ run.inputs.ticket }}", "TEXT": "{{ text }}"}}}
```

Left out, `connection` is the plugin's default. Saving a runbook checks that the plugin
is installed and has the notification, that the settings fit, and that the workspace
has the connection.

## Connections

Some plugins work with another service, like a help desk or a ticket system: they need
its address and an account. Instead of repeating those in every step, a workspace saves
them once as a **connection**, under a name, and the plugin's steps and inventory
sources use it.

**Settings > Workspace > Connections** lists the workspace's connections. Its Admins add
them with **New connection**: the plugin, a name like `acme-desk` (lowercase letters,
digits and dashes), a description, and the plugin's connection settings. Secret settings
name a secret of the workspace's vault, or a shared one: the connection holds the name,
the vault keeps the value. **Check** runs the plugin's own check with the connection,
such as signing in, and shows what it said, with secret values hidden.

- **One default for each plugin.** A plugin's first connection in a workspace is its
  default. **Make default** moves the mark to another one.
- **Steps, notifications and sources pick one.** In the runbook editor and in a plugin
  source's form, **Connection** is "The default" or a connection by name. The default
  follows the workspace: make another connection the default, and the steps,
  notifications and sources that use the default work with it from their next use. One
  of the plugin's can't be saved while the workspace has no connection for it.
- **A name stays.** Steps, sources and [runbook files](runbook-files.md) use a
  connection's name, so it can't change. To rename one, add the new one, move what
  uses it, and remove the old one.
- **In use, it stays.** A connection that a runbook (in a step or a notification) or a
  source names, or that is the default for one that names none, can't be removed; the
  card says what uses each one.
  A vault secret a connection names can't be deleted, and a plugin with connections
  can't be removed.
- **Who:** anyone in the workspace sees its connections, with secrets by name only, so
  Editors can pick them; its Admins add, change, check and remove them. Each change is in
  the [audit log](audit.md).
- **Per workspace.** Each workspace has its own connections. A
  [workspace archive](workspace-archives.md) carries them, with secrets by name.

The plugin's program gets the connection's settings like its own, as
`OPSKILLS_CONFIG_<KEY>`, and the connection's name as `OPSKILLS_CONNECTION`; secret
values are hidden in the run's output. In a runbook file a step names its connection:

```yaml
steps:
  - name: Open a ticket
    plugin:
      name: acme-desk
      step: ticket
      connection: acme-desk-prod
      settings:
        SUMMARY: "Disk full on {{ host.name }}"
```

Left out, the step uses the plugin's default. An inventory source takes
`"connection": "acme-desk-prod"` the same way.

## How OpSkills trusts a plugin

A plugin runs on your server with the settings and secrets its sources give it, so
OpSkills only installs what it can check:

- **A signed catalog.** The official catalog lists every plugin version with its download
  and SHA-256. It is signed with the catalog key (Ed25519), whose public half is built
  into OpSkills; a catalog that isn't signed with it is refused.
- **Checked downloads.** A download must match the catalog's SHA-256 before anything is
  unpacked.
- **Safe unpacking.** Only regular files and folders, nothing outside the plugin's
  folder, no links, size limits.
- **Provenance.** Every release file also has a GitHub build attestation, for checking
  by hand: `gh attestation verify <file> --repo opskills-app/plugins`.
- **Who.** Only server admins install, update, upload or remove plugins, and each change
  is in the [audit log](audit.md) (`plugin.install`, `plugin.update`, `plugin.remove`).
- **What it can do.** A plugin's program runs as the user OpSkills runs as, on the
  OpSkills server. One whose steps reach hosts can run commands on the hosts of the runs
  it is used in, as root where the agent is. Editors already can, with a command step;
  a plugin is code someone else wrote doing it. Install the ones you trust.

## Servers without internet access

- **Upload.** Download the plugin's `.tar.gz` for your platform from its release, then
  **Settings > Plugins > Upload**. A file the official catalog lists (OpSkills checks its
  SHA-256 against the catalog, if it can reach it) installs as **Official**.
- **A folder.** Unpack plugins into a folder, one subfolder each, and set it as
  `plugins.dir` in the config. Those show as **Folder**: OpSkills uses them but doesn't
  update or remove them.
- **A mirror.** Host the catalog and its files yourself and set `plugins.catalog_url`.
  Keep the official signature (`catalog.json.sig`), or sign your own and set
  `plugins.catalog_key`.

The catalog also names the [runbook templates](templates.md), which need no installing:
they show under **Runbooks > Templates**.

## Your own plugins

A plugin is a folder with a manifest, `opskills-plugin.toml`, and an executable: for an
inventory source it prints a hosts document, for a step it does the step's work. The
[plugin format](https://github.com/opskills-app/plugins#how-plugins-work) describes
both, and [opskills-app/plugin-template](https://github.com/opskills-app/plugin-template)
is a starter in shell and Python.

Package it as a `.tar.gz` with the manifest at the top and upload it. OpSkills marks it
**Custom** and asks you to confirm, since it isn't in the signed catalog: install it
only if you trust where it came from.

An inventory source's program runs like a program source: an empty environment except
`PATH`, `HOME`, `LANG`, `TMPDIR`, the server variables its manifest's `env` allows (the
EC2 plugin allows `AWS_*`, for the server's own AWS identity), `OPSKILLS_WORKSPACE`,
`OPSKILLS_SOURCE` and one `OPSKILLS_CONFIG_<KEY>` per setting; 60 seconds and 4 MB of
output. Secret values are hidden in its errors.

A step's program runs in a folder of its run, with the same kind of environment plus the
run's own variables, and gets a JSON document on its input with the run, the step, its
hosts and its settings. `::output name=value` lines hand values on, and
`::host <id> failed <why>` lines say how single hosts fared. A step's `scope` in the
manifest says how often it runs: `host` (the default), `group` (once for the hosts that
go together) or `run` (once for the whole run; OpSkills 0.43.0 or later). A step that asks for it
gets `OPSKILLS_BRIDGE_URL` and `OPSKILLS_BRIDGE_TOKEN`, to run commands on its hosts with
`POST /api/v1/bridge/exec`. The
[plugin format](https://github.com/opskills-app/plugins#several-things-in-one-plugin-and-steps)
has all of it.

A notification's program (OpSkills 0.42.0 or later; `type = "notification"` in
`[[provides]]`) runs on the server in an empty folder that is also its `HOME`, with the
same kind of environment plus `OPSKILLS_EVENT` (`started`, `succeeded`, `failed`,
`slow`, `waiting`, or `test`), `OPSKILLS_NOTIFICATION` (its name), `OPSKILLS_RUN_ID`,
`OPSKILLS_WORKSPACE` and, with a connection, `OPSKILLS_CONNECTION`. Its input is a JSON
document: the default webhook body (`event`, `text`, `runbook`, `run` with its inputs and
shared values, `output_tail`), plus `format` (1), `workspace`, `hosts` (each with
`id`, `name` and `status`: `succeeded`, `failed`, `cancelled` or `unfinished`),
`notification` (`plugin`, `version`, `notify`), `settings` (filled in) and `connection`.
It has 60 seconds. Exit 0 means it was sent; a line `::notice <text>` says what it did
(the run page shows it). Otherwise the last line it printed, on stderr if it wrote any
there, is the reason shown.

```toml
[[provides]]
type = "notification"
name = "comment"
title = "Comment on an issue"
args = ["notify", "comment"]

[[provides.settings]]
key = "ISSUE"
label = "Issue"
type = "text"
required = true
```

A plugin that works with another service declares its [connection](#connections) in the
manifest, with settings of their own (OpSkills 0.41.0 or later):

```toml
[connection]
title = "Acme desk site"
description = "The desk's address and an API token of a user who may open tickets."
check = ["check"]

[[connection.settings]]
key = "SITE"
label = "Site address"
type = "text"
required = true

[[connection.settings]]
key = "TOKEN"
label = "API token"
type = "secret"
required = true
```

Its settings take the same fields as a step's, and their keys can't be keys of the
plugin's steps or sources too. `check`, if given, are the arguments OpSkills runs the
program with when an Admin presses **Check**: with the connection's settings in its
environment, it ends with 0 when the connection works, and the last line it prints is
shown (what it wrote to stderr, when it fails).

## Configuration

| Setting | Environment variable | Default |
|---|---|---|
| `plugins.catalog_url` | `OPSKILLS_PLUGINS__CATALOG_URL` | `https://github.com/opskills-app/plugins/releases/download/catalog/catalog.json` |
| `plugins.catalog_key` | `OPSKILLS_PLUGINS__CATALOG_KEY` | the official catalog's public key |
| `plugins.dir` | `OPSKILLS_PLUGINS__DIR` | not set |

The signature is read from the catalog URL plus `.sig`. Installing needs HTTPS access to
GitHub (or your mirror); running plugins doesn't.

## API

Server admins:

| Request | What it does |
|---|---|
| `GET /plugins?refresh=` | Installed plugins (`origin`, `provides`, `used_by`, `update`), the catalog (or `catalog_error`), and this server's `platform` |
| `POST /plugins/install` | `{"name": "ec2"}`, or with `"version"`: install or update from the catalog |
| `POST /plugins/upload?custom=` | The `.tar.gz` as the request body; `custom=true` to install one the catalog doesn't list |
| `DELETE /plugins/{name}` | Remove a plugin no source uses |

A workspace's Admins: `GET /plugins/available`, the installed plugins with what they
provide, their settings and their `connection`, for building a source. Anyone who can read the workspace's
runbooks: `GET /plugins/steps`, the installed plugins that have steps, with each step's
settings, and `GET /plugins/notifications`, those that send notifications, with each
one's settings. A plugin source's body (with `"source": "<name>"` when its plugin has more
than one inventory source):

```json
{"name": "AWS prod", "type": "plugin", "plugin": "ec2",
 "settings": {"REGIONS": "us-east-1,eu-west-1", "ACCESS_KEY_ID": "aws/ACCESS_KEY_ID", "SECRET_ACCESS_KEY": "aws/SECRET_ACCESS_KEY"}}
```

A workspace's connections (`?workspace=` as everywhere):

| Request | Who | What it does |
|---|---|---|
| `GET /connections` | Viewer | The connections, with `plugin_title`, `default`, `can_check` and `used_by` |
| `GET /connections/{name}` | Viewer | One connection |
| `POST /connections` | Admin | `{"name": "acme-desk-prod", "plugin": "acme-desk", "description": "...", "settings": {...}, "default": true}`; a plugin's first connection is its default |
| `PUT /connections/{name}` | Admin | New `description`, `settings`, or `"default": true`; the name and plugin stay |
| `DELETE /connections/{name}` | Admin | Remove one that nothing uses (409 otherwise, naming what does) |
| `POST /connections/{name}/check` | Admin | Run the plugin's check: `{"ok": true, "message": "..."}` |
