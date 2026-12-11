# Metrics

OpSkills can serve [Prometheus](https://prometheus.io/) metrics: how many runs ended and
how, how long they took, what is running now, hosts online, failing inventory sources,
notifications, schedules and webhooks.

Metrics are **off by default**. When on, every scrape must send a token, and they can be
served on an address of their own, so the metrics port never has to be open to everyone
who can reach OpSkills. The health checks (`/healthz`, `/readyz`) stay public and only
say whether the server is up.

## Turn them on

Make a token:

```bash
openssl rand -hex 24
```

Then set it in the config file:

```toml
[metrics]
enabled = true
token = "the token"
# Optional: an address of its own. Without it, /metrics is on server.listen.
listen = "127.0.0.1:9101"
```

Or, for the container:

```bash
docker run ... \
  -e OPSKILLS_METRICS__ENABLED=true \
  -e OPSKILLS_METRICS__TOKEN="$(cat metrics-token)" \
  -e OPSKILLS_METRICS__LISTEN=0.0.0.0:9101 \
  opskills/opskills:0.44.1
```

Publish the metrics port only where Prometheus runs (for example `-p 127.0.0.1:9101:9101`,
or on the same Docker network without publishing it).

| Setting | Environment variable | Default |
|---|---|---|
| `metrics.enabled` | `OPSKILLS_METRICS__ENABLED` | `false` |
| `metrics.token` | `OPSKILLS_METRICS__TOKEN` | not set; required when on, at least 16 characters, never printed by `opskills config` |
| `metrics.listen` | `OPSKILLS_METRICS__LISTEN` | not set: `/metrics` is served on `server.listen` |
| `metrics.runbook_labels` | `OPSKILLS_METRICS__RUNBOOK_LABELS` | `false`; also count runs per runbook, by name |

A scrape without the token, or with a wrong one, gets `401`. With metrics off, `/metrics`
answers `404`. With an address of its own, `/metrics` is served only there.

## Prometheus

```yaml
scrape_configs:
  - job_name: opskills
    authorization:
      credentials_file: /etc/prometheus/opskills-token
    static_configs:
      - targets: ["opskills.example.com:9101"]
```

`credentials_file` holds the token alone. Prometheus sends it as
`Authorization: Bearer <token>`; any scraper that can send that header works.

## What's measured

Counters count from when the server started, as Prometheus expects; use `rate()` or
`increase()` on them.

| Metric | Type | Labels | What |
|---|---|---|---|
| `opskills_runs_total` | counter | `workspace`, `status`, `trigger` | Runs that ended. `status`: `succeeded`, `failed`, `cancelled`. `trigger`: `manual`, `api`, `schedule`, `webhook`, `retry`, `runbook` |
| `opskills_run_duration_seconds` | histogram | `workspace`, `status` | How long runs took from start to end. Buckets from 1 second to 3 hours |
| `opskills_runbook_runs_total` | counter | `workspace`, `runbook`, `status` | Runs per runbook, only with `metrics.runbook_labels` |
| `opskills_runs_active` | gauge | `workspace`, `status` | Runs `queued` or `running` now |
| `opskills_paused` | gauge | | 1 while [new runs are paused](maintenance.md) on the whole server, 0 otherwise |
| `opskills_paused_workspaces` | gauge | | Workspaces where new runs are paused on their own |
| `opskills_hosts` | gauge | `reach`, `online` | Hosts by how steps reach them (`agent`, `ssh`, `listed`) and whether they're online; a host in several workspaces counts once |
| `opskills_agent_polls` | gauge | | Agents waiting for work on an open connection now |
| `opskills_inventory_sources` | gauge | `workspace`, `failing` | Inventory sources, and whether their last refresh failed |
| `opskills_notifications_total` | counter | `kind`, `result` | Notifications by `webhook`, `email` or `plugin`, `sent` or `failed` |
| `opskills_schedule_fires_total` | counter | `workspace`, `result` | Scheduled runs that `started`, or `failed` to start |
| `opskills_webhook_calls_total` | counter | `result` | Calls to inbound webhooks that `started` a run, or were `refused` (bad signature, bad body). Calls to unknown webhook URLs aren't counted |
| `opskills_ssh_host_key_changes_total` | counter | | Steps refused because a host's SSH key changed |
| `opskills_output_uploads_total` | counter | `result` | Ended runs' output sent to [S3-compatible storage](output-storage.md), `stored` or `failed` |
| `opskills_build_info` | gauge | `version` | Always 1 |
| `opskills_start_time_seconds` | gauge | | When the server started |

Runbook names are labels only when you turn on `metrics.runbook_labels`: names can say
more than you want a monitoring system to keep, and each runbook adds series.

## Useful queries

```promql
# Success rate over the last day, per workspace
sum by (workspace) (increase(opskills_runs_total{status="succeeded"}[1d]))
  / sum by (workspace) (increase(opskills_runs_total{status=~"succeeded|failed"}[1d]))

# 95th percentile run time over the last hour
histogram_quantile(0.95, sum by (le) (rate(opskills_run_duration_seconds_bucket[1h])))

# Alert: runs failing in the last 15 minutes
increase(opskills_runs_total{status="failed"}[15m]) > 0

# Alert: agents that should be online but aren't
opskills_hosts{reach="agent", online="false"} > 0

# Alert: an inventory source keeps failing
opskills_inventory_sources{failing="true"} > 0
```

For a run-by-run history with filters, statistics and retention, see
[Run history](history.md).
