//! Git sync: a workspace's runbooks come from a repository.

use super::*;
use crate::git::tests::Repo;

fn git_server() -> TestServer {
    server_with(|cfg| cfg.git.allow_local = true)
}

fn runbook(slug: &str, command: &str, extra: &str) -> String {
    format!("opskills: runbook/v1\nslug: {slug}\nname: {slug}\nsteps:\n  - name: Run\n    run: {command}\n{extra}")
}

async fn git(s: &TestServer, c: &str, method: &str, path: &str, body: Option<Value>) -> Reply {
    call(&s.app, method, &format!("/api/v1/workspaces/default/git{path}"), body, Some(c), method != "GET").await
}

async fn runbooks(s: &TestServer, c: &str) -> Vec<Value> {
    call(&s.app, "GET", "/api/v1/runbooks", None, Some(c), false).await.json().as_array().unwrap().clone()
}

fn by_slug(list: &[Value], slug: &str) -> Value {
    list.iter().find(|r| r["slug"] == slug).cloned().unwrap_or(Value::Null)
}

/// `(action, slug)` of every runbook in a report.
fn actions(report: &Value) -> Vec<(String, String)> {
    report["runbooks"].as_array().unwrap().iter().map(|r| (r["action"].as_str().unwrap().to_string(), r["slug"].as_str().unwrap_or_default().to_string())).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

async fn audit_rows(s: &TestServer, c: &str, n: usize) -> Vec<(String, String, String)> {
    let audit = call(&s.app, "GET", &format!("/api/v1/audit?limit={n}"), None, Some(c), false).await.json();
    audit["events"].as_array().unwrap().iter().map(|e| (e["action"].as_str().unwrap().to_string(), e["actor"].as_str().unwrap_or_default().to_string(), e["detail"].as_str().unwrap_or_default().to_string())).collect()
}

#[tokio::test]
async fn a_workspace_takes_its_runbooks_from_git_when_a_person_applies_them() {
    let s = git_server();
    let c = sign_in(&s).await;
    let repo = Repo::new();
    repo.write("runbooks/restart-web.yaml", &runbook("restart-web", "systemctl restart nginx", "schedules:\n  - cron: \"@daily\"\n"));
    repo.write("runbooks/check-disk.yaml", &runbook("check-disk", "df -h /", ""));
    repo.write("runbooks/compose.yaml", "services: {}\n");
    repo.write("README.md", "# Runbooks\n");
    let first = repo.commit("Add the runbooks");
    // A runbook made by hand, before Git: it stays the workspace's own.
    let own = create(&s, &c, json!({"name": "By hand", "steps": [{"name": "a", "run": "true"}]})).await;

    // Connecting fetches at once, and says what the repository would bring. Nothing is in yet.
    let r = git(&s, &c, "PUT", "/settings", Some(json!({"repository": repo.url(), "folder": "runbooks"}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!((v["settings"]["branch"].as_str(), v["settings"]["automatic"].as_bool(), v["state"]["error"].is_null()), (Some("main"), Some(false), true), "{v}");
    assert_eq!((v["state"]["commit"]["sha"].as_str(), v["state"]["commit"]["author"].as_str(), v["state"]["commit"]["subject"].as_str()), (Some(first.as_str()), Some("Maria"), Some("Add the runbooks")));
    assert_eq!(v["state"]["pending"], json!({"created": 2, "updated": 0, "removed": 0, "refused": 0}));
    assert!(v["state"]["applied"].is_null());
    assert_eq!(runbooks(&s, &c).await.len(), 1);

    // What would change, to look at before applying.
    let r = git(&s, &c, "GET", "/changes", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!((v["commit"]["sha"].as_str(), v["other_files"].as_u64()), (Some(first.as_str()), Some(1)));
    assert_eq!(actions(&v["report"]), pairs(&[("create", "check-disk"), ("create", "restart-web")]));
    assert_eq!(v["report"]["runbooks"][1]["file"], "runbooks/restart-web.yaml");
    assert_eq!(runbooks(&s, &c).await.len(), 1);

    // Applied: the runbooks are there, marked as Git's, with a new runbook's schedule off.
    let r = git(&s, &c, "POST", "/apply", Some(json!({"commit": first}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!((r.json()["report"]["applied"].clone(), r.json()["report"]["created"].clone()), (json!(true), json!(2)));
    let list = runbooks(&s, &c).await;
    let restart = by_slug(&list, "restart-web");
    assert_eq!((restart["git"]["file"].as_str(), restart["schedules"][0]["enabled"].as_bool()), (Some("runbooks/restart-web.yaml"), Some(false)));
    assert_eq!(r.json()["report"]["runbooks"][1]["notes"], json!(["1 schedule is held off: this workspace doesn't run the schedules of runbooks from Git. Its Admins can change that under Settings > Workspace > Git."]));
    // Held off is where it stays: fetching the same commit again finds nothing to do.
    let r = git(&s, &c, "POST", "/fetch", None).await;
    assert_eq!(r.json()["state"]["pending"], json!({"created": 0, "updated": 0, "removed": 0, "refused": 0}), "{}", r.body);
    assert!(by_slug(&list, "by-hand")["git"].is_null());
    let state = git(&s, &c, "GET", "", None).await.json()["state"].clone();
    assert_eq!((state["applied"]["sha"].as_str(), state["applied_by"].as_str(), &state["pending"]), (Some(first.as_str()), Some("admin"), &json!({"created": 0, "updated": 0, "removed": 0, "refused": 0})));
    let short = &first[..10];
    let rows = audit_rows(&s, &c, 4).await;
    assert_eq!(rows[0], ("git.apply".to_string(), "admin".to_string(), format!("commit {short} by Maria: Add the runbooks; 2 created, 0 updated, 0 removed")));
    assert_eq!((rows[1].0.as_str(), rows[1].2.as_str()), ("runbook.create", format!("from Git: runbooks/restart-web.yaml at {short}").as_str()));
    assert_eq!((rows[3].0.as_str(), rows[3].2.as_str()), ("git.connect", format!("{} at main, folder runbooks, with no sign-in; a person applies", repo.url()).as_str()));

    // What Git manages is changed in Git: not in the editor, not deleted, not imported over.
    let id = restart["id"].as_str().unwrap();
    let edit = json!({"name": "restart-web", "steps": [{"name": "Run", "run": "true"}]});
    for r in [call(&s.app, "PUT", &format!("/api/v1/runbooks/{id}"), Some(edit), Some(&c), true).await, call(&s.app, "DELETE", &format!("/api/v1/runbooks/{id}"), None, Some(&c), true).await] {
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
        assert!(r.body.contains("managed in Git: change runbooks/restart-web.yaml in the workspace's repository"), "{}", r.body);
    }
    let by_hand = json!({"files": [{"name": "restart-web.yaml", "content": runbook("restart-web", "true", "")}]});
    let r = call(&s.app, "POST", "/api/v1/runbooks/import?check=true", Some(by_hand), Some(&c), true).await;
    assert_eq!(r.json()["runbooks"][0]["problems"], json!(["This runbook is managed in Git: change runbooks/restart-web.yaml in the workspace's repository."]), "{}", r.body);
    // It still runs like any runbook, and the one made by hand is still editable.
    let run = start(&s, &c, by_slug(&list, "check-disk")["id"].as_str().unwrap()).await;
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");
    assert_eq!(call(&s.app, "PUT", &format!("/api/v1/runbooks/{own}"), Some(json!({"name": "By hand", "steps": [{"name": "a", "run": "echo"}]})), Some(&c), true).await.status, StatusCode::OK);

    // The repository moves on: one file changed, one gone, one new.
    repo.write("runbooks/restart-web.yaml", &runbook("restart-web", "systemctl reload nginx", "schedules:\n  - cron: \"@daily\"\n"));
    std::fs::remove_file(repo.dir.join("runbooks/check-disk.yaml")).unwrap();
    repo.write("runbooks/rotate-logs.yaml", &runbook("rotate-logs", "logrotate --force /etc/logrotate.conf", ""));
    let second = repo.commit("Reload, rotate, and no more disk check");
    // Until someone fetches, the workspace doesn't know; applying the commit looked at
    // before can't bring in a newer one unseen.
    let r = git(&s, &c, "POST", "/fetch", None).await;
    assert_eq!(r.json()["state"]["pending"], json!({"created": 1, "updated": 1, "removed": 1, "refused": 0}), "{}", r.body);
    assert_eq!(r.json()["state"]["applied"]["sha"], json!(first));
    let r = git(&s, &c, "POST", "/apply", Some(json!({"commit": first}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains(&format!("moved on to commit {}", &second[..10])), "{}", r.body);
    let v = git(&s, &c, "GET", "/changes", None).await.json();
    assert_eq!(actions(&v["report"]), pairs(&[("update", "restart-web"), ("create", "rotate-logs"), ("turn_off", "check-disk")]), "{v}");
    assert!(v["report"]["runbooks"][0]["diff"].as_str().unwrap().contains("-    run: systemctl restart nginx\n+    run: systemctl reload nginx\n"), "{v}");
    assert_eq!(v["report"]["runbooks"][2]["notes"], json!(["Its file is no longer in the repository."]));
    let r = git(&s, &c, "POST", "/apply", Some(json!({"commit": second}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let list = runbooks(&s, &c).await;
    assert_eq!(by_slug(&list, "restart-web")["steps"][0]["run"], "systemctl reload nginx");
    // Its schedule is still held off: a change to the file doesn't switch it on.
    assert_eq!(by_slug(&list, "restart-web")["schedules"][0]["enabled"], json!(false));
    // The runbook whose file is gone is off, keeps its run, and is an ordinary runbook again.
    let gone = by_slug(&list, "check-disk");
    assert_eq!((gone["enabled"].as_bool(), gone["git"].is_null()), (Some(false), true), "{gone}");
    assert_eq!(call(&s.app, "GET", &format!("/api/v1/runs/{run}"), None, Some(&c), false).await.status, StatusCode::OK);
    assert_eq!(call(&s.app, "DELETE", &format!("/api/v1/runbooks/{}", gone["id"].as_str().unwrap()), None, Some(&c), true).await.status, StatusCode::NO_CONTENT);
    let rows = audit_rows(&s, &c, 5).await;
    let short = &second[..10];
    assert_eq!(rows[1].2, format!("commit {short} by Maria: Reload, rotate, and no more disk check; 1 created, 1 updated, 1 removed"), "{rows:?}");
    assert!(rows.iter().any(|r| r.0 == "runbook.update" && r.2 == format!("turned off: runbooks/check-disk.yaml is no longer in Git, at {short}")), "{rows:?}");

    // Applying again finds nothing to do, and says nothing in the audit log.
    let before = audit_rows(&s, &c, 100).await.len();
    let r = git(&s, &c, "POST", "/apply", None).await;
    assert_eq!((r.status, r.json()["report"]["unchanged"].clone()), (StatusCode::OK, json!(2)), "{}", r.body);
    assert_eq!(audit_rows(&s, &c, 100).await.len(), before);

    // The Admin lets the files' schedules run: that shows as a change, and is applied like one.
    let r = git(&s, &c, "PUT", "/settings", Some(json!({"repository": repo.url(), "folder": "runbooks", "enable_schedules": true}))).await;
    assert_eq!(r.json()["state"]["pending"], json!({"created": 0, "updated": 1, "removed": 0, "refused": 0}), "{}", r.body);
    let v = git(&s, &c, "GET", "/changes", None).await.json();
    let diff = v["report"]["runbooks"].as_array().unwrap().iter().find(|r| r["slug"] == "restart-web").unwrap()["diff"].as_str().unwrap().to_string();
    assert!(diff.contains("   - cron: \"@daily\"\n-    enabled: false\n"), "{diff}");
    assert_eq!(git(&s, &c, "POST", "/apply", None).await.status, StatusCode::OK);
    assert_eq!(by_slug(&runbooks(&s, &c).await, "restart-web")["schedules"][0]["enabled"], json!(true));

    // Disconnected, the runbooks stay and are the workspace's own again.
    assert_eq!(git(&s, &c, "DELETE", "/settings", None).await.status, StatusCode::NO_CONTENT);
    let list = runbooks(&s, &c).await;
    assert!(list.len() == 3 && list.iter().all(|r| r["git"].is_null()), "{list:?}");
    assert!(git(&s, &c, "GET", "", None).await.json()["settings"].is_null());
    assert!(!s.state.cfg.data.dir.join("git").join("default").exists());
    assert_eq!(git(&s, &c, "POST", "/fetch", None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(audit_rows(&s, &c, 1).await[0].0, "git.disconnect");
}

#[tokio::test]
async fn git_can_apply_by_itself_and_a_file_with_a_problem_holds_everything_back() {
    let s = git_server();
    let c = sign_in(&s).await;
    let repo = Repo::new();
    repo.write("drain.yaml", &runbook("drain", "echo draining", ""));
    repo.write("deploy.yaml", "opskills: runbook/v1\nslug: deploy\nname: deploy\nsteps:\n  - name: Drain first\n    call:\n      runbook: drain\nschedules:\n  - cron: \"@hourly\"\n");
    repo.write("broken.yaml", &runbook("broken", "true", "    retires: 3\n"));
    repo.commit("First");
    let settings = json!({"repository": repo.url(), "automatic": true, "enable_schedules": true, "removed": "delete"});

    // One file is wrong: nothing goes in, and the state says so.
    let r = git(&s, &c, "PUT", "/settings", Some(settings.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["state"]["pending"], json!({"created": 2, "updated": 0, "removed": 0, "refused": 1}), "{}", r.body);
    assert!(runbooks(&s, &c).await.is_empty());
    let v = git(&s, &c, "GET", "/changes", None).await.json();
    assert!(v["report"]["runbooks"][0]["problems"][0].as_str().unwrap().starts_with("Line 7: steps[0]: unknown field `retires`"), "{v}");
    // Applying by hand is refused the same way, as an error that carries the report.
    let r = git(&s, &c, "POST", "/apply", None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(r.json()["detail"].as_str().unwrap().starts_with("Nothing was applied"), "{}", r.body);
    assert_eq!(r.json()["report"]["refused"], json!(1));

    // Fixed in the repository: the next fetch applies it, by itself, schedules as the files have them.
    repo.write("broken.yaml", &runbook("broken", "true", "    retries: 3\n"));
    let fixed = repo.commit("Fix the spelling");
    let r = git(&s, &c, "POST", "/fetch", None).await;
    assert_eq!(r.json()["state"]["pending"], json!({"created": 0, "updated": 0, "removed": 0, "refused": 0}), "{}", r.body);
    assert_eq!((r.json()["state"]["applied"]["sha"].as_str(), r.json()["state"]["applied_by"].as_str()), (Some(fixed.as_str()), Some("git sync")));
    let list = runbooks(&s, &c).await;
    assert_eq!(list.len(), 3);
    assert_eq!(by_slug(&list, "deploy")["schedules"][0]["enabled"], json!(true));
    assert_eq!(by_slug(&list, "deploy")["steps"][0]["call"]["runbook"], by_slug(&list, "drain")["id"]);
    let rows = audit_rows(&s, &c, 1).await;
    assert_eq!((rows[0].0.as_str(), rows[0].1.as_str()), ("git.apply", "system"), "{rows:?}");

    // A file that goes while another runbook still calls its runbook: refused, with the way out.
    let hook = call(&s.app, "POST", &format!("/api/v1/runbooks/{}/webhooks", by_slug(&list, "drain")["id"].as_str().unwrap()), Some(json!({"name": "from CI"})), Some(&c), true).await;
    assert_eq!(hook.status, StatusCode::CREATED, "{}", hook.body);
    std::fs::remove_file(repo.dir.join("drain.yaml")).unwrap();
    repo.commit("Drop the drain");
    let r = git(&s, &c, "POST", "/fetch", None).await;
    assert_eq!(r.json()["state"]["pending"]["refused"], json!(2), "{}", r.body);
    let v = git(&s, &c, "GET", "/changes", None).await.json();
    let item = |slug: &str| v["report"]["runbooks"].as_array().unwrap().iter().find(|r| r["slug"] == slug).unwrap().clone();
    assert_eq!(item("drain")["problems"], json!(["Its file is gone from the repository, but it is still called by: deploy. Take those calls out, or put its file back."]), "{v}");
    assert_eq!(item("deploy")["problems"], json!(["Step 1: it calls the runbook drain, which is neither in this workspace nor among these files."]), "{v}");
    assert_eq!(runbooks(&s, &c).await.len(), 3);
    // With the caller gone too, both are deleted, and the webhook with them.
    std::fs::remove_file(repo.dir.join("deploy.yaml")).unwrap();
    let last = repo.commit("Drop the deploy too");
    let r = git(&s, &c, "POST", "/fetch", None).await;
    assert_eq!(r.json()["state"]["applied"]["sha"], json!(last), "{}", r.body);
    let list = runbooks(&s, &c).await;
    assert_eq!(list.iter().map(|r| r["slug"].as_str().unwrap()).collect::<Vec<_>>(), ["broken"]);
    assert!(s.state.store.webhooks_of(by_slug(&runbooks(&s, &c).await, "broken")["id"].as_str().unwrap()).unwrap().is_empty());
    let rows = audit_rows(&s, &c, 3).await;
    assert!(rows[0].2.ends_with("0 created, 0 updated, 2 removed"), "{rows:?}");
    assert!(rows.iter().any(|r| r.0 == "runbook.delete" && r.2 == format!("drain.yaml is no longer in Git, at {}", &last[..10])), "{rows:?}");
}

#[tokio::test]
async fn connecting_git_takes_an_admin_and_applying_takes_an_editor() {
    let s = git_server();
    let admin = sign_in(&s).await;
    let repo = Repo::new();
    repo.write("a.yaml", &runbook("a", "true", ""));
    repo.commit("First");
    let viewer = user_with_role(&s, &admin, "vera", "viewer").await;
    let editor = user_with_role(&s, &admin, "edda", "editor").await;
    let ws_admin = user_with_role(&s, &admin, "ada", "admin").await;
    let settings = json!({"repository": repo.url()});

    // Only the workspace's Admins connect a repository.
    for who in [&viewer, &editor] {
        assert_eq!(git(&s, who, "PUT", "/settings", Some(settings.clone())).await.status, StatusCode::FORBIDDEN);
    }
    // What can't be a repository's address, or a sign-in, is refused before anything is fetched.
    for (body, why) in [
        (json!({"repository": "http://git.acme.example/ops/runbooks.git"}), "over https:// or SSH"),
        (json!({"repository": "https://bot:token@git.acme.example/r.git"}), "Leave the user name and token out"),
        (json!({"repository": "ext::sh -c id"}), "must be an address"),
        (json!({"repository": "https://git.acme.example/r.git", "branch": "a..b"}), "isn't a branch name"),
        (json!({"repository": "https://git.acme.example/r.git", "folder": "../etc"}), "must be a path inside the repository"),
        (json!({"repository": "https://git.acme.example/r.git", "auth": {"type": "token", "secret": "GIT_TOKEN"}}), "no secret named GIT_TOKEN"),
        (json!({"repository": "https://git.acme.example/r.git", "auth": {"type": "ssh_key", "secret": "GIT_KEY"}}), "choose a token"),
        (json!({"repository": "https://git.acme.example/r.git", "unknown": true}), "unknown field"),
    ] {
        let r = git(&s, &ws_admin, "PUT", "/settings", Some(body.clone())).await;
        assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains(why), "{body}: {}", r.body);
    }
    assert!(git(&s, &ws_admin, "GET", "", None).await.json()["settings"].is_null());
    let r = git(&s, &ws_admin, "PUT", "/settings", Some(settings.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Everyone in the workspace sees where its runbooks come from.
    let v = git(&s, &viewer, "GET", "", None).await.json();
    assert_eq!((v["settings"]["repository"].as_str(), v["state"]["pending"]["created"].as_u64(), v["hook"].as_bool()), (Some(repo.url().as_str()), Some(1), Some(false)), "{v}");
    assert!(v["state"].get("hook_hash").is_none());
    // Looking at the changes and applying them is editing.
    for (method, path) in [("POST", "/fetch"), ("GET", "/changes"), ("POST", "/apply")] {
        assert_eq!(git(&s, &viewer, method, path, None).await.status, StatusCode::FORBIDDEN, "{method} {path}");
    }
    assert_eq!(git(&s, &editor, "GET", "/changes", None).await.status, StatusCode::OK);
    let r = git(&s, &editor, "POST", "/apply", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(git(&s, &viewer, "GET", "", None).await.json()["state"]["applied_by"], "edda");
    for (method, path) in [("DELETE", "/settings"), ("POST", "/hook"), ("DELETE", "/hook"), ("POST", "/host-keys")] {
        assert_eq!(git(&s, &editor, method, path, None).await.status, StatusCode::FORBIDDEN, "{method} {path}");
    }
    // Another workspace's people see nothing of it.
    let r = call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"slug": "ops", "name": "Ops"})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(call(&s.app, "GET", "/api/v1/workspaces/ops/git", None, Some(&viewer), false).await.status, StatusCode::NOT_FOUND);
    assert!(call(&s.app, "GET", "/api/v1/workspaces/ops/git", None, Some(&admin), false).await.json()["settings"].is_null());

    // A fetch that fails stays in the state, in words, and the workspace keeps what it has.
    repo.git(&["branch", "-m", "main", "trunk"]);
    let r = git(&s, &editor, "POST", "/fetch", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["state"]["error"], "Fetching failed: the repository has no branch main.");
    assert_eq!(runbooks(&s, &admin).await.len(), 1);
    let r = git(&s, &ws_admin, "PUT", "/settings", Some(json!({"repository": repo.url(), "branch": "trunk", "folder": "nowhere"}))).await;
    assert!(r.json()["state"]["error"].as_str().unwrap().starts_with("Fetching failed: the repository has no folder nowhere at commit"), "{}", r.body);
    assert_eq!(audit_rows(&s, &admin, 1).await[0].0, "git.settings");
    let r = git(&s, &ws_admin, "PUT", "/settings", Some(json!({"repository": repo.url(), "branch": "trunk"}))).await;
    assert!(r.json()["state"]["error"].is_null(), "{}", r.body);

    // The address a Git host calls: shown once, and whoever has it can only make OpSkills fetch.
    let r = git(&s, &ws_admin, "POST", "/hook", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let path = r.json()["path"].as_str().unwrap().to_string();
    assert!(path.starts_with("/api/v1/git/hooks/ogh_") && path.len() > 60, "{path}");
    assert_eq!(git(&s, &viewer, "GET", "", None).await.json()["hook"], json!(true));
    repo.write("b.yaml", &runbook("b", "true", ""));
    let pushed = repo.commit("Second");
    // Calls close together are one fetch; let the last fetch be a while ago.
    let mut state = s.state.store.git_state("default").unwrap();
    state.checked_at = Some(1);
    s.state.store.put_git_state("default", &state).unwrap();
    assert_eq!(call(&s.app, "POST", &path, Some(json!({"ref": "refs/heads/trunk"})), None, false).await.status, StatusCode::ACCEPTED);
    let started = Instant::now();
    while git(&s, &viewer, "GET", "", None).await.json()["state"]["commit"]["sha"] != json!(pushed) {
        assert!(started.elapsed() < Duration::from_secs(20), "the call didn't make it fetch");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(git(&s, &viewer, "GET", "", None).await.json()["state"]["pending"]["created"], json!(1));
    assert_eq!(call(&s.app, "POST", "/api/v1/git/hooks/ogh_000000000000000000000000000000000000000000000000", None, None, false).await.status, StatusCode::NOT_FOUND);
    // A new address replaces the old one; removed, neither works.
    let again = git(&s, &ws_admin, "POST", "/hook", None).await.json()["path"].as_str().unwrap().to_string();
    assert_eq!(call(&s.app, "POST", &path, None, None, false).await.status, StatusCode::NOT_FOUND);
    assert_eq!(git(&s, &ws_admin, "DELETE", "/hook", None).await.status, StatusCode::NO_CONTENT);
    assert_eq!(call(&s.app, "POST", &again, None, None, false).await.status, StatusCode::NOT_FOUND);

    // A repository on the server's own disk is refused unless the server's settings allow it.
    let plain = server();
    let c = sign_in(&plain).await;
    let r = call(&plain.app, "PUT", "/api/v1/workspaces/default/git/settings", Some(settings), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("git.allow_local"), "{}", r.body);
}

#[tokio::test]
async fn the_secret_git_signs_in_with_is_kept() {
    // A stand-in for Git that fails every fetch: the settings are what is looked at here.
    let dir = std::env::temp_dir().join(format!("opskills-git-fake-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("git");
    std::fs::write(&fake, "#!/bin/sh\ncase \"$*\" in *fetch*) echo \"fatal: Authentication failed for 'https://git.acme.example/'\" >&2; exit 128;; esac\nexit 0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let client = fake.display().to_string();
    let s = server_with(move |cfg| cfg.git.client = client);
    let c = sign_in(&s).await;
    assert_eq!(add_secret(&s, &c, "GIT_TOKEN", "s3cr3t-token").await.status, StatusCode::CREATED);

    let r = git(&s, &c, "PUT", "/settings", Some(json!({"repository": "https://git.acme.example/ops/runbooks.git", "auth": {"type": "token", "secret": "GIT_TOKEN"}}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    // The settings name the secret; its value is nowhere in an answer.
    assert_eq!(v["settings"]["auth"], json!({"type": "token", "username": "git", "secret": "GIT_TOKEN"}));
    assert_eq!(v["state"]["error"], "Fetching failed: the repository wants a sign-in, and the one given was refused or missing. Check the token and its user name.");
    assert!(!r.body.contains("s3cr3t"));
    assert_eq!(audit_rows(&s, &c, 1).await[0].2, "https://git.acme.example/ops/runbooks.git at main, with a token; a person applies");
    // A secret in use can't be deleted.
    let r = call(&s.app, "DELETE", "/api/v1/secrets/GIT_TOKEN", None, Some(&c), true).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("Settings > Workspace > Git"), "{}", r.body);
    // The secret gone some other way: the fetch says so instead of failing oddly.
    s.state.store.delete_secret("default", "GIT_TOKEN").unwrap();
    let r = git(&s, &c, "POST", "/fetch", None).await;
    assert!(r.json()["state"]["error"].as_str().unwrap().starts_with("Fetching failed: the sign-in couldn't be read from the vault"), "{}", r.body);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn git_takes_over_a_runbook_that_has_the_slug_of_a_file_and_follows_a_file_that_moves() {
    let s = git_server();
    let c = sign_in(&s).await;
    // Two runbooks made here, before Git: one already says what its file will say.
    let same = create(&s, &c, json!({"name": "a", "slug": "a", "steps": [{"name": "Run", "run": "true"}]})).await;
    let other = create(&s, &c, json!({"name": "b", "slug": "b", "steps": [{"name": "Run", "run": "echo old"}]})).await;
    let repo = Repo::new();
    repo.write("a.yaml", &runbook("a", "\"true\"", ""));
    repo.write("b.yaml", &runbook("b", "echo new", ""));
    repo.commit("First");
    let r = git(&s, &c, "PUT", "/settings", Some(json!({"repository": repo.url()}))).await;
    assert_eq!(r.json()["state"]["pending"], json!({"created": 0, "updated": 2, "removed": 0, "refused": 0}), "{}", r.body);
    let v = git(&s, &c, "GET", "/changes", None).await.json();
    assert_eq!(actions(&v["report"]), pairs(&[("update", "a"), ("update", "b")]));
    let note = json!(["This runbook was made here; from now on it is managed in Git."]);
    assert_eq!((&v["report"]["runbooks"][0]["notes"], v["report"]["runbooks"][0]["diff"].is_null()), (&note, true), "{v}");
    assert_eq!(&v["report"]["runbooks"][1]["notes"], &note);
    assert!(v["report"]["runbooks"][1]["diff"].as_str().unwrap().contains("+    run: echo new"), "{v}");
    assert_eq!(git(&s, &c, "POST", "/apply", None).await.status, StatusCode::OK);
    // The same runbooks, with their ids, now Git's.
    let list = runbooks(&s, &c).await;
    assert_eq!((by_slug(&list, "a")["id"].as_str(), by_slug(&list, "a")["git"]["file"].as_str()), (Some(same.as_str()), Some("a.yaml")));
    assert_eq!((by_slug(&list, "b")["id"].as_str(), by_slug(&list, "b")["steps"][0]["run"].as_str()), (Some(other.as_str()), Some("echo new")));

    // A file that moves is the same runbook; the workspace follows.
    repo.git(&["mv", "a.yaml", "moved-a.yaml"]);
    repo.commit("Move a");
    let r = git(&s, &c, "POST", "/fetch", None).await;
    assert_eq!(r.json()["state"]["pending"], json!({"created": 0, "updated": 1, "removed": 0, "refused": 0}), "{}", r.body);
    let v = git(&s, &c, "GET", "/changes", None).await.json();
    assert_eq!(v["report"]["runbooks"][1]["notes"], json!(["Its file moved from a.yaml."]), "{v}");
    assert_eq!(git(&s, &c, "POST", "/apply", None).await.status, StatusCode::OK);
    assert_eq!(by_slug(&runbooks(&s, &c).await, "a")["git"]["file"], "moved-a.yaml");
}
