//! Runbooks as files: a runbook or a whole workspace's runbooks as YAML, and files taken
//! back in, first as a check that changes nothing and then for real, all or nothing.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::runbooks::{assemble, check_calls, checked_input, of_workspace};
use super::{Access, ApiError, ApiResult, CurrentUser, InWorkspace, Scope};
use crate::audit::{self, By};
use crate::model::{validate_runbook_slug, AuditTarget, Notification, Role, Runbook, RunbookInput, Schedule, DEFAULT_STEP_TIMEOUT, now_ms};
use crate::runbook_file::{self, Names, MAX_DOCUMENTS};
use crate::web::AppState;

/// The most an import can send: plenty for hundreds of runbooks.
const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/runbooks/export", get(export_all))
        .route("/runbooks/import", post(import).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)))
        .route("/runbooks/{id}/export", get(export_one))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    // A file says nothing the runbook's readers can't already see.
    ("GET", "/runbooks/export", Access::Role(Role::Viewer, Scope::Query)),
    ("POST", "/runbooks/import", Access::Role(Role::Editor, Scope::Query)),
    ("GET", "/runbooks/{id}/export", Access::Role(Role::Viewer, Scope::Runbook)),
];

/// How files name the hosts and runbooks of `ws`.
fn names_of(st: &AppState, ws: &str, runbooks: &[Runbook]) -> ApiResult<Names> {
    Ok(Names {
        hosts: crate::inventory::workspace_hosts(st, ws)?.into_iter().map(|h| (h.host.id, h.host.name)).collect(),
        runbooks: runbooks.iter().map(|r| (r.id.clone(), r.slug.clone())).collect(),
    })
}

fn yaml(file_name: &str, content: String) -> Response {
    ([(header::CONTENT_TYPE, "application/yaml; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file_name}\""))], content).into_response()
}

async fn export_one(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> ApiResult<Response> {
    let rb = st.store.runbook(&id)?.ok_or_else(|| ApiError::not_found("Runbook"))?;
    let names = names_of(&st, &rb.workspace, &of_workspace(&st, &rb.workspace)?)?;
    Ok(yaml(&format!("{}.yaml", rb.slug), runbook_file::write(&rb, &names)))
}

async fn export_all(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>) -> ApiResult<Response> {
    let all = of_workspace(&st, &ws)?;
    let names = names_of(&st, &ws, &all)?;
    Ok(yaml(&format!("{ws}-runbooks.yaml"), runbook_file::write_all(&all, &names)))
}

#[derive(Deserialize)]
struct ImportQuery {
    /// Say what would happen, and change nothing.
    #[serde(default)]
    check: bool,
    /// Leave the schedules of newly created runbooks as their files have them. Without
    /// it they arrive switched off.
    #[serde(default)]
    enable_schedules: bool,
}

/// Files as JSON, for clients that have several: `{"files": [{"name", "content"}]}`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportBody {
    files: Vec<ImportFile>,
}

/// One file of an import: its name, for the report, and its text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportFile {
    #[serde(default)]
    pub name: String,
    pub content: String,
}

/// What happens, or would happen, to one runbook of an import.
#[derive(Serialize)]
struct Item {
    /// The file it came from, with the document's number when a file holds several.
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// The runbook's id, when there is such a runbook: one that exists already, or one
    /// this import has created.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    /// `create`, `update`, `unchanged` or `refuse`.
    action: &'static str,
    /// Why it is refused.
    problems: Vec<String>,
    /// Things worth knowing that aren't problems.
    notes: Vec<String>,
    /// For an update: what changes in the runbook's file, as a unified diff.
    #[serde(skip_serializing_if = "Option::is_none")]
    diff: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Report {
    check: bool,
    /// Whether the runbooks were saved. Never with `check`, and never when one is refused.
    applied: bool,
    created: usize,
    updated: usize,
    unchanged: usize,
    refused: usize,
    runbooks: Vec<Item>,
}

/// One runbook of an import, on its way to being saved.
struct Entry {
    item: Item,
    /// As it will be stored, unless it is refused.
    built: Option<Runbook>,
    /// The runbook it replaces.
    existing: Option<Runbook>,
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Give a file's schedules the ids of the stored schedules they stand for, so a
/// schedule that didn't change keeps its place in time. A file has no ids: a schedule is
/// taken for the stored one that says the same, or else has the same name, or the same times.
fn keep_schedule_ids(schedules: &mut [Schedule], stored: &[Schedule]) {
    let mut used: Vec<&str> = schedules.iter().filter(|s| !s.id.is_empty()).map(|s| s.id.as_str()).collect();
    let same: [fn(&Schedule, &Schedule) -> bool; 3] = [
        |a, b| Schedule { id: String::new(), ..a.clone() } == Schedule { id: String::new(), ..b.clone() },
        |a, b| !a.name.is_empty() && a.name == b.name,
        |a, b| a.cron == b.cron && a.at == b.at && a.timezone == b.timezone,
    ];
    let mut ids: Vec<Option<String>> = schedules.iter().map(|s| Some(s.id.clone()).filter(|id| !id.is_empty())).collect();
    for like in same {
        for (i, s) in schedules.iter().enumerate() {
            if ids[i].is_none()
                && let Some(old) = stored.iter().find(|o| !used.contains(&o.id.as_str()) && like(s, o)) {
                    used.push(&old.id);
                    ids[i] = Some(old.id.clone());
                }
        }
    }
    for (s, id) in schedules.iter_mut().zip(ids) {
        s.id = id.unwrap_or_default();
    }
}

/// The same for notifications: the stored one that says the same, or goes to the same place.
fn keep_notification_ids(notifications: &mut [Notification], stored: &[Notification]) {
    let mut used: Vec<&str> = notifications.iter().filter(|n| !n.id.is_empty()).map(|n| n.id.as_str()).collect();
    let same: [fn(&Notification, &Notification) -> bool; 2] =
        [|a, b| Notification { id: String::new(), ..a.clone() } == Notification { id: String::new(), ..b.clone() }, |a, b| a.webhook == b.webhook && a.email == b.email];
    let mut ids: Vec<Option<String>> = notifications.iter().map(|n| Some(n.id.clone()).filter(|id| !id.is_empty())).collect();
    for like in same {
        for (i, n) in notifications.iter().enumerate() {
            if ids[i].is_none()
                && let Some(old) = stored.iter().find(|o| !used.contains(&o.id.as_str()) && like(n, o)) {
                    used.push(&old.id);
                    ids[i] = Some(old.id.clone());
                }
        }
    }
    for (n, id) in notifications.iter_mut().zip(ids) {
        n.id = id.unwrap_or_default();
    }
}

async fn import(
    State(st): State<Arc<AppState>>,
    Extension(user): Extension<CurrentUser>,
    Extension(InWorkspace(ws)): Extension<InWorkspace>,
    Query(q): Query<ImportQuery>,
    headers: HeaderMap,
    body: String,
) -> ApiResult<Response> {
    let bad = |m: String| ApiError::new(StatusCode::BAD_REQUEST, m);
    // Files as JSON, or one file's YAML as it is.
    let is_json = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("application/json"));
    let files = if is_json {
        serde_json::from_str::<ImportBody>(&body).map_err(|e| bad(format!("Invalid import: {e}")))?.files
    } else {
        vec![ImportFile { name: String::new(), content: body }]
    };
    let report = import_files(&st, &ws, &By::user(&user), files, &ImportOptions { check: q.check, enable_schedules: q.enable_schedules })?;
    if !q.check && !report.applied {
        // The answer is an error, so a script stops; it still carries the whole report.
        let detail = format!(
            "Nothing was imported: {} of {} {}. Fix {} and import again; either every runbook goes in or none does.",
            report.refused,
            report.runbooks.len(),
            if report.refused == 1 { "runbooks has a problem" } else { "runbooks have problems" },
            if report.refused == 1 { "it" } else { "them" },
        );
        let mut body = serde_json::to_value(&report).map_err(anyhow::Error::from)?;
        if let Some(map) = body.as_object_mut() {
            map.insert("title".into(), json!("Bad Request"));
            map.insert("status".into(), json!(400));
            map.insert("detail".into(), json!(detail));
        }
        return Ok((StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/problem+json")], body.to_string()).into_response());
    }
    Ok(axum::Json(report).into_response())
}

/// How an import is to be done.
pub(crate) struct ImportOptions {
    /// Say what would happen, and change nothing.
    pub check: bool,
    /// Leave the schedules of newly created runbooks as their files have them.
    pub enable_schedules: bool,
}

/// Import runbook files into `ws` for `by`: read them, work out what each comes to, and
/// unless this is a check or one of them is refused, save them all together. The report
/// says what was done, or would be.
pub(crate) fn import_files(st: &AppState, ws: &str, by: &By, files: Vec<ImportFile>, q: &ImportOptions) -> ApiResult<Report> {
    let bad = |m: String| ApiError::new(StatusCode::BAD_REQUEST, m);
    // Every document of every file, read.
    let mut read: Vec<(String, Result<RunbookInput, String>)> = Vec::new();
    for file in files {
        let documents = runbook_file::read(&file.content);
        if documents.is_empty() && !file.name.is_empty() {
            read.push((file.name.clone(), Err("There is no runbook in this file.".into())));
        }
        let several = documents.len() > 1;
        for (i, document) in documents.into_iter().enumerate() {
            let label = match (several, file.name.is_empty()) {
                (false, _) => file.name.clone(),
                (true, true) => format!("document {}", i + 1),
                (true, false) => format!("{} (document {})", file.name, i + 1),
            };
            read.push((label, document));
        }
    }
    if read.is_empty() {
        return Err(bad("There is no runbook in what was sent. A runbook file starts with `opskills: runbook/v1`.".into()));
    }
    if read.len() > MAX_DOCUMENTS {
        return Err(bad(format!("An import can hold at most {MAX_DOCUMENTS} runbooks; this one has more.")));
    }

    let stored = of_workspace(st, ws)?;
    let now = now_ms();

    // Who each file is: the runbook that has its slug, or a new one.
    let mut entries: Vec<Entry> = Vec::new();
    let mut inputs: Vec<Option<RunbookInput>> = Vec::new();
    for (file, document) in read {
        let mut item = Item { file, slug: None, name: None, id: None, action: "refuse", problems: vec![], notes: vec![], diff: None };
        let mut input = None;
        match document {
            Err(why) => item.problems.push(why),
            Ok(mut parsed) => {
                item.name = Some(parsed.name.trim().to_string());
                match validate_runbook_slug(parsed.slug.as_deref().unwrap_or_default()) {
                    Ok(slug) => {
                        parsed.slug = Some(slug.clone());
                        item.slug = Some(slug);
                        input = Some(parsed);
                    }
                    Err(why) => item.problems.push(why),
                }
            }
        }
        inputs.push(input);
        entries.push(Entry { item, built: None, existing: None });
    }
    for i in 0..entries.len() {
        let Some(slug) = entries[i].item.slug.clone() else { continue };
        if entries.iter().enumerate().any(|(j, e)| j != i && e.item.slug.as_deref() == Some(&slug)) {
            entries[i].item.problems.push(format!("Another of these files has the slug {slug} too. A slug stands for one runbook."));
            inputs[i] = None;
            continue;
        }
        let existing = stored.iter().find(|r| r.slug == slug).cloned();
        entries[i].item.id = Some(existing.as_ref().map_or_else(|| uuid::Uuid::now_v7().to_string(), |r| r.id.clone()));
        entries[i].existing = existing;
    }

    // Files name hosts and each other; ids take their place.
    let mut names = names_of(st, ws, &stored)?;
    for e in entries.iter().filter(|e| e.existing.is_none()) {
        if let (Some(id), Some(slug)) = (&e.item.id, &e.item.slug) {
            names.runbooks.push((id.clone(), slug.clone()));
        }
    }

    for (entry, input) in entries.iter_mut().zip(inputs) {
        let (Some(mut input), Some(id), Some(slug)) = (input, entry.item.id.clone(), entry.item.slug.clone()) else { continue };
        entry.item.problems.extend(runbook_file::resolve(&mut input, &names));
        // A file is the whole runbook: what it leaves out has its usual value, not the
        // value the stored runbook happens to have.
        input.enabled = Some(input.enabled.unwrap_or(true));
        input.one_at_a_time = Some(input.one_at_a_time.unwrap_or(false));
        input.timeout_seconds = Some(input.timeout_seconds.unwrap_or(DEFAULT_STEP_TIMEOUT));
        match &entry.existing {
            Some(old) => {
                keep_schedule_ids(&mut input.schedules, &old.schedules);
                keep_notification_ids(&mut input.notifications, &old.notifications);
            }
            None if !q.enable_schedules => {
                // A copied runbook must not start running on a server nobody chose it for.
                let on = input.schedules.iter_mut().filter(|s| s.enabled).map(|s| s.enabled = false).count();
                if on > 0 {
                    entry.item.notes.push(format!("{} switched off. Switch {} on in the runbook when you are ready.", counted(on, "schedule arrives", "schedules arrive"), if on == 1 { "it" } else { "them" }));
                }
            }
            None => {}
        }
        if !entry.item.problems.is_empty() {
            continue;
        }
        match checked_input(st, ws, input, entry.existing.as_ref()) {
            Ok(checked) => entry.built = Some(assemble(checked, entry.existing.as_ref(), id, ws, slug, now)),
            Err(e) if e.status == StatusCode::BAD_REQUEST => entry.item.problems.push(e.detail),
            Err(e) => return Err(e),
        }
    }

    // Calls are checked against the workspace as it will be.
    let after: Vec<Runbook> = stored.iter().filter(|r| !entries.iter().any(|e| e.built.as_ref().is_some_and(|b| b.id == r.id))).cloned().chain(entries.iter().filter_map(|e| e.built.clone())).collect();
    for i in 0..entries.len() {
        let Some(rb) = entries[i].built.clone() else { continue };
        // A call to a runbook of this import that is itself refused.
        let broken = rb.steps.iter().enumerate().find_map(|(n, s)| {
            let call = s.call.as_ref()?;
            let callee = entries.iter().find(|e| e.built.is_none() && e.existing.is_none() && e.item.id.as_deref() == Some(&call.runbook))?;
            Some(format!("Step {}: it calls the runbook {}, which has problems of its own.", n + 1, callee.item.slug.clone().unwrap_or_default()))
        });
        if let Some(why) = broken.or_else(|| check_calls(&after, Some(&rb.id), &rb.steps).err()) {
            entries[i].item.problems.push(why);
            entries[i].built = None;
        }
    }

    // What each one comes to.
    for entry in entries.iter_mut() {
        let Some(rb) = &entry.built else { continue };
        match &entry.existing {
            None => entry.item.action = "create",
            Some(old) => {
                let diff = runbook_file::diff(&runbook_file::write(old, &names), &runbook_file::write(rb, &names));
                if diff.is_empty() {
                    entry.item.action = "unchanged";
                    entry.built = None;
                } else {
                    entry.item.action = "update";
                    entry.item.diff = Some(diff);
                }
            }
        }
    }
    let count = |action: &str| entries.iter().filter(|e| e.item.action == action).count();
    let mut report = Report { check: q.check, applied: false, created: count("create"), updated: count("update"), unchanged: count("unchanged"), refused: count("refuse"), runbooks: vec![] };

    if !q.check && report.refused == 0 {
        let save: Vec<Runbook> = entries.iter().filter_map(|e| e.built.clone()).collect();
        if let Err(slug) = st.store.save_runbooks(&save)? {
            return Err(ApiError::new(StatusCode::CONFLICT, format!("A runbook with the slug {slug} was saved while this import ran. Nothing was imported; try again.")));
        }
        report.applied = true;
        for entry in &entries {
            let Some(rb) = &entry.built else { continue };
            crate::schedule::arm(&st.store, entry.existing.as_ref(), rb, now);
            let detail = if entry.item.file.is_empty() { "imported".to_string() } else { format!("imported from {}", entry.item.file) };
            let action = if entry.existing.is_some() { "runbook.update" } else { "runbook.create" };
            audit::record(st, by, Some(ws), action, Some(AuditTarget::new("runbook", &rb.id, &rb.name)), Some(detail));
        }
        tracing::info!(workspace = %ws, created = report.created, updated = report.updated, unchanged = report.unchanged, "runbooks imported");
        // An import that found everything as the files have it changed nothing, and the
        // audit log is about changes: a pipeline that applies on every push leaves no row.
        if !save.is_empty() {
            let summary = format!("{} created, {} updated, {} unchanged", report.created, report.updated, report.unchanged);
            audit::record(st, by, Some(ws), "runbook.import", None, Some(summary));
        }
    }
    // A runbook that would be created has no id to speak of until it is.
    let applied = report.applied;
    report.runbooks = entries.into_iter().map(|e| Item { id: e.item.id.filter(|_| e.existing.is_some() || (applied && e.item.action == "create")), ..e.item }).collect();

    Ok(report)
}
