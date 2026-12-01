# Runbooks as files

A runbook can leave OpSkills as a YAML file and come back from one. Use files to move
runbooks to another server or workspace, to keep them in Git and review changes there,
or to apply them from a pipeline.

To move a whole workspace, with its inventory sources, webhooks, members and the names
in its vault as well as its runbooks, see [Workspace archives](workspace-archives.md).

- [What a file looks like](#what-a-file-looks-like)
- [The slug: how a file finds its runbook](#the-slug-how-a-file-finds-its-runbook)
- [Get the files](#get-the-files)
- [Import in the web app](#import-in-the-web-app)
- [What an import does, and what it never does](#what-an-import-does-and-what-it-never-does)
- [Schedules of new runbooks arrive switched off](#schedules-of-new-runbooks-arrive-switched-off)
- [What is in a file, and what isn't](#what-is-in-a-file-and-what-isnt)
- [Keep notification addresses out of files](#keep-notification-addresses-out-of-files)
- [The format](#the-format)
- [Import from a script or a pipeline](#import-from-a-script-or-a-pipeline)
- [Who can do it](#who-can-do-it)
- [API](#api)
- [Upgrading to 0.29.0](#upgrading-to-0290)

## What a file looks like

One runbook per file, with the same field names as the [API](api.md) and the
[runbook guide](runbooks.md):

```yaml
opskills: runbook/v1
slug: restart-web
name: Restart web
description: Drains the pool, restarts nginx and checks that it answers.
tags:
  - web
targets:
  tags:
    - web
inputs:
  - name: pool
    type: choice
    choices:
      - blue
      - green
    default: blue
secrets:
  - LB_TOKEN
steps:
  - name: Drain
    call:
      runbook: drain-web
      inputs:
        pool: "{{ inputs.pool }}"
  - name: Restart
    run: |
      set -e
      systemctl restart nginx
      systemctl is-active nginx
    retries: 2
  - name: Check
    run: curl -fsS http://localhost/health
schedules:
  - name: Nightly
    cron: "15 3 * * *"
    timezone: Europe/Berlin
```

The first line says what the file is. Everything with its usual value is left out, so a
simple runbook is a short file. OpSkills always writes a runbook the same way, byte for
byte, so a file changes in Git only when the runbook did.

## The slug: how a file finds its runbook

Every runbook has a **slug**, like `restart-web`: lower case letters, digits and dashes,
up to 60 characters, unique in its workspace. A new runbook gets one from its name
(`Restart the web tier` becomes `restart-the-web-tier`, and a second runbook of that name
`restart-the-web-tier-2`). You can choose it yourself, and change it later, under
**Slug** in the runbook's editor. Renaming a runbook does not change its slug.

The slug is what a file is about:

- A file is named after it: `restart-web.yaml`.
- An import looks for a runbook with the file's slug in the workspace. **If there is one,
  it is updated; if not, a new runbook is created.** Importing the same file twice
  changes nothing the second time.
- A `call` step in a file names the runbook it calls by slug. So does a step's
  [condition](runbooks.md#conditions) on another runbook's state, in files and in the
  API alike.

Ids stay what they were inside one server: in addresses, in the API and on runs. A file
never has one, which is why the same file means the same thing on every server.

If you change a slug, files that still have the old one create a new runbook when they
are imported. Change the slug in the files too.

## Get the files

- **One runbook:** open it and choose the **YAML** tab. It shows the file as the server
  writes it, with **Copy** and **Download**.
- **Every runbook of a workspace:** on **Runbooks**, press **Export all**. You get
  `<workspace>-runbooks.yaml`, one file with a document per runbook, separated by `---`
  lines and ordered by slug. An import takes it back as it is.

Getting a file is reading: anyone who can see the runbook can do it, and it is not
recorded in the audit log.

## Import in the web app

On **Runbooks**, press **Import**.

1. **Choose files**, or **Choose a folder**. From a folder, OpSkills takes the YAML
   files that start with `opskills:` and leaves out everything else, hidden folders
   such as `.github` included.
2. **Read what it would do.** Nothing has changed yet. Each runbook is marked:

   | Mark | Meaning |
   |---|---|
   | **New** | No runbook has this slug: it will be created |
   | **Changes** | The runbook exists and the file differs. **What changes** shows the difference, line by line |
   | **No change** | The runbook already is what the file says |
   | **Problem** | It can't be imported, with the reason, and the line for a mistake in the YAML |

3. **Press Import.** Either every runbook goes in or none does: while one file has a
   problem, the button stays off. Fix the file and choose the files again.

To have a workspace follow a repository by itself, with a person applying each commit,
see [Git sync](git-sync.md). A runbook that comes from Git is changed there: an import by
hand refuses it.

An import is refused for the same reasons the editor would refuse to save: a secret that
isn't in the vault, a host that isn't in the workspace, a called runbook that is neither
in the workspace nor among the files, calls that go in a circle, a field it doesn't know.
Files can call each other in any order, as long as they are imported together.

## What an import does, and what it never does

- **The file is the whole runbook.** When it updates a runbook, whatever the file leaves
  out goes back to its usual value. Take the `enabled: false` line out of a file, and the
  import turns the runbook on.
- **It never deletes.** Runbooks that aren't among the files stay as they are.
- **It stays in one workspace**, the one you are in (or `?workspace=` in the API).
- **It keeps what belongs to the server:** the runbook's id, its runs and their output,
  and its inbound webhooks. A schedule that didn't change keeps its place in time.
- Each created or changed runbook is in the [audit log](audit.md) as created or edited,
  with `imported from <file>`, and the import itself with its counts. An import that
  changes nothing leaves no entry.

## Schedules of new runbooks arrive switched off

A runbook that an import **creates** gets its schedules switched off, whatever the file
says. Files are copied to places nobody chose them for, a test server for example, and a
copied runbook must not start running there by itself. The import says so:
`1 schedule arrives switched off.` Switch it on in the runbook's editor when you are
ready.

To keep the schedules as the files have them, tick **Switch on the schedules of new
runbooks** in the dialog, or add `enable_schedules=true` in the API. A pipeline that
applies the files of its own repository wants that.

This is only about creating. For a runbook that already exists the file wins, like for
every other field: if the file's schedule is on and the server's is off, the import
shows that change and, when applied, switches it on.

## What is in a file, and what isn't

| In the file | Not in the file |
|---|---|
| Name, description, tags, on or off, one run at a time | The id, and when it was created and edited |
| Steps, inputs, targets, rollout, timeouts, output settings | Runs and their output |
| Schedules and notifications | Inbound webhooks: their addresses are secrets the server makes, so create them again where the file goes |
| The **names** of the vault secrets it uses | Secret **values**, ever |

Two things are written the way people name them, so they mean the same on another
server:

- **Hosts by name.** `targets.hosts` lists host names, and `local` for the OpSkills
  server itself. An import looks the names up in the workspace. Tags and
  [filters](runbooks.md#choosing-hosts-with-a-filter) travel as they are, and are the
  better choice for runbooks that move between servers.
- **Called runbooks by slug**, as above.

Before you import somewhere new, the vault secrets the runbooks name must be there, and
so must the hosts they list by name. The check tells you which are missing.

## Keep notification addresses out of files

A notification's webhook URL is part of the runbook, so it is in the file. Such an
address is often a secret in itself: anyone who has a chat tool's webhook URL can post
with it. The YAML tab warns when a file would hold one in plain text.

Keep the address in the [vault](vault.md) instead, and write the secret's name where the
URL goes:

```yaml
notifications:
  - on:
      - failed
    webhook: "{{ secrets.CHAT_WEBHOOK_URL }}"
```

The whole URL can be a secret, or a part of it
(`https://chat.acme.example/hooks/{{ secrets.CHAT_TOKEN }}`). The runbook, its file and
the run page then show the reference, never the address.

## The format

A file is YAML, one runbook per document. Its fields are the runbook fields of the API,
described in [Writing runbooks](runbooks.md); what a file leaves out has the value in the
last column.

| Field | What it is | Left out |
|---|---|---|
| `opskills` | `runbook/v1`. Required, first | |
| `slug` | The runbook's slug. Required | |
| `name` | Required | |
| `description`, `tags` | | Empty |
| `enabled` | `false` turns the runbook off | On |
| `one_at_a_time` | `true` refuses a start while a run of it is going | Off |
| `targets` | `hosts` (names, or `local`), `tags`, `filter`, `pick` | The OpSkills server |
| `rollout` | `mode`, `max_parallel`, `batch_size`, `canary`, `pause_seconds`, `on_host_failure`, `order_by`, `order` | One host after another, as the workspace lists them |
| `inputs` | Each with `name`, and `label`, `description`, `type` (`text`, `number`, `boolean`, `choice`, `secret` or `file`), `required`, `choices`, `default`, `pattern` | None |
| `secrets` | Names of vault secrets | None |
| `steps` | Required. Each has a `name` and one of `run`, `copy`, `call`, `http`, `approval`, `plugin`, `refresh`, `end`; and `id`, `when`, `capture`, `output`, `timeout_seconds`, `retries`, `retry_delay_seconds`, `continue_on_error` | |
| `on_step_failure` | `stop` or `finish_then_fail` | `stop` |
| `timeout_seconds` | The step timeout | 600 |
| `run_timeout_seconds` | The longest a whole run may take | No limit |
| `output_limit` | `lines`, and `action`: `truncate` or `fail` | 20000 lines, `truncate` |
| `exact_order`, `mask`, `highlight` | Output settings | Off, none, none |
| `schedules` | Each with `cron` or `at`, and `name`, `timezone`, `enabled`, `inputs` | None |
| `notifications` | Each with `on` and `email` or `webhook`, and `slow_after_seconds`, `headers`, `auth`, `body`, `enabled` | None |

Good to know when you write or edit a file by hand:

- **A field OpSkills doesn't know is an error**, with its line:
  ``Line 7: steps[0]: unknown field `retires` ``. A misspelled option is never dropped
  silently.
- **Times** can be seconds (`600`) or a length like `10m` or `2h`. OpSkills writes
  seconds.
- **A one-time schedule's `at`** is a time with its offset, like
  `2026-12-01T03:15:00Z`.
- **Put quotes around text that YAML would read as something else:** `"yes"`, `"on"`,
  `"3.10"`, a cron line (`"15 3 * * *"`), and anything that starts with `{{`. OpSkills
  does when it writes.
- **A long command** reads best as a block: `run: |` and the lines below it, indented.
- **Schedules and notifications have no ids in a file.** On an update, each is matched to
  the one the runbook already has.
- Several runbooks can share one file, with a `---` line before each.
- Comments (`# ...`) are fine in a file you keep, but OpSkills doesn't store them: a file
  it writes has none.

## Import from a script or a pipeline

Send the file as the body, with an [API token](users.md#api-tokens) of someone who is an
Editor in the workspace. First as a check, which changes nothing:

```bash
curl -sS --fail-with-body \
  -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  --data-binary @restart-web.yaml \
  "https://ops.example.com/api/v1/runbooks/import?check=true"
```

```json
{
  "check": true,
  "applied": false,
  "created": 0,
  "updated": 1,
  "unchanged": 0,
  "refused": 0,
  "runbooks": [
    {
      "file": "",
      "slug": "restart-web",
      "name": "Restart web",
      "id": "01a22ac6-98e3-7283-acd7-c717cbf43198",
      "action": "update",
      "problems": [],
      "notes": [],
      "diff": "@@ -27,7 +27,7 @@\n       set -e\n       systemctl restart nginx\n       systemctl is-active nginx\n-    retries: 2\n+    retries: 3\n   - name: Check\n     run: curl -fsS http://localhost/health\n schedules:\n"
    }
  ]
}
```

Each runbook's `action` is `create`, `update`, `unchanged` or `refuse`; `problems` says
why it is refused, `notes` what is worth knowing, and `diff` what an update changes in the
runbook's file.

Without `check=true` the same request applies the files. When one of them is refused,
**nothing is imported** and the answer is `400` with the same report, plus a `detail`
that says so; `curl --fail-with-body` then ends with an error, which stops a pipeline.

To apply a folder of files from a repository, send them as one stream with a `---` line
before each:

```bash
#!/bin/sh
set -eu
# Applies every runbook file in runbooks/. Changes nothing if one of them is refused.
for f in runbooks/*.yaml; do echo '---'; cat "$f"; done |
  curl -sS --fail-with-body \
    -H "Authorization: Bearer $OPSKILLS_TOKEN" \
    --data-binary @- \
    "$OPSKILLS_URL/api/v1/runbooks/import?workspace=ops&enable_schedules=true"
```

Run it with `&check=true` on pull requests to see what a merge would change, and without
on the main branch. In a stream, the report names runbooks by slug and by their place
(`document 3`), and lines count from the top of the stream. To get file names in the
report instead, send JSON:

```bash
for f in runbooks/*.yaml; do jq -Rs --arg name "$f" '{name: $name, content: .}' "$f"; done |
  jq -s '{files: .}' |
  curl -sS --fail-with-body \
    -H "Authorization: Bearer $OPSKILLS_TOKEN" \
    -H "Content-Type: application/json" \
    --data-binary @- \
    "$OPSKILLS_URL/api/v1/runbooks/import?workspace=ops&check=true"
```

One import can hold up to 500 runbooks and 4 MB.

## Who can do it

| | Viewer | Operator | Editor | Admin |
|---|---|---|---|---|
| Read a runbook's file, export all | yes | yes | yes | yes |
| Import, as a check or for real | | | yes | yes |

Importing is editing, so it takes the role that edits runbooks. Like in the editor,
**an Editor's runbooks run as root on the hosts they target**.

## API

| Endpoint | Role | What it does |
|---|---|---|
| `GET /runbooks/{id}/export` | Viewer | The runbook's file, as `application/yaml` |
| `GET /runbooks/export` | Viewer | Every runbook of the workspace in one file, a document each |
| `POST /runbooks/import` | Editor | Import files. The body is a file's YAML, or `{"files": [{"name": "restart-web.yaml", "content": "..."}]}` as JSON. `?check=true` changes nothing; `?enable_schedules=true` leaves the schedules of new runbooks as the files have them |

All three take `?workspace=<slug>`; without it they mean the `default` workspace.

Runbooks have a `slug` in the API too: `GET /runbooks` and `GET /runbooks/{id}` return
it, and `POST /runbooks` and `PUT /runbooks/{id}` take it. Left out, a new runbook gets
one from its name and an existing one keeps its slug. A slug another runbook of the
workspace has is refused with `409`.

## Upgrading to 0.29.0

- **Every runbook gets a slug** at the first start, made from its name. Where two
  runbooks of a workspace have the same name, the one created first gets the plain slug
  and the others `-2`, `-3` and so on. Nothing else about a runbook changes. Look the
  slugs over on each runbook's page (**Details**) before you start keeping files, and
  change the ones you'd name differently.
- The **YAML tab** now shows the runbook's real file. Before, it was a simplified view
  that nothing could read back.
