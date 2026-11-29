//! Run output: masking patterns, exact order, filters, tail and the text download.

use super::*;

const SCRIPT: &str = "i=1; while [ $i -le 300 ]; do if [ $((i % 50)) -eq 0 ]; then echo \"ERROR line $i\" >&2; else echo \"INFO line $i\"; fi; i=$((i+1)); done; echo 'login with password=abc123 and token: xyz789'";

async fn run_with(s: &TestServer, c: &str, extra: Value) -> (String, Value) {
    let mut body = json!({"name": format!("out-{}", uuid::Uuid::now_v7()), "steps": [{"name": "lines", "run": SCRIPT}, {"name": "second", "run": "echo second step"}]});
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let rb = create(s, c, body).await;
    let run = start(s, c, &rb).await;
    let done = wait_finished(s, c, &run).await;
    (run, done)
}

async fn logs(s: &TestServer, c: &str, run: &str, query: &str) -> Value {
    let r = call(&s.app, "GET", &format!("/api/v1/runs/{run}/logs?{query}"), None, Some(c), false).await;
    assert_eq!(r.status, StatusCode::OK, "{query}: {}", r.body);
    r.json()
}

fn texts(v: &Value) -> Vec<String> {
    v["lines"].as_array().unwrap().iter().map(|l| l["line"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn output_is_masked_filtered_and_downloadable() {
    let s = server();
    let c = sign_in(&s).await;
    let (run, done) = run_with(&s, &c, json!({"mask": ["password=\\S+", "token: \\w+"]})).await;
    assert_eq!(done["status"], "succeeded");
    assert_eq!(done["mask"], json!(["password=\\S+", "token: \\w+"]), "the run keeps the patterns it ran with");

    let all = logs(&s, &c, &run, "").await;
    assert!(texts(&all).contains(&"login with •••••• and ••••••".to_string()), "{:?}", texts(&all).last());
    assert_eq!(all["total"], done["log_lines"]);
    assert_eq!(all["more"], false);

    let errors = logs(&s, &c, &run, "stream=stderr").await;
    assert_eq!(texts(&errors).len(), 6);
    assert!(texts(&errors).iter().all(|l| l.starts_with("ERROR")));
    let second = logs(&s, &c, &run, "step=1&stream=stdout").await;
    assert_eq!(texts(&second), ["second step"]);
    let found = logs(&s, &c, &run, "q=LINE%2029").await;
    assert_eq!(texts(&found), ["INFO line 29", "INFO line 290", "INFO line 291", "INFO line 292", "INFO line 293", "INFO line 294", "INFO line 295", "INFO line 296", "INFO line 297", "INFO line 298", "INFO line 299"]);
    let found = logs(&s, &c, &run, "q=line%2029&limit=3").await;
    assert_eq!((texts(&found).len(), found["more"].as_bool()), (3, Some(true)));

    // The end of the output, and paging back from it.
    let tail = logs(&s, &c, &run, "tail=3&stream=stdout").await;
    assert_eq!(texts(&tail), ["INFO line 299", "login with •••••• and ••••••", "second step"]);
    let first = tail["lines"][0]["seq"].as_u64().unwrap();
    let back = logs(&s, &c, &run, &format!("before={first}&limit=2&stream=stdout")).await;
    assert_eq!(texts(&back), ["INFO line 297", "INFO line 298"]);
    assert_eq!(back["more"], true);
    let errors = logs(&s, &c, &run, "errors=true").await;
    assert_eq!(texts(&errors).len(), 6, "a run that succeeded has only its stderr lines as errors");
    let here = logs(&s, &c, &run, "host=OpSkills%20server&limit=20000").await;
    assert_eq!(here["lines"].as_array().unwrap().len() as u64, done["log_lines"].as_u64().unwrap());
    let elsewhere = logs(&s, &c, &run, "host=web-1").await;
    assert_eq!(elsewhere["lines"].as_array().unwrap().len(), 0);
    let bad = call(&s.app, "GET", &format!("/api/v1/runs/{run}/logs?stream=stdin"), None, Some(&c), false).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    // Plain text: tab separated with time, host, step and stream, or only the lines.
    let req = Request::builder().uri(format!("/api/v1/runs/{run}/logs.txt?stream=stderr")).header(header::COOKIE, &c).body(Body::empty()).unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let disposition = res.headers().get(header::CONTENT_DISPOSITION).unwrap().to_str().unwrap().to_string();
    assert!(disposition.starts_with("attachment; filename=\"run-") && disposition.ends_with(".log\""), "{disposition}");
    let body = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    let first_line: Vec<&str> = body.lines().next().unwrap().split('\t').collect();
    assert_eq!(first_line.len(), 5, "{body}");
    assert!(first_line[0].ends_with('Z') && first_line[2] == "lines" && first_line[3] == "stderr" && first_line[4] == "ERROR line 50", "{first_line:?}");
    assert_eq!(body.lines().count(), 6);
    let raw = call(&s.app, "GET", &format!("/api/v1/runs/{run}/logs.txt?raw=true&step=1"), None, Some(&c), false).await;
    assert!(raw.body.contains("second step\n") && !raw.body.contains('\t'), "{}", raw.body);
}

#[tokio::test]
async fn errors_include_the_messages_of_failed_steps() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "fails", "steps": [{"name": "fine", "run": "echo ok; echo warn >&2"}, {"name": "breaks", "run": "echo before; echo boom >&2; exit 3"}]})).await;
    let run = start(&s, &c, &rb).await;
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!(done["status"], "failed");
    let errors = logs(&s, &c, &run, "errors=true").await;
    let lines: Vec<(u64, String, String)> = errors["lines"].as_array().unwrap().iter().map(|l| (l["step"].as_u64().unwrap(), l["stream"].as_str().unwrap().to_string(), l["line"].as_str().unwrap().to_string())).collect();
    assert_eq!(lines[0], (0, "stderr".into(), "warn".into()), "{lines:?}");
    assert!(lines.iter().all(|(step, stream, _)| stream == "stderr" || *step == 1), "system lines only from the failed step: {lines:?}");
    assert!(lines.iter().any(|(_, stream, line)| stream == "system" && line.contains('3')), "the exit reason: {lines:?}");
    assert!(!lines.iter().any(|(_, _, line)| line == "before" || line == "ok"), "{lines:?}");
}

#[tokio::test]
async fn exact_order_keeps_lines_in_order() {
    let s = server();
    let c = sign_in(&s).await;
    let (run, done) = run_with(&s, &c, json!({"exact_order": true})).await;
    assert_eq!(done["exact_order"], true);
    let all = logs(&s, &c, &run, "step=0&stream=stdout,stderr").await;
    let numbers: Vec<u32> = texts(&all).iter().filter_map(|l| l.strip_prefix("INFO line ").or_else(|| l.strip_prefix("ERROR line ")).and_then(|n| n.parse().ok())).collect();
    assert_eq!(numbers, (1..=300).collect::<Vec<_>>(), "every line in its place");
    assert!(all["lines"].as_array().unwrap().iter().all(|l| l["stream"] == "stdout"), "one stream");
}

#[tokio::test]
async fn masking_patterns_are_checked() {
    let s = server();
    let c = sign_in(&s).await;
    for (mask, want) in [(json!(["("]), "isn't a valid regular expression"), (json!([".*"]), "matches empty text"), (json!(vec!["a"; 21]), "At most 20")] {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "m", "steps": [{"name": "a", "run": "true"}], "mask": mask})), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }
}
