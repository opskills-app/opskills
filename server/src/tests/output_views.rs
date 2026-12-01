//! How a step's output is shown: quiet lines, highlights, and blocks the run's page
//! draws as a table, JSON or Markdown.

use super::*;

async fn finished(s: &TestServer, c: &str, rb: &str) -> Value {
    let r = start_with(s, c, rb, json!({})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    wait_finished(s, c, r.json()["id"].as_str().unwrap()).await
}

/// The run's lines as the API gives them, with `query` (like `?quiet=hide`).
async fn lines(s: &TestServer, c: &str, run: &Value, query: &str) -> Vec<Value> {
    let r = call(&s.app, "GET", &format!("/api/v1/runs/{}/logs{query}", run["id"].as_str().unwrap()), None, Some(c), false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()["lines"].as_array().unwrap().clone()
}

fn find<'a>(lines: &'a [Value], text: &str) -> &'a Value {
    lines.iter().find(|l| l["line"] == text).unwrap_or_else(|| panic!("no line {text:?} in {lines:?}"))
}

fn texts(lines: &[Value]) -> Vec<&str> {
    lines.iter().filter(|l| l["stream"] != "system").map(|l| l["line"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn quiet_lines_are_kept_and_marked_and_a_failed_step_shows_them() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Build",
        "on_step_failure": "finish_then_fail",
        "steps": [
            {"name": "Compile", "run": "echo cc a.c; echo cc b.c; echo 'RESULT: 2 files'", "output": {"quiet": "not_matching", "quiet_pattern": "^RESULT"}},
            {"name": "Noise", "run": "echo '+ set -x'; echo done", "output": {"quiet": "matching", "quiet_pattern": "^\\+ "}},
            {"name": "Silent", "run": "echo nothing to see", "output": {"quiet": "all"}},
            {"name": "Breaks", "run": "echo the detail that matters; exit 3", "output": {"quiet": "all"}},
            {"name": "Plain", "run": "echo plain"}
        ]
    }))
    .await;
    let got = call(&s.app, "GET", &format!("/api/v1/runbooks/{rb}"), None, Some(&c), false).await.json();
    assert_eq!(got["steps"][0]["output"], json!({"quiet": "not_matching", "quiet_pattern": "^RESULT"}));
    assert!(got["steps"][4].get("output").is_none(), "{}", got["steps"][4]);

    let run = finished(&s, &c, &rb).await;
    assert_eq!(run["status"], "failed");
    assert_eq!(run["steps"][0]["output"]["quiet"], "not_matching", "the run keeps how each step was shown");

    // Everything is kept, and the quiet lines say so.
    let all = lines(&s, &c, &run, "").await;
    assert_eq!(texts(&all), ["cc a.c", "cc b.c", "RESULT: 2 files", "+ set -x", "done", "nothing to see", "the detail that matters", "plain"]);
    for (text, quiet) in [("cc a.c", true), ("RESULT: 2 files", false), ("+ set -x", true), ("done", false), ("nothing to see", true), ("the detail that matters", true), ("plain", false)] {
        assert_eq!(find(&all, text).get("quiet").and_then(Value::as_bool).unwrap_or(false), quiet, "{text}");
    }
    assert!(all.iter().filter(|l| l["stream"] == "system").all(|l| l.get("quiet").is_none()), "what OpSkills says is never quiet");

    // Without them: the quiet lines of the steps that went well are gone, the failed step's stay.
    let shown = lines(&s, &c, &run, "?quiet=hide").await;
    assert_eq!(texts(&shown), ["RESULT: 2 files", "done", "the detail that matters", "plain"]);
    assert_eq!(texts(&lines(&s, &c, &run, "?quiet=show").await).len(), 8);
    let text = call(&s.app, "GET", &format!("/api/v1/runs/{}/logs.txt?raw=true&quiet=hide&stream=stdout", run["id"].as_str().unwrap()), None, Some(&c), false).await;
    assert_eq!(text.body, "RESULT: 2 files\ndone\nthe detail that matters\nplain\n");
    let bad = call(&s.app, "GET", &format!("/api/v1/runs/{}/logs?quiet=loud", run["id"].as_str().unwrap()), None, Some(&c), false).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{}", bad.body);
}

#[tokio::test]
async fn highlights_are_marks_on_the_lines() {
    let s = server();
    let c = sign_in(&s).await;
    assert_eq!(add_secret(&s, &c, "TOKEN", "s3cr3t-value").await.status, StatusCode::CREATED);
    let rb = create(&s, &c, json!({
        "name": "Check disks",
        "secrets": ["TOKEN"],
        "highlight": [{"pattern": "ERROR|FATAL", "color": "red"}, {"pattern": "\\d+%", "color": "blue"}],
        "steps": [
            {"name": "Disks", "run": "echo 'ok / 41%'; echo 'ERROR disk full on /var 100%'; echo \"token $TOKEN\"; echo 'ERROR on stderr' >&2",
             "output": {"highlight": [{"pattern": "(disk) (full)"}, {"pattern": "s3cr3t|\u{2022}+", "color": "purple"}]}},
            {"name": "Other", "run": "echo 'FATAL: 7% left'"}
        ]
    }))
    .await;
    let run = finished(&s, &c, &rb).await;
    assert_eq!(run["highlight"], json!([{"pattern": "ERROR|FATAL", "color": "red"}, {"pattern": "\\d+%", "color": "blue"}]));
    let all = lines(&s, &c, &run, "").await;
    assert_eq!(find(&all, "ok / 41%")["marks"], json!([[5, 8, "blue"]]));
    // The step's own highlights (its groups), then the runbook's.
    assert_eq!(find(&all, "ERROR disk full on /var 100%")["marks"], json!([[0, 5, "red"], [6, 10, "amber"], [11, 15, "amber"], [24, 28, "blue"]]));
    assert_eq!(find(&all, "ERROR on stderr")["marks"], json!([[0, 5, "red"]]), "standard error too");
    // The runbook's highlights reach every step.
    assert_eq!(find(&all, "FATAL: 7% left")["marks"], json!([[0, 5, "red"], [7, 9, "blue"]]));
    // A highlight sees the line as it is shown: the secret is already hidden.
    let hidden = all.iter().find(|l| l["line"].as_str().unwrap().starts_with("token ")).unwrap();
    assert!(!hidden["line"].as_str().unwrap().contains("s3cr3t"), "{hidden}");
    assert_eq!(hidden["marks"][0][2], "purple", "{hidden}");
    assert!(all.iter().filter(|l| l["stream"] == "system").all(|l| l.get("marks").is_none()));
}

#[tokio::test]
async fn a_view_marks_the_lines_of_a_block() {
    let s = server();
    let c = sign_in(&s).await;
    let rb = create(&s, &c, json!({
        "name": "Report",
        "steps": [
            {"name": "Whole step", "run": "echo name,use; echo 'note on stderr' >&2; echo /,41%; echo /var,93%", "output": {"view": "csv"}},
            {"name": "Blocks", "run": "echo before\necho '::view json'\necho '[{\"name\": \"web-1\"},'\necho ' {\"name\": \"web-2\"}]'\necho '::endview'\necho between\necho '::view md'\necho '# Title'\necho '::view html'\necho '<b>no</b>'"},
            {"name": "Twice", "retries": 1, "run": "echo '::view keyvalue'; echo a=1; test -f again || { touch again; exit 1; }"}
        ]
    }))
    .await;
    let run = finished(&s, &c, &rb).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    let all = lines(&s, &c, &run, "").await;

    // The whole of a step's standard output is one block, numbered by its first line.
    let first = find(&all, "name,use");
    let block = first["block"].as_u64().unwrap();
    assert_eq!((first["view"].as_str(), block), (Some("csv"), first["seq"].as_u64().unwrap()));
    for text in ["/,41%", "/var,93%"] {
        assert_eq!((find(&all, text)["view"].as_str(), find(&all, text)["block"].as_u64()), (Some("csv"), Some(block)), "{text}");
    }
    assert!(find(&all, "note on stderr").get("view").is_none(), "a block holds standard output");

    // Blocks a step opens and closes itself; the lines that do it aren't output.
    assert!(!texts(&all).iter().any(|t| t.starts_with("::view json") || t.starts_with("::endview") || t.starts_with("::view md")), "{:?}", texts(&all));
    assert!(find(&all, "before").get("view").is_none() && find(&all, "between").get("view").is_none());
    let json_block = find(&all, "[{\"name\": \"web-1\"},");
    assert_eq!(json_block["view"], "json");
    assert_eq!(find(&all, " {\"name\": \"web-2\"}]")["block"], json_block["block"]);
    // A block left open ends with the step; a kind nobody knows stays a line, with a word about it.
    let title = find(&all, "# Title");
    assert_eq!(title["view"], "markdown");
    assert_eq!(find(&all, "::view html")["view"], "markdown", "an unknown kind is a line of the open block");
    assert_eq!(find(&all, "<b>no</b>")["block"], title["block"]);
    assert!(all.iter().any(|l| l["stream"] == "system" && l["line"].as_str().unwrap().contains("doesn't open a view")), "{all:?}");

    // Each try has its own block.
    let tries: Vec<u64> = all.iter().filter(|l| l["line"] == "a=1").map(|l| l["block"].as_u64().unwrap()).collect();
    assert_eq!(tries.len(), 2);
    assert_ne!(tries[0], tries[1]);
    assert!(all.iter().filter(|l| l["line"] == "a=1").all(|l| l["view"] == "keyvalue"));
}

#[tokio::test]
async fn output_options_are_checked_when_the_runbook_is_saved() {
    let s = server();
    let c = sign_in(&s).await;
    let save = |body: Value| call(&s.app, "POST", "/api/v1/runbooks", Some(body), Some(&c), true);
    for (output, why) in [
        (json!({"quiet": "matching"}), "needs the pattern"),
        (json!({"quiet": "all", "quiet_pattern": "x"}), "goes with"),
        (json!({"quiet": "not_matching", "quiet_pattern": "("}), "quiet pattern"),
        (json!({"highlight": [{"pattern": "a*"}]}), "empty text"),
        (json!({"view": "html"}), "unknown variant"),
        (json!({"colour": "red"}), "unknown field"),
    ] {
        let r = save(json!({"name": "x", "steps": [{"name": "a", "run": "true", "output": output}]})).await;
        assert!(r.status.is_client_error(), "{output}: {}", r.body);
        assert!(r.body.contains(why), "{output}: {}", r.body);
    }
    let r = save(json!({"name": "x", "steps": [{"name": "a", "approval": {"message": "ok?"}, "output": {"quiet": "all"}}]})).await;
    assert!(r.status.is_client_error() && r.body.contains("only a step that runs a command or a plugin's step"), "{}", r.body);
    let many: Vec<Value> = (0..11).map(|n| json!({"pattern": format!("p{n}")})).collect();
    let r = save(json!({"name": "x", "highlight": many, "steps": [{"name": "a", "run": "true"}]})).await;
    assert!(r.status.is_client_error() && r.body.contains("Highlights: at most 10"), "{}", r.body);
    // An empty `output` is no output at all.
    let r = save(json!({"name": "x", "steps": [{"name": "a", "run": "true", "output": {}}]})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert!(r.json()["steps"][0].get("output").is_none(), "{}", r.body);
}
