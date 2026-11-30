//! Git sync: a workspace whose runbooks come from a Git repository.

use serde::{Deserialize, Serialize};

use super::validate_secret_ref;

/// Where a workspace's runbook files come from, and what is done with them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitSync {
    /// `https://git.acme.example/ops/runbooks.git`, `ssh://git@git.acme.example/ops/runbooks.git`
    /// or `git@git.acme.example:ops/runbooks.git`.
    pub repository: String,
    #[serde(default = "main_branch")]
    pub branch: String,
    /// The folder of the repository that holds the runbook files; empty for all of it.
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub auth: GitAuth,
    /// Apply what a fetch finds by itself. Off, a person looks at the changes and
    /// presses Apply.
    #[serde(default)]
    pub automatic: bool,
    /// Run the schedules the files have. Off, the schedules of runbooks from Git are
    /// held off in this workspace, whatever their files say: for a workspace that
    /// follows a repository but must not run anything by itself.
    #[serde(default)]
    pub enable_schedules: bool,
    /// What happens to a runbook whose file is no longer in the repository.
    #[serde(default)]
    pub removed: Removed,
    /// The SSH host keys this repository's server may present. Kept by OpSkills from
    /// the first contact; what a client sends here is ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_keys: Vec<String>,
}

fn main_branch() -> String {
    "main".into()
}

/// How OpSkills signs in to the repository.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum GitAuth {
    /// A repository anyone can read.
    #[default]
    None,
    /// Over HTTPS, with a token from the vault as the password.
    Token {
        /// What the Git host wants as the user name with a token; many take anything.
        #[serde(default = "token_user")]
        username: String,
        secret: String,
    },
    /// Over SSH, with a private key from the vault (a deploy key).
    SshKey { secret: String },
}

fn token_user() -> String {
    "git".into()
}

impl GitAuth {
    /// The vault secret it needs.
    pub fn secret(&self) -> Option<&str> {
        match self {
            GitAuth::None => None,
            GitAuth::Token { secret, .. } | GitAuth::SshKey { secret } => Some(secret),
        }
    }
}

/// What happens to a runbook that came from Git when its file is gone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Removed {
    /// It is switched off and becomes an ordinary runbook; its runs stay.
    #[default]
    TurnOff,
    /// It is deleted, with its inbound webhooks. Its runs stay in the history.
    Delete,
}

/// How a repository is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Https,
    Ssh,
    /// A repository on this machine's disk, when the server allows that.
    Local,
    /// Nowhere: Git works on what it already has.
    None,
}

/// The host and port of an SSH repository URL, for its host keys.
pub fn ssh_host(repository: &str) -> Option<(String, u16)> {
    if let Some(rest) = repository.strip_prefix("ssh://") {
        let authority = rest.split('/').next()?;
        let host_port = authority.rsplit('@').next()?;
        return match host_port.rsplit_once(':') {
            Some((host, port)) if !host.is_empty() => Some((host.to_string(), port.parse().ok()?)),
            _ if !host_port.is_empty() => Some((host_port.to_string(), 22)),
            _ => None,
        };
    }
    // `git@host:path`
    let (authority, path) = repository.split_once(':')?;
    let host = authority.rsplit('@').next()?;
    (!host.is_empty() && !path.is_empty() && !path.starts_with('/') && !authority.contains('/')).then(|| (host.to_string(), 22))
}

/// A host name as OpSkills takes one in a repository's address: letters, digits, dots,
/// dashes and underscores, not starting with a dash (which a program could take for an
/// option), or an IPv6 address in brackets.
fn plain_host(host: &str) -> bool {
    let name = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    match name {
        Some(v6) => !v6.is_empty() && v6.chars().all(|c| c.is_ascii_hexdigit() || c == ':'),
        None => !host.is_empty() && !host.starts_with('-') && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')),
    }
}

impl GitSync {
    /// How the repository is reached, or why its address can't be used.
    pub fn transport(&self, allow_local: bool) -> Result<Transport, String> {
        let url = self.repository.as_str();
        let plain = !url.is_empty() && url.len() <= 500 && !url.starts_with('-') && !url.chars().any(|c| c.is_whitespace() || c.is_control());
        if !plain {
            return Err("The repository must be an address of up to 500 characters, like https://git.acme.example/ops/runbooks.git.".into());
        }
        if let Some(rest) = url.strip_prefix("https://") {
            let authority = rest.split('/').next().unwrap_or_default();
            if authority.is_empty() {
                return Err("The repository's address needs a host, like https://git.acme.example/ops/runbooks.git.".into());
            }
            if authority.contains('@') {
                return Err("Leave the user name and token out of the repository's address: choose a token from the vault below instead.".into());
            }
            // The host, without a port.
            let host = match authority.rsplit_once(':') {
                Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
                _ => authority,
            };
            if !plain_host(host) {
                return Err(format!("{host:?} isn't a host name OpSkills takes in a repository's address."));
            }
            return Ok(Transport::Https);
        }
        if url.starts_with("http://") {
            return Err("The repository must be reached over https:// or SSH. Plain http:// would send its token, and the runbooks, unprotected.".into());
        }
        if url.starts_with("file://") || url.starts_with('/') {
            return if allow_local { Ok(Transport::Local) } else { Err("A repository on the server's own disk is only allowed when the server's settings say so (git.allow_local).".into()) };
        }
        // Anything else with a scheme (ext::, git://, ftp://) isn't something OpSkills fetches.
        if url.contains("::") || (url.contains("://") && !url.starts_with("ssh://")) {
            return Err("The repository must be reached over https:// or SSH (ssh://git@host/path or git@host:path).".into());
        }
        match ssh_host(url) {
            Some((host, _)) if plain_host(&host) => Ok(Transport::Ssh),
            Some((host, _)) => Err(format!("{host:?} isn't a host name OpSkills takes in a repository's address.")),
            None => Err("That doesn't read as a repository's address. Use https://host/path, ssh://git@host/path or git@host:path.".into()),
        }
    }

    /// Check the settings and return them normalized, or a message for the user.
    pub fn validate(mut self, allow_local: bool) -> Result<Self, String> {
        self.repository = self.repository.trim().to_string();
        let transport = self.transport(allow_local)?;
        self.branch = self.branch.trim().to_string();
        let b = &self.branch;
        let ok = !b.is_empty()
            && b.len() <= 200
            && !b.starts_with(['-', '/', '.'])
            && !b.ends_with(['/', '.'])
            && !b.contains("..")
            && !b.contains("//")
            && !b.ends_with(".lock")
            && b.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-' | '+'));
        if !ok {
            return Err(format!("The branch {b:?} isn't a branch name OpSkills can fetch. Use letters, digits, dots, dashes, underscores and slashes, like main or release/2026."));
        }
        self.folder = self.folder.trim().trim_matches('/').to_string();
        let f = &self.folder;
        if f.len() > 300 || f.split('/').any(|part| part == ".." || part == "." || (part.is_empty() && !f.is_empty())) || f.chars().any(|c| c.is_control() || c == '\\') || f.starts_with('-') {
            return Err(format!("The folder {f:?} must be a path inside the repository, like runbooks or ops/runbooks."));
        }
        match (&mut self.auth, transport) {
            (GitAuth::None, _) => {}
            (GitAuth::Token { username, secret }, Transport::Https) => {
                *username = username.trim().to_string();
                if username.is_empty() || username.len() > 200 || username.chars().any(|c| c.is_control() || c.is_whitespace()) {
                    return Err("The token's user name must be 1 to 200 characters without spaces. Many Git hosts take any name, such as git.".into());
                }
                validate_secret_ref(secret)?;
            }
            (GitAuth::SshKey { secret }, Transport::Ssh) => validate_secret_ref(secret)?,
            (GitAuth::Token { .. }, _) => return Err("A token signs in over https://. For an SSH address, choose an SSH key.".into()),
            (GitAuth::SshKey { .. }, _) => return Err("An SSH key signs in over SSH. For an https:// address, choose a token.".into()),
        }
        if transport == Transport::Ssh && self.auth == GitAuth::None {
            return Err("An SSH address needs an SSH key from the vault to sign in with.".into());
        }
        if transport != Transport::Ssh {
            self.host_keys.clear();
        }
        Ok(self)
    }
}

/// A commit of the repository's branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GitCommit {
    pub sha: String,
    pub author: String,
    /// Its first line.
    pub subject: String,
    /// When it was authored, in epoch milliseconds.
    pub time: u64,
}

impl GitCommit {
    /// The first 10 characters of its id, as people quote a commit.
    pub fn short(&self) -> &str {
        &self.sha[..self.sha.len().min(10)]
    }
}

/// What applying the fetched commit would do, in numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitPending {
    pub created: usize,
    pub updated: usize,
    pub removed: usize,
    pub refused: usize,
}

impl GitPending {
    pub fn is_empty(&self) -> bool {
        *self == GitPending::default()
    }
}

/// Where a workspace's sync stands.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GitState {
    /// When the repository was last fetched, or tried.
    #[serde(default)]
    pub checked_at: Option<u64>,
    /// The branch's newest commit at the last fetch that worked.
    #[serde(default)]
    pub commit: Option<GitCommit>,
    /// Why the last fetch failed.
    #[serde(default)]
    pub error: Option<String>,
    /// The commit the workspace's runbooks are at.
    #[serde(default)]
    pub applied: Option<GitCommit>,
    #[serde(default)]
    pub applied_by: Option<String>,
    #[serde(default)]
    pub applied_at: Option<u64>,
    /// What the fetched commit would change; all zero when the workspace is at it.
    #[serde(default)]
    pub pending: GitPending,
    /// SHA-256 of the address a Git host can call to have OpSkills fetch at once. Kept
    /// with the state; the API says only whether there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_hash: Option<String>,
}

/// A runbook that came from the workspace's repository: it is changed there, not here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GitOrigin {
    /// The file it came from, as a path in the repository.
    pub file: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sync(repository: &str) -> GitSync {
        GitSync { repository: repository.into(), branch: "main".into(), folder: String::new(), auth: GitAuth::None, automatic: false, enable_schedules: false, removed: Removed::TurnOff, host_keys: vec![] }
    }

    #[test]
    fn only_https_and_ssh_addresses_are_taken() {
        for (url, transport) in [
            ("https://git.acme.example/ops/runbooks.git", Transport::Https),
            ("ssh://git@git.acme.example/ops/runbooks.git", Transport::Ssh),
            ("ssh://git@git.acme.example:2222/ops/runbooks.git", Transport::Ssh),
            ("git@git.acme.example:ops/runbooks.git", Transport::Ssh),
            ("https://git.acme.example:8443/ops/runbooks.git", Transport::Https),
            ("https://10.0.0.5/ops/runbooks.git", Transport::Https),
        ] {
            assert_eq!(sync(url).transport(false), Ok(transport), "{url}");
        }
        for url in [
            "",
            "http://git.acme.example/ops/runbooks.git",
            "https://bot:token@git.acme.example/ops/runbooks.git",
            "https:///ops",
            "ext::sh -c touch% /tmp/x",
            "ext::sh",
            "git://git.acme.example/ops/runbooks.git",
            "file:///srv/git/runbooks.git",
            "/srv/git/runbooks.git",
            "--upload-pack=touch /tmp/x",
            "-oProxyCommand=x",
            "ssh://-oProxyCommand=id/ops/runbooks.git",
            "ssh://git@-oProxyCommand=id/ops/runbooks.git",
            "git@-oProxyCommand=id:ops/runbooks.git",
            "https://-evil/ops/runbooks.git",
            "https://git.acme.example;id/ops",
            "git@git.acme.example$(id):ops/runbooks.git",
            "runbooks",
            "https://git.acme.example/a b",
            "https://git.acme.example/a\nb",
        ] {
            assert!(sync(url).transport(false).is_err(), "{url:?} must be refused");
        }
        // The server's own disk, only when its settings allow it.
        assert_eq!(sync("file:///srv/git/runbooks.git").transport(true), Ok(Transport::Local));
        assert_eq!(sync("/srv/git/runbooks.git").transport(true), Ok(Transport::Local));
        assert_eq!(ssh_host("ssh://git@git.acme.example:2222/ops/runbooks.git"), Some(("git.acme.example".into(), 2222)));
        assert_eq!(ssh_host("git@git.acme.example:ops/runbooks.git"), Some(("git.acme.example".into(), 22)));
        assert_eq!(ssh_host("https://git.acme.example/x"), None);
    }

    #[test]
    fn settings_are_checked_and_tidied() {
        let ok = GitSync { branch: " release/2026 ".into(), folder: "/ops/runbooks/".into(), ..sync(" https://git.acme.example/ops/runbooks.git ") }.validate(false).unwrap();
        assert_eq!((ok.repository.as_str(), ok.branch.as_str(), ok.folder.as_str()), ("https://git.acme.example/ops/runbooks.git", "release/2026", "ops/runbooks"));
        for branch in ["", "-x", "a..b", "a b", "a~1", "refs/heads/main.lock", "/main", "main/", "a//b", ".hidden", "x:y"] {
            assert!(GitSync { branch: branch.into(), ..sync("https://git.acme.example/r.git") }.validate(false).is_err(), "{branch:?}");
        }
        for folder in ["../etc", "a/../b", "a/./b", "a//b", "-x", "a\\b"] {
            assert!(GitSync { folder: folder.into(), ..sync("https://git.acme.example/r.git") }.validate(false).is_err(), "{folder:?}");
        }
        // The sign-in has to fit the address.
        let token = GitAuth::Token { username: "git".into(), secret: "GIT_TOKEN".into() };
        let key = GitAuth::SshKey { secret: "GIT_KEY".into() };
        assert!(GitSync { auth: token.clone(), ..sync("https://git.acme.example/r.git") }.validate(false).is_ok());
        assert!(GitSync { auth: key.clone(), ..sync("git@git.acme.example:r.git") }.validate(false).is_ok());
        assert!(GitSync { auth: token, ..sync("git@git.acme.example:r.git") }.validate(false).unwrap_err().contains("choose an SSH key"));
        assert!(GitSync { auth: key, ..sync("https://git.acme.example/r.git") }.validate(false).unwrap_err().contains("choose a token"));
        assert!(sync("git@git.acme.example:r.git").validate(false).unwrap_err().contains("needs an SSH key"));
        // Host keys belong to SSH addresses only.
        let pinned = GitSync { host_keys: vec!["ssh-ed25519 AAAA".into()], ..sync("https://git.acme.example/r.git") }.validate(false).unwrap();
        assert!(pinned.host_keys.is_empty());
    }
}
