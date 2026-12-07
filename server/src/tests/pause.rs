//! Pausing new runs, and what a stop leaves behind.

use super::*;

async fn status_of(s: &TestServer, c: &str, run: &str) -> String {
    call(&s.app, "GET", &format!("/api/v1/runs/{run}"), None, Some(c), false).await.json()["status"].as_str().unwrap_or_default().to_string()
}

async fn wait_status(s: &TestServer, c: &str, run: &str, want: &str) {
    let started = Instant::now();
    loop {
        let now = status_of(s, c, run).await;
        if now == want {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "run is {now}, not {want}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn audit_actions(s: &TestServer, c: &str) -> Vec<(String, String, String)> {
    let r = call(&s.app, "GET", "/api/v1/audit?limit=200", None, Some(c), false).await.json();
    r["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["action"].as_str().unwrap_or_default().to_string(), e["actor"].as_str().unwrap_or_default().to_string(), e["detail"].as_str().unwrap_or_default().to_string()))
        .collect()
}

/// A run left queued by a stop: the record a start writes before anything runs.
fn left_queued(s: &TestServer, runbook: &str) -> crate::model::Run {
    let rb = s.state.store.runbook(runbook).unwrap().unwrap();
    let host = crate::model::RunHost { id: "local".into(), name: "OpSkills server".into(), attributes: Default::default(), tags: vec![], ssh: None };
    let run = crate::model::Run::new(&rb, "admin", vec![host], &[]);
    s.state.store.put_run(&run).unwrap();
    run
}

#[tokio::test]
async fn a_server_pause_refuses_every_kind_of_start_until_it_is_lifted() {
    let s = server();
    let c = sign_in(&s).await;
    let now = crate::model::now_ms();
    let rb = create(&s, &c, json!({"name": "Hello", "schedules": [{"name": "minutely", "cron": "* * * * *"}], "steps": [{"name": "a", "run": "echo hi"}]})).await;
    let failing = create(&s, &c, json!({"name": "Fails", "steps": [{"name": "a", "run": "exit 3"}]})).await;
    let failed = start(&s, &c, &failing).await;
    assert_eq!(wait_finished(&s, &c, &failed).await["status"], "failed");
    let hook = call(&s.app, "POST", &format!("/api/v1/runbooks/{rb}/webhooks"), Some(json!({"name": "CI"})), Some(&c), true).await.json()["token"].as_str().unwrap().to_string();

    let nothing = call(&s.app, "GET", "/api/v1/pause", None, Some(&c), false).await.json();
    assert!(nothing["server"].is_null() && nothing["workspace"].is_null(), "{nothing}");

    let paused = call(&s.app, "POST", "/api/v1/system/pause", Some(json!({"message": "  Upgrade at\n14:00 "})), Some(&c), true).await;
    assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);
    assert_eq!((paused.json()["pause"]["by"].as_str(), paused.json()["pause"]["message"].as_str()), (Some("admin"), Some("Upgrade at 14:00")));
    assert!(paused.json()["pause"]["until"].is_null());
    let here = call(&s.app, "GET", "/api/v1/pause", None, Some(&c), false).await.json();
    assert_eq!(here["server"]["message"], "Upgrade at 14:00");

    let said = "New runs are paused on this server by admin: Upgrade at 14:00.";
    // By hand.
    let r = call(&s.app, "POST", &format!("/api/v1/runbooks/{rb}/runs"), None, Some(&c), true).await;
    assert_eq!((r.status, r.json()["detail"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some(said)), "{}", r.body);
    // A command without a runbook.
    let r = call(&s.app, "POST", "/api/v1/runs/adhoc", Some(json!({"command": "echo hi"})), Some(&c), true).await;
    assert_eq!((r.status, r.json()["detail"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some(said)), "{}", r.body);
    // A retry.
    let r = call(&s.app, "POST", &format!("/api/v1/runs/{failed}/retry"), None, Some(&c), true).await;
    assert_eq!((r.status, r.json()["detail"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some(said)), "{}", r.body);
    // An inbound webhook: 503, so a sender that retries will.
    let req = Request::builder().method("POST").uri(format!("/api/v1/hooks/{hook}")).header(header::CONTENT_TYPE, "application/json").body(Body::from("{}")).unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    // A schedule, ten minutes on: its time is skipped, and it says why.
    let later = now + 600_000;
    assert!(crate::schedule::tick(&s.state, later - 1_200_000, later).is_empty());
    let sched = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}/schedules"), None, Some(&c), false).await.json();
    assert_eq!(sched[0]["last_error"], said, "{sched}");
    // Nothing started.
    let runs = call(&s.app, "GET", "/api/v1/runs", None, Some(&c), false).await.json();
    assert_eq!(runs.as_array().map(Vec::len), Some(1), "{runs}");

    // Pausing again replaces the message.
    let again = call(&s.app, "POST", "/api/v1/system/pause", Some(json!({"message": "Still upgrading"})), Some(&c), true).await.json();
    assert_eq!(again["pause"]["message"], "Still upgrading");

    let resumed = call(&s.app, "POST", "/api/v1/system/resume", None, Some(&c), true).await;
    assert_eq!(resumed.status, StatusCode::OK, "{}", resumed.body);
    assert!(resumed.json()["pause"].is_null());
    // Resuming twice is fine, and is recorded once.
    assert_eq!(call(&s.app, "POST", "/api/v1/system/resume", None, Some(&c), true).await.status, StatusCode::OK);
    let run = start(&s, &c, &rb).await;
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");
    // The skipped minute is not made up for; the next one fires.
    assert!(crate::schedule::tick(&s.state, later - 1_200_000, later).is_empty(), "a skipped time isn't replayed");
    assert_eq!(crate::schedule::tick(&s.state, later - 1_200_000, later + 60_000).len(), 1);

    let log = audit_actions(&s, &c).await;
    let of = |action: &str| log.iter().filter(|(a, _, _)| a == action).cloned().collect::<Vec<_>>();
    assert_eq!(of("server.pause").len(), 2, "{log:?}");
    assert!(of("server.pause").iter().any(|(_, who, detail)| who == "admin" && detail == "Upgrade at 14:00"), "{log:?}");
    assert_eq!(of("server.resume"), vec![("server.resume".to_string(), "admin".to_string(), "paused by admin".to_string())]);
}

#[tokio::test]
async fn runs_going_carry_on_and_queued_runs_wait_for_the_resume() {
    let s = server_with(|cfg| cfg.runs.max_concurrent = 1);
    let c = sign_in(&s).await;
    let slow = create(&s, &c, json!({"name": "Slow", "steps": [{"name": "a", "run": "sleep 0.6; echo done"}]})).await;
    let quick = create(&s, &c, json!({"name": "Quick", "steps": [{"name": "a", "run": "echo quick"}]})).await;
    let going = start(&s, &c, &slow).await;
    wait_status(&s, &c, &going, "running").await;
    let queued = start(&s, &c, &quick).await;
    assert_eq!(status_of(&s, &c, &queued).await, "queued");

    let paused = call(&s.app, "POST", "/api/v1/system/pause", None, Some(&c), true).await.json();
    assert_eq!(paused["runs"], json!({"running": 1, "queued": 1, "waiting": 0}), "{paused}");

    // The run that was going ends as it would have.
    assert_eq!(wait_finished(&s, &c, &going).await["status"], "succeeded");
    // Its slot is free, and the queued run still waits.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(status_of(&s, &c, &queued).await, "queued");
    let now = call(&s.app, "GET", "/api/v1/system/pause", None, Some(&c), false).await.json();
    assert_eq!(now["runs"], json!({"running": 0, "queued": 1, "waiting": 0}), "{now}");
    assert_eq!(s.state.executor.running(), 0);

    // A queued run can still be cancelled while it waits.
    let other = left_queued(&s, &quick);
    assert_eq!(crate::api::recover_interrupted(&s.state).unwrap(), (1, 0), "only the record that is not live");
    assert_eq!(call(&s.app, "POST", &format!("/api/v1/runs/{}/cancel", other.id), None, Some(&c), true).await.status, StatusCode::ACCEPTED);
    assert_eq!(wait_finished(&s, &c, &other.id).await["status"], "cancelled");

    call(&s.app, "POST", "/api/v1/system/resume", None, Some(&c), true).await;
    assert_eq!(wait_finished(&s, &c, &queued).await["status"], "succeeded");
}

#[tokio::test]
async fn a_workspace_pause_holds_only_that_workspace() {
    let s = server();
    let c = sign_in(&s).await;
    let r = call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"slug": "ops", "name": "Ops", "run_on_server": true})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let body = json!({"name": "Hello", "steps": [{"name": "a", "run": "echo hi"}]});
    let in_default = create(&s, &c, body.clone()).await;
    let r = call(&s.app, "POST", "/api/v1/runbooks?workspace=ops", Some(body), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let in_ops = r.json()["id"].as_str().unwrap().to_string();

    let boss = user_with(&s, &c, json!({"name": "olga", "workspaces": {"ops": "admin"}})).await;
    let editor = user_with(&s, &c, json!({"name": "emil", "workspaces": {"ops": "editor"}})).await;
    let viewer = user_with(&s, &c, json!({"name": "vera", "workspaces": {"ops": "viewer", "default": "viewer"}})).await;

    // An Editor can't pause; the workspace's Admin can, but not another workspace or the server.
    let pause = json!({"message": "Change freeze", "for_seconds": "2h"});
    assert_eq!(call(&s.app, "POST", "/api/v1/workspaces/ops/pause", Some(pause.clone()), Some(&editor), true).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&s.app, "POST", "/api/v1/workspaces/default/pause", Some(pause.clone()), Some(&boss), true).await.status, StatusCode::NOT_FOUND);
    assert_eq!(call(&s.app, "POST", "/api/v1/system/pause", Some(pause.clone()), Some(&boss), true).await.status, StatusCode::FORBIDDEN);
    let before = crate::model::now_ms();
    let r = call(&s.app, "POST", "/api/v1/workspaces/ops/pause", Some(pause), Some(&boss), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let until = r.json()["pause"]["until"].as_u64().unwrap();
    assert!((before + 7_200_000..=before + 7_260_000).contains(&until), "{until}");
    assert_eq!(r.json()["pause"]["by"], "olga");

    // Everyone in the workspace sees it; people elsewhere don't.
    let seen = call(&s.app, "GET", "/api/v1/pause?workspace=ops", None, Some(&viewer), false).await.json();
    assert_eq!((seen["workspace"]["message"].as_str(), seen["server"].is_null()), (Some("Change freeze"), true), "{seen}");
    let elsewhere = call(&s.app, "GET", "/api/v1/pause", None, Some(&viewer), false).await.json();
    assert!(elsewhere["workspace"].is_null() && elsewhere["server"].is_null(), "{elsewhere}");
    let status = call(&s.app, "GET", "/api/v1/workspaces/ops/pause", None, Some(&viewer), false).await.json();
    assert_eq!(status["runs"], json!({"running": 0, "queued": 0, "waiting": 0}), "{status}");
    let server = call(&s.app, "GET", "/api/v1/system/pause", None, Some(&c), false).await.json();
    assert_eq!((server["pause"].is_null(), server["paused_workspaces"].as_u64()), (true, Some(1)), "{server}");

    let r = call(&s.app, "POST", &format!("/api/v1/runbooks/{in_ops}/runs"), None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.body);
    let detail = r.json()["detail"].as_str().unwrap().to_string();
    assert!(detail.starts_with("New runs are paused in this workspace by olga: Change freeze. They resume at 20") && detail.ends_with(" UTC."), "{detail}");
    let run = start(&s, &c, &in_default).await;
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");

    assert_eq!(call(&s.app, "POST", "/api/v1/workspaces/ops/resume", None, Some(&editor), true).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&s.app, "POST", "/api/v1/workspaces/ops/resume", None, Some(&boss), true).await.status, StatusCode::OK);
    let r = call(&s.app, "POST", &format!("/api/v1/runbooks/{in_ops}/runs"), None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);

    // The workspace's own audit log has both.
    let log = call(&s.app, "GET", "/api/v1/workspaces/ops/audit", None, Some(&boss), false).await.json();
    let actions: Vec<&str> = log["events"].as_array().unwrap().iter().filter_map(|e| e["action"].as_str()).filter(|a| a.starts_with("workspace.")).collect();
    assert_eq!(actions, vec!["workspace.resume", "workspace.pause", "workspace.create"], "{log}");

    // A pause goes with its workspace.
    call(&s.app, "POST", "/api/v1/workspaces/ops/pause", None, Some(&boss), true).await;
    assert_eq!(s.state.store.pauses().unwrap().len(), 1);
    call(&s.app, "DELETE", &format!("/api/v1/runbooks/{in_ops}"), None, Some(&c), true).await;
    assert_eq!(call(&s.app, "DELETE", "/api/v1/workspaces/ops", None, Some(&c), true).await.status, StatusCode::NO_CONTENT);
    assert!(s.state.store.pauses().unwrap().is_empty());
}

#[tokio::test]
async fn a_pause_with_an_end_time_lifts_itself() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "Hello", "steps": [{"name": "a", "run": "echo hi"}]})).await;
    let now = crate::model::now_ms();
    for (bad, why) in [
        (json!({"until": now - 1}), "in the future"),
        (json!({"until": now + 60_000, "for_seconds": 60}), "not both"),
        (json!({"for_seconds": 0}), "more than zero"),
        (json!({"for_seconds": "31d"}), "30 days"),
        (json!({"message": "x".repeat(301)}), "300 characters"),
        (json!({"reason": "typo"}), "unknown field"),
    ] {
        let r = call(&s.app, "POST", "/api/v1/system/pause", Some(bad.clone()), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
        assert!(r.json()["detail"].as_str().unwrap().contains(why), "{bad}: {}", r.body);
    }
    assert!(call(&s.app, "GET", "/api/v1/system/pause", None, Some(&c), false).await.json()["pause"].is_null());

    let r = call(&s.app, "POST", "/api/v1/system/pause", Some(json!({"until": now + 700})), Some(&c), true).await;
    assert_eq!(r.json()["pause"]["until"], now + 700, "{}", r.body);
    let refused = call(&s.app, "POST", &format!("/api/v1/runbooks/{rb}/runs"), None, Some(&c), true).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(refused.json()["detail"].as_str().unwrap().contains("They resume at 20"), "{}", refused.body);
    // A restart in between reads it back.
    assert!(crate::pause::Pauses::load(&s.state.store).unwrap().server().is_some());

    tokio::time::sleep(Duration::from_millis(800)).await;
    // The time alone lifts it, before anything tidies up.
    let run = start(&s, &c, &rb).await;
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");
    assert!(call(&s.app, "GET", "/api/v1/pause", None, Some(&c), false).await.json()["server"].is_null());
    assert_eq!(s.state.store.pauses().unwrap().len(), 1);
    crate::pause::lift_ended(&s.state);
    assert!(s.state.store.pauses().unwrap().is_empty());
    let log = audit_actions(&s, &c).await;
    assert!(log.iter().any(|(action, who, detail)| action == "server.resume" && who == "system" && detail.contains("its time passed")), "{log:?}");
}

#[tokio::test]
async fn a_run_left_queued_by_a_stop_is_queued_again() {
    let s = server();
    let c = sign_in(&s).await;
    let plain = create(&s, &c, json!({"name": "Plain", "inputs": [{"name": "who", "type": "text", "default": "nobody"}], "steps": [{"name": "a", "run": "echo hello {{ inputs.who }}"}]})).await;
    let with_secret = create(&s, &c, json!({"name": "Secret", "inputs": [{"name": "token", "type": "secret"}], "steps": [{"name": "a", "run": "true"}]})).await;
    let changed = create(&s, &c, json!({"name": "Changed", "steps": [{"name": "a", "run": "true"}]})).await;
    let gone = create(&s, &c, json!({"name": "Gone", "steps": [{"name": "a", "run": "true"}]})).await;

    // What a stop leaves: a queued run that hadn't begun, one that was running, one
    // whose secret input is lost, one whose runbook changed, one whose runbook is gone.
    let mut waits = left_queued(&s, &plain);
    waits.inputs.insert("who".into(), "the queue".into());
    s.state.store.put_run(&waits).unwrap();
    let mut was_running = left_queued(&s, &plain);
    was_running.status = crate::model::Status::Running;
    was_running.started_at = Some(crate::model::now_ms());
    was_running.steps[0].status = crate::model::Status::Running;
    s.state.store.put_run(&was_running).unwrap();
    let secret = left_queued(&s, &with_secret);
    let stale = left_queued(&s, &changed);
    tokio::time::sleep(Duration::from_millis(5)).await;
    let r = call(&s.app, "PUT", &format!("/api/v1/runbooks/{changed}"), Some(json!({"name": "Changed", "steps": [{"name": "a", "run": "echo other"}]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let orphan = left_queued(&s, &gone);
    assert_eq!(call(&s.app, "DELETE", &format!("/api/v1/runbooks/{gone}"), None, Some(&c), true).await.status, StatusCode::NO_CONTENT);
    // And a command without a runbook, left queued.
    call(&s.app, "POST", "/api/v1/system/pause", None, Some(&c), true).await;
    let adhoc = {
        let rb = crate::model::Runbook { id: String::new(), name: "echo adhoc".into(), ..s.state.store.runbook(&plain).unwrap().unwrap() };
        let mut rb = rb;
        rb.inputs.clear();
        rb.steps[0].name = "Command".into();
        rb.steps[0].run = "echo adhoc ran".into();
        let host = crate::model::RunHost { id: "local".into(), name: "OpSkills server".into(), attributes: Default::default(), tags: vec![], ssh: None };
        let mut run = crate::model::Run::new(&rb, "admin", vec![host], &[]);
        run.trigger = "adhoc".into();
        run.adhoc = Some(crate::model::Adhoc { targets: Default::default() });
        s.state.store.put_run(&run).unwrap();
        run
    };

    // The start of the server, paused as it was left.
    assert_eq!(crate::api::recover_interrupted(&s.state).unwrap(), (2, 4));
    for (run, why) in [
        (&was_running.id, "The server stopped while this run was in progress."),
        (&secret.id, "The server stopped before this run started, and the values of secret inputs are not kept. Start it again."),
        (&stale.id, "The server stopped before this run started, and its runbook was changed since. Start it again."),
        (&orphan.id, "The server stopped before this run started, and its runbook was deleted since."),
    ] {
        let got = call(&s.app, "GET", &format!("/api/v1/runs/{run}"), None, Some(&c), false).await.json();
        assert_eq!((got["status"].as_str(), got["error"].as_str()), (Some("failed"), Some(why)), "{got}");
    }
    // Still paused: the two wait.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(status_of(&s, &c, &waits.id).await, "queued");
    assert_eq!(status_of(&s, &c, &adhoc.id).await, "queued");

    call(&s.app, "POST", "/api/v1/system/resume", None, Some(&c), true).await;
    let done = wait_finished(&s, &c, &waits.id).await;
    assert_eq!((done["status"].as_str(), done["id"].as_str(), done["started_by"].as_str()), (Some("succeeded"), Some(waits.id.as_str()), Some("admin")), "{done}");
    assert!(log_lines(&s, &c, &waits.id).await.iter().any(|l| l == "hello the queue"));
    let done = wait_finished(&s, &c, &adhoc.id).await;
    assert_eq!((done["status"].as_str(), done["trigger"].as_str()), (Some("succeeded"), Some("adhoc")), "{done}");
    assert!(log_lines(&s, &c, &adhoc.id).await.iter().any(|l| l == "adhoc ran"));
    // Nothing is left for the next start.
    assert_eq!(crate::api::recover_interrupted(&s.state).unwrap(), (0, 0));
}

#[tokio::test]
async fn the_pause_shows_in_the_metrics() {
    let s = server_with(|cfg| {
        cfg.metrics.enabled = true;
        cfg.metrics.token = Some("a-long-enough-metrics-token".into());
    });
    let c = sign_in(&s).await;
    let scrape = || async {
        let req = Request::builder().uri("/metrics").header(header::AUTHORIZATION, "Bearer a-long-enough-metrics-token").body(Body::empty()).unwrap();
        let res = s.app.clone().oneshot(req).await.unwrap();
        String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).to_string()
    };
    let before = scrape().await;
    assert!(before.contains("\nopskills_paused 0\n") && before.contains("\nopskills_paused_workspaces 0\n"), "{before}");
    call(&s.app, "POST", "/api/v1/system/pause", None, Some(&c), true).await;
    call(&s.app, "POST", "/api/v1/workspaces/default/pause", None, Some(&c), true).await;
    let after = scrape().await;
    assert!(after.contains("\nopskills_paused 1\n") && after.contains("\nopskills_paused_workspaces 1\n"), "{after}");
}
