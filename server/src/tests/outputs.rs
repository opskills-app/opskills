//! Step outputs: values a step hands to the steps after it.

use super::*;

fn step<'a>(run: &'a Value, name: &str) -> &'a Value {
    run["steps"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("no step {name} in {run}"))
}

#[tokio::test]
async fn a_step_hands_values_to_the_steps_after_it() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Release",
        "steps": [
            {"name": "Build the app", "run": "echo building; echo \"::output version=1.2.3\"; echo \"::output note=it's; echo pwned\"; echo done"},
            {"id": "sha", "name": "Find the commit", "run": "echo '::output value=abc123' >&2"},
            {"name": "Deploy", "run": "echo got {{ steps.build_the_app.outputs.version }} at {{ steps.sha.outputs.value }} [{{ steps.build_the_app.outputs.note }}]"},
            {"name": "Write it down", "copy": {"to": "release.txt", "content": "version={{ steps.build_the_app.outputs.version }}\n"}},
            {"name": "Read it back", "run": "cat release.txt"}
        ]
    }))
    .await;
    let got = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}"), None, Some(&c), false).await.json();
    assert_eq!(got["steps"][1]["id"], "sha");
    assert!(got["steps"][0].get("id").is_none(), "an id from the name isn't stored: {}", got["steps"][0]);

    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    // Each value arrives as one shell word, whatever it holds.
    assert!(lines.iter().any(|l| l == "got 1.2.3 at abc123 [it's; echo pwned]"), "{lines:?}");
    assert!(lines.iter().any(|l| l == "version=1.2.3"), "outputs work in copied files: {lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("::output")), "the marker lines aren't shown: {lines:?}");
    assert!(!lines.iter().any(|l| l == "pwned"), "{lines:?}");
    for want in ["building", "done", "Set output version.", "Set output note.", "Set output value."] {
        assert!(lines.iter().any(|l| l == want), "{want} in {lines:?}");
    }
    // The run keeps each step's id and what it set.
    let build = step(&done, "Build the app");
    assert_eq!(build["id"], "build_the_app");
    assert_eq!(build["outputs"], json!({"version": "1.2.3", "note": "it's; echo pwned"}));
    assert_eq!(step(&done, "Find the commit")["outputs"], json!({"value": "abc123"}), "stderr counts too");
    assert!(step(&done, "Deploy").get("outputs").is_none(), "{}", step(&done, "Deploy"));
}

#[tokio::test]
async fn references_to_step_outputs_are_checked_when_saving() {
    let s = server();
    let c = sign_in(&s).await;
    let a = json!({"name": "a", "run": "echo '::output x=1'"});
    let cases = [
        (json!([a, {"name": "b", "run": "echo {{ steps.c.outputs.x }}"}, {"name": "c", "run": "true"}]), "no earlier step has the id c"),
        (json!([{"name": "b", "run": "echo {{ steps.a.outputs.x }}"}, a]), "no step comes before this one"),
        (json!([a, {"name": "b", "run": "echo {{ steps.a.x }}"}]), "isn't a step output"),
        (json!([a, a, {"name": "b", "run": "echo {{ steps.a.outputs.x }}"}]), "more than one earlier step has the id a"),
        (json!([{"id": "one", "name": "a", "run": "true"}, {"id": "one", "name": "b", "run": "true"}]), "Two steps have the id one"),
        (json!([{"id": "Not Good", "name": "a", "run": "true"}]), "must be 1 to 40 lower case letters"),
        (json!([a, {"name": "b", "run": "echo {{ secrets.DB_PASSWORD }}"}]), "use the environment variable $DB_PASSWORD"),
        (json!([a, {"name": "b", "copy": {"to": "f", "content": "{{ steps.zzz.outputs.x }}"}}]), "no earlier step has the id zzz"),
    ];
    for (steps, why) in cases {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Bad", "steps": steps})), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{steps}: {}", r.body);
        assert!(r.json()["detail"].as_str().unwrap().contains(why), "{why} in {}", r.body);
    }
    // Two steps with the same name are fine as long as nothing reads their outputs,
    // and an id of its own tells them apart.
    create(&s, &c, json!({"name": "Same names", "steps": [a, a]})).await;
    create(&s, &c, json!({"name": "Told apart", "steps": [a, {"id": "second", "name": "a", "run": "echo '::output x=2'"}, {"name": "b", "run": "echo {{ steps.second.outputs.x }}"}]})).await;
    // A name with nothing to make an id from gets one from its place.
    let rb = create(&s, &c, json!({"name": "Symbols", "steps": [{"name": "***", "run": "echo '::output x=1'"}, {"name": "b", "run": "echo {{ steps.step_1.outputs.x }}"}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
}

#[tokio::test]
async fn a_step_does_not_run_when_an_output_it_reads_was_never_set() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Missing",
        "steps": [
            {"name": "build", "run": "echo no outputs here"},
            {"name": "deploy", "run": "echo deploying {{ steps.build.outputs.version }}", "retries": 2}
        ]
    }))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    let deploy = step(&done, "deploy");
    assert_eq!(deploy["status"], "failed");
    assert_eq!(deploy["attempts"], 1, "trying again can't help: {deploy}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == "The step build set no output version."), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("deploying")), "the command never ran: {lines:?}");
}

#[tokio::test]
async fn outputs_hide_secrets_in_the_record_but_not_from_later_steps() {
    let s = server();
    let c = sign_in(&s).await;
    add_secret(&s, &c, "DB_PASSWORD", "hunter2-xyz").await;
    let rb = create(&s, &c, json!({
        "name": "Secret outputs",
        "secrets": ["DB_PASSWORD"],
        "mask": ["token=\\S+"],
        "steps": [
            {"name": "a", "run": "echo \"::output pw=$DB_PASSWORD\"; echo \"::output mixed=id-$DB_PASSWORD-end\"; echo '::output auth=token=abc999'"},
            {"name": "b", "run": "[ {{ steps.a.outputs.pw }} = \"$DB_PASSWORD\" ] && echo same; [ {{ steps.a.outputs.auth }} = token=abc999 ] && echo whole"}
        ]
    }))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == "same") && lines.iter().any(|l| l == "whole"), "later steps get the real values: {lines:?}");
    let a = step(&done, "a");
    assert_eq!(a["outputs"]["pw"], crate::executor::MASK);
    assert_eq!(a["outputs"]["mixed"], format!("id-{}-end", crate::executor::MASK));
    assert_eq!(a["outputs"]["auth"], crate::executor::MASK, "the runbook's masking patterns apply to the line: {a}");
    assert!(!done.to_string().contains("hunter2") && !a["outputs"].to_string().contains("abc999"), "{done}");
    assert!(!lines.iter().any(|l| l.contains("hunter2") || l.contains("abc999")), "{lines:?}");
}

#[tokio::test]
async fn outputs_have_limits_and_only_the_last_attempt_counts() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Limits",
        "steps": [
            {"name": "many", "run": "i=0; while [ $i -lt 52 ]; do echo \"::output k$i=v$i\"; i=$((i+1)); done; echo \"::output k0=again\""},
            {"name": "big", "run": "echo \"::output huge=$(head -c 5000 /dev/zero | tr '\\0' x)\"; echo \"::output ok=$(head -c 4096 /dev/zero | tr '\\0' y)\""},
            {"name": "odd", "run": "echo '::output novalue'; echo '::output 1bad=x'; echo '::output  spaced = kept as is '; echo ' ::output indented=no'"},
            {"name": "flaky", "retries": 1, "run": "n=$(cat tries 2>/dev/null || echo 0); n=$((n+1)); echo $n > tries; if [ $n = 1 ]; then echo '::output first=1'; exit 1; fi; echo '::output second=2'"},
            {"name": "use", "run": "echo {{ steps.many.outputs.k0 }} {{ steps.flaky.outputs.second }}"}
        ]
    }))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    let many = step(&done, "many")["outputs"].as_object().unwrap();
    assert_eq!(many.len(), 50, "{many:?}");
    assert_eq!(many["k0"], "again", "setting an output again replaces it");
    assert!(many.contains_key("k49") && !many.contains_key("k50"));
    assert!(lines.iter().any(|l| l == "This step already set 50 outputs, so k50 isn't kept."), "{lines:?}");
    let big = step(&done, "big")["outputs"].as_object().unwrap();
    assert!(!big.contains_key("huge") && big["ok"].as_str().unwrap().len() == 4096, "{:?}", big.keys());
    assert!(lines.iter().any(|l| l == "The output huge is longer than 4 KB, so it isn't kept."), "{lines:?}");
    // Lines that only look like outputs stay in the output, with a hint.
    let odd = step(&done, "odd");
    assert_eq!(odd["outputs"], json!({"spaced": " kept as is "}), "{odd}");
    for shown in ["::output novalue", "::output 1bad=x", " ::output indented=no"] {
        assert!(lines.iter().any(|l| l == shown), "{shown} in {lines:?}");
    }
    assert_eq!(lines.iter().filter(|l| l.starts_with("That line isn't an output")).count(), 2, "{lines:?}");
    // The attempt that failed set `first`; only the one that counted is kept.
    assert_eq!(step(&done, "flaky")["outputs"], json!({"second": "2"}));
    assert!(lines.iter().any(|l| l == "again 2"), "{lines:?}");
}

#[tokio::test]
async fn outputs_survive_the_output_limit() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Chatty",
        "output_limit": {"lines": 10},
        "steps": [
            {"name": "chatty", "run": "i=0; while [ $i -lt 40 ]; do echo line $i; i=$((i+1)); done; echo '::output late=yes'"},
            {"name": "after", "run": "[ {{ steps.chatty.outputs.late }} = yes ] || exit 3"}
        ]
    }))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "an output set after the limit still counts: {done}");
    assert_eq!(step(&done, "chatty")["outputs"], json!({"late": "yes"}));
}

#[tokio::test]
async fn a_called_runbook_hands_its_outputs_to_the_call_step() {
    let s = server();
    let c = sign_in(&s).await;
    add_secret(&s, &c, "CHILD_KEY", "child-secret-77").await;
    let child = create(&s, &c, json!({
        "name": "Find the leader",
        "inputs": [{"name": "cluster", "type": "text", "required": true}],
        "secrets": ["CHILD_KEY"],
        "steps": [
            {"name": "look", "run": "echo ::output leader=db-1.{{ inputs.cluster }}; echo '::output port=5432'"},
            {"name": "again", "run": "echo '::output port=6432'; echo \"::output key=$CHILD_KEY\""}
        ]
    }))
    .await;
    let parent = create(&s, &c, json!({
        "name": "Fail over",
        "steps": [
            {"name": "prepare", "run": "echo '::output cluster=eu'"},
            {"id": "find", "name": "Find", "call": {"runbook": child, "inputs": {"cluster": "{{ steps.prepare.outputs.cluster }}"}}},
            {"name": "promote", "run": "echo promoting {{ steps.find.outputs.leader }}:{{ steps.find.outputs.port }}; [ {{ steps.find.outputs.key }} = child-secret-77 ] && echo has-key"}
        ]
    }))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &parent).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == "promoting db-1.eu:6432"), "a later step of the called run wins: {lines:?}");
    assert!(lines.iter().any(|l| l == "has-key"), "{lines:?}");
    let find = step(&done, "Find");
    assert_eq!(find["outputs"]["leader"], "db-1.eu");
    assert_eq!(find["outputs"]["key"], crate::executor::MASK, "the called run's secrets stay hidden in the caller's record: {find}");
    assert!(!find.to_string().contains("child-secret-77"), "{find}");
}

#[tokio::test]
async fn outputs_from_a_host_come_through_its_agent() {
    let s = server();
    let c = sign_in(&s).await;
    let (host, auth) = enroll(&s, &c, "web-1", json!(["web"])).await;
    let rb = create(&s, &c, json!({
        "name": "On a host",
        "targets": {"hosts": [host]},
        "steps": [
            {"name": "build", "run": "make"},
            {"name": "deploy", "run": "deploy {{ steps.build.outputs.version }}"}
        ]
    }))
    .await;
    let run = start(&s, &c, &rb).await;
    let job = agent_call(&s.app, "/api/v1/agent/poll", info(), Some(&auth)).await.json();
    let id = job["id"].as_str().unwrap().to_string();
    agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/output"), json!({"lines": [{"stream": "stdout", "line": "compiling"}, {"stream": "stdout", "line": "::output version=9.9"}]}), Some(&auth)).await;
    agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/finish"), json!({"end": "exited", "exit_code": 0}), Some(&auth)).await;
    // The next step's command arrives with the value filled in, quoted.
    let job = agent_call(&s.app, "/api/v1/agent/poll", info(), Some(&auth)).await.json();
    assert_eq!(job["command"], "deploy '9.9'", "{job}");
    let id = job["id"].as_str().unwrap().to_string();
    agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/finish"), json!({"end": "exited", "exit_code": 0}), Some(&auth)).await;
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(step(&done, "build")["outputs"], json!({"version": "9.9"}));
    let lines = log_lines(&s, &c, &run).await;
    assert!(lines.iter().any(|l| l == "compiling") && !lines.iter().any(|l| l.starts_with("::output")), "{lines:?}");
}
