//! Pausing new runs, for the whole server or for one workspace.
//!
//! The pauses are kept in the database, so they hold across a restart. This is the copy
//! in memory that every start and every queued run asks. Several servers sharing a
//! database would each have to load it again when another one changes it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Result;
use tokio::sync::watch;

use crate::audit::{self, By};
use crate::model::{Pause, PauseScope, now_ms};
use crate::store::Store;
use crate::web::AppState;

/// How often pauses with an end time are checked.
const TICK: Duration = Duration::from_secs(1);

/// Why a run can't start now.
#[derive(Clone, Debug, PartialEq)]
pub enum Blocked {
    /// The server is stopping and waits only for the runs already going.
    Stopping,
    Server(Pause),
    Workspace(Pause),
}

impl Blocked {
    /// The sentence a refused start answers with.
    pub fn message(&self) -> String {
        let (where_, pause) = match self {
            Blocked::Stopping => return "The server is stopping, so it starts no new runs. Try again in a moment.".into(),
            Blocked::Server(p) => ("on this server", p),
            Blocked::Workspace(p) => ("in this workspace", p),
        };
        let mut out = format!("New runs are paused {where_} by {}", pause.by);
        let message = pause.message.trim();
        if message.is_empty() {
            out.push('.');
        } else {
            out.push_str(": ");
            out.push_str(message);
            if !message.ends_with(['.', '!', '?']) {
                out.push('.');
            }
        }
        if let Some(until) = pause.until {
            out.push_str(&format!(" They resume at {}.", utc_time(until)));
        }
        out
    }
}

/// `2026-11-30 14:30 UTC`.
fn utc_time(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64).map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_default()
}

#[derive(Default)]
struct State {
    server: Option<Pause>,
    workspaces: HashMap<String, Pause>,
}

pub struct Pauses {
    state: RwLock<State>,
    /// Counts up at every change, so queued runs look again.
    changed: watch::Sender<u64>,
    stopping: AtomicBool,
}

impl Pauses {
    /// Read the pauses the database holds.
    pub fn load(store: &Store) -> Result<Arc<Self>> {
        let mut state = State::default();
        for (scope, pause) in store.pauses()? {
            match scope {
                PauseScope::Server => state.server = Some(pause),
                PauseScope::Workspace(slug) => {
                    state.workspaces.insert(slug, pause);
                }
            }
        }
        Ok(Arc::new(Pauses { state: RwLock::new(state), changed: watch::channel(0).0, stopping: AtomicBool::new(false) }))
    }

    /// The server-wide pause, while it holds.
    pub fn server(&self) -> Option<Pause> {
        let now = now_ms();
        self.state.read().unwrap().server.clone().filter(|p| p.in_effect(now))
    }

    /// A workspace's own pause, while it holds.
    pub fn workspace(&self, slug: &str) -> Option<Pause> {
        let now = now_ms();
        self.state.read().unwrap().workspaces.get(slug).cloned().filter(|p| p.in_effect(now))
    }

    /// How many workspaces are paused on their own.
    pub fn paused_workspaces(&self) -> usize {
        let now = now_ms();
        self.state.read().unwrap().workspaces.values().filter(|p| p.in_effect(now)).count()
    }

    /// Why a run in workspace `slug` may not start now, if anything stops it.
    pub fn blocking(&self, slug: &str) -> Option<Blocked> {
        if self.stopping.load(Ordering::Relaxed) {
            return Some(Blocked::Stopping);
        }
        self.server().map(Blocked::Server).or_else(|| self.workspace(slug).map(Blocked::Workspace))
    }

    /// Set a pause, or lift it with `None`, here and in the database.
    pub fn set(&self, store: &Store, scope: &PauseScope, pause: Option<Pause>) -> Result<()> {
        store.put_pause(scope, pause.as_ref())?;
        {
            let mut state = self.state.write().unwrap();
            match scope {
                PauseScope::Server => state.server = pause,
                PauseScope::Workspace(slug) => {
                    match pause {
                        Some(p) => state.workspaces.insert(slug.clone(), p),
                        None => state.workspaces.remove(slug),
                    };
                }
            }
        }
        self.changed.send_modify(|n| *n += 1);
        Ok(())
    }

    /// The pause set for `scope`, whether or not its time has passed.
    fn stored(&self, scope: &PauseScope) -> Option<Pause> {
        let state = self.state.read().unwrap();
        match scope {
            PauseScope::Server => state.server.clone(),
            PauseScope::Workspace(slug) => state.workspaces.get(slug).cloned(),
        }
    }

    /// Lift the pauses whose time has passed. Returns what was lifted.
    pub fn lift_ended(&self, store: &Store) -> Vec<(PauseScope, Pause)> {
        let now = now_ms();
        let ended: Vec<PauseScope> = {
            let state = self.state.read().unwrap();
            state
                .server
                .iter()
                .filter(|p| !p.in_effect(now))
                .map(|_| PauseScope::Server)
                .chain(state.workspaces.iter().filter(|(_, p)| !p.in_effect(now)).map(|(slug, _)| PauseScope::Workspace(slug.clone())))
                .collect()
        };
        let mut lifted = Vec::new();
        for scope in ended {
            let Some(pause) = self.stored(&scope) else { continue };
            match self.set(store, &scope, None) {
                Ok(()) => lifted.push((scope, pause)),
                Err(e) => tracing::error!(error = %e, "lifting a pause failed"),
            }
        }
        lifted
    }

    /// Told of every change: a pause set, lifted, or the server stopping.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// The server is stopping: nothing new starts from here on. Not kept: the next
    /// start begins without it.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.changed.send_modify(|n| *n += 1);
    }
}

/// Lift pauses when their time comes, and say so in the audit log.
pub fn spawn(st: Arc<AppState>) {
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(TICK);
        loop {
            timer.tick().await;
            lift_ended(&st);
        }
    });
}

/// One pass of `spawn`.
pub fn lift_ended(st: &AppState) {
    for (scope, pause) in st.pauses.lift_ended(&st.store) {
        let by = By::system("the pause's end time");
        let detail = Some(format!("paused by {}; its time passed", pause.by));
        match &scope {
            PauseScope::Server => {
                tracing::info!("new runs resume: the pause's time passed");
                audit::record(st, &by, None, "server.resume", None, detail);
            }
            PauseScope::Workspace(slug) => {
                tracing::info!(workspace = %slug, "new runs resume in the workspace: the pause's time passed");
                audit::record(st, &by, Some(slug), "workspace.resume", None, detail);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pause(message: &str, until: Option<u64>) -> Pause {
        Pause { message: message.into(), by: "maria".into(), at: 0, until }
    }

    #[test]
    fn a_refused_start_says_who_paused_why_and_until_when() {
        assert_eq!(Blocked::Server(pause("", None)).message(), "New runs are paused on this server by maria.");
        assert_eq!(Blocked::Workspace(pause("Upgrade at 14:00", None)).message(), "New runs are paused in this workspace by maria: Upgrade at 14:00.");
        // 2026-11-30 14:30 UTC
        let until = 1_796_049_000_000;
        assert_eq!(Blocked::Server(pause("Back soon!", Some(until))).message(), "New runs are paused on this server by maria: Back soon! They resume at 2026-11-30 14:30 UTC.");
        assert!(Blocked::Stopping.message().contains("stopping"));
    }

    #[test]
    fn a_pause_with_an_end_time_holds_until_then() {
        let p = pause("", Some(1_000));
        assert!(p.in_effect(999));
        assert!(!p.in_effect(1_000));
        assert!(pause("", None).in_effect(u64::MAX));
    }
}
