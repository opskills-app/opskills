//! Output storage: ended runs' output in files, and in an S3-compatible bucket.

use super::*;
use crate::model::OutputStore;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Objects = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// A small S3 stand-in: keeps objects by path, checks every request is signed with the
/// test key and carries the body's SHA-256, and fails PUTs while `fail` is set.
async fn fake_s3() -> (String, Objects, Arc<Mutex<bool>>) {
    let objects: Objects = Arc::default();
    let fail = Arc::new(Mutex::new(false));
    let (o, f) = (objects.clone(), fail.clone());
    let app = Router::new().fallback(move |method: axum::http::Method, uri: axum::http::Uri, headers: axum::http::HeaderMap, body: axum::body::Bytes| {
        let (o, f) = (o.clone(), f.clone());
        async move {
            let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
            let hash = headers.get("x-amz-content-sha256").and_then(|v| v.to_str().ok()).unwrap_or("");
            if !auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIDTEST/") || hash != crate::sigv4::sha256_hex(&body) {
                return (StatusCode::FORBIDDEN, "<Error><Code>SignatureDoesNotMatch</Code><Message>bad signature</Message></Error>".as_bytes().to_vec());
            }
            let key = uri.path().to_string();
            match method.as_str() {
                "PUT" if *f.lock().unwrap() => (StatusCode::INTERNAL_SERVER_ERROR, b"<Error><Code>InternalError</Code></Error>".to_vec()),
                "PUT" => {
                    o.lock().unwrap().insert(key, body.to_vec());
                    (StatusCode::OK, vec![])
                }
                "GET" => match o.lock().unwrap().get(&key) {
                    Some(b) => (StatusCode::OK, b.clone()),
                    None => (StatusCode::NOT_FOUND, b"<Error><Code>NoSuchKey</Code></Error>".to_vec()),
                },
                "DELETE" => {
                    o.lock().unwrap().remove(&key);
                    (StatusCode::NO_CONTENT, vec![])
                }
                _ => (StatusCode::METHOD_NOT_ALLOWED, vec![]),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), objects, fail)
}

async fn ended_run(s: &TestServer, c: &str) -> (String, Value) {
    let rb = create(s, c, json!({"name": format!("out-{}", uuid::Uuid::now_v7()), "steps": [{"name": "a", "run": "for i in 1 2 3; do echo line $i; done; echo oops >&2"}]})).await;
    let run = start(s, c, &rb).await;
    let done = wait_finished(s, c, &run).await;
    (run, done)
}

async fn keep(s: &TestServer) {
    let st = s.state.clone();
    tokio::task::spawn_blocking(move || crate::output::keep(&st)).await.unwrap();
}

async fn lines(s: &TestServer, c: &str, run: &str) -> Vec<String> {
    let r = call(&s.app, "GET", &format!("/api/v1/runs/{run}/logs"), None, Some(c), false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()["lines"].as_array().unwrap().iter().map(|l| l["line"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn ended_output_moves_to_a_file() {
    let s = server();
    let c = sign_in(&s).await;
    let (run, _) = ended_run(&s, &c).await;
    let before = lines(&s, &c, &run).await;
    assert!(before.contains(&"line 3".to_string()) && before.contains(&"oops".to_string()), "{before:?}");
    keep(&s).await;
    let stored = s.state.store.run(&run).unwrap().unwrap();
    assert_eq!(stored.output_store, Some(OutputStore::File));
    assert!(s.state.store.output_path(&run).exists() && s.state.store.runs_with_output_rows().unwrap().is_empty());
    assert_eq!(lines(&s, &c, &run).await, before, "the same lines from the file");
    let errors = call(&s.app, "GET", &format!("/api/v1/runs/{run}/logs?stream=stderr"), None, Some(&c), false).await.json();
    assert_eq!(errors["lines"][0]["line"], "oops");
    let text = call(&s.app, "GET", &format!("/api/v1/runs/{run}/logs.txt?raw=true"), None, Some(&c), false).await;
    assert!(text.body.contains("line 2\n"), "{}", text.body);
    let h = call(&s.app, "GET", "/api/v1/workspaces/default/history", None, Some(&c), false).await.json();
    assert!(h["output_bytes"].as_u64().unwrap() > 0 && h["output_lines"].as_u64().unwrap() >= 4, "{h}");
    let r = call(&s.app, "DELETE", &format!("/api/v1/runs/{run}"), None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(!s.state.store.output_path(&run).exists(), "the file goes with the run");
}

#[tokio::test]
async fn output_goes_to_the_bucket_and_comes_back() {
    let (endpoint, objects, fail) = fake_s3().await;
    let s = server();
    let c = sign_in(&s).await;
    for (name, value) in [("s3/ACCESS_KEY_ID", "AKIDTEST"), ("s3/SECRET_ACCESS_KEY", "test-secret-key-0123456789")] {
        let r = call(&s.app, "POST", "/api/v1/shared-secrets", Some(json!({"name": name, "value": value})), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
    let settings = json!({"s3": {"endpoint": endpoint, "region": "us-east-1", "bucket": "acme-runs", "prefix": "opskills/", "path_style": true, "access_key_secret": "shared/s3/ACCESS_KEY_ID", "secret_key_secret": "shared/s3/SECRET_ACCESS_KEY"}});
    let mut bad = settings.clone();
    bad["s3"]["access_key_secret"] = json!("shared/s3/MISSING");
    let r = call(&s.app, "PUT", "/api/v1/settings/output-storage", Some(bad), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/settings/output-storage/test", Some(settings.clone()), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(objects.lock().unwrap().is_empty(), "the test object is deleted again");

    // A run that ended before the bucket was set up goes there too.
    let (earlier, _) = ended_run(&s, &c).await;
    keep(&s).await;
    let r = call(&s.app, "PUT", "/api/v1/settings/output-storage", Some(settings), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (run, _) = ended_run(&s, &c).await;
    let before = lines(&s, &c, &run).await;
    keep(&s).await;
    for id in [&earlier, &run] {
        assert_eq!(s.state.store.run(id).unwrap().unwrap().output_store, Some(OutputStore::S3), "{id}");
        assert!(objects.lock().unwrap().contains_key(&format!("/acme-runs/opskills/{id}.jsonl.gz")));
        assert!(!s.state.store.output_path(id).exists(), "no local copy once it's in the bucket");
    }
    assert_eq!(lines(&s, &c, &run).await, before, "read back from the bucket");
    assert!(s.state.store.output_path(&run).exists(), "kept for a while as a copy");

    // The secrets can't go while the bucket uses them.
    let r = call(&s.app, "DELETE", "/api/v1/shared-secrets/s3/ACCESS_KEY_ID", None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("Output storage"), "{}", r.body);

    // A failed upload is kept on disk and tried again later.
    *fail.lock().unwrap() = true;
    let (third, _) = ended_run(&s, &c).await;
    keep(&s).await;
    assert_eq!(s.state.store.run(&third).unwrap().unwrap().output_store, Some(OutputStore::File));
    assert!(lines(&s, &c, &third).await.contains(&"line 3".to_string()), "still readable from the file");
    let st = call(&s.app, "GET", "/api/v1/settings/output-storage", None, Some(&c), false).await.json();
    assert_eq!((st["runs"]["s3"].as_u64(), st["runs"]["file"].as_u64(), st["pending_uploads"].as_u64()), (Some(2), Some(1), Some(1)), "{st}");
    assert!(st["last_error"]["error"].as_str().unwrap_or("").contains("InternalError"), "{st}");
    *fail.lock().unwrap() = false;

    // Deleting a run deletes its object.
    let r = call(&s.app, "DELETE", &format!("/api/v1/runs/{run}"), None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let key = format!("/acme-runs/opskills/{run}.jsonl.gz");
    for _ in 0..200 {
        if !objects.lock().unwrap().contains_key(&key) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!objects.lock().unwrap().contains_key(&key), "object deleted");

    // Back to the data folder: output in the bucket can't be read until it's set up again.
    let r = call(&s.app, "DELETE", "/api/v1/settings/output-storage", None, Some(&c), true).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let _ = std::fs::remove_file(s.state.store.output_path(&earlier));
    let r = call(&s.app, "GET", &format!("/api/v1/runs/{earlier}/logs"), None, Some(&c), false).await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY);
    assert!(r.body.contains("isn't set up anymore"), "{}", r.body);
}
