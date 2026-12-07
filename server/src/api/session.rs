//! Signing in and out, and what the server reports about itself.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::auth;
use crate::model::{now_ms, validate_password};
use crate::store::Session;
use crate::audit::{self, By};
use crate::model::AuditTarget;
use crate::web::AppState;
use super::{Access, ApiError, ApiResult, CurrentUser, bad};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/system", get(system))
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/auth/me", get(me))
        .route("/auth/password", post(change_password))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    ("GET", "/system", Access::Public),
    ("POST", "/auth/login", Access::Public),
    ("POST", "/auth/logout", Access::Account),
    ("GET", "/auth/me", Access::Me),
    ("POST", "/auth/password", Access::Account),
];

async fn system(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!({
        "name": "OpSkills",
        "version": crate::VERSION,
        "server_id": st.server_id,
        "started_at_unix": st.started_unix,
        "uptime_seconds": st.started.elapsed().as_secs(),
        "public_url": st.cfg.server.public_url,
        "license": "AGPL-3.0-only",
        "source_url": format!("{}/tree/v{}", crate::SOURCE_URL, crate::VERSION),
        // The largest file a run can be given here, for a start dialog to say so first.
        "max_file_mb": st.uploads.max_bytes() / 1024 / 1024,
        // False until an admin has replaced the generated password; the sign-in page only
        // explains where to find that password while this is false.
        "setup_done": setup_done(&st),
        // What the sign-in page offers: a provider button, and passwords for everyone or
        // only for server admins.
        "sign_in": sign_in_options(&st),
    }))
}

fn sign_in_options(st: &AppState) -> serde_json::Value {
    let s = st.store.sign_in_settings().unwrap_or_default();
    let provider = s.provider().map(|o| o.label.clone());
    let passwords = if provider.is_some() && s.passwords_for_server_admins_only { "server_admins" } else { "everyone" };
    json!({ "provider": provider, "passwords": passwords })
}

/// Sign `stored` in: a new session, their last sign-in time, and the cookie to set.
pub(super) fn open_session(st: &AppState, stored: &mut crate::model::StoredUser) -> ApiResult<String> {
    st.store.purge_expired_sessions()?;
    let token = auth::new_token();
    let max_age = st.cfg.auth.session_hours * 3600;
    let now = now_ms();
    st.store.put_session(&auth::token_hash(&token), &Session { user: stored.user.name.clone(), created_at: now, expires_at: now + max_age * 1000 })?;
    stored.user.last_sign_in_at = Some(now);
    st.store.put_user(stored)?;
    Ok(auth::session_cookie(&token, max_age, st.secure_cookies()))
}

fn setup_done(st: &AppState) -> bool {
    st.store.users().map(|users| users.iter().any(|u| u.admin && !u.must_change_password)).unwrap_or(false)
}

#[derive(Deserialize)]
struct LoginInput {
    username: String,
    password: String,
}

static FAILED_LOGINS: AtomicU64 = AtomicU64::new(0);

async fn login(State(st): State<Arc<AppState>>, Json(input): Json<LoginInput>) -> ApiResult<Response> {
    let name = input.username.trim().to_lowercase();
    let stored = st.store.user(&name)?;
    let stored_exists = stored.is_some();
    // Unknown names are checked against a dummy hash, so both take the same time.
    let hash = stored.as_ref().map_or(auth::DUMMY_HASH.to_string(), |u| u.password_hash.clone());
    let password = input.password.clone();
    let ok = tokio::task::spawn_blocking(move || auth::verify_password(&hash, &password)).await.unwrap_or(false);
    let Some(mut stored) = stored.filter(|_| ok) else {
        // Slow down guessing; the delay grows with recent failures, up to 5 seconds.
        let fails = FAILED_LOGINS.fetch_add(1, Ordering::Relaxed).min(9) + 1;
        tokio::time::sleep(Duration::from_millis(500 * fails)).await;
        tracing::warn!(username = %input.username, "failed sign-in");
        let tried: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
        audit::record(&st, &By::named(&tried), None, "auth.sign_in_failed", None, Some(if stored_exists { "wrong password" } else { "no such user" }.into()));
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "Wrong username or password."));
    };
    FAILED_LOGINS.store(0, Ordering::Relaxed);
    let settings = st.store.sign_in_settings()?;
    if let Some(p) = settings.provider().filter(|_| settings.passwords_for_server_admins_only && !stored.user.admin) {
        audit::record(&st, &By::named(&name), None, "auth.sign_in_failed", None, Some("passwords are for server admins".into()));
        return Err(ApiError::new(StatusCode::FORBIDDEN, format!("Passwords are only for server admins here. Sign in with {}.", p.label)));
    }
    let cookie = open_session(&st, &mut stored)?;
    tracing::info!(user = %name, "signed in");
    audit::record(&st, &By::named(&name), None, "auth.sign_in", None, None);
    let mut res = Json(json!({ "user": name, "admin": stored.user.admin, "must_change_password": stored.user.must_change_password })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(res)
}

async fn logout(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, req: Request) -> ApiResult<Response> {
    if let Some(token) = auth::cookie_token(req.headers()) {
        st.store.delete_session(&auth::token_hash(&token))?;
    }
    audit::record(&st, &By::user(&user), None, "auth.sign_out", None, None);
    let mut res = StatusCode::NO_CONTENT.into_response();
    res.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&auth::clear_cookie(st.secure_cookies())).unwrap());
    Ok(res)
}

/// Who you are: whether you're a server admin, and your role in each workspace you can see.
async fn me(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>) -> ApiResult<Json<serde_json::Value>> {
    let me = st.store.user(&user.user)?.ok_or_else(|| ApiError::not_found("User"))?.user;
    let workspaces: Vec<serde_json::Value> = st
        .store
        .workspaces()?
        .into_iter()
        // Whether its runs may use the server, for the editor to say so where it offers it.
        .filter_map(|w| me.role_in(&w.slug).map(|role| json!({ "slug": w.slug, "name": w.name, "role": role, "run_on_server": w.run_on_server })))
        .collect();
    let stored = st.store.user(&user.user)?.ok_or_else(|| ApiError::not_found("User"))?;
    let password = stored.password_hash != auth::NO_PASSWORD;
    let provider = me.oidc.is_some().then(|| st.store.sign_in_settings().ok().and_then(|s| s.oidc.map(|o| o.label))).flatten();
    Ok(Json(json!({
        "user": me.name, "admin": me.admin, "workspaces": workspaces, "token": user.token, "must_change_password": me.must_change_password,
        "email": me.email, "password": password, "signs_in_with": provider,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordInput {
    current_password: String,
    new_password: String,
}

/// Change your own password. Signs you out everywhere else.
async fn change_password(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, body: String) -> ApiResult<StatusCode> {
    let input: PasswordInput = serde_json::from_str(&body).map_err(|e| bad(format!("Invalid request: {e}")))?;
    let mut stored = st.store.user(&user.user)?.ok_or_else(|| ApiError::not_found("User"))?;
    if stored.password_hash == auth::NO_PASSWORD {
        return Err(ApiError::new(StatusCode::CONFLICT, "You sign in with the sign-in provider and have no password here. A server admin can give you one."));
    }
    let (hash, current) = (stored.password_hash.clone(), input.current_password.clone());
    if !tokio::task::spawn_blocking(move || auth::verify_password(&hash, &current)).await.unwrap_or(false) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "The current password is wrong."));
    }
    validate_password(&input.new_password).map_err(bad)?;
    if input.new_password == input.current_password {
        return Err(bad("Choose a password different from the current one.".into()));
    }
    let new = input.new_password.clone();
    stored.password_hash = tokio::task::spawn_blocking(move || auth::hash_password(&new)).await.map_err(|e| anyhow::anyhow!("{e}"))??;
    stored.user.must_change_password = false;
    stored.user.password_changed_at = Some(now_ms());
    st.store.put_user(&stored)?;
    st.store.delete_sessions_of(&user.user, user.session.as_deref())?;
    tracing::info!(user = %user.user, "password changed");
    audit::record(&st, &By::user(&user), None, "auth.password_change", Some(AuditTarget::new("user", &user.user, &user.user)), None);
    Ok(StatusCode::NO_CONTENT)
}
