# Pause new runs, and stop the server safely

Sometimes nothing new should start: you are about to upgrade OpSkills, a risky change is
going on, or a team has a change freeze. A **pause** stops new runs and leaves the ones
already going alone. When they have ended, the server can be stopped without cutting
anything off.

- [Pause in the web app](#pause-in-the-web-app)
- [What a pause does](#what-a-pause-does)
- [Upgrade or restart without losing runs](#upgrade-or-restart-without-losing-runs)
- [What a stop does to runs](#what-a-stop-does-to-runs)
- [Let the server wait when it stops](#let-the-server-wait-when-it-stops)
- [Who can do it](#who-can-do-it)
- [Audit log and metrics](#audit-log-and-metrics)
- [API](#api)
- [Upgrading to 0.28.0](#upgrading-to-0280)

## Pause in the web app

There are two pauses, and they work the same way:

| Pause | Where | Who | What it holds |
|---|---|---|---|
| The whole server | **Settings > Server > Maintenance** | Server admins | Every workspace |
| One workspace | **Settings > Workspace > Pause \<workspace\>** | The workspace's Admins | That workspace only |

1. Write a **message for everyone**, for example `Upgrade at 14:00, back in half an hour`.
2. Choose **how long**: until someone resumes, for a length of time, or until a time you
   pick. With an end, new runs resume by themselves.
3. Press **Pause new runs**.

Everyone sees a banner on every page, with who paused, the message and when runs resume.
The card shows what is going now: `1 run is going`, then `Nothing is running. It is safe
to stop or upgrade the server.` Press **Resume new runs** to lift the pause.

A pause is kept with the server's data, so it still holds after a restart.

## What a pause does

| | While paused |
|---|---|
| Runs already going | Carry on to their end, steps that call other runbooks included |
| Queued runs | Wait, and start after the resume |
| Runs waiting for approval | Can still be approved or rejected, and then carry on |
| **Run now**, **Run a command**, **Retry**, and the API | Refused with `503` and the pause's message |
| Inbound webhooks | Refused with `503`; a sender that retries will try again |
| Schedules | Skip their times. Skipped times are **not** made up later, and the schedule shows why it didn't start |

A start that is refused answers like this:

```json
{ "status": 503, "detail": "New runs are paused on this server by admin: Upgrade at 14:00. They resume at 2026-11-30 14:30 UTC." }
```

A one-time schedule whose time falls in a pause doesn't run. Set it again afterwards.

## Upgrade or restart without losing runs

1. **Pause** new runs (**Settings > Server > Maintenance**).
2. **Wait** until the card says `Nothing is running. It is safe to stop or upgrade the
   server.`
3. **Upgrade or restart**, as in [Install and run OpSkills](install.md).
4. **Resume** new runs. Queued runs start now.

## What a stop does to runs

The server can't carry a run that is in the middle of a step across a restart, so what it
does depends on how far the run was:

| The run was | After the next start |
|---|---|
| Going | **Failed**, with `The server stopped while this run was in progress.` Avoid it by waiting, as above |
| Waiting for approval | **Failed**, the same way. The card counts these, so you see them before you stop |
| Queued, not begun | **Queued again**, with the same id, and it starts when there is room (after the resume, if paused) |

A queued run is not kept in three cases, and ends as failed with the reason: its runbook
has a secret input (values of secret inputs are held only in memory), or its runbook was
changed or deleted while the server was down or before it started.

## Let the server wait when it stops

By default the server stops at once when it is told to. With `runs.stop_wait_seconds` it
first waits for the runs that are going, up to that many seconds, and starts nothing new
meanwhile (a start answers `503`, "The server is stopping"). A second stop signal ends the
wait.

```toml
# /etc/opskills/opskills.toml
[runs]
stop_wait_seconds = 300
```

For the container: `-e OPSKILLS_RUNS__STOP_WAIT_SECONDS=300`.

Whatever stops the server has its own patience, and it must be longer than the wait:

- **Docker** stops a container after 10 seconds. Use `docker stop -t 330 opskills`, or
  `stop_grace_period: 330s` in Compose.
- **systemd** gives a service 90 seconds. For longer, run `sudo systemctl edit opskills`
  and add:

  ```ini
  [Service]
  TimeoutStopSec=330
  ```

This wait is a safety net, not a pause: runs waiting for approval are not waited for, and
queued runs are kept as described above. For a planned upgrade, pause first.

## Who can do it

| | Viewer | Operator | Editor | Admin | Server admin |
|---|---|---|---|---|---|
| See that runs are paused, and why | yes | yes | yes | yes | yes |
| Pause and resume their workspace | | | | yes | yes |
| Pause and resume the whole server | | | | | yes |

## Audit log and metrics

Every pause and resume is in the [audit log](audit.md): `server.pause`, `server.resume`,
`workspace.pause` and `workspace.resume`, with the message and the end time. A pause that
ends by its time is recorded as resumed by `system`.

Two [metrics](metrics.md) tell a dashboard or an alert: `opskills_paused` (1 while the
whole server is paused) and `opskills_paused_workspaces` (how many workspaces are paused
on their own).

## API

| Endpoint | Who | What it does |
|---|---|---|
| `GET /pause` | Anyone in the workspace | `{"server", "workspace"}`: the pauses that hold for `?workspace=`, each `null` or `{"message", "by", "at", "until"}` |
| `GET /system/pause` | Server admins | `{"pause", "runs": {"running", "queued", "waiting"}, "paused_workspaces"}` for the whole server |
| `POST /system/pause` | Server admins | Pause. Body, all optional: `{"message": "...", "until": <epoch ms>}` or `{"for_seconds": 1800}` (also `"30m"`, `"2h"`). Pausing again replaces the message and the end |
| `POST /system/resume` | Server admins | Lift the pause |
| `GET /workspaces/{slug}/pause` | Anyone in the workspace | `{"pause", "server", "runs"}` for that workspace |
| `POST /workspaces/{slug}/pause`, `POST /workspaces/{slug}/resume` | The workspace's Admins | The same, for one workspace |

```bash
# Pause for half an hour, then upgrade when nothing is running
curl -s -X POST https://opskills.example.com/api/v1/system/pause \
  -H "Authorization: Bearer $OPSKILLS_TOKEN" -H 'Content-Type: application/json' \
  -d '{"message": "Upgrade", "for_seconds": "30m"}'
curl -s https://opskills.example.com/api/v1/system/pause \
  -H "Authorization: Bearer $OPSKILLS_TOKEN" | jq .runs
```

A pause can end by itself at most 30 days ahead; without an end it holds until someone
resumes. The message can be up to 300 characters.

## Upgrading to 0.28.0

The first start of 0.28.0 copies the database to `opskills.redb.schema-10-backup-<time>`
and marks it as schema 11. Nothing stored changes, but older versions refuse the database
from then on: they would not know about a pause and would start runs someone had stopped on
purpose. To go back, stop OpSkills, put the backup back as `opskills.redb` keeping its owner
(`cp -p`), and start the older version; runs from after the upgrade are missing then.
