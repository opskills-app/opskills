//! A limit on how long a whole run may take.

use super::*;

#[tokio::test]
async fn a_run_past_its_limit_is_stopped_and_fails() {
    let s = server();
    let c = sign_in(&s).await;
    for bad in [json!(0), json!("31d"), json!("soon")] {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Bad", "run_timeout_seconds": bad, "steps": [{"name": "a", "run": "true"}]})), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    let rb = create(&s, &c, json!({
        "name": "Hangs",
        "run_timeout_seconds": "2s",
        "steps": [
            {"name": "quick", "run": "echo started"},
            {"name": "hangs", "run": "echo waiting; sleep 30; echo never", "retries": 3},
            {"name": "after", "run": "echo never"}
        ]
    }))
    .await;
    let got = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}"), None, Some(&c), false).await.json();
    assert_eq!(got["run_timeout_seconds"], 2, "durations are stored in seconds");
    let started = Instant::now();
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert!(started.elapsed() < Duration::from_secs(12), "stopped at the limit, not after the step: {:?}", started.elapsed());
    // Failed, not cancelled: nobody cancelled it, and scripts that read statuses see a failure.
    assert_eq!(done["status"], "failed", "{done}");
    assert_eq!(done["error"], "The run took longer than its limit of 2 seconds.");
    assert_eq!(done["run_timeout_seconds"], 2);
    let statuses: Vec<&str> = done["steps"].as_array().unwrap().iter().map(|s| s["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, ["succeeded", "failed", "skipped"], "{done}");
    assert_eq!(done["steps"][1]["attempts"], 1, "a step stopped by the limit isn't tried again");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == "The run took longer than its limit of 2 seconds and was stopped."), "{lines:?}");
    assert!(!lines.iter().any(|l| l == "never" || l == "Run cancelled."), "{lines:?}");
}

#[tokio::test]
async fn the_limit_leaves_shorter_runs_alone_and_a_cancel_is_still_a_cancel() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "Fine", "run_timeout_seconds": 30, "steps": [{"name": "a", "run": "echo done"}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert!(done["error"].is_null());

    let rb = create(&s, &c, json!({"name": "Slow", "run_timeout_seconds": 30, "steps": [{"name": "a", "run": "sleep 20"}]})).await;
    let run = start(&s, &c, &rb).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = call(&s.app, "POST", &format!("/api/v1/runs/{run}/cancel"), None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!(done["status"], "cancelled", "{done}");
    assert!(done["error"].is_null());

    // Leaving the limit out of an update removes it.
    let r = call(&s.app, "PUT", &format!("/api/v1/runbooks/{rb}"), Some(json!({"name": "Slow", "steps": [{"name": "a", "run": "true"}]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.json().get("run_timeout_seconds").is_none(), "{}", r.body);
}

#[tokio::test]
async fn the_limit_ends_a_wait_for_approval_and_a_called_run() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "Waits", "run_timeout_seconds": 1, "steps": [{"name": "ok?", "approval": {"message": "Go?"}}, {"name": "after", "run": "echo never"}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    assert_eq!(done["error"], "The run took longer than its limit of 1 second.");
    assert_eq!(done["steps"][1]["status"], "skipped");

    let child = create(&s, &c, json!({"name": "Long child", "steps": [{"name": "a", "run": "sleep 30"}]})).await;
    let parent = create(&s, &c, json!({"name": "Parent", "run_timeout_seconds": 1, "steps": [{"name": "call", "call": {"runbook": child}}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &parent).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    let child_run = done["steps"][0]["child_run_id"].as_str().unwrap().to_string();
    let child_done = wait_finished(&s, &c, &child_run).await;
    assert_eq!(child_done["status"], "cancelled", "the called run is stopped with its caller: {child_done}");
}
