//! Text helpers for runbooks: duration strings, shell quoting and step templates.
//!
//! A step command can refer to run values with `{{ inputs.name }}`, `{{ host.name }}`,
//! `{{ host.id }}`, `{{ host.attr.<key> }}` (empty when the host lacks that attribute),
//! `{{ run.id }}`, `{{ run.started_by }}`, `{{ runbook.id }}`, `{{ runbook.name }}` and, for
//! what an earlier step on the same host handed on, `{{ steps.<id>.outputs.<name> }}`.
//! `{{ steps.<id>.status }}` is how that step ended, and `{{ shared.<name> }}` a value a
//! step on any host of the run shared.
//! Each one becomes a single, already quoted shell word, so a value can never turn into
//! extra commands. Text that doesn't match that exact shape, such as `{{.Names}}` in a
//! `docker ps --format` argument, is left alone.
//!
//! An HTTP step's URL, headers and body can also use `{{ secrets.NAME }}`, a secret the
//! runbook lists, by its variable name.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;

/// Seconds in a duration such as `90`, `"90"`, `"90s"`, `"10m"`, `"2h"`, `"1d"` or `"1h30m"`.
pub fn parse_duration(text: &str) -> Result<u64, String> {
    let t = text.trim();
    let bad = || format!("{text:?} is not a duration. Use seconds, or a number with s, m, h or d, like 90s, 10m, 2h or 1h30m.");
    if t.is_empty() {
        return Err(bad());
    }
    if let Ok(n) = t.parse::<u64>() {
        return Ok(n);
    }
    let mut total: u64 = 0;
    let mut number = String::new();
    for c in t.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => return Err(bad()),
        };
        let n: u64 = number.parse().map_err(|_| bad())?;
        total = n.checked_mul(unit).and_then(|v| total.checked_add(v)).ok_or_else(bad)?;
        number.clear();
    }
    if !number.is_empty() {
        return Err(bad());
    }
    Ok(total)
}

/// Accepts a number of seconds or a duration string in JSON.
pub mod seconds {
    use serde::{Deserialize, Deserializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Number(u64),
        Text(String),
    }

    fn convert<E: serde::de::Error>(raw: Raw) -> Result<u64, E> {
        match raw {
            Raw::Number(n) => Ok(n),
            Raw::Text(t) => super::parse_duration(&t).map_err(E::custom),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        convert(Raw::deserialize(d)?)
    }

    pub mod option {
        use super::*;

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
            match Option::<Raw>::deserialize(d)? {
                Some(raw) => convert(raw).map(Some),
                None => Ok(None),
            }
        }
    }
}

/// Quote `value` as one POSIX shell word.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // The last form is what a step reads about a file input: `inputs.<name>.name`,
        // `.size` and `.sha256`.
        Regex::new(r"\{\{\s*(?:(inputs|host|run|runbook|shared)\.(attr\.[A-Za-z0-9._-]+|[A-Za-z0-9_]+)|(steps)\.([A-Za-z0-9_.-]+)|(secrets)\.([A-Za-z0-9_]+)|(inputs)\.([A-Za-z0-9_]+\.(?:name|size|sha256)))\s*\}\}").unwrap()
    })
}

/// The `(scope, name)` of one match of the pattern.
fn parts<'t>(c: &regex::Captures<'t>) -> (&'t str, &'t str) {
    let at = |i: usize| c.get(i).map_or("", |m| m.as_str());
    if c.get(1).is_some() {
        (at(1), at(2))
    } else if c.get(3).is_some() {
        (at(3), at(4))
    } else if c.get(5).is_some() {
        (at(5), at(6))
    } else {
        (at(7), at(8))
    }
}

/// Every `(scope, name)` a command refers to, in order of appearance.
pub fn references(command: &str) -> Vec<(String, String)> {
    pattern().captures_iter(command).map(|c| parts(&c)).map(|(s, n)| (s.to_string(), n.to_string())).collect()
}

/// The step id and output name of a `steps` reference, like `build.outputs.version`.
pub fn step_output(name: &str) -> Option<(&str, &str)> {
    let (id, key) = name.split_once(".outputs.")?;
    (valid_step_id(id) && valid_output_key(key)).then_some((id, key))
}

/// The step id of a `steps` reference to how a step ended, like `deploy.status`.
pub fn step_status(name: &str) -> Option<&str> {
    name.strip_suffix(".status").filter(|id| valid_step_id(id))
}

/// The name of a value shared between a run's hosts: up to 64 letters, digits or
/// underscores, starting with a letter or an underscore.
pub fn valid_shared_name(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A step id: 1 to 40 lower case letters, digits or underscores.
pub fn valid_step_id(id: &str) -> bool {
    (1..=40).contains(&id.len()) && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The name of an output as a reference may spell it: `version`, or a place in an HTTP
/// step's JSON answer, like `json.items.0.id`.
pub fn valid_output_key(key: &str) -> bool {
    (1..=200).contains(&key.len()) && key.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
}

/// The name a step may give an output with `::output name=value`: up to 64 letters,
/// digits, underscores or dashes, starting with a letter or an underscore.
pub fn valid_output_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// An id made from a step's name: `Build the app` gives `build_the_app`. Empty when the
/// name has no letters or digits to go by.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let out: String = out.chars().take(40).collect();
    out.trim_end_matches('_').to_string()
}

/// What a piece of a runbook may refer to.
#[derive(Clone, Copy, Default)]
pub struct Known<'a> {
    pub inputs: &'a [String],
    /// Ids of the steps before this one; `None` where step outputs can't be used.
    pub steps: Option<&'a [String]>,
    /// Variable names of the runbook's secrets, where `{{ secrets.NAME }}` works (HTTP
    /// steps); `None` elsewhere.
    pub secrets: Option<&'a [String]>,
}

/// Names each scope offers besides `inputs`.
pub const BUILT_IN: &[(&str, &[&str])] = &[("host", &["id", "name"]), ("run", &["id", "started_by"]), ("runbook", &["id", "name"])];

/// `text` with each reference replaced by `x`, to check the shape of what stays.
pub fn blank(text: &str) -> String {
    pattern().replace_all(text, "x").into_owned()
}

/// Check that every reference in `command` names a known input or run value.
pub fn check(command: &str, inputs: &[String]) -> Result<(), String> {
    check_known(command, &Known { inputs, steps: None, secrets: None })
}

/// Check that every reference in `command` names something `known`.
pub fn check_known(command: &str, known: &Known) -> Result<(), String> {
    let inputs = known.inputs;
    for (scope, name) in references(command) {
        if scope == "shared" {
            if known.steps.is_none() {
                return Err(format!("{{{{ shared.{name} }}}}: shared values can't be used here."));
            }
            if !valid_shared_name(&name) {
                return Err(format!("{{{{ shared.{name} }}}}: a shared value's name starts with a letter or an underscore."));
            }
            continue;
        }
        if scope == "steps" {
            let Some(id) = step_output(&name).map(|(id, _)| id).or_else(|| step_status(&name)) else {
                return Err(format!("{{{{ steps.{name} }}}} isn't a step output. Write {{{{ steps.<step id>.outputs.<name> }}}}, or {{{{ steps.<step id>.status }}}} for how the step ended."));
            };
            let Some(earlier) = known.steps else {
                return Err(format!("{{{{ steps.{name} }}}}: step outputs can't be used here."));
            };
            match earlier.iter().filter(|e| e.as_str() == id).count() {
                1 => {}
                0 if earlier.is_empty() => return Err(format!("{{{{ steps.{name} }}}}: no step comes before this one. A step can use the outputs of the steps before it.")),
                0 => return Err(format!("{{{{ steps.{name} }}}}: no earlier step has the id {id}. The steps before this one are: {}.", earlier.join(", "))),
                _ => return Err(format!("{{{{ steps.{name} }}}}: more than one earlier step has the id {id}. Give one of them its own id.")),
            }
            continue;
        }
        if scope == "secrets" {
            match known.secrets {
                Some(names) if names.contains(&name) => {}
                Some(_) => return Err(format!("{{{{ secrets.{name} }}}}: select a secret named {name} under the runbook's secrets first.")),
                None => return Err(format!("{{{{ secrets.{name} }}}} works only in an HTTP step. In a command, use the environment variable ${name}.")),
            }
            continue;
        }
        let known = match scope.as_str() {
            "inputs" => inputs.contains(&name),
            // Any attribute; a host without it gets an empty value.
            "host" if name.strip_prefix("attr.").is_some_and(|k| crate::model::validate_attribute_key(k).is_ok()) => true,
            _ => BUILT_IN.iter().any(|(s, names)| *s == scope && names.contains(&name.as_str())),
        };
        if !known {
            let hint = if scope == "inputs" { "Add an input with that name or fix the spelling." } else { "See the list of run values in the docs." };
            return Err(format!("{{{{ {scope}.{name} }}}} is not a known value. {hint}"));
        }
    }
    Ok(())
}

/// A reference's value: `host.attr.<key>` is empty for a host without that attribute.
fn lookup(values: &BTreeMap<String, String>, scope: &str, name: &str) -> Option<String> {
    let key = format!("{scope}.{name}");
    let attr = scope == "host" && name.strip_prefix("attr.").is_some_and(|k| crate::model::validate_attribute_key(k).is_ok());
    values.get(&key).cloned().or_else(|| attr.then(String::new))
}

/// Replace every reference with its quoted value. `values` is keyed by `scope.name`.
pub fn expand(command: &str, values: &BTreeMap<String, String>) -> String {
    pattern()
        .replace_all(command, |c: &regex::Captures| {
            let (scope, name) = parts(c);
            match lookup(values, scope, name) {
                Some(v) => shell_quote(&v),
                None => c[0].to_string(),
            }
        })
        .into_owned()
}

/// Replace every reference with its value as plain text, for file content and the
/// inputs of a called runbook. Never use this for a shell command.
pub fn expand_plain(text: &str, values: &BTreeMap<String, String>) -> String {
    pattern()
        .replace_all(text, |c: &regex::Captures| {
            let (scope, name) = parts(c);
            lookup(values, scope, name).unwrap_or_else(|| c[0].to_string())
        })
        .into_owned()
}

/// Fill in a condition's text: like [`expand_plain`], but a step output or shared value
/// nobody set is empty, so a condition can ask whether one is there.
pub fn expand_for_condition(text: &str, values: &BTreeMap<String, String>) -> String {
    pattern()
        .replace_all(text, |c: &regex::Captures| {
            let (scope, name) = parts(c);
            match lookup(values, scope, name) {
                Some(v) => v,
                None if scope == "steps" || scope == "shared" => String::new(),
                None => c[0].to_string(),
            }
        })
        .into_owned()
}

/// Fill in a URL. Each value goes in as one piece of it, percent-encoded, so a space, a
/// slash or a question mark in a value can't change where the request goes. A reference
/// at the very start is used as written: it is the address itself.
pub fn expand_url(url: &str, values: &BTreeMap<String, String>) -> String {
    pattern()
        .replace_all(url, |c: &regex::Captures| {
            let (scope, name) = parts(c);
            match lookup(values, scope, name) {
                Some(v) if c.get(0).is_some_and(|m| m.start() == 0) => v,
                Some(v) => percent_encode(&v),
                None => c[0].to_string(),
            }
        })
        .into_owned()
}

/// Percent-encode everything but letters, digits and `-._~`.
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Fill in a request body. A body that is JSON keeps its shape: references are filled in
/// inside its strings only, so a value with quotes or line breaks can't break out of
/// one. Any other body is filled in as plain text.
pub fn expand_body(body: &str, values: &BTreeMap<String, String>) -> String {
    fn fill(v: &mut serde_json::Value, values: &BTreeMap<String, String>) {
        match v {
            serde_json::Value::String(s) => *s = expand_plain(s, values),
            serde_json::Value::Array(items) => items.iter_mut().for_each(|x| fill(x, values)),
            serde_json::Value::Object(map) => map.values_mut().for_each(|x| fill(x, values)),
            _ => {}
        }
    }
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(mut doc) if doc.is_object() || doc.is_array() => {
            fill(&mut doc, values);
            doc.to_string()
        }
        _ => expand_plain(body, values),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_attributes_expand_and_missing_ones_are_empty() {
        let mut v = BTreeMap::new();
        v.insert("host.attr.env".to_string(), "prod's".to_string());
        assert_eq!(expand("deploy {{ host.attr.env }} [{{host.attr.nope}}]", &v), "deploy 'prod'\\''s' ['']");
        assert_eq!(expand_plain("env={{ host.attr.env }}", &v), "env=prod's");
        assert!(check("{{ host.attr.region }}", &[]).is_ok());
        assert!(check("{{ host.attr.Region }}", &[]).is_err(), "attribute names are lowercase");
        assert!(check("{{ host.nope }}", &[]).is_err());
    }

    #[test]
    fn step_outputs_and_secrets_are_references_with_their_own_rules() {
        let earlier = vec!["build".to_string(), "test".to_string(), "test".to_string()];
        let secrets = vec!["LB_TOKEN".to_string()];
        let in_step = Known { inputs: &[], steps: Some(&earlier), secrets: None };
        assert!(check_known("deploy {{ steps.build.outputs.version }}", &in_step).is_ok());
        assert!(check_known("{{ steps.build.outputs.json.items.0.id }}", &in_step).is_ok());
        for (text, why) in [
            ("{{ steps.build.version }}", "isn't a step output"),
            ("{{ steps.deploy.outputs.x }}", "no earlier step has the id deploy"),
            ("{{ steps.test.outputs.x }}", "more than one earlier step"),
            ("{{ secrets.LB_TOKEN }}", "works only in an HTTP step"),
        ] {
            let err = check_known(text, &in_step).unwrap_err();
            assert!(err.contains(why), "{text}: {err}");
        }
        assert!(check("{{ steps.build.outputs.version }}", &[]).unwrap_err().contains("can't be used here"));
        let in_http = Known { inputs: &[], steps: Some(&earlier), secrets: Some(&secrets) };
        assert!(check_known("Bearer {{ secrets.LB_TOKEN }}", &in_http).is_ok());
        assert!(check_known("{{ secrets.OTHER }}", &in_http).unwrap_err().contains("select a secret named OTHER"));

        let mut v = BTreeMap::new();
        v.insert("steps.build.outputs.version".to_string(), "1.2.3; reboot".to_string());
        v.insert("secrets.LB_TOKEN".to_string(), "s3cr3t".to_string());
        assert_eq!(expand("deploy {{ steps.build.outputs.version }}", &v), "deploy '1.2.3; reboot'");
        assert_eq!(expand_plain("Bearer {{ secrets.LB_TOKEN }}", &v), "Bearer s3cr3t");
        // An output nobody set stays as written; the executor stops the step before that.
        assert_eq!(expand("{{ steps.build.outputs.other }}", &v), "{{ steps.build.outputs.other }}");
    }

    #[test]
    fn ids_come_from_names() {
        assert_eq!(slug("Build the app"), "build_the_app");
        assert_eq!(slug("  Step 3: restart nginx!  "), "step_3_restart_nginx");
        assert_eq!(slug("***"), "");
        assert_eq!(slug(&"a".repeat(60)).len(), 40);
        assert!(valid_step_id("build_2") && !valid_step_id("Build") && !valid_step_id("a.b") && !valid_step_id(""));
        assert!(valid_output_name("version") && valid_output_name("_x-1") && !valid_output_name("1x") && !valid_output_name("a.b") && !valid_output_name(""));
        assert_eq!(step_output("build.outputs.json.a.0"), Some(("build", "json.a.0")));
        assert_eq!(step_output("build.outputs."), None);
        assert_eq!(step_output("build.version"), None);
    }

    #[test]
    fn values_in_a_url_are_percent_encoded() {
        let mut v = BTreeMap::new();
        v.insert("host.name".to_string(), "OpSkills server".to_string());
        v.insert("inputs.pool".to_string(), "a/b?x=1&y=é".to_string());
        v.insert("inputs.base".to_string(), "https://lb.acme.example:8443/api".to_string());
        assert_eq!(expand_url("https://lb.acme.example/pools/{{ inputs.pool }}/members/{{ host.name }}", &v), "https://lb.acme.example/pools/a%2Fb%3Fx%3D1%26y%3D%C3%A9/members/OpSkills%20server");
        assert_eq!(expand_url("{{ inputs.base }}/pools?name={{ host.name }}", &v), "https://lb.acme.example:8443/api/pools?name=OpSkills%20server");
        assert_eq!(expand_url("https://x.example/{{ inputs.nope }}", &v), "https://x.example/{{ inputs.nope }}");
    }

    #[test]
    fn a_json_body_keeps_its_shape() {
        let mut v = BTreeMap::new();
        v.insert("host.name".to_string(), "web\"1\nx".to_string());
        v.insert("inputs.n".to_string(), "3".to_string());
        let out = expand_body(r#"{"host": "{{ host.name }}", "count": "{{ inputs.n }}", "keep": 5, "list": ["{{ inputs.n }}"]}"#, &v);
        let doc: serde_json::Value = serde_json::from_str(&out).expect("still JSON");
        assert_eq!(doc["host"], "web\"1\nx");
        assert_eq!(doc["count"], "3");
        assert_eq!(doc["keep"], 5);
        assert_eq!(doc["list"][0], "3");
        assert_eq!(expand_body("name={{ inputs.n }}", &v), "name=3");
        assert_eq!(expand_body("5", &v), "5");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90").unwrap(), 90);
        assert_eq!(parse_duration("90s").unwrap(), 90);
        assert_eq!(parse_duration("10m").unwrap(), 600);
        assert_eq!(parse_duration(" 1h30m ").unwrap(), 5400);
        assert_eq!(parse_duration("2d").unwrap(), 172_800);
        for bad in ["", "m", "10x", "1.5h", "-3", "10m5"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn quoting_keeps_values_as_one_word() {
        assert_eq!(shell_quote("plain"), "'plain'");
        assert_eq!(shell_quote("it's; rm -rf /"), r"'it'\''s; rm -rf /'");
    }

    #[test]
    fn templates_expand_known_values_only() {
        let mut v = BTreeMap::new();
        v.insert("inputs.service".to_string(), "nginx; reboot".to_string());
        v.insert("host.name".to_string(), "web-1".to_string());
        let out = expand("systemctl restart {{ inputs.service }} on {{host.name}} {{.Names}} {{ other.x }}", &v);
        assert_eq!(out, "systemctl restart 'nginx; reboot' on 'web-1' {{.Names}} {{ other.x }}");
        assert_eq!(expand_plain("server_name {{ host.name }};", &v), "server_name web-1;");
        assert!(check("echo {{ inputs.service }} {{ run.id }}", &["service".into()]).is_ok());
        assert!(check("echo {{ inputs.missing }}", &["service".into()]).is_err());
        assert!(check("echo {{ host.address }}", &[]).is_err());
        assert!(check("docker ps --format '{{.Names}}'", &[]).is_ok());
    }

    #[test]
    fn shared_values_and_step_statuses_are_references_too() {
        let earlier = vec!["deploy".to_string()];
        let known = Known { inputs: &[], steps: Some(&earlier), secrets: None };
        assert!(check_known("echo {{ shared.version }} {{ steps.deploy.status }}", &known).is_ok());
        assert!(check_known("echo {{ steps.build.status }}", &known).unwrap_err().contains("no earlier step has the id build"));
        assert!(check_known("echo {{ steps.deploy.state }}", &known).unwrap_err().contains("isn't a step output"));
        assert!(check("echo {{ shared.version }}", &[]).unwrap_err().contains("shared values can't be used here"));
        assert_eq!(step_status("deploy.status"), Some("deploy"));
        assert_eq!(step_status("deploy.outputs.status"), None);
        assert!(valid_shared_name("_build_2") && !valid_shared_name("2build") && !valid_shared_name("my-value") && !valid_shared_name(""));

        let mut v = BTreeMap::new();
        v.insert("shared.version".to_string(), "2.0; reboot".to_string());
        v.insert("steps.deploy.status".to_string(), "failed".to_string());
        assert_eq!(expand("echo {{ shared.version }} {{ steps.deploy.status }}", &v), "echo '2.0; reboot' 'failed'");
        // In a condition, what nobody set is empty; anything else unknown stays as written.
        assert_eq!(expand_for_condition("[{{ shared.none }}][{{ steps.x.outputs.y }}][{{ shared.version }}][{{ inputs.z }}]", &v), "[][][2.0; reboot][{{ inputs.z }}]");
    }
}
