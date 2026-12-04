//! Plugins: their manifest (`opskills-plugin.toml`), what OpSkills records about an
//! installed one, the signed catalog of official plugins, and the settings an inventory
//! source or a runbook step gives a plugin.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The kinds of setting a plugin can ask for; the web app shows each as a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    Text,
    Number,
    Boolean,
    Choice,
    /// Comma separated values.
    List,
    /// A vault secret: the source stores its reference, the plugin gets its value.
    Secret,
    /// Text of many lines, like a script or a YAML document.
    Block,
}

/// The longest value of a setting, and of a `block` setting.
pub const MAX_SETTING_VALUE: usize = 4000;
pub const MAX_BLOCK_VALUE: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginSetting {
    /// Passed as `OPSKILLS_CONFIG_<KEY>`.
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: SettingKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

/// What one thing a plugin provides is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvidesKind {
    /// An inventory source: the program prints a hosts document.
    Inventory,
    /// A runbook step: the program does the step's work on the OpSkills server.
    Step,
    /// A runbook notification: the program tells a service about a run, on the server.
    Notification,
    /// A kind only a newer OpSkills knows. A plugin that provides one needs that OpSkills.
    #[serde(other)]
    Unknown,
}

/// How often a step a plugin provides runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepScope {
    /// Once for each host of the run, like any other step.
    #[default]
    Host,
    /// Once for the hosts that reach the step together.
    Group,
    /// Once for the whole run, when every host has got there: the first host whose
    /// conditions hold runs it, the others take its result and outputs.
    Run,
}

impl StepScope {
    /// Runs once for several hosts, so its settings can't use what each host has its own
    /// value of.
    pub fn shared(self) -> bool {
        self != StepScope::Host
    }
}

/// One thing a plugin provides: an inventory source, a step or a notification, with its
/// own settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Provides {
    #[serde(rename = "type")]
    pub kind: ProvidesKind,
    /// What sources and steps name it by, unique in the plugin.
    pub name: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Arguments the plugin's program gets for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// For a step.
    #[serde(default)]
    pub scope: StepScope,
    /// For a step: it runs commands on its hosts through OpSkills, so it gets a token for
    /// that while it runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bridge: bool,
    #[serde(default)]
    pub settings: Vec<PluginSetting>,
}

/// `opskills-plugin.toml`. Fields a newer plugin adds are ignored.
///
/// A plugin lists what it provides in `[[provides]]`. A manifest from before 0.32 has a
/// `type` (always `inventory`) and its settings at the top instead: one inventory source
/// named after the plugin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: String,
    pub title: String,
    pub version: String,
    /// `inventory` in a manifest without `[[provides]]`; left out otherwise.
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    pub description: String,
    /// The program, in the plugin's folder.
    pub executable: String,
    /// The oldest OpSkills it works with.
    pub min_opskills: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// Server environment variables it may receive: names, or prefixes ending in `*`.
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<PluginSetting>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<Provides>,
    /// Where and as whom the plugin works (a site's address and a token), saved once per
    /// workspace as named connections that its steps and sources use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<ConnectionSpec>,
}

/// A plugin's `[connection]`: the settings a connection of it holds. A workspace's Admins
/// save connections by name, and each step or source of the plugin uses one: the one it
/// names, or the plugin's default. Its program gets the connection's settings as
/// `OPSKILLS_CONFIG_<KEY>`, beside the step's or source's own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnectionSpec {
    /// What a connection of it is, like "Jira site". "Connection" when left out.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Arguments that make the program check a connection and exit: 0 when it works,
    /// with its last line of output saying so. Left out, connections can't be checked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check: Vec<String>,
    #[serde(default)]
    pub settings: Vec<PluginSetting>,
}

impl ConnectionSpec {
    /// What a connection of it is called, for messages and forms.
    pub fn what(&self) -> &str {
        if self.title.trim().is_empty() { "Connection" } else { self.title.trim() }
    }

    /// Check a connection's settings, as for a source: no `{{ ... }}` references.
    pub fn check_settings(&self, title: &str, settings: &mut BTreeMap<String, String>) -> Result<(), String> {
        check_values(title, &self.settings, settings, false)
    }

    /// Settings that are vault secrets: (key, reference).
    pub fn secret_settings<'a>(&self, settings: &'a BTreeMap<String, String>) -> Vec<(&str, &'a str)> {
        secret_values(&self.settings, settings)
    }
}

pub const MANIFEST_FILE: &str = "opskills-plugin.toml";

/// `1.2.3` as numbers, for comparing versions.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let mut parts = v.trim().split('.').map(|p| p.parse::<u64>().ok());
    let out = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(out)
}

fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= 40 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

pub fn validate_plugin_name(n: &str) -> Result<(), String> {
    if name_ok(n) { Ok(()) } else { Err(format!("{n:?} is not a plugin name: lowercase letters, digits and dashes.")) }
}

/// The name of something a plugin provides, like a step or a notification.
pub fn validate_provided_name(n: &str) -> Result<(), String> {
    if name_ok(n) { Ok(()) } else { Err(format!("{n:?} is not a name of something a plugin provides: lowercase letters, digits and dashes.")) }
}

/// A setting's key, like `PROJECT`.
pub fn validate_setting_key(k: &str) -> Result<(), String> {
    if setting_key_ok(k) { Ok(()) } else { Err(format!("{k:?} is not a setting's key: uppercase letters, digits and underscores.")) }
}

fn setting_key_ok(k: &str) -> bool {
    !k.is_empty() && k.len() <= 40 && k.starts_with(|c: char| c.is_ascii_uppercase()) && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

impl PluginManifest {
    pub fn parse(text: &str) -> Result<PluginManifest, String> {
        let m: PluginManifest = toml::from_str(text).map_err(|e| format!("{MANIFEST_FILE} isn't valid: {e}"))?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), String> {
        validate_plugin_name(&self.name)?;
        if parse_version(&self.version).is_none() || parse_version(&self.min_opskills).is_none() {
            return Err("version and min_opskills must be like 1.2.3.".into());
        }
        if self.provides.is_empty() {
            if self.kind != "inventory" {
                return Err(format!("{}: type {:?} isn't one this OpSkills knows (inventory), and the plugin lists nothing in [[provides]].", self.name, self.kind));
            }
        } else if !self.kind.is_empty() || !self.settings.is_empty() {
            return Err(format!("{}: a plugin with [[provides]] has no type or settings at the top; each thing it provides has its own.", self.name));
        }
        if self.title.trim().is_empty() || self.title.chars().count() > 80 || self.description.chars().count() > 500 {
            return Err(format!("{}: a title of 1 to 80 characters and a description of at most 500.", self.name));
        }
        let exe_ok = !self.executable.is_empty() && !self.executable.starts_with('.') && !self.executable.contains(['/', '\\', '\0']) && self.executable.len() <= 100;
        if !exe_ok {
            return Err(format!("{}: the executable must be a file name in the plugin's folder.", self.name));
        }
        for p in &self.env {
            let stem = p.strip_suffix('*').unwrap_or(p);
            if stem.is_empty() || !setting_key_ok(stem) {
                return Err(format!("{}: env {p:?} must be a variable name, or a prefix ending in *.", self.name));
            }
        }
        if self.provides.len() > 60 {
            return Err(format!("{}: a plugin provides at most 60 things.", self.name));
        }
        if self.provides.iter().any(|p| p.kind == ProvidesKind::Unknown) {
            return Err(format!("{} {} provides something OpSkills {} doesn't know. It needs OpSkills {} or later.", self.title, self.version, crate::VERSION, self.min_opskills));
        }
        let items = self.items();
        for (i, item) in items.iter().enumerate() {
            let what = if self.provides.is_empty() { self.name.clone() } else { format!("{} ({})", self.name, item.name) };
            if !name_ok(&item.name) || items[..i].iter().any(|o| o.name == item.name && o.kind == item.kind) {
                return Err(format!("{}: each thing it provides needs a name of its own, in lowercase letters, digits and dashes.", self.name));
            }
            if item.title.trim().is_empty() || item.title.chars().count() > 80 || item.description.chars().count() > 500 {
                return Err(format!("{what}: a title of 1 to 80 characters and a description of at most 500."));
            }
            if item.args.len() > 20 || item.args.iter().any(|a| a.is_empty() || a.len() > 200 || a.contains('\0')) {
                return Err(format!("{what}: at most 20 arguments of 1 to 200 characters."));
            }
            if item.scope != StepScope::Host && item.kind != ProvidesKind::Step {
                return Err(format!("{what}: only a step has a scope."));
            }
            if item.bridge && item.kind != ProvidesKind::Step {
                return Err(format!("{what}: only a step can use the bridge."));
            }
            if item.settings.len() > 50 {
                return Err(format!("{what}: at most 50 settings."));
            }
            let mut seen = Vec::new();
            for s in &item.settings {
                if !setting_key_ok(&s.key) || seen.contains(&&s.key) {
                    return Err(format!("{what}: setting key {:?} must be unique, in uppercase letters, digits and underscores.", s.key));
                }
                seen.push(&s.key);
                if s.kind == SettingKind::Choice && (s.choices.is_empty() || s.default.as_ref().is_some_and(|d| !s.choices.contains(d))) {
                    return Err(format!("{what}: setting {} needs choices that include its default.", s.key));
                }
            }
        }
        if let Some(c) = &self.connection {
            let what = format!("{} ([connection])", self.name);
            if c.title.chars().count() > 80 || c.description.chars().count() > 500 {
                return Err(format!("{what}: a title of at most 80 characters and a description of at most 500."));
            }
            if c.check.len() > 20 || c.check.iter().any(|a| a.is_empty() || a.len() > 200 || a.contains('\0')) {
                return Err(format!("{what}: check takes at most 20 arguments of 1 to 200 characters."));
            }
            if c.settings.is_empty() || c.settings.len() > 30 {
                return Err(format!("{what}: a connection has 1 to 30 settings."));
            }
            let mut seen = Vec::new();
            for s in &c.settings {
                if !setting_key_ok(&s.key) || seen.contains(&&s.key) {
                    return Err(format!("{what}: setting key {:?} must be unique, in uppercase letters, digits and underscores.", s.key));
                }
                seen.push(&s.key);
                if s.kind == SettingKind::Choice && (s.choices.is_empty() || s.default.as_ref().is_some_and(|d| !s.choices.contains(d))) {
                    return Err(format!("{what}: setting {} needs choices that include its default.", s.key));
                }
                // Both reach the program as OPSKILLS_CONFIG_<KEY>: one name, one meaning.
                if let Some(item) = items.iter().find(|i| i.settings.iter().any(|o| o.key == s.key)) {
                    return Err(format!("{what}: setting {} is a setting of {} too. A connection's keys are its own.", s.key, item.name));
                }
            }
        }
        Ok(())
    }

    /// Everything the plugin provides. A manifest from before `[[provides]]` provides one
    /// inventory source, named after the plugin.
    pub fn items(&self) -> Vec<Provides> {
        if self.provides.is_empty() {
            vec![Provides {
                kind: ProvidesKind::Inventory,
                name: self.name.clone(),
                title: self.title.clone(),
                description: String::new(),
                args: vec![],
                scope: StepScope::Host,
                bridge: false,
                settings: self.settings.clone(),
            }]
        } else {
            self.provides.clone()
        }
    }

    /// The inventory source called `name`, or the plugin's only one when no name is given.
    pub fn inventory(&self, name: Option<&str>) -> Result<Provides, String> {
        let mut sources: Vec<Provides> = self.items().into_iter().filter(|i| i.kind == ProvidesKind::Inventory).collect();
        match name {
            Some(n) => sources.into_iter().find(|i| i.name == n).ok_or_else(|| format!("{} has no inventory source called {n}.", self.title)),
            None if sources.len() == 1 => Ok(sources.remove(0)),
            None if sources.is_empty() => Err(format!("{} provides no inventory source.", self.title)),
            None => Err(format!("{} provides several inventory sources: say which ({}).", self.title, sources.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    /// The step called `name`.
    pub fn step(&self, name: &str) -> Option<Provides> {
        self.items().into_iter().find(|i| i.kind == ProvidesKind::Step && i.name == name)
    }

    /// The notification called `name`.
    pub fn notification(&self, name: &str) -> Option<Provides> {
        self.items().into_iter().find(|i| i.kind == ProvidesKind::Notification && i.name == name)
    }

    /// Whether this OpSkills (`current`, like `0.19.0`) is new enough for it.
    pub fn compatible_with(&self, current: &str) -> bool {
        matches!((parse_version(&self.min_opskills), parse_version(current)), (Some(min), Some(cur)) if cur >= min)
    }

    /// Whether the server variable `name` may be passed to the plugin.
    pub fn allows_env(&self, name: &str) -> bool {
        self.env.iter().any(|p| match p.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => name == p,
        })
    }
}

impl Provides {
    /// Check the settings a source or a step gives: known keys only, required ones set,
    /// values of the right kind. Secret settings hold vault references. Empty values go.
    /// `title` names the plugin in messages. With `references`, text values may hold
    /// `{{ ... }}` references (a step's settings), so numbers aren't checked when they do.
    pub fn check_settings(&self, title: &str, settings: &mut BTreeMap<String, String>, references: bool) -> Result<(), String> {
        check_values(title, &self.settings, settings, references)
    }

    /// Settings that are vault secrets: (key, reference).
    pub fn secret_settings<'a>(&self, settings: &'a BTreeMap<String, String>) -> Vec<(&str, &'a str)> {
        secret_values(&self.settings, settings)
    }

    /// Whether a setting's value can hold `{{ ... }}` references in a step.
    pub fn takes_references(kind: SettingKind) -> bool {
        matches!(kind, SettingKind::Text | SettingKind::List | SettingKind::Block | SettingKind::Number)
    }
}

/// Check the values given for the settings `defs` describe: known keys only, required
/// ones set, values of the right kind. Secret settings hold vault references. Empty values
/// go. `title` names the plugin in messages. With `references`, text values may hold
/// `{{ ... }}` references (a step's settings), so numbers aren't checked when they do.
fn check_values(title: &str, defs: &[PluginSetting], settings: &mut BTreeMap<String, String>, references: bool) -> Result<(), String> {
    settings.retain(|k, v| {
        // A block keeps its line breaks and indentation as written.
        if !defs.iter().any(|s| &s.key == k && s.kind == SettingKind::Block) {
            *v = v.trim().to_string();
        }
        !v.trim().is_empty()
    });
    for k in settings.keys() {
        if !defs.iter().any(|s| &s.key == k) {
            return Err(format!("{title} has no setting {k}."));
        }
    }
    for s in defs {
        let v = settings.get(&s.key);
        if s.required && v.is_none() && s.default.is_none() {
            return Err(format!("{title}: set {}.", s.label));
        }
        let Some(v) = v else { continue };
        let longest = if s.kind == SettingKind::Block { MAX_BLOCK_VALUE } else { MAX_SETTING_VALUE };
        let many_lines = matches!(s.kind, SettingKind::Text | SettingKind::Block);
        if v.chars().count() > longest || v.contains('\0') || (!many_lines && v.contains(['\n', '\r'])) {
            return Err(format!("{title}: {} is too long or has characters it can't take.", s.label));
        }
        let filled_later = references && v.contains("{{");
        let ok = match s.kind {
            SettingKind::Text | SettingKind::List | SettingKind::Block => true,
            SettingKind::Number => filled_later || v.parse::<f64>().is_ok(),
            SettingKind::Boolean => v == "true" || v == "false",
            SettingKind::Choice => s.choices.contains(v),
            SettingKind::Secret => super::SecretRef::parse(v).is_ok(),
        };
        if !ok {
            let what = match s.kind {
                SettingKind::Number => "a number".to_string(),
                SettingKind::Boolean => "true or false".to_string(),
                SettingKind::Choice => format!("one of {}", s.choices.join(", ")),
                _ => "a vault secret's name".to_string(),
            };
            return Err(format!("{title}: {} must be {what}.", s.label));
        }
    }
    Ok(())
}

fn secret_values<'a, 'd>(defs: &'d [PluginSetting], settings: &'a BTreeMap<String, String>) -> Vec<(&'d str, &'a str)> {
    defs.iter().filter(|s| s.kind == SettingKind::Secret).filter_map(|s| settings.get(&s.key).map(|v| (s.key.as_str(), v.as_str()))).collect()
}

/// Where an installed plugin came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginOrigin {
    /// From the signed official catalog, or an upload that matches it.
    Official,
    /// An upload a server admin confirmed, not in the catalog.
    Custom,
    /// Found in the `plugins.dir` folder, managed by hand.
    Folder,
}

/// What OpSkills keeps about a plugin it installed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginRecord {
    pub version: String,
    pub origin: PluginOrigin,
    pub installed_at: u64,
    pub installed_by: String,
    /// SHA-256 of the archive it came from.
    pub sha256: String,
}

/// The signed list of official plugins.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    pub format: u32,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub plugins: Vec<CatalogPlugin>,
    /// The runbook templates, once the catalog has them. Older servers pass over it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub templates: Option<CatalogTemplates>,
}

/// The catalog's runbook templates: one archive per version, for every platform.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CatalogTemplates {
    #[serde(default)]
    pub versions: Vec<CatalogTemplatesVersion>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CatalogTemplatesVersion {
    pub version: String,
    /// The oldest OpSkills that reads every template of this version.
    pub min_opskills: String,
    #[serde(default)]
    pub released_at: String,
    #[serde(default)]
    pub notes: String,
    pub url: String,
    pub sha256: String,
}

impl CatalogTemplates {
    /// The newest version that this OpSkills can read.
    pub fn best(&self, current: &str) -> Option<&CatalogTemplatesVersion> {
        let cur = parse_version(current)?;
        self.versions.iter().filter(|v| parse_version(&v.min_opskills).is_some_and(|m| m <= cur) && parse_version(&v.version).is_some()).max_by_key(|v| parse_version(&v.version))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CatalogPlugin {
    pub name: String,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub homepage: String,
    /// Newest first.
    pub versions: Vec<CatalogVersion>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CatalogVersion {
    pub version: String,
    pub min_opskills: String,
    #[serde(default)]
    pub released_at: String,
    #[serde(default)]
    pub notes: String,
    /// By platform, like `linux-amd64`.
    pub downloads: BTreeMap<String, CatalogDownload>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CatalogDownload {
    pub url: String,
    pub sha256: String,
}

impl CatalogPlugin {
    /// The newest version that runs on this OpSkills and has a download for `platform`.
    pub fn best(&self, current: &str, platform: &str) -> Option<&CatalogVersion> {
        let cur = parse_version(current)?;
        self.versions
            .iter()
            .filter(|v| parse_version(&v.min_opskills).is_some_and(|m| m <= cur) && v.downloads.contains_key(platform))
            .max_by_key(|v| parse_version(&v.version))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EC2: &str = r#"
name = "ec2"
title = "Amazon EC2"
version = "0.1.0"
type = "inventory"
description = "Lists EC2 instances."
executable = "opskills-ec2"
min_opskills = "0.19.0"
env = ["AWS_*", "HTTPS_PROXY"]
future_field = "ignored"

[[settings]]
key = "REGIONS"
label = "Regions"
type = "list"
default = "us-east-1"

[[settings]]
key = "ADDRESS"
label = "Connect to"
type = "choice"
choices = ["private_ip", "public_ip"]
default = "private_ip"

[[settings]]
key = "SECRET_ACCESS_KEY"
label = "Secret access key"
type = "secret"

[[settings]]
key = "PAGE"
label = "Page size"
type = "number"
required = true
"#;

    #[test]
    fn manifests_and_settings_are_checked() {
        let m = PluginManifest::parse(EC2).unwrap();
        assert!(m.compatible_with("0.19.0") && m.compatible_with("1.0.0") && !m.compatible_with("0.18.9"));
        assert!(m.allows_env("AWS_REGION") && m.allows_env("HTTPS_PROXY") && !m.allows_env("HOME") && !m.allows_env("HTTPS_PROXY_X"));
        // A manifest from before [[provides]] is one inventory source, named after the plugin.
        let source = m.inventory(None).unwrap();
        assert_eq!((source.name.as_str(), source.kind, source.settings.len()), ("ec2", ProvidesKind::Inventory, 4));
        assert!(m.inventory(Some("ec2")).is_ok() && m.inventory(Some("other")).is_err() && m.step("ec2").is_none());
        let mut s: BTreeMap<String, String> = [("PAGE", "100"), ("ADDRESS", "public_ip"), ("SECRET_ACCESS_KEY", "aws/SECRET"), ("REGIONS", " ")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        source.check_settings(&m.title, &mut s, false).unwrap();
        assert!(!s.contains_key("REGIONS"), "empty values are dropped");
        assert_eq!(source.secret_settings(&s), [("SECRET_ACCESS_KEY", "aws/SECRET")]);
        for (k, v, want) in [("PAGE", "many", "must be a number"), ("ADDRESS", "ipv6", "must be one of"), ("SECRET_ACCESS_KEY", "-bad name", "vault secret"), ("NOPE", "x", "has no setting NOPE"), ("PAGE", "{{ inputs.n }}", "must be a number")] {
            let mut bad = s.clone();
            bad.insert(k.into(), v.into());
            assert!(source.check_settings(&m.title, &mut bad, false).unwrap_err().contains(want), "{k}");
        }
        let mut missing = BTreeMap::new();
        assert!(source.check_settings(&m.title, &mut missing, false).unwrap_err().contains("set Page size"));
        for bad in [EC2.replace("ec2\"", "EC2\""), EC2.replace("opskills-ec2", "../x"), EC2.replace("inventory", "step"), EC2.replace("\"AWS_*\"", "\"aws*\"")] {
            assert!(PluginManifest::parse(&bad).is_err());
        }
    }

    const TOOLS: &str = r#"
name = "tools"
title = "Tools"
version = "1.0.0"
description = "Two steps and a source."
executable = "tools"
min_opskills = "0.32.0"

[[provides]]
type = "step"
name = "deploy"
title = "Deploy"
scope = "group"
args = ["step", "deploy"]

[[provides.settings]]
key = "SCRIPT"
label = "Script"
type = "block"
required = true

[[provides.settings]]
key = "COUNT"
label = "Count"
type = "number"

[[provides]]
type = "step"
name = "check"
title = "Check"

[[provides]]
type = "inventory"
name = "hosts"
title = "Hosts"
args = ["inventory"]
"#;

    #[test]
    fn a_plugin_provides_several_things() {
        let m = PluginManifest::parse(TOOLS).unwrap();
        assert_eq!(m.items().len(), 3);
        let deploy = m.step("deploy").unwrap();
        assert_eq!((deploy.scope, deploy.args.as_slice()), (StepScope::Group, ["step".to_string(), "deploy".to_string()].as_slice()));
        assert_eq!(m.step("check").unwrap().scope, StepScope::Host);
        let once = PluginManifest::parse(&TOOLS.replace("name = \"check\"\ntitle = \"Check\"", "name = \"check\"\ntitle = \"Check\"\nscope = \"run\"")).unwrap();
        assert_eq!(once.step("check").unwrap().scope, StepScope::Run);
        assert!(PluginManifest::parse(&TOOLS.replace("scope = \"group\"", "scope = \"wave\"")).unwrap_err().contains("isn't valid"));
        assert!(m.step("hosts").is_none() && m.step("nope").is_none());
        assert_eq!(m.inventory(None).unwrap().name, "hosts");
        // A block keeps its shape and can be long; a step's number can wait for a reference.
        let script = format!("- name: x\n  shell: |\n    {}\n", "y".repeat(5000));
        let mut s: BTreeMap<String, String> = [("SCRIPT", script.as_str()), ("COUNT", "{{ inputs.count }}")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        deploy.check_settings(&m.title, &mut s, true).unwrap();
        assert_eq!(s["SCRIPT"], script);
        assert!(deploy.check_settings(&m.title, &mut s.clone(), false).unwrap_err().contains("must be a number"));
        let mut long: BTreeMap<String, String> = [("SCRIPT".to_string(), "z".repeat(MAX_BLOCK_VALUE + 1))].into();
        assert!(deploy.check_settings(&m.title, &mut long, true).unwrap_err().contains("too long"));
        for (bad, want) in [
            (TOOLS.replace("description = \"Two", "type = \"inventory\"\ndescription = \"Two"), "no type or settings at the top"),
            (TOOLS.replace("name = \"check\"", "name = \"deploy\""), "a name of its own"),
            (TOOLS.replace("args = [\"inventory\"]", "scope = \"group\""), "only a step has a scope"),
            (TOOLS.replace("type = \"block\"", "type = \"blob\""), "isn't valid"),
            (TOOLS.replace("type = \"step\"\nname = \"check\"", "type = \"dashboard\"\nname = \"check\""), "provides something OpSkills"),
        ] {
            assert!(PluginManifest::parse(&bad).unwrap_err().contains(want), "{want}");
        }
        // Two things of different kinds may share a name.
        assert!(PluginManifest::parse(&TOOLS.replace("name = \"hosts\"", "name = \"deploy\"")).is_ok());
        // A notification has settings, and no scope or bridge.
        let with_notice = format!("{TOOLS}\n[[provides]]\ntype = \"notification\"\nname = \"page\"\ntitle = \"Page\"\n\n[[provides.settings]]\nkey = \"WHO\"\nlabel = \"Who\"\ntype = \"text\"\n");
        let m = PluginManifest::parse(&with_notice).unwrap();
        assert_eq!((m.notification("page").unwrap().settings.len(), m.notification("deploy").is_none(), m.step("page").is_none()), (1, true, true));
        assert!(PluginManifest::parse(&with_notice.replace("title = \"Page\"", "title = \"Page\"\nscope = \"group\"")).unwrap_err().contains("only a step has a scope"));
    }

    #[test]
    fn the_best_catalog_version_runs_here() {
        let v = |version: &str, min: &str, platforms: &[&str]| CatalogVersion {
            version: version.into(),
            min_opskills: min.into(),
            released_at: String::new(),
            notes: String::new(),
            downloads: platforms.iter().map(|p| (p.to_string(), CatalogDownload { url: String::new(), sha256: String::new() })).collect(),
        };
        let p = CatalogPlugin {
            name: "ec2".into(),
            title: "EC2".into(),
            kind: "inventory".into(),
            description: String::new(),
            license: String::new(),
            homepage: String::new(),
            versions: vec![v("0.3.0", "0.25.0", &["linux-amd64"]), v("0.2.0", "0.19.0", &["linux-arm64"]), v("0.1.10", "0.19.0", &["linux-amd64"]), v("0.1.9", "0.19.0", &["linux-amd64"])],
        };
        assert_eq!(p.best("0.19.0", "linux-amd64").unwrap().version, "0.1.10");
        assert_eq!(p.best("0.19.0", "linux-arm64").unwrap().version, "0.2.0");
        assert!(p.best("0.18.0", "linux-amd64").is_none());
    }
}
