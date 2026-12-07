# Workspace archives

A workspace can leave OpSkills as one file and come back from one. Use an archive to
move a workspace to another server, to copy what staging has to production, or to start
a new workspace from one that works.

An archive holds what a workspace **is made of**: its settings, runbooks, inventory
sources, inbound webhooks, members and the names in its vault. It does not hold its
hosts or its run history. To move a whole server with everything in it, copy the data
folder instead, as [Install and run OpSkills](install.md) describes for backups.

- [What is in an archive, and what isn't](#what-is-in-an-archive-and-what-isnt)
- [Make an archive](#make-an-archive)
- [With the vault's values](#with-the-vaults-values)
- [Start a new workspace from an archive](#start-a-new-workspace-from-an-archive)
- [Import into a workspace that is there](#import-into-a-workspace-that-is-there)
- [What an import does, and what it never does](#what-an-import-does-and-what-it-never-does)
- [Secrets that need a value](#secrets-that-need-a-value)
- [Runbooks whose hosts aren't there yet](#runbooks-whose-hosts-arent-there-yet)
- [Members, webhooks and shared secrets](#members-webhooks-and-shared-secrets)
- [The files](#the-files)
- [Change an archive by hand](#change-an-archive-by-hand)
- [From a script](#from-a-script)
- [Who can do it](#who-can-do-it)
- [API](#api)
- [Upgrading to 0.31.0](#upgrading-to-0310)

## What is in an archive, and what isn't

An archive is a `.tar.gz` with one folder, named after the workspace, of small YAML
files you can read:

```
shop/
  manifest.yaml           what this is, which version wrote it, and how much is in it
  workspace.yaml          name, description, tag rules, how long runs are kept
  runbooks/restart-web.yaml
  runbooks/...            one file per runbook, the same file a runbook export gives
  inventory/fleet.yaml    one file per inventory source, with its SSH settings
  webhooks.yaml           inbound webhooks: their runbook, name and input mapping
  members.yaml            who is a member, and their role
  secrets.yaml            the names in the vault, and the shared secrets it uses
  connections.yaml        plugin connections: their plugin and settings, secrets by name
  secrets.enc             only when asked for: the vault's values, encrypted
```

| In it | Not in it |
|---|---|
| The workspace's name, description, [tag rules](inventory.md) and [run history settings](history.md) | Hosts: an agent belongs to one server and enrolls again on another |
| Every runbook, with its schedules and notifications, as its [file](runbook-files.md) | Runs and their output |
| Inventory sources: where they get hosts, how often, and how those hosts are reached over SSH | The hosts a source found, and the SSH host keys pinned for them |
| Inbound webhooks: which runbook, the name, the input mapping, whether calls are signed | A webhook's address and its signing secret: both are secrets, and a new home makes new ones |
| Members: account names and roles | The accounts themselves: passwords, emails, API tokens |
| The vault's names, kinds and descriptions | The vault's values, unless a server admin [asks for them](#with-the-vaults-values) |
| The names of the shared secrets the workspace uses | Shared secrets themselves: they are the server's |
| [Plugin connections](plugins.md#connections): their plugin, settings and which is the default, with secrets by name | The plugins: a server admin installs them on the other server |
| | The [Git connection](git-sync.md), a [pause](maintenance.md), the audit log |

Nothing in an archive was made up by a server: no ids, no times, no state. The same
workspace gives the same files every time, apart from the date in `manifest.yaml`.

Runbooks that come from Git are in the archive as their files, like any other. On the
other side they arrive as ordinary runbooks; connect the repository there and the next
apply takes them over.

## Make an archive

Under **Settings > Workspace > Workspace archive**, press **Download the archive**. You get
`<workspace>-<date>.tar.gz`, like `shop-2026-12-01.tar.gz`.

Making an archive is reading: its Admins can already see everything in it, so it changes
nothing and is not recorded in the audit log.

## With the vault's values

By default a secret is in an archive by name only. A **server admin** can put the values
in too: tick **Include the vault's values, encrypted with a passphrase**, type a
passphrase of at least 12 characters twice, and download.

- The values go into one file, `secrets.enc`, encrypted with AES-256-GCM, the vault's
  cipher. The key is made from your passphrase with Argon2id (64 MiB of memory, three
  passes), so guessing passphrases is slow. The names are inside the encrypted part too.
- OpSkills does not keep the passphrase. **Lose it, and the values in that file are
  lost**; make another archive.
- **Whoever has the file and the passphrase can read every secret of the workspace.**
  Send them by different ways, and delete the file when it has done its job.
- It is the one way a secret's value ever leaves the server, so it is for server admins
  only, signed in to the web app (an API token can't), and each time is recorded in the
  [audit log](audit.md) with how many values went.

A secret that is still waiting for its value has none to take along. Shared secrets
never go: they belong to the server, not to the workspace.

## Start a new workspace from an archive

Server admins: under **Settings > Server > Workspaces**, press **New from an archive**.

1. **Choose the archive.** OpSkills reads it and fills in the name and id the workspace
   had. Change them if you like; the id must be free.
2. **Read what it would do.** Nothing has changed yet. Every part is listed: the
   workspace, runbooks, inventory sources, inbound webhooks, members, the vault, and the
   shared secrets this server doesn't have. Each thing is marked:

   | Mark | Meaning |
   |---|---|
   | **New** | It will be created |
   | **Changes** | It is there and differs. **What changes** shows the difference, line by line |
   | **No change** | It already is what the archive says |
   | **Add**, **Left out** | A member who gets the role, or who is not touched, with the reason |
   | **Gets its value** | A secret that was waiting, filled from the archive |
   | **Not here** | A shared secret this server doesn't have for the workspace |
   | **Problem** | It can't come in, with the reason |

3. If the archive carries the vault's values, a **Passphrase** field appears. With the
   passphrase, secrets arrive with their values. Left empty, only the names come.
4. Press **Make the workspace**. The archive goes in **whole or not at all**: while one
   thing has a problem, the button stays off.

Afterwards the dialog shows each new webhook's address, once, and says which secrets
still need a value.

## Import into a workspace that is there

A workspace's Admins: under **Settings > Workspace > Workspace archive**, press **Import an
archive**. The steps are the same; the workspace keeps its name and id.

Things are matched by what people call them: a runbook by its
[slug](runbook-files.md#the-slug-how-a-file-finds-its-runbook), an inventory source by
its name, a webhook by its runbook and name, a member by account name, a secret by its
full name. What matches is updated, what doesn't is created. Importing the same archive
twice changes nothing the second time, with the two exceptions below about schedules
and hosts.

## What an import does, and what it never does

- **It never deletes.** Runbooks, sources, webhooks, members and secrets that aren't in
  the archive stay as they are.
- **It never replaces a secret's value.** A secret that has a value keeps it, whatever
  the archive carries. Production's passwords survive an archive from staging.
- **It keeps what belongs to the server:** ids, runs and their output, a webhook's
  address. A webhook that is updated keeps its address.
- **Each file is the whole thing.** When a runbook or a source is updated, whatever its
  file leaves out goes back to its usual value. The workspace's tag rules and run
  history settings become the archive's.
- **The workspace's name and description** are taken only for a new workspace.
- **Schedules of new runbooks arrive switched off**, as with
  [runbook files](runbook-files.md#schedules-of-new-runbooks-arrive-switched-off), so
  nothing starts by itself on a server nobody chose it for. Tick **Switch on the
  schedules of new runbooks** to keep them as written. A second import of the same
  archive shows those schedules as a change, because the files have them on.
- **Everything is saved together.** If something changed on the server between the check
  and the import (someone added a secret of the same name, say), nothing is imported and
  you are told to try again.
- Every created or changed thing is in the [audit log](audit.md), each with `from a
  workspace archive`, and the import itself once, with its counts and which workspace
  and version the archive came from. An import that changes nothing leaves no row.

A runbook that is [managed in Git](git-sync.md) in the workspace is changed in Git: an
archive that has a file for it is refused. Import into a new workspace, or disconnect
the repository first.

## Secrets that need a value

An archive without values brings the vault's **names**. Each arrives as a secret that
**needs a value**: it is in the vault, runbooks and sources can name it, and it has
nothing in it yet.

- The **Vault** page says how many are waiting and marks each one. Press **Give it a
  value**.
- Until then, whatever uses it fails and says why. A run doesn't start: `The runbook
  "Restart web" can't run yet: its secret DB_PASSWORD has no value.` An inventory source
  shows the same as its error and keeps trying, so it starts working by itself once the
  value is there.
- Import the names first and the values later if you like: an archive with values and
  its passphrase fills the secrets that are still waiting, and leaves the others alone.

## Runbooks whose hosts aren't there yet

Runbooks that run on hosts chosen by **tag** or by a **filter** fit the new server's
hosts as soon as those have the tags.

A runbook that targets hosts **by name** needs hosts of those names in the workspace.
Where one is missing, the runbook still comes in, **without that host and switched
off**, with a note naming it. It is switched off so that it can't run somewhere its file
never said, which for a runbook left with no hosts at all would be the OpSkills server
itself.

Then either:

- enroll the hosts, or wait until the archive's inventory sources have listed them, and
  **import the same archive again**: the hosts are found, and the runbook is as its file
  has it; or
- open the runbook, choose its hosts and switch it on.

Hosts that an archive's own inventory sources list are found by the second import, not
the first: a source lists its hosts after it has been created.

## Members, webhooks and shared secrets

- **Members.** A member who has an account on this server gets the role the archive
  gives. One who doesn't is listed as left out: a server admin creates accounts, then add
  the person under **Settings > Members**. Nobody is removed, and your own membership is
  never changed by an import. Untick **Bring the archive's members** to leave members as
  they are. An import with an API token always leaves them: tokens can't manage members.
- **Inbound webhooks.** A new webhook gets a new address and, when it checks signatures,
  a new signing secret. Both are shown once, when the import is done: copy them into the
  system that calls. Nothing else knows the address, so a new webhook can't be called
  before you have passed it on.
- **Shared secrets.** The archive names the shared secrets the workspace uses. The ones
  this server doesn't have, or hasn't shared with the workspace, are listed. The import
  goes on; what uses them fails, saying so, until a server admin adds or shares them
  under **Vault > Shared**.
- **Inventory sources.** A source that runs a **program** on the server can only be
  created or changed by a server admin, in an archive as by hand. A **plugin** source
  needs its plugin installed first. New sources list their hosts within seconds.

## The files

Each file starts with a line that says what it is, uses the [API](api.md)'s field names,
and leaves out whatever has its usual value.

```yaml
# manifest.yaml
opskills: workspace-archive/v1
version: "0.31.0"
workspace: shop
name: The shop
exported_at: "2026-12-01T09:30:00Z"
contains:
  runbooks: 12
  inventory_sources: 2
  webhooks: 3
  members: 4
  secrets: 5
  secret_values: false
```

Only the first line of the manifest decides anything; the rest is there to be read.

```yaml
# workspace.yaml
opskills: workspace/v1
slug: shop
name: The shop
description: Everything the shop runs on.
tag_rules:
  - filter: os:debian*
    tags:
      - debian
retention:
  runs_days: 90
  output_days: 30
  keep_last: 20
```

Without `retention`, the workspace follows the server's default.

```yaml
# inventory/fleet.yaml
opskills: inventory-source/v1
name: Fleet
type: static
hosts:
  - name: app-1
    hostname: app-1.internal
    tags:
      - app
interval_seconds: 600
ssh:
  user: deploy
  secret: ssh/OPS_KEY
```

A source's file has the fields the [inventory API](inventory.md) takes for its type
(`static`, `url`, `program` or `plugin`), and `ssh` as [Hosts over SSH](ssh.md)
describes it.

```yaml
# webhooks.yaml
opskills: webhooks/v1
webhooks:
  - runbook: restart-web
    name: GitHub push
    signed: true
    inputs:
      reason: head_commit.message
```

`runbook` is the runbook's slug. `enabled: false` is written for a webhook that is off.

```yaml
# members.yaml
opskills: members/v1
members:
  - name: maria
    role: editor
```

```yaml
# secrets.yaml
opskills: secrets/v1
secrets:
  - name: prod/db/DB_PASSWORD
    kind: password
    description: The shop's database
shared:
  - shared/chat/TOKEN
```

```yaml
# connections.yaml
opskills: connections/v1
connections:
  - name: acme-desk-prod
    plugin: acme-desk
    description: Acme's help desk
    default: true
    settings:
      SITE: https://desk.acme.example
      TOKEN: desk/TOKEN
```

A connection is known by its name. Its plugin must be installed on the server it goes
to, and the secrets it names must be in the vault or arrive with the archive. An archive
can make a connection the default; it doesn't take the mark from one. Archives from
before 0.41.0 have no `connections.yaml`, which leaves connections alone.

Runbook files are described in [Runbooks as files](runbook-files.md#the-format).

A file with a field OpSkills doesn't know is refused, with the line, so a typo is not
silently ignored. Files other than these are not read.

## Change an archive by hand

An archive is made to be opened:

```bash
tar xzf shop-2026-12-01.tar.gz        # gives the folder shop/
$EDITOR shop/runbooks/restart-web.yaml
rm shop/members.yaml                  # a part that is not there is left alone
tar czf shop-for-production.tar.gz shop
```

- **Leave a part out** by deleting its file: no `members.yaml`, and members are not
  touched; no `workspace.yaml`, and the settings stay.
- The folder can have any name, or the files can sit at the top of the archive.
- The counts in `manifest.yaml` are not checked.
- A Mac's `tar` adds `._` files; they are skipped.
- The `runbooks/` folder is a folder [Git sync](git-sync.md) can follow, should you
  commit it.

An archive can be up to 16 MB, 64 MB unpacked, with up to 2000 files. Links inside one
are refused.

## From a script

With an [API token](users.md#api-tokens) of a workspace Admin (a server admin, for a new
workspace):

```bash
# Get the archive.
curl -fsS -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  -o shop.tar.gz https://ops.example.com/api/v1/workspaces/shop/export

# See what it would do on another server, then do it.
curl -fsS -H "Authorization: Bearer $OTHER_TOKEN" --data-binary @shop.tar.gz \
  "https://ops.acme.example/api/v1/workspaces/shop/import?check=true"
curl -fsS -H "Authorization: Bearer $OTHER_TOKEN" --data-binary @shop.tar.gz \
  https://ops.acme.example/api/v1/workspaces/shop/import

# Or make a new workspace from it, under another id.
curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" --data-binary @shop.tar.gz \
  "https://ops.acme.example/api/v1/workspace-archives?slug=shop-eu&name=Shop%20EU"
```

The answer lists every part with what happens to it. Without `check=true`, an archive
with a problem answers `400` with the same report, and nothing is imported, so a
pipeline stops.

To send the passphrase of an archive that carries values, send JSON, so that the
passphrase is in no address:

```bash
jq -n --arg archive "$(base64 < shop.tar.gz)" --arg passphrase "$PASSPHRASE" \
  '{archive: $archive, passphrase: $passphrase}' |
  curl -fsS -H "Authorization: Bearer $OTHER_TOKEN" -H 'Content-Type: application/json' \
    --data-binary @- https://ops.acme.example/api/v1/workspaces/shop/import
```

An answer never holds a secret's value. It does hold the new webhooks' addresses and
signing secrets, once: treat it as a secret.

## Who can do it

| | Who |
|---|---|
| Download a workspace's archive, without the vault's values | The workspace's Admins, also with an API token |
| Download it with the vault's values, encrypted | Server admins, signed in to the web app |
| Import an archive into a workspace | The workspace's Admins, also with an API token (members are then left as they are) |
| Bring an archive's values in with its passphrase | Whoever imports it: the file and the passphrase are what it takes |
| Make a new workspace from an archive | Server admins, as when a workspace is made by hand |
| Bring in a source that runs a program on the server | Server admins |

## API

| Endpoint | Who | What it does |
|---|---|---|
| `GET /workspaces/{slug}/export` | its Admins | The archive, as `application/gzip`, without the vault's values |
| `POST /workspaces/{slug}/export` | server admins, sessions only | The archive with the vault's values: `{"passphrase": "..."}`, at least 12 characters |
| `POST /workspaces/{slug}/import` | its Admins | Import into the workspace. The body is the archive as it is, or `{"archive": "<base64>", "passphrase": "..."}` |
| `POST /workspace-archives` | server admins | Make a new workspace from an archive, with `?slug=` and `?name=` when they aren't to be the archive's |

Both imports take `?check=true` (say what would happen, change nothing),
`?enable_schedules=true` (leave new runbooks' schedules as written) and
`?members=false` (leave members out).

The answer:

```json
{
  "check": true,
  "applied": false,
  "refused": 0,
  "archive": {"workspace": "shop", "name": "The shop", "version": "0.31.0", "exported_at": "2026-12-01T09:30:00Z",
              "contains": {"runbooks": 12, "inventory_sources": 2, "webhooks": 3, "members": 4, "secrets": 5, "secret_values": false},
              "secret_values": false, "secret_values_opened": false},
  "workspace": {"slug": "shop", "name": "The shop", "action": "create", "problems": [], "notes": []},
  "runbooks": {"created": 12, "updated": 0, "unchanged": 0, "refused": 0, "runbooks": [...]},
  "inventory_sources": [{"name": "Fleet", "file": "inventory/fleet.yaml", "action": "create", "problems": [], "notes": []}],
  "webhooks": [{"name": "GitHub push", "runbook": "restart-web", "action": "create", "problems": [], "notes": ["..."]}],
  "members": [{"name": "maria", "role": "editor", "action": "add", "problems": [], "notes": []}],
  "secrets": [{"name": "prod/db/DB_PASSWORD", "action": "create", "needs_value": true, "problems": [], "notes": ["..."]}],
  "shared_secrets": [{"name": "shared/chat/TOKEN", "action": "missing", "problems": [], "notes": ["..."]}]
}
```

- `action` is `create`, `update`, `unchanged` or `refuse`; for a member `add`, `change`,
  `unchanged` or `skip`; for a secret also `fill`; for a shared secret `missing`.
- `runbooks` is the answer of a [runbook import](runbook-files.md#api).
- `problems` says why a thing is refused. `refused` counts them: above zero, nothing is
  imported, and without `check=true` the answer is `400` with a `detail`.
- `diff`, on an update, is what changes in the thing's file, as a unified diff.
- After an import, a webhook that was created has `token` (the end of its address,
  `/api/v1/hooks/<token>`) and, when it checks signatures, `signing_secret`.

`409` means something changed while the import ran, or that a new workspace's id is
taken; nothing was imported.

## Upgrading to 0.31.0

Nothing to do. The database moves to schema 14 when 0.31.0 first starts, after a copy
of it is made next to it, as with every upgrade; no data changes. 0.30.0 and earlier
refuse a database that 0.31.0 has opened, because they would not know a secret that is
waiting for its value from one that has it. To go back, restore the copy.
