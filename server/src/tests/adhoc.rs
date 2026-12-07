//! Ad hoc runs: a command run now, without a runbook.

use super::*;

async fn adhoc(s: &TestServer, cookie: &str, body: Value) -> Reply {
    call(&s.app, "POST", "/api/v1/runs/adhoc", Some(body), Some(cookie), true).await
}

#[tokio::test]
async fn a_command_runs_without_a_runbook_and_is_kept_like_any_run() {
    let s = server();
    let c = sign_in(&s).await;
    add_secret(&s, &c, "DB_PASSWORD", "hunter2-xyz").await;
    let r = adhoc(&s, &c, json!({"command": "\necho checking {{ host.name }}\necho \"pw is $DB_PASSWORD\"; echo \"other is [$OTHER]\"", "secrets": ["DB_PASSWORD"], "timeout_seconds": "30s"})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let run = r.json();
    assert_eq!(run["trigger"], "adhoc");
    assert_eq!(run["runbook_id"], "");
    assert_eq!(run["runbook_name"], "echo checking {{ host.name }}", "named after the command's first line");
    assert_eq!(run["started_by"], "admin");
    assert_eq!(run["timeout_seconds"], 30);
    let id = run["id"].as_str().unwrap().to_string();
    let done = wait_finished(&s, &c, &id).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let lines = log_lines(&s, &c, &id).await;
    assert!(lines.iter().any(|l| l == "checking OpSkills server"), "{lines:?}");
    assert!(lines.iter().any(|l| l == &format!("pw is {}", crate::executor::MASK)), "picked secrets are there, and masked: {lines:?}");
    assert!(lines.iter().any(|l| l == "other is []"), "{lines:?}");

    // It is in the history, by its trigger, and in the audit log with its command.
    let list = call(&s.app, "GET", "/api/v1/runs?trigger=adhoc", None, Some(&c), false).await.json();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    let audit = call(&s.app, "GET", "/api/v1/audit?action=run.adhoc", None, Some(&c), false).await.json();
    let entry = &audit["events"][0];
    assert_eq!(entry["actor"], "admin", "{audit}");
    assert_eq!(entry["detail"], "on 1 host: echo checking {{ host.name }} (and 1 more line)", "{entry}");
    assert!(!audit.to_string().contains("hunter2"));
}

#[tokio::test]
async fn ad_hoc_runs_take_the_editor_role_and_a_checked_request() {
    let s = server();
    let c = sign_in(&s).await;
    let operator = user_with_role(&s, &c, "olga", "operator").await;
    let editor = user_with_role(&s, &c, "edith", "editor").await;
    let r = adhoc(&s, &operator, json!({"command": "id"})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "Operators run saved runbooks only: {}", r.body);
    let r = adhoc(&s, &editor, json!({"command": "echo hi", "name": "Say hi"})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.json()["runbook_name"], "Say hi");
    assert_eq!(r.json()["started_by"], "edith");
    let id = r.json()["id"].as_str().unwrap().to_string();
    wait_finished(&s, &c, &id).await;

    // An API token acts with its owner's role.
    let token = call(&s.app, "POST", "/api/v1/me/tokens", Some(json!({"name": "ci"})), Some(&editor), true).await.json()["value"].as_str().unwrap().to_string();
    let r = bearer_call(&s.app, "POST", "/api/v1/runs/adhoc", Some(json!({"command": "echo from a token"})), &token).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.json()["started_by"], "edith (token ci)");

    for (body, why) in [
        (json!({"command": "  \n "}), "Type a command to run."),
        (json!({"command": "echo {{ inputs.x }}"}), "A command run this way has no inputs."),
        (json!({"command": "true", "secrets": ["NOPE"]}), "NOPE"),
        (json!({"command": "true", "targets": {"hosts": ["no-such-host"]}}), "There is no host with id no-such-host"),
        (json!({"command": "true", "targets": {"filter": "tags:"}}), "tags"),
        (json!({"command": "true", "timeout_seconds": "2d"}), "Step timeout must be 1 second to 1 day."),
        (json!({"command": "true", "inputs": {}}), "unknown field"),
    ] {
        let r = adhoc(&s, &editor, body.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.body);
        assert!(r.body.contains(why), "{why} in {}", r.body);
    }
    // Hosts that match nothing: nothing to run on.
    let r = adhoc(&s, &editor, json!({"command": "true", "targets": {"tags": ["nowhere"]}})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
}

#[tokio::test]
async fn an_ad_hoc_command_runs_on_hosts_and_can_be_retried_on_those_that_failed() {
    let s = server();
    let c = sign_in(&s).await;
    let (_, auth1) = enroll(&s, &c, "web-1", json!(["web"])).await;
    let (_, auth2) = enroll(&s, &c, "web-2", json!(["web"])).await;
    let r = adhoc(&s, &c, json!({"command": "uptime", "targets": {"filter": "tags:web"}, "rollout": {"mode": "parallel"}, "run_timeout_seconds": "5m"})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let run = r.json();
    assert_eq!(run["hosts"].as_array().unwrap().len(), 2, "{run}");
    assert_eq!(run["adhoc"]["targets"]["filter"], "tags:web");
    assert_eq!(run["run_timeout_seconds"], 300);
    let id = run["id"].as_str().unwrap().to_string();
    // web-1 succeeds, web-2 fails.
    for (auth, code) in [(&auth1, 0), (&auth2, 1)] {
        let job = agent_call(&s.app, "/api/v1/agent/poll", info(), Some(auth)).await.json();
        assert_eq!(job["command"], "uptime", "{job}");
        let job_id = job["id"].as_str().unwrap();
        agent_call(&s.app, &format!("/api/v1/agent/jobs/{job_id}/finish"), json!({"end": "exited", "exit_code": code}), Some(auth)).await;
    }
    let done = wait_finished(&s, &c, &id).await;
    assert_eq!(done["status"], "failed", "{done}");

    // Retrying takes the Editor role, as running it did.
    let operator = user_with_role(&s, &c, "olga", "operator").await;
    let r = call(&s.app, "POST", &format!("/api/v1/runs/{id}/retry"), None, Some(&operator), true).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = call(&s.app, "POST", &format!("/api/v1/runs/{id}/retry"), None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let retry = r.json();
    assert_eq!(retry["trigger"], "retry");
    assert_eq!(retry["retry_of"], id);
    assert_eq!(retry["hosts"].as_array().unwrap().len(), 1, "only the host that failed: {retry}");
    assert_eq!(retry["hosts"][0]["name"], "web-2");
    assert_eq!(retry["adhoc"]["targets"]["filter"], "tags:web", "it stays an ad hoc run");
    let job = agent_call(&s.app, "/api/v1/agent/poll", info(), Some(&auth2)).await.json();
    assert_eq!(job["command"], "uptime");
    agent_call(&s.app, &format!("/api/v1/agent/jobs/{}/finish", job["id"].as_str().unwrap()), json!({"end": "exited", "exit_code": 0}), Some(&auth2)).await;
    let done = wait_finished(&s, &c, retry["id"].as_str().unwrap()).await;
    assert_eq!(done["status"], "succeeded", "{done}");
}

#[tokio::test]
async fn ad_hoc_runs_stay_in_their_workspace() {
    let s = server();
    let c = sign_in(&s).await;
    let r = call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"name": "Payments", "slug": "payments", "run_on_server": true})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    add_secret(&s, &c, "DEFAULT_ONLY", "value-in-default").await;
    // A secret of another workspace isn't there for a command in this one.
    let r = call(&s.app, "POST", "/api/v1/runs/adhoc?workspace=payments", Some(json!({"command": "true", "secrets": ["DEFAULT_ONLY"]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/runs/adhoc?workspace=payments", Some(json!({"command": "echo here"})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.json()["workspace"], "payments");
    let id = r.json()["id"].as_str().unwrap().to_string();
    wait_finished(&s, &c, &id).await;
    // Someone who is an Editor only in the default workspace can't see or start one there.
    let editor = user_with_role(&s, &c, "edith", "editor").await;
    assert_eq!(call(&s.app, "GET", &format!("/api/v1/runs/{id}"), None, Some(&editor), false).await.status, StatusCode::NOT_FOUND);
    let r = call(&s.app, "POST", "/api/v1/runs/adhoc?workspace=payments", Some(json!({"command": "id"})), Some(&editor), true).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
}
