//! Git sync: a workspace's runbooks come from its Git repository.
//!
//! The repository is fetched on a timer, or at once when its host calls. What its newest
//! commit would change is worked out with the same check an import by hand gets, and
//! then waits for a person to apply it, or is applied by itself where the workspace's
//! Admin chose that. Either way it goes in whole or not at all.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::api::{import_files, GitImport, ImportFile, ImportOptions, Report};
use crate::audit::{self, By};
use crate::git::{self, Credential, Fetched};
use crate::model::{now_ms, GitAuth, GitPending, GitState, GitSync};
use crate::web::AppState;

/// How often a workspace's repository is fetched, in milliseconds.
pub const INTERVAL_MS: u64 = 5 * 60 * 1000;
/// Calls from a Git host closer together than this are taken as one.
const HOOK_QUIET_MS: u64 = 10 * 1000;

/// One fetch or apply at a time for each workspace.
#[derive(Default)]
pub struct Locks(Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>);

impl Locks {
    fn of(&self, workspace: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).entry(workspace.to_string()).or_default().clone()
    }
}

/// Why a fetch or an apply didn't happen.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// The workspace has no repository.
    NotConnected,
    /// The repository has moved on from the commit that was looked at.
    Moved(String),
    /// Something else, in words.
    Other(String),
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Failure::NotConnected => "This workspace isn't connected to a Git repository.".into(),
            Failure::Moved(now) => format!("The repository has moved on to commit {now} since you looked. Look at the changes again, then apply."),
            Failure::Other(why) => why.clone(),
        }
    }
}

fn other(e: impl std::fmt::Display) -> Failure {
    Failure::Other(e.to_string())
}

/// Where a workspace's copy of its repository is kept. Only a cache: a fetch makes it again.
pub fn dir(st: &AppState, workspace: &str) -> PathBuf {
    st.cfg.data.dir.join("git").join(workspace)
}

/// Drop a workspace's copy of its repository.
pub fn forget(st: &AppState, workspace: &str) {
    git::forget(&dir(st, workspace));
}

/// A sentence that starts with a capital, from one that Git or the vault began small.
fn sentence(why: &str) -> String {
    let mut chars = why.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn credential(st: &AppState, workspace: &str, sync: &GitSync) -> Result<Credential, String> {
    let secret = |name: &str| crate::secret_refs::value(&st.store, &st.vault, workspace, name);
    Ok(match &sync.auth {
        GitAuth::None => Credential::None,
        GitAuth::Token { username, secret: name } => Credential::Token { username: username.clone(), password: secret(name)? },
        GitAuth::SshKey { secret: name } => Credential::SshKey { key: secret(name)?, host_keys: sync.host_keys.clone() },
    })
}

/// What the fetched commit comes to in the workspace: as a check, or for real.
fn import(st: &AppState, workspace: &str, sync: &GitSync, fetched: &Fetched, check: bool, by: &By) -> Result<Report, Failure> {
    let files = fetched.files.iter().map(|(name, content)| ImportFile { name: name.clone(), content: content.clone() }).collect();
    let options = ImportOptions { check, enable_schedules: sync.enable_schedules, git: Some(GitImport { commit: fetched.commit.short().to_string(), removed: sync.removed }), archive: None };
    import_files(st, workspace, by, files, &options).map_err(|e| other(e.detail()))
}

fn pending(report: &Report) -> GitPending {
    GitPending { created: report.created, updated: report.updated, removed: report.removed, refused: report.refused }
}

/// Record an apply: where the workspace now stands, and who brought it there.
fn applied(st: &AppState, workspace: &str, state: &mut GitState, fetched: &Fetched, report: &Report, by: &By) {
    state.applied = Some(fetched.commit.clone());
    state.applied_by = Some(by.label());
    state.applied_at = Some(now_ms());
    state.pending = GitPending::default();
    // An apply that found the workspace as the repository has it changed nothing.
    if report.created + report.updated + report.removed == 0 {
        return;
    }
    let detail = format!(
        "commit {} by {}: {}; {} created, {} updated, {} removed",
        fetched.commit.short(),
        fetched.commit.author,
        fetched.commit.subject,
        report.created,
        report.updated,
        report.removed
    );
    audit::record(st, by, Some(workspace), "git.apply", None, Some(detail));
}

/// Fetch the workspace's repository now and work out what its newest commit would
/// change. Where the workspace applies by itself, and nothing is refused, apply it.
/// A fetch that fails is not an error of this call: it is in the state that comes back.
pub async fn fetch(st: &Arc<AppState>, workspace: &str) -> Result<GitState, Failure> {
    let lock = st.git.of(workspace);
    let _one_at_a_time = lock.lock().await;
    let sync = st.store.git_sync(workspace).map_err(other)?.ok_or(Failure::NotConnected)?;
    let mut state = st.store.git_state(workspace).map_err(other)?;
    let fetched = match credential(st, workspace, &sync) {
        Ok(credential) => {
            let (cfg, folder, settings) = (st.cfg.clone(), dir(st, workspace), sync.clone());
            tokio::task::spawn_blocking(move || git::fetch(&cfg.git, &cfg.ssh, &folder, &settings, &credential)).await.map_err(other)?
        }
        Err(why) => Err(format!("the sign-in couldn't be read from the vault: {why}")),
    };
    state.checked_at = Some(now_ms());
    match fetched {
        Err(why) => {
            tracing::warn!(workspace, error = %why, "fetching the workspace's Git repository failed");
            state.error = Some(format!("Fetching failed: {why}"));
        }
        Ok(fetched) => {
            state.error = None;
            state.commit = Some(fetched.commit.clone());
            let system = By::system("git sync");
            let report = import(st, workspace, &sync, &fetched, true, &system)?;
            state.pending = pending(&report);
            if state.pending.is_empty() {
                // Nothing to do: the workspace is at this commit already.
                if state.applied.as_ref() != Some(&fetched.commit) {
                    state.applied = Some(fetched.commit.clone());
                }
            } else if sync.automatic && report.refused == 0 {
                let report = import(st, workspace, &sync, &fetched, false, &system)?;
                if report.applied {
                    applied(st, workspace, &mut state, &fetched, &report, &system);
                } else {
                    state.pending = pending(&report);
                }
            }
        }
    }
    st.store.put_git_state(workspace, &state).map_err(other)?;
    Ok(state)
}

/// The commit last fetched, and what applying it would do. Nothing is fetched and
/// nothing changes.
pub(crate) async fn changes(st: &Arc<AppState>, workspace: &str) -> Result<(Fetched, Report), Failure> {
    let sync = st.store.git_sync(workspace).map_err(other)?.ok_or(Failure::NotConnected)?;
    let (cfg, folder, settings) = (st.cfg.clone(), dir(st, workspace), sync.clone());
    let fetched = tokio::task::spawn_blocking(move || git::read(&cfg.git, &folder, &settings)).await.map_err(other)?.map_err(|why| Failure::Other(sentence(&why)))?;
    let report = import(st, workspace, &sync, &fetched, true, &By::system("git sync"))?;
    Ok((fetched, report))
}

/// Apply the commit last fetched, for `by`. With `expect`, only if it is still that
/// commit: what gets applied is what was looked at.
pub(crate) async fn apply(st: &Arc<AppState>, workspace: &str, by: &By, expect: Option<&str>) -> Result<(Fetched, Report), Failure> {
    let lock = st.git.of(workspace);
    let _one_at_a_time = lock.lock().await;
    let sync = st.store.git_sync(workspace).map_err(other)?.ok_or(Failure::NotConnected)?;
    let (cfg, folder, settings) = (st.cfg.clone(), dir(st, workspace), sync.clone());
    let fetched = tokio::task::spawn_blocking(move || git::read(&cfg.git, &folder, &settings)).await.map_err(other)?.map_err(|why| Failure::Other(sentence(&why)))?;
    if expect.is_some_and(|sha| sha != fetched.commit.sha) {
        return Err(Failure::Moved(fetched.commit.short().to_string()));
    }
    let report = import(st, workspace, &sync, &fetched, false, by)?;
    let mut state = st.store.git_state(workspace).map_err(other)?;
    state.commit = Some(fetched.commit.clone());
    if report.applied {
        applied(st, workspace, &mut state, &fetched, &report, by);
    } else {
        state.pending = pending(&report);
    }
    st.store.put_git_state(workspace, &state).map_err(other)?;
    Ok((fetched, report))
}

/// A Git host called the address with this token: fetch that workspace's repository
/// now. False when no workspace has such an address.
pub fn hooked(st: &Arc<AppState>, token: &str) -> bool {
    let hash = crate::auth::token_hash(token);
    let Ok(all) = st.store.git_syncs() else { return false };
    for (workspace, _) in all {
        let Ok(state) = st.store.git_state(&workspace) else { continue };
        if state.hook_hash.as_deref() != Some(hash.as_str()) {
            continue;
        }
        // A push often calls more than once; one fetch answers them all.
        if state.checked_at.is_none_or(|at| now_ms().saturating_sub(at) >= HOOK_QUIET_MS) {
            let st = st.clone();
            tokio::spawn(async move {
                if let Err(why) = fetch(&st, &workspace).await {
                    tracing::warn!(workspace, error = %why.message(), "a fetch asked for by the Git host failed");
                }
            });
        }
        return true;
    }
    false
}

/// Fetch every connected workspace's repository when its time has come.
pub fn spawn(st: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(20));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let Ok(all) = st.store.git_syncs() else { continue };
            for (workspace, _) in all {
                let due = st.store.git_state(&workspace).map(|s| s.checked_at.is_none_or(|at| now_ms().saturating_sub(at) >= INTERVAL_MS)).unwrap_or(false);
                if due && let Err(why) = fetch(&st, &workspace).await {
                    tracing::warn!(workspace, error = %why.message(), "the timed fetch of a Git repository failed");
                }
            }
        }
    });
}
