//! Workspace archives: the file a workspace travels in.
//!
//! An archive is a `.tar.gz` holding one folder of small YAML files: what a workspace is
//! made of, and nothing a server made up. This module packs and unpacks that file, and
//! seals the one part of it that is not plain text: the vault's values, when a server
//! admin asks for them, encrypted with a passphrase.
//!
//! An archive that comes in is somebody else's file. It is read into memory within fixed
//! limits and never written to disk, so nothing in it can name a place on the server.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Component;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_norway::Value;

use crate::firststart::random_bytes;
use crate::runbook_file::{text, Map};

/// The largest archive taken, packed.
pub const MAX_PACKED: usize = 16 * 1024 * 1024;
/// The most an archive may hold unpacked, and the most files.
const MAX_UNPACKED: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 2000;

/// The file every archive has, at the top of its folder.
pub const MANIFEST: &str = "manifest.yaml";

/// Pack `files`, each a path under `folder` and its content, as a `.tar.gz`. The same
/// files and time give the same bytes.
pub fn pack(folder: &str, files: &[(String, Vec<u8>)], mtime_secs: u64) -> anyhow::Result<Vec<u8>> {
    let gz = flate2::GzBuilder::new().mtime(0).write(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    for (path, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(mtime_secs);
        header.set_entry_type(tar::EntryType::Regular);
        tar.append_data(&mut header, format!("{folder}/{path}"), content.as_slice())?;
    }
    let mut gz = tar.into_inner()?;
    gz.flush()?;
    Ok(gz.finish()?)
}

/// The files of an archive, by their path under its folder. Only regular files are
/// taken; a link, a path that climbs out, or more than the limits allow is refused.
/// What a Mac's `tar` adds (`._` files) is skipped, so an archive unpacked, changed by
/// hand and packed again reads the same.
pub fn unpack(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    under_the_folder_of(files(bytes)?, MANIFEST).map_err(|found| match found {
        0 => format!("The archive has no {MANIFEST}, so it isn't a workspace archive."),
        _ => format!("The archive has more than one {MANIFEST}: it must hold one workspace."),
    })
}

/// The regular files of a `.tar.gz`, by path, read into memory within the limits.
pub fn files(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let bad = |m: &str| format!("The archive {m}.");
    let not_tar = |e: std::io::Error| bad(&format!("isn't a .tar.gz file, or is damaged ({e})"));
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total: u64 = 0;
    for entry in tar.entries().map_err(not_tar)? {
        let mut entry = entry.map_err(not_tar)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() || kind == tar::EntryType::XGlobalHeader {
            continue;
        }
        let path = entry.path().map_err(|_| bad("has a file name that can't be read"))?.into_owned();
        if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("._")) {
            continue;
        }
        let mut parts: Vec<String> = Vec::new();
        for c in path.components() {
            match c {
                Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
                Component::CurDir => {}
                _ => return Err(bad(&format!("has a path that leaves its folder ({})", path.display()))),
            }
        }
        if parts.is_empty() {
            continue;
        }
        let name = parts.join("/");
        if !kind.is_file() {
            return Err(bad(&format!("has {name}, which isn't a regular file (links aren't taken)")));
        }
        if files.len() >= MAX_FILES {
            return Err(bad(&format!("has more than {MAX_FILES} files")));
        }
        // Read what is there, not what the header says is there, and stop at the limit.
        let mut content = Vec::new();
        let room = MAX_UNPACKED - total;
        (&mut entry).take(room + 1).read_to_end(&mut content).map_err(not_tar)?;
        total += content.len() as u64;
        if total > MAX_UNPACKED {
            return Err(bad(&format!("is larger than {} MB unpacked", MAX_UNPACKED / 1024 / 1024)));
        }
        if files.insert(name.clone(), content).is_some() {
            return Err(bad(&format!("has {name} twice")));
        }
    }
    Ok(files)
}

/// The files of an archive by their path under its folder, which is where `marker` is:
/// at the top, or one folder down. When the marker isn't there exactly once, how many
/// times it is.
pub fn under_the_folder_of(files: BTreeMap<String, Vec<u8>>, marker: &str) -> Result<BTreeMap<String, Vec<u8>>, usize> {
    let markers: Vec<&String> = files.keys().filter(|k| *k == marker || (k.matches('/').count() == 1 && k.ends_with(&format!("/{marker}")))).collect();
    let [one] = markers.as_slice() else { return Err(markers.len()) };
    let prefix = one.strip_suffix(marker).unwrap_or_default().to_string();
    Ok(files.into_iter().filter_map(|(k, v)| k.strip_prefix(&prefix).map(|rest| (rest.to_string(), v))).collect())
}

/// How a secrets file is written, on its first line.
pub const SECRET_VALUES_FORMAT: &str = "workspace-secrets/v1";
/// What the encryption is bound to, so the ciphertext is of use nowhere else.
const SECRET_VALUES_CONTEXT: &[u8] = b"opskills workspace-secrets/v1";

/// How hard the passphrase is stretched into a key: Argon2id with 64 MiB and three
/// passes, as RFC 9106 advises where memory is short. The file says what was used, so
/// a later version can ask for more and still read these.
#[cfg(not(test))]
const KDF: (u32, u32, u32) = (64 * 1024, 3, 1);
/// Tests build without optimizing, where that would take many seconds each time.
#[cfg(test)]
const KDF: (u32, u32, u32) = (64, 1, 1);

/// The most a file may ask of the server to open it: it is somebody else's file.
const MAX_KDF_MEMORY_KIB: u32 = 256 * 1024;
const MAX_KDF_ITERATIONS: u32 = 16;
const MAX_KDF_PARALLELISM: u32 = 16;

pub const MIN_PASSPHRASE: usize = 12;
const MAX_PASSPHRASE: usize = 256;

pub fn validate_passphrase(passphrase: &str) -> Result<(), String> {
    let n = passphrase.chars().count();
    if n < MIN_PASSPHRASE {
        return Err(format!("A passphrase needs at least {MIN_PASSPHRASE} characters. It is all that protects the values in the file."));
    }
    if n > MAX_PASSPHRASE {
        return Err(format!("A passphrase can have at most {MAX_PASSPHRASE} characters."));
    }
    Ok(())
}

/// The file that holds a vault's values in an archive.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretValuesFile {
    opskills: String,
    cipher: String,
    kdf: String,
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
    salt: String,
    nonce: String,
    ciphertext: String,
}

/// What is encrypted: every secret's value by its full name.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretValues {
    secrets: BTreeMap<String, String>,
}

/// One key at a time: making one takes tens of megabytes for a second or so, and a file
/// that comes in may ask for more. Requests that arrive together wait their turn.
static STRETCHING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn key_from(passphrase: &str, salt: &[u8], (memory_kib, iterations, parallelism): (u32, u32, u32)) -> Result<[u8; 32], String> {
    let _one_at_a_time = STRETCHING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let params = argon2::Params::new(memory_kib, iterations, parallelism, Some(32)).map_err(|e| format!("its key settings can't be used ({e})"))?;
    let mut key = [0u8; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| format!("making its key failed ({e})"))?;
    Ok(key)
}

fn cipher(key: &[u8; 32]) -> Result<Aes256Gcm, String> {
    let key = aes_gcm::Key::<Aes256Gcm>::try_from(&key[..]).map_err(|_| "the key has the wrong length".to_string())?;
    Ok(Aes256Gcm::new(&key))
}

/// The values of a vault as an archive's `secrets.enc`: encrypted with a key made from
/// `passphrase`, with the vault's own cipher.
pub fn seal_secret_values(passphrase: &str, values: &BTreeMap<String, String>) -> anyhow::Result<String> {
    let salt = random_bytes::<16>();
    let nonce_bytes = random_bytes::<12>();
    let key = key_from(passphrase, &salt, KDF).map_err(|e| anyhow::anyhow!("sealing an archive's secrets: {e}"))?;
    let nonce = aes_gcm::Nonce::try_from(&nonce_bytes[..]).map_err(|_| anyhow::anyhow!("bad nonce length"))?;
    let plain = serde_json::to_vec(&SecretValues { secrets: values.clone() })?;
    let sealed = cipher(&key).map_err(|e| anyhow::anyhow!(e))?.encrypt(&nonce, Payload { msg: &plain, aad: SECRET_VALUES_CONTEXT }).map_err(|_| anyhow::anyhow!("encryption failed"))?;
    let mut m = Map::default();
    m.put("opskills", text(SECRET_VALUES_FORMAT));
    m.put("cipher", text("aes-256-gcm"));
    m.put("kdf", text("argon2id"));
    m.put("memory_kib", Value::Number(KDF.0.into()));
    m.put("iterations", Value::Number(KDF.1.into()));
    m.put("parallelism", Value::Number(KDF.2.into()));
    m.put("salt", text(&hex::encode(salt)));
    m.put("nonce", text(&hex::encode(nonce_bytes)));
    m.put("ciphertext", text(&base64::engine::general_purpose::STANDARD.encode(sealed)));
    Ok(crate::yaml::write(&m.done()))
}

/// Why an archive's values didn't open.
#[derive(Debug, PartialEq)]
pub enum NotOpened {
    /// The passphrase is not the one the file was sealed with (or the file was changed).
    WrongPassphrase,
    /// The file itself can't be used.
    Unreadable(String),
}

/// The values in an archive's `secrets.enc`, opened with `passphrase`.
pub fn open_secret_values(passphrase: &str, file: &str) -> Result<BTreeMap<String, String>, NotOpened> {
    let unreadable = |m: String| NotOpened::Unreadable(format!("The archive's secrets.enc can't be read: {m}."));
    let f: SecretValuesFile = serde_norway::from_str(file).map_err(|e| unreadable(e.to_string()))?;
    if f.opskills != SECRET_VALUES_FORMAT || f.cipher != "aes-256-gcm" || f.kdf != "argon2id" {
        return Err(unreadable(format!("it is written as {} with {} and {}, and this version of OpSkills reads {SECRET_VALUES_FORMAT} with aes-256-gcm and argon2id", f.opskills, f.cipher, f.kdf)));
    }
    if f.memory_kib > MAX_KDF_MEMORY_KIB || f.iterations > MAX_KDF_ITERATIONS || f.parallelism > MAX_KDF_PARALLELISM {
        return Err(unreadable("it asks for more memory or time to open than this server gives a file".into()));
    }
    let salt = hex::decode(f.salt.trim()).map_err(|_| unreadable("its salt isn't hex".into()))?;
    let nonce_bytes = hex::decode(f.nonce.trim()).map_err(|_| unreadable("its nonce isn't hex".into()))?;
    let nonce = aes_gcm::Nonce::try_from(&nonce_bytes[..]).map_err(|_| unreadable("its nonce has the wrong length".into()))?;
    let sealed = base64::engine::general_purpose::STANDARD.decode(f.ciphertext.trim()).map_err(|_| unreadable("its ciphertext isn't base64".into()))?;
    let key = key_from(passphrase, &salt, (f.memory_kib, f.iterations, f.parallelism)).map_err(unreadable)?;
    let plain = cipher(&key).map_err(unreadable)?.decrypt(&nonce, Payload { msg: &sealed, aad: SECRET_VALUES_CONTEXT }).map_err(|_| NotOpened::WrongPassphrase)?;
    let values: SecretValues = serde_json::from_slice(&plain).map_err(|e| unreadable(format!("what it holds isn't a list of secrets ({e})")))?;
    Ok(values.secrets)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: &str) -> (String, Vec<u8>) {
        (path.to_string(), content.as_bytes().to_vec())
    }

    /// A `.tar.gz` made by hand, entry by entry, to say things `pack` never would.
    fn tar_gz(build: impl FnOnce(&mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>)) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
        build(&mut tar);
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn entry(tar: &mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>, path: &str, content: &[u8]) {
        let mut h = tar::Header::new_gnu();
        h.set_size(content.len() as u64);
        h.set_mode(0o644);
        h.set_entry_type(tar::EntryType::Regular);
        // Set the name as it is given, dots and all, which `append_data` would refuse.
        h.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
        h.set_cksum();
        tar.append(&h, content).unwrap();
    }

    #[test]
    fn an_archive_unpacks_to_what_was_packed() {
        let files = vec![file("manifest.yaml", "opskills: workspace-archive/v1\n"), file("runbooks/restart-web.yaml", "name: Restart\n"), file("members.yaml", "")];
        let packed = pack("shop", &files, 1_800_000_000).unwrap();
        let back = unpack(&packed).unwrap();
        assert_eq!(back.keys().collect::<Vec<_>>(), ["manifest.yaml", "members.yaml", "runbooks/restart-web.yaml"]);
        assert_eq!(back["runbooks/restart-web.yaml"], b"name: Restart\n");
        // The same files at the same time are the same bytes.
        assert_eq!(pack("shop", &files, 1_800_000_000).unwrap(), packed);
    }

    #[test]
    fn an_archive_packed_again_by_hand_reads_the_same() {
        // No folder, a `./` in front, a Mac's `._` files, and folders listed on their own.
        let packed = tar_gz(|tar| {
            let mut dir = tar::Header::new_gnu();
            dir.set_entry_type(tar::EntryType::Directory);
            dir.set_size(0);
            dir.set_mode(0o755);
            tar.append_data(&mut dir, "runbooks/", std::io::empty()).unwrap();
            entry(tar, "./manifest.yaml", b"m");
            entry(tar, "./._manifest.yaml", b"mac");
            entry(tar, "./runbooks/a.yaml", b"a");
            entry(tar, "./runbooks/._a.yaml", b"mac");
        });
        let back = unpack(&packed).unwrap();
        assert_eq!(back.keys().collect::<Vec<_>>(), ["manifest.yaml", "runbooks/a.yaml"]);
        // Files beside the archive's folder aren't part of it.
        let packed = tar_gz(|tar| {
            entry(tar, "shop/manifest.yaml", b"m");
            entry(tar, "shop/workspace.yaml", b"w");
            entry(tar, "README.txt", b"hello");
        });
        assert_eq!(unpack(&packed).unwrap().keys().collect::<Vec<_>>(), ["manifest.yaml", "workspace.yaml"]);
    }

    #[test]
    fn what_is_not_an_archive_is_refused() {
        assert!(unpack(b"not a tar file").unwrap_err().contains("isn't a .tar.gz file"));
        let no_manifest = tar_gz(|tar| entry(tar, "shop/workspace.yaml", b"w"));
        assert!(unpack(&no_manifest).unwrap_err().contains("has no manifest.yaml"));
        let two = tar_gz(|tar| {
            entry(tar, "a/manifest.yaml", b"m");
            entry(tar, "b/manifest.yaml", b"m");
        });
        assert!(unpack(&two).unwrap_err().contains("more than one manifest.yaml"));
        let climbs = tar_gz(|tar| entry(tar, "../manifest.yaml", b"m"));
        assert!(unpack(&climbs).unwrap_err().contains("leaves its folder"));
        let absolute = tar_gz(|tar| entry(tar, "/etc/manifest.yaml", b"m"));
        assert!(unpack(&absolute).unwrap_err().contains("leaves its folder"));
        let link = tar_gz(|tar| {
            entry(tar, "manifest.yaml", b"m");
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            tar.append_link(&mut h, "workspace.yaml", "/etc/passwd").unwrap();
        });
        assert!(unpack(&link).unwrap_err().contains("isn't a regular file"));
        let twice = tar_gz(|tar| {
            entry(tar, "manifest.yaml", b"m");
            entry(tar, "manifest.yaml", b"m");
        });
        assert!(unpack(&twice).unwrap_err().contains("twice"));
    }

    #[test]
    fn an_archive_that_unpacks_too_large_is_refused() {
        // Zeros pack to almost nothing: a small file that would fill the memory.
        let chunk = vec![0u8; 8 * 1024 * 1024];
        let bomb = tar_gz(|tar| {
            entry(tar, "manifest.yaml", b"m");
            for i in 0..9 {
                entry(tar, &format!("runbooks/{i}.yaml"), &chunk);
            }
        });
        assert!(bomb.len() < 1024 * 1024, "{}", bomb.len());
        assert!(unpack(&bomb).unwrap_err().contains("larger than 64 MB"));
        let many = tar_gz(|tar| {
            for i in 0..=MAX_FILES {
                entry(tar, &format!("runbooks/{i}.yaml"), b"x");
            }
        });
        assert!(unpack(&many).unwrap_err().contains("more than 2000 files"));
    }

    #[test]
    fn secret_values_open_only_with_their_passphrase() {
        let values: BTreeMap<String, String> = [("DB_PASSWORD".to_string(), "hunter2-hunter2".to_string()), ("prod/db/TOKEN".to_string(), "line one\nline two \u{e9}".to_string())].into();
        let sealed = seal_secret_values("correct horse battery", &values).unwrap();
        assert!(sealed.starts_with("opskills: workspace-secrets/v1\ncipher: aes-256-gcm\nkdf: argon2id\n"), "{sealed}");
        assert!(!sealed.contains("hunter2") && !sealed.contains("DB_PASSWORD"), "names are sealed too: {sealed}");
        assert_eq!(open_secret_values("correct horse battery", &sealed).unwrap(), values);
        assert_eq!(open_secret_values("correct horse battery!", &sealed), Err(NotOpened::WrongPassphrase));
        // Salted: the same values sealed twice are different files.
        assert_ne!(seal_secret_values("correct horse battery", &values).unwrap(), sealed);
        // A changed file doesn't open, whatever was changed. One character of the
        // ciphertext, wherever its line begins: a value that starts with a digit is quoted.
        let flipped: String = sealed
            .lines()
            .map(|line| match line.strip_prefix("ciphertext: ") {
                Some(value) => {
                    let mid = value.len() / 2;
                    let other = if &value[mid..=mid] == "A" { "B" } else { "A" };
                    format!("ciphertext: {}{other}{}\n", &value[..mid], &value[mid + 1..])
                }
                None => format!("{line}\n"),
            })
            .collect();
        assert_ne!(flipped, sealed);
        assert_eq!(open_secret_values("correct horse battery", &flipped), Err(NotOpened::WrongPassphrase));
        let weaker = sealed.replace("iterations: 1", "iterations: 2");
        assert_eq!(open_secret_values("correct horse battery", &weaker), Err(NotOpened::WrongPassphrase));
    }

    #[test]
    fn a_secrets_file_cannot_ask_for_the_servers_memory() {
        let sealed = seal_secret_values("correct horse battery", &BTreeMap::new()).unwrap();
        for (from, to) in [("memory_kib: 64", "memory_kib: 4000000"), ("iterations: 1", "iterations: 1000"), ("parallelism: 1", "parallelism: 64")] {
            let greedy = sealed.replace(from, to);
            assert_ne!(greedy, sealed);
            match open_secret_values("correct horse battery", &greedy) {
                Err(NotOpened::Unreadable(why)) => assert!(why.contains("more memory or time"), "{why}"),
                other => panic!("{other:?}"),
            }
        }
        for broken in ["", "opskills: workspace-secrets/v2\n", &sealed.replace("aes-256-gcm", "rot13"), &sealed.replace("salt: ", "salt: zz"), &format!("{sealed}extra: 1\n")] {
            assert!(matches!(open_secret_values("correct horse battery", broken), Err(NotOpened::Unreadable(_))), "{broken}");
        }
        assert!(validate_passphrase("short").is_err());
        assert!(validate_passphrase("twelve chars").is_ok());
        assert!(validate_passphrase(&"x".repeat(257)).is_err());
    }
}
