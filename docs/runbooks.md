# Writing runbooks

A runbook is a list of steps. A step runs a shell command, copies a file to its
host, calls another runbook, sends an HTTP request, or waits for approval. This guide
covers the parts that make a runbook reusable and safe to run: step types, inputs, run
values, outputs handed from step to step, step options, and what happens when a step
fails.

Everything here works from the runbook editor in the web app and from the API
(`POST /api/v1/runbooks`, `PUT /api/v1/runbooks/{id}`). A runbook can also be kept as a
YAML file with the same fields, and imported: see [Runbooks as files](runbook-files.md).

You don't have to start from an empty page: **Runbooks > Templates** has runbooks for
everyday jobs to start from. See [Runbook templates](templates.md).

## How steps run

- With `/bin/sh`. On the OpSkills server, steps run as the user the server runs as
  (`opskills` for the package and the container), with that user's permissions and
  nothing more, walled off from the server's data; and only in workspaces that
  [may run on the server](workspaces.md#running-on-the-opskills-server). On an enrolled
  host they run as root through the OpSkills agent.
- One after another, in a fresh temporary folder per run. On several hosts, each host
  runs all the steps ([Running on several hosts](#running-on-several-hosts)).
- Each step has a timeout, 10 minutes by default, set per runbook and per step
  ([Step options](#step-options)). A step still running at its timeout, or when you
  cancel, is stopped along with any processes it started.
- Steps see the run's own variables (`$OPSKILLS_RUN_ID`, `$OPSKILLS_STEP`,
  `$OPSKILLS_HOST_NAME`, one `$OPSKILLS_INPUT_<NAME>` per input) and the runbook's
  secrets. Other environment variables of the server are not passed on.
- Up to `runs.max_concurrent` runs execute at once (4 by default); others wait in the
  queue.
- Runs, their output and their status survive restarts. A run that was in progress when
  the server stopped is marked as failed.
- Some steps don't run on the host at all: an HTTP request is sent, a plugin's step is
  run, and the inventory is refreshed, by the OpSkills server, for the host.

## Step types

Every step has a `name` and does exactly one of these things. Pick the type in the
editor with the switch under the step's name. Any step can also have
[conditions](#conditions), which decide whether it runs.

### Run a command

```json
{"name": "Restart", "run": "systemctl restart {{ inputs.service }}"}
```

The command runs with `/bin/sh` in the run's working folder.

### Copy a file

Writes a file on the step's host, from text you give or from a vault secret:

```json
{"name": "Write config", "copy": {"to": "/etc/myapp/app.ini", "content": "host={{ host.name }}\n", "mode": "0640"}}
{"name": "Install key", "copy": {"to": "/etc/ssl/private/app.key", "secret": "TLS_KEY"}}
```

| Field | What it is |
|---|---|
| `to` | The file to write. A relative path is inside the run's working folder. Missing folders are created |
| `content` | The text to write, up to 64 KB. `{{ ... }}` run values are filled in as plain text |
| `secret` | Or the name of a vault secret to write, like `prod/tls/TLS_KEY`. The runbook must list it under `secrets` (the editor does this for you) |
| `mode` | File mode in octal. Default `0644`, or `0600` for a secret |

The file is written next to its destination and then moved into place, so nothing
ever reads it half written. Its content travels to the host in an environment
variable, not on the command line, so other users can't see it in the process list.
A secret's value is masked if it appears in the output.

### Call another runbook

Runs another runbook on the same host as this step, as a run of its own, and waits
for it:

```json
{"name": "Health check", "call": {"runbook": "<runbook id>", "inputs": {"port": "8080", "service": "{{ inputs.service }}"}}}
```

In the API the called runbook is named by its id; in a [runbook file](runbook-files.md)
by its slug, like `runbook: health-check`, so the file means the same on another server.

`inputs` gives values for the called runbook's inputs; `{{ ... }}` run values of the
calling run are filled in as plain text, and inputs left out use the called
runbook's defaults. The called run uses its own secrets, steps and settings, and its
own run page links back to the run that called it.

- The step succeeds when the called run succeeds. A failed or cancelled call fails
  the step; retries start a new call each time.
- Cancelling the calling run, or reaching the step's timeout, cancels the called run.
- Saving checks that the called runbook exists, that every input you give exists,
  and that every required input without a default gets a value. A runbook can't call
  itself, directly or through others, and calls nest at most 5 deep.
- A runbook that others call can't be deleted until those calls are removed.
- Called runs don't wait for a free run slot (`runs.max_concurrent`); they count as
  part of the run that called them.
- What the called runbook's steps hand on comes back as the call step's
  [outputs](#step-outputs).

### Send an HTTP request

Calls another system's API: take a host out of a load balancer, open a ticket, tell a
deploy tracker. In the editor, pick **HTTP request**:

```json
{"name": "Drain from the load balancer", "http": {
  "method": "POST",
  "url": "https://lb.acme.example/api/pools/web/members/{{ host.name }}/drain",
  "headers": {"Authorization": "Bearer {{ secrets.LB_TOKEN }}"},
  "body": "{\"wait\": true}",
  "expect": [200, 202]
}}
```

| Field | What it is |
|---|---|
| `method` | `GET` (the default), `HEAD`, `POST`, `PUT`, `PATCH` or `DELETE` |
| `url` | The address, starting with `https://` or `http://` |
| `headers` | Up to 20 request headers |
| `body` | What to send, up to 64 KB. Not for `GET` and `HEAD` |
| `expect` | The status codes that count as success, like `[200, 202]`. Any 2xx when left out |
| `follow_redirects` | Follow up to 5 redirects. Off by default: a redirect is then the answer |

- **The OpSkills server sends the request**, not the host. Nothing is needed on your
  hosts, and a host doesn't even have to be online. It is sent once for each host the
  step runs for, so `{{ host.name }}` names the host being worked on. The server must
  be able to reach the address, and an `https://` address needs a certificate from a
  public certificate authority.
- **Values.** The URL, headers and body can use the run's values (`{{ inputs.x }}`,
  `{{ host.name }}`, [step outputs](#step-outputs)) and the runbook's secrets as
  `{{ secrets.NAME }}`, by the name commands know them by: `prod/lb/LB_TOKEN` is
  `{{ secrets.LB_TOKEN }}`. Select the secret under the runbook's secrets first.
- **In the URL, each value is one piece.** It is percent-encoded, so a space, a slash
  or a question mark in an input can't change where the request goes. A reference at
  the very start of the URL is used as written, for an address that comes from an
  input: `{{ inputs.api }}/pools`.
- **A JSON body stays JSON.** Values are filled in inside its strings and escaped, so
  quotes or line breaks in a value can't break it. It is sent as `application/json`;
  any other body is sent as `text/plain`. Set a `Content-Type` header to say otherwise.
- **The answer goes to the output**: the status, how long it took, and the first 64 KB
  of what came back, with secrets masked like any output. If an API answers with
  something to keep out of the log, like a new token, add a
  [masking pattern](#hiding-text-in-output) for it.
- **The step fails** when the status isn't one it expects, when nothing answers within
  the step's timeout, or when the request can't be sent. Retries and continue on error
  work as for any step.
- **Its outputs** are `status`, `body` (an answer of up to 4 KB) and, when the answer is
  JSON, any place in it as `json.<path>`:
  `{{ steps.drain_from_the_load_balancer.outputs.json.member.id }}`. Items of a list
  go by position, from 0: `json.items.0.name`. A step that reads a place the answer
  doesn't have fails before it runs.

Whoever can edit runbooks can already run commands on the OpSkills server, so an HTTP
step reaches nothing they couldn't reach before.

### Wait for approval

Pauses the run until people approve it, or someone rejects it. In the editor, pick
**Wait for approval**:

```json
{"name": "Approve the production deploy", "approval": {
  "message": "Deploy {{ inputs.version }} to production.",
  "role": "operator",
  "users": ["alice"],
  "required": 2,
  "timeout_seconds": "8h"
}}
```

| Field | Meaning |
|---|---|
| `message` | What approvers see; `{{ ... }}` run values are filled in as plain text |
| `role` | People with at least this role in the workspace may approve: `viewer`, `operator`, `editor` or `admin`. Operator when neither `role` nor `users` is given |
| `users` | These people may approve too, by user name (or only they, without `role`) |
| `required` | How many approvals it takes, 1 to 10 (1 by default) |
| `timeout_seconds` | How long to wait, 1 minute to 30 days, like `8h` or `3d` (24 hours by default) |
| `allow_starter` | Whoever started the run may approve it too (off by default) |

- While it waits, the run and the step show **Needs approval** (`"status": "waiting"`),
  and the run page shows the message, how many have approved, the deadline and who
  may answer, with **Approve** and **Reject** and room for a comment.
- **Someone else must approve:** the person who started the run can't, unless
  `allow_starter` is on. A run started by a schedule or a webhook has no starter.
  API tokens can never approve: a person signed in to the web app must.
- It takes `required` different people. **One rejection, or no answer in time, stops
  the run:** it fails, and steps after it don't run, on any host. Cancelling the run
  while it waits cancels it.
- **Once per run:** on several hosts, the first host to reach the step asks, and the
  others wait for the same answer.
- **It doesn't hold a run slot** while it waits (`runs.max_concurrent`), so other runs
  go on; it takes one again when approved.
- Approval steps can't retry, continue on error or have a step timeout; use the
  approval's own timeout.
- Each answer is kept with the run (who, when, the comment) and in the audit log
  (`run.approve`, `run.reject`). Add a notification for **Waiting for approval** to
  tell approvers in a chat channel or by email.
- If the server stops while a run waits, the run ends as failed, like any run in
  progress at a restart.

Through the API, as a signed-in person: `POST /api/v1/runs/{id}/approve` or
`/reject`, with `{"comment": "..."}` (and `"step"`, the step's index in the runbook,
when more than one approval is waiting). The run's `approvals` list holds each
approval with its `decisions` and `outcome` (`approved`, `rejected`, `timed_out` or
`cancelled`).

### Run a plugin's step

Installed [plugins](plugins.md) add steps of their own, like the Ansible plugin's
**Run a playbook**. In the editor, pick **Plugin**, then the step, and fill in its
settings:

```json
{"name": "Configure the web tier", "plugin": {
  "name": "ansible",
  "step": "playbook",
  "settings": {"PLAYBOOK": "site.yml", "PROJECT_DIR": "/srv/ansible", "TAGS": "nginx,tls"}
}}
```

| Field | What it is |
|---|---|
| `name` | The plugin, as **Settings > Plugins** lists it |
| `step` | Which of the plugin's steps |
| `settings` | The step's settings by key, as the plugin describes them. Text settings take `{{ ... }}` references, and the runbook's secrets as `{{ secrets.NAME }}`; a secret setting names one of the runbook's secrets |
| `all_hosts` | For a step that reaches hosts through OpSkills: `true` lets it also reach the workspace's hosts that aren't in the run. Left out, it reaches only the hosts it runs for |
| `on` | The id of a host with the agent to run the plugin's program on (**Run the plugin on** in the editor). Left out, it runs on the OpSkills server. See [Running a plugin on a host](plugins.md#running-a-plugin-on-a-host) |

- **The plugin's program runs on the OpSkills server,** or on a host with the agent that
  the step names: once for each host, or, when the step is made that way, once for the
  hosts that go together or once for the whole run; then each host still gets its own
  result. [Steps from plugins](plugins.md#steps-from-plugins) has the details.
- **Its timeout, retries and "continue on error"** work as for a command, and so do its
  [outputs](#step-outputs).
- **Saving checks it:** the plugin must be installed and have the step, and the settings
  must fit. The runbook page shows the step with the plugin's own words for it.

### Refresh the inventory

A step can ask [inventory sources](inventory.md#inventory-sources) for their hosts now, without
waiting for their next refresh. In the editor, pick **Refresh inventory**:

```json
{"name": "See the new machines", "refresh": {"sources": ["Cloud"]}}
```

| Field | What it is |
|---|---|
| `sources` | Names of the workspace's inventory sources, as the **Inventory** page lists them (the letters' case doesn't matter). Left out, every source that is on |

- **Once for the run.** The OpSkills server does it, the first time a host reaches the
  step. The other hosts wait for it and report the same result, so a run on fifty
  hosts asks each source once. A retry of the step asks again.
- **It changes what later runs find, not this run's hosts.** A run's hosts are chosen
  when it starts. Put the work for the new hosts in a runbook of its own and
  [call it](#call-another-runbook) after this step, or start it next: it finds them.
- **The step fails when a source fails,** and says which and why. A source that fails
  keeps the hosts of its last good refresh, as always. A name no source has, and a
  source that is off, fail the step before anything is asked.
- **Its output** is a line for each source with the number of hosts it lists now. The
  audit log shows the changes as made by the run.
- **Its timeout, retries and "continue on error"** work as for a command. A refresh
  that is still going when the step's timeout passes finishes on its own.

Editors can add this step though only Admins manage sources: it asks what a source
already lists on its own schedule, and changes no setting.

## Inputs

Inputs are values that people fill in when they start a run. A runbook with inputs
opens a form when you press **Run**.

| Type | Value | Notes |
|---|---|---|
| `text` | Any text, up to 4096 characters | Optional `pattern`: a regular expression the whole value must match |
| `number` | A number, like `3` or `0.5` | |
| `boolean` | `true` or `false` | Shown as Yes and No |
| `choice` | One of the listed `choices` | 1 to 100 choices |
| `secret` | Text, like a one-off token | Masked in the output and never stored with the run; can't have a default |
| `file` | A file, uploaded when the run starts | Put on every host of the run; see [File inputs](#file-inputs). Can't have a default |

Each input has a `name` (lower case letters, digits and underscores, starting with a
letter, like `service_name`), and optionally a `label`, a `description` (help text
under the field), `required` and a `default`. A required input with a default never
has to be filled in.

```json
"inputs": [
  {"name": "service", "label": "Service", "type": "text", "required": true, "pattern": "[a-z0-9-]+"},
  {"name": "region", "type": "choice", "choices": ["eu-west", "us-east"], "default": "eu-west"},
  {"name": "dry_run", "type": "boolean", "default": "true"}
]
```

Start a run with input values through the API:

```bash
curl -X POST https://ops.example.com/api/v1/runbooks/<id>/runs \
  -H "Authorization: Bearer $OPSKILLS_TOKEN" -H 'Content-Type: application/json' \
  -d '{"inputs": {"service": "nginx", "region": "us-east"}}'
```

Unknown names, missing required values and values that don't fit their type are
refused with a 400 error that says which input is wrong. The run page shows the
values a run started with; secret ones appear as `••••••`.

### File inputs

An input of type `file` takes a file from whoever starts the run: a package to install,
a certificate to put in place, a list to work through. The form has a file field for it.

```json
"inputs": [{"name": "pkg", "label": "Package", "type": "file", "required": true}],
"steps": [{"name": "Install", "run": "tar -xzf {{ inputs.pkg }} -C /opt/shop"}]
```

- **The file is on every host of the run before its first step,** in the run's work
  folder there: on the OpSkills server, on hosts with the agent and on hosts over SSH
  alike. No step has to copy it. Only the user the steps run as can read it.
- **A step reads it by its path:** `{{ inputs.pkg }}`, or `$OPSKILLS_INPUT_PKG`. Three
  more values say what it is: `{{ inputs.pkg.name }}` (what it was called),
  `{{ inputs.pkg.size }}` (bytes) and `{{ inputs.pkg.sha256 }}`. On the host the file
  keeps its name, with anything but letters, digits, dots, dashes and underscores
  turned into underscores.
- **It goes when the run ends:** from the hosts with the run's work folder, whatever
  way the run ended, and from the server. To keep it, have a step copy it somewhere.
- **The run keeps its name, size and SHA-256,** on its page and as `files` in the API,
  so you can tell later what exactly was installed.
- **An optional file that isn't given** is an empty value, like any empty input:
  `test -n {{ inputs.pkg }}` tells.
- **Up to 32 MB a file,** or less with [`runs.max_file_mb`](configuration.md), and at
  most 5 file inputs a runbook.

Through the API a file is sent first, on its own, and the run is then given the `id`
the upload answers with:

```bash
id=$(curl -sS -X POST "https://ops.example.com/api/v1/runbooks/<id>/files?name=shop-2.8.1.tgz" \
  -H "Authorization: Bearer $OPSKILLS_TOKEN" --data-binary @shop-2.8.1.tgz | jq -r .id)
curl -X POST https://ops.example.com/api/v1/runbooks/<id>/runs \
  -H "Authorization: Bearer $OPSKILLS_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"inputs\": {\"pkg\": \"$id\"}}"
```

The upload takes the role that can start the runbook (Operator), and answers with
`id`, `name`, `size`, `sha256` and `expires_at`. An upload waits an hour for its run and
is then removed; one run takes it, and a second one is refused.

Good to know:

- **A retry asks for the file again,** like a secret: the file went with the run.
- **Schedules can't give a file.** A runbook with a required file input can't have a
  schedule; with an optional one, a scheduled run has no file. A webhook can't give
  one either, and a runbook called by another gets none.
- **Hosts with the agent need agent 0.33.0 or later** to take a file, and 0.38.0 or
  later for a file over 7 MB. Older ones fail the host with a message saying so.
- A file's content is never in the run's output unless a step prints it, and never in
  the audit log.

### End the run early

A step can end things where it stands: this host's steps, or the whole run. Put it
behind a [condition](#conditions), or it ends them every time. In the editor, pick
**End the run**.

```json
{"name": "Already there", "end": {"status": "succeeded", "message": "Already at {{ inputs.version }}."},
 "when": [{"value": "{{ steps.check.outputs.version }}", "op": "equals", "to": "{{ inputs.version }}"}]}
```

| Field | What it is |
|---|---|
| `status` | `succeeded` (the default) or `failed`: how the host, or the run, ends |
| `message` | Why. It is shown in the output and on the run's page, and may use `{{ ... }}` references |
| `scope` | `host` (the default): this host's remaining steps are skipped, and other hosts go on. `run`: nothing more starts on any host |

- **This host (`host`).** The host ends as succeeded or failed right there. A host that
  ends as failed counts like any failed host: the run ends as failed, and the
  [rollout](#rollout) decides whether the hosts that haven't started still run.
- **The whole run (`run`).** Steps that are already going on other hosts finish; no
  further step starts, and hosts that haven't started are skipped. The run ends with the
  step's status, unless something had already failed: a failure stays a failure. The
  run's page says which step ended it, on which host, and `GET /runs/{id}` has that in
  `ended`. A step that is waiting for approval on another host keeps waiting until it is
  answered or times out.
- **It can't** retry, continue on error or have a timeout.

## Conditions

A step can say when it runs. In the editor, open **Only when** under the step and add
conditions; in the API and in files, list them under `when`. Every condition must hold.
When one doesn't, the step is **skipped**: the output says which condition didn't hold
and what the value was, and the host goes on with its next step.

```json
{"name": "Roll back", "run": "./rollback.sh",
 "when": [{"value": "{{ steps.deploy.status }}", "op": "equals", "to": "failed"}]}
```

A condition compares a `value` with `to`. Both may use `{{ ... }}` references.

| `op` | Holds when |
|---|---|
| `equals`, `not_equals` | The two are, or aren't, the same text |
| `contains`, `not_contains` | The value has, or hasn't, `to` somewhere in it |
| `matches`, `not_matches` | The regular expression in `to` is found, or isn't, anywhere in the value; anchor it with `^` and `$` to match all of it |
| `empty`, `not_empty` | The value is nothing but spaces, or has something in it. These take no `to` |
| `greater_than`, `less_than` | Both sides are numbers, and the value is the greater, or the lesser |

- **How an earlier step ended** is a value of its own: `{{ steps.<id>.status }}` is
  `succeeded`, `failed` or `skipped`. With [continue on error](#step-options) on the
  earlier step, a later one can clean up after a failure, as above.
- **What nobody set is empty.** In a condition, a step output or shared value that was
  never set counts as empty, so `empty` and `not_empty` can ask whether it is there.
  (Anywhere else, a step that reads one doesn't run.)
- **Another runbook's state.** Instead of `value`, a condition can name a runbook of the
  same workspace by its slug:

  ```json
  {"runbook": "nightly-backup", "op": "equals", "to": "succeeded"}
  ```

  Its state is `running` while it has a run going (queued or waiting for approval
  counts), otherwise how its last run ended (`succeeded`, `failed` or `cancelled`), or
  `never`. It takes `equals` and `not_equals`. The state is looked up when the step is
  reached; a slug that names no runbook fails the step, so a misspelling doesn't pass
  for "not running".
- **A condition that can't be checked fails the step:** text where `greater_than` needs
  a number, or a pattern that a value turned into something that isn't one.
- **Every kind of step can have conditions,** approval steps and steps that end the run
  included. A step skipped by its conditions sets no outputs.
- **Skipped is not failed.** A run whose steps were skipped by their conditions still
  succeeds.

## Using values in commands

There are two ways to use an input, or another run value, in a step.

**Template references** are replaced before the command runs. Each one becomes a
single, already quoted shell word, so a value can never turn into extra commands:

```sh
systemctl restart {{ inputs.service }}
echo "Deploying to" {{ inputs.region }} "on" {{ host.name }}
```

Don't put a reference inside quotes of your own: `"{{ inputs.service }}"` would keep
the quote marks in the value. Write it bare, as above.

| Reference | Value |
|---|---|
| `{{ inputs.<name> }}` | The input's value |
| `{{ host.name }}`, `{{ host.id }}` | The host the step runs on |
| `{{ host.attr.<key> }}` | The host's [attribute](inventory.md#attributes), like `{{ host.attr.env }}`; empty when the host doesn't have it |
| `{{ run.id }}`, `{{ run.started_by }}` | This run, and who started it |
| `{{ runbook.id }}`, `{{ runbook.name }}` | This runbook |
| `{{ steps.<id>.outputs.<name> }}` | What an earlier step handed on; see [Step outputs](#step-outputs) |
| `{{ steps.<id>.status }}` | How an earlier step on this host ended: `succeeded`, `failed` or `skipped`; see [Conditions](#conditions) |
| `{{ shared.<name> }}` | A value a step on any host of the run shared; see [Values every host can read](#values-every-host-can-read) |

Saving a runbook checks every reference, so a misspelled input name is caught
before anything runs. Other uses of double braces, like the Go templates in
`docker ps --format '{{.Names}}'`, are left as they are.

**Environment variables** are set in every step. Use them inside your own quotes:

| Variable | Value |
|---|---|
| `OPSKILLS_INPUT_<NAME>` | Each input, with the name in capitals, like `$OPSKILLS_INPUT_SERVICE` |
| `OPSKILLS_RUN_ID`, `OPSKILLS_STEP` | This run, and the step's number on this host |
| `OPSKILLS_HOST_ID`, `OPSKILLS_HOST_NAME` | The host the step runs on |
| `OPSKILLS_RUNBOOK_ID`, `OPSKILLS_RUNBOOK_NAME`, `OPSKILLS_STARTED_BY` | This runbook, and who started the run |

Vault secrets the runbook lists are environment variables too, named after the last
part of their name: `prod/db/DB_PASSWORD` is `$DB_PASSWORD`. A runbook uses the secrets
of its own [workspace](workspaces.md) and the shared secrets shared with it
(`shared/...`); a choice input can pick a secret's folder, like
`{{ inputs.env }}/DB_PASSWORD`. See [Vault](vault.md).

## Step outputs

A step can hand values to the steps after it on the same host. In a command, print a
line that starts with `::output`, then a name, `=` and the value:

```sh
echo "::output version=$(cat VERSION)"
```

Later steps read it through the step's id:

```sh
./deploy.sh {{ steps.build.outputs.version }}
```

- **Every step has an id.** It comes from the step's name (`Build the app` is
  `build_the_app`), or you set one: **Options > Step id** in the editor, `"id": "build"`
  in the API. An id is up to 40 lower case letters, digits or underscores. The runbook
  page shows each step's id next to its name. Give a step an id of its own if you may
  rename it later.
- **A reference works like any other**: in a command it becomes one quoted shell word,
  and it works in a copied file's content, a called runbook's inputs, an approval
  message and an HTTP step.
- **The `::output` line isn't shown.** The output says `Set output version.` in its
  place. The run page lists each step's outputs under the step, and `GET /runs/{id}`
  has them in each step's `outputs`, with the step's `id`.
- **A value is one line of up to 4 KB**, and a step can set up to 50 outputs. A name is
  letters, digits, `_` or `-`, starting with a letter or `_`. Setting a name again
  replaces its value. For more than that, write a file in the working folder: the steps
  of a run on a host share it.
- **Saving checks references**: an output must come from a step before the one that
  reads it.
- **A step doesn't run without its outputs.** If a step reads an output that was never
  set, it fails with `The step build set no output version.` instead of running with a
  hole in its command.
- **Each host has its own.** On several hosts, a step reads what the earlier steps set
  on its own host.
- **Only the last try counts** when a step is retried.
- **Secrets stay hidden.** If a value holds a vault secret, or matches one of the
  runbook's [masking patterns](#hiding-text-in-output), the run's record shows
  `••••••` in its place, while later steps still get the real value. Anything else you
  put in an output is kept with the run and shown on its page, so don't hand on a
  secret that nothing masks.
- **[Call steps](#call-another-runbook)** get the outputs the called runbook's steps
  set; when two of its steps use the same name, the later one wins.
- **[HTTP steps](#send-an-http-request)** set `status` and `body`, and offer
  `json.<path>` for a JSON answer.

### Capturing outputs from what a command prints

A command you can't change, or would rather not, can still hand on values: the step
takes them out of what the command printed. In the editor, open **Capture outputs**
under a command step; in the API and in files, list them under `capture`.

```json
{"id": "nginx", "name": "Which nginx", "run": "nginx -v 2>&1",
 "capture": [{"name": "version", "regex": "nginx/(\\d+\\.\\d+\\.\\d+)"}]}
```

```json
{"id": "release", "name": "Latest release", "run": "curl -fsS https://api.acme.example/releases/latest",
 "capture": [{"name": "tag", "json": "tag_name"}, {"name": "first_asset", "json": "assets.0.name"}]}
```

| Field | What it is |
|---|---|
| `name` | The output's name, read as `{{ steps.<id>.outputs.<name> }}` |
| `regex` | A regular expression. The first match in everything the step printed gives the value: its first group in brackets, or the whole match when the pattern has no group |
| `json` | A place in the step's standard output read as JSON: names and positions with dots between them, like `items.0.id` |
| `shared` | `true` shares the value with every host of the run as `{{ shared.<name> }}`, instead of setting a step output |

- **A pattern looks at both streams,** standard output and errors, in the order they were
  printed, as one text with line breaks. `(?m)` makes `^` and `$` match at each line,
  and `(?s)` lets `.` cross lines.
- **JSON is read from standard output alone,** so warnings on the error stream don't
  spoil it. The whole of it must be one JSON document.
- **Nothing found sets nothing.** The output says `Nothing captured for version: ...`
  and the step still succeeds. A later step that needs the value won't run without it;
  a [condition](#conditions) can ask whether it is there.
- **Captures are taken when the command ends,** whether it succeeded or failed, from the
  last try. An `::output` line for the same name is replaced by the capture.
- **Limits:** 10 captures a step, and the first 1 MB of what the step printed.
- **Command steps only.** An HTTP step has its answer as `body` and `json.<path>`
  already.

### Values every host can read

Outputs belong to one host. A **shared value** belongs to the run: any step that starts
after it was set reads it, on any host.

```sh
echo "::share artifact=https://files.acme.example/app-$VERSION.tgz"
```

```sh
./install.sh {{ shared.artifact }}
```

- **Set it** by printing `::share name=value`, like `::output`, or with a
  [capture](#capturing-outputs-from-what-a-command-prints) marked `shared`. A name is
  letters, digits or `_`, starting with a letter or `_`.
- **The last one set wins.** A step gets the values as they are when it starts.
- **Mind the order.** With hosts running at the same time, a host may reach the step
  that reads a value before another host has set it. Set it where that can't happen:
  from the first host of a one-at-a-time [rollout](#rollout), or from a canary. A step
  that reads a value nobody has set yet doesn't run and fails, as with outputs; a
  [condition](#conditions) sees it as empty, which is how "build once, install
  everywhere" is written:

  ```json
  [{"name": "Build", "run": "./build.sh", "when": [{"value": "{{ shared.artifact }}", "op": "empty"}]},
   {"name": "Install", "run": "./install.sh {{ shared.artifact }}"}]
  ```

- **The run keeps them:** its page lists the shared values, and `GET /runs/{id}` has
  them in `shared`, with secrets hidden as in outputs. Up to 50 values of 4 KB each.
- **A called runbook's shared values stay in its own run.** What it hands back to the
  call step are its outputs.

## Step options

Each step can change how it runs. In the editor, open **Options** under the step.

| Option | Default | What it does |
|---|---|---|
| `timeout_seconds` | The runbook's step timeout | Stops the step after this long. Seconds, or a duration like `90s`, `10m`, `2h` or `1h30m`; at most 1 day |
| `retries` | `0` | Tries a failed or timed out step again, up to 10 more times. A cancelled run is never retried |
| `retry_delay_seconds` | `0` | Waits between tries. Seconds or a duration; at most 1 hour |
| `continue_on_error` | `false` | If the step still fails, it is marked failed but the run goes on as if it had succeeded |

```json
{"name": "Wait for health", "run": "curl -fsS http://localhost:8080/healthz", "retries": 5, "retry_delay_seconds": "10s"}
```

The runbook's own `timeout_seconds` (the default for every step) accepts the same
duration strings.

## When a step fails

A step fails when it exits with a code other than 0, times out, or can't start (for
example, because its host is offline). Retries come first. If the step still fails
and doesn't continue on error, the runbook's `on_step_failure` setting decides
what happens next:

| `on_step_failure` | Effect |
|---|---|
| `stop` (default) | Every later step is skipped, on this host and on hosts after it. The run fails |
| `finish_then_fail` | Every later step still runs, then the run is marked failed. Use it when the last steps clean up |

On an enrolled host, each run has a working folder that later steps can use. Agents
from 0.4.0 keep it after a failed step when a retry or a later step will still run
there. Older agents remove it after any failed step; upgrade them to keep files
between those steps.

## A limit for the whole run

A step's timeout stops a step that hangs. A **run timeout** stops a whole run that takes
too long, whatever it is doing: a slow rollout over many hosts, a retry loop, or a wait
for an approval nobody answers.

```json
{"name": "Nightly backup", "run_timeout_seconds": "2h", "steps": [...]}
```

In the editor it is **Run timeout**, next to the step timeout: seconds, or a duration
like `30m` or `2h`, up to 30 days. Left empty, a run has no limit.

- **The clock starts when the run starts running**, not while it waits in the queue for
  a free slot, and it keeps going through every step, every host and any wait for
  approval.
- **Past the limit, the run is stopped the way Cancel stops it**: the step in progress
  is stopped along with the processes it started, later steps and hosts are skipped,
  and a run it called is cancelled.
- **It ends as failed**, not cancelled, with the error
  `The run took longer than its limit of 2 hours.` A **failed** notification fires, and
  a script that reads statuses sees a failure. The step that was stopped isn't tried
  again.
- The run page shows the limit in the run's summary, and the run has it as
  `run_timeout_seconds`.

## On and off, and one run at a time

Two settings under **Runs** in the editor decide whether a runbook may start:

```json
{"name": "Back up the database", "enabled": true, "one_at_a_time": true, "steps": [...]}
```

| Setting | Meaning |
|---|---|
| `enabled` | `true` by default. **Off** (`false`), nothing starts it: not **Run now**, the API, its schedules, its webhooks, a retry, or a call from another runbook. Starts answer `409` with "This runbook is turned off"; a calling step fails saying so. The runbook page shows a banner, and its schedules show as paused. Turn it off while you change what it works on, or to retire it without losing its history |
| `one_at_a_time` | `false` by default: runs of a runbook can overlap. **On**, a start while a run of it is still going (queued, running, or waiting for approval) is refused with `409` and the number of that run; a schedule skips that time. Use it for work that mustn't run twice at once, like backups and deploys |

Through the API, leaving either setting out of a `PUT` keeps what the runbook had.

Runs that another runbook calls are part of their caller: they don't count as the one
run, and a call isn't refused because a run is going. Being off does stop calls.

**Copying a runbook.** **Duplicate** on a runbook's page opens the editor with a copy,
named "Copy of ...". Its schedules come along switched off, so the copy doesn't run by
itself until you turn them on; webhooks aren't copied, because each has its own secret
URL.

## Schedules

A runbook can run by itself: repeating on a cron expression, or once at a set time.
In the editor, use **Add schedule** under the steps.

```json
"schedules": [
  {"name": "nightly", "cron": "0 3 * * *", "timezone": "Europe/Berlin", "inputs": {"env": "prod"}},
  {"name": "after the freeze", "at": 1798761600000}
]
```

| Field | What it is |
|---|---|
| `cron` | 5 fields: minute, hour, day of month, month, day of week, like `0 9 * * 1-5` for weekdays at 09:00. Names such as `@hourly` and `@daily` work too |
| `at` | Or a one-time run: epoch milliseconds, or a time with its offset like `"2026-12-01T03:15:00Z"` (the editor takes a date and time) |
| `timezone` | The IANA time zone the cron expression is read in, like `UTC`, `Europe/Berlin` or `America/New_York`. Times follow daylight saving: `0 3 * * *` is 03:00 local all year |
| `inputs` | Values for the runbook's inputs. Secret inputs can't be stored in a schedule, so a runbook with a required secret input can't be scheduled |
| `name` | Optional label; runs it starts show `schedule <name>` as who started them |
| `enabled` | Default `true` |

A runbook can have up to 10 schedules. Runs they start have the trigger `schedule`
and use the runbook's targets, rollout and secrets like any other run.

How the scheduler behaves:

- It checks every few seconds and starts each run once, even across restarts.
- Times that pass while the server isn't running are skipped, not replayed. If the
  scheduler falls behind, it starts one run for the latest due time, not one for
  each missed time.
- A one-time schedule runs once, then shows as done. It can stay on the runbook; a
  new one-time schedule has to be in the future.
- If a run can't start (for example, no host matches the targets), the runbook page
  shows the reason under **Schedules**.

- A schedule fires for times after it was saved. Adding a nightly 02:30 schedule at
  09:00, changing its time, or switching it (or its runbook) back on never starts a
  run at once for the 02:30 that already passed.
- A runbook that [runs one at a time](#on-and-off-and-one-run-at-a-time) skips a
  scheduled time while a run of it is still going, and the runbook page says so. A
  runbook that's off skips its schedules silently.
- While [new runs are paused](maintenance.md), for the server or the runbook's
  workspace, a schedule skips its times and shows the pause as the reason. Skipped times
  are not made up after the resume.

The editor shows the next times as you type. Through the API,
`GET /api/v1/runbooks/{id}/schedules` lists each schedule's next times, last run
and last error, and `POST /api/v1/schedules/preview` with `{"cron": ..., "timezone": ...}`
returns the next five times without saving anything.

## Webhooks

A webhook is a secret URL that another system, like CI, GitHub or a monitoring
tool, calls to start the runbook. On the runbook page, use **New** under
**Webhooks**. The URL is shown once; only a hash of its secret part is stored, so
if you lose it, give the webhook a new URL (the arrows icon) and the old one stops
working.

Calls are a `POST` with a JSON body and need no sign-in:

```bash
curl -X POST -H 'Content-Type: application/json' \
  -d '{"repository": {"name": "shop"}, "after": "9f2c1e7"}' \
  https://ops.example.com/api/v1/hooks/owh_...
```

**Inputs** come from the body. For each runbook input, give a dotted path into
the JSON, like `repository.name`, `after` or `commits.0.id` (array positions are
numbers). Strings are used as they are; numbers, booleans and objects as JSON. An
input with no path, or whose path isn't in the body, gets its default, and a
required input without one fails the call. Values are checked like any other run's
inputs, and expand quoted in commands.

**Signatures.** Turn on **Require a signature** and the server makes a signing
secret, shown once and kept encrypted with the vault key. Each call must then send
the HMAC-SHA256 of the exact body, as hex:

```bash
sig=$(printf %s "$body" | openssl dgst -sha256 -hmac "$secret" | sed 's/.* //')
curl -X POST -H "X-OpSkills-Signature: sha256=$sig" -d "$body" https://ops.example.com/api/v1/hooks/owh_...
```

GitHub sends the same signature as `X-Hub-Signature-256`, which also works. To use
OpSkills from a GitHub repository, add a webhook there with the OpSkills URL,
content type `application/json`, and the signing secret.

| Answer | Why |
|---|---|
| `202` | A run started: `{"run_id": "...", "status": "queued"}` |
| `400` | The body isn't JSON, or an input is missing or not valid |
| `401` | Signing is on and the signature is missing or wrong |
| `404` | No webhook has this URL (also for a URL that was replaced) |
| `409` | The webhook is turned off, the runbook is [off, or runs one at a time](#on-and-off-and-one-run-at-a-time) and a run is still going, or no host matches the runbook's targets |
| `413` | The body is over 256 KB |

The runbook page shows each webhook's last call: the run it started, or why it
didn't. The last 20 calls are kept and returned by
`GET /api/v1/runbooks/{id}/webhooks`. Runs from a webhook have the trigger
`webhook` and show `webhook <name>` as who started them. A runbook can have up to
20 webhooks, and deleting the runbook deletes them.

## Notifications

Tell people about a runbook's runs: by email, in a chat channel, or through a
[plugin](plugins.md#notifications-from-plugins), like one that comments on an issue. In the editor,
use **Add notification** under the steps, pick when (**Started**, **Succeeded**,
**Failed**, **Running long** with a number of minutes, **Waiting for approval**) and
where, then **Send a test** to check it before saving.

```json
"notifications": [
  {"on": ["failed", "slow"], "slow_after_seconds": 1800, "webhook": "https://hooks.slack.com/services/..."},
  {"on": ["failed"], "email": ["oncall@example.com"]}
]
```

| Field | What it is |
|---|---|
| `on` | Any of `started`, `succeeded`, `failed`, `slow` and `waiting` (an [approval step](#wait-for-approval) is waiting; sent each time a run starts waiting) |
| `slow_after_seconds` | With `slow`: how long a run may take before it counts as slow. Sent once per run, while it's still running |
| `webhook` | A URL that gets a JSON `POST`. It can come from the vault, whole or in part: `"{{ secrets.CHAT_WEBHOOK_URL }}"` ([why](runbook-files.md#keep-notification-addresses-out-of-files)) |
| `headers` | Extra headers for the webhook, up to 10: `[{"name": "X-Api-Key", "value": "{{ secrets.ACME_API_KEY }}"}]` |
| `body` | A custom JSON body for the webhook, as a string (see below) |
| `auth` | Sign the webhook call in: `{"type": "bearer", "secret": "HOOK_TOKEN"}` or `{"type": "basic", "username": "ops", "secret": "HOOK_PASSWORD"}` |
| `email` | Or up to 20 addresses; email must be set up first ([how](install.md#sending-email)) |
| `plugin` | Or one of a plugin's notifications: `{"name": "acme-desk", "notify": "comment", "connection": "acme-desk-prod", "settings": {...}}` ([how](plugins.md#notifications-from-plugins)) |
| `enabled` | Default `true` |

A runbook can have up to 10. Runs that a call step starts don't send their own
notifications; the run that called them does. Cancelled runs send nothing.

**Webhooks** get a JSON body with a one-line `text`, which Slack, Mattermost and
Google Chat incoming webhooks show as a message (and the same line as `content`,
which Discord shows), plus the details for anything else:

```json
{
  "event": "failed",
  "text": "Nightly backup failed: run #2fb870, step \"upload\" on db-1, after 12 seconds. https://ops.example.com/#/runs/...",
  "runbook": {"id": "...", "name": "Nightly backup"},
  "run": {"id": "...", "number": "2fb870", "status": "failed", "trigger": "schedule", "started_by": "schedule nightly",
          "started_at": 1795000000000, "finished_at": 1795000012000, "url": "https://ops.example.com/#/runs/...",
          "failed_step": {"name": "upload", "host": "db-1", "exit_code": 2}, "error": null},
  "output_tail": ["bucket not found", "Step failed with exit code 2."]
}
```

**Headers and sign-in.** For receivers that need a key or a token, add headers
and pick a sign-in. A header value can include a vault secret as
`{{ secrets.NAME }}`; **Bearer token** sends `Authorization: Bearer <secret>`, and
**User name and password** sends basic sign-in with the secret as the password.
Only the secret's name is saved with the runbook; its value is read from the vault
when the message goes out, and kept out of any recorded error. A secret in use
can't be deleted from the vault. `Host`, `Content-Type`, `Content-Length`,
`Connection`, `Transfer-Encoding` and `X-OpSkills-Event` are set by OpSkills.

**Custom body.** Some receivers want their own format, like an alerting service's events API.
Under **Body**, pick **Custom** and write the JSON to send. Any string in it can
use placeholders, which take the same fields as the default body:

| Placeholder | Value |
|---|---|
| `{{ text }}`, `{{ event }}` | The one-line message, and `started`, `succeeded`, `failed`, `slow` or `waiting` |
| `{{ runbook.id }}`, `{{ runbook.name }}` | The runbook |
| `{{ run.id }}`, `{{ run.number }}`, `{{ run.status }}`, `{{ run.trigger }}`, `{{ run.started_by }}`, `{{ run.url }}`, `{{ run.error }}` | The run |
| `{{ run.started_at }}`, `{{ run.finished_at }}`, `{{ run.duration_seconds }}` | Epoch milliseconds, and seconds |
| `{{ run.failed_step.name }}`, `{{ run.failed_step.host }}`, `{{ run.failed_step.exit_code }}` | The step that failed |
| `{{ run.inputs.NAME }}` | An input value (secret inputs are masked) |
| `{{ run.shared.NAME }}` | A value the run's steps [shared](#values-every-host-can-read), as the run has it when the message goes out |
| `{{ output_tail }}` | The last 20 output lines of a failed run |
| `{{ secrets.NAME }}` | A vault secret by its full name, like `{{ secrets.prod/ACME_API_KEY }}` or `{{ secrets.shared/ACME_API_KEY }}`, read when the message goes out |

A string that is exactly one placeholder takes the value as it is, so
`"{{ run.failed_step.exit_code }}"` becomes a number and `"{{ output_tail }}"` a
list. Placeholders inside longer text are written in (a list as lines, a missing
value as nothing). Values are always escaped, so the result is valid JSON. The body
is checked when you save: it must be a JSON object or array, at most 16 KB, using
only these placeholders. **Send a test** fills it with example values.

For example, to open an alert in Acme, a made-up alerting service, when a run
fails, and close it when the runbook next succeeds, use two webhook notifications
to Acme's events URL (say `https://events.acme.example/v2/enqueue`), with its key
in the vault as `ACME_ROUTING_KEY`. The first, on **Failed**, can start from
**Start from the Acme example** in the editor:

```json
{
  "routing_key": "{{ secrets.ACME_ROUTING_KEY }}",
  "event_action": "trigger",
  "dedup_key": "opskills-{{ runbook.id }}",
  "payload": {"summary": "{{ text }}", "source": "opskills", "severity": "error",
              "custom_details": {"failed_step": "{{ run.failed_step.name }}", "output": "{{ output_tail }}"}},
  "links": [{"href": "{{ run.url }}", "text": "Open the run in OpSkills"}]
}
```

The second, on **Succeeded**, sends the same key and dedup key with the action
that resolves, like
`{"routing_key": "{{ secrets.ACME_ROUTING_KEY }}", "event_action": "resolve", "dedup_key": "opskills-{{ runbook.id }}"}`.
For a real service, use the URL and field names its API documents. Set `server.public_url`
so `run.url` has a value.

The header `X-OpSkills-Event` names the event. `output_tail` holds the last 20
output lines of a failed run (secret values are already masked) and is empty
otherwise. Links need `server.public_url` set. A receiver that is down or answers
`5xx` or `429` is tried twice more; any other answer outside `2xx` counts as failed.

**Emails** have the same line as the subject and first line, then the runbook,
who started it, how long it took, the inputs (secret ones masked) and, for
failures, the last output lines.

Sending never holds up a run. The run page lists each notification it sent and
whether it got through, with the reason if it didn't, and what a plugin said it did. Webhook URLs are often
secret themselves (as Slack's are), so only their host is shown there and in logs. The
URL itself is part of the runbook, which everyone who can see the runbook can read, and
it is in the runbook's file. To keep it out of both, store it in the vault and write
`{{ secrets.NAME }}` as the URL.

## Running on several hosts

A runbook that runs on hosts runs every step on each host, in order. The `targets`
decide which hosts, and the `rollout` decides how they take turns.

### Choosing hosts with a filter

`targets` names hosts three ways, and a run goes to every host any of them names:
`hosts` (by id, including `local` for the OpSkills server), `tags` (any of them),
and `filter`, an expression checked against every host of the workspace when the run
starts:

```json
"targets": {"filter": "tags:web,api !tags:staging os:debian*"}
```

| Part | Meaning |
|---|---|
| `key:value` | The host's field matches the value. Keys: `tags`, `name`, `hostname`, `os`, `arch`, or an [attribute](inventory.md#attributes) like `env` |
| `key:a,b` | Any of the values matches |
| `*`, `?` | Any run of characters, any one character |
| `!key:value` | The host must not match |
| `value` alone | Short for `name:value` |
| spaces | Separate terms; a host must match every term |

Matching ignores case, values can't contain spaces, and a filter never picks the
OpSkills server. A host without an attribute doesn't match `env:prod` and does match
`!env:prod`. Tags include those from [inventory sources and tag rules](inventory.md).
Hosts an inventory source only lists (no agent yet) are skipped, and the run page
names them. Saving checks the filter. In the editor, the field under **Run on**
shows which hosts it matches as you type; the API offers the same preview with
`GET /api/v1/hosts?filter=<expression>`.

### Only some of the hosts

`pick` runs on a number of the targeted hosts, chosen by chance each time a run starts
(**Only some of them** under **Run on**):

```json
"targets": {"tags": ["web"], "pick": 3}
```

Every host the targets name and something can reach has the same chance. The run lists
the hosts it goes to, and names the ones it left out, on its page and as `not_picked`
in the API. With fewer hosts than the number, the run goes to all of them. Use it to
spread a check or a restart over a fleet a few hosts at a time, or to try a change on
a sample. A [retry](#retrying-hosts-that-didnt-finish) goes to the hosts of the run it
retries; it doesn't choose again.

### Rollout

The `rollout` setting decides how the hosts take turns. In the editor it's the **Rollout** card,
shown when **Run on** is set to hosts.

| Field | Default | What it does |
|---|---|---|
| `mode` | `sequential` | `sequential`: one host at a time. `parallel`: many hosts at once. `batches`: a group of hosts at a time; the next group starts when the whole group is done. `tiers`: the hosts with the same value of an attribute at a time; see [Tiers](#tiers) |
| `max_parallel` | `0` (all) | Parallel and tiers modes only: the most hosts running at once (in tiers mode, of one tier) |
| `batch_size` | | Batches mode only, required: a number of hosts like `5`, or a share like `"25%"` (rounded up, at least 1) |
| `canary` | `0` | Hosts that run first, on their own, before any other host starts. A failed canary with the default failure setting stops the rollout there |
| `pause_seconds` | `0` | Wait after the canary and between batches or tiers. Seconds or a duration like `30s`; at most 1 hour |
| `on_host_failure` | follows `on_step_failure` | `stop`: hosts that haven't started are skipped. `continue`: the other hosts still run. Hosts already running always finish |
| `order_by` | | The order the hosts run in: `name`, or an [attribute](inventory.md#attributes) like `rank`. See [The order of the hosts](#the-order-of-the-hosts) |
| `order` | `ascending` | With `order_by`: `ascending` or `descending` |

```json
"rollout": {"mode": "batches", "batch_size": "25%", "canary": 1, "pause_seconds": "1m"}
```

With 9 hosts, that runs one canary host, waits a minute, then runs batches of 3
hosts (25% of 9, rounded up), waiting a minute between batches. The run log
announces each wave, like `Canary: web-1` and `Batch 2 of 3: web-5, web-6, web-7`.

A host fails when one of its steps fails and doesn't continue on error. The run
then ends as failed whatever the rollout does next. When `on_host_failure` is unset,
a runbook that stops at a failed step also stops starting hosts, and one set to
finish then fail lets the other hosts run: the same as before rollouts existed.
Cancelling a run stops every host that is running.

### The order of the hosts

Without `order_by`, a run's hosts go in the order the **Hosts** page lists them: the
OpSkills server first when it is a target, then hosts with the agent, then hosts from
inventory sources. `order_by` puts them in an order of your own (**Order hosts by** on
the Rollout card):

```json
"rollout": {"order_by": "rank", "order": "descending", "canary": 1}
```

| The hosts have | They run |
|---|---|
| Values that are numbers (`1`, `2.5`, `10`) | First, by size |
| Other values (`blue`, `rack-2`) | After the numbers, as text. Numbers inside text count as numbers, so `rack-2` comes before `rack-10` |
| The same value | By name |
| No value for it | Last, by name, whichever way the order goes |

`order_by: name` goes by the hosts' names, read the same way: `web-2` before `web-10`.
`descending` turns the values round, and keeps the hosts without one last.

The order is what every mode works through: one by one in that order, batches cut from
it, and the **canary hosts are the first in it**. Give the hosts you can best afford to
lose the lowest rank, and they go first. A [retry](#retrying-hosts-that-didnt-finish)
keeps the order.

### Tiers

`tiers` runs the hosts one value of `order_by` after another: every host with the first
value together, and the hosts with the next value only when all of those have ended.

```json
"rollout": {"mode": "tiers", "order_by": "role", "order": "descending", "max_parallel": 2}
```

With three hosts whose `role` is `replica` and one whose `role` is `primary`, that runs
the replicas first (`replica` comes after `primary` as text, and the order is
descending), two at a time, and the primary when the last replica has ended. Hosts
without the attribute are the last tier. The run log announces each one, like
`Tier 1 of 2: role replica: db-2, db-3, db-4`.

- `tiers` needs `order_by`, and an attribute rather than `name` to be of use: every
  host has its own name, so by name each host is a tier of its own.
- Numbers that are equal are one tier however they are written (`1` and `1.0`).
- `canary` hosts come out of the first tier and run before it. `pause_seconds` waits
  between tiers.
- A host that fails in a tier stops the tiers after it, unless `on_host_failure` is
  `continue`.

### Retrying hosts that didn't finish

When a run ends with hosts that didn't finish well (a step failed and doesn't
continue on error, or the host was skipped or cancelled), its page offers
**Retry N hosts**. That starts a new run of the runbook on just those hosts, with
the same input values. Secret inputs are never stored, so the form asks for them
again. The retry uses the runbook as it is now, so you can fix a step first, and
it links back to the run it retries.

Through the API: `POST /api/v1/runs/{id}/retry`, with an optional body
`{"inputs": {...}}` for new or secret values.

## Output

Each line of output is kept with its time, host, step and stream: `stdout`, `stderr`
(shown in amber) or `system` (OpSkills' own messages, like "Step 2: restart", retries
and why a step failed, shown in violet).

### Reading a run's output

The run page streams output live and keeps the newest line in view while **Follow new
output** (the arrow above the output) is on; scroll up to read and it stops, scroll back to the end and it follows again.

- **Find in output** searches the whole run as you type, highlights every match and
  shows where you are (`3/12`); Enter and Shift+Enter, or the arrows, move between
  matches. The funnel button shows only the matching lines.
- **Errors** shows only stderr plus the system lines of steps that failed or were
  cancelled, so you see what went wrong and why the step stopped.
- Click a step on the left to see only its output; on runs over several hosts, pick a
  host.
- Turn line wrapping and times off for long lines or a narrow screen.
- **Quiet** appears when a step keeps lines quiet, and shows them all; see
  [Quiet steps](#quiet-steps).
- The download button saves what is shown as a `.log` file.

Long runs stay smooth: lines out of sight aren't drawn until you scroll to them.

### Keeping the exact order

A command's stdout and stderr are two separate pipes, read at the same time. Lines from
each pipe stay in order, but an error line can show up a few lines before the normal
output written just before it. That's the price of telling errors apart.

When the order matters more, turn on **Keep exact order** in the runbook's settings
(`"exact_order": true`). Each step then sends stderr into stdout, so every line stays
exactly where it was written; errors are no longer shown apart, and the **Errors**
filter is hidden for those runs. It works the same on the OpSkills server, through the
agent and over SSH.

### Hiding text in output

Vault secrets used by a run (and each line of a multi-line one) are always replaced with
`••••••` before output is shown or stored. To hide other text, like a password a tool
prints or a token in a URL, list regular expressions under **Hide in output**
(`"mask"`), one per line:

```json
"mask": ["password=\\S+", "Authorization: .*", "token=[A-Za-z0-9]+"]
```

Every match is replaced with `••••••`, on every host, before the line is kept. Up to 20
patterns of up to 200 characters each; a pattern that matches empty text (like `.*`
alone) is refused, since it would hide nothing useful. The syntax is that of the Rust
[`regex`](https://docs.rs/regex/latest/regex/#syntax) crate: no look-around or
back-references. A run keeps the patterns it started with, so changing them later
doesn't change what earlier runs stored.

### Quiet steps

Some steps print a lot that nobody reads unless something goes wrong. Under **Show the
output**, a step keeps its lines quiet (`"output"` with `"quiet"`):

| `quiet` | Which lines are quiet |
|---|---|
| `all` | Everything the step prints |
| `matching` | The lines `quiet_pattern` matches: hide the noise |
| `not_matching` | Every other line: keep the summary |

```json
{"name": "Build", "run": "make all",
 "output": {"quiet": "not_matching", "quiet_pattern": "^(warning|error|RESULT)"}}
```

Quiet lines are kept like any others. The run page folds them into one row, like
`38 quiet lines`, that opens when you click it; **Quiet** in the toolbar shows them all,
and a search finds them. **When the step fails, all of it is shown**, so the detail is
there when it's needed. The pattern is a regular expression found anywhere in a line.
What OpSkills says itself (the violet lines) is never quiet.

### Highlighting text

A highlight colors the text a regular expression matches, so the lines that matter stand
out. Give the runbook highlights for every step under **Highlight in output**
(`"highlight"`), and a step its own under **Show the output**:

```json
"highlight": [{"pattern": "ERROR|FATAL", "color": "red"}, {"pattern": "\\d+%", "color": "blue"}],
"steps": [
  {"name": "Disks", "run": "df -h",
   "output": {"highlight": [{"pattern": "(\\S+) is (full)"}]}}
]
```

- The colors are `amber` (when left out), `red`, `green`, `blue` and `purple`.
- A pattern without groups colors everything it matches. With groups in brackets, only
  the groups are colored: `(\S+) is (full)` colors the two words and leaves ` is `.
- A step's own highlights come before the runbook's, and where two overlap the first
  keeps the text. Up to 10 for a step and 10 for a runbook; a pattern that matches empty
  text is refused.
- Highlights are found when a line is stored, after secrets are hidden, and kept with
  the line. Changing them later doesn't change earlier runs.

### Tables, JSON and Markdown

A step's output can be drawn as more than text. Under **Show the output**, **Show it
as** (`"output"` with `"view"`) draws everything the step prints on standard output as
one thing:

| `view` | What the step prints | What the run page draws |
|---|---|---|
| `csv` | Lines of comma-separated values; the first line names the columns | A table |
| `json` | JSON | A table for a list of objects or for one object; anything else laid out with indents |
| `keyvalue` | Lines of `key=value` | A table of two columns |
| `markdown` | Markdown | Headings, lists, emphasis, code, links and tables |

```json
{"name": "Disk use", "run": "echo mount,use; df -P | awk 'NR>1 {print $6\",\"$5}'",
 "output": {"view": "csv"}}
```

To draw only a part of the output, leave the view out and have the step print a
`::view` line before that part and `::endview` after it. Those two lines aren't shown:

```sh
echo "Checking the pool"
echo "::view json"
curl -fsS https://lb.acme.example/pools/web
echo "::endview"
echo "Done"
```

- Each block has **Show as text** to see what was printed. A block that can't be read
  as its kind (JSON with a mistake in it) is shown as text, with a line saying so; so
  is one of more than 2,000 lines.
- While you search, every block is shown as text, so a match inside one can be found.
- **HTML is never drawn.** Markup a step prints stays text, in Markdown too, and a link
  opens only an `http://` or `https://` address, in a new tab.
- The lines themselves are kept as text: downloads, the API and notifications see what
  the step printed.
- A block left open ends with its step, and each try of a retried step has its own.

`output` is for steps that run a command and for a [plugin's steps](#run-a-plugins-step).

### Output limit

A run keeps up to 20,000 lines of output (system lines included). A runbook can set a
lower limit and choose what happens when a run reaches it:

```json
"output_limit": {"lines": 5000, "action": "fail"}
```

`truncate` (the default) keeps the run going and drops further output. `fail` stops
the step that is running, skips the rest and marks the run failed.

### Reading output through the API

`GET /api/v1/runs/{id}/logs` returns `{"lines": [...], "more": false, "total": 3004}`:
up to `limit` lines (5,000 by default, 20,000 at most), `more` when more lines match,
and `total`, the lines the run has kept. Each line is
`{"seq", "ts", "step", "host", "stream", "line"}`, plus, when they apply, `"quiet": true`
(one of its step's [quiet lines](#quiet-steps)), `"marks"` (its
[highlights](#highlighting-text): `[start, end, "color"]` each, counted in UTF-16 units
as JavaScript counts), and `"view"` with `"block"` (the kind of
[block](#tables-json-and-markdown) the line is part of, and the `seq` of the block's
first line). It takes these filters, which can be combined:

| Parameter | Lines returned |
|---|---|
| `after=N` | After sequence number `N`, going forward (for paging and polling) |
| `tail=N` | The last `N` matching lines |
| `before=N` | Matching lines before `N`, going back (with `limit`; for paging back from a `tail`) |
| `step=N` | Of step `N` (its index in the run's `steps`) |
| `host=NAME` | From one host |
| `stream=stdout,stderr` | Of these streams (`stdout`, `stderr`, `system`) |
| `errors=true` | stderr, plus the system lines of steps that failed or were cancelled |
| `q=TEXT` | Containing this text, ignoring case |
| `quiet=hide` | Without the steps' quiet lines, except those of steps that failed or were cancelled |

`GET /api/v1/runs/{id}/logs.txt` takes the same filters and downloads the lines as a
text file, one per line: time, host, step name, stream and text, separated by tabs.
Add `raw=true` for the text alone:

```bash
curl -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  "https://opskills.example.com/api/v1/runs/$RUN/logs.txt?errors=true&raw=true"
```
