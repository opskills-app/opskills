//! New runbook > Start from a template: the templates that come with the signed plugin
//! catalog, and one of them as a runbook of this workspace, not saved yet.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde_json::json;

use crate::model::Role;
use crate::web::AppState;
use super::runbook_files::{ImportFile, ImportOptions, plan_files};
use super::{Access, ApiError, ApiResult, InWorkspace, Scope};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/runbook-templates", get(list))
        .route("/runbook-templates/{template}", get(one))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    ("GET", "/runbook-templates", Access::Role(Role::Editor, Scope::Query)),
    // A template belongs to no workspace: the workspace is the one it would be used in.
    ("GET", "/runbook-templates/{template}", Access::Role(Role::Editor, Scope::Query)),
];

#[derive(serde::Deserialize, Default)]
struct Fresh {
    #[serde(default)]
    refresh: bool,
}

async fn offered(st: &Arc<AppState>, fresh: bool) -> ApiResult<crate::templates::Offered> {
    let st = st.clone();
    Ok(tokio::task::spawn_blocking(move || crate::templates::offered(&st, fresh)).await.map_err(|e| anyhow::anyhow!("{e}"))?)
}

/// The templates: their version, the categories, and what each one is made of.
async fn list(State(st): State<Arc<AppState>>, Query(q): Query<Fresh>) -> ApiResult<Json<serde_json::Value>> {
    let offered = offered(&st, q.refresh).await?;
    let b = &offered.bundle;
    Ok(Json(json!({
        "version": (!b.version.is_empty()).then_some(&b.version),
        "notes": (!b.notes.is_empty()).then_some(&b.notes),
        "categories": b.categories,
        "templates": b.templates,
        "problem": offered.problem,
    })))
}

/// One template as a runbook of this workspace would be, for the editor: every field as
/// a saved runbook has it, and nothing saved. Its file comes along as it was written.
async fn one(State(st): State<Arc<AppState>>, Extension(InWorkspace(ws)): Extension<InWorkspace>, Path(id): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let offered = offered(&st, false).await?;
    let Some(t) = offered.bundle.templates.iter().find(|t| t.id == id) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Template not found."));
    };
    // Planned like an import of its file, under a slug no runbook has, so that it comes
    // out as a new runbook whatever the workspace holds.
    let slug = format!("template-{}", uuid::Uuid::now_v7().simple());
    let content: String = t.file.lines().map(|l| if l.starts_with("slug:") { format!("slug: {slug}") } else { l.to_string() }).collect::<Vec<_>>().join("\n");
    let planned = plan_files(&st, &ws, vec![ImportFile { name: format!("{id}.yaml"), content }], &ImportOptions { check: true, enable_schedules: false, git: None, archive: None })?;
    let Some(rb) = planned.runbook(&slug) else {
        let why = planned.problems().join(" ");
        return Err(ApiError::new(StatusCode::CONFLICT, format!("This template can't be used in this workspace. {why}")));
    };
    let mut runbook = serde_json::to_value(rb).map_err(|e| anyhow::anyhow!("{e}"))?;
    if let Some(o) = runbook.as_object_mut() {
        // It isn't a runbook yet: no id, and its slug will come from its name.
        for key in ["id", "slug", "workspace", "created_at", "updated_at", "git"] {
            o.remove(key);
        }
    }
    Ok(Json(json!({
        "id": t.id,
        "category": t.category,
        "version": offered.bundle.version,
        "runbook": runbook,
        "file": t.file,
    })))
}
