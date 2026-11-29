//! HTTP steps: requests the server sends, and what comes back as outputs.

use std::sync::{Arc, Mutex};

use axum::http::HeaderMap;
use axum::response::IntoResponse;

use super::*;

/// What the test service saw of one request.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    target: String,
    headers: HeaderMap,
    body: String,
}

/// A small service to call: `/json`, `/created`, `/busy`, `/flaky` (503 once, then 200),
/// `/moved` (302 to `/json`), `/slow`, `/big`, `/echo` and anything else (200 "ok").
async fn service() -> (String, Arc<Mutex<Vec<Seen>>>) {
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let s2 = seen.clone();
    let app = Router::new().fallback(move |method: axum::http::Method, uri: axum::http::Uri, headers: HeaderMap, body: String| {
        let seen = s2.clone();
        async move {
            let path = uri.path().to_string();
            let earlier = seen.lock().unwrap().iter().filter(|r| r.target.starts_with(&path)).count();
            seen.lock().unwrap().push(Seen { method: method.to_string(), target: uri.to_string(), headers, body: body.clone() });
            match path.as_str() {
                "/json" => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], r#"{"id": 42, "ok": true, "token": "tok-9-secret", "items": [{"name": "alpha"}, {"name": "beta"}]}"#.to_string()).into_response(),
                p if p.starts_with("/created") => (StatusCode::CREATED, "made\n").into_response(),
                "/busy" => (StatusCode::SERVICE_UNAVAILABLE, "try later").into_response(),
                "/flaky" if earlier == 0 => (StatusCode::SERVICE_UNAVAILABLE, "warming up").into_response(),
                "/moved" => (StatusCode::FOUND, [(header::LOCATION, "/json")], "").into_response(),
                "/slow" => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    "late".into_response()
                }
                "/big" => "x".repeat(100_000).into_response(),
                "/markers" => "::output injected=yes\nplain".into_response(),
                "/echo" => body.into_response(),
                _ => "ok".into_response(),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

fn step<'a>(run: &'a Value, name: &str) -> &'a Value {
    run["steps"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("no step {name} in {run}"))
}

#[tokio::test]
async fn an_http_step_sends_the_request_and_keeps_the_answer() {
    let (url, seen) = service().await;
    let s = server();
    let c = sign_in(&s).await;
    add_secret(&s, &c, "LB_TOKEN", "lb-token-551").await;
    let rb = create(&s, &c, json!({
        "name": "Drain",
        "inputs": [{"name": "reason", "type": "text", "default": "say \"hi\"\nnow"}, {"name": "pool", "type": "text", "default": "web tier/../admin?all=1"}],
        "secrets": ["LB_TOKEN"],
        "steps": [{
            "name": "Drain from the load balancer",
            "http": {
                "method": "post",
                "url": format!("{url}/created/{{{{ inputs.pool }}}}?host={{{{ host.name }}}}"),
                "headers": {"Authorization": "Bearer {{ secrets.LB_TOKEN }}", "X-Run": "{{ run.id }}"},
                "body": "{\"wait\": true, \"reason\": \"{{ inputs.reason }}\", \"host\": \"{{ host.name }}\"}",
                "expect": [201, 202]
            }
        }]
    }))
    .await;
    let got = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}"), None, Some(&c), false).await.json();
    assert_eq!(got["steps"][0]["http"]["method"], "POST", "methods are normalized");
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");

    let req = seen.lock().unwrap().last().cloned().expect("a request");
    // Values are one piece of the URL each: they can't add a path or a query of their own.
    assert_eq!((req.method.as_str(), req.target.as_str()), ("POST", "/created/web%20tier%2F..%2Fadmin%3Fall%3D1?host=OpSkills%20server"));
    assert_eq!(req.headers["authorization"], "Bearer lb-token-551", "the secret arrives");
    assert_eq!(req.headers["x-run"], done["id"].as_str().unwrap());
    assert_eq!(req.headers["content-type"], "application/json");
    assert!(req.headers["user-agent"].to_str().unwrap().starts_with("OpSkills/"));
    // The body is still JSON, whatever the values hold.
    let body: Value = serde_json::from_str(&req.body).expect("a JSON body");
    assert_eq!(body, json!({"wait": true, "reason": "say \"hi\"\nnow", "host": "OpSkills server"}));

    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == &format!("POST {url}/created/web tier/../admin?all=1?host=OpSkills server")), "the log shows the values as they are: {lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("201 Created in ") && l.ends_with("ms, 5 bytes")), "{lines:?}");
    assert!(lines.iter().any(|l| l == "made"), "{lines:?}");
    let st = step(&done, "Drain from the load balancer");
    assert_eq!(st["outputs"], json!({"status": "201", "body": "made\n"}));
    assert!(st["exit_code"].is_null(), "an HTTP step has no exit code: {st}");
    assert!(!done.to_string().contains("lb-token-551"));
}

#[tokio::test]
async fn later_steps_read_the_status_and_places_in_a_json_answer() {
    let (url, _) = service().await;
    let s = server();
    let c = sign_in(&s).await;
    let get = json!({"id": "get", "name": "Ask", "http": {"url": format!("{url}/json")}});
    let rb = create(&s, &c, json!({
        "name": "Read JSON",
        "mask": ["tok-\\S+secret"],
        "steps": [
            get,
            {"name": "use", "run": "echo id={{ steps.get.outputs.json.id }} ok={{ steps.get.outputs.json.ok }} second={{ steps.get.outputs.json.items.1.name }} status={{ steps.get.outputs.status }}; [ {{ steps.get.outputs.json.token }} = tok-9-secret ] && echo token-arrived"},
            {"name": "again", "http": {"method": "POST", "url": format!("{url}/echo"), "body": "{\"token\": \"{{ steps.get.outputs.json.token }}\", \"first\": \"{{ steps.get.outputs.json.items.0.name }}\"}"}}
        ]
    }))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == "id=42 ok=true second=beta status=200"), "{lines:?}");
    assert!(lines.iter().any(|l| l == "token-arrived"), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("\"first\":\"alpha\"")), "{lines:?}");
    // The runbook's masking patterns hide the token in the output and in the record.
    assert!(!lines.iter().any(|l| l.contains("tok-9-secret")), "{lines:?}");
    let outputs = format!("{} {}", step(&done, "Ask")["outputs"], step(&done, "again")["outputs"]);
    assert!(outputs.contains(crate::executor::MASK) && !outputs.contains("tok-9-secret"), "{outputs}");
    assert_eq!(step(&done, "Ask")["outputs"]["status"], "200");

    // A place the answer doesn't have stops the step that reads it.
    let rb = create(&s, &c, json!({"name": "No such place", "steps": [get, {"name": "use", "run": "echo {{ steps.get.outputs.json.items.5.name }}"}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l == "The answer to step get has no json.items.5.name."), "{lines:?}");
}

#[tokio::test]
async fn an_unexpected_status_fails_the_step_and_retries_apply() {
    let (url, seen) = service().await;
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Statuses",
        "steps": [
            {"name": "busy", "http": {"url": format!("{url}/busy")}, "continue_on_error": true},
            {"name": "report", "run": "echo busy answered {{ steps.busy.outputs.status }}: {{ steps.busy.outputs.body }}"},
            {"name": "flaky", "http": {"url": format!("{url}/flaky")}, "retries": 2},
            {"name": "moved", "http": {"url": format!("{url}/moved"), "expect": [302]}},
            {"name": "followed", "http": {"url": format!("{url}/moved"), "follow_redirects": true}},
            {"name": "strict", "http": {"url": format!("{url}/created"), "expect": [200, 204]}}
        ]
    }))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert_eq!(step(&done, "busy")["status"], "failed");
    assert!(lines.iter().any(|l| l == "The answer was 503 Service Unavailable; this step expects a 2xx status."), "{lines:?}");
    assert!(lines.iter().any(|l| l == "busy answered 503: try later"), "a failed request still sets its outputs: {lines:?}");
    let flaky = step(&done, "flaky");
    assert_eq!((flaky["status"].as_str(), flaky["attempts"].as_u64()), (Some("succeeded"), Some(2)), "{flaky}");
    assert_eq!(step(&done, "moved")["outputs"]["status"], "302", "a redirect is the answer unless the step follows it");
    assert_eq!(step(&done, "followed")["outputs"]["status"], "200");
    assert_eq!(step(&done, "strict")["status"], "failed");
    assert!(lines.iter().any(|l| l == "The answer was 201 Created; this step expects 200 or 204."), "{lines:?}");
    assert_eq!(seen.lock().unwrap().iter().filter(|r| r.target == "/flaky").count(), 2);
}

#[tokio::test]
async fn secrets_and_answers_are_handled_with_care() {
    let (url, seen) = service().await;
    let s = server();
    let c = sign_in(&s).await;
    add_secret(&s, &c, "API_KEY", "key-abc-123").await;
    let rb = create(&s, &c, json!({
        "name": "Careful",
        "secrets": ["API_KEY"],
        "steps": [
            {"name": "in the url", "http": {"method": "POST", "url": format!("{url}/echo?key={{{{ secrets.API_KEY }}}}"), "body": "key={{ secrets.API_KEY }}"}},
            {"name": "markers", "http": {"url": format!("{url}/markers")}},
            {"name": "big", "http": {"url": format!("{url}/big")}},
            {"name": "slow", "http": {"url": format!("{url}/slow")}, "timeout_seconds": 1}
        ]
    }))
    .await;
    let started = Instant::now();
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    assert!(started.elapsed() < Duration::from_secs(4), "the step's timeout ends the request");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    let mask = crate::executor::MASK;
    // The secret went out, and is hidden wherever it would show.
    let first = seen.lock().unwrap().iter().find(|r| r.target.starts_with("/echo")).cloned().unwrap();
    assert_eq!((first.target.as_str(), first.body.as_str()), ("/echo?key=key-abc-123", "key=key-abc-123"));
    assert_eq!(first.headers["content-type"], "text/plain; charset=utf-8");
    assert!(lines.iter().any(|l| l == &format!("POST {url}/echo?key={mask}")), "{lines:?}");
    assert!(lines.iter().any(|l| l == &format!("key={mask}")), "{lines:?}");
    assert_eq!(step(&done, "in the url")["outputs"]["body"], format!("key={mask}"));
    assert!(!lines.iter().any(|l| l.contains("key-abc-123")) && !done.to_string().contains("key-abc-123"));
    // An answer is data: it can't set outputs of its own.
    assert_eq!(step(&done, "markers")["outputs"], json!({"status": "200", "body": "::output injected=yes\nplain"}));
    assert!(lines.iter().any(|l| l == "::output injected=yes"), "{lines:?}");
    // A long answer is cut, and isn't kept as an output.
    assert_eq!(step(&done, "big")["outputs"], json!({"status": "200"}));
    assert!(lines.iter().any(|l| l == "The answer is longer than 64 KB; the rest isn't shown or kept."), "{lines:?}");
    assert_eq!(step(&done, "slow")["status"], "failed");
    assert!(lines.iter().any(|l| l == "Step timed out after 1 second and was stopped."), "{lines:?}");
}

#[tokio::test]
async fn an_http_step_runs_once_for_each_host_from_the_server() {
    let (url, seen) = service().await;
    let s = server();
    let c = sign_in(&s).await;
    // Neither host's agent ever asks for work: the server sends the requests itself.
    enroll(&s, &c, "web-1", json!(["web"])).await;
    enroll(&s, &c, "web-2", json!(["web"])).await;
    let rb = create(&s, &c, json!({
        "name": "Per host",
        "targets": {"tags": ["web"]},
        "steps": [{"name": "drain", "http": {"method": "DELETE", "url": format!("{url}/pools/web/{{{{ host.name }}}}")}}]
    }))
    .await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let mut targets: Vec<String> = seen.lock().unwrap().iter().map(|r| format!("{} {}", r.method, r.target)).collect();
    targets.sort();
    assert_eq!(targets, ["DELETE /pools/web/web-1", "DELETE /pools/web/web-2"]);
}

#[tokio::test]
async fn http_steps_are_checked_when_saving() {
    let s = server();
    let c = sign_in(&s).await;
    add_secret(&s, &c, "API_KEY", "k").await;
    let cases = [
        (json!({"url": "https://api.acme.example", "method": "TRACE"}), "is not a method"),
        (json!({"url": "ftp://files.acme.example/x"}), "must start with https:// or http://"),
        (json!({"url": "https://"}), "needs a host name"),
        (json!({"url": ""}), "1 to 2000 characters"),
        (json!({"url": "https://api.acme.example", "body": "x"}), "a GET request can't have a body"),
        (json!({"url": "https://api.acme.example", "headers": {"Content-Length": "3"}}), "set by the request itself"),
        (json!({"url": "https://api.acme.example", "headers": {"X Bad": "3"}}), "is not a header name"),
        (json!({"url": "https://api.acme.example", "expect": [99]}), "expected statuses"),
        (json!({"url": "https://api.acme.example", "headers": {"Authorization": "Bearer {{ secrets.OTHER }}"}}), "select a secret named OTHER"),
        (json!({"url": "https://api.acme.example/{{ inputs.nope }}"}), "not a known value"),
        (json!({"url": "https://api.acme.example", "retry": true}), "unknown field"),
    ];
    for (http, why) in cases {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Bad", "secrets": ["API_KEY"], "steps": [{"name": "a", "http": http}]})), Some(&c), true).await;
        assert!(r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::UNPROCESSABLE_ENTITY, "{http}: {} {}", r.status, r.body);
        assert!(r.body.contains(why), "{why} in {}", r.body);
    }
    let both = json!({"name": "a", "run": "true", "http": {"url": "https://api.acme.example"}});
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Bad", "steps": [both]})), Some(&c), true).await;
    assert!(r.body.contains("must do one thing"), "{}", r.body);
    // A URL that comes from an input is checked when the step runs.
    let rb = create(&s, &c, json!({"name": "From an input", "inputs": [{"name": "target", "type": "text", "default": "file:///etc/passwd"}], "steps": [{"name": "a", "http": {"url": "{{ inputs.target }}"}}]})).await;
    let done = wait_finished(&s, &c, &start(&s, &c, &rb).await).await;
    assert_eq!(done["status"], "failed", "{done}");
    let lines = log_lines(&s, &c, done["id"].as_str().unwrap()).await;
    assert!(lines.iter().any(|l| l.contains("can't be called: the URL must start with https:// or http://")), "{lines:?}");
}
