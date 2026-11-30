//! Prometheus metrics. Counters run from when the server started; gauges are read when
//! scraped. Served at `/metrics` only when `metrics.enabled`, and every scrape must send
//! the token.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::Mutex;

use crate::model::{Run, Status};

/// Run duration buckets, in seconds.
pub const DURATION_BUCKETS: [f64; 11] = [1.0, 5.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0, 10800.0];

#[derive(Default, Clone)]
struct Histogram {
    buckets: [u64; DURATION_BUCKETS.len()],
    count: u64,
    sum: f64,
}

#[derive(Default)]
struct Counters {
    /// workspace, status, trigger
    runs: BTreeMap<(String, String, String), u64>,
    /// workspace, status
    durations: BTreeMap<(String, String), Histogram>,
    /// workspace, runbook, status; only with `runbook_labels`
    runbook_runs: BTreeMap<(String, String, String), u64>,
    /// kind (webhook, email), result (sent, failed)
    notifications: BTreeMap<(String, String), u64>,
    /// workspace, result (started, failed)
    schedule_fires: BTreeMap<(String, String), u64>,
    /// result (started, refused)
    webhook_calls: BTreeMap<String, u64>,
    ssh_key_changes: u64,
    /// result (stored, failed)
    output_uploads: BTreeMap<String, u64>,
}

/// The counters of one server.
#[derive(Default)]
pub struct Metrics {
    runbook_labels: bool,
    counters: Mutex<Counters>,
}

fn status_name(s: Status) -> String {
    serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

impl Metrics {
    pub fn new(runbook_labels: bool) -> Self {
        Metrics { runbook_labels, counters: Mutex::new(Counters::default()) }
    }

    fn with(&self, f: impl FnOnce(&mut Counters)) {
        f(&mut self.counters.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// A run ended (called runs too).
    pub fn run_finished(&self, run: &Run) {
        let status = status_name(run.status);
        self.with(|c| {
            *c.runs.entry((run.workspace.clone(), status.clone(), run.trigger.clone())).or_default() += 1;
            if let (Some(a), Some(b)) = (run.started_at, run.finished_at) {
                let secs = b.saturating_sub(a) as f64 / 1000.0;
                let h = c.durations.entry((run.workspace.clone(), status.clone())).or_default();
                for (i, le) in DURATION_BUCKETS.iter().enumerate() {
                    if secs <= *le {
                        h.buckets[i] += 1;
                    }
                }
                h.count += 1;
                h.sum += secs;
            }
            if self.runbook_labels {
                *c.runbook_runs.entry((run.workspace.clone(), run.runbook_name.clone(), status)).or_default() += 1;
            }
        });
    }

    pub fn notification(&self, kind: &str, sent: bool) {
        self.with(|c| *c.notifications.entry((kind.into(), if sent { "sent" } else { "failed" }.into())).or_default() += 1);
    }

    pub fn schedule_fired(&self, workspace: &str, started: bool) {
        self.with(|c| *c.schedule_fires.entry((workspace.into(), if started { "started" } else { "failed" }.into())).or_default() += 1);
    }

    pub fn webhook_called(&self, started: bool) {
        self.with(|c| *c.webhook_calls.entry(if started { "started" } else { "refused" }.into()).or_default() += 1);
    }

    pub fn ssh_key_changed(&self) {
        self.with(|c| c.ssh_key_changes += 1);
    }

    pub fn output_uploaded(&self, stored: bool) {
        self.with(|c| *c.output_uploads.entry(if stored { "stored" } else { "failed" }.into()).or_default() += 1);
    }

    /// Everything in the Prometheus text format.
    pub fn render(&self, gauges: &Gauges) -> String {
        let c = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = String::with_capacity(4096);
        let o = &mut out;
        let tf = |b: bool| if b { "true" } else { "false" };

        family(o, "opskills_build_info", "gauge", "The running version.");
        sample(o, "opskills_build_info", &[("version", env!("CARGO_PKG_VERSION"))], 1);
        family(o, "opskills_start_time_seconds", "gauge", "When the server started, in seconds since 1970.");
        sample(o, "opskills_start_time_seconds", &[], gauges.started_unix);

        family(o, "opskills_runs_total", "counter", "Runs that ended since the server started, by workspace, status and trigger.");
        for ((ws, status, trigger), v) in &c.runs {
            sample(o, "opskills_runs_total", &[("workspace", ws), ("status", status), ("trigger", trigger)], *v);
        }

        let n = "opskills_run_duration_seconds";
        family(o, n, "histogram", "How long runs took, from start to end, by workspace and status.");
        for ((ws, status), h) in &c.durations {
            for (i, le) in DURATION_BUCKETS.iter().enumerate() {
                sample(o, &format!("{n}_bucket"), &[("workspace", ws), ("status", status), ("le", &le.to_string())], h.buckets[i]);
            }
            sample(o, &format!("{n}_bucket"), &[("workspace", ws), ("status", status), ("le", "+Inf")], h.count);
            let _ = writeln!(o, "{n}_sum{} {}", labels(&[("workspace", ws), ("status", status)]), h.sum);
            sample(o, &format!("{n}_count"), &[("workspace", ws), ("status", status)], h.count);
        }

        if self.runbook_labels {
            family(o, "opskills_runbook_runs_total", "counter", "Runs that ended since the server started, by workspace, runbook and status.");
            for ((ws, rb, status), v) in &c.runbook_runs {
                sample(o, "opskills_runbook_runs_total", &[("workspace", ws), ("runbook", rb), ("status", status)], *v);
            }
        }

        family(o, "opskills_runs_active", "gauge", "Runs queued or running now, by workspace and status.");
        for ((ws, status), v) in &gauges.active_runs {
            sample(o, "opskills_runs_active", &[("workspace", ws), ("status", status)], *v);
        }
        family(o, "opskills_paused", "gauge", "Whether new runs are paused on the whole server (1) or not (0).");
        sample(o, "opskills_paused", &[], u64::from(gauges.paused));
        family(o, "opskills_paused_workspaces", "gauge", "Workspaces where new runs are paused on their own.");
        sample(o, "opskills_paused_workspaces", &[], gauges.paused_workspaces);
        family(o, "opskills_hosts", "gauge", "Hosts by how steps reach them (agent, ssh, listed) and whether they're online.");
        for ((reach, online), v) in &gauges.hosts {
            sample(o, "opskills_hosts", &[("reach", reach), ("online", tf(*online))], *v);
        }
        family(o, "opskills_agent_polls", "gauge", "Agents waiting for work on an open connection now.");
        sample(o, "opskills_agent_polls", &[], gauges.agent_polls);
        family(o, "opskills_inventory_sources", "gauge", "Inventory sources by workspace and whether their last refresh failed.");
        for ((ws, failing), v) in &gauges.sources {
            sample(o, "opskills_inventory_sources", &[("workspace", ws), ("failing", tf(*failing))], *v);
        }

        family(o, "opskills_notifications_total", "counter", "Notifications since the server started, by kind (webhook, email) and result.");
        for ((kind, result), v) in &c.notifications {
            sample(o, "opskills_notifications_total", &[("kind", kind), ("result", result)], *v);
        }
        family(o, "opskills_schedule_fires_total", "counter", "Scheduled runs since the server started, by workspace and whether they started.");
        for ((ws, result), v) in &c.schedule_fires {
            sample(o, "opskills_schedule_fires_total", &[("workspace", ws), ("result", result)], *v);
        }
        family(o, "opskills_webhook_calls_total", "counter", "Calls to inbound webhooks since the server started, by whether they started a run.");
        for (result, v) in &c.webhook_calls {
            sample(o, "opskills_webhook_calls_total", &[("result", result)], *v);
        }
        family(o, "opskills_ssh_host_key_changes_total", "counter", "Steps refused since the server started because a host's SSH key changed.");
        sample(o, "opskills_ssh_host_key_changes_total", &[], c.ssh_key_changes);
        family(o, "opskills_output_uploads_total", "counter", "Ended runs' output sent to S3-compatible storage since the server started, by result.");
        for (result, v) in &c.output_uploads {
            sample(o, "opskills_output_uploads_total", &[("result", result)], *v);
        }
        out
    }
}

fn family(o: &mut String, name: &str, kind: &str, help: &str) {
    let _ = writeln!(o, "# HELP {name} {help}");
    let _ = writeln!(o, "# TYPE {name} {kind}");
}

fn sample(o: &mut String, name: &str, pairs: &[(&str, &str)], value: u64) {
    let l = if pairs.is_empty() { String::new() } else { labels(pairs) };
    let _ = writeln!(o, "{name}{l} {value}");
}

/// Values read when scraped.
#[derive(Default)]
pub struct Gauges {
    pub started_unix: u64,
    /// workspace, status (queued, running)
    pub active_runs: BTreeMap<(String, String), u64>,
    /// reach, online
    pub hosts: BTreeMap<(String, bool), u64>,
    pub agent_polls: u64,
    /// workspace, failing
    pub sources: BTreeMap<(String, bool), u64>,
    /// New runs are paused on the whole server.
    pub paused: bool,
    /// How many workspaces are paused on their own.
    pub paused_workspaces: u64,
}

/// `{a="x",b="y"}`, with values escaped as the text format requires.
fn labels(pairs: &[(&str, &str)]) -> String {
    let mut s = String::from("{");
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(k);
        s.push_str("=\"");
        for ch in v.chars() {
            match ch {
                '\\' => s.push_str("\\\\"),
                '"' => s.push_str("\\\""),
                '\n' => s.push_str("\\n"),
                c => s.push(c),
            }
        }
        s.push('"');
    }
    s.push('}');
    s
}


/// Read the gauges: active runs, hosts, agents waiting and inventory sources.
pub fn gauges(st: &crate::web::AppState) -> Gauges {
    use crate::inventory::Reach;
    let mut g = Gauges {
        started_unix: st.started_unix,
        agent_polls: st.hub.polls() as u64,
        paused: st.pauses.server().is_some(),
        paused_workspaces: st.pauses.paused_workspaces() as u64,
        ..Default::default()
    };
    for id in st.executor.active_runs() {
        if let Ok(Some(run)) = st.store.run(&id)
            && !run.status.is_finished()
        {
            let status = if run.status == Status::Running { "running" } else { "queued" };
            *g.active_runs.entry((run.workspace, status.into())).or_default() += 1;
        }
    }
    let mut seen = std::collections::HashSet::new();
    for ws in st.store.workspaces().unwrap_or_default() {
        for inv in crate::inventory::workspace_hosts(st, &ws.slug).unwrap_or_default() {
            if !seen.insert(inv.host.id.clone()) {
                continue;
            }
            let (reach, online) = match inv.reach {
                Reach::Agent => ("agent", st.hub.is_online(&inv.host.id, inv.host.last_seen)),
                Reach::Ssh => ("ssh", st.store.ssh_host(&inv.host.id).map(|s| s.last_ok.is_some() && s.last_error.is_none()).unwrap_or(false)),
                Reach::Listed => ("listed", false),
            };
            *g.hosts.entry((reach.into(), online)).or_default() += 1;
        }
    }
    for src in st.store.inventory_sources().unwrap_or_default() {
        let failing = st.store.source_state(&src.id).map(|s| s.error.is_some()).unwrap_or(false);
        *g.sources.entry((src.workspace, failing)).or_default() += 1;
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_values_are_escaped() {
        assert_eq!(labels(&[("runbook", "say \"hi\"\\now\n")]), r#"{runbook="say \"hi\"\\now\n"}"#);
    }
}
