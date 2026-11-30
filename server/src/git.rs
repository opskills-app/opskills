//! Fetching a workspace's runbook files with the system's Git program.
//!
//! OpSkills keeps a bare repository per workspace under the data folder and never checks
//! anything out. Files are read from Git's object store, so a symlink in the repository
//! is never followed, and nothing a repository contains is ever run: no hooks, no
//! filters, no configuration of its own. Git is allowed two ways out, HTTPS and SSH, and
//! signs in with a secret from the vault that never appears on a command line.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::{Git as GitConfig, Ssh as SshConfig};
use crate::model::{ssh_host, GitCommit, GitSync, Transport};
use crate::template::shell_quote;

/// The largest runbook file read from a repository, and the most they may come to.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
/// The most YAML files looked at in the folder.
pub const MAX_FILES: usize = 2000;

/// The ref the fetched branch is kept under in the workspace's own repository.
const HEAD: &str = "refs/opskills/head";

/// What OpSkills signs in to the repository with.
pub enum Credential {
    None,
    Token { username: String, password: String },
    /// A private key, and the host keys the server may present.
    SshKey { key: String, host_keys: Vec<String> },
}

/// A repository's branch as last fetched: its newest commit and the runbook files in
/// the folder.
#[derive(Debug)]
pub struct Fetched {
    pub commit: GitCommit,
    /// `(path in the repository, text)` of every runbook file, ordered by path.
    pub files: Vec<(String, String)>,
    /// YAML files in the folder that aren't runbook files, and so were left alone.
    pub other_files: usize,
}

/// Set for the askpass program, so the opskills binary knows to answer Git's questions.
pub const ASKPASS_FLAG: &str = "OPSKILLS_GIT_ASKPASS";
const ASKPASS_USERNAME: &str = "OPSKILLS_GIT_USERNAME";
const ASKPASS_PASSWORD: &str = "OPSKILLS_GIT_PASSWORD";

/// When this binary runs as Git's askpass program: answer the question and exit. Git
/// asks for the user name and then for the password, each with a prompt as argument.
pub fn askpass_mode() -> bool {
    if std::env::var(ASKPASS_FLAG).as_deref() != Ok("1") {
        return false;
    }
    let prompt = std::env::args().nth(1).unwrap_or_default().to_ascii_lowercase();
    let answer = if prompt.starts_with("username") { ASKPASS_USERNAME } else { ASKPASS_PASSWORD };
    println!("{}", std::env::var(answer).unwrap_or_default());
    true
}

/// A folder for one fetch's key and known hosts, removed when the fetch is over.
struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> std::io::Result<Scratch> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = parent.join(format!(".fetch-{}", hex::encode(crate::firststart::random_bytes::<8>())));
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        Ok(Scratch(dir))
    }

    fn write(&self, name: &str, content: &str) -> std::io::Result<PathBuf> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.0.join(name);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        f.write_all(content.as_bytes())?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One fetch: the settings every Git command of it runs with.
struct Session<'a> {
    cfg: &'a GitConfig,
    dir: &'a Path,
    transport: Transport,
    /// Environment for signing in.
    env: Vec<(String, String)>,
    /// Secret values, to keep out of anything shown.
    secrets: Vec<String>,
    deadline: Instant,
    scratch: Scratch,
}

impl Session<'_> {
    /// A Git command in the workspace's repository. Git gets no configuration but ours,
    /// may speak only the protocols we name, and can't ask anyone anything.
    fn git(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.cfg.client);
        cmd.env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()))
            .env("HOME", &self.scratch.0)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0");
        if let Some(ca) = self.cfg.ca_file.as_deref().filter(|c| !c.is_empty()) {
            cmd.env("GIT_SSL_CAINFO", ca);
        }
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        let allow = |protocol: &str, on: bool| format!("protocol.{protocol}.allow={}", if on { "always" } else { "never" });
        for setting in [
            "protocol.allow=never".to_string(),
            allow("https", self.transport == Transport::Https),
            allow("ssh", self.transport == Transport::Ssh),
            allow("file", self.transport == Transport::Local),
            "credential.helper=".into(),
            "http.followRedirects=false".into(),
            "core.hooksPath=/dev/null".into(),
            "core.fsmonitor=false".into(),
            "gc.auto=0".into(),
            "advice.detachedHead=false".into(),
        ] {
            cmd.arg("-c").arg(setting);
        }
        cmd.arg("-C").arg(self.dir).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd
    }

    /// Run it to its end, or to the fetch's deadline. Standard output on success; what
    /// Git said on failure, without the secrets.
    fn run(&self, args: &[&str], max_output: u64) -> Result<Vec<u8>, String> {
        let mut child = self.git(args).spawn().map_err(|e| format!("could not start {}: {e}. Is Git installed on the server?", self.cfg.client))?;
        let read = |pipe: Option<Box<dyn Read + Send>>, limit: u64| {
            std::thread::spawn(move || {
                let mut buffer = Vec::new();
                if let Some(pipe) = pipe {
                    // Read on past the limit, so Git never blocks on a full pipe.
                    let mut pipe = pipe;
                    let _ = pipe.by_ref().take(limit + 1).read_to_end(&mut buffer);
                    let _ = std::io::copy(&mut pipe, &mut std::io::sink());
                }
                buffer
            })
        };
        let out = read(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), max_output);
        let err = read(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>), 64 * 1024);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= self.deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("it took longer than {} seconds.", self.cfg.timeout_seconds));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(format!("waiting for Git failed: {e}")),
            }
        };
        let (stdout, stderr) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
        if !status.success() {
            return Err(self.scrub(&explain(&String::from_utf8_lossy(&stderr))));
        }
        if stdout.len() as u64 > max_output {
            return Err("Git answered with more than OpSkills reads.".into());
        }
        Ok(stdout)
    }

    fn text(&self, args: &[&str]) -> Result<String, String> {
        Ok(String::from_utf8_lossy(&self.run(args, 8 * 1024 * 1024)?).trim_end().to_string())
    }

    fn scrub(&self, message: &str) -> String {
        self.secrets.iter().filter(|s| !s.is_empty()).fold(message.to_string(), |m, s| m.replace(s.as_str(), "***"))
    }
}

/// What Git said, as one line people can act on.
fn explain(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let has = |needle: &str| lines.iter().any(|l| l.contains(needle));
    if has("Host key verification failed") || has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return "the server's SSH host key is not the one OpSkills has for it. If the server's key really changed, read its keys again in the Git settings.".into();
    }
    if has("could not read Username") || has("could not read Password") || has("Authentication failed") || has("terminal prompts disabled") {
        return "the repository wants a sign-in, and the one given was refused or missing. Check the token and its user name.".into();
    }
    if has("Permission denied (publickey") || has("Permission denied, please try again") {
        return "the repository's server refused the SSH key. Add the key's public half to the repository as a deploy key.".into();
    }
    if has("The requested URL returned error: 30") {
        return "the address answers by pointing somewhere else, and OpSkills doesn't follow that with a sign-in in hand. Use the address the repository really has.".into();
    }
    if has("server certificate verification failed") || has("SSL certificate problem") || has("unable to get local issuer certificate") {
        return "the server's certificate isn't one this server trusts. For a Git server with a certificate from your own authority, name that authority's file in git.ca_file.".into();
    }
    if has("couldn't find remote ref") || has("Couldn't find remote ref") {
        return "the repository has no such branch.".into();
    }
    // Git's own word for it: the first line that says what was fatal, passing over the
    // one that only says the other side hung up.
    let said = |l: &&&str| l.starts_with("fatal:") || l.starts_with("error:");
    let fatal = lines.iter().filter(said).find(|l| !l.contains("Could not read from remote repository")).or(lines.iter().find(said)).or(lines.last()).copied().unwrap_or("Git failed and said nothing.");
    let fatal = fatal.trim_start_matches("fatal:").trim_start_matches("error:").trim();
    format!("{fatal}{}", if fatal.ends_with(['.', '!', '?']) { "" } else { "." })
}

/// Fetch `sync`'s branch into the bare repository at `dir` and read its runbook files.
/// Blocks for as long as Git takes, at most `cfg.timeout_seconds`.
pub fn fetch(cfg: &GitConfig, ssh: &SshConfig, dir: &Path, sync: &GitSync, credential: &Credential) -> Result<Fetched, String> {
    let transport = sync.transport(cfg.allow_local)?;
    let parent = dir.parent().unwrap_or(dir);
    std::fs::create_dir_all(parent).map_err(|e| format!("could not make {}: {e}", parent.display()))?;
    let scratch = Scratch::new(parent).map_err(|e| format!("could not make a folder for the fetch: {e}"))?;
    let mut env = Vec::new();
    let mut secrets = Vec::new();
    match credential {
        Credential::None => {}
        Credential::Token { username, password } => {
            let askpass = if cfg.askpass.is_empty() { std::env::current_exe().map_err(|e| e.to_string())?.display().to_string() } else { cfg.askpass.clone() };
            env.extend([
                ("GIT_ASKPASS".to_string(), askpass),
                (ASKPASS_FLAG.to_string(), "1".to_string()),
                (ASKPASS_USERNAME.to_string(), username.clone()),
                (ASKPASS_PASSWORD.to_string(), password.trim().to_string()),
            ]);
            secrets.push(password.trim().to_string());
        }
        Credential::SshKey { key, host_keys } => {
            let (host, port) = ssh_host(&sync.repository).ok_or("the repository's address has no SSH host.")?;
            // How known_hosts names a server: the host, or [host]:port off the usual port.
            let name = if port == 22 { host } else { format!("[{host}]:{port}") };
            let known: String = host_keys.iter().map(|k| format!("{name} {k}\n")).collect();
            let known_hosts = scratch.write("known_hosts", &known).map_err(|e| e.to_string())?;
            let key_file = scratch.write("key", &format!("{}\n", key.trim_end())).map_err(|e| e.to_string())?;
            let mut command = vec![shell_quote(&ssh.client), "-F".into(), "/dev/null".into(), "-i".into(), shell_quote(&key_file.display().to_string())];
            for option in [
                "StrictHostKeyChecking=yes".to_string(),
                format!("UserKnownHostsFile={}", known_hosts.display()),
                "GlobalKnownHostsFile=/dev/null".into(),
                "CheckHostIP=no".into(),
                "UpdateHostKeys=no".into(),
                "IdentitiesOnly=yes".into(),
                "IdentityAgent=none".into(),
                "BatchMode=yes".into(),
                "PreferredAuthentications=publickey".into(),
                "PasswordAuthentication=no".into(),
                "KbdInteractiveAuthentication=no".into(),
                "ForwardAgent=no".into(),
                "ForwardX11=no".into(),
                "ClearAllForwardings=yes".into(),
                "LogLevel=ERROR".into(),
                format!("ConnectTimeout={}", ssh.connect_timeout_seconds.max(1)),
            ] {
                command.extend(["-o".into(), shell_quote(&option)]);
            }
            env.extend([("GIT_SSH_COMMAND".to_string(), command.join(" ")), ("GIT_SSH_VARIANT".to_string(), "ssh".to_string())]);
        }
    }
    let session = Session { cfg, dir, transport, env, secrets, deadline: Instant::now() + Duration::from_secs(cfg.timeout_seconds.max(1)), scratch };

    if !dir.join("HEAD").exists() {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
        session.text(&["init", "--bare", "--quiet", "."])?;
    }
    let refspec = format!("+refs/heads/{}:{HEAD}", sync.branch);
    session.text(&["fetch", "--quiet", "--depth", "1", "--no-tags", "--force", "--", &sync.repository, &refspec]).map_err(|why| match why.as_str() {
        "the repository has no such branch." => format!("the repository has no branch {}.", sync.branch),
        _ => why,
    })?;
    read_head(&session, sync)
}

/// What the last fetch brought, read again from the workspace's own repository. Nothing
/// leaves the server: this is how the changes a person is about to apply are worked out.
pub fn read(cfg: &GitConfig, dir: &Path, sync: &GitSync) -> Result<Fetched, String> {
    if !dir.join("HEAD").exists() {
        return Err("the repository hasn't been fetched yet.".into());
    }
    let parent = dir.parent().unwrap_or(dir);
    let scratch = Scratch::new(parent).map_err(|e| format!("could not make a folder for reading: {e}"))?;
    // No way out at all: every protocol is off.
    let session = Session { cfg, dir, transport: Transport::None, env: vec![], secrets: vec![], deadline: Instant::now() + Duration::from_secs(cfg.timeout_seconds.max(1)), scratch };
    read_head(&session, sync)
}

/// The fetched branch's newest commit, and the runbook files in the folder at it.
fn read_head(session: &Session, sync: &GitSync) -> Result<Fetched, String> {
    let described = session.text(&["log", "-1", "--format=%H%x1f%an%x1f%at%x1f%s", HEAD])?;
    let mut parts = described.split('\u{1f}');
    let (sha, author, time, subject) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    if sha.len() < 40 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Git didn't say which commit it fetched.".into());
    }
    let commit = GitCommit {
        sha: sha.to_string(),
        author: author.chars().take(100).collect(),
        subject: subject.chars().take(200).collect(),
        time: time.parse::<u64>().unwrap_or(0).saturating_mul(1000),
    };

    // The folder has to be there: a mistyped folder must not look like an empty one.
    let tree = if sync.folder.is_empty() { format!("{sha}^{{tree}}") } else { format!("{sha}:{}", sync.folder) };
    if session.text(&["cat-file", "-t", &tree]).ok().as_deref() != Some("tree") {
        return Err(format!("the repository has no folder {} at commit {}.", sync.folder, commit.short()));
    }
    let listing = session.run(&["ls-tree", "-r", "-z", "--long", &tree], 16 * 1024 * 1024)?;
    let mut wanted: Vec<(String, String, u64)> = Vec::new();
    for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        // `<mode> <type> <object> <size>\t<path>`
        let entry = String::from_utf8_lossy(entry);
        let Some((meta, path)) = entry.split_once('\t') else { continue };
        let fields: Vec<&str> = meta.split_whitespace().collect();
        let [mode, kind, object, size] = fields.as_slice() else { continue };
        // Ordinary files only: a symbolic link (120000) or a submodule is never read.
        let ordinary = *kind == "blob" && (*mode == "100644" || *mode == "100755");
        let yaml = path.to_ascii_lowercase().ends_with(".yaml") || path.to_ascii_lowercase().ends_with(".yml");
        let hidden = path.split('/').any(|part| part.starts_with('.'));
        if ordinary && yaml && !hidden {
            wanted.push((path.to_string(), object.to_string(), size.parse().unwrap_or(u64::MAX)));
        }
    }
    if wanted.len() > MAX_FILES {
        return Err(format!("the folder has {} YAML files; OpSkills reads at most {MAX_FILES}. Point it at the folder that holds the runbooks.", wanted.len()));
    }
    wanted.sort();
    let in_folder = |path: &str| if sync.folder.is_empty() { path.to_string() } else { format!("{}/{path}", sync.folder) };
    let mut files = Vec::new();
    let mut other_files = 0;
    let mut total = 0u64;
    for (path, object, size) in wanted {
        if size > MAX_FILE_BYTES {
            // Too large to be a runbook; say so only if it claims to be one.
            let head = session.run(&["cat-file", "blob", &object], u64::MAX).map(|b| String::from_utf8_lossy(&b[..b.len().min(4096)]).to_string()).unwrap_or_default();
            if head.lines().any(|l| l.starts_with("opskills:")) {
                return Err(format!("{} is larger than 1 MB, which is more than a runbook file can be.", in_folder(&path)));
            }
            other_files += 1;
            continue;
        }
        let bytes = session.run(&["cat-file", "blob", &object], MAX_FILE_BYTES)?;
        match String::from_utf8(bytes) {
            // A runbook file says so on a line of its own; other YAML is someone else's.
            Ok(content) if content.lines().any(|l| l.starts_with("opskills:")) => {
                total += content.len() as u64;
                if total > MAX_TOTAL_BYTES {
                    return Err("the runbook files in the folder come to more than 4 MB.".into());
                }
                files.push((in_folder(&path), content));
            }
            _ => other_files += 1,
        }
    }
    Ok(Fetched { commit, files, other_files })
}

/// Forget a workspace's repository; the next fetch makes it again.
pub fn forget(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{GitAuth, Removed};

    /// A repository on disk, made with the real Git, with commits by Acme's Maria.
    pub(crate) struct Repo {
        pub dir: PathBuf,
    }

    impl Repo {
        pub fn new() -> Repo {
            let dir = std::env::temp_dir().join(format!("opskills-git-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&dir).unwrap();
            let repo = Repo { dir };
            repo.git(&["init", "--quiet", "--initial-branch=main", "."]);
            repo
        }

        pub fn git(&self, args: &[&str]) -> String {
            let out = Command::new("git")
                .args(["-c", "user.name=Maria", "-c", "user.email=maria@acme.example", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "-c", "core.symlinks=true"])
                .arg("-C")
                .arg(&self.dir)
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .expect("git is installed");
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        pub fn write(&self, path: &str, content: &str) {
            let file = self.dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }

        /// Commit everything as it is now; returns the commit's id.
        pub fn commit(&self, subject: &str) -> String {
            self.git(&["add", "--all"]);
            self.git(&["commit", "--quiet", "--allow-empty", "-m", subject]);
            self.git(&["rev-parse", "HEAD"])
        }

        pub fn url(&self) -> String {
            format!("file://{}", self.dir.display())
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn settings(repo: &Repo, folder: &str) -> GitSync {
        GitSync { repository: repo.url(), branch: "main".into(), folder: folder.into(), auth: GitAuth::None, automatic: false, enable_schedules: false, removed: Removed::TurnOff, host_keys: vec![] }
    }

    fn local() -> GitConfig {
        GitConfig { allow_local: true, ..GitConfig::default() }
    }

    const RUNBOOK: &str = "opskills: runbook/v1\nslug: restart-web\nname: Restart web\nsteps:\n  - name: Restart\n    run: systemctl restart nginx\n";

    #[test]
    fn a_fetch_reads_the_runbook_files_of_the_folder_and_nothing_else() {
        let repo = Repo::new();
        repo.write("runbooks/restart-web.yaml", RUNBOOK);
        repo.write("runbooks/nested/check-disk.yml", &RUNBOOK.replace("restart-web", "check-disk"));
        repo.write("runbooks/docker-compose.yml", "services: {}\n");
        repo.write("runbooks/README.md", "# Runbooks\n");
        repo.write("runbooks/.hidden/secret.yaml", RUNBOOK);
        repo.write("elsewhere/other.yaml", RUNBOOK);
        repo.write(".github/workflows/ci.yml", "on: push\n");
        // A link out of the repository, to a file a runbook must never be read from.
        std::os::unix::fs::symlink("/etc/passwd", repo.dir.join("runbooks/link.yaml")).unwrap();
        let first = repo.commit("Add the runbooks");
        let cache = std::env::temp_dir().join(format!("opskills-git-cache-{}", uuid::Uuid::now_v7())).join("default");

        let got = fetch(&local(), &SshConfig::default(), &cache, &settings(&repo, "runbooks"), &Credential::None).unwrap();
        assert_eq!((got.commit.sha.as_str(), got.commit.author.as_str(), got.commit.subject.as_str()), (first.as_str(), "Maria", "Add the runbooks"));
        assert!(got.commit.time > 1_700_000_000_000);
        assert_eq!(got.files.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["runbooks/nested/check-disk.yml", "runbooks/restart-web.yaml"]);
        assert_eq!(got.files[1].1, RUNBOOK);
        assert_eq!(got.other_files, 1);
        // Nothing is checked out: the cache is a bare repository.
        assert!(cache.join("HEAD").exists() && !cache.join("runbooks").exists());
        // The whole repository, when no folder is named.
        let all = fetch(&local(), &SshConfig::default(), &cache, &settings(&repo, ""), &Credential::None).unwrap();
        assert_eq!(all.files.len(), 3);

        // A second fetch sees the next commit, and a file that is gone is gone.
        std::fs::remove_file(repo.dir.join("runbooks/nested/check-disk.yml")).unwrap();
        repo.write("runbooks/restart-web.yaml", &RUNBOOK.replace("restart nginx", "reload nginx"));
        let second = repo.commit("Reload, don't restart");
        let got = fetch(&local(), &SshConfig::default(), &cache, &settings(&repo, "runbooks"), &Credential::None).unwrap();
        assert_eq!((got.commit.sha, got.files.len()), (second, 1));
        assert!(got.files[0].1.contains("reload nginx"));

        // What can't be fetched says why.
        let e = fetch(&local(), &SshConfig::default(), &cache, &settings(&repo, "nowhere"), &Credential::None).unwrap_err();
        assert!(e.starts_with("the repository has no folder nowhere at commit "), "{e}");
        let e = fetch(&local(), &SshConfig::default(), &cache, &GitSync { branch: "release".into(), ..settings(&repo, "") }, &Credential::None).unwrap_err();
        assert_eq!(e, "the repository has no branch release.");
        let e = fetch(&local(), &SshConfig::default(), &cache, &GitSync { repository: "file:///nowhere/at/all".into(), ..settings(&repo, "") }, &Credential::None).unwrap_err();
        assert!(e.contains("does not appear to be a git repository") || e.contains("not a git repository") || e.contains("does not exist"), "{e}");
        // The server's own disk is off limits unless its settings allow it.
        let e = fetch(&GitConfig::default(), &SshConfig::default(), &cache, &settings(&repo, ""), &Credential::None).unwrap_err();
        assert!(e.contains("git.allow_local"), "{e}");
        let e = fetch(&GitConfig { client: "/nowhere/git".into(), ..local() }, &SshConfig::default(), &cache, &settings(&repo, ""), &Credential::None).unwrap_err();
        assert!(e.contains("Is Git installed"), "{e}");
        forget(cache.parent().unwrap());
    }

    #[test]
    fn a_sign_in_reaches_git_through_its_environment_only() {
        // A stand-in for Git that writes down how it was called.
        let dir = std::env::temp_dir().join(format!("opskills-git-fake-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("calls.log");
        let fake = dir.join("git");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\n{{ echo \"args: $*\"; echo \"askpass: $GIT_ASKPASS flag=$OPSKILLS_GIT_ASKPASS user=$OPSKILLS_GIT_USERNAME\"; echo \"ssh: $GIT_SSH_COMMAND\"; echo \"home: $HOME global=$GIT_CONFIG_GLOBAL prompt=$GIT_TERMINAL_PROMPT\"; }} >> {log}\ncase \"$*\" in *fetch*) echo 'fatal: Authentication failed for https://git.acme.example/ (token s3cr3t-token)' >&2; exit 128;; esac\nexit 0\n",
                log = log.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = GitConfig { client: fake.display().to_string(), askpass: "/usr/local/bin/askpass".into(), ..GitConfig::default() };
        let cache = dir.join("cache").join("default");

        let https = GitSync { repository: "https://git.acme.example/ops/runbooks.git".into(), branch: "main".into(), folder: String::new(), auth: GitAuth::None, automatic: false, enable_schedules: false, removed: Removed::TurnOff, host_keys: vec![] };
        let e = fetch(&cfg, &SshConfig::default(), &cache, &https, &Credential::Token { username: "bot".into(), password: "s3cr3t-token\n".into() }).unwrap_err();
        assert!(e.contains("wants a sign-in") && !e.contains("s3cr3t"), "{e}");
        let calls = std::fs::read_to_string(&log).unwrap();
        // The token is nowhere on a command line, and Git may only speak HTTPS.
        assert!(!calls.lines().filter(|l| l.starts_with("args:")).any(|l| l.contains("s3cr3t")), "{calls}");
        assert!(calls.contains("askpass: /usr/local/bin/askpass flag=1 user=bot"), "{calls}");
        assert!(calls.contains("-c protocol.allow=never -c protocol.https.allow=always -c protocol.ssh.allow=never -c protocol.file.allow=never"), "{calls}");
        assert!(calls.contains("-c credential.helper= -c http.followRedirects=false -c core.hooksPath=/dev/null"), "{calls}");
        assert!(calls.contains("global=/dev/null prompt=0"), "{calls}");
        assert!(calls.contains("fetch --quiet --depth 1 --no-tags --force -- https://git.acme.example/ops/runbooks.git +refs/heads/main:refs/opskills/head"), "{calls}");

        // Over SSH: the key in a file only this fetch has, and only the pinned host keys.
        std::fs::remove_file(&log).unwrap();
        let ssh = GitSync { repository: "ssh://git@git.acme.example:2222/ops/runbooks.git".into(), ..https };
        let _ = fetch(&cfg, &SshConfig::default(), &cache, &ssh, &Credential::SshKey { key: "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----".into(), host_keys: vec!["ssh-ed25519 AAAAC3Nza".into()] });
        let calls = std::fs::read_to_string(&log).unwrap();
        let line = calls.lines().find(|l| l.starts_with("ssh: ")).unwrap();
        for part in ["-F /dev/null", "StrictHostKeyChecking=yes", "IdentitiesOnly=yes", "BatchMode=yes", "GlobalKnownHostsFile=/dev/null", "ForwardAgent=no", "/key"] {
            assert!(line.contains(part), "{part} in {line}");
        }
        assert!(!line.contains("BEGIN OPENSSH"), "{line}");
        assert!(calls.contains("-c protocol.ssh.allow=always") && calls.contains("-c protocol.https.allow=never"), "{calls}");
        // The key and the known hosts are gone once the fetch is over.
        let left: Vec<String> = std::fs::read_dir(dir.join("cache")).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert!(!left.iter().any(|n| n.starts_with(".fetch-")), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_git_says_becomes_a_sentence() {
        assert_eq!(explain("warning: something\nfatal: repository 'https://x/' not found\n"), "repository 'https://x/' not found.");
        assert!(explain("Host key verification failed.\nfatal: Could not read from remote repository.").contains("host key is not the one"));
        assert!(explain("git@host: Permission denied (publickey).\nfatal: Could not read from remote repository.").contains("refused the SSH key"));
        assert!(explain("fatal: could not read Username for 'https://x': terminal prompts disabled").contains("wants a sign-in"));
        assert_eq!(explain("fatal: couldn't find remote ref refs/heads/x"), "the repository has no such branch.");
        assert!(explain("fatal: unable to access 'https://x/moved/': The requested URL returned error: 302").contains("pointing somewhere else"));
        assert!(explain("fatal: unable to access 'https://x/': SSL certificate problem: unable to get local issuer certificate").contains("git.ca_file"));
        assert_eq!(explain(""), "Git failed and said nothing.");
    }
}
