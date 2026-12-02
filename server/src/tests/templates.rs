//! Runbook templates: an archive of runbook files named by the signed catalog, what of
//! it is offered, and a template as a runbook that isn't saved yet.

use super::plugins::{CatalogServer, sha};
use super::*;

const DISK: &str = "opskills: runbook/v1\nslug: disk-space\nname: Check disk space\ndescription: Fails a host that is too full.\ntags:\n  - checks\ninputs:\n  - name: limit\n    label: Fail at\n    type: number\n    default: \"90\"\nsteps:\n  - name: Disk space\n    run: df -h; echo limit {{ inputs.limit }}\n    output:\n      view: keyvalue\ntimeout_seconds: 60\n";
const ROTATE: &str = "opskills: runbook/v1\nslug: rotate-file\nname: Rotate a file\ndescription: Keeps a copy.\ntags:\n  - files\ninputs:\n  - name: path\n    required: true\nsteps:\n  - name: Rotate\n    run: echo rotate {{ inputs.path }}\n";
/// Names a host, which no template can: it is left out.
const WITH_HOST: &str = "opskills: runbook/v1\nslug: with-host\nname: With a host\ntargets:\n  hosts:\n    - web-1\nsteps:\n  - name: One\n    run: date\n";
/// Uses a kind of step this OpSkills doesn't know: it is left out.
const FROM_LATER: &str = "opskills: runbook/v1\nslug: from-later\nname: From a later version\nsteps:\n  - name: One\n    teleport: mars\n";

fn bundle(files: &[(&str, &str, &str)]) -> Vec<u8> {
    let index = json!({
        "format": 1,
        "version": "0.1.0",
        "categories": [
            {"id": "linux", "title": "Linux hosts", "description": "Everyday checks."},
            {"id": "files", "title": "Files", "description": "Files on hosts."},
            {"id": "empty", "title": "Nothing here", "description": "A category without a template that reads."},
        ],
        "templates": files.iter().map(|(id, category, _)| json!({"id": id, "category": category, "file": format!("{category}/{id}.yaml")})).collect::<Vec<_>>(),
    });
    let mut packed: Vec<(String, Vec<u8>)> = vec![("index.json".into(), index.to_string().into_bytes())];
    packed.extend(files.iter().map(|(id, category, text)| (format!("{category}/{id}.yaml"), text.as_bytes().to_vec())));
    crate::archive::pack("opskills-templates", &packed, 0).unwrap()
}

fn usual() -> Vec<u8> {
    bundle(&[("disk-space", "linux", DISK), ("rotate-file", "files", ROTATE), ("with-host", "linux", WITH_HOST), ("from-later", "empty", FROM_LATER), ("stray", "nowhere", ROTATE)])
}

/// The catalog with these versions of the templates: (version, the oldest OpSkills, the archive, a checksum to claim).
fn publish(cat: &CatalogServer, versions: &[(&str, &str, &[u8], Option<&str>)]) {
    let mut list = Vec::new();
    for (version, min, data, claimed) in versions {
        let file = format!("templates-{version}.tar.gz");
        cat.put(&file, Some(data));
        list.push(json!({"version": version, "min_opskills": min, "notes": format!("https://notes.example/{version}"), "url": format!("{}/{file}", cat.base), "sha256": claimed.map(str::to_string).unwrap_or_else(|| sha(data))}));
    }
    cat.sign(&json!({"format": 1, "plugins": [], "templates": {"versions": list}}));
}

async fn server_on(cat: &CatalogServer) -> (TestServer, String) {
    let (url, key) = (format!("{}/catalog.json", cat.base), cat.public_key());
    let s = server_with(move |cfg| {
        cfg.plugins.catalog_url = url;
        cfg.plugins.catalog_key = key;
    });
    let c = sign_in(&s).await;
    (s, c)
}

async fn templates(s: &TestServer, c: &str, refresh: bool) -> Value {
    let r = call(&s.app, "GET", if refresh { "/api/v1/runbook-templates?refresh=true" } else { "/api/v1/runbook-templates" }, None, Some(c), false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

#[tokio::test]
async fn templates_come_from_the_signed_catalog_and_open_as_new_runbooks() {
    let cat = CatalogServer::start().await;
    publish(&cat, &[("0.1.0", "0.38.0", &usual(), None)]);
    let (s, c) = server_on(&cat).await;

    let t = templates(&s, &c, false).await;
    assert_eq!(t["version"], "0.1.0");
    assert_eq!(t["notes"], "https://notes.example/0.1.0");
    assert_eq!(t["problem"], Value::Null);
    // What names a host, what this version can't read and what is in no category are
    // left out, and so is the category that ended up empty.
    let ids: Vec<&str> = t["templates"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["disk-space", "rotate-file"]);
    let categories: Vec<&str> = t["categories"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(categories, ["linux", "files"]);
    let disk = &t["templates"][0];
    assert_eq!(disk["name"], "Check disk space");
    assert_eq!(disk["category"], "linux");
    assert_eq!(disk["tags"], json!(["checks"]));
    assert_eq!(disk["inputs"][0]["name"], "limit");
    assert_eq!(disk["inputs"][0]["type"], "number");
    assert_eq!(disk["steps"][0]["name"], "Disk space");
    assert!(disk["steps"][0]["run"].as_str().unwrap().contains("df -h"));
    assert!(disk.get("file").is_none(), "the list doesn't carry every file");

    // One of them, as the editor takes it: a runbook with every field, and no id.
    let r = call(&s.app, "GET", "/api/v1/runbook-templates/disk-space", None, Some(&c), false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let one = r.json();
    assert_eq!(one["file"], DISK);
    assert_eq!(one["version"], "0.1.0");
    let draft = one["runbook"].clone();
    assert_eq!(draft["name"], "Check disk space");
    assert_eq!(draft["timeout_seconds"], 60);
    assert_eq!(draft["enabled"], true);
    assert_eq!(draft["targets"]["hosts"], json!([]));
    assert_eq!(draft["steps"][0]["output"]["view"], "keyvalue");
    for gone in ["id", "slug", "workspace", "created_at", "updated_at", "git"] {
        assert!(draft.get(gone).is_none(), "the draft has {gone}");
    }
    // Nothing was saved by looking.
    assert_eq!(call(&s.app, "GET", "/api/v1/runbooks", None, Some(&c), false).await.json().as_array().unwrap().len(), 0);

    // The draft is a runbook the API takes as it is, and it runs.
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(draft.clone()), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let first = r.json();
    assert_eq!(first["slug"], "check-disk-space");
    let run = start(&s, &c, first["id"].as_str().unwrap()).await;
    let run = wait_finished(&s, &c, &run).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    // A second runbook from the same template is another runbook.
    let again = call(&s.app, "GET", "/api/v1/runbook-templates/disk-space", None, Some(&c), false).await.json()["runbook"].clone();
    let r = call(&s.app, "POST", "/api/v1/runbooks", Some(again), Some(&c), true).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.json()["slug"], "check-disk-space-2");

    // What isn't offered isn't there to open.
    for id in ["with-host", "from-later", "nope"] {
        let r = call(&s.app, "GET", &format!("/api/v1/runbook-templates/{id}"), None, Some(&c), false).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}: {}", r.body);
    }

    // Templates are for those who can make runbooks.
    let operator = user_with_role(&s, &c, "olga", "operator").await;
    let editor = user_with_role(&s, &c, "edith", "editor").await;
    assert_eq!(call(&s.app, "GET", "/api/v1/runbook-templates", None, Some(&operator), false).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&s.app, "GET", "/api/v1/runbook-templates/disk-space", None, Some(&operator), false).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&s.app, "GET", "/api/v1/runbook-templates", None, Some(&editor), false).await.status, StatusCode::OK);
}

#[tokio::test]
async fn templates_are_checked_and_the_last_ones_stay() {
    let cat = CatalogServer::start().await;
    // A catalog without templates: nothing is offered, and nothing is wrong.
    cat.sign(&json!({"format": 1, "plugins": []}));
    let (s, c) = server_on(&cat).await;
    let t = templates(&s, &c, false).await;
    assert_eq!(t["templates"], json!([]));
    assert_eq!(t["version"], Value::Null);
    assert_eq!(t["problem"], Value::Null);

    // An archive that isn't the one the catalog signed for is refused.
    let good = usual();
    publish(&cat, &[("0.1.0", "0.38.0", &good, Some(&"0".repeat(64)))]);
    let t = templates(&s, &c, true).await;
    assert_eq!(t["templates"], json!([]));
    assert!(t["problem"].as_str().unwrap().contains("doesn't match the catalog's checksum"), "{t}");

    // The right one is taken. A version for a later OpSkills is passed over.
    let later = bundle(&[("rotate-file", "files", ROTATE)]);
    publish(&cat, &[("0.1.0", "0.38.0", &good, None), ("9.0.0", "99.0.0", &later, None)]);
    let t = templates(&s, &c, true).await;
    assert_eq!(t["version"], "0.1.0");
    assert_eq!(t["templates"].as_array().unwrap().len(), 2);

    // The catalog can't be reached: what was read before is still offered, with a note.
    cat.put("catalog.json", None);
    let t = templates(&s, &c, true).await;
    assert_eq!(t["version"], "0.1.0");
    assert_eq!(t["templates"].as_array().unwrap().len(), 2);
    assert!(t["problem"].as_str().unwrap().contains("404"), "{t}");
    assert_eq!(call(&s.app, "GET", "/api/v1/runbook-templates/rotate-file", None, Some(&c), false).await.status, StatusCode::OK);

    // A newer version replaces it; an archive that isn't one leaves the last in place.
    publish(&cat, &[("0.1.0", "0.38.0", &good, None), ("0.2.0", "0.38.0", &later, None)]);
    let t = templates(&s, &c, true).await;
    assert_eq!(t["version"], "0.2.0");
    assert_eq!(t["templates"].as_array().unwrap().len(), 1);
    publish(&cat, &[("0.3.0", "0.38.0", b"not an archive", None)]);
    let t = templates(&s, &c, true).await;
    assert_eq!(t["version"], "0.2.0");
    assert!(t["problem"].as_str().unwrap().contains("templates archive"), "{t}");

    // A catalog signed by someone else is refused, like for plugins.
    let other = CatalogServer::start().await;
    publish(&other, &[("0.1.0", "0.38.0", &good, None)]);
    let (url, key) = (format!("{}/catalog.json", other.base), cat.public_key());
    let s2 = server_with(move |cfg| {
        cfg.plugins.catalog_url = url;
        cfg.plugins.catalog_key = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [9u8; 32]);
        let _ = key;
    });
    let c2 = sign_in(&s2).await;
    let t = templates(&s2, &c2, false).await;
    assert_eq!(t["templates"], json!([]));
    assert!(t["problem"].is_string(), "{t}");
}
