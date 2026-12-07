//! Workspace archives: a workspace as one file, to take to another server or to start a
//! new workspace from. An archive holds what the workspace is made of (its settings,
//! runbooks, inventory sources, inbound webhooks, members, plugin connections and the
//! names in its vault),
//! not its hosts and not its run history. It comes in the way runbook files do: first
//! as a check that changes nothing, then for real, all of it or none.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::inventory::{check_plugin, check_program, check_secrets, plugin_secret_refs, secret_refs};
use super::runbook_files::{names_of, plan_files, ArchiveImport, ImportFile, ImportOptions, Report};
use super::runbooks::{of_workspace, Given};
use super::{Access, ApiError, ApiResult, CurrentUser, Scope, bad};
use crate::archive::{self, NotOpened};
use crate::audit::{self, By};
use crate::model::{
    now_ms, secret_binding, validate_hook_inputs, validate_interval, validate_secret_description, validate_secret_kind, validate_secret_value, validate_slug, validate_source_name, validate_tag_rules,
    validate_workspace_description, validate_workspace_name, validate_workspace_secret_path, validate_connection_description, validate_connection_name, AuditTarget, Connection, InventorySource, MAX_CONNECTIONS, Role, Secret, StoredSecret, StoredWebhook, Webhook, Workspace, DEFAULT_INTERVAL, MAX_SOURCES,
    SHARED_PREFIX,
};
use crate::runbook_file;
use crate::store::{ArchiveChange, ArchiveWorkspace, WebhookChange};
use crate::vault::Sealed;
use crate::web::AppState;
use crate::workspace_file::{self, Contains, WebhookDoc, CONNECTIONS_FILE, INVENTORY_FOLDER, MEMBERS_FILE, RUNBOOKS_FOLDER, SECRETS_FILE, SECRET_VALUES_FILE, WEBHOOKS_FILE, WORKSPACE_FILE};

/// The most an import's body can be: the archive, or the archive as base64 in JSON.
const MAX_IMPORT_BYTES: usize = archive::MAX_PACKED / 3 * 4 + 64 * 1024;
/// A runbook's inbound webhooks, at most: the same as when they are made by hand.
const MAX_WEBHOOKS: usize = 20;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/workspaces/{slug}/export", get(export).post(export_with_values))
        .route("/workspaces/{slug}/import", post(import_into).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)))
        .route("/workspace-archives", post(import_new).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)))
}

pub(super) const ACCESS: &[(&str, &str, Access)] = &[
    // An archive without the vault's values says nothing its Admins can't already read.
    ("GET", "/workspaces/{slug}/export", Access::Role(Role::Admin, Scope::Slug)),
    // With the values, it is the one way a secret's value ever leaves the server: for a
    // server admin, signed in, and written down.
    ("POST", "/workspaces/{slug}/export", Access::SessionServerAdmin),
    ("POST", "/workspaces/{slug}/import", Access::Role(Role::Admin, Scope::Slug)),
    // A new workspace, as when one is made by hand.
    ("POST", "/workspace-archives", Access::ServerAdmin),
];

fn no_workspace() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "No such workspace.")
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

// Export

/// An archive, ready to send.
struct Built {
    file_name: String,
    bytes: Vec<u8>,
    workspace: String,
    /// How many of the vault's values are in it.
    values: usize,
}

/// The workspace `slug` as an archive. With a passphrase, the vault's values go in too,
/// encrypted with it.
fn build(st: &AppState, slug: &str, passphrase: Option<&str>) -> ApiResult<Built> {
    let ws = st.store.workspace(slug)?.ok_or_else(no_workspace)?;
    let now = now_ms();

    let mut runbooks = of_workspace(st, slug)?;
    runbooks.sort_by(|a, b| a.slug.cmp(&b.slug));
    let names = names_of(st, slug, &runbooks)?;

    let mut sources: Vec<InventorySource> = st.store.inventory_sources()?.into_iter().filter(|s| s.workspace == slug).collect();
    sources.sort_by_key(|s| s.name.to_lowercase());

    let mut hooks: Vec<(String, Webhook)> = Vec::new();
    for rb in &runbooks {
        hooks.extend(st.store.webhooks_of(&rb.id)?.into_iter().map(|h| (rb.slug.clone(), h)));
    }
    let members: Vec<(String, Role)> = st.store.users()?.into_iter().filter_map(|u| u.workspaces.get(slug).map(|role| (u.name.clone(), *role))).collect();
    let vault = st.store.secrets(slug)?;
    let connections = st.store.connections(slug)?;
    // The shared secrets the workspace uses are a server's own: the archive names them.
    let mut shared: Vec<String> = runbooks.iter().flat_map(|r| r.secret_paths()).collect();
    for src in &sources {
        shared.extend(secret_refs(&src.kind, src.ssh.as_ref()));
        shared.extend(plugin_secret_refs(st, &src.kind)?);
    }
    for c in &connections {
        shared.extend(c.settings.values().filter(|v| v.starts_with(SHARED_PREFIX)).cloned());
    }
    shared.retain(|r| r.starts_with(SHARED_PREFIX));

    let mut values: Option<BTreeMap<String, String>> = None;
    if passphrase.is_some() {
        let mut opened = BTreeMap::new();
        // A secret that still waits for its value has none to take along.
        for meta in vault.iter().filter(|m| !m.needs_value) {
            let Some(stored) = st.store.secret(slug, &meta.name)? else { continue };
            let value = st.vault.open(&secret_binding(slug, &meta.name), &Sealed { nonce: stored.nonce, ciphertext: stored.ciphertext })?;
            opened.insert(meta.name.clone(), String::from_utf8_lossy(&value).into_owned());
        }
        values = Some(opened);
    }

    let contains = Contains { runbooks: runbooks.len(), inventory_sources: sources.len(), webhooks: hooks.len(), members: members.len(), secrets: vault.len(), connections: connections.len(), secret_values: values.is_some() };
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (archive::MANIFEST.to_string(), workspace_file::manifest(crate::VERSION, &ws, now, &contains).into_bytes()),
        (WORKSPACE_FILE.to_string(), workspace_file::workspace(&ws).into_bytes()),
    ];
    for rb in &runbooks {
        files.push((format!("{RUNBOOKS_FOLDER}{}.yaml", rb.slug), runbook_file::write(rb, &names).into_bytes()));
    }
    let mut stems: Vec<String> = Vec::new();
    for src in &sources {
        let stem = workspace_file::file_stem(&src.name, &stems);
        files.push((format!("{INVENTORY_FOLDER}{stem}.yaml"), workspace_file::source(src).into_bytes()));
        stems.push(stem);
    }
    files.push((WEBHOOKS_FILE.to_string(), workspace_file::webhooks(&hooks).into_bytes()));
    files.push((MEMBERS_FILE.to_string(), workspace_file::members(&members).into_bytes()));
    files.push((SECRETS_FILE.to_string(), workspace_file::secrets(&vault, &shared).into_bytes()));
    files.push((CONNECTIONS_FILE.to_string(), workspace_file::connections(&connections).into_bytes()));
    let count = values.as_ref().map_or(0, BTreeMap::len);
    if let (Some(passphrase), Some(values)) = (passphrase, &values) {
        files.push((SECRET_VALUES_FILE.to_string(), archive::seal_secret_values(passphrase, values)?.into_bytes()));
    }
    let day = workspace_file::moment(now).chars().take(10).collect::<String>();
    Ok(Built { file_name: format!("{slug}-{day}.tar.gz"), bytes: archive::pack(slug, &files, now / 1000)?, workspace: ws.name, values: count })
}

fn download(built: Built) -> Response {
    ([(header::CONTENT_TYPE, "application/gzip".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}\"", built.file_name))], built.bytes).into_response()
}

/// Work that reads many files or stretches a passphrase, off the threads that serve requests.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> ApiResult<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|e| anyhow::anyhow!("{e}"))?
}

async fn export(State(st): State<Arc<AppState>>, Path(slug): Path<String>) -> ApiResult<Response> {
    Ok(download(blocking(move || build(&st, &slug, None)).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportBody {
    /// What the vault's values are encrypted with, and what opens them again.
    passphrase: String,
}

async fn export_with_values(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>, body: String) -> ApiResult<Response> {
    let input: ExportBody = serde_json::from_str(&body).map_err(|e| bad(format!("Invalid request: {e}")))?;
    archive::validate_passphrase(&input.passphrase).map_err(bad)?;
    let (state, ws) = (st.clone(), slug.clone());
    let built = blocking(move || build(&state, &ws, Some(&input.passphrase))).await?;
    tracing::info!(workspace = %slug, values = built.values, by = %user.user, "workspace exported with its vault's values");
    let detail = format!("with the {} of its vault, encrypted with a passphrase", match built.values {
        1 => "value of the 1 secret".to_string(),
        n => format!("values of the {n} secrets"),
    });
    audit::record(&st, &By::user(&user), Some(&slug), "workspace.export", Some(AuditTarget::new("workspace", &slug, &built.workspace)), Some(detail));
    Ok(download(built))
}

// Import

#[derive(Deserialize)]
struct ImportQuery {
    /// Say what would happen, and change nothing.
    #[serde(default)]
    check: bool,
    /// Leave the schedules of newly created runbooks as their files have them. Without
    /// it they arrive switched off.
    #[serde(default)]
    enable_schedules: bool,
    /// `members=false` leaves the archive's members out.
    members: Option<bool>,
    /// For a new workspace: its id and its name, when they aren't to be the archive's.
    slug: Option<String>,
    name: Option<String>,
}

/// The archive in JSON, for clients that also send its passphrase.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportBody {
    /// The `.tar.gz`, as base64.
    archive: String,
    /// Opens the vault's values, when the archive carries them.
    #[serde(default)]
    passphrase: Option<String>,
}

/// Where an archive goes.
enum Target {
    /// Into a workspace that is made for it.
    New { slug: Option<String>, name: Option<String> },
    /// Into a workspace that is there.
    Existing(String),
}

/// What happens, or would happen, to one thing an archive brings.
#[derive(Serialize, Default)]
struct Part {
    /// What it is called: a source's or a webhook's name, an account, a secret's full name.
    name: String,
    /// The archive's file it is in, when it has one of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    /// For a webhook: the slug of the runbook it starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    runbook: Option<String>,
    /// For a member: the role the archive gives.
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<Role>,
    /// `create`, `update`, `unchanged` or `refuse`; for a member `add`, `change`,
    /// `unchanged` or `skip`; for a secret also `fill`; for a shared secret `missing`.
    action: &'static str,
    /// For a secret: it is, or will be, a name without a value.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    needs_value: bool,
    /// Why it is refused. One of these anywhere, and nothing is imported.
    problems: Vec<String>,
    /// Things worth knowing that aren't problems.
    notes: Vec<String>,
    /// For an update: what changes in its file, as a unified diff.
    #[serde(skip_serializing_if = "Option::is_none")]
    diff: Option<String>,
    /// For a webhook this import made: the end of its address, shown this once.
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    /// And its signing secret, when it checks signatures: shown this once.
    #[serde(skip_serializing_if = "Option::is_none")]
    signing_secret: Option<String>,
}

impl Part {
    fn named(name: &str) -> Part {
        Part { name: name.to_string(), action: "refuse", ..Part::default() }
    }

    fn refuse(mut self, why: impl Into<String>) -> Part {
        self.action = "refuse";
        self.problems.push(why.into());
        self
    }
}

/// What an archive says about itself.
#[derive(Serialize)]
struct ArchiveInfo {
    /// The id and name of the workspace it was made from.
    workspace: String,
    name: String,
    /// The OpSkills version that wrote it.
    version: String,
    exported_at: String,
    contains: Contains,
    /// Whether it carries the vault's values, and whether the passphrase given opened them.
    secret_values: bool,
    secret_values_opened: bool,
}

#[derive(Serialize)]
struct WorkspacePart {
    slug: String,
    name: String,
    /// `create`, `update` (its tag rules or run history settings change), `unchanged` or `refuse`.
    action: &'static str,
    problems: Vec<String>,
    notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diff: Option<String>,
}

#[derive(Serialize)]
struct ArchiveReport {
    check: bool,
    /// Whether the archive went in. Never with `check`, and never when anything is refused.
    applied: bool,
    archive: ArchiveInfo,
    workspace: WorkspacePart,
    runbooks: Report,
    inventory_sources: Vec<Part>,
    webhooks: Vec<Part>,
    members: Vec<Part>,
    secrets: Vec<Part>,
    /// Shared secrets the workspace uses that this server doesn't have for it.
    shared_secrets: Vec<Part>,
    /// Plugin connections, known by their name.
    connections: Vec<Part>,
    /// How many things have a problem.
    refused: usize,
}

/// A secret on its way into the vault.
struct SecretPlan {
    part: Part,
    meta: Option<Secret>,
    value: Option<String>,
}

struct SourcePlan {
    part: Part,
    built: Option<InventorySource>,
    existed: bool,
}

struct ConnectionPlan {
    part: Part,
    built: Option<Connection>,
    /// The secrets it names.
    secrets: Vec<String>,
}

struct WebhookPlan {
    part: Part,
    /// The runbook it starts: its id and its name.
    runbook: Option<(String, String)>,
    doc: Option<WebhookDoc>,
    /// The webhook it changes: its id, and whether it checks signatures now.
    existing: Option<(String, bool)>,
}

struct MemberPlan {
    part: Part,
    was: Option<Role>,
}

/// A 400 from a check that an import reports as a problem of one thing, not of the request.
fn as_problem(e: ApiError) -> ApiResult<String> {
    if matches!(e.status, StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::CONFLICT) { Ok(e.detail) } else { Err(e) }
}

fn text_of(files: &BTreeMap<String, Vec<u8>>, name: &str) -> Option<String> {
    files.get(name).map(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

/// The archive and its passphrase from a request: the file as it is, or JSON with both.
fn read_body(headers: &HeaderMap, body: &[u8]) -> ApiResult<(Vec<u8>, Option<String>)> {
    let is_json = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("application/json"));
    let (bytes, passphrase) = if is_json {
        let input: ImportBody = serde_json::from_slice(body).map_err(|e| bad(format!("Invalid import: {e}")))?;
        // Base64 often comes wrapped into lines.
        let packed: String = input.archive.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = base64::engine::general_purpose::STANDARD.decode(packed).map_err(|_| bad("The archive in the JSON body must be the .tar.gz file as base64.".into()))?;
        (bytes, input.passphrase.filter(|p| !p.is_empty()))
    } else {
        (body.to_vec(), None)
    };
    if bytes.is_empty() {
        return Err(bad("Send a workspace archive: the .tar.gz file as the body, or as base64 in JSON with its passphrase.".into()));
    }
    if bytes.len() > archive::MAX_PACKED {
        return Err(bad(format!("An archive can be at most {} MB.", archive::MAX_PACKED / 1024 / 1024)));
    }
    Ok((bytes, passphrase))
}

async fn import_into(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Path(slug): Path<String>, Query(q): Query<ImportQuery>, headers: HeaderMap, body: axum::body::Bytes) -> ApiResult<Response> {
    let (bytes, passphrase) = read_body(&headers, &body)?;
    blocking(move || import_archive(&st, &user, Target::Existing(slug), &bytes, passphrase.as_deref(), &q)).await
}

async fn import_new(State(st): State<Arc<AppState>>, Extension(user): Extension<CurrentUser>, Query(mut q): Query<ImportQuery>, headers: HeaderMap, body: axum::body::Bytes) -> ApiResult<Response> {
    let (bytes, passphrase) = read_body(&headers, &body)?;
    let target = Target::New { slug: q.slug.take().filter(|s| !s.trim().is_empty()), name: q.name.take().filter(|n| !n.trim().is_empty()) };
    blocking(move || import_archive(&st, &user, target, &bytes, passphrase.as_deref(), &q)).await
}

/// Take an archive in: read it, work out what each thing in it comes to, and unless this
/// is a check or something is refused, save all of it together.
fn import_archive(st: &AppState, user: &CurrentUser, target: Target, bytes: &[u8], passphrase: Option<&str>, q: &ImportQuery) -> ApiResult<Response> {
    let by = By::user(user);
    let now = now_ms();
    let files = archive::unpack(bytes).map_err(bad)?;
    let manifest = workspace_file::read_manifest(&text_of(&files, archive::MANIFEST).unwrap_or_default()).map_err(|why| bad(format!("manifest.yaml: {why}")))?;

    // The workspace: a new one, or the one that takes the archive's settings.
    let mut ws_problems: Vec<String> = Vec::new();
    let doc = match text_of(&files, WORKSPACE_FILE).map(|t| workspace_file::read_workspace(&t)) {
        Some(Ok(doc)) => Some(doc),
        Some(Err(why)) => {
            ws_problems.push(format!("workspace.yaml: {why}"));
            None
        }
        None => None,
    };
    let mut tag_rules = doc.as_ref().map(|d| d.tag_rules.clone()).unwrap_or_default();
    if let Err(why) = validate_tag_rules(&mut tag_rules) {
        ws_problems.push(why);
    }
    let retention = doc.as_ref().and_then(|d| d.retention);
    if let Some(Err(why)) = retention.map(|r| r.validate()) {
        ws_problems.push(why);
    }
    let (slug, existing, new_ws) = match &target {
        Target::Existing(slug) => (slug.clone(), Some(st.store.workspace(slug)?.ok_or_else(no_workspace)?), None),
        Target::New { slug, name } => {
            let wanted = slug.clone().or_else(|| doc.as_ref().map(|d| d.slug.clone())).unwrap_or_else(|| manifest.workspace.clone());
            let slug = validate_slug(&wanted).map_err(|why| bad(format!("{why} Give the new workspace's id with ?slug=.")))?;
            if st.store.workspace(&slug)?.is_some() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    format!("There is already a workspace {slug:?}. Give the new one another id with ?slug=, or import into that workspace: POST /api/v1/workspaces/{slug}/import."),
                ));
            }
            let wanted = name.clone().or_else(|| doc.as_ref().map(|d| d.name.clone())).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| if manifest.name.trim().is_empty() { slug.clone() } else { manifest.name.clone() });
            let name = validate_workspace_name(&wanted).unwrap_or_else(|why| {
                ws_problems.push(why);
                wanted.clone()
            });
            let description = validate_workspace_description(doc.as_ref().map(|d| d.description.as_str()).unwrap_or_default()).unwrap_or_else(|why| {
                ws_problems.push(why);
                String::new()
            });
            let ws = Workspace { slug: slug.clone(), name, description, created_at: now, tag_rules: tag_rules.clone(), retention, run_on_server: false };
            (slug, None, Some(ws))
        }
    };
    let mut workspace = WorkspacePart { slug: slug.clone(), name: existing.as_ref().or(new_ws.as_ref()).map(|w| w.name.clone()).unwrap_or_default(), action: "refuse", problems: ws_problems, notes: vec![], diff: None };
    let mut settings_change = false;
    if workspace.problems.is_empty() {
        match (&existing, &doc) {
            (None, _) => workspace.action = "create",
            // An archive without its settings file leaves the workspace's as they are.
            (Some(_), None) => workspace.action = "unchanged",
            (Some(old), Some(_)) => {
                let after = Workspace { tag_rules: tag_rules.clone(), retention, ..old.clone() };
                let diff = runbook_file::diff(&workspace_file::workspace_settings(old), &workspace_file::workspace_settings(&after));
                settings_change = !diff.is_empty();
                workspace.action = if settings_change { "update" } else { "unchanged" };
                workspace.diff = Some(diff).filter(|d| !d.is_empty());
            }
        }
    }

    // The vault: names the archive brings, and their values when a passphrase opens them.
    let mut secrets: Vec<SecretPlan> = Vec::new();
    let sealed = text_of(&files, SECRET_VALUES_FILE);
    let values: Option<BTreeMap<String, String>> = match (&sealed, passphrase) {
        (Some(file), Some(passphrase)) => Some(archive::open_secret_values(passphrase, file).map_err(|e| match e {
            NotOpened::WrongPassphrase => bad("The passphrase doesn't open this archive's secrets. Check it, or leave it out to bring only their names.".into()),
            NotOpened::Unreadable(why) => bad(why),
        })?),
        _ => None,
    };
    let listed = match text_of(&files, SECRETS_FILE).map(|t| workspace_file::read_secrets(&t)) {
        Some(Ok(doc)) => doc,
        Some(Err(why)) => {
            secrets.push(SecretPlan { part: Part { file: Some(SECRETS_FILE.into()), ..Part::named(SECRETS_FILE) }.refuse(why), meta: None, value: None });
            Default::default()
        }
        None => Default::default(),
    };
    // A value whose name the list leaves out is still a secret the archive brings.
    let mut wanted: Vec<(String, Option<String>, String)> = listed.secrets.iter().map(|s| (s.name.trim().to_string(), s.kind.clone(), s.description.trim().to_string())).collect();
    for name in values.iter().flat_map(|v| v.keys()) {
        if !wanted.iter().any(|(n, ..)| n == name) {
            wanted.push((name.clone(), None, String::new()));
        }
    }
    let vault = st.store.secrets(&slug)?;
    for (i, (name, kind, description)) in wanted.iter().enumerate() {
        let mut part = Part::named(name);
        let kind = kind.clone().unwrap_or_else(|| "other".into());
        let checks = [validate_workspace_secret_path(name), validate_secret_kind(&kind), validate_secret_description(description)];
        part.problems.extend(checks.into_iter().filter_map(Result::err));
        if wanted[..i].iter().any(|(n, ..)| n == name) {
            part.problems.push(format!("The archive lists {name} twice."));
        }
        let value = values.as_ref().and_then(|v| v.get(name)).cloned();
        if let Some(Err(why)) = value.as_deref().map(validate_secret_value) {
            part.problems.push(format!("{name}: {why}"));
        }
        if !part.problems.is_empty() {
            secrets.push(SecretPlan { part, meta: None, value: None });
            continue;
        }
        let stored = vault.iter().find(|s| &s.name == name);
        let plan = match (stored, value) {
            (None, value) => {
                part.action = "create";
                part.needs_value = value.is_none();
                if value.is_none() {
                    part.notes.push("It arrives as a name without a value. Whatever uses it fails, saying so, until it is given one in the vault.".into());
                }
                SecretPlan { part, meta: Some(Secret { name: name.clone(), workspace: slug.clone(), kind, description: description.clone(), created_at: now, updated_at: now, updated_by: Some(user.user.clone()), needs_value: value.is_none() }), value }
            }
            (Some(old), Some(value)) if old.needs_value => {
                part.action = "fill";
                SecretPlan { part, meta: Some(Secret { updated_at: now, updated_by: Some(user.user.clone()), needs_value: false, ..old.clone() }), value: Some(value) }
            }
            (Some(old), value) => {
                part.action = "unchanged";
                part.needs_value = old.needs_value;
                // A secret that has a value keeps it: an archive never replaces one.
                if value.is_some() {
                    part.notes.push("It is in the vault already and keeps the value it has.".into());
                } else if old.needs_value {
                    part.notes.push("It still has no value.".into());
                }
                SecretPlan { part, meta: None, value: None }
            }
        };
        secrets.push(plan);
    }
    // The vault as it will be: what a runbook or source of the archive may name.
    let mut vault_after: Vec<String> = vault.iter().map(|s| s.name.clone()).collect();
    vault_after.extend(secrets.iter().filter(|s| s.part.action == "create").map(|s| s.part.name.clone()));
    let given = Given { secrets: &vault_after, any_shared: true, connections: None };

    // Plugin connections: known by their name. They come before the sources and runbooks
    // that use them.
    let stored_connections = st.store.connections(&slug)?;
    let mut connections: Vec<ConnectionPlan> = Vec::new();
    let connection_docs = match text_of(&files, CONNECTIONS_FILE).map(|t| workspace_file::read_connections(&t)) {
        Some(Ok(docs)) => docs,
        Some(Err(why)) => {
            connections.push(ConnectionPlan { part: Part { file: Some(CONNECTIONS_FILE.into()), ..Part::named(CONNECTIONS_FILE) }.refuse(why), built: None, secrets: vec![] });
            vec![]
        }
        None => vec![],
    };
    let installed = crate::plugins::installed(st)?;
    for mut doc in connection_docs {
        let unbuilt = |part: Part| ConnectionPlan { part, built: None, secrets: vec![] };
        let part = Part::named(doc.name.trim());
        let name = match validate_connection_name(&doc.name) {
            Ok(name) => name,
            Err(why) => {
                connections.push(unbuilt(part.refuse(why)));
                continue;
            }
        };
        if connections.iter().any(|c| c.part.name == name) {
            connections.push(unbuilt(part.refuse(format!("The archive lists the connection {name} twice."))));
            continue;
        }
        let mut part = part;
        let description = validate_connection_description(&doc.description).unwrap_or_else(|why| {
            part.problems.push(why);
            String::new()
        });
        let plugin = doc.plugin.trim().to_string();
        let old = stored_connections.iter().find(|c| c.name == name);
        let mut refs: Vec<String> = Vec::new();
        if let Some(old) = old.filter(|o| o.plugin != plugin) {
            part.problems.push(format!("This workspace has a connection called {name} for {}, not for {plugin}.", old.plugin));
        } else {
            match installed.iter().find(|p| p.manifest.name == plugin) {
                None => part.problems.push(format!("The plugin {plugin} isn't installed here. A server admin can install it in Settings > Plugins.")),
                Some(p) => match &p.manifest.connection {
                    None => part.problems.push(format!("{} {} here has no connections.", p.manifest.title, p.manifest.version)),
                    Some(spec) => {
                        if let Err(why) = spec.check_settings(&p.manifest.title, &mut doc.settings) {
                            part.problems.push(why);
                        }
                        refs = spec.secret_settings(&doc.settings).into_iter().map(|(_, r)| r.to_string()).collect();
                        for reference in refs.iter().filter(|r| !given.covers(r)) {
                            if let Err(why) = crate::secret_refs::check(&st.store, &slug, reference)? {
                                part.problems.push(why);
                            }
                        }
                    }
                },
            }
        }
        if !part.problems.is_empty() {
            part.action = "refuse";
            connections.push(unbuilt(part));
            continue;
        }
        let built = Connection {
            workspace: slug.clone(),
            name,
            plugin,
            description,
            settings: doc.settings,
            default: doc.default,
            created_at: old.map_or(now, |o| o.created_at),
            updated_at: now,
            updated_by: Some(user.user.clone()),
        };
        // An archive can make a connection the default; it can't take the mark away.
        let after = |o: &Connection| Connection { default: o.default || built.default, ..built.clone() };
        match old {
            Some(o) if o.settings == built.settings && o.description == built.description && (o.default || !built.default) => {
                part.action = "unchanged";
                connections.push(ConnectionPlan { part, built: None, secrets: refs });
            }
            Some(o) => {
                part.action = "update";
                part.diff = Some(runbook_file::diff(&crate::yaml::write(&workspace_file::connection(o)), &crate::yaml::write(&workspace_file::connection(&after(o))))).filter(|d| !d.is_empty());
                connections.push(ConnectionPlan { part, built: Some(built), secrets: refs });
            }
            None => {
                part.action = "create";
                connections.push(ConnectionPlan { part, built: Some(built), secrets: refs });
            }
        }
    }
    let mut room = MAX_CONNECTIONS.saturating_sub(stored_connections.len());
    for c in connections.iter_mut().filter(|c| c.part.action == "create") {
        if room == 0 {
            c.part.action = "refuse";
            c.part.problems.push(format!("A workspace can have at most {MAX_CONNECTIONS} connections."));
            c.built = None;
        } else {
            room -= 1;
        }
    }
    // The connections as they will be: what the sources and runbooks may use.
    let mut connections_after = stored_connections.clone();
    for c in connections.iter().filter_map(|c| c.built.clone()) {
        crate::model::place(&mut connections_after, c);
    }
    let given = Given { secrets: &vault_after, any_shared: true, connections: Some(&connections_after) };

    // Inventory sources: each file a source, known by its name.
    let stored_sources: Vec<InventorySource> = st.store.inventory_sources()?.into_iter().filter(|s| s.workspace == slug).collect();
    let mut sources: Vec<SourcePlan> = Vec::new();
    for (file, bytes) in files.iter().filter(|(k, _)| k.starts_with(INVENTORY_FOLDER) && (k.ends_with(".yaml") || k.ends_with(".yml"))) {
        let unbuilt = |part: Part| SourcePlan { part, built: None, existed: false };
        let mut part = Part { file: Some(file.clone()), ..Part::named(file) };
        let mut input = match workspace_file::read_source(&String::from_utf8_lossy(bytes)) {
            Ok(input) => input,
            Err(why) => {
                sources.push(unbuilt(part.refuse(why)));
                continue;
            }
        };
        let name = match validate_source_name(&input.name) {
            Ok(name) => name,
            Err(why) => {
                sources.push(unbuilt(part.refuse(why)));
                continue;
            }
        };
        part.name = name.clone();
        if sources.iter().any(|s| s.part.name.eq_ignore_ascii_case(&name)) {
            sources.push(unbuilt(part.refuse(format!("Another of the archive's sources is called {name} too."))));
            continue;
        }
        let old = stored_sources.iter().find(|s| s.name.eq_ignore_ascii_case(&name));
        if let Err(why) = input.kind.validate() {
            part.problems.push(why);
        }
        if let Some(Err(why)) = input.ssh.as_mut().map(|s| s.validate()) {
            part.problems.push(why);
        }
        let interval = validate_interval(input.interval_seconds.unwrap_or(DEFAULT_INTERVAL)).unwrap_or_else(|why| {
            part.problems.push(why);
            DEFAULT_INTERVAL
        });
        if part.problems.is_empty() {
            // Whether the plugin is here, and whether the secrets are.
            let checks = [check_plugin(st, &slug, &mut input.kind, &given), check_secrets(st, &slug, &input.kind, input.ssh.as_ref(), &given)];
            for check in checks {
                if let Err(e) = check {
                    let why = as_problem(e)?;
                    if !part.problems.contains(&why) {
                        part.problems.push(why);
                    }
                }
            }
        }
        if !part.problems.is_empty() {
            sources.push(unbuilt(part));
            continue;
        }
        let built = InventorySource {
            id: old.map_or_else(|| uuid::Uuid::now_v7().to_string(), |o| o.id.clone()),
            workspace: slug.clone(),
            name,
            kind: input.kind,
            interval_seconds: interval,
            enabled: input.enabled.unwrap_or(true),
            created_at: old.map_or(now, |o| o.created_at),
            updated_at: now,
            updated_by: Some(user.user.clone()),
            ssh: input.ssh,
        };
        let diff = old.map(|old| runbook_file::diff(&workspace_file::source(old), &workspace_file::source(&built)));
        if diff.as_deref() == Some("") {
            part.action = "unchanged";
            sources.push(SourcePlan { part, built: None, existed: true });
            continue;
        }
        // A program runs on the server: setting one up, or changing one, is a server
        // admin's to do. One that is there and stays as it is, anyone may leave alone.
        let not_allowed = [Some(&built.kind), old.map(|o| &o.kind)].into_iter().flatten().find_map(|kind| check_program(user, kind).err());
        if let Some(e) = not_allowed {
            sources.push(unbuilt(part.refuse(as_problem(e)?)));
            continue;
        }
        part.action = if old.is_some() { "update" } else { "create" };
        part.diff = diff;
        sources.push(SourcePlan { part, built: Some(built), existed: old.is_some() });
    }
    let mut room = MAX_SOURCES.saturating_sub(stored_sources.len());
    for s in sources.iter_mut().filter(|s| s.part.action == "create") {
        if room == 0 {
            s.part.action = "refuse";
            s.part.problems.push(format!("A workspace can have at most {MAX_SOURCES} inventory sources."));
            s.built = None;
        } else {
            room -= 1;
        }
    }

    // Runbooks: the same files, and the same working out, as an import of runbook files.
    let runbook_files: Vec<ImportFile> = files
        .iter()
        .filter(|(k, _)| k.starts_with(RUNBOOKS_FOLDER) && (k.ends_with(".yaml") || k.ends_with(".yml")))
        .map(|(k, v)| ImportFile { name: k.clone(), content: String::from_utf8_lossy(v).into_owned() })
        .collect();
    let options = ImportOptions { check: q.check, enable_schedules: q.enable_schedules, git: None, archive: Some(ArchiveImport { secrets: vault_after.clone(), connections: connections_after.clone() }) };
    let mut planned = plan_files(st, &slug, runbook_files, &options)?;

    // Inbound webhooks: known by their runbook and their name.
    let mut webhooks: Vec<WebhookPlan> = Vec::new();
    let hook_docs = match text_of(&files, WEBHOOKS_FILE).map(|t| workspace_file::read_webhooks(&t)) {
        Some(Ok(docs)) => docs,
        Some(Err(why)) => {
            webhooks.push(WebhookPlan { part: Part { file: Some(WEBHOOKS_FILE.into()), ..Part::named(WEBHOOKS_FILE) }.refuse(why), runbook: None, doc: None, existing: None });
            vec![]
        }
        None => vec![],
    };
    let mut made: BTreeMap<String, usize> = BTreeMap::new();
    for mut doc in hook_docs {
        doc.name = doc.name.trim().to_string();
        doc.runbook = doc.runbook.trim().to_string();
        let mut part = Part { runbook: Some(doc.runbook.clone()), ..Part::named(&doc.name) };
        let unplanned = |part: Part| WebhookPlan { part, runbook: None, doc: None, existing: None };
        if doc.name.is_empty() || doc.name.chars().count() > 60 {
            webhooks.push(unplanned(part.refuse("A webhook's name is 1 to 60 characters, like \"GitHub push\".")));
            continue;
        }
        if webhooks.iter().any(|w| w.part.runbook.as_deref() == Some(&doc.runbook) && w.part.name.eq_ignore_ascii_case(&doc.name)) {
            webhooks.push(unplanned(part.refuse(format!("The archive has two webhooks called {} for the runbook {}.", doc.name, doc.runbook))));
            continue;
        }
        let Some(rb) = planned.runbook(&doc.runbook) else {
            webhooks.push(unplanned(part.refuse(format!("Its runbook {} is neither in this workspace nor among the archive's runbooks that can come in.", doc.runbook))));
            continue;
        };
        if let Err(why) = validate_hook_inputs(&doc.inputs, &rb.inputs) {
            webhooks.push(unplanned(part.refuse(why)));
            continue;
        }
        let stored = if st.store.runbook(&rb.id)?.is_some() { st.store.webhooks_of(&rb.id)? } else { vec![] };
        let runbook = Some((rb.id.clone(), rb.name.clone()));
        match stored.iter().find(|h| h.name.eq_ignore_ascii_case(&doc.name)) {
            Some(old) => {
                let same = old.enabled == doc.enabled && old.inputs == doc.inputs && old.signed == doc.signed;
                part.action = if same { "unchanged" } else { "update" };
                if !same {
                    part.diff = Some(runbook_file::diff(&crate::yaml::write(&workspace_file::webhook(&doc.runbook, old)), &crate::yaml::write(&workspace_file::webhook(&doc.runbook, &Webhook { enabled: doc.enabled, inputs: doc.inputs.clone(), signed: doc.signed, ..old.clone() }))));
                    part.notes.push("It keeps its address.".into());
                    if doc.signed && !old.signed {
                        part.notes.push("It starts checking signatures: its signing secret is shown once, when the import is done.".into());
                    }
                }
                webhooks.push(WebhookPlan { part, runbook, doc: (!same).then_some(doc), existing: Some((old.id.clone(), old.signed)) });
            }
            None => {
                let count = made.entry(rb.id.clone()).or_insert(stored.len());
                if *count >= MAX_WEBHOOKS {
                    webhooks.push(unplanned(part.refuse(format!("A runbook can have at most {MAX_WEBHOOKS} webhooks."))));
                    continue;
                }
                *count += 1;
                part.action = "create";
                part.notes.push(if doc.signed { "It gets a new address and a new signing secret, both shown once, when the import is done." } else { "It gets a new address, shown once, when the import is done." }.into());
                webhooks.push(WebhookPlan { part, runbook, doc: Some(doc), existing: None });
            }
        }
    }

    // Members: accounts that are on this server get their role; the others are named.
    let mut members: Vec<MemberPlan> = Vec::new();
    let member_docs = match text_of(&files, MEMBERS_FILE).map(|t| workspace_file::read_members(&t)) {
        Some(Ok(docs)) => docs,
        Some(Err(why)) => {
            members.push(MemberPlan { part: Part { file: Some(MEMBERS_FILE.into()), ..Part::named(MEMBERS_FILE) }.refuse(why), was: None });
            vec![]
        }
        None => vec![],
    };
    let accounts = st.store.users()?;
    for doc in member_docs {
        let name = doc.name.trim().to_lowercase();
        let mut part = Part { role: Some(doc.role), action: "skip", ..Part::named(&name) };
        if members.iter().any(|m| m.part.name == name) {
            members.push(MemberPlan { part: part.refuse(format!("The archive lists {name} twice.")), was: None });
            continue;
        }
        let account = accounts.iter().find(|u| u.name == name);
        let was = account.and_then(|u| u.workspaces.get(&slug).copied());
        if q.members == Some(false) {
            part.notes.push("Members are left out of this import.".into());
        } else if user.token.is_some() {
            part.notes.push("API tokens can't manage workspace members. An Admin adds them, signed in to the web app.".into());
        } else if account.is_none() {
            part.notes.push(format!("There is no account called {name} on this server. A server admin creates accounts; then add {name} under Settings > Members."));
        } else if name == user.user {
            part.notes.push("This is you. An import doesn't change your own membership.".into());
        } else {
            part.action = match was {
                None => "add",
                Some(role) if role == doc.role => "unchanged",
                Some(role) => {
                    part.notes.push(format!("{} here now.", role.label()));
                    "change"
                }
            };
        }
        members.push(MemberPlan { part, was });
    }

    // Shared secrets are a server's own. The ones this workspace uses and can't get here
    // are named; what uses them fails, saying so, until a server admin shares them.
    let mut shared_refs: Vec<String> = listed.shared.iter().map(|s| s.trim().to_string()).collect();
    shared_refs.extend(planned.save().iter().flat_map(|r| r.secret_paths()));
    for s in sources.iter().filter_map(|s| s.built.as_ref()) {
        shared_refs.extend(secret_refs(&s.kind, s.ssh.as_ref()));
        shared_refs.extend(plugin_secret_refs(st, &s.kind)?);
    }
    shared_refs.extend(connections.iter().flat_map(|c| c.secrets.iter().cloned()));
    shared_refs.retain(|r| r.starts_with(SHARED_PREFIX));
    shared_refs.sort();
    shared_refs.dedup();
    let mut shared_secrets: Vec<Part> = Vec::new();
    for reference in shared_refs {
        if let Err(why) = crate::secret_refs::check(&st.store, &slug, &reference)? {
            shared_secrets.push(Part { action: "missing", notes: vec![format!("{why} Until then, whatever uses it fails, saying so.")], ..Part::named(&reference) });
        }
    }

    let refused = usize::from(workspace.action == "refuse")
        + planned.report.refused
        + [
            secrets.iter().map(|s| &s.part).collect::<Vec<_>>(),
            connections.iter().map(|c| &c.part).collect(),
            sources.iter().map(|s| &s.part).collect(),
            webhooks.iter().map(|w| &w.part).collect(),
            members.iter().map(|m| &m.part).collect(),
        ]
            .concat()
            .iter()
            .filter(|p| p.action == "refuse")
            .count();
    let info = ArchiveInfo {
        workspace: manifest.workspace.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        exported_at: manifest.exported_at.clone(),
        contains: manifest.contains,
        secret_values: sealed.is_some(),
        secret_values_opened: values.is_some(),
    };

    let mut applied = false;
    if !q.check && refused == 0 {
        // Seal what goes into the vault, and make the new webhooks' addresses.
        let mut new_secrets: Vec<StoredSecret> = Vec::new();
        for s in &secrets {
            let Some(meta) = &s.meta else { continue };
            let (nonce, ciphertext) = match &s.value {
                Some(value) => {
                    let sealed = st.vault.seal(&secret_binding(&slug, &meta.name), value.as_bytes())?;
                    (sealed.nonce, sealed.ciphertext)
                }
                None => (String::new(), String::new()),
            };
            new_secrets.push(StoredSecret { meta: meta.clone(), nonce, ciphertext });
        }
        let seal_signing = |hook_id: &str| -> ApiResult<(String, Sealed)> {
            let secret = hex::encode(crate::firststart::random_bytes::<32>());
            let sealed = st.vault.seal(&format!("webhook:{hook_id}"), secret.as_bytes())?;
            Ok((secret, sealed))
        };
        let mut new_hooks: Vec<StoredWebhook> = Vec::new();
        let mut hook_changes: Vec<WebhookChange> = Vec::new();
        for w in webhooks.iter_mut() {
            let (Some(doc), Some((runbook_id, _))) = (&w.doc, &w.runbook) else { continue };
            match &w.existing {
                None => {
                    let (id, secret, token) = crate::auth::new_webhook_token();
                    let mut stored = StoredWebhook {
                        hook: Webhook { id: id.clone(), runbook_id: runbook_id.clone(), name: doc.name.clone(), enabled: doc.enabled, inputs: doc.inputs.clone(), signed: doc.signed, created_at: now, deliveries: vec![] },
                        token_hash: crate::auth::token_hash(&secret),
                        signing_nonce: None,
                        signing_ciphertext: None,
                    };
                    if doc.signed {
                        let (signing, sealed) = seal_signing(&id)?;
                        stored.signing_nonce = Some(sealed.nonce);
                        stored.signing_ciphertext = Some(sealed.ciphertext);
                        w.part.signing_secret = Some(signing);
                    }
                    w.part.token = Some(token);
                    // What was to come is here now: the answer holds the address itself.
                    w.part.notes.clear();
                    w.existing = Some((id, doc.signed));
                    new_hooks.push(stored);
                }
                Some((id, was_signed)) => {
                    let mut signing = None;
                    if doc.signed && !was_signed {
                        let (secret, sealed) = seal_signing(id)?;
                        w.part.signing_secret = Some(secret);
                        w.part.notes.retain(|note| !note.starts_with("It starts checking signatures"));
                        signing = Some((sealed.nonce, sealed.ciphertext));
                    }
                    hook_changes.push(WebhookChange { id: id.clone(), enabled: doc.enabled, inputs: doc.inputs.clone(), signed: doc.signed, signing });
                }
            }
        }
        let new_sources: Vec<InventorySource> = sources.iter().filter_map(|s| s.built.clone()).collect();
        let new_connections: Vec<Connection> = connections.iter().filter_map(|c| c.built.clone()).collect();
        let new_members: Vec<(String, Role)> = members.iter().filter(|m| matches!(m.part.action, "add" | "change")).filter_map(|m| m.part.role.map(|role| (m.part.name.clone(), role))).collect();
        let change = ArchiveChange {
            workspace: match &new_ws {
                Some(ws) => ArchiveWorkspace::Create(ws),
                None if settings_change => ArchiveWorkspace::Settings { slug: &slug, tag_rules: &tag_rules, retention },
                None => ArchiveWorkspace::Keep { slug: &slug },
            },
            runbooks: &planned.save(),
            secrets: &new_secrets,
            sources: &new_sources,
            webhooks: &new_hooks,
            webhook_changes: &hook_changes,
            members: &new_members,
            connections: &new_connections,
        };
        if let Err(what) = st.store.apply_archive(&change)? {
            return Err(ApiError::new(StatusCode::CONFLICT, format!("{what} while this import ran. Nothing was imported; try again.")));
        }
        applied = true;

        // Who changed what, for the audit log: a row for each thing, and one for the archive.
        let ws_name = existing.as_ref().or(new_ws.as_ref()).map(|w| w.name.clone()).unwrap_or_default();
        let ws_target = || Some(AuditTarget::new("workspace", &slug, &ws_name));
        let from = format!("an archive of {} made by OpSkills {}", if manifest.workspace.is_empty() { "a workspace" } else { &manifest.workspace }, if manifest.version.is_empty() { "?" } else { &manifest.version });
        if new_ws.is_some() {
            tracing::info!(workspace = %slug, by = %user.user, "workspace created from an archive");
            audit::record(st, &by, Some(&slug), "workspace.create", ws_target(), Some(format!("from {from}")));
        } else if let Some(old) = existing.as_ref().filter(|_| settings_change) {
            if old.tag_rules != tag_rules {
                let detail = tag_rules.iter().map(|r| format!("{} -> {}", r.filter, r.tags.join(", "))).collect::<Vec<_>>().join("; ");
                audit::record(st, &by, Some(&slug), "workspace.tag_rules", ws_target(), Some(format!("{}, from a workspace archive", if detail.is_empty() { "no rules".into() } else { detail })));
            }
            if old.retention != retention {
                let detail = retention.map_or_else(|| "the server's default".to_string(), |r| r.describe());
                audit::record(st, &by, Some(&slug), "workspace.retention", ws_target(), Some(format!("{detail}, from a workspace archive")));
            }
        }
        for s in &secrets {
            let target = Some(AuditTarget::new("secret", &s.part.name, &s.part.name));
            match (s.part.action, s.part.needs_value) {
                ("create", true) => audit::record(st, &by, Some(&slug), "secret.create", target, Some("from a workspace archive, as a name that waits for its value".into())),
                ("create", false) => audit::record(st, &by, Some(&slug), "secret.create", target, Some("from a workspace archive, with its value".into())),
                ("fill", _) => audit::record(st, &by, Some(&slug), "secret.update", target, Some("given its value from a workspace archive".into())),
                _ => {}
            }
        }
        for c in connections.iter().filter_map(|c| c.built.as_ref().map(|b| (b, c.part.action))) {
            let (built, action) = c;
            let action = if action == "update" { "connection.update" } else { "connection.create" };
            audit::record(st, &by, Some(&slug), action, Some(AuditTarget::new("connection", &built.name, &built.name)), Some(format!("for {}, from a workspace archive", built.plugin)));
        }
        for s in &sources {
            let Some(src) = &s.built else { continue };
            let action = if s.existed { "inventory_source.update" } else { "inventory_source.create" };
            audit::record(st, &by, Some(&slug), action, Some(AuditTarget::new("inventory_source", &src.id, &src.name)), Some(format!("{}, from a workspace archive", src.kind.label())));
        }
        planned.saved(st, &slug, &by, &options)?;
        for w in &webhooks {
            let (Some((id, _)), Some((_, runbook)), true) = (&w.existing, &w.runbook, w.doc.is_some()) else { continue };
            let action = if w.part.action == "create" { "webhook.create" } else { "webhook.update" };
            audit::record(st, &by, Some(&slug), action, Some(AuditTarget::new("webhook", id, &w.part.name)), Some(format!("on runbook {runbook:?}, from a workspace archive")));
        }
        for m in &members {
            let Some(role) = m.part.role else { continue };
            let target = Some(AuditTarget::new("user", &m.part.name, &m.part.name));
            match (m.part.action, m.was) {
                ("add", _) => audit::record(st, &by, Some(&slug), "member.add", target, Some(format!("role {}, from a workspace archive", role.as_str()))),
                ("change", Some(old)) => audit::record(st, &by, Some(&slug), "member.role_change", target, Some(format!("role {} to {}, from a workspace archive", old.as_str(), role.as_str()))),
                _ => {}
            }
        }
        let count = |parts: Vec<&Part>, actions: &[&str]| parts.iter().filter(|p| actions.contains(&p.action)).count();
        let with_values = secrets.iter().filter(|s| s.value.is_some()).count();
        // Connections are named only when there are some, as most workspaces have none.
        let connections_said = if new_connections.is_empty() { String::new() } else { format!(", {}", counted(new_connections.len(), "connection", "connections")) };
        let summary = format!(
            "{from}: {}{connections_said}, {}, {}, {} ({with_values} with a value), {}",
            counted(planned.report.created + planned.report.updated, "runbook", "runbooks"),
            counted(count(sources.iter().map(|s| &s.part).collect(), &["create", "update"]), "inventory source", "inventory sources"),
            counted(count(webhooks.iter().map(|w| &w.part).collect(), &["create", "update"]), "webhook", "webhooks"),
            counted(count(secrets.iter().map(|s| &s.part).collect(), &["create", "fill"]), "secret", "secrets"),
            counted(count(members.iter().map(|m| &m.part).collect(), &["add", "change"]), "member", "members"),
        );
        tracing::info!(workspace = %slug, by = %user.user, new = new_ws.is_some(), "workspace archive imported");
        // An archive that found everything as it has it changed nothing, and the audit
        // log is about changes: a pipeline that imports on every push leaves no row.
        let changed = new_ws.is_some() || settings_change || !change.runbooks.is_empty() || !new_secrets.is_empty() || !new_sources.is_empty() || !new_hooks.is_empty() || !hook_changes.is_empty() || !new_members.is_empty() || !new_connections.is_empty();
        if changed {
            audit::record(st, &by, Some(&slug), "workspace.import", ws_target(), Some(summary));
        }
    }

    let report = ArchiveReport {
        check: q.check,
        applied,
        archive: info,
        workspace,
        runbooks: planned.finish(),
        inventory_sources: sources.into_iter().map(|s| s.part).collect(),
        webhooks: webhooks.into_iter().map(|w| w.part).collect(),
        members: members.into_iter().map(|m| m.part).collect(),
        secrets: secrets.into_iter().map(|s| s.part).collect(),
        shared_secrets,
        connections: connections.into_iter().map(|c| c.part).collect(),
        refused,
    };
    if !q.check && !applied {
        // The answer is an error, so a script stops; it still carries the whole report.
        let detail = format!(
            "Nothing was imported: {}. Fix {} and import again; an archive goes in whole or not at all.",
            if refused == 1 { "1 thing in the archive has a problem".to_string() } else { format!("{refused} things in the archive have problems") },
            if refused == 1 { "it" } else { "them" },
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
