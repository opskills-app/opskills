//! Git sync for a workspace: its repository's settings, what the repository would
//! change, applying that, and the address a Git host calls.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use super::{bad, Access, ApiError, ApiResult, CurrentUser, Scope};
use crate::audit::{self, By};
use crate::git_sync::{self, Failure};
use crate::model::{fingerprint, ssh_host, GitAuth, GitState, GitSync, Role, Transport};
use crate::web::AppState;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/workspaces/{slug}/git", get(status))
        .route("/workspaces/{slug}/git/settings", put(save).delete(disconnect))
        .route("/workspaces/{slug}/git/fetch", post(fetch_now))
        .route("/workspaces/{slug}/git/changes", get(changes))
        .route("/workspaces/{slug}/git/apply", post(apply))
        .route("/workspaces/{slug}/git/host-keys", post(read_host_keys))
        .route("/workspaces/{slug}/git/hook", post(make_hook).delete(remove_hook))
        .route("/git/hooks/{token}", post(hook))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    // Everyone in the workspace sees where its runbooks come from and at which commit.
    ("GET", "/workspaces/{slug}/git", Access::Role(Role::Viewer, Scope::Slug)),
    // Whoever can push to the repository can run commands on the workspace's hosts, so
    // connecting one is for the workspace's Admins.
    ("PUT", "/workspaces/{slug}/git/settings", Access::Role(Role::Admin, Scope::Slug)),
    ("DELETE", "/workspaces/{slug}/git/settings", Access::Role(Role::Admin, Scope::Slug)),
    ("POST", "/workspaces/{slug}/git/host-keys", Access::Role(Role::Admin, Scope::Slug)),
    ("POST", "/workspaces/{slug}/git/hook", Access::Role(Role::Admin, Scope::Slug)),
    ("DELETE", "/workspaces/{slug}/git/hook", Access::Role(Role::Admin, Scope::Slug)),
    // Looking at what would change and applying it is editing runbooks.
    ("POST", "/workspaces/{slug}/git/fetch", Access::Role(Role::Editor, Scope::Slug)),
    ("GET", "/workspaces/{slug}/git/changes", Access::Role(Role::Editor, Scope::Slug)),
    ("POST", "/workspaces/{slug}/git/apply", Access::Role(Role::Editor, Scope::Slug)),
    // Called by the Git host; the address itself is the credential.
    ("POST", "/git/hooks/{token}", Access::OwnCredential),
];

fn failed(why: Failure) -> ApiError {
    let status = match why {
        Failure::NotConnected => StatusCode::NOT_FOUND,
        Failure::Moved(_) => StatusCode::CONFLICT,
        Failure::Other(_) => StatusCode::BAD_REQUEST,
    };
    ApiError::new(status, why.message())
}

/// The sync as the API shows it: the settings (secrets by name, as everywhere), where it
/// stands, and the fingerprints of the SSH host keys it trusts.
fn view(sync: Option<&GitSync>, state: &GitState) -> serde_json::Value {
    let shown = GitState { hook_hash: None, ..state.clone() };
    json!({
        "settings": sync,
        "state": shown,
        "host_key_fingerprints": sync.map(|s| s.host_keys.iter().filter_map(|k| fingerprint(k)).collect::<Vec<_>>()).unwrap_or_default(),
        "hook": state.hook_hash.is_some(),
        "interval_seconds": git_sync::INTERVAL_MS / 1000,
    })
}

async fn status(State(st): State<Arc<AppState>>, Path(slug): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(view(st.store.git_sync(&slug)?.as_ref(), &st.store.git_state(&slug)?)))
}

/// The host keys the repository's SSH server presents now.
async fn scan(st: &AppState, sync: &GitSync) -> ApiResult<Vec<String>> {
    let (host, port) = ssh_host(&sync.repository).ok_or_else(|| bad("The repository's address has no SSH host.".into()))?;
    let keys = crate::ssh::keyscan(&st.cfg.ssh, &host, port).await.map_err(|why| bad(format!("Reading {host}'s SSH host keys failed: {why}.")))?;
    if keys.is_empty() {
        return Err(bad(format!("{host} presented no SSH host keys on port {port}. Check the repository's address.")));
    }
    Ok(keys)
}

async fn save(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let input: GitSync = serde_json::from_str(&body).map_err(|e| bad(format!("Invalid Git settings: {e}")))?;
    let mut sync = input.validate(st.cfg.git.allow_local).map_err(bad)?;
    if let Some(secret) = sync.auth.secret()
        && let Err(why) = crate::secret_refs::check(&st.store, &slug, secret)? {
            return Err(bad(why));
        }
    let before = st.store.git_sync(&slug)?;
    // The host keys are OpSkills' to keep: the ones it has for this server, or on first
    // contact, the ones the server presents now.
    sync.host_keys.clear();
    if sync.transport(st.cfg.git.allow_local) == Ok(Transport::Ssh) {
        let same_server = before.as_ref().is_some_and(|b| ssh_host(&b.repository) == ssh_host(&sync.repository) && !b.host_keys.is_empty());
        sync.host_keys = if same_server { before.as_ref().map(|b| b.host_keys.clone()).unwrap_or_default() } else { scan(&st, &sync).await? };
    }
    st.store.put_git_sync(&slug, Some(&sync))?;
    if before.as_ref().is_some_and(|b| b.repository != sync.repository || b.branch != sync.branch || b.folder != sync.folder) {
        // Another repository, branch or folder: what was fetched is no longer the point.
        git_sync::forget(&st, &slug);
        let mut state = st.store.git_state(&slug)?;
        state = GitState { hook_hash: state.hook_hash, applied: state.applied, applied_by: state.applied_by, applied_at: state.applied_at, ..GitState::default() };
        st.store.put_git_state(&slug, &state)?;
    }
    if before.as_ref() != Some(&sync) {
        let how = match &sync.auth {
            GitAuth::None => "no sign-in",
            GitAuth::Token { .. } => "a token",
            GitAuth::SshKey { .. } => "an SSH key",
        };
        let detail = format!(
            "{} at {}{}, with {how}; {}",
            sync.repository,
            sync.branch,
            if sync.folder.is_empty() { String::new() } else { format!(", folder {}", sync.folder) },
            if sync.automatic { "applies by itself" } else { "a person applies" }
        );
        audit::record(&st, &By::user(&user), Some(&slug), if before.is_some() { "git.settings" } else { "git.connect" }, None, Some(detail));
    }
    // Fetch at once, so the answer says whether the repository can be reached.
    let state = git_sync::fetch(&st, &slug).await.map_err(failed)?;
    Ok(Json(view(st.store.git_sync(&slug)?.as_ref(), &state)))
}

async fn disconnect(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>) -> ApiResult<StatusCode> {
    let Some(sync) = st.store.git_sync(&slug)? else { return Err(failed(Failure::NotConnected)) };
    st.store.put_git_sync(&slug, None)?;
    git_sync::forget(&st, &slug);
    audit::record(&st, &By::user(&user), Some(&slug), "git.disconnect", None, Some(sync.repository));
    Ok(StatusCode::NO_CONTENT)
}

async fn fetch_now(State(st): State<Arc<AppState>>, Path(slug): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let state = git_sync::fetch(&st, &slug).await.map_err(failed)?;
    Ok(Json(view(st.store.git_sync(&slug)?.as_ref(), &state)))
}

async fn changes(State(st): State<Arc<AppState>>, Path(slug): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let (fetched, report) = git_sync::changes(&st, &slug).await.map_err(failed)?;
    Ok(Json(json!({ "commit": fetched.commit, "other_files": fetched.other_files, "report": report })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyInput {
    /// The commit that was looked at; applying another one is refused.
    #[serde(default)]
    commit: Option<String>,
}

async fn apply(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>, body: String) -> ApiResult<Response> {
    let input: ApplyInput = if body.trim().is_empty() { ApplyInput { commit: None } } else { serde_json::from_str(&body).map_err(|e| bad(format!("Invalid request: {e}")))? };
    let (fetched, report) = git_sync::apply(&st, &slug, &By::user(&user), input.commit.as_deref()).await.map_err(failed)?;
    let body = json!({ "commit": fetched.commit, "other_files": fetched.other_files, "report": report });
    // Like an import by hand: when a file is refused nothing goes in, and the answer is an error.
    if !report.applied {
        let mut body = body;
        body["title"] = json!("Bad Request");
        body["status"] = json!(400);
        body["detail"] = json!("Nothing was applied: a file in the repository has a problem. Fix it there; either every runbook goes in or none does.");
        return Ok((StatusCode::BAD_REQUEST, [(axum::http::header::CONTENT_TYPE, "application/problem+json")], body.to_string()).into_response());
    }
    Ok(Json(body).into_response())
}

/// Read the repository server's SSH host keys again, after they really changed.
async fn read_host_keys(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let Some(mut sync) = st.store.git_sync(&slug)? else { return Err(failed(Failure::NotConnected)) };
    if sync.transport(st.cfg.git.allow_local) != Ok(Transport::Ssh) {
        return Err(bad("Only a repository reached over SSH has host keys.".into()));
    }
    sync.host_keys = scan(&st, &sync).await?;
    st.store.put_git_sync(&slug, Some(&sync))?;
    let prints: Vec<String> = sync.host_keys.iter().filter_map(|k| fingerprint(k)).collect();
    audit::record(&st, &By::user(&user), Some(&slug), "git.host_keys", None, Some(prints.join(", ")));
    Ok(Json(view(Some(&sync), &st.store.git_state(&slug)?)))
}

/// Make the address a Git host calls after a push, replacing the one before. It is
/// shown this once.
async fn make_hook(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    if st.store.git_sync(&slug)?.is_none() {
        return Err(failed(Failure::NotConnected));
    }
    let token = format!("ogh_{}", hex::encode(crate::firststart::random_bytes::<24>()));
    let mut state = st.store.git_state(&slug)?;
    let replaced = state.hook_hash.is_some();
    state.hook_hash = Some(crate::auth::token_hash(&token));
    st.store.put_git_state(&slug, &state)?;
    audit::record(&st, &By::user(&user), Some(&slug), "git.hook", None, Some(if replaced { "new address".into() } else { "added".into() }));
    Ok(Json(json!({ "path": format!("/api/v1/git/hooks/{token}") })))
}

async fn remove_hook(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>) -> ApiResult<StatusCode> {
    let mut state = st.store.git_state(&slug)?;
    if state.hook_hash.take().is_some() {
        st.store.put_git_state(&slug, &state)?;
        audit::record(&st, &By::user(&user), Some(&slug), "git.hook", None, Some("removed".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A Git host says the repository changed. Whatever it sends is ignored: OpSkills
/// fetches and sees for itself.
async fn hook(State(st): State<Arc<AppState>>, Path(token): Path<String>) -> ApiResult<StatusCode> {
    if git_sync::hooked(&st, &token) { Ok(StatusCode::ACCEPTED) } else { Err(ApiError::new(StatusCode::NOT_FOUND, "No such address.")) }
}
