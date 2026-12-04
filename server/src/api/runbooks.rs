//! Runbooks: list, read, create, update and delete.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};

use crate::model::{
    calls_of, free_slug, slug_from_name, DEFAULT_STEP_TIMEOUT, LOCAL_HOST_ID, Runbook, RunbookInput, Step, now_ms,
};
use crate::model::Role;
use crate::audit::{self, By};
use crate::model::AuditTarget;
use crate::web::AppState;
use super::{Access, ApiError, ApiResult, CurrentUser, InWorkspace, Scope, bad};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/runbooks", get(list_runbooks).post(create_runbook))
        .route("/runbooks/{id}", get(get_runbook).put(update_runbook).delete(delete_runbook))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    ("GET", "/runbooks", Access::Role(Role::Viewer, Scope::Query)),
    ("POST", "/runbooks", Access::Role(Role::Editor, Scope::Query)),
    ("GET", "/runbooks/{id}", Access::Role(Role::Viewer, Scope::Runbook)),
    ("PUT", "/runbooks/{id}", Access::Role(Role::Editor, Scope::Runbook)),
    ("DELETE", "/runbooks/{id}", Access::Role(Role::Editor, Scope::Runbook)),
];

async fn list_runbooks(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>) -> ApiResult<Json<Vec<Runbook>>> {
    Ok(Json(of_workspace(&st, &ws)?))
}

async fn get_runbook(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> ApiResult<Json<Runbook>> {
    st.store.runbook(&id)?.map(Json).ok_or_else(|| ApiError::not_found("Runbook"))
}

/// Parse and check a runbook for workspace `ws`: the secrets, hosts and runbooks it
/// names must all be in that workspace.
fn parse_input(st: &AppState, ws: &str, body: &str, stored: Option<&Runbook>) -> ApiResult<RunbookInput> {
    let input: RunbookInput = serde_json::from_str(body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid runbook: {e}")))?;
    checked_input(st, ws, input, stored, &Given::default())
}

/// What a check may take as being there, because the change it is part of brings it.
#[derive(Default)]
pub(super) struct Given<'a> {
    /// Secrets of the workspace's vault that will be there once the change is saved.
    pub secrets: &'a [String],
    /// Shared secrets aren't looked for: whoever asks reports the missing ones itself.
    pub any_shared: bool,
    /// The workspace's plugin connections as they will be; as they are when left out.
    pub connections: Option<&'a [crate::model::Connection]>,
}

impl Given<'_> {
    /// Whether `reference` needs no looking up.
    pub(super) fn covers(&self, reference: &str) -> bool {
        if reference.starts_with(crate::model::SHARED_PREFIX) { self.any_shared } else { self.secrets.iter().any(|s| s == reference) }
    }
}

/// Check what a runbook would be made of, for the workspace `ws`: its own rules, that
/// its secrets are there for the workspace, and that its hosts exist in it.
pub(super) fn checked_input(st: &AppState, ws: &str, input: RunbookInput, stored: Option<&Runbook>, given: &Given) -> ApiResult<RunbookInput> {
    let mut input = input.validate_against(stored).map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    check_plugin_steps(st, ws, &mut input, given)?;
    check_plugin_notifications(st, ws, &mut input, given)?;
    // Every secret a reference can stand for must be there for this workspace, for
    // every choice of the inputs that pick its folders.
    for reference in &input.secrets {
        for path in crate::model::secret_ref_expansions(reference, &input.inputs).map_err(bad)? {
            if given.covers(&path) {
                continue;
            }
            if let Err(why) = crate::secret_refs::check(&st.store, ws, &path)? {
                return Err(bad(if path == *reference { why } else { format!("{reference} as {path}: {why}") }));
            }
        }
    }
    for (i, n) in input.notifications.iter().enumerate() {
        for name in n.secret_refs() {
            if given.covers(&name) {
                continue;
            }
            if let Err(why) = crate::secret_refs::check(&st.store, ws, &name)? {
                return Err(bad(format!("Notification {}: {why}", i + 1)));
            }
        }
    }
    // Enrolled hosts and hosts the workspace's inventory sources list.
    let known: Vec<String> = if input.targets.hosts.iter().any(|h| h != LOCAL_HOST_ID) {
        crate::inventory::workspace_hosts(st, ws)?.into_iter().map(|h| h.host.id).collect()
    } else {
        vec![]
    };
    for id in &input.targets.hosts {
        if id != LOCAL_HOST_ID && !known.contains(id) {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, format!("There is no host with id {id}. It may have been removed.")));
        }
    }
    Ok(input)
}

/// Check the steps that plugins provide: the plugin is installed and has the step, the
/// settings fit what its manifest says, and a secret setting names one of the runbook's
/// own secrets. Any Editor may use any installed plugin: a server admin vetted it when
/// installing it.
fn check_plugin_steps(st: &AppState, ws: &str, input: &mut RunbookInput, given: &Given) -> ApiResult<()> {
    if !input.steps.iter().any(|s| s.plugin.is_some()) {
        return Ok(());
    }
    let installed = crate::plugins::installed(st)?;
    let stored;
    let connections = match given.connections {
        Some(c) => c,
        None => {
            stored = st.store.connections(ws)?;
            &stored
        }
    };
    // The steps so far that run once for the whole run: every host has their outputs, the
    // same ones.
    let mut once: Vec<String> = Vec::new();
    for (i, step) in input.steps.iter_mut().enumerate() {
        let n = i + 1;
        let id = step.effective_id(n);
        let Some(plugin) = step.plugin.as_mut() else { continue };
        let p = installed
            .iter()
            .find(|p| p.manifest.name == plugin.name)
            .ok_or_else(|| bad(format!("Step {n}: the plugin {} isn't installed. A server admin can install it in Settings > Plugins.", plugin.name)))?;
        let item = p.manifest.step(&plugin.step).ok_or_else(|| {
            let has: Vec<String> = p.manifest.items().into_iter().filter(|i| i.kind == crate::model::ProvidesKind::Step).map(|i| i.name).collect();
            bad(if has.is_empty() {
                format!("Step {n}: {} provides no steps.", p.manifest.title)
            } else {
                format!("Step {n}: {} has no step called {}. It has {}.", p.manifest.title, plugin.step, has.join(", "))
            })
        })?;
        item.check_settings(&p.manifest.title, &mut plugin.settings, true).map_err(|e| bad(format!("Step {n}: {e}")))?;
        // The connection it names, or the plugin's default, must be there.
        crate::connections::resolve(connections, &p.manifest, plugin.connection.as_deref()).map_err(|e| bad(format!("Step {n}: {e}")))?;
        // Where the plugin's program runs: here, or on an enrolled host of the workspace.
        if let Some(on) = &plugin.on {
            let host = crate::inventory::workspace_hosts(st, ws)?.into_iter().find(|h| &h.host.id == on);
            match host {
                Some(h) if h.reach == crate::inventory::Reach::Agent => {}
                Some(h) => return Err(bad(format!("Step {n}: {} has no agent, and a plugin runs on the OpSkills server or on a host with the agent.", h.host.name))),
                None if on == LOCAL_HOST_ID => plugin.on = None,
                None => return Err(bad(format!("Step {n}: there is no host with id {on} in this workspace to run the plugin on."))),
            }
        }
        if plugin.all_hosts && !item.bridge {
            return Err(bad(format!("Step {n}: {} doesn't reach hosts through OpSkills, so it can't be given every host of the workspace.", item.title)));
        }
        // What differs from host to host has no one value in a step that runs once for several.
        // The outputs of an earlier step that ran once for the whole run are the same on
        // every host.
        let per_host = |scope: &str, name: &str| scope == "host" || (scope == "steps" && !crate::template::step_output(name).is_some_and(|(sid, _)| once.iter().any(|o| o == sid)));
        if item.scope.shared()
            && let Some((scope, name)) = plugin.settings.values().flat_map(|v| crate::template::references(v)).find(|(scope, name)| per_host(scope, name))
        {
            let how = if item.scope == crate::model::StepScope::Run { "once for the whole run" } else { "once for several hosts" };
            let fine = if scope == "steps" { " The outputs of an earlier step that runs once for the whole run can be used: they are the same on every host." } else { "" };
            return Err(bad(format!("Step {n}: {} runs {how}, so its settings can't use {{{{ {scope}.{name} }}}}, which each host has its own value of.{fine}", item.title)));
        }
        if item.scope == crate::model::StepScope::Run {
            once.push(id);
        }
        for (key, reference) in item.secret_settings(&plugin.settings) {
            if !input.secrets.iter().any(|s| s == reference) {
                let label = item.settings.iter().find(|s| s.key == key).map(|s| s.label.as_str()).unwrap_or(key);
                return Err(bad(format!("Step {n}: {label} names the secret {reference}, which isn't one of this runbook's secrets. Add it to the runbook's secrets first.")));
            }
        }
    }
    Ok(())
}

/// Check the notifications that plugins send, as [`check_plugin_notify`] does, and that a
/// secret setting names one of the runbook's own secrets, as for a plugin's step.
fn check_plugin_notifications(st: &AppState, ws: &str, input: &mut RunbookInput, given: &Given) -> ApiResult<()> {
    if !input.notifications.iter().any(|n| n.plugin.is_some()) {
        return Ok(());
    }
    let installed = crate::plugins::installed(st)?;
    let stored;
    let connections = match given.connections {
        Some(c) => c,
        None => {
            stored = st.store.connections(ws)?;
            &stored
        }
    };
    for (i, n) in input.notifications.iter_mut().enumerate() {
        let Some(p) = n.plugin.as_mut() else { continue };
        let secrets = check_plugin_notify(&installed, connections, p).map_err(|e| bad(format!("Notification {}: {e}", i + 1)))?;
        for (label, reference) in secrets {
            if !input.secrets.contains(&reference) {
                return Err(bad(format!("Notification {}: {label} names the secret {reference}, which isn't one of this runbook's secrets. Add it to the runbook's secrets first.", i + 1)));
            }
        }
    }
    Ok(())
}

/// Check a notification a plugin sends against what is installed: the plugin has it, its
/// settings fit the manifest (empty ones go), and the connection it names, or the plugin's
/// default, is among `connections`. Its secret settings, as (label, reference), for the
/// caller to check.
pub(super) fn check_plugin_notify(installed: &[crate::plugins::Installed], connections: &[crate::model::Connection], p: &mut crate::model::PluginNotify) -> Result<Vec<(String, String)>, String> {
    let owner = installed
        .iter()
        .find(|i| i.manifest.name == p.name)
        .ok_or_else(|| format!("the plugin {} isn't installed. A server admin can install it in Settings > Plugins.", p.name))?;
    let m = &owner.manifest;
    let item = m.notification(&p.notify).ok_or_else(|| {
        let has: Vec<String> = m.items().into_iter().filter(|i| i.kind == crate::model::ProvidesKind::Notification).map(|i| i.name).collect();
        if has.is_empty() { format!("{} sends no notifications.", m.title) } else { format!("{} has no notification called {}. It has {}.", m.title, p.notify, has.join(", ")) }
    })?;
    item.check_settings(&m.title, &mut p.settings, true)?;
    crate::connections::resolve(connections, m, p.connection.as_deref())?;
    Ok(item
        .secret_settings(&p.settings)
        .into_iter()
        .map(|(key, reference)| (item.settings.iter().find(|s| s.key == key).map_or_else(|| key.to_string(), |s| s.label.clone()), reference.to_string()))
        .collect())
}

/// Check call steps against `all`, the workspace's runbooks as they will be (calls stay
/// inside a workspace): each called runbook exists, gets only inputs it has and every
/// required one it has no default for, and no chain of calls comes back around to the
/// runbook the steps belong to (`self_id`, if it exists yet).
pub(super) fn check_calls(all: &[Runbook], self_id: Option<&str>, steps: &[Step]) -> Result<(), String> {
    for (i, step) in steps.iter().enumerate() {
        let Some(call) = &step.call else { continue };
        let n = i + 1;
        if Some(call.runbook.as_str()) == self_id {
            return Err(format!("Step {n}: a runbook can't call itself."));
        }
        let target = all.iter().find(|r| r.id == call.runbook).ok_or_else(|| format!("Step {n}: there is no runbook with id {}.", call.runbook))?;
        if let Some(unknown) = call.inputs.keys().find(|k| !target.inputs.iter().any(|d| &d.name == *k)) {
            return Err(format!("Step {n}: \"{}\" has no input named {unknown}.", target.name));
        }
        if let Some(missing) = target.inputs.iter().find(|d| d.required && d.default.is_none() && !call.inputs.contains_key(&d.name)) {
            return Err(format!("Step {n}: \"{}\" needs a value for its input {}.", target.name, missing.name));
        }
    }
    // Follow the calls from these steps through the other runbooks; reaching this one
    // again is a loop.
    if let Some(me) = self_id {
        let mut stack: Vec<String> = calls_of(steps);
        let mut seen: Vec<String> = Vec::new();
        while let Some(id) = stack.pop() {
            if id == me {
                return Err("These calls would loop back to this runbook. Remove the call that closes the loop.".into());
            }
            if seen.contains(&id) {
                continue;
            }
            if let Some(rb) = all.iter().find(|r| r.id == id) {
                stack.extend(calls_of(&rb.steps));
            }
            seen.push(id);
        }
    }
    Ok(())
}

/// The runbooks of one workspace.
pub(super) fn of_workspace(st: &AppState, ws: &str) -> ApiResult<Vec<Runbook>> {
    Ok(st.store.runbooks()?.into_iter().filter(|r| r.workspace == ws).collect())
}

/// What gets stored for a checked `input`. `existing` is the runbook it replaces: its
/// id, workspace and creation time stay, and so does what the input leaves out.
pub(super) fn assemble(input: RunbookInput, existing: Option<&Runbook>, id: String, ws: &str, slug: String, now: u64) -> Runbook {
    Runbook {
        id,
        workspace: ws.to_string(),
        slug,
        git: None,
        name: input.name,
        description: input.description,
        tags: input.tags,
        inputs: input.inputs,
        steps: input.steps,
        on_step_failure: input.on_step_failure,
        output_limit: input.output_limit.unwrap_or_default(),
        exact_order: input.exact_order,
        mask: input.mask,
        highlight: input.highlight,
        rollout: input.rollout,
        schedules: input.schedules,
        notifications: input.notifications,
        secrets: input.secrets,
        targets: input.targets,
        timeout_seconds: input.timeout_seconds.unwrap_or(existing.map_or(DEFAULT_STEP_TIMEOUT, |e| e.timeout_seconds)),
        run_timeout_seconds: input.run_timeout_seconds,
        enabled: input.enabled.unwrap_or(existing.is_none_or(|e| e.enabled)),
        one_at_a_time: input.one_at_a_time.unwrap_or(existing.is_some_and(|e| e.one_at_a_time)),
        created_at: existing.map_or(now, |e| e.created_at),
        updated_at: now,
    }
}

/// A runbook that comes from the workspace's Git repository is changed there.
pub(super) fn managed_in_git(rb: &Runbook) -> ApiResult<()> {
    match &rb.git {
        Some(origin) => Err(ApiError::new(StatusCode::CONFLICT, format!("This runbook is managed in Git: change {} in the workspace's repository, and it changes here.", origin.file))),
        None => Ok(()),
    }
}

fn slug_taken(slug: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, format!("Another runbook in this workspace already has the slug {slug}. Slugs must be unique."))
}

async fn create_runbook(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Extension(InWorkspace(ws)): Extension<InWorkspace>, body: String) -> ApiResult<Response> {
    let mut input = parse_input(&st, &ws, &body, None)?;
    let given = input.slug.take();
    // A slug made from the name gets the next free number; two people saving at the
    // same moment make it try again.
    for _ in 0..5 {
        let all = of_workspace(&st, &ws)?;
        check_calls(&all, None, &input.steps).map_err(bad)?;
        let taken = |s: &str| all.iter().any(|r| r.slug == s);
        let slug = match &given {
            Some(slug) if taken(slug) => return Err(slug_taken(slug)),
            Some(slug) => slug.clone(),
            None => free_slug(&slug_from_name(&input.name), taken),
        };
        let now = now_ms();
        let rb = assemble(input.clone(), None, uuid::Uuid::now_v7().to_string(), &ws, slug, now);
        if let Err(slug) = st.store.save_runbooks(std::slice::from_ref(&rb))? {
            if given.is_some() {
                return Err(slug_taken(&slug));
            }
            continue;
        }
        crate::schedule::arm(&st.store, None, &rb, now);
        tracing::info!(runbook_id = %rb.id, name = %rb.name, "runbook created");
        audit::record(&st, &By::user(&user), Some(&rb.workspace), "runbook.create", Some(AuditTarget::new("runbook", &rb.id, &rb.name)), None);
        return Ok((StatusCode::CREATED, Json(rb)).into_response());
    }
    Err(ApiError::new(StatusCode::CONFLICT, "Other runbooks were saved at the same time. Try again."))
}

async fn update_runbook(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>, body: String) -> ApiResult<Json<Runbook>> {
    let existing = st.store.runbook(&id)?.ok_or_else(|| ApiError::not_found("Runbook"))?;
    managed_in_git(&existing)?;
    let mut input = parse_input(&st, &existing.workspace, &body, Some(&existing))?;
    let all = of_workspace(&st, &existing.workspace)?;
    check_calls(&all, Some(&id), &input.steps).map_err(bad)?;
    let slug = input.slug.take().unwrap_or_else(|| existing.slug.clone());
    if all.iter().any(|r| r.id != id && r.slug == slug) {
        return Err(slug_taken(&slug));
    }
    let rb = assemble(input, Some(&existing), id, &existing.workspace, slug, now_ms());
    let mut notes: Vec<String> = (existing.name != rb.name).then(|| format!("renamed from {:?}", existing.name)).into_iter().collect();
    if existing.slug != rb.slug {
        notes.push(format!("slug changed from {} to {}", existing.slug, rb.slug));
    }
    if existing.enabled != rb.enabled {
        notes.push(if rb.enabled { "turned on".into() } else { "turned off".into() });
    }
    if let Err(slug) = st.store.save_runbooks(std::slice::from_ref(&rb))? {
        return Err(slug_taken(&slug));
    }
    crate::schedule::arm(&st.store, Some(&existing), &rb, rb.updated_at);
    let detail = (!notes.is_empty()).then(|| notes.join("; "));
    audit::record(&st, &By::user(&user), Some(&rb.workspace), "runbook.update", Some(AuditTarget::new("runbook", &rb.id, &rb.name)), detail);
    Ok(Json(rb))
}

async fn delete_runbook(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let callers: Vec<String> = st.store.runbooks()?.into_iter().filter(|r| r.id != id && calls_of(&r.steps).contains(&id)).map(|r| r.name).collect();
    if !callers.is_empty() {
        return Err(ApiError::new(StatusCode::CONFLICT, format!("This runbook is called by: {}. Remove those calls first.", callers.join(", "))));
    }
    if let Some(rb) = st.store.runbook(&id)? {
        managed_in_git(&rb)?;
    }
    let (name, ws) = st.store.runbook(&id)?.map(|r| (r.name, r.workspace)).unwrap_or_default();
    if st.store.delete_runbook(&id)? {
        for h in st.store.webhooks_of(&id)? {
            st.store.delete_webhook(&h.id)?;
        }
        audit::record(&st, &By::user(&user), Some(&ws), "runbook.delete", Some(AuditTarget::new("runbook", &id, &name)), None);
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("Runbook"))
    }
}
