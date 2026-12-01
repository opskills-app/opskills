//! The bridge: lets a plugin's step run commands on hosts through OpSkills.
//!
//! A step whose plugin asks for it gets a token for as long as it runs. With it the
//! plugin's program calls this server, which runs each command on the host the way it
//! runs steps: through the host's agent, over SSH with the host's pinned keys, or here
//! for the server itself. So a tool like Ansible reaches hosts without a login of its
//! own: SSH keys and passwords never leave the vault, and the token covers only the
//! hosts the step may reach, only while the step runs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use tokio::sync::watch;

use crate::hub::{AgentMsg, CALLS_SINCE, CONTACT_TIMEOUT, End, Hub, Job, PICKUP_TIMEOUT, RawOutput, Slot};
use crate::model::{LOCAL_HOST_ID, RunHost, parse_version};
use crate::store::Store;
use crate::vault::Vault;

/// The most a call can send to a command, and bring back from each of its streams.
pub const MAX_BYTES: usize = 32 * 1024 * 1024;
/// The largest request that carries such data: base64 of an input or of both outputs.
pub const MAX_BODY: usize = MAX_BYTES / 3 * 4 * 2 + 1024 * 1024;
/// The longest command line of a call.
const MAX_COMMAND: usize = 256 * 1024;
/// A call's timeout when it gives none, and the longest it can ask for.
const DEFAULT_TIMEOUT: u64 = 600;
const MAX_TIMEOUT: u64 = 86_400;

/// What a token allows: commands on these hosts, for this run.
pub struct Grant {
    pub run_id: String,
    pub workspace: String,
    pub hosts: Vec<RunHost>,
}

/// A token and its grant; the grant ends when this is dropped.
pub struct Granted {
    bridge: Arc<Bridge>,
    key: String,
    pub token: String,
}

impl Drop for Granted {
    fn drop(&mut self) {
        self.bridge.grants.lock().unwrap().remove(&self.key);
    }
}

/// Why a call didn't run its command to the end.
#[derive(Debug, PartialEq)]
pub enum CallError {
    /// The request itself is wrong.
    Bad(String),
    /// The token doesn't cover the host.
    NoHost(String),
    /// The host can't take calls as it is: its agent is too old.
    Refused(String),
    /// The host couldn't be reached, or the call was lost.
    Unreachable(String),
    TimedOut(String),
}

/// What a call's command did.
#[derive(Debug, PartialEq)]
pub struct Answer {
    pub exit_code: i32,
    pub output: RawOutput,
}

type Lister = Box<dyn Fn(&str) -> anyhow::Result<Vec<RunHost>> + Send + Sync>;

pub struct Bridge {
    store: Arc<Store>,
    vault: Arc<Vault>,
    hub: Arc<Hub>,
    ssh: crate::config::Ssh,
    work_root: PathBuf,
    /// Grants by the SHA-256 of their token. In this process's memory: several servers
    /// sharing a database would have to share these, or send a call to the server that
    /// runs the step.
    grants: Mutex<HashMap<String, Arc<Grant>>>,
    /// Where a plugin on this server reaches this server's API.
    url: Mutex<String>,
    /// Lists every host of a workspace that a run could reach.
    lister: OnceLock<Lister>,
}

impl Bridge {
    pub fn new(store: Arc<Store>, vault: Arc<Vault>, hub: Arc<Hub>, ssh: crate::config::Ssh, work_root: PathBuf, listen: &str) -> Arc<Self> {
        Arc::new(Bridge { store, vault, hub, ssh, work_root, grants: Mutex::default(), url: Mutex::new(own_address(listen)), lister: OnceLock::new() })
    }

    /// The address plugins on this server call, like `http://127.0.0.1:8080`.
    pub fn url(&self) -> String {
        self.url.lock().unwrap().clone()
    }

    pub fn set_url(&self, url: String) {
        *self.url.lock().unwrap() = url;
    }

    pub fn set_lister(&self, lister: impl Fn(&str) -> anyhow::Result<Vec<RunHost>> + Send + Sync + 'static) {
        let _ = self.lister.set(Box::new(lister));
    }

    /// Every host of `workspace` a run could reach now: with an agent, or over SSH.
    pub fn workspace_hosts(&self, workspace: &str) -> anyhow::Result<Vec<RunHost>> {
        match self.lister.get() {
            Some(list) => list(workspace),
            None => Ok(vec![]),
        }
    }

    /// A token for commands on `hosts`, good until what comes back is dropped.
    pub fn grant(self: &Arc<Self>, run_id: &str, workspace: &str, hosts: Vec<RunHost>) -> Granted {
        let token = format!("osb_{}", crate::auth::new_token());
        let key = crate::auth::token_hash(&token);
        self.grants.lock().unwrap().insert(key.clone(), Arc::new(Grant { run_id: run_id.into(), workspace: workspace.into(), hosts }));
        Granted { bridge: self.clone(), key, token }
    }

    /// The grant of `token`, while its step runs.
    pub fn granted(&self, token: &str) -> Option<Arc<Grant>> {
        if !token.starts_with("osb_") {
            return None;
        }
        self.grants.lock().unwrap().get(&crate::auth::token_hash(token)).cloned()
    }

    /// Run `command` on `host` (an id or a name among the grant's hosts) with `input` on
    /// its standard input, as root through the agent, as the SSH user (root with sudo,
    /// if the host says so) over SSH, or as the server's own user here.
    pub async fn call(&self, grant: &Grant, host: &str, command: &str, input: Vec<u8>, timeout_seconds: Option<u64>) -> Result<Answer, CallError> {
        let target = grant
            .hosts
            .iter()
            .find(|h| h.id == host)
            .or_else(|| grant.hosts.iter().find(|h| h.name == host))
            .ok_or_else(|| CallError::NoHost(format!("{host} isn't a host this step can reach.")))?;
        if command.trim().is_empty() || command.len() > MAX_COMMAND || command.contains('\0') {
            return Err(CallError::Bad("A call needs a command of at most 256 KB.".into()));
        }
        if input.len() > MAX_BYTES {
            return Err(CallError::Bad(format!("A call's input can be at most {} MB.", MAX_BYTES / (1024 * 1024))));
        }
        let timeout = Duration::from_secs(timeout_seconds.unwrap_or(DEFAULT_TIMEOUT).clamp(1, MAX_TIMEOUT));
        if target.id == LOCAL_HOST_ID {
            // Stops with the call: dropping the sender changes nothing, dropping this future kills the command.
            let (_keep, mut never) = watch::channel(false);
            let (end, output) = crate::executor::run_raw(crate::executor::call_command(command, &[]), input, timeout, &mut never, MAX_BYTES, true).await;
            return match (end.end, end.exit_code) {
                (End::Exited, Some(code)) => Ok(Answer { exit_code: code, output }),
                (End::TimedOut, _) => Err(CallError::TimedOut(format!("The command on {} took longer than its timeout and was stopped.", target.name))),
                _ => Err(CallError::Unreachable(end.error.unwrap_or_else(|| format!("The command on {} didn't run.", target.name)))),
            };
        }
        match &target.ssh {
            Some(ssh) => self.over_ssh(grant, target, ssh, command, input, timeout).await,
            None => self.through_agent(grant, target, command, input, timeout).await,
        }
    }

    /// A call the server makes for itself, to one enrolled host: to put a plugin's files
    /// there before running it.
    pub async fn call_agent(&self, run_id: &str, workspace: &str, host: &RunHost, command: &str, input: Vec<u8>, timeout_seconds: u64) -> Result<Answer, CallError> {
        let grant = Grant { run_id: run_id.into(), workspace: workspace.into(), hosts: vec![host.clone()] };
        self.through_agent(&grant, host, command, input, Duration::from_secs(timeout_seconds.clamp(1, MAX_TIMEOUT))).await
    }

    async fn over_ssh(&self, grant: &Grant, host: &RunHost, target: &crate::model::SshTarget, command: &str, input: Vec<u8>, timeout: Duration) -> Result<Answer, CallError> {
        let unreachable = |why: String| CallError::Unreachable(format!("{}: {why}", host.name));
        let credential =
            crate::secret_refs::value(&self.store, &self.vault, &grant.workspace, &target.secret).map_err(|e| unreachable(format!("its SSH secret can't be used: {e} (its inventory source's SSH secret).")))?;
        let via = crate::ssh::via(&self.ssh, &self.store, &self.vault, &grant.workspace, target).await.map_err(|e| unreachable(format!("could not be reached over SSH ({}): {e}.", target.label())))?;
        let (keys, pinned) = crate::ssh::trusted_keys(&self.ssh, &self.store, &self.work_root, &host.id, target, via.as_ref()).await.map_err(|e| {
            let _ = self.store.update_ssh_host(&host.id, |s| s.last_error = Some(e.clone()));
            unreachable(format!("could not be reached over SSH ({}): {e}.", target.label()))
        })?;
        if let Some(fingerprints) = pinned {
            crate::audit::record_in(
                &self.store,
                &crate::audit::By::system("SSH"),
                Some(&grant.workspace),
                "host.ssh_key_pin",
                Some(crate::model::AuditTarget::new("host", &host.id, &host.name)),
                Some(fingerprints.join(", ")),
            );
        }
        let (_keep, mut never) = watch::channel(false);
        let (result, contact) = crate::ssh::call(&self.ssh, &self.work_root, &host.id, target, &keys, &credential, via.as_ref(), command, input, timeout, &mut never, MAX_BYTES).await;
        crate::ssh::record_contact(&self.store, &grant.workspace, &host.id, &host.name, &contact, &keys);
        match result {
            Ok((exit_code, output)) => Ok(Answer { exit_code, output }),
            Err(why) if contact == crate::ssh::Contact::Stopped && why.contains("timeout") => Err(CallError::TimedOut(format!("{}: {why}", host.name))),
            Err(why) => Err(unreachable(why.replace(credential.as_str(), crate::model::MASK))),
        }
    }

    async fn through_agent(&self, grant: &Grant, host: &RunHost, command: &str, input: Vec<u8>, timeout: Duration) -> Result<Answer, CallError> {
        let name = &host.name;
        let stored = self.store.stored_host(&host.id).map_err(|e| CallError::Unreachable(e.to_string()))?.ok_or_else(|| CallError::Unreachable(format!("{name} is no longer enrolled.")))?;
        let version = &stored.host.agent_version;
        if parse_version(version).is_none_or(|v| v < CALLS_SINCE) {
            return Err(CallError::Refused(format!(
                "The agent on {name} is version {version}; this needs {}.{}.{} or later. Upgrade the opskills-agent package on that host.",
                CALLS_SINCE.0, CALLS_SINCE.1, CALLS_SINCE.2
            )));
        }
        if input.len() > crate::hub::OLD_AGENT_INPUT && parse_version(version).is_none_or(|v| v < crate::hub::LARGE_JOBS_SINCE) {
            let (a, b, c) = crate::hub::LARGE_JOBS_SINCE;
            return Err(CallError::Refused(format!("The agent on {name} is version {version}, which takes up to 7 MB of input; more needs {a}.{b}.{c} or later. Upgrade the opskills-agent package on that host.")));
        }
        let job = Job {
            id: uuid::Uuid::now_v7().to_string(),
            run_id: grant.run_id.clone(),
            step: 0,
            command: command.to_string(),
            env: vec![],
            timeout_seconds: timeout.as_secs(),
            last: false,
            keep_on_failure: true,
            stdin: Some(base64::engine::general_purpose::STANDARD.encode(&input)),
            raw: true,
        };
        drop(input);
        let job_id = job.id.clone();
        let (slot, mut rx) = self.hub.dispatch(&host.id, job);
        // Whatever ends this call, the agent is told to stop and the server forgets the job.
        let _release = Release { hub: &self.hub, slot, job_id };
        let queued = Instant::now();
        let mut acked: Option<Instant> = None;
        let mut contact = Instant::now();
        let mut output = RawOutput::default();
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                biased;
                msg = rx.recv() => match msg {
                    Some(AgentMsg::Picked) => {}
                    Some(AgentMsg::Output(_) | AgentMsg::Heartbeat) => {
                        contact = Instant::now();
                        acked.get_or_insert(contact);
                    }
                    Some(AgentMsg::Raw(raw)) => output = raw,
                    Some(AgentMsg::Finished(end)) => {
                        return match (end.end, end.exit_code) {
                            (End::Exited, Some(code)) => Ok(Answer { exit_code: code, output }),
                            (End::TimedOut, _) => Err(CallError::TimedOut(format!("The command on {name} took longer than its timeout and was stopped."))),
                            _ => Err(CallError::Unreachable(format!("{name}: {}", end.error.unwrap_or_else(|| "the command didn't run.".into())))),
                        };
                    }
                    None => return Err(CallError::Unreachable(format!("Lost contact with the agent on {name}."))),
                },
                _ = tick.tick() => {
                    let now = Instant::now();
                    match acked {
                        None if now - queued > PICKUP_TIMEOUT => {
                            return Err(CallError::Unreachable(format!("{name} didn't take the call. Check that it is online and that the opskills-agent service is running on it.")));
                        }
                        Some(_) if now - contact > CONTACT_TIMEOUT => return Err(CallError::Unreachable(format!("Lost contact with the agent on {name}."))),
                        Some(first) if now - first > timeout + Duration::from_secs(30) => return Err(CallError::TimedOut(format!("The command on {name} took longer than its timeout."))),
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Where a program on this machine reaches a server listening on `listen`: on the
/// loopback address when it listens on every address, on its one address otherwise.
fn own_address(listen: &str) -> String {
    match listen.parse::<std::net::SocketAddr>() {
        Ok(addr) if addr.ip().is_unspecified() => format!("http://{}:{}", if addr.is_ipv4() { "127.0.0.1" } else { "[::1]" }, addr.port()),
        Ok(addr) => format!("http://{addr}"),
        Err(_) => "http://127.0.0.1:8080".into(),
    }
}

struct Release<'a> {
    hub: &'a Hub,
    slot: Arc<Slot>,
    job_id: String,
}

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.slot.cancel.store(true, Ordering::SeqCst);
        self.hub.release(&self.job_id);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_plugin_reaches_the_server_where_it_listens() {
        for (listen, want) in [("0.0.0.0:8080", "http://127.0.0.1:8080"), ("[::]:9000", "http://[::1]:9000"), ("10.0.0.5:8443", "http://10.0.0.5:8443"), ("127.0.0.1:18089", "http://127.0.0.1:18089"), ("nonsense", "http://127.0.0.1:8080")] {
            assert_eq!(super::own_address(listen), want);
        }
    }
}
