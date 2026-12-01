//! Runbooks as files: slugs, the YAML a runbook is written as, and importing files.

use super::*;

async fn new_workspace(s: &TestServer, admin: &str, slug: &str) {
    let r = call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"slug": slug, "name": slug})), Some(admin), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
}

/// Send text as it is, the way `curl --data-binary @file` does.
async fn send_text(s: &TestServer, cookie: &str, path: &str, text: &str) -> Reply {
    let req = Request::builder().method("POST").uri(path).header(header::COOKIE, cookie).header("x-opskills-request", "1").header(header::CONTENT_TYPE, "application/yaml").body(Body::from(text.to_string())).unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Reply { status, cookie: None, body: String::from_utf8_lossy(&bytes).into() }
}

async fn import(s: &TestServer, cookie: &str, query: &str, files: &[(&str, &str)]) -> Reply {
    let files: Vec<Value> = files.iter().map(|(name, content)| json!({"name": name, "content": content})).collect();
    call(&s.app, "POST", &format!("/api/v1/runbooks/import{query}"), Some(json!({"files": files})), Some(cookie), true).await
}

async fn export(s: &TestServer, cookie: &str, id: &str) -> String {
    let r = call(&s.app, "GET", &format!("/api/v1/runbooks/{id}/export"), None, Some(cookie), false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.body
}

async fn runbook(s: &TestServer, cookie: &str, id: &str) -> Value {
    call(&s.app, "GET", &format!("/api/v1/runbooks/{id}"), None, Some(cookie), false).await.json()
}

/// `(action, slug)` of every runbook in an import's answer.
fn actions(report: &Value) -> Vec<(String, String)> {
    report["runbooks"].as_array().unwrap().iter().map(|r| (r["action"].as_str().unwrap().to_string(), r["slug"].as_str().unwrap_or_default().to_string())).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

const SIMPLE: &str = "opskills: runbook/v1\nslug: restart-web\nname: Restart web\nsteps:\n  - name: Restart\n    run: systemctl restart nginx\n";

#[tokio::test]
async fn every_runbook_has_a_slug_that_is_unique_in_its_workspace() {
    let s = server();
    let c = sign_in(&s).await;
    let steps = json!([{"name": "a", "run": "true"}]);
    let slug_of = |v: &Value| v["slug"].as_str().unwrap().to_string();

    // Made from the name; a second runbook of the same name gets a number.
    let a = create(&s, &c, json!({"name": "Restart the Web service!", "steps": steps})).await;
    assert_eq!(slug_of(&runbook(&s, &c, &a).await), "restart-the-web-service");
    let b = create(&s, &c, json!({"name": "Restart the web service", "steps": steps})).await;
    assert_eq!(slug_of(&runbook(&s, &c, &b).await), "restart-the-web-service-2");
    // A name with nothing to go by, and one that is too long.
    let d = create(&s, &c, json!({"name": "部署", "steps": steps})).await;
    assert_eq!(slug_of(&runbook(&s, &c, &d).await), "runbook");
    let long = create(&s, &c, json!({"name": "a".repeat(40) + " " + &"b".repeat(40), "steps": steps})).await;
    assert_eq!(slug_of(&runbook(&s, &c, &long).await), format!("{}-{}", "a".repeat(40), "b".repeat(19)));

    // Chosen by hand: checked, and refused when taken.
    let e = create(&s, &c, json!({"name": "Drain", "slug": "drain-web", "steps": steps})).await;
    assert_eq!(slug_of(&runbook(&s, &c, &e).await), "drain-web");
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Other", "slug": "drain-web", "steps": steps})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("already has the slug drain-web"), "{}", r.body);
    for bad in ["Drain Web", "drain_web", "-drain", "drain--web", "drain-", &"x".repeat(61)] {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "Other", "slug": bad, "steps": steps})), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
        assert!(r.body.contains("lower case letters, digits and dashes"), "{}", r.body);
    }

    // A new name keeps the slug; a save without a slug keeps it too; it changes only when asked.
    let r = call(&s.app, "PUT", &format!("/api/v1/runbooks/{e}"), Some(json!({"name": "Drain the pool", "steps": steps})), Some(&c), true).await;
    assert_eq!((r.status, slug_of(&r.json())), (StatusCode::OK, "drain-web".to_string()), "{}", r.body);
    let r = call(&s.app, "PUT", &format!("/api/v1/runbooks/{e}"), Some(json!({"name": "Drain the pool", "slug": "drain-pool", "steps": steps})), Some(&c), true).await;
    assert_eq!((r.status, slug_of(&r.json())), (StatusCode::OK, "drain-pool".to_string()), "{}", r.body);
    let r = call(&s.app, "PUT", &format!("/api/v1/runbooks/{e}"), Some(json!({"name": "Drain the pool", "slug": "runbook", "steps": steps})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let audit = call(&s.app, "GET", "/api/v1/audit?limit=5", None, Some(&c), false).await.json();
    assert_eq!(audit["events"][0]["detail"], "slug changed from drain-web to drain-pool");

    // Another workspace has its own slugs.
    new_workspace(&s, &c, "ops").await;
    let r = call(&s.app, "POST", "/api/v1/runbooks?workspace=ops", Some(json!({"name": "Other", "slug": "drain-pool", "steps": steps})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
}

#[test]
fn a_database_from_0_28_gets_a_slug_for_every_runbook() {
    let dir = std::env::temp_dir().join(format!("opskills-it-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("opskills.redb");
    let t = |name: &'static str| redb::TableDefinition::<&str, &str>::new(name);
    {
        let db = redb::Database::create(&path).unwrap();
        let w = db.begin_write().unwrap();
        w.open_table(t("meta")).unwrap().insert("schema_version", "11").unwrap();
        w.open_table(t("workspaces")).unwrap().insert("ops", json!({"slug": "ops", "name": "Ops", "description": "", "created_at": 1}).to_string().as_str()).unwrap();
        {
            let mut runbooks = w.open_table(t("runbooks")).unwrap();
            // As 0.28 stored them: no slug. Two share a name, one is in another workspace,
            // one is from before workspaces and names none.
            for (id, name, workspace, created) in [("r3", "Restart web", Some("default"), 30), ("r1", "Restart web", Some("default"), 10), ("r2", "Restart web", Some("ops"), 20), ("r4", "Über-Deploy: v2", None, 40)] {
                let mut rb = json!({"id": id, "name": name, "description": "", "tags": [], "steps": [{"name": "a", "run": "true", "retries": 2}], "timeout_seconds": 600, "created_at": created, "updated_at": created, "left_by_an_older_version": true});
                if let Some(ws) = workspace {
                    rb["workspace"] = json!(ws);
                }
                runbooks.insert(id, rb.to_string().as_str()).unwrap();
            }
        }
        w.commit().unwrap();
    }
    let store = crate::store::Store::open(&path, &dir).unwrap();
    assert_eq!(store.schema_version().unwrap(), crate::store::SCHEMA_VERSION);
    let backups: Vec<String> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.contains("-backup-")).collect();
    assert!(backups.len() == 1 && backups[0].starts_with("opskills.redb.schema-11-backup-"), "{backups:?}");
    let slug = |id: &str| store.runbook(id).unwrap().unwrap().slug;
    // The one created first keeps the plain slug.
    assert_eq!((slug("r1"), slug("r3"), slug("r2"), slug("r4")), ("restart-web".into(), "restart-web-2".into(), "restart-web".into(), "ber-deploy-v2".into()));
    // Nothing else about a runbook changed.
    let rb = store.runbook("r3").unwrap().unwrap();
    assert_eq!((rb.name.as_str(), rb.steps[0].retries, rb.created_at), ("Restart web", 2, 30));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A runbook that uses every field a runbook has.
fn everything(host: &str, drain: &str) -> Value {
    json!({
        "name": "Deploy the shop",
        "description": "Rolls out a version: drain, deploy, check.",
        "tags": ["deploy", "shop"],
        "enabled": false,
        "one_at_a_time": true,
        "targets": {"hosts": [host, "local"], "tags": ["web"], "filter": "tags:web !name:db-*", "pick": 5},
        "rollout": {"mode": "batches", "batch_size": "25%", "canary": 1, "pause_seconds": 30, "on_host_failure": "continue", "order_by": "rack", "order": "descending"},
        "inputs": [
            {"name": "version", "label": "Version", "description": "The release to deploy.", "required": true, "pattern": "[0-9]+\\.[0-9]+\\.[0-9]+"},
            {"name": "env", "type": "choice", "choices": ["staging", "production"], "default": "staging"},
            {"name": "replicas", "type": "number", "default": "3"},
            {"name": "notify", "type": "boolean", "default": "true"},
            {"name": "ticket", "type": "secret"},
            {"name": "note", "default": ""}
        ],
        "secrets": ["DEPLOY_KEY", "{{ inputs.env }}/DB_PASSWORD"],
        "steps": [
            {"id": "drain", "name": "Drain", "call": {"runbook": drain, "inputs": {"pool": "{{ inputs.env }}"}}},
            {"name": "Approve", "approval": {"message": "Deploy {{ inputs.version }}?", "role": "editor", "users": ["maria"], "required": 2, "timeout_seconds": 3600, "allow_starter": true}},
            {"name": "Write config", "copy": {"to": "/etc/shop/app.conf", "content": "version={{ inputs.version }}\nreplicas={{ inputs.replicas }}\n", "mode": "0640"}},
            {"name": "Write key", "copy": {"to": "/etc/shop/key", "secret": "DEPLOY_KEY"}},
            {"name": "Nothing to do", "end": {"message": "Already at {{ inputs.version }}."}, "when": [
                {"value": "{{ inputs.version }}", "op": "equals", "to": "{{ shared.installed }}"},
                {"runbook": "drain-web", "op": "not_equals", "to": "running"},
                {"value": "{{ steps.drain.status }}", "op": "not_empty"}
            ]},
            {"id": "deploy", "name": "Deploy", "run": "set -e\n./deploy.sh \"{{ inputs.version }}\"\n\necho \"::output url=https://shop.acme.example/{{ inputs.version }}\"\n", "timeout_seconds": 900, "retries": 2, "retry_delay_seconds": 30, "continue_on_error": true,
             "capture": [{"name": "commit", "regex": "commit ([0-9a-f]{7,40})"}, {"name": "build", "json": "build.id", "shared": true}],
             "output": {"quiet": "not_matching", "quiet_pattern": "^(commit|warning|error)", "highlight": [{"pattern": "warning"}, {"pattern": "(error): (.*)", "color": "red"}], "view": "markdown"}},
            {"name": "Tell the load balancer", "http": {"method": "POST", "url": "https://lb.acme.example/pools/{{ inputs.env }}", "headers": {"Authorization": "Bearer {{ secrets.DEPLOY_KEY }}", "Content-Type": "application/json"}, "body": "{\"url\": \"{{ steps.deploy.outputs.url }}\"}", "expect": [200, 204], "follow_redirects": true}},
            {"name": "Ask the load balancer", "http": {"url": "https://lb.acme.example/health"}},
            {"name": "Check", "run": "curl -fsS {{ steps.deploy.outputs.url }}/health"},
            {"name": "Wait for a yes", "approval": {}},
            {"name": "Refresh the inventory", "refresh": {"sources": ["Cloud", "Racks"]}},
            {"name": "Refresh everything", "refresh": {}},
            {"name": "Stop everything", "end": {"status": "failed", "scope": "run"}, "when": [{"value": "{{ steps.deploy.status }}", "op": "equals", "to": "failed"}]}
        ],
        "on_step_failure": "finish_then_fail",
        "timeout_seconds": 300,
        "run_timeout_seconds": 7200,
        "output_limit": {"lines": 5000, "action": "fail"},
        "exact_order": true,
        "mask": ["token=\\S+"],
        "highlight": [{"pattern": "FAILED|fatal", "color": "red"}, {"pattern": "changed=[1-9]\\d*", "color": "blue"}],
        "schedules": [
            {"name": "Nightly", "cron": "15 3 * * *", "timezone": "Europe/Berlin", "inputs": {"version": "1.2.3"}},
            {"name": "Once", "at": 4_102_444_800_000u64, "enabled": false, "inputs": {"version": "2.0.0", "env": "production"}},
            {"cron": "@daily", "inputs": {"version": "1.2.3"}}
        ],
        "notifications": [
            {"on": ["failed", "slow"], "slow_after_seconds": 600, "email": ["ops@acme.example"]},
            {"on": ["started", "succeeded"], "webhook": "{{ secrets.CHAT_URL }}", "headers": [{"name": "X-Team", "value": "shop"}], "auth": {"type": "bearer", "secret": "DEPLOY_KEY"}, "body": "{\"text\": \"{{ runbook.name }} {{ run.status }}\"}", "enabled": false},
            {"on": ["waiting"], "webhook": "https://chat.acme.example/hooks/abc", "auth": {"type": "basic", "username": "bot", "secret": "DEPLOY_KEY"}}
        ]
    })
}

/// The file of `everything`, exactly.
const EVERYTHING: &str = include_str!("everything.yaml");

#[tokio::test]
async fn a_runbook_that_uses_everything_comes_back_from_its_file_the_same() {
    let s = server();
    let c = sign_in(&s).await;
    let (host, _) = enroll(&s, &c, "web-1", json!(["web"])).await;
    for name in ["DEPLOY_KEY", "CHAT_URL", "staging/DB_PASSWORD", "production/DB_PASSWORD"] {
        assert_eq!(add_secret(&s, &c, name, "a-value").await.status, StatusCode::CREATED);
    }
    let drain = create(&s, &c, json!({"name": "Drain web", "inputs": [{"name": "pool"}], "steps": [{"name": "Drain", "run": "drain {{ inputs.pool }}"}]})).await;
    let id = create(&s, &c, everything(&host, &drain)).await;

    let file = export(&s, &c, &id).await;
    assert_eq!(file, EVERYTHING, "\n{file}");
    let r = call(&s.app, "GET", &format!("/api/v1/runbooks/{id}/export"), None, Some(&c), false).await;
    assert_eq!(r.status, StatusCode::OK);

    // Taken back in where it came from, nothing changes: not as a check, not for real.
    let before = runbook(&s, &c, &id).await;
    for query in ["?check=true", ""] {
        let r = import(&s, &c, query, &[("deploy-the-shop.yaml", &file)]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(actions(&r.json()), pairs(&[("unchanged", "deploy-the-shop")]), "{}", r.body);
    }
    assert_eq!(runbook(&s, &c, &id).await, before);

    // The whole workspace as one file, taken in by another workspace with the same host
    // and secrets, and written out again: the same bytes.
    let all = call(&s.app, "GET", "/api/v1/runbooks/export", None, Some(&c), false).await;
    assert_eq!(all.status, StatusCode::OK);
    assert_eq!(all.body, format!("---\n{file}---\n{}", export(&s, &c, &drain).await));
    new_workspace(&s, &c, "ops").await;
    assert_eq!(call(&s.app, "PUT", &format!("/api/v1/hosts/{host}/workspaces/ops"), None, Some(&c), true).await.status, StatusCode::OK);
    for name in ["DEPLOY_KEY", "CHAT_URL", "staging/DB_PASSWORD", "production/DB_PASSWORD"] {
        let r = call(&s.app, "POST", "/api/v1/secrets?workspace=ops", Some(json!({"name": name, "kind": "password", "description": "", "value": "another-value"})), Some(&c), true).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
    let r = send_text(&s, &c, "/api/v1/runbooks/import?workspace=ops&enable_schedules=true", &all.body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(actions(&r.json()), pairs(&[("create", "deploy-the-shop"), ("create", "drain-web")]), "{}", r.body);
    let again = call(&s.app, "GET", "/api/v1/runbooks/export?workspace=ops", None, Some(&c), false).await;
    assert_eq!(again.body, all.body);
    // It is a runbook of its own there: its own id, and the call goes to that workspace's copy.
    let copies = call(&s.app, "GET", "/api/v1/runbooks?workspace=ops", None, Some(&c), false).await.json();
    let copy = copies.as_array().unwrap().iter().find(|r| r["slug"] == "deploy-the-shop").unwrap().clone();
    let drain_copy = copies.as_array().unwrap().iter().find(|r| r["slug"] == "drain-web").unwrap()["id"].clone();
    assert_ne!(copy["id"], json!(id));
    assert_eq!(copy["steps"][0]["call"]["runbook"], drain_copy);
    assert_ne!(drain_copy, json!(drain));
    assert_eq!(copy["targets"]["hosts"], json!([host, "local"]));
    // Apart from what a server makes up, it is the runbook it was.
    let strip = |v: &Value| {
        let mut v = v.clone();
        for key in ["id", "workspace", "created_at", "updated_at"] {
            v.as_object_mut().unwrap().remove(key);
        }
        v["steps"][0]["call"]["runbook"] = json!("");
        for list in ["schedules", "notifications"] {
            for item in v[list].as_array_mut().unwrap() {
                item["id"] = json!("");
            }
        }
        v
    };
    assert_eq!(strip(&copy), strip(&before));
}

#[tokio::test]
async fn an_import_says_what_it_would_do_and_then_does_all_of_it_or_nothing() {
    let s = server();
    let c = sign_in(&s).await;
    let existing = create(&s, &c, json!({"name": "Restart web", "steps": [{"name": "Restart", "run": "systemctl restart nginx"}], "schedules": [{"name": "Nightly", "cron": "0 3 * * *"}]})).await;
    let untouched = create(&s, &c, json!({"name": "Check disk", "steps": [{"name": "Check", "run": "df -h /"}]})).await;
    let schedule_id = runbook(&s, &c, &existing).await["schedules"][0]["id"].as_str().unwrap().to_string();

    let changed = "opskills: runbook/v1\nslug: restart-web\nname: Restart web\nsteps:\n  - name: Restart\n    run: systemctl reload nginx\n    retries: 2\nschedules:\n  - name: Nightly\n    cron: 0 4 * * *\n";
    let same = "opskills: runbook/v1\nslug: check-disk\nname: Check disk\nsteps:\n  - name: Check\n    run: df -h /\n    timeout_seconds: 10m\ntimeout_seconds: 600\n".replace("    timeout_seconds: 10m\n", "");
    // The caller comes before the runbook it calls, and both are new.
    let caller = "opskills: runbook/v1\nslug: deploy\nname: Deploy\nsteps:\n  - name: Drain first\n    call:\n      runbook: drain\n      inputs:\n        pool: web\nschedules:\n  - cron: \"@hourly\"\n  - name: Off already\n    cron: \"@daily\"\n    enabled: false\n";
    let callee = "opskills: runbook/v1\nslug: drain\nname: Drain\ninputs:\n  - name: pool\n    required: true\nsteps:\n  - name: Drain\n    run: drain {{ inputs.pool }}\n";
    let broken = "opskills: runbook/v1\nslug: backup\nname: Backup\nsecrets: [BACKUP_KEY]\nsteps:\n  - name: Dump\n    run: pg_dump shop\n";
    let good: [(&str, &str); 4] = [("restart-web.yaml", changed), ("check-disk.yaml", &same), ("deploy.yaml", caller), ("drain.yaml", callee)];
    let mut all = good.to_vec();
    all.push(("backup.yaml", broken));

    // As a check: everything that would happen, and nothing does.
    let before = call(&s.app, "GET", "/api/v1/runbooks", None, Some(&c), false).await.json();
    let r = import(&s, &c, "?check=true", &all).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let report = r.json();
    assert_eq!((report["check"].clone(), report["applied"].clone()), (json!(true), json!(false)));
    assert_eq!([&report["created"], &report["updated"], &report["unchanged"], &report["refused"]], [&json!(2), &json!(1), &json!(1), &json!(1)], "{report}");
    assert_eq!(actions(&report), pairs(&[("update", "restart-web"), ("unchanged", "check-disk"), ("create", "deploy"), ("create", "drain"), ("refuse", "backup")]));
    let item = |slug: &str| report["runbooks"].as_array().unwrap().iter().find(|r| r["slug"] == slug).unwrap().clone();
    assert_eq!(item("restart-web")["file"], "restart-web.yaml");
    assert_eq!(item("restart-web")["id"], json!(existing));
    // A runbook that doesn't exist yet has no id, and neither has one that is refused.
    assert!(item("deploy")["id"].is_null() && item("backup")["id"].is_null(), "{report}");
    assert_eq!(
        item("restart-web")["diff"].as_str().unwrap(),
        "@@ -3,7 +3,8 @@\n name: Restart web\n steps:\n   - name: Restart\n-    run: systemctl restart nginx\n+    run: systemctl reload nginx\n+    retries: 2\n schedules:\n   - name: Nightly\n-    cron: \"0 3 * * *\"\n+    cron: \"0 4 * * *\"\n"
    );
    assert!(item("check-disk")["diff"].is_null() && item("deploy")["diff"].is_null());
    assert_eq!(item("deploy")["notes"], json!(["1 schedule arrives switched off. Switch it on in the runbook when you are ready."]));
    assert_eq!(item("backup")["problems"], json!(["The vault has no secret named BACKUP_KEY. Add it in the vault first."]));
    assert_eq!(call(&s.app, "GET", "/api/v1/runbooks", None, Some(&c), false).await.json(), before);

    // For real, with one runbook refused: an error that carries the report, and nothing is in.
    let r = import(&s, &c, "", &all).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert_eq!(r.json()["detail"], "Nothing was imported: 1 of 5 runbooks has a problem. Fix it and import again; either every runbook goes in or none does.");
    assert_eq!((r.json()["applied"].clone(), r.json()["refused"].clone()), (json!(false), json!(1)));
    assert_eq!(call(&s.app, "GET", "/api/v1/runbooks", None, Some(&c), false).await.json(), before);

    // Without it: all four, as the check said.
    let r = import(&s, &c, "", &good).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["applied"], json!(true));
    assert_eq!(actions(&r.json()), pairs(&[("update", "restart-web"), ("unchanged", "check-disk"), ("create", "deploy"), ("create", "drain")]));
    let updated = runbook(&s, &c, &existing).await;
    assert_eq!((updated["steps"][0]["run"].as_str(), updated["steps"][0]["retries"].as_u64()), (Some("systemctl reload nginx"), Some(2)));
    // The schedule is still the same schedule, at its new time.
    assert_eq!((updated["schedules"][0]["id"].as_str(), updated["schedules"][0]["cron"].as_str()), (Some(schedule_id.as_str()), Some("0 4 * * *")));
    // The runbook nothing changed in wasn't written.
    assert_eq!(runbook(&s, &c, &untouched).await["updated_at"], before.as_array().unwrap().iter().find(|r| r["id"] == json!(untouched)).unwrap()["updated_at"]);
    let list = call(&s.app, "GET", "/api/v1/runbooks", None, Some(&c), false).await.json();
    let by_slug = |slug: &str| list.as_array().unwrap().iter().find(|r| r["slug"] == slug).unwrap().clone();
    let (deploy, drain) = (by_slug("deploy"), by_slug("drain"));
    assert_eq!(deploy["steps"][0]["call"]["runbook"], drain["id"]);
    // The import's answer names the runbooks it made.
    assert_eq!(r.json()["runbooks"][2]["id"], deploy["id"]);
    // A new runbook's schedules arrive switched off.
    assert_eq!([&deploy["schedules"][0]["enabled"], &deploy["schedules"][1]["enabled"]], [&json!(false), &json!(false)]);

    // Who did what is in the audit log: the import, and each runbook it touched.
    let audit = call(&s.app, "GET", "/api/v1/audit?limit=4", None, Some(&c), false).await.json();
    let rows: Vec<(String, String, String)> = audit["events"].as_array().unwrap().iter().map(|e| (e["action"].as_str().unwrap().to_string(), e["target"]["name"].as_str().unwrap_or_default().to_string(), e["detail"].as_str().unwrap_or_default().to_string())).collect();
    let row = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(rows, [row("runbook.import", "", "2 created, 1 updated, 1 unchanged"), row("runbook.create", "Drain", "imported from drain.yaml"), row("runbook.create", "Deploy", "imported from deploy.yaml"), row("runbook.update", "Restart web", "imported from restart-web.yaml")]);

    // The same files again change nothing, except what a file says and the server doesn't
    // have: the schedule that arrived off is on in its file, and the file wins.
    let r = import(&s, &c, "?check=true", &good).await;
    assert_eq!(actions(&r.json()), pairs(&[("unchanged", "restart-web"), ("unchanged", "check-disk"), ("update", "deploy"), ("unchanged", "drain")]), "{}", r.body);
    assert_eq!(r.json()["runbooks"][2]["diff"].as_str().unwrap(), "@@ -9,7 +9,6 @@\n         pool: web\n schedules:\n   - cron: \"@hourly\"\n-    enabled: false\n   - name: Off already\n     cron: \"@daily\"\n     enabled: false\n");
    let r = import(&s, &c, "", &good).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let after = runbook(&s, &c, deploy["id"].as_str().unwrap()).await;
    assert_eq!([&after["schedules"][0]["enabled"], &after["schedules"][1]["enabled"]], [&json!(true), &json!(false)]);
    assert_eq!(after["schedules"][0]["id"], deploy["schedules"][0]["id"]);
    let events = |v: Value| v["events"].as_array().unwrap().len();
    let before = events(call(&s.app, "GET", "/api/v1/audit?limit=200", None, Some(&c), false).await.json());
    let r = import(&s, &c, "", &good).await;
    assert_eq!((r.json()["unchanged"].clone(), r.json()["updated"].clone(), r.json()["applied"].clone()), (json!(4), json!(0), json!(true)), "{}", r.body);
    // An import that changes nothing leaves nothing in the audit log.
    assert_eq!(events(call(&s.app, "GET", "/api/v1/audit?limit=200", None, Some(&c), false).await.json()), before);

    // Asked to, a new runbook's schedules stay as the file has them.
    let r = import(&s, &c, "?enable_schedules=true", &[("deploy-2.yaml", &caller.replace("slug: deploy", "slug: deploy-2"))]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["runbooks"][0]["notes"], json!([]));
    let list = call(&s.app, "GET", "/api/v1/runbooks", None, Some(&c), false).await.json();
    let second = list.as_array().unwrap().iter().find(|r| r["slug"] == "deploy-2").unwrap().clone();
    assert_eq!([&second["schedules"][0]["enabled"], &second["schedules"][1]["enabled"]], [&json!(true), &json!(false)]);
}

#[tokio::test]
async fn an_import_refuses_what_the_editor_would_refuse_and_says_why() {
    let s = server();
    let c = sign_in(&s).await;
    enroll(&s, &c, "web-1", json!(["web"])).await;
    enroll(&s, &c, "twin", json!([])).await;
    let problem = |r: &Reply, i: usize| r.json()["runbooks"][i]["problems"].as_array().map(|p| p.iter().map(|v| v.as_str().unwrap().to_string()).collect::<Vec<_>>().join(" | ")).unwrap_or_default();
    let with = |extra: &str| format!("{SIMPLE}{extra}");

    // Hosts go by name: one that is there, one that isn't.
    let r = import(&s, &c, "?check=true", &[("a.yaml", &with("targets:\n  hosts: [web-1, local]\n"))]).await;
    assert_eq!(actions(&r.json()), pairs(&[("create", "restart-web")]), "{}", r.body);
    let r = import(&s, &c, "?check=true", &[("a.yaml", &with("targets:\n  hosts: [web-1, db-9]\n"))]).await;
    assert_eq!(problem(&r, 0), "Targets: there is no host called db-9 in this workspace. Add it first, or target hosts by tag or with a filter.");

    // Two files, one slug; a call to a runbook that is nowhere; calls that go in a circle.
    let r = import(&s, &c, "?check=true", &[("a.yaml", SIMPLE), ("b.yaml", SIMPLE)]).await;
    assert_eq!(actions(&r.json()), pairs(&[("refuse", "restart-web"), ("refuse", "restart-web")]));
    assert_eq!(problem(&r, 0), "Another of these files has the slug restart-web too. A slug stands for one runbook.");
    let call_to = |slug: &str, to: &str| format!("opskills: runbook/v1\nslug: {slug}\nname: {slug}\nsteps:\n  - name: Call\n    call:\n      runbook: {to}\n");
    let r = import(&s, &c, "?check=true", &[("a.yaml", &call_to("a", "nowhere"))]).await;
    assert_eq!(problem(&r, 0), "Step 1: it calls the runbook nowhere, which is neither in this workspace nor among these files.");
    let r = import(&s, &c, "?check=true", &[("a.yaml", &call_to("a", "b")), ("b.yaml", &call_to("b", "a"))]).await;
    assert_eq!(actions(&r.json()), pairs(&[("refuse", "a"), ("refuse", "b")]), "{}", r.body);
    assert!(problem(&r, 0).contains("loop back to this runbook"), "{}", r.body);
    let r = import(&s, &c, "?check=true", &[("a.yaml", &call_to("a", "a"))]).await;
    assert_eq!(problem(&r, 0), "Step 1: a runbook can't call itself.");
    // A call to a file that is itself refused.
    let r = import(&s, &c, "?check=true", &[("a.yaml", &call_to("a", "b")), ("b.yaml", &with("").replace("slug: restart-web", "slug: b").replace("run: systemctl restart nginx", "run: \"{{ inputs.nope }}\""))]).await;
    assert_eq!(actions(&r.json()), pairs(&[("refuse", "a"), ("refuse", "b")]), "{}", r.body);
    assert_eq!(problem(&r, 0), "Step 1: it calls the runbook b, which has problems of its own.");

    // What isn't a runbook file, with the line where it stops making sense.
    for (text, why) in [
        ("slug: a\nname: A\nsteps: []\n", "This has no `opskills: runbook/v1` line, so it isn't read as a runbook file."),
        ("opskills: runbook/v1\nname: A\nsteps: []\n", "A runbook file needs a slug, like `slug: restart-web`: it is how an import finds the runbook again."),
        ("opskills: runbook/v2\nslug: a\nname: A\nsteps:\n  - name: S\n    run: x\n", "This file is written as \"runbook/v2\"; this version of OpSkills reads runbook/v1."),
        ("opskills: runbook/v1\nslug: Not A Slug\nname: A\nsteps: []\n", "The slug \"Not A Slug\" must be 1 to 60 lower case letters, digits and dashes, like restart-web."),
        ("opskills: runbook/v1\nslug: a\nname: A\nsteps:\n  - name: S\n    run: x\n    retires: 3\n", "Line 7: steps[0]: unknown field `retires`, expected one of `id`, `name`, `run`, `copy`, `call`, `approval`, `http`, `plugin`, `end`, `refresh`, `when`, `capture`, `output`, `timeout_seconds`, `retries`, `retry_delay_seconds`, `continue_on_error`."),
        ("opskills: runbook/v1\nslug: a\nname: A\nsteps:\n  - name: S\n    run: x\nschedules:\n  - at: tomorrow\n", "Line 8: schedules[0]: \"tomorrow\" is not a time. Write it with its offset, like 2026-12-01T03:15:00Z."),
        ("opskills: runbook/v1\nslug: a\nname: A\nsteps: []\n", "A runbook needs 1 to 50 steps."),
        ("apiVersion: v1\nkind: ConfigMap\n", "Line 1: unknown field `apiVersion`, expected one of `opskills`, `slug`, `name`, `description`, `tags`, `inputs`, `steps`, `on_step_failure`, `output_limit`, `exact_order`, `mask`, `highlight`, `rollout`, `schedules`, `notifications`, `secrets`, `targets`, `timeout_seconds`, `run_timeout_seconds`, `enabled`, `one_at_a_time`."),
        ("- just\n- a list\n", "Line 1: invalid type: sequence, expected struct RunbookInput."),
    ] {
        let r = import(&s, &c, "?check=true", &[("a.yaml", text)]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!((r.json()["runbooks"][0]["action"].as_str(), problem(&r, 0).as_str()), (Some("refuse"), why), "{text}");
    }
    // A file of several documents names the one that is wrong; a file with nothing in it says so.
    let r = import(&s, &c, "?check=true", &[("all.yaml", &format!("---\n{SIMPLE}---\n{}", SIMPLE.replace("slug: restart-web", "slug: b").replace("name: Restart\n", "nme: Restart\n"))), ("empty.yaml", "# nothing yet\n")]).await;
    let files: Vec<&str> = r.json()["runbooks"].as_array().unwrap().iter().map(|r| r["file"].as_str().unwrap().to_string()).map(|s| &*s.leak()).collect();
    assert_eq!(files, ["all.yaml (document 1)", "all.yaml (document 2)", "empty.yaml"]);
    assert!(problem(&r, 1).starts_with("Line 13: steps[0]: unknown field `nme`"), "{}", r.body);
    assert_eq!(problem(&r, 2), "There is no runbook in this file.");

    // Nothing to import at all is an error of the request.
    for body in ["", "---\n", "# only a comment\n"] {
        let r = send_text(&s, &c, "/api/v1/runbooks/import?check=true", body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
        assert!(r.body.contains("There is no runbook in what was sent"), "{}", r.body);
    }
    let r = call(&s.app, "POST", "/api/v1/runbooks/import", Some(json!({"files": [{"name": "a.yaml"}]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    // And none of it left anything behind.
    assert_eq!(call(&s.app, "GET", "/api/v1/runbooks", None, Some(&c), false).await.json(), json!([]));
}

#[tokio::test]
async fn reading_a_file_takes_a_viewer_and_importing_takes_an_editor() {
    let s = server();
    let admin = sign_in(&s).await;
    let id = create(&s, &admin, json!({"name": "Restart web", "steps": [{"name": "Restart", "run": "systemctl restart nginx"}]})).await;
    new_workspace(&s, &admin, "ops").await;
    let viewer = user_with_role(&s, &admin, "vera", "viewer").await;
    let operator = user_with_role(&s, &admin, "omar", "operator").await;
    let editor = user_with_role(&s, &admin, "edda", "editor").await;

    for who in [&viewer, &operator, &editor] {
        assert_eq!(export(&s, who, &id).await, SIMPLE);
        assert_eq!(call(&s.app, "GET", "/api/v1/runbooks/export", None, Some(who), false).await.body, format!("---\n{SIMPLE}"));
        // Another workspace's runbooks aren't theirs to read or write.
        assert_eq!(call(&s.app, "GET", "/api/v1/runbooks/export?workspace=ops", None, Some(who), false).await.status, StatusCode::NOT_FOUND);
        assert_eq!(import(&s, who, "?workspace=ops&check=true", &[("a.yaml", SIMPLE)]).await.status, StatusCode::NOT_FOUND);
    }
    for who in [&viewer, &operator] {
        for query in ["?check=true", ""] {
            assert_eq!(import(&s, who, query, &[("a.yaml", SIMPLE)]).await.status, StatusCode::FORBIDDEN);
        }
    }
    let r = import(&s, &editor, "", &[("a.yaml", &SIMPLE.replace("restart nginx", "reload nginx"))]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(runbook(&s, &admin, &id).await["steps"][0]["run"], "systemctl reload nginx");
    // The file's headers say what it is and what to call it.
    let req = Request::builder().method("GET").uri(format!("/api/v1/runbooks/{id}/export")).header(header::COOKIE, &viewer).body(Body::empty()).unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.headers().get(header::CONTENT_TYPE).unwrap(), "application/yaml; charset=utf-8");
    assert_eq!(res.headers().get(header::CONTENT_DISPOSITION).unwrap(), "attachment; filename=\"restart-web.yaml\"");

    // An API token imports like its owner.
    let token = call(&s.app, "POST", "/api/v1/me/tokens", Some(json!({"name": "ci"})), Some(&editor), true).await.json()["value"].as_str().unwrap().to_string();
    let req = Request::builder().method("POST").uri("/api/v1/runbooks/import").header(header::AUTHORIZATION, format!("Bearer {token}")).header(header::CONTENT_TYPE, "application/yaml").body(Body::from(SIMPLE.replace("slug: restart-web", "slug: from-ci"))).unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).to_string();
    assert!(body.contains("\"created\":1") && body.contains("\"applied\":true"), "{body}");
}

#[tokio::test]
async fn a_notification_can_keep_its_webhook_url_in_the_vault() {
    let (base, seen) = super::notifications::receiver().await;
    let s = server();
    let c = sign_in(&s).await;
    let body = |url: &str| json!({"name": "Deploy", "steps": [{"name": "a", "run": "true"}], "notifications": [{"on": ["succeeded"], "webhook": url}]});

    // The secret has to be there, and only secrets can be used.
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(body("{{ secrets.CHAT_URL }}")), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(r.body.contains("no secret named CHAT_URL"), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(body("https://chat.acme.example/{{ inputs.room }}")), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("only {{ secrets.NAME }} can be used in a webhook URL"), "{}", r.body);
    // With the secret further in, the rest still has to be an address.
    assert_eq!(add_secret(&s, &c, "CHAT_TOKEN", "T000-B000").await.status, StatusCode::CREATED);
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(body("chat.acme.example/{{ secrets.CHAT_TOKEN }}")), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("starts with https://"), "{}", r.body);

    // The whole URL from a secret, and a part of it.
    assert_eq!(add_secret(&s, &c, "CHAT_URL", &format!("{base}/hooks/whole\n")).await.status, StatusCode::CREATED);
    let whole = create(&s, &c, body("{{ secrets.CHAT_URL }}")).await;
    let part = create(&s, &c, body(&format!("{base}/hooks/{{{{ secrets.CHAT_TOKEN }}}}"))).await;
    for id in [&whole, &part] {
        let run = start(&s, &c, id).await;
        wait_finished(&s, &c, &run).await;
        let sent = super::notifications::notices(&s, &c, &run, 1).await;
        assert_eq!(sent[0]["ok"], json!(true), "{sent:?}");
    }
    let paths: Vec<String> = super::notifications::wait_for(|| Some(seen.lock().unwrap().iter().map(|(p, _, _)| p.clone()).collect::<Vec<_>>()).filter(|p| p.len() == 2), "both webhooks").await;
    assert!(paths.contains(&"/hooks/whole".to_string()) && paths.contains(&"/hooks/T000-B000".to_string()), "{paths:?}");
    // The runbook, its file and the run's record show the reference, never the address.
    assert_eq!(runbook(&s, &c, &whole).await["notifications"][0]["webhook"], "{{ secrets.CHAT_URL }}");
    assert!(export(&s, &c, &whole).await.contains("webhook: \"{{ secrets.CHAT_URL }}\"\n"));
    // A secret in use can't be deleted.
    assert_eq!(call(&s.app, "DELETE", "/api/v1/secrets/CHAT_URL", None, Some(&c), true).await.status, StatusCode::CONFLICT);

    // A secret that isn't an address: the notice fails, and doesn't say what the secret holds.
    assert_eq!(add_secret(&s, &c, "NOT_A_URL", "hunter2-not-a-url").await.status, StatusCode::CREATED);
    let bad = create(&s, &c, body("{{ secrets.NOT_A_URL }}")).await;
    let run = start(&s, &c, &bad).await;
    wait_finished(&s, &c, &run).await;
    let sent = super::notifications::notices(&s, &c, &run, 1).await;
    assert_eq!(sent[0]["ok"], json!(false), "{sent:?}");
    assert!(sent[0].to_string().contains("isn't an http:// or https:// address") && !sent[0].to_string().contains("hunter2"), "{sent:?}");
    assert!(sent[0]["target"].as_str().unwrap().contains("{{ secrets.NOT_A_URL }}"), "{sent:?}");
}

#[tokio::test]
async fn a_one_time_schedule_that_has_run_stays_as_it_is() {
    let s = server();
    let c = sign_in(&s).await;
    let soon = crate::model::now_ms() + 3_600_000;
    let id = create(&s, &c, json!({"name": "After the freeze", "steps": [{"name": "a", "run": "true"}], "schedules": [{"name": "Once", "at": soon}]})).await;
    // Time passes: the schedule's moment is behind us, and the runbook still has it.
    let mut stored = s.state.store.runbook(&id).unwrap().unwrap();
    let past = 1_700_000_000_000u64;
    stored.schedules[0].at = Some(past);
    s.state.store.save_runbooks(&[stored.clone()]).unwrap().unwrap();
    let schedule = json!({"id": stored.schedules[0].id, "name": "Once", "at": past});

    // Saving the runbook again keeps it; a new or moved one-time schedule in the past is still refused.
    let body = |schedules: Value| json!({"name": "After the freeze", "description": "edited", "steps": [{"name": "a", "run": "true"}], "schedules": schedules});
    let r = call(&s.app, "PUT", &format!("/api/v1/runbooks/{id}"), Some(body(json!([schedule]))), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for schedules in [json!([{"id": stored.schedules[0].id, "name": "Once", "at": past - 1000}]), json!([schedule, {"name": "Another", "at": past}])] {
        let r = call(&s.app, "PUT", &format!("/api/v1/runbooks/{id}"), Some(body(schedules)), Some(&c), true).await;
        assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("a one-time schedule must be in the future"), "{}", r.body);
    }

    // Its file says when it was, and taking the file back in changes nothing.
    let file = export(&s, &c, &id).await;
    assert!(file.contains("    at: \"2023-11-14T22:13:20Z\"\n"), "{file}");
    let r = import(&s, &c, "", &[("after-the-freeze.yaml", &file)]).await;
    assert_eq!(actions(&r.json()), pairs(&[("unchanged", "after-the-freeze")]), "{}", r.body);
    // Somewhere new, it arrives switched off; asked to keep it on, the import says why it can't.
    let copy = file.replace("slug: after-the-freeze", "slug: copy");
    let r = import(&s, &c, "?check=true&enable_schedules=true", &[("copy.yaml", &copy)]).await;
    assert_eq!(r.json()["runbooks"][0]["problems"], json!(["Schedule 1: a one-time schedule must be in the future."]), "{}", r.body);
    let r = import(&s, &c, "?check=true", &[("copy.yaml", &copy)]).await;
    assert_eq!(actions(&r.json()), pairs(&[("create", "copy")]), "{}", r.body);
}
