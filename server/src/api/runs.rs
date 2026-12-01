//! Runs: start, list, follow live, retry and cancel.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use futures_util::stream::{self, Stream, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::BroadcastStream;

use crate::executor::{Event, StartError};
use crate::model::{
    ADHOC_TRIGGER, Adhoc, DEFAULT_STEP_TIMEOUT, LOCAL_HOST_ID, LOCAL_HOST_NAME, LogLine, Rollout, Run, RunHost, Runbook, RunbookInput, Status, Step, Targets, now_ms,
};
use crate::template::seconds;
use crate::model::Role;
use crate::audit::{self, By};
use crate::model::AuditTarget;
use crate::web::AppState;
use super::{Access, ApiError, ApiResult, CurrentUser, InWorkspace, Scope};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/runbooks/{id}/runs", post(start_run))
        // The largest file a run can be given, whatever `runs.max_file_mb` says; a lower
        // setting is checked when the file is kept.
        .route("/runbooks/{id}/files", post(upload_file).layer(axum::extract::DefaultBodyLimit::max((crate::uploads::MAX_FILE_MB * 1024 * 1024) as usize)))
        .route("/runs/adhoc", post(run_adhoc))
        .route("/runs/{id}", get(get_run).delete(super::history::delete_run))
        .route("/runs/{id}/logs", get(run_logs))
        .route("/runs/{id}/logs.txt", get(run_logs_text))
        .route("/runs/{id}/events", get(run_events))
        .route("/runs/{id}/cancel", post(cancel_run))
        .route("/runs/{id}/retry", post(retry_run))
        .route("/runs/{id}/approve", post(approve_run))
        .route("/runs/{id}/reject", post(reject_run))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    ("POST", "/runbooks/{id}/runs", Access::Role(Role::Operator, Scope::Runbook)),
    // A file for a run of the runbook: for those who can start one.
    ("POST", "/runbooks/{id}/files", Access::Role(Role::Operator, Scope::Runbook)),
    // A command nobody reviewed as a runbook: for those who could write it into one.
    ("POST", "/runs/adhoc", Access::Role(Role::Editor, Scope::Query)),
    ("GET", "/runs/{id}", Access::Role(Role::Viewer, Scope::Run)),
    ("GET", "/runs/{id}/logs", Access::Role(Role::Viewer, Scope::Run)),
    ("GET", "/runs/{id}/logs.txt", Access::Role(Role::Viewer, Scope::Run)),
    ("GET", "/runs/{id}/events", Access::Role(Role::Viewer, Scope::Run)),
    ("POST", "/runs/{id}/cancel", Access::Role(Role::Operator, Scope::Run)),
    ("POST", "/runs/{id}/retry", Access::Role(Role::Operator, Scope::Run)),
    // Who may answer depends on the approval step; a person must, not a token.
    ("POST", "/runs/{id}/approve", Access::SessionRole(Role::Viewer, Scope::Run)),
    ("POST", "/runs/{id}/reject", Access::SessionRole(Role::Viewer, Scope::Run)),
];

/// Optional body of `POST /runbooks/{id}/runs`.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartRunInput {
    #[serde(default)]
    inputs: serde_json::Map<String, serde_json::Value>,
}

async fn start_run(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>, body: String) -> ApiResult<Response> {
    let rb = st.store.runbook(&id)?.ok_or_else(|| ApiError::not_found("Runbook"))?;
    let start: StartRunInput = if body.trim().is_empty() {
        StartRunInput::default()
    } else {
        serde_json::from_str(&body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid run request: {e}")))?
    };
    let run = start_runbook(&st, &rb, &start.inputs, &By::user(&user), "manual")?;
    Ok((StatusCode::CREATED, Json(run)).into_response())
}

/// Start a run of `rb` on its targets: check the inputs, decrypt its secrets (held only
/// in memory for the run), pick the hosts and hand it to the executor. Used by the
/// API, schedules and webhooks.
pub fn start_runbook(st: &AppState, rb: &Runbook, given: &serde_json::Map<String, serde_json::Value>, by: &By, trigger: &str) -> ApiResult<Run> {
    check_not_paused(st, &rb.workspace)?;
    check_on(rb)?;
    let values = st.executor.prepare(rb, given).map_err(|e| match e {
        StartError::BadInput(m) => ApiError::new(StatusCode::BAD_REQUEST, m),
        StartError::Conflict(m) => ApiError::new(StatusCode::CONFLICT, m),
        StartError::Internal(e) => e.into(),
    })?;
    let (hosts, skipped, not_picked) = run_hosts(st, rb)?;
    let mut run = Run::new(rb, &by.label(), hosts, &values.inputs);
    run.not_picked = not_picked;
    run.starter = (by.actor != audit::SYSTEM).then(|| by.actor.clone());
    // A run started with an API token counts as an API run.
    let trigger = if trigger == "manual" && by.via.as_deref().is_some_and(|v| v.starts_with("token ")) { "api" } else { trigger };
    run.trigger = trigger.into();
    run.skipped_hosts = skipped;
    let run = started(st.executor.start(run, values, rb.one_at_a_time)?)?;
    audit::record(st, by, Some(&rb.workspace), "run.start", Some(AuditTarget::new("run", &run.id, &rb.name)), Some(format!("{trigger} run")));
    Ok(run)
}

#[derive(Deserialize)]
struct FileQuery {
    /// What the file is called, for the run's page and for the hosts.
    #[serde(default)]
    name: String,
}

/// Take a file for one of the runbook's file inputs: the request's body is the file. The
/// answer's `id` is the value to give for the input when starting the run. The file
/// waits an hour for that; a run that takes it keeps it until it ends.
async fn upload_file(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>, Query(q): Query<FileQuery>, body: axum::body::Bytes) -> ApiResult<Response> {
    let rb = st.store.runbook(&id)?.ok_or_else(|| ApiError::not_found("Runbook"))?;
    if !rb.inputs.iter().any(|d| d.kind == crate::model::InputKind::File) {
        return Err(ApiError::new(StatusCode::CONFLICT, format!("{} has no file input, so it takes no file.", rb.name)));
    }
    if body.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "The file is empty. Send the file as the request's body."));
    }
    if body.len() as u64 > st.uploads.max_bytes() {
        return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, format!("The file is larger than {} MB, the most a run's file can be on this server.", st.uploads.max_bytes() / 1024 / 1024)));
    }
    let (uploads, rb_id, ws, by, name) = (st.uploads.clone(), rb.id.clone(), rb.workspace.clone(), user.user.clone(), q.name.clone());
    let upload = tokio::task::spawn_blocking(move || uploads.save(&rb_id, &ws, &by, &name, &body)).await.map_err(|e| anyhow::anyhow!("{e}"))?.map_err(|e| anyhow::anyhow!(e))?;
    Ok((StatusCode::CREATED, Json(json!({ "id": upload.id, "name": upload.name, "size": upload.size, "sha256": upload.sha256, "expires_at": upload.expires_at() }))).into_response())
}

/// Body of `POST /runs/adhoc`: a command to run now, without a runbook.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdhocInput {
    command: String,
    /// What the run is called in the history; the command's first line when left out.
    #[serde(default)]
    name: String,
    /// Where it runs. Empty means the OpSkills server itself.
    #[serde(default)]
    targets: Targets,
    /// The command's timeout, in seconds or like "10m"; 10 minutes when left out.
    #[serde(default, deserialize_with = "seconds::option::deserialize")]
    timeout_seconds: Option<u64>,
    /// A limit for the whole run, over all its hosts.
    #[serde(default, deserialize_with = "seconds::option::deserialize")]
    run_timeout_seconds: Option<u64>,
    #[serde(default)]
    rollout: Rollout,
    /// Vault secrets the command gets as environment variables. None unless listed.
    #[serde(default)]
    secrets: Vec<String>,
}

/// What an ad hoc run is made of, checked like a runbook with one step for the
/// workspace `ws`. It is never stored: the run keeps what it needs.
fn adhoc_runbook(st: &AppState, ws: &str, input: AdhocInput) -> ApiResult<Runbook> {
    let bad = |m: &str| ApiError::new(StatusCode::BAD_REQUEST, m.to_string());
    if input.command.trim().is_empty() {
        return Err(bad("Type a command to run."));
    }
    let first_line = input.command.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let name = match input.name.trim() {
        "" => first_line.chars().take(100).collect::<String>(),
        given => given.to_string(),
    };
    let checked = super::runbooks::checked_input(
        st,
        ws,
        RunbookInput {
            opskills: None,
            slug: None,
            name,
            description: String::new(),
            tags: vec![],
            inputs: vec![],
            steps: vec![Step { name: "Command".into(), run: input.command, ..Step::default() }],
            on_step_failure: Default::default(),
            output_limit: None,
            exact_order: false,
            mask: vec![],
            highlight: vec![],
            rollout: input.rollout,
            schedules: vec![],
            notifications: vec![],
            secrets: input.secrets,
            targets: input.targets,
            timeout_seconds: input.timeout_seconds,
            run_timeout_seconds: input.run_timeout_seconds,
            enabled: None,
            one_at_a_time: None,
        },
        None,
        &super::runbooks::Given::default(),
    )
    // There is one step, and no inputs to add.
    .map_err(|e| ApiError::new(e.status, e.detail.trim_start_matches("Step 1: ").replace(" Add an input with that name or fix the spelling.", " A command run this way has no inputs.")))?;
    let now = now_ms();
    Ok(Runbook {
        id: String::new(),
        workspace: ws.to_string(),
        slug: String::new(),
        git: None,
        name: checked.name,
        description: checked.description,
        tags: checked.tags,
        inputs: checked.inputs,
        steps: checked.steps,
        on_step_failure: checked.on_step_failure,
        output_limit: checked.output_limit.unwrap_or_default(),
        exact_order: checked.exact_order,
        mask: checked.mask,
        highlight: checked.highlight,
        rollout: checked.rollout,
        schedules: checked.schedules,
        notifications: checked.notifications,
        secrets: checked.secrets,
        targets: checked.targets,
        timeout_seconds: checked.timeout_seconds.unwrap_or(DEFAULT_STEP_TIMEOUT),
        run_timeout_seconds: checked.run_timeout_seconds,
        enabled: true,
        one_at_a_time: false,
        created_at: now,
        updated_at: now,
    })
}

/// A command for the audit log: its first line, and how many more there are.
fn command_summary(command: &str) -> String {
    let mut lines = command.lines().map(str::trim).filter(|l| !l.is_empty());
    let first: String = lines.next().unwrap_or_default().chars().take(300).collect();
    match lines.count() {
        0 => first,
        1 => format!("{first} (and 1 more line)"),
        n => format!("{first} (and {n} more lines)"),
    }
}

/// Run a command now, without a runbook: on the hosts given, as a run like any other.
async fn run_adhoc(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Extension(InWorkspace(ws)): Extension<InWorkspace>, body: String) -> ApiResult<Response> {
    let input: AdhocInput = serde_json::from_str(&body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid request: {e}")))?;
    check_not_paused(&st, &ws)?;
    let rb = adhoc_runbook(&st, &ws, input)?;
    let values = st.executor.prepare(&rb, &serde_json::Map::new()).map_err(|e| match e {
        StartError::BadInput(m) => ApiError::new(StatusCode::BAD_REQUEST, m),
        StartError::Conflict(m) => ApiError::new(StatusCode::CONFLICT, m),
        StartError::Internal(e) => e.into(),
    })?;
    let (hosts, skipped, not_picked) = run_hosts(&st, &rb)?;
    let by = By::user(&user);
    let mut run = Run::new(&rb, &by.label(), hosts, &values.inputs);
    run.not_picked = not_picked;
    run.starter = Some(user.user.clone());
    run.trigger = ADHOC_TRIGGER.into();
    run.adhoc = Some(Adhoc { targets: rb.targets.clone() });
    run.skipped_hosts = skipped;
    let run = started(st.executor.start(run, values, false)?)?;
    let detail = format!("on {} host{}: {}", run.hosts.len(), if run.hosts.len() == 1 { "" } else { "s" }, command_summary(&rb.steps[0].run));
    audit::record(&st, &by, Some(&ws), "run.adhoc", Some(AuditTarget::new("run", &run.id, &rb.name)), Some(detail));
    Ok((StatusCode::CREATED, Json(run)).into_response())
}

/// Nothing new starts while new runs are paused for the server or the workspace, or
/// while the server is stopping. Runs already going are not asked.
fn check_not_paused(st: &AppState, workspace: &str) -> ApiResult<()> {
    match st.pauses.blocking(workspace) {
        Some(why) => Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, why.message())),
        None => Ok(()),
    }
}

/// What the last stop left unfinished. A run that was queued and had not begun is
/// queued again, as it was; every other one ends as failed. Returns how many of each.
pub fn recover_interrupted(st: &Arc<AppState>) -> anyhow::Result<(usize, usize)> {
    // At a start nothing is going yet; a run this server has going is never touched.
    let going = st.executor.active_runs();
    let mut runs = st.store.interrupted_runs()?;
    runs.retain(|run| !going.contains(&run.id));
    // In the order they were started, so they queue as they did.
    runs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
    let (mut requeued, mut failed) = (0, 0);
    for run in runs {
        match values_again(st, &run) {
            Ok(values) => {
                tracing::info!(run_id = %run.id, runbook = %run.runbook_name, "a run queued before the last stop waits again");
                st.executor.start(run, values, false)?;
                requeued += 1;
            }
            Err(why) => {
                st.store.fail_interrupted_run(run, &why)?;
                failed += 1;
            }
        }
    }
    Ok((requeued, failed))
}

/// What a run left queued needs to start after all, or why it can't: a run holds its
/// secrets and input values only in memory, so they are read again from its runbook.
fn values_again(st: &AppState, run: &Run) -> Result<crate::executor::RunValues, String> {
    if run.status != Status::Queued || run.started_at.is_some() || run.parent.is_some() {
        return Err("The server stopped while this run was in progress.".into());
    }
    const BEFORE: &str = "The server stopped before this run started";
    let rb = match &run.adhoc {
        Some(adhoc) => adhoc_runbook(
            st,
            &run.workspace,
            AdhocInput {
                command: run.steps.first().map(|s| s.run.clone()).unwrap_or_default(),
                name: run.runbook_name.clone(),
                targets: adhoc.targets.clone(),
                timeout_seconds: Some(run.timeout_seconds),
                run_timeout_seconds: run.run_timeout_seconds,
                rollout: run.rollout.clone(),
                secrets: run.secrets.clone(),
            },
        )
        .map_err(|e| format!("{BEFORE}, and it can't start now: {}", e.detail()))?,
        None => {
            let rb = st.store.runbook(&run.runbook_id).map_err(|e| format!("{BEFORE}, and its runbook couldn't be read: {e}"))?.ok_or_else(|| format!("{BEFORE}, and its runbook was deleted since."))?;
            if rb.updated_at > run.created_at {
                return Err(format!("{BEFORE}, and its runbook was changed since. Start it again."));
            }
            rb
        }
    };
    if rb.inputs.iter().any(|d| d.kind == crate::model::InputKind::Secret) {
        return Err(format!("{BEFORE}, and the values of secret inputs are not kept. Start it again."));
    }
    if !run.files.is_empty() {
        return Err(format!("{BEFORE}, and the files it was given are not kept. Start it again."));
    }
    let given = run.inputs.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone()))).collect();
    st.executor.prepare(&rb, &given).map_err(|e| format!("{BEFORE}, and it can't start now: {e}"))
}

/// A runbook that's turned off starts nothing.
fn check_on(rb: &Runbook) -> ApiResult<()> {
    if rb.enabled {
        Ok(())
    } else {
        Err(ApiError::new(StatusCode::CONFLICT, "This runbook is turned off. Turn it on in its editor to run it."))
    }
}

/// The run that started, or why none did: the runbook runs one at a time and a run is
/// still going.
fn started(s: crate::executor::Started) -> ApiResult<Run> {
    match s {
        crate::executor::Started::Run(run) => Ok(*run),
        crate::executor::Started::Busy(id) => Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("Run #{} of this runbook is still going, and it runs one at a time. Wait for it to end, or cancel it.", crate::executor::run_number(&id)),
        )),
        crate::executor::Started::Refused(why) => Err(ApiError::new(StatusCode::CONFLICT, why)),
    }
}

/// Every host of `workspace` a run could reach now: with an agent, or over SSH.
pub fn reachable_hosts(st: &AppState, workspace: &str) -> anyhow::Result<Vec<RunHost>> {
    Ok(crate::inventory::workspace_hosts(st, workspace)?
        .into_iter()
        .filter_map(|h| match h.reach {
            crate::inventory::Reach::Agent => Some(RunHost { id: h.host.id, name: h.host.name, attributes: h.host.attributes, tags: h.host.tags, ssh: None }),
            crate::inventory::Reach::Ssh => Some(RunHost { id: h.host.id, name: h.host.name, attributes: h.host.attributes, tags: h.host.tags, ssh: h.ssh }),
            crate::inventory::Reach::Listed => None,
        })
        .collect())
}

/// Keep `n` of `hosts`, chosen by chance, in the order they came in. Returns them and
/// the names of the others.
fn pick_hosts(hosts: Vec<RunHost>, n: usize) -> (Vec<RunHost>, Vec<String>) {
    if hosts.len() <= n {
        return (hosts, vec![]);
    }
    // Every host draws a number; the lowest `n` are in.
    let mut drawn: Vec<(u64, usize)> = (0..hosts.len()).map(|i| (u64::from_le_bytes(crate::firststart::random_bytes::<8>()), i)).collect();
    drawn.sort_unstable();
    let chosen: std::collections::HashSet<usize> = drawn[..n].iter().map(|(_, i)| *i).collect();
    let (mut kept, mut left) = (Vec::new(), Vec::new());
    for (i, h) in hosts.into_iter().enumerate() {
        if chosen.contains(&i) { kept.push(h) } else { left.push(h.name) }
    }
    (kept, left)
}

/// The hosts a run of `rb` goes to, in the order they run: those its targets match and
/// something can reach, fewer when the targets pick some by chance, ordered as its
/// rollout says. With them, the names of matched hosts nothing can reach, and of those
/// the pick left out. Without an order of the rollout's, the server comes first if
/// targeted, then the workspace's hosts as it lists them.
fn run_hosts(st: &AppState, rb: &Runbook) -> ApiResult<(Vec<RunHost>, Vec<String>, Vec<String>)> {
    let local = RunHost { id: LOCAL_HOST_ID.into(), name: LOCAL_HOST_NAME.into(), attributes: Default::default(), tags: vec![], ssh: None };
    if rb.targets.is_server() {
        return Ok((vec![local], vec![], vec![]));
    }
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    if rb.targets.hosts.iter().any(|h| h == LOCAL_HOST_ID) {
        out.push(local);
    }
    // Only the hosts of the runbook's workspace, as its inventory lists them.
    for h in crate::inventory::workspace_hosts(st, &rb.workspace)? {
        if rb.targets.includes(&h.host) {
            match h.reach {
                crate::inventory::Reach::Agent => out.push(RunHost { id: h.host.id, name: h.host.name, attributes: h.host.attributes, tags: h.host.tags, ssh: None }),
                crate::inventory::Reach::Ssh => out.push(RunHost { id: h.host.id, name: h.host.name, attributes: h.host.attributes, tags: h.host.tags, ssh: h.ssh }),
                crate::inventory::Reach::Listed => skipped.push(h.host.name),
            }
        }
    }
    if out.is_empty() {
        let why = if skipped.is_empty() {
            "No hosts match this runbook's targets. Enroll a host or edit the runbook.".to_string()
        } else {
            format!("The hosts this runbook targets ({}) are only listed by an inventory source; nothing can reach them yet. Install the agent on them.", skipped.join(", "))
        };
        return Err(ApiError::new(StatusCode::CONFLICT, why));
    }
    let (mut out, not_picked) = match rb.targets.pick {
        Some(n) => pick_hosts(out, n as usize),
        None => (out, vec![]),
    };
    rb.rollout.order_hosts(&mut out);
    Ok((out, skipped, not_picked))
}

async fn get_run(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> ApiResult<Json<Run>> {
    st.store.run(&id)?.map(Json).ok_or_else(|| ApiError::not_found("Run"))
}

#[derive(Deserialize, Default)]
struct LogsQuery {
    /// Lines after this sequence number (going forward).
    after: Option<u64>,
    /// Lines before this sequence number (going back from it).
    before: Option<u64>,
    /// The last N matching lines.
    tail: Option<usize>,
    limit: Option<usize>,
    /// Only this step (its index in the run's steps).
    step: Option<usize>,
    /// Only this host, by name.
    host: Option<String>,
    /// Only these streams: stdout, stderr, system (comma separated).
    stream: Option<String>,
    /// Only lines containing this text (ignoring case).
    q: Option<String>,
    /// Only errors: stderr, plus the messages of steps that failed or were cancelled.
    #[serde(default)]
    errors: bool,
    /// `hide` leaves out the steps' quiet lines, except those of steps that failed.
    quiet: Option<String>,
}

impl LogsQuery {
    /// Whether a line of `run` passes the filters.
    fn filter(&self, run: &Run) -> ApiResult<impl Fn(&LogLine) -> bool + '_> {
        let streams: Option<Vec<&str>> = self.stream.as_deref().map(|s| s.split(',').map(str::trim).filter(|s| !s.is_empty()).collect());
        if let Some(list) = &streams
            && let Some(bad) = list.iter().find(|s| !["stdout", "stderr", "system"].contains(s))
        {
            return Err(crate::api::bad(format!("{bad:?} isn't a stream; use stdout, stderr or system.")));
        }
        let hide_quiet = match self.quiet.as_deref() {
            None | Some("show") => false,
            Some("hide") => true,
            Some(other) => return Err(crate::api::bad(format!("quiet={other:?} isn't known; use hide or show."))),
        };
        let q = self.q.as_deref().map(str::to_lowercase).filter(|q| !q.is_empty());
        let failed: Vec<bool> = run.steps.iter().map(|s| matches!(s.status, Status::Failed | Status::Cancelled)).collect();
        Ok(move |l: &LogLine| {
            (!self.errors || l.stream == "stderr" || (l.stream == "system" && failed.get(l.step).copied().unwrap_or(false)))
                && (!hide_quiet || !l.quiet || failed.get(l.step).copied().unwrap_or(false))
                && self.step.is_none_or(|s| l.step == s)
                && self.host.as_deref().is_none_or(|h| l.host == h)
                && streams.as_ref().is_none_or(|list| list.contains(&l.stream.as_str()))
                && q.as_ref().is_none_or(|q| l.line.to_lowercase().contains(q.as_str()))
        })
    }
}

/// A run's output: the lines matching the filters, forward after `after`, or the last
/// `tail` (or `limit`) before `before`. `more` says whether more lines match that way.
/// Make an ended run's output readable here (download it from the bucket if it's there).
async fn local_output(st: &Arc<AppState>, run: &Run) -> ApiResult<()> {
    let (st2, run2) = (st.clone(), run.clone());
    tokio::task::spawn_blocking(move || crate::output::ensure_local(&st2, &run2))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))
}

async fn run_logs(State(st): State<Arc<AppState>>, Path(id): Path<String>, Query(q): Query<LogsQuery>) -> ApiResult<Json<serde_json::Value>> {
    let run = st.store.run(&id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    local_output(&st, &run).await?;
    let backward = q.tail.is_some() || q.before.is_some();
    let limit = q.tail.or(q.limit).unwrap_or(5000).clamp(1, 20_000);
    let keep = q.filter(&run)?;
    let (lines, more) = st.store.logs_matching(&id, q.after.unwrap_or(0), q.before, backward, limit, keep)?;
    Ok(Json(json!({ "lines": lines, "more": more, "total": run.log_lines })))
}

/// A run's output as plain text, for saving: `time host step stream line`, tab separated,
/// or only the lines with `raw=true`. Takes the same filters as the JSON output.
async fn run_logs_text(State(st): State<Arc<AppState>>, Path(id): Path<String>, Query(q): Query<LogsQuery>, Query(f): Query<TextFormat>) -> ApiResult<Response> {
    let run = st.store.run(&id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    local_output(&st, &run).await?;
    let keep = q.filter(&run)?;
    let (lines, _) = st.store.logs_matching(&id, 0, None, false, 200_000, keep)?;
    let mut text = String::with_capacity(lines.len() * 64);
    for l in &lines {
        if f.raw {
            text.push_str(&l.line);
        } else {
            let step = run.steps.get(l.step).map(|s| s.name.as_str()).unwrap_or("");
            text.push_str(&format!("{}\t{}\t{}\t{}\t{}", iso_time(l.ts), l.host, step, l.stream, l.line));
        }
        text.push('\n');
    }
    let file = format!("run-{}-{}.log", crate::executor::run_number(&run.id), slug(&run.runbook_name));
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8".to_string()),
            (axum::http::header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\"")),
        ],
        text,
    )
        .into_response())
}

#[derive(Deserialize, Default)]
struct TextFormat {
    #[serde(default)]
    raw: bool,
}

/// `2026-11-28T18:56:04.123Z` for milliseconds since 1970.
fn iso_time(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64).map(|d| d.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).unwrap_or_default()
}

/// A file-name-safe form of a runbook name.
fn slug(name: &str) -> String {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() { "run".into() } else { s.chars().take(40).collect() }
}

/// Start a new run of the same runbook on the hosts of run `id` that didn't finish
/// well. It uses the runbook as it is now, and the earlier run's input values unless
/// the body gives new ones; secret inputs are never stored, so they must be given again.
async fn retry_run(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>, body: String) -> ApiResult<Response> {
    let conflict = |m: &str| ApiError::new(StatusCode::CONFLICT, m.to_string());
    let earlier = st.store.run(&id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    if !earlier.status.is_finished() {
        return Err(conflict("This run is still going. Retry it after it ends."));
    }
    check_not_paused(&st, &earlier.workspace)?;
    let rb = match &earlier.adhoc {
        // An ad hoc run is its own definition, and running it again takes the role
        // running it the first time took.
        Some(adhoc) => {
            let role = st.store.user(&user.user)?.and_then(|u| u.user.role_in(&earlier.workspace));
            if role < Some(Role::Editor) {
                return Err(ApiError::new(StatusCode::FORBIDDEN, "Only Editors and Admins can run a command that isn't a runbook."));
            }
            let command = earlier.steps.first().map(|s| s.run.clone()).unwrap_or_default();
            adhoc_runbook(
                &st,
                &earlier.workspace,
                AdhocInput {
                    command,
                    name: earlier.runbook_name.clone(),
                    targets: adhoc.targets.clone(),
                    timeout_seconds: Some(earlier.timeout_seconds),
                    run_timeout_seconds: earlier.run_timeout_seconds,
                    rollout: earlier.rollout.clone(),
                    secrets: earlier.secrets.clone(),
                },
            )?
        }
        None => st.store.runbook(&earlier.runbook_id)?.ok_or_else(|| conflict("The runbook of this run was deleted, so it can't be retried."))?,
    };
    check_on(&rb)?;
    let mut hosts = earlier.unfinished_hosts();
    if hosts.is_empty() {
        return Err(conflict("Every host of this run succeeded; there is nothing to retry."));
    }
    let mut kept = Vec::new();
    for h in hosts.drain(..) {
        if h.id == LOCAL_HOST_ID || st.store.stored_host(&h.id)?.is_some_and(|s| s.host.workspaces.contains(&rb.workspace)) {
            kept.push(h);
        }
    }
    if kept.is_empty() {
        return Err(conflict("The hosts to retry have all been removed."));
    }
    rb.rollout.order_hosts(&mut kept);
    let start: StartRunInput = if body.trim().is_empty() {
        StartRunInput::default()
    } else {
        serde_json::from_str(&body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid retry request: {e}")))?
    };
    // The earlier values (secret ones were masked and files are gone, so they're left
    // out), then any given now.
    let mut given = serde_json::Map::new();
    for def in &rb.inputs {
        match earlier.inputs.get(&def.name) {
            Some(v) if !matches!(def.kind, crate::model::InputKind::Secret | crate::model::InputKind::File) && v != crate::model::MASK => {
                given.insert(def.name.clone(), serde_json::Value::String(v.clone()));
            }
            _ => {}
        }
    }
    given.extend(start.inputs);
    let values = st.executor.prepare(&rb, &given).map_err(|e| match e {
        StartError::BadInput(m) => ApiError::new(StatusCode::BAD_REQUEST, m),
        StartError::Conflict(m) => ApiError::new(StatusCode::CONFLICT, m),
        StartError::Internal(e) => e.into(),
    })?;
    let mut run = Run::new(&rb, &user.label(), kept, &values.inputs);
    run.starter = Some(user.user.clone());
    run.trigger = "retry".into();
    run.retry_of = Some(earlier.id.clone());
    run.adhoc = earlier.adhoc.clone();
    let run = started(st.executor.start(run, values, rb.one_at_a_time)?)?;
    tracing::info!(run_id = %run.id, retry_of = %earlier.id, hosts = run.hosts.len(), "retrying unfinished hosts");
    audit::record(&st, &By::user(&user), Some(&rb.workspace), "run.retry", Some(AuditTarget::new("run", &run.id, &rb.name)), Some(format!("{} host(s) of run {}", run.hosts.len(), earlier.id)));
    Ok((StatusCode::CREATED, Json(run)).into_response())
}

async fn cancel_run(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let run = st.store.run(&id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    if run.status.is_finished() || !st.executor.cancel(&id) {
        return Err(ApiError::new(StatusCode::CONFLICT, "This run has already finished."));
    }
    audit::record(&st, &By::user(&user), Some(&run.workspace), "run.cancel", Some(AuditTarget::new("run", &id, &run.runbook_name)), None);
    Ok(StatusCode::ACCEPTED)
}

fn sse(event: &str, data: impl serde::Serialize) -> Result<SseEvent, Infallible> {
    Ok(SseEvent::default().event(event).data(serde_json::to_string(&data).unwrap_or_default()))
}

/// Live run updates: the run, all output so far, then new output and status changes,
/// and finally an `end` event. Finished runs get their stored output and `end`.
async fn run_events(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> ApiResult<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>> {
    let run = st.store.run(&id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    let live = st.executor.subscribe(&id);
    let (backlog, rx) = match live {
        Some((lines, rx)) => (lines, Some(rx)),
        None => {
            // A bucket that can't be reached shouldn't stop the run page from opening.
            if let Err(e) = local_output(&st, &run).await {
                tracing::warn!(run_id = %id, error = %e.detail(), "output not readable");
            }
            (st.store.logs(&id, 0, 20_000)?, None)
        }
    };
    let mut initial = vec![sse("run", &run)];
    initial.extend(backlog.iter().map(|l| sse("log", l)));

    let updates = match rx {
        Some(rx) => BroadcastStream::new(rx)
            .filter_map(|item| async move {
                match item {
                    Ok(Event::Log(line)) => Some(sse("log", &line)),
                    Ok(Event::Run(run)) => Some(sse("run", &*run)),
                    Err(_) => None,
                }
            })
            .boxed(),
        None => stream::empty().boxed(),
    };
    let store = st.store.clone();
    let end = stream::once(async move {
        let last = store.run(&id).ok().flatten();
        Ok::<_, Infallible>(SseEvent::default().event("end").data(serde_json::to_string(&last).unwrap_or_default()))
    });
    let all = stream::iter(initial).chain(updates).chain(end);
    Ok(Sse::new(all).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

/// Body of `POST /runs/{id}/approve` and `/reject`.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct AnswerInput {
    #[serde(default)]
    comment: String,
    /// The approval step's index in the runbook, when more than one is waiting.
    #[serde(default)]
    step: Option<usize>,
}

async fn approve_run(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>, body: String) -> ApiResult<Json<serde_json::Value>> {
    answer_run(&st, &user, &id, &body, true)
}

async fn reject_run(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>, body: String) -> ApiResult<Json<serde_json::Value>> {
    answer_run(&st, &user, &id, &body, false)
}

/// Answer the approval a run is waiting for, as `user`.
fn answer_run(st: &Arc<AppState>, user: &CurrentUser, id: &str, body: &str, approved: bool) -> ApiResult<Json<serde_json::Value>> {
    let conflict = |m: String| ApiError::new(StatusCode::CONFLICT, m);
    let input: AnswerInput = if body.trim().is_empty() { AnswerInput::default() } else { serde_json::from_str(body).map_err(|e| crate::api::bad(format!("Invalid answer: {e}")))? };
    let comment = input.comment.trim().to_string();
    if comment.chars().count() > 1000 {
        return Err(crate::api::bad("A comment is at most 1000 characters.".into()));
    }
    let run = st.store.run(id)?.ok_or_else(|| ApiError::not_found("Run"))?;
    let open: Vec<&crate::model::Approval> = run.approvals.iter().filter(|a| a.outcome.is_none()).collect();
    let approval = match input.step {
        Some(step) => open.iter().find(|a| a.step == step).copied().ok_or_else(|| conflict("Nothing is waiting for approval at that step.".into()))?,
        None => match open.as_slice() {
            [] => return Err(conflict("This run isn't waiting for approval.".into())),
            [one] => *one,
            _ => return Err(crate::api::bad(format!("More than one approval is waiting; say which with \"step\" ({}).", open.iter().map(|a| a.step.to_string()).collect::<Vec<_>>().join(", ")))),
        },
    };
    let role = st.store.user(&user.user)?.and_then(|u| u.user.role_in(&run.workspace));
    approval.may_answer(&user.user, role, run.starter.as_deref()).map_err(|e| ApiError::new(StatusCode::FORBIDDEN, e))?;
    let decision = crate::model::Decision { user: user.user.clone(), approved, comment: comment.clone(), at: crate::model::now_ms() };
    st.executor.answer(&run.id, approval.step, decision).map_err(conflict)?;
    let detail = if comment.is_empty() { format!("step {:?}", approval.name) } else { format!("step {:?}: {comment}", approval.name) };
    audit::record(st, &By::user(user), Some(&run.workspace), if approved { "run.approve" } else { "run.reject" }, Some(AuditTarget::new("run", &run.id, &run.runbook_name)), Some(detail));
    Ok(Json(json!({ "ok": true })))
}
