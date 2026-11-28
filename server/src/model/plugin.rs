//! Plugins: their manifest (`opskills-plugin.toml`), what OpSkills records about an
//! installed one, the signed catalog of official plugins, and the settings an inventory
//! source gives a plugin.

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
}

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

/// `opskills-plugin.toml`. Fields a newer plugin adds are ignored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: String,
    pub title: String,
    pub version: String,
    /// `inventory` for now.
    #[serde(rename = "type")]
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
    #[serde(default)]
    pub settings: Vec<PluginSetting>,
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
        if self.kind != "inventory" {
            return Err(format!("{}: type {:?} isn't one this OpSkills knows (inventory).", self.name, self.kind));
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
        if self.settings.len() > 50 {
            return Err(format!("{}: at most 50 settings.", self.name));
        }
        let mut seen = Vec::new();
        for s in &self.settings {
            if !setting_key_ok(&s.key) || seen.contains(&&s.key) {
                return Err(format!("{}: setting key {:?} must be unique, in uppercase letters, digits and underscores.", self.name, s.key));
            }
            seen.push(&s.key);
            if s.kind == SettingKind::Choice && (s.choices.is_empty() || s.default.as_ref().is_some_and(|d| !s.choices.contains(d))) {
                return Err(format!("{}: setting {} needs choices that include its default.", self.name, s.key));
            }
        }
        Ok(())
    }

    /// Whether this OpSkills (`current`, like `0.19.0`) is new enough for it.
    pub fn compatible_with(&self, current: &str) -> bool {
        matches!((parse_version(&self.min_opskills), parse_version(current)), (Some(min), Some(cur)) if cur >= min)
    }

    /// Check a source's settings for this plugin: known keys only, required ones set,
    /// values of the right kind. Secret settings hold vault references. Empty values go.
    pub fn check_settings(&self, settings: &mut BTreeMap<String, String>) -> Result<(), String> {
        settings.retain(|_, v| {
            *v = v.trim().to_string();
            !v.is_empty()
        });
        for k in settings.keys() {
            if !self.settings.iter().any(|s| &s.key == k) {
                return Err(format!("{} has no setting {k}.", self.title));
            }
        }
        for s in &self.settings {
            let v = settings.get(&s.key);
            if s.required && v.is_none() && s.default.is_none() {
                return Err(format!("{}: set {}.", self.title, s.label));
            }
            let Some(v) = v else { continue };
            if v.chars().count() > 4000 || v.contains('\0') || (s.kind != SettingKind::Text && v.contains(['\n', '\r'])) {
                return Err(format!("{}: {} is too long or has characters it can't take.", self.title, s.label));
            }
            let ok = match s.kind {
                SettingKind::Text | SettingKind::List => true,
                SettingKind::Number => v.parse::<f64>().is_ok(),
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
                return Err(format!("{}: {} must be {what}.", self.title, s.label));
            }
        }
        Ok(())
    }

    /// Settings that are vault secrets: (key, reference).
    pub fn secret_settings<'a>(&self, settings: &'a BTreeMap<String, String>) -> Vec<(&str, &'a str)> {
        self.settings.iter().filter(|s| s.kind == SettingKind::Secret).filter_map(|s| settings.get(&s.key).map(|v| (s.key.as_str(), v.as_str()))).collect()
    }

    /// Whether the server variable `name` may be passed to the plugin.
    pub fn allows_env(&self, name: &str) -> bool {
        self.env.iter().any(|p| match p.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => name == p,
        })
    }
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
        let mut s: BTreeMap<String, String> = [("PAGE", "100"), ("ADDRESS", "public_ip"), ("SECRET_ACCESS_KEY", "aws/SECRET"), ("REGIONS", " ")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        m.check_settings(&mut s).unwrap();
        assert!(!s.contains_key("REGIONS"), "empty values are dropped");
        assert_eq!(m.secret_settings(&s), [("SECRET_ACCESS_KEY", "aws/SECRET")]);
        for (k, v, want) in [("PAGE", "many", "must be a number"), ("ADDRESS", "ipv6", "must be one of"), ("SECRET_ACCESS_KEY", "-bad name", "vault secret"), ("NOPE", "x", "has no setting NOPE")] {
            let mut bad = s.clone();
            bad.insert(k.into(), v.into());
            assert!(m.check_settings(&mut bad).unwrap_err().contains(want), "{k}");
        }
        let mut missing = BTreeMap::new();
        assert!(m.check_settings(&mut missing).unwrap_err().contains("set Page size"));
        for bad in [EC2.replace("ec2\"", "EC2\""), EC2.replace("opskills-ec2", "../x"), EC2.replace("inventory", "step"), EC2.replace("\"AWS_*\"", "\"aws*\"")] {
            assert!(PluginManifest::parse(&bad).is_err());
        }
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
