//! Run history: filters and paging, statistics, deleting runs, and retention.

use super::*;
use crate::model::{Retention, Status};

async fn runs(s: &TestServer, c: &str, query: &str) -> Vec<Value> {
    let r = call(&s.app, "GET", &format!("/api/v1/runs?{query}"), None, Some(c), false).await;
    assert_eq!(r.status, StatusCode::OK, "{query}: {}", r.body);
    r.json().as_array().unwrap().clone()
}

fn ids(list: &[Value]) -> Vec<String> {
    list.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
}

/// Move a stored run back in time by `days` (both its creation and its end).
fn age(s: &TestServer, run: &str, days: u64) {
    let mut r = s.state.store.run(run).unwrap().unwrap();
    let shift = days * 86_400_000;
    r.created_at -= shift;
    r.started_at = r.started_at.map(|t| t - shift);
    r.finished_at = r.finished_at.map(|t| t - shift);
    s.state.store.put_run(&r).unwrap();
}

#[tokio::test]
async fn runs_are_filtered_paged_and_counted() {
    let s = server();
    let c = sign_in(&s).await;
    let ok = create(&s, &c, json!({"name": "Deploy web", "steps": [{"name": "a", "run": "echo ok"}]})).await;
    let bad = create(&s, &c, json!({"name": "Rotate keys", "steps": [{"name": "a", "run": "echo nope >&2; exit 2"}]})).await;
    let mut started = Vec::new();
    for rb in [&ok, &bad, &ok, &ok] {
        let run = start(&s, &c, rb).await;
        wait_finished(&s, &c, &run).await;
        started.push(run);
    }
    let r = call(&s.app, "POST", "/api/v1/me/tokens", Some(json!({"name": "ci"})), Some(&c), true).await;
    let token = r.json()["value"].as_str().unwrap().to_string();
    let r = bearer_call(&s.app, "POST", &format!("/api/v1/runbooks/{ok}/runs"), None, &token).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let api_run = r.json()["id"].as_str().unwrap().to_string();
    assert_eq!(r.json()["trigger"], "api");
    wait_finished(&s, &c, &api_run).await;

    let all = runs(&s, &c, "").await;
    assert_eq!(ids(&all), [api_run.clone(), started[3].clone(), started[2].clone(), started[1].clone(), started[0].clone()], "newest first");
    assert_eq!(ids(&runs(&s, &c, "status=failed").await), [started[1].clone()]);
    assert_eq!(runs(&s, &c, "status=succeeded,failed").await.len(), 5);
    assert_eq!(runs(&s, &c, &format!("runbook_id={ok}")).await.len(), 4);
    assert_eq!(ids(&runs(&s, &c, "trigger=api").await), std::slice::from_ref(&api_run));
    assert_eq!(runs(&s, &c, "trigger=manual").await.len(), 4);
    assert_eq!(runs(&s, &c, "user=admin").await.len(), 5, "admin's own runs and those through admin's tokens");
    assert_eq!(runs(&s, &c, "user=adm").await.len(), 0, "a user name matches whole");
    assert_eq!(runs(&s, &c, "q=rotate").await.len(), 1);
    assert_eq!(runs(&s, &c, "host=OpSkills%20server").await.len(), 5);
    assert_eq!(runs(&s, &c, "host=web-1").await.len(), 0);
    assert_eq!(runs(&s, &c, "since=1h").await.len(), 5);
    assert_eq!(runs(&s, &c, "until=1h").await.len(), 0);
    assert_eq!(runs(&s, &c, "since=2099-01-01T00:00:00Z").await.len(), 0);

    // Paging: two at a time, each page after the last id of the one before.
    let first = runs(&s, &c, "limit=2").await;
    let second = runs(&s, &c, &format!("limit=2&before={}", ids(&first)[1])).await;
    let third = runs(&s, &c, &format!("limit=2&before={}", ids(&second)[1])).await;
    assert_eq!([ids(&first), ids(&second), ids(&third)].concat(), ids(&all));

    for bad_query in ["status=done", "trigger=cron", "since=yesterday"] {
        let r = call(&s.app, "GET", &format!("/api/v1/runs?{bad_query}"), None, Some(&c), false).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad_query}");
    }

    // Statistics with the same filters.
    let r = call(&s.app, "GET", "/api/v1/runs/stats?since=2d&tz=Europe/Berlin", None, Some(&c), false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let st = r.json();
    assert_eq!((st["total"].as_u64(), st["by_status"]["succeeded"].as_u64(), st["by_status"]["failed"].as_u64()), (Some(5), Some(4), Some(1)));
    assert_eq!(st["success_rate"].as_f64(), Some(0.8));
    let d = &st["duration"];
    assert!(d["median_ms"].as_u64().unwrap() <= d["p95_ms"].as_u64().unwrap() && d["p95_ms"].as_u64().unwrap() <= d["longest_ms"].as_u64().unwrap(), "{d}");
    assert!(ids(&all).contains(&d["longest_run"].as_str().unwrap().to_string()));
    let days = st["days"].as_array().unwrap();
    assert!((2..=3).contains(&days.len()), "{days:?}");
    let today = chrono::Utc::now().with_timezone(&chrono_tz::Europe::Berlin).format("%Y-%m-%d").to_string();
    assert_eq!((days.last().unwrap()["date"].as_str(), days.last().unwrap()["total"].as_u64()), (Some(today.as_str()), Some(5)));
    let r = call(&s.app, "GET", &format!("/api/v1/runs/stats?runbook_id={bad}"), None, Some(&c), false).await;
    assert_eq!((r.json()["total"].as_u64(), r.json()["success_rate"].as_f64()), (Some(1), Some(0.0)));
    let r = call(&s.app, "GET", "/api/v1/runs/stats?q=nothing-like-this", None, Some(&c), false).await;
    assert_eq!((r.json()["total"].as_u64(), r.json()["duration"].is_null(), r.json()["success_rate"].is_null()), (Some(0), true, true));
    let r = call(&s.app, "GET", "/api/v1/runs/stats?tz=Mars/Base", None, Some(&c), false).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn runs_are_deleted_with_their_output() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "d", "steps": [{"name": "a", "run": "echo hello"}]})).await;
    let mut done = Vec::new();
    for _ in 0..3 {
        let run = start(&s, &c, &rb).await;
        wait_finished(&s, &c, &run).await;
        done.push(run);
    }
    let editor = user_with_role(&s, &c, "ed", "editor").await;
    let operator = user_with_role(&s, &c, "op", "operator").await;
    let r = call(&s.app, "DELETE", &format!("/api/v1/runs/{}", done[0]), None, Some(&operator), true).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "operators can't delete runs");
    let r = call(&s.app, "DELETE", &format!("/api/v1/runs/{}", done[0]), None, Some(&editor), true).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(call(&s.app, "GET", &format!("/api/v1/runs/{}", done[0]), None, Some(&c), false).await.status, StatusCode::NOT_FOUND);
    assert!(s.state.store.logs(&done[0], 0, 100).unwrap().is_empty(), "output gone too");

    // A run still going can't be deleted.
    let slow = create(&s, &c, json!({"name": "slow", "steps": [{"name": "a", "run": "sleep 5"}]})).await;
    let going = start(&s, &c, &slow).await;
    let r = call(&s.app, "DELETE", &format!("/api/v1/runs/{going}"), None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // Many at once: Admins only, all or nothing.
    let body = json!({"ids": [done[1], done[2]]});
    let r = call(&s.app, "POST", "/api/v1/runs/delete", Some(body.clone()), Some(&editor), true).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call(&s.app, "POST", "/api/v1/runs/delete", Some(json!({"ids": [done[1], going]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/runs/delete", Some(json!({"ids": [done[1], "no-such-run"]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(runs(&s, &c, &format!("runbook_id={rb}")).await.len(), 2, "nothing deleted");
    let r = call(&s.app, "POST", "/api/v1/runs/delete", Some(body), Some(&c), true).await;
    assert_eq!((r.status, r.json()["deleted"].as_u64()), (StatusCode::OK, Some(2)), "{}", r.body);
    assert!(runs(&s, &c, &format!("runbook_id={rb}")).await.is_empty());
    call(&s.app, "POST", &format!("/api/v1/runs/{going}/cancel"), None, Some(&c), true).await;

    let audit = call(&s.app, "GET", "/api/v1/workspaces/default/audit", None, Some(&c), false).await.json();
    let deletes: Vec<&Value> = audit["events"].as_array().unwrap().iter().filter(|e| e["action"] == "run.delete").collect();
    assert_eq!(deletes.len(), 2, "{deletes:?}");
    assert!(deletes.iter().any(|e| e["detail"].as_str().unwrap_or("").starts_with("2 runs: #")), "{deletes:?}");
}

#[test]
fn the_retention_plan_keeps_the_newest_and_what_is_young() {
    use crate::model::{RunHead, retention_plan};
    let day = 86_400_000;
    let now = 1_000 * day;
    let head = |id: &str, runbook: &str, days_ago: u64, status: Status| RunHead {
        id: id.into(),
        workspace: "default".into(),
        runbook_id: runbook.into(),
        status,
        created_at: now - days_ago * day,
        finished_at: Some(now - days_ago * day),
        output_removed_at: None,
        output_store: None,
        output_bytes: None,
        log_lines: 0,
        bytes: 0,
    };
    let heads = vec![
        head("a5", "a", 0, Status::Succeeded),
        head("a4", "a", 1, Status::Failed),
        head("a3", "a", 10, Status::Succeeded),
        head("a2", "a", 40, Status::Succeeded),
        head("a1", "a", 50, Status::Running),
        head("a0", "a", 60, Status::Cancelled),
        head("b1", "b", 100, Status::Succeeded),
    ];
    let policy = Retention { runs_days: Some(30), output_days: Some(7), keep_last: 2 };
    let (remove, strip) = retention_plan(&heads, &policy, now);
    assert_eq!((remove, strip), (vec!["a2".to_string(), "a0".to_string()], vec!["a3".to_string()]), "a5 and a4 are the newest; a1 is still going; b1 is b's newest");
    let off = Retention::default();
    assert_eq!(retention_plan(&heads, &off, now), (vec![], vec![]));
    let (remove, _) = retention_plan(&heads, &Retention { runs_days: Some(1), output_days: None, keep_last: 0 }, now);
    assert_eq!(remove, ["a3", "a2", "a0", "b1"], "a4 ended exactly a day ago, so it stays");
}

#[tokio::test]
async fn retention_removes_old_runs_and_output() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "r", "steps": [{"name": "a", "run": "echo line"}]})).await;
    let mut made = Vec::new();
    for _ in 0..5 {
        let run = start(&s, &c, &rb).await;
        wait_finished(&s, &c, &run).await;
        made.push(run);
    }
    // Oldest first: 50, 40, 10, 1 and 0 days ago.
    for (run, days) in made.iter().zip([50, 40, 10, 1, 0]) {
        age(&s, run, days);
    }

    // Off by default: nothing goes.
    crate::history::purge(&s.state);
    assert_eq!(runs(&s, &c, "").await.len(), 5);

    for (body, want) in [
        (json!({"retention": {"runs_days": 30, "output_days": 30}}), "sooner"),
        (json!({"retention": {"runs_days": 0}}), "1 to 36500 days"),
        (json!({"retention": {"keep_last": 20000}}), "at most the newest"),
        (json!({"retention": {"days": 3}}), "unknown field"),
    ] {
        let r = call(&s.app, "PUT", "/api/v1/workspaces/default/retention", Some(body), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }
    let editor = user_with_role(&s, &c, "ed", "editor").await;
    let policy = json!({"retention": {"runs_days": 30, "output_days": 7, "keep_last": 2}});
    let r = call(&s.app, "PUT", "/api/v1/workspaces/default/retention", Some(policy.clone()), Some(&editor), true).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call(&s.app, "PUT", "/api/v1/workspaces/default/retention", Some(policy), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    crate::history::purge(&s.state);

    let left = ids(&runs(&s, &c, "").await);
    assert_eq!(left, [made[4].clone(), made[3].clone(), made[2].clone()], "runs older than 30 days are gone");
    let stripped = s.state.store.run(&made[2]).unwrap().unwrap();
    assert!(stripped.output_removed_at.is_some(), "the 10-day-old run lost its output");
    assert!(s.state.store.logs(&made[2], 0, 100).unwrap().is_empty());
    assert!(!s.state.store.logs(&made[3], 0, 100).unwrap().is_empty(), "the newest two keep theirs");
    let run = call(&s.app, "GET", &format!("/api/v1/runs/{}", made[2]), None, Some(&c), false).await.json();
    assert!(run["output_removed_at"].is_u64(), "{run}");

    let h = call(&s.app, "GET", "/api/v1/workspaces/default/history", None, Some(&c), false).await;
    assert_eq!(h.status, StatusCode::OK, "{}", h.body);
    let h = h.json();
    assert_eq!((h["runs"].as_u64(), h["outputs_removed"].as_u64()), (Some(3), Some(1)), "{h}");
    assert!(h["output_lines"].as_u64().unwrap() > 0 && h["runs_bytes"].as_u64().unwrap() > 0, "{h}");
    assert_eq!((h["effective"]["runs_days"].as_u64(), h["default"].is_null()), (Some(30), true));
    let audit = call(&s.app, "GET", "/api/v1/workspaces/default/audit", None, Some(&c), false).await.json();
    let purge = audit["events"].as_array().unwrap().iter().find(|e| e["action"] == "run.purge").cloned().unwrap_or_default();
    assert!(purge["detail"].as_str().unwrap_or("").starts_with("removed 2 runs and the output of 1 more"), "{purge}");
    assert_eq!(purge["actor"], "system");

    // The server default applies to workspaces without their own policy.
    let r = call(&s.app, "PUT", "/api/v1/workspaces/default/retention", Some(json!({"retention": null})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = call(&s.app, "PUT", "/api/v1/settings/retention", Some(json!({"retention": {"runs_days": 5, "keep_last": 1}})), Some(&editor), true).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = call(&s.app, "PUT", "/api/v1/settings/retention", Some(json!({"retention": {"runs_days": 5, "keep_last": 1}})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    crate::history::purge(&s.state);
    assert_eq!(ids(&runs(&s, &c, "").await), [made[4].clone(), made[3].clone()], "the 10-day-old run is past the 5-day default");
}
