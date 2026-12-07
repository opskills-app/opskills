# Run a command without a runbook

Sometimes you need an answer now: is the disk full on the web servers, which version is
running, what does the service's status say. **Run a command** runs a command once, on
the hosts you pick, without writing a runbook first. It is still a run like any other:
kept in the history with its output, listed in the audit log, and masked the same way.

- [In the web app](#in-the-web-app)
- [Who can do it](#who-can-do-it)
- [What it keeps](#what-it-keeps)
- [Run it again, or save it as a runbook](#run-it-again-or-save-it-as-a-runbook)
- [API](#api)

## In the web app

Open **Runs** and press **Run a command** (or press `Cmd+K` and type "Run a command").

| Field | What it is |
|---|---|
| **Command** | What to run, with `/bin/sh`. Several lines are fine. `{{ host.name }}` and the other [run values](runbooks.md#using-values-in-commands) work; there are no inputs |
| **Run on** | The OpSkills server, or hosts: by name, by tag, or with a [filter](runbooks.md#choosing-hosts-with-a-filter) like `tags:web env:prod` |
| **Rollout** | With several hosts: one at a time, all at once, in batches or in tiers, in an order you choose, as for a [runbook](runbooks.md#rollout) |
| **Name** | What the history calls the run. Left empty, it is the command's first line |
| **Timeout** | How long the command may take on each host. 10 minutes when left empty |
| **Run timeout** | An optional [limit for the whole run](runbooks.md#a-limit-for-the-whole-run), over all hosts |
| **Secrets** | Vault secrets the command gets as environment variables. It gets none unless you pick them |

Press **Run**. The run page opens and the output streams in, host by host.

The command runs the way a runbook's step does: as root on a host with the agent or
over SSH, and as the server's own user on the OpSkills server, in workspaces that
[may run there](workspaces.md#running-on-the-opskills-server).

## Who can do it

**Editors and Admins** of the workspace. A command typed in is a command nobody
reviewed as a runbook, and an Editor could write the same command into a runbook
anyway. Operators run runbooks as they are, so they can't run a command, and they can't
retry one either.

An API token works too, with its owner's role.

## What it keeps

- **The run**, with trigger `adhoc`: who ran it, when, on which hosts, each host's
  result, and the whole command. The **Runs** page lists it by its name with the trigger
  **Command**, and the trigger filter finds all of them.
- **The output**, like any run's, with the picked secrets masked. It follows the
  workspace's [retention](history.md) like other runs.
- **The audit log**: `run.adhoc`, with who ran it, on how many hosts, and the command's
  first line. See [Audit log](audit.md).

Runbook settings that a command doesn't have: inputs, several steps, schedules,
webhooks, notifications, masking patterns and "one run at a time". If you want those,
save it as a runbook.

## Run it again, or save it as a runbook

On the run's page:

- **Retry N hosts** runs the same command again on the hosts that didn't finish.
- **Run again** opens **Run a command** with the command, hosts and settings filled in,
  to run as it is or change first.
- **Save as runbook** opens the runbook editor with the command as its one step, and
  the same hosts, rollout, timeouts and secrets. Give it a name, add inputs or steps,
  and save: from then on Operators can run it, and it can have a schedule.

## API

```bash
curl -X POST -H "Authorization: Bearer $OPSKILLS_TOKEN" -H 'Content-Type: application/json' \
  -d '{"command": "df -h /", "targets": {"filter": "tags:web"}, "timeout_seconds": "30s"}' \
  https://ops.example.com/api/v1/runs/adhoc
```

`POST /api/v1/runs/adhoc` (Editor) starts the run and answers `201` with it, like
starting a runbook. Add `?workspace=<id>` for a workspace other than Default.

| Field | What it is |
|---|---|
| `command` | The command. Required |
| `name` | The run's name in the history; the command's first line when left out |
| `targets` | `{"hosts": [...], "tags": [...], "filter": "...", "pick": 3}`, as in a runbook. Left out, the OpSkills server |
| `rollout` | As in a runbook |
| `timeout_seconds` | The command's timeout on each host: seconds, or like `"90s"`. 10 minutes when left out |
| `run_timeout_seconds` | A limit for the whole run |
| `secrets` | Names of vault secrets to hand the command |

The run it answers with has `"trigger": "adhoc"`, an empty `runbook_id`, the name in
`runbook_name`, the command in `steps[0].run`, and `adhoc.targets` with the targets as
given. `GET /api/v1/runs?trigger=adhoc` lists these runs, and
`POST /api/v1/runs/{id}/retry` runs one again on the hosts that didn't finish.

Answers: `400` for an empty command, an unknown secret or host, or a bad filter; `403`
for someone who isn't an Editor; `409` when no host matches the targets.
