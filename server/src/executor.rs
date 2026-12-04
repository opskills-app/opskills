//! Runs runbooks: each step is a shell command, run in order on each of the run's
//! hosts in turn. Steps for the OpSkills server run here; steps for enrolled hosts go
//! to their agents through the hub.
//!
//! A failed step can be retried, can continue on error, and otherwise either stops
//! the run or lets the remaining steps finish before the run fails, as the runbook
//! says. Commands get their `{{ ... }}` references expanded per host, and every
//! input is also an `OPSKILLS_INPUT_<NAME>` environment variable.
//!
//! Output is broadcast live to subscribers and written to the store in batches.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Semaphore, broadcast, mpsc, watch};

use crate::model::NotifyEvent;
use crate::notify::Notifier;
use crate::hub::{AgentMsg, CONTACT_TIMEOUT, End, Hub, Job, JobEnd, PICKUP_TIMEOUT};
use crate::model::{
    Approval, ApprovalOutcome, ApprovalStep, CallStep, CopyStep, Decision, FailurePolicy, HttpStep, InputValue, LOCAL_HOST_ID, LOCAL_HOST_NAME, LimitAction, LogLine, MAX_CALL_DEPTH, MAX_OUTPUT_VALUE, MAX_STEP_OUTPUTS, PluginStep, Run, RunHost, Runbook, SettingKind,
    Status, StepResult, Wave,
    now_ms, resolve_inputs,
};
use crate::model::{Condition, EndScope, EndStatus, Ended, Highlight, OutputOptions, Shown, View, MAX_CAPTURED_OUTPUT, MAX_SHARED_VALUES};
use crate::store::Store;
use crate::template;
use crate::vault::Vault;

/// Why a run could not be started.
#[derive(Debug)]
pub enum StartError {
    /// The input values don't fit the runbook's inputs.
    BadInput(String),
    /// The runbook needs something that is gone, like a vault secret.
    Conflict(String),
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for StartError {
    fn from(e: anyhow::Error) -> Self {
        StartError::Internal(e)
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::BadInput(m) | StartError::Conflict(m) => f.write_str(m),
            StartError::Internal(e) => write!(f, "{e}"),
        }
    }
}

/// A run's short number, as the web app shows it.
pub fn run_number(id: &str) -> String {
    let compact: String = id.chars().filter(|c| *c != '-').collect();
    compact[compact.len().saturating_sub(6)..].to_string()
}

const MAX_LINE_CHARS: usize = 4000;
const FLUSH_EVERY: Duration = Duration::from_millis(250);
const KILL_GRACE: Duration = Duration::from_secs(5);
pub const SAFE_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

#[derive(Clone, Debug)]
pub enum Event {
    Log(LogLine),
    Run(Box<Run>),
}

/// State of a run that is queued or in progress.
/// What starting a run came to.
pub enum Started {
    Run(Box<Run>),
    /// Nothing started: this run of the same runbook is still going.
    Busy(String),
    /// Nothing started, and why: a file it was given can't be used.
    Refused(String),
}

struct Live {
    /// The runbook it is a run of, and whether another runbook's call step started it.
    runbook_id: String,
    called: bool,
    tx: broadcast::Sender<Event>,
    cancel: watch::Sender<bool>,
    /// Every line so far, so a new subscriber gets a gap-free backlog.
    lines: Mutex<Vec<LogLine>>,
    /// Approval steps reached so far, by their index in the runbook.
    gates: Mutex<HashMap<usize, Arc<Gate>>>,
    /// The outputs of a called run, for the call step that started it: each value, and
    /// the same with this run's secrets hidden.
    outputs: Mutex<BTreeMap<String, (String, String)>>,
}

/// An approval step of a run: asked once, answered through the API, and the outcome
/// shared by every host that reaches the step.
struct Gate {
    /// Answers given and not yet recorded in the run.
    answers: Mutex<Vec<Decision>>,
    /// Who answered, so nobody answers twice.
    answered: Mutex<std::collections::HashSet<String>>,
    wake: tokio::sync::Notify,
    outcome: watch::Sender<Option<ApprovalOutcome>>,
}

impl Gate {
    fn new() -> Self {
        Gate { answers: Mutex::default(), answered: Mutex::default(), wake: tokio::sync::Notify::new(), outcome: watch::channel(None).0 }
    }
}

/// Secret values a run needs, as environment variables. Held only in memory.
pub type SecretEnv = Vec<(String, String)>;

/// Everything a run needs besides what its record holds. Held only in memory.
#[derive(Default)]
pub struct RunValues {
    /// Vault secrets, as environment variables.
    pub secrets: SecretEnv,
    /// The same values by the runbook's reference, for copy steps.
    pub secret_refs: Vec<(String, String)>,
    pub inputs: Vec<InputValue>,
    /// The files given for file inputs: still uploads, until the run starts and takes them.
    pub files: Vec<FileValue>,
}

/// A file a run was given for one of its file inputs.
#[derive(Clone, Debug)]
pub struct FileValue {
    pub input: String,
    /// The upload with its bytes.
    pub upload: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

impl RunValues {
    /// Values to hide in output: vault secrets and secret inputs.
    fn hidden(&self) -> Vec<String> {
        self.secrets.iter().map(|(_, v)| v.clone()).chain(self.inputs.iter().filter(|i| i.secret).map(|i| i.value.clone())).collect()
    }

    /// Environment a step on `host` gets besides the base environment.
    fn env(&self, run: &Run, host: &RunHost) -> Vec<(String, String)> {
        let mut env = self.plain_env(run, host);
        env.extend(self.secrets.iter().cloned());
        env
    }

    /// The same without the runbook's secrets: what a plugin's step gets. A plugin sees
    /// only the secrets its settings name.
    fn plain_env(&self, run: &Run, host: &RunHost) -> Vec<(String, String)> {
        let mut env = vec![
            ("OPSKILLS_RUNBOOK_ID".to_string(), run.runbook_id.clone()),
            ("OPSKILLS_RUNBOOK_NAME".to_string(), run.runbook_name.clone()),
            ("OPSKILLS_STARTED_BY".to_string(), run.started_by.clone()),
            ("OPSKILLS_HOST_ID".to_string(), host.id.clone()),
            ("OPSKILLS_HOST_NAME".to_string(), host.name.clone()),
        ];
        env.extend(self.inputs.iter().map(|i| (i.env_name(), i.value.clone())));
        env
    }

    /// What `{{ scope.name }}` references expand to on `host`.
    fn template_values(&self, run: &Run, host: &RunHost) -> BTreeMap<String, String> {
        let mut v: BTreeMap<String, String> = [
            ("run.id", run.id.as_str()),
            ("run.started_by", run.started_by.as_str()),
            ("runbook.id", run.runbook_id.as_str()),
            ("runbook.name", run.runbook_name.as_str()),
            ("host.id", host.id.as_str()),
            ("host.name", host.name.as_str()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        v.extend(self.inputs.iter().map(|i| (format!("inputs.{}", i.name), i.value.clone())));
        // What a step can read about a file besides its path; empty for a file not given.
        for i in self.inputs.iter().filter(|i| i.file) {
            let file = self.files.iter().find(|f| f.input == i.name);
            v.insert(format!("inputs.{}.name", i.name), file.map(|f| f.name.clone()).unwrap_or_default());
            v.insert(format!("inputs.{}.size", i.name), file.map(|f| f.size.to_string()).unwrap_or_default());
            v.insert(format!("inputs.{}.sha256", i.name), file.map(|f| f.sha256.clone()).unwrap_or_default());
        }
        v.extend(host.attributes.iter().map(|(k, val)| (format!("host.attr.{k}"), val.clone())));
        v
    }
}

/// What ended a run early, so every later step is skipped.
#[derive(Clone, Copy, PartialEq)]
enum Halt {
    Failed,
    Cancelled,
    /// A step ended the run: steps already going finish, nothing more starts.
    Ended,
}

pub struct Executor {
    store: Arc<Store>,
    hub: Arc<Hub>,
    vault: Arc<Vault>,
    work_root: PathBuf,
    limit: Arc<Semaphore>,
    /// How many runs may go at once: the size of `limit`.
    slots: usize,
    /// Pauses: queued runs wait while one holds for their workspace.
    pauses: Arc<crate::pause::Pauses>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    notifier: Arc<Notifier>,
    ssh: crate::config::Ssh,
    metrics: Arc<crate::metrics::Metrics>,
    /// Where installed plugins are, for the steps they provide.
    plugin_dirs: crate::plugins::PluginDirs,
    /// Gives a plugin's step its way to the hosts, when the plugin asks for one.
    bridge: Arc<crate::bridge::Bridge>,
    /// Refreshes a workspace's inventory sources by name, for the step that asks.
    refresher: std::sync::OnceLock<Refresher>,
    /// The files runs are given, from their upload until their run ends.
    uploads: Arc<crate::uploads::Uploads>,
    /// The wall around steps and plugins on this server.
    isolation: Arc<crate::isolation::Isolation>,
}

/// A host reached over SSH, ready for a connection: where it is, its credential, the
/// host keys to trust, and its jump host when it is behind one.
type SshReady = (crate::model::SshTarget, String, Vec<String>, Option<crate::ssh::Via>);

type Refresher = Box<dyn Fn(&str, &[String], &crate::audit::By) -> Result<Vec<crate::inventory::Refreshed>, String> + Send + Sync>;

impl Executor {
    /// How a step refreshes the inventory; set once the whole server is put together.
    pub fn set_refresher(&self, refresher: impl Fn(&str, &[String], &crate::audit::By) -> Result<Vec<crate::inventory::Refreshed>, String> + Send + Sync + 'static) {
        let _ = self.refresher.set(Box::new(refresher));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<Store>,
        hub: Arc<Hub>,
        vault: Arc<Vault>,
        notifier: Arc<Notifier>,
        work_root: PathBuf,
        max_concurrent: usize,
        ssh: crate::config::Ssh,
        metrics: Arc<crate::metrics::Metrics>,
        pauses: Arc<crate::pause::Pauses>,
        plugin_dirs: crate::plugins::PluginDirs,
        bridge: Arc<crate::bridge::Bridge>,
        uploads: Arc<crate::uploads::Uploads>,
        isolation: Arc<crate::isolation::Isolation>,
    ) -> Arc<Self> {
        Arc::new(Executor {
            store,
            hub,
            vault,
            work_root,
            ssh,
            plugin_dirs,
            bridge,
            limit: Arc::new(Semaphore::new(max_concurrent.max(1))),
            slots: max_concurrent.max(1),
            pauses,
            live: Mutex::new(HashMap::new()),
            notifier,
            metrics,
            refresher: Default::default(),
            uploads,
            isolation,
        })
    }

    /// Check input values against `rb` and decrypt the secrets it lists. The result
    /// lives only in memory, for one run.
    pub fn prepare(&self, rb: &Runbook, given: &serde_json::Map<String, serde_json::Value>) -> Result<RunValues, StartError> {
        let mut inputs = resolve_inputs(&rb.inputs, given).map_err(StartError::BadInput)?;
        // A file input's value is an upload: from here on the run knows it by its name.
        let mut files = Vec::new();
        for input in inputs.iter_mut().filter(|i| i.file && !i.value.is_empty()) {
            let label = rb.inputs.iter().find(|d| d.name == input.name).map(|d| if d.label.is_empty() { d.name.clone() } else { d.label.clone() }).unwrap_or_default();
            let upload = self.uploads.check(&input.value, &rb.id).map_err(|why| StartError::BadInput(format!("{label}: {} {why}", input.value)))?;
            files.push(FileValue { input: input.name.clone(), upload: upload.id, name: upload.name.clone(), size: upload.size, sha256: upload.sha256 });
            input.value = upload.name;
        }
        let mut secrets = Vec::new();
        let mut secret_refs = Vec::new();
        for reference in &rb.secrets {
            let resolved = crate::model::resolve_secret_ref(reference, &inputs);
            let value = crate::secret_refs::value(&self.store, &self.vault, &rb.workspace, &resolved).map_err(|e| {
                StartError::Conflict(if crate::secret_refs::waits_for_value(&self.store, &rb.workspace, &resolved) {
                    format!("The runbook \"{}\" can't run yet: its secret {resolved} has no value. It came with a workspace archive; give it a value in the vault.", rb.name)
                } else {
                    format!("The runbook \"{}\" can't use the secret {resolved}: {e}. Add it again or edit the runbook.", rb.name)
                })
            })?;
            secrets.push((crate::model::secret_env_name(&resolved).to_string(), value.clone()));
            secret_refs.push((reference.clone(), value));
        }
        Ok(RunValues { secrets, secret_refs, inputs, files })
    }

    /// Subscribe to a live run. Returns the lines so far and a receiver for what follows,
    /// with no gap or overlap between them. `None` if the run is not live.
    pub fn subscribe(&self, run_id: &str) -> Option<(Vec<LogLine>, broadcast::Receiver<Event>)> {
        let live = self.live.lock().unwrap().get(run_id).cloned()?;
        let lines = live.lines.lock().unwrap();
        Some((lines.clone(), live.tx.subscribe()))
    }

    pub fn cancel(&self, run_id: &str) -> bool {
        match self.live.lock().unwrap().get(run_id) {
            Some(live) => {
                let _ = live.cancel.send(true);
                true
            }
            None => false,
        }
    }

    /// Record an answer to the approval waiting at step `step` (its index in the runbook)
    /// of run `run_id`. Who may answer is checked by the caller.
    pub fn answer(&self, run_id: &str, step: usize, decision: Decision) -> Result<(), String> {
        let live = self.live.lock().unwrap().get(run_id).cloned().ok_or("This run isn't going anymore.")?;
        let gate = live.gates.lock().unwrap().get(&step).cloned().ok_or("Nothing is waiting for approval at that step.")?;
        if gate.outcome.borrow().is_some() {
            return Err("This approval was already answered.".into());
        }
        if !gate.answered.lock().unwrap().insert(decision.user.clone()) {
            return Err("You already answered this approval.".into());
        }
        gate.answers.lock().unwrap().push(decision);
        gate.wake.notify_one();
        Ok(())
    }

    /// Ids of the runs queued or in progress.
    pub fn active_runs(&self) -> Vec<String> {
        self.live.lock().unwrap().keys().cloned().collect()
    }

    /// How many runs hold a slot now: running, not queued and not waiting for approval.
    pub fn running(&self) -> usize {
        self.slots.saturating_sub(self.limit.available_permits())
    }

    /// Persist the queued run and start it in the background.
    /// Start `run`. With `alone`, only when no run of its runbook that was started
    /// directly is still going (queued, running or waiting for approval): otherwise
    /// nothing starts and the id of that run comes back.
    ///
    /// The check and the start happen under one lock, so two starts at the same moment
    /// can't both pass. It looks at this process's runs: several servers sharing a
    /// database would have to make this check there.
    pub fn start(self: &Arc<Self>, run: Run, values: RunValues, alone: bool) -> anyhow::Result<Started> {
        self.start_live(run, values, alone).map(|(started, _)| started)
    }

    /// `start`, also giving the started run's live state.
    fn start_live(self: &Arc<Self>, mut run: Run, values: RunValues, alone: bool) -> anyhow::Result<(Started, Option<Arc<Live>>)> {
        let (tx, _) = broadcast::channel(4096);
        let (cancel, cancel_rx) = watch::channel(false);
        let live = Arc::new(Live { runbook_id: run.runbook_id.clone(), called: run.parent.is_some(), tx, cancel, lines: Mutex::new(Vec::new()), gates: Mutex::default(), outputs: Mutex::default() });
        if let Some(why) = self.server_refusal(&run)? {
            return Ok((Started::Refused(why), None));
        }
        {
            let mut all = self.live.lock().unwrap();
            if alone && let Some((busy, _)) = all.iter().find(|(_, l)| l.runbook_id == run.runbook_id && !l.called) {
                return Ok((Started::Busy(busy.clone()), None));
            }
            // The run takes its files: no other run can, and they stay until it ends.
            for (n, file) in values.files.iter().enumerate() {
                if let Err(why) = self.uploads.take(&file.upload, &run.runbook_id, &run.id) {
                    for taken in &values.files[..n] {
                        self.uploads.remove(&taken.upload);
                    }
                    return Ok((Started::Refused(format!("The file {} {why}", file.name)), None));
                }
            }
            run.files = values.files.iter().map(|f| crate::model::RunFile { input: f.input.clone(), name: f.name.clone(), size: f.size, sha256: f.sha256.clone() }).collect();
            self.store.put_run(&run)?;
            all.insert(run.id.clone(), live.clone());
        }
        let me = self.clone();
        let snapshot = run.clone();
        let started_live = live.clone();
        tokio::spawn(async move {
            let id = run.id.clone();
            me.clone().execute(run, values, live, cancel_rx).await;
            me.live.lock().unwrap().remove(&id);
            // Its files go with it.
            me.uploads.remove_for(&id);
            if let Ok(Some(done)) = me.store.run(&id) {
                me.metrics.run_finished(&done);
            }
        });
        Ok((Started::Run(Box::new(snapshot)), Some(started_live)))
    }

    /// Why `run` may not start, when its workspace may not run on the server and the run
    /// would: steps on the server, or a plugin step with no host of its own to run on.
    fn server_refusal(&self, run: &Run) -> anyhow::Result<Option<String>> {
        let here = run.hosts.is_empty() || run.hosts.iter().any(|h| h.id == LOCAL_HOST_ID);
        let plugin = run.steps.iter().find(|s| s.plugin.as_ref().is_some_and(|p| p.on.is_none()));
        if !here && plugin.is_none() {
            return Ok(None);
        }
        let Some(ws) = self.store.workspace(&run.workspace)? else { return Ok(None) };
        if ws.run_on_server {
            return Ok(None);
        }
        let ask = "or ask a server admin to let the workspace run there (Settings > Server > Workspaces)";
        Ok(Some(match plugin {
            Some(step) if !here => format!("The step \"{}\" runs its plugin on the OpSkills server, and {} may not run there. Pick a host for the plugin to run on in the step, {ask}.", step.name, ws.name),
            _ => format!("{} may not run on the OpSkills server. Run on the workspace's hosts instead, {ask}.", ws.name),
        }))
    }

    fn publish(&self, live: &Live, run: &Run) {
        if let Err(err) = self.store.put_run(run) {
            tracing::error!(run_id = %run.id, error = %err, "saving run failed");
        }
        let _ = live.tx.send(Event::Run(Box::new(run.clone())));
    }

    async fn execute(self: Arc<Self>, mut run: Run, values: RunValues, live: Arc<Live>, mut cancel_rx: watch::Receiver<bool>) {
        // A called run is part of its parent, which already holds a slot; waiting for
        // another could deadlock when every slot is taken by a parent.
        let nested = run.parent.is_some();
        let permit = if nested {
            None
        } else {
            // A queued run waits while new runs are paused for its workspace, and then
            // for a free slot. A pause that begins while it waits for the slot holds it too.
            let mut pause_changed = self.pauses.subscribe();
            loop {
                if self.pauses.blocking(&run.workspace).is_some() {
                    tokio::select! {
                        _ = pause_changed.changed() => {}
                        // A pause with an end time lifts without anyone changing it.
                        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                        _ = wait_cancel(&mut cancel_rx) => break None,
                    }
                    continue;
                }
                tokio::select! {
                    p = self.limit.clone().acquire_owned() => {
                        if self.pauses.blocking(&run.workspace).is_some() {
                            continue;
                        }
                        break p.ok();
                    }
                    _ = pause_changed.changed() => {}
                    _ = wait_cancel(&mut cancel_rx) => break None,
                }
            }
        };
        let limit = run.output_limit;
        let mut sink = Sink::new(&run.id, &live, &self.store, &values.hidden(), limit.lines, limit.action == LimitAction::Fail);
        sink.patterns = run.mask.iter().filter_map(|p| regex::Regex::new(p).ok()).collect();
        sink.highlight = run.highlight.clone();
        let first_host = run.hosts.first().map(|h| h.name.clone()).unwrap_or_else(|| LOCAL_HOST_NAME.into());
        if (!nested && permit.is_none()) || (nested && *cancel_rx.borrow()) {
            run.status = Status::Cancelled;
            for s in &mut run.steps {
                s.status = Status::Skipped;
            }
            run.finished_at = Some(now_ms());
            sink.system(0, &first_host, "Run cancelled before it started.");
            sink.flush();
            run.log_lines = sink.count;
            self.publish(&live, &run);
            return;
        }

        run.status = Status::Running;
        run.started_at = Some(now_ms());
        self.publish(&live, &run);
        tracing::info!(run_id = %run.id, runbook = %run.runbook_name, "run started");
        let rules = self.notifier.rules_for(&run);
        self.notifier.emit(&rules, &run, NotifyEvent::Started);
        let slow_timers = self.notifier.slow_timers(&rules, &run);
        // The run's own limit: when it passes, the run is stopped the way a cancel stops
        // it, and ends as failed.
        let timed_out = Arc::new(AtomicBool::new(false));
        let run_limit = run.run_timeout_seconds;
        let limit_timer = run_limit.map(|secs| {
            let (live, flag) = (live.clone(), timed_out.clone());
            StopOnDrop(tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(secs)).await;
                flag.store(true, Ordering::SeqCst);
                let _ = live.cancel.send(true);
            }))
        });

        let hosts = if run.hosts.is_empty() { vec![RunHost { id: LOCAL_HOST_ID.into(), name: LOCAL_HOST_NAME.into(), attributes: Default::default(), tags: vec![], ssh: None }] } else { run.hosts.clone() };
        let per_host = run.steps.len() / hosts.len();
        let group_steps = self.steps_with_scope(&run.steps[..per_host], crate::model::StepScope::Group);
        let once: HashMap<usize, tokio::sync::Mutex<Option<OnceDone>>> = self.steps_with_scope(&run.steps[..per_host], crate::model::StepScope::Run).into_iter().map(|k| (k, tokio::sync::Mutex::new(None))).collect();
        let parts = parts(per_host, &once.keys().copied().collect::<Vec<_>>());
        let waves = run.rollout.waves_for(&hosts);
        let pause = run.rollout.pause_seconds;
        let shared = Shared {
            stop_on_host_failure: run.rollout.stops_on_host_failure(run.on_step_failure),
            run: Mutex::new(run),
            sink: Mutex::new(sink),
            state: Mutex::new(RunState::default()),
            live: &live,
            values: &values,
            hosts: &hosts,
            per_host,
            permit: Mutex::new(permit),
            rules: &rules,
            timed_out: timed_out.clone(),
            run_limit,
            states: Mutex::default(),
            refreshed: Default::default(),
            once,
        };
        // What each host carries from one part of the run to the next.
        let slots: Vec<Mutex<Option<HostRun>>> = hosts.iter().map(|_| Mutex::new(None)).collect();
        for part in &parts {
            let steps = match part {
                Part::Hosts(steps) => steps.clone(),
                Part::Once(k) => {
                    // Every host has got here: the first one whose conditions hold runs
                    // the step, and the others take how it went.
                    for (h, slot) in slots.iter().enumerate() {
                        self.run_host(&shared, h, *k..*k + 1, slot, cancel_rx.clone(), None).await;
                    }
                    continue;
                }
            };
            let group_steps: Vec<usize> = group_steps.iter().copied().filter(|k| steps.contains(k)).collect();
            self.roll_out(&shared, &waves, pause, &steps, &group_steps, &slots, &mut cancel_rx).await;
        }

        let Shared { run, sink, state, .. } = shared;
        let (mut run, mut sink, state) = (run.into_inner().unwrap(), sink.into_inner().unwrap(), state.into_inner().unwrap());
        for s in &mut run.steps {
            if s.status == Status::Pending {
                s.status = Status::Skipped;
            }
        }
        run.status = match state.halt {
            Some(Halt::Cancelled) => Status::Cancelled,
            _ if state.failed => Status::Failed,
            _ => Status::Succeeded,
        };
        drop(limit_timer);
        if let (true, Status::Failed, Some(limit)) = (timed_out.load(Ordering::SeqCst), run.status, run_limit) {
            run.error = Some(format!("The run took longer than its limit of {}.", human_duration(limit)));
        }
        run.finished_at = Some(now_ms());
        sink.flush();
        run.log_lines = sink.count;
        self.publish(&live, &run);
        tracing::info!(run_id = %run.id, status = ?run.status, "run finished");
        drop(slow_timers);
        match run.status {
            Status::Succeeded => self.notifier.emit(&rules, &run, NotifyEvent::Succeeded),
            Status::Failed => self.notifier.emit(&rules, &run, NotifyEvent::Failed),
            _ => {}
        }
    }

    /// One part of the run that goes host by host: the steps `steps` (places among a
    /// host's steps) on every host, wave after wave as the rollout says.
    #[allow(clippy::too_many_arguments)]
    async fn roll_out(self: &Arc<Self>, shared: &Shared<'_>, waves: &[Wave], pause: u64, steps: &std::ops::Range<usize>, group_steps: &[usize], slots: &[Mutex<Option<HostRun>>], cancel_rx: &mut watch::Receiver<bool>) {
        let hosts = shared.hosts;
        for (w, wave) in waves.iter().enumerate() {
            let first = wave.hosts.start;
            let (step0, name0) = (first * shared.per_host + steps.start, hosts[first].name.as_str());
            if w > 0 && pause > 0 && shared.may_start_hosts() {
                shared.system(step0, name0, &format!("Waiting {} before the next hosts.", human_duration(pause)));
                let until = Instant::now() + Duration::from_secs(pause);
                // Looks up now and then: a step may end the run while it waits.
                while shared.may_start_hosts() && Instant::now() < until {
                    tokio::select! {
                        _ = tokio::time::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_secs(1))) => {}
                        _ = wait_cancel(cancel_rx) => break,
                    }
                }
            }
            if *cancel_rx.borrow() {
                shared.stopped();
            }
            if !wave.label.is_empty() && shared.may_start_hosts() {
                let names: Vec<&str> = hosts[wave.hosts.clone()].iter().map(|h| h.name.as_str()).collect();
                shared.system(step0, name0, &format!("{}: {}", wave.label, names.join(", ")));
            }
            if group_steps.is_empty() {
                // Hosts of a wave run concurrently, at most `concurrency` at a time, all in this task.
                stream::iter(wave.hosts.clone())
                    .map(|h| self.run_host(shared, h, steps.clone(), &slots[h], cancel_rx.clone(), None))
                    .buffer_unordered(wave.concurrency.max(1))
                    .collect::<Vec<()>>()
                    .await;
            } else {
                // A step that runs once for several hosts needs to know which: the hosts
                // go in groups of `concurrency`, and a group's hosts meet at that step.
                let members: Vec<usize> = wave.hosts.clone().collect();
                for group in members.chunks(wave.concurrency.max(1)) {
                    let meet = Meet::new(group, group_steps);
                    futures_util::future::join_all(group.iter().map(|h| self.run_host(shared, *h, steps.clone(), &slots[*h], cancel_rx.clone(), Some(&meet)))).await;
                }
            }
        }
    }

    /// Run host `h`'s steps `steps` (places among its steps), one after another, unless
    /// the run already stopped starting hosts. `slot` holds what the host carries from
    /// one part of the run to the next. Updates the shared run as it goes.
    #[allow(clippy::too_many_arguments)]
    async fn run_host(self: &Arc<Self>, sh: &Shared<'_>, h: usize, steps: std::ops::Range<usize>, slot: &Mutex<Option<HostRun>>, mut cancel_rx: watch::Receiver<bool>, meet: Option<&Meet>) {
        let host = &sh.hosts[h];
        // All of this host's steps in the run, and those of this part.
        let all = h * sh.per_host..(h + 1) * sh.per_host;
        let range = all.start + steps.start..all.start + steps.end;
        // Whatever happens to this host, the others of its group must not wait for it at
        // a step it never reaches.
        let _leaving = meet.map(|m| Leaving { meet: m, host: h });
        if *cancel_rx.borrow() {
            sh.stopped();
        }
        let (run_id, run_timeout, finish_anyway, limit_lines, exact_order) = {
            let r = sh.run.lock().unwrap();
            (r.id.clone(), r.timeout_seconds, r.on_step_failure == FailurePolicy::FinishThenFail, r.output_limit.lines, r.exact_order)
        };
        let carried = slot.lock().unwrap().take();
        let started_before = carried.is_some();
        // Whether the host may take steps now. A host new to the run, or to this part of
        // it, doesn't start once the rollout stopped after a failure; a host that failed
        // and finishes its steps anyway goes on.
        let may_go = |sh: &Shared<'_>, failed: bool| {
            let s = sh.state.lock().unwrap();
            s.halt.is_none() && (!s.stop_new_hosts || failed)
        };
        if carried.as_ref().is_some_and(|c| c.done) || !may_go(sh, carried.as_ref().is_some_and(|c| c.failed)) {
            sh.update(self, |r| range.clone().for_each(|i| r.steps[i].status = Status::Skipped));
            if let Some(mut c) = carried {
                c.done = true;
                self.clean_up(sh, h, &run_id, &mut c).await;
                *slot.lock().unwrap() = Some(c);
            }
            return;
        }
        let HostRun { mut env, mut template_values, mut answers, mut handed_on, failed: mut host_failed, done: mut host_done, mut ready, mut ssh, mut files_here, counted, cleaned } = match carried {
            Some(c) => c,
            None => {
                let r = sh.run.lock().unwrap();
                let (env, template_values) = (sh.values.env(&r, host), sh.values.template_values(&r, host));
                HostRun { env, template_values, answers: BTreeMap::new(), handed_on: BTreeMap::new(), failed: false, done: false, ready: false, ssh: None, files_here: false, counted: false, cleaned: false }
            }
        };
        // One pipe for both streams keeps lines in their exact order.
        let order = |command: String| if exact_order { format!("exec 2>&1\n{command}") } else { command };
        let name = host.name.as_str();
        let local = host.id == LOCAL_HOST_ID;
        let workdir = self.work_root.join(&run_id);
        // Where a plugin's steps for this host work, on this server: the run's own folder
        // for the server itself, one beside it for any other host.
        let plugin_home = if local { workdir.clone() } else { self.work_root.join(format!("{run_id}.{h}")) };
        // A step that runs once for the whole run is done on this server: the host's own
        // things are put in place before the first step it takes itself.
        let for_hosts = !(steps.len() == 1 && sh.once.contains_key(&steps.start));
        let going = |sh: &Shared<'_>| if started_before { sh.state.lock().unwrap().halt.is_none() } else { sh.may_start_hosts() };
        if for_hosts && !ready {
            ready = true;
            if local
                && let Err(err) = std::fs::create_dir_all(&workdir) {
                    sh.system(range.start, name, &format!("Could not create the working directory: {err}"));
                    host_failed = true;
                    host_done = true;
                }
            if let Some(target) = &host.ssh
                && !host_done
                && going(sh)
            {
                match self.prepare_ssh(sh, range.start, host, target).await {
                    Ok((credential, keys, via)) => ssh = Some((target.clone(), credential, keys, via)),
                    Err(msg) => {
                        sh.system(range.start, name, &msg);
                        host_failed = true;
                        host_done = true;
                    }
                }
            }
            // The run's files, in this host's work folder before its first step: there, each
            // file input is the file's path.
            if !sh.values.files.is_empty() && !host_done && going(sh) {
                match self.deliver_files(sh, &run_id, host, &workdir, ssh.as_ref(), &mut cancel_rx).await {
                    Ok(paths) => {
                        files_here = true;
                        for (file, path) in sh.values.files.iter().zip(paths) {
                            let variable = format!("OPSKILLS_INPUT_{}", file.input.to_ascii_uppercase());
                            match env.iter_mut().find(|(k, _)| *k == variable) {
                                Some((_, v)) => *v = path.clone(),
                                None => env.push((variable, path.clone())),
                            }
                            template_values.insert(format!("inputs.{}", file.input), path);
                        }
                        let list: Vec<String> = sh.values.files.iter().map(|f| format!("{} ({})", f.name, human_bytes(f.size))).collect();
                        sh.system(range.start, name, &format!("Put {} in the work folder: {}.", if list.len() == 1 { "the run's file" } else { "the run's files" }, list.join(", ")));
                    }
                    Err(msg) => {
                        if *cancel_rx.borrow() {
                            sh.stopped();
                        } else {
                            sh.system(range.start, name, &msg);
                            host_failed = true;
                        }
                        host_done = true;
                    }
                }
            }
        }
        for i in range.clone() {
            if host_done || sh.state.lock().unwrap().halt.is_some() {
                sh.update(self, |r| r.steps[i].status = Status::Skipped);
                if let Some(m) = meet {
                    m.wont_come(i - all.start, h);
                }
                continue;
            }
            let number = i - all.start + 1;
            let last_on_host = i + 1 == all.end;
            let step = sh.run.lock().unwrap().steps[i].clone();
            sh.update(self, |r| {
                r.steps[i].status = Status::Running;
                r.steps[i].started_at = Some(now_ms());
            });
            if sh.hosts.len() > 1 && for_hosts && i == range.start {
                sh.system(i, name, &format!("Host {} of {}: {}", h + 1, sh.hosts.len(), name));
            }
            sh.system(i, name, &format!("Step {number}: {}", step.name));

            // What the run's hosts shared so far.
            {
                let sink = sh.sink.lock().unwrap();
                template_values.retain(|k, _| !k.starts_with("shared."));
                template_values.extend(sink.shared.iter().map(|(k, (value, _))| (format!("shared.{k}"), value.clone())));
            }
            // Its conditions: every one must hold, or the step is skipped.
            let mut unchecked: Option<String> = None;
            let mut unmet: Option<String> = None;
            for condition in &step.when {
                match self.condition_holds(sh, &run_id, condition, &mut template_values, &answers) {
                    Ok((true, _)) => {}
                    Ok((false, actual)) => {
                        let actual = if actual.trim().is_empty() { "empty".to_string() } else { actual };
                        unmet = Some(format!("Skipped: this step runs only when {}; it is {actual}.", condition.in_words()));
                        break;
                    }
                    Err(why) => {
                        unchecked = Some(format!("The condition \"{}\" couldn't be checked: {why}", condition.in_words()));
                        break;
                    }
                }
            }
            if let Some(why) = unmet {
                let why = sh.sink.lock().unwrap().mask(&why);
                sh.system(i, name, &why);
                if !step.id.is_empty() {
                    template_values.insert(format!("steps.{}.status", step.id), "skipped".into());
                }
                sh.update(self, |r| {
                    let s = &mut r.steps[i];
                    s.status = Status::Skipped;
                    s.started_at = None;
                    s.message = Some(why);
                });
                if let Some(m) = meet {
                    m.wont_come(number - 1, h);
                }
                continue;
            }
            // An output this step reads must have been set: otherwise it doesn't run.
            let missing = unchecked.or_else(|| resolve_outputs(&step, &mut template_values, &answers).err());
            let mut answer: Option<serde_json::Value> = None;
            // What a step that ends the run says, with values filled in.
            let mut end_message: Option<String> = None;

            // What the step runs: its command, or the script that writes a copied file.
            let prepared = match &step.copy {
                Some(copy) => copy_script(copy, &template_values, sh.values).map(|(script, extra)| {
                    let mut e = env.clone();
                    e.push(extra);
                    (order(script), e)
                }),
                None => Ok((order(template::expand(&step.run, &template_values)), env.clone())),
            };
            let timeout = Duration::from_secs(if step.timeout_seconds > 0 { step.timeout_seconds } else { run_timeout }.max(1));
            let tries = step.retries + 1;
            // Later steps on this host may still run after this one fails, so its files must stay.
            let more_after_failure = !last_on_host && (step.continue_on_error || finish_anyway);
            let mut attempt = 0;
            let mut key_changed = false;
            // A step that runs once for the whole run: this host runs it, holding it until
            // done, or takes how it went for the host that did.
            let once = sh.once.get(&(number - 1)).filter(|_| missing.is_none());
            let mut leading: Option<tokio::sync::MutexGuard<'_, Option<OnceDone>>> = None;
            let mut followed = false;
            let result = loop {
                attempt += 1;
                if attempt > 1 {
                    sh.system(i, name, &format!("Attempt {attempt} of {tries}."));
                }
                sh.update(self, |r| r.steps[i].attempts = attempt);
                // Only what the last attempt set counts.
                {
                    let mut sink = sh.sink.lock().unwrap();
                    sink.clear_outputs(i);
                    if !step.capture.is_empty() {
                        sink.capturing.insert(i, Captured::default());
                    }
                    sink.begin_step(i, step.output.as_ref());
                }
                if let Some(msg) = &missing {
                    if let Some(m) = meet {
                        m.wont_come(number - 1, h);
                    }
                    break JobEnd::not_run(msg.clone());
                }
                let result = if let Some(end) = &step.end {
                    let message = template::expand_plain(&end.message, &template_values);
                    end_message = Some(message.clone());
                    match end.status {
                        EndStatus::Succeeded => JobEnd { end: End::Exited, exit_code: Some(0), error: None },
                        EndStatus::Failed => JobEnd::not_run(message),
                    }
                } else if let Some(approval) = &step.approval {
                    self.approval_step(sh, i, number - 1, &step.name, name, approval, &template_values, &mut cancel_rx).await
                } else if let Some(refresh) = &step.refresh {
                    self.refresh_step(sh, i, number - 1, attempt, name, refresh, timeout, &mut cancel_rx).await
                } else if let Some(http) = &step.http {
                    let (end, json) = self.http_step(sh, i, name, http, &template_values, timeout, &mut cancel_rx).await;
                    answer = json;
                    end
                } else if let Some(plugin) = &step.plugin {
                    let hosts = if once.is_some() { sh.hosts.iter().collect() } else { vec![host] };
                    let p = PluginRun { number, attempt, host, hosts, home: &plugin_home, step: &step, plugin, values: &template_values, timeout };
                    if let Some(cell) = once.filter(|_| attempt == 1) {
                        match self.once_step(sh, cell, i, name, &mut cancel_rx).await {
                            Some(Once::Lead(guard)) => {
                                leading = Some(guard);
                                self.plugin_step(sh, i, p, &mut cancel_rx).await.0
                            }
                            Some(Once::Follow(end)) => {
                                followed = true;
                                end
                            }
                            None => {
                                followed = true;
                                JobEnd { end: End::Cancelled, exit_code: None, error: None }
                            }
                        }
                    } else if once.is_some() {
                        // The host that runs it for the run tries again.
                        self.plugin_step(sh, i, p, &mut cancel_rx).await.0
                    } else {
                        // The first attempt of a step that runs once for a group is made
                        // with the group; a retry is for this host alone.
                        match meet.and_then(|m| m.points.get(&(number - 1))).filter(|_| attempt == 1) {
                            Some(point) => self.group_step(sh, meet.expect("has a point"), point, h, i, p, &mut cancel_rx).await,
                            None => {
                                let (end, marks) = self.plugin_step(sh, i, p, &mut cancel_rx).await;
                                host_end(&end, marks.get(&host.id))
                            }
                        }
                    }
                } else if let Some(call) = &step.call {
                    let parent = sh.run.lock().unwrap().clone();
                    match self.start_call(&parent, i, host, call, &template_values) {
                        Ok((child, child_live)) => {
                            sh.system(i, name, &format!("Running \"{}\" as run #{} on {}.", child.runbook_name, run_number(&child.id), name));
                            sh.update(self, |r| r.steps[i].child_run_id = Some(child.id.clone()));
                            let end = self.wait_child(&child.id, timeout, &mut cancel_rx).await;
                            // What the called run's steps handed on comes back as this step's outputs.
                            let outputs = std::mem::take(&mut *child_live.outputs.lock().unwrap());
                            let mut sink = sh.sink.lock().unwrap();
                            for (key, (value, shown)) in &outputs {
                                sink.set_output(i, name, key, value, shown);
                            }
                            end
                        }
                        Err(msg) => JobEnd::not_run(msg),
                    }
                } else {
                    match &prepared {
                        Err(msg) => JobEnd::not_run(msg.clone()),
                        Ok((command, step_env)) if local => {
                            let mut full_env = base_env(&workdir, &run_id, number);
                            full_env.extend(step_env.iter().cloned());
                            run_command(command, &workdir, &full_env, timeout, &mut cancel_rx, Some(&self.isolation), |stream, line| sh.sink.lock().unwrap().push(i, name, stream, &line)).await
                        }
                        Ok((command, step_env)) if ssh.is_some() => {
                            let (target, credential, keys, via) = ssh.as_ref().expect("checked");
                            let script = crate::ssh::remote_script(&crate::ssh::Step {
                                run_id: &run_id,
                                number,
                                command,
                                env: step_env,
                                last: last_on_host,
                                keep_on_failure: attempt < tries || more_after_failure,
                            });
                            let (end, contact) = crate::ssh::run_step(&self.ssh, &self.work_root, &host.id, target, keys, credential, via.as_ref(), &script, timeout, &mut cancel_rx, |stream, line| {
                                sh.sink.lock().unwrap().push(i, name, stream, &line)
                            })
                            .await;
                            if contact == crate::ssh::Contact::KeyChanged {
                                key_changed = true;
                                self.metrics.ssh_key_changed();
                            }
                            self.ssh_contact(sh, host, &contact, keys);
                            if key_changed {
                                JobEnd::not_run(format!(
                                    "{name}'s SSH host key is no longer the one pinned for it ({}). Nothing was sent to it. If the change is expected, an Admin can accept the new key on the Hosts page.",
                                    keys.iter().filter_map(|k| crate::model::fingerprint(k)).collect::<Vec<_>>().join(", ")
                                ))
                            } else {
                                end
                            }
                        }
                        Ok((command, step_env)) => {
                            let job = Job {
                                id: uuid::Uuid::now_v7().to_string(),
                                run_id: run_id.clone(),
                                step: number,
                                command: command.clone(),
                                env: step_env.clone(),
                                timeout_seconds: timeout.as_secs(),
                                last: last_on_host,
                                keep_on_failure: attempt < tries || more_after_failure,
                                stdin: None,
                                raw: false,
                            };
                            self.run_remote(&host.id, name, job, timeout, &mut cancel_rx, &sh.sink, i).await
                        }
                    }
                };
                let succeeded = result.end == End::Exited && result.exit_code == Some(0);
                // Trying again can't help while the host key doesn't match, and a host that
                // took another's result doesn't try on its own.
                if succeeded || result.end == End::Cancelled || attempt >= tries || key_changed || followed {
                    break result;
                }
                sh.system(i, name, &failure_message(&result, timeout));
                let delay = Duration::from_secs(step.retry_delay_seconds);
                if !delay.is_zero() {
                    sh.system(i, name, &format!("Trying again in {}.", human_duration(step.retry_delay_seconds)));
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = wait_cancel(&mut cancel_rx) => break JobEnd { end: End::Cancelled, exit_code: None, error: None },
                    }
                }
            };

            let (over_limit, outputs, shared_values) = {
                let mut sink = sh.sink.lock().unwrap();
                sink.end_step(i);
                // What the step's captures find in what it printed.
                if let Some(captured) = sink.capturing.remove(&i).filter(|_| !matches!(result.end, End::NotRun | End::Cancelled)) {
                    if captured.cut {
                        sink.quiet_system(i, name, &format!("The step printed more than {} MB; its captures look at the first {} MB.", MAX_CAPTURED_OUTPUT >> 20, MAX_CAPTURED_OUTPUT >> 20));
                    }
                    for capture in &step.capture {
                        match capture.take(&captured.all, &captured.out) {
                            Ok(value) if capture.shared => sink.set_shared(i, name, &capture.name, &value, &value),
                            Ok(value) => sink.set_output(i, name, &capture.name, &value, &value),
                            Err(why) => sink.quiet_system(i, name, &format!("Nothing captured for {}: {why}.", capture.name)),
                        }
                    }
                }
                (sink.limit_hit, sink.take_outputs(i), sink.shared.iter().map(|(k, (_, shown))| (k.clone(), shown.clone())).collect::<BTreeMap<String, String>>())
            };
            // The hosts that reach a step that runs once for the run after this one take this.
            if let Some(mut done) = leading.take() {
                let version = sh.run.lock().unwrap().steps[i].plugin_version.clone();
                *done = Some(OnceDone { end: result.clone(), outputs: outputs.clone(), host: name.to_string(), version });
            }
            // Later steps on this host read them as `{{ steps.<id>.outputs.<name> }}`.
            if !step.id.is_empty() {
                let prefix = format!("steps.{}.outputs.", step.id);
                template_values.retain(|k, _| !k.starts_with(&prefix));
                template_values.extend(outputs.iter().map(|(k, (value, _))| (format!("{prefix}{k}"), value.clone())));
                match answer.take() {
                    Some(json) => answers.insert(step.id.clone(), json),
                    None => answers.remove(&step.id),
                };
            }
            let shown: BTreeMap<String, String> = outputs.iter().map(|(k, (_, shown))| (k.clone(), shown.clone())).collect();
            handed_on.extend(outputs);
            // Stopped because the run passed its own limit, not by a person.
            let past_limit = result.end == End::Cancelled && !over_limit && sh.timed_out.load(Ordering::SeqCst);
            let status = match result.end {
                End::Exited if result.exit_code == Some(0) => Status::Succeeded,
                End::Cancelled if !over_limit && !past_limit => Status::Cancelled,
                _ => Status::Failed,
            };
            // Later steps on this host can ask how this one ended.
            if !step.id.is_empty() {
                let word = match status {
                    Status::Succeeded => "succeeded",
                    Status::Cancelled => "cancelled",
                    _ => "failed",
                };
                template_values.insert(format!("steps.{}.status", step.id), word.into());
            }
            // A step that ends the run got as far as ending it.
            let ending = step.end.as_ref().filter(|_| missing.is_none());
            let said = end_message.take().filter(|m| ending.is_some() && !m.is_empty()).map(|m| sh.sink.lock().unwrap().mask(&m));
            sh.update(self, |r| {
                let s = &mut r.steps[i];
                s.finished_at = Some(now_ms());
                // An HTTP step has a status, not an exit code, and a step that ends the run neither.
                s.exit_code = if step.http.is_some() || step.end.is_some() || step.refresh.is_some() { None } else { result.exit_code };
                s.status = status;
                s.outputs = shown;
                s.message = said.clone();
                if r.shared != shared_values {
                    r.shared = shared_values;
                }
            });
            if let Some(end) = ending {
                let failed = end.status == EndStatus::Failed;
                let word = if failed { "failed" } else { "succeeded" };
                {
                    let mut sink = sh.sink.lock().unwrap();
                    if let Some(text) = &said {
                        sink.system(i, name, text);
                    }
                    match end.scope {
                        EndScope::Host => sink.system(i, name, &format!("{name} ends here as {word}; its remaining steps are skipped.")),
                        EndScope::Run => sink.system(i, name, &format!("The run ends here as {word}; steps already going finish, and nothing more starts.")),
                    }
                }
                host_done = true;
                host_failed |= failed;
                if end.scope == EndScope::Run {
                    {
                        let mut s = sh.state.lock().unwrap();
                        s.failed |= failed;
                        s.halt.get_or_insert(Halt::Ended);
                    }
                    sh.update(self, |r| {
                        if r.ended.is_none() {
                            r.ended = Some(Ended { step: step.name.clone(), host: name.to_string(), status: end.status, message: said.clone().unwrap_or_default() });
                        }
                    });
                }
                continue;
            }
            if status == Status::Succeeded {
                continue;
            }
            if over_limit {
                sh.system(i, name, &format!("The run reached its output limit of {limit_lines} lines and was stopped."));
                let mut s = sh.state.lock().unwrap();
                s.failed = true;
                s.halt.get_or_insert(Halt::Failed);
            } else if past_limit {
                sh.system(i, name, &format!("The run took longer than its limit of {} and was stopped.", human_duration(sh.run_limit.unwrap_or_default())));
                sh.stopped();
            } else if result.end == End::Cancelled {
                sh.system(i, name, "Run cancelled.");
                sh.state.lock().unwrap().halt.get_or_insert(Halt::Cancelled);
            } else {
                sh.system(i, name, &failure_message(&result, timeout));
                if step.continue_on_error {
                    sh.system(i, name, "This step continues on error, so the run goes on.");
                } else {
                    host_failed = true;
                    if finish_anyway && step.approval.is_none() {
                        sh.system(i, name, "The remaining steps on this host still run; the run will end as failed.");
                    } else {
                        host_done = true;
                    }
                }
            }
        }
        let mut carried = HostRun { env, template_values, answers, handed_on, failed: host_failed, done: host_done, ready, ssh, files_here, counted, cleaned };
        // Done with its last step, or with all it will do: its work folders go now.
        if carried.done || range.end == all.end {
            self.clean_up(sh, h, &run_id, &mut carried).await;
        }
        let newly_failed = carried.failed && !carried.counted;
        carried.counted |= carried.failed;
        *slot.lock().unwrap() = Some(carried);
        if newly_failed {
            let stop = sh.stop_on_host_failure;
            {
                let mut s = sh.state.lock().unwrap();
                s.failed = true;
                if stop {
                    s.stop_new_hosts = true;
                }
            }
            let waiting = sh.run.lock().unwrap().steps.iter().any(|s| s.status == Status::Pending);
            if stop && waiting {
                sh.system(range.end - 1, name, &format!("{name} failed, so hosts that haven't started are skipped."));
            }
        }
    }

    /// Once a host is done with the run: its work folders go, on this server and, with
    /// the run's files, on the host (a cancel or a skipped step would leave them), and a
    /// called run's outputs go back to the step that called it.
    async fn clean_up(&self, sh: &Shared<'_>, h: usize, run_id: &str, c: &mut HostRun) {
        if c.cleaned {
            return;
        }
        c.cleaned = true;
        let host = &sh.hosts[h];
        let local = host.id == LOCAL_HOST_ID;
        let workdir = self.work_root.join(run_id);
        let plugin_home = if local { workdir.clone() } else { self.work_root.join(format!("{run_id}.{h}")) };
        if local {
            let _ = std::fs::remove_dir_all(&workdir);
        } else if plugin_home.exists() {
            let _ = std::fs::remove_dir_all(&plugin_home);
        }
        if c.files_here && !local {
            self.remove_work_folder(run_id, host, c.ssh.as_ref()).await;
        }
        // A called run has one host: what it set goes back to the calling step.
        if sh.live.called {
            *sh.live.outputs.lock().unwrap() = std::mem::take(&mut c.handed_on);
        }
    }
}

/// A run's steps in the order they go. A step that runs once for the whole run waits
/// until every host has got there, so it splits the others: the steps before it go host
/// by host as the rollout says, then it runs once, then the steps after it go host by
/// host again.
#[derive(Debug, PartialEq)]
enum Part {
    /// Steps each host takes, by their places among a host's steps.
    Hosts(std::ops::Range<usize>),
    /// A step that runs once for the whole run, by its place.
    Once(usize),
}

/// The parts of a run whose hosts have `per_host` steps each, of which those at `once`
/// run once for the whole run.
fn parts(per_host: usize, once: &[usize]) -> Vec<Part> {
    let mut once = once.to_vec();
    once.sort_unstable();
    let mut parts = Vec::new();
    let mut start = 0;
    for k in once.into_iter().filter(|k| *k < per_host) {
        if k > start {
            parts.push(Part::Hosts(start..k));
        }
        parts.push(Part::Once(k));
        start = k + 1;
    }
    if start < per_host {
        parts.push(Part::Hosts(start..per_host));
    }
    parts
}

/// What a host carries from one part of its run to the next.
struct HostRun {
    env: Vec<(String, String)>,
    template_values: BTreeMap<String, String>,
    /// The JSON answers of this host's HTTP steps, by step id, for `json.<path>` outputs.
    answers: BTreeMap<String, serde_json::Value>,
    /// Every output set on this host, later steps winning: what a call step's caller gets.
    handed_on: BTreeMap<String, (String, String)>,
    /// A step failed that doesn't continue on error: this host fails.
    failed: bool,
    /// This host's later steps are skipped.
    done: bool,
    /// Its work folder, SSH credential and the run's files are in place: done before the
    /// first step it takes itself.
    ready: bool,
    /// A host without the agent: its credential, and the host keys to trust.
    ssh: Option<SshReady>,
    /// The run's files were put on it.
    files_here: bool,
    /// Its failure was counted for the run.
    counted: bool,
    /// Its work folders are gone.
    cleaned: bool,
}

/// What every host of a run shares while it runs. Locks are held only briefly and
/// never across an await.
struct Shared<'a> {
    run: Mutex<Run>,
    sink: Mutex<Sink<'a>>,
    state: Mutex<RunState>,
    live: &'a Live,
    values: &'a RunValues,
    hosts: &'a [RunHost],
    per_host: usize,
    stop_on_host_failure: bool,
    /// The run's concurrency slot, given back while it waits for approval.
    permit: Mutex<Option<tokio::sync::OwnedSemaphorePermit>>,
    /// The run's notification rules.
    rules: &'a [crate::model::Notification],
    /// Set when the run passed its own limit and is being stopped for it.
    timed_out: Arc<AtomicBool>,
    /// That limit, in seconds.
    run_limit: Option<u64>,
    /// Other runbooks' states that conditions asked for, kept for a few seconds.
    states: Mutex<HashMap<String, (Instant, String)>>,
    /// How each refresh step went, by its place among a host's steps: it is done once
    /// for the run, and every host's step reports the same.
    refreshed: tokio::sync::Mutex<HashMap<usize, Result<Vec<String>, String>>>,
    /// The plugin steps that run once for the whole run, by their place among a host's
    /// steps: empty until the host that runs one is done with it, held by that host while
    /// it runs it.
    once: HashMap<usize, tokio::sync::Mutex<Option<OnceDone>>>,
}

/// How a step that runs once for the whole run ended, for the hosts that reach it after.
#[derive(Clone)]
struct OnceDone {
    end: JobEnd,
    outputs: BTreeMap<String, (String, String)>,
    /// The host that ran it, and the plugin's version it ran.
    host: String,
    version: Option<String>,
}

/// What a host does at a step that runs once for the whole run.
enum Once<'s> {
    /// Run it, for every host, holding the step until it's done.
    Lead(tokio::sync::MutexGuard<'s, Option<OnceDone>>),
    /// Take how it went for the host that ran it.
    Follow(JobEnd),
}

/// A background task that ends with whatever holds this.
struct StopOnDrop(tokio::task::JoinHandle<()>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Default)]
struct RunState {
    /// A host failed: the run ends as failed.
    failed: bool,
    /// Cancelled, or stopped by the output limit: nothing more runs.
    halt: Option<Halt>,
    /// A host failed and the rollout stops on host failure: no new host starts.
    stop_new_hosts: bool,
}

impl Shared<'_> {
    fn may_start_hosts(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.halt.is_none() && !s.stop_new_hosts
    }

    fn system(&self, step: usize, host: &str, text: &str) {
        self.sink.lock().unwrap().system(step, host, text);
    }

    /// The run was told to stop: nothing more starts. Stopped by a person it ends as
    /// cancelled; stopped for passing its own limit, as failed.
    fn stopped(&self) {
        let mut s = self.state.lock().unwrap();
        if self.timed_out.load(Ordering::SeqCst) {
            s.failed = true;
            s.halt.get_or_insert(Halt::Failed);
        } else {
            s.halt.get_or_insert(Halt::Cancelled);
        }
    }

    /// Change the run, then save and broadcast it.
    fn update(&self, ex: &Executor, change: impl FnOnce(&mut Run)) {
        let count = self.sink.lock().unwrap().count;
        let mut run = self.run.lock().unwrap();
        change(&mut run);
        run.log_lines = count;
        ex.publish(self.live, &run);
    }
}

impl Executor {
    /// For a host reached over SSH: its credential from the vault (hidden in output from
    /// now on) and the host keys to trust, pinned on first contact.
    async fn prepare_ssh(&self, sh: &Shared<'_>, step: usize, host: &RunHost, target: &crate::model::SshTarget) -> Result<(String, Vec<String>, Option<crate::ssh::Via>), String> {
        let ws = sh.run.lock().unwrap().workspace.clone();
        let credential = crate::secret_refs::value(&self.store, &self.vault, &ws, &target.secret)
            .map_err(|e| format!("Could not reach {} over SSH: {e} (its inventory source's SSH secret).", host.name))?;
        sh.sink.lock().unwrap().add_mask(&credential);
        // The jump host first, when the host is behind one: its key, and the keys to trust for it.
        let via = crate::ssh::via(&self.ssh, &self.store, &self.vault, &ws, target).await.map_err(|e| format!("Could not reach {} over SSH ({}): {e}.", host.name, target.label()))?;
        if let Some(v) = &via {
            sh.sink.lock().unwrap().add_mask(&v.credential);
        }
        match crate::ssh::trusted_keys(&self.ssh, &self.store, &self.work_root, &host.id, target, via.as_ref()).await {
            Ok((keys, pinned)) => {
                if let Some(fps) = pinned {
                    sh.system(step, &host.name, &format!("Pinned {}'s SSH host key on first contact: {}.", host.name, fps.join(", ")));
                    crate::audit::record_in(
                        &self.store,
                        &crate::audit::By::system("SSH"),
                        Some(&ws),
                        "host.ssh_key_pin",
                        Some(crate::model::AuditTarget::new("host", &host.id, &host.name)),
                        Some(fps.join(", ")),
                    );
                }
                Ok((credential, keys, via))
            }
            Err(e) => {
                let _ = self.store.update_ssh_host(&host.id, |s| s.last_error = Some(e.clone()));
                Err(format!("Could not reach {} over SSH ({}): {e}.", host.name, target.label()))
            }
        }
    }

    /// Put the run's files in `host`'s work folder for the run, and say where each is
    /// there, in the order of the run's files. On the server that is a copy; on a host
    /// with the agent, a step of ours that writes what it is given; over SSH, a call
    /// that does the same. The folder is the one the host's steps run in.
    async fn deliver_files(&self, sh: &Shared<'_>, run_id: &str, host: &RunHost, workdir: &std::path::Path, ssh: Option<&SshReady>, cancel_rx: &mut watch::Receiver<bool>) -> Result<Vec<String>, String> {
        const WAIT: Duration = Duration::from_secs(300);
        let name = &host.name;
        let mut paths = Vec::new();
        for file in &sh.values.files {
            let bytes = std::fs::read(self.uploads.path(&file.upload)).map_err(|e| format!("The file {} is no longer on the OpSkills server ({e}), so it couldn't be put on {name}.", file.name))?;
            // Both parts are plain names: the input's, and the file's made safe for a host.
            let folder = format!(".opskills-files/{}", file.input);
            let rel = format!("{folder}/{}", crate::uploads::host_name(&file.name));
            let failed = |why: String| format!("The file {} couldn't be put on {name}: {why}", file.name);
            let path = if host.id == LOCAL_HOST_ID {
                use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
                let put = || -> std::io::Result<()> {
                    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(workdir.join(&folder))?;
                    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(workdir.join(&rel))?;
                    std::io::Write::write_all(&mut f, &bytes)
                };
                put().map_err(|e| failed(format!("{e}.")))?;
                workdir.join(&rel).display().to_string()
            } else if let Some((target, credential, keys, via)) = ssh {
                // The same folder the steps' script makes, as the same user.
                let folder_of_run = format!("\"${{HOME:-/tmp}}/.opskills/work/{}\"", run_id.replace(|c: char| !(c.is_ascii_alphanumeric() || c == '-'), ""));
                let command = format!("umask 077; w={folder_of_run}; mkdir -p \"$w/{folder}\" && cat > \"$w/{rel}\" && printf '%s' \"$w/{rel}\"");
                let (result, contact) = crate::ssh::call(&self.ssh, &self.work_root, &host.id, target, keys, credential, via.as_ref(), &command, bytes, WAIT, cancel_rx, 8192).await;
                self.ssh_contact(sh, host, &contact, keys);
                match result {
                    Ok((0, out)) => String::from_utf8_lossy(&out.stdout).trim().to_string(),
                    Ok((code, out)) => return Err(failed(format!("the host answered with exit code {code}: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("").trim()))),
                    Err(why) => return Err(failed(format!("it {why}"))),
                }
            } else {
                // A step of ours with the file as its input, in the run's own folder there.
                let agent = self.store.stored_host(&host.id).ok().flatten().map(|h| h.host.agent_version).unwrap_or_default();
                if crate::model::parse_version(&agent).is_none_or(|v| v < crate::hub::PLUGINS_SINCE) {
                    let (a, b, c) = crate::hub::PLUGINS_SINCE;
                    return Err(failed(format!("the agent there is version {agent}, and a file for a run needs {a}.{b}.{c} or later. Upgrade the opskills-agent package on that host.")));
                }
                if bytes.len() > crate::hub::OLD_AGENT_INPUT && crate::model::parse_version(&agent).is_none_or(|v| v < crate::hub::LARGE_JOBS_SINCE) {
                    let (a, b, c) = crate::hub::LARGE_JOBS_SINCE;
                    return Err(failed(format!("the agent there is version {agent}, which takes files up to 7 MB; a larger one needs {a}.{b}.{c} or later. Upgrade the opskills-agent package on that host.")));
                }
                let job = Job {
                    id: uuid::Uuid::now_v7().to_string(),
                    run_id: run_id.to_string(),
                    step: 0,
                    command: format!("umask 077; mkdir -p '{folder}' && cat > '{rel}' && pwd"),
                    env: vec![],
                    timeout_seconds: WAIT.as_secs(),
                    last: false,
                    keep_on_failure: true,
                    stdin: Some(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes)),
                    raw: false,
                };
                let mut said: Vec<(&'static str, String)> = Vec::new();
                let end = self.follow_job(&host.id, job, WAIT, cancel_rx, |stream, line| said.push((stream, line))).await;
                let folder_there = said.iter().rev().find(|(stream, line)| *stream == "stdout" && line.starts_with('/')).map(|(_, line)| line.trim_end_matches('/').to_string());
                match (end.end, end.exit_code, folder_there) {
                    (End::Exited, Some(0), Some(there)) => format!("{there}/{rel}"),
                    (End::Cancelled, ..) => return Err(failed("the run was cancelled.".into())),
                    _ => {
                        let why = end.error.or_else(|| said.iter().rev().find(|(stream, _)| *stream == "stderr").map(|(_, l)| l.clone())).unwrap_or_else(|| "the host didn't take it.".into());
                        return Err(failed(why));
                    }
                }
            };
            if path.is_empty() {
                return Err(failed("the host didn't say where it put it.".into()));
            }
            paths.push(path);
        }
        Ok(paths)
    }

    /// Remove the run's work folder on a host that got files, when the run is done
    /// with the host. It doesn't wait long: a host that is gone keeps its folder.
    async fn remove_work_folder(&self, run_id: &str, host: &RunHost, ssh: Option<&SshReady>) {
        const WAIT: Duration = Duration::from_secs(20);
        let (_keep, mut never) = watch::channel(false);
        let clean = async {
            if let Some((target, credential, keys, via)) = ssh {
                let folder = format!("\"${{HOME:-/tmp}}/.opskills/work/{}\"", run_id.replace(|c: char| !(c.is_ascii_alphanumeric() || c == '-'), ""));
                let _ = crate::ssh::call(&self.ssh, &self.work_root, &host.id, target, keys, credential, via.as_ref(), &format!("rm -rf {folder}"), Vec::new(), WAIT, &mut never, 1024).await;
            } else {
                // The agent removes a run's folder after the step it is told is the last.
                let job = Job { id: uuid::Uuid::now_v7().to_string(), run_id: run_id.to_string(), step: 0, command: "true".into(), env: vec![], timeout_seconds: WAIT.as_secs(), last: true, keep_on_failure: false, stdin: None, raw: false };
                let _ = self.follow_job(&host.id, job, WAIT, &mut never, |_, _| {}).await;
            }
        };
        let _ = tokio::time::timeout(WAIT, clean).await;
    }

    /// Keep how a connection to `host` went, for the Hosts page.
    fn ssh_contact(&self, sh: &Shared<'_>, host: &RunHost, contact: &crate::ssh::Contact, keys: &[String]) {
        let ws = sh.run.lock().unwrap().workspace.clone();
        crate::ssh::record_contact(&self.store, &ws, &host.id, &host.name, contact, keys);
    }

    /// Start the run a call step asks for, on the calling step's host.
    fn start_call(self: &Arc<Self>, parent: &Run, step: usize, host: &RunHost, call: &CallStep, values: &BTreeMap<String, String>) -> Result<(Run, Arc<Live>), String> {
        if parent.depth + 1 > MAX_CALL_DEPTH {
            return Err(format!("Calls can nest at most {MAX_CALL_DEPTH} deep."));
        }
        let rb = self
            .store
            .runbook(&call.runbook)
            .map_err(|e| e.to_string())?
            .filter(|rb| rb.workspace == parent.workspace)
            .ok_or("The called runbook no longer exists. Edit this runbook to call another one.")?;
        let given: serde_json::Map<String, serde_json::Value> =
            call.inputs.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(template::expand_plain(v, values)))).collect();
        if !rb.enabled {
            return Err(format!("Could not start \"{}\": it is turned off.", rb.name));
        }
        let run_values = self.prepare(&rb, &given).map_err(|e| format!("Could not start \"{}\": {e}", rb.name))?;
        let child = Run::called(&rb, parent, step, host.clone(), &run_values.inputs);
        // A called run is part of its caller: "one run at a time" doesn't apply to it.
        match self.start_live(child, run_values, false).map_err(|e| e.to_string())? {
            (Started::Run(run), Some(live)) => Ok((*run, live)),
            _ => Err(format!("Could not start \"{}\".", rb.name)),
        }
    }

    /// The steps among a host's `steps` that a plugin runs once for a group of hosts, by
    /// their place among them. A plugin that isn't there counts for nothing here: its step
    /// says so when a host reaches it.
    /// Whether `condition` holds on this host now, and the value it looked at.
    fn condition_holds(&self, sh: &Shared<'_>, run_id: &str, condition: &Condition, values: &mut BTreeMap<String, String>, answers: &BTreeMap<String, serde_json::Value>) -> Result<(bool, String), String> {
        let mut fill = |text: &str| {
            json_answers(text, values, answers);
            template::expand_for_condition(text, values)
        };
        let left = match &condition.runbook {
            Some(slug) => self.runbook_state(sh, run_id, slug)?,
            None => fill(condition.value.as_deref().unwrap_or_default()),
        };
        let right = fill(&condition.to);
        condition.holds(&left, &right).map(|holds| (holds, left))
    }

    /// The state of the runbook with `slug` in the run's workspace, for a condition:
    /// `running` while another run of it is going, otherwise how its last run ended, or
    /// `never`. Asked for at most every few seconds in one run.
    fn runbook_state(&self, sh: &Shared<'_>, run_id: &str, slug: &str) -> Result<String, String> {
        if let Some((at, state)) = sh.states.lock().unwrap().get(slug)
            && at.elapsed() < Duration::from_secs(5)
        {
            return Ok(state.clone());
        }
        let workspace = sh.run.lock().unwrap().workspace.clone();
        let failed = |e: anyhow::Error| format!("the runbook {slug} couldn't be looked up: {e}");
        let runbook = self
            .store
            .runbooks()
            .map_err(failed)?
            .into_iter()
            .find(|r| r.workspace == workspace && r.slug == slug)
            .ok_or_else(|| format!("this workspace has no runbook with the slug {slug}."))?;
        let going = self.live.lock().unwrap().iter().any(|(id, live)| live.runbook_id == runbook.id && id != run_id);
        let state = if going {
            "running"
        } else {
            match self.store.runs_matching(&workspace, None, 1, |r| r.runbook_id == runbook.id && r.id != run_id && r.finished_at.is_some()).map_err(failed)?.first().map(|r| r.status) {
                Some(Status::Succeeded) => "succeeded",
                Some(Status::Cancelled) => "cancelled",
                Some(_) => "failed",
                None => "never",
            }
        };
        sh.states.lock().unwrap().insert(slug.to_string(), (Instant::now(), state.to_string()));
        Ok(state.to_string())
    }

    /// The places among a host's steps of the plugin steps that run with `scope`.
    fn steps_with_scope(&self, steps: &[StepResult], scope: crate::model::StepScope) -> Vec<usize> {
        if !steps.iter().any(|s| s.plugin.is_some()) {
            return vec![];
        }
        let installed = crate::plugins::installed_in(&self.store, &self.plugin_dirs).unwrap_or_default();
        steps
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.plugin.as_ref().is_some_and(|p| installed.iter().find(|i| i.manifest.name == p.name).and_then(|i| i.manifest.step(&p.step)).is_some_and(|item| item.scope == scope))
            })
            .map(|(k, _)| k)
            .collect()
    }

    /// A plugin's step that runs once for the whole run, at host `name`, once every host
    /// has got there: the first one to come runs it, holding the step; the others take its
    /// result and outputs (or wait for it, if it is still running). None when the run is
    /// stopped while waiting.
    async fn once_step<'s>(&self, sh: &Shared<'_>, cell: &'s tokio::sync::Mutex<Option<OnceDone>>, i: usize, name: &str, cancel_rx: &mut watch::Receiver<bool>) -> Option<Once<'s>> {
        let guard = match cell.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                sh.sink.lock().unwrap().note(i, name, "This step runs once for the whole run, and another host is running it: waiting for it.");
                tokio::select! {
                    guard = cell.lock() => guard,
                    _ = wait_cancel(cancel_rx) => return None,
                }
            }
        };
        let Some(done) = guard.as_ref().cloned() else {
            if sh.hosts.len() > 1 {
                sh.sink.lock().unwrap().note(i, name, "This step runs once for the whole run: here, for every host. The others take how it goes.");
            }
            return Some(Once::Lead(guard));
        };
        drop(guard);
        sh.update(self, |r| r.steps[i].plugin_version = done.version.clone());
        let mut sink = sh.sink.lock().unwrap();
        sink.note(i, name, &format!("This step runs once for the whole run, and ran on {}: its output is there.", done.host));
        for (key, (value, shown)) in &done.outputs {
            sink.set_output(i, name, key, value, shown);
        }
        Some(Once::Follow(done.end))
    }

    /// A plugin's step that runs once for a group of hosts. Each host of the group waits
    /// here until every one of them has come, or won't; then one of them runs the step
    /// for all, and each gets its own result.
    #[allow(clippy::too_many_arguments)]
    async fn group_step(&self, sh: &Shared<'_>, meet: &Meet, point: &Point, h: usize, i: usize, p: PluginRun<'_>, cancel_rx: &mut watch::Receiver<bool>) -> JobEnd {
        let name = sh.hosts[h].name.as_str();
        let mut changed = point.changed.subscribe();
        point.state.lock().unwrap().arrived.push(h);
        point.changed.send_modify(|n| *n += 1);
        let mut said = false;
        loop {
            enum Next {
                Lead(Vec<usize>),
                Done(JobEnd),
                Wait,
            }
            let next = {
                let mut st = point.state.lock().unwrap();
                if let Some(results) = &st.results {
                    Next::Done(results.get(&h).cloned().unwrap_or_else(|| JobEnd::not_run("The step ran without this host.")))
                } else if !st.started && st.arrived.len() + st.gone.len() >= meet.hosts.len() {
                    st.started = true;
                    Next::Lead(st.arrived.clone())
                } else {
                    Next::Wait
                }
            };
            match next {
                Next::Done(end) => return end,
                Next::Lead(mut members) => {
                    members.sort_unstable();
                    let hosts: Vec<&RunHost> = members.iter().map(|&m| &sh.hosts[m]).collect();
                    // The output goes under the group's first host, whichever host runs it.
                    let place = |m: usize| m * sh.per_host + (p.number - 1);
                    let first = &sh.hosts[members[0]];
                    if members.len() > 1 {
                        let names: Vec<&str> = hosts.iter().map(|x| x.name.as_str()).collect();
                        sh.system(place(members[0]), &first.name, &format!("Running once for {}. The output is here, under {}.", names.join(", "), first.name));
                        for &m in &members[1..] {
                            sh.system(place(m), &sh.hosts[m].name, &format!("Runs together with {}: the output is under {}.", first.name, first.name));
                        }
                    }
                    // It works in the first host's folder, which that host removes when it is done.
                    let run_id = sh.run.lock().unwrap().id.clone();
                    let home = if first.id == LOCAL_HOST_ID { self.work_root.join(&run_id) } else { self.work_root.join(format!("{run_id}.{}", members[0])) };
                    // Stopped while the group gathered: nothing runs.
                    let (end, marks) = if sh.state.lock().unwrap().halt.is_some() {
                        (JobEnd { end: End::Cancelled, exit_code: None, error: None }, HashMap::new())
                    } else {
                        self.plugin_step(sh, place(members[0]), PluginRun { host: first, hosts, home: &home, ..p }, cancel_rx).await
                    };
                    sh.update(self, |r| {
                        let version = r.steps[place(members[0])].plugin_version.clone();
                        for &m in &members[1..] {
                            r.steps[place(m)].plugin_version = version.clone();
                        }
                    });
                    // It ran for each of them: each has its outputs.
                    {
                        let mut sink = sh.sink.lock().unwrap();
                        if let Some(outputs) = sink.outputs.get(&place(members[0])).cloned() {
                            for &m in &members[1..] {
                                sink.outputs.insert(place(m), outputs.clone());
                            }
                        }
                    }
                    let results: HashMap<usize, JobEnd> = members.iter().map(|&m| (m, host_end(&end, marks.get(&sh.hosts[m].id)))).collect();
                    let mine = results[&h].clone();
                    point.state.lock().unwrap().results = Some(results);
                    point.changed.send_modify(|n| *n += 1);
                    return mine;
                }
                Next::Wait => {
                    if !said {
                        said = true;
                        sh.system(i, name, "Waiting for the other hosts of this group to reach this step.");
                    }
                    tokio::select! {
                        _ = changed.changed() => {}
                        _ = wait_cancel(cancel_rx) => {
                            // Before it started this host steps out; once it runs, the
                            // host that runs it stops it and everyone gets that result.
                            let stepped_out = {
                                let mut st = point.state.lock().unwrap();
                                if !st.started {
                                    st.arrived.retain(|x| *x != h);
                                    st.gone.push(h);
                                }
                                !st.started
                            };
                            if stepped_out {
                                point.changed.send_modify(|n| *n += 1);
                                return JobEnd { end: End::Cancelled, exit_code: None, error: None };
                            }
                            let _ = changed.changed().await;
                        }
                    }
                }
            }
        }
    }

    /// A step a plugin provides: the plugin's program runs on this server, once for the
    /// hosts the step runs for (one, or a group). It gets its settings as
    /// `OPSKILLS_CONFIG_<KEY>` variables and, on its input, a JSON document with the run,
    /// the step, the hosts and the same settings. Its output is the step's output,
    /// `::output` lines included, and its exit code decides how the step ends; with
    /// `::host <id> ok` and `::host <id> failed <why>` lines it says how single hosts
    /// fared, which come back by host id.
    async fn plugin_step(&self, sh: &Shared<'_>, i: usize, p: PluginRun<'_>, cancel_rx: &mut watch::Receiver<bool>) -> (JobEnd, HashMap<String, HostMark>) {
        let mut marks: HashMap<String, HostMark> = HashMap::new();
        let end = self.plugin_process(sh, i, p, cancel_rx, &mut marks).await;
        (end, marks)
    }

    async fn plugin_process(&self, sh: &Shared<'_>, i: usize, p: PluginRun<'_>, cancel_rx: &mut watch::Receiver<bool>, marks: &mut HashMap<String, HostMark>) -> JobEnd {
        let PluginRun { number, attempt, host, hosts, home, step, plugin, values, timeout } = p;
        let name = host.name.as_str();
        let installed = match crate::plugins::installed_in(&self.store, &self.plugin_dirs) {
            Ok(all) => all.into_iter().find(|p| p.manifest.name == plugin.name),
            Err(e) => return JobEnd::not_run(format!("Could not read the installed plugins: {e}")),
        };
        let Some(installed) = installed else {
            return JobEnd::not_run(format!("The plugin {} isn't installed. A server admin can install it in Settings > Plugins.", plugin.name));
        };
        let manifest = &installed.manifest;
        let Some(item) = manifest.step(&plugin.step) else {
            return JobEnd::not_run(format!("{} {} has no step called {}. Edit this step.", manifest.title, manifest.version, plugin.step));
        };
        // A step for a group or for the run has its hosts in the document, not in the environment.
        let grouped = item.scope.shared();
        // The plugin may have been updated since the runbook was saved.
        let mut settings = plugin.settings.clone();
        if let Err(why) = item.check_settings(&manifest.title, &mut settings, true) {
            return JobEnd::not_run(format!("{why} Edit this step."));
        }
        // The runbook's secrets, by the variable names its commands know them by.
        let mut values = values.clone();
        // A step for several hosts reads the outputs of the earlier steps that ran once for
        // the whole run as that run left them, also on a host whose condition skipped one.
        if grouped {
            let ids: Vec<String> = sh.run.lock().unwrap().steps[..sh.per_host].iter().map(|s| s.id.clone()).collect();
            for (k, cell) in sh.once.iter().filter(|(k, _)| **k + 1 < number) {
                if let Ok(done) = cell.try_lock()
                    && let (Some(done), Some(id)) = (done.as_ref(), ids.get(*k))
                {
                    let prefix = format!("steps.{id}.outputs.");
                    values.retain(|key, _| !key.starts_with(&prefix));
                    values.extend(done.outputs.iter().map(|(name, (value, _))| (format!("{prefix}{name}"), value.clone())));
                }
            }
        }
        values.extend(sh.values.secrets.iter().map(|(name, value)| (format!("secrets.{name}"), value.clone())));
        let mut filled: BTreeMap<String, String> = BTreeMap::new();
        for s in &item.settings {
            let value = match (s.kind, settings.get(&s.key)) {
                (SettingKind::Secret, Some(reference)) => match sh.values.secret_refs.iter().find(|(r, _)| r == reference) {
                    Some((_, v)) => Some(v.clone()),
                    None => return JobEnd::not_run(format!("{}: the secret {reference} is not one of this runbook's secrets. Add it to the runbook.", s.label)),
                },
                (kind, Some(v)) if crate::model::Provides::takes_references(kind) => Some(template::expand_plain(v, &values)),
                (_, Some(v)) => Some(v.clone()),
                (_, None) => s.default.clone(),
            };
            if let Some(v) = value {
                filled.insert(s.key.clone(), v);
            }
        }
        // The settings of the connection it uses, if the plugin has connections: the one
        // it names, or the plugin's default, as the workspace has it now.
        let workspace = sh.run.lock().unwrap().workspace.clone();
        let (connection, connection_values) = match crate::connections::given(&self.store, &self.vault, &workspace, manifest, plugin.connection.as_deref()) {
            Ok((name, values, hidden)) => {
                let mut sink = sh.sink.lock().unwrap();
                for v in hidden.iter().filter(|v| !v.is_empty()) {
                    sink.add_mask(v);
                }
                (name, values)
            }
            Err(why) => return JobEnd::not_run(why),
        };
        filled.extend(connection_values);
        if let Err(err) = std::fs::create_dir_all(home) {
            return JobEnd::not_run(format!("Could not create the working directory: {err}"));
        }
        let (run_doc, mut env) = {
            let r = sh.run.lock().unwrap();
            let doc = serde_json::json!({ "id": r.id, "workspace": r.workspace, "runbook_id": r.runbook_id, "runbook_name": r.runbook_name, "started_by": r.started_by });
            let mut env: Vec<(String, String)> = Vec::new();
            env.push(("OPSKILLS_RUN_ID".into(), r.id.clone()));
            env.push(("OPSKILLS_WORKSPACE".into(), r.workspace.clone()));
            // A step for a group has its hosts in the document, not in the environment.
            env.extend(sh.values.plain_env(&r, host).into_iter().filter(|(k, _)| !grouped || !k.starts_with("OPSKILLS_HOST_")));
            (doc, env)
        };
        // A plugin that reaches hosts through OpSkills gets a token for them, good while
        // this step runs: for the hosts the step runs for, or for every host of the
        // workspace when the step says so.
        let mut reach: Vec<RunHost> = hosts.iter().map(|h| (*h).clone()).collect();
        let mut _granted = None;
        if item.bridge {
            let (run_id, workspace) = (run_doc["id"].as_str().unwrap_or_default().to_string(), run_doc["workspace"].as_str().unwrap_or_default().to_string());
            if plugin.all_hosts {
                match self.bridge.workspace_hosts(&workspace) {
                    Ok(all) => reach.extend(all.into_iter().filter(|h| !hosts.iter().any(|mine| mine.id == h.id))),
                    Err(e) => return JobEnd::not_run(format!("Could not list the workspace's hosts: {e}")),
                }
            }
            let granted = self.bridge.grant(&run_id, &workspace, reach.clone());
            sh.sink.lock().unwrap().add_mask(&granted.token);
            env.push(("OPSKILLS_BRIDGE_TOKEN".into(), granted.token.clone()));
            _granted = Some(granted);
        }
        env.push(("OPSKILLS_STEP".into(), number.to_string()));
        env.push(("OPSKILLS_STEP_ID".into(), step.id.clone()));
        env.push(("OPSKILLS_ATTEMPT".into(), attempt.to_string()));
        if let Some(name) = &connection {
            env.push(("OPSKILLS_CONNECTION".into(), name.clone()));
        }
        env.extend(filled.iter().map(|(k, v)| (format!("OPSKILLS_CONFIG_{k}"), v.clone())));
        let mut document = serde_json::json!({
            "format": 1,
            "run": run_doc,
            "step": { "id": step.id, "name": step.name, "number": number, "attempt": attempt, "plugin": plugin.name, "provides": plugin.step },
            "hosts": hosts.iter().map(|h| host_document(h)).collect::<Vec<_>>(),
            "settings": filled,
        });
        if let Some(name) = &connection {
            document["connection"] = name.clone().into();
        }
        if item.bridge {
            // Every host its token covers: the step's own, and more when the step says so.
            document["reach"] = reach.iter().map(host_document).collect::<Vec<_>>().into();
        }
        sh.update(self, |r| r.steps[i].plugin_version = Some(manifest.version.clone()));
        sh.system(i, name, &format!("{}: {} ({} {}).", manifest.title, item.title, manifest.name, manifest.version));
        let input = serde_json::to_vec(&document).unwrap_or_default();
        let on_line = |stream: &'static str, line: String| {
            // How one host of a group fared: for OpSkills, not for the output.
            if item.scope == crate::model::StepScope::Group
                && stream == "stdout"
                && let Some(mark) = line.strip_prefix(HOST_MARK).and_then(HostMark::read)
            {
                marks.insert(mark.0, mark.1);
                return;
            }
            sh.sink.lock().unwrap().push(i, name, stream, &line)
        };
        // On an enrolled host the step names, or here.
        if let Some(on) = &plugin.on {
            let (run_id, workspace) = (run_doc["id"].as_str().unwrap_or_default().to_string(), run_doc["workspace"].as_str().unwrap_or_default().to_string());
            let there = Elsewhere { host_id: on, run_id: &run_id, workspace: &workspace, installed: &installed, args: &item.args, number };
            return self.plugin_on_host(sh, i, name, there, env, input, timeout, cancel_rx, on_line).await;
        }
        let mut local: Vec<(String, String)> = std::env::vars().filter(|(k, _)| manifest.allows_env(k)).collect();
        local.push(("PATH".into(), std::env::var("PATH").unwrap_or_else(|_| SAFE_PATH.into())));
        local.push(("HOME".into(), home.display().to_string()));
        local.push(("LANG".into(), "C.UTF-8".into()));
        local.push(("OPSKILLS_BRIDGE_URL".into(), self.bridge.url()));
        local.push(("OPSKILLS_PLUGIN_DIR".into(), installed.dir.display().to_string()));
        local.extend(env);
        let mut cmd = Command::new(installed.executable());
        cmd.args(&item.args).current_dir(home).env_clear().envs(local);
        if let Err(msg) = self.isolation.wall(&mut cmd, &[home], &[&installed.dir]) {
            return JobEnd::not_run(msg);
        }
        run_process(cmd, Some(input), timeout, cancel_rx, on_line).await
    }

    /// Run a plugin's program on an enrolled host instead of here. The plugin's folder
    /// is sent to the host once (to `~/.opskills/plugins/` of the agent's user, under a
    /// name that tells builds apart), then the agent runs the program like a step, with
    /// the step's document on its input. The program reaches this server at the address
    /// the agent itself uses.
    #[allow(clippy::too_many_arguments)]
    async fn plugin_on_host(
        &self,
        sh: &Shared<'_>,
        i: usize,
        name: &str,
        there: Elsewhere<'_>,
        env: Vec<(String, String)>,
        input: Vec<u8>,
        timeout: Duration,
        cancel_rx: &mut watch::Receiver<bool>,
        on_line: impl FnMut(&'static str, String),
    ) -> JobEnd {
        use crate::bridge::CallError;
        use crate::hub::PLUGINS_SINCE;
        let Elsewhere { host_id, run_id, workspace, installed, args, number } = there;
        let manifest = &installed.manifest;
        let stored = match self.store.stored_host(host_id) {
            Ok(Some(h)) if h.host.workspaces.iter().any(|w| w == workspace) => h,
            Ok(_) => return JobEnd::not_run("The host this step runs the plugin on is no longer an enrolled host of this workspace. Edit this step."),
            Err(e) => return JobEnd::not_run(e.to_string()),
        };
        let host = &stored.host;
        if crate::model::parse_version(&host.agent_version).is_none_or(|v| v < PLUGINS_SINCE) {
            return JobEnd::not_run(format!(
                "The agent on {} is version {}; running a plugin on a host needs {}.{}.{} or later. Upgrade the opskills-agent package on that host.",
                host.name, host.agent_version, PLUGINS_SINCE.0, PLUGINS_SINCE.1, PLUGINS_SINCE.2
            ));
        }
        // The plugin installed here was built for this server's kind of machine.
        let here = crate::plugins::platform();
        if !same_platform(&here, &host.arch) {
            return JobEnd::not_run(format!("{} {} is installed here for {here}, and {} is linux-{}: it can't run there. Run it on the OpSkills server, or on a host of the server's kind.", manifest.title, manifest.version, host.name, host.arch));
        }
        let (archive, digest) = match crate::plugins::pack(installed) {
            Ok(packed) => packed,
            Err(why) => return JobEnd::not_run(why),
        };
        let why = |e: CallError| match e {
            CallError::Bad(m) | CallError::NoHost(m) | CallError::Refused(m) | CallError::Unreachable(m) | CallError::TimedOut(m) => m,
        };
        let target = RunHost { id: host.id.clone(), name: host.name.clone(), attributes: Default::default(), tags: vec![], ssh: None };
        // `@` can't be in a plugin's name, so one plugin's folders never look like another's.
        let folder = format!("{}@{}-{digest}", manifest.name, manifest.version);
        let exe = template::shell_quote(&manifest.executable);
        let check = format!("d=\"$HOME/.opskills/plugins\"/{f}; printf '%s' \"$d\"; test -x \"$d\"/{exe}", f = template::shell_quote(&folder));
        let dir = match self.bridge.call_agent(run_id, workspace, &target, &check, vec![], 60).await {
            Ok(answer) => {
                let dir = String::from_utf8_lossy(&answer.output.stdout).trim().to_string();
                if answer.exit_code != 0 {
                    sh.system(i, name, &format!("Sending {} {} to {}.", manifest.title, manifest.version, host.name));
                    // Unpacked beside its place and moved there, so it is never used half
                    // there; then the plugin's other builds on the host go.
                    let put = format!(
                        "set -e; p=\"$HOME/.opskills/plugins\"; d=\"$p\"/{f}; t=\"$d.tmp.$$\"; rm -rf \"$t\"; mkdir -p \"$t\"; tar -xzf - -C \"$t\"; rm -rf \"$d\"; mv \"$t\" \"$d\"; for o in \"$p\"/{n}@*; do [ \"$o\" = \"$d\" ] || rm -rf \"$o\"; done",
                        f = template::shell_quote(&folder),
                        n = template::shell_quote(&manifest.name),
                    );
                    match self.bridge.call_agent(run_id, workspace, &target, &put, archive, 300).await {
                        Ok(a) if a.exit_code == 0 => {}
                        Ok(a) => return JobEnd::not_run(format!("Could not put {} on {}: {}", manifest.title, host.name, String::from_utf8_lossy(&a.output.stderr).trim())),
                        Err(e) => return JobEnd::not_run(why(e)),
                    }
                }
                dir
            }
            Err(e) => return JobEnd::not_run(why(e)),
        };
        if dir.is_empty() || !dir.starts_with('/') {
            return JobEnd::not_run(format!("{} didn't say where its plugins are.", host.name));
        }
        sh.system(i, name, &format!("Running on {}.", host.name));
        let quoted_dir = template::shell_quote(&dir);
        let words: String = args.iter().map(|a| format!(" {}", template::shell_quote(a))).collect();
        let job_id = uuid::Uuid::now_v7().to_string();
        let job = Job {
            // A work folder of its own on that host, gone when the program ends: the
            // host may also be running this run's own steps in the run's folder.
            run_id: format!("{run_id}-{}", &job_id[job_id.len() - 12..]),
            id: job_id,
            step: number,
            command: format!("OPSKILLS_BRIDGE_URL=\"$OPSKILLS_AGENT_SERVER\" OPSKILLS_PLUGIN_DIR={quoted_dir} exec {quoted_dir}/{exe}{words}"),
            env,
            timeout_seconds: timeout.as_secs(),
            last: true,
            keep_on_failure: false,
            stdin: Some(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &input)),
            raw: false,
        };
        self.follow_job(&host.id, job, timeout, cancel_rx, on_line).await
    }

    /// An HTTP step: this server sends the request, once for the host the step runs for.
    /// The status and the answer go to the output and become the step's outputs; the
    /// answer's JSON, if it is JSON, comes back for `json.<path>` references.
    #[allow(clippy::too_many_arguments)]
    async fn http_step(&self, sh: &Shared<'_>, i: usize, host: &str, http: &HttpStep, values: &BTreeMap<String, String>, timeout: Duration, cancel_rx: &mut watch::Receiver<bool>) -> (JobEnd, Option<serde_json::Value>) {
        use crate::http_step::{MAX_RESPONSE, Request, SendError};
        let masked = |text: &str| sh.sink.lock().unwrap().mask(text);
        // The runbook's secrets, by the variable names its commands know them by.
        let mut values = values.clone();
        values.extend(sh.values.secrets.iter().map(|(name, value)| (format!("secrets.{name}"), value.clone())));
        // Values go into the URL percent-encoded. The log shows them as they are, so a
        // secret among them is recognized and hidden.
        let url = template::expand_url(&http.url, &values);
        let shown_url = template::expand_plain(&http.url, &values);
        if let Err(why) = crate::model::check_http_url(&url) {
            return (JobEnd::not_run(masked(&format!("{shown_url} can't be called: {why}"))), None);
        }
        let headers: Vec<(String, String)> = http.headers.iter().map(|(k, v)| (k.clone(), template::expand_plain(v, &values))).collect();
        if let Some((name, _)) = headers.iter().find(|(_, v)| v.chars().any(|c| c.is_control())) {
            return (JobEnd::not_run(format!("The value of the {name} header has a line break once its references are filled in.")), None);
        }
        let request = Request { method: http.method.clone(), url: url.clone(), headers, body: http.body.as_ref().map(|b| template::expand_body(b, &values)), follow_redirects: http.follow_redirects, timeout };
        sh.sink.lock().unwrap().note(i, host, &format!("{} {shown_url}", http.method));
        let sending = tokio::task::spawn_blocking(move || crate::http_step::send(&request));
        let sent = tokio::select! {
            done = sending => done.unwrap_or_else(|e| Err(SendError::Failed(format!("The request couldn't be sent: {e}.")))),
            // The request itself ends on its own, within the step's timeout.
            _ = wait_cancel(cancel_rx) => return (JobEnd { end: End::Cancelled, exit_code: None, error: None }, None),
        };
        let res = match sent {
            Ok(res) => res,
            Err(SendError::TimedOut) => return (JobEnd { end: End::TimedOut, exit_code: None, error: None }, None),
            Err(SendError::Failed(why)) => return (JobEnd::not_run(masked(&why.replace(&url, &shown_url))), None),
        };
        let json = res.json();
        let text = String::from_utf8_lossy(&res.body).into_owned();
        {
            let mut sink = sh.sink.lock().unwrap();
            let size = match res.body.len() {
                0 => "no body".to_string(),
                n if n < 1024 => format!("{n} bytes"),
                n => format!("{:.1} KB", n as f64 / 1024.0),
            };
            sink.system(i, host, &format!("{} in {} ms, {size}", res.status_line(), res.took.as_millis()));
            // An answer is data: a line in it that looks like `::output` sets nothing.
            for line in text.lines() {
                sink.line(i, host, "stdout", line);
            }
            if res.truncated {
                sink.system(i, host, &format!("The answer is longer than {} KB; the rest isn't shown or kept.", MAX_RESPONSE / 1024));
            }
            sink.set_output(i, host, "status", &res.status.to_string(), &res.status.to_string());
            if !res.truncated && text.len() <= MAX_OUTPUT_VALUE {
                let shown = sink.mask(&text);
                sink.set_output(i, host, "body", &text, &shown);
            }
        }
        if http.accepts(res.status) {
            (JobEnd { end: End::Exited, exit_code: Some(0), error: None }, json)
        } else {
            (JobEnd::not_run(format!("The answer was {}; this step expects {}.", res.status_line(), http.expected())), json)
        }
    }

    /// A step that refreshes inventory sources: done once for the run, by the first host
    /// to reach it, while the others wait and then report what it found. A retry does it
    /// again. It changes what later runs find, not this run's hosts.
    #[allow(clippy::too_many_arguments)]
    async fn refresh_step(self: &Arc<Self>, sh: &Shared<'_>, i: usize, step_index: usize, attempt: u32, host: &str, refresh: &crate::model::RefreshStep, timeout: Duration, cancel_rx: &mut watch::Receiver<bool>) -> JobEnd {
        let cancelled = JobEnd { end: End::Cancelled, exit_code: None, error: None };
        let mut done = tokio::select! {
            guard = sh.refreshed.lock() => guard,
            _ = wait_cancel(cancel_rx) => return cancelled,
        };
        let earlier = done.get(&step_index).filter(|_| attempt == 1).cloned();
        let result = match earlier {
            Some(result) => {
                sh.sink.lock().unwrap().note(i, host, "The inventory was refreshed once for this run; this is what it found.");
                result
            }
            None => {
                let (workspace, run_id) = {
                    let r = sh.run.lock().unwrap();
                    (r.workspace.clone(), r.id.clone())
                };
                let what = match refresh.sources.len() {
                    0 => "every inventory source of the workspace".to_string(),
                    1 => format!("the inventory source {}", refresh.sources[0]),
                    n => format!("{n} inventory sources"),
                };
                sh.sink.lock().unwrap().note(i, host, &format!("Refreshing {what}. Runs that start after this find the hosts it lists; this run keeps its own."));
                let (me, names) = (self.clone(), refresh.sources.clone());
                let by = crate::audit::By::system(format!("run #{}", run_number(&run_id)));
                let working = tokio::task::spawn_blocking(move || match me.refresher.get() {
                    Some(refresh) => refresh(&workspace, &names, &by),
                    None => Err("This server can't refresh the inventory from a step.".into()),
                });
                let found = tokio::select! {
                    found = working => found.unwrap_or_else(|e| Err(format!("The refresh couldn't be done: {e}."))),
                    // The refresh itself goes on and ends on its own.
                    _ = tokio::time::sleep(timeout) => return JobEnd { end: End::TimedOut, exit_code: None, error: None },
                    _ = wait_cancel(cancel_rx) => return cancelled,
                };
                let result = found.and_then(|sources| {
                    let lines: Vec<String> = sources
                        .iter()
                        .map(|(name, r)| match r {
                            Ok(1) => format!("{name}: 1 host"),
                            Ok(n) => format!("{name}: {n} hosts"),
                            Err(e) => format!("{name}: failed: {e}"),
                        })
                        .collect();
                    let failed = sources.iter().filter(|(_, r)| r.is_err()).count();
                    match failed {
                        0 => Ok(lines),
                        _ => Err(format!("{}\n{failed} of {} inventory sources couldn't be refreshed; they keep the hosts of their last good refresh.", lines.join("\n"), sources.len())),
                    }
                });
                done.insert(step_index, result.clone());
                result
            }
        };
        drop(done);
        let mut sink = sh.sink.lock().unwrap();
        match result {
            Ok(lines) => {
                for l in &lines {
                    sink.line(i, host, "stdout", l);
                }
                JobEnd { end: End::Exited, exit_code: Some(0), error: None }
            }
            Err(why) => {
                let mut lines: Vec<&str> = why.lines().collect();
                let last = lines.pop().unwrap_or("The inventory couldn't be refreshed.");
                for l in lines {
                    sink.line(i, host, "stdout", l);
                }
                JobEnd::not_run(last)
            }
        }
    }

    /// Wait for a called run to end, passing on a cancel and enforcing the step's timeout.
    /// An approval step: the first host to reach it asks, and every host waits for the
    /// answer. The run gives back its concurrency slot while it waits. A rejection or the
    /// timeout stops the whole run.
    #[allow(clippy::too_many_arguments)]
    async fn approval_step(&self, sh: &Shared<'_>, i: usize, step_index: usize, step_name: &str, host: &str, approval: &ApprovalStep, values: &BTreeMap<String, String>, cancel_rx: &mut watch::Receiver<bool>) -> JobEnd {
        let cancelled = || JobEnd { end: End::Cancelled, exit_code: None, error: None };
        let (gate, first) = {
            let mut gates = sh.live.gates.lock().unwrap();
            match gates.get(&step_index) {
                Some(g) => (g.clone(), false),
                None => {
                    let g = Arc::new(Gate::new());
                    gates.insert(step_index, g.clone());
                    (g, true)
                }
            }
        };
        sh.update(self, |r| r.steps[i].status = Status::Waiting);
        if !first {
            sh.system(i, host, "Waiting for the approval this run already asked for.");
            let mut rx = gate.outcome.subscribe();
            loop {
                if let Some(outcome) = *rx.borrow_and_update() {
                    return self.approval_end(sh, step_index, outcome);
                }
                tokio::select! {
                    changed = rx.changed() => if changed.is_err() { return cancelled() },
                    _ = wait_cancel(cancel_rx) => return cancelled(),
                }
            }
        }

        let now = now_ms();
        let wait = approval.timeout();
        let request = Approval {
            step: step_index,
            name: step_name.to_string(),
            message: template::expand_plain(&approval.message, values),
            host: host.to_string(),
            asked_at: now,
            deadline: now + wait * 1000,
            required: approval.required,
            role: approval.role_or_default(),
            users: approval.users.clone(),
            allow_starter: approval.allow_starter,
            decisions: vec![],
            outcome: None,
            decided_at: None,
        };
        let who = match (request.role, request.users.is_empty()) {
            (Some(r), true) => format!("an {} or above", r.label()).replace("an Viewer", "a Viewer"),
            (Some(r), false) => format!("{} or anyone {} and above", request.users.join(", "), r.label()),
            (None, _) => request.users.join(", "),
        };
        let count = if request.required > 1 { format!("{} approvals", request.required) } else { "approval".into() };
        let message = if request.message.is_empty() { String::new() } else { format!(" {}", request.message) };
        sh.system(i, host, &format!("Waiting for {count} from {who}, for up to {}.{message}", human_duration(wait)));
        sh.update(self, |r| {
            r.approvals.push(request);
            r.status = Status::Waiting;
        });
        {
            let run = sh.run.lock().unwrap().clone();
            self.notifier.emit(sh.rules, &run, NotifyEvent::Waiting);
        }
        // Waiting runs don't hold a slot other runs could use.
        let had_slot = sh.permit.lock().unwrap().take().is_some();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
        let mut outcome = loop {
            tokio::select! {
                _ = gate.wake.notified() => {
                    let answers: Vec<Decision> = std::mem::take(&mut *gate.answers.lock().unwrap());
                    for d in &answers {
                        let comment = if d.comment.is_empty() { String::new() } else { format!(": {}", d.comment) };
                        sh.system(i, host, &format!("{} by {}{comment}", if d.approved { "Approved" } else { "Rejected" }, d.user));
                    }
                    let mut done = None;
                    sh.update(self, |r| {
                        if let Some(a) = r.approvals.iter_mut().rev().find(|a| a.step == step_index && a.outcome.is_none()) {
                            a.decisions.extend(answers);
                            if a.decisions.iter().any(|d| !d.approved) {
                                done = Some(ApprovalOutcome::Rejected);
                            } else if a.approvals() >= a.required {
                                done = Some(ApprovalOutcome::Approved);
                            }
                        }
                    });
                    if let Some(o) = done {
                        break o;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => break ApprovalOutcome::TimedOut,
                _ = wait_cancel(cancel_rx) => break ApprovalOutcome::Cancelled,
            }
        };
        // Take a slot again before going on.
        if had_slot && outcome == ApprovalOutcome::Approved {
            tokio::select! {
                p = self.limit.clone().acquire_owned() => *sh.permit.lock().unwrap() = p.ok(),
                _ = wait_cancel(cancel_rx) => outcome = ApprovalOutcome::Cancelled,
            }
        }
        sh.update(self, |r| {
            if let Some(a) = r.approvals.iter_mut().rev().find(|a| a.step == step_index && a.outcome.is_none()) {
                a.outcome = Some(outcome);
                a.decided_at = Some(now_ms());
            }
            if r.status == Status::Waiting && !r.approvals.iter().any(|a| a.outcome.is_none()) {
                r.status = Status::Running;
            }
        });
        if matches!(outcome, ApprovalOutcome::Rejected | ApprovalOutcome::TimedOut) {
            let mut s = sh.state.lock().unwrap();
            s.failed = true;
            s.halt.get_or_insert(Halt::Failed);
        }
        gate.outcome.send_replace(Some(outcome));
        self.approval_end(sh, step_index, outcome)
    }

    /// How an approval step ends, for its outcome.
    fn approval_end(&self, sh: &Shared<'_>, step_index: usize, outcome: ApprovalOutcome) -> JobEnd {
        let r = sh.run.lock().unwrap();
        let a = r.approvals.iter().rev().find(|a| a.step == step_index);
        match outcome {
            ApprovalOutcome::Approved => JobEnd { end: End::Exited, exit_code: Some(0), error: None },
            ApprovalOutcome::Cancelled => JobEnd { end: End::Cancelled, exit_code: None, error: None },
            ApprovalOutcome::Rejected => {
                let why = a.and_then(|a| a.decisions.iter().find(|d| !d.approved)).map(|d| if d.comment.is_empty() { format!("Rejected by {}.", d.user) } else { format!("Rejected by {}: {}", d.user, d.comment) });
                JobEnd::not_run(why.unwrap_or_else(|| "Rejected.".into()))
            }
            ApprovalOutcome::TimedOut => {
                let got = a.map(|a| (a.approvals(), a.required)).unwrap_or((0, 1));
                let wait = a.map(|a| a.deadline.saturating_sub(a.asked_at) / 1000).unwrap_or(0);
                JobEnd::not_run(format!("Not approved within {} ({} of {} approvals).", human_duration(wait), got.0, got.1))
            }
        }
    }

    async fn wait_child(&self, child_id: &str, timeout: Duration, cancel_rx: &mut watch::Receiver<bool>) -> JobEnd {
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        let mut stopped: Option<End> = None;
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let child = match self.store.run(child_id) {
                        Ok(Some(r)) => r,
                        Ok(None) => return JobEnd::not_run("The called run disappeared."),
                        Err(e) => return JobEnd::not_run(e.to_string()),
                    };
                    if !child.status.is_finished() {
                        continue;
                    }
                    let n = run_number(child_id);
                    return match (stopped, child.status) {
                        (Some(end), _) => JobEnd { end, exit_code: None, error: None },
                        (None, Status::Succeeded) => JobEnd { end: End::Exited, exit_code: Some(0), error: None },
                        (None, Status::Cancelled) => JobEnd::not_run(format!("The called run #{n} was cancelled.")),
                        (None, _) => JobEnd::not_run(format!("The called run #{n} failed.")),
                    };
                }
                _ = wait_cancel(cancel_rx), if stopped.is_none() => {
                    self.cancel(child_id);
                    stopped = Some(End::Cancelled);
                }
                _ = &mut deadline, if stopped.is_none() => {
                    self.cancel(child_id);
                    stopped = Some(End::TimedOut);
                }
            }
        }
    }

    /// Hand a step to the agent on `host_id` and follow it until it ends.
    #[allow(clippy::too_many_arguments)]
    async fn run_remote(&self, host_id: &str, host_name: &str, job: Job, timeout: Duration, cancel_rx: &mut watch::Receiver<bool>, sink: &Mutex<Sink<'_>>, step: usize) -> JobEnd {
        self.follow_job(host_id, job, timeout, cancel_rx, |stream, line| sink.lock().unwrap().push(step, host_name, stream, &line)).await
    }

    /// Hand a job to the agent on `host_id` and follow it until it ends; its output
    /// lines go to `on_line`.
    async fn follow_job(&self, host_id: &str, job: Job, timeout: Duration, cancel_rx: &mut watch::Receiver<bool>, mut on_line: impl FnMut(&'static str, String)) -> JobEnd {
        let job_id = job.id.clone();
        let (slot, mut rx) = self.hub.dispatch(host_id, job);
        let queued = Instant::now();
        // Picked: a poll took the step. Acked: the agent has since been in touch about it,
        // so it really runs (a poll from an agent that just died can take a step and lose it).
        let mut picked = false;
        let mut acked: Option<Instant> = None;
        let mut contact = Instant::now();
        let mut cancelled_at: Option<Instant> = None;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let end = loop {
            tokio::select! {
                // Messages first, so a cancel never overtakes the news that the step was picked up.
                biased;
                msg = rx.recv() => match msg {
                    Some(AgentMsg::Picked) => picked = true,
                    Some(AgentMsg::Output(lines)) => {
                        contact = Instant::now();
                        acked.get_or_insert(contact);
                        for l in lines {
                            let stream = if l.stream == "stderr" { "stderr" } else { "stdout" };
                            on_line(stream, l.line);
                        }
                    }
                    Some(AgentMsg::Finished(end)) => break end,
                    Some(AgentMsg::Raw(_)) => {}
                    Some(AgentMsg::Heartbeat) => {
                        contact = Instant::now();
                        acked.get_or_insert(contact);
                    }
                    None => break JobEnd::not_run("Lost contact with the agent on this host."),
                },
                _ = wait_cancel(cancel_rx), if cancelled_at.is_none() => {
                    slot.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                    if !picked {
                        break JobEnd { end: End::Cancelled, exit_code: None, error: None };
                    }
                    cancelled_at = Some(Instant::now());
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    match acked {
                        None if now - queued > PICKUP_TIMEOUT => break JobEnd::not_run(
                            "The host didn't pick up the step. Check that it is online and that the opskills-agent service is running on it.",
                        ),
                        Some(_) if now - contact > CONTACT_TIMEOUT => break JobEnd::not_run("Lost contact with the agent on this host."),
                        Some(p) if now - p > timeout + Duration::from_secs(30) => break JobEnd { end: End::TimedOut, exit_code: None, error: None },
                        _ => {}
                    }
                    if cancelled_at.is_some_and(|c| now - c > Duration::from_secs(20)) {
                        break JobEnd { end: End::Cancelled, exit_code: None, error: None };
                    }
                }
            }
        };
        slot.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        self.hub.release(&job_id);
        end
    }
}

/// The hosts that go together in a run with a step a plugin runs once for a group, and
/// the places where they meet: those steps, by their place among a host's steps.
struct Meet {
    hosts: Vec<usize>,
    points: HashMap<usize, Point>,
}

/// One such step for one group of hosts.
struct Point {
    state: Mutex<PointState>,
    /// Counts up whenever the state changes, to wake the hosts waiting here.
    changed: watch::Sender<u64>,
}

#[derive(Default)]
struct PointState {
    /// Hosts waiting here for the step to run.
    arrived: Vec<usize>,
    /// Hosts of the group that won't come: they failed, were skipped or stepped out.
    gone: Vec<usize>,
    /// One of the hosts is running the step for those that arrived.
    started: bool,
    /// How the step ended for each of them.
    results: Option<HashMap<usize, JobEnd>>,
}

impl Meet {
    fn new(hosts: &[usize], steps: &[usize]) -> Self {
        Meet { hosts: hosts.to_vec(), points: steps.iter().map(|k| (*k, Point { state: Mutex::default(), changed: watch::channel(0).0 })).collect() }
    }

    /// Host `h` won't reach the step at place `k`.
    fn wont_come(&self, k: usize, h: usize) {
        let Some(point) = self.points.get(&k) else { return };
        {
            let mut st = point.state.lock().unwrap();
            if st.arrived.contains(&h) || st.gone.contains(&h) {
                return;
            }
            st.gone.push(h);
        }
        point.changed.send_modify(|n| *n += 1);
    }
}

/// Tells a host's group, when the host is done, that it won't come to any step it
/// hasn't reached.
struct Leaving<'a> {
    meet: &'a Meet,
    host: usize,
}

impl Drop for Leaving<'_> {
    fn drop(&mut self) {
        for k in self.meet.points.keys() {
            self.meet.wont_come(*k, self.host);
        }
    }
}

/// A line that starts with this, from a step a plugin runs for a group, says how one
/// host fared.
const HOST_MARK: &str = "::host ";

/// What a plugin said about one host of its group.
#[derive(Clone, Debug, PartialEq)]
enum HostMark {
    Ok,
    Failed(String),
}

impl HostMark {
    /// `<host id> ok` or `<host id> failed [why]`, as (host id, mark).
    fn read(rest: &str) -> Option<(String, HostMark)> {
        let mut parts = rest.trim().splitn(3, ' ');
        let (id, word, why) = (parts.next()?, parts.next()?, parts.next().unwrap_or("").trim());
        match word {
            "ok" if why.is_empty() => Some((id.to_string(), HostMark::Ok)),
            "failed" => Some((id.to_string(), HostMark::Failed(why.to_string()))),
            _ => None,
        }
    }
}

/// How a plugin's step ended for one host: what the plugin said about it wins over the
/// program's exit code, when the program ran to its end.
fn host_end(end: &JobEnd, mark: Option<&HostMark>) -> JobEnd {
    match (end.end, mark) {
        (End::Exited, Some(HostMark::Ok)) => JobEnd { end: End::Exited, exit_code: Some(0), error: None },
        (End::Exited, Some(HostMark::Failed(why))) => JobEnd::not_run(if why.is_empty() { "The step failed on this host.".to_string() } else { why.clone() }),
        _ => end.clone(),
    }
}

/// Where a plugin's program runs when not here, and what of it.
struct Elsewhere<'a> {
    /// The enrolled host, by id.
    host_id: &'a str,
    run_id: &'a str,
    workspace: &'a str,
    installed: &'a crate::plugins::Installed,
    args: &'a [String],
    number: usize,
}

/// Whether a plugin installed on a machine of kind `here` (like `linux-amd64`) runs on
/// an enrolled host of architecture `arch` (like `amd64`): agents are Linux.
fn same_platform(here: &str, arch: &str) -> bool {
    // (Tests run where the server may be another system; the architecture still counts.)
    here == format!("linux-{arch}") || (cfg!(test) && here.ends_with(&format!("-{arch}")))
}

/// What one run of a plugin's step is for.
struct PluginRun<'a> {
    /// The step's number on its host, from 1, and which attempt this is.
    number: usize,
    attempt: u32,
    /// The host whose output the step's output goes under.
    host: &'a RunHost,
    /// Every host the step runs for.
    hosts: Vec<&'a RunHost>,
    /// The folder on this server the plugin works in.
    home: &'a std::path::Path,
    step: &'a StepResult,
    plugin: &'a PluginStep,
    values: &'a BTreeMap<String, String>,
    timeout: Duration,
}

/// A host as a plugin's step gets it: how OpSkills reaches it, never its credentials.
fn host_document(host: &RunHost) -> serde_json::Value {
    let mut doc = serde_json::json!({
        "id": host.id,
        "name": host.name,
        "kind": if host.id == LOCAL_HOST_ID { "server" } else if host.ssh.is_some() { "ssh" } else { "agent" },
        "tags": host.tags,
        "attributes": host.attributes,
    });
    if let Some(ssh) = &host.ssh {
        doc["address"] = ssh.address.clone().into();
        doc["port"] = ssh.port.into();
        doc["user"] = ssh.user.clone().into();
    }
    doc
}

/// The shell script for a copy step, and the environment variable holding the file's
/// content. The content travels in the environment, not the command line, so other
/// users on the host can't read it from the process list. The file is written next
/// to its destination and moved into place, so it is never seen half written.
fn copy_script(copy: &CopyStep, values: &BTreeMap<String, String>, run_values: &RunValues) -> Result<(String, (String, String)), String> {
    let content = match (&copy.content, &copy.secret) {
        (Some(c), _) => template::expand_plain(c, values),
        (None, Some(name)) => run_values
            .secret_refs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| format!("The secret {name} is not available to this run."))?,
        (None, None) => return Err("This copy step has nothing to copy.".into()),
    };
    let to = template::expand_plain(&copy.to, values);
    if to.contains(['\0', '\n', '\r']) {
        return Err("The destination path can't contain line breaks.".into());
    }
    let mode = copy.mode_or_default();
    let script = format!(
        r#"set -e
dest={dest}
dir=$(dirname -- "$dest")
mkdir -p -- "$dir"
tmp=$(mktemp "$dir/.opskills-copy.XXXXXX")
trap 'rm -f -- "$tmp"' EXIT
printf '%s' "$OPSKILLS_COPY_CONTENT" > "$tmp"
chmod {mode} "$tmp"
mv -f -- "$tmp" "$dest"
trap - EXIT
echo "Wrote {bytes} bytes to $dest (mode {mode})""#,
        dest = template::shell_quote(&to),
        bytes = content.len(),
    );
    Ok((script, ("OPSKILLS_COPY_CONTENT".into(), content)))
}

/// Every piece of a step that can hold `{{ ... }}` references.
fn step_texts(step: &StepResult) -> Vec<&str> {
    let mut out = vec![step.run.as_str()];
    if let Some(copy) = &step.copy {
        out.push(&copy.to);
        out.extend(copy.content.as_deref());
    }
    if let Some(call) = &step.call {
        out.extend(call.inputs.values().map(String::as_str));
    }
    if let Some(approval) = &step.approval {
        out.push(&approval.message);
    }
    if let Some(http) = &step.http {
        out.push(&http.url);
        out.extend(http.headers.values().map(String::as_str));
        out.extend(http.body.as_deref());
    }
    if let Some(plugin) = &step.plugin {
        out.extend(plugin.settings.values().map(String::as_str));
    }
    if let Some(end) = &step.end {
        out.push(&end.message);
    }
    out
}

/// Put the places in earlier HTTP steps' JSON answers that `text` reads into `values`,
/// where the answer has them.
fn json_answers(text: &str, values: &mut BTreeMap<String, String>, answers: &BTreeMap<String, serde_json::Value>) {
    for (scope, name) in template::references(text) {
        let key = format!("steps.{name}");
        if scope != "steps" || values.contains_key(&key) {
            continue;
        }
        if let Some((id, output)) = template::step_output(&name)
            && let Some(path) = output.strip_prefix("json.")
            && let Some(value) = answers.get(id).and_then(|answer| crate::http_step::json_at(answer, path))
        {
            values.insert(key, value);
        }
    }
}

/// Make sure every step output `step` reads has a value in `values`, taking places in an
/// HTTP step's JSON answer from `answers`. An output nobody set is an error: the step
/// must not run with the reference's own text in its place.
fn resolve_outputs(step: &StepResult, values: &mut BTreeMap<String, String>, answers: &BTreeMap<String, serde_json::Value>) -> Result<(), String> {
    for text in step_texts(step) {
        for (scope, name) in template::references(text) {
            if scope == "shared" && !values.contains_key(&format!("shared.{name}")) {
                return Err(format!("No step has shared a value named {name} yet. A step can read it once another has printed ::share {name}=<value>."));
            }
            let key = format!("steps.{name}");
            if scope != "steps" || values.contains_key(&key) {
                continue;
            }
            let Some((id, output)) = template::step_output(&name) else { continue };
            if let Some(path) = output.strip_prefix("json.")
                && let Some(answer) = answers.get(id)
            {
                match crate::http_step::json_at(answer, path) {
                    Some(value) => {
                        values.insert(key, value);
                        continue;
                    }
                    None => return Err(format!("The answer to step {id} has no {output}.")),
                }
            }
            return Err(format!("The step {id} set no output {output}."));
        }
    }
    Ok(())
}

/// Why a step attempt didn't succeed, for the run log.
fn failure_message(result: &JobEnd, timeout: Duration) -> String {
    match result.end {
        End::Exited => format!("Step failed with exit code {}.", result.exit_code.unwrap_or(-1)),
        End::TimedOut => format!("Step timed out after {} and was stopped.", human_duration(timeout.as_secs())),
        End::Cancelled => "Step cancelled.".into(),
        End::NotRun => result.error.clone().unwrap_or_else(|| "The step could not start.".into()),
    }
}

/// "45 seconds", "1 minute", "1 hour 30 minutes".
/// A size as people say it: `512 bytes`, `4.2 KB`, `31.5 MB`.
pub fn human_bytes(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} byte{}", if bytes == 1 { "" } else { "s" }),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

pub fn human_duration(secs: u64) -> String {
    let unit = |n: u64, word: &str| if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") };
    let parts: Vec<String> = [(secs / 86_400, "day"), (secs % 86_400 / 3600, "hour"), (secs % 3600 / 60, "minute"), (secs % 60, "second")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, w)| unit(n, w))
        .collect();
    if parts.is_empty() { "0 seconds".into() } else { parts.join(" ") }
}

/// Environment every step starts from, before secrets are added.
pub fn base_env(workdir: &std::path::Path, run_id: &str, step: usize) -> Vec<(String, String)> {
    vec![
        ("PATH".into(), SAFE_PATH.into()),
        ("HOME".into(), workdir.display().to_string()),
        ("LANG".into(), "C.UTF-8".into()),
        ("OPSKILLS_RUN_ID".into(), run_id.into()),
        ("OPSKILLS_STEP".into(), step.to_string()),
    ]
}

pub async fn wait_cancel(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Collects output lines: broadcasts each immediately, stores them in batches.
struct Sink<'a> {
    run_id: String,
    live: &'a Live,
    store: &'a Store,
    pending: Vec<LogLine>,
    count: u64,
    last_flush: Instant,
    truncated: bool,
    /// Secret values to hide in output, longest first.
    masks: Vec<String>,
    /// The runbook's masking patterns.
    patterns: Vec<regex::Regex>,
    /// Lines the run may keep, system lines included.
    limit: u64,
    /// Reaching the limit stops the run instead of dropping output.
    fail_on_limit: bool,
    /// The limit was reached and the run is being stopped for it.
    limit_hit: bool,
    /// What each step (by its index in the run) handed on so far: each value, and the
    /// same with secrets hidden, for the run's record.
    outputs: HashMap<usize, BTreeMap<String, (String, String)>>,
    /// What the steps with captures printed, by the step's index in the run.
    capturing: HashMap<usize, Captured>,
    /// The values shared between the run's hosts: each value, and the same with secrets
    /// hidden. The last one set wins.
    shared: BTreeMap<String, (String, String)>,
    /// The runbook's highlights, for every step's lines.
    highlight: Vec<Highlight>,
    /// How the lines of the steps going now are shown, by the step's index in the run.
    showing: HashMap<usize, Showing>,
}

/// How one step's lines are shown while it runs.
#[derive(Default)]
struct Showing {
    /// Its quiet lines and highlights; none when neither it nor the runbook asks for any.
    shown: Option<Shown>,
    /// The block its lines belong to now: what to draw it as, and the number of the
    /// line that opened it (0 until that line comes).
    block: Option<(View, u64)>,
}

/// What a step printed, for its captures: everything in order, and standard output alone.
#[derive(Default)]
struct Captured {
    all: String,
    out: String,
    /// It printed more than is kept.
    cut: bool,
}

impl Captured {
    fn add(&mut self, stream: &str, line: &str) {
        if self.all.len() + line.len() + 1 > MAX_CAPTURED_OUTPUT {
            self.cut = true;
            return;
        }
        self.all.push_str(line);
        self.all.push('\n');
        if stream == "stdout" {
            self.out.push_str(line);
            self.out.push('\n');
        }
    }
}

/// A step hands a value to later steps by printing a line that starts with this.
const OUTPUT_MARK: &str = "::output ";
/// And shares one with every host of the run with this.
const SHARE_MARK: &str = "::share ";
/// A step opens a block the run's page draws as a table, JSON or Markdown with this and
/// its kind, and closes it with the other.
const VIEW_MARK: &str = "::view ";
const END_VIEW_MARK: &str = "::endview";

pub use crate::model::MASK;

/// Every secret value, and each line of a multi-line value, at least 4 characters long.
fn mask_list(secrets: &[String]) -> Vec<String> {
    let mut masks: Vec<String> = Vec::new();
    for value in secrets {
        let candidates = std::iter::once(value.as_str()).chain(value.lines().map(str::trim));
        for c in candidates {
            if c.chars().count() >= 4 && !masks.iter().any(|m| m == c) {
                masks.push(c.to_string());
            }
        }
    }
    masks.sort_by_key(|m| std::cmp::Reverse(m.len()));
    masks
}

impl<'a> Sink<'a> {
    fn new(run_id: &str, live: &'a Live, store: &'a Store, hidden: &[String], limit: u64, fail_on_limit: bool) -> Self {
        Sink {
            run_id: run_id.to_string(),
            live,
            store,
            pending: Vec::new(),
            count: 0,
            last_flush: Instant::now(),
            truncated: false,
            masks: mask_list(hidden),
            patterns: Vec::new(),
            limit,
            fail_on_limit,
            limit_hit: false,
            outputs: HashMap::new(),
            capturing: HashMap::new(),
            shared: BTreeMap::new(),
            highlight: Vec::new(),
            showing: HashMap::new(),
        }
    }

    /// A try of the step at index `step` starts: how its lines will be shown.
    fn begin_step(&mut self, step: usize, output: Option<&OutputOptions>) {
        let shown = Shown::new(output, &self.highlight);
        let block = shown.as_ref().and_then(|s| s.view).map(|view| (view, 0));
        if shown.is_some() {
            self.showing.insert(step, Showing { shown, block });
        } else {
            self.showing.remove(&step);
        }
    }

    /// The try ended: a block left open ends with it.
    fn end_step(&mut self, step: usize) {
        self.showing.remove(&step);
    }

    /// Also hide `value` from now on, like an SSH password or key.
    fn add_mask(&mut self, value: &str) {
        let mut all = std::mem::take(&mut self.masks);
        all.extend(mask_list(&[value.to_string()]));
        all.dedup();
        all.sort_by_key(|m| std::cmp::Reverse(m.len()));
        self.masks = all;
    }

    fn mask(&self, text: &str) -> String {
        let mut out = text.to_string();
        for m in &self.masks {
            if out.contains(m.as_str()) {
                out = out.replace(m.as_str(), MASK);
            }
        }
        for re in &self.patterns {
            if re.is_match(&out) {
                out = re.replace_all(&out, MASK).into_owned();
            }
        }
        out
    }

    /// One line a step printed, from the step at index `step` on the host named `host`.
    /// A line like `::output name=value` sets an output and isn't shown; `::share
    /// name=value` does the same for a value every host of the run can read.
    fn push(&mut self, step: usize, host: &str, stream: &str, text: &str) {
        if let Some(kind) = text.strip_prefix(VIEW_MARK) {
            match View::parse(kind.trim()) {
                Some(view) => self.showing.entry(step).or_default().block = Some((view, 0)),
                None => {
                    self.line(step, host, stream, text);
                    self.quiet_system(step, host, &format!("That line doesn't open a view: write ::view and one of {}.", View::WORDS));
                }
            }
            return;
        }
        if text.trim_end() == END_VIEW_MARK {
            // Back to the view of the step's whole output, when it has one.
            if let Some(showing) = self.showing.get_mut(&step) {
                showing.block = showing.shown.as_ref().and_then(|s| s.view).map(|view| (view, 0));
            }
            return;
        }
        let (mark, shared) = if text.starts_with(OUTPUT_MARK) {
            (OUTPUT_MARK, false)
        } else if text.starts_with(SHARE_MARK) {
            (SHARE_MARK, true)
        } else {
            if let Some(captured) = self.capturing.get_mut(&step) {
                captured.add(stream, text);
            }
            return self.line(step, host, stream, text);
        };
        let valid = if shared { template::valid_shared_name } else { template::valid_output_name };
        match text[mark.len()..].split_once('=').map(|(name, value)| (name.trim(), value)) {
            Some((name, value)) if valid(name) => {
                // Hide secrets as the line would have them hidden, then take the value again.
                let masked = self.mask(text);
                let shown = masked.strip_prefix(mark).and_then(|r| r.split_once('=')).filter(|(n, _)| n.trim() == name).map_or(MASK.to_string(), |(_, v)| v.to_string());
                if shared {
                    self.set_shared(step, host, name, value, &shown);
                } else {
                    self.set_output(step, host, name, value, &shown);
                }
            }
            _ => {
                self.line(step, host, stream, text);
                let help = if shared {
                    "That line isn't a shared value: write ::share name=value, with a name of letters, digits or _."
                } else {
                    "That line isn't an output: write ::output name=value, with a name of letters, digits, _ or -."
                };
                self.quiet_system(step, host, help);
            }
        }
    }

    /// Share `value` with every host of the run under `name`; `shown` is for the record.
    /// Too long or one too many, it isn't kept, and the log says so.
    fn set_shared(&mut self, step: usize, host: &str, name: &str, value: &str, shown: &str) {
        let shown = self.mask(shown);
        let note = if value.len() > MAX_OUTPUT_VALUE {
            format!("The shared value {name} is longer than {} KB, so it isn't kept.", MAX_OUTPUT_VALUE / 1024)
        } else if !self.shared.contains_key(name) && self.shared.len() >= MAX_SHARED_VALUES {
            format!("This run already shares {MAX_SHARED_VALUES} values, so {name} isn't kept.")
        } else {
            self.shared.insert(name.to_string(), (value.to_string(), shown));
            format!("Shared {name} with every host of the run.")
        };
        self.quiet_system(step, host, &note);
    }

    /// Set an output of the step at index `step`: `value` for later steps, `shown` for
    /// the record. Too long or one too many, it isn't kept, and the log says so.
    fn set_output(&mut self, step: usize, host: &str, name: &str, value: &str, shown: &str) {
        let shown = self.mask(shown);
        let outputs = self.outputs.entry(step).or_default();
        let note = if value.len() > MAX_OUTPUT_VALUE {
            outputs.remove(name);
            format!("The output {name} is longer than {} KB, so it isn't kept.", MAX_OUTPUT_VALUE / 1024)
        } else if !outputs.contains_key(name) && outputs.len() >= MAX_STEP_OUTPUTS {
            format!("This step already set {MAX_STEP_OUTPUTS} outputs, so {name} isn't kept.")
        } else {
            outputs.insert(name.to_string(), (value.to_string(), shown));
            format!("Set output {name}.")
        };
        self.quiet_system(step, host, &note);
    }

    /// Forget what the step at index `step` set, before it is tried again.
    fn clear_outputs(&mut self, step: usize) {
        self.outputs.remove(&step);
    }

    /// What the step at index `step` set, now that it has ended.
    fn take_outputs(&mut self, step: usize) -> BTreeMap<String, (String, String)> {
        self.outputs.remove(&step).unwrap_or_default()
    }

    /// A system line that gives way once the run is at its output limit.
    fn quiet_system(&mut self, step: usize, host: &str, text: &str) {
        if self.count < self.limit {
            self.emit(step, host, "system", text);
        }
    }

    /// A system line with secrets hidden, for text made from the runbook's values.
    fn note(&mut self, step: usize, host: &str, text: &str) {
        let text = self.mask(text);
        self.emit(step, host, "system", &text);
    }

    /// One output line, shown as it is with secrets hidden.
    fn line(&mut self, step: usize, host: &str, stream: &str, text: &str) {
        if self.count >= self.limit {
            if !self.truncated {
                self.truncated = true;
                if self.fail_on_limit {
                    self.limit_hit = true;
                    // Stops the step the same way a cancel does; the executor reports it as a failure.
                    let _ = self.live.cancel.send(true);
                } else {
                    self.emit(step, host, "system", &format!("Output limit of {} lines reached; further output is not kept.", self.limit));
                }
            }
            return;
        }
        let masked = self.mask(text);
        let text: String = masked.chars().take(MAX_LINE_CHARS).collect();
        let mut line = LogLine { step, host: host.into(), stream: stream.into(), line: text, ..Default::default() };
        if let Some(showing) = self.showing.get_mut(&step) {
            if let Some(shown) = &showing.shown {
                line.quiet = shown.is_quiet(&line.line);
                line.marks = shown.marks(&line.line);
            }
            // A block holds what the step printed on its standard output.
            if let Some((view, opened)) = showing.block.as_mut().filter(|_| stream == "stdout") {
                if *opened == 0 {
                    *opened = self.count + 1;
                }
                line.view = Some(*view);
                line.block = Some(*opened);
            }
        }
        self.store_line(line);
    }

    fn system(&mut self, step: usize, host: &str, text: &str) {
        self.emit(step, host, "system", text);
    }

    fn emit(&mut self, step: usize, host: &str, stream: &str, text: &str) {
        self.store_line(LogLine { step, host: host.into(), stream: stream.into(), line: text.into(), ..Default::default() });
    }

    /// Number the line, send it to whoever is watching, and keep it.
    fn store_line(&mut self, mut line: LogLine) {
        self.count += 1;
        line.seq = self.count;
        line.ts = now_ms();
        {
            // Hold the backlog lock while broadcasting so subscribers never miss or repeat a line.
            let mut lines = self.live.lines.lock().unwrap();
            lines.push(line.clone());
            let _ = self.live.tx.send(Event::Log(line.clone()));
        }
        self.pending.push(line);
        if self.pending.len() >= 200 || self.last_flush.elapsed() >= FLUSH_EVERY {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if let Err(err) = self.store.append_logs(&self.run_id, &self.pending) {
            tracing::error!(run_id = %self.run_id, error = %err, "saving output failed");
        }
        self.pending.clear();
        self.last_flush = Instant::now();
    }
}

/// Run one shell command to the end, a timeout or a cancel. Each output line goes to
/// `emit` as it is printed. A step on the server goes behind `wall`, with its work
/// folder its own.
pub async fn run_command(
    command: &str,
    workdir: &std::path::Path,
    env: &[(String, String)],
    timeout: Duration,
    cancel_rx: &mut watch::Receiver<bool>,
    wall: Option<&crate::isolation::Isolation>,
    mut emit: impl FnMut(&'static str, String),
) -> JobEnd {
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(command).current_dir(workdir).env_clear().envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    if let Some(wall) = wall
        && let Err(msg) = wall.wall(&mut cmd, &[workdir], &[])
    {
        return JobEnd::not_run(msg);
    }
    run_process(cmd, None, timeout, cancel_rx, &mut emit).await
}

/// Run `cmd` in a process group of its own, with `input` on its standard input, until it
/// ends, its timeout passes or the run is cancelled; then nothing of it is left running.
pub async fn run_process(mut cmd: Command, input: Option<Vec<u8>>, timeout: Duration, cancel_rx: &mut watch::Receiver<bool>, mut emit: impl FnMut(&'static str, String)) -> JobEnd {
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => return JobEnd::not_run(format!("Could not start the step: {err}")),
    };
    let pgid = child.id().map(|p| p as i32);
    // A program that never reads its input must not hold the step up.
    let writer = input.zip(child.stdin.take()).map(|(data, mut stdin)| {
        tokio::spawn(async move {
            let _ = stdin.write_all(&data).await;
            let _ = stdin.shutdown().await;
        })
    });
    let (tx, mut rx) = mpsc::channel::<(&'static str, String)>(1024);
    let readers = [
        child.stdout.take().map(|o| tokio::spawn(read_lines(o, "stdout", tx.clone()))),
        child.stderr.take().map(|e| tokio::spawn(read_lines(e, "stderr", tx.clone()))),
    ];
    drop(tx);

    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut kill_at: Option<tokio::time::Instant> = None;
    let mut end = End::Exited;
    let status = loop {
        let kill_timer = async {
            match kill_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some((stream, line)) = rx.recv() => emit(stream, line),
            status = child.wait() => break status.ok(),
            _ = &mut deadline, if kill_at.is_none() => {
                end = End::TimedOut;
                signal_group(pgid, libc::SIGTERM);
                kill_at = Some(tokio::time::Instant::now() + KILL_GRACE);
            }
            _ = wait_cancel(cancel_rx), if kill_at.is_none() => {
                end = End::Cancelled;
                signal_group(pgid, libc::SIGTERM);
                kill_at = Some(tokio::time::Instant::now() + KILL_GRACE);
            }
            _ = kill_timer => {
                signal_group(pgid, libc::SIGKILL);
                kill_at = Some(tokio::time::Instant::now() + Duration::from_secs(3600));
            }
        }
    };
    // Stop anything the step left running in its process group, then drain output.
    signal_group(pgid, libc::SIGKILL);
    let drain = async {
        while let Some((stream, line)) = rx.recv().await {
            emit(stream, line);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), drain).await;
    for r in readers.into_iter().flatten().chain(writer) {
        r.abort();
    }

    let exit_code = status.map(|s| s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0)));
    JobEnd { end, exit_code, error: None }
}

/// Run `cmd` with `input` on its standard input and give back what it wrote, as it wrote
/// it, up to `limit` bytes for each stream: more than that fails the command. With
/// `own_group` it runs in a process group of its own and nothing of it is left running.
pub async fn run_raw(mut cmd: Command, input: Vec<u8>, timeout: Duration, cancel_rx: &mut watch::Receiver<bool>, limit: usize, own_group: bool) -> (JobEnd, crate::hub::RawOutput) {
    use tokio::io::AsyncReadExt;
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if own_group {
        cmd.process_group(0);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => return (JobEnd::not_run(format!("Could not start the command: {err}")), Default::default()),
    };
    let pgid = if own_group { child.id().map(|p| p as i32) } else { None };
    // If whoever waits for this goes away, so does everything the command started.
    struct KillGroup(Option<i32>);
    impl Drop for KillGroup {
        fn drop(&mut self) {
            signal_group(self.0, libc::SIGKILL);
        }
    }
    let _kill = KillGroup(pgid);
    let writer = child.stdin.take().map(|mut stdin| {
        tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
            let _ = stdin.shutdown().await;
        })
    });
    // What was read so far stays here even if a reader has to be stopped.
    type Capture = Arc<Mutex<(Vec<u8>, bool)>>;
    fn capture(reader: Option<impl AsyncRead + Unpin + Send + 'static>, limit: usize) -> (Capture, Option<tokio::task::JoinHandle<()>>) {
        let kept: Capture = Arc::default();
        let into = kept.clone();
        let task = reader.map(|mut r| {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match r.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut k = into.lock().unwrap();
                            let room = limit.saturating_sub(k.0.len());
                            k.0.extend_from_slice(&buf[..n.min(room)]);
                            // Past the limit the rest is read and dropped, so the command isn't held up.
                            k.1 |= n > room;
                        }
                    }
                }
            })
        });
        (kept, task)
    }
    let (out, out_task) = capture(child.stdout.take(), limit);
    let (err, err_task) = capture(child.stderr.take(), limit);

    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut kill_at: Option<tokio::time::Instant> = None;
    let mut end = End::Exited;
    let status = loop {
        let kill_timer = async {
            match kill_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let mut stop = false;
        tokio::select! {
            status = child.wait() => break status.ok(),
            _ = &mut deadline, if kill_at.is_none() => { end = End::TimedOut; stop = true; }
            _ = wait_cancel(cancel_rx), if kill_at.is_none() => { end = End::Cancelled; stop = true; }
            _ = kill_timer => {
                signal_group(pgid, libc::SIGKILL);
                let _ = child.start_kill();
                kill_at = Some(tokio::time::Instant::now() + Duration::from_secs(3600));
            }
        }
        if stop {
            match pgid {
                Some(_) => signal_group(pgid, libc::SIGTERM),
                None => {
                    let _ = child.start_kill();
                }
            }
            kill_at = Some(tokio::time::Instant::now() + KILL_GRACE);
        }
    };
    signal_group(pgid, libc::SIGKILL);
    for task in [out_task, err_task].into_iter().flatten() {
        let stopper = task.abort_handle();
        if tokio::time::timeout(Duration::from_secs(2), task).await.is_err() {
            stopper.abort();
        }
    }
    if let Some(w) = writer {
        w.abort();
    }
    let (stdout, out_over) = std::mem::take(&mut *out.lock().unwrap());
    let (stderr, err_over) = std::mem::take(&mut *err.lock().unwrap());
    if end == End::Exited && (out_over || err_over) {
        return (JobEnd::not_run(format!("The command wrote more than {} MB, which is more than a call can bring back.", limit / (1024 * 1024))), Default::default());
    }
    let exit_code = status.map(|s| s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0)));
    (JobEnd { end, exit_code, error: None }, crate::hub::RawOutput { stdout, stderr })
}

/// The home folder of the user this process runs as: where calls run their commands.
pub fn home_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_dir()) {
        return home;
    }
    // A service started by systemd as root has no HOME in its environment.
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: the buffers are valid for their lengths, and `found` points into them only while they live.
    let dir = unsafe {
        if libc::getpwuid_r(libc::geteuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut found) == 0 && !found.is_null() && !pw.pw_dir.is_null() {
            Some(PathBuf::from(std::ffi::CStr::from_ptr(pw.pw_dir).to_string_lossy().into_owned()))
        } else {
            None
        }
    };
    dir.filter(|d| d.is_dir()).unwrap_or_else(|| PathBuf::from("/"))
}

/// The command a call runs where it lands: in the home folder, with a plain environment.
pub fn call_command(command: &str, env: &[(String, String)]) -> Command {
    let home = home_dir();
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(command).current_dir(&home).env_clear().env("PATH", SAFE_PATH).env("HOME", &home).env("LANG", "C.UTF-8").envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    cmd
}

fn signal_group(pgid: Option<i32>, signal: i32) {
    if let Some(pgid) = pgid {
        // SAFETY: plain syscall on a process group this server created.
        unsafe {
            libc::killpg(pgid, signal);
        }
    }
}

async fn read_lines(reader: impl AsyncRead + Unpin, stream: &'static str, tx: mpsc::Sender<(&'static str, String)>) {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf).trim_end_matches(['\n', '\r']).to_string();
                if tx.send((stream, text)).await.is_err() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Part, parts};

    #[test]
    fn a_step_that_runs_once_splits_the_others() {
        assert_eq!(parts(3, &[]), [Part::Hosts(0..3)]);
        assert_eq!(parts(5, &[4, 0, 1]), [Part::Once(0), Part::Once(1), Part::Hosts(2..4), Part::Once(4)]);
        assert_eq!(parts(4, &[2]), [Part::Hosts(0..2), Part::Once(2), Part::Hosts(3..4)]);
        assert_eq!(parts(1, &[0]), [Part::Once(0)]);
    }
}
