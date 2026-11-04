//! `bugs docs check`: find references between docs and items that no longer
//! hold, and rewrite the ones that can be fixed mechanically.

use std::fs;
use std::path::Path;

use crate::docs::{self, code_spans, hash_tokens, Doc, ItemIndex, Ref};
use crate::model::State;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warning,
}

pub struct Problem {
    pub level: Level,
    /// `docs/a.md:12` or `#k7q2`.
    pub place: String,
    pub message: String,
}

/// A mechanical rewrite: replace bytes `start..end` of line `line` of doc
/// `doc` with `with`.
pub struct Fix {
    pub doc: usize,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub with: String,
}

/// Headings under which a closed item is probably out of date.
const OPEN_HEADINGS: [&str; 8] = [
    "open question",
    "future",
    "todo",
    "to do",
    "next step",
    "unresolved",
    "known issue",
    "follow",
];

pub fn check(root: &Path, docs: &[Doc], idx: &ItemIndex, dirs: &[String]) -> (Vec<Problem>, Vec<Fix>) {
    let mut problems = Vec::new();
    let mut fixes = Vec::new();

    for (d, doc) in docs.iter().enumerate() {
        for (n, line) in doc.lines.iter().enumerate() {
            if doc.literal[n] {
                continue;
            }
            let place = format!("{}:{}", doc.rel, n + 1);
            for tok in hash_tokens(line) {
                match idx.classify(&tok.token) {
                    None => {}
                    Some(Ref::Item(item)) => {
                        if item.state == State::Closed {
                            if let Some(heading) = open_heading(doc, doc.section_at(n)) {
                                problems.push(Problem {
                                    level: Level::Warning,
                                    place: place.clone(),
                                    message: format!(
                                        "#{} is closed ({}) but listed under '{heading}': {}",
                                        tok.token,
                                        item.resolution.map(|r| r.to_string()).unwrap_or_else(|| "closed".into()),
                                        item.title
                                    ),
                                });
                            }
                        }
                    }
                    Some(Ref::Legacy(item)) => {
                        let short = idx.short(item);
                        problems.push(Problem {
                            level: Level::Error,
                            place: place.clone(),
                            message: format!("#{} is an old item number; the item is #{short} now: {}", tok.token, item.title),
                        });
                        fixes.push(Fix { doc: d, line: n, start: tok.start, end: tok.end, with: format!("#{short}") });
                    }
                    Some(Ref::Ambiguous(hits)) => {
                        let mut message = format!("#{} matches more than one item:", tok.token);
                        for h in hits {
                            message.push_str(&format!(" #{} ({})", idx.short(h), h.title));
                        }
                        problems.push(Problem { level: Level::Error, place: place.clone(), message });
                    }
                    Some(Ref::Dangling) => problems.push(Problem {
                        level: Level::Warning,
                        place: place.clone(),
                        message: format!("#{} looks like an item id but names no item", tok.token),
                    }),
                }
            }
            check_links(root, docs, doc, line, &place, &mut problems);
        }
    }

    for item in idx.items {
        let place = format!("#{}", idx.short(item));
        for link in &item.docs {
            if let Err(e) = target_ok(root, docs, &link.path, link.section.as_deref(), false) {
                problems.push(Problem {
                    level: Level::Error,
                    place: place.clone(),
                    message: format!("links {link}: {e}"),
                });
            }
        }
        let mut seen = Vec::new();
        for text in docs::item_texts(item) {
            for m in docs::mentions(text, dirs) {
                if seen.contains(&m) {
                    continue;
                }
                if let Err(e) = target_ok(root, docs, &m.path, m.anchor.as_deref(), false) {
                    let shown = match &m.anchor {
                        Some(a) => format!("{}#{a}", m.path),
                        None => m.path.clone(),
                    };
                    problems.push(Problem {
                        level: Level::Warning,
                        place: place.clone(),
                        message: format!("mentions {shown}: {e}"),
                    });
                }
                seen.push(m);
            }
        }
    }

    problems.sort_by_key(|p| p.level);
    (problems, fixes)
}

/// The heading (this section's or an ancestor's) that marks the section as a
/// list of things still to do, if any.
fn open_heading(doc: &Doc, section: usize) -> Option<&str> {
    let mut cur = Some(section);
    while let Some(c) = cur {
        let s = &doc.sections[c];
        let lower = s.heading.to_lowercase();
        if s.level > 0 && OPEN_HEADINGS.iter().any(|h| lower.contains(h)) {
            return Some(&s.heading);
        }
        cur = s.parent;
    }
    None
}

/// Whether `path` (relative to the project root) exists and, if `anchor` is
/// given, has that section. `exact` demands the anchor itself, as a browser
/// does; otherwise a unique prefix will do, as `bugs` accepts.
fn target_ok(root: &Path, docs: &[Doc], path: &str, anchor: Option<&str>, exact: bool) -> Result<(), String> {
    let file = root.join(path);
    if !file.exists() {
        return Err("no such file".into());
    }
    let Some(anchor) = anchor else { return Ok(()) };
    if !is_markdown(path) {
        return Ok(());
    }
    let owned;
    let doc = match docs.iter().find(|d| d.rel == path) {
        Some(d) => d,
        None => {
            owned = Doc::read(path.to_string(), file)?;
            &owned
        }
    };
    section_ok(doc, anchor, exact)
}

fn section_ok(doc: &Doc, anchor: &str, exact: bool) -> Result<(), String> {
    if exact {
        let want = anchor.to_lowercase();
        return if doc.sections.iter().any(|s| s.level > 0 && s.anchor == want) {
            Ok(())
        } else {
            Err(format!("no section #{anchor}"))
        };
    }
    doc.find_section(anchor).map(|_| ()).map_err(|e| e.lines().next().unwrap_or_default().to_string())
}

fn is_markdown(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

/// Relative markdown links in a line, `[text](target)`, must point at files
/// that exist and at sections those files have.
fn check_links(root: &Path, docs: &[Doc], doc: &Doc, line: &str, place: &str, problems: &mut Vec<Problem>) {
    let spans = code_spans(line);
    for (at, _) in line.match_indices("](") {
        if spans.iter().any(|&(a, b)| a <= at && at < b) {
            continue;
        }
        let rest = &line[at + 2..];
        let Some(close) = rest.find(')') else { continue };
        let target = rest[..close].split_whitespace().next().unwrap_or("");
        let target = target.trim_start_matches('<').trim_end_matches('>');
        if target.is_empty() || target.contains("://") || target.starts_with("mailto:") {
            continue;
        }
        let (file, anchor) = match target.split_once('#') {
            Some((f, a)) => (f, Some(a)),
            None => (target, None),
        };
        let file = file.replace("%20", " ");
        let result = if file.is_empty() {
            match anchor {
                Some(a) => section_ok(doc, a, true),
                None => Ok(()),
            }
        } else {
            let base = if let Some(abs) = file.strip_prefix('/') {
                root.join(abs)
            } else {
                doc.path.parent().unwrap_or(root).join(&file)
            };
            match docs::relative(root, &base) {
                Some(rel) => target_ok(root, docs, &rel, anchor, true),
                None if base.exists() => Ok(()),
                None => Err("no such file".into()),
            }
        };
        if let Err(e) = result {
            // A missing file breaks the link; a missing anchor only lands the
            // reader at the top of the right page.
            let level = if e == "no such file" { Level::Error } else { Level::Warning };
            problems.push(Problem {
                level,
                place: place.to_string(),
                message: format!("link to {target}: {e}"),
            });
        }
    }
}

/// Apply `fixes`, rewriting each affected doc in place. Edits are made on the
/// file as it is on disk, so line endings and everything not being fixed are
/// left exactly as they were. Returns how many references were rewritten.
pub fn apply(docs: &[Doc], fixes: &[Fix]) -> Result<usize, String> {
    let mut by_doc: Vec<usize> = fixes.iter().map(|f| f.doc).collect();
    by_doc.sort();
    by_doc.dedup();
    let mut count = 0;
    for d in by_doc {
        let doc = &docs[d];
        let mut text = fs::read_to_string(&doc.path)
            .map_err(|e| format!("could not read {}: {e}", doc.rel))?;
        let starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let mut mine: Vec<&Fix> = fixes.iter().filter(|f| f.doc == d).collect();
        mine.sort_by_key(|f| (f.line, f.start));
        for f in mine.into_iter().rev() {
            let base = starts[f.line];
            text.replace_range(base + f.start..base + f.end, &f.with);
            count += 1;
        }
        fs::write(&doc.path, text).map_err(|e| format!("could not write {}: {e}", doc.rel))?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DocLink, Item, Kind, Resolution};
    use std::path::PathBuf;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bugcat-check-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(dir.join("docs")).unwrap();
        dir
    }

    fn items() -> Vec<Item> {
        let mut a = Item::new(Kind::Bug, "alpha".into(), String::new());
        a.id = "hn41c9fhw4tam1x8v0bd3r6pzm".parse().unwrap();
        a.legacy_id = Some(52);
        let mut b = Item::new(Kind::Todo, "beta".into(), String::new());
        b.id = "2ve50000000000000000000000".parse().unwrap();
        b.state = State::Closed;
        b.resolution = Some(Resolution::Done);
        vec![a, b]
    }

    #[test]
    fn reports_and_fixes() {
        let root = temp("all");
        fs::write(root.join("docs/other.md"), "# Other\n## Real\n").unwrap();
        fs::write(
            root.join("docs/a.md"),
            "# A\r\nSee #52 and #hn41, then #52 again.\r\n\
             [ok](other.md#real) [bad anchor](other.md#nope) [gone](missing.md) [web](https://x.y/#z) [self](#a)\r\n\
             ## Open questions\r\n- #2ve5 still?\r\n- #zz99\r\n",
        )
        .unwrap();
        let mut items = items();
        items[0].docs.push(DocLink { path: "docs/other.md".into(), section: Some("gone".into()) });
        items[1].description = "see docs/missing.md and docs/other.md#real".into();
        let idx = ItemIndex::new(&items);
        let dirs = vec!["docs".to_string()];
        let docs = docs::load(&root, &dirs);

        let (problems, fixes) = check(&root, &docs, &idx, &dirs);
        let lines: Vec<String> = problems
            .iter()
            .map(|p| format!("{:?} {} {}", p.level, p.place, p.message))
            .collect();
        let has = |needle: &str| lines.iter().any(|l| l.contains(needle));
        assert!(has("Error docs/a.md:2 #52 is an old item number; the item is #hn41"), "{lines:#?}");
        assert!(has("Error docs/a.md:3 link to missing.md: no such file"), "{lines:#?}");
        assert!(has("Warning docs/a.md:3 link to other.md#nope: no section #nope"), "{lines:#?}");
        assert!(has("Warning docs/a.md:5 #2ve5 is closed (done) but listed under 'Open questions'"), "{lines:#?}");
        assert!(has("Warning docs/a.md:6 #zz99 looks like an item id"), "{lines:#?}");
        assert!(has("Error #hn41 links docs/other.md#gone"), "{lines:#?}");
        assert!(has("Warning #2ve5 mentions docs/missing.md: no such file"), "{lines:#?}");
        assert!(!has("other.md#real") && !has("https") && !has("[self]"), "{lines:#?}");
        assert_eq!(problems.iter().filter(|p| p.level == Level::Error).count(), 4, "{lines:#?}");

        assert_eq!(apply(&docs, &fixes).unwrap(), 2);
        let after = fs::read_to_string(root.join("docs/a.md")).unwrap();
        assert!(after.starts_with("# A\r\nSee #hn41 and #hn41, then #hn41 again.\r\n"), "{after:?}");
        assert!(after.ends_with("- #zz99\r\n"), "line endings kept");

        let docs = docs::load(&root, &dirs);
        let (_, fixes) = check(&root, &docs, &idx, &dirs);
        assert!(fixes.is_empty(), "fixing is idempotent");
        fs::remove_dir_all(&root).ok();
    }
}
