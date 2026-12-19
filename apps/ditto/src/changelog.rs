//! CHANGELOG.md, built into the app. The changelog in Settings, the
//! "What's new" popup and the notes on an update all come from it, and the
//! release workflow builds the GitHub release text from the same file.
//!
//! The format: `## 1.2.0 - 2027-01-10` per version (newest first), `###`
//! groups (New, Improved, Fixed) and `- ` bullets. `## Unreleased` collects
//! changes until the next release and is never shown in the app.

use serde::Serialize;

pub const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Release {
    pub version: String,
    pub date: String,
    pub groups: Vec<Group>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Group {
    /// "New", "Improved", "Fixed"; empty for bullets before any group.
    pub title: String,
    /// Each bullet's text, still in Markdown (bold, `code` and links).
    pub items: Vec<String>,
}

/// Every released version in a changelog, newest first.
pub fn parse(md: &str) -> Vec<Release> {
    let mut out: Vec<Release> = Vec::new();
    let mut inside = false;
    for line in md.lines() {
        let l = line.trim_end();
        if let Some(head) = l.strip_prefix("## ") {
            let (v, date) = head.split_once(" - ").unwrap_or((head, ""));
            let v = v.trim().trim_matches(|c| c == '[' || c == ']').trim_start_matches('v');
            inside = version_key(v).is_some();
            if inside {
                out.push(Release { version: v.into(), date: date.trim().into(), groups: Vec::new() });
            }
            continue;
        }
        let Some(r) = out.last_mut().filter(|_| inside) else { continue };
        if let Some(title) = l.strip_prefix("### ") {
            r.groups.push(Group { title: title.trim().into(), items: Vec::new() });
        } else if let Some(item) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            if r.groups.is_empty() {
                r.groups.push(Group { title: String::new(), items: Vec::new() });
            }
            r.groups.last_mut().unwrap().items.push(item.trim().into());
        } else if line.starts_with("  ") && !l.trim().is_empty() {
            // A bullet that wraps onto the next line.
            if let Some(last) = r.groups.last_mut().and_then(|g| g.items.last_mut()) {
                last.push(' ');
                last.push_str(l.trim());
            }
        }
    }
    for r in &mut out {
        r.groups.retain(|g| !g.items.is_empty());
    }
    out
}

/// `1.2.3` (or `v1.2.3`) as numbers; None for anything else, pre-releases included.
pub fn version_key(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = v.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u64>().ok());
    let key = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(key)
}

/// Whether version `a` is newer than `b`.
pub fn newer(a: &str, b: &str) -> bool {
    matches!((version_key(a), version_key(b)), (Some(x), Some(y)) if x > y)
}

/// The releases newer than `after`, up to and including `upto`, newest first.
pub fn between(all: &[Release], after: &str, upto: &str) -> Vec<Release> {
    all.iter().filter(|r| newer(&r.version, after) && !newer(&r.version, upto)).cloned().collect()
}

/// The notes for the "What's new" popup on this launch. `last_seen` is the
/// version that last showed them; None means either a fresh install (the
/// welcome tour shows instead) or an upgrade from before the popup existed.
pub fn whats_new(all: &[Release], last_seen: Option<&str>, tour_done: bool) -> Vec<Release> {
    match last_seen {
        Some(v) => between(all, v, CURRENT),
        // Upgraded from before the popup: this version's notes, if it has any.
        None if tour_done => all.iter().filter(|r| r.version == CURRENT).cloned().collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Changelog\n\nIntro text.\n\n## Unreleased\n\n### New\n- Not out yet\n\n## 1.2.0 - 2027-01-10\n\n### New\n- **Bold** thing\n- A long line that\n  wraps\n### Fixed\n- A bug\n\n## [v1.1.0] - 2026-12-20\n\n- Loose bullet\n\n## 1.0.0 - 2026-12-19\n\n### New\n";

    #[test]
    fn parses_versions_groups_and_bullets() {
        let all = parse(SAMPLE);
        assert_eq!(all.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(), ["1.2.0", "1.1.0", "1.0.0"]);
        assert_eq!(all[0].date, "2027-01-10");
        assert_eq!(all[0].groups[0].title, "New");
        assert_eq!(all[0].groups[0].items, ["**Bold** thing", "A long line that wraps"]);
        assert_eq!(all[0].groups[1].items, ["A bug"]);
        assert_eq!(all[1].groups[0].title, "");
        assert!(all[2].groups.is_empty(), "empty groups are dropped");
    }

    #[test]
    fn compares_versions() {
        assert!(newer("1.10.0", "1.9.9"));
        assert!(newer("v2.0.0", "1.99.99"));
        assert!(!newer("1.0.0", "1.0.0"));
        assert!(!newer("1.2.0-beta", "1.0.0"), "pre-releases are ignored");
        assert_eq!(version_key("1.2"), None);
    }

    #[test]
    fn picks_whats_new() {
        let all = parse(SAMPLE);
        let v = |r: Vec<Release>| r.into_iter().map(|r| r.version).collect::<Vec<_>>();
        assert_eq!(v(between(&all, "1.0.0", "1.2.0")), ["1.2.0", "1.1.0"]);
        assert_eq!(v(between(&all, "1.1.0", "1.1.0")), Vec::<String>::new());
        assert!(whats_new(&all, None, false).is_empty(), "a fresh install gets the tour instead");
    }

    #[test]
    fn the_real_changelog_parses() {
        let all = parse(CHANGELOG);
        assert!(!all.is_empty());
        for r in &all {
            assert!(version_key(&r.version).is_some());
            assert!(!r.date.is_empty(), "{} has no date", r.version);
        }
        for w in all.windows(2) {
            assert!(newer(&w[0].version, &w[1].version), "{} should come before {}", w[0].version, w[1].version);
        }
    }
}
