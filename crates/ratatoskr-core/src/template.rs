//! `{{name}}` templates for action text. Each place a template is used has
//! its own variable set: a shell command gets only values the daemon has
//! validated (addresses, ports, IDs), never free text; a URL gets its
//! values percent-encoded.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    /// Notification title and body.
    Notify,
    /// A URL: values are percent-encoded.
    Url,
    /// Request bodies, header values, gist content.
    Text,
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
/// Only notifications know the outcome.
const OUTCOME: &[&str] = &["result", "ok"];

fn allowed(name: &str, ctx: Context) -> bool {
    SAFE.contains(&name)
        || (ctx != Context::Shell && TEXT.contains(&name))
        || (ctx == Context::Notify && OUTCOME.contains(&name))
}

/// The variable names a context accepts, for the page's help text.
#[must_use]
pub fn names(ctx: Context) -> Vec<&'static str> {
    SAFE.iter()
        .chain(TEXT)
        .chain(OUTCOME)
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

/// Checks that every `{{name}}` is known in `ctx`.
///
/// # Errors
/// The first unknown or malformed placeholder.
pub fn check(text: &str, ctx: Context) -> Result<(), String> {
    for seg in parse(text)? {
        if let Segment::Var(name) = seg
            && !allowed(name, ctx)
        {
            return Err(format!("unknown variable {name}"));
        }
    }
    Ok(())
}

/// Renders a template that passed [`check`]. Unknown or unset variables
/// become empty; a malformed template renders as written.
#[must_use]
pub fn render(text: &str, vars: &Vars, ctx: Context) -> String {
    let Ok(segments) = parse(text) else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len());
    for seg in segments {
        match seg {
            Segment::Lit(lit) => out.push_str(lit),
            Segment::Var(name) if allowed(name, ctx) => {
                let value = vars.get(name).unwrap_or_default();
                if ctx == Context::Url {
                    out.push_str(&encode(value));
                } else {
                    out.push_str(value);
                }
            }
            Segment::Var(_) => {}
        }
    }
    out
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
    }
}
