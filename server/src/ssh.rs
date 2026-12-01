//! Steps on hosts without the agent, over SSH with the system OpenSSH client.
//!
//! The step travels on SSH's standard input as a small shell script: its environment
//! (secrets and copied file content included) as quoted exports, so nothing secret is
//! on a command line. Host keys are pinned per host in the database: on first contact
//! `ssh-keyscan` fetches them (checked against keys the source gives, if any), and every
//! connection then requires exactly those keys.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::config::Ssh as SshConfig;
use crate::executor::wait_cancel;
use crate::hub::{End, JobEnd};
use crate::model::{JumpTarget, SshAuth, SshTarget, expected, fingerprint, normalize_key, now_ms};
use crate::store::Store;
use crate::template::shell_quote;

/// Printed by the remote script just before the step starts. Anything that fails before
/// it is SSH's or the script's own failure, not the step's.
const STARTED: &str = "\u{1e}opskills-started";
/// After a cancel or timeout closes standard input, how long the remote side gets to stop
/// the step before the connection is cut.
const STOP_GRACE: Duration = Duration::from_secs(15);
/// Lines kept from before the step starts, to explain a failure.
const EARLY_LINES: usize = 50;

/// How one attempt went, besides the step's own result.
#[derive(Debug, PartialEq)]
pub enum Contact {
    /// The step started on the host.
    Ran,
    /// SSH or the remote script failed before the step started.
    Failed(String),
    /// The host's key isn't the pinned one.
    KeyChanged,
    /// Cancelled or timed out before the step started.
    Stopped,
}

/// What a step needs on the remote side.
pub struct Step<'a> {
    pub run_id: &'a str,
    pub number: usize,
    pub command: &'a str,
    pub env: &'a [(String, String)],
    /// The last step on this host: remove the work folder after it.
    pub last: bool,
    /// Keep the work folder if this step fails (later steps still use it).
    pub keep_on_failure: bool,
}

/// The script SSH's remote shell reads on standard input. It is one `{ ... }` block, so
/// the shell reads all of it before running any of it and standard input is left to the
/// watcher, which stops the step when OpSkills closes it (cancel, timeout, lost server).
pub fn remote_script(step: &Step<'_>) -> String {
    // Standard input stays on fd 3 for the watcher: a background job's own standard
    // input is /dev/null in a non-interactive shell.
    let mut s = String::from("{\nexec 3<&0\numask 077\n");
    s.push_str(&format!("w=\"${{HOME:-/tmp}}/.opskills/work/{}\"\n", step.run_id.replace(|c: char| !(c.is_ascii_alphanumeric() || c == '-'), "")));
    s.push_str("mkdir -p \"$w\" && cd \"$w\" || { echo \"Could not use the work folder $w.\" >&2; exit 125; }\n");
    s.push_str(&format!("export HOME=\"$w\" PATH={} LANG=C.UTF-8\n", shell_quote(crate::executor::SAFE_PATH)));
    s.push_str(&format!("export OPSKILLS_RUN_ID={} OPSKILLS_STEP={}\n", shell_quote(step.run_id), step.number));
    for (k, v) in step.env {
        if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !k.starts_with(|c: char| c.is_ascii_digit()) {
            s.push_str(&format!("export {k}={}\n", shell_quote(v)));
        }
    }
    s.push_str(&format!("c={}\n", shell_quote(step.command)));
    s.push_str(&format!("printf '%s\\n' {}\n", shell_quote(STARTED)));
    // Its own process group where setsid exists, so a stop reaches what it started.
    s.push_str("if command -v setsid >/dev/null 2>&1; then setsid /bin/sh -c \"$c\" </dev/null 3<&- & else /bin/sh -c \"$c\" </dev/null 3<&- & fi\n");
    s.push_str("p=$!\n");
    s.push_str(
        "( while read -r _; do :; done; kill -s TERM -- \"-$p\" 2>/dev/null || kill -s TERM \"$p\"; sleep 5; kill -s KILL -- \"-$p\" 2>/dev/null || kill -s KILL \"$p\" ) <&3 >/dev/null 2>&1 &\n",
    );
    // Some shells report killed jobs on standard error; those lines aren't the step's.
    s.push_str("k=$!\nexec 3<&-\n{ wait \"$p\"; rc=$?; kill \"$k\"; wait \"$k\"; } 2>/dev/null\n");
    if step.last {
        s.push_str("cd / && rm -rf \"$w\"\n");
    } else if !step.keep_on_failure {
        s.push_str("[ \"$rc\" -eq 0 ] || { cd / && rm -rf \"$w\"; }\n");
    }
    s.push_str("exit \"$rc\"\n}\n");
    s
}

/// A folder for one connection's files (known hosts, key), readable only by OpSkills and
/// removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(root: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = root.join(format!("ssh-{}", uuid::Uuid::now_v7()));
        std::fs::DirBuilder::new().mode(0o700).recursive(true).create(&dir)?;
        Ok(Scratch(dir))
    }

    fn write(&self, name: &str, content: &str) -> std::io::Result<PathBuf> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.0.join(name);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        f.write_all(content.as_bytes())?;
        if !content.ends_with('\n') {
            f.write_all(b"\n")?;
        }
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The alias pinned keys are filed under, so a changed hostname or port doesn't matter.
fn alias(host_id: &str) -> String {
    format!("opskills-{host_id}")
}

/// A connection's jump host: where it is, the keys pinned for it, and its private key.
pub struct Via {
    pub jump: JumpTarget,
    pub keys: Vec<String>,
    pub credential: String,
}

/// The options every connection of ours has, to a host or to a jump host: no config
/// file, only the keys in `known_hosts` under `alias`, nothing forwarded, no agent.
/// `strict` is `yes`, or `accept-new` for the one connection that only fetches a key.
fn base_options(cfg: &SshConfig, known_hosts: &Path, alias: &str, strict: &str) -> Vec<String> {
    let mut args: Vec<String> = vec!["-F".into(), "/dev/null".into(), "-T".into()];
    for opt in [
        format!("StrictHostKeyChecking={strict}"),
        format!("UserKnownHostsFile={}", known_hosts.display()),
        "GlobalKnownHostsFile=/dev/null".into(),
        format!("HostKeyAlias={alias}"),
        "CheckHostIP=no".into(),
        "UpdateHostKeys=no".into(),
        format!("ConnectTimeout={}", cfg.connect_timeout_seconds.max(1)),
        "ServerAliveInterval=15".into(),
        "ServerAliveCountMax=3".into(),
        "LogLevel=ERROR".into(),
        "ForwardAgent=no".into(),
        "ForwardX11=no".into(),
        "ClearAllForwardings=yes".into(),
        "IdentitiesOnly=yes".into(),
        "IdentityAgent=none".into(),
    ] {
        args.extend(["-o".to_string(), opt]);
    }
    args
}

/// The command SSH runs to reach a host through `via`: our own `ssh` to the jump host,
/// which only passes the connection on (`-W`). OpenSSH's own `-J` would make that
/// connection with none of our options, so the jump host's key couldn't be pinned nor
/// its credential chosen. SSH fills in `%h` and `%p` and hands the line to `/bin/sh`.
fn proxy_command(cfg: &SshConfig, scratch: &Scratch, via: &Via) -> std::io::Result<String> {
    let alias = alias(&via.jump.id);
    let known: String = via.keys.iter().map(|k| format!("{alias} {k}\n")).collect();
    let known_hosts = scratch.write("jump_known_hosts", &known)?;
    let key = scratch.write("jump_key", &via.credential)?;
    let mut words = base_options(cfg, &known_hosts, &alias, "yes");
    words.extend(["-i".into(), key.display().to_string()]);
    for opt in ["BatchMode=yes", "PreferredAuthentications=publickey", "PasswordAuthentication=no", "KbdInteractiveAuthentication=no"] {
        words.extend(["-o".to_string(), opt.to_string()]);
    }
    words.extend(["-p".into(), via.jump.port.to_string(), "-l".into(), via.jump.user.clone(), "--".into(), via.jump.address.clone()]);
    // A `%` of ours must not read as one of SSH's tokens.
    let word = |w: &str| shell_quote(w).replace('%', "%%");
    let mut line = format!("{} -W '[%h]:%p'", word(&cfg.client));
    for w in &words {
        line.push(' ');
        line.push_str(&word(w));
    }
    Ok(line)
}

/// A fresh `ssh` command with nothing of the server's environment.
fn client(cfg: &SshConfig, scratch: &Scratch) -> Command {
    let mut cmd = Command::new(&cfg.client);
    cmd.env_clear().env("PATH", std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into())).env("HOME", &scratch.0).env("SHELL", "/bin/sh");
    cmd
}

/// The `ssh` command for one connection to `target`, trusting only `keys`, through
/// `via` when the host is behind a jump host.
#[allow(clippy::too_many_arguments)]
fn command(cfg: &SshConfig, scratch: &Scratch, host_id: &str, target: &SshTarget, keys: &[String], credential: &str, via: Option<&Via>, remote: Option<&str>) -> std::io::Result<Command> {
    let known: String = keys.iter().map(|k| format!("{} {k}\n", alias(host_id))).collect();
    let known_hosts = scratch.write("known_hosts", &known)?;
    let mut cmd = client(cfg, scratch);
    let o = |opt: String| ["-o".to_string(), opt];
    let mut args = base_options(cfg, &known_hosts, &alias(host_id), "yes");
    if let Some(via) = via {
        args.extend(o(format!("ProxyCommand={}", proxy_command(cfg, scratch, via)?)));
    }
    match target.auth {
        SshAuth::Key => {
            let key = scratch.write("key", credential)?;
            args.extend(["-i".into(), key.display().to_string()]);
            for opt in ["BatchMode=yes", "PreferredAuthentications=publickey", "PasswordAuthentication=no", "KbdInteractiveAuthentication=no"] {
                args.extend(o(opt.into()));
            }
        }
        SshAuth::Password => {
            // No terminal, so SSH asks the askpass program, which prints the password.
            let askpass = if cfg.askpass.is_empty() { std::env::current_exe()?.display().to_string() } else { cfg.askpass.clone() };
            cmd.env("SSH_ASKPASS", askpass).env("SSH_ASKPASS_REQUIRE", "force").env("DISPLAY", "none").env(ASKPASS_FLAG, "1").env(ASKPASS_VALUE, credential);
            for opt in ["BatchMode=no", "PreferredAuthentications=password,keyboard-interactive", "PubkeyAuthentication=no", "NumberOfPasswordPrompts=1"] {
                args.extend(o(opt.into()));
            }
        }
    }
    args.extend(["-p".into(), target.port.to_string(), "-l".into(), target.user.clone(), "--".into(), target.address.clone()]);
    // A step's script comes on standard input; a call's command is given here, and
    // standard input is the call's own.
    let shell = if target.sudo && target.user != "root" { "exec sudo -n -H /bin/sh" } else { "exec /bin/sh" };
    args.push(match remote {
        None => format!("{shell} -s"),
        Some(command) => format!("{shell} -c {}", shell_quote(command)),
    });
    cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    Ok(cmd)
}

/// Set for the askpass program, so the opskills binary knows to print the password.
pub const ASKPASS_FLAG: &str = "OPSKILLS_SSH_ASKPASS";
pub const ASKPASS_VALUE: &str = "OPSKILLS_SSH_PASSWORD";

/// When this binary runs as SSH's askpass program: print the password and exit.
pub fn askpass_mode() -> bool {
    if std::env::var(ASKPASS_FLAG).as_deref() == Ok("1") {
        println!("{}", std::env::var(ASKPASS_VALUE).unwrap_or_default());
        return true;
    }
    false
}

/// Run one step on `target`. `keys` are the host's pinned keys; `credential` is the
/// private key or password. Output lines go to `emit` as they arrive.
#[allow(clippy::too_many_arguments)]
pub async fn run_step(
    cfg: &SshConfig,
    work_root: &Path,
    host_id: &str,
    target: &SshTarget,
    keys: &[String],
    credential: &str,
    via: Option<&Via>,
    script: &str,
    timeout: Duration,
    cancel_rx: &mut watch::Receiver<bool>,
    mut emit: impl FnMut(&'static str, String),
) -> (JobEnd, Contact) {
    let scratch = match Scratch::new(work_root) {
        Ok(s) => s,
        Err(e) => return (JobEnd::not_run(format!("Could not prepare the SSH connection: {e}")), Contact::Failed(e.to_string())),
    };
    let mut child = match command(cfg, &scratch, host_id, target, keys, credential, via, None).and_then(|mut c| c.spawn()) {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("Could not start {}: {e}. Is the OpenSSH client installed on the OpSkills server?", cfg.client);
            return (JobEnd::not_run(msg.clone()), Contact::Failed(msg));
        }
    };
    let mut stdin = child.stdin.take();
    if let Some(i) = stdin.as_mut()
        && let Err(e) = i.write_all(script.as_bytes()).await
    {
        tracing::debug!(error = %e, "writing the step to ssh");
    }
    let (tx, mut rx) = mpsc::channel::<(&'static str, String)>(1024);
    let readers = [
        child.stdout.take().map(|o| tokio::spawn(read_lines(o, "stdout", tx.clone()))),
        child.stderr.take().map(|e| tokio::spawn(read_lines(e, "stderr", tx.clone()))),
    ];
    drop(tx);

    let mut started = false;
    let mut early: Vec<(&'static str, String)> = Vec::new();
    let mut handle = |stream: &'static str, line: String, started: &mut bool, early: &mut Vec<(&'static str, String)>| {
        if *started {
            emit(stream, line);
        } else if stream == "stdout" && line == STARTED {
            *started = true;
            // Lines the step wrote before the marker was read (another stream) are its own.
            for (s, l) in early.drain(..) {
                emit(s, l);
            }
        } else if early.len() < EARLY_LINES {
            early.push((stream, line));
        }
    };
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut cut_at: Option<tokio::time::Instant> = None;
    let mut end = End::Exited;
    let status = loop {
        let cut_timer = async {
            match cut_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some((stream, line)) = rx.recv() => handle(stream, line, &mut started, &mut early),
            status = child.wait() => break status.ok(),
            _ = &mut deadline, if cut_at.is_none() => {
                end = End::TimedOut;
                stdin = None;
                cut_at = Some(tokio::time::Instant::now() + STOP_GRACE);
            }
            _ = wait_cancel(cancel_rx), if cut_at.is_none() => {
                end = End::Cancelled;
                stdin = None;
                cut_at = Some(tokio::time::Instant::now() + STOP_GRACE);
            }
            _ = cut_timer => {
                let _ = child.start_kill();
                cut_at = Some(tokio::time::Instant::now() + Duration::from_secs(3600));
            }
        }
    };
    drop(stdin);
    let drain = async {
        while let Some((stream, line)) = rx.recv().await {
            handle(stream, line, &mut started, &mut early);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), drain).await;
    for r in readers.into_iter().flatten() {
        r.abort();
    }
    let code = status.and_then(|s| {
        use std::os::unix::process::ExitStatusExt;
        s.code().or_else(|| s.signal().map(|n| 128 + n))
    });
    if started {
        return (JobEnd { end, exit_code: code, error: None }, Contact::Ran);
    }
    if end != End::Exited {
        return (JobEnd { end, exit_code: None, error: None }, Contact::Stopped);
    }
    let text: Vec<&str> = early.iter().map(|(_, l)| l.as_str()).filter(|l| !l.trim().is_empty() && !l.starts_with("@@@")).collect();
    // The jump host's trouble first: its changed key reads much like the host's own.
    if let Some(why) = via.and_then(|v| jump_problem(&text.join("\n"), v, target)) {
        return (JobEnd::not_run(format!("Could not run the step over SSH ({}): {why}.", target.label())), Contact::Failed(why));
    }
    if text.iter().any(|l| l.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") || l.contains("Host key verification failed")) {
        return (JobEnd::not_run(String::new()), Contact::KeyChanged);
    }
    let why = if text.is_empty() { format!("SSH exited with code {}", code.unwrap_or(-1)) } else { text[text.len().saturating_sub(3)..].join(" ") };
    let mut msg = format!("Could not run the step over SSH ({}): {why}", target.label());
    if why.contains("sudo") && why.contains("password") {
        msg.push_str(" Allow this user to run sudo without a password, or connect as root.");
    }
    (JobEnd::not_run(msg.clone()), Contact::Failed(why))
}

/// A call over SSH: run `command_text` on `target` with `input` on its standard input,
/// and bring back what it wrote as it wrote it. SSH's own failures (no connection, a
/// changed host key, a refused login) come back as an error, not as the command's.
#[allow(clippy::too_many_arguments)]
pub async fn call(
    cfg: &SshConfig,
    work_root: &Path,
    host_id: &str,
    target: &SshTarget,
    keys: &[String],
    credential: &str,
    via: Option<&Via>,
    command_text: &str,
    input: Vec<u8>,
    timeout: Duration,
    cancel_rx: &mut watch::Receiver<bool>,
    limit: usize,
) -> (Result<(i32, crate::hub::RawOutput), String>, Contact) {
    let scratch = match Scratch::new(work_root) {
        Ok(s) => s,
        Err(e) => return (Err(format!("Could not prepare the SSH connection: {e}")), Contact::Failed(e.to_string())),
    };
    let cmd = match command(cfg, &scratch, host_id, target, keys, credential, via, Some(command_text)) {
        Ok(c) => c,
        Err(e) => return (Err(format!("Could not prepare the SSH connection: {e}")), Contact::Failed(e.to_string())),
    };
    let (end, raw) = crate::executor::run_raw(cmd, input, timeout, cancel_rx, limit, false).await;
    match (end.end, end.exit_code) {
        (End::Exited, Some(code)) if code != 255 => (Ok((code, raw)), Contact::Ran),
        // 255 is SSH's own exit code: what it wrote says why.
        (End::Exited, Some(_)) => {
            let text = String::from_utf8_lossy(&raw.stderr);
            if let Some(why) = via.and_then(|v| jump_problem(&text, v, target)) {
                return (Err(format!("could not be reached over SSH ({}): {why}", target.label())), Contact::Failed(why));
            }
            if text.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") || text.contains("Host key verification failed") {
                return (Err("its SSH host key is no longer the one pinned for it. Nothing was sent to it. If the change is expected, an Admin can accept the new key on the Hosts page.".into()), Contact::KeyChanged);
            }
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with("@@@")).collect();
            let why = if lines.is_empty() { "SSH exited with code 255".to_string() } else { lines[lines.len().saturating_sub(3)..].join(" ") };
            (Err(format!("could not be reached over SSH ({}): {why}", target.label())), Contact::Failed(why))
        }
        (End::TimedOut, _) => (Err("the command took longer than its timeout and was stopped.".into()), Contact::Stopped),
        (End::Cancelled, _) => (Err("the call was cancelled.".into()), Contact::Stopped),
        _ => {
            let why = end.error.unwrap_or_else(|| format!("Could not start {}. Is the OpenSSH client installed on the OpSkills server?", cfg.client));
            (Err(why.clone()), Contact::Failed(why))
        }
    }
}

/// Keep how a connection to a host went, for the Hosts page. A changed key is audited
/// once, while `keys` are still the pinned ones.
pub fn record_contact(store: &Store, workspace: &str, host_id: &str, host_name: &str, contact: &Contact, keys: &[String]) {
    if *contact == Contact::Stopped {
        return;
    }
    let mut first_change = false;
    let _ = store.update_ssh_host(host_id, |s| match contact {
        Contact::Ran => {
            s.last_ok = Some(now_ms());
            s.last_error = None;
        }
        Contact::Failed(why) => s.last_error = Some(why.clone()),
        Contact::KeyChanged if s.keys == keys => {
            first_change = s.key_changed_at.is_none();
            s.key_changed_at.get_or_insert(now_ms());
            s.last_error = Some("The host key changed since it was pinned.".into());
        }
        Contact::KeyChanged | Contact::Stopped => {}
    });
    if first_change {
        let fps: Vec<String> = keys.iter().filter_map(|k| fingerprint(k)).collect();
        crate::audit::record_in(
            store,
            &crate::audit::By::system("SSH"),
            Some(workspace),
            "host.ssh_key_changed",
            Some(crate::model::AuditTarget::new("host", host_id, host_name)),
            Some(format!("pinned {}", fps.join(", "))),
        );
    }
}

async fn read_lines(reader: impl tokio::io::AsyncRead + Unpin, stream: &'static str, tx: mpsc::Sender<(&'static str, String)>) {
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

/// The public keys `address` presents now, as `type base64`.
pub async fn keyscan(cfg: &SshConfig, address: &str, port: u16) -> Result<Vec<String>, String> {
    let wait = cfg.connect_timeout_seconds.max(1);
    let out = Command::new(&cfg.keyscan)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()))
        .args(["-T", &wait.to_string(), "-p", &port.to_string(), "--", address])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(wait + 10), out)
        .await
        .map_err(|_| "fetching its SSH keys took too long".to_string())?
        .map_err(|e| format!("could not start {}: {e}", cfg.keyscan))?;
    let mut keys: Vec<String> = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = line.split_whitespace();
        if line.starts_with('#') || parts.next().is_none() {
            continue;
        }
        if let Some(k) = normalize_key(&parts.collect::<Vec<_>>().join(" "))
            && !keys.contains(&k)
        {
            keys.push(k);
        }
    }
    if keys.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr).lines().rev().find(|l| !l.starts_with('#') && !l.trim().is_empty()).unwrap_or("no answer").to_string();
        return Err(format!("could not get its SSH host keys: {err}"));
    }
    Ok(keys)
}

/// Why a connection through `via` failed, when what SSH said puts it at the jump host.
fn jump_problem(said: &str, via: &Via, target: &SshTarget) -> Option<String> {
    let jump = &via.jump;
    if said.contains(&alias(&jump.id)) {
        return Some(format!(
            "the SSH host key of the jump host {} is not the one pinned for it, so nothing was sent through it. If the change is expected, an Admin can forget the pinned key in the settings of the inventory source {}",
            jump.label(),
            jump.source
        ));
    }
    if said.lines().any(|l| l.trim_start().starts_with(&format!("{}@{}: Permission denied", jump.user, jump.address))) {
        return Some(format!("the jump host {} refused the sign-in. Check the key in the secret {} and the user", jump.label(), jump.secret));
    }
    if said.contains("stdio forwarding failed") {
        return Some(format!("the jump host {} could not connect to {} port {}", jump.label(), target.address, target.port));
    }
    None
}

/// The jump host of `target`, ready for a connection: its key from the vault, and the
/// host keys to trust for it, pinned on first contact like any host's. `None` when the
/// host is reached directly.
pub async fn via(cfg: &SshConfig, store: &Store, vault: &crate::vault::Vault, workspace: &str, target: &SshTarget) -> Result<Option<Via>, String> {
    let Some(jump) = &target.jump else { return Ok(None) };
    let credential = crate::secret_refs::value(store, vault, workspace, &jump.secret).map_err(|e| format!("the jump host's SSH secret: {e}"))?;
    let state = store.ssh_host(&jump.id).map_err(|e| e.to_string())?;
    if !state.keys.is_empty() {
        return Ok(Some(Via { jump: jump.clone(), keys: state.keys, credential }));
    }
    let found = keyscan(cfg, &jump.address, jump.port).await.map_err(|e| format!("the jump host {}: {e}", jump.label()))?;
    let keep: Vec<String> = if jump.expected_keys.is_empty() { found.clone() } else { found.iter().filter(|k| expected(k, &jump.expected_keys)).cloned().collect() };
    if keep.is_empty() {
        let fps: Vec<String> = found.iter().filter_map(|k| fingerprint(k)).collect();
        return Err(format!("the SSH host keys of the jump host {} ({}) don't match the ones its inventory source gives, so nothing was sent through it", jump.label(), fps.join(", ")));
    }
    let mut pinned_now: Option<Vec<String>> = None;
    let state = store
        .update_ssh_host(&jump.id, |s| {
            if s.keys.is_empty() {
                s.keys = keep.clone();
                s.pinned_at = Some(now_ms());
                s.pinned_by = Some(if jump.expected_keys.is_empty() { "first connection".into() } else { "inventory source".into() });
                s.key_changed_at = None;
                pinned_now = Some(keep.iter().filter_map(|k| fingerprint(k)).collect());
            }
        })
        .map_err(|e| e.to_string())?;
    if let Some(fps) = pinned_now {
        crate::audit::record_in(
            store,
            &crate::audit::By::system("SSH"),
            Some(workspace),
            "inventory_source.jump_key_pin",
            Some(crate::model::AuditTarget::new("inventory_source", &jump.source_id, &jump.source)),
            Some(format!("{}: {}", jump.label(), fps.join(", "))),
        );
    }
    Ok(Some(Via { jump: jump.clone(), keys: state.keys, credential }))
}

/// The key a host behind a jump host presents now. `ssh-keyscan` can't go through a
/// jump host, so this is a connection of ours that stops after the key exchange: it
/// takes the host's key into an empty known-hosts file and then offers no way to sign
/// in, so no credential reaches a host whose key isn't trusted yet.
async fn keys_through(cfg: &SshConfig, work_root: &Path, target: &SshTarget, via: &Via) -> Result<Vec<String>, String> {
    const ALIAS: &str = "opskills-first-contact";
    let prepare = || -> std::io::Result<(Scratch, PathBuf, Command)> {
        let scratch = Scratch::new(work_root)?;
        let known_hosts = scratch.write("first_known_hosts", "")?;
        let mut args = base_options(cfg, &known_hosts, ALIAS, "accept-new");
        for opt in ["HashKnownHosts=no", "BatchMode=yes", "PreferredAuthentications=none", "PubkeyAuthentication=no", "PasswordAuthentication=no", "KbdInteractiveAuthentication=no"] {
            args.extend(["-o".to_string(), opt.to_string()]);
        }
        args.extend(["-o".to_string(), format!("ProxyCommand={}", proxy_command(cfg, &scratch, via)?)]);
        args.extend(["-p".into(), target.port.to_string(), "-l".into(), target.user.clone(), "--".into(), target.address.clone(), "true".into()]);
        let mut cmd = client(cfg, &scratch);
        cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
        Ok((scratch, known_hosts, cmd))
    };
    let (_scratch, known_hosts, mut cmd) = prepare().map_err(|e| format!("could not prepare the SSH connection: {e}"))?;
    let wait = cfg.connect_timeout_seconds.max(1) * 2 + 10;
    let out = tokio::time::timeout(Duration::from_secs(wait), cmd.output())
        .await
        .map_err(|_| "fetching its SSH keys through the jump host took too long".to_string())?
        .map_err(|e| format!("could not start {}: {e}", cfg.client))?;
    let mut keys: Vec<String> = Vec::new();
    for line in std::fs::read_to_string(&known_hosts).unwrap_or_default().lines() {
        if let Some(k) = line.strip_prefix(ALIAS).and_then(|rest| normalize_key(rest.trim()))
            && !keys.contains(&k)
        {
            keys.push(k);
        }
    }
    if keys.is_empty() {
        let said = String::from_utf8_lossy(&out.stderr);
        if let Some(why) = jump_problem(&said, via, target) {
            return Err(why);
        }
        let err = said.lines().rev().find(|l| !l.trim().is_empty() && !l.starts_with("@@@")).unwrap_or("no answer").to_string();
        return Err(format!("could not get its SSH host keys through the jump host {}: {err}", via.jump.label()));
    }
    Ok(keys)
}

/// The public keys `target` presents now: asked directly, or through its jump host.
pub async fn presented_keys(cfg: &SshConfig, work_root: &Path, target: &SshTarget, via: Option<&Via>) -> Result<Vec<String>, String> {
    match via {
        None => keyscan(cfg, &target.address, target.port).await,
        Some(via) => keys_through(cfg, work_root, target, via).await,
    }
}

/// The keys to trust for `host_id`: the pinned ones, or on first contact the keys it
/// presents now, checked against those its source gives. Returns the keys and, when
/// they were just pinned, their fingerprints.
pub async fn trusted_keys(cfg: &SshConfig, store: &Store, work_root: &Path, host_id: &str, target: &SshTarget, via: Option<&Via>) -> Result<(Vec<String>, Option<Vec<String>>), String> {
    let state = store.ssh_host(host_id).map_err(|e| e.to_string())?;
    if !state.keys.is_empty() {
        return Ok((state.keys, None));
    }
    let found = presented_keys(cfg, work_root, target, via).await?;
    let keep: Vec<String> = if target.expected_keys.is_empty() { found.clone() } else { found.iter().filter(|k| expected(k, &target.expected_keys)).cloned().collect() };
    if keep.is_empty() {
        let fps: Vec<String> = found.iter().filter_map(|k| fingerprint(k)).collect();
        return Err(format!("its SSH host keys ({}) don't match the ones its inventory source gives, so nothing was sent to it", fps.join(", ")));
    }
    let mut pinned_now = None;
    let state = store
        .update_ssh_host(host_id, |s| {
            // Another step may have pinned keys in the meantime: those win.
            if s.keys.is_empty() {
                s.keys = keep.clone();
                s.pinned_at = Some(now_ms());
                s.pinned_by = Some(if target.expected_keys.is_empty() { "first connection".into() } else { "inventory source".into() });
                s.key_changed_at = None;
                pinned_now = Some(keep.iter().filter_map(|k| fingerprint(k)).collect());
            }
        })
        .map_err(|e| e.to_string())?;
    Ok((state.keys, pinned_now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_remote_script_quotes_everything_and_cleans_up() {
        let env = vec![("DB_PASSWORD".to_string(), "it's $secret".to_string()), ("BAD-NAME".to_string(), "x".to_string())];
        let script = remote_script(&Step { run_id: "0190-ab", number: 2, command: "echo 'hi' && exit 3", env: &env, last: true, keep_on_failure: false });
        assert!(script.starts_with("{\n") && script.ends_with("}\n"));
        assert!(script.contains("export DB_PASSWORD='it'\\''s $secret'"));
        assert!(!script.contains("BAD-NAME"));
        assert!(script.contains("c='echo '\\''hi'\\'' && exit 3'"));
        assert!(script.contains("rm -rf \"$w\""));
        let keep = remote_script(&Step { run_id: "r", number: 1, command: "true", env: &[], last: false, keep_on_failure: true });
        assert!(!keep.contains("rm -rf"));
    }
}
