//! Approval steps: who may answer, how runs wait and go on, and what they record.

use super::*;

async fn run_json(s: &TestServer, c: &str, run: &str) -> Value {
    call(&s.app, "GET", &format!("/api/v1/runs/{run}"), None, Some(c), false).await.json()
}

/// Wait until the run waits for approval.
async fn wait_waiting(s: &TestServer, c: &str, run: &str) -> Value {
    let t0 = Instant::now();
    loop {
        let r = run_json(s, c, run).await;
        if r["status"] == "waiting" {
            return r;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "never waited: {r}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn answer(s: &TestServer, who: &str, run: &str, verb: &str, body: Value) -> Reply {
    call(&s.app, "POST", &format!("/api/v1/runs/{run}/{verb}"), Some(body), Some(who), true).await
}

fn approval_runbook(name: &str, approval: Value) -> Value {
    json!({
        "name": name,
        "inputs": [{"name": "version", "type": "text"}],
        "steps": [
            {"name": "Build", "run": "echo building {{ inputs.version }}"},
            {"name": "Approve", "approval": approval},
            {"name": "Deploy", "run": "echo deploying"},
        ]
    })
}

#[tokio::test]
async fn approval_steps_are_checked() {
    let s = server();
    let c = sign_in(&s).await;
    for (step, want) in [
        (json!({"name": "a", "run": "true", "approval": {}}), "must do one thing"),
        (json!({"name": "a", "approval": {}, "retries": 2}), "can't retry"),
        (json!({"name": "a", "approval": {"required": 0}}), "1 to 10 approvals"),
        (json!({"name": "a", "approval": {"timeout_seconds": "31d"}}), "1 minute to 30 days"),
        (json!({"name": "a", "approval": {"message": "{{ inputs.nope }}"}}), "nope"),
        (json!({"name": "a", "approval": {"who": "me"}}), "unknown field"),
    ] {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "x", "steps": [step]})), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{want}: {}", r.body);
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }
}

#[tokio::test]
async fn people_with_the_role_approve_and_the_run_goes_on() {
    let s = server();
    let c = sign_in(&s).await;
    let viewer = user_with_role(&s, &c, "vic", "viewer").await;
    let operator = user_with_role(&s, &c, "olga", "operator").await;
    let rb = create(&s, &c, approval_runbook("Deploy web", json!({"message": "Deploy {{ inputs.version }} to production.", "role": "operator"}))).await;
    let r = start_with(&s, &c, &rb, json!({"inputs": {"version": "1.2.3"}})).await;
    let run = r.json()["id"].as_str().unwrap().to_string();
    let waiting = wait_waiting(&s, &c, &run).await;
    let a = &waiting["approvals"][0];
    assert_eq!((a["message"].as_str(), a["step"].as_u64(), a["role"].as_str(), a["required"].as_u64()), (Some("Deploy 1.2.3 to production."), Some(1), Some("operator"), Some(1)), "{waiting}");
    assert_eq!(waiting["steps"][1]["status"], "waiting");
    assert_eq!(waiting["starter"], "admin");

    let r = answer(&s, &c, &run, "approve", json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(r.body.contains("someone else"), "the starter can't approve their own run: {}", r.body);
    let r = answer(&s, &viewer, &run, "approve", json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("Operators and up"), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/me/tokens", Some(json!({"name": "ci"})), Some(&operator), true).await;
    let token = r.json()["value"].as_str().unwrap().to_string();
    let r = bearer_call(&s.app, "POST", &format!("/api/v1/runs/{run}/approve"), Some(json!({})), &token).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("a person must"), "{}", r.body);

    let r = answer(&s, &operator, &run, "approve", json!({"comment": "Looks good"})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = answer(&s, &operator, &run, "approve", json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "only once: {}", r.body);
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let a = &done["approvals"][0];
    assert_eq!((a["outcome"].as_str(), a["decisions"][0]["user"].as_str(), a["decisions"][0]["comment"].as_str()), (Some("approved"), Some("olga"), Some("Looks good")));
    let lines = log_lines(&s, &c, &run).await;
    assert!(lines.iter().any(|l| l == "Approved by olga: Looks good") && lines.iter().any(|l| l == "deploying"), "{lines:?}");
    let audit = call(&s.app, "GET", "/api/v1/workspaces/default/audit", None, Some(&c), false).await.json();
    assert!(audit["events"].as_array().unwrap().iter().any(|e| e["action"] == "run.approve" && e["actor"] == "olga"), "{audit}");
}

#[tokio::test]
async fn it_takes_every_approval_and_one_rejection_stops_the_run() {
    let s = server();
    let c = sign_in(&s).await;
    let a1 = user_with_role(&s, &c, "ann", "editor").await;
    let a2 = user_with_role(&s, &c, "bob", "editor").await;
    let rb = create(&s, &c, approval_runbook("Two keys", json!({"role": "editor", "required": 2}))).await;

    let run = start_with(&s, &c, &rb, json!({"inputs": {"version": "1"}})).await.json()["id"].as_str().unwrap().to_string();
    wait_waiting(&s, &c, &run).await;
    assert_eq!(answer(&s, &a1, &run, "approve", json!({})).await.status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let r = run_json(&s, &c, &run).await;
    assert_eq!((r["status"].as_str(), r["approvals"][0]["decisions"].as_array().unwrap().len()), (Some("waiting"), 1), "one of two: {r}");
    assert_eq!(answer(&s, &a2, &run, "approve", json!({})).await.status, StatusCode::OK);
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");

    let run = start_with(&s, &c, &rb, json!({"inputs": {"version": "2"}})).await.json()["id"].as_str().unwrap().to_string();
    wait_waiting(&s, &c, &run).await;
    assert_eq!(answer(&s, &a1, &run, "reject", json!({"comment": "Not during the sale"})).await.status, StatusCode::OK);
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!(done["status"], "failed");
    assert_eq!((done["steps"][1]["status"].as_str(), done["steps"][2]["status"].as_str()), (Some("failed"), Some("skipped")), "{done}");
    assert_eq!(done["approvals"][0]["outcome"], "rejected");
    assert!(log_lines(&s, &c, &run).await.iter().any(|l| l == "Rejected by ann: Not during the sale"));

    // Named approvers, and the starter allowed.
    let named = create(&s, &c, approval_runbook("Named", json!({"users": ["bob", "admin"], "allow_starter": true}))).await;
    let run = start_with(&s, &c, &named, json!({"inputs": {"version": "3"}})).await.json()["id"].as_str().unwrap().to_string();
    wait_waiting(&s, &c, &run).await;
    let r = answer(&s, &a1, &run, "approve", json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "ann isn't listed: {}", r.body);
    assert_eq!(answer(&s, &c, &run, "approve", json!({})).await.status, StatusCode::OK, "the starter may when allowed");
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");
}

#[tokio::test]
async fn waiting_runs_free_their_slot_and_can_time_out_or_be_cancelled() {
    let s = server_with(|cfg| cfg.runs.max_concurrent = 1);
    let c = sign_in(&s).await;
    let op = user_with_role(&s, &c, "olga", "operator").await;
    let rb = create(&s, &c, approval_runbook("Gated", json!({}))).await;
    let gated = start_with(&s, &c, &rb, json!({"inputs": {"version": "1"}})).await.json()["id"].as_str().unwrap().to_string();
    wait_waiting(&s, &c, &gated).await;
    // With one slot, another run still goes while the first waits.
    let quick = create(&s, &c, json!({"name": "Quick", "steps": [{"name": "a", "run": "echo quick"}]})).await;
    let other = start(&s, &c, &quick).await;
    assert_eq!(wait_finished(&s, &c, &other).await["status"], "succeeded");
    assert_eq!(answer(&s, &op, &gated, "approve", json!({})).await.status, StatusCode::OK);
    assert_eq!(wait_finished(&s, &c, &gated).await["status"], "succeeded");

    // Cancel while waiting.
    let run = start_with(&s, &c, &rb, json!({"inputs": {"version": "2"}})).await.json()["id"].as_str().unwrap().to_string();
    wait_waiting(&s, &c, &run).await;
    call(&s.app, "POST", &format!("/api/v1/runs/{run}/cancel"), None, Some(&c), true).await;
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!((done["status"].as_str(), done["approvals"][0]["outcome"].as_str()), (Some("cancelled"), Some("cancelled")), "{done}");
    let r = answer(&s, &op, &run, "approve", json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // A timeout, saved past the editor's minimum to keep the test short.
    let mut rb2 = s.state.store.runbook(&rb).unwrap().unwrap();
    rb2.id = "short-wait".into();
    rb2.slug = "short-wait".into();
    rb2.steps[1].approval.as_mut().unwrap().timeout_seconds = Some(1);
    s.state.store.save_runbooks(&[rb2]).unwrap().unwrap();
    let run = start_with(&s, &c, "short-wait", json!({"inputs": {"version": "3"}})).await.json()["id"].as_str().unwrap().to_string();
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!((done["status"].as_str(), done["approvals"][0]["outcome"].as_str()), (Some("failed"), Some("timed_out")), "{done}");
    assert!(log_lines(&s, &c, &run).await.iter().any(|l| l == "Not approved within 1 second (0 of 1 approvals)."));
}

#[tokio::test]
async fn hosts_share_one_approval() {
    let s = server();
    let c = sign_in(&s).await;
    for n in ["h1", "h2"] {
        enroll(&s, &c, n, json!(["fleet"])).await;
    }
    let op = user_with_role(&s, &c, "olga", "operator").await;
    let rb = create(&s, &c, json!({"name": "Fleet", "targets": {"tags": ["fleet"]}, "rollout": {"mode": "parallel"}, "steps": [{"name": "Go?", "approval": {}}]})).await;
    let run = start(&s, &c, &rb).await;
    wait_waiting(&s, &c, &run).await;
    let t0 = Instant::now();
    while run_json(&s, &c, &run).await["steps"].as_array().unwrap().iter().any(|st| st["status"] != "waiting") {
        assert!(t0.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let r = run_json(&s, &c, &run).await;
    assert_eq!(r["approvals"].as_array().unwrap().len(), 1, "asked once: {r}");
    assert_eq!(answer(&s, &op, &run, "approve", json!({})).await.status, StatusCode::OK);
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert!(done["steps"].as_array().unwrap().iter().all(|st| st["status"] == "succeeded"));
}

#[tokio::test]
async fn waiting_runs_notify_with_the_message() {
    use std::sync::{Arc, Mutex};
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let s2 = seen.clone();
    let app = Router::new().fallback(move |headers: axum::http::HeaderMap, body: String| {
        let seen = s2.clone();
        async move {
            let event = headers.get("x-opskills-event").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            seen.lock().unwrap().push((event, serde_json::from_str(&body).unwrap_or(Value::Null)));
            StatusCode::OK
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let s = server();
    let c = sign_in(&s).await;
    let mut body = approval_runbook("Deploy web", json!({"message": "Ship {{ inputs.version }}?"}));
    body["notifications"] = json!([{"on": ["waiting"], "webhook": format!("http://{addr}/hook")}]);
    let rb = create(&s, &c, body).await;
    let run = start_with(&s, &c, &rb, json!({"inputs": {"version": "9.9"}})).await.json()["id"].as_str().unwrap().to_string();
    wait_waiting(&s, &c, &run).await;
    let t0 = Instant::now();
    while seen.lock().unwrap().is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(10), "no notification");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let (event, json) = seen.lock().unwrap()[0].clone();
    assert_eq!(event, "waiting");
    let text = json["text"].as_str().unwrap_or("");
    assert!(text.starts_with("Deploy web is waiting for approval: run #") && text.contains("step \"Approve\"") && text.contains("Ship 9.9?"), "{text}");
    call(&s.app, "POST", &format!("/api/v1/runs/{run}/cancel"), None, Some(&c), true).await;
}
