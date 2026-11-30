//! The bridge's endpoint: a plugin's step runs a command on one of its hosts. The caller
//! sends the token its step was given, as `Authorization: Bearer osb_...`.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use serde::Deserialize;
use serde_json::json;

use super::{Access, ApiError, ApiResult, bad};
use crate::bridge::{CallError, MAX_BODY};
use crate::web::AppState;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/bridge/exec", post(exec))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[("POST", "/bridge/exec", Access::OwnCredential)];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    /// A host of the step, by id or name.
    host: String,
    /// Run with `/bin/sh -c`.
    command: String,
    /// Bytes for the command's standard input, base64.
    #[serde(default)]
    stdin: Option<String>,
    #[serde(default)]
    timeout_seconds: Option<u64>,
}

/// Run a command on a host and answer with its exit code and what it wrote, base64.
async fn exec(State(st): State<Arc<AppState>>, headers: axum::http::HeaderMap, body: axum::body::Body) -> ApiResult<Json<serde_json::Value>> {
    let b64 = base64::engine::general_purpose::STANDARD;
    // The token first: only a running step gets to send this much.
    let grant = crate::auth::bearer_token(&headers)
        .and_then(|token| st.bridge.granted(&token))
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "This token isn't valid: a step's token works only while the step runs."))?;
    let body = axum::body::to_bytes(body, MAX_BODY).await.map_err(|_| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "The call is too large."))?;
    let call: Call = serde_json::from_slice(&body).map_err(|e| bad(format!("Invalid call: {e}")))?;
    drop(body);
    let input = b64.decode(call.stdin.unwrap_or_default()).map_err(|_| bad("Invalid call: stdin isn't base64.".into()))?;
    match st.bridge.call(&grant, &call.host, &call.command, input, call.timeout_seconds).await {
        Ok(answer) => Ok(Json(json!({ "exit_code": answer.exit_code, "stdout": b64.encode(&answer.output.stdout), "stderr": b64.encode(&answer.output.stderr) }))),
        Err(CallError::Bad(why)) => Err(bad(why)),
        Err(CallError::NoHost(why)) => Err(ApiError::new(StatusCode::FORBIDDEN, why)),
        Err(CallError::Refused(why)) => Err(ApiError::new(StatusCode::CONFLICT, why)),
        Err(CallError::Unreachable(why)) => Err(ApiError::new(StatusCode::BAD_GATEWAY, why)),
        Err(CallError::TimedOut(why)) => Err(ApiError::new(StatusCode::GATEWAY_TIMEOUT, why)),
    }
}
