//! Schedules: when a runbook runs by itself.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};


use super::*;

/// When a runbook runs by itself: repeating on a cron expression in a time zone, or
/// once at a set time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    /// Stable id; the server assigns one when it's empty.
    #[serde(default)]
    pub id: String,
    /// A short label, shown on runs it starts.
    #[serde(default)]
    pub name: String,
    /// Repeating: 5 fields (minute hour day-of-month month day-of-week) or `@daily`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// Once: when to run, in epoch milliseconds. Read from a number, or from a time
    /// like `2026-12-01T03:15:00Z`, which is how a runbook file writes it.
    #[serde(default, deserialize_with = "moment", skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    /// IANA time zone the cron expression is read in.
    #[serde(default = "utc")]
    pub timezone: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Values for the runbook's inputs. Secret inputs can't be scheduled.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
}

fn utc() -> String {
    "UTC".into()
}

/// Epoch milliseconds from a number, or from a time with its offset (RFC 3339).
fn moment<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Millis(u64),
        Text(String),
    }
    match Option::<Raw>::deserialize(d)? {
        None => Ok(None),
        Some(Raw::Millis(ms)) => Ok(Some(ms)),
        Some(Raw::Text(t)) => chrono::DateTime::parse_from_rfc3339(t.trim())
            .ok()
            .and_then(|at| u64::try_from(at.timestamp_millis()).ok())
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom(format!("{t:?} is not a time. Write it with its offset, like 2026-12-01T03:15:00Z."))),
    }
}

pub const MAX_SCHEDULES: usize = 10;

impl Schedule {
    /// `stored`: the runbook already has this schedule, at this time. A one-time
    /// schedule it already has may lie in the past: it has run.
    pub(super) fn validate(&mut self, defs: &[InputDef], stored: bool) -> Result<(), String> {
        self.name = self.name.trim().to_string();
        if self.name.chars().count() > 60 {
            return Err("a schedule name must be at most 60 characters.".into());
        }
        if self.id.is_empty() {
            // Random, not time-based: several schedules are created in the same millisecond.
            self.id = hex::encode(crate::firststart::random_bytes::<6>());
        }
        self.timezone = self.timezone.trim().to_string();
        crate::schedule::parse_tz(&self.timezone)?;
        match (&self.cron, self.at) {
            (Some(c), None) => {
                crate::schedule::parse_cron(c)?;
                self.cron = Some(c.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            (None, Some(at)) => {
                // A one-time schedule that's still waiting must be in the future.
                if self.enabled && at <= now_ms() && !stored {
                    return Err("a one-time schedule must be in the future.".into());
                }
            }
            _ => return Err("give either a cron expression or a one-time date, not both.".into()),
        }
        if let Some(d) = defs.iter().find(|d| d.kind == InputKind::Secret && d.required && d.default.is_none()) {
            return Err(format!("the runbook has a required secret input, {}, and schedules can't hold secrets.", d.name));
        }
        if let Some(k) = self.inputs.keys().find(|k| defs.iter().any(|d| &d.name == *k && d.kind == InputKind::Secret)) {
            return Err(format!("{k} is a secret input; schedules can't hold secrets."));
        }
        if let Some(d) = defs.iter().find(|d| d.kind == InputKind::File && d.required) {
            return Err(format!("the runbook has a required file input, {}, and a schedule has nobody to give the file.", d.name));
        }
        if let Some(k) = self.inputs.keys().find(|k| defs.iter().any(|d| &d.name == *k && d.kind == InputKind::File)) {
            return Err(format!("{k} is a file input; a schedule can't give a file."));
        }
        let given = self.inputs.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone()))).collect();
        resolve_inputs(defs, &given)?;
        Ok(())
    }
}
