//! Runs, their steps and hosts, and their output lines.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};


use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepResult {
    /// The id later steps read this step's outputs by; empty in runs from before outputs.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub name: String,
    pub run: String,
    #[serde(default = "local_id")]
    pub host_id: String,
    #[serde(default = "local_name")]
    pub host_name: String,
    pub status: Status,
    pub exit_code: Option<i32>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    /// This step's timeout; 0 in runs from before per-step timeouts (use the run's).
    #[serde(default)]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub retries: u32,
    #[serde(default)]
    pub retry_delay_seconds: u64,
    #[serde(default)]
    pub continue_on_error: bool,
    /// How many times the step was started.
    #[serde(default)]
    pub attempts: u32,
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
    /// The version of the plugin that ran the step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_version: Option<String>,
    /// The run a call step started (its latest attempt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_run_id: Option<String>,
    /// What the step handed on to later steps, with secrets hidden as in the output.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<EndStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<RefreshStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<Condition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capture: Vec<Capture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<OutputOptions>,
    /// Why the step was skipped by its conditions, or what a step that ends the run
    /// said, with secrets hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The run and step that started a run through a call step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParentRef {
    pub run_id: String,
    pub runbook_name: String,
    /// Index of the calling step in the parent run's steps.
    pub step: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    /// The runbook's workspace when the run started.
    #[serde(default = "default_workspace")]
    pub workspace: String,
    pub runbook_id: String,
    pub runbook_name: String,
    pub status: Status,
    pub trigger: String,
    pub started_by: String,
    pub created_at: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub timeout_seconds: u64,
    /// The runbook's limit for the whole run when it started, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_timeout_seconds: Option<u64>,
    /// Set for a run of a command typed in, without a runbook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adhoc: Option<Adhoc>,
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Input values the run started with; secret ones are masked.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    #[serde(default)]
    pub on_step_failure: FailurePolicy,
    #[serde(default)]
    pub output_limit: OutputLimit,
    /// The runbook's "keep exact order" setting when the run started.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exact_order: bool,
    /// The runbook's masking patterns when the run started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask: Vec<String>,
    /// The runbook's highlights when the run started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlight: Vec<Highlight>,
    #[serde(default)]
    pub rollout: Rollout,
    /// Hosts in the order they run.
    #[serde(default)]
    pub hosts: Vec<RunHost>,
    /// Targeted hosts left out because nothing can reach them yet (listed by an
    /// inventory source, without the agent).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_hosts: Vec<String>,
    /// Targeted hosts this run left out because its targets pick only some, by chance.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_picked: Vec<String>,
    /// The files the run was given, by input: what they were called, their size and
    /// their SHA-256. The files themselves go when the run ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<RunFile>,
    pub steps: Vec<StepResult>,
    pub error: Option<String>,
    pub log_lines: u64,
    /// Set when a call step in another run started this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentRef>,
    /// 0 for a run started directly, 1 for a run it called, and so on.
    #[serde(default)]
    pub depth: u32,
    /// The run whose unfinished hosts this run retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<String>,
    /// When the retention policy removed this run's output (the run itself is kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_removed_at: Option<u64>,
    /// Where the output of an ended run went; none while it's going (database rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_store: Option<OutputStore>,
    /// The size of that output, compressed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<u64>,
    /// The user who started the run (also through a token, a retry or a call); none
    /// for schedules and webhooks. Approvers must be someone else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starter: Option<String>,
    /// Approvals asked for at approval steps, with every answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<Approval>,
    /// Values its steps shared between hosts, with secrets hidden as in the output.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shared: BTreeMap<String, String>,
    /// Set when a step ended the whole run early.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
}

/// What an ad hoc run was asked to do that a run doesn't otherwise keep: enough to run the
/// command again on the hosts that didn't finish, or to save it as a runbook.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Adhoc {
    /// The hosts it was aimed at, as given.
    #[serde(default)]
    pub targets: Targets,
}

/// The trigger of a run of a command typed in.
pub const ADHOC_TRIGGER: &str = "adhoc";

/// An approval a run asked for at an approval step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    /// The step's index in the runbook.
    pub step: usize,
    pub name: String,
    pub message: String,
    /// The host that reached the step first.
    pub host: String,
    pub asked_at: u64,
    pub deadline: u64,
    pub required: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<super::Role>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<String>,
    #[serde(default)]
    pub allow_starter: bool,
    #[serde(default)]
    pub decisions: Vec<Decision>,
    /// Set once answered, timed out or cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ApprovalOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub user: String,
    pub approved: bool,
    #[serde(default)]
    pub comment: String,
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    Approved,
    Rejected,
    TimedOut,
    Cancelled,
}

impl Approval {
    /// Whether `user` (with `role` in the run's workspace) may answer it, for a run started
    /// by `starter`.
    pub fn may_answer(&self, user: &str, role: Option<super::Role>, starter: Option<&str>) -> Result<(), String> {
        if self.outcome.is_some() {
            return Err("This approval was already answered.".into());
        }
        if self.decisions.iter().any(|d| d.user == user) {
            return Err("You already answered this approval.".into());
        }
        if !self.allow_starter && starter == Some(user) {
            return Err("You started this run, so someone else must approve it.".into());
        }
        if self.users.iter().any(|u| u == user) {
            return Ok(());
        }
        if let (Some(need), Some(have)) = (self.role, role)
            && have >= need
        {
            return Ok(());
        }
        let who = match (self.role, self.users.is_empty()) {
            (Some(r), true) => format!("{}s and up", r.label()),
            (Some(r), false) => format!("{}s and up, or {}", r.label(), self.users.join(", ")),
            (None, _) => self.users.join(", "),
        };
        Err(format!("Only {who} can answer this approval."))
    }

    /// How many said yes.
    pub fn approvals(&self) -> u32 {
        self.decisions.iter().filter(|d| d.approved).count() as u32
    }
}

/// Where an ended run's output is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputStore {
    /// A file in the data folder.
    File,
    /// An object in the S3-compatible bucket.
    S3,
}

impl Run {
    /// Hosts of this run that didn't finish well: a step failed (and doesn't continue
    /// on error), or was skipped, cancelled or never ran. In run order.
    pub fn unfinished_hosts(&self) -> Vec<RunHost> {
        let ok = |s: &StepResult| s.status == Status::Succeeded || (s.status == Status::Failed && s.continue_on_error);
        let mut out: Vec<RunHost> = Vec::new();
        for s in &self.steps {
            if !ok(s) && !out.iter().any(|h| h.id == s.host_id) {
                // A retry uses the attributes the host had when the run started.
                let earlier = self.hosts.iter().find(|h| h.id == s.host_id);
                out.push(RunHost {
                    id: s.host_id.clone(),
                    name: s.host_name.clone(),
                    attributes: earlier.map(|h| h.attributes.clone()).unwrap_or_default(),
                    tags: earlier.map(|h| h.tags.clone()).unwrap_or_default(),
                    ssh: earlier.and_then(|h| h.ssh.clone()),
                });
            }
        }
        out
    }
}

fn local_id() -> String {
    LOCAL_HOST_ID.into()
}

fn local_name() -> String {
    LOCAL_HOST_NAME.into()
}

/// A file a run was given.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunFile {
    /// The file input it is the value of.
    pub input: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunHost {
    pub id: String,
    pub name: String,
    /// The host's attributes when the run started, for `{{ host.attr.<key> }}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
    /// The host's tags when the run started, for plugin steps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Set for a host reached over SSH instead of the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshTarget>,
}

impl Run {
    /// A queued run of `runbook` on `hosts`, one after another; each host runs every step.
    pub fn new(runbook: &Runbook, started_by: &str, hosts: Vec<RunHost>, inputs: &[InputValue]) -> Self {
        Run {
            inputs: inputs.iter().map(|i| (i.name.clone(), if i.secret { MASK.to_string() } else { i.value.clone() })).collect(),
            on_step_failure: runbook.on_step_failure,
            output_limit: runbook.output_limit,
            exact_order: runbook.exact_order,
            mask: runbook.mask.clone(),
            highlight: runbook.highlight.clone(),
            rollout: runbook.rollout.clone(),
            id: uuid::Uuid::now_v7().to_string(),
            workspace: runbook.workspace.clone(),
            runbook_id: runbook.id.clone(),
            runbook_name: runbook.name.clone(),
            status: Status::Queued,
            trigger: "manual".into(),
            started_by: started_by.into(),
            created_at: now_ms(),
            started_at: None,
            finished_at: None,
            timeout_seconds: runbook.timeout_seconds,
            run_timeout_seconds: runbook.run_timeout_seconds,
            adhoc: None,
            secrets: runbook.secrets.iter().map(|r| resolve_secret_ref(r, inputs)).collect(),
            steps: hosts
                .iter()
                .flat_map(|h| {
                    runbook.steps.iter().enumerate().map(move |(n, s)| StepResult {
                        id: s.effective_id(n + 1),
                        name: s.name.clone(),
                        run: s.run.clone(),
                        host_id: h.id.clone(),
                        host_name: h.name.clone(),
                        status: Status::Pending,
                        exit_code: None,
                        started_at: None,
                        finished_at: None,
                        timeout_seconds: s.timeout_seconds.unwrap_or(runbook.timeout_seconds),
                        retries: s.retries,
                        retry_delay_seconds: s.retry_delay_seconds,
                        continue_on_error: s.continue_on_error,
                        attempts: 0,
                        copy: s.copy.clone(),
                        call: s.call.clone(),
                        approval: s.approval.clone(),
                        http: s.http.clone(),
                        plugin: s.plugin.clone(),
                        plugin_version: None,
                        child_run_id: None,
                        outputs: BTreeMap::new(),
                        end: s.end.clone(),
                        refresh: s.refresh.clone(),
                        when: s.when.clone(),
                        capture: s.capture.clone(),
                        output: s.output.clone(),
                        message: None,
                    })
                })
                .collect(),
            hosts,
            skipped_hosts: vec![],
            not_picked: vec![],
            files: vec![],
            error: None,
            log_lines: 0,
            parent: None,
            depth: 0,
            retry_of: None,
            output_removed_at: None,
            output_store: None,
            output_bytes: None,
            starter: None,
            approvals: vec![],
            shared: BTreeMap::new(),
            ended: None,
        }
    }

    /// A run of `runbook` started by step `step` of `parent`, on that step's host.
    pub fn called(runbook: &Runbook, parent: &Run, step: usize, host: RunHost, inputs: &[InputValue]) -> Self {
        let mut run = Run::new(runbook, &parent.started_by, vec![host], inputs);
        run.trigger = "runbook".into();
        run.parent = Some(ParentRef { run_id: parent.id.clone(), runbook_name: parent.runbook_name.clone(), step });
        run.depth = parent.depth + 1;
        run.starter = parent.starter.clone();
        run
    }
}

/// Ids of the runbooks each runbook calls, for finding loops.
pub fn calls_of(rb_steps: &[Step]) -> Vec<String> {
    rb_steps.iter().filter_map(|s| s.call.as_ref().map(|c| c.runbook.clone())).collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LogLine {
    pub seq: u64,
    pub ts: u64,
    /// Index of the step this line belongs to.
    pub step: usize,
    /// Name of the host the line came from.
    #[serde(default)]
    pub host: String,
    /// "stdout", "stderr" or "system".
    pub stream: String,
    pub line: String,
    /// One of the step's quiet lines: folded away on the run's page unless the step failed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The stretches of the line to highlight.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Mark>,
    /// The line is part of a block the run's page draws as this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<View>,
    /// Which block: the number of the line that opened it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<u64>,
}
