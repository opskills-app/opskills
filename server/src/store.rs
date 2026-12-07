//! Persistent storage in a single redb file inside the data directory.
//!
//! Values are JSON documents. Run ids are UUID v7, so key order is creation order.
//!
//! The `meta` table records the schema version. Opening an older database migrates it,
//! after copying the file to a backup next to it; a newer one is refused.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::model::{default_workspace, free_slug, slug_from_name, ApiToken, AuditEvent, Connection, MAX_CONNECTIONS, DEFAULT_WORKSPACE, EnrollmentToken, FIRST_ADMIN, Host, LogLine, OutputStore, PurgeReport, Retention, RetentionDefault, Role, Run, RunHead, Runbook, InventorySource, PluginRecord, Secret, SharedSecret, SourceState, SshHostState, Status, StoredApiToken, StoredHost, StoredSecret, StoredSharedSecret, StoredUser, StoredWebhook, User, Webhook, Workspace, now_ms};

const RUNBOOKS: TableDefinition<&str, &str> = TableDefinition::new("runbooks");
const RUNS: TableDefinition<&str, &str> = TableDefinition::new("runs");
/// Key: "<run id>/<12-digit sequence number>".
const LOGS: TableDefinition<&str, &str> = TableDefinition::new("logs");
/// Key: "<workspace>/<secret name>". Value: metadata plus the AES-256-GCM ciphertext,
/// never plaintext.
const SECRETS: TableDefinition<&str, &str> = TableDefinition::new("secrets");
/// Key: host id. Value: host plus the hash of its agent secret.
const HOSTS: TableDefinition<&str, &str> = TableDefinition::new("hosts");
/// Key: SHA-256 of the enrollment token, hex.
const ENROLLMENT: TableDefinition<&str, &str> = TableDefinition::new("enrollment_tokens");
/// Key: SHA-256 of the session token, hex.
const SESSIONS: TableDefinition<&str, &str> = TableDefinition::new("sessions");
/// Key: API token id. Value: the token plus the SHA-256 of its secret.
const API_TOKENS: TableDefinition<&str, &str> = TableDefinition::new("api_tokens");
/// Key: a setting's name, like "email". Value: its JSON.
const SETTINGS: TableDefinition<&str, &str> = TableDefinition::new("settings");
/// Key: run id. Value: the notifications sent about the run and how each went.
const NOTICES: TableDefinition<&str, &str> = TableDefinition::new("notices");
/// Key: webhook id. Value: the webhook, its token hash and sealed signing secret.
const WEBHOOKS: TableDefinition<&str, &str> = TableDefinition::new("webhooks");
/// Key: "<runbook id>/<schedule id>". Value: when it last fired, and how that went.
const SCHEDULE_STATE: TableDefinition<&str, &str> = TableDefinition::new("schedule_state");
/// Key: user name. Value: the user and their password hash.
const USERS: TableDefinition<&str, &str> = TableDefinition::new("users");
/// Key: event id (UUID v7, time-ordered). Value: the audit event.
const AUDIT: TableDefinition<&str, &str> = TableDefinition::new("audit");
/// Key: workspace slug. Value: the workspace.
const WORKSPACES: TableDefinition<&str, &str> = TableDefinition::new("workspaces");
/// Key: a shared secret's full name. Value: its metadata, who it's shared with, and the
/// AES-256-GCM ciphertext.
const SHARED_SECRETS: TableDefinition<&str, &str> = TableDefinition::new("shared_secrets");
/// Key: inventory source id. Value: the source.
const INVENTORY_SOURCES: TableDefinition<&str, &str> = TableDefinition::new("inventory_sources");
/// Key: inventory source id. Value: what its last refreshes found.
const SOURCE_STATE: TableDefinition<&str, &str> = TableDefinition::new("source_state");
/// Key: host id (a source host). Value: its pinned SSH keys and last connection.
const SSH_HOSTS: TableDefinition<&str, &str> = TableDefinition::new("ssh_hosts");
/// Key: "schema_version". Value: the version number.
/// Plugin connections, by `<workspace>/<name>`.
const CONNECTIONS: TableDefinition<&str, &str> = TableDefinition::new("connections");
const META: TableDefinition<&str, &str> = TableDefinition::new("meta");

/// The schema this build writes. Each step in `MIGRATIONS` moves the database up by one.
pub const SCHEMA_VERSION: u64 = 24;

/// How much of the database redb keeps in memory. Its default is 1 GiB, which a small
/// server with a large history would grow into; this is plenty for what OpSkills reads
/// often (runbooks, hosts, recent runs), since ended runs' output lives in files.
const DATABASE_CACHE_BYTES: usize = 128 * 1024 * 1024;

fn open_database(path: &Path) -> std::result::Result<Database, redb::DatabaseError> {
    Database::builder().set_cache_size(DATABASE_CACHE_BYTES).create(path)
}

type Migration = fn(&redb::WriteTransaction, &Path) -> Result<()>;

/// `(version it produces, what it does, the change)`, in order.
const MIGRATIONS: &[(u64, &str, Migration)] =
    &[(1, "users and roles", migrate_users), (2, "workspaces", migrate_workspaces), (3, "vault folders and shared secrets", migrate_shared_secrets), (4, "inventory", migrate_inventory), (5, "hosts over SSH", migrate_ssh), (6, "output in files", migrate_output), (7, "approval steps", migrate_approvals), (8, "runbooks that can be turned off", migrate_runbook_switch), (9, "HTTP steps and step outputs", migrate_http_steps), (10, "run timeouts", migrate_run_timeouts), (11, "pausing new runs", migrate_pauses), (12, "a slug for every runbook", migrate_runbook_slugs), (13, "runbooks from Git", migrate_git_sync), (14, "workspace archives", migrate_archives), (15, "steps from plugins", migrate_plugin_steps), (16, "plugins on a host", migrate_plugin_hosts), (17, "conditions, ends and captures", migrate_flow), (18, "output views", migrate_output_views), (19, "host order, tiers and picks", migrate_host_order), (20, "SSH jump hosts", migrate_jump_hosts), (21, "file inputs", migrate_file_inputs), (22, "plugin connections", migrate_connections), (23, "notifications from plugins", migrate_plugin_notifications), (24, "runs kept off the server", migrate_server_runs)];

/// Version 1: users. The single admin of earlier versions becomes the user `admin`, with
/// the password in `admin.hash`.
fn migrate_users(w: &redb::WriteTransaction, data_dir: &Path) -> Result<()> {
    let mut users = w.open_table(USERS)?;
    if users.iter()?.next().is_some() {
        return Ok(());
    }
    let Ok(hash) = std::fs::read_to_string(data_dir.join("admin.hash")) else { return Ok(()) };
    // The shape version 1 wrote; version 2 turns `role` into workspace roles.
    let admin = serde_json::json!({
        "name": FIRST_ADMIN, "role": "admin", "created_at": now_ms(), "must_change_password": false,
        "last_sign_in_at": null, "password_changed_at": null, "password_hash": hash.trim(),
    });
    users.insert(FIRST_ADMIN, admin.to_string().as_str())?;
    Ok(())
}

/// Version 2: workspaces. Everything so far belongs to the workspace `default`: runbooks,
/// runs, hosts and enrollment tokens read their missing workspace as `default`; vault
/// secrets move to keys `default/<name>`. Admins become server admins, and every user
/// keeps their role in `default`.
fn migrate_workspaces(w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    let mut spaces = w.open_table(WORKSPACES)?;
    if spaces.get(DEFAULT_WORKSPACE)?.is_none() {
        let default = Workspace { slug: DEFAULT_WORKSPACE.into(), name: "Default".into(), description: String::new(), tag_rules: vec![], retention: None, created_at: now_ms(), run_on_server: true };
        spaces.insert(DEFAULT_WORKSPACE, serde_json::to_string(&default)?.as_str())?;
    }
    let mut users = w.open_table(USERS)?;
    let old: Vec<(String, String)> = users.iter()?.map(|r| r.map(|(k, v)| (k.value().to_string(), v.value().to_string()))).collect::<Result<_, _>>()?;
    for (name, json) in old {
        let mut v: serde_json::Value = serde_json::from_str(&json)?;
        let Some(role) = v.as_object_mut().and_then(|o| o.remove("role")) else { continue };
        v["admin"] = serde_json::Value::Bool(role == "admin");
        v["workspaces"] = serde_json::json!({ DEFAULT_WORKSPACE: role });
        users.insert(name.as_str(), v.to_string().as_str())?;
    }
    let mut secrets = w.open_table(SECRETS)?;
    let old: Vec<(String, String)> = secrets.iter()?.map(|r| r.map(|(k, v)| (k.value().to_string(), v.value().to_string()))).collect::<Result<_, _>>()?;
    for (name, json) in old {
        if name.contains('/') {
            continue;
        }
        let mut v: serde_json::Value = serde_json::from_str(&json)?;
        v["workspace"] = serde_json::Value::String(DEFAULT_WORKSPACE.into());
        secrets.remove(name.as_str())?;
        secrets.insert(secret_key(DEFAULT_WORKSPACE, &name).as_str(), v.to_string().as_str())?;
    }
    Ok(())
}

/// Version 3: vault folders and shared secrets. Existing secrets keep their names and
/// encryption; this adds the shared secrets table. The version still changes, so an
/// older server refuses the database instead of misreading names with folders.
fn migrate_shared_secrets(w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    w.open_table(SHARED_SECRETS)?;
    Ok(())
}

/// Version 4: inventory sources, host attributes and tag rules. New tables; hosts and
/// workspaces read their new fields as empty. The version changes so an older server,
/// which would drop host attributes when it saves a host, refuses the database.
fn migrate_inventory(w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    w.open_table(INVENTORY_SOURCES)?;
    w.open_table(SOURCE_STATE)?;
    Ok(())
}

/// Version 5: hosts over SSH. A new table for pinned host keys; sources read without SSH
/// settings. The version changes so an older server, which would drop a source's SSH
/// settings when it saves the source, refuses the database.
fn migrate_ssh(w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    w.open_table(SSH_HOSTS)?;
    Ok(())
}

/// Version 6: output in files. Each ended run's output moves from database rows to a
/// gzip file in the data folder. Runs still going (interrupted by the stop) keep theirs;
/// they're marked failed after opening and moved then. The version changes so an older
/// server, which would show no output for moved runs, refuses the database.
fn migrate_output(w: &redb::WriteTransaction, data_dir: &Path) -> Result<()> {
    let dir = data_dir.join(crate::output::DIR);
    let mut logs = w.open_table(LOGS)?;
    let mut runs = w.open_table(RUNS)?;
    let ids = run_ids_with_rows(&logs)?;
    let (mut moved, mut lines_moved) = (0usize, 0usize);
    for id in &ids {
        let Some(json) = runs.get(id.as_str())?.map(|v| v.value().to_string()) else { continue };
        let mut run: Run = serde_json::from_str(&json)?;
        if !run.status.is_finished() {
            continue;
        }
        let (start, end) = (format!("{id}/"), format!("{id}/~"));
        let mut lines = Vec::new();
        for item in logs.range(start.as_str()..end.as_str())? {
            if let Ok(l) = serde_json::from_str::<LogLine>(item?.1.value()) {
                lines.push(l);
            }
        }
        let bytes = crate::output::write_lines(&crate::output::path_for(&dir, id), &lines)?;
        logs.retain_in(start.as_str()..end.as_str(), |_, _| false)?;
        run.output_store = Some(OutputStore::File);
        run.output_bytes = Some(bytes);
        runs.insert(id.as_str(), serde_json::to_string(&run)?.as_str())?;
        moved += 1;
        lines_moved += lines.len();
        if moved % 1000 == 0 {
            tracing::info!(runs = moved, of = ids.len(), "moving output to files");
        }
    }
    tracing::info!(runs = moved, lines = lines_moved, dir = %dir.display(), "moved output out of the database");
    Ok(())
}

/// Version 7: approval steps. Nothing changes in the data: the version changes so an
/// older server, which would read an approval step as a step with no command and go on
/// without approval, refuses the database.
fn migrate_approvals(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 8: runbooks can be turned off, and can run one at a time. Nothing stored
/// changes, but older versions must refuse the database: they would ignore the switch
/// and start a runbook that was turned off, on its schedule.
fn migrate_runbook_switch(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 9: HTTP steps, and outputs handed from step to step. Nothing stored changes,
/// but older versions must refuse the database: they would read an HTTP step as a step
/// with an empty command and go on as if the request had been sent.
fn migrate_http_steps(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 10: a runbook can limit how long its runs take. Nothing stored changes, but
/// older versions must refuse the database: they would ignore the limit and let a run
/// that should have been stopped go on.
fn migrate_run_timeouts(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 11: new runs can be paused, and the pause is kept here. Nothing stored
/// changes, but older versions must refuse the database: they would ignore a pause and
/// start runs someone had stopped on purpose.
fn migrate_pauses(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 12: every runbook gets a slug, unique in its workspace, made from its name.
/// Where names collide, the runbook created first keeps the plain slug and the others
/// get `-2`, `-3` and so on. Nothing else in a runbook changes.
fn migrate_runbook_slugs(w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    let mut table = w.open_table(RUNBOOKS)?;
    let mut rows: Vec<(String, serde_json::Value)> = Vec::new();
    for item in table.iter()? {
        let (k, v) = item?;
        // A row that can't be read stays as it is; the server skips such rows too.
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(v.value()) {
            rows.push((k.value().to_string(), value));
        }
    }
    let text = |v: &serde_json::Value, key: &str| v.get(key).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    let workspace = |v: &serde_json::Value| Some(text(v, "workspace")).filter(|w| !w.is_empty()).unwrap_or_else(default_workspace);
    rows.sort_by_key(|(id, v)| (v.get("created_at").and_then(|x| x.as_u64()).unwrap_or(0), id.clone()));
    // Slugs already there (none, coming from an older version) are kept.
    let mut taken: std::collections::HashSet<(String, String)> = rows.iter().map(|(_, v)| (workspace(v), text(v, "slug"))).filter(|(_, slug)| !slug.is_empty()).collect();
    for (id, mut value) in rows {
        if !text(&value, "slug").is_empty() {
            continue;
        }
        let ws = workspace(&value);
        let slug = free_slug(&slug_from_name(&text(&value, "name")), |s| taken.contains(&(ws.clone(), s.to_string())));
        taken.insert((ws, slug.clone()));
        if let Some(map) = value.as_object_mut() {
            map.insert("slug".into(), serde_json::Value::String(slug));
            table.insert(id.as_str(), value.to_string().as_str())?;
        }
    }
    Ok(())
}

/// Version 13: a workspace's runbooks can come from a Git repository. Nothing stored
/// changes, but older versions must refuse the database: they would let a runbook that
/// is managed in Git be edited, and drop the mark that says where it comes from.
fn migrate_git_sync(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 14: workspace archives. A secret can now be a name that waits for its value
/// (it came with an archive that carried no values). Nothing stored changes, but older
/// versions must refuse the database: they would take such a secret for one that has a
/// value, and report a damaged vault when a run asked for it.
fn migrate_archives(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 15: a step can be one a plugin provides, and a plugin source can name which of
/// its plugin's inventory sources it is. Nothing stored changes, but older versions must
/// refuse the database: they don't know such a step and couldn't read its runbook.
fn migrate_plugin_steps(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 16: a plugin's step can name the host its program runs on. Nothing stored
/// changes, but older versions must refuse the database: they couldn't read a runbook
/// with such a step.
fn migrate_plugin_hosts(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Schema 17: steps can have conditions, end a run and capture outputs. Nothing stored
/// changes shape; the version keeps an older OpSkills, which would refuse a step with
/// those fields, from opening the database.
fn migrate_flow(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Schema 18: a step's output can be quiet, highlighted and shown as a table, JSON or
/// Markdown. Nothing stored changes shape; the version keeps an older OpSkills, which
/// would refuse a step with `output`, from opening the database.
fn migrate_output_views(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Schema 19: a rollout can order its hosts and run them in tiers, targets can pick some
/// hosts by chance, and a step can refresh the inventory. Nothing stored changes shape;
/// the version keeps an older OpSkills, which would refuse these fields, from opening
/// the database.
fn migrate_host_order(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Schema 20: a source's SSH settings can name a jump host. Nothing stored changes
/// shape; the version keeps an older OpSkills, which would refuse a source with one, from
/// opening the database.
fn migrate_jump_hosts(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Schema 21: a runbook's input can be a file. Nothing stored changes shape; the version
/// keeps an older OpSkills, which would refuse a runbook with one, from opening the
/// database.
fn migrate_file_inputs(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 22: plugin connections. A new table; steps and sources read without a
/// connection. The version changes so an older server, which would drop a step's or a
/// source's connection when it saves it, refuses the database.
fn migrate_connections(w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    w.open_table(CONNECTIONS)?;
    Ok(())
}

/// Version 23: notifications that plugins send. No data changes; the version changes so
/// an older server, which can't read a runbook with such a notification, refuses the
/// database instead.
fn migrate_plugin_notifications(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Version 24: workspaces that may not run on the server. No data changes (workspaces
/// from before may, as they could); the version changes so an older server, which
/// would ignore the setting and let such a workspace run on the server, refuses the
/// database instead.
fn migrate_server_runs(_w: &redb::WriteTransaction, _data_dir: &Path) -> Result<()> {
    Ok(())
}

/// Save runbooks and delete others (by id) in `w`. A slug must stay unique in its
/// workspace: when one of them would share its slug with another runbook, nothing is
/// written and the answer is that slug.
fn write_runbooks(w: &redb::WriteTransaction, runbooks: &[Runbook], delete: &[String]) -> Result<std::result::Result<(), String>> {
    let mut table = w.open_table(RUNBOOKS)?;
    // Who has which slug, once these are saved.
    let mut owner: std::collections::HashMap<(String, String), String> = std::collections::HashMap::new();
    for item in table.iter()? {
        let (_, v) = item?;
        if let Ok(rb) = serde_json::from_str::<Runbook>(v.value())
            && !runbooks.iter().any(|n| n.id == rb.id)
            && !delete.contains(&rb.id) {
                owner.insert((rb.workspace, rb.slug), rb.id);
            }
    }
    for rb in runbooks {
        if owner.insert((rb.workspace.clone(), rb.slug.clone()), rb.id.clone()).is_some() {
            return Ok(Err(rb.slug.clone()));
        }
    }
    for rb in runbooks {
        table.insert(rb.id.as_str(), serde_json::to_string(rb)?.as_str())?;
    }
    for id in delete {
        table.remove(id.as_str())?;
    }
    Ok(Ok(()))
}

/// What an archive does to the workspace it goes into.
pub enum ArchiveWorkspace<'a> {
    /// The archive makes the workspace: there must be none with its id yet.
    Create(&'a Workspace),
    /// The workspace is there, and takes the archive's tag rules and run history settings.
    Settings { slug: &'a str, tag_rules: &'a [crate::model::TagRule], retention: Option<Retention> },
    /// The workspace is there and stays as it is.
    Keep { slug: &'a str },
}

/// What an archive changes of an inbound webhook that is already there.
pub struct WebhookChange {
    pub id: String,
    pub enabled: bool,
    pub inputs: std::collections::BTreeMap<String, String>,
    pub signed: bool,
    /// The signing secret, sealed, when the change turns signing on.
    pub signing: Option<(String, String)>,
}

/// Everything one workspace archive brings, to be saved together or not at all.
pub struct ArchiveChange<'a> {
    pub workspace: ArchiveWorkspace<'a>,
    /// Runbooks that are new or changed.
    pub runbooks: &'a [Runbook],
    /// Secrets to add: with their value, or as a name that waits for one.
    pub secrets: &'a [StoredSecret],
    /// Inventory sources that are new or changed.
    pub sources: &'a [InventorySource],
    /// New inbound webhooks.
    pub webhooks: &'a [StoredWebhook],
    pub webhook_changes: &'a [WebhookChange],
    /// Accounts and the role each gets in the workspace.
    pub members: &'a [(String, Role)],
    /// Plugin connections that are new or changed.
    pub connections: &'a [Connection],
}

/// The ids of runs that have output rows, in order.
fn run_ids_with_rows(logs: &impl ReadableTable<&'static str, &'static str>) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut from = String::new();
    loop {
        let next = logs.range(from.as_str()..)?.next().transpose()?.map(|(k, _)| k.value().to_string());
        let Some(key) = next else { break };
        let id = key.split('/').next().unwrap_or("").to_string();
        // Jump past this run's rows: '~' sorts after every digit.
        from = format!("{id}/~");
        ids.push(id);
    }
    Ok(ids)
}

fn secret_key(workspace: &str, name: &str) -> String {
    format!("{workspace}/{name}")
}

/// The connections of `workspace` in `t`, by name.
fn connections_in(t: &impl ReadableTable<&'static str, &'static str>, workspace: &str) -> Result<Vec<Connection>> {
    let (start, end) = (format!("{workspace}/"), format!("{workspace}/~"));
    let mut out = Vec::new();
    for item in t.range(start.as_str()..end.as_str())? {
        let (_, v) = item?;
        out.push(serde_json::from_str::<Connection>(v.value())?);
    }
    Ok(out)
}

/// Save a connection in `w`, keeping one default for each plugin of its workspace (see
/// [`crate::model::place`]). The connection as saved.
fn write_connection(w: &redb::WriteTransaction, c: Connection) -> Result<Connection> {
    let mut t = w.open_table(CONNECTIONS)?;
    let before = connections_in(&t, &c.workspace)?;
    let mut after = before.clone();
    let saved = crate::model::place(&mut after, c);
    for changed in after.iter().filter(|c| !before.contains(c)) {
        t.insert(secret_key(&changed.workspace, &changed.name).as_str(), serde_json::to_string(changed)?.as_str())?;
    }
    Ok(saved)
}

fn schema_version(db: &Database) -> Result<u64> {
    let r = db.begin_read()?;
    let t = match r.open_table(META) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    Ok(match t.get("schema_version")? {
        Some(v) => v.value().parse().context("reading the schema version")?,
        None => 0,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub user: String,
    pub created_at: u64,
    pub expires_at: u64,
}

pub struct Store {
    db: Database,
    /// Where ended runs' output files go.
    output_dir: PathBuf,
}

fn log_key(run_id: &str, seq: u64) -> String {
    format!("{run_id}/{seq:012}")
}

impl Store {
    /// Open (or create) the database, migrating an older one. `data_dir` holds the files a
    /// migration may read, like `admin.hash`.
    pub fn open(path: &Path, data_dir: &Path) -> Result<Self> {
        let existed = path.exists();
        let mut db = open_database(path).with_context(|| format!("opening {}", path.display()))?;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        let version = schema_version(&db)?;
        anyhow::ensure!(
            version <= SCHEMA_VERSION,
            "the database was written by a newer OpSkills (schema {version}, this version knows up to {SCHEMA_VERSION}). Install that version or newer, or restore a backup."
        );
        if version < SCHEMA_VERSION && existed {
            // Close it, copy it, open it again: the copy is the state before any change.
            drop(db);
            let backup = path.with_extension(format!("redb.schema-{version}-backup-{}", now_ms() / 1000));
            std::fs::copy(path, &backup).with_context(|| format!("backing up the database to {}", backup.display()))?;
            let _ = std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o600));
            tracing::info!(from = version, to = SCHEMA_VERSION, backup = %backup.display(), "migrating the database; the backup is the state before");
            db = open_database(path).with_context(|| format!("opening {}", path.display()))?;
        }
        let w = db.begin_write()?;
        {
            w.open_table(RUNBOOKS)?;
            w.open_table(RUNS)?;
            w.open_table(LOGS)?;
            w.open_table(SESSIONS)?;
            w.open_table(SECRETS)?;
            w.open_table(HOSTS)?;
            w.open_table(ENROLLMENT)?;
            w.open_table(API_TOKENS)?;
            w.open_table(SCHEDULE_STATE)?;
            w.open_table(WEBHOOKS)?;
            w.open_table(NOTICES)?;
            w.open_table(SETTINGS)?;
            w.open_table(USERS)?;
            w.open_table(AUDIT)?;
            w.open_table(SHARED_SECRETS)?;
            w.open_table(INVENTORY_SOURCES)?;
            w.open_table(SOURCE_STATE)?;
            w.open_table(SSH_HOSTS)?;
            w.open_table(WORKSPACES)?;
        }
        // Every migration and the new version commit together, or not at all.
        for (to, what, migrate) in MIGRATIONS {
            if *to > version {
                migrate(&w, data_dir).with_context(|| format!("migrating the database to schema {to} ({what})"))?;
            }
        }
        w.open_table(META)?.insert("schema_version", SCHEMA_VERSION.to_string().as_str())?;
        w.commit()?;
        if existed && version < 6 {
            // Output left the database: give the space back.
            let before = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            if let Err(e) = db.compact(redb::CompactionMode::Balanced) {
                tracing::warn!(error = %e, "compacting the database failed; it will keep its size");
            }
            let after = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            tracing::info!(before, after, "compacted the database");
        }
        Ok(Store { db, output_dir: data_dir.join(crate::output::DIR) })
    }

    pub fn schema_version(&self) -> Result<u64> {
        schema_version(&self.db)
    }

    fn put(&self, def: TableDefinition<&'static str, &'static str>, key: &str, value: &str) -> Result<()> {
        let w = self.db.begin_write()?;
        w.open_table(def)?.insert(key, value)?;
        w.commit()?;
        Ok(())
    }

    fn get(&self, def: TableDefinition<&'static str, &'static str>, key: &str) -> Result<Option<String>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(def)?;
        Ok(t.get(key)?.map(|v| v.value().to_string()))
    }

    fn remove(&self, def: TableDefinition<&'static str, &'static str>, key: &str) -> Result<bool> {
        let w = self.db.begin_write()?;
        let existed = w.open_table(def)?.remove(key)?.is_some();
        w.commit()?;
        Ok(existed)
    }

    fn values(&self, def: TableDefinition<&'static str, &'static str>) -> Result<Vec<String>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(def)?;
        let mut out = Vec::new();
        for item in t.iter()? {
            let (_, v) = item?;
            out.push(v.value().to_string());
        }
        Ok(out)
    }

    // Runbooks

    /// Save runbooks, new or changed, all of them or none. A slug must stay unique in
    /// its workspace: when one of them would share its slug with another runbook, nothing
    /// is saved and the answer is that slug.
    pub fn save_runbooks(&self, runbooks: &[Runbook]) -> Result<std::result::Result<(), String>> {
        self.change_runbooks(runbooks, &[])
    }

    /// Save some runbooks and delete others (by id), all of it or none.
    pub fn change_runbooks(&self, runbooks: &[Runbook], delete: &[String]) -> Result<std::result::Result<(), String>> {
        let w = self.db.begin_write()?;
        if let Err(slug) = write_runbooks(&w, runbooks, delete)? {
            return Ok(Err(slug));
        }
        w.commit()?;
        Ok(Ok(()))
    }

    /// Take in a workspace archive: the workspace, its runbooks, secrets, inventory
    /// sources, inbound webhooks and members, all of it or none. Something that changed
    /// since the archive was worked out stops it: the answer then says what, like
    /// "A secret named DB_PASSWORD was added", and nothing is written.
    pub fn apply_archive(&self, change: &ArchiveChange) -> Result<std::result::Result<(), String>> {
        let w = self.db.begin_write()?;
        let slug = match &change.workspace {
            ArchiveWorkspace::Create(ws) => ws.slug.as_str(),
            ArchiveWorkspace::Settings { slug, .. } | ArchiveWorkspace::Keep { slug } => slug,
        };
        {
            let mut spaces = w.open_table(WORKSPACES)?;
            let stored = spaces.get(slug)?.map(|v| v.value().to_string());
            match (&change.workspace, stored) {
                (ArchiveWorkspace::Create(_), Some(_)) => return Ok(Err(format!("A workspace with the id {slug} was created"))),
                (ArchiveWorkspace::Create(ws), None) => {
                    spaces.insert(slug, serde_json::to_string(ws)?.as_str())?;
                }
                (_, None) => return Ok(Err(format!("The workspace {slug} was deleted"))),
                (ArchiveWorkspace::Settings { tag_rules, retention, .. }, Some(json)) => {
                    // Only what the archive sets: a rename made a moment ago stays.
                    let mut ws: Workspace = serde_json::from_str(&json)?;
                    ws.tag_rules = tag_rules.to_vec();
                    ws.retention = *retention;
                    spaces.insert(slug, serde_json::to_string(&ws)?.as_str())?;
                }
                (ArchiveWorkspace::Keep { .. }, Some(_)) => {}
            }
        }
        if let Err(taken) = write_runbooks(&w, change.runbooks, &[])? {
            return Ok(Err(format!("A runbook with the slug {taken} was saved")));
        }
        {
            let mut secrets = w.open_table(SECRETS)?;
            for s in change.secrets {
                let key = secret_key(&s.meta.workspace, &s.meta.name);
                let waiting = match secrets.get(key.as_str())? {
                    Some(v) => Some(serde_json::from_str::<StoredSecret>(v.value())?.meta.needs_value),
                    None => None,
                };
                match waiting {
                    // A secret with a value keeps it: an archive never replaces one.
                    Some(false) if !s.meta.needs_value => return Ok(Err(format!("A secret named {} was added", s.meta.name))),
                    Some(_) if s.meta.needs_value => {}
                    _ => {
                        secrets.insert(key.as_str(), serde_json::to_string(s)?.as_str())?;
                    }
                }
            }
        }
        {
            let mut sources = w.open_table(INVENTORY_SOURCES)?;
            let mut names: Vec<(String, String)> = Vec::new();
            for item in sources.iter()? {
                let (_, v) = item?;
                if let Ok(src) = serde_json::from_str::<InventorySource>(v.value())
                    && src.workspace == slug
                    && !change.sources.iter().any(|n| n.id == src.id) {
                        names.push((src.id, src.name.to_lowercase()));
                    }
            }
            for src in change.sources {
                if names.iter().any(|(_, name)| *name == src.name.to_lowercase()) {
                    return Ok(Err(format!("An inventory source called {} was added", src.name)));
                }
                names.push((src.id.clone(), src.name.to_lowercase()));
                sources.insert(src.id.as_str(), serde_json::to_string(src)?.as_str())?;
            }
        }
        {
            let mut hooks = w.open_table(WEBHOOKS)?;
            for h in change.webhooks {
                hooks.insert(h.hook.id.as_str(), serde_json::to_string(h)?.as_str())?;
            }
            for c in change.webhook_changes {
                // A webhook deleted a moment ago stays deleted.
                let Some(json) = hooks.get(c.id.as_str())?.map(|v| v.value().to_string()) else { continue };
                let mut h: StoredWebhook = serde_json::from_str(&json)?;
                h.hook.enabled = c.enabled;
                h.hook.inputs = c.inputs.clone();
                match (&c.signing, c.signed) {
                    (Some((nonce, ciphertext)), true) if !h.hook.signed => {
                        h.signing_nonce = Some(nonce.clone());
                        h.signing_ciphertext = Some(ciphertext.clone());
                    }
                    (_, false) => {
                        h.signing_nonce = None;
                        h.signing_ciphertext = None;
                    }
                    _ => {}
                }
                // Signed only with a secret to check against.
                h.hook.signed = c.signed && h.signing_ciphertext.is_some();
                hooks.insert(c.id.as_str(), serde_json::to_string(&h)?.as_str())?;
            }
        }
        {
            let mut users = w.open_table(USERS)?;
            for (name, role) in change.members {
                // An account deleted a moment ago is not made again.
                let Some(json) = users.get(name.as_str())?.map(|v| v.value().to_string()) else { continue };
                let mut u: StoredUser = serde_json::from_str(&json)?;
                u.user.workspaces.insert(slug.to_string(), *role);
                users.insert(name.as_str(), serde_json::to_string(&u)?.as_str())?;
            }
        }
        for c in change.connections {
            write_connection(&w, c.clone())?;
        }
        w.commit()?;
        Ok(Ok(()))
    }

    pub fn runbook(&self, id: &str) -> Result<Option<Runbook>> {
        Ok(match self.get(RUNBOOKS, id)? {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    }

    pub fn runbooks(&self) -> Result<Vec<Runbook>> {
        let mut list: Vec<Runbook> = self.values(RUNBOOKS)?.iter().filter_map(|s| serde_json::from_str(s).ok()).collect();
        list.sort_by_key(|a| a.name.to_lowercase());
        Ok(list)
    }

    pub fn delete_runbook(&self, id: &str) -> Result<bool> {
        self.remove(RUNBOOKS, id)
    }

    // Runs

    pub fn put_run(&self, run: &Run) -> Result<()> {
        self.put(RUNS, &run.id, &serde_json::to_string(run)?)
    }

    pub fn run(&self, id: &str) -> Result<Option<Run>> {
        Ok(match self.get(RUNS, id)? {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    }

    /// Runs of `workspace` that `keep` accepts, newest first: up to `limit`, starting
    /// after the run `before` (an id from an earlier page).
    pub fn runs_matching(&self, workspace: &str, before: Option<&str>, limit: usize, keep: impl Fn(&Run) -> bool) -> Result<Vec<Run>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(RUNS)?;
        let mut out = Vec::new();
        let range = match before {
            Some(b) => t.range(..b)?,
            None => t.iter()?,
        };
        for item in range.rev() {
            let (_, v) = item?;
            if let Ok(run) = serde_json::from_str::<Run>(v.value())
                && run.workspace == workspace
                && keep(&run)
            {
                out.push(run);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// The short form of every run in `workspace`, for the retention pass and space use.
    pub fn run_heads(&self, workspace: &str) -> Result<Vec<RunHead>> {
        self.heads_where(|h| h.workspace == workspace)
    }

    /// The short form of every run.
    pub fn all_run_heads(&self) -> Result<Vec<RunHead>> {
        self.heads_where(|_| true)
    }

    fn heads_where(&self, keep: impl Fn(&RunHead) -> bool) -> Result<Vec<RunHead>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(RUNS)?;
        let mut out = Vec::new();
        for item in t.iter()? {
            let (_, v) = item?;
            if let Ok(head) = serde_json::from_str::<RunHead>(v.value())
                && keep(&head)
            {
                out.push(RunHead { bytes: v.value().len() as u64, ..head });
            }
        }
        Ok(out)
    }

    pub fn output_storage(&self) -> Result<crate::model::OutputStorage> {
        Ok(self.get(SETTINGS, "output_storage")?.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default())
    }

    pub fn put_output_storage(&self, s: &crate::model::OutputStorage) -> Result<()> {
        self.put(SETTINGS, "output_storage", &serde_json::to_string(s)?)
    }

    /// Remove runs with their output and notification results, in one transaction.
    /// Returns how many existed.
    pub fn delete_runs(&self, ids: &[String]) -> Result<usize> {
        let w = self.db.begin_write()?;
        let mut removed = 0;
        {
            let mut runs = w.open_table(RUNS)?;
            let mut logs = w.open_table(LOGS)?;
            let mut notices = w.open_table(NOTICES)?;
            for id in ids {
                if runs.remove(id.as_str())?.is_some() {
                    removed += 1;
                }
                notices.remove(id.as_str())?;
                let (start, end) = (format!("{id}/"), format!("{id}/~"));
                logs.retain_in(start.as_str()..end.as_str(), |_, _| false)?;
            }
        }
        w.commit()?;
        for id in ids {
            let _ = std::fs::remove_file(self.output_path(id));
        }
        Ok(removed)
    }

    /// Remove the output of runs, keeping the runs and noting when.
    pub fn remove_outputs(&self, ids: &[String], at: u64) -> Result<usize> {
        let w = self.db.begin_write()?;
        let mut removed = 0;
        {
            let mut runs = w.open_table(RUNS)?;
            let mut logs = w.open_table(LOGS)?;
            for id in ids {
                let Some(json) = runs.get(id.as_str())?.map(|v| v.value().to_string()) else { continue };
                let mut run: Run = serde_json::from_str(&json)?;
                if run.output_removed_at.is_some() {
                    continue;
                }
                run.output_removed_at = Some(at);
                run.output_store = None;
                run.output_bytes = None;
                runs.insert(id.as_str(), serde_json::to_string(&run)?.as_str())?;
                let (start, end) = (format!("{id}/"), format!("{id}/~"));
                logs.retain_in(start.as_str()..end.as_str(), |_, _| false)?;
                removed += 1;
            }
        }
        w.commit()?;
        for id in ids {
            let _ = std::fs::remove_file(self.output_path(id));
        }
        Ok(removed)
    }

    /// Lines and bytes of output the runs `ids` keep.
    pub fn output_size(&self, ids: &[String]) -> Result<(u64, u64)> {
        let r = self.db.begin_read()?;
        let t = r.open_table(LOGS)?;
        let (mut lines, mut bytes) = (0, 0);
        for id in ids {
            let (start, end) = (format!("{id}/"), format!("{id}/~"));
            for item in t.range(start.as_str()..end.as_str())? {
                let (k, v) = item?;
                lines += 1;
                bytes += (k.value().len() + v.value().len()) as u64;
            }
        }
        Ok((lines, bytes))
    }

    pub fn retention_default(&self) -> Result<Option<Retention>> {
        Ok(self.get(SETTINGS, "retention")?.map(|s| serde_json::from_str::<RetentionDefault>(&s)).transpose()?.and_then(|d| d.default))
    }

    pub fn put_retention_default(&self, r: Option<Retention>) -> Result<()> {
        self.put(SETTINGS, "retention", &serde_json::to_string(&RetentionDefault { default: r })?)
    }

    pub fn purge_report(&self, workspace: &str) -> Result<Option<PurgeReport>> {
        Ok(self.get(SETTINGS, &format!("purge/{workspace}"))?.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    pub fn put_purge_report(&self, workspace: &str, report: &PurgeReport) -> Result<()> {
        self.put(SETTINGS, &format!("purge/{workspace}"), &serde_json::to_string(report)?)
    }

    /// Runs the server left unfinished when it stopped: queued, running or waiting.
    pub fn interrupted_runs(&self) -> Result<Vec<Run>> {
        Ok(self.values(RUNS)?.iter().filter_map(|s| serde_json::from_str::<Run>(s).ok()).filter(|run| !run.status.is_finished()).collect())
    }

    /// End a run the server left unfinished as failed, saying `why`.
    pub fn fail_interrupted_run(&self, mut run: Run, why: &str) -> Result<()> {
        let now = now_ms();
        for a in run.approvals.iter_mut().filter(|a| a.outcome.is_none()) {
            a.outcome = Some(crate::model::ApprovalOutcome::Cancelled);
        }
        for step in &mut run.steps {
            if !step.status.is_finished() {
                step.status = if matches!(step.status, Status::Running | Status::Waiting) { Status::Failed } else { Status::Skipped };
                step.finished_at = step.started_at.map(|_| now);
            }
        }
        run.status = Status::Failed;
        run.finished_at = Some(now);
        run.error = Some(why.into());
        self.put_run(&run)
    }

    /// The pauses in force or set: the server's, and each paused workspace's.
    pub fn pauses(&self) -> Result<Vec<(crate::model::PauseScope, crate::model::Pause)>> {
        use crate::model::PauseScope;
        let r = self.db.begin_read()?;
        let t = r.open_table(SETTINGS)?;
        let mut out = Vec::new();
        if let Some(v) = t.get("pause")? {
            out.push((PauseScope::Server, serde_json::from_str(v.value())?));
        }
        for item in t.range("pause/".."pause/~")? {
            let (k, v) = item?;
            out.push((PauseScope::Workspace(k.value()["pause/".len()..].to_string()), serde_json::from_str(v.value())?));
        }
        Ok(out)
    }

    /// Set or lift a pause.
    /// A workspace's Git sync settings, when it has any.
    pub fn git_sync(&self, workspace: &str) -> Result<Option<crate::model::GitSync>> {
        Ok(match self.get(SETTINGS, &format!("git/{workspace}"))? {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    }

    /// Every workspace that syncs with Git, with its settings.
    pub fn git_syncs(&self) -> Result<Vec<(String, crate::model::GitSync)>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(SETTINGS)?;
        let mut out = Vec::new();
        for item in t.range("git/".."git/~")? {
            let (k, v) = item?;
            out.push((k.value()["git/".len()..].to_string(), serde_json::from_str(v.value())?));
        }
        Ok(out)
    }

    /// Set a workspace's Git sync settings, or with `None` end the sync: the settings
    /// and what is known of the repository go, and the runbooks that came from it become
    /// ordinary runbooks, all together.
    pub fn put_git_sync(&self, workspace: &str, sync: Option<&crate::model::GitSync>) -> Result<()> {
        let w = self.db.begin_write()?;
        {
            let mut settings = w.open_table(SETTINGS)?;
            match sync {
                Some(s) => {
                    settings.insert(format!("git/{workspace}").as_str(), serde_json::to_string(s)?.as_str())?;
                }
                None => {
                    settings.remove(format!("git/{workspace}").as_str())?;
                    settings.remove(format!("git-state/{workspace}").as_str())?;
                    let mut runbooks = w.open_table(RUNBOOKS)?;
                    let mut freed: Vec<Runbook> = Vec::new();
                    for item in runbooks.iter()? {
                        let (_, v) = item?;
                        if let Ok(rb) = serde_json::from_str::<Runbook>(v.value())
                            && rb.workspace == workspace
                            && rb.git.is_some() {
                                freed.push(Runbook { git: None, ..rb });
                            }
                    }
                    for rb in freed {
                        runbooks.insert(rb.id.as_str(), serde_json::to_string(&rb)?.as_str())?;
                    }
                }
            }
        }
        w.commit()?;
        Ok(())
    }

    /// Where a workspace's sync stands.
    pub fn git_state(&self, workspace: &str) -> Result<crate::model::GitState> {
        Ok(match self.get(SETTINGS, &format!("git-state/{workspace}"))? {
            Some(s) => serde_json::from_str(&s)?,
            None => Default::default(),
        })
    }

    pub fn put_git_state(&self, workspace: &str, state: &crate::model::GitState) -> Result<()> {
        self.put(SETTINGS, &format!("git-state/{workspace}"), &serde_json::to_string(state)?)
    }

    pub fn put_pause(&self, scope: &crate::model::PauseScope, pause: Option<&crate::model::Pause>) -> Result<()> {
        let key = match scope {
            crate::model::PauseScope::Server => "pause".to_string(),
            crate::model::PauseScope::Workspace(slug) => format!("pause/{slug}"),
        };
        match pause {
            Some(p) => self.put(SETTINGS, &key, &serde_json::to_string(p)?),
            None => self.remove(SETTINGS, &key).map(|_| ()),
        }
    }

    // Logs

    pub fn append_logs(&self, run_id: &str, lines: &[LogLine]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let w = self.db.begin_write()?;
        {
            let mut t = w.open_table(LOGS)?;
            for l in lines {
                t.insert(log_key(run_id, l.seq).as_str(), serde_json::to_string(l)?.as_str())?;
            }
        }
        w.commit()?;
        Ok(())
    }

    /// All of a run's output in order: its rows while it's going, otherwise its file.
    /// Empty when the output is elsewhere (in the bucket) or was removed.
    pub fn run_lines(&self, run_id: &str) -> Result<Vec<LogLine>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(LOGS)?;
        let (start, end) = (format!("{run_id}/"), format!("{run_id}/~"));
        let mut out = Vec::new();
        for item in t.range(start.as_str()..end.as_str())? {
            if let Ok(line) = serde_json::from_str::<LogLine>(item?.1.value()) {
                out.push(line);
            }
        }
        if out.is_empty() {
            let path = crate::output::path_for(&self.output_dir, run_id);
            if path.exists() {
                return crate::output::read_lines(&path);
            }
        }
        Ok(out)
    }

    /// Where a run's output file is (or goes).
    pub fn output_path(&self, run_id: &str) -> PathBuf {
        crate::output::path_for(&self.output_dir, run_id)
    }

    /// Lines with a sequence number greater than `after`, up to `limit`.
    pub fn logs(&self, run_id: &str, after: u64, limit: usize) -> Result<Vec<LogLine>> {
        Ok(self.run_lines(run_id)?.into_iter().filter(|l| l.seq > after).take(limit).collect())
    }

    /// Lines of a run that `keep` accepts, up to `limit`: after `after` going forward, or,
    /// with `backward`, before `before` (or the end) going back, returned in order. Also
    /// whether more matching lines are left in that direction.
    pub fn logs_matching(&self, run_id: &str, after: u64, before: Option<u64>, backward: bool, limit: usize, keep: impl Fn(&LogLine) -> bool) -> Result<(Vec<LogLine>, bool)> {
        let all = self.run_lines(run_id)?;
        let matching = all.into_iter().filter(|l| l.seq > after && before.is_none_or(|b| l.seq < b) && keep(l));
        let mut out: Vec<LogLine>;
        let more;
        if backward {
            let v: Vec<LogLine> = matching.collect();
            more = v.len() > limit;
            out = v[v.len().saturating_sub(limit)..].to_vec();
        } else {
            out = matching.take(limit + 1).collect();
            more = out.len() > limit;
            out.truncate(limit);
        }
        Ok((out, more))
    }

    /// Move an ended run's output from rows to its file. Returns the file's size, or
    /// `None` when there was nothing to move (no rows, or the run is still going).
    pub fn archive_output(&self, run_id: &str) -> Result<Option<u64>> {
        let Some(run) = self.run(run_id)? else { return Ok(None) };
        if !run.status.is_finished() {
            return Ok(None);
        }
        let lines = {
            let r = self.db.begin_read()?;
            let t = r.open_table(LOGS)?;
            let (start, end) = (format!("{run_id}/"), format!("{run_id}/~"));
            let mut lines = Vec::new();
            for item in t.range(start.as_str()..end.as_str())? {
                if let Ok(line) = serde_json::from_str::<LogLine>(item?.1.value()) {
                    lines.push(line);
                }
            }
            lines
        };
        if lines.is_empty() {
            return Ok(None);
        }
        // The file first, then rows out and the run updated together: a reader sees the
        // rows or the file, never neither.
        let bytes = crate::output::write_lines(&self.output_path(run_id), &lines)?;
        let w = self.db.begin_write()?;
        {
            let mut logs = w.open_table(LOGS)?;
            let (start, end) = (format!("{run_id}/"), format!("{run_id}/~"));
            logs.retain_in(start.as_str()..end.as_str(), |_, _| false)?;
            let mut runs = w.open_table(RUNS)?;
            let json = runs.get(run_id)?.map(|v| v.value().to_string());
            if let Some(json) = json {
                let mut run: Run = serde_json::from_str(&json)?;
                run.output_store = Some(OutputStore::File);
                run.output_bytes = Some(bytes);
                runs.insert(run_id, serde_json::to_string(&run)?.as_str())?;
            }
        }
        w.commit()?;
        Ok(Some(bytes))
    }

    /// Runs that still have output rows.
    pub fn runs_with_output_rows(&self) -> Result<Vec<String>> {
        let r = self.db.begin_read()?;
        run_ids_with_rows(&r.open_table(LOGS)?)
    }

    /// Record that a run's output is now in the bucket (its local file can go).
    pub fn set_output_store(&self, run_id: &str, place: Option<OutputStore>) -> Result<()> {
        let w = self.db.begin_write()?;
        {
            let mut runs = w.open_table(RUNS)?;
            let json = runs.get(run_id)?.map(|v| v.value().to_string());
            if let Some(json) = json {
                let mut run: Run = serde_json::from_str(&json)?;
                run.output_store = place;
                runs.insert(run_id, serde_json::to_string(&run)?.as_str())?;
            }
        }
        w.commit()?;
        Ok(())
    }

    // Secrets

    pub fn put_secret(&self, s: &StoredSecret) -> Result<()> {
        self.put(SECRETS, &secret_key(&s.meta.workspace, &s.meta.name), &serde_json::to_string(s)?)
    }

    pub fn secret(&self, workspace: &str, name: &str) -> Result<Option<StoredSecret>> {
        Ok(match self.get(SECRETS, &secret_key(workspace, name))? {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    }

    /// Metadata of every secret in a workspace, by name.
    pub fn secrets(&self, workspace: &str) -> Result<Vec<Secret>> {
        let mut list: Vec<Secret> = self.values(SECRETS)?.iter().filter_map(|s| serde_json::from_str::<StoredSecret>(s).ok()).map(|s| s.meta).filter(|m| m.workspace == workspace).collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(list)
    }

    pub fn delete_secret(&self, workspace: &str, name: &str) -> Result<bool> {
        self.remove(SECRETS, &secret_key(workspace, name))
    }

    /// Give a secret a new name in one step: `to` replaces the secret named `from`.
    pub fn move_secret(&self, from: &str, to: &StoredSecret) -> Result<()> {
        let w = self.db.begin_write()?;
        {
            let mut t = w.open_table(SECRETS)?;
            t.remove(secret_key(&to.meta.workspace, from).as_str())?;
            t.insert(secret_key(&to.meta.workspace, &to.meta.name).as_str(), serde_json::to_string(to)?.as_str())?;
        }
        w.commit()?;
        Ok(())
    }

    // Inventory sources

    pub fn put_inventory_source(&self, s: &InventorySource) -> Result<()> {
        self.put(INVENTORY_SOURCES, &s.id, &serde_json::to_string(s)?)
    }

    pub fn inventory_source(&self, id: &str) -> Result<Option<InventorySource>> {
        Ok(self.get(INVENTORY_SOURCES, id)?.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    /// Every source, oldest first.
    pub fn inventory_sources(&self) -> Result<Vec<InventorySource>> {
        let mut list: Vec<InventorySource> = self.values(INVENTORY_SOURCES)?.iter().filter_map(|s| serde_json::from_str(s).ok()).collect();
        list.sort_by_key(|s| s.created_at);
        Ok(list)
    }

    /// Remove a source and what it found.
    /// Remove a source, what it found, and the SSH state of its hosts.
    pub fn delete_inventory_source(&self, id: &str) -> Result<bool> {
        let w = self.db.begin_write()?;
        let found = {
            let found = w.open_table(INVENTORY_SOURCES)?.remove(id)?.is_some();
            let state = w.open_table(SOURCE_STATE)?.remove(id)?.and_then(|v| serde_json::from_str::<SourceState>(v.value()).ok());
            let mut ssh = w.open_table(SSH_HOSTS)?;
            for rec in state.map(|s| s.hosts).unwrap_or_default() {
                ssh.remove(rec.id.as_str())?;
            }
            // And the keys pinned for its jump host, if it had one.
            ssh.remove(crate::model::jump_id(id).as_str())?;
            found
        };
        w.commit()?;
        Ok(found)
    }

    pub fn source_state(&self, id: &str) -> Result<SourceState> {
        Ok(self.get(SOURCE_STATE, id)?.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default())
    }

    pub fn put_source_state(&self, id: &str, s: &SourceState) -> Result<()> {
        self.put(SOURCE_STATE, id, &serde_json::to_string(s)?)
    }

    // Plugin connections

    /// The workspace's connections, by plugin, then name.
    pub fn connections(&self, workspace: &str) -> Result<Vec<Connection>> {
        let r = self.db.begin_read()?;
        let mut list = connections_in(&r.open_table(CONNECTIONS)?, workspace)?;
        list.sort_by(|a, b| (&a.plugin, &a.name).cmp(&(&b.plugin, &b.name)));
        Ok(list)
    }

    /// Every workspace's connections.
    pub fn all_connections(&self) -> Result<Vec<Connection>> {
        Ok(self.values(CONNECTIONS)?.iter().filter_map(|s| serde_json::from_str(s).ok()).collect())
    }

    pub fn connection(&self, workspace: &str, name: &str) -> Result<Option<Connection>> {
        Ok(self.get(CONNECTIONS, &secret_key(workspace, name))?.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    /// Add a connection (`new`) or change one, in one write. A new one is refused when its
    /// name is taken or the workspace has `MAX_CONNECTIONS`; a change, when the connection
    /// is gone. The connection as saved: the first of its plugin is its default.
    pub fn save_connection(&self, c: Connection, new: bool) -> Result<std::result::Result<Connection, String>> {
        let w = self.db.begin_write()?;
        let saved = {
            let t = w.open_table(CONNECTIONS)?;
            let all = connections_in(&t, &c.workspace)?;
            drop(t);
            let there = all.iter().any(|o| o.name == c.name);
            if new && there {
                return Ok(Err(format!("There's already a connection called {}.", c.name)));
            }
            if new && all.len() >= MAX_CONNECTIONS {
                return Ok(Err(format!("A workspace can have at most {MAX_CONNECTIONS} connections.")));
            }
            if !new && !there {
                return Ok(Err(format!("The connection {} was deleted a moment ago.", c.name)));
            }
            write_connection(&w, c)?
        };
        w.commit()?;
        Ok(Ok(saved))
    }

    /// Remove a connection. When it was its plugin's default, the oldest of the plugin's
    /// other connections becomes the default. The connection, if it was there.
    pub fn delete_connection(&self, workspace: &str, name: &str) -> Result<Option<Connection>> {
        let w = self.db.begin_write()?;
        let gone = {
            let mut t = w.open_table(CONNECTIONS)?;
            let gone = t.remove(secret_key(workspace, name).as_str())?.map(|v| serde_json::from_str::<Connection>(v.value())).transpose()?;
            if let Some(g) = gone.as_ref().filter(|g| g.default) {
                let next = connections_in(&t, workspace)?.into_iter().filter(|o| o.plugin == g.plugin).min_by(|a, b| (a.created_at, &a.name).cmp(&(b.created_at, &b.name)));
                if let Some(mut n) = next {
                    n.default = true;
                    t.insert(secret_key(&n.workspace, &n.name).as_str(), serde_json::to_string(&n)?.as_str())?;
                }
            }
            gone
        };
        w.commit()?;
        Ok(gone)
    }

    /// The plugins OpSkills installed, by name.
    pub fn plugin_records(&self) -> Result<std::collections::BTreeMap<String, PluginRecord>> {
        Ok(self.get(SETTINGS, "plugins")?.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default())
    }

    pub fn put_plugin_records(&self, records: &std::collections::BTreeMap<String, PluginRecord>) -> Result<()> {
        self.put(SETTINGS, "plugins", &serde_json::to_string(records)?)
    }

    /// A source host's pinned SSH keys and last connection; empty if it has none.
    pub fn ssh_host(&self, host_id: &str) -> Result<SshHostState> {
        Ok(self.get(SSH_HOSTS, host_id)?.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default())
    }

    pub fn put_ssh_host(&self, host_id: &str, s: &SshHostState) -> Result<()> {
        self.put(SSH_HOSTS, host_id, &serde_json::to_string(s)?)
    }

    /// Change a host's SSH state in one transaction, so pins and results don't overwrite
    /// each other.
    pub fn update_ssh_host(&self, host_id: &str, change: impl FnOnce(&mut SshHostState)) -> Result<SshHostState> {
        let w = self.db.begin_write()?;
        let state = {
            let mut t = w.open_table(SSH_HOSTS)?;
            let mut s: SshHostState = match t.get(host_id)? {
                Some(v) => serde_json::from_str(v.value())?,
                None => SshHostState::default(),
            };
            change(&mut s);
            t.insert(host_id, serde_json::to_string(&s)?.as_str())?;
            s
        };
        w.commit()?;
        Ok(state)
    }

    pub fn delete_ssh_host(&self, host_id: &str) -> Result<bool> {
        self.remove(SSH_HOSTS, host_id)
    }

    // Shared secrets

    pub fn put_shared_secret(&self, s: &StoredSharedSecret) -> Result<()> {
        self.put(SHARED_SECRETS, &s.meta.name, &serde_json::to_string(s)?)
    }

    pub fn shared_secret(&self, name: &str) -> Result<Option<StoredSharedSecret>> {
        Ok(match self.get(SHARED_SECRETS, name)? {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    }

    /// Metadata of every shared secret, by name.
    pub fn shared_secrets(&self) -> Result<Vec<SharedSecret>> {
        let mut list: Vec<SharedSecret> = self.values(SHARED_SECRETS)?.iter().filter_map(|s| serde_json::from_str::<StoredSharedSecret>(s).ok()).map(|s| s.meta).collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(list)
    }

    pub fn delete_shared_secret(&self, name: &str) -> Result<bool> {
        self.remove(SHARED_SECRETS, name)
    }

    /// Give a shared secret a new name in one step.
    pub fn move_shared_secret(&self, from: &str, to: &StoredSharedSecret) -> Result<()> {
        let w = self.db.begin_write()?;
        {
            let mut t = w.open_table(SHARED_SECRETS)?;
            t.remove(from)?;
            t.insert(to.meta.name.as_str(), serde_json::to_string(to)?.as_str())?;
        }
        w.commit()?;
        Ok(())
    }

    // Hosts

    pub fn put_host(&self, h: &StoredHost) -> Result<()> {
        self.put(HOSTS, &h.host.id, &serde_json::to_string(h)?)
    }

    pub fn stored_host(&self, id: &str) -> Result<Option<StoredHost>> {
        Ok(match self.get(HOSTS, id)? {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    }

    /// Every host, by name.
    pub fn hosts(&self) -> Result<Vec<Host>> {
        let mut list: Vec<Host> = self.values(HOSTS)?.iter().filter_map(|s| serde_json::from_str::<StoredHost>(s).ok()).map(|h| h.host).collect();
        list.sort_by_key(|a| a.name.to_lowercase());
        Ok(list)
    }

    pub fn delete_host(&self, id: &str) -> Result<bool> {
        self.remove(HOSTS, id)
    }

    pub fn put_enrollment_token(&self, token_hash: &str, t: &EnrollmentToken) -> Result<()> {
        self.put(ENROLLMENT, token_hash, &serde_json::to_string(t)?)
    }

    /// Use up an enrollment token: the token if it existed and had not expired. Either way
    /// it's gone.
    pub fn take_enrollment_token(&self, token_hash: &str) -> Result<Option<EnrollmentToken>> {
        let w = self.db.begin_write()?;
        let valid = {
            let mut t = w.open_table(ENROLLMENT)?;
            let removed = t.remove(token_hash)?.map(|v| v.value().to_string());
            removed.and_then(|s| serde_json::from_str::<EnrollmentToken>(&s).ok()).filter(|e| e.expires_at > now_ms())
        };
        w.commit()?;
        Ok(valid)
    }

    /// Drop expired enrollment tokens.
    pub fn purge_expired_enrollment_tokens(&self) -> Result<()> {
        let now = now_ms();
        let w = self.db.begin_write()?;
        {
            let mut t = w.open_table(ENROLLMENT)?;
            t.retain(|_, v| serde_json::from_str::<EnrollmentToken>(v).map(|e| e.expires_at > now).unwrap_or(false))?;
        }
        w.commit()?;
        Ok(())
    }

    // Sessions

    // Settings

    pub fn email_settings(&self) -> Result<Option<crate::model::EmailSettings>> {
        Ok(self.get(SETTINGS, "email")?.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    pub fn put_email_settings(&self, s: Option<&crate::model::EmailSettings>) -> Result<()> {
        match s {
            Some(s) => self.put(SETTINGS, "email", &serde_json::to_string(s)?),
            None => self.remove(SETTINGS, "email").map(|_| ()),
        }
    }

    /// Settings > Users and sign-in > Sign-in; the default (passwords for everyone) when never saved.
    pub fn sign_in_settings(&self) -> Result<crate::model::SignInSettings> {
        Ok(self.get(SETTINGS, "sign_in")?.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default())
    }

    pub fn put_sign_in_settings(&self, s: &crate::model::SignInSettings) -> Result<()> {
        self.put(SETTINGS, "sign_in", &serde_json::to_string(s)?)
    }

    // Notifications

    /// Add a notification result to a run's list, in one transaction.
    pub fn add_notice(&self, run_id: &str, n: &crate::notify::Notice) -> Result<()> {
        let w = self.db.begin_write()?;
        {
            let mut t = w.open_table(NOTICES)?;
            let cur = t.get(run_id)?.map(|v| v.value().to_string());
            let mut list: Vec<crate::notify::Notice> = cur.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default();
            list.push(n.clone());
            t.insert(run_id, serde_json::to_string(&list)?.as_str())?;
        }
        w.commit()?;
        Ok(())
    }
    pub fn notices(&self, run_id: &str) -> Result<Vec<crate::notify::Notice>> {
        Ok(self.get(NOTICES, run_id)?.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default())
    }

    // Webhooks

    pub fn put_webhook(&self, h: &StoredWebhook) -> Result<()> {
        self.put(WEBHOOKS, &h.hook.id, &serde_json::to_string(h)?)
    }
    pub fn webhook(&self, id: &str) -> Result<Option<StoredWebhook>> {
        self.get(WEBHOOKS, id)?.map(|s| serde_json::from_str(&s).map_err(Into::into)).transpose()
    }
    /// The webhooks of one runbook, oldest first.
    pub fn webhooks_of(&self, runbook_id: &str) -> Result<Vec<Webhook>> {
        let mut out: Vec<Webhook> = self
            .values(WEBHOOKS)?
            .iter()
            .map(|s| serde_json::from_str::<StoredWebhook>(s).map(|h| h.hook))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|h| h.runbook_id == runbook_id)
            .collect();
        out.sort_by_key(|h| h.created_at);
        Ok(out)
    }
    /// Change a webhook in one write transaction, so a delivery being recorded can't
    /// undo an edit or a new URL made at the same moment (or the other way round).
    pub fn update_webhook<T>(&self, id: &str, f: impl FnOnce(&mut StoredWebhook) -> T) -> Result<Option<T>> {
        let w = self.db.begin_write()?;
        let out = {
            let mut t = w.open_table(WEBHOOKS)?;
            let Some(cur) = t.get(id)?.map(|v| v.value().to_string()) else { return Ok(None) };
            let mut h: StoredWebhook = serde_json::from_str(&cur)?;
            let out = f(&mut h);
            t.insert(id, serde_json::to_string(&h)?.as_str())?;
            out
        };
        w.commit()?;
        Ok(Some(out))
    }
    pub fn delete_webhook(&self, id: &str) -> Result<bool> {
        self.remove(WEBHOOKS, id)
    }

    // Schedules

    pub fn schedule_state(&self, key: &str) -> Result<Option<crate::schedule::ScheduleState>> {
        self.get(SCHEDULE_STATE, key)?.map(|s| serde_json::from_str(&s).map_err(Into::into)).transpose()
    }
    pub fn put_schedule_state(&self, key: &str, s: &crate::schedule::ScheduleState) -> Result<()> {
        self.put(SCHEDULE_STATE, key, &serde_json::to_string(s)?)
    }

    // API tokens

    pub fn put_api_token(&self, t: &StoredApiToken) -> Result<()> {
        self.put(API_TOKENS, &t.token.id, &serde_json::to_string(t)?)
    }
    pub fn api_token(&self, id: &str) -> Result<Option<StoredApiToken>> {
        self.get(API_TOKENS, id)?.map(|s| serde_json::from_str(&s).map_err(Into::into)).transpose()
    }
    /// Every token, newest first.
    pub fn api_tokens(&self) -> Result<Vec<ApiToken>> {
        let mut out: Vec<ApiToken> = self.values(API_TOKENS)?.iter().map(|s| serde_json::from_str::<StoredApiToken>(s).map(|t| t.token)).collect::<Result<_, _>>()?;
        out.sort_by_key(|t| std::cmp::Reverse(t.created_at));
        Ok(out)
    }
    pub fn delete_api_token(&self, id: &str) -> Result<bool> {
        self.remove(API_TOKENS, id)
    }

    pub fn put_session(&self, token_hash: &str, s: &Session) -> Result<()> {
        self.put(SESSIONS, token_hash, &serde_json::to_string(s)?)
    }

    pub fn session(&self, token_hash: &str) -> Result<Option<Session>> {
        let Some(s) = self.get(SESSIONS, token_hash)? else { return Ok(None) };
        let session: Session = serde_json::from_str(&s)?;
        if session.expires_at <= now_ms() {
            self.remove(SESSIONS, token_hash)?;
            return Ok(None);
        }
        Ok(Some(session))
    }

    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.remove(SESSIONS, token_hash).map(|_| ())
    }

    pub fn clear_sessions(&self) -> Result<()> {
        let w = self.db.begin_write()?;
        w.open_table(SESSIONS)?.retain(|_, _| false)?;
        w.commit()?;
        Ok(())
    }

    pub fn purge_expired_sessions(&self) -> Result<()> {
        let now = now_ms();
        let w = self.db.begin_write()?;
        w.open_table(SESSIONS)?
            .retain(|_, v| serde_json::from_str::<Session>(v).map(|s| s.expires_at > now).unwrap_or(false))?;
        w.commit()?;
        Ok(())
    }

    // Users

    pub fn user(&self, name: &str) -> Result<Option<StoredUser>> {
        self.get(USERS, name)?.map(|s| serde_json::from_str(&s).map_err(Into::into)).transpose()
    }
    pub fn put_user(&self, u: &StoredUser) -> Result<()> {
        self.put(USERS, &u.user.name, &serde_json::to_string(u)?)
    }
    /// Every user, by name.
    pub fn users(&self) -> Result<Vec<User>> {
        self.values(USERS)?.iter().map(|s| serde_json::from_str::<StoredUser>(s).map(|u| u.user).map_err(Into::into)).collect()
    }
    /// Remove a user with their sessions and API tokens.
    pub fn delete_user(&self, name: &str) -> Result<bool> {
        let w = self.db.begin_write()?;
        let existed = w.open_table(USERS)?.remove(name)?.is_some();
        w.open_table(SESSIONS)?.retain(|_, v| serde_json::from_str::<Session>(v).map(|s| s.user != name).unwrap_or(false))?;
        w.open_table(API_TOKENS)?.retain(|_, v| serde_json::from_str::<StoredApiToken>(v).map(|t| t.token.user != name).unwrap_or(false))?;
        w.commit()?;
        Ok(existed)
    }
    /// After a new password from `admin.hash`: the `admin` user exists, is a server admin, has that
    /// password and must choose a new one at sign-in. Everyone is signed out.
    pub fn reset_first_admin(&self, password_hash: &str) -> Result<()> {
        let mut u = self.user(FIRST_ADMIN)?.unwrap_or_else(|| StoredUser {
            user: User { name: FIRST_ADMIN.into(), admin: true, workspaces: Default::default(), created_at: now_ms(), must_change_password: true, last_sign_in_at: None, password_changed_at: None, email: None, oidc: None },
            password_hash: String::new(),
        });
        u.user.admin = true;
        u.user.workspaces.insert(DEFAULT_WORKSPACE.into(), Role::Admin);
        u.user.must_change_password = true;
        u.password_hash = password_hash.trim().to_string();
        self.put_user(&u)?;
        self.clear_sessions()
    }
    /// Sign a user out everywhere, except the session with this token hash.
    pub fn delete_sessions_of(&self, name: &str, except: Option<&str>) -> Result<()> {
        let w = self.db.begin_write()?;
        w.open_table(SESSIONS)?
            .retain(|k, v| except == Some(k) || serde_json::from_str::<Session>(v).map(|s| s.user != name).unwrap_or(false))?;
        w.commit()?;
        Ok(())
    }


    // Audit log

    pub fn append_audit(&self, e: &AuditEvent) -> Result<()> {
        self.put(AUDIT, &e.id, &serde_json::to_string(e)?)
    }
    /// Events before the one with id `before` (or the newest), newest first, that pass
    /// `keep`, up to `limit`. At most `scan` events are looked at, so a search can't run
    /// through a very long log in one request; `more` says whether there are older ones.
    pub fn audit(&self, before: Option<&str>, limit: usize, scan: usize, keep: impl Fn(&AuditEvent) -> bool) -> Result<(Vec<AuditEvent>, Option<String>)> {
        let r = self.db.begin_read()?;
        let t = r.open_table(AUDIT)?;
        let iter = match before {
            Some(b) => t.range(..b)?,
            None => t.iter()?,
        };
        let mut out = Vec::new();
        let mut last = None;
        for (seen, item) in iter.rev().enumerate() {
            let (k, v) = item?;
            if seen >= scan || out.len() >= limit {
                // There is more; continue after the last one looked at.
                return Ok((out, last));
            }
            last = Some(k.value().to_string());
            if let Ok(e) = serde_json::from_str::<AuditEvent>(v.value())
                && keep(&e)
            {
                out.push(e);
            }
        }
        Ok((out, None))
    }
    /// Drop events older than `cutoff_ms`. Returns how many.
    pub fn purge_audit_before(&self, cutoff_ms: u64) -> Result<usize> {
        let w = self.db.begin_write()?;
        let mut removed = 0;
        {
            let mut t = w.open_table(AUDIT)?;
            t.retain(|_, v| {
                let keep = serde_json::from_str::<AuditEvent>(v).map(|e| e.at >= cutoff_ms).unwrap_or(false);
                if !keep {
                    removed += 1;
                }
                keep
            })?;
        }
        w.commit()?;
        Ok(removed)
    }


    // Workspaces

    pub fn workspace(&self, slug: &str) -> Result<Option<Workspace>> {
        self.get(WORKSPACES, slug)?.map(|s| serde_json::from_str(&s).map_err(Into::into)).transpose()
    }
    pub fn put_workspace(&self, ws: &Workspace) -> Result<()> {
        self.put(WORKSPACES, &ws.slug, &serde_json::to_string(ws)?)
    }
    /// Every workspace, `default` first, then by name.
    pub fn workspaces(&self) -> Result<Vec<Workspace>> {
        let mut list: Vec<Workspace> = self.values(WORKSPACES)?.iter().map(|s| serde_json::from_str(s)).collect::<Result<_, _>>()?;
        list.sort_by_key(|w| (w.slug != DEFAULT_WORKSPACE, w.name.to_lowercase()));
        Ok(list)
    }
    /// Remove a workspace in one transaction: its run history (runs, output, notices),
    /// everyone's membership, and its place on shared hosts. The caller checks first that
    /// it has no runbooks, secrets or hosts of its own. Returns the number of runs removed.
    pub fn delete_workspace(&self, slug: &str) -> Result<usize> {
        let w = self.db.begin_write()?;
        let mut removed = 0;
        let mut gone_runs: Vec<String> = Vec::new();
        {
            w.open_table(WORKSPACES)?.remove(slug)?;
            // The workspace's inventory sources and what they found.
            let mut sources = w.open_table(INVENTORY_SOURCES)?;
            let ids: Vec<String> = sources
                .iter()?
                .filter_map(|r| r.ok())
                .filter_map(|(k, v)| serde_json::from_str::<InventorySource>(v.value()).ok().filter(|s| s.workspace == slug).map(|_| k.value().to_string()))
                .collect();
            let mut states = w.open_table(SOURCE_STATE)?;
            let mut ssh = w.open_table(SSH_HOSTS)?;
            for id in &ids {
                sources.remove(id.as_str())?;
                if let Some(state) = states.remove(id.as_str())?.and_then(|v| serde_json::from_str::<SourceState>(v.value()).ok()) {
                    for rec in state.hosts {
                        ssh.remove(rec.id.as_str())?;
                    }
                }
            }
            drop((sources, states, ssh));
            let mut runs = w.open_table(RUNS)?;
            let ids: Vec<String> = runs
                .iter()?
                .filter_map(|r| r.ok())
                .filter_map(|(k, v)| serde_json::from_str::<Run>(v.value()).ok().filter(|run| run.workspace == slug).map(|_| k.value().to_string()))
                .collect();
            let mut logs = w.open_table(LOGS)?;
            let mut notices = w.open_table(NOTICES)?;
            gone_runs.extend(ids.iter().cloned());
            for id in &ids {
                runs.remove(id.as_str())?;
                notices.remove(id.as_str())?;
                let (start, end) = (format!("{id}/"), format!("{id}/~"));
                logs.retain_in(start.as_str()..end.as_str(), |_, _| false)?;
                removed += 1;
            }
            w.open_table(SETTINGS)?.remove(format!("purge/{slug}").as_str())?;
            let (start, end) = (format!("{slug}/"), format!("{slug}/~"));
            w.open_table(CONNECTIONS)?.retain_in(start.as_str()..end.as_str(), |_, _| false)?;
            w.open_table(SETTINGS)?.remove(format!("pause/{slug}").as_str())?;
            w.open_table(SETTINGS)?.remove(format!("git/{slug}").as_str())?;
            w.open_table(SETTINGS)?.remove(format!("git-state/{slug}").as_str())?;
            let mut users = w.open_table(USERS)?;
            let all: Vec<(String, String)> = users.iter()?.map(|r| r.map(|(k, v)| (k.value().to_string(), v.value().to_string()))).collect::<Result<_, _>>()?;
            for (name, json) in all {
                let mut u: StoredUser = serde_json::from_str(&json)?;
                if u.user.workspaces.remove(slug).is_some() {
                    users.insert(name.as_str(), serde_json::to_string(&u)?.as_str())?;
                }
            }
            let mut hosts = w.open_table(HOSTS)?;
            let all: Vec<(String, String)> = hosts.iter()?.map(|r| r.map(|(k, v)| (k.value().to_string(), v.value().to_string()))).collect::<Result<_, _>>()?;
            for (id, json) in all {
                let mut h: StoredHost = serde_json::from_str(&json)?;
                if h.host.workspaces.iter().any(|x| x == slug) {
                    h.host.workspaces.retain(|x| x != slug);
                    hosts.insert(id.as_str(), serde_json::to_string(&h)?.as_str())?;
                }
            }
            let mut shared = w.open_table(SHARED_SECRETS)?;
            let all: Vec<(String, String)> = shared.iter()?.map(|r| r.map(|(k, v)| (k.value().to_string(), v.value().to_string()))).collect::<Result<_, _>>()?;
            for (name, json) in all {
                let mut s: StoredSharedSecret = serde_json::from_str(&json)?;
                if s.meta.workspaces.iter().any(|x| x == slug) {
                    s.meta.workspaces.retain(|x| x != slug);
                    shared.insert(name.as_str(), serde_json::to_string(&s)?.as_str())?;
                }
            }
        }
        w.commit()?;
        for id in &gone_runs {
            let _ = std::fs::remove_file(self.output_path(id));
        }
        Ok(removed)
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    /// A schema-5 database with output rows opens as schema 6 with the output in files,
    /// a backup of the old database, and rows of a run still going left alone.
    #[test]
    fn output_moves_to_files_when_upgrading() {
        let dir = std::env::temp_dir().join(format!("opskills-mig-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("opskills.redb");
        let run = |id: &str, status: &str| -> Run {
            serde_json::from_value(serde_json::json!({
                "id": id, "runbook_id": "rb", "runbook_name": "R", "status": status, "trigger": "manual",
                "started_by": "admin", "created_at": 1, "started_at": 1, "finished_at": 2, "timeout_seconds": 60,
                "steps": [], "error": null, "log_lines": 2
            }))
            .unwrap()
        };
        let line = |seq: u64, text: &str| LogLine { seq, ts: seq, step: 0, host: "h".into(), stream: "stdout".into(), line: text.into(), ..Default::default() };
        let (done, going) = ("0193aaaa-0000-7000-8000-000000000001", "0193aaaa-0000-7000-8000-000000000002");
        {
            let store = Store::open(&path, &dir).unwrap();
            store.put_run(&run(done, "succeeded")).unwrap();
            store.put_run(&run(going, "running")).unwrap();
            store.append_logs(done, &[line(1, "one"), line(2, "two")]).unwrap();
            store.append_logs(going, &[line(1, "still going")]).unwrap();
            let w = store.db.begin_write().unwrap();
            w.open_table(META).unwrap().insert("schema_version", "5").unwrap();
            w.commit().unwrap();
        }
        let store = Store::open(&path, &dir).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let backups = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains("schema-5-backup")).count();
        assert_eq!(backups, 1);
        let moved = store.run(done).unwrap().unwrap();
        assert_eq!(moved.output_store, Some(OutputStore::File));
        assert!(moved.output_bytes.unwrap() > 0 && store.output_path(done).exists());
        assert_eq!(store.logs(done, 0, 10).unwrap().iter().map(|l| l.line.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        assert_eq!(store.runs_with_output_rows().unwrap(), [going.to_string()], "the run still going keeps its rows");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
