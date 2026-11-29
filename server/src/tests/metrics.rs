//! Prometheus metrics: off by default, token required, and what they count.

use super::*;

const TOKEN: &str = "scrape-token-0123456789abcdef";

fn metrics_server(runbook_labels: bool) -> TestServer {
    server_with(|cfg| {
        cfg.metrics.enabled = true;
        cfg.metrics.token = Some(TOKEN.into());
        cfg.metrics.runbook_labels = runbook_labels;
    })
}

async fn scrape(s: &TestServer, auth: Option<&str>) -> (StatusCode, String) {
    let mut req = Request::builder().uri("/metrics");
    if let Some(a) = auth {
        req = req.header(header::AUTHORIZATION, a);
    }
    let res = s.app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into())
}

async fn text(s: &TestServer) -> String {
    let (status, body) = scrape(s, Some(&format!("Bearer {TOKEN}"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The value of the sample `line` (name with labels), if present.
fn value(body: &str, line: &str) -> Option<f64> {
    body.lines().find_map(|l| l.strip_prefix(line).and_then(|rest| rest.strip_prefix(' ')).and_then(|v| v.parse().ok()))
}

#[tokio::test]
async fn metrics_are_off_by_default() {
    let s = server();
    let (status, body) = scrape(&s, Some(&format!("Bearer {TOKEN}"))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(!body.contains("opskills_"), "{body}");
}

#[tokio::test]
async fn a_scrape_needs_the_token() {
    let s = metrics_server(false);
    for auth in [None, Some("Bearer wrong-token-0123456789"), Some(TOKEN), Some("Basic c2NyYXBlOnRva2Vu")] {
        let (status, body) = scrape(&s, auth).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{auth:?}");
        assert!(!body.contains("opskills_"), "{body}");
    }
    let body = text(&s).await;
    assert!(body.contains(&format!("opskills_build_info{{version=\"{}\"}} 1", env!("CARGO_PKG_VERSION"))), "{body}");
    assert!(body.contains("# TYPE opskills_run_duration_seconds histogram"));
    let r = call(&s.app, "GET", "/healthz", None, None, false).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "ok"), "health checks stay public and plain");
}

#[tokio::test]
async fn runs_and_their_durations_are_counted() {
    let s = metrics_server(true);
    let c = sign_in(&s).await;
    let ok = create(&s, &c, json!({"name": "Deploy \"web\"", "steps": [{"name": "a", "run": "echo hi"}]})).await;
    let bad = create(&s, &c, json!({"name": "Breaks", "steps": [{"name": "a", "run": "exit 1"}]})).await;
    for rb in [&ok, &ok, &bad] {
        let run = start(&s, &c, rb).await;
        wait_finished(&s, &c, &run).await;
    }
    // A run that is going while we look.
    let slow = create(&s, &c, json!({"name": "Slow", "steps": [{"name": "a", "run": "sleep 5"}]})).await;
    let going = start(&s, &c, &slow).await;
    let body = wait_for_text(&s, |b| b.contains("opskills_runs_active{workspace=\"default\",status=\"running\"} 1")).await;

    assert_eq!(value(&body, r#"opskills_runs_total{workspace="default",status="succeeded",trigger="manual"}"#), Some(2.0), "{body}");
    assert_eq!(value(&body, r#"opskills_runs_total{workspace="default",status="failed",trigger="manual"}"#), Some(1.0));
    assert_eq!(value(&body, r#"opskills_run_duration_seconds_count{workspace="default",status="succeeded"}"#), Some(2.0));
    assert_eq!(value(&body, r#"opskills_run_duration_seconds_bucket{workspace="default",status="succeeded",le="+Inf"}"#), Some(2.0));
    assert_eq!(value(&body, r#"opskills_run_duration_seconds_bucket{workspace="default",status="succeeded",le="1"}"#), Some(2.0), "both took under a second");
    assert_eq!(value(&body, r#"opskills_runbook_runs_total{workspace="default",runbook="Deploy \"web\"",status="succeeded"}"#), Some(2.0), "names are escaped");
    call(&s.app, "POST", &format!("/api/v1/runs/{going}/cancel"), None, Some(&c), true).await;
    wait_finished(&s, &c, &going).await;
    let body = wait_for_text(&s, |b| b.contains(r#"opskills_runs_total{workspace="default",status="cancelled",trigger="manual"} 1"#)).await;
    assert!(!body.contains("opskills_runs_active{"), "nothing is going now: {body}");

    // Without runbook labels, runbook names never appear.
    let plain = metrics_server(false);
    let c2 = sign_in(&plain).await;
    let rb = create(&plain, &c2, json!({"name": "Secret project", "steps": [{"name": "a", "run": "true"}]})).await;
    let run = start(&plain, &c2, &rb).await;
    wait_finished(&plain, &c2, &run).await;
    let body = wait_for_text(&plain, |b| b.contains("opskills_runs_total{")).await;
    assert!(!body.contains("Secret project") && !body.contains("opskills_runbook_runs_total"), "{body}");
}

#[tokio::test]
async fn webhooks_notifications_and_sources_are_counted() {
    let s = metrics_server(false);
    let c = sign_in(&s).await;
    // A notification to a port nothing listens on fails.
    let rb = create(&s, &c, json!({"name": "n", "steps": [{"name": "a", "run": "true"}], "notifications": [{"on": ["started"], "webhook": "http://127.0.0.1:9/hook"}]})).await;
    let made = call(&s.app, "POST", &format!("/api/v1/runbooks/{rb}/webhooks"), Some(json!({"name": "CI"})), Some(&c), true).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let token = made.json()["token"].as_str().unwrap().to_string();
    let r = call(&s.app, "POST", &format!("/api/v1/hooks/{token}"), Some(json!({})), None, false).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    wait_finished(&s, &c, r.json()["run_id"].as_str().unwrap()).await;
    let r = call(&s.app, "POST", "/api/v1/hooks/owh_000000000000_nope", Some(json!({})), None, false).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "unknown hooks aren't counted: they never reach a webhook");
    let r = add_source_call(&s, &c, json!({"name": "Down", "type": "url", "url": "http://127.0.0.1:9/hosts.json"})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);

    let body = wait_for_text(&s, |b| b.contains(r#"opskills_notifications_total{kind="webhook",result="failed"} 1"#) && b.contains(r#"opskills_inventory_sources{workspace="default",failing="true"} 1"#)).await;
    assert_eq!(value(&body, r#"opskills_webhook_calls_total{result="started"}"#), Some(1.0), "{body}");
    assert_eq!(value(&body, r#"opskills_runs_total{workspace="default",status="succeeded",trigger="webhook"}"#), Some(1.0));
    assert_eq!(value(&body, "opskills_ssh_host_key_changes_total"), Some(0.0));
    assert!(body.contains("opskills_agent_polls 0"), "{body}");
}

async fn add_source_call(s: &TestServer, c: &str, body: Value) -> Reply {
    call(&s.app, "POST", "/api/v1/inventory/sources", Some(body), Some(c), true).await
}

async fn wait_for_text(s: &TestServer, ok: impl Fn(&str) -> bool) -> String {
    let mut last = String::new();
    for _ in 0..300 {
        last = text(s).await;
        if ok(&last) {
            return last;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("metrics never matched:\n{last}");
}

#[test]
fn metrics_settings_are_checked() {
    use crate::config::Config;
    let check = |f: &dyn Fn(&mut Config)| {
        let mut cfg = Config::default();
        f(&mut cfg);
        crate::config::validate(&cfg)
    };
    assert!(check(&|c| c.metrics.enabled = true).is_err(), "a token is required");
    assert!(check(&|c| {
        c.metrics.enabled = true;
        c.metrics.token = Some("short".into());
    })
    .is_err());
    assert!(check(&|c| {
        c.metrics.enabled = true;
        c.metrics.token = Some(TOKEN.into());
        c.metrics.listen = Some(c.server.listen.clone());
    })
    .is_err(), "its own address must differ");
    assert!(check(&|c| {
        c.metrics.enabled = true;
        c.metrics.token = Some(TOKEN.into());
        c.metrics.listen = Some("127.0.0.1:9101".into());
    })
    .is_ok());
    let mut cfg = Config::default();
    cfg.metrics.token = Some(TOKEN.into());
    assert!(!cfg.to_toml().contains(TOKEN), "the token is never printed");
}
