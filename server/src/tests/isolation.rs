//! The wall around what the server starts for workspaces, and workspaces that may not
//! run on the server.

use super::*;

/// Where each line of a step's output says what it could reach.
fn peek_script(s: &TestServer) -> String {
    format!(
        r#"if cat '{key}' >/dev/null 2>&1; then echo key=read; else echo key=hidden; fi
if ls '{data}' >/dev/null 2>&1; then echo data=listed; else echo data=hidden; fi
if cat /proc/{pid}/environ >/dev/null 2>&1; then echo environ=read; else echo environ=hidden; fi
echo hello > mine.txt && echo own=$(cat mine.txt)
t=$(mktemp) && echo tmp=made && rm -f "$t"
if cat /etc/passwd >/dev/null 2>&1; then echo system=read; fi
if echo out > '{outside}/left-here' 2>/dev/null; then echo outside=written; fi
"#,
        key = s.dir.join("master.key").display(),
        data = s.dir.display(),
        pid = std::process::id(),
        outside = outside(s).display(),
    )
}

fn has(lines: &[String], want: &str) -> bool {
    lines.iter().any(|l| l == want)
}

#[tokio::test]
async fn a_step_on_the_server_cant_open_the_servers_data() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "Peek", "steps": [{"name": "peek", "run": peek_script(&s)}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    for want in ["own=hello", "tmp=made", "system=read", "outside=written"] {
        assert!(has(&lines, want), "{want} in {lines:?}");
    }
    if s.state.isolation.walled() {
        for want in ["key=hidden", "data=hidden", "environ=hidden"] {
            assert!(has(&lines, want), "walled: {want} in {lines:?}");
        }
    } else {
        assert!(has(&lines, "key=read"), "without a wall the key is readable: {lines:?}");
    }
}

#[tokio::test]
async fn walls_can_be_turned_off_in_the_config() {
    let s = server_with(|cfg| cfg.isolation.mode = "off".into());
    let c = sign_in(&s).await;
    assert!(!s.state.isolation.walled());
    let status = call(&s.app, "GET", "/api/v1/isolation", None, Some(&c), false).await.json();
    assert_eq!(status["mode"], "off");
    assert_eq!(status["walled"], false);
    let rb = create(&s, &c, json!({"name": "Peek", "steps": [{"name": "peek", "run": peek_script(&s)}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(has(&lines, "key=read"), "{lines:?}");
}

#[tokio::test]
async fn the_wall_status_is_for_server_admins() {
    let s = server();
    let c = sign_in(&s).await;
    let status = call(&s.app, "GET", "/api/v1/isolation", None, Some(&c), false).await.json();
    assert_eq!(status["walled"], s.state.isolation.walled(), "{status}");
    assert_eq!(status["mode"], "auto");
    assert!(status["detail"].as_str().is_some_and(|d| !d.is_empty()), "{status}");
    let editor = user_with_role(&s, &c, "ed", "editor").await;
    assert_eq!(call(&s.app, "GET", "/api/v1/isolation", None, Some(&editor), false).await.status, StatusCode::FORBIDDEN);
}

const PEEK_MANIFEST: &str = r#"name = "peek"
title = "Peek"
version = "1.0.0"
description = "Test plugin: tries to read a path."
executable = "peek"
min_opskills = "0.32.0"
license = "Apache-2.0"

[[provides]]
type = "step"
name = "look"
title = "Look"
description = "Reads a path."
args = ["look"]

[[provides.settings]]
key = "TARGET"
label = "Path"
type = "text"
required = true
"#;

const PEEK_SCRIPT: &str = r#"#!/bin/sh
cat >/dev/null
if cat "$OPSKILLS_CONFIG_TARGET" >/dev/null 2>&1; then echo peek=read; else echo peek=hidden; fi
if cat "$OPSKILLS_PLUGIN_DIR/opskills-plugin.toml" >/dev/null 2>&1; then echo plugin=read; fi
if echo x > "$HOME/note" 2>/dev/null; then echo home=written; fi
"#;

async fn install_peek(s: &TestServer, c: &str) {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    for (path, data, mode) in [("opskills-plugin.toml", PEEK_MANIFEST, 0o644), ("peek", PEEK_SCRIPT, 0o755)] {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_cksum();
        tar.append_data(&mut h, path, data.as_bytes()).unwrap();
    }
    let body = tar.into_inner().unwrap().finish().unwrap();
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/plugins/upload?custom=true")
        .header(header::COOKIE, c)
        .header("x-opskills-request", "1")
        .header(header::CONTENT_TYPE, "application/gzip")
        .body(Body::from(body))
        .unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_plugin_on_the_server_cant_open_the_servers_data() {
    let s = server();
    let c = sign_in(&s).await;
    install_peek(&s, &c).await;
    let key = s.dir.join("master.key").display().to_string();
    let rb = create(&s, &c, json!({"name": "Look", "steps": [{"name": "Look", "plugin": {"name": "peek", "step": "look", "settings": {"TARGET": key}}}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(has(&lines, "plugin=read") && has(&lines, "home=written"), "its own folders: {lines:?}");
    let want = if s.state.isolation.walled() { "peek=hidden" } else { "peek=read" };
    assert!(has(&lines, want), "{want} in {lines:?}");
}

#[tokio::test]
async fn a_new_workspace_may_not_run_on_the_server_until_a_server_admin_says_so() {
    let s = server();
    let admin = sign_in(&s).await;
    let list = call(&s.app, "GET", "/api/v1/workspaces", None, Some(&admin), false).await.json();
    assert_eq!(list[0]["slug"], "default");
    assert_eq!(list[0]["run_on_server"], true, "Default may, as before");

    let r = call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"slug": "ops", "name": "Ops"})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.json()["run_on_server"], false, "a new workspace may not");
    let r = call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"slug": "lab", "name": "Lab", "run_on_server": true})), Some(&admin), true).await;
    assert_eq!(r.json()["run_on_server"], true, "unless a server admin says so");

    // A runbook for the server can be saved there, but not run, and nor can a command.
    let r = call(&s.app, "POST", "/api/v1/runbooks?workspace=ops", Some(json!({"name": "Here", "steps": [{"name": "a", "run": "echo hi"}]})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let rb = r.json()["id"].as_str().unwrap().to_string();
    let r = call(&s.app, "POST", &format!("/api/v1/runbooks/{rb}/runs?workspace=ops"), Some(json!({})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("Ops may not run on the OpSkills server") && r.body.contains("Settings > Server > Workspaces"), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/runs/adhoc?workspace=ops", Some(json!({"command": "echo hi"})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // A plugin step needs a host of its own to run on there.
    install_peek(&s, &admin).await;
    let r = call(
        &s.app,
        "POST",
        "/api/v1/runbooks?workspace=lab",
        Some(json!({"name": "Look", "steps": [{"name": "Look around", "plugin": {"name": "peek", "step": "look", "settings": {"TARGET": "/etc/hostname"}}}]})),
        Some(&admin),
        true,
    )
    .await;
    let look = r.json()["id"].as_str().unwrap().to_string();
    let off = json!({"name": "Lab", "run_on_server": false});
    assert_eq!(call(&s.app, "PUT", "/api/v1/workspaces/lab", Some(off), Some(&admin), true).await.status, StatusCode::OK);
    let r = call(&s.app, "POST", &format!("/api/v1/runbooks/{look}/runs?workspace=lab"), Some(json!({})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("Lab may not run on the OpSkills server"), "the runbook runs on the server too: {}", r.body);

    // Sending the value it already has changes nothing.
    let r = call(&s.app, "PUT", "/api/v1/workspaces/ops", Some(json!({"name": "Ops team", "run_on_server": false})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "no change, no question: {}", r.body);

    // The server admin lets it; the audit log says so; the runbook runs.
    let r = call(&s.app, "PUT", "/api/v1/workspaces/ops", Some(json!({"name": "Ops team", "run_on_server": true})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["run_on_server"], true);
    let audit = call(&s.app, "GET", "/api/v1/audit?action=workspace.update", None, Some(&admin), false).await.json();
    assert!(audit.to_string().contains("may run on the OpSkills server"), "{audit}");
    let r = call(&s.app, "POST", &format!("/api/v1/runbooks/{rb}/runs?workspace=ops"), Some(json!({})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    // Left out of a later change, the setting stays.
    let r = call(&s.app, "PUT", "/api/v1/workspaces/ops", Some(json!({"name": "Ops"})), Some(&admin), true).await;
    assert_eq!(r.json()["run_on_server"], true);
}

#[tokio::test]
async fn only_a_server_admin_lets_a_workspace_run_on_the_server() {
    let s = server();
    let admin = sign_in(&s).await;
    call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"slug": "ops", "name": "Ops"})), Some(&admin), true).await;
    let wsa = user_with(&s, &admin, json!({"name": "wsa", "workspaces": {"ops": "admin"}})).await;
    let r = call(&s.app, "PUT", "/api/v1/workspaces/ops", Some(json!({"name": "Ops", "run_on_server": true})), Some(&wsa), true).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = call(&s.app, "PUT", "/api/v1/workspaces/ops", Some(json!({"name": "Ops team"})), Some(&wsa), true).await;
    assert_eq!(r.status, StatusCode::OK, "renaming is still theirs: {}", r.body);
    assert_eq!(r.json()["run_on_server"], false);
}
