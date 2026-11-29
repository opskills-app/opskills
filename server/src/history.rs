//! The retention pass: every hour, remove the runs and output each workspace no longer
//! keeps. Off until an admin sets a policy.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::audit::{self, By};
use crate::model::{PurgeReport, Retention, now_ms, retention_plan};
use crate::web::AppState;

/// Run the pass now and then every hour.
pub fn spawn_purge(st: Arc<AppState>) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(3600));
        loop {
            every.tick().await;
            let st = st.clone();
            let _ = tokio::task::spawn_blocking(move || purge(&st)).await;
        }
    });
}

/// Run the pass in the background, after a policy changes.
pub fn purge_soon(st: Arc<AppState>, workspace: Option<String>) {
    tokio::task::spawn_blocking(move || match workspace {
        Some(slug) => {
            if let Ok(Some(ws)) = st.store.workspace(&slug) {
                let default = st.store.retention_default().ok().flatten();
                if let Some(policy) = ws.retention.or(default) {
                    log_result(&slug, purge_workspace(&st, &slug, &policy));
                }
            }
        }
        None => purge(&st),
    });
}

/// One pass over every workspace with a policy that removes something.
pub fn purge(st: &AppState) {
    let default = match st.store.retention_default() {
        Ok(d) => d,
        Err(e) => return tracing::error!(error = %format!("{e:#}"), "reading the retention default failed"),
    };
    let workspaces = match st.store.workspaces() {
        Ok(w) => w,
        Err(e) => return tracing::error!(error = %format!("{e:#}"), "listing workspaces for retention failed"),
    };
    for ws in workspaces {
        if let Some(policy) = ws.retention.or(default) {
            log_result(&ws.slug, purge_workspace(st, &ws.slug, &policy));
        }
    }
}

fn log_result(slug: &str, r: anyhow::Result<PurgeReport>) {
    match r {
        Ok(r) if r.runs_removed + r.outputs_removed > 0 => tracing::info!(workspace = slug, runs = r.runs_removed, outputs = r.outputs_removed, "removed old runs"),
        Ok(_) => {}
        Err(e) => tracing::error!(workspace = slug, error = %format!("{e:#}"), "removing old runs failed"),
    }
}

/// One pass at a time, so two never count the same runs.
static PASS: Mutex<()> = Mutex::new(());

/// Remove what `policy` no longer keeps in one workspace, in batches, and record it.
pub fn purge_workspace(st: &AppState, slug: &str, policy: &Retention) -> anyhow::Result<PurgeReport> {
    let _turn = PASS.lock().unwrap_or_else(|e| e.into_inner());
    let now = now_ms();
    let mut report = PurgeReport { at: now, runs_removed: 0, outputs_removed: 0 };
    if policy.removes() {
        let heads = st.store.run_heads(slug)?;
        let (remove, strip) = retention_plan(&heads, policy, now);
        let bucket: std::collections::HashSet<String> = crate::output::in_bucket(&heads).into_iter().collect();
        for batch in remove.chunks(500) {
            report.runs_removed += st.store.delete_runs(batch)? as u64;
        }
        for batch in strip.chunks(500) {
            report.outputs_removed += st.store.remove_outputs(batch, now)? as u64;
        }
        let objects: Vec<String> = remove.iter().chain(strip.iter()).filter(|id| bucket.contains(*id)).cloned().collect();
        crate::output::delete_objects_now(st, &objects);
    }
    if report.runs_removed + report.outputs_removed > 0 {
        let detail = format!("removed {} runs and the output of {} more ({})", report.runs_removed, report.outputs_removed, policy.describe());
        audit::record(st, &By::system("retention"), Some(slug), "run.purge", None, Some(detail));
    }
    st.store.put_purge_report(slug, &report)?;
    Ok(report)
}
