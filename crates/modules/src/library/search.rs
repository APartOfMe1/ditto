//! Typo-tolerant clip search and sentence matching.
//!
//! Everything runs in memory: even tens of thousands of short titles score
//! in a few milliseconds, which is fast enough to search on every keystroke.

/// Lowercases, keeps letters, digits and apostrophes, and collapses spaces.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = true;
    for ch in s.chars() {
        let c = if ch == '’' { '\'' } else { ch };
        if c.is_alphanumeric() || c == '\'' {
            out.extend(c.to_lowercase());
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

pub fn words(s: &str) -> Vec<String> {
    normalize(s).split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Edit distance with adjacent swaps (Damerau / optimal string alignment),
/// giving up early once it exceeds `max`.
pub fn edit_distance(a: &str, b: &str, max: usize) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let w = b.len() + 1;
    let mut d = vec![0usize; (a.len() + 1) * w];
    for (j, v) in d.iter_mut().enumerate().take(w) {
        *v = j;
    }
    for i in 1..=a.len() {
        d[i * w] = i;
        let mut row_min = usize::MAX;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (d[(i - 1) * w + j] + 1).min(d[i * w + j - 1] + 1).min(d[(i - 1) * w + j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[(i - 2) * w + j - 2] + 1);
            }
            d[i * w + j] = v;
            row_min = row_min.min(v);
        }
        if row_min > max {
            return max + 1;
        }
    }
    d[a.len() * w + b.len()]
}

/// The searchable text of one clip, prepared once.
#[derive(Clone, Debug, Default)]
pub struct Doc {
    pub title: String,
    pub title_words: Vec<String>,
    /// Transcript, tags, trigger phrase and delivery: matched with less weight.
    pub extra_words: Vec<String>,
}

impl Doc {
    pub fn new(title: &str, extra: &[&str]) -> Self {
        let title = normalize(title);
        let title_words = title.split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect();
        let mut extra_words = Vec::new();
        for e in extra {
            extra_words.extend(words(e));
        }
        Self { title, title_words, extra_words }
    }
}

fn allowed_typos(len: usize) -> usize {
    match len {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    }
}

/// How well one query word matches one document word (0 = not at all).
fn word_score(q: &str, w: &str, last: bool) -> u32 {
    if q == w {
        return 100;
    }
    // The word being typed matches by prefix.
    if last && w.starts_with(q) {
        return 70;
    }
    if q.len() >= 3 && w.starts_with(q) {
        return 55;
    }
    let max = allowed_typos(q.chars().count());
    if max > 0 {
        let d = edit_distance(q, w, max);
        if d <= max {
            return 45 - 10 * d as u32;
        }
        // A typo in the part typed so far.
        if last && w.chars().count() > q.chars().count() {
            let head: String = w.chars().take(q.chars().count()).collect();
            if edit_distance(q, &head, 1) <= 1 {
                return 30;
            }
        }
    }
    0
}

/// Scores a document against a query; None if any query word finds nothing.
pub fn score(query_words: &[String], query_norm: &str, doc: &Doc) -> Option<u32> {
    if query_words.is_empty() {
        return Some(0);
    }
    let mut total = 0u32;
    for (i, q) in query_words.iter().enumerate() {
        let last = i + 1 == query_words.len();
        let best_title = doc.title_words.iter().map(|w| word_score(q, w, last)).max().unwrap_or(0);
        let best_extra = doc.extra_words.iter().map(|w| word_score(q, w, last) / 2).max().unwrap_or(0);
        let best = best_title.max(best_extra);
        if best == 0 {
            return None;
        }
        total += best;
    }
    if doc.title == query_norm {
        total += 1000;
    } else if doc.title.starts_with(query_norm) {
        total += 300;
    }
    // Prefer titles that are no longer than what was asked for, so that
    // "no" ranks the clip "No" above "No way".
    let extra = doc.title_words.len().saturating_sub(query_words.len()) as u32;
    Some(total.saturating_sub(extra * 15))
}

/// One step of a sentence: the words it covers and the clip chosen, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub text: String,
    pub clip: Option<usize>,
}

/// Splits `sentence` into the longest runs of words that match a clip title
/// exactly. `lookup` returns the best clip for a normalized phrase.
pub fn match_sentence(sentence: &str, max_words: usize, lookup: impl Fn(&str) -> Option<usize>) -> Vec<Piece> {
    let ws = words(sentence);
    let mut out = Vec::new();
    let mut i = 0;
    while i < ws.len() {
        let mut found = None;
        let longest = max_words.min(ws.len() - i);
        for n in (1..=longest).rev() {
            let phrase = ws[i..i + n].join(" ");
            if let Some(c) = lookup(&phrase) {
                found = Some((n, phrase, c));
                break;
            }
        }
        match found {
            Some((n, text, c)) => {
                out.push(Piece { text, clip: Some(c) });
                i += n;
            }
            None => {
                out.push(Piece { text: ws[i].clone(), clip: None });
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank(q: &str, titles: &[&str]) -> Vec<String> {
        let qw = words(q);
        let qn = normalize(q);
        let mut v: Vec<(u32, &str)> = titles.iter().filter_map(|t| score(&qw, &qn, &Doc::new(t, &[])).map(|s| (s, *t))).collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v.into_iter().map(|(_, t)| t.to_string()).collect()
    }

    #[test]
    fn normalizes_punctuation_and_case() {
        assert_eq!(normalize("  Hello,   World!! "), "hello world");
        assert_eq!(normalize("Don’t STOP"), "don't stop");
    }

    #[test]
    fn edit_distance_handles_swaps() {
        assert_eq!(edit_distance("hello", "hello", 2), 0);
        assert_eq!(edit_distance("hlelo", "hello", 2), 1);
        assert_eq!(edit_distance("helo", "hello", 2), 1);
        assert!(edit_distance("cat", "elephant", 2) > 2);
    }

    #[test]
    fn exact_short_title_wins() {
        let r = rank("no", &["No way", "Not", "No", "Nice shot"]);
        assert_eq!(r[0], "No");
        assert!(r.contains(&"No way".to_string()));
    }

    #[test]
    fn tolerates_typos_and_prefixes() {
        assert_eq!(rank("helo", &["Hello", "Yellow submarine", "Help"])[0], "Hello");
        assert_eq!(rank("absol", &["Absolutely not", "Also"])[0], "Absolutely not");
        assert_eq!(rank("behnid you", &["Behind you", "Be right back"]), vec!["Behind you"]);
    }

    #[test]
    fn every_query_word_must_match() {
        assert!(rank("nice banana", &["Nice shot"]).is_empty());
    }

    #[test]
    fn tags_and_transcripts_match_with_less_weight() {
        let qw = words("greeting");
        let a = score(&qw, "greeting", &Doc::new("Hello", &["greeting"])).unwrap();
        let b = score(&qw, "greeting", &Doc::new("Greeting", &[])).unwrap();
        assert!(a > 0 && b > a);
    }

    #[test]
    fn sentence_prefers_longest_phrases() {
        let titles = ["i", "am", "i am", "not", "going to", "do", "that"];
        let lookup = |p: &str| titles.iter().position(|t| *t == p);
        let pieces = match_sentence("I am not going to do that today!", 6, lookup);
        let texts: Vec<_> = pieces.iter().map(|p| (p.text.as_str(), p.clip.is_some())).collect();
        assert_eq!(texts, vec![("i am", true), ("not", true), ("going to", true), ("do", true), ("that", true), ("today", false)]);
    }
}
