//! `{{name}}` templates for action text. Each place a template is used has
//! its own variable set: a shell command gets only values the daemon has
//! validated (addresses, ports, IDs), never free text; a URL gets its
//! values percent-encoded; a JSON body gets them escaped as string content.
//!
//! In notification text, a line whose variables all render empty is
//! dropped, so optional values (old address, note) need no conditionals.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    /// Notification title and body.
    Notify,
    /// A notification webhook body: notification variables, JSON-escaped.
    Json,
    /// A URL: values are percent-encoded.
    Url,
    /// Request bodies and header values.
    Text,
    /// Gist content: like `Text`, plus the action's own `{{secret}}`.
    Gist,
    /// An SSH command line.
    Shell,
}

/// Variables every context has. All are addresses, ports, IDs or fixed words.
const SAFE: &[&str] = &[
    "rule",
    "proto",
    "local_port",
    "ip",
    "port",
    "addr",
    "old_ip",
    "old_port",
    "old_addr",
    "event",
    "time",
    "target_port",
];
/// Free text, not for shell commands.
const TEXT: &[&str] = &["name", "target"];
/// Only notifications know the outcome, the note and STUN outages.
const OUTCOME: &[&str] = &["result", "ok", "headline", "note", "down_for", "error", "is_test"];
/// A gist action's stored secret, so content can carry it without showing it.
const SECRET: &[&str] = &["secret"];

fn allowed(name: &str, ctx: Context) -> bool {
    SAFE.contains(&name)
        || (ctx != Context::Shell && TEXT.contains(&name))
        || (matches!(ctx, Context::Notify | Context::Json) && OUTCOME.contains(&name))
        || (ctx == Context::Gist && SECRET.contains(&name))
}

/// The static name of a known variable.
#[must_use]
pub fn known(name: &str) -> Option<&'static str> {
    SAFE.iter().chain(TEXT).chain(OUTCOME).find(|n| **n == name).copied()
}

/// The variable names a context accepts, for the page's help text.
#[must_use]
pub fn names(ctx: Context) -> Vec<&'static str> {
    SAFE.iter()
        .chain(TEXT)
        .chain(OUTCOME)
        .chain(SECRET)
        .copied()
        .filter(|n| allowed(n, ctx))
        .collect()
}

/// Values for one render.
#[derive(Debug, Clone, Default)]
pub struct Vars(BTreeMap<&'static str, String>);

impl Vars {
    pub fn set(&mut self, name: &'static str, value: impl Into<String>) -> &mut Self {
        self.0.insert(name, value.into());
        self
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// Every variable and its value.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.0.iter().map(|(k, v)| (*k, v.as_str()))
    }

    /// The value of `name` and the variable's own static name.
    fn entry(&self, name: &str) -> Option<(&'static str, &str)> {
        self.0.get_key_value(name).map(|(k, v)| (*k, v.as_str()))
    }
}

enum Segment<'a> {
    Lit(&'a str),
    Var(&'a str),
}

fn parse(text: &str) -> Result<Vec<Segment<'_>>, String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push(Segment::Lit(&rest[..start]));
        let after = &rest[start + 2..];
        let end = after.find("}}").ok_or_else(|| "unclosed {{".to_owned())?;
        out.push(Segment::Var(after[..end].trim()));
        rest = &after[end + 2..];
    }
    out.push(Segment::Lit(rest));
    Ok(out)
}

/// A template error and the line (1-based) it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    pub line: usize,
    pub message: String,
}

/// Checks, line by line, that every `{{name}}` closes on its own line and
/// is known in `ctx`.
///
/// # Errors
/// The first unknown or malformed placeholder, with its line.
pub fn check(text: &str, ctx: Context) -> Result<(), TemplateError> {
    for (i, line) in text.split('\n').enumerate() {
        let fail = |message: String| TemplateError { line: i + 1, message };
        for seg in parse(line).map_err(fail)? {
            if let Segment::Var(name) = seg
                && !allowed(name, ctx)
            {
                return Err(fail(format!("unknown variable {name}")));
            }
        }
    }
    Ok(())
}

/// Whether `text` refers to `{{name}}`.
#[must_use]
pub fn uses(text: &str, name: &str) -> bool {
    parse(text).is_ok_and(|segs| segs.iter().any(|s| matches!(s, Segment::Var(n) if *n == name)))
}

/// Renders a template that passed [`check`]. Unknown or unset variables
/// become empty; a malformed template renders as written.
#[must_use]
pub fn render(text: &str, vars: &Vars, ctx: Context) -> String {
    render_tracked(text, vars, ctx).0
}

/// [`render`], and the variables whose non-empty values are in the
/// result. A notification line that was dropped carries nothing. Callers
/// use this to know what a message says without reading its text.
#[must_use]
pub fn render_tracked(text: &str, vars: &Vars, ctx: Context) -> (String, Vec<&'static str>) {
    let mut used = Vec::new();
    if ctx == Context::Notify {
        let lines: Vec<String> = text
            .split('\n')
            .filter_map(|l| render_line(l, vars, &mut used))
            .collect();
        return (lines.join("\n"), used);
    }
    let Ok(segments) = parse(text) else {
        return (text.to_owned(), used);
    };
    let mut out = String::with_capacity(text.len());
    for seg in segments {
        match seg {
            Segment::Lit(lit) => out.push_str(lit),
            Segment::Var(name) if allowed(name, ctx) => {
                let Some((key, value)) = vars.entry(name) else {
                    continue;
                };
                if !value.is_empty() && !used.contains(&key) {
                    used.push(key);
                }
                match ctx {
                    Context::Url => out.push_str(&encode(value)),
                    Context::Json => out.push_str(&json_escape(value)),
                    _ => out.push_str(value),
                }
            }
            Segment::Var(_) => {}
        }
    }
    (out, used)
}

/// One notification line; `None` when it has variables and all are empty.
/// Adds the variables it shows to `used`.
fn render_line(line: &str, vars: &Vars, used: &mut Vec<&'static str>) -> Option<String> {
    let Ok(segments) = parse(line) else {
        return Some(line.to_owned());
    };
    let mut out = String::with_capacity(line.len());
    let (mut seen, mut shown) = (false, Vec::new());
    for seg in segments {
        match seg {
            Segment::Lit(lit) => out.push_str(lit),
            Segment::Var(name) => {
                seen = true;
                let found = vars.entry(name).filter(|_| allowed(name, Context::Notify));
                if let Some((key, value)) = found.filter(|(_, v)| !v.is_empty()) {
                    shown.push(key);
                    out.push_str(value);
                }
            }
        }
    }
    if seen && shown.is_empty() {
        return None;
    }
    for key in shown {
        if !used.contains(&key) {
            used.push(key);
        }
    }
    Some(out)
}

/// The content of a JSON string literal for `value`, without the quotes.
#[must_use]
pub fn json_escape(value: &str) -> String {
    let quoted = serde_json::Value::String(value.to_owned()).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

/// Percent-encodes everything except RFC 3986 unreserved characters.
#[must_use]
pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vars {
        let mut v = Vars::default();
        v.set("ip", "203.0.113.5")
            .set("port", "40001")
            .set("name", "My Rule")
            .set("result", "ok");
        v
    }

    #[test]
    fn renders_by_context() {
        let v = vars();
        assert_eq!(render("{{ip}}:{{ port }}", &v, Context::Shell), "203.0.113.5:40001");
        assert_eq!(render("n={{name}}", &v, Context::Url), "n=My%20Rule");
        assert_eq!(render("{{name}} {{result}}", &v, Context::Notify), "My Rule ok");
        // Free text never reaches a shell command.
        assert_eq!(render("x{{name}}y", &v, Context::Shell), "xy");
        assert_eq!(render("no vars", &v, Context::Text), "no vars");
    }

    #[test]
    fn check_rejects_unknown_and_unclosed() {
        assert!(check("{{port}}", Context::Shell).is_ok());
        assert!(check("{{name}}", Context::Shell).is_err());
        assert!(check("{{result}}", Context::Text).is_err());
        assert!(check("{{port", Context::Text).is_err());
        assert!(check("{\"a\": {{port}}}", Context::Text).is_ok());
        assert_eq!(render("{\"a\": {{port}}}", &vars(), Context::Text), "{\"a\": 40001}");
        assert!(names(Context::Shell).contains(&"port"));
        assert!(!names(Context::Shell).contains(&"name"));
        assert!(check("{{note}}", Context::Text).is_err());
        assert!(check("{{note}} {{down_for}}", Context::Json).is_ok());
        // Only gist content may refer to the action's secret.
        assert!(check("psk={{ secret }}, {{port}}", Context::Gist).is_ok());
        assert!(check("{{secret}}", Context::Text).is_err());
        assert!(!names(Context::Text).contains(&"secret"));
        assert!(uses("a {{ secret }} b", "secret"));
        let e = check("line one\nport {{\nport}}", Context::Notify).unwrap_err();
        assert_eq!(e.line, 2, "a placeholder may not span lines");
        let e = check("{{port}}\n\n{{nope}}", Context::Notify).unwrap_err();
        assert_eq!((e.line, e.message.as_str()), (3, "unknown variable nope"));
        assert!(!uses("a {{port}} b", "secret"));
    }

    #[test]
    fn notify_drops_lines_whose_variables_are_all_empty() {
        let v = vars();
        let text = "地址：{{ip}}:{{port}}\n原地址：{{old_addr}}\n固定一行\n{{note}}";
        assert_eq!(render(text, &v, Context::Notify), "地址：203.0.113.5:40001\n固定一行");
    }

    #[test]
    fn tracking_names_what_the_text_carries() {
        let mut v = vars();
        v.set("headline", "联动已恢复").set("down_for", "");
        let (_, used) = render_tracked("{{headline}}\n中断：{{down_for}}\n{{port}}", &v, Context::Notify);
        assert_eq!(used, ["headline", "port"], "an empty value carries nothing");
        let (_, used) = render_tracked("{{name}} 好", &v, Context::Notify);
        assert_eq!(used, ["name"]);
        let (_, used) = render_tracked("{\"h\": \"{{headline}}\"}", &v, Context::Json);
        assert_eq!(used, ["headline"]);
        let (_, used) = render_tracked("{{headline}}", &v, Context::Shell);
        assert!(used.is_empty(), "not allowed in a shell command");
    }

    #[test]
    fn json_escapes_values() {
        let mut v = vars();
        v.set("result", "a \"b\"\nc\\");
        assert_eq!(
            render("{\"r\": \"{{result}}\"}", &v, Context::Json),
            "{\"r\": \"a \\\"b\\\"\\nc\\\\\"}"
        );
    }
}
