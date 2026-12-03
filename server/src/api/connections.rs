//! Settings > Workspace > Connections: a workspace's plugin connections, saved once and
//! used by the plugin's steps and inventory sources. Anyone in the workspace sees them
//! (secrets by name only), so the runbook editor can offer them; its Admins add, change,
//! check and remove them.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde_json::json;

use crate::audit::{self, By};
use crate::model::{AuditTarget, Connection, ConnectionInput, Role, now_ms, validate_connection_description, validate_connection_name, validate_plugin_name};
use crate::web::AppState;
use super::{Access, ApiError, ApiResult, CurrentUser, InWorkspace, Scope, bad};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/connections", get(list).post(create))
        .route("/connections/{name}", get(read).put(update).delete(remove))
        .route("/connections/{name}/check", post(check))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    ("GET", "/connections", Access::Role(Role::Viewer, Scope::Query)),
    ("POST", "/connections", Access::Role(Role::Admin, Scope::Query)),
    ("GET", "/connections/{name}", Access::Role(Role::Viewer, Scope::Query)),
    ("PUT", "/connections/{name}", Access::Role(Role::Admin, Scope::Query)),
    ("DELETE", "/connections/{name}", Access::Role(Role::Admin, Scope::Query)),
    ("POST", "/connections/{name}/check", Access::Role(Role::Admin, Scope::Query)),
];

/// A connection with what its plugin calls it and what relies on it.
fn view(st: &AppState, c: &Connection) -> ApiResult<serde_json::Value> {
    let plugin = crate::plugins::find(st, &c.plugin)?;
    let spec = plugin.as_ref().and_then(|p| p.manifest.connection.clone());
    let mut v = json!(c);
    v["plugin_title"] = json!(plugin.as_ref().map(|p| p.manifest.title.clone()));
    v["what"] = json!(spec.as_ref().map(|s| s.what().to_string()));
    v["can_check"] = json!(spec.is_some_and(|s| !s.check.is_empty()));
    v["used_by"] = json!(crate::connections::users(&st.store, c)?);
    Ok(v)
}

fn not_found() -> ApiError {
    ApiError::not_found("Connection")
}

/// Check a connection's settings against its plugin's `[connection]`, and that the
/// secrets it names are there for the workspace.
fn checked_settings(st: &AppState, ws: &str, plugin: &str, settings: &mut std::collections::BTreeMap<String, String>) -> ApiResult<()> {
    let p = crate::plugins::find(st, plugin)?.ok_or_else(|| bad(format!("The plugin {plugin} isn't installed. A server admin can install it in Settings > Plugins.")))?;
    let spec = p.manifest.connection.as_ref().ok_or_else(|| bad(format!("{} {} has no connections: its steps and sources take all their settings themselves.", p.manifest.title, p.manifest.version)))?;
    spec.check_settings(&p.manifest.title, settings).map_err(bad)?;
    for (key, reference) in spec.secret_settings(settings) {
        if let Err(why) = crate::secret_refs::check(&st.store, ws, reference)? {
            let label = spec.settings.iter().find(|s| s.key == key).map_or(key, |s| s.label.as_str());
            return Err(bad(format!("{label}: {why}")));
        }
    }
    Ok(())
}

fn parse(body: &str) -> ApiResult<ConnectionInput> {
    serde_json::from_str(body).map_err(|e| bad(format!("Invalid connection: {e}")))
}

async fn list(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>) -> ApiResult<Json<Vec<serde_json::Value>>> {
    let mut out = Vec::new();
    for c in st.store.connections(&ws)? {
        out.push(view(&st, &c)?);
    }
    Ok(Json(out))
}

async fn read(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>, Path(name): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let c = st.store.connection(&ws, &name)?.ok_or_else(not_found)?;
    Ok(Json(view(&st, &c)?))
}

async fn create(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Extension(InWorkspace(ws)): Extension<InWorkspace>, body: String) -> ApiResult<Response> {
    let mut input = parse(&body)?;
    let name = validate_connection_name(input.name.as_deref().unwrap_or_default()).map_err(bad)?;
    let plugin = input.plugin.as_deref().map(str::trim).unwrap_or_default().to_string();
    if plugin.is_empty() {
        return Err(bad("Say which plugin the connection is for, like \"plugin\": \"jira\".".into()));
    }
    validate_plugin_name(&plugin).map_err(bad)?;
    let description = validate_connection_description(input.description.as_deref().unwrap_or_default()).map_err(bad)?;
    checked_settings(&st, &ws, &plugin, &mut input.settings)?;
    let now = now_ms();
    let c = Connection {
        workspace: ws.clone(),
        name,
        plugin,
        description,
        settings: input.settings,
        default: input.default.unwrap_or(false),
        created_at: now,
        updated_at: now,
        updated_by: Some(user.user.clone()),
    };
    let saved = st.store.save_connection(c, true)?.map_err(|why| ApiError::new(StatusCode::CONFLICT, why))?;
    let detail = format!("for {}{}", saved.plugin, if saved.default { ", the default" } else { "" });
    audit::record(&st, &By::user(&user), Some(&ws), "connection.create", Some(AuditTarget::new("connection", &saved.name, &saved.name)), Some(detail));
    Ok((StatusCode::CREATED, Json(view(&st, &saved)?)).into_response())
}

async fn update(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Extension(InWorkspace(ws)): Extension<InWorkspace>, Path(name): Path<String>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let old = st.store.connection(&ws, &name)?.ok_or_else(not_found)?;
    let mut input = parse(&body)?;
    if input.name.as_deref().is_some_and(|n| n.trim() != old.name) {
        return Err(bad(format!("A connection keeps its name, since steps, sources and files use it. Add a new connection to have another name, then remove {}.", old.name)));
    }
    if input.plugin.as_deref().is_some_and(|p| p.trim() != old.plugin) {
        return Err(bad(format!("{} is a connection for {}; add a new one for another plugin.", old.name, old.plugin)));
    }
    if input.default == Some(false) && old.default {
        return Err(ApiError::new(StatusCode::CONFLICT, format!("{} is the default for {}. Make another of its connections the default instead.", old.name, old.plugin)));
    }
    let description = match &input.description {
        Some(d) => validate_connection_description(d).map_err(bad)?,
        None => old.description.clone(),
    };
    checked_settings(&st, &ws, &old.plugin, &mut input.settings)?;
    let made_default = input.default == Some(true) && !old.default;
    let changed_settings = input.settings != old.settings || description != old.description;
    let c = Connection { description, settings: input.settings, default: old.default || made_default, updated_at: now_ms(), updated_by: Some(user.user.clone()), ..old.clone() };
    let saved = st.store.save_connection(c, false)?.map_err(|why| ApiError::new(StatusCode::CONFLICT, why))?;
    let detail = match (changed_settings, made_default) {
        (true, true) => Some("settings changed, and made the default"),
        (false, true) => Some("made the default"),
        (true, false) => Some("settings changed"),
        (false, false) => None,
    };
    if let Some(detail) = detail {
        audit::record(&st, &By::user(&user), Some(&ws), "connection.update", Some(AuditTarget::new("connection", &saved.name, &saved.name)), Some(detail.into()));
    }
    Ok(Json(view(&st, &saved)?))
}

async fn remove(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Extension(InWorkspace(ws)): Extension<InWorkspace>, Path(name): Path<String>) -> ApiResult<StatusCode> {
    let c = st.store.connection(&ws, &name)?.ok_or_else(not_found)?;
    let users = crate::connections::users(&st.store, &c)?;
    if !users.is_empty() {
        let why = if c.default { format!("{} is the default for {} and ", c.name, c.plugin) } else { format!("{} ", c.name) };
        return Err(ApiError::new(StatusCode::CONFLICT, format!("{why}is used by {}. Change those first.", users.join(", "))));
    }
    let gone = st.store.delete_connection(&ws, &name)?.ok_or_else(not_found)?;
    audit::record(&st, &By::user(&user), Some(&ws), "connection.delete", Some(AuditTarget::new("connection", &gone.name, &gone.name)), Some(format!("for {}", gone.plugin)));
    Ok(StatusCode::NO_CONTENT)
}

/// Run the plugin's own check of a connection: whether it can sign in with it.
async fn check(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>, Path(name): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let c = st.store.connection(&ws, &name)?.ok_or_else(not_found)?;
    let st2 = st.clone();
    let result = tokio::task::spawn_blocking(move || crate::connections::check(&st2, &c)).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Json(match result {
        Ok(message) => json!({ "ok": true, "message": message }),
        Err(message) => json!({ "ok": false, "message": message }),
    }))
}
