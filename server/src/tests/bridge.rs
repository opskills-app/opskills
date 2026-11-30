//! The bridge: a plugin's step that asked for it gets a token while it runs, and with
//! it runs commands on its hosts through OpSkills: here for the server, through the
//! agent for enrolled hosts. (Hosts over SSH are in `ssh.rs`, with its fake SSH.)

use base64::Engine;

use super::*;

const MANIFEST: &str = r#"name = "reach"
title = "Reach"
version = "1.0.0"
description = "Test plugin: a step that holds its token until it is told to end."
executable = "reach"
min_opskills = "0.32.0"

[[provides]]
type = "step"
name = "hold"
title = "Hold"
scope = "group"
bridge = true

[[provides]]
type = "step"
name = "plain"
title = "Plain"
"#;

/// Leaves its token and its document in its folder, then waits for a file called `done`.
const SCRIPT: &str = r#"#!/bin/sh
doc=$(cat)
echo "token $OPSKILLS_BRIDGE_TOKEN at $OPSKILLS_BRIDGE_URL"
printf '%s' "$doc" > "$HOME/doc.json"
printf '%s' "$OPSKILLS_BRIDGE_TOKEN" > "$HOME/token.tmp" && mv "$HOME/token.tmp" "$HOME/token"
n=0
while [ ! -f "$HOME/done" ] && [ "$n" -lt 300 ]; do sleep 0.1; n=$((n + 1)); done
echo finished
"#;

pub(super) fn archive() -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    for (path, data) in [("opskills-plugin.toml", MANIFEST), ("reach", SCRIPT)] {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, path, data.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

pub(super) async fn install(s: &TestServer, c: &str) {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/plugins/upload?custom=true")
        .header(header::COOKIE, c)
        .header("x-opskills-request", "1")
        .header(header::CONTENT_TYPE, "application/gzip")
        .body(Body::from(archive()))
        .unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

pub(super) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(super) fn text(v: &Value) -> String {
    String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(v.as_str().unwrap_or_default()).unwrap()).into_owned()
}

/// A call to the bridge with `token`.
pub(super) async fn exec(app: &Router, token: &str, body: Value) -> Reply {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/bridge/exec")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Reply { status, cookie: None, body: String::from_utf8_lossy(&bytes).into() }
}

/// The folder the holding step of `run` works in, once its token is there, and the token.
pub(super) async fn held(s: &TestServer, folder: &str) -> (std::path::PathBuf, String) {
    let home = s.dir.join("work").join(folder);
    let started = Instant::now();
    loop {
        if let Ok(token) = std::fs::read_to_string(home.join("token")) {
            return (home, token);
        }
        assert!(started.elapsed() < Duration::from_secs(20), "the step left no token in {}", home.display());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn hold(all_hosts: bool) -> Value {
    json!({"name": "Hold", "plugin": {"name": "reach", "step": "hold", "all_hosts": all_hosts}})
}

#[tokio::test]
async fn a_step_with_the_bridge_runs_commands_on_the_server_while_it_runs() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c).await;
    let rb = create(&s, &c, json!({"name": "Holds", "steps": [hold(false)]})).await;
    let run = start(&s, &c, &rb).await;
    let (home, token) = held(&s, &run).await;
    assert!(token.starts_with("osb_") && token.len() == 68, "{token}");

    // Input goes in and output comes back as bytes, with the command's exit code.
    let bytes: Vec<u8> = (0..=255u8).collect();
    let r = exec(&s.app, &token, json!({"host": "local", "command": "cat; printf 'on the side' >&2; exit 3", "stdin": b64(&bytes)})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let answer = r.json();
    assert_eq!((answer["exit_code"].as_i64(), answer["stdout"].as_str(), text(&answer["stderr"]).as_str()), (Some(3), Some(b64(&bytes).as_str()), "on the side"));

    // The host can be named; the command runs in the home folder of the server's user,
    // with a plain environment that has nothing of the step's in it.
    let r = exec(&s.app, &token, json!({"host": "OpSkills server", "command": "printf '%s|%s|%s' \"$HOME\" \"$PWD\" \"${OPSKILLS_BRIDGE_TOKEN:-no token}\""})).await;
    let home_dir = crate::executor::home_dir();
    let real = std::fs::canonicalize(&home_dir).unwrap();
    let got = text(&r.json()["stdout"]);
    let parts: Vec<&str> = got.split('|').collect();
    assert_eq!((parts[0], std::fs::canonicalize(parts[1]).unwrap(), parts[2]), (home_dir.to_str().unwrap(), real, "no token"), "{got}");

    // What the token doesn't cover, and what a call can't be.
    for (token, body, status, want) in [
        ("osb_0000000000000000000000000000000000000000000000000000000000000000", json!({"host": "local", "command": "true"}), StatusCode::UNAUTHORIZED, "works only while the step runs"),
        ("osk_abcdefabcdef_0000", json!({"host": "local", "command": "true"}), StatusCode::UNAUTHORIZED, "works only while the step runs"),
        (token.as_str(), json!({"host": "web1", "command": "true"}), StatusCode::FORBIDDEN, "web1 isn't a host this step can reach"),
        (token.as_str(), json!({"host": "local", "command": " "}), StatusCode::BAD_REQUEST, "needs a command"),
        (token.as_str(), json!({"host": "local", "command": "true", "stdin": "not base64!"}), StatusCode::BAD_REQUEST, "stdin isn't base64"),
        (token.as_str(), json!({"host": "local", "command": "true", "sudo": true}), StatusCode::BAD_REQUEST, "unknown field"),
        (token.as_str(), json!({"host": "local", "command": "sleep 30", "timeout_seconds": 1}), StatusCode::GATEWAY_TIMEOUT, "took longer than its timeout"),
    ] {
        let r = exec(&s.app, token, body).await;
        assert_eq!(r.status, status, "{want}: {}", r.body);
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }

    // The step's document lists the hosts its token covers.
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(home.join("doc.json")).unwrap()).unwrap();
    assert_eq!((doc["hosts"][0]["kind"].as_str(), doc["reach"].as_array().map(Vec::len), doc["reach"][0]["id"].as_str()), (Some("server"), Some(1), Some("local")), "{doc}");

    // When the step ends, so does its token; the output never showed it.
    std::fs::write(home.join("done"), "").unwrap();
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("token •••••• at http://127.0.0.1:")) && !lines.join("\n").contains(&token), "{lines:#?}");
    let r = exec(&s.app, &token, json!({"host": "local", "command": "true"})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
}

/// Enroll a host whose agent says it is `version`; its id and its credential.
async fn enroll_as(s: &TestServer, c: &str, name: &str, version: &str) -> (String, String) {
    let t = call(&s.app, "POST", "/api/v1/hosts/enrollment-tokens", None, Some(c), true).await;
    let token = t.json()["token"].as_str().unwrap().to_string();
    let info = json!({"hostname": format!("{name}.internal"), "os": "Debian GNU/Linux 13 (trixie)", "arch": "amd64", "version": version});
    let r = agent_call(&s.app, "/api/v1/agent/enroll", json!({"token": token, "info": info, "name": name, "tags": ["fleet"]}), None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.json()["host_id"].as_str().unwrap().to_string();
    let auth = format!("Bearer {id}.{}", r.json()["secret"].as_str().unwrap());
    // The version it reports with its polls is the one the server goes by.
    let poll = agent_call(&s.app, "/api/v1/agent/poll", info, Some(&auth));
    let _ = tokio::time::timeout(Duration::from_millis(200), poll).await;
    (id, auth)
}

fn poll_info(name: &str, version: &str) -> Value {
    json!({"hostname": format!("{name}.internal"), "os": "Debian GNU/Linux 13 (trixie)", "arch": "amd64", "version": version})
}

#[tokio::test]
async fn calls_reach_enrolled_hosts_through_their_agents() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c).await;
    let (web1, auth1) = enroll_as(&s, &c, "web1", "0.32.0").await;
    let (_web2, auth2) = enroll_as(&s, &c, "web2", "1.4.0").await;
    let (_old, _) = enroll_as(&s, &c, "old1", "0.31.0").await;

    // A step for web1 alone: its token covers web1 only.
    let rb = create(&s, &c, json!({"name": "One host", "targets": {"hosts": [web1]}, "steps": [hold(false)]})).await;
    let run = start(&s, &c, &rb).await;
    let (home, token) = held(&s, &format!("{run}.0")).await;
    let r = exec(&s.app, &token, json!({"host": "web2", "command": "true"})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // A call for web1 goes to its agent as a job of its own kind, and what the agent
    // sends back is the answer.
    let (app, tok) = (s.app.clone(), token.clone());
    let calling = tokio::spawn(async move { exec(&app, &tok, json!({"host": "web1", "command": "cat > /etc/motd", "stdin": b64(b"hello\n"), "timeout_seconds": 60})).await });
    let job = agent_call(&s.app, "/api/v1/agent/poll", poll_info("web1", "0.32.0"), Some(&auth1)).await.json();
    assert_eq!((job["raw"].as_bool(), job["command"].as_str(), job["stdin"].as_str(), job["run_id"].as_str(), job["timeout_seconds"].as_u64()), (Some(true), Some("cat > /etc/motd"), Some(b64(b"hello\n").as_str()), Some(run.as_str()), Some(60)), "{job}");
    let id = job["id"].as_str().unwrap();
    assert_eq!(agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/output"), json!({"lines": []}), Some(&auth1)).await.json(), json!({"cancel": false}));
    let finish = json!({"end": "exited", "exit_code": 4, "error": null, "stdout": b64(b"\x00out\xff"), "stderr": b64(b"warning\n")});
    assert_eq!(agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/finish"), finish, Some(&auth1)).await.status, StatusCode::NO_CONTENT);
    let r = calling.await.unwrap();
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!((r.json()["exit_code"].as_i64(), r.json()["stdout"].as_str(), text(&r.json()["stderr"]).as_str()), (Some(4), Some(b64(b"\x00out\xff").as_str()), "warning\n"));

    // A command the agent couldn't run is the call's failure, with its reason.
    let (app, tok) = (s.app.clone(), token.clone());
    let calling = tokio::spawn(async move { exec(&app, &tok, json!({"host": "web1", "command": "true"})).await });
    let job = agent_call(&s.app, "/api/v1/agent/poll", poll_info("web1", "0.32.0"), Some(&auth1)).await.json();
    let finish = json!({"end": "not_run", "exit_code": null, "error": "Could not start the command: no such file"});
    agent_call(&s.app, &format!("/api/v1/agent/jobs/{}/finish", job["id"].as_str().unwrap()), finish, Some(&auth1)).await;
    let r = calling.await.unwrap();
    assert!(r.status == StatusCode::BAD_GATEWAY && r.body.contains("web1: Could not start the command: no such file"), "{}", r.body);
    std::fs::write(home.join("done"), "").unwrap();
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");

    // A step that may reach every host of the workspace: its token covers them all, and
    // its document lists them apart from the hosts it runs for.
    let rb = create(&s, &c, json!({"name": "All hosts", "targets": {"hosts": [web1]}, "steps": [hold(true)]})).await;
    let run = start(&s, &c, &rb).await;
    let (home, token) = held(&s, &format!("{run}.0")).await;
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(home.join("doc.json")).unwrap()).unwrap();
    let names = |list: &Value| list.as_array().unwrap().iter().map(|h| h["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!((names(&doc["hosts"]), names(&doc["reach"])), (vec!["web1".to_string()], vec!["web1".to_string(), "old1".to_string(), "web2".to_string()]), "{doc}");
    let (app, tok) = (s.app.clone(), token.clone());
    let calling = tokio::spawn(async move { exec(&app, &tok, json!({"host": "web2", "command": "hostname"})).await });
    let job = agent_call(&s.app, "/api/v1/agent/poll", poll_info("web2", "1.4.0"), Some(&auth2)).await.json();
    assert_eq!(job["command"], "hostname", "{job}");
    agent_call(&s.app, &format!("/api/v1/agent/jobs/{}/finish", job["id"].as_str().unwrap()), json!({"end": "exited", "exit_code": 0, "error": null, "stdout": b64(b"web2\n"), "stderr": ""}), Some(&auth2)).await;
    assert_eq!(text(&calling.await.unwrap().json()["stdout"]), "web2\n");
    // An agent from before calls existed is never sent one.
    let r = exec(&s.app, &token, json!({"host": "old1", "command": "true"})).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("The agent on old1 is version 0.31.0; this needs 0.32.0 or later"), "{}", r.body);
    std::fs::write(home.join("done"), "").unwrap();
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");

    // Only a step with the bridge can be given every host.
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "No", "steps": [{"name": "p", "plugin": {"name": "reach", "step": "plain", "all_hosts": true}}]})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("Plain doesn't reach hosts through OpSkills"), "{}", r.body);
}

#[tokio::test]
async fn a_calls_command_gets_its_input_and_gives_back_bytes_within_limits() {
    let (_keep, mut never) = tokio::sync::watch::channel(false);
    let run = |command: &'static str, input: Vec<u8>, limit: usize, secs: u64, never: &mut tokio::sync::watch::Receiver<bool>| {
        let mut never = never.clone();
        async move { crate::executor::run_raw(crate::executor::call_command(command, &[("EXTRA".into(), "x".into())]), input, Duration::from_secs(secs), &mut never, limit, true).await }
    };
    let bytes: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
    let (end, out) = run("cat; printf err >&2; exit 9", bytes.clone(), 1 << 20, 20, &mut never).await;
    assert_eq!((end.end, end.exit_code, out.stdout == bytes, out.stderr.as_slice()), (crate::hub::End::Exited, Some(9), true, b"err".as_slice()));
    // The environment is plain: the path, the home folder, and what the call adds.
    let (_, out) = run("env | sort | cut -d= -f1 | tr '\\n' ' '", vec![], 1 << 20, 20, &mut never).await;
    let names = String::from_utf8_lossy(&out.stdout).into_owned();
    for want in ["EXTRA", "HOME", "LANG", "PATH"] {
        assert!(names.split(' ').any(|n| n == want), "{want} in {names}");
    }
    assert!(!names.contains("CARGO"), "{names}");
    // More output than a call can bring back fails it; a command past its timeout is stopped.
    let (end, out) = run("head -c 5000 /dev/zero", vec![], 1000, 20, &mut never).await;
    assert!(end.end == crate::hub::End::NotRun && end.error.as_deref().unwrap_or("").contains("more than a call can bring back") && out.stdout.is_empty(), "{end:?}");
    let started = Instant::now();
    let (end, _) = run("sleep 30", vec![], 1000, 1, &mut never).await;
    assert!(end.end == crate::hub::End::TimedOut && started.elapsed() < Duration::from_secs(10), "{end:?}");
}
