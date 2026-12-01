//! Conditions on steps, steps that end a run, outputs captured from what a command
//! prints, and values shared between a run's hosts.

use super::*;

fn step<'a>(run: &'a Value, name: &str) -> &'a Value {
    run["steps"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("no step {name} in {run}"))
}

fn on<'a>(run: &'a Value, host: &str, name: &str) -> &'a Value {
    run["steps"].as_array().unwrap().iter().find(|s| s["name"] == name && s["host_name"] == host).unwrap_or_else(|| panic!("no step {name} on {host} in {run}"))
}

async fn run_with(s: &TestServer, c: &str, rb: &str, inputs: Value) -> Value {
    let r = start_with(s, c, rb, json!({"inputs": inputs})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    wait_finished(s, c, r.json()["id"].as_str().unwrap()).await
}

/// Take the waiting step on a host's agent, print `lines` and finish it with `code`.
async fn play(s: &TestServer, auth: &str, lines: &[&str], code: i32) -> Value {
    let job = agent_call(&s.app, "/api/v1/agent/poll", info(), Some(auth)).await;
    assert_eq!(job.status, StatusCode::OK, "{}", job.body);
    let job = job.json();
    let id = job["id"].as_str().unwrap().to_string();
    let lines: Vec<Value> = lines.iter().map(|l| json!({"stream": "stdout", "line": l})).collect();
    agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/output"), json!({"lines": lines}), Some(auth)).await;
    agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/finish"), json!({"end": "exited", "exit_code": code}), Some(auth)).await;
    job
}

#[tokio::test]
async fn a_step_runs_only_when_its_conditions_hold() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Deploy",
        "inputs": [{"name": "env", "type": "choice", "choices": ["staging", "prod"], "default": "staging"}, {"name": "replicas", "type": "number", "default": "3"}],
        "steps": [
            {"id": "notify", "name": "Tell the on-call", "run": "echo paging", "when": [{"value": "{{ inputs.env }}", "op": "equals", "to": "prod"}]},
            {"name": "Deploy", "run": "echo deploying to {{ inputs.env }}"},
            {"name": "Scale out", "run": "echo scaling", "when": [{"value": "{{ inputs.replicas }}", "op": "greater_than", "to": "2"}, {"value": "{{ inputs.env }}", "op": "matches", "to": "^(staging|prod)$"}]},
            {"name": "Small fleet", "run": "echo small", "when": [{"value": "{{ inputs.replicas }}", "op": "less_than", "to": "2"}]},
            {"name": "Nobody was told", "run": "echo quiet", "when": [{"value": "{{ steps.notify.status }}", "op": "equals", "to": "skipped"}]},
            {"name": "Never set", "run": "echo no page id", "when": [{"value": "{{ steps.notify.outputs.page_id }}", "op": "empty"}]},
            {"name": "Was set", "run": "echo page", "when": [{"value": "{{ steps.notify.outputs.page_id }}", "op": "not_empty"}]}
        ]
    }))
    .await;
    let got = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}"), None, Some(&c), false).await.json();
    assert_eq!(got["steps"][0]["when"], json!([{"value": "{{ inputs.env }}", "op": "equals", "to": "prod"}]));
    assert_eq!(got["steps"][5]["when"], json!([{"value": "{{ steps.notify.outputs.page_id }}", "op": "empty"}]), "empty compares with nothing");
    assert!(got["steps"][1].get("when").is_none(), "{}", got["steps"][1]);

    let done = run_with(&s, &c, &rb, json!({})).await;
    assert_eq!(done["status"], "succeeded", "a skipped step fails nothing: {done}");
    let states: Vec<(&str, &str)> = done["steps"].as_array().unwrap().iter().map(|st| (st["name"].as_str().unwrap(), st["status"].as_str().unwrap())).collect();
    assert_eq!(
        states,
        [("Tell the on-call", "skipped"), ("Deploy", "succeeded"), ("Scale out", "succeeded"), ("Small fleet", "skipped"), ("Nobody was told", "succeeded"), ("Never set", "succeeded"), ("Was set", "skipped")]
    );
    assert_eq!(step(&done, "Tell the on-call")["message"], "Skipped: this step runs only when {{ inputs.env }} is prod; it is staging.");
    assert_eq!(step(&done, "Small fleet")["message"], "Skipped: this step runs only when {{ inputs.replicas }} is less than 2; it is 3.");
    assert_eq!(step(&done, "Was set")["message"], "Skipped: this step runs only when {{ steps.notify.outputs.page_id }} is not empty; it is empty.");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == "Skipped: this step runs only when {{ inputs.env }} is prod; it is staging."), "{lines:?}");
    assert!(!lines.iter().any(|l| l == "paging" || l == "small" || l == "page"), "{lines:?}");
    for want in ["deploying to staging", "scaling", "quiet", "no page id"] {
        assert!(lines.iter().any(|l| l == want), "{want} in {lines:?}");
    }

    let prod = run_with(&s, &c, &rb, json!({"env": "prod", "replicas": "1"})).await;
    assert_eq!(step(&prod, "Tell the on-call")["status"], "succeeded");
    assert_eq!(step(&prod, "Scale out")["status"], "skipped");
    assert_eq!(step(&prod, "Small fleet")["status"], "succeeded");
    assert_eq!(step(&prod, "Nobody was told")["status"], "skipped");
}

#[tokio::test]
async fn a_step_can_react_to_how_an_earlier_one_ended() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Deploy or roll back",
        "inputs": [{"name": "code", "default": "0"}],
        "steps": [
            {"id": "deploy", "name": "Deploy", "run": "exit {{ inputs.code }}", "continue_on_error": true},
            {"name": "Roll back", "run": "echo rolling back", "when": [{"value": "{{ steps.deploy.status }}", "op": "equals", "to": "failed"}]},
            {"name": "Announce", "run": "echo released; echo status={{ steps.deploy.status }}", "when": [{"value": "{{ steps.deploy.status }}", "op": "equals", "to": "succeeded"}]}
        ]
    }))
    .await;
    let good = run_with(&s, &c, &rb, json!({})).await;
    assert_eq!((step(&good, "Roll back")["status"].as_str(), step(&good, "Announce")["status"].as_str()), (Some("skipped"), Some("succeeded")), "{good}");
    assert!(log_lines(&s, &c, good["id"].as_str().unwrap()).await.iter().any(|l| l == "status=succeeded"), "the status works in a command too");
    let bad = run_with(&s, &c, &rb, json!({"code": "3"})).await;
    assert_eq!((step(&bad, "Roll back")["status"].as_str(), step(&bad, "Announce")["status"].as_str()), (Some("succeeded"), Some("skipped")), "{bad}");
    assert_eq!(bad["status"], "succeeded", "the failed step continues on error: {bad}");
}

#[tokio::test]
async fn a_condition_that_cannot_be_checked_fails_the_step() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Numbers",
        "inputs": [{"name": "count", "default": "many"}],
        "steps": [
            {"name": "Count", "run": "echo counting", "when": [{"value": "{{ inputs.count }}", "op": "greater_than", "to": "2"}]},
            {"name": "After", "run": "echo after"}
        ]
    }))
    .await;
    let done = run_with(&s, &c, &rb, json!({})).await;
    assert_eq!(done["status"], "failed", "{done}");
    assert_eq!(step(&done, "Count")["status"], "failed");
    assert_eq!(step(&done, "After")["status"], "skipped");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l.contains("couldn't be checked") && l.contains("\"many\" is not a number")), "{lines:?}");
    assert!(!lines.iter().any(|l| l == "counting"), "{lines:?}");
}

#[tokio::test]
async fn conditions_ends_and_captures_are_checked_when_saving() {
    let s = server();
    let c = sign_in(&s).await;
    let cases = [
        (json!([{"name": "a", "run": "true", "when": [{"value": "{{ inputs.nope }}", "op": "equals", "to": "x"}]}]), "{{ inputs.nope }} is not a known value"),
        (json!([{"name": "a", "run": "true", "when": [{"value": "{{ steps.b.status }}", "op": "equals", "to": "failed"}]}, {"name": "b", "run": "true"}]), "no step comes before this one"),
        (json!([{"name": "a", "run": "true", "when": [{"op": "equals", "to": "x"}]}]), "needs a value to compare"),
        (json!([{"name": "a", "run": "true", "when": [{"value": "x", "op": "matches", "to": "("}]}]), "is not a regular expression"),
        (json!([{"name": "a", "run": "true", "when": [{"value": "x", "op": "sounds_like", "to": "y"}]}]), "unknown variant"),
        (json!([{"name": "a", "run": "true", "when": [{"runbook": "Not A Slug", "op": "equals", "to": "running"}]}]), "goes by its slug"),
        (json!([{"name": "a", "run": "true", "when": [{"runbook": "backup", "op": "equals", "to": "done"}]}]), "one of: running, succeeded, failed, cancelled, never"),
        (json!([{"name": "a", "run": "true", "end": {}}]), "must do one thing"),
        (json!([{"name": "a", "end": {"status": "cancelled"}}]), "unknown variant"),
        (json!([{"name": "a", "end": {"message": "{{ inputs.nope }}"}}]), "not a known value"),
        (json!([{"name": "a", "end": {}, "retries": 2}]), "ends the run, so it can't retry"),
        (json!([{"name": "a", "end": {}, "capture": [{"name": "x", "regex": "a"}]}]), "only a step that runs a command can capture"),
        (json!([{"name": "a", "run": "true", "capture": [{"name": "x"}]}]), "needs a pattern (regex) or a place in JSON output (json)"),
        (json!([{"name": "a", "run": "true", "capture": [{"name": "x", "regex": "("}]}]), "the capture x"),
        (json!([{"name": "a", "run": "true", "capture": [{"name": "x", "regex": "a"}, {"name": "x", "json": "a"}]}]), "captures x twice"),
        (json!([{"name": "a", "run": "true", "capture": [{"name": "my-value", "regex": "a", "shared": true}]}]), "needs a name of up to 64 letters, digits or underscores"),
        (json!([{"name": "a", "run": "echo {{ shared.9lives }}"}]), "a shared value's name starts with a letter"),
        (json!([{"name": "a", "run": "echo {{ steps.a.state }}"}]), "isn't a step output"),
    ];
    for (steps, want) in cases {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "x", "steps": steps})), Some(&c), true).await;
        assert!(matches!(r.status, StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY), "{want}: {} {}", r.status, r.body);
        assert!(r.body.contains(want), "wanted {want:?} in {}", r.body);
    }
    // Shared values and statuses are fine in every kind of step that takes references.
    let ok = call(
        &s.app,
        "POST",
        "/api/v1/runbooks",
        Some(json!({"name": "ok", "steps": [
            {"id": "a", "name": "a", "run": "echo {{ shared.version }}"},
            {"name": "b", "copy": {"to": "f", "content": "{{ shared.version }} {{ steps.a.status }}"}},
            {"name": "c", "http": {"url": "https://lb.acme.example/{{ shared.version }}"}},
            {"name": "d", "end": {"status": "failed", "message": "At {{ shared.version }}", "scope": "run"}, "when": [{"runbook": "nightly-backup", "op": "not_equals", "to": "succeeded"}]}
        ]})),
        Some(&c),
        true,
    )
    .await;
    assert_eq!(ok.status, StatusCode::CREATED, "{}", ok.body);
}

#[tokio::test]
async fn a_step_can_end_a_hosts_steps_early() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Upgrade",
        "inputs": [{"name": "want", "default": "2.0"}, {"name": "secret_note", "type": "secret"}],
        "steps": [
            {"id": "check", "name": "Installed version", "run": "echo '::output version=2.0'"},
            {"name": "Already there", "end": {"message": "Already at {{ inputs.want }} ({{ inputs.secret_note }})."}, "when": [{"value": "{{ steps.check.outputs.version }}", "op": "equals", "to": "{{ inputs.want }}"}]},
            {"name": "Too old to upgrade", "end": {"status": "failed", "message": "{{ steps.check.outputs.version }} can't go straight to {{ inputs.want }}."}, "when": [{"value": "{{ inputs.want }}", "op": "equals", "to": "9.0"}]},
            {"name": "Upgrade", "run": "echo upgrading"}
        ]
    }))
    .await;
    let same = run_with(&s, &c, &rb, json!({"secret_note": "hunter2-hunter2"})).await;
    assert_eq!(same["status"], "succeeded", "{same}");
    let ended = step(&same, "Already there");
    assert_eq!((ended["status"].as_str(), ended["message"].as_str()), (Some("succeeded"), Some("Already at 2.0 (••••••).")), "secrets are hidden: {ended}");
    assert!(ended["exit_code"].is_null(), "{ended}");
    assert_eq!(step(&same, "Too old to upgrade")["status"], "skipped");
    assert_eq!(step(&same, "Upgrade")["status"], "skipped");
    assert!(same.get("ended").is_none(), "only this host ended: {same}");
    let lines = log_lines(&s, &c, same["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == "Already at 2.0 (••••••)."), "{lines:?}");
    assert!(lines.iter().any(|l| l == "OpSkills server ends here as succeeded; its remaining steps are skipped."), "{lines:?}");
    assert!(!lines.iter().any(|l| l == "upgrading"), "{lines:?}");

    let old = run_with(&s, &c, &rb, json!({"want": "9.0", "secret_note": "x"})).await;
    assert_eq!(old["status"], "failed", "{old}");
    assert_eq!(step(&old, "Already there")["status"], "skipped");
    let failed = step(&old, "Too old to upgrade");
    assert_eq!((failed["status"].as_str(), failed["message"].as_str()), (Some("failed"), Some("2.0 can't go straight to 9.0.")), "{failed}");
    assert_eq!(step(&old, "Upgrade")["status"], "skipped");

    let goes_on = run_with(&s, &c, &rb, json!({"want": "3.0", "secret_note": "x"})).await;
    assert_eq!(goes_on["status"], "succeeded");
    assert_eq!(step(&goes_on, "Upgrade")["status"], "succeeded");
}

#[tokio::test]
async fn a_step_can_end_the_whole_run() {
    let s = server();
    let c = sign_in(&s).await;
    for name in ["web-1", "web-2", "web-3"] {
        enroll(&s, &c, name, json!(["web"])).await;
    }
    for (status, run_status) in [("succeeded", "succeeded"), ("failed", "failed")] {
        let rb = create(&s, &c, json!({
            "name": format!("Stop when frozen ({status})"),
            "targets": {"tags": ["web"]},
            "rollout": {"mode": "sequential", "on_host_failure": "continue"},
            "steps": [
                {"name": "First", "end": {"message": "No reason to stop here.", "scope": "host"}, "when": [{"value": "{{ host.name }}", "op": "equals", "to": "web-1"}]},
                {"name": "Frozen", "end": {"status": status, "message": "Deploys are frozen, says {{ host.name }}.", "scope": "run"}, "when": [{"value": "{{ host.name }}", "op": "equals", "to": "web-2"}]},
                {"name": "Deploy", "run": "deploy"}
            ]
        }))
        .await;
        let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
        assert_eq!(done["status"], run_status, "{done}");
        assert_eq!(done["ended"], json!({"step": "Frozen", "host": "web-2", "status": status, "message": "Deploys are frozen, says web-2."}));
        // web-1 ended for itself, web-2 ended the run, web-3 never started.
        assert_eq!(on(&done, "web-1", "First")["status"], "succeeded");
        assert_eq!(on(&done, "web-1", "Deploy")["status"], "skipped");
        assert_eq!(on(&done, "web-2", "First")["status"], "skipped");
        assert_eq!(on(&done, "web-2", "Frozen")["status"], status);
        for st in ["First", "Frozen", "Deploy"] {
            assert_eq!(on(&done, "web-3", st)["status"], "skipped", "{st}");
        }
        let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
        assert!(lines.iter().any(|l| l == &format!("The run ends here as {status}; steps already going finish, and nothing more starts.")), "{lines:?}");
    }
}

#[tokio::test]
async fn a_command_step_captures_outputs_from_what_it_prints() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Capture",
        "inputs": [{"name": "token", "type": "secret"}],
        "steps": [
            {"id": "v", "name": "Which nginx", "run": "echo 'nginx version: nginx/1.27.3' >&2; echo 'built by gcc 14'", "capture": [
                {"name": "version", "regex": "nginx/(\\d+\\.\\d+\\.\\d+)"},
                {"name": "compiler", "regex": "(?m)^built by .*$"},
                {"name": "missing", "regex": "openssl/(\\S+)"}
            ]},
            {"id": "api", "name": "Ask the API", "run": "echo 'careful' >&2; echo '{\"items\": [{\"id\": 7, \"token\": \"{{ inputs.token }}\"}], \"total\": 1}'", "capture": [
                {"name": "first", "json": "items.0.id"},
                {"name": "token", "json": "items.0.token"},
                {"name": "pages", "json": "paging.pages"},
                {"name": "total", "json": "total", "shared": true}
            ]},
            {"id": "plain", "name": "Not JSON", "run": "echo hello", "capture": [{"name": "x", "json": "a"}], "continue_on_error": true},
            {"name": "Use them", "run": "echo v={{ steps.v.outputs.version }} c={{ steps.v.outputs.compiler }} first={{ steps.api.outputs.first }} total={{ shared.total }}"},
            {"name": "Was there openssl", "run": "echo no openssl", "when": [{"value": "{{ steps.v.outputs.missing }}", "op": "empty"}]}
        ]
    }))
    .await;
    let done = run_with(&s, &c, &rb, json!({"token": "tok-12345678"})).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(step(&done, "Which nginx")["outputs"], json!({"version": "1.27.3", "compiler": "built by gcc 14"}));
    assert_eq!(step(&done, "Ask the API")["outputs"], json!({"first": "7", "token": "••••••"}), "a captured secret is hidden in the record");
    assert_eq!(done["shared"], json!({"total": "1"}));
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    for want in [
        "v=1.27.3 c=built by gcc 14 first=7 total=1",
        "no openssl",
        "Nothing captured for missing: the pattern matched nothing in the step's output.",
        "Nothing captured for pages: the JSON has no paging.pages.",
        "Nothing captured for x: the step's standard output is not JSON.",
        "Set output version.",
        "Shared total with every host of the run.",
    ] {
        assert!(lines.iter().any(|l| l == want), "{want} in {lines:?}");
    }
}

#[tokio::test]
async fn a_value_shared_by_one_host_is_read_by_the_next() {
    let s = server();
    let c = sign_in(&s).await;
    let (_, one) = enroll(&s, &c, "web-1", json!(["web"])).await;
    let (_, two) = enroll(&s, &c, "web-2", json!(["web"])).await;
    let rb = create(&s, &c, json!({
        "name": "Build once",
        "targets": {"tags": ["web"]},
        "rollout": {"mode": "sequential"},
        "steps": [
            {"name": "Build", "run": "make", "when": [{"value": "{{ shared.artifact }}", "op": "empty"}]},
            {"name": "Install", "run": "install {{ shared.artifact }}"}
        ]
    }))
    .await;
    let run = start(&s, &c, &rb).await;
    // The first host builds and shares where the artifact is.
    assert_eq!(play(&s, &one, &["compiling", "::share artifact=https://files.acme.example/app-2.0.tgz", "::share bad-name=x"], 0).await["command"], "make");
    assert_eq!(play(&s, &one, &[], 0).await["command"], "install 'https://files.acme.example/app-2.0.tgz'");
    // The second skips the build and installs the same artifact.
    assert_eq!(play(&s, &two, &[], 0).await["command"], "install 'https://files.acme.example/app-2.0.tgz'");
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(done["shared"], json!({"artifact": "https://files.acme.example/app-2.0.tgz"}));
    assert_eq!(on(&done, "web-1", "Build")["status"], "succeeded");
    assert_eq!(on(&done, "web-2", "Build")["status"], "skipped");
    let lines = log_lines(&s, &c, &run).await;
    assert!(lines.iter().any(|l| l == "Shared artifact with every host of the run."), "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("::share artifact")), "the marker line isn't shown: {lines:?}");
    assert!(lines.iter().any(|l| l == "::share bad-name=x") && lines.iter().any(|l| l.starts_with("That line isn't a shared value")), "{lines:?}");
}

#[tokio::test]
async fn a_step_does_not_run_when_a_shared_value_it_reads_was_never_set() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "Too early", "steps": [{"name": "Read", "run": "echo {{ shared.version }}"}, {"name": "After", "run": "echo after"}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    assert_eq!(step(&done, "Read")["status"], "failed");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l.contains("No step has shared a value named version yet.")), "{lines:?}");

    // Set on the same host, it is there for the next step, and the last one set wins.
    let rb = create(&s, &c, json!({"name": "In order", "steps": [
        {"name": "Set", "run": "echo '::share version=1.0'; echo '::share version=1.1'"},
        {"name": "Read", "run": "echo at {{ shared.version }}"}
    ]}))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert!(log_lines(&s, &c, done["id"].as_str().unwrap()).await.iter().any(|l| l == "at 1.1"));
    assert_eq!(done["shared"], json!({"version": "1.1"}));
}

#[tokio::test]
async fn a_condition_can_ask_about_another_runbook() {
    let s = server();
    let c = sign_in(&s).await;
    let backup = create(&s, &c, json!({"name": "Nightly backup", "inputs": [{"name": "code", "default": "0"}], "steps": [{"name": "Back up", "run": "exit {{ inputs.code }}"}]})).await;
    let rb = create(&s, &c, json!({
        "name": "Migrate",
        "steps": [
            {"name": "No backup yet", "run": "echo never", "when": [{"runbook": "nightly-backup", "op": "equals", "to": "never"}]},
            {"name": "Stop without a good backup", "end": {"status": "failed", "message": "The last backup didn't succeed."}, "when": [{"runbook": "nightly-backup", "op": "not_equals", "to": "succeeded"}]},
            {"name": "Migrate", "run": "echo migrating"}
        ]
    }))
    .await;
    let never = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!((step(&never, "No backup yet")["status"].as_str(), never["status"].as_str()), (Some("succeeded"), Some("failed")), "{never}");

    assert_eq!(run_with(&s, &c, &backup, json!({})).await["status"], "succeeded");
    let good = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(good["status"], "succeeded", "{good}");
    assert_eq!(step(&good, "No backup yet")["message"], "Skipped: this step runs only when the state of the runbook nightly-backup is never; it is succeeded.");
    assert_eq!(step(&good, "Migrate")["status"], "succeeded");

    assert_eq!(run_with(&s, &c, &backup, json!({"code": "1"})).await["status"], "failed");
    let bad = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(bad["status"], "failed", "{bad}");
    assert_eq!(step(&bad, "Migrate")["status"], "skipped");

    // A slug that names nothing fails the step instead of quietly never matching.
    let typo = create(&s, &c, json!({"name": "Typo", "steps": [{"name": "Check", "run": "true", "when": [{"runbook": "nightly-bakup", "op": "equals", "to": "succeeded"}]}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &typo).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    assert!(log_lines(&s, &c, done["id"].as_str().unwrap()).await.iter().any(|l| l.contains("this workspace has no runbook with the slug nightly-bakup")));
}
