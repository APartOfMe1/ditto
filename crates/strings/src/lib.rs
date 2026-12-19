//! All of Ditto's text, looked up by key.
//!
//! The text lives in one file, `apps/ditto/ui/strings/en.json`, grouped by
//! page. The UI reads the same file, so every message the app shows can be
//! reworded (or translated) in one place:
//!
//! ```ignore
//! use ditto_strings::tr;
//! tr!("library.saved_title", title = clip.title)   // Saved “Hello”
//! tr!("library.count_clips", count = 3)            // 3 clips ("one"/"other" forms)
//! ```

use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

/// The text file, built into the app.
pub const EN_JSON: &str = include_str!("../../../apps/ditto/ui/strings/en.json");

enum Entry {
    Text(String),
    Plural { one: String, other: String },
}

fn table() -> &'static HashMap<String, Entry> {
    static TABLE: OnceLock<HashMap<String, Entry>> = OnceLock::new();
    TABLE.get_or_init(|| parse(EN_JSON))
}

fn parse(json: &str) -> HashMap<String, Entry> {
    let v: Value = serde_json::from_str(json).expect("apps/ditto/ui/strings/en.json is not valid JSON");
    let mut out = HashMap::new();
    for (group, entries) in v.as_object().into_iter().flatten() {
        if group.starts_with('_') {
            continue;
        }
        for (k, e) in entries.as_object().into_iter().flatten() {
            let s = |x: Option<&Value>| x.and_then(Value::as_str).unwrap_or_default().to_string();
            let entry = match e {
                Value::String(t) => Entry::Text(t.clone()),
                Value::Object(m) => Entry::Plural { one: s(m.get("one")), other: s(m.get("other")) },
                _ => continue,
            };
            out.insert(format!("{group}.{k}"), entry);
        }
    }
    out
}

/// Whether `key` is in the text file.
pub fn has(key: &str) -> bool {
    table().contains_key(key)
}

/// Every key in the text file.
pub fn keys() -> Vec<&'static str> {
    table().keys().map(String::as_str).collect()
}

/// The text for `key` with `{name}` placeholders filled from `args`. A key
/// that's missing comes back as itself, so a typo shows up on screen rather
/// than as blank text. Use [`tr!`] rather than calling this directly.
pub fn format(key: &str, args: &[(&str, String)]) -> String {
    let Some(entry) = table().get(key) else {
        return key.to_string();
    };
    let template = match entry {
        Entry::Text(t) => t,
        Entry::Plural { one, other } => {
            let n = args.iter().find(|(k, _)| *k == "count").and_then(|(_, v)| v.parse::<f64>().ok());
            if n == Some(1.0) {
                one
            } else {
                other
            }
        }
    };
    fill(template, args)
}

/// The text for `key` if the file has it, for text with a fallback (like
/// the names of built-in effects).
pub fn lookup(key: &str) -> Option<String> {
    has(key).then(|| format(key, &[]))
}

fn fill(template: &str, args: &[(&str, String)]) -> String {
    if args.is_empty() || !template.contains('{') {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) if after[..close].chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
                let name = &after[..close];
                match args.iter().find(|(k, _)| *k == name) {
                    Some((_, v)) => out.push_str(v),
                    None => out.push_str(&rest[open..open + close + 2]),
                }
                rest = &after[close + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Ditto's text for a key, with `{name}` placeholders filled in:
/// `tr!("app.page_failed", error = e)`.
#[macro_export]
macro_rules! tr {
    ($key:literal) => {
        $crate::format($key, &[])
    };
    ($key:literal, $($name:ident = $val:expr),+ $(,)?) => {
        $crate::format($key, &[$((stringify!($name), ($val).to_string())),+])
    };
}

#[cfg(test)]
mod tests;
