//! What makes a step run or not, ends a run early, and takes values out of a command's
//! output: a step's conditions, the end step, and captures.

use serde::{Deserialize, Serialize};

use crate::template::{self, Known};

/// Most conditions and captures one step can have.
pub const MAX_CONDITIONS: usize = 10;
pub const MAX_CAPTURES: usize = 10;
/// How much of a step's output its captures look at.
pub const MAX_CAPTURED_OUTPUT: usize = 1024 * 1024;
/// Most values a run can share between its hosts.
pub const MAX_SHARED_VALUES: usize = 50;

/// How a condition compares its value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConditionOp {
    #[default]
    Equals,
    NotEquals,
    Contains,
    NotContains,
    /// A regular expression found anywhere in the value.
    Matches,
    NotMatches,
    Empty,
    NotEmpty,
    /// Both sides read as numbers.
    GreaterThan,
    LessThan,
}

impl ConditionOp {
    /// Whether the comparison has another side.
    pub fn takes_to(self) -> bool {
        !matches!(self, ConditionOp::Empty | ConditionOp::NotEmpty)
    }

    /// The words between the two sides, as in "is not web".
    fn words(self) -> &'static str {
        match self {
            ConditionOp::Equals => "is",
            ConditionOp::NotEquals => "is not",
            ConditionOp::Contains => "contains",
            ConditionOp::NotContains => "does not contain",
            ConditionOp::Matches => "matches",
            ConditionOp::NotMatches => "does not match",
            ConditionOp::Empty => "is empty",
            ConditionOp::NotEmpty => "is not empty",
            ConditionOp::GreaterThan => "is greater than",
            ConditionOp::LessThan => "is less than",
        }
    }
}

/// One thing that must hold for a step to run: a value, or another runbook's state,
/// compared with `to`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// Text with `{{ }}` references. An output or shared value nobody set is empty here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Instead of a value: the slug of a runbook in the same workspace. Its state is
    /// `running` while it has a run going, otherwise the status of its last run
    /// (`succeeded`, `failed`, `cancelled`), or `never`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runbook: Option<String>,
    #[serde(default)]
    pub op: ConditionOp,
    /// The other side, also with references. Not used by `empty` and `not_empty`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub to: String,
}

/// The states a runbook can be in for a condition.
pub const RUNBOOK_STATES: &[&str] = &["running", "succeeded", "failed", "cancelled", "never"];

impl Condition {
    pub(super) fn validate(&mut self, known: &Known) -> Result<(), String> {
        self.runbook = self.runbook.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        match (&self.value, &self.runbook) {
            (Some(_), Some(_)) => return Err("a condition compares a value or a runbook's state, not both.".into()),
            (None, None) => return Err("a condition needs a value to compare, like {{ inputs.env }}.".into()),
            (Some(value), None) => {
                if value.len() > 2000 {
                    return Err("a condition's value must be at most 2000 characters.".into());
                }
                template::check_known(value, known)?;
            }
            (None, Some(slug)) => {
                super::validate_runbook_slug(slug).map_err(|e| format!("a condition's runbook goes by its slug. {e}"))?;
                if !matches!(self.op, ConditionOp::Equals | ConditionOp::NotEquals) {
                    return Err("a runbook's state can only be compared with equals or not_equals.".into());
                }
                if !RUNBOOK_STATES.contains(&self.to.as_str()) {
                    return Err(format!("a runbook's state is one of: {}.", RUNBOOK_STATES.join(", ")));
                }
            }
        }
        if !self.op.takes_to() {
            self.to.clear();
        }
        if self.to.len() > 2000 {
            return Err("what a condition compares with must be at most 2000 characters.".into());
        }
        template::check_known(&self.to, known)?;
        if matches!(self.op, ConditionOp::Matches | ConditionOp::NotMatches) {
            // References are filled in when the run reaches the step; the rest must
            // already be a pattern.
            compile(&template::blank(&self.to))?;
        }
        Ok(())
    }

    /// Whether the condition holds for `left`, its value with references filled in, and
    /// `right`, the same for `to`.
    pub fn holds(&self, left: &str, right: &str) -> Result<bool, String> {
        let number = |text: &str| text.trim().parse::<f64>().map_err(|_| format!("{text:?} is not a number, so it can't be compared as one."));
        Ok(match self.op {
            ConditionOp::Equals => left == right,
            ConditionOp::NotEquals => left != right,
            ConditionOp::Contains => left.contains(right),
            ConditionOp::NotContains => !left.contains(right),
            ConditionOp::Matches => compile(right)?.is_match(left),
            ConditionOp::NotMatches => !compile(right)?.is_match(left),
            ConditionOp::Empty => left.trim().is_empty(),
            ConditionOp::NotEmpty => !left.trim().is_empty(),
            ConditionOp::GreaterThan => number(left)? > number(right)?,
            ConditionOp::LessThan => number(left)? < number(right)?,
        })
    }

    /// The condition in words, as written in the runbook: `{{ inputs.env }} is prod`.
    pub fn in_words(&self) -> String {
        let subject = match (&self.value, &self.runbook) {
            (_, Some(slug)) => format!("the state of the runbook {slug}"),
            (Some(value), _) => value.clone(),
            _ => String::new(),
        };
        if self.op.takes_to() {
            format!("{subject} {} {}", self.op.words(), self.to)
        } else {
            format!("{subject} {}", self.op.words())
        }
    }
}

/// A pattern for a condition or a capture, kept small so a hostile one can't use up the
/// server's memory.
pub fn compile(pattern: &str) -> Result<regex::Regex, String> {
    if pattern.len() > 1000 {
        return Err("a pattern must be at most 1000 characters.".into());
    }
    regex::RegexBuilder::new(pattern).size_limit(1 << 20).build().map_err(|e| format!("{pattern:?} is not a regular expression: {}", e.to_string().lines().last().unwrap_or_default().trim()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndStatus {
    #[default]
    Succeeded,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndScope {
    /// This host's remaining steps are skipped; other hosts go on.
    #[default]
    Host,
    /// Nothing more starts on any host.
    Run,
}

/// A step that ends things early, usually behind a condition.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndStep {
    #[serde(default)]
    pub status: EndStatus,
    /// Why, for the output and the run's record. May use references.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default)]
    pub scope: EndScope,
}

impl EndStep {
    pub(super) fn validate(&mut self, known: &Known) -> Result<(), String> {
        self.message = self.message.trim().to_string();
        if self.message.chars().count() > 500 {
            return Err("the message of a step that ends the run must be at most 500 characters.".into());
        }
        template::check_known(&self.message, known)
    }
}

/// A value taken from a command's output when the step ends.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    pub name: String,
    /// The first match in the step's output: its first group, or all of it when the
    /// pattern has no group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regex: Option<String>,
    /// A place in the step's standard output read as JSON, like `items.0.id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<String>,
    /// Set a value every host of the run can read, instead of an output of this step.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

impl Capture {
    pub(super) fn validate(&mut self) -> Result<(), String> {
        self.name = self.name.trim().to_string();
        let name = &self.name;
        if self.shared {
            if !template::valid_shared_name(name) {
                return Err(format!("the shared value {name:?} needs a name of up to 64 letters, digits or underscores, starting with a letter or an underscore."));
            }
        } else if !template::valid_output_name(name) {
            return Err(format!("the captured output {name:?} needs a name of up to 64 letters, digits, _ or -, starting with a letter or an underscore."));
        }
        self.json = self.json.take().map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        self.regex = self.regex.take().filter(|p| !p.is_empty());
        match (&self.regex, &self.json) {
            (Some(_), Some(_)) => Err(format!("the capture {name} takes its value with a pattern or from JSON, not both.")),
            (None, None) => Err(format!("the capture {name} needs a pattern (regex) or a place in JSON output (json).")),
            (Some(pattern), None) => compile(pattern).map(|_| ()).map_err(|e| format!("the capture {name}: {e}")),
            (None, Some(path)) if template::valid_output_key(path) => Ok(()),
            (None, Some(path)) => Err(format!("the capture {name}: {path:?} is not a place in JSON. Write names and positions with dots between them, like items.0.id.")),
        }
    }

    /// The value in `all` (everything the step printed) or `stdout`, or why there is none.
    pub fn take(&self, all: &str, stdout: &str) -> Result<String, String> {
        if let Some(pattern) = &self.regex {
            let found = compile(pattern)?.captures(all).ok_or_else(|| "the pattern matched nothing in the step's output".to_string())?;
            let m = if found.len() > 1 { found.get(1) } else { found.get(0) };
            return Ok(m.map_or(String::new(), |m| m.as_str().to_string()));
        }
        let path = self.json.as_deref().unwrap_or_default();
        let doc: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|_| "the step's standard output is not JSON".to_string())?;
        crate::http_step::json_at(&doc, path).ok_or_else(|| format!("the JSON has no {path}"))
    }
}

/// Why a run ended at a step that ends it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ended {
    /// The step's name and the host it ran for.
    pub step: String,
    pub host: String,
    pub status: EndStatus,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cond(op: ConditionOp) -> Condition {
        Condition { value: Some("x".into()), runbook: None, op, to: String::new() }
    }

    #[test]
    fn conditions_compare_text_patterns_and_numbers() {
        use ConditionOp::*;
        assert!(cond(Equals).holds("prod", "prod").unwrap());
        assert!(!cond(Equals).holds("prod", "Prod").unwrap());
        assert!(cond(NotEquals).holds("prod", "dev").unwrap());
        assert!(cond(Contains).holds("eu-west-1", "west").unwrap());
        assert!(cond(NotContains).holds("eu-west-1", "east").unwrap());
        assert!(cond(Matches).holds("nginx/1.27.3", r"^nginx/1\.\d+").unwrap());
        assert!(cond(NotMatches).holds("apache", "^nginx").unwrap());
        assert!(cond(Matches).holds("x", "(").unwrap_err().contains("not a regular expression"));
        assert!(cond(Empty).holds("  ", "").unwrap());
        assert!(cond(NotEmpty).holds("0", "").unwrap());
        assert!(cond(GreaterThan).holds("10", "9").unwrap());
        assert!(!cond(GreaterThan).holds("9", "10").unwrap());
        assert!(cond(LessThan).holds(" 2.5 ", "3").unwrap());
        assert!(cond(LessThan).holds("many", "3").unwrap_err().contains("is not a number"));
    }

    #[test]
    fn conditions_are_checked_when_saved() {
        let inputs = vec!["env".to_string()];
        let earlier = vec!["deploy".to_string()];
        let known = Known { inputs: &inputs, steps: Some(&earlier), secrets: None };
        let check = |c: Condition| {
            let mut c = c;
            c.validate(&known).map(|()| c)
        };
        let value = |v: &str, op, to: &str| Condition { value: Some(v.into()), runbook: None, op, to: to.into() };
        assert!(check(value("{{ inputs.env }}", ConditionOp::Equals, "prod")).is_ok());
        assert!(check(value("{{ steps.deploy.status }}", ConditionOp::Equals, "failed")).is_ok());
        assert!(check(value("{{ shared.version }}", ConditionOp::NotEmpty, "ignored")).unwrap().to.is_empty());
        assert!(check(value("{{ inputs.nope }}", ConditionOp::Equals, "x")).unwrap_err().contains("not a known value"));
        assert!(check(value("{{ steps.later.status }}", ConditionOp::Equals, "x")).unwrap_err().contains("no earlier step has the id later"));
        assert!(check(value("x", ConditionOp::Matches, "(")).unwrap_err().contains("not a regular expression"));
        assert!(check(value("x", ConditionOp::Matches, "^{{ inputs.env }}-\\d+$")).is_ok());
        assert!(check(Condition::default()).unwrap_err().contains("needs a value"));
        let runbook = |op, to: &str| Condition { value: None, runbook: Some("nightly-backup".into()), op, to: to.into() };
        assert!(check(runbook(ConditionOp::Equals, "succeeded")).is_ok());
        assert!(check(runbook(ConditionOp::NotEquals, "running")).is_ok());
        assert!(check(runbook(ConditionOp::Equals, "done")).unwrap_err().contains("one of: running"));
        assert!(check(runbook(ConditionOp::Contains, "running")).unwrap_err().contains("equals or not_equals"));
        assert!(check(Condition { value: Some("x".into()), ..runbook(ConditionOp::Equals, "never") }).unwrap_err().contains("not both"));
        assert_eq!(value("{{ inputs.env }}", ConditionOp::NotEquals, "prod").in_words(), "{{ inputs.env }} is not prod");
        assert_eq!(runbook(ConditionOp::Equals, "running").in_words(), "the state of the runbook nightly-backup is running");
    }

    #[test]
    fn captures_take_a_group_a_match_or_a_place_in_json() {
        let mut c = Capture { name: "version".into(), regex: Some(r"nginx/(\d+\.\d+\.\d+)".into()), ..Default::default() };
        c.validate().unwrap();
        let out = "nginx version: nginx/1.27.3\nbuilt by gcc\n";
        assert_eq!(c.take(out, out).unwrap(), "1.27.3");
        c.regex = Some(r"(?m)^built by \w+$".into());
        assert_eq!(c.take(out, out).unwrap(), "built by gcc");
        c.regex = Some("(?s)version: (.*)gcc".into());
        assert_eq!(c.take(out, out).unwrap(), "nginx/1.27.3\nbuilt by ");
        assert!(c.take("nothing", "").unwrap_err().contains("matched nothing"));
        let mut j = Capture { name: "first".into(), json: Some("items.0.id".into()), ..Default::default() };
        j.validate().unwrap();
        assert_eq!(j.take("warning on stderr\n{\"items\":[{\"id\":7}]}", " {\"items\":[{\"id\":7}]}\n").unwrap(), "7");
        assert!(j.take("", "not json").unwrap_err().contains("not JSON"));
        assert!(j.take("", "{}").unwrap_err().contains("has no items.0.id"));

        let bad = |c: Capture| {
            let mut c = c;
            c.validate().unwrap_err()
        };
        assert!(bad(Capture { name: "1x".into(), regex: Some("a".into()), ..Default::default() }).contains("needs a name"));
        assert!(bad(Capture { name: "a-b".into(), regex: Some("a".into()), shared: true, ..Default::default() }).contains("shared value"));
        assert!(bad(Capture { name: "x".into(), ..Default::default() }).contains("needs a pattern"));
        assert!(bad(Capture { name: "x".into(), regex: Some("a".into()), json: Some("a".into()), shared: false }).contains("not both"));
        assert!(bad(Capture { name: "x".into(), regex: Some("(".into()), ..Default::default() }).contains("not a regular expression"));
        assert!(bad(Capture { name: "x".into(), json: Some("a..b".into()), ..Default::default() }).contains("not a place in JSON"));
    }
}
