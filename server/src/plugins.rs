//! Installed plugins: the signed catalog of official ones, installing from it or from an
//! uploaded archive, removing, and the environment a plugin runs with.
//!
//! Installed plugins live in `<data dir>/plugins/<name>/<version>/`, so they survive
//! upgrades of the server or its image. Plugins in the `plugins.dir` folder are found
//! there and managed by hand.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use sha2::{Digest, Sha256};

use crate::audit::{self, By};
use crate::model::{AuditTarget, Catalog, MANIFEST_FILE, PluginManifest, PluginOrigin, PluginRecord, SourceKind, now_ms};
use crate::web::AppState;

/// Largest plugin archive accepted, packed.
pub const MAX_ARCHIVE: u64 = 100_000_000;
/// Largest unpacked size, and number of files, of an archive.
const MAX_UNPACKED: u64 = 300_000_000;
const MAX_FILES: usize = 1000;
const CATALOG_TTL: Duration = Duration::from_secs(300);

/// A plugin OpSkills can run.
#[derive(Clone, Debug)]
pub struct Installed {
    pub manifest: PluginManifest,
    pub dir: PathBuf,
    pub origin: PluginOrigin,
    pub record: Option<PluginRecord>,
}

impl Installed {
    pub fn executable(&self) -> PathBuf {
        self.dir.join(&self.manifest.executable)
    }
}

/// `linux-amd64`, `linux-arm64`, ..., the catalog's name for this server's platform.
pub fn platform() -> String {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}-{arch}", std::env::consts::OS)
}

fn root(st: &AppState) -> PathBuf {
    st.cfg.data.dir.join("plugins")
}

/// Where plugins live: the folder OpSkills installs into, and the `plugins.dir` folder.
#[derive(Clone, Debug, Default)]
pub struct PluginDirs {
    pub root: PathBuf,
    pub folder: Option<PathBuf>,
}

impl PluginDirs {
    pub fn of(cfg: &crate::config::Config) -> Self {
        PluginDirs { root: cfg.data.dir.join("plugins"), folder: cfg.plugins.dir.clone() }
    }
}

fn read_manifest(dir: &Path) -> Result<PluginManifest, String> {
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILE)).map_err(|e| format!("{}: {e}", dir.join(MANIFEST_FILE).display()))?;
    PluginManifest::parse(&text)
}

/// Every plugin OpSkills can run: those it installed, then those in `plugins.dir` (an
/// installed one wins a name). A broken one is logged and left out.
pub fn installed(st: &AppState) -> anyhow::Result<Vec<Installed>> {
    installed_in(&st.store, &PluginDirs::of(&st.cfg))
}

/// [`installed`], for code that has the store and the folders but no server state.
pub fn installed_in(store: &crate::store::Store, dirs: &PluginDirs) -> anyhow::Result<Vec<Installed>> {
    let mut out: Vec<Installed> = Vec::new();
    for (name, rec) in store.plugin_records()? {
        let dir = dirs.root.join(&name).join(&rec.version);
        match read_manifest(&dir) {
            Ok(m) if m.name == name => out.push(Installed { manifest: m, dir, origin: rec.origin, record: Some(rec) }),
            Ok(_) => tracing::warn!(plugin = %name, "an installed plugin's manifest has another name"),
            Err(e) => tracing::warn!(plugin = %name, error = %e, "an installed plugin can't be read"),
        }
    }
    if let Some(dir) = &dirs.folder
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        let mut found: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.join(MANIFEST_FILE).is_file()).collect();
        found.sort();
        for d in found {
            match read_manifest(&d) {
                Ok(m) if !out.iter().any(|i| i.manifest.name == m.name) => out.push(Installed { manifest: m, dir: d, origin: PluginOrigin::Folder, record: None }),
                Ok(_) => {}
                Err(e) => tracing::warn!(folder = %d.display(), error = %e, "a plugin in plugins.dir can't be read"),
            }
        }
    }
    out.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    Ok(out)
}

pub fn find(st: &AppState, name: &str) -> anyhow::Result<Option<Installed>> {
    Ok(installed(st)?.into_iter().find(|p| p.manifest.name == name))
}

/// Something that uses a plugin: an inventory source, or a runbook with one of its steps
/// or notifications.
pub struct PluginUse {
    pub workspace: String,
    pub name: String,
    pub runbook: bool,
}

/// The inventory sources and runbooks that use plugin `name`. (Its connections are
/// [`connections_of`].)
pub fn used_by(st: &AppState, name: &str) -> anyhow::Result<Vec<PluginUse>> {
    let mut out: Vec<PluginUse> = st
        .store
        .inventory_sources()?
        .into_iter()
        .filter(|s| matches!(&s.kind, SourceKind::Plugin { plugin, .. } if plugin == name))
        .map(|s| PluginUse { workspace: s.workspace, name: s.name, runbook: false })
        .collect();
    out.extend(
        st.store
            .runbooks()?
            .into_iter()
            .filter(|rb| rb.steps.iter().any(|s| s.plugin.as_ref().is_some_and(|p| p.name == name)) || rb.notifications.iter().any(|n| n.plugin.as_ref().is_some_and(|p| p.name == name)))
            .map(|rb| PluginUse { workspace: rb.workspace, name: rb.name, runbook: true }),
    );
    Ok(out)
}

/// The connections saved for plugin `name`, as "name (workspace)".
pub fn connections_of(st: &AppState, name: &str) -> anyhow::Result<Vec<String>> {
    Ok(st.store.all_connections()?.into_iter().filter(|c| c.plugin == name).map(|c| format!("{} (workspace {})", c.name, c.workspace)).collect())
}

fn http(redirects: u32, timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false).max_redirects(redirects).build().into()
}

pub(crate) fn get(url: &str, limit: u64, timeout: Duration) -> Result<Vec<u8>, String> {
    // Downloads only: no credentials go along, so following redirects (GitHub's release
    // assets redirect to their storage) is fine.
    let mut res = http(5, timeout).get(url).call().map_err(|e| format!("couldn't download {url}: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("{url} answered {}", res.status()));
    }
    res.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| format!("reading {url}: {e}"))
}

/// Check `catalog` against its base64 Ed25519 `signature` with the base64 public `key`.
pub fn verify_catalog(catalog: &[u8], signature: &str, key: &str) -> Result<Catalog, String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let key: [u8; 32] = b64.decode(key.trim()).ok().and_then(|k| k.try_into().ok()).ok_or("The catalog key in the config isn't a base64 Ed25519 public key.")?;
    let key = ed25519_dalek::VerifyingKey::from_bytes(&key).map_err(|_| "The catalog key in the config isn't a valid Ed25519 public key.")?;
    let sig: [u8; 64] = b64.decode(signature.trim()).ok().and_then(|s| s.try_into().ok()).ok_or("The catalog's signature isn't readable.")?;
    key.verify_strict(catalog, &ed25519_dalek::Signature::from_bytes(&sig))
        .map_err(|_| "The plugin catalog's signature doesn't match the catalog key, so it was refused.".to_string())?;
    let c: Catalog = serde_json::from_slice(catalog).map_err(|e| format!("The plugin catalog isn't readable: {e}"))?;
    if c.format != 1 {
        return Err(format!("The plugin catalog has format {}; this OpSkills reads format 1. Upgrade OpSkills.", c.format));
    }
    Ok(c)
}

/// The official catalog, signature checked, cached for a few minutes.
pub fn catalog(st: &AppState, fresh: bool) -> Result<Catalog, String> {
    type Cached = Option<(String, Instant, Catalog)>;
    static CACHE: OnceLock<Mutex<Cached>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let url = &st.cfg.plugins.catalog_url;
    if !fresh
        && let Some((u, at, c)) = cache.lock().unwrap().as_ref()
        && u == url
        && at.elapsed() < CATALOG_TTL
    {
        return Ok(c.clone());
    }
    let body = get(url, 2_000_000, Duration::from_secs(20))?;
    let sig = get(&format!("{url}.sig"), 1_000, Duration::from_secs(20))?;
    let c = verify_catalog(&body, &String::from_utf8_lossy(&sig), &st.cfg.plugins.catalog_key)?;
    *cache.lock().unwrap() = Some((url.clone(), Instant::now(), c.clone()));
    Ok(c)
}

/// Write a pax 1.0 sparse file's data (a map of segments, then the segments) to `f`, whose
/// full size is `realsize`. macOS's tar stores files with runs of zeros this way.
fn write_sparse(data: &mut impl Read, f: &mut std::fs::File, realsize: u64) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    let bad = || "a sparse file's map is damaged".to_string();
    let mut consumed: u64 = 0;
    let mut number = |data: &mut dyn Read| -> Result<u64, String> {
        let mut n: u64 = 0;
        let mut digits = 0;
        loop {
            let mut b = [0u8; 1];
            data.read_exact(&mut b).map_err(|_| bad())?;
            consumed += 1;
            match b[0] {
                d @ b'0'..=b'9' if digits < 20 => {
                    n = n.checked_mul(10).and_then(|n| n.checked_add(u64::from(d - b'0'))).ok_or_else(bad)?;
                    digits += 1;
                }
                b'\n' if digits > 0 => return Ok(n),
                _ => return Err(bad()),
            }
        }
    };
    let count = number(data)?;
    if count > 100_000 {
        return Err(bad());
    }
    let mut segments = Vec::new();
    for _ in 0..count {
        segments.push((number(data)?, number(data)?));
    }
    // The map is padded to a 512-byte block.
    let pad = (512 - consumed % 512) % 512;
    std::io::copy(&mut data.take(pad), &mut std::io::sink()).map_err(|e| e.to_string())?;
    f.set_len(realsize).map_err(|e| e.to_string())?;
    for (offset, size) in segments {
        if offset.checked_add(size).is_none_or(|end| end > realsize) {
            return Err(bad());
        }
        f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        let copied = std::io::copy(&mut data.take(size), f).map_err(|e| e.to_string())?;
        if copied != size {
            return Err("a sparse file ends early".into());
        }
    }
    Ok(())
}

/// Unpack a `.tar.gz` plugin archive into `dest`: regular files and folders only, no
/// paths leaving it, within the size limits. The manifest's executable is made runnable.
/// macOS metadata (`._*` files) is skipped; sparse files (pax 1.0, as macOS's tar writes
/// them) are filled in.
fn unpack(archive: &[u8], dest: &Path) -> Result<PluginManifest, String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let bad = |m: &str| format!("The plugin archive {m}.");
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let mut total: u64 = 0;
    let mut files = 0;
    for entry in tar.entries().map_err(|e| bad(&format!("isn't a .tar.gz file ({e})")))? {
        let mut entry = entry.map_err(|e| bad(&format!("isn't a .tar.gz file, or is damaged ({e})")))?;
        // A pax sparse file keeps its real name and size in its pax header.
        let pax: BTreeMap<String, String> = match entry.pax_extensions() {
            Ok(Some(exts)) => exts.filter_map(|e| e.ok()).filter_map(|e| Some((e.key().ok()?.to_string(), e.value().ok()?.to_string()))).collect(),
            _ => BTreeMap::new(),
        };
        let sparse = match (pax.get("GNU.sparse.major").map(String::as_str), pax.get("GNU.sparse.minor").map(String::as_str)) {
            (Some("1"), Some("0")) => {
                let name = pax.get("GNU.sparse.name").ok_or_else(|| bad("has a sparse file without its name"))?;
                let size: u64 = pax.get("GNU.sparse.realsize").and_then(|s| s.parse().ok()).ok_or_else(|| bad("has a sparse file without its size"))?;
                Some((PathBuf::from(name), size))
            }
            (Some(_), _) => return Err(bad("has a sparse file in a format OpSkills can't read; pack it without sparse files")),
            _ => None,
        };
        let path = match &sparse {
            Some((name, _)) => name.clone(),
            None => entry.path().map_err(|_| bad("has a bad file name"))?.into_owned(),
        };
        if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("._")) {
            continue;
        }
        let mut rel = PathBuf::new();
        for c in path.components() {
            match c {
                Component::Normal(p) => rel.push(p),
                Component::CurDir => {}
                _ => return Err(bad(&format!("has a path that leaves its folder ({})", path.display()))),
            }
        }
        let kind = entry.header().entry_type();
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dest.join(&rel);
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if !kind.is_file() {
            return Err(bad(&format!("has {} that isn't a regular file (links aren't allowed)", rel.display())));
        }
        files += 1;
        total += sparse.as_ref().map(|(_, size)| *size).unwrap_or_else(|| entry.header().size().unwrap_or(0));
        if files > MAX_FILES || total > MAX_UNPACKED {
            return Err(bad("is too big unpacked"));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&target).map_err(|e| bad(&format!("lists {} twice ({e})", rel.display())))?;
        match &sparse {
            Some((_, size)) => write_sparse(&mut entry, &mut f, *size).map_err(|e| bad(&format!("is damaged ({e})")))?,
            None => {
                std::io::copy(&mut (&mut entry).take(MAX_UNPACKED), &mut f).map_err(|e| bad(&format!("is damaged ({e})")))?;
            }
        }
    }
    let manifest = read_manifest(dest).map_err(|e| bad(&format!("has no valid {MANIFEST_FILE} at its top ({e})")))?;
    let exe = dest.join(&manifest.executable);
    if !exe.is_file() {
        return Err(bad(&format!("doesn't contain its executable {}", manifest.executable)));
    }
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    Ok(manifest)
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Install an archive. `expect` is the catalog's name and version for it, when it came
/// from the catalog. Replaces another version of the same plugin. Blocking.
fn install_archive(st: &AppState, archive: &[u8], origin: PluginOrigin, expect: Option<(&str, &str)>, by: &By) -> Result<Installed, String> {
    let base = root(st);
    std::fs::create_dir_all(&base).map_err(|e| format!("creating {}: {e}", base.display()))?;
    let incoming = base.join(format!(".incoming-{}", uuid::Uuid::now_v7()));
    let result = (|| {
        std::fs::create_dir(&incoming).map_err(|e| e.to_string())?;
        let m = unpack(archive, &incoming)?;
        if let Some((name, version)) = expect
            && (m.name != name || m.version != version)
        {
            return Err(format!("The archive holds {} {}, not {name} {version} as the catalog says.", m.name, m.version));
        }
        if !m.compatible_with(crate::VERSION) {
            return Err(format!("{} {} needs OpSkills {} or later; this is {}.", m.title, m.version, m.min_opskills, crate::VERSION));
        }
        let dir = base.join(&m.name).join(&m.version);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        std::fs::create_dir_all(dir.parent().expect("has a parent")).map_err(|e| e.to_string())?;
        std::fs::rename(&incoming, &dir).map_err(|e| e.to_string())?;
        Ok((m, dir))
    })();
    let _ = std::fs::remove_dir_all(&incoming);
    let (manifest, dir) = result?;
    let mut records = st.store.plugin_records().map_err(|e| e.to_string())?;
    let before = records.get(&manifest.name).map(|r| r.version.clone());
    let record = PluginRecord { version: manifest.version.clone(), origin, installed_at: now_ms(), installed_by: by.label(), sha256: sha256_hex(archive) };
    records.insert(manifest.name.clone(), record.clone());
    st.store.put_plugin_records(&records).map_err(|e| e.to_string())?;
    // Other versions of it go; sources pick up the new one at their next refresh.
    if let Ok(entries) = std::fs::read_dir(base.join(&manifest.name)) {
        for e in entries.filter_map(|e| e.ok()) {
            if e.file_name().to_string_lossy() != manifest.version {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let (action, detail) = match &before {
        Some(v) if *v != manifest.version => ("plugin.update", format!("{v} to {}", manifest.version)),
        _ => ("plugin.install", format!("{} {}", manifest.version, if origin == PluginOrigin::Custom { "(custom)" } else { "(official)" })),
    };
    audit::record(st, by, None, action, Some(AuditTarget::new("plugin", &manifest.name, &manifest.title)), Some(detail));
    Ok(Installed { manifest, dir, origin, record: Some(record) })
}

/// Install (or update to) a plugin from the official catalog: `version`, or the newest
/// that runs here. Blocking.
pub fn install_from_catalog(st: &AppState, name: &str, version: Option<&str>, by: &By) -> Result<Installed, String> {
    let c = catalog(st, true)?;
    let entry = c.plugins.iter().find(|p| p.name == name).ok_or_else(|| format!("The catalog has no plugin {name}."))?;
    let plat = platform();
    let v = match version {
        Some(want) => entry.versions.iter().find(|v| v.version == want).ok_or_else(|| format!("The catalog has no {name} {want}."))?,
        None => entry.best(crate::VERSION, &plat).ok_or_else(|| format!("No version of {name} runs on this OpSkills ({}, {plat}).", crate::VERSION))?,
    };
    let dl = v.downloads.get(&plat).ok_or_else(|| format!("{name} {} isn't built for {plat}.", v.version))?;
    let archive = get(&dl.url, MAX_ARCHIVE, Duration::from_secs(120))?;
    let sum = sha256_hex(&archive);
    if !sum.eq_ignore_ascii_case(&dl.sha256) {
        return Err(format!("The download of {name} {} doesn't match the catalog's checksum, so it wasn't installed.", v.version));
    }
    install_archive(st, &archive, PluginOrigin::Official, Some((name, &v.version)), by)
}

/// Install an uploaded archive. One the official catalog lists (by checksum) is
/// official; anything else needs `allow_custom`. Blocking.
pub fn install_upload(st: &AppState, archive: &[u8], allow_custom: bool, by: &By) -> Result<Installed, String> {
    let sum = sha256_hex(archive);
    let official = catalog(st, false).ok().and_then(|c| {
        c.plugins.iter().find_map(|p| p.versions.iter().find(|v| v.downloads.values().any(|d| d.sha256.eq_ignore_ascii_case(&sum))).map(|v| (p.name.clone(), v.version.clone())))
    });
    match official {
        Some((name, version)) => install_archive(st, archive, PluginOrigin::Official, Some((&name, &version)), by),
        None if allow_custom => install_archive(st, archive, PluginOrigin::Custom, None, by),
        None => Err("This file isn't an official plugin (or the catalog couldn't be checked). Install it as a custom plugin only if you trust where it came from.".into()),
    }
}

/// Remove an installed plugin. Refused while sources or runbooks use it.
pub fn remove(st: &AppState, name: &str, by: &By) -> Result<(), String> {
    let users = used_by(st, name).map_err(|e| e.to_string())?;
    for (runbook, what) in [(false, "Inventory sources use"), (true, "Runbooks use")] {
        let list: Vec<String> = users.iter().filter(|u| u.runbook == runbook).map(|u| format!("{} ({})", u.name, u.workspace)).collect();
        if !list.is_empty() {
            return Err(format!("{what} it: {}. Remove or change them first.", list.join(", ")));
        }
    }
    let connections = connections_of(st, name).map_err(|e| e.to_string())?;
    if !connections.is_empty() {
        return Err(format!("Workspaces have connections for it: {}. Remove them first, in {}.", connections.join(", "), crate::connections::WHERE));
    }
    let mut records = st.store.plugin_records().map_err(|e| e.to_string())?;
    let Some(rec) = records.remove(name) else {
        return Err(format!("{name} isn't installed by OpSkills (a plugin in plugins.dir is removed from that folder)."));
    };
    st.store.put_plugin_records(&records).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(root(st).join(name));
    audit::record(st, by, None, "plugin.remove", Some(AuditTarget::new("plugin", name, name)), Some(rec.version));
    Ok(())
}

/// An installed plugin's folder as a `.tar.gz`, and the first 12 hex digits of its
/// SHA-256: what is sent to a host that runs the plugin, and what tells two builds apart
/// there. The same folder always gives the same bytes.
pub fn pack(p: &Installed) -> Result<(Vec<u8>, String), String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                walk(&path, base, out)?;
            } else if meta.is_file() {
                out.push(path.strip_prefix(base).unwrap_or(&path).to_path_buf());
            }
        }
        Ok(())
    }
    let fail = |e: std::io::Error| format!("Could not pack {}: {e}", p.manifest.title);
    let mut files = Vec::new();
    walk(&p.dir, &p.dir, &mut files).map_err(fail)?;
    files.sort();
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    let mut total = 0u64;
    for rel in files {
        use std::os::unix::fs::PermissionsExt;
        let full = p.dir.join(&rel);
        let data = std::fs::read(&full).map_err(fail)?;
        total += data.len() as u64;
        if total > MAX_UNPACKED {
            return Err(format!("{} is too large to send to a host.", p.manifest.title));
        }
        let executable = std::fs::metadata(&full).map_err(fail)?.permissions().mode() & 0o111 != 0;
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(if executable { 0o755 } else { 0o644 });
        h.set_mtime(0);
        h.set_uid(0);
        h.set_gid(0);
        h.set_cksum();
        tar.append_data(&mut h, &rel, data.as_slice()).map_err(fail)?;
    }
    let bytes = tar.into_inner().and_then(|gz| gz.finish()).map_err(fail)?;
    let digest = sha256_hex(&bytes)[..12].to_string();
    Ok((bytes, digest))
}

/// The environment a plugin runs with, besides PATH, LANG, HOME and TMPDIR: the server
/// variables its manifest allows, the source's name and workspace, and its settings
/// (defaults filled in, secrets read from the vault). Also the secret values, to hide.
/// Environment variables for a plugin, and the secret values among them.
pub type PluginEnv = (Vec<(String, String)>, Vec<String>);

pub fn run_env(st: &AppState, p: &Installed, item: &crate::model::Provides, workspace: &str, source: &str, settings: &BTreeMap<String, String>) -> Result<PluginEnv, String> {
    let mut env: Vec<(String, String)> = std::env::vars().filter(|(k, _)| p.manifest.allows_env(k)).collect();
    env.push(("OPSKILLS_WORKSPACE".into(), workspace.into()));
    env.push(("OPSKILLS_SOURCE".into(), source.into()));
    let mut hidden = Vec::new();
    for s in &item.settings {
        let given = settings.get(&s.key).cloned();
        let value = match (s.kind, given) {
            (crate::model::SettingKind::Secret, Some(reference)) => {
                let v = crate::secret_refs::value(&st.store, &st.vault, workspace, &reference).map_err(|e| format!("{}: {e}", s.label))?;
                hidden.push(v.clone());
                Some(v)
            }
            (_, Some(v)) => Some(v),
            (_, None) => s.default.clone(),
        };
        if let Some(v) = value {
            env.push((format!("OPSKILLS_CONFIG_{}", s.key), v));
        }
    }
    Ok((env, hidden))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Signed with the official catalog key by OpenSSL (`openssl pkeyutl -sign -rawin`),
    // as the plugins repo's release workflow does.
    const SIGNED: &[u8] = b"{\"format\":1}\n";
    const SIGNATURE: &str = "8LLRoF5ZVwf/H6WVGL1lUSIwb2KOcfZmx4HR3Wegdv7tFrEjdN3kEqQ7DRMMKyrVtkrErfYeZp+2NB/Vvcs3DQ==";

    #[test]
    fn the_official_key_checks_an_openssl_signature() {
        let c = verify_catalog(SIGNED, SIGNATURE, crate::config::OFFICIAL_CATALOG_KEY).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((c.format, c.plugins.len()), (1, 0));
        assert!(verify_catalog(b"{\"format\":1,\"plugins\":[]}\n", SIGNATURE, crate::config::OFFICIAL_CATALOG_KEY).unwrap_err().contains("doesn't match"));
    }
}

