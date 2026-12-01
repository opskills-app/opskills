//! File inputs: a file uploaded for a run, put in the work folder of every host of the
//! run before its first step, and removed when the run ends.

use base64::Engine;

use super::*;

/// Upload `bytes` as `name` for a run of `runbook`.
async fn upload(s: &TestServer, cookie: &str, runbook: &str, name: &str, bytes: &[u8]) -> Reply {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/runbooks/{runbook}/files?name={}", name.replace(' ', "%20").replace('/', "%2F")))
        .header(header::COOKIE, cookie)
        .header("x-opskills-request", "1")
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(bytes.to_vec()))
        .unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Reply { status, cookie: None, body: String::from_utf8_lossy(&bytes).into() }
}

/// The id of a fresh upload.
async fn uploaded(s: &TestServer, cookie: &str, runbook: &str, name: &str, bytes: &[u8]) -> String {
    let r = upload(s, cookie, runbook, name, bytes).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.json()["id"].as_str().unwrap().to_string()
}

/// The files the server keeps for runs now.
fn kept(s: &TestServer) -> usize {
    std::fs::read_dir(s.dir.join("uploads")).map(|d| d.flatten().filter(|e| !e.file_name().to_string_lossy().ends_with(".json")).count()).unwrap_or(0)
}

const SHA_OF_HELLO: &str = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";

#[tokio::test]
async fn a_file_given_to_a_run_is_there_for_its_steps_and_gone_after() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(
        &s,
        &c,
        json!({"name": "Install a package", "inputs": [{"name": "pkg", "label": "Package", "type": "file", "required": true}, {"name": "notes", "type": "file"}], "steps": [
            {"name": "Read it", "run": "cat {{ inputs.pkg }}; echo \"var=$OPSKILLS_INPUT_PKG\""},
            {"name": "About it", "run": "echo name={{ inputs.pkg.name }} size={{ inputs.pkg.size }} sha={{ inputs.pkg.sha256 }}; stat -c 'mode=%a' {{ inputs.pkg }} 2>/dev/null || stat -f 'mode=%Lp' {{ inputs.pkg }}"},
            {"name": "The other", "run": "test -z {{ inputs.notes }} && test -z {{ inputs.notes.name }} && echo no-notes; echo \"notes=[$OPSKILLS_INPUT_NOTES]\""},
        ]}),
    )
    .await;
    let got = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}"), None, Some(&c), false).await.json();
    assert_eq!(got["inputs"][0]["type"], "file");

    // The upload answers with what it kept; the name is the file's own, without folders.
    let r = upload(&s, &c, &rb, "../../tmp/shop 2.8.1 (final).tgz", b"hello\n").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let up = r.json();
    assert_eq!((up["name"].as_str(), up["size"].as_u64(), up["sha256"].as_str()), (Some("shop 2.8.1 (final).tgz"), Some(6), Some(SHA_OF_HELLO)), "{up}");
    assert!(up["expires_at"].as_u64().unwrap() > crate::model::now_ms() + 3_500_000);
    let id = up["id"].as_str().unwrap().to_string();
    assert_eq!(kept(&s), 1);

    let r = start_with(&s, &c, &rb, json!({"inputs": {"pkg": id}})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let run = r.json()["id"].as_str().unwrap().to_string();
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{lines:?}");
    // The run knows the file by its name; the steps got its content, its path and what is known about it.
    assert_eq!(done["inputs"]["pkg"], "shop 2.8.1 (final).tgz");
    assert_eq!(done["files"], json!([{"input": "pkg", "name": "shop 2.8.1 (final).tgz", "size": 6, "sha256": SHA_OF_HELLO}]));
    assert!(lines.iter().any(|l| l == "hello"), "{lines:?}");
    let var = lines.iter().find(|l| l.starts_with("var=")).unwrap();
    assert!(var.ends_with(&format!("/{run}/.opskills-files/pkg/shop_2.8.1__final_.tgz")) && var.starts_with("var=/"), "{var}");
    assert!(lines.iter().any(|l| l == &format!("name=shop 2.8.1 (final).tgz size=6 sha={SHA_OF_HELLO}")), "{lines:?}");
    assert!(lines.iter().any(|l| l == "mode=600"), "only the run's user reads it: {lines:?}");
    assert!(lines.iter().any(|l| l == "Put the run's file in the work folder: shop 2.8.1 (final).tgz (6 bytes)."), "{lines:?}");
    assert!(lines.iter().any(|l| l == "no-notes") && lines.iter().any(|l| l == "notes=[]"), "a file not given is empty: {lines:?}");
    // The run is over: its file is gone, from the server and from where the steps ran.
    assert_eq!(kept(&s), 0);
    assert!(!std::path::Path::new(var.trim_start_matches("var=")).exists());
    // And can't be used again.
    let r = start_with(&s, &c, &rb, json!({"inputs": {"pkg": id}})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("Package: ") && r.body.contains("Upload it again."), "{}", r.body);

    // What isn't an upload of this runbook isn't taken.
    let other = create(&s, &c, json!({"name": "Another", "inputs": [{"name": "pkg", "type": "file"}], "steps": [{"name": "a", "run": "true"}]})).await;
    let elsewhere = uploaded(&s, &c, &other, "x.txt", b"x").await;
    for (value, why) in [(json!(elsewhere), "isn't a file that was uploaded for this runbook"), (json!("/etc/passwd"), "Package is a file: upload it first"), (json!(""), "Package is required."), (json!(7), "Package is a file")] {
        let r = start_with(&s, &c, &rb, json!({"inputs": {"pkg": value}})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{value}: {}", r.body);
        assert!(r.body.contains(why), "{value}: {}", r.body);
    }
    assert_eq!(kept(&s), 1, "a refused start takes nothing");

    // Two files for one run, and a retry asks for the file again.
    let failing = create(&s, &c, json!({"name": "Fails", "inputs": [{"name": "a", "type": "file", "required": true}, {"name": "b", "type": "file"}, {"name": "note", "default": "x"}], "steps": [{"name": "s", "run": "cat {{ inputs.a }} {{ inputs.b }}; exit 1"}]})).await;
    let (a, b) = (uploaded(&s, &c, &failing, "a.txt", b"first ").await, uploaded(&s, &c, &failing, "b.txt", b"second\n").await);
    let r = start_with(&s, &c, &failing, json!({"inputs": {"a": a, "b": b, "note": "kept"}})).await;
    let run = r.json()["id"].as_str().unwrap().to_string();
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!((done["status"].as_str(), done["files"].as_array().unwrap().len()), (Some("failed"), 2));
    assert!(log_lines(&s, &c, &run).await.iter().any(|l| l == "first second"));
    let retry = call(&s.app, "POST", &format!("/api/v1/runs/{run}/retry"), None, Some(&c), true).await;
    assert_eq!(retry.status, StatusCode::BAD_REQUEST, "{}", retry.body);
    assert!(retry.body.contains("a is required."), "{}", retry.body);
    let again = uploaded(&s, &c, &failing, "a.txt", b"again\n").await;
    let retry = call(&s.app, "POST", &format!("/api/v1/runs/{run}/retry"), Some(json!({"inputs": {"a": again}})), Some(&c), true).await;
    assert_eq!(retry.status, StatusCode::CREATED, "{}", retry.body);
    let second = wait_finished(&s, &c, retry.json()["id"].as_str().unwrap()).await;
    assert_eq!((second["inputs"]["a"].as_str(), second["inputs"]["note"].as_str(), second["inputs"]["b"].as_str()), (Some("a.txt"), Some("kept"), Some("")), "{second}");
}

#[tokio::test]
async fn uploads_are_checked_and_file_inputs_too() {
    let s = server_with(|cfg| cfg.runs.max_file_mb = 1);
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({"name": "Takes a file", "one_at_a_time": true, "inputs": [{"name": "f", "type": "file"}], "steps": [{"name": "a", "run": "sleep 0.4"}]})).await;
    let plain = create(&s, &c, json!({"name": "Takes none", "steps": [{"name": "a", "run": "true"}]})).await;
    assert_eq!(call(&s.app, "GET", "/api/v1/system", None, None, false).await.json()["max_file_mb"], 1);

    let r = upload(&s, &c, &plain, "x", b"x").await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body.contains("has no file input"), "{}", r.body);
    assert_eq!(upload(&s, &c, &rb, "x", b"").await.status, StatusCode::BAD_REQUEST);
    let r = upload(&s, &c, &rb, "big", &vec![7u8; 1024 * 1024 + 1]).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert!(r.body.contains("larger than 1 MB"), "{}", r.body);
    assert_eq!(upload(&s, &c, &rb, "fits", &vec![7u8; 1024 * 1024]).await.status, StatusCode::CREATED);
    assert_eq!(upload(&s, &c, "00000000-0000-0000-0000-000000000000", "x", b"x").await.status, StatusCode::NOT_FOUND);
    // Starting takes a role that can start the runbook; a Viewer can't give it a file.
    let viewer = user_with_role(&s, &c, "vera", "viewer").await;
    assert_eq!(upload(&s, &viewer, &rb, "x", b"x").await.status, StatusCode::FORBIDDEN);
    let operator = user_with_role(&s, &c, "omar", "operator").await;
    let from_omar = uploaded(&s, &operator, &rb, "x", b"x").await;

    // A start that is refused because a run is going leaves the file for the next try.
    let first = uploaded(&s, &c, &rb, "one", b"1").await;
    let r = start_with(&s, &c, &rb, json!({"inputs": {"f": first}})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let busy = start_with(&s, &operator, &rb, json!({"inputs": {"f": from_omar}})).await;
    assert_eq!(busy.status, StatusCode::CONFLICT, "{}", busy.body);
    wait_finished(&s, &c, r.json()["id"].as_str().unwrap()).await;
    let r = start_with(&s, &operator, &rb, json!({"inputs": {"f": from_omar}})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    wait_finished(&s, &c, r.json()["id"].as_str().unwrap()).await;

    // What a file input can't have, and what can't give one.
    for (body, why) in [
        (json!({"name": "x", "inputs": [{"name": "f", "type": "file", "default": "a.txt"}], "steps": [{"name": "a", "run": "true"}]}), "a file input can't have a default"),
        (json!({"name": "x", "inputs": [{"name": "f", "type": "file", "pattern": ".*"}], "steps": [{"name": "a", "run": "true"}]}), "only text and secret inputs can have a pattern"),
        (json!({"name": "x", "inputs": [{"name": "f", "type": "file", "choices": ["a"]}], "steps": [{"name": "a", "run": "true"}]}), "only choice inputs have choices"),
        (json!({"name": "x", "inputs": [{"name": "f"}], "steps": [{"name": "a", "run": "echo {{ inputs.f.name }}"}]}), "{{ inputs.f.name }} is not a known value"),
        (json!({"name": "x", "inputs": [{"name": "f", "type": "file", "required": true}], "schedules": [{"cron": "@daily"}], "steps": [{"name": "a", "run": "true"}]}), "a schedule has nobody to give the file"),
        (json!({"name": "x", "inputs": [{"name": "f", "type": "file"}], "schedules": [{"cron": "@daily", "inputs": {"f": "x"}}], "steps": [{"name": "a", "run": "true"}]}), "a schedule can't give a file"),
        (json!({"name": "x", "inputs": (0..6).map(|n| json!({"name": format!("f{n}"), "type": "file"})).collect::<Vec<_>>(), "steps": [{"name": "a", "run": "true"}]}), "at most 5 file inputs"),
    ] {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(body.clone()), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.body);
        assert!(r.body.contains(why), "{why}: {}", r.body);
    }
    // A schedule is fine when the file is optional: the run then has none.
    let nightly = create(&s, &c, json!({"name": "Nightly", "inputs": [{"name": "f", "type": "file"}], "schedules": [{"cron": "@daily"}], "steps": [{"name": "a", "run": "true"}]})).await;
    assert!(!nightly.is_empty());
}

#[tokio::test]
async fn a_host_with_the_agent_gets_the_file_before_its_first_step() {
    let s = server();
    let c = sign_in(&s).await;
    let enroll = |name: &'static str, version: &'static str| {
        let (s, c) = (&s, &c);
        async move {
            let t = call(&s.app, "POST", "/api/v1/hosts/enrollment-tokens", None, Some(c), true).await;
            let token = t.json()["token"].as_str().unwrap().to_string();
            let info = json!({"hostname": format!("{name}.internal"), "os": "Debian GNU/Linux 13 (trixie)", "arch": "amd64", "version": version});
            let r = agent_call(&s.app, "/api/v1/agent/enroll", json!({"token": token, "info": info, "name": name, "tags": [name]}), None).await;
            let auth = format!("Bearer {}.{}", r.json()["host_id"].as_str().unwrap(), r.json()["secret"].as_str().unwrap());
            let _ = tokio::time::timeout(Duration::from_millis(200), agent_call(&s.app, "/api/v1/agent/poll", info.clone(), Some(&auth))).await;
            (auth, info)
        }
    };
    let (auth, info) = enroll("web-1", "0.38.0").await;
    let rb = create(&s, &c, json!({"name": "Install", "targets": {"tags": ["web-1"]}, "inputs": [{"name": "pkg", "type": "file", "required": true}], "steps": [{"name": "Install", "run": "install {{ inputs.pkg }}"}, {"name": "Check", "run": "true"}]})).await;
    let id = uploaded(&s, &c, &rb, "shop.tgz", b"the bytes of a package").await;
    let r = start_with(&s, &c, &rb, json!({"inputs": {"pkg": id}})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let run = r.json()["id"].as_str().unwrap().to_string();
    let next = || async {
        let job = agent_call(&s.app, "/api/v1/agent/poll", info.clone(), Some(&auth)).await;
        assert_eq!(job.status, StatusCode::OK, "{}", job.body);
        job.json()
    };
    let finish = |job: Value, lines: Value, code: i32| {
        let (s, auth) = (&s, &auth);
        async move {
            let id = job["id"].as_str().unwrap().to_string();
            agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/output"), json!({"lines": lines}), Some(auth)).await;
            agent_call(&s.app, &format!("/api/v1/agent/jobs/{id}/finish"), json!({"end": "exited", "exit_code": code}), Some(auth)).await;
        }
    };
    // First a step of the server's own: it carries the file, writes it in the run's
    // folder and says where that is.
    let put = next().await;
    assert_eq!((put["run_id"].as_str(), put["step"].as_u64(), put["last"].as_bool(), put["keep_on_failure"].as_bool()), (Some(run.as_str()), Some(0), Some(false), Some(true)), "{put}");
    assert_eq!(put["command"], "umask 077; mkdir -p '.opskills-files/pkg' && cat > '.opskills-files/pkg/shop.tgz' && pwd");
    assert_eq!(base64::engine::general_purpose::STANDARD.decode(put["stdin"].as_str().unwrap()).unwrap(), b"the bytes of a package");
    let folder = format!("/var/lib/opskills-agent/work/{run}");
    finish(put, json!([{"stream": "stdout", "line": folder}]), 0).await;
    // Then the runbook's steps, with the file's path on that host.
    let step = next().await;
    let path = format!("{folder}/.opskills-files/pkg/shop.tgz");
    assert_eq!(step["command"], format!("install '{path}'"));
    assert!(step["env"].as_array().unwrap().iter().any(|kv| kv[0] == "OPSKILLS_INPUT_PKG" && kv[1] == path), "{step}");
    finish(step, json!([]), 0).await;
    let last = next().await;
    assert_eq!(last["last"], true);
    finish(last, json!([]), 0).await;
    // And a last one of the server's, so the folder with the file goes whatever happened.
    let clean = next().await;
    assert_eq!((clean["command"].as_str(), clean["last"].as_bool(), clean["run_id"].as_str()), (Some("true"), Some(true), Some(run.as_str())), "{clean}");
    finish(clean, json!([]), 0).await;
    let done = wait_finished(&s, &c, &run).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert!(log_lines(&s, &c, &run).await.iter().any(|l| l == "Put the run's file in the work folder: shop.tgz (22 bytes)."));
    assert_eq!(kept(&s), 0);

    // An agent from before 0.33 can't take a file: the host fails and says what to do.
    let (_old_auth, _) = enroll("old-1", "0.32.0").await;
    let old = create(&s, &c, json!({"name": "On an old agent", "targets": {"tags": ["old-1"]}, "inputs": [{"name": "pkg", "type": "file"}], "steps": [{"name": "a", "run": "true"}]})).await;
    let id = uploaded(&s, &c, &old, "shop.tgz", b"x").await;
    let r = start_with(&s, &c, &old, json!({"inputs": {"pkg": id}})).await;
    let run = r.json()["id"].as_str().unwrap().to_string();
    let done = wait_finished(&s, &c, &run).await;
    let lines = log_lines(&s, &c, &run).await;
    assert_eq!((done["status"].as_str(), done["steps"][0]["status"].as_str()), (Some("failed"), Some("skipped")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("The file shop.tgz couldn't be put on old-1: the agent there is version 0.32.0, and a file for a run needs 0.33.0 or later")), "{lines:?}");
    // Without a file, the same runbook runs there as it always did.
    let r = start_with(&s, &c, &old, json!({})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    call(&s.app, "POST", &format!("/api/v1/runs/{}/cancel", r.json()["id"].as_str().unwrap()), None, Some(&c), true).await;
}
