//! HTTP: health probes, the API, and the embedded web app.

use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde_json::json;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;

use crate::config::Config;
use crate::executor::Executor;
use crate::hub::Hub;
use crate::store::Store;
use crate::vault::Vault;
use crate::{api, firststart};

/// The built web app (ui/dist), compiled into the binary.
#[derive(RustEmbed)]
#[folder = "../ui/dist"]
struct WebApp;

pub struct AppState {
    pub cfg: Config,
    pub server_id: String,
    pub started: Instant,
    pub started_unix: u64,
    pub store: Arc<Store>,
    pub executor: Arc<Executor>,
    pub hub: Arc<Hub>,
    pub vault: Arc<Vault>,
    pub notifier: Arc<crate::notify::Notifier>,
    pub metrics: Arc<crate::metrics::Metrics>,
    /// Moves ended runs' output to files and the bucket.
    pub output: Arc<crate::output::Keeper>,
    /// OIDC sign-ins in progress and the provider's settings.
    pub oidc: crate::oidc::OidcState,
    /// New runs paused, for the server or a workspace.
    pub pauses: Arc<crate::pause::Pauses>,
    /// One fetch or apply at a time for each workspace that syncs with Git.
    pub git: Arc<crate::git_sync::Locks>,
    /// Calls from plugins' steps to the hosts of their runs.
    pub bridge: Arc<crate::bridge::Bridge>,
    /// The files runs are given, from their upload until their run ends.
    pub uploads: Arc<crate::uploads::Uploads>,
    /// The wall around what this server starts for workspaces.
    pub isolation: Arc<crate::isolation::Isolation>,
}

impl AppState {
    pub fn secure_cookies(&self) -> bool {
        self.cfg.server.public_url.as_deref().is_some_and(|u| u.starts_with("https://"))
    }
}

/// Open the store and build the shared state. Must run inside the async runtime.
pub fn build_state(cfg: Config, fs: &firststart::State) -> Result<Arc<AppState>> {
    // `main` has done this already; a server put together without it (the tests) hasn't.
    crate::tls::use_ring();
    let store = Arc::new(Store::open(&cfg.data.dir.join("opskills.redb"), &cfg.data.dir).context("opening the database")?);
    if let Some(hash) = &fs.initial_password_hash {
        // A new admin password (first start, or admin.hash deleted to reset it) applies to
        // the admin user, who must choose their own at sign-in. Everyone is signed out.
        store.reset_first_admin(hash)?;
    }
    let work_root = cfg.data.dir.join("work");
    let _ = std::fs::remove_dir_all(&work_root);
    std::fs::create_dir_all(&work_root).context("creating the work directory")?;
    let vault = Arc::new(Vault::from_key_hex(&fs.master_key).context("loading the vault key")?);
    let hub = Hub::new();
    let metrics = Arc::new(crate::metrics::Metrics::new(cfg.metrics.runbook_labels));
    let isolation = Arc::new(crate::isolation::Isolation::new(&cfg));
    let walls = isolation.status();
    if walls.walled {
        tracing::info!("steps and plugins on this server: {}", walls.detail);
    } else {
        tracing::warn!("steps and plugins on this server: {}", walls.detail);
    }
    let notifier = crate::notify::Notifier::new(&cfg, store.clone(), vault.clone(), metrics.clone(), isolation.clone());
    let pauses = crate::pause::Pauses::load(&store).context("reading the pauses")?;
    let bridge = crate::bridge::Bridge::new(store.clone(), vault.clone(), hub.clone(), cfg.ssh.clone(), work_root.clone(), &cfg.server.listen);
    let uploads = Arc::new(crate::uploads::Uploads::new(&cfg.data.dir, cfg.runs.max_file_mb));
    let executor = Executor::new(store.clone(), hub.clone(), vault.clone(), notifier.clone(), work_root, cfg.runs.max_concurrent, cfg.ssh.clone(), metrics.clone(), pauses.clone(), crate::plugins::PluginDirs::of(&cfg), bridge.clone(), uploads.clone(), isolation.clone());
    let state = Arc::new(AppState {
        cfg,
        server_id: fs.server_id.clone(),
        started: Instant::now(),
        started_unix: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        store,
        executor,
        hub,
        vault,
        notifier,
        metrics,
        output: Default::default(),
        oidc: Default::default(),
        pauses,
        git: Default::default(),
        bridge,
        uploads,
        isolation,
    });
    // The bridge lists a workspace's hosts the way a run's targets are found.
    let weak = Arc::downgrade(&state);
    state.bridge.set_lister(move |workspace| match weak.upgrade() {
        Some(st) => Ok(api::reachable_hosts(&st, workspace)?),
        None => Ok(vec![]),
    });
    // A step that refreshes the inventory does it the way the Inventory page does.
    let weak = Arc::downgrade(&state);
    state.executor.set_refresher(move |workspace, names, by| match weak.upgrade() {
        Some(st) => crate::inventory::refresh_named(&st, workspace, names, by),
        None => Err("The server is stopping.".into()),
    });
    // Runs the last stop left unfinished: the queued ones that hadn't begun wait again,
    // the others end as failed.
    let (requeued, failed) = api::recover_interrupted(&state)?;
    if requeued + failed > 0 {
        tracing::warn!(requeued, failed, "runs were unfinished when the server last stopped: queued ones wait again, the others are marked failed");
    }
    Ok(state)
}

pub async fn serve(cfg: Config, fs: firststart::State) -> Result<()> {
    let listen = cfg.server.listen.clone();
    let state = build_state(cfg, &fs)?;
    crate::schedule::spawn(state.clone());
    crate::inventory::spawn(state.clone());
    crate::audit::spawn_purge(state.clone());
    crate::history::spawn_purge(state.clone());
    crate::output::spawn(state.clone());
    crate::pause::spawn(state.clone());
    crate::git_sync::spawn(state.clone());
    crate::uploads::spawn(state.clone());
    let metrics_listen = state.cfg.metrics.enabled.then(|| state.cfg.metrics.listen.clone()).flatten();
    if let Some(addr) = metrics_listen {
        let app = Router::new().route("/metrics", get(metrics)).with_state(state.clone()).layer(TraceLayer::new_for_http());
        let listener = tokio::net::TcpListener::bind(&addr).await.with_context(|| format!("listening on {addr} for metrics"))?;
        tracing::info!(listen = %addr, "metrics are served on their own address");
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await {
                tracing::error!(error = %e, "the metrics listener stopped");
            }
        });
    }
    let app = router(state.clone());
    let listener = tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("listening on {listen}"))?;
    tracing::info!(listen = %listen, version = crate::VERSION, "opskills is ready");
    axum::serve(listener, app).with_graceful_shutdown(stop_signal(state)).await?;
    tracing::info!("stopped");
    Ok(())
}

pub fn router(state: Arc<AppState>) -> Router {
    // /metrics on the main address only when on and not given an address of its own.
    let metrics_here = state.cfg.metrics.enabled && state.cfg.metrics.listen.is_none();
    // Otherwise a plain 404, not the web app's page, so a scraper sees nothing is there.
    let base = if metrics_here { Router::new().route("/metrics", get(metrics)) } else { Router::new().route("/metrics", get(|| async { (StatusCode::NOT_FOUND, "Not found.\n") })) };
    base
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(readyz))
        .route("/downloads/{file}", get(download))
        .route("/install-agent.sh", get(install_script))
        .nest("/api/v1", api::router(state.clone()).layer(axum::middleware::map_response(api_headers)))
        .fallback(static_file)
        .with_state(state)
        .layer(CompressionLayer::new().compress_when(NotEventStream))
        .layer(TraceLayer::new_for_http())
}

/// Never compress Server-Sent Events: compression buffers them and breaks live output.
#[derive(Clone, Copy)]
struct NotEventStream;

impl tower_http::compression::predicate::Predicate for NotEventStream {
    fn should_compress<B>(&self, response: &axum::http::Response<B>) -> bool
    where
        B: axum::body::HttpBody,
    {
        let is_sse = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        !is_sse && tower_http::compression::predicate::DefaultPredicate::new().should_compress(response)
    }
}

async fn readyz(State(st): State<Arc<AppState>>) -> Response {
    match tokio::fs::metadata(&st.cfg.data.dir).await {
        Ok(m) if m.is_dir() => (StatusCode::OK, "ready").into_response(),
        _ => (StatusCode::SERVICE_UNAVAILABLE, "data directory unavailable").into_response(),
    }
}

/// Prometheus metrics, for a scraper that sends the token.
async fn metrics(State(st): State<Arc<AppState>>, headers: axum::http::HeaderMap) -> Response {
    let sent = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    let token = st.cfg.metrics.token.as_deref().unwrap_or("");
    if token.is_empty() || !crate::auth::constant_time_eq(sent.trim().as_bytes(), token.as_bytes()) {
        return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], "Send the metrics token as a bearer token.\n").into_response();
    }
    let st2 = st.clone();
    match tokio::task::spawn_blocking(move || crate::metrics::gauges(&st2)).await {
        Ok(g) => ([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], st.metrics.render(&g)).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Agent packages: served from the packages folder when present, else from the GitHub release.
async fn download(State(st): State<Arc<AppState>>, axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    let Some(pkg) = api::packages(&st).into_iter().find(|p| p.file == file) else {
        return (StatusCode::NOT_FOUND, "No such package for this OpSkills version.").into_response();
    };
    if !pkg.bundled {
        return axum::response::Redirect::temporary(&api::release_url(&pkg.file)).into_response();
    }
    match tokio::fs::read(st.cfg.hosts.packages_dir.join(&pkg.file)).await {
        Ok(bytes) => {
            let mime = if pkg.format == "deb" { "application/vnd.debian.binary-package" } else { "application/x-rpm" };
            let disposition = format!("attachment; filename=\"{}\"", pkg.file);
            let mut res = (StatusCode::OK, bytes).into_response();
            let h = res.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            if let Ok(v) = HeaderValue::from_str(&disposition) {
                h.insert(header::CONTENT_DISPOSITION, v);
            }
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            res
        }
        Err(_) => axum::response::Redirect::temporary(&api::release_url(&pkg.file)).into_response(),
    }
}

/// One-line agent installer, for this server's version.
async fn install_script() -> Response {
    let script = include_str!("../packaging/agent/install-agent.sh").replace("@VERSION@", crate::VERSION);
    let mut res = (StatusCode::OK, script).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/x-shellscript; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    res
}

async fn static_file(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, Json(json!({ "title": "Not Found", "status": 404 }))).into_response();
    }
    if let Some(file) = (!path.is_empty()).then(|| WebApp::get(path)).flatten() {
        return asset_response(file, path.starts_with("assets/"));
    }
    // Single-page app: any other path gets index.html.
    match WebApp::get("index.html") {
        Some(file) => asset_response(file, false),
        None => (StatusCode::NOT_FOUND, "web app not built").into_response(),
    }
}

fn asset_response(file: rust_embed::EmbeddedFile, immutable: bool) -> Response {
    let mime = file.metadata.mimetype().to_string();
    let cache = if immutable { "public, max-age=31536000, immutable" } else { "no-cache" };
    let mut res = (StatusCode::OK, file.data.into_owned()).into_response();
    let headers = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&mime) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    headers.insert(header::CONTENT_SECURITY_POLICY, content_security_policy().clone());
    res
}

/// The web app's Content-Security-Policy: everything comes from this server. The page
/// has one inline script (it sets the theme before first paint), allowed by its hash,
/// which is worked out from the page itself so the two can't drift apart.
fn content_security_policy() -> &'static HeaderValue {
    static POLICY: std::sync::OnceLock<HeaderValue> = std::sync::OnceLock::new();
    POLICY.get_or_init(|| {
        let page = WebApp::get("index.html").map(|f| String::from_utf8_lossy(&f.data).into_owned()).unwrap_or_default();
        let policy = csp_for(&page);
        HeaderValue::from_str(&policy).unwrap_or_else(|_| HeaderValue::from_static("default-src 'self'; frame-ancestors 'none'"))
    })
}

pub(crate) fn csp_for(page: &str) -> String {
    use base64::Engine;
    use sha2::Digest;
    // Inline scripts are `<script>` tags with no attributes; the app's own script has a src.
    let hashes: String = page
        .split("<script>")
        .skip(1)
        .filter_map(|rest| rest.split("</script>").next())
        .map(|body| format!(" 'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(body.as_bytes()))))
        .collect();
    format!(
        "default-src 'self'; script-src 'self'{hashes}; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'"
    )
}

/// API answers hold people's data: browsers and proxies must not keep them, or guess
/// their type.
async fn api_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    res
}

/// The stop signal, and then, when `runs.stop_wait_seconds` is set, the wait for the
/// runs that are going: nothing new starts meanwhile, and a second signal ends the wait.
async fn stop_signal(st: Arc<AppState>) {
    shutdown_signal().await;
    let wait = std::time::Duration::from_secs(st.cfg.runs.stop_wait_seconds);
    if wait.is_zero() {
        return;
    }
    st.pauses.stop();
    let going = st.executor.running();
    if going == 0 {
        return;
    }
    tracing::info!(runs = going, wait_seconds = wait.as_secs(), "waiting for the runs that are going before stopping; nothing new starts");
    let again = shutdown_signal();
    tokio::pin!(again);
    let deadline = Instant::now() + wait;
    loop {
        let going = st.executor.running();
        if going == 0 {
            tracing::info!("every run has ended");
            return;
        }
        if Instant::now() >= deadline {
            tracing::warn!(runs = going, "the wait is over; stopping with runs still going");
            return;
        }
        tokio::select! {
            _ = &mut again => {
                tracing::warn!(runs = going, "a second stop signal; stopping with runs still going");
                return;
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}
