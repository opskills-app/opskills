//! Where a run's output lives. While a run is going, its lines are rows in the database;
//! when it ends they move to one gzip file of JSON lines in the data folder
//! (`output/<id prefix>/<run id>.jsonl.gz`), and from there, when S3-compatible storage
//! is set up, to the bucket.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

use crate::model::LogLine;

/// The folder under the data directory.
pub const DIR: &str = "output";

/// Where a run's output file goes. Run ids are UUID v7, so the first four characters
/// change about every 50 days and keep each folder a manageable size.
pub fn path_for(output_dir: &Path, run_id: &str) -> PathBuf {
    let shard: String = run_id.chars().filter(|c| c.is_ascii_hexdigit()).take(4).collect();
    output_dir.join(if shard.is_empty() { "0000".into() } else { shard }).join(format!("{run_id}.jsonl.gz"))
}

/// Write `lines` to `path` safely: a temporary file, synced, then renamed into place.
/// Returns the file's size.
pub fn write_lines(path: &Path, lines: &[LogLine]) -> Result<u64> {
    let dir = path.parent().context("output path has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    {
        let file = std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let mut gz = GzEncoder::new(std::io::BufWriter::new(file), Compression::default());
        for l in lines {
            serde_json::to_writer(&mut gz, l)?;
            gz.write_all(b"\n")?;
        }
        let file = gz.finish()?.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("moving {} into place", path.display()))?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    Ok(std::fs::metadata(path)?.len())
}

/// The lines in an output file.
pub fn read_lines(path: &Path) -> Result<Vec<LogLine>> {
    read_from(std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?)
}

/// The lines in gzip JSON-lines bytes (a file or a downloaded object).
pub fn read_from(r: impl std::io::Read) -> Result<Vec<LogLine>> {
    let mut out = Vec::new();
    for line in BufReader::new(GzDecoder::new(r)).lines() {
        let line = line.context("reading output")?;
        if !line.is_empty() {
            out.push(serde_json::from_str(&line).context("reading an output line")?);
        }
    }
    Ok(out)
}


// Keeping output: moving it to files, to the bucket, and back for reading.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::model::{OutputStore, RunHead};
use crate::web::AppState;

/// How long a copy downloaded from the bucket stays on disk.
const CACHE_FOR: Duration = Duration::from_secs(3600);
/// Uploads per pass, so a backlog doesn't hold up newer runs.
const UPLOADS_PER_PASS: usize = 50;
/// How long to wait before trying a failed upload again.
const RETRY_AFTER: Duration = Duration::from_secs(300);

/// The keeper's state: uploads to do, and copies downloaded for reading.
pub struct Keeper {
    /// Runs whose file should go to the bucket.
    pending: Mutex<VecDeque<String>>,
    /// Failed uploads, with when to try again.
    retry: Mutex<HashMap<String, Instant>>,
    /// Look through every run for files to upload and stale copies (at start, and when
    /// the storage settings change).
    rescan: AtomicBool,
    /// Copies downloaded from the bucket, and when.
    cached: Mutex<HashMap<String, Instant>>,
    last_error: Mutex<Option<(u64, String)>>,
    /// One pass at a time.
    turn: Mutex<()>,
}

impl Default for Keeper {
    fn default() -> Self {
        Keeper {
            pending: Mutex::default(),
            retry: Mutex::default(),
            rescan: AtomicBool::new(true),
            cached: Mutex::default(),
            last_error: Mutex::default(),
            turn: Mutex::default(),
        }
    }
}

impl Keeper {
    /// The storage settings changed: look at every run again on the next pass.
    pub fn settings_changed(&self) {
        self.rescan.store(true, Ordering::SeqCst);
        self.retry.lock().unwrap().clear();
    }

    pub fn pending_uploads(&self) -> usize {
        self.pending.lock().unwrap().len() + self.retry.lock().unwrap().len()
    }

    pub fn last_error(&self) -> Option<(u64, String)> {
        self.last_error.lock().unwrap().clone()
    }
}

/// Keep output in its place every few seconds.
pub fn spawn(st: Arc<AppState>) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(5));
        loop {
            every.tick().await;
            let st = st.clone();
            let _ = tokio::task::spawn_blocking(move || keep(&st)).await;
        }
    });
}

/// A client for the bucket, if one is set up.
pub fn bucket(st: &AppState) -> Result<Option<crate::s3::S3>, String> {
    match st.store.output_storage().map_err(|e| e.to_string())?.s3 {
        Some(s) => crate::s3::S3::open(&st.store, &st.vault, &s).map(Some),
        None => Ok(None),
    }
}

/// One pass: move ended runs' rows to files, send files to the bucket, drop old copies.
pub fn keep(st: &AppState) {
    let k = &st.output;
    let _turn = k.turn.lock().unwrap_or_else(|e| e.into_inner());
    let s3_on = matches!(st.store.output_storage(), Ok(s) if s.s3.is_some());
    // Rows of runs that ended (including runs interrupted by a stop) become files.
    for id in st.store.runs_with_output_rows().unwrap_or_default() {
        match st.store.archive_output(&id) {
            Ok(Some(_)) if s3_on => k.pending.lock().unwrap().push_back(id),
            Ok(_) => {}
            Err(e) => tracing::error!(run_id = %id, error = %format!("{e:#}"), "moving output to a file failed"),
        }
    }
    if k.rescan.swap(false, Ordering::SeqCst) {
        rescan(st, s3_on);
    }
    if s3_on {
        upload(st);
    }
    let now = Instant::now();
    let stale: Vec<String> = k.cached.lock().unwrap().iter().filter(|(_, at)| now.duration_since(**at) > CACHE_FOR).map(|(id, _)| id.clone()).collect();
    for id in stale {
        k.cached.lock().unwrap().remove(&id);
        if matches!(st.store.run(&id), Ok(Some(r)) if r.output_store == Some(OutputStore::S3)) {
            let _ = std::fs::remove_file(st.store.output_path(&id));
        }
    }
}

/// Queue every file for the bucket, and drop copies left from before a restart.
fn rescan(st: &AppState, s3_on: bool) {
    let heads = match st.store.all_run_heads() {
        Ok(h) => h,
        Err(e) => return tracing::error!(error = %format!("{e:#}"), "listing runs for output storage failed"),
    };
    let mut pending = st.output.pending.lock().unwrap();
    pending.clear();
    for h in heads {
        match h.output_store {
            Some(OutputStore::File) if s3_on => pending.push_back(h.id),
            Some(OutputStore::S3) => {
                let _ = std::fs::remove_file(st.store.output_path(&h.id));
            }
            _ => {}
        }
    }
}

fn upload(st: &AppState) {
    let k = &st.output;
    let now = Instant::now();
    let due: Vec<String> = k.retry.lock().unwrap().iter().filter(|(_, at)| **at <= now).map(|(id, _)| id.clone()).collect();
    for id in due {
        k.retry.lock().unwrap().remove(&id);
        k.pending.lock().unwrap().push_back(id);
    }
    let batch: Vec<String> = {
        let mut p = k.pending.lock().unwrap();
        let n = p.len().min(UPLOADS_PER_PASS);
        p.drain(..n).collect()
    };
    if batch.is_empty() {
        return;
    }
    let s3 = match bucket(st) {
        Ok(Some(s3)) => s3,
        Ok(None) => return,
        Err(e) => {
            *k.last_error.lock().unwrap() = Some((crate::model::now_ms(), e.clone()));
            tracing::warn!(error = %e, "can't use the output bucket");
            let mut retry = k.retry.lock().unwrap();
            for id in batch {
                retry.insert(id, now + RETRY_AFTER);
            }
            return;
        }
    };
    for id in batch {
        let path = st.store.output_path(&id);
        let Ok(bytes) = std::fs::read(&path) else { continue };
        match s3.put(&s3.settings().key(&id), &bytes) {
            Ok(()) => {
                st.metrics.output_uploaded(true);
                if let Err(e) = st.store.set_output_store(&id, Some(OutputStore::S3)) {
                    tracing::error!(run_id = %id, error = %format!("{e:#}"), "recording uploaded output failed");
                    continue;
                }
                let _ = std::fs::remove_file(&path);
            }
            Err(e) => {
                st.metrics.output_uploaded(false);
                tracing::warn!(run_id = %id, error = %e, "sending output to the bucket failed; trying again later");
                *k.last_error.lock().unwrap() = Some((crate::model::now_ms(), e));
                k.retry.lock().unwrap().insert(id, now + RETRY_AFTER);
            }
        }
    }
}

/// Make sure an ended run's output can be read from disk: download it from the bucket
/// when that's where it is. Call before reading, off the async threads.
pub fn ensure_local(st: &AppState, run: &crate::model::Run) -> Result<(), String> {
    if run.output_store != Some(OutputStore::S3) {
        return Ok(());
    }
    let path = st.store.output_path(&run.id);
    if path.exists() {
        return Ok(());
    }
    let s3 = bucket(st)?.ok_or("This run's output is in S3-compatible storage, which isn't set up anymore (Settings > Server > Output storage).")?;
    let bytes = s3.get(&s3.settings().key(&run.id))?.ok_or("This run's output is missing from the bucket.")?;
    let dir = path.parent().ok_or("bad output path")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("download");
    std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("saving the downloaded output: {e}"))?;
    st.output.cached.lock().unwrap().insert(run.id.clone(), Instant::now());
    Ok(())
}

/// Objects of runs whose output is in the bucket, to delete after the runs go.
pub fn in_bucket(heads: &[RunHead]) -> Vec<String> {
    heads.iter().filter(|h| h.output_store == Some(OutputStore::S3)).map(|h| h.id.clone()).collect()
}

/// Delete these runs' objects from the bucket, in the background. Failures are logged:
/// a bucket lifecycle rule can clean up what's left.
pub fn delete_objects(st: &Arc<AppState>, ids: Vec<String>) {
    if ids.is_empty() {
        return;
    }
    let st = st.clone();
    tokio::task::spawn_blocking(move || delete_objects_now(&st, &ids));
}

pub fn delete_objects_now(st: &AppState, ids: &[String]) {
    let s3 = match bucket(st) {
        Ok(Some(s3)) => s3,
        Ok(None) => return,
        Err(e) => return tracing::warn!(error = %e, objects = ids.len(), "can't delete output from the bucket"),
    };
    for id in ids {
        if let Err(e) = s3.delete(&s3.settings().key(id)) {
            tracing::warn!(run_id = %id, error = %e, "deleting output from the bucket failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_round_trip_and_are_sharded() {
        let dir = std::env::temp_dir().join(format!("opskills-out-{}", uuid::Uuid::now_v7()));
        let id = "0193a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
        let path = path_for(&dir, id);
        assert!(path.ends_with(format!("0193/{id}.jsonl.gz")), "{}", path.display());
        let lines: Vec<LogLine> = (1..=3).map(|i| LogLine { seq: i, ts: 1000 + i, step: 0, host: "h".into(), stream: "stdout".into(), line: format!("line {i} with \"quotes\"\nand a newline"), ..Default::default() }).collect();
        let size = write_lines(&path, &lines).unwrap();
        assert!(size > 0 && !path.with_extension("tmp").exists());
        let back = read_lines(&path).unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back[2].line, lines[2].line);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
