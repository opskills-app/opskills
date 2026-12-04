//! Notifications that plugins send: a runbook names a plugin's notification, with its
//! settings and a connection, and the plugin's program runs on the server when the run
//! gets there.

use super::notifications::notices;
use super::*;

const MANIFEST: &str = r#"name = "pager"
title = "Acme pager"
version = "1.0.0"
description = "Test plugin: pages people about runs."
executable = "pager"
min_opskills = "0.42.0"

[connection]
title = "Acme pager account"

[[connection.settings]]
key = "SITE"
label = "Site address"
type = "text"
required = true

[[connection.settings]]
key = "TOKEN"
label = "API token"
type = "secret"
required = true

[[provides]]
type = "notification"
name = "page"
title = "Page the on-call person"
args = ["page"]

[[provides.settings]]
key = "SUMMARY"
label = "Summary"
type = "text"
required = true

[[provides.settings]]
key = "URGENCY"
label = "Urgency"
type = "choice"
choices = ["low", "high"]
default = "low"

[[provides.settings]]
key = "ROUTING_KEY"
label = "Routing key"
type = "secret"

[[provides.settings]]
key = "LOG"
label = "Where the test plugin writes what it got"
type = "text"
required = true

[[provides]]
type = "notification"
name = "slow"
title = "Take too long"
args = ["slow"]
"#;

const SCRIPT: &str = r#"#!/bin/sh
doc=$(cat)
case "$1" in
  page)
    printf '%s' "$doc" > "$OPSKILLS_CONFIG_LOG.$OPSKILLS_EVENT.json"
    {
      echo "event=$OPSKILLS_EVENT notification=$OPSKILLS_NOTIFICATION connection=$OPSKILLS_CONNECTION ws=$OPSKILLS_WORKSPACE run=$OPSKILLS_RUN_ID"
      echo "site=$OPSKILLS_CONFIG_SITE token=$OPSKILLS_CONFIG_TOKEN key=$OPSKILLS_CONFIG_ROUTING_KEY urgency=$OPSKILLS_CONFIG_URGENCY"
      echo "summary=$OPSKILLS_CONFIG_SUMMARY"
      echo "files=$(ls -A "$HOME" | wc -l | tr -d ' ') here=$([ "$(pwd -P)" = "$(cd "$HOME" && pwd -P)" ] && echo home)"
    } > "$OPSKILLS_CONFIG_LOG.$OPSKILLS_EVENT.env"
    if [ "$OPSKILLS_CONFIG_SUMMARY" = "fail" ]; then
      echo "working on it"
      echo "The pager refused the token $OPSKILLS_CONFIG_TOKEN" >&2
      exit 3
    fi
    echo "::notice Paged ops at $OPSKILLS_CONFIG_SITE ($OPSKILLS_CONFIG_URGENCY) with token $OPSKILLS_CONFIG_TOKEN"
    ;;
  slow)
    sleep 30
    ;;
esac
"#;

fn archive(manifest: &str) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    for (path, data) in [("opskills-plugin.toml", manifest), ("pager", SCRIPT)] {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, path, data.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

async fn install(s: &TestServer, c: &str) {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/plugins/upload?custom=true")
        .header(header::COOKIE, c)
        .header("x-opskills-request", "1")
        .header(header::CONTENT_TYPE, "application/gzip")
        .body(Body::from(archive(MANIFEST)))
        .unwrap();
    let res = s.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
}

/// A server with the plugin, a vault secret for its token, and a connection.
async fn ready() -> (TestServer, String) {
    let s = server();
    let c = sign_in(&s).await;
    install(&s, &c).await;
    assert_eq!(add_secret(&s, &c, "PAGER_TOKEN", "pager-secret-42").await.status, StatusCode::CREATED);
    assert_eq!(add_secret(&s, &c, "ROUTING", "route-77").await.status, StatusCode::CREATED);
    let r = call(&s.app, "POST", "/api/v1/connections", Some(json!({"name": "pager-prod", "plugin": "pager", "settings": {"SITE": "https://pager.acme.example", "TOKEN": "PAGER_TOKEN"}})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    (s, c)
}

/// Where the test plugin writes what it got for an event.
fn log(s: &TestServer) -> String {
    outside(s).join("pager").display().to_string()
}

fn page(s: &TestServer, summary: &str) -> Value {
    json!({"name": "pager", "notify": "page", "settings": {"SUMMARY": summary, "LOG": log(s)}})
}

#[tokio::test]
async fn a_plugin_sends_a_runs_notifications() {
    let (s, c) = ready().await;
    // The editor gets the notifications installed plugins send.
    let offered = call(&s.app, "GET", "/api/v1/plugins/notifications", None, Some(&c), false).await.json();
    let names: Vec<&str> = offered[0]["notifications"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!((offered[0]["name"].as_str(), names, offered[0]["connection"]["title"].as_str()), (Some("pager"), vec!["page", "slow"], Some("Acme pager account")), "{offered}");
    let steps = call(&s.app, "GET", "/api/v1/plugins/steps", None, Some(&c), false).await.json();
    assert_eq!(steps, json!([]), "a plugin without steps isn't offered as one");

    let rb = create(
        &s,
        &c,
        json!({
            "name": "Deploy shop",
            "inputs": [{"name": "ticket", "default": "ACME-7"}],
            "secrets": ["ROUTING"],
            "steps": [{"name": "build", "run": "echo '::share version=2.4.1'"}],
            "notifications": [{"on": ["succeeded", "failed"], "plugin": {
                "name": "pager", "notify": "page",
                "settings": {"SUMMARY": "{{ runbook.name }} {{ run.status }} for {{ run.inputs.ticket }} at {{ run.shared.version }}", "URGENCY": "high", "ROUTING_KEY": "ROUTING", "LOG": log(&s)}
            }}]
        }),
    )
    .await;
    let run = start(&s, &c, &rb).await;
    assert_eq!(wait_finished(&s, &c, &run).await["status"], "succeeded");
    let list = notices(&s, &c, &run, 1).await;
    assert_eq!((list[0]["event"].as_str(), list[0]["target"].as_str(), list[0]["ok"].as_bool()), (Some("succeeded"), Some("pager: page"), Some(true)), "{list:?}");
    // What the plugin said it did is kept, with secret values hidden.
    assert_eq!(list[0]["message"], "Paged ops at https://pager.acme.example (high) with token ••••••");

    // It got the run's details on its input, and its settings and its connection's.
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(format!("{}.succeeded.json", log(&s))).unwrap()).unwrap();
    assert_eq!((doc["format"].as_u64(), doc["event"].as_str(), doc["workspace"].as_str(), doc["connection"].as_str()), (Some(1), Some("succeeded"), Some("default"), Some("pager-prod")), "{doc}");
    assert_eq!(doc["notification"], json!({"plugin": "pager", "version": "1.0.0", "notify": "page"}));
    assert_eq!((doc["run"]["id"].as_str(), doc["run"]["status"].as_str(), doc["run"]["shared"]["version"].as_str()), (Some(run.as_str()), Some("succeeded"), Some("2.4.1")), "{doc}");
    assert_eq!(doc["hosts"], json!([{"id": "local", "name": "OpSkills server", "status": "succeeded"}]));
    assert_eq!(doc["settings"]["SUMMARY"], "Deploy shop succeeded for ACME-7 at 2.4.1");
    let env = std::fs::read_to_string(format!("{}.succeeded.env", log(&s))).unwrap();
    assert_eq!(
        env.lines().collect::<Vec<_>>(),
        [
            format!("event=succeeded notification=page connection=pager-prod ws=default run={run}").as_str(),
            "site=https://pager.acme.example token=pager-secret-42 key=route-77 urgency=high",
            "summary=Deploy shop succeeded for ACME-7 at 2.4.1",
            "files=0 here=home",
        ]
    );
    // Its folder is gone once it is done.
    let left: Vec<String> = std::fs::read_dir(s.dir.join("work")).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("notify-")).collect();
    assert_eq!(left, Vec::<String>::new());

    // A plugin that fails says why in its last line; secret values are hidden there too.
    let rb = create(&s, &c, json!({"name": "Broken", "steps": [{"name": "a", "run": "exit 1"}], "notifications": [{"on": ["failed"], "plugin": page(&s, "fail")}]})).await;
    let run = start(&s, &c, &rb).await;
    wait_finished(&s, &c, &run).await;
    let list = notices(&s, &c, &run, 1).await;
    assert_eq!((list[0]["ok"].as_bool(), list[0]["error"].as_str()), (Some(false), Some("The pager refused the token ••••••")), "{list:?}");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(format!("{}.failed.json", log(&s))).unwrap()).unwrap();
    assert_eq!(doc["hosts"][0]["status"], "failed");

    // One that runs too long is stopped, and nothing is tried twice.
    let rb = create(&s, &c, json!({"name": "Slow", "steps": [{"name": "a", "run": "true"}], "notifications": [{"on": ["succeeded"], "plugin": {"name": "pager", "notify": "slow"}}]})).await;
    let run = start(&s, &c, &rb).await;
    wait_finished(&s, &c, &run).await;
    let list = notices(&s, &c, &run, 1).await;
    assert_eq!(list[0]["error"], "Acme pager 1.0.0 was still going after 3 seconds, so it was stopped.");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(call(&s.app, "GET", &format!("/api/v1/runs/{run}/notifications"), None, Some(&c), false).await.json().as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_plugins_notification_is_checked_when_saved() {
    let (s, c) = ready().await;
    let rb = |plugin: Value| json!({"name": "N", "secrets": ["ROUTING"], "steps": [{"name": "a", "run": "true"}], "notifications": [{"on": ["failed"], "plugin": plugin}]});
    let settings = |extra: Value| {
        let mut v = json!({"SUMMARY": "x", "LOG": "/tmp/x"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    for (plugin, want) in [
        (json!({"name": "nope", "notify": "page"}), "Notification 1: the plugin nope isn't installed."),
        (json!({"name": "pager", "notify": "call"}), "Notification 1: Acme pager has no notification called call. It has page, slow."),
        (json!({"name": "pager", "notify": "page", "settings": {"LOG": "/tmp/x"}}), "Notification 1: Acme pager: set Summary."),
        (json!({"name": "pager", "notify": "page", "settings": settings(json!({"URGENCY": "now"}))}), "Urgency must be one of low, high"),
        (json!({"name": "pager", "notify": "page", "settings": settings(json!({"COLOR": "red"}))}), "Acme pager has no setting COLOR"),
        (json!({"name": "pager", "notify": "page", "settings": settings(json!({"SUMMARY": "{{ host.name }}"}))}), "SUMMARY: {{ host.name }} is not something a plugin's setting can use"),
        (json!({"name": "pager", "notify": "page", "settings": settings(json!({"SUMMARY": "{{ secrets.ROUTING }}"}))}), "A plugin gets a secret through one of its secret settings"),
        (json!({"name": "pager", "notify": "page", "settings": settings(json!({"ROUTING_KEY": "PAGER_TOKEN"}))}), "Notification 1: Routing key names the secret PAGER_TOKEN, which isn't one of this runbook's secrets."),
        (json!({"name": "pager", "notify": "page", "connection": "nope", "settings": settings(json!({}))}), "Notification 1: This workspace has no connection called nope."),
        (json!({"name": "pager", "notify": "page", "settings": settings(json!({})), "token": "x"}), "unknown field `token`"),
    ] {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(rb(plugin.clone())), Some(&c), true).await;
        assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains(want), "{plugin}: {} {}", r.status, r.body);
    }
    for (n, want) in [
        (json!({"on": ["failed"], "email": ["ops@acme.example"], "plugin": {"name": "pager", "notify": "slow"}}), "one of them"),
        (json!({"on": ["failed"], "plugin": {"name": "pager", "notify": "slow"}, "body": "{}"}), "only for webhooks"),
    ] {
        let r = call(&s.app, "POST", "/api/v1/runbooks", Some(json!({"name": "N", "steps": [{"name": "a", "run": "true"}], "notifications": [n]})), Some(&c), true).await;
        assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains(want), "{} {}", r.status, r.body);
    }
    // A workspace without a connection for the plugin can't use it yet.
    call(&s.app, "POST", "/api/v1/workspaces", Some(json!({"slug": "ops", "name": "Ops"})), Some(&c), true).await;
    let r = call(&s.app, "POST", "/api/v1/runbooks?workspace=ops", Some(json!({"name": "N", "steps": [{"name": "a", "run": "true"}], "notifications": [{"on": ["failed"], "plugin": {"name": "pager", "notify": "slow"}}]})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("Acme pager needs a connection, and this workspace has none for it."), "{}", r.body);
}

#[tokio::test]
async fn a_plugins_notification_can_be_tested_and_keeps_what_it_uses() {
    let (s, c) = ready().await;
    // A test sends for real, with example values and the event "test".
    let r = call(&s.app, "POST", "/api/v1/notifications/test", Some(json!({"plugin": page(&s, "Test for {{ run.inputs.ticket }}"), "inputs": {"ticket": "ACME-1"}})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json(), json!({"sent": true, "target": "pager: page", "message": "Paged ops at https://pager.acme.example (low) with token ••••••"}));
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(format!("{}.test.json", log(&s))).unwrap()).unwrap();
    assert_eq!((doc["event"].as_str(), doc["settings"]["SUMMARY"].as_str(), doc["hosts"][0]["name"].as_str()), (Some("test"), Some("Test for ACME-1"), Some("web-1")), "{doc}");
    let r = call(&s.app, "POST", "/api/v1/notifications/test", Some(json!({"plugin": page(&s, "fail")})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_GATEWAY && r.body.contains("Sending to pager: page failed: The pager refused the token ••••••"), "{}", r.body);
    let r = call(&s.app, "POST", "/api/v1/notifications/test", Some(json!({"plugin": {"name": "pager", "notify": "page", "settings": {"SUMMARY": "x", "LOG": "/tmp/x", "ROUTING_KEY": "MISSING"}}})), Some(&c), true).await;
    assert!(r.status == StatusCode::BAD_REQUEST && r.body.contains("Routing key:"), "{}", r.body);

    // The runbook uses the plugin and the default connection, so neither can go.
    let rb = create(&s, &c, json!({"name": "Page on failure", "steps": [{"name": "a", "run": "true"}], "notifications": [{"on": ["failed"], "plugin": page(&s, "{{ text }}")}]})).await;
    let r = call(&s.app, "DELETE", "/api/v1/plugins/pager", None, Some(&c), true).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("Runbooks use it: Page on failure (default)"), "{}", r.body);
    let r = call(&s.app, "DELETE", "/api/v1/connections/pager-prod", None, Some(&c), true).await;
    assert!(r.status == StatusCode::CONFLICT && r.body.contains("the runbook Page on failure"), "{}", r.body);

    // Its file says which plugin, and reads back the same.
    let file = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}/export"), None, Some(&c), false).await.body;
    assert!(file.contains("    plugin:\n      name: pager\n      notify: page\n      settings:\n"), "{file}");
    let r = call(&s.app, "POST", "/api/v1/runbooks/import", Some(json!({"files": [{"name": "page-on-failure.yaml", "content": file}]})), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["runbooks"][0]["action"], "unchanged", "{}", r.body);
}
