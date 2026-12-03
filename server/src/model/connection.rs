//! Plugin connections: where and as whom a plugin works (a Jira site and its token, a
//! ServiceNow instance and its account), saved once per workspace under a name, and used
//! by the plugin's steps and inventory sources.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A workspace has at most this many connections.
pub const MAX_CONNECTIONS: usize = 100;

/// A plugin's connection in a workspace. Its name is how steps, sources and files know
/// it, so it doesn't change once made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    pub workspace: String,
    /// Lowercase letters, digits and dashes, like `acme-jira`; unique in the workspace.
    pub name: String,
    /// The plugin it is for, like `jira`.
    pub plugin: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// By key, as the plugin's `[connection]` describes them. A secret setting names a
    /// vault secret of the workspace, or a shared one.
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// The one the plugin's steps and sources use when they name none. A plugin with
    /// connections in a workspace has exactly one default there.
    #[serde(default)]
    pub default: bool,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
}

/// A connection as the API takes it. On a change, the name and the plugin, if given,
/// must be the connection's own.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub plugin: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// Make it the plugin's default. A plugin's first connection is its default anyway.
    #[serde(default)]
    pub default: Option<bool>,
}

/// A connection's name, trimmed, or why it isn't one.
pub fn validate_connection_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    let ok = !n.is_empty() && n.len() <= 40 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && n.starts_with(|c: char| c.is_ascii_alphanumeric());
    if ok { Ok(n.to_string()) } else { Err(format!("{n:?} is not a connection name: up to 40 lowercase letters, digits and dashes, like acme-jira.")) }
}

pub fn validate_connection_description(d: &str) -> Result<String, String> {
    let d = d.trim();
    if d.chars().count() > 300 || d.chars().any(|c| c.is_control() && c != '\n') {
        return Err("A connection's description is at most 300 characters.".into());
    }
    Ok(d.to_string())
}

/// Put `c` into `list` (a workspace's connections), in place of one of the same name,
/// keeping one default for each plugin: a plugin's first connection is its default, and
/// one made the default takes the mark from the one that had it. The connection as
/// placed.
pub fn place(list: &mut Vec<Connection>, mut c: Connection) -> Connection {
    list.retain(|o| o.name != c.name);
    if !list.iter().any(|o| o.plugin == c.plugin && o.default) {
        c.default = true;
    }
    if c.default {
        for o in list.iter_mut().filter(|o| o.plugin == c.plugin) {
            o.default = false;
        }
    }
    list.push(c.clone());
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(name: &str, plugin: &str, default: bool) -> Connection {
        Connection { workspace: "default".into(), name: name.into(), plugin: plugin.into(), description: String::new(), settings: BTreeMap::new(), default, created_at: 1, updated_at: 1, updated_by: None }
    }

    #[test]
    fn one_default_for_each_plugin() {
        let mut list = vec![];
        assert!(place(&mut list, conn("jira-prod", "jira", false)).default, "the first of a plugin is its default");
        assert!(!place(&mut list, conn("jira-test", "jira", false)).default);
        assert!(place(&mut list, conn("snow", "servicenow", false)).default, "each plugin has its own");
        assert!(place(&mut list, conn("jira-test", "jira", true)).default);
        let defaults: Vec<&str> = list.iter().filter(|c| c.default).map(|c| c.name.as_str()).collect();
        assert_eq!(defaults, ["snow", "jira-test"]);
        // Saved again without the mark, the default keeps it: a plugin always has one.
        assert!(place(&mut list, conn("jira-test", "jira", false)).default);
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn connection_names() {
        assert_eq!(validate_connection_name(" acme-jira ").unwrap(), "acme-jira");
        assert!(validate_connection_name("servicenow-prod-2").is_ok());
        for bad in ["", "Acme", "-acme", "acme jira", "acme_jira", &"a".repeat(41)] {
            assert!(validate_connection_name(bad).is_err(), "{bad:?}");
        }
    }
}
