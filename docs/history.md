# Run history

Every run is kept with its steps, results, output and who started it. The **Runs** page
finds runs and shows how they've been going; Admins choose how long runs are kept.

## The Runs page

Filters sit in one row at the top, and everything below follows them:

- **Period:** the last 24 hours, 7, 30 or 90 days, or all time.
- **Runbook**, **status** and **trigger**: how the run started, from the web app, with
  an API token, on a schedule, from a webhook, as a retry, called by another runbook, or
  as a [command](commands.md) without a runbook.
- **Search:** text in the runbook name, the run number, who started it, or its error.

Under the filters:

- **Runs**, with how many failed and were cancelled.
- **Success rate:** runs that succeeded out of those that succeeded or failed. Cancelled
  runs don't count either way.
- **Typical duration** (the median: half the runs were faster) with the average, and
  **Slowest 5%** (the 95th percentile) with the longest run, which links to it.
- **Runs per day**, stacked by status with failed runs at the bottom. Hover over or tap
  a day for its numbers.

The list shows the newest 50 matching runs and keeps itself up to date; **Show 50 more**
goes further back, as far as the history goes.

Each runbook's page also has **Last 30 days**: its runs, success rate and typical
duration, and its last 30 runs as bars (taller took longer; click one to open it).

## Deleting runs

- **One run:** Editors and Admins press the delete button on a finished run's page.
- **Many runs:** Admins tick runs on the Runs page (or **Select all shown**) and press
  **Delete**.

A run's output and notification results go with it. Runs still going can't be deleted;
cancel them first. Deleting is recorded in the [audit log](audit.md) (`run.delete`, with
the run numbers).

## How long runs are kept

By default OpSkills keeps every run and its output until someone deletes them. To remove
old ones automatically, a workspace's Admins open **Settings > Workspace > Run history** and choose:

- **Use the server's default:** whatever server admins set for all workspaces (the
  default for a new workspace).
- **Keep everything.**
- **Remove old runs:**
  - **Remove runs after** N days, with their output.
  - **Remove output after** N days: the output goes, but the run stays in the history
    with its steps, results and exit codes. Output is most of the space runs take, so it
    can go sooner. Leave **Remove runs after** empty to only ever remove output.
  - **Always keep the newest** N runs of each runbook (20 by default), with their output,
    however old, so a runbook that runs once a quarter keeps its history.

Days count from when a run ended. Runs still going are never removed. The run page says
when a run's output was removed.

OpSkills applies the policy a minute after it changes, and then every hour, in batches.
Each pass that removes something is recorded in the audit log (`run.purge`, by
`system` via `retention`, with how many runs and outputs went). The card also shows how
many runs and output lines the workspace keeps, how much space they take, and what the
last pass removed.

Server admins set the default for every workspace under **Settings > Server > Run history
default**: keep everything (the default), or remove old runs as above.

## API

### List runs

`GET /api/v1/runs` lists runs of the workspace (`?workspace=`), newest first. Filters,
which can be combined:

| Parameter | Runs |
|---|---|
| `runbook_id=ID` | Of one runbook |
| `status=failed,cancelled` | With these statuses: `pending`, `queued`, `running`, `succeeded`, `failed`, `cancelled` |
| `trigger=schedule,webhook` | Started this way: `manual` (the web app), `api` (an API token), `schedule`, `webhook`, `retry`, `runbook` (called by another runbook), `adhoc` (a [command](commands.md) without a runbook) |
| `user=alice` | Started by alice, in the web app or with one of her API tokens |
| `host=web-1` | That went to this host |
| `since=7d`, `until=...` | Started at or after, or before: milliseconds since 1970, an RFC 3339 time (`2026-11-01T00:00:00Z`) or a time ago (`24h`, `7d`) |
| `q=TEXT` | With this text in the runbook name, run id, who started it or the error, ignoring case |

`limit` is 200 by default and 1,000 at most. For the next page, pass `before` with the
id of the last run you got:

```bash
curl -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  "https://opskills.example.com/api/v1/runs?status=failed&since=30d&limit=100"
curl -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  "https://opskills.example.com/api/v1/runs?status=failed&since=30d&limit=100&before=$LAST_ID"
```

### Statistics

`GET /api/v1/runs/stats` takes the same filters, and `tz` (an IANA time zone like
`Europe/Berlin`, UTC by default) for the days:

```json
{
  "total": 125,
  "by_status": {"succeeded": 84, "failed": 29, "cancelled": 12, "running": 0, "queued": 0, "pending": 0, "skipped": 0},
  "success_rate": 0.743,
  "duration": {"average_ms": 30500, "median_ms": 30500, "p95_ms": 58700, "longest_ms": 61200, "longest_run": "0193..."},
  "days": [{"date": "2026-11-28", "total": 6, "succeeded": 4, "failed": 1, "cancelled": 1}]
}
```

`success_rate` and `duration` are `null` when no run counts. `days` runs from `since`
(or the oldest matching run) to `until` (or today), at most the newest 366 days.

### Delete

- `DELETE /api/v1/runs/{id}` (Editors and Admins): one finished run. `409` while it's
  still going.
- `POST /api/v1/runs/delete` (Admins) with `{"ids": [...]}`: 1 to 1,000 runs of the
  workspace, all or nothing: `404` names a run that isn't there, `409` one still going.
  Returns `{"deleted": 12}`.

### Retention

- `GET /api/v1/workspaces/{id}/history` (Admins): `runs`, `runs_bytes`,
  `output_lines`, `output_bytes`, `outputs_removed`, `oldest_run_at`, the workspace's
  own `retention`, the server's `default`, the `effective` one, and `last_purge`
  (`at`, `runs_removed`, `outputs_removed`).
- `PUT /api/v1/workspaces/{id}/retention` (Admins) with
  `{"retention": {"runs_days": 90, "output_days": 14, "keep_last": 20}}`, or
  `{"retention": null}` to use the server's default. `runs_days` and `output_days` are 1
  to 36,500 or `null`; `output_days` must be fewer than `runs_days`; `keep_last` is 0 to
  10,000. Keeping everything is `{"runs_days": null, "output_days": null}`.
- `GET`, `PUT /api/v1/settings/retention` (server admins): the default, in the same
  form, or `null` to keep everything.
