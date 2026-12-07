//! Configuration: one TOML file, with `OPSKILLS_<SECTION>__<KEY>` environment overrides.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const DEFAULT_CONFIG: &str = "/etc/opskills/opskills.toml";

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub data: Data,
    pub logs: Logs,
    pub auth: Auth,
    pub runs: Runs,
    pub hosts: Hosts,
    pub audit: Audit,
    pub email: Email,
    pub ssh: Ssh,
    pub git: Git,
    pub plugins: Plugins,
    pub metrics: Metrics,
    pub isolation: Isolation,
    /// The file this was read from, if any; walled processes can't open it.
    #[serde(skip)]
    pub source: Option<PathBuf>,
}

/// The wall around what the server starts for workspaces (steps on the server, plugins).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Isolation {
    /// `auto`: wall processes off where the kernel can (Linux's Landlock), start them
    /// anyway where it can't. `required`: don't start them without the wall. `off`: never.
    pub mode: String,
}

impl Default for Isolation {
    fn default() -> Self {
        Self { mode: "auto".into() }
    }
}

/// The Git program a workspace's runbooks are fetched with.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Git {
    /// The Git client.
    pub client: String,
    /// Seconds one fetch may take.
    pub timeout_seconds: u64,
    /// Allow repositories on this machine's own disk (`file://` and paths). Off: only
    /// `https://` and SSH, so a workspace's Admin can't point Git at the server's files.
    pub allow_local: bool,
    /// A file of certificate authorities to trust for `https://` repositories, for a
    /// Git server with a certificate from your own authority. Empty: the system's.
    pub ca_file: Option<String>,
    /// The program Git runs to get a token; empty means this opskills binary.
    pub askpass: String,
}

impl Default for Git {
    fn default() -> Self {
        Self { client: "git".into(), timeout_seconds: 120, allow_local: false, ca_file: None, askpass: String::new() }
    }
}

/// Prometheus metrics at `/metrics`. Off by default; when on, a scrape must send the
/// token (`Authorization: Bearer <token>`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Metrics {
    pub enabled: bool,
    /// What a scrape must send; at least 16 characters. Never printed.
    #[serde(skip_serializing)]
    pub token: Option<String>,
    /// An address of its own for `/metrics`, like `127.0.0.1:9101`; by default it is
    /// served on `server.listen`.
    pub listen: Option<String>,
    /// Count runs per runbook too, with the runbook's name as a label.
    pub runbook_labels: bool,
}

/// The shortest metrics token accepted.
pub const MIN_METRICS_TOKEN: usize = 16;

/// Where plugins come from. Installed plugins live in `<data dir>/plugins`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Plugins {
    /// The signed catalog of official plugins (its signature at the same URL plus `.sig`).
    pub catalog_url: String,
    /// The catalog's Ed25519 public key, base64. Change it only for a mirror you sign.
    pub catalog_key: String,
    /// A folder with more plugins, each in its own subfolder, managed by hand (offline).
    pub dir: Option<PathBuf>,
}

/// The public key of the official plugin catalog (opskills-app/plugins).
pub const OFFICIAL_CATALOG_KEY: &str = "id3YYw7sFhhWhpmBmn+z1ZyENeJRACv4g6QjVh+/5Us=";

impl Default for Plugins {
    fn default() -> Self {
        Self {
            catalog_url: "https://github.com/opskills-app/plugins/releases/download/catalog/catalog.json".into(),
            catalog_key: OFFICIAL_CATALOG_KEY.into(),
            dir: None,
        }
    }
}

/// The OpenSSH programs used to reach hosts without the agent.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ssh {
    /// The SSH client.
    pub client: String,
    /// The program that fetches a host's public keys.
    pub keyscan: String,
    /// The program SSH runs to get a password; empty means this opskills binary.
    pub askpass: String,
    /// Seconds to wait for a connection.
    pub connect_timeout_seconds: u64,
}

impl Default for Ssh {
    fn default() -> Self {
        Self { client: "ssh".into(), keyscan: "ssh-keyscan".into(), askpass: String::new(), connect_timeout_seconds: 15 }
    }
}

/// The SMTP server notifications are sent through. Email is off until `smtp_host` is set.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Email {
    pub smtp_host: Option<String>,
    pub smtp_port: u16,
    /// "starttls" (default, usually port 587), "tls" (port 465), or "none" (only for
    /// a relay on the same machine or network).
    pub security: String,
    pub username: Option<String>,
    /// Never written out by `opskills config`.
    #[serde(skip_serializing)]
    pub password: Option<String>,
    /// Sender, like "OpSkills <opskills@example.com>".
    pub from: Option<String>,
}

impl Default for Email {
    fn default() -> Self {
        Self { smtp_host: None, smtp_port: 587, security: "starttls".into(), username: None, password: None, from: None }
    }
}

impl Email {
    pub fn enabled(&self) -> bool {
        self.smtp_host.as_deref().is_some_and(|h| !h.is_empty())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    /// Address and port to listen on.
    pub listen: String,
    /// Public URL users reach the server at, used in links.
    pub public_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Data {
    /// Directory for the server identity, keys and (later) the database.
    pub dir: PathBuf,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Logs {
    /// "json" (default) or "pretty".
    pub format: String,
    /// Level or filter, e.g. "info" or "opskills=debug,info".
    pub level: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Auth {
    /// How long a sign-in lasts, in hours.
    pub session_hours: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Audit {
    /// How many days of audit log to keep, at most `MAX_AUDIT_RETENTION_DAYS`; older
    /// events are removed every hour.
    pub retention_days: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Runs {
    /// How many runs may execute at the same time; others wait in the queue.
    pub max_concurrent: usize,
    /// On a stop signal, how long to wait for the runs that are going before stopping,
    /// in seconds. Nothing new starts meanwhile. 0 stops at once.
    pub stop_wait_seconds: u64,
    /// The largest file a run can be given, in megabytes: 1 to 32.
    pub max_file_mb: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hosts {
    /// Folder with the agent packages offered for download. Missing packages are
    /// downloaded from the project's GitHub release instead.
    pub packages_dir: PathBuf,
}

impl Default for Hosts {
    fn default() -> Self {
        Self { packages_dir: PathBuf::from("/usr/share/opskills/packages") }
    }
}

impl Default for Auth {
    fn default() -> Self {
        Self { session_hours: 8 }
    }
}

impl Default for Audit {
    fn default() -> Self {
        Self { retention_days: 90 }
    }
}

impl Default for Runs {
    fn default() -> Self {
        Self { max_concurrent: 4, stop_wait_seconds: 0, max_file_mb: crate::uploads::MAX_FILE_MB }
    }
}

impl Default for Server {
    fn default() -> Self {
        Self { listen: "0.0.0.0:8080".into(), public_url: None }
    }
}

impl Default for Data {
    fn default() -> Self {
        Self { dir: PathBuf::from("/var/lib/opskills") }
    }
}

impl Default for Logs {
    fn default() -> Self {
        Self { format: "json".into(), level: "info".into() }
    }
}

impl Config {
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

/// Load the config file (explicit path, or the default path if present), then apply
/// environment overrides.
pub fn load(explicit: Option<&Path>) -> Result<Config> {
    let mut cfg = match explicit {
        Some(path) => Config { source: Some(path.to_path_buf()), ..read(path)? },
        None if Path::new(DEFAULT_CONFIG).exists() => Config { source: Some(PathBuf::from(DEFAULT_CONFIG)), ..read(Path::new(DEFAULT_CONFIG))? },
        None => Config::default(),
    };
    apply_env(&mut cfg, |key| std::env::var(key).ok())?;
    validate(&cfg)?;
    Ok(cfg)
}

fn read(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn apply_env(cfg: &mut Config, get: impl Fn(&str) -> Option<String>) -> Result<()> {
    if let Some(v) = get("OPSKILLS_SERVER__LISTEN") {
        cfg.server.listen = v;
    }
    if let Some(v) = get("OPSKILLS_SERVER__PUBLIC_URL") {
        cfg.server.public_url = Some(v).filter(|s| !s.is_empty());
    }
    if let Some(v) = get("OPSKILLS_DATA__DIR") {
        cfg.data.dir = PathBuf::from(v);
    }
    if let Some(v) = get("OPSKILLS_LOGS__FORMAT") {
        cfg.logs.format = v;
    }
    if let Some(v) = get("OPSKILLS_LOGS__LEVEL") {
        cfg.logs.level = v;
    }
    if let Some(v) = get("OPSKILLS_AUTH__SESSION_HOURS") {
        cfg.auth.session_hours = v.parse().context("OPSKILLS_AUTH__SESSION_HOURS must be a whole number")?;
    }
    if let Some(v) = get("OPSKILLS_HOSTS__PACKAGES_DIR") {
        cfg.hosts.packages_dir = PathBuf::from(v);
    }
    if let Some(v) = get("OPSKILLS_AUDIT__RETENTION_DAYS") {
        cfg.audit.retention_days = v.parse().context("OPSKILLS_AUDIT__RETENTION_DAYS must be a whole number")?;
    }
    if let Some(v) = get("OPSKILLS_RUNS__MAX_CONCURRENT") {
        cfg.runs.max_concurrent = v.parse().context("OPSKILLS_RUNS__MAX_CONCURRENT must be a whole number")?;
    }
    if let Some(v) = get("OPSKILLS_RUNS__MAX_FILE_MB") {
        cfg.runs.max_file_mb = v.parse().context("OPSKILLS_RUNS__MAX_FILE_MB must be a whole number of megabytes")?;
    }
    if let Some(v) = get("OPSKILLS_RUNS__STOP_WAIT_SECONDS") {
        cfg.runs.stop_wait_seconds = v.parse().context("OPSKILLS_RUNS__STOP_WAIT_SECONDS must be a whole number of seconds")?;
    }
    let some = |v: String| Some(v).filter(|s| !s.is_empty());
    if let Some(v) = get("OPSKILLS_EMAIL__SMTP_HOST") {
        cfg.email.smtp_host = some(v);
    }
    if let Some(v) = get("OPSKILLS_EMAIL__SMTP_PORT") {
        cfg.email.smtp_port = v.parse().context("OPSKILLS_EMAIL__SMTP_PORT must be a port number")?;
    }
    if let Some(v) = get("OPSKILLS_EMAIL__SECURITY") {
        cfg.email.security = v;
    }
    if let Some(v) = get("OPSKILLS_EMAIL__USERNAME") {
        cfg.email.username = some(v);
    }
    if let Some(v) = get("OPSKILLS_EMAIL__PASSWORD") {
        cfg.email.password = some(v);
    }
    if let Some(v) = get("OPSKILLS_EMAIL__FROM") {
        cfg.email.from = some(v);
    }
    if let Some(v) = get("OPSKILLS_SSH__CLIENT") {
        cfg.ssh.client = v;
    }
    if let Some(v) = get("OPSKILLS_SSH__KEYSCAN") {
        cfg.ssh.keyscan = v;
    }
    if let Some(v) = get("OPSKILLS_SSH__CONNECT_TIMEOUT_SECONDS") {
        cfg.ssh.connect_timeout_seconds = v.parse().context("OPSKILLS_SSH__CONNECT_TIMEOUT_SECONDS must be a whole number")?;
    }
    if let Some(v) = get("OPSKILLS_GIT__CLIENT") {
        cfg.git.client = v;
    }
    if let Some(v) = get("OPSKILLS_GIT__TIMEOUT_SECONDS") {
        cfg.git.timeout_seconds = v.parse().context("OPSKILLS_GIT__TIMEOUT_SECONDS must be a whole number")?;
    }
    if let Some(v) = get("OPSKILLS_GIT__CA_FILE") {
        cfg.git.ca_file = some(v);
    }
    if let Some(v) = get("OPSKILLS_GIT__ALLOW_LOCAL") {
        cfg.git.allow_local = v.parse().context("OPSKILLS_GIT__ALLOW_LOCAL must be true or false")?;
    }
    if let Some(v) = get("OPSKILLS_PLUGINS__CATALOG_URL") {
        cfg.plugins.catalog_url = v;
    }
    if let Some(v) = get("OPSKILLS_PLUGINS__CATALOG_KEY") {
        cfg.plugins.catalog_key = v;
    }
    if let Some(v) = get("OPSKILLS_PLUGINS__DIR") {
        cfg.plugins.dir = Some(v.into());
    }
    let yes = |key: &str, v: String| match v.trim().to_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" | "" => Ok(false),
        _ => Err(anyhow::anyhow!("{key} must be true or false, got {v:?}")),
    };
    if let Some(v) = get("OPSKILLS_ISOLATION__MODE") {
        cfg.isolation.mode = v;
    }
    if let Some(v) = get("OPSKILLS_METRICS__ENABLED") {
        cfg.metrics.enabled = yes("OPSKILLS_METRICS__ENABLED", v)?;
    }
    if let Some(v) = get("OPSKILLS_METRICS__TOKEN") {
        cfg.metrics.token = some(v);
    }
    if let Some(v) = get("OPSKILLS_METRICS__LISTEN") {
        cfg.metrics.listen = some(v);
    }
    if let Some(v) = get("OPSKILLS_METRICS__RUNBOOK_LABELS") {
        cfg.metrics.runbook_labels = yes("OPSKILLS_METRICS__RUNBOOK_LABELS", v)?;
    }
    Ok(())
}

/// The longest the audit log is kept.
pub const MAX_AUDIT_RETENTION_DAYS: u64 = 90;

pub(crate) fn validate(cfg: &Config) -> Result<()> {
    cfg.server
        .listen
        .parse::<std::net::SocketAddr>()
        .with_context(|| format!("server.listen must be an address like 0.0.0.0:8080, got {:?}", cfg.server.listen))?;
    anyhow::ensure!(
        cfg.logs.format == "json" || cfg.logs.format == "pretty",
        "logs.format must be \"json\" or \"pretty\", got {:?}",
        cfg.logs.format
    );
    anyhow::ensure!((1..=720).contains(&cfg.auth.session_hours), "auth.session_hours must be 1 to 720");
    anyhow::ensure!((1..=64).contains(&cfg.runs.max_concurrent), "runs.max_concurrent must be 1 to 64");
    anyhow::ensure!(cfg.runs.stop_wait_seconds <= 86_400, "runs.stop_wait_seconds must be at most 86400 (one day)");
    anyhow::ensure!((1..=crate::uploads::MAX_FILE_MB).contains(&cfg.runs.max_file_mb), "runs.max_file_mb must be 1 to {}", crate::uploads::MAX_FILE_MB);
    anyhow::ensure!(
        (1..=MAX_AUDIT_RETENTION_DAYS).contains(&cfg.audit.retention_days),
        "audit.retention_days must be 1 to {MAX_AUDIT_RETENTION_DAYS}"
    );
    let e = &cfg.email;
    anyhow::ensure!(
        ["starttls", "tls", "none"].contains(&e.security.as_str()),
        "email.security must be \"starttls\", \"tls\" or \"none\", got {:?}",
        e.security
    );
    if e.enabled() {
        let from = e.from.as_deref().context("email.from is required when email.smtp_host is set, like \"OpSkills <opskills@example.com>\"")?;
        from.parse::<lettre::message::Mailbox>().map_err(|err| anyhow::anyhow!("email.from {from:?} is not an address: {err}"))?;
        anyhow::ensure!(e.username.is_some() == e.password.is_some(), "set both email.username and email.password, or neither");
    }
    anyhow::ensure!(
        crate::isolation::Mode::parse(&cfg.isolation.mode).is_some(),
        "isolation.mode must be \"auto\", \"required\" or \"off\", got {:?}",
        cfg.isolation.mode
    );
    let m = &cfg.metrics;
    if m.enabled {
        let token = m.token.as_deref().unwrap_or("");
        anyhow::ensure!(
            token.chars().count() >= MIN_METRICS_TOKEN && !token.chars().any(char::is_whitespace),
            "metrics.token must be at least {MIN_METRICS_TOKEN} characters without spaces when metrics are on; make one with: openssl rand -hex 24"
        );
    }
    if let Some(listen) = &m.listen {
        listen.parse::<std::net::SocketAddr>().with_context(|| format!("metrics.listen must be an address like 127.0.0.1:9101, got {listen:?}"))?;
        anyhow::ensure!(listen != &cfg.server.listen, "metrics.listen must differ from server.listen; leave it out to serve /metrics on server.listen");
    }
    Ok(())
}

/// Remove every OPSKILLS_* variable from this process's environment.
pub fn scrub_environment() {
    let keys: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| k.starts_with("OPSKILLS_"))
        .collect();
    for key in keys {
        // SAFETY: called from main before the async runtime or any other thread starts.
        unsafe { std::env::remove_var(key) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let cfg = Config::default();
        validate(&cfg).unwrap();
        assert_eq!(cfg.server.listen, "0.0.0.0:8080");
    }

    #[test]
    fn env_overrides_file_values() {
        let mut cfg: Config = toml::from_str("[server]\nlisten = \"127.0.0.1:9000\"\n").unwrap();
        apply_env(&mut cfg, |k| match k {
            "OPSKILLS_SERVER__LISTEN" => Some("0.0.0.0:7000".into()),
            "OPSKILLS_LOGS__FORMAT" => Some("pretty".into()),
            "OPSKILLS_PLUGINS__CATALOG_URL" => Some("https://mirror.example/catalog.json".into()),
            "OPSKILLS_PLUGINS__DIR" => Some("/opt/opskills/plugins".into()),
            "OPSKILLS_SSH__CONNECT_TIMEOUT_SECONDS" => Some("30".into()),
            "OPSKILLS_METRICS__ENABLED" => Some("true".into()),
            "OPSKILLS_METRICS__TOKEN" => Some("scrape-token-0123456789".into()),
            "OPSKILLS_METRICS__LISTEN" => Some("127.0.0.1:9101".into()),
            _ => None,
        })
        .unwrap();
        assert!(cfg.metrics.enabled && cfg.metrics.token.as_deref() == Some("scrape-token-0123456789") && cfg.metrics.listen.as_deref() == Some("127.0.0.1:9101"));
        assert!(!cfg.metrics.runbook_labels);
        assert!(apply_env(&mut cfg, |k| (k == "OPSKILLS_METRICS__ENABLED").then(|| "maybe".to_string())).is_err());
        assert_eq!(cfg.server.listen, "0.0.0.0:7000");
        assert_eq!(cfg.logs.format, "pretty");
        assert_eq!(cfg.plugins.catalog_url, "https://mirror.example/catalog.json");
        assert_eq!(cfg.plugins.catalog_key, OFFICIAL_CATALOG_KEY, "unset keys keep their defaults");
        assert_eq!(cfg.plugins.dir.as_deref(), Some(std::path::Path::new("/opt/opskills/plugins")));
        assert_eq!(cfg.ssh.connect_timeout_seconds, 30);
    }

    #[test]
    fn email_settings_are_checked_and_the_password_is_never_printed() {
        let mut cfg = Config::default();
        apply_env(&mut cfg, |k| match k {
            "OPSKILLS_EMAIL__SMTP_HOST" => Some("smtp.example.com".into()),
            "OPSKILLS_EMAIL__USERNAME" => Some("ops".into()),
            "OPSKILLS_EMAIL__PASSWORD" => Some("hunter2-smtp".into()),
            _ => None,
        })
        .unwrap();
        assert!(validate(&cfg).is_err(), "from is required");
        cfg.email.from = Some("OpSkills <ops@example.com>".into());
        validate(&cfg).unwrap();
        assert!(cfg.email.enabled());
        let printed = cfg.to_toml();
        assert!(printed.contains("smtp.example.com") && !printed.contains("hunter2-smtp"), "{printed}");
        cfg.email.security = "ssl".into();
        assert!(validate(&cfg).is_err());
        cfg.email.security = "tls".into();
        cfg.email.password = None;
        assert!(validate(&cfg).is_err(), "username without password");
        assert!(!Config::default().email.enabled());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Config>("[server]\nlistn = \"x\"\n").is_err());
    }

    #[test]
    fn bad_values_are_rejected() {
        let mut cfg = Config::default();
        cfg.logs.format = "xml".into();
        assert!(validate(&cfg).is_err());
        cfg = Config::default();
        cfg.server.listen = "8080".into();
        assert!(validate(&cfg).is_err());
        cfg = Config::default();
        cfg.audit.retention_days = 91;
        assert!(validate(&cfg).unwrap_err().to_string().contains("1 to 90"));
        cfg.audit.retention_days = 30;
        assert!(validate(&cfg).is_ok());
    }
}
