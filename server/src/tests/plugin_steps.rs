//! Steps that plugins provide: a plugin that lists what it provides, a step that runs its
//! program on the server for each host with its settings, and the checks at save.

use super::*;

const MANIFEST: &str = r#"name = "tools"
title = "Acme tools"
version = "1.0.0"
description = "Test plugin: two steps and an inventory source."
executable = "tools"
min_opskills = "0.32.0"
license = "Apache-2.0"
env = ["CARGO_PKG_NAME"]

[[provides]]
type = "step"
name = "greet"
title = "Greet someone"
description = "Says hello."
args = ["greet"]

[[provides.settings]]
key = "WHO"
label = "Who"
type = "text"
required = true

[[provides.settings]]
key = "TIMES"
label = "Times"
type = "number"
default = "1"

[[provides.settings]]
key = "TOKEN"
label = "API token"
type = "secret"

[[provides.settings]]
key = "SCRIPT"
label = "Script"
type = "block"

[[provides.settings]]
key = "FAIL_UNTIL"
label = "Fail until attempt"
type = "number"

[[provides]]
type = "step"
name = "sleep"
title = "Sleep"
args = ["sleep"]

[[provides]]
type = "inventory"
name = "hosts"
title = "Acme hosts"
args = ["inventory"]

[[provides.settings]]
key = "PREFIX"
label = "Name prefix"
type = "text"
required = true
"#;

const SCRIPT: &str = r#"#!/bin/sh
case "$1" in
  inventory)
    printf '{"hosts": [{"name": "%s-1"}]}' "$OPSKILLS_CONFIG_PREFIX"
    ;;
  greet)
    doc=$(cat)
    echo "hello $OPSKILLS_CONFIG_WHO on $OPSKILLS_HOST_NAME, attempt $OPSKILLS_ATTEMPT, times $OPSKILLS_CONFIG_TIMES"
    echo "token $OPSKILLS_CONFIG_TOKEN has ${#OPSKILLS_CONFIG_TOKEN} characters"
    echo "other secret [${OPSKILLS_SECRET_OTHER:-not passed}] ${OTHER:-not passed}"
    echo "server variable [${CARGO_PKG_NAME:-none}] [${CARGO_PKG_VERSION:-none}]"
    echo "$doc" | tr ',' '\n' | grep -E '"(kind|name|provides|format)"' | tr -d '{}[]'
    printf 'script:\n%s\n' "$OPSKILLS_CONFIG_SCRIPT"
    echo "in $(basename "$PWD"), home $(basename "$HOME"), plugin $(basename "$(dirname "$OPSKILLS_PLUGIN_DIR")")"
    echo "::output greeting=hello-$OPSKILLS_CONFIG_WHO"
    if [ -n "$OPSKILLS_CONFIG_FAIL_UNTIL" ] && [ "$OPSKILLS_ATTEMPT" -lt "$OPSKILLS_CONFIG_FAIL_UNTIL" ]; then
      echo "not yet" >&2
      exit 3
    fi
    ;;
  sleep)
    sleep 60
    ;;
esac
"#;

/// The test plugin as an archive.
fn archive(manifest: &str) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    for (path, data) in [("opskills-plugin.toml", manifest), ("tools", SCRIPT)] {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, path, data.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

async fn install(s: &TestServer, c: &str, manifest: &str) {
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
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
}

fn greet(settings: Value) -> Value {
    json!({"name": "Greet", "plugin": {"name": "tools", "step": "greet", "settings": settings}})
}

#[tokio::test]
async fn a_plugins_step_runs_on_the_server_with_its_settings() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c, MANIFEST).await;
    assert_eq!(add_secret(&s, &c, "API_TOKEN", "t0ken-value-99").await.status, StatusCode::CREATED);
    assert_eq!(add_secret(&s, &c, "OTHER", "another-secret").await.status, StatusCode::CREATED);

    // Anyone who can read runbooks sees the steps plugins provide; the plugin list says
    // what each plugin provides.
    let viewer = user_with_role(&s, &c, "vera", "viewer").await;
    let steps = call(&s.app, "GET", "/api/v1/plugins/steps", None, Some(&viewer), false).await.json();
    assert_eq!((steps[0]["name"].as_str(), steps[0]["steps"].as_array().map(Vec::len)), (Some("tools"), Some(2)), "{steps}");
    assert_eq!((steps[0]["steps"][0]["name"].as_str(), steps[0]["steps"][0]["scope"].as_str(), steps[0]["steps"][0]["settings"][3]["type"].as_str()), (Some("greet"), Some("host"), Some("block")));
    let list = call(&s.app, "GET", "/api/v1/plugins", None, Some(&c), false).await.json();
    assert_eq!(list["installed"][0]["provides"], json!([{"type": "step", "name": "greet", "title": "Greet someone"}, {"type": "step", "name": "sleep", "title": "Sleep"}, {"type": "inventory", "name": "hosts", "title": "Acme hosts"}]));

    let rb = create(
        &s,
        &c,
        json!({
            "name": "Greeter",
            "inputs": [{"name": "who", "type": "text", "required": true}],
            "secrets": ["API_TOKEN", "OTHER"],
            "steps": [
                greet(json!({"WHO": "{{ inputs.who }}", "TOKEN": "API_TOKEN", "SCRIPT": "- name: x\n    shell: echo {{ inputs.who }}\n", "TIMES": " "})),
                {"name": "After", "run": "echo got {{ steps.greet.outputs.greeting }}"},
            ],
        }),
    )
    .await;
    let run = start_with(&s, &c, &rb, json!({"inputs": {"who": "maria"}})).await.json()["id"].as_str().unwrap().to_string();
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    let has = |want: &str| assert!(lines.iter().any(|l| l == want), "{want:?} not in {lines:#?}");
    has("Acme tools: Greet someone (tools 1.0.0).");
    // The reference is filled in, the empty setting takes its default.
    has("hello maria on OpSkills server, attempt 1, times 1");
    // The secret its setting names arrives, hidden in the output; the runbook's other
    // secrets and the server's other variables don't.
    has("token •••••• has 14 characters");
    has("other secret [not passed] not passed");
    // (Cargo sets both variables for tests; the manifest allows only the first.)
    has("server variable [opskills] [none]");
    // The document on its input says what the step is for.
    for want in ["\"format\":1", "\"provides\":\"greet\"", "\"kind\":\"server\"", "\"name\":\"OpSkills server\""] {
        has(want);
    }
    // A block keeps its shape.
    has("script:");
    has("- name: x");
    has("    shell: echo maria");
    // It works in the run's folder, with the plugin's own folder at hand.
    has(&format!("in {run}, home {run}, plugin tools"));
    // Its outputs work like any step's.
    has("Set output greeting.");
    has("got hello-maria");
    assert_eq!((done["steps"][0]["plugin"]["step"].as_str(), done["steps"][0]["plugin_version"].as_str(), done["steps"][0]["exit_code"].as_i64()), (Some("greet"), Some("1.0.0"), Some(0)));
    assert_eq!(done["steps"][0]["outputs"], json!({"greeting": "hello-maria"}));

    // The runbook's file names the plugin's step, and comes back the same.
    let file = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}/export"), None, Some(&c), false).await.body;
    assert!(file.contains("    plugin:\n      name: tools\n      step: greet\n      settings:\n        SCRIPT: |"), "{file}");
    let r = call(&s.app, "POST", "/api/v1/runbooks/import?check=true", Some(json!({"files": [{"name": "greeter.yaml", "content": file}]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("\"unchanged\""), "{}", r.body);

    // A plugin a runbook uses can't be removed.
    let list = call(&s.app, "GET", "/api/v1/plugins", None, Some(&c), false).await.json();
    assert_eq!(list["installed"][0]["used_by"], json!([{"workspace": "default", "runbook": "Greeter"}]));
    let r = call(&s.app, "DELETE", "/api/v1/plugins/tools", None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body.contains("Runbooks have steps of it: Greeter (default)"), "{}", r.body);

    // The plugin's inventory source is named in a source.
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Acme", "type": "plugin", "plugin": "tools", "source": "hosts", "settings": {"PREFIX": "db"}})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert!(r.body.contains("\"name\":\"db-1\"") && r.json()["state"]["error"].is_null(), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Bad", "type": "plugin", "plugin": "tools", "source": "greet", "settings": {}})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("no inventory source called greet"), "{}", r.body);
}

#[tokio::test]
async fn a_plugins_step_is_checked_when_the_runbook_is_saved() {
    let s = server();
    let c = sign_in(&s).await;
    let post = |body: Value| call(&s.app, "POST", "/api/v1/runbooks", Some(body), Some(&c), true);
    let r = post(json!({"name": "X", "steps": [greet(json!({"WHO": "x"}))]})).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("Step 1: the plugin tools isn't installed"), "{}", r.body);
    install(&s, &c, MANIFEST).await;
    assert_eq!(add_secret(&s, &c, "API_TOKEN", "t0ken-value-99").await.status, StatusCode::CREATED);
    for (step, secrets, want) in [
        (json!({"name": "a", "plugin": {"name": "tools", "step": "nope"}}), json!([]), "Acme tools has no step called nope. It has greet, sleep."),
        (json!({"name": "a", "plugin": {"name": "tools", "step": "hosts"}}), json!([]), "has no step called hosts"),
        (greet(json!({})), json!([]), "Step 1: Acme tools: set Who."),
        (greet(json!({"WHO": "x", "NOPE": "1"})), json!([]), "Acme tools has no setting NOPE."),
        (greet(json!({"WHO": "x", "TIMES": "many"})), json!([]), "Times must be a number"),
        (greet(json!({"WHO": "{{ inputs.nobody }}"})), json!([]), "Step 1: WHO:"),
        (greet(json!({"WHO": "x", "TOKEN": "API_TOKEN"})), json!([]), "API token names the secret API_TOKEN, which isn't one of this runbook's secrets"),
        (greet(json!({"WHO": "{{ secrets.MISSING }}"})), json!(["API_TOKEN"]), "Step 1: WHO:"),
        (json!({"name": "a", "run": "true", "plugin": {"name": "tools", "step": "greet", "settings": {"WHO": "x"}}}), json!([]), "must do one thing"),
        (json!({"name": "a", "plugin": {"name": "tools", "step": "greet", "settings": {"WHO": "x"}, "extra": 1}}), json!([]), "unknown field"),
    ] {
        let r = post(json!({"name": "X", "secrets": secrets, "steps": [step]})).await;
        assert!(r.status.is_client_error(), "{want}: {}", r.body);
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }
    // A number can come from an input, and a secret can be used inside a text setting.
    let r = post(json!({"name": "Fine", "inputs": [{"name": "n", "type": "number"}], "secrets": ["API_TOKEN"], "steps": [greet(json!({"WHO": "key {{ secrets.API_TOKEN }}", "TIMES": "{{ inputs.n }}"}))]})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
}

#[tokio::test]
async fn a_plugins_step_fails_retries_and_stops_like_any_step() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c, MANIFEST).await;

    // It fails with the program's exit code, and a retry is another attempt.
    let mut step = greet(json!({"WHO": "x", "FAIL_UNTIL": "2"}));
    let rb = create(&s, &c, json!({"name": "Fails", "steps": [step.clone()]})).await;
    let run = start(&s, &c, &rb).await;
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!((done["status"].as_str(), done["steps"][0]["exit_code"].as_i64()), (Some("failed"), Some(3)), "{done}");
    step["retries"] = json!(1);
    let rb = create(&s, &c, json!({"name": "Retries", "steps": [step]})).await;
    let run = start(&s, &c, &rb).await;
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!((done["status"].as_str(), done["steps"][0]["attempts"].as_u64()), (Some("succeeded"), Some(2)), "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("hello x on OpSkills server, attempt 2")), "{lines:#?}");

    // Its timeout stops the program.
    let rb = create(&s, &c, json!({"name": "Slow", "steps": [{"name": "Sleep", "timeout_seconds": 1, "plugin": {"name": "tools", "step": "sleep"}}]})).await;
    let run = start(&s, &c, &rb).await;
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "failed");
    assert!(lines.iter().any(|l| l.contains("timed out after 1 second")), "{lines:#?}");

    // A plugin that is gone when the run reaches the step: the step says so.
    let rb = create(&s, &c, json!({"name": "Gone", "steps": [greet(json!({"WHO": "x"}))]})).await;
    std::fs::remove_dir_all(s.dir.join("plugins/tools")).unwrap();
    let run = start(&s, &c, &rb).await;
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "failed");
    assert!(lines.iter().any(|l| l.contains("The plugin tools isn't installed")), "{lines:#?}");
}

#[tokio::test]
async fn a_plugins_step_for_an_enrolled_host_runs_on_the_server() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c, MANIFEST).await;
    let (web1, _) = enroll(&s, &c, "web1", json!(["web", "eu"])).await;
    // No agent answers: the step never goes to the host.
    let rb = create(&s, &c, json!({"name": "For web1", "steps": [greet(json!({"WHO": "{{ host.name }}"}))], "targets": {"hosts": [web1]}})).await;
    let run = start(&s, &c, &rb).await;
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    for want in ["hello web1 on web1, attempt 1, times 1", "\"kind\":\"agent\"", "\"name\":\"web1\""] {
        assert!(lines.iter().any(|l| l == want), "{want:?} not in {lines:#?}");
    }
    // The host's tags are in the document, and its folder on the server is gone afterwards.
    assert_eq!(done["hosts"][0]["tags"], json!(["web", "eu"]), "{done}");
    assert!(lines.iter().any(|l| l == &format!("in {run}.0, home {run}.0, plugin tools")), "{lines:#?}");
    assert!(!s.dir.join(format!("work/{run}.0")).exists());
}
