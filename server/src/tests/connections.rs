//! Plugin connections: saved once per workspace by name, one default for each plugin, and
//! used by the plugin's steps and inventory sources.

use super::workspace_archives::{export, files, import};
use super::*;

const MANIFEST: &str = r#"name = "desk"
title = "Acme desk"
version = "1.0.0"
description = "Test plugin: a step and a source that use a connection."
executable = "desk"
min_opskills = "0.41.0"

[connection]
title = "Acme desk site"
check = ["check"]

[[connection.settings]]
key = "SITE"
label = "Site address"
type = "text"
required = true

[[connection.settings]]
key = "TOKEN"
label = "API token"
type = "secret"
required = true

[[connection.settings]]
key = "TIMEOUT"
label = "Timeout"
type = "number"
default = "30"

[[provides]]
type = "step"
name = "ticket"
title = "Open a ticket"
args = ["ticket"]

[[provides.settings]]
key = "SUMMARY"
label = "Summary"
type = "text"
required = true

[[provides]]
type = "inventory"
name = "assets"
title = "Assets"
args = ["assets"]
"#;

const SCRIPT: &str = r#"#!/bin/sh
case "$1" in
  check)
    if [ "$OPSKILLS_CONFIG_TOKEN" = "good-token-123" ]; then
      echo "checking"
      echo "Signed in to $OPSKILLS_CONFIG_SITE as maria"
      exit 0
    fi
    echo "The site refused the token $OPSKILLS_CONFIG_TOKEN" >&2
    exit 1
    ;;
  ticket)
    doc=$(cat)
    echo "ticket at $OPSKILLS_CONFIG_SITE via [$OPSKILLS_CONNECTION] timeout $OPSKILLS_CONFIG_TIMEOUT: $OPSKILLS_CONFIG_SUMMARY"
    echo "token $OPSKILLS_CONFIG_TOKEN"
    echo "$doc" | tr ',' '\n' | grep -E '"connection"' | tr -d '{}'
    ;;
  assets)
    host=$(echo "$OPSKILLS_CONFIG_SITE" | sed 's|https://||; s|\..*||')
    printf '{"hosts": [{"name": "%s-asset"}]}' "$host"
    ;;
esac
"#;

fn archive(manifest: &str) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    for (path, data) in [("opskills-plugin.toml", manifest), ("desk", SCRIPT)] {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, path, data.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

async fn upload(s: &TestServer, c: &str, manifest: &str) -> Reply {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/plugins/upload?custom=true")
        .header(header::COOKIE, c)
        .header("x-opskills-request", "1")
        .header(header::CONTENT_TYPE, "application/gzip")
        .body(Body::from(archive(manifest)))
        .unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Reply { status, cookie: None, body: String::from_utf8_lossy(&bytes).into() }
}

async fn install(s: &TestServer, c: &str) {
    let r = upload(s, c, MANIFEST).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

fn conn(name: &str, site: &str, token: &str) -> Value {
    json!({"name": name, "plugin": "desk", "settings": {"SITE": site, "TOKEN": token}})
}

fn ticket(connection: Option<&str>) -> Value {
    let mut plugin = json!({"name": "desk", "step": "ticket", "settings": {"SUMMARY": "Disk full on {{ host.name }}"}});
    if let Some(c) = connection {
        plugin["connection"] = json!(c);
    }
    json!({"name": "Ticket", "plugin": plugin})
}

/// `(name, default)` of the workspace's connections.
async fn defaults(s: &TestServer, c: &str, ws: &str) -> Vec<(String, bool)> {
    let list = call(&s.app, "GET", &format!("/api/v1/connections?workspace={ws}"), None, Some(c), false).await.json();
    list.as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap().to_string(), c["default"].as_bool().unwrap())).collect()
}

fn pairs(list: &[(&str, bool)]) -> Vec<(String, bool)> {
    list.iter().map(|(n, d)| (n.to_string(), *d)).collect()
}

#[tokio::test]
async fn a_plugin_says_what_its_connections_hold() {
    let s = server();
    let c = sign_in(&s).await;
    // A connection's keys are its own: a step's setting can't have one of their names.
    let clash = MANIFEST.replace("key = \"SUMMARY\"", "key = \"SITE\"");
    let r = upload(&s, &c, &clash).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("setting SITE is a setting of ticket too"), "{}", r.body);
    let empty = MANIFEST.split("[[connection.settings]]").next().unwrap().to_string() + &MANIFEST[MANIFEST.find("[[provides]]").unwrap()..];
    let r = upload(&s, &c, &empty).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("a connection has 1 to 30 settings"), "{}", r.body);

    install(&s, &c).await;
    // The editor and the source form get the connection's settings with the plugin.
    let steps = call(&s.app, "GET", "/api/v1/plugins/steps", None, Some(&c), false).await.json();
    assert_eq!((steps[0]["connection"]["title"].as_str(), steps[0]["connection"]["settings"][1]["type"].as_str()), (Some("Acme desk site"), Some("secret")), "{steps}");
    let available = call(&s.app, "GET", "/api/v1/plugins/available", None, Some(&c), false).await.json();
    assert_eq!(available[0]["connection"]["check"], json!(["check"]));
}

#[tokio::test]
async fn connections_are_saved_by_name_with_one_default_for_each_plugin() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c).await;
    assert_eq!(add_secret(&s, &c, "DESK_TOKEN", "good-token-123").await.status, StatusCode::CREATED);
    assert_eq!(add_secret(&s, &c, "OLD_TOKEN", "stale-token-456").await.status, StatusCode::CREATED);

    // Everyone in the workspace sees them; only its Admins change them.
    let viewer = user_with_role(&s, &c, "vera", "viewer").await;
    let editor = user_with_role(&s, &c, "eddie", "editor").await;
    assert_eq!(call(&s.app, "GET", "/api/v1/connections", None, Some(&viewer), false).await.json(), json!([]));
    assert_eq!(call(&s.app, "POST", "/api/v1/connections", Some(conn("desk-prod", "https://prod.desk.example", "DESK_TOKEN")), Some(&editor), true).await.status, StatusCode::FORBIDDEN);

    // What is checked: the name, the plugin, its settings, the secrets they name.
    for (body, want) in [
        (conn("Desk Prod", "https://prod.desk.example", "DESK_TOKEN"), "is not a connection name"),
        (json!({"name": "x", "plugin": "nope", "settings": {}}), "The plugin nope isn't installed"),
        (json!({"name": "x", "settings": {}}), "Say which plugin"),
        (json!({"name": "x", "plugin": "desk", "settings": {"TOKEN": "DESK_TOKEN"}}), "Acme desk: set Site address."),
        (conn("x", "https://prod.desk.example", "NO_SUCH"), "API token:"),
        (json!({"name": "x", "plugin": "desk", "settings": {"SITE": "https://a.example", "TOKEN": "DESK_TOKEN", "TIMEOUT": "soon"}}), "Timeout must be a number"),
        (json!({"name": "x", "plugin": "desk", "settings": {"SITE": "https://a.example", "TOKEN": "DESK_TOKEN", "COLOR": "red"}}), "Acme desk has no setting COLOR"),
        (json!({"name": "x", "plugin": "desk", "settings": {}, "token": "x"}), "unknown field `token`"),
    ] {
        let r = call(&s.app, "POST", "/api/v1/connections", Some(body.clone()), Some(&c), true).await;
        assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains(want), "{body}: {} {}", r.status, r.body);
    }

    // The first of a plugin is its default.
    let r = call(&s.app, "POST", "/api/v1/connections", Some(conn("desk-prod", "https://prod.desk.example", "DESK_TOKEN")), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let v = r.json();
    assert_eq!((v["default"].as_bool(), v["plugin_title"].as_str(), v["what"].as_str(), v["can_check"].as_bool()), (Some(true), Some("Acme desk"), Some("Acme desk site"), Some(true)), "{v}");
    let r = call(&s.app, "POST", "/api/v1/connections", Some(conn("desk-prod", "https://other.desk.example", "DESK_TOKEN")), Some(&c), true).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("already a connection called desk-prod"), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/connections", Some(conn("desk-test", "https://test.desk.example", "OLD_TOKEN")), Some(&c), true).await;
    assert_eq!((r.status, r.json()["default"].as_bool()), (StatusCode::CREATED, Some(false)));
    assert_eq!(defaults(&s, &c, "default").await, pairs(&[("desk-prod", true), ("desk-test", false)]));

    // Making another the default takes the mark; taking it away is refused.
    let r = call(&s.app, "PUT", "/api/v1/connections/desk-test", Some(json!({"settings": {"SITE": "https://test.desk.example", "TOKEN": "OLD_TOKEN"}, "default": true})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(defaults(&s, &c, "default").await, pairs(&[("desk-prod", false), ("desk-test", true)]));
    let r = call(&s.app, "PUT", "/api/v1/connections/desk-test", Some(json!({"settings": {"SITE": "https://test.desk.example", "TOKEN": "OLD_TOKEN"}, "default": false})), Some(&c), true).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("Make another of its connections the default"), "{}", r.body);
    let r = call(&s.app, "PUT", "/api/v1/connections/desk-test", Some(json!({"name": "desk-staging", "settings": {"SITE": "https://test.desk.example", "TOKEN": "OLD_TOKEN"}})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("A connection keeps its name"), "{}", r.body);
    let r = call(&s.app, "PUT", "/api/v1/connections/desk-test", Some(json!({"plugin": "tools", "settings": {}})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("is a connection for desk"), "{}", r.body);
    assert_eq!(call(&s.app, "PUT", "/api/v1/connections/nope", Some(json!({"settings": {}})), Some(&c), true).await.status, StatusCode::NOT_FOUND);

    // A check runs the plugin's own check; what it says is shown, secrets hidden.
    let r = call(&s.app, "POST", "/api/v1/connections/desk-prod/check", None, Some(&c), true).await.json();
    assert_eq!(r, json!({"ok": true, "message": "Signed in to https://prod.desk.example as maria"}));
    let r = call(&s.app, "POST", "/api/v1/connections/desk-test/check", None, Some(&c), true).await.json();
    assert_eq!(r["ok"], false);
    let message = r["message"].as_str().unwrap();
    assert!(message.contains("The site refused the token ••••••") && !message.contains("stale-token-456"), "{message}");
    assert_eq!(call(&s.app, "POST", "/api/v1/connections/desk-test/check", None, Some(&editor), true).await.status, StatusCode::FORBIDDEN);

    // A secret a connection names can't be deleted or moved.
    let r = call(&s.app, "DELETE", "/api/v1/secrets/DESK_TOKEN", None, Some(&c), true).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("Settings > Workspace > Connections > desk-prod"), "{}", r.body);

    // Each workspace has its own.
    call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"slug": "ops", "name": "Ops"})), Some(&c), true).await;
    assert_eq!(defaults(&s, &c, "ops").await, vec![]);
    assert_eq!(call(&s.app, "GET", "/api/v1/connections/desk-prod?workspace=ops", None, Some(&c), false).await.status, StatusCode::NOT_FOUND);

    // Removing the default passes the mark to the plugin's oldest other connection.
    assert_eq!(call(&s.app, "DELETE", "/api/v1/connections/desk-test", None, Some(&c), true).await.status, StatusCode::NO_CONTENT);
    assert_eq!(defaults(&s, &c, "default").await, pairs(&[("desk-prod", true)]));

    let events: Vec<(String, String)> = call(&s.app, "GET", "/api/v1/audit?limit=20", None, Some(&c), false).await.json()["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"].as_str().unwrap().starts_with("connection."))
        .map(|e| (e["action"].as_str().unwrap().to_string(), e["detail"].as_str().unwrap_or_default().to_string()))
        .collect();
    assert_eq!(
        events,
        [
            ("connection.delete".to_string(), "for desk".to_string()),
            ("connection.update".into(), "made the default".into()),
            ("connection.create".into(), "for desk".into()),
            ("connection.create".into(), "for desk, the default".into()),
        ]
    );
}

#[tokio::test]
async fn steps_and_sources_use_the_connection_they_name_or_the_default() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c).await;
    add_secret(&s, &c, "DESK_TOKEN", "good-token-123").await;
    add_secret(&s, &c, "TEST_TOKEN", "test-token-789").await;

    // Without a connection, a step of the plugin can't be saved.
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Open a ticket", "steps": [ticket(None)]})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("Step 1: Acme desk needs a connection, and this workspace has none for it. A workspace Admin can add one in Settings > Workspace > Connections."), "{}", r.body);

    call(&s.app, "POST", "/api/v1/connections", Some(conn("desk-prod", "https://prod.desk.example", "DESK_TOKEN")), Some(&c), true).await;
    call(&s.app, "POST", "/api/v1/connections", Some(conn("desk-test", "https://test.desk.example", "TEST_TOKEN")), Some(&c), true).await;
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Bad", "steps": [ticket(Some("nope"))]})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("Step 1: This workspace has no connection called nope."), "{}", r.body);

    // One step takes the default, the other names its connection.
    let rb = create(&s, &c, json!({"name": "Open a ticket", "steps": [ticket(None), ticket(Some("desk-test"))]})).await;
    let run = start(&s, &c, &rb).await;
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    let has = |want: &str| assert!(lines.iter().any(|l| l == want), "{want:?} not in {lines:#?}");
    has("ticket at https://prod.desk.example via [desk-prod] timeout 30: Disk full on OpSkills server");
    has("ticket at https://test.desk.example via [desk-test] timeout 30: Disk full on OpSkills server");
    // The connection's secret arrives, and is hidden in the output.
    has("token ••••••");
    assert!(!lines.iter().any(|l| l.contains("good-token-123") || l.contains("test-token-789")), "{lines:#?}");
    // The step's document names the connection.
    has("\"connection\":\"desk-test\"");

    // The runbook's file names the connection it chose, and comes back the same.
    let file = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}/export"), None, Some(&c), false).await.body;
    assert!(file.contains("      name: desk\n      step: ticket\n      connection: desk-test\n"), "{file}");
    let r = call(&s.app, "POST", "/api/v1/runbooks/import?check=true", Some(json!({"files": [{"name": "ticket.yaml", "content": file}]})), Some(&c), true).await;
    assert!(r.status == StatusCode::OK && r.body.contains("\"unchanged\""), "{}", r.body);

    // Sources too: the default, or the one named.
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Assets", "type": "plugin", "plugin": "desk", "settings": {}})), Some(&c), true).await;
    assert!(r.status == StatusCode::CREATED && r.body.contains("\"name\":\"prod-asset\""), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Test assets", "type": "plugin", "plugin": "desk", "connection": "desk-test", "settings": {}})), Some(&c), true).await;
    assert!(r.status == StatusCode::CREATED && r.body.contains("\"name\":\"test-asset\"") && r.body.contains("\"connection\":\"desk-test\""), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Bad", "type": "plugin", "plugin": "desk", "connection": "nope", "settings": {}})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("no connection called nope"), "{}", r.body);

    // What relies on a connection keeps it; and a plugin with connections stays installed.
    let r = call(&s.app, "DELETE", "/api/v1/connections/desk-prod", None, Some(&c), true).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("desk-prod is the default for desk and is used by the runbook Open a ticket, the inventory source Assets."), "{}", r.body);
    let r = call(&s.app, "DELETE", "/api/v1/connections/desk-test", None, Some(&c), true).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("desk-test is used by the runbook Open a ticket, the inventory source Test assets."), "{}", r.body);
    let listed = call(&s.app, "GET", "/api/v1/connections/desk-test", None, Some(&c), false).await.json();
    assert_eq!(listed["used_by"], json!(["the runbook Open a ticket", "the inventory source Test assets"]));
    let r = call(&s.app, "DELETE", "/api/v1/plugins/desk", None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // Another default changes what the steps that name none use, from the next run on.
    call(&s.app, "PUT", "/api/v1/connections/desk-test", Some(json!({"settings": {"SITE": "https://test.desk.example", "TOKEN": "TEST_TOKEN"}, "default": true})), Some(&c), true).await;
    let run = start(&s, &c, &rb).await;
    wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(lines.iter().filter(|l| l.contains("via [desk-test]")).count(), 2, "{lines:#?}");
}

#[tokio::test]
async fn connections_travel_in_a_workspace_archive() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c).await;
    add_secret(&s, &c, "DESK_TOKEN", "good-token-123").await;
    call(&s.app, "POST", "/api/v1/connections", Some(json!({"name": "desk-prod", "plugin": "desk", "description": "Acme's desk", "settings": {"SITE": "https://prod.desk.example", "TOKEN": "DESK_TOKEN", "TIMEOUT": "60"}})), Some(&c), true).await;
    create(&s, &c, json!({"name": "Open a ticket", "steps": [ticket(None)]})).await;

    let archive = export(&s, &c, "default").await;
    let all = files(&archive);
    assert_eq!(
        all["connections.yaml"],
        "opskills: connections/v1\nconnections:\n  - name: desk-prod\n    plugin: desk\n    description: Acme's desk\n    default: true\n    settings:\n      SITE: https://prod.desk.example\n      TIMEOUT: \"60\"\n      TOKEN: DESK_TOKEN\n"
    );
    assert!(all["manifest.yaml"].contains("  connections: 1\n"), "{}", all["manifest.yaml"]);

    // Into a new workspace: the connection comes in, and the runbook that relies on it.
    let r = import(&s, &c, "/api/v1/workspace-archives?slug=copy&check=true", &archive).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["connections"][0]["action"], "create", "{}", r.body);
    let r = import(&s, &c, "/api/v1/workspace-archives?slug=copy", &archive).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(defaults(&s, &c, "copy").await, pairs(&[("desk-prod", true)]));
    let copied = call(&s.app, "GET", "/api/v1/connections/desk-prod?workspace=copy", None, Some(&c), false).await.json();
    assert_eq!((copied["description"].as_str(), copied["settings"]["TIMEOUT"].as_str()), (Some("Acme's desk"), Some("60")));

    // Again: nothing changes. A changed setting is an update, with its diff.
    let r = import(&s, &c, "/api/v1/workspaces/copy/import?check=true", &archive).await;
    assert_eq!(r.json()["connections"][0]["action"], "unchanged", "{}", r.body);
    let changed = super::workspace_archives::with_file(&archive, "connections.yaml", Some(&all["connections.yaml"].replace("prod.desk", "new.desk")));
    let r = import(&s, &c, "/api/v1/workspaces/copy/import?check=true", &changed).await.json();
    assert_eq!(r["connections"][0]["action"], "update", "{r}");
    assert!(r["connections"][0]["diff"].as_str().unwrap().contains("+  SITE: https://new.desk.example"), "{r}");

    // A connection for a plugin that isn't here, or named like one for another plugin,
    // keeps the whole archive out.
    let other = super::workspace_archives::with_file(&archive, "connections.yaml", Some(&all["connections.yaml"].replace("plugin: desk", "plugin: tools")));
    let r = import(&s, &c, "/api/v1/workspaces/copy/import", &other).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(r.body.contains("This workspace has a connection called desk-prod for desk, not for tools."), "{}", r.body);
    let r = import(&s, &c, "/api/v1/workspace-archives?slug=third", &other).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("The plugin tools isn't installed here."), "{}", r.body);
    // Without the connection, the runbook that relies on it can't come in.
    let without = super::workspace_archives::with_file(&archive, "connections.yaml", None);
    let r = import(&s, &c, "/api/v1/workspace-archives?slug=fourth", &without).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("Acme desk needs a connection"), "{}", r.body);
}
