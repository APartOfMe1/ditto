//! Keeps the code and the text file in step: every key the code asks for is
//! in en.json, every line in en.json is used, and every {placeholder} gets a
//! value.

use super::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            if !matches!(p.file_name().and_then(|n| n.to_str()), Some("target" | "node_modules" | "dev")) {
                files(&p, ext, out);
            }
        } else if p.extension().and_then(|x| x.to_str()) == Some(ext) {
            out.push(p);
        }
    }
}

/// One use of a key: where, and the names of the values passed with it
/// (None when they couldn't be read, e.g. a spread).
struct Use {
    at: String,
    key: String,
    names: Option<BTreeSet<String>>,
}

/// The text from `start` (just after an opening bracket) up to its match.
fn balanced(s: &str, start: usize) -> Option<&str> {
    let (mut depth, mut quote, mut prev) = (1, None::<char>, ' ');
    for (i, c) in s[start..].char_indices() {
        if let Some(q) = quote {
            if c == q && prev != '\\' {
                quote = None;
            }
        } else {
            match c {
                '"' | '\'' | '`' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&s[start..start + i]);
                    }
                }
                _ => {}
            }
        }
        prev = c;
    }
    None
}

/// Splits at commas that aren't inside brackets or strings.
fn top_level(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut quote, mut prev) = (0, 0, None::<char>, ' ');
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q && prev != '\\' {
                quote = None;
            }
        } else {
            match c {
                '"' | '\'' | '`' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        prev = c;
    }
    out.push(&s[start..]);
    out.into_iter().map(str::trim).filter(|x| !x.is_empty()).collect()
}

fn ident(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !s.starts_with(|c: char| c.is_ascii_digit())).then(|| s.to_string())
}

fn uses() -> Vec<Use> {
    let root = repo();
    let mut out = Vec::new();
    let mut js = Vec::new();
    files(&root.join("apps/ditto/ui/js"), "js", &mut js);
    for p in js {
        let src = std::fs::read_to_string(&p).unwrap();
        for pat in ["t('", "tx('"] {
            for (i, _) in src.match_indices(pat) {
                let prev = src[..i].chars().last().unwrap_or(' ');
                if prev.is_ascii_alphanumeric() || matches!(prev, '_' | '.' | '$') {
                    continue;
                }
                let k0 = i + pat.len();
                let Some(len) = src[k0..].find('\'') else { continue };
                let key = &src[k0..k0 + len];
                if !key.contains('.') {
                    continue;
                }
                let after = &src[k0 + len + 1..];
                let trimmed = after.trim_start();
                let names = if let Some(rest) = trimmed.strip_prefix(',') {
                    let obj = rest.trim_start();
                    if obj.starts_with('{') {
                        let at = src.len() - obj.len() + 1;
                        balanced(&src, at).and_then(|body| top_level(body).iter().map(|part| ident(part.split(':').next().unwrap_or(part))).collect::<Option<BTreeSet<_>>>())
                    } else {
                        None
                    }
                } else if trimmed.starts_with(')') {
                    Some(BTreeSet::new())
                } else {
                    None
                };
                let line = src[..i].matches('\n').count() + 1;
                out.push(Use { at: format!("{}:{line}", p.strip_prefix(&root).unwrap_or(&p).display()), key: key.into(), names });
            }
        }
    }
    // The tour names each step's text after the step: tour.<id>_title / _body.
    let tour = root.join("apps/ditto/ui/js/tour.js");
    let src = std::fs::read_to_string(&tour).unwrap();
    for (i, _) in src.match_indices("{ id: '") {
        let id = &src[i + 7..i + 7 + src[i + 7..].find('\'').unwrap_or(0)];
        let line = src[..i].matches('\n').count() + 1;
        for part in ["title", "body"] {
            out.push(Use { at: format!("apps/ditto/ui/js/tour.js:{line}"), key: format!("tour.{id}_{part}"), names: None });
        }
    }
    for page in ["remote.html"] {
        let p = root.join("apps/ditto/ui").join(page);
        let src = std::fs::read_to_string(&p).unwrap();
        for (i, _) in src.match_indices("{{") {
            let tag = &src[i + 2..i + 2 + src[i + 2..].find("}}").unwrap_or(0)];
            let key = tag.strip_prefix("json:").unwrap_or(tag);
            let line = src[..i].matches('\n').count() + 1;
            out.push(Use { at: format!("apps/ditto/ui/{page}:{line}"), key: key.into(), names: None });
        }
    }
    let mut rs = Vec::new();
    files(&root.join("crates"), "rs", &mut rs);
    files(&root.join("apps"), "rs", &mut rs);
    for p in rs {
        if p.ends_with("strings/src/lib.rs") || p.ends_with("strings/src/tests.rs") {
            continue;
        }
        let src = std::fs::read_to_string(&p).unwrap();
        for (i, _) in src.match_indices("tr!(\"") {
            if src[..i].chars().last().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let Some(body) = balanced(&src, i + 4) else { continue };
            let parts = top_level(body);
            let key = parts[0].trim_matches('"').to_string();
            let names = parts[1..].iter().map(|a| ident(a.split('=').next().unwrap_or(a))).collect::<Option<BTreeSet<_>>>();
            let line = src[..i].matches('\n').count() + 1;
            out.push(Use { at: format!("{}:{line}", p.strip_prefix(&root).unwrap_or(&p).display()), key, names });
        }
    }
    out
}

fn placeholders(key: &str) -> BTreeSet<String> {
    let v: Value = serde_json::from_str(EN_JSON).unwrap();
    let (g, k) = key.split_once('.').unwrap();
    let mut texts = Vec::new();
    match &v[g][k] {
        Value::String(s) => texts.push(s.clone()),
        Value::Object(m) => texts.extend(m.values().filter_map(|x| x.as_str().map(str::to_string))),
        _ => {}
    }
    let mut out = BTreeSet::new();
    for t in texts {
        let mut rest = t.as_str();
        while let Some(o) = rest.find('{') {
            rest = &rest[o + 1..];
            if let Some(c) = rest.find('}') {
                if let Some(n) = ident(&rest[..c]) {
                    out.insert(n);
                }
                rest = &rest[c + 1..];
            }
        }
    }
    out
}

#[test]
fn text_file_parses_and_fills() {
    assert!(keys().len() > 500);
    assert_eq!(fill("Saved “{title}” ({n})", &[("title", "hi".into()), ("n", "2".into())]), "Saved “hi” (2)");
    assert_eq!(fill("keep {this} and { braces }", &[("x", "1".into())]), "keep {this} and { braces }");
    assert_eq!(format("no.such_key", &[]), "no.such_key");
    assert_eq!(tr!("library.count_clips", count = 1), "1 clip");
    assert_eq!(tr!("library.count_clips", count = 3), "3 clips");
}

#[test]
fn every_key_the_code_uses_exists_with_the_right_values() {
    let mut problems = Vec::new();
    let found = uses();
    assert!(found.len() > 600, "only found {} uses: is the scan broken?", found.len());
    let with_values = found.iter().filter(|u| u.names.as_ref().is_some_and(|n| !n.is_empty())).count();
    assert!(with_values > 150, "only {with_values} uses with values were read: is the scan broken?");
    for u in &found {
        if !has(&u.key) {
            problems.push(format!("{}: no text for {}", u.at, u.key));
            continue;
        }
        let want = placeholders(&u.key);
        if let Some(names) = &u.names {
            let mut given = names.clone();
            let plural = matches!(serde_json::from_str::<Value>(EN_JSON).unwrap().pointer(&format!("/{}", u.key.replace('.', "/"))), Some(Value::Object(_)));
            if plural {
                given.remove("count");
            }
            let mut want = want.clone();
            if plural {
                want.remove("count");
            }
            if given != want {
                problems.push(format!("{}: {} wants {:?} but gets {:?}", u.at, u.key, want, given));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn every_line_in_the_text_file_is_used() {
    let used: BTreeSet<String> = uses().into_iter().map(|u| u.key).collect();
    // Built-in effect names are looked up by effect id (crates/effects).
    let unused: Vec<&str> = keys().into_iter().filter(|k| !k.starts_with("effects.") && !used.contains(*k)).collect::<BTreeSet<_>>().into_iter().collect();
    assert!(unused.is_empty(), "lines nothing uses (delete them from en.json):\n{}", unused.join("\n"));
}
