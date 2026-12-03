//! Runbooks as files: one YAML document per runbook, with the API's field names.
//!
//! A file holds what a runbook is, and nothing a server made up: no id, no times, no
//! history. It names other things the way people do, a host by its name and a called
//! runbook by its slug, so the same file means the same on every server. Secrets are in
//! it by name only. Whatever has its usual value is left out, and writing the same
//! runbook twice gives the same bytes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_norway::{Mapping, Value};

use crate::model::{Capture, Color, Condition, EndScope, EndStep, Highlight, HostOrder, OutputOptions, RefreshStep};
use crate::model::{
    ApprovalStep, CallStep, CopyStep, FailurePolicy, HttpStep, InputDef, InputKind, LimitAction, Notification, OutputLimit, PluginNotify, PluginStep, Rollout, RolloutMode, Runbook, RunbookInput, Schedule, Step,
    Targets, WebhookAuth, WebhookHeader, DEFAULT_STEP_TIMEOUT, LOCAL_HOST_ID, RUNBOOK_FILE_FORMAT,
};

/// Most runbooks one import can hold.
pub const MAX_DOCUMENTS: usize = 500;

/// How a workspace's hosts and runbooks are named in files.
#[derive(Clone, Debug, Default)]
pub struct Names {
    /// `(id, name)` of every host of the workspace.
    pub hosts: Vec<(String, String)>,
    /// `(id, slug)` of every runbook of the workspace.
    pub runbooks: Vec<(String, String)>,
}

impl Names {
    /// A host in a file: its name, or its id when the name wouldn't find it again
    /// (two hosts with one name, or a host called like the server itself).
    fn host_out(&self, id: &str) -> String {
        if id == LOCAL_HOST_ID {
            return id.to_string();
        }
        match self.hosts.iter().find(|(i, _)| i == id) {
            Some((_, name)) if name != LOCAL_HOST_ID && self.hosts.iter().filter(|(_, n)| n == name).count() == 1 => name.clone(),
            _ => id.to_string(),
        }
    }

    /// The host a file means: `local` is the server itself, otherwise a host's name,
    /// or its id.
    fn host_in(&self, name: &str) -> Result<String, String> {
        if name == LOCAL_HOST_ID {
            return Ok(name.to_string());
        }
        let named: Vec<&String> = self.hosts.iter().filter(|(_, n)| n == name).map(|(id, _)| id).collect();
        match named.as_slice() {
            [id] => Ok((*id).clone()),
            [] => match self.hosts.iter().find(|(id, _)| id == name) {
                Some((id, _)) => Ok(id.clone()),
                None => Err(format!("there is no host called {name} in this workspace. Add it first, or target hosts by tag or with a filter.")),
            },
            several => Err(format!("{} hosts are called {name}; target them by tag or with a filter, or rename one.", several.len())),
        }
    }

    fn runbook_out(&self, id: &str) -> String {
        self.runbooks.iter().find(|(i, _)| i == id).map_or_else(|| id.to_string(), |(_, slug)| slug.clone())
    }

    fn runbook_in(&self, slug: &str) -> Option<String> {
        self.runbooks.iter().find(|(_, s)| s == slug).map(|(id, _)| id.clone())
    }
}

pub(crate) fn text(v: &str) -> Value {
    Value::String(v.to_string())
}

/// A word the API writes for a choice, like `finish_then_fail` or `"25%"`.
pub(crate) fn word<T: Serialize>(v: &T) -> Value {
    serde_norway::to_value(v).unwrap_or(Value::Null)
}

/// A mapping being written, keys in the order they are put.
#[derive(Default)]
pub(crate) struct Map(Mapping);

impl Map {
    pub(crate) fn put(&mut self, key: &str, value: Value) {
        self.0.insert(text(key), value);
    }
    pub(crate) fn text(&mut self, key: &str, v: &str) {
        if !v.is_empty() {
            self.put(key, text(v));
        }
    }
    pub(crate) fn opt_text(&mut self, key: &str, v: &Option<String>) {
        if let Some(v) = v {
            self.put(key, text(v));
        }
    }
    pub(crate) fn flag(&mut self, key: &str, on: bool) {
        if on {
            self.put(key, Value::Bool(true));
        }
    }
    /// A switch that is on unless the file says otherwise.
    pub(crate) fn off(&mut self, key: &str, on: bool) {
        if !on {
            self.put(key, Value::Bool(false));
        }
    }
    pub(crate) fn number(&mut self, key: &str, n: u64) {
        if n != 0 {
            self.put(key, Value::Number(n.into()));
        }
    }
    pub(crate) fn opt_number(&mut self, key: &str, n: Option<u64>) {
        if let Some(n) = n {
            self.put(key, Value::Number(n.into()));
        }
    }
    pub(crate) fn texts(&mut self, key: &str, list: &[String]) {
        if !list.is_empty() {
            self.put(key, Value::Sequence(list.iter().map(|v| text(v)).collect()));
        }
    }
    pub(crate) fn pairs(&mut self, key: &str, map: &BTreeMap<String, String>) {
        if !map.is_empty() {
            self.put(key, Value::Mapping(map.iter().map(|(k, v)| (text(k), text(v))).collect()));
        }
    }
    pub(crate) fn list(&mut self, key: &str, items: Vec<Value>) {
        if !items.is_empty() {
            self.put(key, Value::Sequence(items));
        }
    }
    /// A part of the runbook, when it has anything to say.
    pub(crate) fn part(&mut self, key: &str, part: Map) {
        if !part.0.is_empty() {
            self.put(key, part.done());
        }
    }
    pub(crate) fn done(self) -> Value {
        Value::Mapping(self.0)
    }
}

/// A one-time schedule's moment, as people write it: `2026-12-01T03:15:00Z`.
fn moment(ms: u64) -> Value {
    match i64::try_from(ms).ok().and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis) {
        Some(t) => text(&t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)),
        None => Value::Number(ms.into()),
    }
}

fn targets(t: &Targets, names: &Names) -> Map {
    let Targets { hosts, tags, filter, pick } = t;
    let mut m = Map::default();
    m.texts("hosts", &hosts.iter().map(|id| names.host_out(id)).collect::<Vec<_>>());
    m.texts("tags", tags);
    m.text("filter", filter);
    m.opt_number("pick", pick.map(u64::from));
    m
}

fn rollout(r: &Rollout) -> Map {
    let Rollout { mode, max_parallel, batch_size, canary, pause_seconds, on_host_failure, order_by, order } = r;
    let mut m = Map::default();
    if *mode != RolloutMode::default() {
        m.put("mode", word(mode));
    }
    m.number("max_parallel", u64::from(*max_parallel));
    if let Some(size) = batch_size {
        m.put("batch_size", word(size));
    }
    m.number("canary", u64::from(*canary));
    m.number("pause_seconds", *pause_seconds);
    if let Some(what) = on_host_failure {
        m.put("on_host_failure", word(what));
    }
    m.opt_text("order_by", order_by);
    if *order != HostOrder::default() {
        m.put("order", word(order));
    }
    m
}

fn input(def: &InputDef) -> Value {
    let InputDef { name, label, description, kind, required, default, choices, pattern } = def;
    let mut m = Map::default();
    m.put("name", text(name));
    m.text("label", label);
    m.text("description", description);
    if *kind != InputKind::default() {
        m.put("type", word(kind));
    }
    m.flag("required", *required);
    m.texts("choices", choices);
    m.opt_text("default", default);
    m.opt_text("pattern", pattern);
    m.done()
}

fn step(s: &Step, names: &Names) -> Value {
    let Step { id, name, run, copy, call, approval, http, plugin, end, when, capture, output, timeout_seconds, retries, retry_delay_seconds, continue_on_error, refresh } = s;
    let mut m = Map::default();
    m.opt_text("id", id);
    m.put("name", text(name));
    m.list(
        "when",
        when.iter()
            .map(|Condition { value, runbook, op, to }| {
                let mut c = Map::default();
                c.opt_text("value", value);
                c.opt_text("runbook", runbook);
                c.put("op", word(op));
                c.text("to", to);
                c.done()
            })
            .collect(),
    );
    if !run.trim().is_empty() {
        m.put("run", text(run));
    }
    if let Some(CopyStep { to, content, secret, mode }) = copy {
        let mut c = Map::default();
        c.put("to", text(to));
        c.opt_text("content", content);
        c.opt_text("secret", secret);
        c.opt_text("mode", mode);
        m.put("copy", c.done());
    }
    if let Some(CallStep { runbook, inputs }) = call {
        let mut c = Map::default();
        c.put("runbook", text(&names.runbook_out(runbook)));
        c.pairs("inputs", inputs);
        m.put("call", c.done());
    }
    if let Some(ApprovalStep { message, role, users, required, timeout_seconds, allow_starter }) = approval {
        let mut a = Map::default();
        a.text("message", message);
        if let Some(role) = role {
            a.put("role", word(role));
        }
        a.texts("users", users);
        if *required != 1 {
            a.put("required", Value::Number((*required).into()));
        }
        a.opt_number("timeout_seconds", *timeout_seconds);
        a.flag("allow_starter", *allow_starter);
        m.put("approval", a.done());
    }
    if let Some(HttpStep { method, url, headers, body, expect, follow_redirects }) = http {
        let mut h = Map::default();
        if method != "GET" {
            h.put("method", text(method));
        }
        h.put("url", text(url));
        h.pairs("headers", headers);
        h.opt_text("body", body);
        h.list("expect", expect.iter().map(|code| Value::Number((*code).into())).collect());
        h.flag("follow_redirects", *follow_redirects);
        m.put("http", h.done());
    }
    if let Some(PluginStep { name, step, settings, all_hosts, on, connection }) = plugin {
        let mut p = Map::default();
        p.put("name", text(name));
        p.put("step", text(step));
        p.opt_text("connection", connection);
        // The host the plugin runs on goes by its name, like a targeted host.
        if let Some(host) = on {
            p.put("on", text(&names.host_out(host)));
        }
        p.pairs("settings", settings);
        p.flag("all_hosts", *all_hosts);
        m.put("plugin", p.done());
    }
    if let Some(RefreshStep { sources }) = refresh {
        let mut r = Map::default();
        r.texts("sources", sources);
        m.put("refresh", r.done());
    }
    if let Some(EndStep { status, message, scope }) = end {
        let mut e = Map::default();
        e.put("status", word(status));
        e.text("message", message);
        if *scope != EndScope::default() {
            e.put("scope", word(scope));
        }
        m.put("end", e.done());
    }
    m.list(
        "capture",
        capture
            .iter()
            .map(|Capture { name, regex, json, shared }| {
                let mut c = Map::default();
                c.put("name", text(name));
                c.opt_text("regex", regex);
                c.opt_text("json", json);
                c.flag("shared", *shared);
                c.done()
            })
            .collect(),
    );
    if let Some(OutputOptions { quiet, quiet_pattern, highlight: marks, view }) = output {
        let mut o = Map::default();
        if let Some(quiet) = quiet {
            o.put("quiet", word(quiet));
        }
        o.opt_text("quiet_pattern", quiet_pattern);
        o.list("highlight", marks.iter().map(highlight).collect());
        if let Some(view) = view {
            o.put("view", word(view));
        }
        m.put("output", o.done());
    }
    m.opt_number("timeout_seconds", *timeout_seconds);
    m.number("retries", u64::from(*retries));
    m.number("retry_delay_seconds", *retry_delay_seconds);
    m.flag("continue_on_error", *continue_on_error);
    m.done()
}

fn highlight(h: &Highlight) -> Value {
    let Highlight { pattern, color } = h;
    let mut m = Map::default();
    m.put("pattern", text(pattern));
    if *color != Color::default() {
        m.put("color", word(color));
    }
    m.done()
}

fn schedule(s: &Schedule) -> Value {
    // The id is the server's own; a file's schedules are known by what they say.
    let Schedule { id: _, name, cron, at, timezone, enabled, inputs } = s;
    let mut m = Map::default();
    m.text("name", name);
    m.opt_text("cron", cron);
    if let Some(at) = at {
        m.put("at", moment(*at));
    }
    if timezone != "UTC" {
        m.put("timezone", text(timezone));
    }
    m.off("enabled", *enabled);
    m.pairs("inputs", inputs);
    m.done()
}

fn notification(n: &Notification) -> Value {
    let Notification { id: _, on, slow_after_seconds, email, webhook, headers, auth, body, plugin, enabled } = n;
    let mut m = Map::default();
    m.list("on", on.iter().map(|event| text(event.as_str())).collect());
    m.opt_number("slow_after_seconds", *slow_after_seconds);
    m.texts("email", email);
    m.opt_text("webhook", webhook);
    m.list(
        "headers",
        headers
            .iter()
            .map(|WebhookHeader { name, value }| {
                let mut h = Map::default();
                h.put("name", text(name));
                h.put("value", text(value));
                h.done()
            })
            .collect(),
    );
    if let Some(auth) = auth {
        let mut a = Map::default();
        match auth {
            WebhookAuth::Bearer { secret } => {
                a.put("type", text("bearer"));
                a.put("secret", text(secret));
            }
            WebhookAuth::Basic { username, secret } => {
                a.put("type", text("basic"));
                a.put("username", text(username));
                a.put("secret", text(secret));
            }
        }
        m.put("auth", a.done());
    }
    m.opt_text("body", body);
    if let Some(PluginNotify { name, notify, connection, settings }) = plugin {
        let mut p = Map::default();
        p.put("name", text(name));
        p.put("notify", text(notify));
        p.opt_text("connection", connection);
        p.pairs("settings", settings);
        m.put("plugin", p.done());
    }
    m.off("enabled", *enabled);
    m.done()
}

/// The runbook as a file's document. Every field is named here, so a field added to a
/// runbook later doesn't compile until someone decides how a file holds it.
pub fn document(rb: &Runbook, names: &Names) -> Value {
    let Runbook {
        id: _,
        workspace: _,
        slug,
        // Where it came from is the server's business, not the file's.
        git: _,
        name,
        description,
        tags,
        inputs,
        steps,
        on_step_failure,
        output_limit,
        exact_order,
        mask,
        highlight: marks,
        rollout: spread,
        schedules,
        notifications,
        secrets,
        targets: on,
        timeout_seconds,
        run_timeout_seconds,
        enabled,
        one_at_a_time,
        created_at: _,
        updated_at: _,
    } = rb;
    let mut m = Map::default();
    m.put("opskills", text(RUNBOOK_FILE_FORMAT));
    m.put("slug", text(slug));
    m.put("name", text(name));
    m.text("description", description);
    m.texts("tags", tags);
    m.off("enabled", *enabled);
    m.flag("one_at_a_time", *one_at_a_time);
    m.part("targets", targets(on, names));
    m.part("rollout", rollout(spread));
    m.list("inputs", inputs.iter().map(input).collect());
    m.texts("secrets", secrets);
    m.list("steps", steps.iter().map(|s| step(s, names)).collect());
    if *on_step_failure != FailurePolicy::default() {
        m.put("on_step_failure", word(on_step_failure));
    }
    if *timeout_seconds != DEFAULT_STEP_TIMEOUT {
        m.put("timeout_seconds", Value::Number((*timeout_seconds).into()));
    }
    m.opt_number("run_timeout_seconds", *run_timeout_seconds);
    if *output_limit != OutputLimit::default() {
        let OutputLimit { lines, action } = output_limit;
        let mut limit = Map::default();
        limit.put("lines", Value::Number((*lines).into()));
        if *action != LimitAction::default() {
            limit.put("action", word(action));
        }
        m.put("output_limit", limit.done());
    }
    m.flag("exact_order", *exact_order);
    m.texts("mask", mask);
    m.list("highlight", marks.iter().map(highlight).collect());
    m.list("schedules", schedules.iter().map(schedule).collect());
    m.list("notifications", notifications.iter().map(notification).collect());
    m.done()
}

/// The runbook's file.
pub fn write(rb: &Runbook, names: &Names) -> String {
    crate::yaml::write(&document(rb, names))
}

/// Several runbooks in one file, a document each, ordered by slug.
pub fn write_all(runbooks: &[Runbook], names: &Names) -> String {
    let mut sorted: Vec<&Runbook> = runbooks.iter().collect();
    sorted.sort_by(|a, b| a.slug.cmp(&b.slug));
    sorted.iter().map(|rb| format!("---\n{}", write(rb, names))).collect()
}

/// The runbooks in a file's text, one per YAML document, each as the API takes it or
/// with what is wrong with it. An empty document (a file that only ends with `---`) is
/// not a runbook and is skipped; reading stops at a document that isn't YAML at all,
/// since nothing after it can be told apart.
pub fn read(content: &str) -> Vec<Result<RunbookInput, String>> {
    // First as plain YAML: how many documents there are, and where it stops being YAML.
    let mut whole = 0;
    let mut broken = None;
    for document in serde_norway::Deserializer::from_str(content) {
        match Value::deserialize(document) {
            Ok(_) => whole += 1,
            Err(e) => {
                broken = Some(explain(&e));
                break;
            }
        }
    }
    let mut out = Vec::new();
    for document in serde_norway::Deserializer::from_str(content).take(whole) {
        match Option::<RunbookInput>::deserialize(document) {
            Ok(Some(input)) => out.push(match (&input.opskills, &input.slug) {
                (None, _) => Err(format!("This has no `opskills: {RUNBOOK_FILE_FORMAT}` line, so it isn't read as a runbook file.")),
                (_, None) => Err("A runbook file needs a slug, like `slug: restart-web`: it is how an import finds the runbook again.".to_string()),
                _ => Ok(input),
            }),
            Ok(None) => {}
            Err(e) => out.push(Err(explain(&e))),
        }
    }
    out.extend(broken.map(Err));
    out
}

/// What the YAML library found wrong, with the line first: `Line 6: steps[0].retries:
/// invalid type: string "twice", expected u32.`
pub(crate) fn explain(e: &serde_norway::Error) -> String {
    let message = e.to_string();
    let end = |m: &str| if m.ends_with(['.', '!', '?']) { "" } else { "." };
    match e.location() {
        Some(at) => {
            let message = message.strip_suffix(&format!(" at line {} column {}", at.line(), at.column())).unwrap_or(&message);
            format!("Line {}: {message}{}", at.line(), end(message))
        }
        None => format!("{message}{}", end(&message)),
    }
}

/// What a file names that this workspace doesn't have.
#[derive(Debug, Default)]
pub struct Unresolved {
    /// What is wrong, as an import reports it.
    pub problems: Vec<String>,
    /// Hosts the file targets by name that aren't in the workspace. They are among the
    /// problems too; an import that can go on without them takes them from here.
    pub missing_hosts: Vec<String>,
}

/// Turn what a file names into what the server stores: hosts by name and called
/// runbooks by slug become ids. Returns everything that couldn't be found.
pub fn resolve(input: &mut RunbookInput, names: &Names, without_missing_hosts: bool) -> Unresolved {
    let mut problems = Vec::new();
    let mut missing_hosts = Vec::new();
    let mut hosts = Vec::new();
    for name in &input.targets.hosts {
        let name = name.trim();
        match names.host_in(name) {
            Ok(id) if !hosts.contains(&id) => hosts.push(id),
            Ok(_) => {}
            // No host of that name or id at all, as against several of one name.
            Err(_) if without_missing_hosts && !names.hosts.iter().any(|(id, n)| n == name || id == name) => missing_hosts.push(name.to_string()),
            Err(why) => problems.push(format!("Targets: {why}")),
        }
    }
    input.targets.hosts = hosts;
    for (i, step) in input.steps.iter_mut().enumerate() {
        if let Some(call) = step.call.as_mut() {
            let slug = call.runbook.trim().to_string();
            match names.runbook_in(&slug) {
                Some(id) => call.runbook = id,
                None => problems.push(format!("Step {}: it calls the runbook {slug}, which is neither in this workspace nor among these files.", i + 1)),
            }
        }
        // The host a plugin's step runs its program on is named like a targeted host.
        if let Some(on) = step.plugin.as_mut().and_then(|p| p.on.as_mut()) {
            match names.host_in(on.trim()) {
                Ok(id) => *on = id,
                Err(why) => problems.push(format!("Step {}: the plugin is to run on a host, but {why}", i + 1)),
            }
        }
    }
    Unresolved { problems, missing_hosts }
}

/// Lines of context around each change in a diff.
const CONTEXT: usize = 3;

/// What changes between two files, as a unified diff: `-` lines go, `+` lines come.
/// Empty when they are the same.
pub fn diff(old: &str, new: &str) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    // Leave out what both begin and end with; the middle is what the table is for.
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (mid_a, mid_b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    // Each line with what happens to it: ' ' stays, '-' goes, '+' comes.
    let mut ops: Vec<(char, &str)> = a[..head].iter().map(|l| (' ', *l)).collect();
    if mid_a.len().saturating_mul(mid_b.len()) > 4_000_000 {
        // Too large to compare line by line: the middle goes and comes as a whole.
        ops.extend(mid_a.iter().map(|l| ('-', *l)));
        ops.extend(mid_b.iter().map(|l| ('+', *l)));
    } else {
        // lcs[i][j]: the most lines mid_a[i..] and mid_b[j..] have in common, in order.
        let (n, m) = (mid_a.len(), mid_b.len());
        let mut lcs = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                lcs[i * (m + 1) + j] = if mid_a[i] == mid_b[j] { lcs[(i + 1) * (m + 1) + j + 1] + 1 } else { lcs[(i + 1) * (m + 1) + j].max(lcs[i * (m + 1) + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && mid_a[i] == mid_b[j] {
                ops.push((' ', mid_a[i]));
                i += 1;
                j += 1;
            } else if i < n && (j == m || lcs[(i + 1) * (m + 1) + j] >= lcs[i * (m + 1) + j + 1]) {
                ops.push(('-', mid_a[i]));
                i += 1;
            } else {
                ops.push(('+', mid_b[j]));
                j += 1;
            }
        }
    }
    ops.extend(a[a.len() - tail..].iter().map(|l| (' ', *l)));

    let changed: Vec<usize> = ops.iter().enumerate().filter(|(_, (op, _))| *op != ' ').map(|(i, _)| i).collect();
    let mut out = String::new();
    let mut k = 0;
    while k < changed.len() {
        // A hunk takes in every change whose context touches the one before.
        let start = changed[k].saturating_sub(CONTEXT);
        let mut last = changed[k];
        while k + 1 < changed.len() && changed[k + 1] <= last + 2 * CONTEXT + 1 {
            k += 1;
            last = changed[k];
        }
        k += 1;
        let end = (last + CONTEXT + 1).min(ops.len());
        let before = |upto: usize, skip: char| ops[..upto].iter().filter(|(op, _)| *op != skip).count();
        let (old_at, new_at) = (before(start, '+'), before(start, '-'));
        let (old_len, new_len) = (before(end, '+') - old_at, before(end, '-') - new_at);
        // A range of no lines is named by the line before it, as diff does.
        let at = |from: usize, len: usize| if len == 0 { from } else { from + 1 };
        out.push_str(&format!("@@ -{},{old_len} +{},{new_len} @@\n", at(old_at, old_len), at(new_at, new_len)));
        for (op, line) in &ops[start..end] {
            out.push(*op);
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diff_shows_what_goes_and_what_comes() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
        assert_eq!(diff(old, old), "");
        assert_eq!(diff(old, "a\nb\nc\nd\nE\nf\ng\nh\ni\nj\n"), "@@ -2,7 +2,7 @@\n b\n c\n d\n-e\n+E\n f\n g\n h\n");
        assert_eq!(diff(old, "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\n"), "@@ -8,3 +8,4 @@\n h\n i\n j\n+k\n");
        assert_eq!(diff("", "a\nb\n"), "@@ -0,0 +1,2 @@\n+a\n+b\n");
        assert_eq!(diff("a\nb\n", ""), "@@ -1,2 +0,0 @@\n-a\n-b\n");
        // Changes far apart come as two hunks; close together, as one.
        let far = diff(old, "A\nb\nc\nd\ne\nf\ng\nh\ni\nJ\n");
        assert_eq!(far, "@@ -1,4 +1,4 @@\n-a\n+A\n b\n c\n d\n@@ -7,4 +7,4 @@\n g\n h\n i\n-j\n+J\n");
        let near = diff(old, "A\nb\nc\nd\ne\nF\ng\nh\ni\nj\n");
        assert_eq!(near, "@@ -1,9 +1,9 @@\n-a\n+A\n b\n c\n d\n e\n-f\n+F\n g\n h\n i\n");
    }

    #[test]
    fn hosts_and_called_runbooks_go_by_name() {
        let names = Names {
            hosts: vec![("h1".into(), "web-1".into()), ("h2".into(), "twin".into()), ("h3".into(), "twin".into()), ("h4".into(), "local".into())],
            runbooks: vec![("r1".into(), "drain-web".into())],
        };
        assert_eq!(names.host_out("h1"), "web-1");
        assert_eq!(names.host_out("local"), "local");
        // A name that wouldn't find the host again gives way to the id.
        assert_eq!(names.host_out("h2"), "h2");
        assert_eq!(names.host_out("h4"), "h4");
        assert_eq!(names.host_out("gone"), "gone");
        assert_eq!(names.host_in("web-1").unwrap(), "h1");
        assert_eq!(names.host_in("local").unwrap(), "local");
        assert_eq!(names.host_in("h2").unwrap(), "h2");
        assert!(names.host_in("twin").unwrap_err().starts_with("2 hosts are called twin"));
        assert!(names.host_in("db-9").unwrap_err().starts_with("there is no host called db-9"));
        assert_eq!(names.runbook_out("r1"), "drain-web");
        assert_eq!(names.runbook_in("drain-web").as_deref(), Some("r1"));
        assert_eq!(names.runbook_in("nope"), None);
    }

    #[test]
    fn a_file_is_read_one_document_at_a_time() {
        let one = "opskills: runbook/v1\nslug: a\nname: A\nsteps:\n  - name: S\n    run: echo a\n";
        let docs = read(one);
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].as_ref().unwrap().slug.as_deref(), Some("a"));
        // Several documents, with empty ones between and after.
        let many = format!("---\n{one}---\n---\n{}...\n---\n", one.replace("slug: a", "slug: b"));
        let docs = read(&many);
        assert_eq!(docs.iter().map(|d| d.as_ref().unwrap().slug.clone().unwrap()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(read("").is_empty());
        assert!(read("# only a comment\n").is_empty());
        // What is wrong, and where.
        let e = read(&one.replace("name: S", "nam: S"))[0].clone().unwrap_err();
        assert!(e.starts_with("Line 5: steps[0]: unknown field `nam`"), "{e}");
        let e = read(&one.replace("run: echo a", "run: echo a\n    retries: twice"))[0].clone().unwrap_err();
        assert_eq!(e, "Line 7: steps[0].retries: invalid type: string \"twice\", expected u32.");
        let e = read(&one.replace("opskills: runbook/v1\n", ""))[0].clone().unwrap_err();
        assert!(e.contains("opskills: runbook/v1"), "{e}");
        let e = read(&one.replace("slug: a\n", ""))[0].clone().unwrap_err();
        assert!(e.contains("needs a slug"), "{e}");
        let e = read("opskills: runbook/v1\n  slug: a\n")[0].clone().unwrap_err();
        assert!(e.starts_with("Line 2: "), "{e}");
        // In a file of several documents, lines count from the top of the file.
        let e = read(&format!("{one}---\n{}", one.replace("name: A", "nme: A")))[1].clone().unwrap_err();
        assert!(e.starts_with("Line 10: unknown field `nme`"), "{e}");
        // A document that isn't YAML ends the reading; the ones before it stand.
        let docs = read(&format!("{one}---\nname: [\n---\n{one}"));
        assert!(docs[0].is_ok() && docs[1].is_err() && docs.len() == 2, "{docs:?}");
        // Text that repeats itself without end is refused, not expanded.
        let mut bomb = String::from("a: &a [x,x,x,x,x,x,x,x,x]\n");
        for (prev, next) in [("a", "b"), ("b", "c"), ("c", "d"), ("d", "e"), ("e", "f"), ("f", "g"), ("g", "h"), ("h", "i"), ("i", "j")] {
            bomb.push_str(&format!("{next}: &{next} [*{prev},*{prev},*{prev},*{prev},*{prev},*{prev},*{prev},*{prev},*{prev}]\n"));
        }
        assert!(read(&bomb)[0].is_err());
    }
}
