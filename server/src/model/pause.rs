//! Pausing new runs, for the whole server or for one workspace.

use serde::{Deserialize, Serialize};

/// The longest message a pause may carry.
pub const MAX_PAUSE_MESSAGE: usize = 300;

/// The longest a pause may be set to lift by itself: 30 days.
pub const MAX_PAUSE_SECONDS: u64 = 30 * 86_400;

/// New runs are paused. Runs already going carry on, queued runs wait, and nothing new
/// starts: by hand, through the API, from a webhook or on a schedule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pause {
    /// For people: why, and what to expect. May be empty.
    #[serde(default)]
    pub message: String,
    /// Who paused.
    pub by: String,
    /// When, in epoch milliseconds.
    pub at: u64,
    /// When it lifts by itself, in epoch milliseconds. Left out, someone resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
}

impl Pause {
    /// Whether it still holds at `now`.
    pub fn in_effect(&self, now: u64) -> bool {
        self.until.is_none_or(|until| until > now)
    }
}

/// What a pause covers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PauseScope {
    Server,
    Workspace(String),
}
