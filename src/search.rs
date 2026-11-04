//! `bugs search`: one search over items and docs.
//!
//! The unit of a result is an item (title, description, thread) or a doc
//! section (heading and its own text), not a line: every term has to appear
//! somewhere in the unit, and the result names something you can pass straight
//! to `bugs show` or `bugs docs show`. Matching is plain substring, smart-case
//! like ripgrep's: case-insensitive unless a term has an uppercase letter.

use crate::docs::Doc;
use crate::model::{Item, State};

pub struct Query {
    terms: Vec<String>,
    case_sensitive: bool,
}

/// One matching line inside a result.
pub struct Hit {
    /// Where the line is: `title`, `description`, `note 2026-10-29`, or for a
    /// doc the 1-based line number.
    pub label: String,
    pub line: Option<usize>,
    pub snippet: String,
}

pub struct ItemResult<'a> {
    pub item: &'a Item,
    pub score: usize,
    pub hits: Vec<Hit>,
}

pub struct DocResult<'a> {
    pub doc: &'a Doc,
    pub section: usize,
    pub score: usize,
    pub hits: Vec<Hit>,
}

/// Width of a snippet, in characters.
const SNIPPET: usize = 140;
/// Characters kept before the match when a line has to be cut.
const LEAD: usize = 40;

impl Query {
    pub fn new(terms: &[String]) -> Result<Query, String> {
        let terms: Vec<String> = terms.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        if terms.is_empty() {
            return Err("nothing to search for".to_string());
        }
        let case_sensitive = terms.iter().any(|t| t.chars().any(char::is_uppercase));
        let terms = if case_sensitive {
            terms
        } else {
            terms.into_iter().map(|t| t.to_lowercase()).collect()
        };
        Ok(Query { terms, case_sensitive })
    }

    /// Lowercase ASCII only, so byte offsets in the folded text are offsets
    /// in the original too.
    fn fold<'s>(&self, s: &'s str) -> std::borrow::Cow<'s, str> {
        if self.case_sensitive {
            s.into()
        } else {
            s.to_ascii_lowercase().into()
        }
    }

    /// Byte offset of the first term found in `s`.
    fn first_match(&self, s: &str) -> Option<usize> {
        let folded = self.fold(s);
        self.terms.iter().filter_map(|t| folded.find(t.as_str())).min()
    }

    fn all_in(&self, texts: &[&str]) -> bool {
        let folded: Vec<_> = texts.iter().map(|t| self.fold(t)).collect();
        self.terms.iter().all(|t| folded.iter().any(|f| f.contains(t.as_str())))
    }

    fn terms_in(&self, s: &str) -> usize {
        let folded = self.fold(s);
        self.terms.iter().filter(|t| folded.contains(t.as_str())).count()
    }
}

/// The part of `line` around byte offset `at`, cut to [`SNIPPET`] characters.
fn snippet(line: &str, at: usize) -> String {
    let trimmed = line.trim_start();
    let at = at.saturating_sub(line.len() - trimmed.len());
    let line = trimmed.trim_end();
    let chars_before = line[..at.min(line.len())].chars().count();
    let skip = chars_before.saturating_sub(LEAD);
    let total = line.chars().count();
    let mut out = String::new();
    if skip > 0 {
        out.push('\u{2026}');
    }
    out.extend(line.chars().skip(skip).take(SNIPPET));
    if skip + SNIPPET < total {
        out.push('\u{2026}');
    }
    out
}

pub fn items<'a>(items: &'a [Item], q: &Query) -> Vec<ItemResult<'a>> {
    let mut out = Vec::new();
    for item in items {
        let mut texts = vec![item.title.as_str(), item.description.as_str()];
        texts.extend(item.notes.iter().map(|n| n.body.as_str()));
        if !q.all_in(&texts) {
            continue;
        }
        let mut hits = Vec::new();
        let title_terms = q.terms_in(&item.title);
        if let Some(at) = q.first_match(&item.title) {
            hits.push(Hit { label: "title".into(), line: None, snippet: snippet(&item.title, at) });
        }
        for line in item.description.lines() {
            if let Some(at) = q.first_match(line) {
                hits.push(Hit { label: "description".into(), line: None, snippet: snippet(line, at) });
            }
        }
        for note in &item.notes {
            for line in note.body.lines() {
                if let Some(at) = q.first_match(line) {
                    let label = format!("note {}", note.timestamp.format("%Y-%m-%d"));
                    hits.push(Hit { label, line: None, snippet: snippet(line, at) });
                }
            }
        }
        let score = title_terms * 10 + hits.len().min(10);
        out.push(ItemResult { item, score, hits });
    }
    out.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then((a.item.state == State::Closed).cmp(&(b.item.state == State::Closed)))
            .then(b.item.updated_at.cmp(&a.item.updated_at))
    });
    out
}

pub fn docs<'a>(docs: &'a [Doc], q: &Query) -> Vec<DocResult<'a>> {
    let mut out = Vec::new();
    for doc in docs {
        for (s, section) in doc.sections.iter().enumerate() {
            let lines = &doc.lines[section.line..section.end];
            let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
            if texts.is_empty() || !q.all_in(&texts) {
                continue;
            }
            let mut hits = Vec::new();
            for (k, line) in lines.iter().enumerate() {
                if let Some(at) = q.first_match(line) {
                    let n = section.line + k + 1;
                    hits.push(Hit { label: n.to_string(), line: Some(n), snippet: snippet(line, at) });
                }
            }
            let score = q.terms_in(&section.heading) * 10 + hits.len().min(10);
            out.push(DocResult { doc, section: s, score, hits });
        }
    }
    out.sort_by(|a, b| b.score.cmp(&a.score).then(a.doc.rel.cmp(&b.doc.rel)).then(a.section.cmp(&b.section)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Kind, Note};
    use std::path::PathBuf;

    fn terms(t: &[&str]) -> Query {
        Query::new(&t.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn smart_case() {
        assert!(terms(&["addcomponent"]).all_in(&["GameObject.AddComponent"]));
        assert!(!terms(&["addComponent"]).all_in(&["GameObject.AddComponent"]));
        assert!(Query::new(&["  ".to_string()]).is_err());
    }

    #[test]
    fn every_term_somewhere_in_the_unit() {
        let mut a = Item::new(Kind::Bug, "NRE in BuildingCellVisualizer".into(), String::new());
        a.notes.push(Note { timestamp: chrono::Utc::now(), author: String::new(), body: "AddComponent fills them now".into() });
        let b = Item::new(Kind::Bug, "AddComponent order".into(), String::new());
        let items = vec![a, b];
        let found = super::items(&items, &terms(&["addcomponent", "nre"]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].hits.iter().map(|h| h.label.as_str()).collect::<Vec<_>>()[0], "title");
        assert!(found[0].hits[1].label.starts_with("note "));
        // Title matches rank above body matches.
        let found = super::items(&items, &terms(&["addcomponent"]));
        assert_eq!(found[0].item.title, "AddComponent order");
    }

    #[test]
    fn doc_sections_are_the_unit() {
        let doc = Doc::parse(
            "docs/n.md".into(),
            PathBuf::from("docs/n.md"),
            "# Netplay\nintro\n## Rollback\nrollback saves state\n## Lobby\nrollback is not here\nnor state\n",
        );
        let docs = vec![doc];
        let found = super::docs(&docs, &terms(&["rollback", "state"]));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].doc.sections[found[0].section].anchor, "rollback", "heading match first");
        assert_eq!(found[0].hits.iter().map(|h| h.line.unwrap()).collect::<Vec<_>>(), [3, 4]);
    }

    #[test]
    fn snippets_center_on_the_match() {
        let long = format!("{}needle{}", "a".repeat(100), "b".repeat(200));
        let s = snippet(&long, 100);
        assert!(s.starts_with('\u{2026}') && s.ends_with('\u{2026}'));
        assert!(s.contains("needle"));
        assert_eq!(snippet("   short line  ", 3), "short line");
    }
}
