//! Settings > Server > Output storage (server admins): where ended runs' output is kept, the data
//! folder or an S3-compatible bucket, and how much is where.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::json;

use crate::audit::{self, By};
use crate::model::{OutputStorage, OutputStore, S3Settings};
use crate::web::AppState;
use super::{Access, ApiError, ApiResult, CurrentUser, bad};

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/settings/output-storage", get(get_storage).put(set_storage).delete(stop_s3))
        .route("/settings/output-storage/test", post(test_storage))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    ("GET", "/settings/output-storage", Access::ServerAdmin),
    ("PUT", "/settings/output-storage", Access::ServerAdmin),
    ("DELETE", "/settings/output-storage", Access::ServerAdmin),
    ("POST", "/settings/output-storage/test", Access::ServerAdmin),
];

/// The settings, and how many runs' output is where.
async fn get_storage(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let st2 = st.clone();
    let heads = tokio::task::spawn_blocking(move || st2.store.all_run_heads()).await.map_err(anyhow::Error::from)??;
    let (mut going, mut file, mut s3, mut file_bytes, mut s3_bytes) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for h in &heads {
        match h.output_store {
            Some(OutputStore::File) => {
                file += 1;
                file_bytes += h.output_bytes.unwrap_or(0);
            }
            Some(OutputStore::S3) => {
                s3 += 1;
                s3_bytes += h.output_bytes.unwrap_or(0);
            }
            None if !h.status.is_finished() => going += 1,
            None => {}
        }
    }
    let settings = st.store.output_storage()?;
    let last_error = st.output.last_error().map(|(at, error)| json!({ "at": at, "error": error }));
    Ok(Json(json!({
        "s3": settings.s3,
        "runs": { "going": going, "file": file, "s3": s3 },
        "bytes": { "file": file_bytes, "s3": s3_bytes },
        "pending_uploads": st.output.pending_uploads(),
        "last_error": last_error,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StorageInput {
    s3: S3Settings,
}

/// Check settings: valid, and their secrets exist.
fn checked(st: &AppState, body: &str) -> ApiResult<S3Settings> {
    let input: StorageInput = serde_json::from_str(body).map_err(|e| bad(format!("Invalid settings: {e}")))?;
    let s3 = input.s3.validate().map_err(bad)?;
    for (what, name) in [("access key id", &s3.access_key_secret), ("secret access key", &s3.secret_key_secret)] {
        if let Err(why) = crate::secret_refs::server_check(&st.store, name)? {
            return Err(bad(format!("The {what}: {why}")));
        }
    }
    Ok(s3)
}

/// Send output to an S3-compatible bucket from now on; files already on disk follow.
async fn set_storage(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let s3 = checked(&st, &body)?;
    st.store.put_output_storage(&OutputStorage { s3: Some(s3.clone()) })?;
    st.output.settings_changed();
    audit::record(&st, &By::user(&user), None, "settings.output_storage", None, Some(format!("S3 bucket {} at {}", s3.bucket, s3.endpoint)));
    Ok(Json(json!({ "s3": s3 })))
}

/// Keep new output in the data folder again. Output already in the bucket stays there
/// and can be read only while the bucket is set up.
async fn stop_s3(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>) -> ApiResult<StatusCode> {
    st.store.put_output_storage(&OutputStorage { s3: None })?;
    st.output.settings_changed();
    audit::record(&st, &By::user(&user), None, "settings.output_storage", None, Some("the data folder".into()));
    Ok(StatusCode::NO_CONTENT)
}

/// Store, read back and delete a small object with the given settings.
async fn test_storage(State(st): State<Arc<AppState>>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let s3 = checked(&st, &body)?;
    let st2 = st.clone();
    let result = tokio::task::spawn_blocking(move || crate::s3::S3::open(&st2.store, &st2.vault, &s3).and_then(|c| c.check())).await.map_err(anyhow::Error::from)?;
    match result {
        Ok(key) => Ok(Json(json!({ "ok": true, "object": key }))),
        Err(e) => Err(ApiError::new(StatusCode::BAD_GATEWAY, format!("The bucket didn't work: {e}"))),
    }
}
