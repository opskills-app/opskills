//! Run history: listing runs with filters, their statistics, deleting runs, and how
//! long runs are kept (per workspace, with a server default).

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::audit::{self, By};
use crate::model::{AuditTarget, Retention, Role, Run, RunFilter, RunFilterQuery, run_stats};
use crate::web::AppState;
use super::{Access, ApiError, ApiResult, CurrentUser, InWorkspace, Scope, bad};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/runs", get(list_runs))
        .route("/runs/stats", get(stats))
        .route("/runs/delete", post(delete_many))
        .route("/settings/retention", get(get_default).put(set_default))
        .route("/workspaces/{slug}/retention", put(set_retention))
        .route("/workspaces/{slug}/history", get(history))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    ("GET", "/runs", Access::Role(Role::Viewer, Scope::Query)),
    ("GET", "/runs/stats", Access::Role(Role::Viewer, Scope::Query)),
    ("POST", "/runs/delete", Access::Role(Role::Admin, Scope::Query)),
    ("DELETE", "/runs/{id}", Access::Role(Role::Editor, Scope::Run)),
    ("GET", "/settings/retention", Access::ServerAdmin),
    ("PUT", "/settings/retention", Access::ServerAdmin),
    ("PUT", "/workspaces/{slug}/retention", Access::Role(Role::Admin, Scope::Slug)),
    ("GET", "/workspaces/{slug}/history", Access::Role(Role::Admin, Scope::Slug)),
];

fn filter(q: &RunFilterQuery) -> ApiResult<RunFilter> {
    q.check().map_err(bad)
}

#[derive(Deserialize, Default)]
struct Page {
    /// The id of the last run of the previous page.
    before: Option<String>,
    limit: Option<usize>,
}

/// Runs of the workspace matching the filters, newest first. Page with `before`, the
/// id of the last run of the previous page.
async fn list_runs(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>, Query(q): Query<RunFilterQuery>, Query(page): Query<Page>) -> ApiResult<Json<Vec<Run>>> {
    let f = filter(&q)?;
    let limit = page.limit.unwrap_or(200).clamp(1, 1000);
    Ok(Json(st.store.runs_matching(&ws, page.before.as_deref(), limit, |r| f.matches(r))?))
}

#[derive(Deserialize, Default)]
struct Zone {
    /// IANA time zone for the days, like `Europe/Berlin`; UTC by default.
    tz: Option<String>,
}

/// Counts, success rate, durations and runs per day of the runs matching the filters.
async fn stats(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>, Query(q): Query<RunFilterQuery>, Query(zone): Query<Zone>) -> ApiResult<Json<serde_json::Value>> {
    let f = filter(&q)?;
    let tz: chrono_tz::Tz = match zone.tz.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.parse().map_err(|_| bad(format!("{t:?} isn't a time zone; use an IANA name like Europe/Berlin.")))?,
        None => chrono_tz::UTC,
    };
    let runs = st.store.runs_matching(&ws, None, usize::MAX, |r| f.matches(r))?;
    Ok(Json(serde_json::to_value(run_stats(&runs, f.since, f.until, tz)).map_err(anyhow::Error::from)?))
}

fn conflict(m: String) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, m)
}

/// Delete a run that has ended, with its output.
pub(super) async fn delete_run(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let run = st.store.run(&id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    if !run.status.is_finished() {
        return Err(conflict("This run is still going. Cancel it, or delete it after it ends.".into()));
    }
    st.store.delete_runs(std::slice::from_ref(&run.id))?;
    if run.output_store == Some(crate::model::OutputStore::S3) {
        crate::output::delete_objects(&st, vec![run.id.clone()]);
    }
    audit::record(&st, &By::user(&user), Some(&run.workspace), "run.delete", Some(AuditTarget::new("run", &run.id, &run.runbook_name)), None);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteMany {
    ids: Vec<String>,
}

/// Delete many runs of the workspace at once (Admins). Every id must be a run of this
/// workspace that has ended, or nothing is deleted.
async fn delete_many(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Extension(InWorkspace(ws)): Extension<InWorkspace>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let mut input: DeleteMany = serde_json::from_str(&body).map_err(|e| bad(format!("Invalid request: {e}")))?;
    input.ids.sort();
    input.ids.dedup();
    if input.ids.is_empty() || input.ids.len() > 1000 {
        return Err(bad("List 1 to 1,000 run ids.".into()));
    }
    let mut names = Vec::new();
    let mut in_bucket = Vec::new();
    for id in &input.ids {
        let run = st.store.run(id)?.filter(|r| r.workspace == ws).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("Run {id} not found.")))?;
        if !run.status.is_finished() {
            return Err(conflict(format!("Run #{} is still going; nothing was deleted.", crate::executor::run_number(id))));
        }
        names.push(format!("#{}", crate::executor::run_number(id)));
        if run.output_store == Some(crate::model::OutputStore::S3) {
            in_bucket.push(run.id.clone());
        }
    }
    let deleted = st.store.delete_runs(&input.ids)?;
    crate::output::delete_objects(&st, in_bucket);
    let shown = names.iter().take(20).cloned().collect::<Vec<_>>().join(", ");
    let more = if names.len() > 20 { format!(" and {} more", names.len() - 20) } else { String::new() };
    audit::record(&st, &By::user(&user), Some(&ws), "run.delete", None, Some(format!("{deleted} runs: {shown}{more}")));
    Ok(Json(json!({ "deleted": deleted })))
}

/// The server's default retention, for workspaces that don't set their own.
async fn get_default(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(json!({ "default": st.store.retention_default()? })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetentionInput {
    /// The policy, or null: keep everything (server default) or use the server's
    /// default (workspace).
    #[serde(default)]
    retention: Option<Retention>,
}

fn read_retention(body: &str) -> ApiResult<Option<Retention>> {
    let input: RetentionInput = serde_json::from_str(body).map_err(|e| bad(format!("Invalid retention: {e}")))?;
    if let Some(r) = &input.retention {
        r.validate().map_err(bad)?;
    }
    Ok(input.retention)
}

async fn set_default(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let r = read_retention(&body)?;
    st.store.put_retention_default(r)?;
    crate::history::purge_soon(st.clone(), None);
    let detail = r.map(|r| r.describe()).unwrap_or_else(|| "keep everything".into());
    audit::record(&st, &By::user(&user), None, "settings.retention", None, Some(detail));
    Ok(Json(json!({ "default": r })))
}

async fn set_retention(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let r = read_retention(&body)?;
    let mut ws = st.store.workspace(&slug)?.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "No such workspace."))?;
    ws.retention = r;
    st.store.put_workspace(&ws)?;
    crate::history::purge_soon(st.clone(), Some(slug.clone()));
    let detail = r.map(|r| r.describe()).unwrap_or_else(|| "use the server default".into());
    audit::record(&st, &By::user(&user), Some(&slug), "workspace.retention", Some(AuditTarget::new("workspace", &slug, &ws.name)), Some(detail));
    Ok(Json(json!({ "retention": ws.retention })))
}

/// A workspace's run history: how much it keeps, its retention (own, the server
/// default and the one in effect) and what the last pass removed.
async fn history(State(st): State<Arc<AppState>>, Path(slug): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let ws = st.store.workspace(&slug)?.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "No such workspace."))?;
    let st2 = st.clone();
    let slug2 = slug.clone();
    let (heads, lines, output_bytes) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let heads = st2.store.run_heads(&slug2)?;
        let ids: Vec<String> = heads.iter().map(|h| h.id.clone()).collect();
        let (lines, bytes) = st2.store.output_size(&ids)?;
        Ok((heads, lines, bytes))
    })
    .await
    .map_err(anyhow::Error::from)??;
    let default = st.store.retention_default()?;
    Ok(Json(json!({
        "runs": heads.len(),
        "runs_bytes": heads.iter().map(|h| h.bytes).sum::<u64>(),
        // Rows of runs going now, plus the files (or objects) of ended ones.
        "output_lines": lines + heads.iter().filter(|h| h.output_store.is_some()).map(|h| h.log_lines).sum::<u64>(),
        "output_bytes": output_bytes + heads.iter().filter_map(|h| h.output_bytes).sum::<u64>(),
        "outputs_removed": heads.iter().filter(|h| h.output_removed_at.is_some()).count(),
        "oldest_run_at": heads.iter().map(|h| h.created_at).min(),
        "retention": ws.retention,
        "default": default,
        "effective": ws.retention.or(default),
        "last_purge": st.store.purge_report(&slug)?,
    })))
}
