//! Run history: filters for listing runs, their statistics, and how long runs are kept.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{default_workspace, now_ms, Run, Status};

/// What a run's `trigger` can be.
pub const TRIGGERS: [&str; 7] = ["manual", "api", "schedule", "webhook", "retry", "runbook", "adhoc"];

/// Filters for `GET /runs` and `GET /runs/stats`, as given in the query string.
#[derive(Deserialize, Default, Debug, Clone)]
pub struct RunFilterQuery {
    pub runbook_id: Option<String>,
    /// Statuses, comma separated.
    pub status: Option<String>,
    /// Triggers, comma separated.
    pub trigger: Option<String>,
    /// Who started it: a user (also their runs through API tokens) or a schedule or
    /// webhook label, like `schedule nightly`.
    pub user: Option<String>,
    /// A host the run went to, by name.
    pub host: Option<String>,
    /// Runs started at or after: milliseconds since 1970, RFC 3339, or a time ago like `7d`.
    pub since: Option<String>,
    /// Runs started before; same forms as `since`.
    pub until: Option<String>,
    /// Text in the runbook name, run id, who started it or the error, ignoring case.
    pub q: Option<String>,
}

/// Checked filters.
#[derive(Default, Debug, Clone)]
pub struct RunFilter {
    pub runbook_id: Option<String>,
    pub statuses: Vec<Status>,
    pub triggers: Vec<String>,
    pub user: Option<String>,
    pub host: Option<String>,
    pub since: Option<u64>,
    pub until: Option<u64>,
    pub q: Option<String>,
}

fn list(text: &Option<String>) -> Vec<String> {
    text.as_deref().unwrap_or("").split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect()
}

/// Milliseconds since 1970 for `ms`, an RFC 3339 time, or a time ago like `7d` or `12h`.
pub fn parse_time(text: &str, now: u64) -> Result<u64, String> {
    let t = text.trim();
    if let Ok(ms) = t.parse::<u64>() {
        return Ok(ms);
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(t) {
        return Ok(d.timestamp_millis().max(0) as u64);
    }
    if t.ends_with(|c: char| c.is_ascii_alphabetic())
        && let Ok(secs) = crate::template::parse_duration(t)
    {
        return Ok(now.saturating_sub(secs.saturating_mul(1000)));
    }
    Err(format!("{text:?} isn't a time. Use milliseconds since 1970, an RFC 3339 time like 2026-11-28T09:00:00Z, or a time ago like 24h or 7d."))
}

impl RunFilterQuery {
    pub fn check(&self) -> Result<RunFilter, String> {
        let now = now_ms();
        let mut statuses = Vec::new();
        for s in list(&self.status) {
            let status: Status = serde_json::from_value(serde_json::Value::String(s.clone()))
                .map_err(|_| format!("{s:?} isn't a status; use pending, queued, running, waiting, succeeded, failed, cancelled or skipped."))?;
            statuses.push(status);
        }
        let triggers = list(&self.trigger);
        if let Some(bad) = triggers.iter().find(|t| !TRIGGERS.contains(&t.as_str())) {
            return Err(format!("{bad:?} isn't a trigger; use {}.", TRIGGERS.join(", ")));
        }
        let time = |t: &Option<String>| t.as_deref().filter(|t| !t.trim().is_empty()).map(|t| parse_time(t, now)).transpose();
        let text = |t: &Option<String>| t.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        Ok(RunFilter {
            runbook_id: text(&self.runbook_id),
            statuses,
            triggers,
            user: text(&self.user),
            host: text(&self.host),
            since: time(&self.since)?,
            until: time(&self.until)?,
            q: text(&self.q).map(|q| q.to_lowercase()),
        })
    }
}

impl RunFilter {
    pub fn matches(&self, run: &Run) -> bool {
        self.runbook_id.as_deref().is_none_or(|id| run.runbook_id == id)
            && (self.statuses.is_empty() || self.statuses.contains(&run.status))
            && (self.triggers.is_empty() || self.triggers.contains(&run.trigger))
            && self.user.as_deref().is_none_or(|u| run.started_by == u || run.started_by.strip_prefix(u).is_some_and(|rest| rest.starts_with(" (")))
            && self.host.as_deref().is_none_or(|h| run.hosts.iter().any(|x| x.name == h))
            && self.since.is_none_or(|t| run.created_at >= t)
            && self.until.is_none_or(|t| run.created_at < t)
            && self.q.as_deref().is_none_or(|q| {
                run.runbook_name.to_lowercase().contains(q) || run.id.contains(q) || run.started_by.to_lowercase().contains(q) || run.error.as_deref().is_some_and(|e| e.to_lowercase().contains(q))
            })
    }
}

/// Counts and durations of the runs matching a filter.
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct RunStats {
    pub total: u64,
    /// Runs by status, every status listed.
    pub by_status: BTreeMap<String, u64>,
    /// Succeeded runs out of those that succeeded or failed (cancelled ones don't
    /// count), from 0 to 1; null when there are none.
    pub success_rate: Option<f64>,
    /// How long finished runs took, from start to end; null when none finished.
    pub duration: Option<DurationStats>,
    /// Runs per day, oldest first, in the requested time zone.
    pub days: Vec<DayStats>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct DurationStats {
    pub average_ms: u64,
    pub median_ms: u64,
    pub p95_ms: u64,
    pub longest_ms: u64,
    /// The run that took longest.
    pub longest_run: String,
}

#[derive(Serialize, Debug, PartialEq, Default)]
pub struct DayStats {
    /// `YYYY-MM-DD`.
    pub date: String,
    pub total: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
}

/// At most this many days are listed, the newest ones.
pub const MAX_STAT_DAYS: usize = 366;

/// Statistics of `runs`, with a day for each date from `since` (or the oldest run) to
/// `until` (or now) in `tz`.
pub fn run_stats(runs: &[Run], since: Option<u64>, until: Option<u64>, tz: chrono_tz::Tz) -> RunStats {
    let mut stats = RunStats::default();
    for s in ["pending", "queued", "running", "waiting", "succeeded", "failed", "cancelled", "skipped"] {
        stats.by_status.insert(s.into(), 0);
    }
    let status_name = |s: Status| serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    let mut durations: Vec<(u64, &str)> = Vec::new();
    for run in runs {
        stats.total += 1;
        *stats.by_status.entry(status_name(run.status)).or_default() += 1;
        if run.status.is_finished()
            && let (Some(a), Some(b)) = (run.started_at, run.finished_at)
        {
            durations.push((b.saturating_sub(a), &run.id));
        }
    }
    let (ok, failed) = (stats.by_status["succeeded"], stats.by_status["failed"]);
    stats.success_rate = (ok + failed > 0).then(|| ok as f64 / (ok + failed) as f64);
    if !durations.is_empty() {
        durations.sort();
        let n = durations.len();
        let at = |p: f64| durations[((p * n as f64).ceil() as usize).clamp(1, n) - 1].0;
        let (longest_ms, longest) = durations[n - 1];
        stats.duration = Some(DurationStats {
            average_ms: durations.iter().map(|d| d.0).sum::<u64>() / n as u64,
            median_ms: at(0.5),
            p95_ms: at(0.95),
            longest_ms,
            longest_run: longest.to_string(),
        });
    }
    let day = |ms: u64| chrono::DateTime::from_timestamp_millis(ms as i64).map(|d| d.with_timezone(&tz).date_naive());
    let first = since.or_else(|| runs.iter().map(|r| r.created_at).min()).and_then(day);
    let last = day(until.map(|u| u.saturating_sub(1)).unwrap_or_else(now_ms));
    if let (Some(first), Some(last)) = (first, last)
        && first <= last
    {
        let mut buckets: BTreeMap<chrono::NaiveDate, DayStats> = BTreeMap::new();
        let mut d = last;
        while d >= first && buckets.len() < MAX_STAT_DAYS {
            buckets.insert(d, DayStats { date: d.format("%Y-%m-%d").to_string(), ..Default::default() });
            match d.pred_opt() {
                Some(p) => d = p,
                None => break,
            }
        }
        for run in runs {
            if let Some(b) = day(run.created_at).and_then(|d| buckets.get_mut(&d)) {
                b.total += 1;
                match run.status {
                    Status::Succeeded => b.succeeded += 1,
                    Status::Failed => b.failed += 1,
                    Status::Cancelled => b.cancelled += 1,
                    _ => {}
                }
            }
        }
        stats.days = buckets.into_values().collect();
    }
    stats
}

/// How long a workspace keeps runs. Days count from when a run ended (or was created,
/// if it never started); runs still going are never removed.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Retention {
    /// Remove runs, with their output, older than this many days; null keeps them.
    #[serde(default)]
    pub runs_days: Option<u32>,
    /// Remove only the output of runs older than this many days, keeping the run;
    /// null keeps output as long as the run.
    #[serde(default)]
    pub output_days: Option<u32>,
    /// Always keep the newest this many runs of each runbook, with their output.
    #[serde(default = "default_keep_last")]
    pub keep_last: u32,
}

pub const DEFAULT_KEEP_LAST: u32 = 20;
pub const MAX_RETENTION_DAYS: u32 = 36_500;
pub const MAX_KEEP_LAST: u32 = 10_000;

fn default_keep_last() -> u32 {
    DEFAULT_KEEP_LAST
}

impl Default for Retention {
    fn default() -> Self {
        Retention { runs_days: None, output_days: None, keep_last: DEFAULT_KEEP_LAST }
    }
}

impl Retention {
    pub fn validate(&self) -> Result<(), String> {
        for (what, days) in [("Runs", self.runs_days), ("Output", self.output_days)] {
            if let Some(d) = days
                && !(1..=MAX_RETENTION_DAYS).contains(&d)
            {
                return Err(format!("{what} can be kept 1 to {MAX_RETENTION_DAYS} days."));
            }
        }
        if let (Some(runs), Some(output)) = (self.runs_days, self.output_days)
            && output >= runs
        {
            return Err("Output must be removed sooner than the runs themselves, or not separately.".into());
        }
        if self.keep_last > MAX_KEEP_LAST {
            return Err(format!("Keep at most the newest {MAX_KEEP_LAST} runs of each runbook."));
        }
        Ok(())
    }

    /// Whether this removes anything.
    pub fn removes(&self) -> bool {
        self.runs_days.is_some() || self.output_days.is_some()
    }

    /// In words, for the audit log.
    pub fn describe(&self) -> String {
        let days = |d: Option<u32>| d.map(|d| format!("{d} days")).unwrap_or_else(|| "always".into());
        format!("keep runs {}, output {}, the newest {} of each runbook always", days(self.runs_days), days(self.output_days.or(self.runs_days)), self.keep_last)
    }
}

/// The settings record of the server-wide default.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetentionDefault {
    #[serde(default)]
    pub default: Option<Retention>,
}

/// What the last retention pass removed in a workspace.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PurgeReport {
    pub at: u64,
    pub runs_removed: u64,
    pub outputs_removed: u64,
}

/// The parts of a run the retention pass and the space count need.
#[derive(Deserialize, Debug, Clone)]
pub struct RunHead {
    pub id: String,
    #[serde(default = "default_workspace")]
    pub workspace: String,
    pub runbook_id: String,
    pub status: Status,
    pub created_at: u64,
    pub finished_at: Option<u64>,
    #[serde(default)]
    pub output_removed_at: Option<u64>,
    #[serde(default)]
    pub output_store: Option<super::OutputStore>,
    #[serde(default)]
    pub output_bytes: Option<u64>,
    #[serde(default)]
    pub log_lines: u64,
    /// Size of the stored record.
    #[serde(skip)]
    pub bytes: u64,
}

/// Which runs a retention pass removes, and which lose only their output: `heads` of
/// one workspace, at time `now`. Runs still going are never touched.
pub fn retention_plan(heads: &[RunHead], policy: &Retention, now: u64) -> (Vec<String>, Vec<String>) {
    let day = 86_400_000u64;
    let cutoff = |days: Option<u32>| days.map(|d| now.saturating_sub(d as u64 * day));
    let (runs_before, output_before) = (cutoff(policy.runs_days), cutoff(policy.output_days));
    let mut by_runbook: BTreeMap<&str, Vec<&RunHead>> = BTreeMap::new();
    for h in heads {
        by_runbook.entry(h.runbook_id.as_str()).or_default().push(h);
    }
    let (mut remove, mut strip) = (Vec::new(), Vec::new());
    for runs in by_runbook.values_mut() {
        // Run ids sort by time, so the newest come first.
        runs.sort_by(|a, b| b.id.cmp(&a.id));
        for h in runs.iter().skip(policy.keep_last as usize) {
            if !h.status.is_finished() {
                continue;
            }
            let ended = h.finished_at.unwrap_or(h.created_at);
            if runs_before.is_some_and(|t| ended < t) {
                remove.push(h.id.clone());
            } else if h.output_removed_at.is_none() && output_before.is_some_and(|t| ended < t) {
                strip.push(h.id.clone());
            }
        }
    }
    (remove, strip)
}
