//! Writing YAML the way runbook files are written: block style, two spaces, a long
//! command as a `|` block, and quotes wherever another tool could read a text as
//! something else (`yes`, `on`, `3.10`, a date). The same value always gives the same
//! bytes, whatever version of the YAML library is in use; the library only reads.

use serde_norway::{Mapping, Value};

/// The value as a YAML document. What is written is read back and compared; should
/// the two ever differ, the library writes the document instead, so a file is never
/// wrong, only less tidy.
pub fn write(value: &Value) -> String {
    let mut out = String::new();
    match value {
        Value::Mapping(m) if !m.is_empty() => mapping(&mut out, m, 0, false),
        Value::Sequence(s) if !s.is_empty() => sequence(&mut out, s, 0),
        other => scalar_line(&mut out, other, 2),
    }
    match serde_norway::from_str::<Value>(&out) {
        Ok(back) if &back == value => out,
        _ => {
            tracing::warn!("a YAML document did not read back as written; the library wrote it instead");
            serde_norway::to_string(value).unwrap_or(out)
        }
    }
}

fn pad(out: &mut String, indent: usize) {
    out.extend(std::iter::repeat_n(' ', indent));
}

/// A mapping whose keys sit at `indent`. `inline`: the first key goes on the line
/// already begun, after a list item's dash.
fn mapping(out: &mut String, map: &Mapping, indent: usize, inline: bool) {
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 || !inline {
            pad(out, indent);
        }
        out.push_str(&key(k));
        out.push(':');
        match v {
            Value::Mapping(m) if !m.is_empty() => {
                out.push('\n');
                mapping(out, m, indent + 2, false);
            }
            Value::Sequence(s) if !s.is_empty() => {
                out.push('\n');
                sequence(out, s, indent + 2);
            }
            other => {
                out.push(' ');
                scalar_line(out, other, indent + 2);
            }
        }
    }
}

/// A list whose dashes sit at `indent`.
fn sequence(out: &mut String, items: &[Value], indent: usize) {
    for item in items {
        pad(out, indent);
        out.push('-');
        match item {
            Value::Mapping(m) if !m.is_empty() => {
                out.push(' ');
                mapping(out, m, indent + 2, true);
            }
            Value::Sequence(s) if !s.is_empty() => {
                out.push('\n');
                sequence(out, s, indent + 2);
            }
            other => {
                out.push(' ');
                scalar_line(out, other, indent + 2);
            }
        }
    }
}

/// A value that fits after `key: ` or `- `, with its line end. A text of several lines
/// becomes a block whose lines sit at `indent`.
fn scalar_line(out: &mut String, value: &Value, indent: usize) {
    match value {
        Value::Null => out.push_str("null\n"),
        Value::Bool(b) => out.push_str(if *b { "true\n" } else { "false\n" }),
        Value::Number(n) => {
            out.push_str(&n.to_string());
            out.push('\n');
        }
        Value::String(s) if s.contains('\n') && block_ok(s) => block(out, s, indent),
        Value::String(s) => {
            out.push_str(&if plain_ok(s, false) { s.clone() } else { quoted(s) });
            out.push('\n');
        }
        Value::Sequence(_) => out.push_str("[]\n"),
        Value::Mapping(_) => out.push_str("{}\n"),
        // Runbook files have no tagged values; the read-back check hands these to the library.
        Value::Tagged(_) => out.push_str("null\n"),
    }
}

fn key(k: &Value) -> String {
    match k {
        Value::String(s) if plain_ok(s, true) => s.clone(),
        Value::String(s) => quoted(s),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        _ => "null".into(),
    }
}

/// Characters that can't be written as they are, even inside a block.
fn unprintable(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}')
}

/// Whether a text can stand without quotes. A key is quoted only where YAML itself
/// would read it as something else; a value also where older tools would.
fn plain_ok(s: &str, key: bool) -> bool {
    let Some(first) = s.chars().next() else { return false };
    if s.chars().any(unprintable) || s.starts_with(' ') || s.ends_with(' ') {
        return false;
    }
    if "-?:,[]{}#&*!|>'\"%@`~=<".contains(first) || s.contains(": ") || s.contains(" #") || s.ends_with(':') {
        return false;
    }
    // Numbers, and anything a reader might take for one: versions, dates, times.
    let mut rest = s.chars();
    let numeric = match rest.next() {
        Some(c) if c.is_ascii_digit() => true,
        Some('+' | '.') => rest.next().is_some_and(|c| c.is_ascii_digit() || c == '.'),
        _ => false,
    };
    let lower = s.to_ascii_lowercase();
    let word = matches!(lower.as_str(), "null" | "true" | "false" | ".inf" | ".nan") || (!key && matches!(lower.as_str(), "yes" | "no" | "on" | "off" | "y" | "n"));
    !numeric && !word
}

/// A text in quotes. Single quotes, which take everything as it is, where the text has
/// quotes or backslashes of its own (a JSON body, a pattern); double quotes otherwise,
/// and whenever something in it has to be written as an escape.
fn quoted(s: &str) -> String {
    if s.contains(['"', '\\']) && !s.chars().any(unprintable) {
        return format!("'{}'", s.replace('\'', "''"));
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            '\u{85}' => out.push_str("\\N"),
            '\u{2028}' => out.push_str("\\L"),
            '\u{2029}' => out.push_str("\\P"),
            '\u{feff}' => out.push_str("\\uFEFF"),
            c if c.is_control() => out.push_str(&format!("\\x{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Whether a text of several lines can be a `|` block: only characters that can be
/// written as they are, and something other than line ends in it.
fn block_ok(s: &str) -> bool {
    !s.chars().any(|c| c != '\n' && c != '\t' && unprintable(c)) && !s.trim_end_matches('\n').is_empty()
}

/// A text of several lines as a `|` block, its lines at `indent`.
fn block(out: &mut String, s: &str, indent: usize) {
    let body = s.trim_end_matches('\n');
    let line_ends = s.len() - body.len();
    out.push('|');
    // A first line that is empty or begins with a space would hide where the text
    // starts; say how far it is indented.
    let first = body.split('\n').next().unwrap_or_default();
    if first.trim().is_empty() || first.starts_with([' ', '\t']) {
        out.push('2');
    }
    out.push_str(match line_ends {
        0 => "-",
        1 => "",
        _ => "+",
    });
    out.push('\n');
    for line in body.split('\n') {
        if !line.is_empty() {
            pad(out, indent);
            out.push_str(line);
        }
        out.push('\n');
    }
    // With `+`, every further line end is an empty line.
    for _ in 1..line_ends {
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(pairs: &[(&str, Value)]) -> Value {
        Value::Mapping(pairs.iter().map(|(k, v)| (Value::String(k.to_string()), v.clone())).collect())
    }

    fn text(s: &str) -> Value {
        Value::String(s.into())
    }

    /// What our own writer makes, without the fallback to the library.
    fn own(value: &Value) -> String {
        let mut out = String::new();
        match value {
            Value::Mapping(m) => mapping(&mut out, m, 0, false),
            _ => unreachable!(),
        }
        out
    }

    #[test]
    fn a_runbook_reads_the_way_people_write_one() {
        let step = doc(&[("name", text("Restart")), ("run", text("set -e\nsystemctl restart nginx\n")), ("timeout_seconds", Value::Number(60.into()))]);
        let d = doc(&[
            ("opskills", text("runbook/v1")),
            ("name", text("Restart: web")),
            ("tags", Value::Sequence(vec![text("web"), text("on"), text("3.10")])),
            ("enabled", Value::Bool(false)),
            ("targets", doc(&[("filter", text("tags:web !name:db-*"))])),
            ("steps", Value::Sequence(vec![step, doc(&[("name", text("Check")), ("run", text("curl -fsS http://localhost/ # home"))])])),
            ("mask", Value::Sequence(vec![])),
        ]);
        let expected = "opskills: runbook/v1\nname: \"Restart: web\"\ntags:\n  - web\n  - \"on\"\n  - \"3.10\"\nenabled: false\ntargets:\n  filter: tags:web !name:db-*\nsteps:\n  - name: Restart\n    run: |\n      set -e\n      systemctl restart nginx\n    timeout_seconds: 60\n  - name: Check\n    run: \"curl -fsS http://localhost/ # home\"\nmask: []\n";
        assert_eq!(write(&d), expected);
        assert_eq!(own(&d), expected);
    }

    #[test]
    fn every_text_reads_back_as_it_was_written() {
        let texts = [
            "yes", "No", "on", "OFF", "y", "n", "null", "Null", "~", "true", "False", "1.0", "0x1f", "0o17", "1e3", "007", "+1", ".5", ".inf", ".NaN", "-1", "- dash", "-dash",
            "a: b", "a:b", "ends:", "# hash", "a #b", "a#b", " lead", "trail ", "", " ", "a\tb", "\ttab first", "quote\"s", "single'q", "back\\slash", "{{ inputs.x }}",
            "echo {{ inputs.x }}, [done] {ok}", "*alias", "&anchor", "!tag", "@at", "`tick`", "%pct", "|pipe", ">gt", "[x]", "{y}", "<<", "=", "?", "? q", ", comma",
            "2026-11-30", "12:30", "2026-12-01T03:15:00Z", "15 3 * * *", "ünïcödé", "日本語", "four bytes: \u{10348}", "non\u{a0}breaking", "/usr/bin/env", "$HOME/x", "(a)", "a, b", "a; b",
            "line1\nline2", "ends with newline\n", "two newlines\n\n", "three\n\n\n", "\nstarts with newline", "\n\nstarts with two", "  indented first\nnext", "\tmake:\n\techo hi\n",
            "trailing space \nnext", "tab\there\nnext", "a\n\n\nb", "a\n   \nb", "   \na", "a\n   ", "a\n  \n", "\n", "\n\n", " \n", "cr\r\nlf", "nul\0byte", "\u{7f}del", "\u{85}nel",
            "\u{2028}ls", "ps\u{2029}", "\u{feff}bom", "bell\u{7}", "x\ny: z\n# not a comment\n- not a list\n", "key: value\n  nested: true\n", "---\ndoc\n...\n", "#!/bin/sh\nset -e\n",
            "if [ -n \"$X\" ]; then\n  echo \"$X\"   # shown\nfi\n", "%directive\nline\n", "@at\nline", "- dash\n- dash", ": colon\nline", "'quoted'\nline", "\"dq\"\nline",
        ];
        // As values and as keys, at the top, nested, and as list items.
        let mut top = Mapping::new();
        let mut list = Vec::new();
        let mut keys = Mapping::new();
        for (i, t) in texts.iter().enumerate() {
            top.insert(text(&format!("k{i}")), text(t));
            list.push(text(t));
            list.push(doc(&[("name", text(t)), ("run", text(t))]));
            keys.insert(text(t), text("v"));
        }
        top.insert(text("list"), Value::Sequence(list));
        top.insert(text("keys"), Value::Mapping(keys));
        top.insert(text("deep"), doc(&[("a", doc(&[("b", Value::Sequence(vec![Value::Sequence(vec![text("x\ny\n"), text("  z\nw")])]))]))]));
        let value = Value::Mapping(top);
        let written = own(&value);
        let back: Value = serde_norway::from_str(&written).unwrap_or_else(|e| panic!("{e}\n{written}"));
        if back != value {
            for (k, v) in value.as_mapping().unwrap() {
                assert_eq!(back.get(k), Some(v), "{k:?} in\n{written}");
            }
        }
        // And the same bytes every time.
        assert_eq!(own(&back), written);
        assert_eq!(write(&value), written);
    }

    #[test]
    fn texts_made_of_awkward_characters_read_back() {
        // Short texts drawn from the characters YAML gives a meaning to. The sequence is
        // fixed, so a text that fails can be found again.
        let alphabet: Vec<char> = " \n\t-:#'\"\\{}[],&*!|>%@`~=?yYnN01.+xe_<\r\u{85}\u{2028}\u{e9}".chars().collect();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..4000 {
            let len = (next() % 9) as usize;
            let t: String = (0..len).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]).collect();
            let value = doc(&[
                ("k", text(&t)),
                ("list", Value::Sequence(vec![text(&t), doc(&[("name", text(&t)), ("run", text(&format!("first\n{t}\nlast")))])])),
                ("keys", Value::Mapping([(text(&t), text("v"))].into_iter().collect())),
                ("end", text("end")),
            ]);
            let written = own(&value);
            let back: Value = serde_norway::from_str(&written).unwrap_or_else(|e| panic!("{t:?}: {e}\n{written}"));
            assert_eq!(back, value, "{t:?} was written as\n{written}");
        }
    }

    #[test]
    fn numbers_and_switches_stay_what_they_are() {
        let d = doc(&[("a", Value::Number(600.into())), ("b", Value::Bool(true)), ("c", text("600")), ("d", text("true")), ("e", Value::Null), ("f", doc(&[]))]);
        let written = write(&d);
        assert_eq!(written, "a: 600\nb: true\nc: \"600\"\nd: \"true\"\ne: null\nf: {}\n");
        assert_eq!(serde_norway::from_str::<Value>(&written).unwrap(), d);
    }
}
