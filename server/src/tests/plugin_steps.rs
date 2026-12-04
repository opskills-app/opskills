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

[[provides.settings]]
key = "FAIL_ON"
label = "Fail on the host called"
type = "text"

[[provides.settings]]
key = "SLEEP_ON"
label = "Sleep on the host called"
type = "text"

[[provides]]
type = "step"
name = "sleep"
title = "Sleep"
args = ["sleep"]

[[provides]]
type = "step"
name = "deploy"
title = "Deploy together"
scope = "group"
args = ["deploy"]

[[provides.settings]]
key = "OK"
label = "Ids of hosts to report as done"
type = "text"

[[provides.settings]]
key = "FAIL"
label = "Ids of hosts to report as failed"
type = "text"

[[provides.settings]]
key = "EXIT"
label = "Exit code"
type = "number"

[[provides.settings]]
key = "NOTE"
label = "Note"
type = "text"

[[provides]]
type = "step"
name = "once"
title = "Open a ticket"
scope = "run"
args = ["once"]

[[provides.settings]]
key = "FAIL_UNTIL"
label = "Fail until attempt"
type = "number"

[[provides.settings]]
key = "TITLE"
label = "Title"
type = "text"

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
    [ "$OPSKILLS_HOST_NAME" = "$OPSKILLS_CONFIG_FAIL_ON" ] && exit 4
    [ "$OPSKILLS_HOST_NAME" = "$OPSKILLS_CONFIG_SLEEP_ON" ] && sleep 60
    exit 0
    ;;
  sleep)
    sleep 60
    ;;
  deploy)
    doc=$(cat)
    n=$(printf '%s' "$doc" | grep -o '"kind":' | wc -l | tr -d ' ')
    echo "deploying to $n at once, attempt $OPSKILLS_ATTEMPT, host variable [${OPSKILLS_HOST_NAME:-none}]"
    echo "::host is not always a mark"
    [ "$OPSKILLS_ATTEMPT" -gt 1 ] && exit 0
    for id in $OPSKILLS_CONFIG_OK; do echo "::host $id ok"; done
    for id in $OPSKILLS_CONFIG_FAIL; do echo "::host $id failed could not reach it"; done
    echo "::output release=r-$n"
    exit "${OPSKILLS_CONFIG_EXIT:-0}"
    ;;
  once)
    doc=$(cat)
    n=$(printf '%s' "$doc" | grep -o '"kind":' | wc -l | tr -d ' ')
    sleep 1
    echo "ticket for $n hosts, attempt $OPSKILLS_ATTEMPT, host variable [${OPSKILLS_HOST_NAME:-none}], title [$OPSKILLS_CONFIG_TITLE]"
    echo "::output ticket=T-$OPSKILLS_ATTEMPT"
    if [ -n "$OPSKILLS_CONFIG_FAIL_UNTIL" ] && [ "$OPSKILLS_ATTEMPT" -lt "$OPSKILLS_CONFIG_FAIL_UNTIL" ]; then
      echo "the desk is down" >&2
      exit 3
    fi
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
    assert_eq!((steps[0]["name"].as_str(), steps[0]["steps"].as_array().map(Vec::len)), (Some("tools"), Some(4)), "{steps}");
    assert_eq!((steps[0]["steps"][0]["name"].as_str(), steps[0]["steps"][0]["scope"].as_str(), steps[0]["steps"][0]["settings"][3]["type"].as_str()), (Some("greet"), Some("host"), Some("block")));
    let list = call(&s.app, "GET", "/api/v1/plugins", None, Some(&c), false).await.json();
    assert_eq!(list["installed"][0]["provides"], json!([{"type": "step", "name": "greet", "title": "Greet someone"}, {"type": "step", "name": "sleep", "title": "Sleep"}, {"type": "step", "name": "deploy", "title": "Deploy together"}, {"type": "step", "name": "once", "title": "Open a ticket"}, {"type": "inventory", "name": "hosts", "title": "Acme hosts"}]));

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
    assert!(r.body.contains("Runbooks use it: Greeter (default)"), "{}", r.body);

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
        (json!({"name": "a", "plugin": {"name": "tools", "step": "nope"}}), json!([]), "Acme tools has no step called nope. It has greet, sleep, deploy, once."),
        (json!({"name": "a", "plugin": {"name": "tools", "step": "deploy", "settings": {"NOTE": "on {{ host.name }}"}}}), json!([]), "Deploy together runs once for several hosts, so its settings can't use {{ host.name }}"),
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

/// Three enrolled hosts, in the order runs take them, and a runbook body for them.
async fn fleet(s: &TestServer, c: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for name in ["w1", "w2", "w3"] {
        ids.push(enroll(s, c, name, json!(["fleet"])).await.0);
    }
    ids
}

fn deploy(settings: Value) -> Value {
    json!({"name": "Deploy", "plugin": {"name": "tools", "step": "deploy", "settings": settings}})
}

/// The run's steps as `host step-name status`, and how often the deploy step's program ran.
fn outcome(done: &Value, lines: &[String]) -> (Vec<String>, Vec<String>) {
    let steps = done["steps"].as_array().unwrap().iter().map(|s| format!("{} {} {}", s["host_name"].as_str().unwrap(), s["name"].as_str().unwrap(), s["status"].as_str().unwrap())).collect();
    let ran = lines.iter().filter(|l| l.starts_with("deploying to")).map(|l| l.split(',').next().unwrap().to_string()).collect();
    (steps, ran)
}

#[tokio::test]
async fn a_step_for_a_group_runs_once_for_the_hosts_that_go_together() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c, MANIFEST).await;
    let ids = fleet(&s, &c).await;
    let targets = json!({"tags": ["fleet"]});
    let run_it = async |body: Value| {
        let rb = create(&s, &c, body).await;
        let run = start(&s, &c, &rb).await;
        let done = wait_finished(&s, &c, &run).await;
        let lines = log_lines(&s, &c, &run).await;
        (run, done, lines)
    };

    // All at once: one run of the program for the three hosts, each with its own result.
    let (_, done, lines) = run_it(json!({"name": "Together", "targets": targets, "rollout": {"mode": "parallel"}, "steps": [greet(json!({"WHO": "x"})), deploy(json!({}))]})).await;
    let (steps, ran) = outcome(&done, &lines);
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    assert_eq!(ran, ["deploying to 3 at once"], "{lines:#?}");
    assert!(steps.iter().all(|s| s.ends_with("succeeded")) && steps.len() == 6, "{steps:?}");
    for want in ["Running once for w1, w2, w3. The output is here, under w1.", "Runs together with w1: the output is under w1.", "deploying to 3 at once, attempt 1, host variable [none]", "::host is not always a mark"] {
        assert!(lines.iter().any(|l| l == want), "{want:?} not in {lines:#?}");
    }
    assert!(!lines.iter().any(|l| l.starts_with("::host ") && l.ends_with(" ok")));
    assert!(done["steps"].as_array().unwrap().iter().filter(|s| s["name"] == "Deploy").all(|s| s["plugin_version"] == "1.0.0"), "{done}");

    // One at a time (the default) and in batches: the program runs for each group.
    let (_, done, lines) = run_it(json!({"name": "In turn", "targets": targets, "steps": [deploy(json!({}))]})).await;
    assert_eq!((done["status"].as_str(), outcome(&done, &lines).1), (Some("succeeded"), vec!["deploying to 1 at once".to_string(); 3]), "{lines:#?}");
    let (_, done, lines) = run_it(json!({"name": "Batches", "targets": targets, "rollout": {"mode": "batches", "batch_size": 2}, "steps": [deploy(json!({}))]})).await;
    assert_eq!((done["status"].as_str(), outcome(&done, &lines).1), (Some("succeeded"), vec!["deploying to 2 at once".to_string(), "deploying to 1 at once".to_string()]), "{lines:#?}");
    let (_, done, lines) = run_it(json!({"name": "Two at a time", "targets": targets, "rollout": {"mode": "parallel", "max_parallel": 2}, "steps": [deploy(json!({}))]})).await;
    assert_eq!((done["status"].as_str(), outcome(&done, &lines).1), (Some("succeeded"), vec!["deploying to 2 at once".to_string(), "deploying to 1 at once".to_string()]), "{lines:#?}");

    // The program says which host failed: only that host fails, with what it said, and
    // a retry of the run is for that host alone.
    let (run, done, lines) = run_it(json!({"name": "One fails", "targets": targets, "rollout": {"mode": "parallel"}, "steps": [deploy(json!({"FAIL": ids[1]}))]})).await;
    assert_eq!(outcome(&done, &lines).0, ["w1 Deploy succeeded", "w2 Deploy failed", "w3 Deploy succeeded"], "{lines:#?}");
    assert!(done["status"] == "failed" && lines.iter().any(|l| l == "could not reach it"), "{lines:#?}");
    let again = call(&s.app, "POST", &format!("/api/v1/runs/{run}/retry"), None, Some(&c), true).await;
    assert_eq!(again.status, StatusCode::CREATED, "{}", again.body);
    let again = again.json()["id"].as_str().unwrap().to_string();
    let done = wait_finished(&s, &c, &again).await;
    let lines = log_lines(&s, &c, &again).await;
    assert_eq!((outcome(&done, &lines).0, outcome(&done, &lines).1), (vec!["w2 Deploy failed".to_string()], vec!["deploying to 1 at once".to_string()]), "{lines:#?}");

    // A failing program fails the hosts it didn't report as done.
    let (_, done, lines) = run_it(json!({"name": "Exit 2", "targets": targets, "rollout": {"mode": "parallel", "on_host_failure": "continue"}, "steps": [deploy(json!({"OK": ids[0], "EXIT": "2"}))]})).await;
    assert_eq!(outcome(&done, &lines).0, ["w1 Deploy succeeded", "w2 Deploy failed", "w3 Deploy failed"], "{lines:#?}");
    assert_eq!(done["steps"][1]["exit_code"], 2);

    // The step's retry is for the host that failed, alone.
    let mut step = deploy(json!({"FAIL": ids[1]}));
    step["retries"] = json!(1);
    let (_, done, lines) = run_it(json!({"name": "Retries", "targets": targets, "rollout": {"mode": "parallel"}, "steps": [step]})).await;
    assert_eq!((done["status"].as_str(), outcome(&done, &lines).1), (Some("succeeded"), vec!["deploying to 3 at once".to_string(), "deploying to 1 at once".to_string()]), "{lines:#?}");
    assert!(lines.iter().any(|l| l == "deploying to 1 at once, attempt 2, host variable [none]"), "{lines:#?}");

    // A host that fails before the step doesn't keep its group waiting.
    let (_, done, lines) = run_it(json!({"name": "One drops out", "targets": targets, "rollout": {"mode": "parallel", "on_host_failure": "continue"}, "steps": [greet(json!({"WHO": "x", "FAIL_ON": "w2"})), deploy(json!({}))]})).await;
    let (steps, ran) = outcome(&done, &lines);
    assert_eq!(ran, ["deploying to 2 at once"], "{lines:#?}");
    assert_eq!(steps, ["w1 Greet succeeded", "w1 Deploy succeeded", "w2 Greet failed", "w2 Deploy skipped", "w3 Greet succeeded", "w3 Deploy succeeded"], "{lines:#?}");
}

#[tokio::test]
async fn a_groups_outputs_reach_every_host_of_the_group() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c, MANIFEST).await;
    fleet(&s, &c).await;
    let mut step = deploy(json!({}));
    step["id"] = json!("deploy");
    let rb = create(&s, &c, json!({"name": "Then each", "targets": {"tags": ["fleet"]}, "rollout": {"mode": "parallel"}, "steps": [step, greet(json!({"WHO": "{{ steps.deploy.outputs.release }}"}))]})).await;
    let run = start(&s, &c, &rb).await;
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    for host in ["w1", "w2", "w3"] {
        assert!(lines.iter().any(|l| l.starts_with(&format!("hello r-3 on {host},"))), "{host}: {lines:#?}");
    }
    assert!(done["steps"].as_array().unwrap().iter().filter(|s| s["name"] == "Deploy").all(|s| s["outputs"]["release"] == "r-3"), "{done}");
}

/// The step that runs once for the run, with an id, and a host step that reads its output.
fn once(settings: Value) -> Value {
    json!({"name": "Ticket", "id": "ticket", "plugin": {"name": "tools", "step": "once", "settings": settings}})
}

#[tokio::test]
async fn a_step_for_the_run_runs_once_whatever_the_rollout() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c, MANIFEST).await;
    fleet(&s, &c).await;
    let targets = json!({"tags": ["fleet"]});
    let run_it = async |body: Value| {
        let rb = create(&s, &c, body).await;
        let run = start(&s, &c, &rb).await;
        let done = wait_finished(&s, &c, &run).await;
        let lines = log_lines(&s, &c, &run).await;
        (done, lines)
    };
    let ran = |lines: &[String]| lines.iter().filter(|l| l.starts_with("ticket for")).cloned().collect::<Vec<_>>();
    let statuses = |done: &Value| done["steps"].as_array().unwrap().iter().map(|s| format!("{} {} {}", s["host_name"].as_str().unwrap(), s["name"].as_str().unwrap(), s["status"].as_str().unwrap())).collect::<Vec<_>>();
    let read_it = greet(json!({"WHO": "{{ steps.ticket.outputs.ticket }}"}));

    // One host at a time: the first host runs it for the run, the others take its result
    // and its outputs.
    let (done, lines) = run_it(json!({"name": "In turn", "targets": targets, "steps": [once(json!({"TITLE": "Deploy {{ inputs.version }}"})), read_it.clone()], "inputs": [{"name": "version", "default": "2.4"}]})).await;
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    assert_eq!(ran(&lines), ["ticket for 3 hosts, attempt 1, host variable [none], title [Deploy 2.4]"], "{lines:#?}");
    assert!(lines.iter().any(|l| l == "This step runs once for the whole run: here, for every host. The others take how it goes."), "{lines:#?}");
    assert_eq!(lines.iter().filter(|l| *l == "This step runs once for the whole run, and ran on w1: its output is there.").count(), 2, "{lines:#?}");
    for host in ["w1", "w2", "w3"] {
        assert!(lines.iter().any(|l| l.starts_with(&format!("hello T-1 on {host},"))), "{host}: {lines:#?}");
    }
    let tickets: Vec<&Value> = done["steps"].as_array().unwrap().iter().filter(|s| s["name"] == "Ticket").collect();
    assert!(tickets.iter().all(|s| s["status"] == "succeeded" && s["outputs"]["ticket"] == "T-1" && s["plugin_version"] == "1.0.0"), "{done}");

    // All at once: one host runs it, and the others take its result.
    let (done, lines) = run_it(json!({"name": "Together", "targets": targets, "rollout": {"mode": "parallel"}, "steps": [once(json!({})), read_it.clone()]})).await;
    assert_eq!((done["status"].as_str(), ran(&lines).len()), (Some("succeeded"), 1), "{lines:#?}");
    assert_eq!(lines.iter().filter(|l| l.starts_with("This step runs once for the whole run, and ran on")).count(), 2, "{lines:#?}");

    // It waits until every host has got there: a step after the hosts' own steps runs
    // once they are all done with them, one at a time or all at once.
    let mut close = once(json!({"TITLE": "close {{ steps.ticket.outputs.ticket }}"}));
    close["name"] = json!("Close");
    close["id"] = json!("close");
    for rollout in [json!({"mode": "sequential"}), json!({"mode": "parallel"}), json!({"mode": "batches", "batch_size": 2})] {
        let (done, lines) = run_it(json!({"name": "Open, greet, close", "targets": targets, "rollout": rollout, "steps": [once(json!({"TITLE": "open"})), read_it.clone(), close.clone()]})).await;
        assert_eq!(done["status"], "succeeded", "{rollout}: {lines:#?}");
        assert_eq!(ran(&lines), ["ticket for 3 hosts, attempt 1, host variable [none], title [open]", "ticket for 3 hosts, attempt 1, host variable [none], title [close T-1]"], "{rollout}: {lines:#?}");
        let at = |start: &str| lines.iter().rposition(|l| l.starts_with(start)).unwrap_or_else(|| panic!("{start}: {lines:#?}"));
        let greeted = ["w1", "w2", "w3"].map(|h| at(&format!("hello T-1 on {h},")));
        assert!(greeted.iter().all(|g| *g < at("ticket for 3 hosts, attempt 1, host variable [none], title [close")), "{rollout}: {lines:#?}");
        assert!(greeted.iter().all(|g| *g > at("ticket for 3 hosts, attempt 1, host variable [none], title [open]")), "{rollout}: {lines:#?}");
    }

    // When the rollout stops after a host fails, the hosts after it don't start and the
    // step after them doesn't run.
    let mut greet_fails = read_it.clone();
    greet_fails["plugin"]["settings"]["FAIL_ON"] = json!("w2");
    let (done, lines) = run_it(json!({"name": "Stops", "targets": targets, "rollout": {"mode": "sequential"}, "steps": [once(json!({"TITLE": "open"})), greet_fails, close.clone()]})).await;
    assert_eq!(done["status"], "failed", "{lines:#?}");
    assert_eq!(ran(&lines).len(), 1, "{lines:#?}");
    assert_eq!(
        statuses(&done),
        ["w1 Ticket succeeded", "w1 Greet succeeded", "w1 Close skipped", "w2 Ticket succeeded", "w2 Greet failed", "w2 Close skipped", "w3 Ticket succeeded", "w3 Greet skipped", "w3 Close skipped"],
        "{lines:#?}"
    );

    // Its retries belong to the host that runs it; the others take the last attempt.
    let mut step = once(json!({"FAIL_UNTIL": "2"}));
    step["retries"] = json!(1);
    let (done, lines) = run_it(json!({"name": "Retries", "targets": targets, "rollout": {"mode": "parallel"}, "steps": [step, read_it.clone()]})).await;
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    assert_eq!(ran(&lines).len(), 2, "{lines:#?}");
    assert!(["w1", "w2", "w3"].iter().all(|h| lines.iter().any(|l| l.starts_with(&format!("hello T-2 on {h},")))), "{lines:#?}");

    // It fails: every host that reaches it fails with it, and it isn't run again.
    let (done, lines) = run_it(json!({"name": "Fails", "targets": targets, "rollout": {"on_host_failure": "continue"}, "steps": [once(json!({"FAIL_UNTIL": "9"})), read_it.clone()]})).await;
    assert_eq!(done["status"], "failed", "{lines:#?}");
    assert_eq!(ran(&lines).len(), 1, "{lines:#?}");
    assert_eq!(statuses(&done), ["w1 Ticket failed", "w1 Greet skipped", "w2 Ticket failed", "w2 Greet skipped", "w3 Ticket failed", "w3 Greet skipped"], "{lines:#?}");

    // A host whose conditions don't hold doesn't run it: the next one does.
    let mut step = once(json!({}));
    step["when"] = json!([{"value": "{{ host.name }}", "op": "not_equals", "to": "w1"}]);
    let (done, lines) = run_it(json!({"name": "Not on w1", "targets": targets, "steps": [step]})).await;
    assert_eq!(statuses(&done), ["w1 Ticket skipped", "w2 Ticket succeeded", "w3 Ticket succeeded"], "{lines:#?}");
    assert_eq!(ran(&lines).len(), 1, "{lines:#?}");
    assert!(lines.iter().any(|l| l == "This step runs once for the whole run, and ran on w2: its output is there."), "{lines:#?}");

    // A runbook without hosts runs it once, on the server.
    let (done, lines) = run_it(json!({"name": "No hosts", "steps": [once(json!({}))]})).await;
    assert_eq!((done["status"].as_str(), ran(&lines)), (Some("succeeded"), vec!["ticket for 1 hosts, attempt 1, host variable [none], title []".to_string()]), "{lines:#?}");
    assert!(!lines.iter().any(|l| l.starts_with("This step runs once")), "{lines:#?}");

    // Its settings can't use what each host has its own value of.
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Per host", "steps": [once(json!({"TITLE": "on {{ host.name }}"}))]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("Open a ticket runs once for the whole run, so its settings can't use {{ host.name }}"), "{}", r.body);

    // They can use the outputs of an earlier step that ran once for the whole run: every
    // host has the same. A host's own step outputs stay out.
    for rollout in [json!({}), json!({"mode": "parallel"})] {
        let (done, lines) = run_it(json!({"name": "Open and close", "targets": targets, "rollout": rollout, "steps": [once(json!({})), close.clone()]})).await;
        assert_eq!(done["status"], "succeeded", "{lines:#?}");
        assert_eq!(ran(&lines), ["ticket for 3 hosts, attempt 1, host variable [none], title []", "ticket for 3 hosts, attempt 1, host variable [none], title [close T-1]"], "{lines:#?}");
    }
    let mut after_greet = once(json!({"TITLE": "{{ steps.greet.outputs.greeting }}"}));
    after_greet["id"] = json!("after");
    let mut first = greet(json!({"WHO": "x"}));
    first["id"] = json!("greet");
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Per host output", "steps": [first, after_greet]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("so its settings can't use {{ steps.greet.outputs.greeting }}, which each host has its own value of. The outputs of an earlier step that runs once for the whole run can be used"), "{}", r.body);
}

#[tokio::test]
async fn a_cancel_reaches_the_hosts_waiting_for_their_group() {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c, MANIFEST).await;
    fleet(&s, &c).await;
    // w2 is still busy with the step before; w1 and w3 wait for it at the group's step.
    let rb = create(&s, &c, json!({"name": "Waits", "targets": {"tags": ["fleet"]}, "rollout": {"mode": "parallel"}, "steps": [greet(json!({"WHO": "x", "SLEEP_ON": "w2"})), deploy(json!({}))]})).await;
    let run = start(&s, &c, &rb).await;
    let started = Instant::now();
    // (The run's record says where each host is; its output is saved in batches.)
    loop {
        let r = call(&s.app, "GET", &format!("/api/v1/runs/{run}"), None, Some(&c), false).await.json();
        if r["steps"].as_array().unwrap().iter().filter(|s| s["name"] == "Deploy" && s["status"] == "running").count() == 2 {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{r}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(call(&s.app, "POST", &format!("/api/v1/runs/{run}/cancel"), None, Some(&c), true).await.status, StatusCode::ACCEPTED);
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "cancelled", "{lines:#?}");
    assert!(!lines.iter().any(|l| l.starts_with("deploying to")), "{lines:#?}");
    assert_eq!(lines.iter().filter(|l| *l == "Waiting for the other hosts of this group to reach this step.").count(), 2, "{lines:#?}");
}

/// Enroll a host whose agent reports `version` and `arch`; its id and its credential.
async fn enroll_agent(s: &TestServer, c: &str, name: &str, version: &str, arch: &str) -> (String, String, Value) {
    let t = call(&s.app, "POST", "/api/v1/hosts/enrollment-tokens", None, Some(c), true).await;
    let token = t.json()["token"].as_str().unwrap().to_string();
    let info = json!({"hostname": format!("{name}.internal"), "os": "Debian GNU/Linux 13 (trixie)", "arch": arch, "version": version});
    let r = agent_call(&s.app, "/api/v1/agent/enroll", json!({"token": token, "info": info, "name": name, "tags": ["control"]}), None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.json()["host_id"].as_str().unwrap().to_string();
    let auth = format!("Bearer {id}.{}", r.json()["secret"].as_str().unwrap());
    // The version it reports with its polls is the one the server goes by.
    let _ = tokio::time::timeout(Duration::from_millis(200), agent_call(&s.app, "/api/v1/agent/poll", info.clone(), Some(&auth))).await;
    (id, auth, info)
}

#[tokio::test]
async fn a_plugins_step_can_run_on_an_enrolled_host_instead_of_the_server() {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c, MANIFEST).await;
    assert_eq!(add_secret(&s, &c, "API_TOKEN", "t0ken-value-99").await.status, StatusCode::CREATED);
    // The plugin is installed here for this server's kind of machine; the host is the same kind.
    let platform = crate::plugins::platform();
    let arch = platform.rsplit('-').next().unwrap();
    let (ctl, auth, info) = enroll_agent(&s, &c, "ctl", "0.33.0", arch).await;
    let poll = || agent_call(&s.app, "/api/v1/agent/poll", info.clone(), Some(&auth));
    let (app, credential) = (&s.app, auth.as_str());
    let finish = |job: &Value, body: Value| {
        let path = format!("/api/v1/agent/jobs/{}/finish", job["id"].as_str().unwrap());
        async move { assert_eq!(agent_call(app, &path, body, Some(credential)).await.status, StatusCode::NO_CONTENT) }
    };
    let ended = |code: i64, out: &str| json!({"end": "exited", "exit_code": code, "error": null, "stdout": b64.encode(out), "stderr": ""});

    let mut step = greet(json!({"WHO": "x", "TOKEN": "API_TOKEN"}));
    step["plugin"]["on"] = json!(ctl);
    let rb = create(&s, &c, json!({"name": "Elsewhere", "secrets": ["API_TOKEN"], "steps": [step, {"name": "After", "run": "echo got {{ steps.greet.outputs.greeting }}"}]})).await;
    let run = start(&s, &c, &rb).await;

    // First the server asks the host whether it has this build of the plugin.
    let job = poll().await.json();
    let command = job["command"].as_str().unwrap().to_string();
    assert!(job["raw"] == true && command.starts_with("d=\"$HOME/.opskills/plugins\"/'tools@1.0.0-") && command.ends_with("test -x \"$d\"/'tools'"), "{job}");
    let folder = command.split('\'').nth(1).unwrap().to_string();
    let there = format!("/root/.opskills/plugins/{folder}");
    finish(&job, ended(1, &there)).await;
    // It doesn't, so the plugin's folder comes as an archive, to be unpacked into place.
    let job = poll().await.json();
    let put = job["command"].as_str().unwrap();
    assert!(job["raw"] == true && put.contains("tar -xzf - -C \"$t\"") && put.contains("mv \"$t\" \"$d\"") && put.contains("\"$p\"/'tools'@*"), "{put}");
    let archive = b64.decode(job["stdin"].as_str().unwrap()).unwrap();
    let mut unpacked = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
    let mut files: Vec<(String, u32)> = unpacked.entries().unwrap().map(|e| e.unwrap()).map(|e| (e.path().unwrap().display().to_string(), e.header().mode().unwrap())).collect();
    files.sort();
    assert_eq!(files, [("opskills-plugin.toml".to_string(), 0o644), ("tools".to_string(), 0o755)]);
    finish(&job, ended(0, "")).await;
    // Then the program runs there like a step: its document on its input, its settings
    // and its secret in the environment, the plugin's folder at hand.
    let job = poll().await.json();
    assert_eq!(job["command"], format!("OPSKILLS_BRIDGE_URL=\"$OPSKILLS_AGENT_SERVER\" OPSKILLS_PLUGIN_DIR='{there}' exec '{there}'/'tools' 'greet'"), "{job}");
    assert!(job["raw"].is_null() && job["last"] == true && job["run_id"].as_str().unwrap().starts_with(&format!("{run}-")) && job["run_id"] != json!(run), "{job}");
    let env: std::collections::BTreeMap<String, String> = job["env"].as_array().unwrap().iter().map(|p| (p[0].as_str().unwrap().to_string(), p[1].as_str().unwrap().to_string())).collect();
    assert_eq!((env["OPSKILLS_CONFIG_WHO"].as_str(), env["OPSKILLS_CONFIG_TOKEN"].as_str(), env["OPSKILLS_CONFIG_TIMES"].as_str(), env["OPSKILLS_RUN_ID"].as_str(), env["OPSKILLS_HOST_NAME"].as_str()), ("x", "t0ken-value-99", "1", run.as_str(), "OpSkills server"));
    // Nothing of the server's own machine goes along.
    assert!(!env.contains_key("PATH") && !env.contains_key("HOME") && !env.contains_key("OPSKILLS_PLUGIN_DIR") && !env.contains_key("CARGO_PKG_NAME"), "{env:?}");
    let doc: Value = serde_json::from_slice(&b64.decode(job["stdin"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!((doc["step"]["provides"].as_str(), doc["hosts"][0]["kind"].as_str(), doc["settings"]["WHO"].as_str()), (Some("greet"), Some("server"), Some("x")), "{doc}");
    let id = job["id"].as_str().unwrap();
    let lines = json!({"lines": [{"stream": "stdout", "line": "hello from ctl"}, {"stream": "stdout", "line": "the token is t0ken-value-99"}, {"stream": "stdout", "line": "::output greeting=hi-there"}]});
    assert_eq!(agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/output"), lines, Some(&auth)).await.json(), json!({"cancel": false}));
    finish(&job, json!({"end": "exited", "exit_code": 0, "error": null})).await;

    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{lines:#?}");
    for want in ["Acme tools: Greet someone (tools 1.0.0).", "Sending Acme tools 1.0.0 to ctl.", "Running on ctl.", "hello from ctl", "the token is ••••••", "Set output greeting.", "got hi-there"] {
        assert!(lines.iter().any(|l| l == want), "{want:?} not in {lines:#?}");
    }
    assert_eq!(done["steps"][0]["plugin"]["on"], json!(ctl));

    // The next run finds the plugin there and sends nothing.
    let run = start(&s, &c, &rb).await;
    let job = poll().await.json();
    finish(&job, ended(0, &there)).await;
    let job = poll().await.json();
    assert!(job["raw"].is_null() && job["command"].as_str().unwrap().contains("exec"), "{job}");
    finish(&job, json!({"end": "exited", "exit_code": 7, "error": null})).await;
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!((done["status"].as_str(), done["steps"][0]["exit_code"].as_i64()), (Some("failed"), Some(7)), "{lines:#?}");
    assert!(!lines.iter().any(|l| l.starts_with("Sending")), "{lines:#?}");

    // In the runbook's file the host goes by its name, and comes back as the same host.
    let file = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}/export"), None, Some(&c), false).await.body;
    assert!(file.contains("      step: greet\n      on: ctl\n"), "{file}");
    let r = call(&s.app, "POST", "/api/v1/runbooks/import?check=true", Some(json!({"files": [{"name": "elsewhere.yaml", "content": file}]})), Some(&c), true).await;
    assert!(r.status == StatusCode::OK && r.body.contains("\"unchanged\""), "{}", r.body);

    // What can't be: a host that isn't there, a host without the agent, an agent or a
    // machine the plugin can't run on.
    let with_on = |on: Value| {
        let mut step = greet(json!({"WHO": "x"}));
        step["plugin"]["on"] = on;
        json!({"name": format!("On {}", uuid::Uuid::now_v7()), "steps": [step]})
    };
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(with_on(json!("no-such-host"))), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("there is no host with id no-such-host in this workspace to run the plugin on"), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Listed", "type": "static", "hosts": [{"name": "listed-1", "hostname": "listed-1.internal"}]})), Some(&c), true).await;
    let listed = r.json()["hosts"][0]["id"].as_str().map(str::to_string).or_else(|| r.json()["hosts"][0]["host"]["id"].as_str().map(str::to_string)).unwrap_or_else(|| panic!("{}", r.body));
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(with_on(json!(listed))), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("listed-1 has no agent"), "{}", r.body);
    // The server itself is said by leaving the host out.
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(with_on(json!("local"))), Some(&c), true).await;
    assert!(r.status == StatusCode::CREATED && r.json()["steps"][0]["plugin"]["on"].is_null(), "{}", r.body);
    for (name, version, arch, want) in [("old", "0.32.0", arch, "The agent on old is version 0.32.0; running a plugin on a host needs 0.33.0 or later"), ("other", "0.33.0", "riscv64", "and other is linux-riscv64: it can't run there")] {
        let (id, _, _) = enroll_agent(&s, &c, name, version, arch).await;
        let rb = create(&s, &c, with_on(json!(id))).await;
        let run = start(&s, &c, &rb).await;
        let done = wait_finished(&s, &c, &run).await;
        let lines = log_lines(&s, &c, &run).await;
        assert!(done["status"] == "failed" && lines.iter().any(|l| l.contains(want)), "{want}: {lines:#?}");
    }
}
