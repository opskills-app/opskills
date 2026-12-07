//! A workspace as files: what an archive holds besides the runbooks.
//!
//! Like a runbook's file, each is YAML with the API's field names, holds nothing a
//! server made up (no ids, no times, no state), leaves out whatever has its usual value,
//! and is written the same every time. Secrets are in them by name only, and an inbound
//! webhook without its address: the address is a secret, and a new home gives a new one.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_norway::Value;

use crate::model::{Connection, HostSsh, InventorySource, Retention, Role, Secret, SourceHost, SourceInput, SourceKind, SourceSsh, SshAuth, TagRule, Webhook, Workspace, DEFAULT_INTERVAL};
use crate::runbook_file::{explain, text, word, Map};

pub const ARCHIVE_FORMAT: &str = "workspace-archive/v1";
pub const WORKSPACE_FORMAT: &str = "workspace/v1";
pub const SOURCE_FORMAT: &str = "inventory-source/v1";
pub const WEBHOOKS_FORMAT: &str = "webhooks/v1";
pub const MEMBERS_FORMAT: &str = "members/v1";
pub const SECRETS_FORMAT: &str = "secrets/v1";
pub const CONNECTIONS_FORMAT: &str = "connections/v1";

pub const WORKSPACE_FILE: &str = "workspace.yaml";
pub const WEBHOOKS_FILE: &str = "webhooks.yaml";
pub const MEMBERS_FILE: &str = "members.yaml";
pub const SECRETS_FILE: &str = "secrets.yaml";
pub const CONNECTIONS_FILE: &str = "connections.yaml";
pub const SECRET_VALUES_FILE: &str = "secrets.enc";
pub const RUNBOOKS_FOLDER: &str = "runbooks/";
pub const INVENTORY_FOLDER: &str = "inventory/";

fn number(n: u64) -> Value {
    Value::Number(n.into())
}

/// A moment as archives write it: `2026-12-01T03:15:00Z`.
pub fn moment(ms: u64) -> String {
    i64::try_from(ms).ok().and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis).map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).unwrap_or_default()
}

/// How much an archive holds: for people, and for the first look an import takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct Contains {
    #[serde(default)]
    pub runbooks: usize,
    #[serde(default)]
    pub inventory_sources: usize,
    #[serde(default)]
    pub webhooks: usize,
    #[serde(default)]
    pub members: usize,
    #[serde(default)]
    pub secrets: usize,
    #[serde(default)]
    pub connections: usize,
    /// Whether the vault's values are in it, encrypted with a passphrase.
    #[serde(default)]
    pub secret_values: bool,
}

/// An archive's `manifest.yaml`: what it is, and where it came from. Only its first
/// line decides anything; the rest is there to be read.
#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub opskills: String,
    /// The OpSkills version that wrote the archive.
    #[serde(default)]
    pub version: String,
    /// The id of the workspace it was made from.
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub exported_at: String,
    #[serde(default)]
    pub contains: Contains,
}

pub fn manifest(version: &str, ws: &Workspace, exported_at_ms: u64, contains: &Contains) -> String {
    let Contains { runbooks, inventory_sources, webhooks, members, secrets, connections, secret_values } = contains;
    let mut c = Map::default();
    c.put("runbooks", number(*runbooks as u64));
    c.put("inventory_sources", number(*inventory_sources as u64));
    c.put("webhooks", number(*webhooks as u64));
    c.put("members", number(*members as u64));
    c.put("secrets", number(*secrets as u64));
    c.put("connections", number(*connections as u64));
    c.put("secret_values", Value::Bool(*secret_values));
    let mut m = Map::default();
    m.put("opskills", text(ARCHIVE_FORMAT));
    m.put("version", text(version));
    m.put("workspace", text(&ws.slug));
    m.put("name", text(&ws.name));
    m.put("exported_at", text(&moment(exported_at_ms)));
    m.put("contains", c.done());
    crate::yaml::write(&m.done())
}

/// Read one of an archive's files as `T`, saying where it goes wrong.
fn read<T: DeserializeOwned>(content: &str) -> Result<T, String> {
    serde_norway::from_str::<T>(content).map_err(|e| explain(&e))
}

fn check_format(found: &str, expected: &str) -> Result<(), String> {
    if found.trim() == expected { Ok(()) } else { Err(format!("This file is written as {:?}; this version of OpSkills reads {expected}.", found.trim())) }
}

pub fn read_manifest(content: &str) -> Result<Manifest, String> {
    let m: Manifest = read(content)?;
    if m.opskills.trim() != ARCHIVE_FORMAT {
        return Err(format!("This archive is written as {:?}; this version of OpSkills reads {ARCHIVE_FORMAT}.", m.opskills.trim()));
    }
    Ok(m)
}

/// An archive's `workspace.yaml`: the workspace's own settings.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDoc {
    pub opskills: String,
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tag_rules: Vec<TagRule>,
    /// How long it keeps runs; left out, it follows the server's default.
    #[serde(default)]
    pub retention: Option<Retention>,
}

fn tag_rule(rule: &TagRule) -> Value {
    let TagRule { filter, tags } = rule;
    let mut m = Map::default();
    m.put("filter", text(filter));
    m.texts("tags", tags);
    m.done()
}

fn retention(r: &Retention) -> Value {
    let Retention { runs_days, output_days, keep_last } = r;
    let mut m = Map::default();
    m.opt_number("runs_days", runs_days.map(u64::from));
    m.opt_number("output_days", output_days.map(u64::from));
    // Always written: a workspace that keeps everything still has a policy of its own.
    m.put("keep_last", number(u64::from(*keep_last)));
    m.done()
}

/// The workspace's settings as a file. Every field is named, so a field added to a
/// workspace later doesn't compile until someone decides how an archive holds it.
pub fn workspace(ws: &Workspace) -> String {
    let Workspace { slug, name, description, created_at: _, tag_rules, retention: keeps, run_on_server: _ } = ws;
    let mut m = Map::default();
    m.put("opskills", text(WORKSPACE_FORMAT));
    m.put("slug", text(slug));
    m.put("name", text(name));
    m.text("description", description);
    m.list("tag_rules", tag_rules.iter().map(tag_rule).collect());
    if let Some(r) = keeps {
        m.put("retention", retention(r));
    }
    crate::yaml::write(&m.done())
}

/// What an import compares of a workspace's settings: the parts it would change. The
/// id, name and description of a workspace that is already there stay its own.
pub fn workspace_settings(ws: &Workspace) -> String {
    let mut m = Map::default();
    m.list("tag_rules", ws.tag_rules.iter().map(tag_rule).collect());
    if let Some(r) = &ws.retention {
        m.put("retention", retention(r));
    }
    let doc = m.done();
    if doc.as_mapping().is_some_and(|m| m.is_empty()) { String::new() } else { crate::yaml::write(&doc) }
}

pub fn read_workspace(content: &str) -> Result<WorkspaceDoc, String> {
    let doc: WorkspaceDoc = read(content)?;
    check_format(&doc.opskills, WORKSPACE_FORMAT)?;
    Ok(doc)
}

fn host_ssh(ssh: &HostSsh) -> Map {
    let HostSsh { address, user, port, host_keys } = ssh;
    let mut m = Map::default();
    m.opt_text("address", address);
    m.opt_text("user", user);
    m.opt_number("port", port.map(u64::from));
    m.texts("host_keys", host_keys);
    m
}

fn source_host(host: &SourceHost) -> Value {
    let SourceHost { name, hostname, tags, attributes, ssh } = host;
    let mut m = Map::default();
    m.put("name", text(name));
    m.text("hostname", hostname);
    m.texts("tags", tags);
    m.pairs("attributes", attributes);
    if let Some(ssh) = ssh {
        m.part("ssh", host_ssh(ssh));
    }
    m.done()
}

/// An inventory source as a file: where it gets its hosts and how they are reached, with
/// its secrets by name. Not the hosts it found, nor the keys pinned for them: those are
/// what a server sees, and the new one will see for itself.
pub fn source(src: &InventorySource) -> String {
    let InventorySource { id: _, workspace: _, name, kind, interval_seconds, enabled, created_at: _, updated_at: _, updated_by: _, ssh } = src;
    let mut m = Map::default();
    m.put("opskills", text(SOURCE_FORMAT));
    m.put("name", text(name));
    match kind {
        SourceKind::Static { hosts } => {
            m.put("type", text("static"));
            m.put("hosts", Value::Sequence(hosts.iter().map(source_host).collect()));
        }
        SourceKind::Url { url, header, secret } => {
            m.put("type", text("url"));
            m.put("url", text(url));
            m.opt_text("header", header);
            m.opt_text("secret", secret);
        }
        SourceKind::Program { command, args, config, secrets } => {
            m.put("type", text("program"));
            m.put("command", text(command));
            m.texts("args", args);
            m.pairs("config", config);
            m.texts("secrets", secrets);
        }
        SourceKind::Plugin { plugin, source, settings, connection } => {
            m.put("type", text("plugin"));
            m.put("plugin", text(plugin));
            m.opt_text("source", source);
            m.opt_text("connection", connection);
            m.pairs("settings", settings);
        }
    }
    if *interval_seconds != DEFAULT_INTERVAL {
        m.put("interval_seconds", number(*interval_seconds));
    }
    m.off("enabled", *enabled);
    if let Some(SourceSsh { user, port, auth, secret, sudo, jump }) = ssh {
        let mut s = Map::default();
        if user != "root" {
            s.put("user", text(user));
        }
        if *port != 22 {
            s.put("port", number(u64::from(*port)));
        }
        if *auth != SshAuth::default() {
            s.put("auth", word(auth));
        }
        s.put("secret", text(secret));
        s.off("sudo", *sudo);
        if let Some(crate::model::SshJump { host, port, user, secret, host_keys }) = jump {
            let mut j = Map::default();
            j.put("host", text(host));
            if *port != 22 {
                j.put("port", number(u64::from(*port)));
            }
            if user != "root" {
                j.put("user", text(user));
            }
            j.put("secret", text(secret));
            j.texts("host_keys", host_keys);
            s.put("jump", j.done());
        }
        m.put("ssh", s.done());
    }
    crate::yaml::write(&m.done())
}

/// An inventory source's file as the API takes a source. A field its type doesn't have
/// is refused, as the API refuses it.
pub fn read_source(content: &str) -> Result<SourceInput, String> {
    let mut v: serde_json::Value = read(content)?;
    let Some(fields) = v.as_object_mut() else { return Err("An inventory source's file is a mapping, starting with `opskills: inventory-source/v1`.".into()) };
    match fields.remove("opskills") {
        Some(serde_json::Value::String(format)) => check_format(&format, SOURCE_FORMAT)?,
        _ => return Err(format!("This has no `opskills: {SOURCE_FORMAT}` line, so it isn't read as an inventory source.")),
    }
    crate::model::check_source_fields(&v)?;
    serde_json::from_value(v).map_err(|e| format!("{e}."))
}

/// One inbound webhook in an archive: which runbook it starts and how a call's body
/// becomes its inputs. Its address is not here.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookDoc {
    /// The slug of the runbook it starts.
    pub runbook: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub signed: bool,
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebhooksDoc {
    opskills: String,
    #[serde(default)]
    webhooks: Vec<WebhookDoc>,
}

/// One webhook as an archive writes it, for the runbook with this slug.
pub fn webhook(runbook: &str, hook: &Webhook) -> Value {
    // What a server made up stays behind: the id, the address, what was delivered.
    let Webhook { id: _, runbook_id: _, name, enabled, inputs, signed, created_at: _, deliveries: _ } = hook;
    let mut m = Map::default();
    m.put("runbook", text(runbook));
    m.put("name", text(name));
    m.off("enabled", *enabled);
    m.flag("signed", *signed);
    m.pairs("inputs", inputs);
    m.done()
}

/// The workspace's inbound webhooks, each with its runbook's slug, ordered by runbook
/// and then name.
pub fn webhooks(hooks: &[(String, Webhook)]) -> String {
    let mut sorted: Vec<&(String, Webhook)> = hooks.iter().collect();
    sorted.sort_by(|a, b| (&a.0, a.1.name.to_lowercase()).cmp(&(&b.0, b.1.name.to_lowercase())));
    let mut m = Map::default();
    m.put("opskills", text(WEBHOOKS_FORMAT));
    m.put("webhooks", Value::Sequence(sorted.iter().map(|(slug, hook)| webhook(slug, hook)).collect()));
    crate::yaml::write(&m.done())
}

pub fn read_webhooks(content: &str) -> Result<Vec<WebhookDoc>, String> {
    let doc: WebhooksDoc = read(content)?;
    check_format(&doc.opskills, WEBHOOKS_FORMAT)?;
    Ok(doc.webhooks)
}

/// A member of the workspace in an archive: an account's name and its role here.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberDoc {
    pub name: String,
    pub role: Role,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MembersDoc {
    opskills: String,
    #[serde(default)]
    members: Vec<MemberDoc>,
}

/// The workspace's members and their roles, ordered by name.
pub fn members(members: &[(String, Role)]) -> String {
    let mut sorted: Vec<&(String, Role)> = members.iter().collect();
    sorted.sort();
    let mut m = Map::default();
    m.put("opskills", text(MEMBERS_FORMAT));
    m.put(
        "members",
        Value::Sequence(
            sorted
                .iter()
                .map(|(name, role)| {
                    let mut one = Map::default();
                    one.put("name", text(name));
                    one.put("role", text(role.as_str()));
                    one.done()
                })
                .collect(),
        ),
    );
    crate::yaml::write(&m.done())
}

pub fn read_members(content: &str) -> Result<Vec<MemberDoc>, String> {
    let doc: MembersDoc = read(content)?;
    check_format(&doc.opskills, MEMBERS_FORMAT)?;
    Ok(doc.members)
}

/// A secret of the workspace's vault in an archive: its name and what it is. Never its value.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretDoc {
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub description: String,
}

/// An archive's `secrets.yaml`: the names a new home must fill in.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretsDoc {
    opskills: String,
    /// The workspace's own vault.
    #[serde(default)]
    pub secrets: Vec<SecretDoc>,
    /// Shared secrets the workspace uses, as `shared/<path>`: a server admin's to add.
    #[serde(default)]
    pub shared: Vec<String>,
}

/// The names in the workspace's vault, and the shared secrets it uses, both in order.
pub fn secrets(vault: &[Secret], shared: &[String]) -> String {
    let mut sorted: Vec<&Secret> = vault.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut m = Map::default();
    m.put("opskills", text(SECRETS_FORMAT));
    m.put(
        "secrets",
        Value::Sequence(
            sorted
                .iter()
                .map(|s| {
                    // Not when or by whom, nor whether it has a value yet: a name and what it is for.
                    let Secret { name, workspace: _, kind, description, created_at: _, updated_at: _, updated_by: _, needs_value: _ } = s;
                    let mut one = Map::default();
                    one.put("name", text(name));
                    if kind != "other" {
                        one.put("kind", text(kind));
                    }
                    one.text("description", description);
                    one.done()
                })
                .collect(),
        ),
    );
    let mut shared: Vec<String> = shared.to_vec();
    shared.sort();
    shared.dedup();
    m.texts("shared", &shared);
    crate::yaml::write(&m.done())
}

pub fn read_secrets(content: &str) -> Result<SecretsDoc, String> {
    let doc: SecretsDoc = read(content)?;
    check_format(&doc.opskills, SECRETS_FORMAT)?;
    Ok(doc)
}

/// A plugin connection in an archive: its name, its plugin and its settings, secrets by
/// name. Whether it is its plugin's default here goes with it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionDoc {
    pub name: String,
    pub plugin: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionsDoc {
    opskills: String,
    #[serde(default)]
    connections: Vec<ConnectionDoc>,
}

/// One connection as an archive has it.
pub fn connection(c: &Connection) -> Value {
    let mut one = Map::default();
    one.put("name", text(&c.name));
    one.put("plugin", text(&c.plugin));
    if !c.description.is_empty() {
        one.put("description", text(&c.description));
    }
    one.flag("default", c.default);
    one.pairs("settings", &c.settings);
    one.done()
}

/// The workspace's connections, by plugin, then name.
pub fn connections(list: &[Connection]) -> String {
    let mut sorted: Vec<&Connection> = list.iter().collect();
    sorted.sort_by(|a, b| (&a.plugin, &a.name).cmp(&(&b.plugin, &b.name)));
    let mut m = Map::default();
    m.put("opskills", text(CONNECTIONS_FORMAT));
    m.put("connections", Value::Sequence(sorted.into_iter().map(connection).collect()));
    crate::yaml::write(&m.done())
}

pub fn read_connections(content: &str) -> Result<Vec<ConnectionDoc>, String> {
    let doc: ConnectionsDoc = read(content)?;
    check_format(&doc.opskills, CONNECTIONS_FORMAT)?;
    Ok(doc.connections)
}

/// A file name for something with this name: `Web servers` gives `web-servers`, and a
/// name already taken gets a number.
pub fn file_stem(name: &str, taken: &[String]) -> String {
    let base = crate::model::slug_from_name(name);
    crate::model::free_slug(&base, |s| taken.iter().any(|t| t == s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> Workspace {
        Workspace {
            slug: "shop".into(),
            name: "Shop: web".into(),
            description: "Everything the shop runs on.".into(),
            created_at: 1,
            tag_rules: vec![TagRule { filter: "os:debian*".into(), tags: vec!["debian".into(), "apt".into()] }],
            retention: Some(Retention { runs_days: Some(90), output_days: Some(30), keep_last: 20 }),
            run_on_server: true,
        }
    }

    #[test]
    fn a_workspace_reads_back_as_it_was_written() {
        let written = workspace(&ws());
        assert_eq!(
            written,
            "opskills: workspace/v1\nslug: shop\nname: \"Shop: web\"\ndescription: Everything the shop runs on.\ntag_rules:\n  - filter: os:debian*\n    tags:\n      - debian\n      - apt\nretention:\n  runs_days: 90\n  output_days: 30\n  keep_last: 20\n"
        );
        let back = read_workspace(&written).unwrap();
        assert_eq!((back.slug.as_str(), back.name.as_str(), back.description.as_str()), ("shop", "Shop: web", "Everything the shop runs on."));
        assert_eq!((back.tag_rules, back.retention), (ws().tag_rules, ws().retention));
        // A workspace with nothing set is three lines, and follows the server's default.
        let bare = Workspace { description: String::new(), tag_rules: vec![], retention: None, ..ws() };
        assert_eq!(workspace(&bare), "opskills: workspace/v1\nslug: shop\nname: \"Shop: web\"\n");
        assert_eq!(read_workspace(&workspace(&bare)).unwrap().retention, None);
        assert_eq!(workspace_settings(&bare), "");
        // One that keeps everything still says so.
        let keeps = Workspace { retention: Some(Retention::default()), ..bare };
        assert_eq!(workspace_settings(&keeps), "retention:\n  keep_last: 20\n");
        assert!(read_workspace("opskills: workspace/v2\nslug: a\nname: A\n").unwrap_err().contains("reads workspace/v1"));
        assert!(read_workspace("opskills: workspace/v1\nslug: a\nname: A\nowner: me\n").unwrap_err().starts_with("Line 4: unknown field `owner`"));
    }

    fn source_of(kind: SourceKind, ssh: Option<SourceSsh>) -> InventorySource {
        InventorySource { id: "s1".into(), workspace: "shop".into(), name: "Web servers".into(), kind, interval_seconds: DEFAULT_INTERVAL, enabled: true, created_at: 1, updated_at: 2, updated_by: Some("maria".into()), ssh }
    }

    #[test]
    fn every_kind_of_source_reads_back_as_it_was_written() {
        let host = SourceHost {
            name: "web-1".into(),
            hostname: "web-1.internal".into(),
            tags: vec!["web".into()],
            attributes: [("env".to_string(), "prod".to_string())].into(),
            ssh: Some(HostSsh { address: Some("10.0.0.5".into()), user: Some("ops".into()), port: Some(2201), host_keys: vec!["SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into()] }),
        };
        let ssh = SourceSsh { user: "deploy".into(), port: 2222, auth: SshAuth::Password, secret: "ssh/DEPLOY_PASSWORD".into(), sudo: false, jump: Some(crate::model::SshJump { host: "bastion.acme.example".into(), port: 2200, user: "hop".into(), secret: "ssh/BASTION_KEY".into(), host_keys: vec!["SHA256:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB".into()] }) };
        let kinds = vec![
            SourceKind::Static { hosts: vec![host, SourceHost { name: "web-2".into(), hostname: String::new(), tags: vec![], attributes: BTreeMap::new(), ssh: None }] },
            SourceKind::Static { hosts: vec![] },
            SourceKind::Url { url: "https://cmdb.acme.example/hosts.json".into(), header: Some("X-Api-Key".into()), secret: Some("CMDB_KEY".into()) },
            SourceKind::Url { url: "https://cmdb.acme.example/hosts.json".into(), header: None, secret: None },
            SourceKind::Program { command: "/opt/acme/list-hosts".into(), args: vec!["--all".into()], config: [("REGION".to_string(), "eu-west-1".to_string())].into(), secrets: vec!["shared/acme/TOKEN".into()] },
            SourceKind::Plugin { plugin: "ec2".into(), source: None, settings: [("region".to_string(), "eu-west-1".to_string())].into(), connection: None },
        ];
        for kind in kinds {
            for ssh in [None, Some(ssh.clone())] {
                let mut src = source_of(kind.clone(), ssh);
                src.interval_seconds = 60;
                src.enabled = false;
                let written = source(&src);
                let back = read_source(&written).unwrap_or_else(|e| panic!("{e}\n{written}"));
                let again = InventorySource { name: back.name, kind: back.kind, interval_seconds: back.interval_seconds.unwrap_or(DEFAULT_INTERVAL), enabled: back.enabled.unwrap_or(true), ssh: back.ssh, ..src.clone() };
                assert_eq!(source(&again), written);
            }
        }
        // What has its usual value is left out.
        let plain = source(&source_of(SourceKind::Url { url: "https://cmdb.acme.example/hosts.json".into(), header: None, secret: None }, Some(SourceSsh { user: "root".into(), port: 22, auth: SshAuth::Key, secret: "ssh/OPS_KEY".into(), sudo: true, jump: None })));
        assert_eq!(plain, "opskills: inventory-source/v1\nname: Web servers\ntype: url\nurl: https://cmdb.acme.example/hosts.json\nssh:\n  secret: ssh/OPS_KEY\n");
        // What isn't a source's file says why.
        assert!(read_source("name: x\ntype: static\nhosts: []\n").unwrap_err().contains("no `opskills: inventory-source/v1` line"));
        assert!(read_source(&plain.replace("url: https", "token: abc\nurl: https")).unwrap_err().contains("has no field \"token\""));
        assert!(read_source(&plain.replace("type: url", "type: ldap")).unwrap_err().contains("is not a source type"));
        assert!(read_source(&plain.replace("  secret: ssh/OPS_KEY", "  secret: ssh/OPS_KEY\n  password: hunter2")).unwrap_err().contains("password"));
    }

    #[test]
    fn webhooks_members_and_secrets_read_back_in_order() {
        let hook = |name: &str, signed: bool| Webhook { id: "abc".into(), runbook_id: "r1".into(), name: name.into(), enabled: !signed, inputs: [("version".to_string(), "release.tag_name".to_string())].into(), signed, created_at: 1, deliveries: vec![] };
        let written = webhooks(&[("restart-web".to_string(), hook("GitHub push", false)), ("deploy".to_string(), hook("Acme CI", true))]);
        assert_eq!(
            written,
            "opskills: webhooks/v1\nwebhooks:\n  - runbook: deploy\n    name: Acme CI\n    enabled: false\n    signed: true\n    inputs:\n      version: release.tag_name\n  - runbook: restart-web\n    name: GitHub push\n    inputs:\n      version: release.tag_name\n"
        );
        let back = read_webhooks(&written).unwrap();
        assert_eq!(back[0], WebhookDoc { runbook: "deploy".into(), name: "Acme CI".into(), enabled: false, signed: true, inputs: [("version".to_string(), "release.tag_name".to_string())].into() });
        assert!(back[1].enabled && !back[1].signed);
        assert_eq!(webhooks(&[]), "opskills: webhooks/v1\nwebhooks: []\n");
        assert!(read_webhooks("opskills: webhooks/v1\nwebhooks:\n  - runbook: a\n    name: b\n    url: https://x\n").unwrap_err().contains("unknown field `url`"));

        let written = members(&[("zoe".to_string(), Role::Viewer), ("maria".to_string(), Role::Admin)]);
        assert_eq!(written, "opskills: members/v1\nmembers:\n  - name: maria\n    role: admin\n  - name: zoe\n    role: viewer\n");
        assert_eq!(read_members(&written).unwrap(), [MemberDoc { name: "maria".into(), role: Role::Admin }, MemberDoc { name: "zoe".into(), role: Role::Viewer }]);
        assert!(read_members("opskills: members/v1\nmembers:\n  - name: a\n    role: owner\n").unwrap_err().contains("unknown variant `owner`"));

        let secret = |name: &str, kind: &str| Secret { name: name.into(), workspace: "shop".into(), kind: kind.into(), description: "For the shop".into(), created_at: 1, updated_at: 2, updated_by: Some("maria".into()), needs_value: false };
        let written = secrets(&[secret("prod/db/DB_PASSWORD", "password"), secret("API_TOKEN", "other")], &["shared/ssh/OPS_KEY".into(), "shared/acme/TOKEN".into(), "shared/ssh/OPS_KEY".into()]);
        assert_eq!(
            written,
            "opskills: secrets/v1\nsecrets:\n  - name: API_TOKEN\n    description: For the shop\n  - name: prod/db/DB_PASSWORD\n    kind: password\n    description: For the shop\nshared:\n  - shared/acme/TOKEN\n  - shared/ssh/OPS_KEY\n"
        );
        let back = read_secrets(&written).unwrap();
        assert_eq!(back.secrets.iter().map(|s| (s.name.as_str(), s.kind.as_deref())).collect::<Vec<_>>(), [("API_TOKEN", None), ("prod/db/DB_PASSWORD", Some("password"))]);
        assert_eq!(back.shared, ["shared/acme/TOKEN", "shared/ssh/OPS_KEY"]);
        assert!(read_secrets("opskills: secrets/v1\nsecrets:\n  - name: A\n    value: hunter2\n").unwrap_err().contains("unknown field `value`"));
    }

    #[test]
    fn connections_are_written_by_plugin_and_name_and_read_back() {
        let c = |name: &str, plugin: &str, default: bool, settings: &[(&str, &str)]| Connection {
            workspace: "shop".into(),
            name: name.into(),
            plugin: plugin.into(),
            description: if name == "acme-jira" { "Acme's Jira, for incidents".into() } else { String::new() },
            settings: settings.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            default,
            created_at: 1,
            updated_at: 2,
            updated_by: Some("maria".into()),
        };
        let written = connections(&[
            c("snow-test", "servicenow", false, &[("INSTANCE", "https://acme-test.service-now.example")]),
            c("acme-jira", "jira", true, &[("SITE", "https://acme.atlassian.example"), ("TOKEN", "jira/TOKEN"), ("PORT", "8443")]),
        ]);
        assert_eq!(
            written,
            "opskills: connections/v1\nconnections:\n  - name: acme-jira\n    plugin: jira\n    description: Acme's Jira, for incidents\n    default: true\n    settings:\n      PORT: \"8443\"\n      SITE: https://acme.atlassian.example\n      TOKEN: jira/TOKEN\n  - name: snow-test\n    plugin: servicenow\n    settings:\n      INSTANCE: https://acme-test.service-now.example\n"
        );
        let back = read_connections(&written).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!((back[0].name.as_str(), back[0].plugin.as_str(), back[0].default, back[0].settings["PORT"].as_str()), ("acme-jira", "jira", true, "8443"));
        assert!(!back[1].default);
        assert!(read_connections("opskills: connections/v1\nconnections:\n  - name: a\n    plugin: jira\n    token: x\n").unwrap_err().contains("unknown field `token`"));
        assert!(read_connections("opskills: connections/v2\n").unwrap_err().contains("reads connections/v1"));
    }

    #[test]
    fn a_manifest_says_what_the_archive_is() {
        let written = manifest("0.31.0", &ws(), 1_796_000_000_000, &Contains { runbooks: 12, inventory_sources: 2, webhooks: 3, members: 4, secrets: 5, connections: 6, secret_values: true });
        assert_eq!(
            written,
            "opskills: workspace-archive/v1\nversion: \"0.31.0\"\nworkspace: shop\nname: \"Shop: web\"\nexported_at: \"2026-11-30T00:53:20Z\"\ncontains:\n  runbooks: 12\n  inventory_sources: 2\n  webhooks: 3\n  members: 4\n  secrets: 5\n  connections: 6\n  secret_values: true\n"
        );
        // An archive from before connections counts none.
        assert_eq!(read_manifest("opskills: workspace-archive/v1\ncontains:\n  runbooks: 1\n").unwrap().contains.connections, 0);
        let back = read_manifest(&written).unwrap();
        assert_eq!((back.version.as_str(), back.workspace.as_str(), back.contains.runbooks, back.contains.secret_values), ("0.31.0", "shop", 12, true));
        // A later version may say more; only the first line decides.
        assert!(read_manifest(&format!("{written}signed_by: someone\n")).is_ok());
        assert!(read_manifest("opskills: workspace-archive/v2\n").unwrap_err().contains("reads workspace-archive/v1"));
        assert!(read_manifest("opskills: runbook/v1\nname: x\n").unwrap_err().contains("reads workspace-archive/v1"));
        assert_eq!(file_stem("Web servers", &[]), "web-servers");
        assert_eq!(file_stem("Web: servers!", &["web-servers".into()]), "web-servers-2");
    }
}
