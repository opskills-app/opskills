//! How a step's output is shown: quiet lines, highlights, and output drawn as a table,
//! JSON or Markdown. Decided when each line is stored, and kept on the line.

use serde::{Deserialize, Serialize};

use super::compile;

/// Which of a step's lines are quiet: kept, but folded away on the run's page unless the
/// step fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quiet {
    /// Every line the step prints.
    All,
    /// The lines `quiet_pattern` matches.
    Matching,
    /// The lines it doesn't match.
    NotMatching,
}

/// The colors a highlight can have. Names, not codes: the web app has a shade of each
/// for its light and its dark theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Red,
    #[default]
    Amber,
    Green,
    Blue,
    Purple,
}

/// Text to pick out in the output: what the pattern matches, or only its groups when it
/// has groups.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Highlight {
    pub pattern: String,
    #[serde(default)]
    pub color: Color,
}

/// What a stretch of output is, for the run's page to draw it as more than text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// A table for a list of objects or one object; anything else laid out as a tree.
    Json,
    /// A table; the first row holds the column names.
    Csv,
    /// Lines of `key=value`, as a table of two columns.
    Keyvalue,
    /// Headings, lists, emphasis, code, links and tables. Never HTML.
    Markdown,
}

impl View {
    pub fn parse(word: &str) -> Option<View> {
        match word {
            "json" => Some(View::Json),
            "csv" => Some(View::Csv),
            "keyvalue" => Some(View::Keyvalue),
            "markdown" | "md" => Some(View::Markdown),
            _ => None,
        }
    }

    pub const WORDS: &'static str = "json, csv, keyvalue or markdown";
}

/// A step's `output`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<Quiet>,
    /// What `quiet: matching` and `not_matching` go by; found anywhere in a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlight: Vec<Highlight>,
    /// Everything the step prints is one block of this kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<View>,
}

/// Most highlights a step, or a runbook, can have.
pub const MAX_HIGHLIGHTS: usize = 10;
/// Most marks kept on one line.
pub const MAX_MARKS: usize = 20;

impl Highlight {
    fn validate(&mut self) -> Result<(), String> {
        if self.pattern.is_empty() {
            return Err("a highlight needs a pattern.".into());
        }
        if self.pattern.chars().count() > 200 {
            return Err(format!("the highlight pattern {:?} is longer than 200 characters.", self.pattern));
        }
        let re = compile(&self.pattern).map_err(|e| format!("the highlight pattern: {e}"))?;
        if re.is_match("") {
            return Err(format!("the highlight pattern {:?} matches empty text; make it match something, like ERROR.", self.pattern));
        }
        Ok(())
    }
}

/// Check a list of highlights, of a step or of a runbook.
pub fn validate_highlights(list: &mut [Highlight]) -> Result<(), String> {
    if list.len() > MAX_HIGHLIGHTS {
        return Err(format!("at most {MAX_HIGHLIGHTS} highlights."));
    }
    list.iter_mut().try_for_each(Highlight::validate)
}

impl OutputOptions {
    /// Nothing set: the same as no `output` at all.
    pub fn is_empty(&self) -> bool {
        self.quiet.is_none() && self.quiet_pattern.is_none() && self.highlight.is_empty() && self.view.is_none()
    }

    pub(super) fn validate(&mut self) -> Result<(), String> {
        self.quiet_pattern = self.quiet_pattern.take().filter(|p| !p.is_empty());
        match (self.quiet, &self.quiet_pattern) {
            (Some(Quiet::Matching | Quiet::NotMatching), None) => return Err("quiet output by a pattern needs the pattern (quiet_pattern).".into()),
            (Some(Quiet::All) | None, Some(_)) => return Err("quiet_pattern goes with quiet: matching or quiet: not_matching.".into()),
            (_, Some(pattern)) => {
                if pattern.chars().count() > 200 {
                    return Err("the quiet pattern is longer than 200 characters.".into());
                }
                compile(pattern).map_err(|e| format!("the quiet pattern: {e}"))?;
            }
            _ => {}
        }
        validate_highlights(&mut self.highlight)
    }
}

/// One highlighted stretch of a line: where it starts and ends, counted in UTF-16 units
/// as the web app counts, and its color. Written as `[start, end, "color"]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark(pub u32, pub u32, pub Color);

/// A step's output options made ready for its lines.
pub struct Shown {
    quiet: Option<(Quiet, Option<regex::Regex>)>,
    highlights: Vec<(regex::Regex, Color)>,
    /// The view of the whole step's output.
    pub view: Option<View>,
}

impl Shown {
    /// The step's own options, then the runbook's highlights. Patterns were checked when
    /// the runbook was saved; one that no longer compiles is left out.
    pub fn new(step: Option<&OutputOptions>, runbook: &[Highlight]) -> Option<Shown> {
        let own = step.map(|o| o.highlight.as_slice()).unwrap_or_default();
        let highlights: Vec<(regex::Regex, Color)> = own.iter().chain(runbook).filter_map(|h| compile(&h.pattern).ok().map(|re| (re, h.color))).collect();
        let quiet = step.and_then(|o| o.quiet.map(|q| (q, o.quiet_pattern.as_deref().and_then(|p| compile(p).ok()))));
        let view = step.and_then(|o| o.view);
        (quiet.is_some() || !highlights.is_empty() || view.is_some()).then_some(Shown { quiet, highlights, view })
    }

    /// Whether `line` is one of the step's quiet lines.
    pub fn is_quiet(&self, line: &str) -> bool {
        match &self.quiet {
            None => false,
            Some((Quiet::All, _)) => true,
            Some((Quiet::Matching, re)) => re.as_ref().is_some_and(|re| re.is_match(line)),
            Some((Quiet::NotMatching, re)) => re.as_ref().is_some_and(|re| !re.is_match(line)),
        }
    }

    /// The stretches of `line` to highlight, in order and without overlaps: an earlier
    /// highlight keeps what it took.
    pub fn marks(&self, line: &str) -> Vec<Mark> {
        // Byte ranges first.
        let mut taken: Vec<(usize, usize, Color)> = Vec::new();
        for (re, color) in &self.highlights {
            for found in re.captures_iter(line) {
                let groups = found.len() > 1;
                for m in found.iter().skip(usize::from(groups)).flatten() {
                    if m.is_empty() || taken.iter().any(|(s, e, _)| m.start() < *e && *s < m.end()) {
                        continue;
                    }
                    taken.push((m.start(), m.end(), *color));
                    if taken.len() >= MAX_MARKS {
                        break;
                    }
                }
                if taken.len() >= MAX_MARKS {
                    break;
                }
            }
        }
        taken.sort_by_key(|t| t.0);
        // Then as the web app counts: one walk over the line.
        let mut marks = Vec::with_capacity(taken.len());
        let (mut at, mut units) = (0usize, 0u32);
        let mut units_to = |byte: usize| {
            units += line[at..byte].encode_utf16().count() as u32;
            at = byte;
            units
        };
        for (start, end, color) in taken {
            let s = units_to(start);
            let e = units_to(end);
            marks.push(Mark(s, e, color));
        }
        marks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(json: serde_json::Value) -> Result<OutputOptions, String> {
        let mut o: OutputOptions = serde_json::from_value(json).map_err(|e| e.to_string())?;
        o.validate().map(|_| o)
    }

    #[test]
    fn quiet_needs_its_pattern_only_when_it_goes_by_one() {
        assert!(options(serde_json::json!({"quiet": "all"})).is_ok());
        assert!(options(serde_json::json!({"quiet": "matching"})).unwrap_err().contains("needs the pattern"));
        assert!(options(serde_json::json!({"quiet": "all", "quiet_pattern": "x"})).unwrap_err().contains("goes with"));
        assert!(options(serde_json::json!({"quiet_pattern": "x"})).unwrap_err().contains("goes with"));
        assert!(options(serde_json::json!({"quiet": "not_matching", "quiet_pattern": "("})).unwrap_err().contains("quiet pattern"));
        assert!(options(serde_json::json!({"quiet": "loud"})).is_err());
        assert!(options(serde_json::json!({"view": "html"})).is_err());
        assert!(options(serde_json::json!({"view": "markdown"})).is_ok());
    }

    #[test]
    fn highlights_are_checked() {
        assert!(options(serde_json::json!({"highlight": [{"pattern": "ERROR", "color": "red"}, {"pattern": "warn"}]})).is_ok());
        assert!(options(serde_json::json!({"highlight": [{"pattern": ""}]})).unwrap_err().contains("needs a pattern"));
        assert!(options(serde_json::json!({"highlight": [{"pattern": "x*"}]})).unwrap_err().contains("empty text"));
        assert!(options(serde_json::json!({"highlight": [{"pattern": "x", "color": "pink"}]})).is_err());
        let many: Vec<_> = (0..11).map(|n| serde_json::json!({"pattern": format!("p{n}")})).collect();
        assert!(options(serde_json::json!({"highlight": many})).unwrap_err().contains("at most 10"));
    }

    fn shown(o: serde_json::Value, runbook: &[(&str, Color)]) -> Shown {
        let o = options(o).unwrap();
        let rb: Vec<Highlight> = runbook.iter().map(|(p, c)| Highlight { pattern: p.to_string(), color: *c }).collect();
        Shown::new(Some(&o), &rb).unwrap()
    }

    #[test]
    fn quiet_lines_by_pattern() {
        let all = shown(serde_json::json!({"quiet": "all"}), &[]);
        assert!(all.is_quiet("anything") && all.is_quiet(""));
        let noise = shown(serde_json::json!({"quiet": "matching", "quiet_pattern": "^DEBUG"}), &[]);
        assert!(noise.is_quiet("DEBUG x") && !noise.is_quiet("RESULT ok"));
        let keep = shown(serde_json::json!({"quiet": "not_matching", "quiet_pattern": "^RESULT"}), &[]);
        assert!(keep.is_quiet("DEBUG x") && !keep.is_quiet("RESULT ok"));
        assert!(Shown::new(None, &[]).is_none());
        assert!(Shown::new(Some(&OutputOptions::default()), &[]).is_none());
    }

    #[test]
    fn marks_take_the_match_or_its_groups() {
        let s = shown(serde_json::json!({"highlight": [{"pattern": "(ERROR) disk (full)", "color": "red"}]}), &[("disk", Color::Blue), ("/var", Color::Green)]);
        // The step's groups first; the runbook's "disk" is free, since the groups left it.
        assert_eq!(s.marks("ERROR disk full on /var"), vec![Mark(0, 5, Color::Red), Mark(6, 10, Color::Blue), Mark(11, 15, Color::Red), Mark(19, 23, Color::Green)]);
        let whole = shown(serde_json::json!({"highlight": [{"pattern": "disk full"}]}), &[("disk", Color::Blue)]);
        // An earlier highlight keeps what it took.
        assert_eq!(whole.marks("ERROR disk full"), vec![Mark(6, 15, Color::Amber)]);
        assert!(whole.marks("nothing here").is_empty());
    }

    #[test]
    fn marks_count_as_the_web_app_does() {
        let s = shown(serde_json::json!({"highlight": [{"pattern": "ok", "color": "green"}]}), &[]);
        // "é" is one unit; "𝒳", a letter outside the basic plane, is two.
        assert_eq!(s.marks("é ok"), vec![Mark(2, 4, Color::Green)]);
        assert_eq!(s.marks("𝒳 ok ok"), vec![Mark(3, 5, Color::Green), Mark(6, 8, Color::Green)]);
    }

    #[test]
    fn marks_stop_at_twenty() {
        let s = shown(serde_json::json!({"highlight": [{"pattern": "a"}]}), &[]);
        assert_eq!(s.marks(&"a ".repeat(50)).len(), MAX_MARKS);
    }
}
