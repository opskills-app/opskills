//! Settings > Plugins: the installed plugins and the official catalog, installing,
//! updating, uploading and removing (server admins); the installed plugins' settings for
//! the inventory source form and the Connections card (a workspace's Admins).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use serde_json::json;

use crate::audit::By;
use crate::model::{PluginOrigin, Role};
use crate::web::AppState;
use super::{Access, ApiError, ApiResult, CurrentUser, Scope, bad};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/plugins", get(list_plugins))
        .route("/plugins/available", get(available))
        .route("/plugins/steps", get(steps))
        .route("/plugins/notifications", get(notifications))
        .route("/plugins/install", post(install))
        .route("/plugins/upload", post(upload).layer(DefaultBodyLimit::max(crate::plugins::MAX_ARCHIVE as usize)))
        .route("/plugins/{name}", delete(remove))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    ("GET", "/plugins", Access::ServerAdmin),
    ("GET", "/plugins/available", Access::Role(Role::Admin, Scope::Query)),
    ("GET", "/plugins/steps", Access::Role(Role::Viewer, Scope::Query)),
    ("GET", "/plugins/notifications", Access::Role(Role::Viewer, Scope::Query)),
    ("POST", "/plugins/install", Access::ServerAdmin),
    ("POST", "/plugins/upload", Access::ServerAdmin),
    ("DELETE", "/plugins/{name}", Access::ServerAdmin),
];

fn origin(o: PluginOrigin) -> &'static str {
    match o {
        PluginOrigin::Official => "official",
        PluginOrigin::Custom => "custom",
        PluginOrigin::Folder => "folder",
    }
}

#[derive(serde::Deserialize, Default)]
struct Fresh {
    #[serde(default)]
    refresh: bool,
}

/// Installed plugins (with the sources that use them and any update), and the catalog.
async fn list_plugins(State(st): State<Arc<AppState>>, Query(q): Query<Fresh>) -> ApiResult<Json<serde_json::Value>> {
    let st2 = st.clone();
    let catalog = tokio::task::spawn_blocking(move || crate::plugins::catalog(&st2, q.refresh)).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    let platform = crate::plugins::platform();
    let mut installed = Vec::new();
    for p in crate::plugins::installed(&st)? {
        let users: Vec<serde_json::Value> = crate::plugins::used_by(&st, &p.manifest.name)?.into_iter().map(|u| if u.runbook { json!({ "workspace": u.workspace, "runbook": u.name }) } else { json!({ "workspace": u.workspace, "source": u.name }) }).collect();
        let update = catalog.as_ref().ok().and_then(|c| c.plugins.iter().find(|c| c.name == p.manifest.name)).and_then(|c| c.best(crate::VERSION, &platform)).filter(|v| {
            matches!((crate::model::parse_version(&v.version), crate::model::parse_version(&p.manifest.version)), (Some(a), Some(b)) if a > b)
        });
        installed.push(json!({
            "name": p.manifest.name,
            "title": p.manifest.title,
            "version": p.manifest.version,
            "description": p.manifest.description,
            "license": p.manifest.license,
            "homepage": p.manifest.homepage,
            "origin": origin(p.origin),
            "installed_at": p.record.as_ref().map(|r| r.installed_at),
            "installed_by": p.record.as_ref().map(|r| r.installed_by.clone()),
            "used_by": users,
            "connections": crate::plugins::connections_of(&st, &p.manifest.name)?,
            "provides": p.manifest.items().iter().map(|i| json!({ "type": i.kind, "name": i.name, "title": i.title })).collect::<Vec<_>>(),
            "update": update.map(|v| v.version.clone()),
        }));
    }
    let catalog_json = catalog.as_ref().ok().map(|c| {
        c.plugins
            .iter()
            .map(|p| {
                let best = p.best(crate::VERSION, &platform);
                json!({
                    "name": p.name,
                    "title": p.title,
                    "type": p.kind,
                    "description": p.description,
                    "license": p.license,
                    "homepage": p.homepage,
                    "version": best.map(|v| v.version.clone()),
                    "notes": best.map(|v| v.notes.clone()),
                    "newest": p.versions.first().map(|v| json!({ "version": v.version, "min_opskills": v.min_opskills })),
                })
            })
            .collect::<Vec<_>>()
    });
    Ok(Json(json!({
        "platform": platform,
        "opskills": crate::VERSION,
        "installed": installed,
        "catalog": catalog_json,
        "catalog_error": catalog.err(),
        "catalog_url": st.cfg.plugins.catalog_url,
    })))
}

/// The installed plugins a source can use, with their settings, for the source form.
async fn available(State(st): State<Arc<AppState>>) -> ApiResult<Json<Vec<serde_json::Value>>> {
    Ok(Json(
        crate::plugins::installed(&st)?
            .into_iter()
            .map(|p| {
                json!({
                    "name": p.manifest.name,
                    "title": p.manifest.title,
                    "version": p.manifest.version,
                    "description": p.manifest.description,
                    "homepage": p.manifest.homepage,
                    // The plugin's inventory source when it has exactly one, as before 0.32.
                    "settings": p.manifest.inventory(None).map(|i| i.settings).unwrap_or_default(),
                    "provides": p.manifest.items(),
                    "connection": p.manifest.connection,
                })
            })
            .collect(),
    ))
}

/// The steps installed plugins provide, with their settings, for the runbook editor and
/// for showing a runbook's steps.
async fn steps(State(st): State<Arc<AppState>>) -> ApiResult<Json<Vec<serde_json::Value>>> {
    Ok(Json(
        crate::plugins::installed(&st)?
            .into_iter()
            .filter_map(|p| {
                let steps: Vec<crate::model::Provides> = p.manifest.items().into_iter().filter(|i| i.kind == crate::model::ProvidesKind::Step).collect();
                (!steps.is_empty()).then(|| json!({ "name": p.manifest.name, "title": p.manifest.title, "version": p.manifest.version, "description": p.manifest.description, "homepage": p.manifest.homepage, "steps": steps, "connection": p.manifest.connection }))
            })
            .collect(),
    ))
}

/// The notifications installed plugins send, by plugin, for the runbook editor.
async fn notifications(State(st): State<Arc<AppState>>) -> ApiResult<Json<Vec<serde_json::Value>>> {
    Ok(Json(
        crate::plugins::installed(&st)?
            .into_iter()
            .filter_map(|p| {
                let items: Vec<crate::model::Provides> = p.manifest.items().into_iter().filter(|i| i.kind == crate::model::ProvidesKind::Notification).collect();
                (!items.is_empty()).then(|| json!({ "name": p.manifest.name, "title": p.manifest.title, "version": p.manifest.version, "description": p.manifest.description, "homepage": p.manifest.homepage, "notifications": items, "connection": p.manifest.connection }))
            })
            .collect(),
    ))
}

fn view(p: &crate::plugins::Installed) -> serde_json::Value {
    json!({ "name": p.manifest.name, "title": p.manifest.title, "version": p.manifest.version, "origin": origin(p.origin) })
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallInput {
    name: String,
    #[serde(default)]
    version: Option<String>,
}

async fn install(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let input: InstallInput = serde_json::from_str(&body).map_err(|e| bad(format!("Invalid request: {e}")))?;
    crate::model::validate_plugin_name(&input.name).map_err(bad)?;
    let by = By::user(&user);
    let installed = tokio::task::spawn_blocking(move || crate::plugins::install_from_catalog(&st, &input.name, input.version.as_deref(), &by))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
    Ok(Json(view(&installed)))
}

#[derive(serde::Deserialize, Default)]
struct UploadQuery {
    /// Install it even if the official catalog doesn't list it.
    #[serde(default)]
    custom: bool,
}

async fn upload(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Query(q): Query<UploadQuery>, body: Bytes) -> ApiResult<Json<serde_json::Value>> {
    if body.is_empty() {
        return Err(bad("Send the plugin's .tar.gz file as the request body.".into()));
    }
    let by = By::user(&user);
    let installed = tokio::task::spawn_blocking(move || crate::plugins::install_upload(&st, &body, q.custom, &by))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
    Ok(Json(view(&installed)))
}

async fn remove(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(name): Path<String>) -> ApiResult<StatusCode> {
    crate::plugins::remove(&st, &name, &By::user(&user)).map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
    Ok(StatusCode::NO_CONTENT)
}
