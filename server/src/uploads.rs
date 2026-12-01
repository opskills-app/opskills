//! Files given to a run: uploaded before the run starts, kept under the data folder
//! until the run that takes them ends, and removed after an hour when no run does.
//!
//! An upload belongs to one runbook and is used by one run. On disk it is two files,
//! `<id>` with the bytes and `<id>.json` with what is known about it.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::now_ms;

/// The largest file an agent call carries, and so the most `runs.max_file_mb` can be.
pub const MAX_FILE_MB: u64 = 32;
/// How long an upload waits for a run to take it.
pub const UNUSED_FOR_MS: u64 = 3_600_000;

/// What is known about an uploaded file. The bytes are never in here.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Upload {
    pub id: String,
    pub runbook: String,
    pub workspace: String,
    /// Who uploaded it.
    pub by: String,
    /// What it was called where it came from, without any folder.
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub created_at: u64,
    /// The run that took it; until then it waits, and is removed after an hour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

impl Upload {
    pub fn expires_at(&self) -> u64 {
        self.created_at + UNUSED_FOR_MS
    }
}

pub struct Uploads {
    dir: PathBuf,
    max_bytes: u64,
    /// One change to an upload's record at a time, so two runs can't take the same file.
    lock: Mutex<()>,
}

/// A file's name as it is kept and shown: its last part, without control characters,
/// at most 100 characters; `file` when nothing is left.
pub fn tidy_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = last.chars().filter(|c| !c.is_control()).take(100).collect();
    let clean = clean.trim();
    if clean.is_empty() || clean == "." || clean == ".." { "file".into() } else { clean.to_string() }
}

/// The name the file gets on a host: letters, digits, dots, dashes and underscores,
/// anything else as an underscore, and never starting with a dot or a dash.
pub fn host_name(name: &str) -> String {
    let safe: String = tidy_name(name).chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let safe = safe.trim_start_matches(['.', '-']).to_string();
    if safe.is_empty() { "file".into() } else { safe }
}

/// Upload ids are UUIDs; anything else is refused so an id can't point outside the folder.
fn safe_id(id: &str) -> bool {
    id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

impl Uploads {
    pub fn new(data_dir: &Path, max_mb: u64) -> Uploads {
        Uploads { dir: data_dir.join("uploads"), max_bytes: max_mb.clamp(1, MAX_FILE_MB) * 1024 * 1024, lock: Mutex::new(()) }
    }

    /// The most bytes one file may have.
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Where an upload's bytes are.
    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    fn record(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)?;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(bytes)?;
        f.sync_all()
    }

    /// Keep `bytes` as a file for a run of `runbook`.
    pub fn save(&self, runbook: &str, workspace: &str, by: &str, name: &str, bytes: &[u8]) -> Result<Upload, String> {
        if bytes.len() as u64 > self.max_bytes {
            return Err(format!("The file is larger than {} MB, the most a run's file can be.", self.max_bytes / 1024 / 1024));
        }
        let upload = Upload {
            id: uuid::Uuid::now_v7().to_string(),
            runbook: runbook.into(),
            workspace: workspace.into(),
            by: by.into(),
            name: tidy_name(name),
            size: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(bytes)),
            created_at: now_ms(),
            run: None,
        };
        let keep = || -> std::io::Result<()> {
            self.write(&self.path(&upload.id), bytes)?;
            self.write(&self.record(&upload.id), serde_json::to_string(&upload).unwrap_or_default().as_bytes())
        };
        keep().map_err(|e| {
            self.remove(&upload.id);
            format!("The file couldn't be kept on the server: {e}.")
        })?;
        Ok(upload)
    }

    pub fn get(&self, id: &str) -> Option<Upload> {
        if !safe_id(id) {
            return None;
        }
        serde_json::from_str(&std::fs::read_to_string(self.record(id)).ok()?).ok()
    }

    /// Whether `id` is a file a run of `runbook` could take now.
    pub fn check(&self, id: &str, runbook: &str) -> Result<Upload, String> {
        const GONE: &str = "isn't a file that was uploaded for this runbook, or it waited more than an hour and was removed. Upload it again.";
        let upload = self.get(id).filter(|u| u.runbook == runbook).ok_or_else(|| GONE.to_string())?;
        if upload.run.is_some() {
            return Err("was already used by a run. Upload the file again.".into());
        }
        if now_ms() > upload.expires_at() {
            return Err(GONE.into());
        }
        Ok(upload)
    }

    /// Give the upload to `run`: no other run can take it, and it stays until that run ends.
    pub fn take(&self, id: &str, runbook: &str, run: &str) -> Result<Upload, String> {
        let _one = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut upload = self.check(id, runbook)?;
        upload.run = Some(run.into());
        self.write(&self.record(id), serde_json::to_string(&upload).unwrap_or_default().as_bytes()).map_err(|e| format!("couldn't be given to the run: {e}."))?;
        Ok(upload)
    }

    pub fn remove(&self, id: &str) {
        if safe_id(id) {
            let _ = std::fs::remove_file(self.path(id));
            let _ = std::fs::remove_file(self.record(id));
        }
    }

    /// Remove the files of `run`, which has ended.
    pub fn remove_for(&self, run: &str) {
        for upload in self.all().into_iter().filter(|u| u.run.as_deref() == Some(run)) {
            self.remove(&upload.id);
        }
    }

    fn all(&self) -> Vec<Upload> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return vec![] };
        entries.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".json").map(str::to_string))).filter_map(|id| self.get(&id)).collect()
    }

    /// Remove what nobody will use: uploads no run took within the hour, uploads whose
    /// run `is_over`, and bytes left without a record. Returns how many went.
    pub fn purge(&self, is_over: impl Fn(&str) -> bool) -> usize {
        let _one = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();
        let mut gone = 0;
        let all = self.all();
        for upload in &all {
            let stale = match &upload.run {
                None => now > upload.expires_at(),
                Some(run) => is_over(run),
            };
            if stale {
                self.remove(&upload.id);
                gone += 1;
            }
        }
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let orphan = safe_id(&name) && !all.iter().any(|u| u.id == name);
                let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_millis() as u64 > UNUSED_FOR_MS);
                if orphan && old {
                    let _ = std::fs::remove_file(entry.path());
                    gone += 1;
                }
            }
        }
        gone
    }
}

/// Now and every five minutes, remove the uploads nobody will use: those no run took
/// within their hour, and those whose run is over or gone.
pub fn spawn(st: std::sync::Arc<crate::web::AppState>) {
    tokio::spawn(async move {
        loop {
            let st2 = st.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let gone = st2.uploads.purge(|run| st2.store.run(run).ok().flatten().is_none_or(|r| r.status.is_finished()));
                if gone > 0 {
                    tracing::info!(files = gone, "removed uploaded files no run will use");
                }
            })
            .await;
            tokio::time::sleep(std::time::Duration::from_secs(300)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_tidied_for_the_record_and_for_hosts() {
        assert_eq!(tidy_name("C:\\Users\\maria\\release 2.8.1.tgz"), "release 2.8.1.tgz");
        assert_eq!(tidy_name("../../etc/passwd"), "passwd");
        assert_eq!(tidy_name("  \u{7}\n "), "file");
        assert_eq!(tidy_name(".."), "file");
        assert_eq!(tidy_name(&"x".repeat(300)).len(), 100);
        assert_eq!(host_name("release 2.8.1 (final).tgz"), "release_2.8.1__final_.tgz");
        assert_eq!(host_name("-rf"), "rf");
        assert_eq!(host_name(".env"), "env");
        assert_eq!(host_name("résumé.pdf"), "r_sum_.pdf");
        assert_eq!(host_name("$(reboot)"), "__reboot_");
        assert_eq!(host_name("..."), "file");
    }

    #[test]
    fn an_upload_is_for_one_runbook_and_one_run() {
        let dir = std::env::temp_dir().join(format!("opskills-uploads-{}", uuid::Uuid::now_v7()));
        let uploads = Uploads::new(&dir, 1);
        let up = uploads.save("rb-1", "default", "maria", "notes.txt", b"hello").unwrap();
        assert_eq!((up.name.as_str(), up.size, up.sha256.as_str()), ("notes.txt", 5, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"));
        assert_eq!(std::fs::read(uploads.path(&up.id)).unwrap(), b"hello");
        assert!(uploads.save("rb-1", "default", "maria", "big", &vec![0u8; 1024 * 1024 + 1]).unwrap_err().contains("larger than 1 MB"));
        assert!(uploads.check(&up.id, "rb-2").is_err(), "another runbook can't use it");
        assert!(uploads.check("../../etc/passwd", "rb-1").is_err());
        assert!(uploads.check("00000000-0000-0000-0000-000000000000", "rb-1").is_err());
        assert_eq!(uploads.take(&up.id, "rb-1", "run-1").unwrap().run.as_deref(), Some("run-1"));
        assert!(uploads.take(&up.id, "rb-1", "run-2").unwrap_err().contains("already used"));
        // A run that goes on keeps its file; one that is over loses it.
        assert_eq!(uploads.purge(|_| false), 0);
        assert!(uploads.path(&up.id).exists());
        assert_eq!(uploads.purge(|run| run == "run-1"), 1);
        assert!(!uploads.path(&up.id).exists() && uploads.get(&up.id).is_none());
        // An upload nobody took goes after its hour.
        let waiting = uploads.save("rb-1", "default", "maria", "a", b"a").unwrap();
        assert_eq!(uploads.purge(|_| false), 0);
        let mut old = waiting.clone();
        old.created_at -= UNUSED_FOR_MS + 1;
        std::fs::write(dir.join("uploads").join(format!("{}.json", old.id)), serde_json::to_string(&old).unwrap()).unwrap();
        assert!(uploads.check(&old.id, "rb-1").is_err());
        assert_eq!(uploads.purge(|_| false), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
