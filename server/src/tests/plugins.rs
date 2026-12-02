//! Plugins: a signed catalog served locally, installing, updating, uploading, removing,
//! safe unpacking, and inventory sources that run a plugin.

use std::sync::{Arc, Mutex};

use base64::Engine;
use ed25519_dalek::Signer;
use sha2::{Digest, Sha256};

use super::*;

/// A plugin archive: the manifest and a shell script that lists two hosts, using its
/// settings, and fails with its secret in the message when FAIL is set.
fn archive(name: &str, version: &str, extra: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
    let manifest = format!(
        r#"name = "{name}"
title = "Acme inventory"
version = "{version}"
type = "inventory"
description = "Test plugin."
executable = "list-hosts"
min_opskills = "0.19.0"
license = "Apache-2.0"

[[settings]]
key = "PREFIX"
label = "Name prefix"
type = "text"
required = true

[[settings]]
key = "COUNT"
label = "How many"
type = "number"
default = "2"

[[settings]]
key = "TOKEN"
label = "API token"
type = "secret"

[[settings]]
key = "FAIL"
label = "Fail"
type = "boolean"
"#
    );
    let script = format!(
        "#!/bin/sh\nif [ \"$OPSKILLS_CONFIG_FAIL\" = true ]; then echo \"boom with $OPSKILLS_CONFIG_TOKEN\" >&2; exit 2; fi\n\
         printf '{{\"hosts\": [{{\"name\": \"%s-1\", \"attributes\": {{\"version\": \"{version}\", \"count\": \"%s\", \"token-length\": \"%s\", \"source\": \"%s\"}}}}]}}' \
         \"$OPSKILLS_CONFIG_PREFIX\" \"$OPSKILLS_CONFIG_COUNT\" \"${{#OPSKILLS_CONFIG_TOKEN}}\" \"$OPSKILLS_SOURCE\"\n"
    );
    let mut files: Vec<(&str, Vec<u8>, tar::EntryType)> = vec![("opskills-plugin.toml", manifest.into_bytes(), tar::EntryType::Regular), ("list-hosts", script.into_bytes(), tar::EntryType::Regular)];
    files.extend(extra.iter().map(|(p, d, t)| (*p, d.to_vec(), *t)));
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    for (path, data, kind) in files {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(if kind == tar::EntryType::Regular { data.len() as u64 } else { 0 });
        h.set_mode(0o644);
        if kind == tar::EntryType::Symlink {
            h.set_link_name("/etc/passwd").unwrap();
        }
        // Write the raw name, so a test can put "../" in it.
        h.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
        h.set_cksum();
        tar.append(&h, data.as_slice()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

pub(super) fn sha(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// A local catalog: archives by file name, and the catalog's versions, signed with a test key.
pub(super) struct CatalogServer {
    pub(super) base: String,
    files: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    key: ed25519_dalek::SigningKey,
}

impl CatalogServer {
    pub(super) async fn start() -> CatalogServer {
        let files: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>> = Arc::default();
        let f2 = files.clone();
        let app = Router::new().route(
            "/{file}",
            axum::routing::get(move |axum::extract::Path(file): axum::extract::Path<String>| {
                let f = f2.clone();
                async move {
                    match f.lock().unwrap().get(&file) {
                        Some(b) => (StatusCode::OK, b.clone()),
                        None => (StatusCode::NOT_FOUND, Vec::new()),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        CatalogServer { base, files, key: ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]) }
    }

    pub(super) fn public_key(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.key.verifying_key().to_bytes())
    }

    /// Publish `versions` of plugin `name`: (version, archive, sha256 to claim).
    fn publish(&self, name: &str, versions: &[(&str, &[u8], Option<&str>)]) {
        let mut files = self.files.lock().unwrap();
        let mut list = Vec::new();
        for (version, data, claimed) in versions {
            let file = format!("{name}-{version}.tar.gz");
            files.insert(file.clone(), data.to_vec());
            let sum = claimed.map(str::to_string).unwrap_or_else(|| sha(data));
            list.push(json!({"version": version, "min_opskills": "0.19.0", "notes": "", "downloads": {crate::plugins::platform(): {"url": format!("{}/{file}", self.base), "sha256": sum}}}));
        }
        let catalog = json!({"format": 1, "plugins": [{"name": name, "title": "Acme inventory", "type": "inventory", "description": "Test plugin.", "license": "Apache-2.0", "homepage": "", "versions": list}]});
        drop(files);
        self.sign(&catalog);
    }

    /// Put `catalog` up as the catalog, signed.
    pub(super) fn sign(&self, catalog: &Value) {
        let catalog = catalog.to_string();
        let sig = base64::engine::general_purpose::STANDARD.encode(self.key.sign(catalog.as_bytes()).to_bytes());
        let mut files = self.files.lock().unwrap();
        files.insert("catalog.json".into(), catalog.into_bytes());
        files.insert("catalog.json.sig".into(), sig.into_bytes());
    }

    /// Serve `data` as `file`, or stop serving it.
    pub(super) fn put(&self, file: &str, data: Option<&[u8]>) {
        let mut files = self.files.lock().unwrap();
        match data {
            Some(d) => files.insert(file.to_string(), d.to_vec()),
            None => files.remove(file),
        };
    }
}

async fn plugin_server(cat: &CatalogServer, folder: Option<std::path::PathBuf>) -> (TestServer, String) {
    let (url, key) = (format!("{}/catalog.json", cat.base), cat.public_key());
    let s = server_with(move |cfg| {
        cfg.plugins.catalog_url = url;
        cfg.plugins.catalog_key = key;
        cfg.plugins.dir = folder;
    });
    let c = sign_in(&s).await;
    (s, c)
}

async fn upload(s: &TestServer, c: &str, data: &[u8], custom: bool) -> Reply {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/plugins/upload{}", if custom { "?custom=true" } else { "" }))
        .header(header::COOKIE, c)
        .header("x-opskills-request", "1")
        .header(header::CONTENT_TYPE, "application/gzip")
        .body(Body::from(data.to_vec()))
        .unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Reply { status, cookie: None, body: String::from_utf8_lossy(&bytes).into() }
}

#[tokio::test]
async fn plugins_install_from_the_signed_catalog_and_run_as_sources() {
    let cat = CatalogServer::start().await;
    let v1 = archive("acme", "0.1.0", &[]);
    cat.publish("acme", &[("0.1.0", &v1, None)]);
    let (s, c) = plugin_server(&cat, None).await;

    let list = call(&s.app, "GET", "/api/v1/plugins", None, Some(&c), false).await.json();
    assert_eq!((list["catalog"][0]["name"].as_str(), list["catalog"][0]["version"].as_str(), list["catalog_error"].clone()), (Some("acme"), Some("0.1.0"), Value::Null), "{list}");
    let r = call(&s.app, "POST", "/api/v1/plugins/install", Some(json!({"name": "acme"})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["origin"], "official");

    // A workspace Admin (not a server admin) uses it in a source, with a secret setting.
    let wsadmin = user_with_role(&s, &c, "wsadmin", "admin").await;
    assert_eq!(call(&s.app, "GET", "/api/v1/plugins", None, Some(&wsadmin), false).await.status, StatusCode::FORBIDDEN);
    let avail = call(&s.app, "GET", "/api/v1/plugins/available", None, Some(&wsadmin), false).await.json();
    assert_eq!(avail[0]["settings"][0]["key"], "PREFIX");
    assert_eq!(add_secret(&s, &c, "acme/TOKEN", "t0ken-value-99").await.status, StatusCode::CREATED);
    let body = json!({"name": "Acme", "type": "plugin", "plugin": "acme", "settings": {"PREFIX": "vm", "TOKEN": "acme/TOKEN"}});
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(body.clone()), Some(&wsadmin), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.json()["id"].as_str().unwrap().to_string();
    assert_eq!(r.json()["state"]["error"], Value::Null, "{}", r.body);
    let host = &r.json()["hosts"][0]["host"];
    let host = if host.is_null() { &r.json()["hosts"][0] } else { host };
    assert_eq!(host["name"], "vm-1");
    assert_eq!(host["attributes"], json!({"version": "0.1.0", "count": "2", "token-length": "14", "source": "Acme"}), "the default and the secret arrive");

    // Settings are checked against the manifest.
    for (settings, want) in [(json!({"PREFIX": "x", "COUNT": "many"}), "must be a number"), (json!({"COUNT": "3"}), "set Name prefix"), (json!({"PREFIX": "x", "NOPE": "1"}), "has no setting NOPE"), (json!({"PREFIX": "x", "TOKEN": "missing/TOKEN"}), "no secret named")] {
        let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Bad", "type": "plugin", "plugin": "acme", "settings": settings})), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{want}: {}", r.body);
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Bad", "type": "plugin", "plugin": "nope", "settings": {}})), Some(&c), true).await;
    assert!(r.body.contains("isn't installed"), "{}", r.body);

    // A failing plugin keeps the last hosts and its secret stays hidden.
    let mut failing = body.clone();
    failing["settings"]["FAIL"] = json!("true");
    let r = call(&s.app, "PUT", &format!("/api/v1/inventory/sources/{id}"), Some(failing), Some(&c), true).await;
    let err = r.json()["state"]["error"].as_str().unwrap_or("").to_string();
    assert!(err.contains("boom with ••••••") && !err.contains("t0ken"), "{}", r.body);
    call(&s.app, "PUT", &format!("/api/v1/inventory/sources/{id}"), Some(body.clone()), Some(&c), true).await;

    // An update shows, installs, and the source runs the new version.
    let v2 = archive("acme", "0.2.0", &[]);
    cat.publish("acme", &[("0.2.0", &v2, None), ("0.1.0", &v1, None)]);
    let list = call(&s.app, "GET", "/api/v1/plugins?refresh=true", None, Some(&c), false).await.json();
    assert_eq!((list["installed"][0]["version"].as_str(), list["installed"][0]["update"].as_str()), (Some("0.1.0"), Some("0.2.0")), "{list}");
    assert_eq!(list["installed"][0]["used_by"], json!([{"workspace": "default", "source": "Acme"}]));
    assert_eq!(call(&s.app, "POST", "/api/v1/plugins/install", Some(json!({"name": "acme"})), Some(&c), true).await.status, StatusCode::OK);
    let r = call(&s.app, "POST", &format!("/api/v1/inventory/sources/{id}/refresh"), Some(json!({})), Some(&c), true).await;
    assert!(r.body.contains("\"version\":\"0.2.0\""), "{}", r.body);
    assert!(!s.dir.join("plugins/acme/0.1.0").exists() && s.dir.join("plugins/acme/0.2.0/list-hosts").exists());

    // It can't be removed while a source uses it; after that it can, and the source says why it fails.
    let r = call(&s.app, "DELETE", "/api/v1/plugins/acme", None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body.contains("Acme (default)"), "{}", r.body);
    let other = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Plain", "type": "static", "hosts": []})), Some(&c), true).await.json();
    call(&s.app, "DELETE", &format!("/api/v1/inventory/sources/{id}"), None, Some(&c), true).await;
    assert_eq!(call(&s.app, "DELETE", "/api/v1/plugins/acme", None, Some(&c), true).await.status, StatusCode::NO_CONTENT);
    assert!(!s.dir.join("plugins/acme").exists());
    assert!(other["id"].is_string());

    let audit = call(&s.app, "GET", "/api/v1/audit?action=plugin.", None, Some(&c), false).await.json();
    let actions: Vec<&str> = audit["events"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert_eq!(actions, ["plugin.remove", "plugin.update", "plugin.install"]);
}

#[tokio::test]
async fn downloads_and_uploads_are_checked() {
    let cat = CatalogServer::start().await;
    let good = archive("acme", "0.1.0", &[]);
    let wrong = "0".repeat(64);
    cat.publish("acme", &[("0.1.0", &good, Some(&wrong))]);
    let (s, c) = plugin_server(&cat, None).await;
    let r = call(&s.app, "POST", "/api/v1/plugins/install", Some(json!({"name": "acme"})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body.contains("doesn't match the catalog's checksum"), "{}", r.body);

    // A catalog that isn't signed with the configured key is refused.
    cat.files.lock().unwrap().insert("catalog.json.sig".into(), base64::engine::general_purpose::STANDARD.encode([1u8; 64]).into_bytes());
    let list = call(&s.app, "GET", "/api/v1/plugins?refresh=true", None, Some(&c), false).await.json();
    assert!(list["catalog_error"].as_str().unwrap().contains("signature doesn't match"), "{list}");
    assert_eq!(list["catalog"], Value::Null);

    // Uploads: one the catalog lists is official; anything else only as custom.
    cat.publish("acme", &[("0.1.0", &good, None)]);
    call(&s.app, "GET", "/api/v1/plugins?refresh=true", None, Some(&c), false).await;
    let r = upload(&s, &c, &good, false).await;
    assert_eq!((r.status, r.json()["origin"].as_str()), (StatusCode::OK, Some("official")), "{}", r.body);
    let mine = archive("my-inventory", "1.0.0", &[]);
    let r = upload(&s, &c, &mine, false).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body.contains("custom plugin"), "{}", r.body);
    let r = upload(&s, &c, &mine, true).await;
    assert_eq!((r.status, r.json()["origin"].as_str()), (StatusCode::OK, Some("custom")), "{}", r.body);

    // Archives can't write outside their folder, link elsewhere, or lack their executable.
    for (bad, want) in [
        (archive("evil", "0.1.0", &[("../escape.txt", b"x", tar::EntryType::Regular)]), "leaves its folder"),
        (archive("evil", "0.1.0", &[("link", b"", tar::EntryType::Symlink)]), "links aren't allowed"),
        (b"not a tarball".to_vec(), "isn't a .tar.gz"),
    ] {
        let r = upload(&s, &c, &bad, true).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{want}: {}", r.body);
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }
    assert!(!s.dir.join("escape.txt").exists() && !s.dir.join("plugins/evil").exists());
    let leftovers: Vec<_> = std::fs::read_dir(s.dir.join("plugins")).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert!(leftovers.iter().all(|n| !n.starts_with(".incoming")), "{leftovers:?}");
}

#[tokio::test]
async fn plugins_in_the_folder_are_used_but_not_managed() {
    let cat = CatalogServer::start().await;
    let folder = std::env::temp_dir().join(format!("opskills-plugins-{}", uuid::Uuid::now_v7()));
    let unpacked = folder.join("acme");
    std::fs::create_dir_all(&unpacked).unwrap();
    let packed = archive("acme", "0.3.0", &[]);
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&packed[..]));
    tar.unpack(&unpacked).unwrap();
    std::fs::set_permissions(unpacked.join("list-hosts"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (s, c) = plugin_server(&cat, Some(folder.clone())).await;
    let list = call(&s.app, "GET", "/api/v1/plugins", None, Some(&c), false).await.json();
    assert_eq!((list["installed"][0]["origin"].as_str(), list["installed"][0]["version"].as_str()), (Some("folder"), Some("0.3.0")));
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Folder", "type": "plugin", "plugin": "acme", "settings": {"PREFIX": "f"}})), Some(&c), true).await;
    assert_eq!((r.status, r.json()["state"]["host_count"].as_u64()), (StatusCode::CREATED, Some(1)), "{}", r.body);
    let r = call(&s.app, "DELETE", "/api/v1/plugins/acme", None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let _ = std::fs::remove_dir_all(folder);
}

#[tokio::test]
async fn sources_can_give_an_ssh_address_and_short_agent_names_match() {
    let s = server();
    let c = sign_in(&s).await;
    // The test agent reports the hostname web-1.internal; give it a short one.
    let t = call(&s.app, "POST", "/api/v1/hosts/enrollment-tokens", None, Some(&c), true).await.json()["token"].as_str().unwrap().to_string();
    let r = agent_call(&s.app, "/api/v1/agent/enroll", json!({"token": t, "info": {"hostname": "ip-10-0-0-5", "os": "Ubuntu", "arch": "amd64", "version": "test"}, "name": "ubuntu-box", "tags": []}), None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let k = add_secret(&s, &c, "SSH_KEY", "-----BEGIN KEY-----").await;
    assert_eq!(k.status, StatusCode::CREATED, "{}", k.body);
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Cloud", "type": "static", "ssh": {"secret": "SSH_KEY"}, "hosts": [
        {"name": "aws-ubuntu", "hostname": "ip-10-0-0-5.us-west-2.compute.internal", "attributes": {"ec2.instance_id": "i-1"}},
        {"name": "aws-other", "hostname": "ip-10-0-0-9.us-west-2.compute.internal", "ssh": {"address": "10.0.0.9"}},
    ]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let hosts = call(&s.app, "GET", "/api/v1/hosts", None, Some(&c), false).await.json();
    let find = |n: &str| hosts.as_array().unwrap().iter().find(|h| h["name"] == n).cloned();
    let agent = find("ubuntu-box").unwrap();
    assert_eq!((agent["reach"].as_str(), agent["attributes"]["ec2.instance_id"].as_str()), (Some("agent"), Some("i-1")), "the short agent name matched");
    assert!(find("aws-ubuntu").is_none());
    assert_eq!(find("aws-other").unwrap()["ssh"]["address"], "10.0.0.9");
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Bad", "type": "static", "ssh": {"secret": "SSH_KEY"}, "hosts": [{"name": "x", "ssh": {"address": "-oProxyCommand=sh"}}]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
}

/// An archive as macOS's tar makes it: a `._` metadata file, and a file with a run of
/// zeros stored as a pax 1.0 sparse file.
fn mac_archive() -> (Vec<u8>, Vec<u8>) {
    let base = archive("macplug", "1.0.0", &[]);
    let mut out = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    let mut src = tar::Archive::new(flate2::read::GzDecoder::new(&base[..]));
    for e in src.entries().unwrap() {
        let mut e = e.unwrap();
        let h = e.header().clone();
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut e, &mut data).unwrap();
        out.append(&h, data.as_slice()).unwrap();
    }
    // The real file: "head" + 600 zero bytes + "tail".
    let mut real = b"head".to_vec();
    real.extend([0u8; 600]);
    real.extend(b"tail");
    let mut stored = b"2\n0\n4\n604\n4\n".to_vec();
    stored.resize(512, 0);
    stored.extend(b"headtail");
    out.append_pax_extensions([("GNU.sparse.major", &b"1"[..]), ("GNU.sparse.minor", b"0"), ("GNU.sparse.name", b"./data.bin"), ("GNU.sparse.realsize", real.len().to_string().as_bytes())]).unwrap();
    let mut h = tar::Header::new_ustar();
    h.set_path("./GNUSparseFile.0/data.bin").unwrap();
    h.set_size(stored.len() as u64);
    h.set_mode(0o644);
    h.set_entry_type(tar::EntryType::Regular);
    h.set_cksum();
    out.append(&h, stored.as_slice()).unwrap();
    let mut h = tar::Header::new_ustar();
    h.set_path("./._list-hosts").unwrap();
    h.set_size(4);
    h.set_mode(0o644);
    h.set_cksum();
    out.append(&h, &b"meta"[..]).unwrap();
    (out.into_inner().unwrap().finish().unwrap(), real)
}

#[tokio::test]
async fn archives_made_on_a_mac_unpack() {
    let cat = CatalogServer::start().await;
    let (s, c) = plugin_server(&cat, None).await;
    let (archive, real) = mac_archive();
    let r = upload(&s, &c, &archive, true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let dir = s.dir.join("plugins/macplug/1.0.0");
    assert_eq!(std::fs::read(dir.join("data.bin")).unwrap(), real, "the sparse file is filled in");
    assert!(!dir.join("._list-hosts").exists() && !dir.join("GNUSparseFile.0").exists());
    assert!(dir.join("list-hosts").is_file());
}
