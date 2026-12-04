//! Plugin connections at work: which connection a step or a source uses, the settings it
//! gives the plugin's program, what relies on one, and checking that one works.

use std::collections::BTreeMap;
use std::process::{Command, Stdio};

use crate::model::{Connection, ConnectionSpec, PluginManifest, SettingKind, SourceKind};
use crate::store::Store;
use crate::vault::Vault;
use crate::web::AppState;

/// Where a workspace's Admins manage connections, for messages.
pub const WHERE: &str = "Settings > Workspace > Connections";

/// The connection a step or source of the plugin `manifest` uses: the one it names, or
/// the plugin's default. None for a plugin without connections. `known` are the
/// workspace's connections, as they are or will be.
pub fn resolve<'a>(known: &'a [Connection], manifest: &PluginManifest, named: Option<&str>) -> Result<Option<&'a Connection>, String> {
    if manifest.connection.is_none() {
        return match named {
            Some(n) => Err(format!("{} has no connections, so it can't use the connection {n}.", manifest.title)),
            None => Ok(None),
        };
    }
    match named {
        Some(n) => match known.iter().find(|c| c.name == n) {
            Some(c) if c.plugin == manifest.name => Ok(Some(c)),
            Some(c) => Err(format!("The connection {n} is for the plugin {}, not for {}.", c.plugin, manifest.title)),
            None => Err(format!("This workspace has no connection called {n}. A workspace Admin can add it in {WHERE}.")),
        },
        None => match known.iter().find(|c| c.plugin == manifest.name && c.default) {
            Some(c) => Ok(Some(c)),
            None => Err(format!("{} needs a connection, and this workspace has none for it. A workspace Admin can add one in {WHERE}.", manifest.title)),
        },
    }
}

/// A connection's settings as the plugin's program gets them, by key: defaults filled
/// in, secrets read from the vault. And the secret values among them, to hide.
pub fn values(store: &Store, vault: &Vault, spec: &ConnectionSpec, c: &Connection) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
    let mut out = BTreeMap::new();
    let mut hidden = Vec::new();
    for s in &spec.settings {
        let value = match (s.kind, c.settings.get(&s.key)) {
            (SettingKind::Secret, Some(reference)) => {
                let v = crate::secret_refs::value(store, vault, &c.workspace, reference).map_err(|e| format!("The connection {}: {}: {e}", c.name, s.label))?;
                hidden.push(v.clone());
                Some(v)
            }
            (_, Some(v)) => Some(v.clone()),
            (_, None) => s.default.clone(),
        };
        if let Some(v) = value {
            out.insert(s.key.clone(), v);
        }
    }
    Ok((out, hidden))
}

/// The settings a step or source gets from its connection, read now; empty for a plugin
/// without connections.
pub type Given = (Option<String>, BTreeMap<String, String>, Vec<String>);

/// Look up the connection a step or source of `manifest` in `workspace` uses, and read
/// its settings: its name, the settings, and the secret values among them.
pub fn given(store: &Store, vault: &Vault, workspace: &str, manifest: &PluginManifest, named: Option<&str>) -> Result<Given, String> {
    let Some(spec) = &manifest.connection else {
        resolve(&[], manifest, named)?;
        return Ok((None, BTreeMap::new(), vec![]));
    };
    let known = store.connections(workspace).map_err(|e| format!("Could not read the connections: {e}"))?;
    let Some(c) = resolve(&known, manifest, named)? else { return Ok((None, BTreeMap::new(), vec![])) };
    // The plugin may have been updated since the connection was saved.
    let mut settings = c.settings.clone();
    spec.check_settings(&format!("The connection {}", c.name), &mut settings).map_err(|e| format!("{e} A workspace Admin can change it in {WHERE}."))?;
    let c = Connection { settings, ..c.clone() };
    let (values, hidden) = values(store, vault, spec, &c)?;
    Ok((Some(c.name), values, hidden))
}

/// What in the connection's workspace relies on it, for messages: the runbooks with a
/// step or a notification that names it and the inventory sources that name it, and when
/// it is its plugin's default, those of its plugin that name none.
pub fn users(store: &Store, c: &Connection) -> anyhow::Result<Vec<String>> {
    let uses = |named: &Option<String>| match named {
        Some(n) => *n == c.name,
        None => c.default,
    };
    let mut out: Vec<String> = store
        .runbooks()?
        .into_iter()
        .filter(|rb| rb.workspace == c.workspace)
        .filter(|rb| {
            rb.steps.iter().filter_map(|s| s.plugin.as_ref()).any(|p| p.name == c.plugin && uses(&p.connection))
                || rb.notifications.iter().filter_map(|n| n.plugin.as_ref()).any(|p| p.name == c.plugin && uses(&p.connection))
        })
        .map(|rb| format!("the runbook {}", rb.name))
        .collect();
    out.extend(
        store
            .inventory_sources()?
            .into_iter()
            .filter(|s| s.workspace == c.workspace)
            .filter(|s| matches!(&s.kind, SourceKind::Plugin { plugin, connection, .. } if *plugin == c.plugin && uses(connection)))
            .map(|s| format!("the inventory source {}", s.name)),
    );
    Ok(out)
}

/// The connections of every workspace that name the vault secret `reference` of
/// `workspace` (a shared secret's reference is the same in every workspace), as
/// "Settings > Workspace > Connections > name".
pub fn using_secret(store: &Store, workspace: Option<&str>, reference: &str) -> anyhow::Result<Vec<String>> {
    Ok(store
        .all_connections()?
        .into_iter()
        .filter(|c| workspace.is_none_or(|ws| c.workspace == ws))
        .filter(|c| c.settings.values().any(|v| v == reference))
        .map(|c| if workspace.is_some() { format!("{WHERE} > {}", c.name) } else { format!("{WHERE} > {} ({})", c.name, c.workspace) })
        .collect())
}

/// Check that a connection works, with the plugin's own check: its program, run with the
/// spec's `check` arguments and the connection's settings. What it said last, or why it
/// failed. Blocking.
pub fn check(st: &AppState, c: &Connection) -> Result<String, String> {
    let p = crate::plugins::find(st, &c.plugin)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("The plugin {} isn't installed. A server admin can install it in Settings > Plugins.", c.plugin))?;
    let spec = p.manifest.connection.as_ref().ok_or_else(|| format!("{} {} has no connections.", p.manifest.title, p.manifest.version))?;
    if spec.check.is_empty() {
        return Err(format!("{} {} has no way to check a connection. Use it in a step to see whether it works.", p.manifest.title, p.manifest.version));
    }
    let (_, values, hidden) = given(&st.store, &st.vault, &c.workspace, &p.manifest, Some(&c.name))?;
    let mut cmd = Command::new(p.executable());
    cmd.args(&spec.check).current_dir(&p.dir).env_clear().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for k in ["PATH", "LANG", "HOME", "TMPDIR"] {
        if let Ok(v) = std::env::var(k) {
            cmd.env(k, v);
        }
    }
    cmd.envs(std::env::vars().filter(|(k, _)| p.manifest.allows_env(k)));
    cmd.env("OPSKILLS_WORKSPACE", &c.workspace);
    cmd.env("OPSKILLS_CONNECTION", &c.name);
    cmd.envs(values.iter().map(|(k, v)| (format!("OPSKILLS_CONFIG_{k}"), v)));
    let work = crate::isolation::Workplace::new(st, "check")?;
    work.wall(st, &mut cmd, &p.dir)?;
    let scrub = |mut e: String| {
        for v in hidden.iter().filter(|v| !v.is_empty()) {
            e = e.replace(v.as_str(), "••••••");
        }
        e
    };
    let out = crate::inventory::run_program(cmd).map_err(|e| scrub(format!("{} {}: {e}", p.manifest.title, p.manifest.version)))?;
    let said = String::from_utf8_lossy(&out).lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("").chars().take(300).collect::<String>();
    Ok(scrub(if said.is_empty() { "It works.".to_string() } else { said }))
}
