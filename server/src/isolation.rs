//! A wall around what the server starts for a workspace: steps and one-off commands on
//! the server, plugin steps, plugin notifications, plugin inventory sources and
//! connection checks. Inside it, a process can't open the server's data folder (the
//! database, `master.key`, output, uploads, plugins, other runs' folders) or its config
//! file, and can't trace or signal the server. It keeps its own work folder, and reads
//! and runs its plugin's folder.
//!
//! Built on Linux's Landlock (5.13 and later), which needs no root: the rules are made
//! here, in the server, and the new process applies them to itself just before it starts
//! its program (two system calls, safe between `fork` and `exec`). Landlock also keeps a
//! walled process from ptracing anything outside its wall, so it can't read the server's
//! memory or its `/proc/<pid>/environ` either.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// What the config file asks for (`[isolation] mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Wall processes off where the kernel can; start them anyway where it can't.
    Auto,
    /// Wall processes off, or don't start them.
    Required,
    /// Never.
    Off,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "auto" => Some(Mode::Auto),
            "required" => Some(Mode::Required),
            "off" => Some(Mode::Off),
            _ => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Required => "required",
            Mode::Off => "off",
        }
    }
}

/// Whether processes are walled off on this server, in words, for the API and the log.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub mode: &'static str,
    /// Processes started for workspaces are walled off.
    pub walled: bool,
    /// Processes can't be started at all, because the wall is required and not there.
    pub refused: bool,
    pub detail: String,
}

pub struct Isolation {
    mode: Mode,
    /// What a walled process may not open, as full paths.
    hidden: Vec<PathBuf>,
    /// The kernel's Landlock version, when it can be used.
    abi: Option<u32>,
    /// Why it can't, when it can't.
    why_not: String,
}

impl Isolation {
    /// Walls for this server: its data folder, its config file and any folder of plugins
    /// it reads are hidden.
    pub fn new(cfg: &crate::config::Config) -> Isolation {
        let mode = Mode::parse(&cfg.isolation.mode).unwrap_or(Mode::Auto);
        let mut hidden = vec![cfg.data.dir.clone()];
        if let Some(file) = &cfg.source {
            hidden.push(file.clone());
        }
        hidden.push(PathBuf::from("/etc/opskills"));
        if let Some(dir) = &cfg.plugins.dir {
            hidden.push(dir.clone());
        }
        Isolation::with(mode, hidden)
    }

    /// Walls that hide `hidden`, in `mode`.
    pub fn with(mode: Mode, hidden: Vec<PathBuf>) -> Isolation {
        // Only what exists can be hidden; the rest has nothing in it to read.
        let mut hidden: Vec<PathBuf> = hidden.iter().filter_map(|p| std::fs::canonicalize(p).ok()).collect();
        hidden.sort();
        hidden.dedup();
        let (abi, why_not) = match sys::abi() {
            Ok(v) => (Some(v), String::new()),
            Err(why) => (None, why),
        };
        Isolation { mode, hidden, abi, why_not }
    }

    pub fn status(&self) -> Status {
        let hides = "they can't open the server's data folder or its config file, or trace or signal the server";
        match (self.mode, self.abi) {
            (Mode::Off, _) => Status {
                mode: self.mode.word(),
                walled: false,
                refused: false,
                detail: "Off in the config file ([isolation] mode = \"off\"): steps and plugins on this server can read everything its user can, including every workspace's secrets.".into(),
            },
            (_, Some(abi)) => Status { mode: self.mode.word(), walled: true, refused: false, detail: format!("Walled off with Linux's Landlock (version {abi}): {hides}.") },
            (Mode::Auto, None) => Status {
                mode: self.mode.word(),
                walled: false,
                refused: false,
                detail: format!("Not walled off: {}. Steps and plugins on this server can read everything its user can, including every workspace's secrets.", self.why_not),
            },
            (Mode::Required, None) => Status {
                mode: self.mode.word(),
                walled: false,
                refused: true,
                detail: format!("Required in the config file, but not possible here: {}. Nothing is started on this server for a workspace until it is.", self.why_not),
            },
        }
    }

    /// The wall exists and is used.
    pub fn walled(&self) -> bool {
        self.mode != Mode::Off && self.abi.is_some()
    }

    /// Wall `cmd` off before it starts. It may read and write `own` (its work folder),
    /// and read and run `read`; the first of `own` becomes its `TMPDIR` when the system's
    /// temporary folder is not open to it. An error says why it must not start.
    pub fn wall(&self, cmd: &mut tokio::process::Command, own: &[&Path], read: &[&Path]) -> Result<(), String> {
        let Some(fd) = self.prepare(own, read)? else { return Ok(()) };
        if let Some(tmp) = self.tmp_for(own) {
            cmd.env("TMPDIR", tmp);
        }
        // SAFETY: the closure only makes two system calls on a descriptor it owns.
        unsafe { cmd.pre_exec(move || sys::enter(&fd)) };
        Ok(())
    }

    /// [`Isolation::wall`] for a `std::process::Command`.
    pub fn wall_std(&self, cmd: &mut std::process::Command, own: &[&Path], read: &[&Path]) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        let Some(fd) = self.prepare(own, read)? else { return Ok(()) };
        if let Some(tmp) = self.tmp_for(own) {
            cmd.env("TMPDIR", tmp);
        }
        // SAFETY: as above.
        unsafe { cmd.pre_exec(move || sys::enter(&fd)) };
        Ok(())
    }

    /// The rules for one process, or nothing when it goes without a wall.
    fn prepare(&self, own: &[&Path], read: &[&Path]) -> Result<Option<sys::Ruleset>, String> {
        match (self.mode, self.abi) {
            (Mode::Off, _) | (Mode::Auto, None) => Ok(None),
            (Mode::Required, None) => Err(format!(
                "This server must wall off what it starts for a workspace ([isolation] mode = \"required\"), and it can't: {}. Ask a server admin.",
                self.why_not
            )),
            (_, Some(abi)) => {
                let open = around(&self.hidden);
                sys::Ruleset::new(abi, &open, own, read).map(Some).map_err(|e| format!("Could not wall the process off from the server's data: {e}."))
            }
        }
    }

    fn tmp_for(&self, own: &[&Path]) -> Option<PathBuf> {
        let tmp = std::fs::canonicalize(std::env::temp_dir()).ok()?;
        let closed = self.hidden.iter().any(|h| h.starts_with(&tmp));
        if closed { own.first().map(|p| p.to_path_buf()) } else { None }
    }
}

/// A folder of its own for a plugin program the server runs outside a run (an inventory
/// source, a connection check), removed when it ends. Behind the wall the server's
/// home folder is its data folder, so the program gets this one as its `HOME`.
pub struct Workplace(Option<PathBuf>);

impl Workplace {
    pub fn new(st: &crate::web::AppState, what: &str) -> Result<Workplace, String> {
        if !st.isolation.walled() {
            return Ok(Workplace(None));
        }
        let dir = st.cfg.data.dir.join("work").join(format!("{what}-{}", hex::encode(crate::firststart::random_bytes::<6>())));
        std::fs::create_dir_all(&dir).map_err(|e| format!("Could not make a folder for the plugin to work in: {e}"))?;
        Ok(Workplace(Some(dir)))
    }

    /// Wall `cmd` off, with this folder as its home and `plugin` to read and run.
    pub fn wall(&self, st: &crate::web::AppState, cmd: &mut std::process::Command, plugin: &Path) -> Result<(), String> {
        if let Some(dir) = &self.0 {
            cmd.env("HOME", dir);
        }
        let own: Vec<&Path> = self.0.iter().map(|p| p.as_path()).collect();
        st.isolation.wall_std(cmd, &own, &[plugin])
    }
}

impl Drop for Workplace {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Everything a walled process may use: the entries of `/` that hold nothing hidden,
/// and, inside the folders that do, every entry that isn't hidden and holds nothing
/// hidden, and so on down. A link is followed: one that leads into a hidden path, or
/// to a folder above one, is left out.
pub fn around(hidden: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !hidden.is_empty() {
        walk(Path::new("/"), hidden, &mut out);
    } else {
        out.push(PathBuf::from("/"));
    }
    out
}

fn walk(dir: &Path, hidden: &[PathBuf], out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(real) = std::fs::canonicalize(&path) else { continue };
        if hidden.iter().any(|h| real.starts_with(h)) {
            continue;
        }
        let holds_hidden = hidden.iter().any(|h| h.starts_with(&real));
        if !holds_hidden {
            out.push(path);
        } else if real == path && entry.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&path, hidden, out);
        }
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    const CREATE_RULESET_VERSION: u32 = 1;
    const RULE_PATH_BENEATH: libc::c_int = 1;

    const EXECUTE: u64 = 1 << 0;
    const WRITE_FILE: u64 = 1 << 1;
    const READ_FILE: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    const REFER: u64 = 1 << 13;
    const TRUNCATE: u64 = 1 << 14;
    const IOCTL_DEV: u64 = 1 << 15;
    const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
    const SCOPE_SIGNAL: u64 = 1 << 1;

    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
        handled_access_net: u64,
        scoped: u64,
    }

    #[repr(C, packed)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    /// The kernel's Landlock version, or why it has none to give.
    pub fn abi() -> Result<u32, String> {
        // SAFETY: the documented way to ask for the version: no attributes, no size.
        let v = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<RulesetAttr>(), 0usize, CREATE_RULESET_VERSION) };
        if v >= 1 {
            return Ok(v as u32);
        }
        let err = std::io::Error::last_os_error();
        Err(match err.raw_os_error() {
            Some(libc::ENOSYS) => "this Linux kernel has no Landlock (it needs 5.13 or later, built with Landlock)".into(),
            Some(libc::EOPNOTSUPP) => "Landlock is built into this Linux kernel but turned off (add landlock to the kernel's lsm= boot setting)".into(),
            Some(libc::EPERM) => "the container's seccomp profile blocks Landlock (use the container runtime's default profile, which allows it)".into(),
            _ => format!("Landlock isn't usable here: {err}"),
        })
    }

    /// Every access right this kernel knows, and those that apply to a file.
    fn rights(abi: u32) -> (u64, u64) {
        let mut all = (1u64 << 13) - 1;
        let mut file = EXECUTE | WRITE_FILE | READ_FILE;
        if abi >= 2 {
            all |= REFER;
        }
        if abi >= 3 {
            all |= TRUNCATE;
            file |= TRUNCATE;
        }
        if abi >= 5 {
            all |= IOCTL_DEV;
            file |= IOCTL_DEV;
        }
        (all, file)
    }

    /// A ruleset ready for a new process to take on.
    pub struct Ruleset(OwnedFd);

    impl Ruleset {
        pub fn new(abi: u32, open: &[PathBuf], own: &[&Path], read: &[&Path]) -> Result<Ruleset, String> {
            let (all, file) = rights(abi);
            let scoped = if abi >= 6 { SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL } else { 0 };
            let attr = RulesetAttr { handled_access_fs: all, handled_access_net: 0, scoped };
            // SAFETY: a valid attribute struct and its size.
            let fd = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &attr as *const RulesetAttr, std::mem::size_of::<RulesetAttr>(), 0u32) };
            if fd < 0 {
                return Err(format!("making a ruleset: {}", std::io::Error::last_os_error()));
            }
            // SAFETY: a new descriptor that nothing else owns.
            let ruleset = Ruleset(unsafe { OwnedFd::from_raw_fd(fd as i32) });
            for path in open {
                ruleset.allow(path, all, file, false)?;
            }
            for path in own {
                ruleset.allow(path, all, file, true)?;
            }
            for path in read {
                ruleset.allow(path, READ_FILE | READ_DIR | EXECUTE, READ_FILE | EXECUTE, true)?;
            }
            Ok(ruleset)
        }

        /// Let the process use `access` beneath `path` (just `file`'s rights when it is a
        /// file). A path that can't be opened is skipped unless it is `needed`.
        fn allow(&self, path: &Path, access: u64, file: u64, needed: bool) -> Result<(), String> {
            let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return Ok(()) };
            // SAFETY: a NUL-terminated path; O_PATH opens without reading.
            let fd = unsafe { libc::open(c.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
            if fd < 0 {
                return if needed { Err(format!("opening {}: {}", path.display(), std::io::Error::last_os_error())) } else { Ok(()) };
            }
            // SAFETY: the descriptor just opened.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            let is_dir = std::fs::metadata(path).is_ok_and(|m| m.is_dir());
            let attr = PathBeneathAttr { allowed_access: if is_dir { access } else { access & file }, parent_fd: fd.as_raw_fd() };
            // SAFETY: a valid ruleset, rule type and attribute.
            let r = unsafe { libc::syscall(libc::SYS_landlock_add_rule, self.0.as_raw_fd(), RULE_PATH_BENEATH, &attr as *const PathBeneathAttr, 0u32) };
            if r < 0 {
                return Err(format!("a rule for {}: {}", path.display(), std::io::Error::last_os_error()));
            }
            Ok(())
        }
    }

    /// In the new process, before its program starts: no gaining privileges (setuid
    /// programs keep the caller's), then the ruleset for good.
    pub fn enter(ruleset: &Ruleset) -> std::io::Result<()> {
        // SAFETY: plain system calls, safe between fork and exec.
        unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::syscall(libc::SYS_landlock_restrict_self, ruleset.0.as_raw_fd(), 0u32) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use std::path::{Path, PathBuf};

    pub fn abi() -> Result<u32, String> {
        Err("walls need Linux's Landlock, and this server doesn't run on Linux".into())
    }

    pub struct Ruleset;

    impl Ruleset {
        pub fn new(_abi: u32, _open: &[PathBuf], _own: &[&Path], _read: &[&Path]) -> Result<Ruleset, String> {
            Err("not on Linux".into())
        }
    }

    pub fn enter(_ruleset: &Ruleset) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn around_leaves_out_hidden_folders_and_their_parents() {
        let base = std::env::temp_dir().join(format!("osk-around-{}", std::process::id()));
        let data = base.join("data");
        std::fs::create_dir_all(data.join("work")).unwrap();
        std::fs::create_dir_all(base.join("other")).unwrap();
        std::fs::write(base.join("file"), "x").unwrap();
        let hidden = vec![std::fs::canonicalize(&data).unwrap()];
        let open = around(&hidden);
        let real = |p: &Path| std::fs::canonicalize(p).unwrap();
        let open_real: Vec<PathBuf> = open.iter().filter_map(|p| std::fs::canonicalize(p).ok()).collect();
        assert!(open_real.contains(&real(&base.join("other"))), "a sibling folder is open");
        assert!(open_real.contains(&real(&base.join("file"))), "a sibling file is open");
        assert!(!open_real.iter().any(|p| p.starts_with(&hidden[0])), "nothing in the data folder");
        assert!(!open_real.contains(&real(&base)), "not the folder that holds it");
        assert!(!open_real.contains(&PathBuf::from("/")), "not the root");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_link_into_a_hidden_folder_is_left_out() {
        let base = std::env::temp_dir().join(format!("osk-link-{}", std::process::id()));
        let data = base.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::os::unix::fs::symlink(&data, base.join("shortcut")).unwrap();
        let hidden = vec![std::fs::canonicalize(&data).unwrap()];
        let open = around(&hidden);
        assert!(!open.iter().any(|p| p == &base.join("shortcut")), "the link is left out");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn off_and_auto_without_landlock_start_unwalled_and_required_refuses() {
        let off = Isolation { mode: Mode::Off, hidden: vec![], abi: Some(8), why_not: String::new() };
        assert!(!off.walled() && !off.status().refused);
        let auto = Isolation { mode: Mode::Auto, hidden: vec![], abi: None, why_not: "no Landlock".into() };
        let mut cmd = tokio::process::Command::new("/bin/true");
        assert!(auto.wall(&mut cmd, &[], &[]).is_ok());
        assert!(auto.status().detail.contains("no Landlock"));
        let required = Isolation { mode: Mode::Required, hidden: vec![], abi: None, why_not: "no Landlock".into() };
        let err = required.wall(&mut cmd, &[], &[]).unwrap_err();
        assert!(err.contains("required") && err.contains("no Landlock"), "{err}");
        assert!(required.status().refused);
    }
}
