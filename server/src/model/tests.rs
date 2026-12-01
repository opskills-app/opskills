use super::*;

fn input(name: &str, steps: Vec<(&str, &str)>) -> RunbookInput {
    RunbookInput {
        opskills: None,
        slug: None,
        name: name.into(),
        description: String::new(),
        tags: vec![" Web ".into(), "web".into(), "".into()],
        inputs: vec![],
        steps: steps.into_iter().map(|(n, r)| Step { name: n.into(), run: r.into(), ..Default::default() }).collect(),
        on_step_failure: FailurePolicy::Stop,
        output_limit: None,
        exact_order: false,
        mask: vec![],
        highlight: vec![],
        rollout: Rollout::default(),
        schedules: vec![],
        notifications: vec![],
        secrets: vec![],
        targets: Targets::default(),
        timeout_seconds: None,
        run_timeout_seconds: None,
        enabled: None,
        one_at_a_time: None,
    }
}

fn def(name: &str, kind: InputKind) -> InputDef {
    InputDef { name: name.into(), kind, ..Default::default() }
}

#[test]
fn inputs_are_validated() {
    let mut rb = input("x", vec![("a", "echo {{ inputs.service }}")]);
    assert!(rb.clone().validate().is_err(), "reference to a missing input");
    rb.inputs = vec![def("service", InputKind::Text)];
    assert!(rb.clone().validate().is_ok());
    for bad in ["Service", "1x", "a-b", "", &"x".repeat(41)] {
        let mut r = rb.clone();
        r.inputs = vec![def(bad, InputKind::Text)];
        assert!(r.validate().is_err(), "{bad}");
    }
    let mut dup = rb.clone();
    dup.inputs = vec![def("service", InputKind::Text), def("service", InputKind::Number)];
    assert!(dup.validate().is_err());
    let mut choice = rb.clone();
    choice.inputs = vec![def("service", InputKind::Choice)];
    assert!(choice.clone().validate().is_err(), "choice without choices");
    choice.inputs[0].choices = vec!["nginx".into(), " nginx ".into(), "redis".into()];
    assert_eq!(choice.validate().unwrap().inputs[0].choices, vec!["nginx", "redis"]);
    let mut secret_default = rb.clone();
    secret_default.inputs = vec![InputDef { default: Some("hunter22".into()), ..def("service", InputKind::Secret) }];
    assert!(secret_default.validate().is_err());
    let mut bad_default = rb.clone();
    bad_default.inputs = vec![InputDef { default: Some("ten".into()), ..def("service", InputKind::Number) }];
    assert!(bad_default.validate().is_err());
    let mut bad_pattern = rb.clone();
    bad_pattern.inputs = vec![InputDef { pattern: Some("(".into()), ..def("service", InputKind::Text) }];
    assert!(bad_pattern.validate().is_err());
}

#[test]
fn step_options_are_checked() {
    let mut rb = input("x", vec![("a", "true")]);
    rb.steps[0].retries = MAX_RETRIES + 1;
    assert!(rb.clone().validate().is_err());
    rb.steps[0].retries = 2;
    rb.steps[0].retry_delay_seconds = MAX_RETRY_DELAY + 1;
    assert!(rb.clone().validate().is_err());
    rb.steps[0].retry_delay_seconds = 5;
    rb.steps[0].timeout_seconds = Some(0);
    assert!(rb.clone().validate().is_err());
    rb.steps[0].timeout_seconds = Some(30);
    rb.output_limit = Some(OutputLimit { lines: 5, action: LimitAction::Fail });
    assert!(rb.clone().validate().is_err());
    rb.output_limit = Some(OutputLimit { lines: 100, action: LimitAction::Fail });
    assert!(rb.validate().is_ok());
    let parsed: RunbookInput = serde_json::from_value(serde_json::json!({
        "name": "x", "timeout_seconds": "2h",
        "steps": [{"name": "a", "run": "true", "timeout_seconds": "90s", "retry_delay_seconds": "1m"}]
    }))
    .unwrap();
    assert_eq!(parsed.timeout_seconds, Some(7200));
    assert_eq!(parsed.steps[0].timeout_seconds, Some(90));
    assert_eq!(parsed.steps[0].retry_delay_seconds, 60);
}

#[test]
fn rollouts_plan_their_waves() {
    let plan = |r: &Rollout, n: usize| r.waves(n).into_iter().map(|w| (w.label, w.hosts, w.concurrency)).collect::<Vec<_>>();
    let seq = Rollout::default();
    assert_eq!(plan(&seq, 3), vec![(String::new(), 0..3, 1)]);
    assert_eq!(plan(&Rollout { canary: 1, ..seq.clone() }, 3), vec![("Canary".into(), 0..1, 1), (String::new(), 1..3, 1)]);
    let par = Rollout { mode: RolloutMode::Parallel, ..seq.clone() };
    assert_eq!(plan(&par, 4), vec![(String::new(), 0..4, 4)]);
    assert_eq!(plan(&Rollout { max_parallel: 2, ..par.clone() }, 5), vec![(String::new(), 0..5, 2)]);
    let batches = Rollout { mode: RolloutMode::Batches, batch_size: Some(BatchSize::Percent(40)), canary: 1, ..seq.clone() };
    // 40% of 6 hosts is 3 (rounded up), after one canary host.
    assert_eq!(plan(&batches, 6), vec![("Canary".into(), 0..1, 1), ("Batch 1 of 2".into(), 1..4, 3), ("Batch 2 of 2".into(), 4..6, 2)]);
    assert_eq!(plan(&Rollout { canary: 9, ..batches.clone() }, 2), vec![(String::new(), 0..2, 2)], "a canary larger than the run is the whole run");
    assert!(plan(&par, 0).is_empty());
    assert!(!seq.stops_on_host_failure(FailurePolicy::FinishThenFail));
    assert!(seq.stops_on_host_failure(FailurePolicy::Stop));
    assert!(!Rollout { on_host_failure: Some(HostFailure::Continue), ..seq }.stops_on_host_failure(FailurePolicy::Stop));
}

/// Hosts for the order tests: a name, and attributes as `key=value`.
fn hosts_with(list: &[(&str, &[&str])]) -> Vec<RunHost> {
    list.iter()
        .map(|(name, attrs)| RunHost {
            id: name.to_string(),
            name: name.to_string(),
            attributes: attrs.iter().filter_map(|a| a.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            tags: vec![],
            ssh: None,
        })
        .collect()
}

#[test]
fn hosts_run_in_the_order_of_an_attribute() {
    let names = |hosts: &[RunHost]| hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(" ");
    let fleet = || {
        hosts_with(&[
            ("web-10", &["rank=3"]),
            ("db-2", &["rank=10", "role=primary"]),
            ("web-2", &["rank=2.5"]),
            ("cache", &[]),
            ("db-1", &["rank=10", "role=replica"]),
            ("old", &["rank=last"]),
            ("app", &["rank= "]),
        ])
    };
    let by = |key: &str, order: HostOrder| Rollout { order_by: Some(key.into()), order, ..Rollout::default() };
    // Without an order, the hosts stay as they came.
    let mut hosts = fleet();
    Rollout::default().order_hosts(&mut hosts);
    assert_eq!(names(&hosts), "web-10 db-2 web-2 cache db-1 old app");
    // Numbers by size, then text, then the hosts without the value, by name; equal
    // values by name.
    by("rank", HostOrder::Ascending).order_hosts(&mut hosts);
    assert_eq!(names(&hosts), "web-2 web-10 db-1 db-2 old app cache");
    // The other way round turns the values, not the hosts without one.
    by("rank", HostOrder::Descending).order_hosts(&mut hosts);
    assert_eq!(names(&hosts), "old db-1 db-2 web-10 web-2 app cache");
    // Names the way people read them: 2 before 10.
    by("name", HostOrder::Ascending).order_hosts(&mut hosts);
    assert_eq!(names(&hosts), "app cache db-1 db-2 old web-2 web-10");
    by("name", HostOrder::Descending).order_hosts(&mut hosts);
    assert_eq!(names(&hosts), "web-10 web-2 old db-2 db-1 cache app");

    assert_eq!(natural_cmp("web-2", "web-10"), std::cmp::Ordering::Less);
    assert_eq!(natural_cmp("web-02", "web-2"), std::cmp::Ordering::Less, "equal as numbers: the plain order decides");
    assert_eq!(natural_cmp("a", "a1"), std::cmp::Ordering::Less);
    assert_eq!(natural_cmp("10", "9"), std::cmp::Ordering::Greater);
    assert_eq!(natural_cmp("v1.10.0", "v1.9.3"), std::cmp::Ordering::Greater);
    assert_eq!(natural_cmp("same", "same"), std::cmp::Ordering::Equal);
    // An order that a sort can rely on, whatever the values: every pair agrees both ways.
    let mixed = hosts_with(&[("a", &["v=10"]), ("b", &["v=9"]), ("c", &["v=1x"]), ("d", &["v=9a"]), ("e", &[]), ("f", &["v=-3"]), ("g", &["v=1e2"]), ("h", &["v=nan"]), ("i", &["v=09"])]);
    for order in [HostOrder::Ascending, HostOrder::Descending] {
        let mut sorted = mixed.clone();
        by("v", order).order_hosts(&mut sorted);
        let mut again = sorted.clone();
        again.reverse();
        by("v", order).order_hosts(&mut again);
        assert_eq!(names(&sorted), names(&again), "{order:?}");
    }
    let mut sorted = mixed.clone();
    by("v", HostOrder::Ascending).order_hosts(&mut sorted);
    assert_eq!(names(&sorted), "f b i a g c d h e", "numbers first (9 and 09 are one number), then text, then no value");
}

#[test]
fn tiers_are_the_values_of_the_order() {
    let plan = |r: &Rollout, hosts: &[RunHost]| r.waves_for(hosts).into_iter().map(|w| (w.label, w.hosts, w.concurrency)).collect::<Vec<_>>();
    let tiers = Rollout { mode: RolloutMode::Tiers, order_by: Some("role".into()), ..Rollout::default() };
    let mut hosts = hosts_with(&[("db-1", &["role=replica"]), ("db-2", &["role=primary"]), ("db-3", &["role=replica"]), ("db-4", &[]), ("db-5", &["role=replica"])]);
    tiers.order_hosts(&mut hosts);
    assert_eq!(hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["db-2", "db-1", "db-3", "db-5", "db-4"]);
    assert_eq!(plan(&tiers, &hosts), vec![("Tier 1 of 3: role primary".into(), 0..1, 1), ("Tier 2 of 3: role replica".into(), 1..4, 3), ("Tier 3 of 3: no role".into(), 4..5, 1)]);
    // Replicas before the primary, two at a time, after one canary host.
    let careful = Rollout { order: HostOrder::Descending, max_parallel: 2, canary: 1, ..tiers.clone() };
    careful.order_hosts(&mut hosts);
    assert_eq!(hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["db-1", "db-3", "db-5", "db-2", "db-4"]);
    assert_eq!(
        plan(&careful, &hosts),
        vec![("Canary".into(), 0..1, 1), ("Tier 1 of 3: role replica".into(), 1..3, 2), ("Tier 2 of 3: role primary".into(), 3..4, 1), ("Tier 3 of 3: no role".into(), 4..5, 1)]
    );
    // Numbers that are equal are one tier, however they are written.
    let by_rank = Rollout { mode: RolloutMode::Tiers, order_by: Some("rank".into()), ..Rollout::default() };
    let mut ranked = hosts_with(&[("a", &["rank=2"]), ("b", &["rank=1.0"]), ("c", &["rank=1"]), ("d", &["rank=2"])]);
    by_rank.order_hosts(&mut ranked);
    assert_eq!(plan(&by_rank, &ranked), vec![("Tier 1 of 2: rank 1.0".into(), 0..2, 2), ("Tier 2 of 2: rank 2".into(), 2..4, 2)]);
    // One tier is a run without waves to name; other modes plan as they always did.
    let same = hosts_with(&[("a", &["role=web"]), ("b", &["role=web"])]);
    assert_eq!(plan(&tiers, &same), vec![(String::new(), 0..2, 2)]);
    assert_eq!(plan(&Rollout { order_by: Some("role".into()), ..Rollout::default() }, &same), vec![(String::new(), 0..2, 1)]);
    assert!(plan(&tiers, &[]).is_empty());
}

#[test]
fn rollouts_are_checked() {
    let parse = |v: serde_json::Value| serde_json::from_value::<Rollout>(v).map_err(|e| e.to_string()).and_then(|mut r| r.validate().map(|_| r));
    assert_eq!(parse(serde_json::json!({"mode": "batches", "batch_size": "25%", "pause_seconds": "1m"})).unwrap().batch_size, Some(BatchSize::Percent(25)));
    assert_eq!(parse(serde_json::json!({"mode": "batches", "batch_size": 3})).unwrap().batch_size, Some(BatchSize::Hosts(3)));
    assert_eq!(serde_json::to_value(BatchSize::Percent(25)).unwrap(), serde_json::json!("25%"));
    for bad in [
        serde_json::json!({"mode": "batches"}),
        serde_json::json!({"mode": "batches", "batch_size": 0}),
        serde_json::json!({"mode": "batches", "batch_size": "120%"}),
        serde_json::json!({"mode": "batches", "batch_size": "lots"}),
        serde_json::json!({"mode": "parallel", "batch_size": 2}),
        serde_json::json!({"mode": "sequential", "max_parallel": 2}),
        serde_json::json!({"mode": "parallel", "pause_seconds": "2h"}),
        serde_json::json!({"mode": "everywhere"}),
        serde_json::json!({"mode": "tiers"}),
        serde_json::json!({"order": "descending"}),
        serde_json::json!({"order_by": "Rack Number"}),
        serde_json::json!({"order_by": "hostname"}),
        serde_json::json!({"order_by": "rank", "order": "sideways"}),
        serde_json::json!({"mode": "batches", "batch_size": 2, "max_parallel": 2}),
    ] {
        assert!(parse(bad.clone()).is_err(), "{bad}");
    }
    let tiers = parse(serde_json::json!({"mode": "tiers", "order_by": " role ", "order": "descending", "max_parallel": 2})).unwrap();
    assert_eq!((tiers.order_by.as_deref(), tiers.order, tiers.max_parallel), (Some("role"), HostOrder::Descending, 2));
    assert_eq!(parse(serde_json::json!({"order_by": "name"})).unwrap().order_by.as_deref(), Some("name"));
    assert_eq!(parse(serde_json::json!({"order_by": "  "})).unwrap().order_by, None, "an empty order is no order");
    // What isn't set isn't written, so a runbook from before reads as it did.
    assert_eq!(serde_json::to_value(Rollout::default()).unwrap(), serde_json::json!({"mode": "sequential", "max_parallel": 0, "canary": 0, "pause_seconds": 0}));
}

#[test]
fn input_values_are_resolved() {
    let defs = vec![
        InputDef { required: true, pattern: Some("[a-z]+".into()), ..def("service", InputKind::Text) },
        InputDef { default: Some("3".into()), ..def("count", InputKind::Number) },
        def("dry_run", InputKind::Boolean),
        InputDef { choices: vec!["eu".into(), "us".into()], default: Some("eu".into()), ..def("region", InputKind::Choice) },
        def("token", InputKind::Secret),
    ];
    let given = |v: serde_json::Value| v.as_object().unwrap().clone();
    let ok = resolve_inputs(&defs, &given(serde_json::json!({"service": "nginx", "dry_run": true, "token": "abcd"}))).unwrap();
    let get = |n: &str| ok.iter().find(|i| i.name == n).unwrap().value.clone();
    assert_eq!((get("service"), get("count"), get("dry_run"), get("region"), get("token")), ("nginx".into(), "3".into(), "true".into(), "eu".into(), "abcd".into()));
    assert!(ok.iter().find(|i| i.name == "token").unwrap().secret);
    assert_eq!(ok[0].env_name(), "OPSKILLS_INPUT_SERVICE");
    for bad in [
        serde_json::json!({}),
        serde_json::json!({"service": ""}),
        serde_json::json!({"service": "Nginx"}),
        serde_json::json!({"service": "nginx", "count": "many"}),
        serde_json::json!({"service": "nginx", "dry_run": "maybe"}),
        serde_json::json!({"service": "nginx", "region": "asia"}),
        serde_json::json!({"service": "nginx", "nope": 1}),
        serde_json::json!({"service": ["a"]}),
    ] {
        assert!(resolve_inputs(&defs, &given(bad.clone())).is_err(), "{bad}");
    }
}

#[test]
fn validation_normalizes_and_rejects() {
    let ok = input("  Check disk  ", vec![("", "df -h")]).validate().unwrap();
    assert_eq!(ok.name, "Check disk");
    assert_eq!(ok.tags, vec!["web"]);
    assert_eq!(ok.steps[0].name, "Step 1");
    assert!(input("", vec![("a", "true")]).validate().is_err());
    assert!(input("x", vec![]).validate().is_err());
    assert!(input("x", vec![("a", "   ")]).validate().is_err());
    let mut bad_tag = input("x", vec![("a", "true")]);
    bad_tag.tags = vec!["no spaces".into()];
    assert!(bad_tag.validate().is_err());
    let mut bad_secret = input("x", vec![("a", "true")]);
    bad_secret.secrets = vec!["db_password".into()];
    assert!(bad_secret.validate().is_err());
    for name in ["PATH", "OPSKILLS_X", "1ABC", ""] {
        assert!(validate_secret_name(name).is_err(), "{name}");
    }
    assert!(validate_secret_name("DB_PASSWORD").is_ok());
    assert!(validate_secret_value("abc").is_err());
    let mut bad_timeout = input("x", vec![("a", "true")]);
    bad_timeout.timeout_seconds = Some(0);
    assert!(bad_timeout.validate().is_err());
}

#[test]
fn secret_paths_and_references() {
    for ok in ["DB_PASSWORD", "prod/DB_PASSWORD", "prod/db-1/eu.west/DB_PASSWORD", "a/b/c/d/e/KEY"] {
        assert!(validate_secret_path(ok).is_ok(), "{ok}");
    }
    for bad in ["prod/db_password", "Prod/KEY", "a/b/c/d/e/f/KEY", "/KEY", "prod//KEY", ".hidden/KEY", "../KEY", "prod/", "pro d/KEY"] {
        assert!(validate_secret_path(bad).is_err(), "{bad}");
    }
    assert!(validate_workspace_secret_path("shared/KEY").is_err());
    assert!(validate_workspace_secret_path("sharedx/KEY").is_ok());
    assert_eq!(SecretRef::parse("shared/smtp/PASS"), Ok(SecretRef::Shared("smtp/PASS".into())));
    assert_eq!(SecretRef::parse("prod/PASS"), Ok(SecretRef::Workspace("prod/PASS".into())));
    assert_eq!(secret_env_name("shared/smtp/PASS"), "PASS");
}

#[test]
fn no_two_secrets_share_an_encryption_binding() {
    // Before folders, these were the only bindings; they must not change.
    assert_eq!(secret_binding("default", "DB_PASSWORD"), "DB_PASSWORD");
    assert_eq!(secret_binding("ops", "DB_PASSWORD"), "ops/DB_PASSWORD");
    let all = [
        secret_binding("default", "ops/DB_PASSWORD"),
        secret_binding("ops", "DB_PASSWORD"),
        secret_binding("default", "DB_PASSWORD"),
        secret_binding("ops", "x/DB_PASSWORD"),
        shared_secret_binding("ops/DB_PASSWORD"),
        shared_secret_binding("DB_PASSWORD"),
    ];
    let unique: std::collections::BTreeSet<_> = all.iter().collect();
    assert_eq!(unique.len(), all.len(), "{all:?}");
}
