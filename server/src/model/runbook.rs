//! Runbooks: steps, inputs, targets and rollouts, and how they are checked.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::filter::HostFilter;
use crate::template::{self, seconds, Known};

use super::*;

/// A step writes a file on its host instead of running a command.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyStep {
    /// Where to write. A relative path is inside the run's working folder.
    pub to: String,
    /// The file's content; `{{ ... }}` references are filled in as plain text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Or the value of this vault secret, which the runbook must list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// File mode in octal, like "0644". Defaults to 0644, or 0600 for a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

pub const MAX_COPY_CONTENT: usize = 64 * 1024;

impl CopyStep {
    pub fn mode_or_default(&self) -> String {
        self.mode.clone().unwrap_or_else(|| if self.secret.is_some() { "0600".into() } else { "0644".into() })
    }

    fn validate(&mut self, secrets: &[String], known: &Known) -> Result<(), String> {
        self.to = self.to.trim().to_string();
        if self.to.is_empty() || self.to.len() > 4096 || self.to.contains(['\0', '\n', '\r']) || self.to.ends_with('/') {
            return Err("the destination must be a file path of up to 4096 characters, on one line.".into());
        }
        template::check_known(&self.to, known)?;
        match (&self.content, &self.secret) {
            (Some(c), None) => {
                if c.len() > MAX_COPY_CONTENT || c.contains('\0') {
                    return Err("the file content must be text of at most 64 KB.".into());
                }
                template::check_known(c, known)?;
            }
            (None, Some(s)) => {
                if !secrets.contains(s) {
                    return Err(format!("the secret {s} must also be selected under the runbook's secrets."));
                }
            }
            _ => return Err("give either the file content or a vault secret to copy, not both.".into()),
        }
        if let Some(m) = &self.mode {
            let digits = m.trim().trim_start_matches("0o");
            match u32::from_str_radix(digits, 8) {
                Ok(n) if n <= 0o7777 && !digits.is_empty() => self.mode = Some(format!("{n:04o}")),
                _ => return Err(format!("{m:?} is not a file mode. Use octal, like 0644 or 0600.")),
            }
        }
        Ok(())
    }
}

/// A step runs another runbook on its host and waits for it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallStep {
    /// Id of the runbook to run.
    pub runbook: String,
    /// Values for the called runbook's inputs; `{{ ... }}` references are filled in as plain text.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
}

/// A step that waits until people approve the run, or someone rejects it. Asked once per
/// run: hosts that reach it later wait for the same answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalStep {
    /// What approvers see; `{{ ... }}` references are filled in as plain text.
    #[serde(default)]
    pub message: String,
    /// People with at least this role in the workspace may approve; Operator when
    /// neither a role nor users are given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<super::Role>,
    /// These people may approve too (or instead), by user name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<String>,
    /// How many approvals it takes.
    #[serde(default = "one")]
    pub required: u32,
    /// How long to wait for them; 24 hours by default, at most 30 days.
    #[serde(default, deserialize_with = "seconds::option::deserialize", skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// Whoever started the run may approve it too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_starter: bool,
}

fn one() -> u32 {
    1
}

pub const DEFAULT_APPROVAL_TIMEOUT: u64 = 86_400;
pub const MAX_APPROVAL_TIMEOUT: u64 = 30 * 86_400;

impl ApprovalStep {
    fn validate(&mut self, known: &Known) -> Result<(), String> {
        self.message = self.message.trim().to_string();
        if self.message.chars().count() > 2000 {
            return Err("the approval message must be at most 2000 characters.".into());
        }
        template::check_known(&self.message, known)?;
        self.users = self.users.iter().map(|u| u.trim().to_lowercase()).filter(|u| !u.is_empty()).collect();
        self.users.sort();
        self.users.dedup();
        if self.users.len() > 20 {
            return Err("list at most 20 approvers.".into());
        }
        if !(1..=10).contains(&self.required) {
            return Err("an approval needs 1 to 10 approvals.".into());
        }
        if self.timeout_seconds.is_some_and(|t| !(60..=MAX_APPROVAL_TIMEOUT).contains(&t)) {
            return Err("an approval can wait 1 minute to 30 days.".into());
        }
        Ok(())
    }

    /// The role that may approve when no users are listed.
    pub fn role_or_default(&self) -> Option<super::Role> {
        self.role.or(if self.users.is_empty() { Some(super::Role::Operator) } else { None })
    }

    pub fn timeout(&self) -> u64 {
        self.timeout_seconds.unwrap_or(DEFAULT_APPROVAL_TIMEOUT)
    }
}

/// How deep calls may nest: a run, the runbook it calls, and so on.
pub const MAX_CALL_DEPTH: u32 = 5;

impl CallStep {
    fn validate(&mut self, known: &Known) -> Result<(), String> {
        self.runbook = self.runbook.trim().to_string();
        if self.runbook.is_empty() {
            return Err("choose a runbook to call.".into());
        }
        for (name, value) in &self.inputs {
            if value.chars().count() > MAX_INPUT_VALUE {
                return Err(format!("the value for {name} must be at most {MAX_INPUT_VALUE} characters."));
            }
            template::check_known(value, known)?;
        }
        Ok(())
    }
}

/// A step that sends an HTTP request from the OpSkills server, once for each host the
/// step runs for. Its status and answer become the step's outputs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpStep {
    /// GET, HEAD, POST, PUT, PATCH or DELETE; GET when left out.
    #[serde(default = "get")]
    pub method: String,
    /// `http://` or `https://`; `{{ ... }}` references are filled in as plain text.
    pub url: String,
    /// Request headers; values can use `{{ secrets.NAME }}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Status codes that count as success; any 2xx when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expect: Vec<u16>,
    /// Follow redirects (up to 5). Off, a redirect is the answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_redirects: bool,
}

fn get() -> String {
    "GET".into()
}

pub const HTTP_METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
pub const MAX_HTTP_BODY: usize = 64 * 1024;
const MAX_HTTP_HEADERS: usize = 20;
/// Headers the request itself sets.
const RESERVED_HEADERS: &[&str] = &["host", "content-length", "transfer-encoding", "connection"];

impl HttpStep {
    fn validate(&mut self, known: &Known) -> Result<(), String> {
        self.method = self.method.trim().to_ascii_uppercase();
        if self.method.is_empty() {
            self.method = get();
        }
        if !HTTP_METHODS.contains(&self.method.as_str()) {
            return Err(format!("{:?} is not a method an HTTP step can use. Use {}.", self.method, HTTP_METHODS.join(", ")));
        }
        self.url = self.url.trim().to_string();
        if self.url.is_empty() || self.url.len() > 2000 || self.url.chars().any(|c| c.is_control()) {
            return Err("the URL must be 1 to 2000 characters, on one line.".into());
        }
        // A URL that starts with a reference is checked when the step runs.
        if !self.url.starts_with("{{") {
            check_http_url(&template::blank(&self.url))?;
        }
        template::check_known(&self.url, known)?;
        if self.headers.len() > MAX_HTTP_HEADERS {
            return Err(format!("an HTTP step can send at most {MAX_HTTP_HEADERS} headers."));
        }
        let mut headers = BTreeMap::new();
        for (name, value) in std::mem::take(&mut self.headers) {
            let name = name.trim().to_string();
            let token = !name.is_empty() && name.len() <= 100 && name.chars().all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c));
            if !token {
                return Err(format!("{name:?} is not a header name."));
            }
            if RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
                return Err(format!("the {name} header is set by the request itself; leave it out."));
            }
            let value = value.trim().to_string();
            if value.len() > 4096 || value.chars().any(|c| c.is_control()) {
                return Err(format!("the value of the {name} header must be at most 4096 characters, on one line."));
            }
            template::check_known(&value, known)?;
            if headers.keys().any(|k: &String| k.eq_ignore_ascii_case(&name)) {
                return Err(format!("the {name} header is listed twice."));
            }
            headers.insert(name, value);
        }
        self.headers = headers;
        self.body = self.body.take().filter(|b| !b.is_empty());
        if let Some(body) = &self.body {
            if matches!(self.method.as_str(), "GET" | "HEAD") {
                return Err(format!("a {} request can't have a body.", self.method));
            }
            if body.len() > MAX_HTTP_BODY || body.contains('\0') {
                return Err("the body must be text of at most 64 KB.".into());
            }
            template::check_known(body, known)?;
        }
        self.expect.sort_unstable();
        self.expect.dedup();
        if self.expect.len() > 20 || self.expect.iter().any(|c| !(100..=599).contains(c)) {
            return Err("expected statuses must be up to 20 codes from 100 to 599, like 200 or 204.".into());
        }
        Ok(())
    }

    /// Whether `status` counts as success.
    pub fn accepts(&self, status: u16) -> bool {
        if self.expect.is_empty() { (200..300).contains(&status) } else { self.expect.contains(&status) }
    }

    /// What it accepts, in words: "a 2xx status" or "200 or 202".
    pub fn expected(&self) -> String {
        match self.expect.as_slice() {
            [] => "a 2xx status".into(),
            [one] => one.to_string(),
            [first @ .., last] => format!("{} or {last}", first.iter().map(u16::to_string).collect::<Vec<_>>().join(", ")),
        }
    }
}

/// A step an installed plugin provides: the plugin's program does the work, on the
/// OpSkills server, with these settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginStep {
    /// The plugin's name, like `ansible`.
    pub name: String,
    /// Which of the plugin's steps, like `playbook`.
    pub step: String,
    /// The step's settings by key, as the plugin's manifest describes them. Text values
    /// can hold `{{ ... }}` references; a secret setting names one of the runbook's secrets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, String>,
    /// For a step that reaches hosts through OpSkills: let it reach every host of the
    /// workspace, not only the hosts it runs for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_hosts: bool,
    /// The enrolled host the plugin's program runs on, by id. Left out, it runs on the
    /// OpSkills server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// For a plugin with connections: the workspace's connection it uses, by name. Left
    /// out, it uses the plugin's default connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
}

impl PluginStep {
    /// What can be checked without the plugin: the names, and that every reference in a
    /// value is one the step can use. The API checks the settings against the plugin's
    /// manifest, which it has.
    fn validate(&mut self, known: &Known) -> Result<(), String> {
        self.name = self.name.trim().to_string();
        self.step = self.step.trim().to_string();
        validate_plugin_name(&self.name)?;
        validate_plugin_name(&self.step).map_err(|_| format!("{:?} is not the name of a plugin's step.", self.step))?;
        self.on = self.on.take().map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
        if self.on.as_ref().is_some_and(|h| h.chars().count() > 100 || h.chars().any(char::is_control)) {
            return Err("the host to run the plugin on isn't a host's id.".into());
        }
        self.connection = self.connection.take().map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        if let Some(c) = &self.connection {
            super::validate_connection_name(c)?;
        }
        if self.settings.len() > 50 {
            return Err("a plugin step takes at most 50 settings.".into());
        }
        for (key, value) in &self.settings {
            if value.chars().count() > MAX_BLOCK_VALUE || value.contains('\0') {
                return Err(format!("the setting {key} is too long or has characters it can't take."));
            }
            template::check_known(value, known).map_err(|e| format!("{key}: {e}"))?;
        }
        Ok(())
    }
}

/// An address an HTTP step can call.
pub fn check_http_url(url: &str) -> Result<(), String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).ok_or("the URL must start with https:// or http://.")?;
    if rest.is_empty() || rest.starts_with('/') || url.contains(char::is_whitespace) {
        return Err("the URL needs a host name, like https://api.example.com/path, and no spaces.".into());
    }
    Ok(())
}

/// A step that asks inventory sources for their hosts now, on the OpSkills server, once
/// for the run however many hosts it has. It changes the hosts later runs find, not the
/// hosts of the run it is in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefreshStep {
    /// The workspace's sources by name; every source that is on when left empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
}

impl RefreshStep {
    fn validate(&mut self) -> Result<(), String> {
        let mut names: Vec<String> = Vec::new();
        for name in std::mem::take(&mut self.sources) {
            let name = validate_source_name(&name)?;
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                names.push(name);
            }
        }
        if names.len() > MAX_SOURCES {
            return Err(format!("A step can refresh at most {MAX_SOURCES} sources."));
        }
        self.sources = names;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// A short name later steps read this step's outputs by, as
    /// `{{ steps.<id>.outputs.<name> }}`. Left out, it comes from the step's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    /// The shell command. Empty when the step copies a file or calls a runbook.
    #[serde(default)]
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<CopyStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<CallStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<ApprovalStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginStep>,
    /// Ends this host's steps, or the run, here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<EndStep>,
    /// Refreshes inventory sources, once for the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<RefreshStep>,
    /// The step runs only when every one of these holds; otherwise it is skipped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<Condition>,
    /// Values to take from a command's output when it ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capture: Vec<Capture>,
    /// How the step's output is shown: quiet lines, highlights, a view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<OutputOptions>,
    /// Overrides the runbook's step timeout. Accepts seconds or a duration like "10m".
    #[serde(default, deserialize_with = "seconds::option::deserialize")]
    pub timeout_seconds: Option<u64>,
    /// How many more times to try the step after it fails or times out.
    #[serde(default)]
    pub retries: u32,
    /// Wait between attempts. Accepts seconds or a duration like "30s".
    #[serde(default, deserialize_with = "seconds::deserialize")]
    pub retry_delay_seconds: u64,
    /// When the step still fails, record it and go on as if it had succeeded.
    #[serde(default)]
    pub continue_on_error: bool,
}

impl Step {
    /// The id later steps know this step by: its own, or one made from its name, or
    /// `step_<number>` when the name gives nothing to go by. `number` counts from 1.
    pub fn effective_id(&self, number: usize) -> String {
        match &self.id {
            Some(id) => id.clone(),
            None => Some(template::slug(&self.name)).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("step_{number}")),
        }
    }
}

/// Most outputs one step can set, and the longest value.
pub const MAX_STEP_OUTPUTS: usize = 50;
pub const MAX_OUTPUT_VALUE: usize = 4096;

pub const MAX_RETRIES: u32 = 10;
pub const MAX_RETRY_DELAY: u64 = 3600;
pub const MAX_TIMEOUT: u64 = 86_400;
/// The longest a run's own limit can be: as long as an approval can wait.
pub const MAX_RUN_TIMEOUT: u64 = 30 * 86_400;

/// What a run does after a step fails (unless that step continues on error).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailurePolicy {
    /// Skip every later step; the run fails.
    #[default]
    Stop,
    /// Run every later step anyway, then fail the run.
    FinishThenFail,
}

pub const MAX_OUTPUT_LINES: u64 = 20_000;

/// Check a runbook's masking patterns: at most 20 regular expressions of up to 200
/// characters, none matching empty text (that would mask between every character).
pub fn validate_mask_patterns(patterns: Vec<String>) -> Result<Vec<String>, String> {
    let patterns: Vec<String> = patterns.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    if patterns.len() > 20 {
        return Err("At most 20 masking patterns.".into());
    }
    for p in &patterns {
        if p.chars().count() > 200 {
            return Err(format!("The masking pattern {p:?} is longer than 200 characters."));
        }
        let re = regex::Regex::new(p).map_err(|e| format!("The masking pattern {p:?} isn't a valid regular expression: {e}"))?;
        if re.is_match("") {
            return Err(format!("The masking pattern {p:?} matches empty text; make it match something, like password=\\S+."));
        }
    }
    Ok(patterns)
}
const MIN_OUTPUT_LINES: u64 = 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitAction {
    /// Keep running and drop further output.
    #[default]
    Truncate,
    /// Stop the run and fail it.
    Fail,
}

/// How much output a run keeps, counting system lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputLimit {
    pub lines: u64,
    #[serde(default)]
    pub action: LimitAction,
}

impl Default for OutputLimit {
    fn default() -> Self {
        OutputLimit { lines: MAX_OUTPUT_LINES, action: LimitAction::Truncate }
    }
}

/// How a run spreads over its hosts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutMode {
    /// One host after another.
    #[default]
    Sequential,
    /// Many hosts at once, up to `max_parallel`.
    Parallel,
    /// Groups of `batch_size` hosts, one group after another.
    Batches,
    /// Hosts with the same `order_by` value together, one value after another.
    Tiers,
}

/// Which way `order_by` sorts the hosts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostOrder {
    #[default]
    Ascending,
    Descending,
}

impl HostOrder {
    fn is_ascending(&self) -> bool {
        *self == HostOrder::Ascending
    }
}

/// What a failed host means for the hosts that haven't started yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostFailure {
    /// Start no more hosts; hosts already running finish.
    Stop,
    /// Keep going with the other hosts; the run still fails.
    Continue,
}

/// A number of hosts, or a share of the run's hosts. JSON: `5` or `"25%"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchSize {
    Hosts(u32),
    Percent(u32),
}

impl BatchSize {
    /// Hosts per batch for a run on `total` hosts, at least 1.
    pub fn of(self, total: usize) -> usize {
        match self {
            BatchSize::Hosts(n) => n as usize,
            BatchSize::Percent(p) => (total * p as usize).div_ceil(100),
        }
        .max(1)
    }
}

impl Serialize for BatchSize {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            BatchSize::Hosts(n) => s.serialize_u32(*n),
            BatchSize::Percent(p) => s.serialize_str(&format!("{p}%")),
        }
    }
}

impl<'de> Deserialize<'de> for BatchSize {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(u32),
            Text(String),
        }
        let bad = |t: &str| serde::de::Error::custom(format!("{t:?} is not a batch size. Use a number of hosts, like 5, or a percentage, like \"25%\"."));
        match Raw::deserialize(d)? {
            Raw::Number(n) => Ok(BatchSize::Hosts(n)),
            Raw::Text(t) => match t.trim().strip_suffix('%') {
                Some(p) => p.trim().parse().map(BatchSize::Percent).map_err(|_| bad(&t)),
                None => t.trim().parse().map(BatchSize::Hosts).map_err(|_| bad(&t)),
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rollout {
    #[serde(default)]
    pub mode: RolloutMode,
    /// Parallel and tiers modes: the most hosts at once; 0 means all of them (of a tier).
    #[serde(default)]
    pub max_parallel: u32,
    /// Batches mode: hosts per batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_size: Option<BatchSize>,
    /// Hosts that run first, on their own, before any other host starts.
    #[serde(default)]
    pub canary: u32,
    /// Wait after the canary and between batches. Accepts seconds or a duration like "30s".
    #[serde(default, deserialize_with = "seconds::deserialize")]
    pub pause_seconds: u64,
    /// Unset: stop when the runbook stops at a failed step, continue when it finishes then fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_host_failure: Option<HostFailure>,
    /// The hosts run in the order of this attribute's value, or of their `name`: numbers
    /// first, by size, then other values as text; hosts without it last, by name. Unset:
    /// the order the workspace lists its hosts in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_by: Option<String>,
    #[serde(default, skip_serializing_if = "HostOrder::is_ascending")]
    pub order: HostOrder,
}

/// Where a host stands in an order: by its value, or after every host that has one.
#[derive(Clone, Debug, PartialEq)]
enum Rank {
    Number(f64, String),
    Text(String),
    Missing,
}

impl Rank {
    fn of(host: &RunHost, key: &str) -> Rank {
        let value = if key == ORDER_BY_NAME { Some(host.name.as_str()) } else { host.attributes.get(key).map(String::as_str) };
        match value.map(str::trim).filter(|v| !v.is_empty()) {
            None => Rank::Missing,
            Some(v) => match v.parse::<f64>().ok().filter(|n| n.is_finite()) {
                Some(n) => Rank::Number(n, v.to_string()),
                None => Rank::Text(v.to_string()),
            },
        }
    }

    /// Numbers by size, before text; text the way people read it (`web-2` before `web-10`).
    fn cmp(&self, other: &Rank) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        match (self, other) {
            (Rank::Number(a, x), Rank::Number(b, y)) => a.total_cmp(b).then_with(|| x.cmp(y)),
            (Rank::Number(..), _) => Less,
            (_, Rank::Number(..)) => Greater,
            (Rank::Text(a), Rank::Text(b)) => natural_cmp(a, b),
            (Rank::Text(_), Rank::Missing) => Less,
            (Rank::Missing, Rank::Text(_)) => Greater,
            (Rank::Missing, Rank::Missing) => Equal,
        }
    }

    /// Whether two hosts are of one tier: the same number, or the same text.
    fn same_tier(&self, other: &Rank) -> bool {
        match (self, other) {
            (Rank::Number(a, _), Rank::Number(b, _)) => a == b,
            (a, b) => a == b,
        }
    }

    fn shown(&self) -> Option<&str> {
        match self {
            Rank::Number(_, v) | Rank::Text(v) => Some(v),
            Rank::Missing => None,
        }
    }
}

/// Text in the order people read it: runs of digits compare as numbers, so `web-2` comes
/// before `web-10`. Equal that way, the plain order decides.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let digits = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(n) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(n);
                        it.next();
                    }
                    s.trim_start_matches('0').to_string()
                };
                let (m, n) = (digits(&mut x), digits(&mut y));
                let by_size = m.len().cmp(&n.len()).then_with(|| m.cmp(&n));
                if by_size != std::cmp::Ordering::Equal {
                    return by_size;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

/// `order_by` for the hosts' names; anything else is an attribute.
pub const ORDER_BY_NAME: &str = "name";

/// Hosts that run together, and how many of them at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wave {
    /// "Canary" or "Batch 2 of 4"; empty when the run is a single wave.
    pub label: String,
    pub hosts: std::ops::Range<usize>,
    pub concurrency: usize,
}

pub const MAX_ROLLOUT_HOSTS: u32 = 1000;

impl Rollout {
    pub(super) fn validate(&mut self) -> Result<(), String> {
        self.order_by = self.order_by.take().map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        match &self.order_by {
            Some(key) if key != ORDER_BY_NAME => validate_attribute_key(key).map_err(|e| format!("Rollout: order_by is name or a host attribute. {e}"))?,
            Some(_) => {}
            None if self.order != HostOrder::Ascending => return Err("Rollout: order needs order_by, the attribute to order the hosts by.".into()),
            None if self.mode == RolloutMode::Tiers => return Err("Rollout: tiers need order_by, the attribute whose values are the tiers, like role.".into()),
            None => {}
        }
        if self.max_parallel > MAX_ROLLOUT_HOSTS || self.canary > MAX_ROLLOUT_HOSTS {
            return Err(format!("Rollout: max_parallel and canary must be at most {MAX_ROLLOUT_HOSTS}."));
        }
        if self.pause_seconds > MAX_RETRY_DELAY {
            return Err("Rollout: the pause must be at most 1 hour.".into());
        }
        match (self.mode, self.batch_size) {
            (RolloutMode::Batches, None) => return Err("Rollout: batches need a batch_size, like 5 or \"25%\".".into()),
            (RolloutMode::Batches, Some(BatchSize::Hosts(n))) if n == 0 || n > MAX_ROLLOUT_HOSTS => {
                return Err(format!("Rollout: a batch must be 1 to {MAX_ROLLOUT_HOSTS} hosts."));
            }
            (RolloutMode::Batches, Some(BatchSize::Percent(p))) if p == 0 || p > 100 => return Err("Rollout: a batch must be 1% to 100% of the hosts.".into()),
            (RolloutMode::Batches, _) => {}
            (_, Some(_)) => return Err("Rollout: batch_size only applies to the batches mode.".into()),
            (_, None) => {}
        }
        if !matches!(self.mode, RolloutMode::Parallel | RolloutMode::Tiers) && self.max_parallel != 0 {
            return Err("Rollout: max_parallel only applies to the parallel and tiers modes.".into());
        }
        Ok(())
    }

    /// Whether a failed host stops the hosts that haven't started.
    pub fn stops_on_host_failure(&self, steps: FailurePolicy) -> bool {
        match self.on_host_failure {
            Some(HostFailure::Stop) => true,
            Some(HostFailure::Continue) => false,
            None => steps == FailurePolicy::Stop,
        }
    }

    /// The waves a run on `total` hosts goes through, in order: the canary hosts first
    /// (one at a time in sequential mode, together otherwise), then the rest.
    pub fn waves(&self, total: usize) -> Vec<Wave> {
        let mut waves = Vec::new();
        let canary = (self.canary as usize).min(total);
        let one_at_a_time = self.mode == RolloutMode::Sequential;
        if canary > 0 {
            waves.push(Wave { label: "Canary".into(), hosts: 0..canary, concurrency: if one_at_a_time { 1 } else { canary } });
        }
        let rest = canary..total;
        if !rest.is_empty() {
            match self.mode {
                RolloutMode::Sequential => waves.push(Wave { label: String::new(), hosts: rest, concurrency: 1 }),
                // Tiers without the hosts to tell them apart (see `waves_for`) are one tier.
                RolloutMode::Parallel | RolloutMode::Tiers => {
                    let cap = if self.max_parallel == 0 { rest.len() } else { self.max_parallel as usize };
                    waves.push(Wave { label: String::new(), hosts: rest.clone(), concurrency: cap.min(rest.len()) });
                }
                RolloutMode::Batches => {
                    let size = self.batch_size.unwrap_or(BatchSize::Hosts(1)).of(total);
                    let starts: Vec<usize> = rest.clone().step_by(size).collect();
                    for (k, start) in starts.iter().enumerate() {
                        let end = (start + size).min(total);
                        waves.push(Wave { label: format!("Batch {} of {}", k + 1, starts.len()), hosts: *start..end, concurrency: end - start });
                    }
                }
            }
        }
        if waves.len() == 1 {
            waves[0].label.clear();
        }
        waves
    }

    /// Put a run's hosts in the order `order_by` asks for. Hosts with equal values keep
    /// the order they came in.
    pub fn order_hosts(&self, hosts: &mut [RunHost]) {
        let Some(key) = &self.order_by else { return };
        let descending = self.order == HostOrder::Descending;
        hosts.sort_by_cached_key(|h| Ordered { rank: Rank::of(h, key), name: h.name.clone(), descending });
    }

    /// The waves of a run on `hosts`, which are in their order already. In tiers mode,
    /// the hosts after the canary go one `order_by` value after another: a tier's hosts
    /// together (up to `max_parallel`), and the next tier when all of them have ended.
    pub fn waves_for(&self, hosts: &[RunHost]) -> Vec<Wave> {
        let (RolloutMode::Tiers, Some(key)) = (self.mode, &self.order_by) else { return self.waves(hosts.len()) };
        let total = hosts.len();
        let canary = (self.canary as usize).min(total);
        let mut waves = Vec::new();
        if canary > 0 {
            waves.push(Wave { label: "Canary".into(), hosts: 0..canary, concurrency: canary });
        }
        let ranks: Vec<Rank> = hosts.iter().map(|h| Rank::of(h, key)).collect();
        let mut tiers: Vec<std::ops::Range<usize>> = Vec::new();
        for i in canary..total {
            match tiers.last_mut() {
                Some(t) if ranks[t.start].same_tier(&ranks[i]) => t.end = i + 1,
                _ => tiers.push(i..i + 1),
            }
        }
        let count = tiers.len();
        for (k, tier) in tiers.into_iter().enumerate() {
            let what = match ranks[tier.start].shown() {
                Some(v) => format!("{key} {v}"),
                None => format!("no {key}"),
            };
            let cap = if self.max_parallel == 0 { tier.len() } else { (self.max_parallel as usize).min(tier.len()) };
            waves.push(Wave { label: format!("Tier {} of {count}: {what}", k + 1), hosts: tier, concurrency: cap });
        }
        if waves.len() == 1 {
            waves[0].label.clear();
        }
        waves
    }
}

/// A host's place in an order: hosts without the value last whichever way it goes, and
/// the name settling the rest.
struct Ordered {
    rank: Rank,
    name: String,
    descending: bool,
}

impl PartialEq for Ordered {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}
impl Eq for Ordered {}
impl PartialOrd for Ordered {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Ordered {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let missing = (self.rank == Rank::Missing, other.rank == Rank::Missing);
        let by_value = match missing {
            (false, false) if self.descending => other.rank.cmp(&self.rank),
            _ => self.rank.cmp(&other.rank),
        };
        // A tier's hosts, and the hosts without the value, go by name.
        if self.rank.same_tier(&other.rank) || missing == (true, true) { natural_cmp(&self.name, &other.name) } else { by_value }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    #[default]
    Text,
    Number,
    Boolean,
    Choice,
    /// Like text, but masked in output and never stored with the run.
    Secret,
    /// A file, uploaded when the run starts and put on every host of the run.
    File,
}

/// What a step can read about a file input besides its path: `{{ inputs.<name>.name }}`
/// and so on.
pub const FILE_FACTS: &[&str] = &["name", "size", "sha256"];

/// A value the person starting a run fills in.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputDef {
    /// Lower case, used as `{{ inputs.<name> }}` and `$OPSKILLS_INPUT_<NAME>`.
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "type", default)]
    pub kind: InputKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<String>,
    /// Allowed values of a choice input.
    #[serde(default)]
    pub choices: Vec<String>,
    /// Regular expression a text or secret value must match in full.
    #[serde(default)]
    pub pattern: Option<String>,
}

pub const MAX_INPUTS: usize = 30;
pub const MAX_FILE_INPUTS: usize = 5;
const MAX_INPUT_VALUE: usize = 4096;

/// An input value for one run. Held only in memory.
#[derive(Clone, Debug)]
pub struct InputValue {
    pub name: String,
    pub value: String,
    pub secret: bool,
    /// A file input: `value` is the upload's id until the run takes the file, then the
    /// file's name; on a host, the steps get its path there.
    pub file: bool,
}

impl InputValue {
    pub fn env_name(&self) -> String {
        format!("OPSKILLS_INPUT_{}", self.name.to_ascii_uppercase())
    }
}

fn compile_pattern(pattern: &str) -> Result<regex::Regex, String> {
    regex::RegexBuilder::new(&format!("^(?:{pattern})$"))
        .size_limit(1 << 20)
        .build()
        .map_err(|e| format!("Pattern {pattern:?} is not a valid regular expression: {e}"))
}

impl InputDef {
    fn display(&self) -> &str {
        if self.label.is_empty() { &self.name } else { &self.label }
    }

    /// Check a value given for this input and return it normalized.
    pub fn check_value(&self, value: &str) -> Result<String, String> {
        let who = self.display();
        match self.kind {
            InputKind::Text | InputKind::Secret => {
                if value.chars().count() > MAX_INPUT_VALUE || value.contains('\0') {
                    return Err(format!("{who} must be at most {MAX_INPUT_VALUE} characters."));
                }
                if let Some(p) = &self.pattern
                    && !compile_pattern(p)?.is_match(value) {
                        return Err(format!("{who} must match the pattern {p}."));
                    }
                Ok(value.to_string())
            }
            InputKind::Number => {
                let t = value.trim();
                match t.parse::<f64>() {
                    Ok(n) if n.is_finite() => Ok(t.to_string()),
                    _ => Err(format!("{who} must be a number.")),
                }
            }
            InputKind::Boolean => match value.trim().to_ascii_lowercase().as_str() {
                "true" => Ok("true".into()),
                "false" => Ok("false".into()),
                _ => Err(format!("{who} must be true or false.")),
            },
            InputKind::Choice => {
                if self.choices.iter().any(|c| c == value) {
                    Ok(value.to_string())
                } else {
                    Err(format!("{who} must be one of: {}.", self.choices.join(", ")))
                }
            }
            // The id an upload answered with; whether it is there is checked when the run starts.
            InputKind::File => {
                let id = value.trim();
                if id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
                    Ok(id.to_string())
                } else {
                    Err(format!("{who} is a file: upload it first, and give the id the upload answers with."))
                }
            }
        }
    }

    fn validate(mut self) -> Result<Self, String> {
        self.name = self.name.trim().to_string();
        let n = &self.name;
        let ok = n.len() <= 40 && n.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !ok {
            return Err(format!("Input name {n:?} must be 1 to 40 lower case letters, digits or underscores, starting with a letter, like service_name."));
        }
        self.label = self.label.trim().to_string();
        self.description = self.description.trim().to_string();
        if self.label.chars().count() > 100 || self.description.chars().count() > 500 {
            return Err(format!("Input {n}: label must be at most 100 characters and description at most 500."));
        }
        if self.kind == InputKind::Choice {
            let mut seen: Vec<String> = Vec::new();
            for c in &self.choices {
                let c = c.trim().to_string();
                if c.is_empty() || c.chars().count() > 200 {
                    return Err(format!("Input {n}: each choice must be 1 to 200 characters."));
                }
                if !seen.contains(&c) {
                    seen.push(c);
                }
            }
            if seen.is_empty() || seen.len() > 100 {
                return Err(format!("Input {n}: a choice input needs 1 to 100 choices."));
            }
            self.choices = seen;
        } else if !self.choices.is_empty() {
            return Err(format!("Input {n}: only choice inputs have choices."));
        }
        self.pattern = self.pattern.take().filter(|p| !p.trim().is_empty());
        if let Some(p) = &self.pattern {
            if !matches!(self.kind, InputKind::Text | InputKind::Secret) {
                return Err(format!("Input {n}: only text and secret inputs can have a pattern."));
            }
            if p.chars().count() > 500 {
                return Err(format!("Input {n}: the pattern must be at most 500 characters."));
            }
            compile_pattern(p)?;
        }
        if self.kind == InputKind::Secret && self.default.is_some() {
            return Err(format!("Input {n}: a secret input can't have a default. Use a vault secret for fixed values."));
        }
        if self.kind == InputKind::File && self.default.as_deref().is_some_and(|d| !d.is_empty()) {
            return Err(format!("Input {n}: a file input can't have a default. Copy a fixed file with a copy step."));
        }
        if self.kind == InputKind::File {
            self.default = None;
        }
        if let Some(d) = self.default.take()
            && (!d.is_empty() || self.kind == InputKind::Text) {
                self.default = Some(self.check_value(&d).map_err(|e| format!("Default for {e}"))?);
            }
        Ok(self)
    }
}

/// Check the values given when starting a run against a runbook's inputs.
pub fn resolve_inputs(defs: &[InputDef], given: &serde_json::Map<String, serde_json::Value>) -> Result<Vec<InputValue>, String> {
    if let Some(unknown) = given.keys().find(|k| !defs.iter().any(|d| &d.name == *k)) {
        return Err(format!("This runbook has no input named {unknown}."));
    }
    let mut out = Vec::new();
    for def in defs {
        let raw = match given.get(&def.name) {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(serde_json::Value::Bool(b)) => Some(b.to_string()),
            Some(serde_json::Value::Number(n)) => Some(n.to_string()),
            Some(_) => return Err(format!("{} must be a single value.", def.display())),
        };
        let raw = raw.filter(|v| !v.is_empty() || def.kind == InputKind::Text && !def.required);
        let value = match (raw, &def.default) {
            (Some(v), _) => def.check_value(&v)?,
            (None, Some(d)) => d.clone(),
            (None, None) if def.required => return Err(format!("{} is required.", def.display())),
            (None, None) => String::new(),
        };
        out.push(InputValue { name: def.name.clone(), value, secret: def.kind == InputKind::Secret, file: def.kind == InputKind::File });
    }
    Ok(out)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Runbook {
    pub id: String,
    /// Set when it's created; runbooks don't move between workspaces.
    #[serde(default = "default_workspace")]
    pub workspace: String,
    /// What the runbook is known by outside this server: its file's name, how an import
    /// finds it again, and how a file's call step names it. Unique in the workspace.
    #[serde(default)]
    pub slug: String,
    /// Set when the runbook comes from the workspace's Git repository: it is changed
    /// there, and is read-only here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitOrigin>,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<InputDef>,
    pub steps: Vec<Step>,
    #[serde(default)]
    pub on_step_failure: FailurePolicy,
    #[serde(default)]
    pub output_limit: OutputLimit,
    /// Send stderr into stdout, so lines keep their exact order (they all count as output).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exact_order: bool,
    /// Regular expressions whose matches are hidden in the output, like vault secrets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask: Vec<String>,
    /// Text to pick out in every step's output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlight: Vec<Highlight>,
    #[serde(default)]
    pub rollout: Rollout,
    #[serde(default)]
    pub schedules: Vec<Schedule>,
    #[serde(default)]
    pub notifications: Vec<Notification>,
    /// Names of vault secrets exposed to every step as environment variables.
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Where the steps run. Empty means the OpSkills server itself.
    #[serde(default)]
    pub targets: Targets,
    /// Maximum time for each step, in seconds.
    pub timeout_seconds: u64,
    /// The longest a whole run may take, in seconds, from its start to its end, waits
    /// included. Longer, the run is stopped and ends as failed. No limit when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_timeout_seconds: Option<u64>,
    /// Off: nothing starts it, by hand, through the API, on a schedule, from a webhook
    /// or from another runbook's call.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Only one run at a time: a start while a run of it is still going is refused
    /// (calls from other runbooks don't count, either way).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_at_a_time: bool,
    pub created_at: u64,
    pub updated_at: u64,
}

fn yes() -> bool {
    true
}

/// What clients send to create or replace a runbook.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunbookInput {
    /// The first line of a runbook file, `opskills: runbook/v1`. The API doesn't need it.
    #[serde(default)]
    pub opskills: Option<String>,
    /// Left out, a new runbook's slug is made from its name, and an existing one keeps
    /// the slug it has. A file always has one.
    #[serde(default)]
    pub slug: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<InputDef>,
    pub steps: Vec<Step>,
    #[serde(default)]
    pub on_step_failure: FailurePolicy,
    #[serde(default)]
    pub output_limit: Option<OutputLimit>,
    #[serde(default)]
    pub exact_order: bool,
    #[serde(default)]
    pub mask: Vec<String>,
    #[serde(default)]
    pub highlight: Vec<Highlight>,
    #[serde(default)]
    pub rollout: Rollout,
    #[serde(default)]
    pub schedules: Vec<Schedule>,
    #[serde(default)]
    pub notifications: Vec<Notification>,
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub targets: Targets,
    #[serde(default, deserialize_with = "seconds::option::deserialize")]
    pub timeout_seconds: Option<u64>,
    /// Seconds, or a duration like "2h". Left out, a run has no limit.
    #[serde(default, deserialize_with = "seconds::option::deserialize")]
    pub run_timeout_seconds: Option<u64>,
    /// Left out, a new runbook is on and may overlap, and an existing one keeps what it
    /// had: a script written before these settings can't switch a runbook back on.
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub one_at_a_time: Option<bool>,
}

/// Hosts a runbook runs on: specific hosts by id, every host with one of the tags,
/// and every host the filter matches.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// A host filter expression, like `tags:web !name:db-*`. Never matches the server.
    #[serde(default)]
    pub filter: String,
    /// Run on this many of the hosts above, chosen by chance for each run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<u32>,
}

impl Targets {
    /// A pick is 1 to 1000 hosts, of hosts the targets name.
    pub fn check_pick(&self) -> Result<(), String> {
        match self.pick {
            Some(n) if n == 0 || n > MAX_ROLLOUT_HOSTS => Err(format!("Targets: pick is 1 to {MAX_ROLLOUT_HOSTS} hosts.")),
            Some(_) if self.is_server() => Err("Targets: pick chooses among hosts, so name hosts, tags or a filter too.".into()),
            _ => Ok(()),
        }
    }

    pub fn is_server(&self) -> bool {
        self.hosts.is_empty() && self.tags.is_empty() && self.filter.trim().is_empty()
    }

    /// Whether an enrolled host (not the server) is a target.
    pub fn includes(&self, host: &Host) -> bool {
        self.hosts.contains(&host.id)
            || host.tags.iter().any(|t| self.tags.contains(t))
            || HostFilter::parse(&self.filter).is_ok_and(|f| f.matches(host))
    }
}

pub const LOCAL_HOST_ID: &str = "local";
pub const LOCAL_HOST_NAME: &str = "OpSkills server";

/// Normalize a tag, or explain why it's not valid.
pub fn normalize_tag(tag: &str) -> Result<Option<String>, String> {
    let t = tag.trim().to_lowercase();
    if t.is_empty() {
        return Ok(None);
    }
    if t.len() > 40 || !t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err(format!("Tag {t:?} must be up to 40 letters, digits, dashes, dots or underscores."));
    }
    Ok(Some(t))
}

pub const DEFAULT_STEP_TIMEOUT: u64 = 600;

/// The format a runbook file is written in, on its first line.
pub const RUNBOOK_FILE_FORMAT: &str = "runbook/v1";
pub const MAX_SLUG: usize = 60;

/// Check a slug: lower case letters and digits, in groups joined by single dashes.
pub fn validate_runbook_slug(slug: &str) -> Result<String, String> {
    let s = slug.trim();
    let ok = !s.is_empty() && s.len() <= MAX_SLUG && s.split('-').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    if ok { Ok(s.to_string()) } else { Err(format!("The slug {s:?} must be 1 to {MAX_SLUG} lower case letters, digits and dashes, like restart-web.")) }
}

/// A slug made from a runbook's name: `Restart the web service` gives
/// `restart-the-web-service`. A name with no letters or digits gives `runbook`.
pub fn slug_from_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(MAX_SLUG);
    let out = out.trim_end_matches('-');
    if out.is_empty() { "runbook".into() } else { out.to_string() }
}

/// `base`, or `base-2`, `base-3` and so on: the first one that isn't taken.
pub fn free_slug(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    (2u32..)
        .map(|n| {
            let tail = format!("-{n}");
            format!("{}{tail}", base[..base.len().min(MAX_SLUG - tail.len())].trim_end_matches('-'))
        })
        .find(|s| !taken(s))
        .expect("some number is free")
}

impl RunbookInput {
    /// Check every field and return a normalized copy, or a message for the user.
    pub fn validate(self) -> Result<Self, String> {
        self.validate_against(None)
    }

    /// The same, for an input that replaces `stored`: what the runbook already has may
    /// stay as it is where a new value would be refused (a one-time schedule that has run).
    pub fn validate_against(mut self, stored: Option<&Runbook>) -> Result<Self, String> {
        if let Some(format) = &self.opskills
            && format.trim() != RUNBOOK_FILE_FORMAT {
                return Err(format!("This file is written as {:?}; this version of OpSkills reads {RUNBOOK_FILE_FORMAT}.", format.trim()));
            }
        if let Some(slug) = self.slug.take().filter(|s| !s.trim().is_empty()) {
            self.slug = Some(validate_runbook_slug(&slug)?);
        }
        self.name = self.name.trim().to_string();
        self.description = self.description.trim().to_string();
        if self.name.is_empty() || self.name.chars().count() > 100 {
            return Err("Name must be 1 to 100 characters.".into());
        }
        if self.description.chars().count() > 1000 {
            return Err("Description must be at most 1000 characters.".into());
        }
        let mut tags = Vec::new();
        for tag in &self.tags {
            if let Some(t) = normalize_tag(tag)?
                && !tags.contains(&t) {
                    tags.push(t);
                }
        }
        let mut target_tags = Vec::new();
        for tag in &self.targets.tags {
            if let Some(t) = normalize_tag(tag)?
                && !target_tags.contains(&t) {
                    target_tags.push(t);
                }
        }
        self.targets.tags = target_tags;
        self.targets.filter = self.targets.filter.split_whitespace().collect::<Vec<_>>().join(" ");
        HostFilter::parse(&self.targets.filter)?;
        self.targets.hosts.dedup();
        if self.targets.hosts.len() > 200 || self.targets.tags.len() > 20 {
            return Err("A runbook can target at most 200 hosts and 20 tags.".into());
        }
        self.targets.check_pick()?;
        if tags.len() > 20 {
            return Err("A runbook can have at most 20 tags.".into());
        }
        self.tags = tags;
        if self.inputs.len() > MAX_INPUTS {
            return Err(format!("A runbook can have at most {MAX_INPUTS} inputs."));
        }
        let mut inputs: Vec<InputDef> = Vec::new();
        for def in std::mem::take(&mut self.inputs) {
            let def = def.validate()?;
            if inputs.iter().any(|d| d.name == def.name) {
                return Err(format!("Two inputs are named {}. Names must be unique.", def.name));
            }
            inputs.push(def);
        }
        self.inputs = inputs;
        // A file input also has `{{ inputs.<name>.name }}`, `.size` and `.sha256`.
        let mut input_names: Vec<String> = self.inputs.iter().map(|d| d.name.clone()).collect();
        for d in self.inputs.iter().filter(|d| d.kind == InputKind::File) {
            input_names.extend(FILE_FACTS.iter().map(|fact| format!("{}.{fact}", d.name)));
        }
        if self.inputs.iter().filter(|d| d.kind == InputKind::File).count() > MAX_FILE_INPUTS {
            return Err(format!("A runbook can have at most {MAX_FILE_INPUTS} file inputs."));
        }
        if let Some(limit) = self.output_limit
            && !(MIN_OUTPUT_LINES..=MAX_OUTPUT_LINES).contains(&limit.lines) {
                return Err(format!("The output limit must be {MIN_OUTPUT_LINES} to {MAX_OUTPUT_LINES} lines."));
            }
        self.mask = validate_mask_patterns(std::mem::take(&mut self.mask))?;
        validate_highlights(&mut self.highlight).map_err(|e| format!("Highlights: {e}"))?;
        let mut secrets: Vec<String> = Vec::new();
        for reference in &self.secrets {
            let reference = reference.trim().to_string();
            secret_ref_expansions(&reference, &self.inputs)?;
            if !secrets.contains(&reference) {
                secrets.push(reference);
            }
        }
        if secrets.len() > 20 {
            return Err("A runbook can use at most 20 secrets.".into());
        }
        for (i, a) in secrets.iter().enumerate() {
            if let Some(b) = secrets[i + 1..].iter().find(|b| secret_env_name(b) == secret_env_name(a)) {
                return Err(format!("{a} and {b} would both be ${}. Use one of them, or pick the folder with a choice input.", secret_env_name(a)));
            }
        }
        self.secrets = secrets;
        self.rollout.validate()?;
        if self.schedules.len() > MAX_SCHEDULES {
            return Err(format!("A runbook can have at most {MAX_SCHEDULES} schedules."));
        }
        let defs = self.inputs.clone();
        for (i, s) in self.schedules.iter_mut().enumerate() {
            let has_it = stored.is_some_and(|rb| rb.schedules.iter().any(|o| !o.id.is_empty() && o.id == s.id && o.at.is_some() && o.at == s.at));
            s.validate(&defs, has_it).map_err(|e| format!("Schedule {}: {e}", i + 1))?;
        }
        let mut ids: Vec<&str> = self.schedules.iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.len() != self.schedules.len() {
            return Err("Two schedules have the same id.".into());
        }
        if self.notifications.len() > MAX_NOTIFICATIONS {
            return Err(format!("A runbook can have at most {MAX_NOTIFICATIONS} notifications."));
        }
        for (i, n) in self.notifications.iter_mut().enumerate() {
            n.validate().map_err(|e| format!("Notification {}: {e}", i + 1))?;
        }
        if self.steps.is_empty() || self.steps.len() > 50 {
            return Err("A runbook needs 1 to 50 steps.".into());
        }
        // Secrets by the variable name steps see them under, for `{{ secrets.NAME }}`.
        let secret_names: Vec<String> = self.secrets.iter().map(|r| secret_env_name(r).to_string()).collect();
        // Ids of the steps so far: a step can use the outputs of the steps before it.
        let mut earlier: Vec<String> = Vec::new();
        let mut own_ids: Vec<String> = Vec::new();
        for (i, step) in self.steps.iter_mut().enumerate() {
            let n = i + 1;
            if step.timeout_seconds.is_some_and(|t| !(1..=MAX_TIMEOUT).contains(&t)) {
                return Err(format!("Step {n} timeout must be 1 second to 1 day."));
            }
            if step.retries > MAX_RETRIES {
                return Err(format!("Step {n} can retry at most {MAX_RETRIES} times."));
            }
            if step.retry_delay_seconds > MAX_RETRY_DELAY {
                return Err(format!("Step {n} retry delay must be at most 1 hour."));
            }
            step.name = step.name.trim().to_string();
            if step.name.is_empty() {
                step.name = format!("Step {n}");
            }
            if step.name.chars().count() > 100 {
                return Err(format!("Step {n} name must be at most 100 characters."));
            }
            step.id = step.id.take().map(|id| id.trim().to_string()).filter(|id| !id.is_empty());
            if let Some(id) = &step.id {
                if !template::valid_step_id(id) {
                    return Err(format!("Step {n}: the id {id:?} must be 1 to 40 lower case letters, digits or underscores, like build."));
                }
                if own_ids.contains(id) {
                    return Err(format!("Two steps have the id {id}. Ids must be unique."));
                }
                own_ids.push(id.clone());
            }
            let known = Known { inputs: &input_names, steps: Some(&earlier), secrets: None };
            let has_command = !step.run.trim().is_empty();
            let kinds = usize::from(has_command)
                + usize::from(step.copy.is_some())
                + usize::from(step.call.is_some())
                + usize::from(step.approval.is_some())
                + usize::from(step.http.is_some())
                + usize::from(step.plugin.is_some())
                + usize::from(step.end.is_some())
                + usize::from(step.refresh.is_some());
            if kinds > 1 {
                return Err(format!("Step {n} must do one thing: run a command, copy a file, call a runbook, send an HTTP request, wait for approval, run a plugin's step, refresh the inventory, or end the run."));
            }
            if step.when.len() > MAX_CONDITIONS {
                return Err(format!("Step {n} can have at most {MAX_CONDITIONS} conditions."));
            }
            for condition in step.when.iter_mut() {
                condition.validate(&known).map_err(|e| format!("Step {n}: {e}"))?;
            }
            if !step.capture.is_empty() && !has_command {
                return Err(format!("Step {n}: only a step that runs a command can capture outputs from what it prints."));
            }
            if step.capture.len() > MAX_CAPTURES {
                return Err(format!("Step {n} can capture at most {MAX_CAPTURES} values."));
            }
            for capture in step.capture.iter_mut() {
                capture.validate().map_err(|e| format!("Step {n}: {e}"))?;
            }
            step.output = step.output.take().filter(|o| !o.is_empty());
            if let Some(output) = step.output.as_mut() {
                if !has_command && step.plugin.is_none() {
                    return Err(format!("Step {n}: only a step that runs a command or a plugin's step prints output to show another way."));
                }
                output.validate().map_err(|e| format!("Step {n}: {e}"))?;
            }
            if let Some(dup) = step.capture.iter().enumerate().find_map(|(k, c)| step.capture[..k].iter().any(|o| o.name == c.name && o.shared == c.shared).then_some(&c.name)) {
                return Err(format!("Step {n} captures {dup} twice."));
            }
            if let Some(end) = step.end.as_mut() {
                if step.retries > 0 || step.continue_on_error || step.timeout_seconds.is_some() {
                    return Err(format!("Step {n} ends the run, so it can't retry, continue on error or have a timeout."));
                }
                end.validate(&known).map_err(|e| format!("Step {n}: {e}"))?;
            } else if let Some(approval) = step.approval.as_mut() {
                if step.retries > 0 || step.continue_on_error || step.timeout_seconds.is_some() {
                    return Err(format!("Step {n} waits for approval, so it can't retry, continue on error or have a step timeout; give the approval a timeout instead."));
                }
                approval.validate(&known).map_err(|e| format!("Step {n}: {e}"))?;
            } else if let Some(refresh) = step.refresh.as_mut() {
                refresh.validate().map_err(|e| format!("Step {n}: {e}"))?;
            } else if let Some(http) = step.http.as_mut() {
                http.validate(&Known { secrets: Some(&secret_names), ..known }).map_err(|e| format!("Step {n}: {e}"))?;
            } else if let Some(plugin) = step.plugin.as_mut() {
                plugin.validate(&Known { secrets: Some(&secret_names), ..known }).map_err(|e| format!("Step {n}: {e}"))?;
            } else if let Some(copy) = step.copy.as_mut() {
                copy.validate(&self.secrets, &known).map_err(|e| format!("Step {n}: {e}"))?;
            } else if let Some(call) = step.call.as_mut() {
                call.validate(&known).map_err(|e| format!("Step {n}: {e}"))?;
            } else if has_command {
                if step.run.len() > 20_000 {
                    return Err(format!("Step {n} command must be at most 20000 characters."));
                }
                template::check_known(&step.run, &known).map_err(|e| format!("Step {n}: {e}"))?;
            } else {
                return Err(format!("Step {n} needs a command."));
            }
            earlier.push(step.effective_id(n));
        }
        match self.timeout_seconds {
            Some(t) if !(1..=MAX_TIMEOUT).contains(&t) => return Err("Step timeout must be 1 second to 1 day.".into()),
            _ => {}
        }
        if self.run_timeout_seconds.is_some_and(|t| !(1..=MAX_RUN_TIMEOUT).contains(&t)) {
            return Err("The run timeout must be 1 second to 30 days.".into());
        }
        Ok(self)
    }
}

/// The input a whole folder like `{{ inputs.env }}` stands for.
fn folder_input(folder: &str) -> Option<&str> {
    let inner = folder.strip_prefix("{{")?.strip_suffix("}}")?.trim();
    let name = inner.strip_prefix("inputs.")?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then_some(name)
}

/// Most secrets one reference can stand for.
const MAX_SECRET_EXPANSIONS: usize = 50;

/// Check a runbook's secret reference and list every secret it can stand for. A whole
/// folder can be a choice input, like `{{ inputs.env }}/DB_PASSWORD`; only choice inputs,
/// so whoever starts a run can pick only among secrets the runbook's editor chose.
pub fn secret_ref_expansions(reference: &str, inputs: &[InputDef]) -> Result<Vec<String>, String> {
    let parts: Vec<&str> = reference.split('/').collect();
    let mut options: Vec<Vec<String>> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        match folder_input(part) {
            Some(name) => {
                if i + 1 == parts.len() {
                    return Err(format!("In {reference}, the secret's name can't come from an input; only a folder can."));
                }
                let def = inputs.iter().find(|d| d.name == name).ok_or_else(|| format!("{reference} uses {{{{ inputs.{name} }}}}, but the runbook has no input named {name}."))?;
                if def.kind != InputKind::Choice {
                    return Err(format!("{reference} uses {{{{ inputs.{name} }}}}, which must be a choice input, so a run can only pick among folders you list."));
                }
                options.push(def.choices.clone());
            }
            None if part.contains("{{") || part.contains("}}") => {
                return Err(format!("In {reference}, an input can only be a whole folder, like {{{{ inputs.env }}}}/DB_PASSWORD."));
            }
            None => options.push(vec![part.to_string()]),
        }
    }
    let mut out = vec![String::new()];
    for choices in options {
        let mut next = Vec::new();
        for prefix in &out {
            for c in &choices {
                next.push(if prefix.is_empty() { c.clone() } else { format!("{prefix}/{c}") });
            }
        }
        if next.len() > MAX_SECRET_EXPANSIONS {
            return Err(format!("{reference} can stand for more than {MAX_SECRET_EXPANSIONS} secrets. Use fewer choices."));
        }
        out = next;
    }
    for e in &out {
        SecretRef::parse(e).map_err(|err| if e == reference { err } else { format!("{reference} as {e}: {err}") })?;
    }
    Ok(out)
}

/// A runbook's secret reference with its inputs filled in for one run.
pub fn resolve_secret_ref(reference: &str, inputs: &[InputValue]) -> String {
    reference
        .split('/')
        .map(|part| match folder_input(part).and_then(|name| inputs.iter().find(|i| i.name == name)) {
            Some(i) => i.value.clone(),
            None => part.to_string(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

impl Runbook {
    /// Every secret this runbook can use, as references: each one its `secrets` can
    /// stand for, and those its notifications name.
    pub fn secret_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = self.secrets.iter().flat_map(|r| secret_ref_expansions(r, &self.inputs).unwrap_or_default()).collect();
        out.extend(self.notifications.iter().flat_map(|n| n.secret_refs()));
        out.sort();
        out.dedup();
        out
    }
}
