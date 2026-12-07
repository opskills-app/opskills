//! Pausing new runs: for the whole server (server admins, Settings > Server > Maintenance) or
//! for one workspace (its Admins). Runs already going carry on; queued runs wait.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::audit::{self, By};
use crate::model::{AuditTarget, MAX_PAUSE_MESSAGE, MAX_PAUSE_SECONDS, Pause, PauseScope, Role, Status, now_ms};
use crate::template::seconds;
use crate::web::AppState;
use super::{Access, ApiError, ApiResult, CurrentUser, InWorkspace, Scope, bad};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/pause", get(pause_here))
        .route("/system/pause", get(server_pause).post(pause_server))
        .route("/system/resume", post(resume_server))
        .route("/workspaces/{slug}/pause", get(workspace_pause).post(pause_workspace))
        .route("/workspaces/{slug}/resume", post(resume_workspace))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    // What the web app shows everyone: whether new runs are paused where they are.
    ("GET", "/pause", Access::Role(Role::Viewer, Scope::Query)),
    ("GET", "/system/pause", Access::ServerAdmin),
    ("POST", "/system/pause", Access::ServerAdmin),
    ("POST", "/system/resume", Access::ServerAdmin),
    ("GET", "/workspaces/{slug}/pause", Access::Role(Role::Viewer, Scope::Slug)),
    ("POST", "/workspaces/{slug}/pause", Access::Role(Role::Admin, Scope::Slug)),
    ("POST", "/workspaces/{slug}/resume", Access::Role(Role::Admin, Scope::Slug)),
];

/// Body of a pause request. Everything is optional.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseInput {
    /// For people: why, and what to expect.
    #[serde(default)]
    message: String,
    /// When new runs resume by themselves, in epoch milliseconds.
    #[serde(default)]
    until: Option<u64>,
    /// Or how long from now, in seconds or like "30m".
    #[serde(default, deserialize_with = "seconds::option::deserialize")]
    for_seconds: Option<u64>,
}

impl PauseInput {
    fn parse(body: &str) -> ApiResult<Self> {
        if body.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(body).map_err(|e| bad(format!("Invalid pause: {e}")))
    }

    /// The pause it asks for, set by `by` now.
    fn pause(self, by: &str) -> ApiResult<Pause> {
        let message = self.message.split_whitespace().collect::<Vec<_>>().join(" ");
        if message.chars().count() > MAX_PAUSE_MESSAGE {
            return Err(bad(format!("The message can be up to {MAX_PAUSE_MESSAGE} characters.")));
        }
        let now = now_ms();
        let until = match (self.until, self.for_seconds) {
            (Some(_), Some(_)) => return Err(bad("Give an end time (until) or a length (for_seconds), not both.".into())),
            (Some(until), None) => Some(until),
            (None, Some(0)) => return Err(bad("A pause's length must be more than zero. Leave it out to pause until someone resumes.".into())),
            (None, Some(secs)) => Some(now.saturating_add(secs.saturating_mul(1000))),
            (None, None) => None,
        };
        if let Some(until) = until {
            if until <= now {
                return Err(bad("The time to resume must be in the future.".into()));
            }
            if until - now > MAX_PAUSE_SECONDS * 1000 {
                return Err(bad("A pause can end by itself at most 30 days from now. Leave the time out to pause until someone resumes.".into()));
            }
        }
        Ok(Pause { message, by: by.to_string(), at: now, until })
    }
}

/// Runs going now, by what they are doing: all of them, or one workspace's. Runs
/// called by another run count with their parent.
fn run_counts(st: &AppState, workspace: Option<&str>) -> ApiResult<serde_json::Value> {
    let (mut running, mut queued, mut waiting) = (0, 0, 0);
    for id in st.executor.active_runs() {
        let Some(run) = st.store.run(&id)? else { continue };
        if run.parent.is_some() || workspace.is_some_and(|ws| ws != run.workspace) {
            continue;
        }
        match run.status {
            Status::Running => running += 1,
            Status::Queued => queued += 1,
            Status::Waiting => waiting += 1,
            _ => {}
        }
    }
    Ok(json!({ "running": running, "queued": queued, "waiting": waiting }))
}

/// For the audit log: the message, and when it ends.
fn pause_detail(p: &Pause) -> Option<String> {
    let until = p.until.and_then(|u| chrono::DateTime::from_timestamp_millis(u as i64)).map(|t| format!("until {}", t.format("%Y-%m-%d %H:%M UTC")));
    let parts: Vec<String> = [(!p.message.is_empty()).then(|| p.message.clone()), until].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// Whether new runs are paused for the workspace the request is in.
async fn pause_here(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>) -> Json<serde_json::Value> {
    Json(json!({ "server": st.pauses.server(), "workspace": st.pauses.workspace(&ws) }))
}

fn server_status(st: &AppState) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(json!({ "pause": st.pauses.server(), "runs": run_counts(st, None)?, "paused_workspaces": st.pauses.paused_workspaces() })))
}

async fn server_pause(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    server_status(&st)
}

async fn pause_server(State(st): State<Arc<AppState>>, Extension(me): Extension<CurrentUser>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let pause = PauseInput::parse(&body)?.pause(&me.label())?;
    st.pauses.set(&st.store, &PauseScope::Server, Some(pause.clone()))?;
    tracing::info!(by = %pause.by, "new runs are paused on this server");
    audit::record(&st, &By::user(&me), None, "server.pause", None, pause_detail(&pause));
    server_status(&st)
}

async fn resume_server(State(st): State<Arc<AppState>>, Extension(me): Extension<CurrentUser>) -> ApiResult<Json<serde_json::Value>> {
    if let Some(was) = st.pauses.server() {
        st.pauses.set(&st.store, &PauseScope::Server, None)?;
        tracing::info!(by = %me.label(), "new runs resume on this server");
        audit::record(&st, &By::user(&me), None, "server.resume", None, Some(format!("paused by {}", was.by)));
    }
    server_status(&st)
}

fn workspace_status(st: &AppState, slug: &str) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(json!({ "pause": st.pauses.workspace(slug), "server": st.pauses.server(), "runs": run_counts(st, Some(slug))? })))
}

fn workspace_name(st: &AppState, slug: &str) -> ApiResult<String> {
    Ok(st.store.workspace(slug)?.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "No such workspace."))?.name)
}

async fn workspace_pause(State(st): State<Arc<AppState>>, Path(slug): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    workspace_name(&st, &slug)?;
    workspace_status(&st, &slug)
}

async fn pause_workspace(State(st): State<Arc<AppState>>, Extension(me): Extension<CurrentUser>, Path(slug): Path<String>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let name = workspace_name(&st, &slug)?;
    let pause = PauseInput::parse(&body)?.pause(&me.label())?;
    st.pauses.set(&st.store, &PauseScope::Workspace(slug.clone()), Some(pause.clone()))?;
    tracing::info!(workspace = %slug, by = %pause.by, "new runs are paused in the workspace");
    audit::record(&st, &By::user(&me), Some(&slug), "workspace.pause", Some(AuditTarget::new("workspace", &slug, &name)), pause_detail(&pause));
    workspace_status(&st, &slug)
}

async fn resume_workspace(State(st): State<Arc<AppState>>, Extension(me): Extension<CurrentUser>, Path(slug): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let name = workspace_name(&st, &slug)?;
    if let Some(was) = st.pauses.workspace(&slug) {
        st.pauses.set(&st.store, &PauseScope::Workspace(slug.clone()), None)?;
        tracing::info!(workspace = %slug, by = %me.label(), "new runs resume in the workspace");
        audit::record(&st, &By::user(&me), Some(&slug), "workspace.resume", Some(AuditTarget::new("workspace", &slug, &name)), Some(format!("paused by {}", was.by)));
    }
    workspace_status(&st, &slug)
}
