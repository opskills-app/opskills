//! Turning a runbook off, and running one at a time.

use super::*;

async fn hook(app: &Router, token: &str, body: &str) -> Reply {
    let req = Request::builder().method("POST").uri(format!("/api/v1/hooks/{token}")).header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Reply { status, cookie: None, body: String::from_utf8_lossy(&bytes).into() }
}

#[tokio::test]
async fn a_runbook_that_is_off_starts_nothing() {
    let s = server();
    let c = sign_in(&s).await;
    let st = s.state.clone();
    let body = |enabled: bool, schedules: Value| json!({"name": "Deploy", "enabled": enabled, "schedules": schedules, "steps": [{"name": "a", "run": "echo deployed"}]});
    let rb = create(&s, &c, body(true, json!([{"name": "m", "cron": "* * * * *"}]))).await;
    let got = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}"), None, Some(&c), false).await.json();
    assert_eq!(got["enabled"], true, "on unless said otherwise");
    let schedules = got["schedules"].clone();
    let token = call(&s.app, "POST", &format!("/api/v1/runbooks/{rb}/webhooks"), Some(json!({"name": "CI"})), Some(&c), true).await.json()["token"].as_str().unwrap().to_string();
    let caller = create(&s, &c, json!({"name": "Caller", "steps": [{"name": "Call it", "call": {"runbook": rb}}]})).await;

    let off = call(&s.app, "PUT", &format!("/api/v1/runbooks/{rb}"), Some(body(false, schedules.clone())), Some(&c), true).await;
    assert_eq!((off.status, off.json()["enabled"].as_bool()), (StatusCode::OK, Some(false)), "{}", off.body);

    // A script from before this setting replaces the runbook without the field: it stays off.
    let old_script = call(&s.app, "PUT", &format!("/api/v1/runbooks/{rb}"), Some(json!({"name": "Deploy", "schedules": schedules, "steps": [{"name": "a", "run": "echo deployed"}]})), Some(&c), true).await;
    assert_eq!((old_script.status, old_script.json()["enabled"].as_bool()), (StatusCode::OK, Some(false)), "{}", old_script.body);

    let by_hand = start_with(&s, &c, &rb, json!({})).await;
    assert_eq!(by_hand.status, StatusCode::CONFLICT);
    assert!(by_hand.json()["detail"].as_str().unwrap().contains("turned off"), "{}", by_hand.body);
    assert_eq!(hook(&s.app, &token, "{}").await.status, StatusCode::CONFLICT, "a webhook call");
    let later = crate::model::now_ms() + 3_600_000;
    assert!(crate::schedule::tick(&st, later - 86_400_000, later).is_empty(), "its schedule");
    let status = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}/schedules"), None, Some(&c), false).await.json();
    assert!(status[0]["last_error"].is_null(), "being off isn't an error: {status}");
    let called = start(&s, &c, &caller).await;
    let run = wait_finished(&s, &c, &called).await;
    assert_eq!(run["status"], "failed", "a call from another runbook: {run}");
    assert!(log_lines(&s, &c, &called).await.iter().any(|l| l.contains("turned off")), "the caller says why");

    // On again: it runs, and its schedule waits for its next time.
    assert_eq!(call(&s.app, "PUT", &format!("/api/v1/runbooks/{rb}"), Some(body(true, schedules)), Some(&c), true).await.status, StatusCode::OK);
    let on_again = crate::model::now_ms();
    let run = start(&s, &c, &rb).await;
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");
    assert!(crate::schedule::tick(&st, on_again - 86_400_000, on_again).is_empty(), "no run for the time it was off");
    assert_eq!(crate::schedule::tick(&st, on_again - 86_400_000, on_again + 60_000).len(), 1);

    let audit = call(&s.app, "GET", "/api/v1/audit?action=runbook.update", None, Some(&c), false).await.json();
    let notes: Vec<&str> = audit["events"].as_array().unwrap().iter().filter_map(|e| e["detail"].as_str()).collect();
    assert!(notes.contains(&"turned off") && notes.contains(&"turned on"), "{notes:?}");
}

#[tokio::test]
async fn a_runbook_can_run_one_at_a_time() {
    let s = server();
    let c = sign_in(&s).await;
    let st = s.state.clone();
    let rb = create(&s, &c, json!({"name": "Backup", "one_at_a_time": true, "schedules": [{"name": "m", "cron": "* * * * *"}], "steps": [{"name": "a", "run": "sleep 2"}]})).await;
    assert_eq!(call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}"), None, Some(&c), false).await.json()["one_at_a_time"], true);

    let first = start(&s, &c, &rb).await;
    let second = start_with(&s, &c, &rb, json!({})).await;
    assert_eq!(second.status, StatusCode::CONFLICT, "{}", second.body);
    let why = second.json()["detail"].as_str().unwrap().to_string();
    assert!(why.contains("still going") && why.contains(&first[first.len() - 6..]), "{why}");
    // Its schedule comes due while the run is going: no second run, and the reason is kept.
    let due = crate::model::now_ms() + 60_000;
    assert!(crate::schedule::tick(&st, due - 3_600_000, due).is_empty());
    let status = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}/schedules"), None, Some(&c), false).await.json();
    assert!(status[0]["last_error"].as_str().unwrap().contains("still going"), "{status}");

    assert_eq!(wait_finished(&s, &c, &first).await["status"], "succeeded");
    let third = start(&s, &c, &rb).await;
    assert_eq!(wait_finished(&s, &c, &third).await["status"], "succeeded", "free again once the run ended");

    // Without the setting, runs overlap as before.
    let free = create(&s, &c, json!({"name": "Free", "steps": [{"name": "a", "run": "sleep 1"}]})).await;
    let (a, b) = (start(&s, &c, &free).await, start(&s, &c, &free).await);
    assert_eq!(wait_finished(&s, &c, &a).await["status"], "succeeded");
    assert_eq!(wait_finished(&s, &c, &b).await["status"], "succeeded");
}

/// Starts at the same moment can't both pass the check.
#[tokio::test]
async fn one_at_a_time_holds_when_starts_race() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "Racy", "one_at_a_time": true, "steps": [{"name": "a", "run": "sleep 1"}]})).await;
    let starts = futures_util::future::join_all((0..12).map(|_| start_with(&s, &c, &rb, json!({})))).await;
    let created = starts.iter().filter(|r| r.status == StatusCode::CREATED).count();
    let refused = starts.iter().filter(|r| r.status == StatusCode::CONFLICT).count();
    assert_eq!((created, refused), (1, 11));
}

/// A run another runbook calls is part of its caller: it neither waits for, nor blocks,
/// direct runs of a runbook that runs one at a time.
#[tokio::test]
async fn called_runs_dont_count_as_the_one_run() {
    let s = server();
    let c = sign_in(&s).await;
    let child = create(&s, &c, json!({"name": "Child", "one_at_a_time": true, "steps": [{"name": "a", "run": "sleep 2"}]})).await;
    let parent = create(&s, &c, json!({"name": "Parent", "steps": [{"name": "Call", "call": {"runbook": child}}]})).await;
    let direct = start(&s, &c, &child).await;
    let through_call = start(&s, &c, &parent).await;
    assert_eq!(wait_finished(&s, &c, &through_call).await["status"], "succeeded", "a call starts while a direct run is going");
    assert_eq!(wait_finished(&s, &c, &direct).await["status"], "succeeded");
    let through_call = start(&s, &c, &parent).await;
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(start_with(&s, &c, &child, json!({})).await.status, StatusCode::CREATED, "a direct run starts while a called one is going");
    wait_finished(&s, &c, &through_call).await;
}
