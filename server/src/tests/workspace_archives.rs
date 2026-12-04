//! Workspace archives: a workspace as one file, out of one server and into another.

use std::collections::BTreeMap;

use super::*;

/// A request whose body is a file, or whose answer is one.
async fn raw(s: &TestServer, method: &str, path: &str, cookie: &str, content_type: Option<&str>, body: Vec<u8>) -> (StatusCode, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(path).header(header::COOKIE, cookie).header("x-opskills-request", "1");
    if let Some(t) = content_type {
        req = req.header(header::CONTENT_TYPE, t);
    }
    let res = s.app.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
    let status = res.status();
    (status, res.into_body().collect().await.unwrap().to_bytes().to_vec())
}

pub(super) async fn export(s: &TestServer, cookie: &str, ws: &str) -> Vec<u8> {
    let (status, bytes) = raw(s, "GET", &format!("/api/v1/workspaces/{ws}/export"), cookie, None, vec![]).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    bytes
}

async fn export_with_values(s: &TestServer, cookie: &str, ws: &str, passphrase: &str) -> (StatusCode, Vec<u8>) {
    raw(s, "POST", &format!("/api/v1/workspaces/{ws}/export"), cookie, Some("application/json"), json!({"passphrase": passphrase}).to_string().into_bytes()).await
}

/// Send an archive as it is, the way `curl --data-binary @file` does.
pub(super) async fn import(s: &TestServer, cookie: &str, path: &str, archive: &[u8]) -> Reply {
    let (status, bytes) = raw(s, "POST", path, cookie, Some("application/gzip"), archive.to_vec()).await;
    Reply { status, cookie: None, body: String::from_utf8_lossy(&bytes).into() }
}

/// Send an archive in JSON, with the passphrase that opens its values.
async fn import_with(s: &TestServer, cookie: &str, path: &str, archive: &[u8], passphrase: &str) -> Reply {
    use base64::Engine;
    let body = json!({"archive": base64::engine::general_purpose::STANDARD.encode(archive), "passphrase": passphrase});
    call(&s.app, "POST", path, Some(body), Some(cookie), true).await
}

/// The files of an archive, by name.
pub(super) fn files(archive: &[u8]) -> BTreeMap<String, String> {
    crate::archive::unpack(archive).unwrap().into_iter().map(|(k, v)| (k, String::from_utf8(v).unwrap())).collect()
}

/// An archive made by hand from these files.
fn pack(list: &[(&str, &str)]) -> Vec<u8> {
    let list: Vec<(String, Vec<u8>)> = list.iter().map(|(k, v)| (k.to_string(), v.as_bytes().to_vec())).collect();
    crate::archive::pack("made-by-hand", &list, 0).unwrap()
}

/// The same archive with one file replaced, added (`Some`) or taken out (`None`).
pub(super) fn with_file(archive: &[u8], name: &str, content: Option<&str>) -> Vec<u8> {
    let mut all = files(archive);
    match content {
        Some(c) => all.insert(name.to_string(), c.to_string()),
        None => all.remove(name),
    };
    // The manifest first, as an archive has it.
    let mut list: Vec<(&str, &str)> = all.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    list.sort_by_key(|(k, _)| *k != "manifest.yaml");
    pack(&list)
}

/// `(name, action)` of everything in one part of an import's answer.
fn actions(report: &Value, part: &str) -> Vec<(String, String)> {
    let list = if part == "runbooks" { &report["runbooks"]["runbooks"] } else { &report[part] };
    let name = if part == "runbooks" { "slug" } else { "name" };
    let mut out: Vec<(String, String)> = list.as_array().unwrap_or_else(|| panic!("no {part} in {report}")).iter().map(|p| (p[name].as_str().unwrap_or_default().to_string(), p["action"].as_str().unwrap().to_string())).collect();
    out.sort();
    out
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    out.sort();
    out
}

fn one<'a>(report: &'a Value, part: &str, name: &str) -> &'a Value {
    let list = if part == "runbooks" { &report["runbooks"]["runbooks"] } else { &report[part] };
    let key = if part == "runbooks" { "slug" } else { "name" };
    list.as_array().unwrap().iter().find(|p| p[key] == name).unwrap_or_else(|| panic!("no {name} among the {part} of {report}"))
}

async fn ok(s: &TestServer, c: &str, method: &str, path: &str, body: Value) -> Value {
    let r = call(&s.app, method, path, Some(body), Some(c), true).await;
    assert!(r.status.is_success(), "{method} {path}: {} {}", r.status, r.body);
    r.json()
}

async fn get(s: &TestServer, c: &str, path: &str) -> Value {
    let r = call(&s.app, "GET", path, None, Some(c), false).await;
    assert_eq!(r.status, StatusCode::OK, "GET {path}: {}", r.body);
    r.json()
}

/// The newest audit events, as `(action, target name, detail)`.
async fn audit(s: &TestServer, c: &str) -> Vec<(String, String, String)> {
    let page = get(s, c, "/api/v1/audit?limit=100").await;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    page["events"].as_array().unwrap().iter().map(|e| (text(&e["action"]), text(&e["target"]["name"]), text(&e["detail"]))).collect()
}

const PASSPHRASE: &str = "correct horse battery staple";

/// A workspace `shop` that uses everything an archive holds: its own settings, four
/// runbooks (one calls another, one runs on a host by name, one has a schedule and uses
/// secrets), two inventory sources, two inbound webhooks, two members and a vault.
async fn shop(s: &TestServer, c: &str) {
    ok(s, c, "POST", "/api/v1/workspaces", json!({"slug": "shop", "name": "The shop", "description": "Everything the shop runs on."})).await;
    ok(s, c, "PUT", "/api/v1/workspaces/shop/tag-rules", json!({"rules": [{"filter": "os:debian*", "tags": ["debian"]}]})).await;
    ok(s, c, "PUT", "/api/v1/workspaces/shop/retention", json!({"retention": {"runs_days": 90, "output_days": 30, "keep_last": 20}})).await;
    for (name, kind, value) in [("DB_PASSWORD", "password", "hunter2-hunter2"), ("ssh/OPS_KEY", "ssh_key", "-----BEGIN KEY-----\nabc\n-----END KEY-----\n"), ("CMDB_KEY", "token", "cmdb-token-1")] {
        ok(s, c, "POST", "/api/v1/secrets?workspace=shop", json!({"name": name, "kind": kind, "description": format!("For {name}"), "value": value})).await;
    }
    ok(s, c, "POST", "/api/v1/shared-secrets", json!({"name": "chat/TOKEN", "kind": "token", "value": "chat-token-1", "workspaces": ["shop"]})).await;

    // A host of the shop, enrolled by an agent.
    let token = ok(s, c, "POST", "/api/v1/hosts/enrollment-tokens?workspace=shop", json!({})).await["token"].as_str().unwrap().to_string();
    let r = agent_call(&s.app, "/api/v1/agent/enroll", json!({"token": token, "info": info(), "name": "web-1", "tags": ["web"]}), None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let host = r.json()["host_id"].as_str().unwrap().to_string();

    ok(s, c, "POST", "/api/v1/inventory/sources?workspace=shop", json!({
        "name": "Fleet", "type": "static", "interval_seconds": 600,
        "ssh": {"user": "deploy", "secret": "ssh/OPS_KEY"},
        "hosts": [{"name": "app-1", "hostname": "app-1.internal", "tags": ["app"], "attributes": {"env": "prod"}}],
    })).await;
    // Off, so that the test doesn't go looking for it.
    ok(s, c, "POST", "/api/v1/inventory/sources?workspace=shop", json!({"name": "CMDB", "type": "url", "url": "https://cmdb.acme.example/hosts.json", "header": "X-Api-Key", "secret": "CMDB_KEY", "enabled": false})).await;

    let drain = ok(s, c, "POST", "/api/v1/runbooks?workspace=shop", json!({
        "name": "Drain web", "slug": "drain-web", "inputs": [{"name": "pool", "required": true}], "steps": [{"name": "Drain", "run": "echo draining {{ inputs.pool }}"}],
    })).await;
    let restart = ok(s, c, "POST", "/api/v1/runbooks?workspace=shop", json!({
        "name": "Restart web", "slug": "restart-web", "tags": ["web"],
        "inputs": [{"name": "reason"}],
        "secrets": ["DB_PASSWORD", "shared/chat/TOKEN"],
        "steps": [{"name": "Drain", "call": {"runbook": drain["id"], "inputs": {"pool": "web"}}}, {"name": "Restart", "run": "echo restarting"}],
        "schedules": [{"name": "Nightly", "cron": "15 3 * * *", "timezone": "Europe/Berlin"}],
    })).await;
    ok(s, c, "POST", "/api/v1/runbooks?workspace=shop", json!({"name": "Patch web-1", "slug": "patch-web-1", "targets": {"hosts": [host]}, "steps": [{"name": "Patch", "run": "apt-get -y upgrade"}]})).await;
    ok(s, c, "POST", "/api/v1/runbooks?workspace=shop", json!({"name": "Check disks", "slug": "check-disks", "targets": {"tags": ["web"]}, "steps": [{"name": "Check", "run": "df -h /"}]})).await;

    ok(s, c, "POST", &format!("/api/v1/runbooks/{}/webhooks", restart["id"].as_str().unwrap()), json!({"name": "GitHub push", "signed": true, "inputs": {"reason": "head_commit.message"}})).await;
    ok(s, c, "POST", &format!("/api/v1/runbooks/{}/webhooks", drain["id"].as_str().unwrap()), json!({"name": "Acme CI", "enabled": false, "inputs": {"pool": "pool"}})).await;

    ok(s, c, "POST", "/api/v1/users", json!({"name": "maria", "workspaces": {"shop": "editor"}})).await;
    ok(s, c, "POST", "/api/v1/users", json!({"name": "zoe", "workspaces": {"shop": "viewer", "default": "admin"}})).await;
}

#[tokio::test]
async fn an_archive_holds_what_a_workspace_is_made_of() {
    let s = server();
    let c = sign_in(&s).await;
    shop(&s, &c).await;

    let (status, bytes) = raw(&s, "GET", "/api/v1/workspaces/shop/export", &c, None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let all = files(&bytes);
    assert_eq!(
        all.keys().map(String::as_str).collect::<Vec<_>>(),
        ["connections.yaml", "inventory/cmdb.yaml", "inventory/fleet.yaml", "manifest.yaml", "members.yaml", "runbooks/check-disks.yaml", "runbooks/drain-web.yaml", "runbooks/patch-web-1.yaml", "runbooks/restart-web.yaml", "secrets.yaml", "webhooks.yaml", "workspace.yaml"]
    );
    // One folder, named after the workspace, so that unpacking it makes no mess.
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()));
    assert!(tar.entries().unwrap().all(|e| e.unwrap().path().unwrap().starts_with("shop")));

    let manifest = &all["manifest.yaml"];
    assert!(manifest.starts_with(&format!("opskills: workspace-archive/v1\nversion: \"{}\"\nworkspace: shop\nname: The shop\nexported_at: ", crate::VERSION)), "{manifest}");
    assert!(manifest.ends_with("contains:\n  runbooks: 4\n  inventory_sources: 2\n  webhooks: 2\n  members: 2\n  secrets: 3\n  connections: 0\n  secret_values: false\n"), "{manifest}");
    // A workspace without connections has an empty list of them.
    assert_eq!(all["connections.yaml"], "opskills: connections/v1\nconnections: []\n");
    assert_eq!(all["workspace.yaml"], "opskills: workspace/v1\nslug: shop\nname: The shop\ndescription: Everything the shop runs on.\ntag_rules:\n  - filter: os:debian*\n    tags:\n      - debian\nretention:\n  runs_days: 90\n  output_days: 30\n  keep_last: 20\n");
    // A runbook's file is the one a runbook export gives: hosts by name, calls by slug.
    let id = get(&s, &c, "/api/v1/runbooks?workspace=shop").await.as_array().unwrap().iter().find(|r| r["slug"] == "patch-web-1").unwrap()["id"].as_str().unwrap().to_string();
    let single = call(&s.app, "GET", &format!("/api/v1/runbooks/{id}/export"), None, Some(&c), false).await.body;
    assert_eq!(all["runbooks/patch-web-1.yaml"], single);
    assert!(single.contains("targets:\n  hosts:\n    - web-1\n"), "{single}");
    assert!(all["runbooks/restart-web.yaml"].contains("call:\n      runbook: drain-web\n"));
    assert_eq!(
        all["inventory/fleet.yaml"],
        "opskills: inventory-source/v1\nname: Fleet\ntype: static\nhosts:\n  - name: app-1\n    hostname: app-1.internal\n    tags:\n      - app\n    attributes:\n      env: prod\ninterval_seconds: 600\nssh:\n  user: deploy\n  secret: ssh/OPS_KEY\n"
    );
    assert_eq!(all["inventory/cmdb.yaml"], "opskills: inventory-source/v1\nname: CMDB\ntype: url\nurl: https://cmdb.acme.example/hosts.json\nheader: X-Api-Key\nsecret: CMDB_KEY\nenabled: false\n");
    // A webhook without its address, a member without anything but a role, a secret without its value.
    assert_eq!(
        all["webhooks.yaml"],
        "opskills: webhooks/v1\nwebhooks:\n  - runbook: drain-web\n    name: Acme CI\n    enabled: false\n    inputs:\n      pool: pool\n  - runbook: restart-web\n    name: GitHub push\n    signed: true\n    inputs:\n      reason: head_commit.message\n"
    );
    assert_eq!(all["members.yaml"], "opskills: members/v1\nmembers:\n  - name: maria\n    role: editor\n  - name: zoe\n    role: viewer\n");
    assert_eq!(
        all["secrets.yaml"],
        "opskills: secrets/v1\nsecrets:\n  - name: CMDB_KEY\n    kind: token\n    description: For CMDB_KEY\n  - name: DB_PASSWORD\n    kind: password\n    description: For DB_PASSWORD\n  - name: ssh/OPS_KEY\n    kind: ssh_key\n    description: For ssh/OPS_KEY\nshared:\n  - shared/chat/TOKEN\n"
    );
    let whole = String::from_utf8_lossy(&bytes).to_string() + &all.values().cloned().collect::<String>();
    for secret in ["hunter2", "cmdb-token-1", "chat-token-1", "BEGIN KEY", "owh_"] {
        assert!(!whole.contains(secret), "{secret} is in the archive");
    }
    // Getting it changes nothing and is not an event: its Admins can read all of it anyway.
    assert!(!audit(&s, &c).await.iter().any(|(action, ..)| action.starts_with("workspace.export")));
    // The same workspace a moment later is the same files.
    let again = files(&export(&s, &c, "shop").await);
    assert!(all.iter().all(|(k, v)| k == "manifest.yaml" || again[k] == *v));
    assert_eq!(call(&s.app, "GET", "/api/v1/workspaces/nowhere/export", None, Some(&c), false).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_workspace_moves_to_another_server() {
    let a = server();
    let ca = sign_in(&a).await;
    shop(&a, &ca).await;
    let archive = export(&a, &ca, "shop").await;

    // Another server: maria has an account there, zoe doesn't, and no host is called web-1.
    let b = server();
    let c = sign_in(&b).await;
    ok(&b, &c, "POST", "/api/v1/users", json!({"name": "maria"})).await;

    // First as a check: everything it would do, and nothing done.
    let r = import(&b, &c, "/api/v1/workspace-archives?check=true", &archive).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let report = r.json();
    assert_eq!((report["check"].as_bool(), report["applied"].as_bool(), report["refused"].as_u64()), (Some(true), Some(false), Some(0)), "{report}");
    assert_eq!(report["archive"]["workspace"], "shop");
    assert_eq!(report["archive"]["version"], crate::VERSION);
    assert_eq!((report["archive"]["secret_values"].as_bool(), report["archive"]["contains"]["runbooks"].as_u64()), (Some(false), Some(4)));
    assert_eq!((report["workspace"]["slug"].as_str(), report["workspace"]["name"].as_str(), report["workspace"]["action"].as_str()), (Some("shop"), Some("The shop"), Some("create")));
    assert_eq!(actions(&report, "runbooks"), pairs(&[("check-disks", "create"), ("drain-web", "create"), ("patch-web-1", "create"), ("restart-web", "create")]));
    assert_eq!(actions(&report, "inventory_sources"), pairs(&[("CMDB", "create"), ("Fleet", "create")]));
    assert_eq!(actions(&report, "webhooks"), pairs(&[("Acme CI", "create"), ("GitHub push", "create")]));
    assert_eq!(actions(&report, "members"), pairs(&[("maria", "add"), ("zoe", "skip")]));
    assert!(one(&report, "members", "zoe")["notes"][0].as_str().unwrap().starts_with("There is no account called zoe on this server."), "{report}");
    assert_eq!(actions(&report, "secrets"), pairs(&[("CMDB_KEY", "create"), ("DB_PASSWORD", "create"), ("ssh/OPS_KEY", "create")]));
    assert!(report["secrets"].as_array().unwrap().iter().all(|p| p["needs_value"] == true));
    // The shared secret is this server's to have, and it hasn't.
    assert_eq!(actions(&report, "shared_secrets"), pairs(&[("shared/chat/TOKEN", "missing")]));
    assert!(one(&report, "shared_secrets", "shared/chat/TOKEN")["notes"][0].as_str().unwrap().starts_with("There's no shared secret named chat/TOKEN."));
    // A runbook for a host that isn't here comes without it, switched off.
    let note = one(&report, "runbooks", "patch-web-1")["notes"][0].as_str().unwrap();
    assert_eq!(note, "The host web-1 is not in this workspace. The runbook is left switched off, without it: add the host and import again, or choose its hosts and switch it on.");
    assert!(one(&report, "runbooks", "restart-web")["notes"][0].as_str().unwrap().starts_with("1 schedule arrives switched off."));
    assert!(one(&report, "webhooks", "GitHub push")["notes"][0].as_str().unwrap().contains("a new address and a new signing secret"));
    assert!(report["webhooks"].as_array().unwrap().iter().all(|p| p.get("token").is_none()));
    assert_eq!(call(&b.app, "GET", "/api/v1/workspaces/shop", None, Some(&c), false).await.status, StatusCode::NOT_FOUND);
    let changed = ["workspace.", "runbook.", "secret.", "webhook.", "member.", "inventory_source."];
    assert!(!audit(&b, &c).await.iter().any(|(action, ..)| changed.iter().any(|kind| action.starts_with(kind))));

    // Then for real.
    let r = import(&b, &c, "/api/v1/workspace-archives", &archive).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let report = r.json();
    assert_eq!((report["applied"].as_bool(), report["refused"].as_u64()), (Some(true), Some(0)), "{report}");

    let ws = get(&b, &c, "/api/v1/workspaces/shop").await;
    assert_eq!((ws["workspace"]["name"].as_str(), ws["workspace"]["description"].as_str(), ws["runbooks"].as_u64(), ws["members"].as_u64()), (Some("The shop"), Some("Everything the shop runs on."), Some(4), Some(1)), "{ws}");
    assert_eq!(ws["workspace"]["tag_rules"], json!([{"filter": "os:debian*", "tags": ["debian"]}]));
    assert_eq!(ws["workspace"]["retention"], json!({"runs_days": 90, "output_days": 30, "keep_last": 20}));
    // A workspace from an archive is a new one: it may not run on this server until a
    // server admin lets it. Its runbooks here have no hosts, so let it.
    assert_eq!(ws["workspace"]["run_on_server"], false, "{ws}");
    ok(&b, &c, "PUT", "/api/v1/workspaces/shop", json!({"name": "The shop", "description": "Everything the shop runs on.", "run_on_server": true})).await;
    assert_eq!(get(&b, &c, "/api/v1/workspaces/shop/members").await["members"], json!([{"name": "maria", "role": "editor"}]));

    let runbooks = get(&b, &c, "/api/v1/runbooks?workspace=shop").await;
    let rb = |slug: &str| runbooks.as_array().unwrap().iter().find(|r| r["slug"] == slug).unwrap().clone();
    // Calls go by slug, so they find the new runbook; ids are this server's own.
    assert_eq!(rb("restart-web")["steps"][0]["call"]["runbook"], rb("drain-web")["id"]);
    assert_eq!((rb("restart-web")["enabled"].as_bool(), rb("restart-web")["schedules"][0]["enabled"].as_bool()), (Some(true), Some(false)));
    assert_eq!((rb("patch-web-1")["enabled"].as_bool(), rb("patch-web-1")["targets"]["hosts"].as_array().map(Vec::len)), (Some(false), Some(0)));
    assert_eq!((rb("check-disks")["enabled"].as_bool(), rb("check-disks")["targets"]["tags"].clone()), (Some(true), json!(["web"])));
    assert_eq!(one(&report, "runbooks", "drain-web")["id"], rb("drain-web")["id"]);

    // The vault has the names; each waits for its value, and says so to whatever asks.
    let vault = get(&b, &c, "/api/v1/secrets?workspace=shop").await;
    let names: Vec<(&str, &str, bool)> = vault.as_array().unwrap().iter().map(|v| (v["name"].as_str().unwrap(), v["kind"].as_str().unwrap(), v["needs_value"] == true)).collect();
    assert_eq!(names, [("CMDB_KEY", "token", true), ("DB_PASSWORD", "password", true), ("ssh/OPS_KEY", "ssh_key", true)]);
    let why = crate::secret_refs::value(&b.state.store, &b.state.vault, "shop", "DB_PASSWORD").unwrap_err();
    assert_eq!(why, "the secret DB_PASSWORD has no value yet; it came with a workspace archive and needs one in the vault");
    let r = start_with(&b, &c, rb("restart-web")["id"].as_str().unwrap(), json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.json()["detail"], "The runbook \"Restart web\" can't run yet: its secret DB_PASSWORD has no value. It came with a workspace archive; give it a value in the vault.");
    // Given one, it is a secret like any other.
    ok(&b, &c, "PUT", "/api/v1/secrets/DB_PASSWORD?workspace=shop", json!({"value": "hunter3-hunter3"})).await;
    assert_eq!(crate::secret_refs::value(&b.state.store, &b.state.vault, "shop", "DB_PASSWORD").unwrap(), "hunter3-hunter3");
    let vault = get(&b, &c, "/api/v1/secrets?workspace=shop").await;
    assert!(vault.as_array().unwrap().iter().find(|v| v["name"] == "DB_PASSWORD").unwrap().get("needs_value").is_none(), "{vault}");
    let sources = get(&b, &c, "/api/v1/inventory/sources?workspace=shop").await;
    let source = |name: &str| sources.as_array().unwrap().iter().find(|s| s["name"] == name).unwrap().clone();
    assert_eq!((source("Fleet")["type"].as_str(), source("Fleet")["interval_seconds"].as_u64(), source("Fleet")["ssh"]["user"].as_str(), source("Fleet")["ssh"]["secret"].as_str()), (Some("static"), Some(600), Some("deploy"), Some("ssh/OPS_KEY")));
    assert_eq!((source("CMDB")["enabled"].as_bool(), source("CMDB")["secret"].as_str()), (Some(false), Some("CMDB_KEY")));

    // Webhooks have new addresses, given this once, and they work.
    let hook = one(&report, "webhooks", "GitHub push");
    let (token, signing) = (hook["token"].as_str().unwrap(), hook["signing_secret"].as_str().unwrap());
    assert!(token.starts_with("owh_") && signing.len() == 64, "{hook}");
    // The note that promised them has given way to them.
    assert_eq!(hook["notes"], json!([]));
    assert!(one(&report, "webhooks", "Acme CI").get("signing_secret").is_none());
    let body = json!({"head_commit": {"message": "deploy it"}}).to_string();
    let signed = |secret: &str| {
        use hmac::{KeyInit, Mac};
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body.as_bytes());
        format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
    };
    let deliver = async |signature: String| {
        let req = Request::builder().method("POST").uri(format!("/api/v1/hooks/{token}")).header(header::CONTENT_TYPE, "application/json").header("x-opskills-signature", signature).body(Body::from(body.clone())).unwrap();
        b.app.clone().oneshot(req).await.unwrap().status()
    };
    assert_eq!(deliver(signed("not the secret")).await, StatusCode::UNAUTHORIZED);
    // Its runbook uses the shared secret this server doesn't have: the call arrives, and
    // the run is refused for that. Once a server admin shares one, it starts.
    assert_eq!(deliver(signed(signing)).await, StatusCode::CONFLICT);
    ok(&b, &c, "POST", "/api/v1/shared-secrets", json!({"name": "chat/TOKEN", "kind": "token", "value": "chat-token-2", "all_workspaces": true})).await;
    assert_eq!(deliver(signed(signing)).await, StatusCode::ACCEPTED);
    let hooks = get(&b, &c, &format!("/api/v1/runbooks/{}/webhooks", rb("drain-web")["id"].as_str().unwrap())).await;
    assert_eq!((hooks[0]["name"].as_str(), hooks[0]["enabled"].as_bool(), hooks[0]["inputs"].clone()), (Some("Acme CI"), Some(false), json!({"pool": "pool"})));

    // Who did what, thing by thing, and once for the archive.
    let events = audit(&b, &c).await;
    let has = |action: &str, name: &str, detail: &str| events.iter().any(|(a, n, d)| a == action && n == name && d.contains(detail));
    assert!(has("workspace.create", "The shop", &format!("from an archive of shop made by OpSkills {}", crate::VERSION)), "{events:?}");
    assert!(has("runbook.create", "Restart web", "from a workspace archive: runbooks/restart-web.yaml"), "{events:?}");
    assert!(has("secret.create", "DB_PASSWORD", "as a name that waits for its value"), "{events:?}");
    assert!(has("inventory_source.create", "Fleet", "static list, from a workspace archive"), "{events:?}");
    assert!(has("webhook.create", "GitHub push", "on runbook \"Restart web\", from a workspace archive"), "{events:?}");
    assert!(has("member.add", "maria", "role editor, from a workspace archive"), "{events:?}");
    assert!(has("workspace.import", "The shop", "4 runbooks, 2 inventory sources, 2 webhooks, 3 secrets (0 with a value), 1 member"), "{events:?}");
    assert!(has("secret.update", "DB_PASSWORD", "given its value"), "{events:?}");
    assert!(!events.iter().any(|(a, ..)| a == "runbook.import"), "{events:?}");

    // What comes out of the new server is what went in, but for what stayed behind.
    let back = files(&export(&b, &c, "shop").await);
    let sent = files(&archive);
    for same in ["workspace.yaml", "inventory/fleet.yaml", "inventory/cmdb.yaml", "webhooks.yaml", "secrets.yaml", "runbooks/drain-web.yaml", "runbooks/check-disks.yaml"] {
        assert_eq!(back[same], sent[same], "{same}");
    }
    assert_eq!(back["members.yaml"], "opskills: members/v1\nmembers:\n  - name: maria\n    role: editor\n");
    assert_eq!(runbook_file_diff(&sent["runbooks/patch-web-1.yaml"], &back["runbooks/patch-web-1.yaml"]), ["+enabled: false", "-    - web-1", "-  hosts:", "-targets:"]);
    assert_eq!(runbook_file_diff(&sent["runbooks/restart-web.yaml"], &back["runbooks/restart-web.yaml"]), ["+    enabled: false"]);
}

/// The lines that go and come between two files, sorted.
fn runbook_file_diff(old: &str, new: &str) -> Vec<String> {
    let mut lines: Vec<String> = crate::runbook_file::diff(old, new).lines().filter(|l| l.starts_with(['+', '-'])).map(str::to_string).collect();
    lines.sort();
    lines
}


#[tokio::test]
async fn a_vaults_values_travel_only_with_a_passphrase() {
    let a = server();
    let ca = sign_in(&a).await;
    shop(&a, &ca).await;

    // Taking the values out is for a server admin, signed in. A workspace's own Admin
    // gets the archive without them, and so does a token, whoever it belongs to.
    let wsadmin = user_with(&a, &ca, json!({"name": "wsadmin", "workspaces": {"shop": "admin"}})).await;
    let (status, body) = export_with_values(&a, &wsadmin, "shop", PASSPHRASE).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(String::from_utf8_lossy(&body).contains("Only server admins"));
    assert!(!files(&export(&a, &wsadmin, "shop").await).contains_key("secrets.enc"));
    let token = ok(&a, &ca, "POST", "/api/v1/me/tokens", json!({"name": "ci"})).await["value"].as_str().unwrap().to_string();
    let r = bearer_call(&a.app, "POST", "/api/v1/workspaces/shop/export", Some(json!({"passphrase": PASSPHRASE})), &token).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("API tokens can't take a vault's values out"), "{}", r.body);
    assert_eq!(bearer_call(&a.app, "GET", "/api/v1/workspaces/shop/export", None, &token).await.status, StatusCode::OK);
    let (status, body) = export_with_values(&a, &ca, "shop", "too short").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("at least 12 characters"));
    assert!(!audit(&a, &ca).await.iter().any(|(action, ..)| action == "workspace.export"));

    let (status, archive) = export_with_values(&a, &ca, "shop", PASSPHRASE).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&archive));
    let all = files(&archive);
    assert!(all["secrets.enc"].starts_with("opskills: workspace-secrets/v1\ncipher: aes-256-gcm\nkdf: argon2id\n"), "{}", all["secrets.enc"]);
    assert!(all["manifest.yaml"].ends_with("  secret_values: true\n"));
    for value in ["hunter2", "cmdb-token-1", "BEGIN KEY", "chat-token-1"] {
        assert!(!all.values().any(|f| f.contains(value)), "{value} can be read in the archive");
    }
    // It is written down, and says how much left.
    let events = audit(&a, &ca).await;
    assert!(events.iter().any(|(a, n, d)| a == "workspace.export" && n == "The shop" && d == "with the values of the 3 secrets of its vault, encrypted with a passphrase"), "{events:?}");

    // Somewhere else: the passphrase opens them, a wrong one stops the import, and
    // without one the names come alone.
    let b = server();
    let c = sign_in(&b).await;
    let r = import_with(&b, &c, "/api/v1/workspace-archives?check=true", &archive, "not the passphrase").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(r.body.contains("The passphrase doesn't open this archive's secrets."), "{}", r.body);
    let report = import(&b, &c, "/api/v1/workspace-archives?check=true", &archive).await.json();
    assert_eq!((report["archive"]["secret_values"].as_bool(), report["archive"]["secret_values_opened"].as_bool()), (Some(true), Some(false)), "{report}");
    assert!(report["secrets"].as_array().unwrap().iter().all(|p| p["needs_value"] == true));

    let r = import_with(&b, &c, "/api/v1/workspace-archives?slug=shop-two&name=Shop%20two", &archive, PASSPHRASE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let report = r.json();
    assert_eq!((report["applied"].as_bool(), report["archive"]["secret_values_opened"].as_bool(), report["workspace"]["slug"].as_str(), report["workspace"]["name"].as_str()), (Some(true), Some(true), Some("shop-two"), Some("Shop two")), "{report}");
    assert_eq!(actions(&report, "secrets"), pairs(&[("CMDB_KEY", "create"), ("DB_PASSWORD", "create"), ("ssh/OPS_KEY", "create")]));
    assert!(report["secrets"].as_array().unwrap().iter().all(|p| p.get("needs_value").is_none()), "{report}");
    assert!(!r.body.contains("hunter2"), "an answer never holds a value");
    let value = |s: &TestServer, ws: &str, name: &str| crate::secret_refs::value(&s.state.store, &s.state.vault, ws, name);
    assert_eq!(value(&b, "shop-two", "DB_PASSWORD").unwrap(), "hunter2-hunter2");
    assert_eq!(value(&b, "shop-two", "ssh/OPS_KEY").unwrap(), "-----BEGIN KEY-----\nabc\n-----END KEY-----\n");
    assert_eq!(get(&b, &c, "/api/v1/workspaces/shop-two").await["workspace"]["name"], "Shop two");
    let events = audit(&b, &c).await;
    assert!(events.iter().any(|(a, n, d)| a == "secret.create" && n == "DB_PASSWORD" && d == "from a workspace archive, with its value"), "{events:?}");
    assert!(events.iter().any(|(a, _, d)| a == "workspace.import" && d.contains("3 secrets (3 with a value)")), "{events:?}");

    // The names first, the values later: the same archive fills what still waits, and
    // leaves alone what has a value by then.
    let r = import(&b, &c, "/api/v1/workspace-archives", &archive).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(value(&b, "shop", "CMDB_KEY").unwrap_err().contains("has no value yet"));
    ok(&b, &c, "PUT", "/api/v1/secrets/DB_PASSWORD?workspace=shop", json!({"value": "set-by-hand-1"})).await;
    let r = import_with(&b, &c, "/api/v1/workspaces/shop/import", &archive, PASSPHRASE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let report = r.json();
    assert_eq!(actions(&report, "secrets"), pairs(&[("CMDB_KEY", "fill"), ("DB_PASSWORD", "unchanged"), ("ssh/OPS_KEY", "fill")]), "{report}");
    assert_eq!(one(&report, "secrets", "DB_PASSWORD")["notes"], json!(["It is in the vault already and keeps the value it has."]));
    assert_eq!((value(&b, "shop", "CMDB_KEY").unwrap(), value(&b, "shop", "DB_PASSWORD").unwrap()), ("cmdb-token-1".to_string(), "set-by-hand-1".to_string()));
    let vault = get(&b, &c, "/api/v1/secrets?workspace=shop").await;
    assert!(vault.as_array().unwrap().iter().all(|v| v.get("needs_value").is_none()), "{vault}");
    let events = audit(&b, &c).await;
    assert!(events.iter().any(|(a, n, d)| a == "secret.update" && n == "CMDB_KEY" && d == "given its value from a workspace archive"), "{events:?}");
}

#[tokio::test]
async fn an_archive_goes_into_a_workspace_that_is_there() {
    let a = server();
    let ca = sign_in(&a).await;
    shop(&a, &ca).await;
    let archive = export(&a, &ca, "shop").await;

    let b = server();
    let c = sign_in(&b).await;
    ok(&b, &c, "POST", "/api/v1/users", json!({"name": "maria"})).await;
    let first = import(&b, &c, "/api/v1/workspace-archives", &archive).await.json();
    assert_eq!(first["applied"], true, "{first}");
    let name = get(&b, &c, "/api/v1/workspaces/shop").await["workspace"]["name"].clone();
    ok(&b, &c, "PUT", "/api/v1/workspaces/shop", json!({"name": name, "run_on_server": true})).await;
    let ci_token = one(&first, "webhooks", "Acme CI")["token"].as_str().unwrap().to_string();
    // The workspace's own Admin, who is no server admin.
    let admin = user_with(&b, &c, json!({"name": "wsadmin", "workspaces": {"shop": "admin"}})).await;

    // The same archive again changes one thing: a schedule that arrived switched off is
    // as its file has it, on. The runbook without its host stays as it came.
    let report = import(&b, &admin, "/api/v1/workspaces/shop/import?check=true", &archive).await.json();
    assert_eq!(report["workspace"]["action"], "unchanged", "{report}");
    assert_eq!(actions(&report, "runbooks"), pairs(&[("check-disks", "unchanged"), ("drain-web", "unchanged"), ("patch-web-1", "unchanged"), ("restart-web", "update")]), "{report}");
    assert_eq!(one(&report, "runbooks", "restart-web")["diff"], "@@ -20,4 +20,3 @@\n   - name: Nightly\n     cron: \"15 3 * * *\"\n     timezone: Europe/Berlin\n-    enabled: false\n");
    assert_eq!(actions(&report, "inventory_sources"), pairs(&[("CMDB", "unchanged"), ("Fleet", "unchanged")]));
    assert_eq!(actions(&report, "webhooks"), pairs(&[("Acme CI", "unchanged"), ("GitHub push", "unchanged")]));
    assert_eq!(actions(&report, "members"), pairs(&[("maria", "unchanged"), ("zoe", "skip")]));
    assert_eq!(actions(&report, "secrets"), pairs(&[("CMDB_KEY", "unchanged"), ("DB_PASSWORD", "unchanged"), ("ssh/OPS_KEY", "unchanged")]));
    assert_eq!(one(&report, "secrets", "CMDB_KEY")["notes"], json!(["It still has no value."]));

    // An archive changed by hand, the way one is edited between two servers.
    let sent = files(&archive);
    let mut changed = archive.clone();
    for (name, from, to) in [
        ("workspace.yaml", "    tags:\n      - debian\n", "    tags:\n      - debian\n      - apt\n"),
        ("runbooks/drain-web.yaml", "echo draining", "echo now draining"),
        ("inventory/fleet.yaml", "interval_seconds: 600\n", "interval_seconds: 120\n"),
        ("webhooks.yaml", "    name: Acme CI\n    enabled: false\n", "    name: Acme CI\n"),
        ("members.yaml", "  - name: maria\n    role: editor\n", "  - name: maria\n    role: operator\n  - name: wsadmin\n    role: viewer\n"),
    ] {
        assert!(sent[name].contains(from), "{name}: {}", sent[name]);
        changed = with_file(&changed, name, Some(&sent[name].replace(from, to)));
    }
    let report = import(&b, &admin, "/api/v1/workspaces/shop/import?check=true", &changed).await.json();
    assert_eq!(report["refused"], 0, "{report}");
    assert_eq!((report["workspace"]["action"].as_str(), report["workspace"]["diff"].as_str()), (Some("update"), Some("@@ -2,6 +2,7 @@\n   - filter: os:debian*\n     tags:\n       - debian\n+      - apt\n retention:\n   runs_days: 90\n   output_days: 30\n")), "{report}");
    assert_eq!(one(&report, "runbooks", "drain-web")["action"], "update");
    let fleet = one(&report, "inventory_sources", "Fleet");
    assert_eq!((fleet["action"].as_str(), fleet["file"].as_str()), (Some("update"), Some("inventory/fleet.yaml")));
    assert!(fleet["diff"].as_str().unwrap().contains("-interval_seconds: 600\n+interval_seconds: 120\n"), "{fleet}");
    let hook = one(&report, "webhooks", "Acme CI");
    assert_eq!((hook["action"].as_str(), hook["runbook"].as_str(), hook["notes"][0].as_str()), (Some("update"), Some("drain-web"), Some("It keeps its address.")));
    assert!(hook["diff"].as_str().unwrap().contains("-enabled: false"), "{hook}");
    assert_eq!(actions(&report, "members"), pairs(&[("maria", "change"), ("wsadmin", "skip"), ("zoe", "skip")]));
    assert_eq!(one(&report, "members", "maria")["notes"], json!(["Editor here now."]));
    assert_eq!(one(&report, "members", "wsadmin")["notes"], json!(["This is you. An import doesn't change your own membership."]));

    // Members can be left out, and a token leaves them out.
    let report = import(&b, &admin, "/api/v1/workspaces/shop/import?check=true&members=false", &changed).await.json();
    assert!(report["members"].as_array().unwrap().iter().all(|m| m["action"] == "skip" && m["notes"][0] == "Members are left out of this import."), "{report}");
    let token = ok(&b, &admin, "POST", "/api/v1/me/tokens", json!({"name": "ci"})).await["value"].as_str().unwrap().to_string();
    let req = Request::builder().method("POST").uri("/api/v1/workspaces/shop/import?check=true").header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::from(changed.clone())).unwrap();
    let res = b.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let report: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(report["members"].as_array().unwrap().iter().all(|m| m["action"] == "skip"), "{report}");
    assert!(one(&report, "members", "maria")["notes"][0].as_str().unwrap().starts_with("API tokens can't manage workspace members."));

    // For real.
    let r = import(&b, &admin, "/api/v1/workspaces/shop/import", &changed).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["applied"], true);
    let ws = get(&b, &c, "/api/v1/workspaces/shop").await;
    assert_eq!(ws["workspace"]["tag_rules"][0]["tags"], json!(["debian", "apt"]));
    let members = get(&b, &c, "/api/v1/workspaces/shop/members").await["members"].clone();
    assert_eq!(members, json!([{"name": "maria", "role": "operator"}, {"name": "wsadmin", "role": "admin"}]));
    let sources = get(&b, &c, "/api/v1/inventory/sources?workspace=shop").await;
    assert_eq!(sources.as_array().unwrap().iter().find(|s| s["name"] == "Fleet").unwrap()["interval_seconds"], 120);
    // The webhook is on now, at the address it had.
    let req = Request::builder().method("POST").uri(format!("/api/v1/hooks/{ci_token}")).header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({"pool": "web"}).to_string())).unwrap();
    assert_eq!(b.app.clone().oneshot(req).await.unwrap().status(), StatusCode::ACCEPTED);
    let events = audit(&b, &c).await;
    let has = |action: &str, name: &str, detail: &str| events.iter().any(|(a, n, d)| a == action && n == name && d.contains(detail));
    assert!(has("workspace.tag_rules", "The shop", "os:debian* -> debian, apt, from a workspace archive"), "{events:?}");
    assert!(has("runbook.update", "Drain web", "from a workspace archive: runbooks/drain-web.yaml"), "{events:?}");
    assert!(has("inventory_source.update", "Fleet", "from a workspace archive"), "{events:?}");
    assert!(has("webhook.update", "Acme CI", "from a workspace archive"), "{events:?}");
    assert!(has("member.role_change", "maria", "role editor to operator, from a workspace archive"), "{events:?}");
    assert!(has("workspace.import", "The shop", "2 runbooks, 1 inventory source, 1 webhook, 0 secrets (0 with a value), 1 member"), "{events:?}");
    // And once more: nothing is left to do, nothing is done, and nothing is written down.
    let imports = |events: &[(String, String, String)]| events.iter().filter(|(a, ..)| a == "workspace.import").count();
    let before = imports(&events);
    let report = import(&b, &admin, "/api/v1/workspaces/shop/import", &changed).await.json();
    assert_eq!((report["applied"].as_bool(), report["workspace"]["action"].as_str(), report["runbooks"]["updated"].as_u64()), (Some(true), Some("unchanged"), Some(0)), "{report}");
    assert_eq!(imports(&audit(&b, &c).await), before);

    // A new workspace is a server admin's to make, and it needs an id that is free.
    let r = import(&b, &admin, "/api/v1/workspace-archives?slug=other", &archive).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = import(&b, &c, "/api/v1/workspace-archives", &archive).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("There is already a workspace \\\"shop\\\". Give the new one another id with ?slug=, or import into that workspace: POST /api/v1/workspaces/shop/import."), "{}", r.body);
    let r = import(&b, &c, "/api/v1/workspace-archives?slug=Not%20a%20slug", &archive).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = import(&b, &c, "/api/v1/workspace-archives?slug=other", &archive).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(get(&b, &c, "/api/v1/runbooks?workspace=other").await.as_array().unwrap().len(), 4);
    assert_eq!(call(&b.app, "POST", "/api/v1/workspaces/nowhere/import", None, Some(&c), true).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn one_problem_stops_the_whole_archive() {
    let s = server();
    let c = sign_in(&s).await;
    const MANIFEST: &str = "opskills: workspace-archive/v1\nversion: \"0.31.0\"\nworkspace: tiny\n";
    const RUNBOOK: &str = "opskills: runbook/v1\nslug: hello\nname: Hello\nsteps:\n  - name: Say\n    run: echo hello\n";

    // What isn't an archive is said to be none.
    for (body, why) in [
        (b"not an archive".to_vec(), "isn't a .tar.gz file"),
        (RUNBOOK.as_bytes().to_vec(), "isn't a .tar.gz file"),
        (vec![], "Send a workspace archive"),
        (pack(&[("workspace.yaml", "opskills: workspace/v1\nslug: tiny\nname: Tiny\n")]), "has no manifest.yaml"),
        (pack(&[("manifest.yaml", "opskills: workspace-archive/v9\n")]), "manifest.yaml: This archive is written as \\\"workspace-archive/v9\\\""),
        (pack(&[("manifest.yaml", "opskills: [\n")]), "manifest.yaml: "),
    ] {
        let r = import(&s, &c, "/api/v1/workspace-archives?check=true", &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{why}: {}", r.body);
        assert!(r.body.contains(why), "{why}: {}", r.body);
    }
    let r = call(&s.app, "POST", "/api/v1/workspace-archives", Some(json!({"archive": "not base64!"})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("as base64"), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/workspace-archives", Some(json!({"file": "x"})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("Invalid import"), "{}", r.body);

    // The smallest archive there is makes an empty workspace called by its id.
    let report = import(&s, &c, "/api/v1/workspace-archives?check=true", &pack(&[("manifest.yaml", MANIFEST)])).await.json();
    assert_eq!((report["refused"].as_u64(), report["workspace"]["slug"].as_str(), report["workspace"]["name"].as_str(), report["workspace"]["action"].as_str()), (Some(0), Some("tiny"), Some("tiny"), Some("create")), "{report}");

    // One of each kind of thing, each with something wrong.
    let broken = pack(&[
        ("manifest.yaml", MANIFEST),
        ("workspace.yaml", "opskills: workspace/v1\nslug: tiny\nname: Tiny\ntag_rules:\n  - filter: \"nope:[\"\n    tags: []\n"),
        ("runbooks/hello.yaml", RUNBOOK),
        ("runbooks/typo.yaml", "opskills: runbook/v1\nslug: typo\nname: Typo\nsteps:\n  - name: Say\n    rnu: echo\n"),
        ("runbooks/needs.yaml", "opskills: runbook/v1\nslug: needs\nname: Needs\nsecrets:\n  - NOT_IN_THE_ARCHIVE\nsteps:\n  - name: Say\n    run: echo\n"),
        ("inventory/ldap.yaml", "opskills: inventory-source/v1\nname: Directory\ntype: ldap\n"),
        ("inventory/ec2.yaml", "opskills: inventory-source/v1\nname: Cloud\ntype: plugin\nplugin: ec2\n"),
        ("webhooks.yaml", "opskills: webhooks/v1\nwebhooks:\n  - runbook: gone\n    name: Push\n  - runbook: hello\n    name: Bad input\n    inputs:\n      nothing: a.b\n"),
        ("members.yaml", "opskills: members/v1\nmembers:\n  - name: maria\n    role: owner\n"),
        ("secrets.yaml", "opskills: secrets/v1\nsecrets:\n  - name: lower_case\n  - name: FINE\n"),
    ]);
    for path in ["/api/v1/workspace-archives?check=true", "/api/v1/workspace-archives"] {
        let r = import(&s, &c, path, &broken).await;
        let report = r.json();
        assert_eq!(report["refused"], 9, "{report}");
        assert_eq!(report["applied"], false);
        let why = |part: &str, name: &str| one(&report, part, name)["problems"][0].as_str().unwrap_or_default().to_string();
        assert!(report["workspace"]["action"] == "refuse" && report["workspace"]["problems"][0].as_str().unwrap().starts_with("Tag rule 1: "), "{report}");
        assert_eq!(actions(&report, "runbooks"), pairs(&[("", "refuse"), ("hello", "create"), ("needs", "refuse")]), "{report}");
        assert!(why("runbooks", "needs").starts_with("The vault has no secret named NOT_IN_THE_ARCHIVE."), "{report}");
        assert!(why("inventory_sources", "inventory/ldap.yaml").contains("is not a source type"), "{report}");
        assert_eq!(why("inventory_sources", "Cloud"), "The plugin ec2 isn't installed. A server admin can install it in Settings > Plugins.");
        assert!(why("webhooks", "Push").starts_with("Its runbook gone is neither in this workspace nor among the archive's runbooks"), "{report}");
        assert_eq!(why("webhooks", "Bad input"), "The runbook has no input named nothing.");
        assert!(why("members", "members.yaml").contains("unknown variant `owner`"), "{report}");
        assert!(why("secrets", "lower_case").starts_with("Secret name \"lower_case\" must be"), "{report}");
        assert_eq!(one(&report, "secrets", "FINE")["action"], "create");
        if path.ends_with("archives") {
            // For real it is an error, so that a script stops; the report is all there.
            assert_eq!(r.status, StatusCode::BAD_REQUEST);
            assert_eq!(report["detail"], "Nothing was imported: 9 things in the archive have problems. Fix them and import again; an archive goes in whole or not at all.");
        } else {
            assert_eq!(r.status, StatusCode::OK);
        }
    }
    // Nothing of it is here: not the workspace, not the runbook that was fine.
    assert_eq!(call(&s.app, "GET", "/api/v1/workspaces/tiny", None, Some(&c), false).await.status, StatusCode::NOT_FOUND);
    assert!(!audit(&s, &c).await.iter().any(|(action, ..)| action.starts_with("workspace.") || action.starts_with("runbook.")));

    // A source that runs a program on the server is a server admin's to bring.
    let with_program = pack(&[
        ("manifest.yaml", MANIFEST),
        ("runbooks/hello.yaml", RUNBOOK),
        ("inventory/program.yaml", "opskills: inventory-source/v1\nname: Script\ntype: program\ncommand: /opt/acme/list-hosts\nenabled: false\n"),
        ("secrets.yaml", "opskills: secrets/v1\nsecrets:\n  - name: old/TOKEN\n    kind: token\n"),
    ]);
    let r = import(&s, &c, "/api/v1/workspace-archives", &with_program).await;
    assert_eq!((r.status, r.json()["applied"].as_bool()), (StatusCode::OK, Some(true)), "{}", r.body);
    assert_eq!(get(&s, &c, "/api/v1/workspaces/tiny").await["workspace"]["name"], "tiny");
    let admin = user_with(&s, &c, json!({"name": "wsadmin", "workspaces": {"tiny": "admin"}})).await;
    let changed = with_file(&with_program, "inventory/program.yaml", Some("opskills: inventory-source/v1\nname: Script\ntype: program\ncommand: /opt/acme/list-all-hosts\nenabled: false\n"));
    let r = import(&s, &admin, "/api/v1/workspaces/tiny/import", &changed).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert_eq!(one(&r.json(), "inventory_sources", "Script")["problems"], json!(["A program source runs code on the server, so only server admins can set one up."]));
    assert_eq!(r.json()["detail"], "Nothing was imported: 1 thing in the archive has a problem. Fix it and import again; an archive goes in whole or not at all.");
    // As it is, it is no change, and anyone who may import may leave it alone.
    let r = import(&s, &admin, "/api/v1/workspaces/tiny/import", &with_program).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(one(&r.json(), "inventory_sources", "Script")["action"], "unchanged");

    // A secret that waits for its value can be moved, and then given one.
    let moved = ok(&s, &c, "PUT", "/api/v1/secrets/old/TOKEN?workspace=tiny", json!({"name": "new/TOKEN"})).await;
    assert_eq!((moved["name"].as_str(), moved["needs_value"].as_bool()), (Some("new/TOKEN"), Some(true)), "{moved}");
    let filled = ok(&s, &c, "PUT", "/api/v1/secrets/new/TOKEN?workspace=tiny", json!({"value": "a-new-token"})).await;
    assert!(filled.get("needs_value").is_none(), "{filled}");
    assert_eq!(crate::secret_refs::value(&s.state.store, &s.state.vault, "tiny", "new/TOKEN").unwrap(), "a-new-token");
    let events = audit(&s, &c).await;
    assert!(events.iter().any(|(a, n, d)| a == "secret.update" && n == "new/TOKEN" && d == "given its value"), "{events:?}");
}

/// The store saves an archive in one write. Whatever changed between the working out
/// and the write stops all of it, and says what.
#[tokio::test]
async fn what_changed_meanwhile_stops_the_whole_write() {
    use crate::model::{InventorySource, Runbook, Secret, StoredSecret, Workspace};
    use crate::store::{ArchiveChange, ArchiveWorkspace};
    let s = server();
    let c = sign_in(&s).await;
    let store = &s.state.store;
    ok(&s, &c, "POST", "/api/v1/workspaces", json!({"slug": "ops", "name": "Ops"})).await;
    let ws = Workspace { slug: "ops".into(), name: "Ops again".into(), description: String::new(), created_at: 1, tag_rules: vec![], retention: None, run_on_server: true };
    let runbook: Runbook =
        serde_json::from_value(json!({"id": "r1", "workspace": "ops", "slug": "hello", "name": "Hello", "description": "", "tags": [], "steps": [{"name": "a", "run": "true"}], "timeout_seconds": 600, "created_at": 1, "updated_at": 1})).unwrap();
    let secret = |name: &str, waiting: bool| StoredSecret {
        meta: Secret { name: name.into(), workspace: "ops".into(), kind: "other".into(), description: String::new(), created_at: 1, updated_at: 1, updated_by: None, needs_value: waiting },
        nonce: String::new(),
        ciphertext: String::new(),
    };
    let source: InventorySource =
        serde_json::from_value(json!({"id": "s1", "workspace": "ops", "name": "fleet", "type": "static", "hosts": [], "interval_seconds": 300, "enabled": false, "created_at": 1, "updated_at": 1})).unwrap();
    let runbooks = [runbook];
    let write = |workspace: ArchiveWorkspace, secrets: &[StoredSecret], sources: &[InventorySource]| {
        store.apply_archive(&ArchiveChange { workspace, runbooks: &runbooks, secrets, sources, webhooks: &[], webhook_changes: &[], members: &[("nobody".to_string(), crate::model::Role::Admin)], connections: &[] }).unwrap()
    };
    let nothing_written = || assert!(store.runbook("r1").unwrap().is_none(), "the runbook of a refused write was saved");
    let keep = || ArchiveWorkspace::Keep { slug: "ops" };

    // The workspace an archive was to make is there by now, or the one it was for is gone.
    assert_eq!(write(ArchiveWorkspace::Create(&ws), &[], &[]), Err("A workspace with the id ops was created".to_string()));
    nothing_written();
    assert_eq!(get(&s, &c, "/api/v1/workspaces/ops").await["workspace"]["name"], "Ops");
    assert_eq!(write(ArchiveWorkspace::Keep { slug: "gone" }, &[], &[]), Err("The workspace gone was deleted".to_string()));
    nothing_written();

    // A secret of that name was added with a value: the archive's value does not replace it.
    ok(&s, &c, "POST", "/api/v1/secrets?workspace=ops", json!({"name": "TOKEN", "value": "set-by-hand-1"})).await;
    assert_eq!(write(keep(), &[secret("TOKEN", false)], &[]), Err("A secret named TOKEN was added".to_string()));
    nothing_written();
    // An inventory source of that name was added.
    ok(&s, &c, "POST", "/api/v1/inventory/sources?workspace=ops", json!({"name": "Fleet", "type": "static", "hosts": [], "enabled": false})).await;
    assert_eq!(write(keep(), &[], std::slice::from_ref(&source)), Err("An inventory source called fleet was added".to_string()));
    nothing_written();

    // A name alone for a secret that is there changes nothing about it, and an account
    // that is gone is not made again: the rest is written.
    assert_eq!(write(keep(), &[secret("TOKEN", true), secret("NEW", true)], &[]), Ok(()));
    assert!(store.runbook("r1").unwrap().is_some());
    assert_eq!(crate::secret_refs::value(store, &s.state.vault, "ops", "TOKEN").unwrap(), "set-by-hand-1");
    assert!(store.secret("ops", "NEW").unwrap().unwrap().meta.needs_value);
    assert!(store.user("nobody").unwrap().is_none());

    // And a runbook that took the slug meanwhile.
    let taken: Runbook = Runbook { id: "r2".into(), ..runbooks[0].clone() };
    let change = ArchiveChange { workspace: keep(), runbooks: std::slice::from_ref(&taken), secrets: &[secret("LATER", true)], sources: &[], webhooks: &[], webhook_changes: &[], members: &[], connections: &[] };
    assert_eq!(store.apply_archive(&change).unwrap(), Err("A runbook with the slug hello was saved".to_string()));
    assert!(store.secret("ops", "LATER").unwrap().is_none(), "the secret of a refused write was saved");
}
