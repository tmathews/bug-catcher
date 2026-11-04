//! Project docs: the markdown files in a project's docs directory.
//!
//! Docs are not stored by the tracker. They stay plain files in the
//! repository — readable on a forge, linked from READMEs, quoted in error
//! messages — and this module only *reads* them, so items and docs can point at
//! each other in ways a tool can follow and check:
//!
//! * a doc **cites** an item by writing its id, `#k7q2`, anywhere in its text;
//! * an item **links** a doc with `bugs link <id> docs/netplay.md#rollback`,
//!   stored on the item as a [`DocLink`];
//! * an item **mentions** a doc by writing its path in a description or note.
//!
//! Sections are addressed by the anchor a forge gives their heading
//! ([`slugify`]), so `docs/netplay.md#rollback` means the same thing here as in
//! a browser.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::id::{self, ItemId};
use crate::model::{DocLink, Item};

/// The doc directory a project gets unless its config names others.
pub const DEFAULT_DIR: &str = "docs";

/// File extensions read as docs. Plain `.txt` is included because notes kept
/// as text files (with `#` headings or none) are still docs.
const EXTENSIONS: [&str; 3] = ["md", "markdown", "txt"];

/// One parsed doc.
pub struct Doc {
    /// Path relative to the project root, with forward slashes:
    /// `docs/netplay.md`. What items and output use to name the doc.
    pub rel: String,
    /// Where the file is on disk.
    pub path: PathBuf,
    pub title: String,
    /// Front matter (`key: value` lines between `---` fences at the top).
    pub meta: BTreeMap<String, String>,
    pub lines: Vec<String>,
    /// Lines that aren't prose: front matter and fenced code. Headings and item
    /// references are never read from these.
    pub literal: Vec<bool>,
    /// In document order. Index 0 is always the preamble (level 0): whatever
    /// comes before the first heading, possibly nothing.
    pub sections: Vec<Section>,
}

pub struct Section {
    /// 1–6 for `#`–`######`; 0 for the preamble.
    pub level: usize,
    pub heading: String,
    /// The forge-style anchor (`rollback`, `step-5-progress`), unique within
    /// the doc; empty for the preamble.
    pub anchor: String,
    /// Line index of the heading (0-based).
    pub line: usize,
    /// End of the section's own text (exclusive): the next heading of any
    /// level. See [`Doc::span`] for the section including its subsections.
    pub end: usize,
    pub parent: Option<usize>,
}

impl Doc {
    /// Read and parse the doc at `path`, named `rel`.
    pub fn read(rel: String, path: PathBuf) -> Result<Doc, String> {
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?;
        Ok(Doc::parse(rel, path, &text))
    }

    pub fn parse(rel: String, path: PathBuf, text: &str) -> Doc {
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let (meta, body_start) = front_matter(&lines);
        let mut literal = vec![false; lines.len()];
        for flag in literal.iter_mut().take(body_start) {
            *flag = true;
        }
        let mut sections = vec![Section {
            level: 0,
            heading: String::new(),
            anchor: String::new(),
            line: body_start,
            end: lines.len(),
            parent: None,
        }];
        let mut used: HashMap<String, usize> = HashMap::new();
        let mut open: Vec<usize> = Vec::new();
        let mut fence: Option<(char, usize)> = None;

        for i in body_start..lines.len() {
            let line = &lines[i];
            if let Some((c, n)) = fence {
                literal[i] = true;
                if closes_fence(line, c, n) {
                    fence = None;
                }
                continue;
            }
            if let Some(f) = opens_fence(line) {
                fence = Some(f);
                literal[i] = true;
                continue;
            }
            let Some((level, heading)) = parse_heading(line) else {
                continue;
            };
            if let Some(last) = sections.last_mut() {
                last.end = i;
            }
            while open.last().is_some_and(|&s| sections[s].level >= level) {
                open.pop();
            }
            // Forge rule for repeated headings: foo, foo-1, foo-2...
            let base = slugify(&heading);
            let anchor = match used.get_mut(&base) {
                Some(n) => {
                    *n += 1;
                    format!("{base}-{n}")
                }
                None => {
                    used.insert(base.clone(), 0);
                    base
                }
            };
            sections.push(Section {
                level,
                heading,
                anchor,
                line: i,
                end: lines.len(),
                parent: open.last().copied(),
            });
            open.push(sections.len() - 1);
        }

        let title = meta
            .get("title")
            .cloned()
            .or_else(|| sections.iter().find(|s| s.level == 1).map(|s| s.heading.clone()))
            .or_else(|| sections.get(1).map(|s| s.heading.clone()))
            .unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| rel.clone())
            });

        Doc { rel, path, title, meta, lines, literal, sections }
    }

    /// The section holding line `line`.
    pub fn section_at(&self, line: usize) -> usize {
        self.sections
            .iter()
            .rposition(|s| s.line <= line)
            .unwrap_or(0)
    }

    /// Lines of section `i` including its subsections: up to the next heading
    /// at the same level or above.
    pub fn span(&self, i: usize) -> (usize, usize) {
        let s = &self.sections[i];
        if s.level == 0 {
            return (s.line, s.end);
        }
        let end = self.sections[i + 1..]
            .iter()
            .find(|t| t.level <= s.level)
            .map(|t| t.line)
            .unwrap_or(self.lines.len());
        (s.line, end)
    }

    /// Headings from the top of the doc down to section `i`. A top heading
    /// that is just the doc's title is left out (unless it is section `i`):
    /// every section is under it, so it says nothing.
    pub fn breadcrumb(&self, i: usize) -> Vec<&str> {
        let mut out = Vec::new();
        let mut cur = Some(i);
        while let Some(c) = cur {
            let s = &self.sections[c];
            let is_title = s.level == 1 && s.parent.is_none() && s.heading == self.title;
            if s.level > 0 && (c == i || !is_title) {
                out.push(s.heading.as_str());
            }
            cur = s.parent;
        }
        out.reverse();
        out
    }

    /// The section a user means by `fragment`: its anchor, a unique prefix of
    /// its anchor, or its heading text (which slugifies to the anchor).
    pub fn find_section(&self, fragment: &str) -> Result<usize, String> {
        let want = slugify(fragment);
        if want.is_empty() {
            return Err(format!("empty section name for {}", self.rel));
        }
        let headed = || self.sections.iter().enumerate().filter(|(_, s)| s.level > 0);
        if let Some((i, _)) = headed().find(|(_, s)| s.anchor == want) {
            return Ok(i);
        }
        let hits: Vec<usize> = headed()
            .filter(|(_, s)| s.anchor.starts_with(&want))
            .map(|(i, _)| i)
            .collect();
        match hits.as_slice() {
            [one] => Ok(*one),
            [] => Err(format!(
                "{} has no section '{want}'. Its sections:{}",
                self.rel,
                self.anchor_list(headed().map(|(i, _)| i))
            )),
            many => Err(format!(
                "'{want}' matches more than one section of {}; use more of the anchor:{}",
                self.rel,
                self.anchor_list(many.iter().copied())
            )),
        }
    }

    fn anchor_list(&self, which: impl Iterator<Item = usize>) -> String {
        let mut out = String::new();
        for i in which {
            let s = &self.sections[i];
            out.push_str(&format!(
                "\n  {}#{}  {}",
                "  ".repeat(s.level.saturating_sub(1)),
                s.anchor,
                s.heading
            ));
        }
        out
    }

    pub fn status(&self) -> Option<&str> {
        self.meta.get("status").map(String::as_str)
    }
}

/// Front matter: `key: value` lines between a `---` on the first line and the
/// next `---`. Returns the pairs (keys lowercased) and the first body line.
fn front_matter(lines: &[String]) -> (BTreeMap<String, String>, usize) {
    let mut meta = BTreeMap::new();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return (meta, 0);
    }
    let Some(close) = lines.iter().skip(1).take(100).position(|l| l.trim() == "---") else {
        return (meta, 0);
    };
    for line in &lines[1..=close] {
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
            meta.insert(k.trim().to_ascii_lowercase(), v.to_string());
        }
    }
    (meta, close + 2)
}

/// An ATX heading (`## Text`, up to three spaces of indent, optional closing
/// `#`s): its level and text.
fn parse_heading(line: &str) -> Option<(usize, String)> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let level = rest.bytes().take_while(|&b| b == b'#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let after = &rest[level..];
    if !(after.is_empty() || after.starts_with(' ') || after.starts_with('\t')) {
        return None;
    }
    let mut text = after.trim();
    let unclosed = text.trim_end_matches('#');
    if unclosed.len() != text.len() && (unclosed.is_empty() || unclosed.ends_with(' ')) {
        text = unclosed.trim_end();
    }
    Some((level, text.to_string()))
}

fn opens_fence(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    for c in ['`', '~'] {
        let n = t.chars().take_while(|&x| x == c).count();
        if n >= 3 {
            // A backtick fence's info string may not contain backticks; one
            // that does is inline code, not a fence.
            if c == '`' && t[n..].contains('`') {
                return None;
            }
            return Some((c, n));
        }
    }
    None
}

fn closes_fence(line: &str, c: char, n: usize) -> bool {
    let t = line.trim();
    let m = t.chars().take_while(|&x| x == c).count();
    m >= n && t[m..].trim().is_empty()
}

/// The anchor a forge gives a heading: lowercased, spaces to `-`, everything
/// but letters, digits, `-` and `_` dropped.
pub fn slugify(text: &str) -> String {
    let mut out = String::new();
    for c in text.trim().chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if c == '-' || c == '_' {
            out.push(c);
        } else if c == ' ' {
            out.push('-');
        }
    }
    out
}

/// Byte ranges of inline code spans (`` `like this` ``) in a line.
pub fn code_spans(line: &str) -> Vec<(usize, usize)> {
    let b = line.as_bytes();
    let mut spans = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'`' {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i] == b'`' {
            i += 1;
        }
        let run = i - start;
        match open {
            Some((from, n)) if n == run => {
                spans.push((from, i));
                open = None;
            }
            None => open = Some((start, run)),
            _ => {}
        }
    }
    spans
}

fn inside(spans: &[(usize, usize)], pos: usize) -> bool {
    spans.iter().any(|&(a, b)| a <= pos && pos < b)
}

/// A `#token` in prose that may name an item.
#[derive(Debug, PartialEq)]
pub struct HashToken {
    /// Byte offset of the `#`.
    pub start: usize,
    /// Byte offset just past the token.
    pub end: usize,
    pub token: String,
}

/// Every `#token` in a line that could be an item reference: `#` then letters
/// and digits, standing on its own. `SDL#16314`, `C#`, `&#39;`, `file.md#x`,
/// `## Heading` and anything in inline code don't qualify.
pub fn hash_tokens(line: &str) -> Vec<HashToken> {
    let b = line.as_bytes();
    let spans = code_spans(line);
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'#' {
            i += 1;
            continue;
        }
        let prev_ok = i == 0 || {
            let p = b[i - 1];
            p < 0x80 && !(p.is_ascii_alphanumeric() || b"/_-&#.".contains(&p))
        };
        let mut j = i + 1;
        while j < b.len() && b[j].is_ascii_alphanumeric() {
            j += 1;
        }
        let next_ok = j == b.len() || !(b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'-' || b[j] >= 0x80);
        if prev_ok && next_ok && j > i + 1 && !inside(&spans, i) {
            out.push(HashToken { start: i, end: j, token: line[i + 1..j].to_string() });
        }
        i = j.max(i + 1);
    }
    out
}

/// Items, with their ids spelled out once for prefix matching.
pub struct ItemIndex<'a> {
    pub items: &'a [Item],
    ids: Vec<String>,
    /// The length ids print at across the tracker.
    pub id_len: usize,
}

/// What a `#token` turned out to be.
pub enum Ref<'a> {
    /// An id prefix naming exactly one item.
    Item(&'a Item),
    /// An old-style number naming exactly one item; should be rewritten.
    Legacy(&'a Item),
    /// More than one item fits.
    Ambiguous(Vec<&'a Item>),
    /// Looks like an id (letters and digits) but names nothing.
    Dangling,
}

impl<'a> ItemIndex<'a> {
    pub fn new(items: &'a [Item]) -> ItemIndex<'a> {
        ItemIndex {
            items,
            ids: items.iter().map(|i| i.id.to_string()).collect(),
            id_len: id::abbrev_len(items.iter().map(|i| &i.id)),
        }
    }

    pub fn get(&self, id: &ItemId) -> Option<&'a Item> {
        self.items.iter().find(|i| &i.id == id)
    }

    pub fn short(&self, item: &Item) -> String {
        item.id.short(self.id_len)
    }

    /// Read a `#token` (without the `#`). `None` means it isn't an item
    /// reference at all — ordinary prose like `#1 priority` with no item #1,
    /// or a word.
    pub fn classify(&self, token: &str) -> Option<Ref<'a>> {
        if token.bytes().all(|b| b.is_ascii_digit()) {
            let n: u64 = token.parse().ok()?;
            let hits: Vec<&Item> = self.items.iter().filter(|i| i.legacy_id == Some(n)).collect();
            return match hits.len() {
                0 => None,
                1 => Some(Ref::Legacy(hits[0])),
                _ => Some(Ref::Ambiguous(hits)),
            };
        }
        if token.len() < id::MIN_ABBREV || token.len() > id::LEN {
            return None;
        }
        let prefix = id::normalize(token)?;
        let hits: Vec<&Item> = self
            .ids
            .iter()
            .zip(self.items)
            .filter(|(id, _)| id.starts_with(&prefix))
            .map(|(_, i)| i)
            .collect();
        match hits.len() {
            1 => Some(Ref::Item(hits[0])),
            0 => {
                let looks_like_id = token.bytes().any(|b| b.is_ascii_digit())
                    && token.bytes().any(|b| b.is_ascii_alphabetic());
                looks_like_id.then_some(Ref::Dangling)
            }
            _ => Some(Ref::Ambiguous(hits)),
        }
    }
}

/// A path to a doc written in an item's text.
#[derive(Debug, PartialEq)]
pub struct Mention {
    pub path: String,
    pub anchor: Option<String>,
}

fn is_path_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"._-/".contains(&b)
}

/// Paths under the doc directories written in `text`: `docs/netplay.md`,
/// optionally with a `#section`.
pub fn mentions(text: &str, dirs: &[String]) -> Vec<Mention> {
    let b = text.as_bytes();
    let mut out: Vec<Mention> = Vec::new();
    for dir in dirs {
        let needle = format!("{}/", dir.trim_end_matches('/'));
        for (start, _) in text.match_indices(&needle) {
            if start > 0 && (is_path_byte(b[start - 1]) || b[start - 1] == b'\\') {
                continue;
            }
            let mut end = start;
            while end < b.len() && is_path_byte(b[end]) {
                end += 1;
            }
            let path = text[start..end].trim_end_matches(['.', ',', '-']);
            let ext_ok = Path::new(path)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
            if !ext_ok {
                continue;
            }
            let after = start + path.len();
            let anchor = (b.get(after) == Some(&b'#'))
                .then(|| {
                    let s = &text[after + 1..];
                    let n = s
                        .bytes()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_')
                        .count();
                    s[..n].trim_end_matches('-').to_string()
                })
                .filter(|a| !a.is_empty());
            let m = Mention { path: path.to_string(), anchor };
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

/// Every piece of an item's own text: title, description, note bodies.
pub fn item_texts(item: &Item) -> impl Iterator<Item = &str> {
    [item.title.as_str(), item.description.as_str()]
        .into_iter()
        .chain(item.notes.iter().map(|n| n.body.as_str()))
}

/// How a doc and an item are connected.
#[derive(Debug, Clone, PartialEq)]
pub enum Via {
    /// `bugs link`: a [`DocLink`] on the item.
    Linked(Option<String>),
    /// The item's text writes the doc's path.
    Mentioned(Option<String>),
    /// The doc writes the item's id, in section `section` at line `line`.
    Cited { section: usize, line: usize },
}

pub struct Reference {
    /// Index into the docs list, or `None` for a linked or mentioned file
    /// that isn't one of the project's docs (a README, a missing file).
    pub doc: Option<usize>,
    /// The doc's path as written.
    pub path: String,
    pub item: ItemId,
    pub via: Via,
}

/// Every connection between `docs` and the indexed items.
pub fn references(docs: &[Doc], idx: &ItemIndex, dirs: &[String]) -> Vec<Reference> {
    let find = |path: &str| docs.iter().position(|d| d.rel == path);
    let mut out = Vec::new();
    for item in idx.items {
        for link in &item.docs {
            out.push(Reference {
                doc: find(&link.path),
                path: link.path.clone(),
                item: item.id,
                via: Via::Linked(link.section.clone()),
            });
        }
        let mut seen: Vec<Mention> = Vec::new();
        for text in item_texts(item) {
            for m in mentions(text, dirs) {
                if seen.contains(&m) {
                    continue;
                }
                out.push(Reference {
                    doc: find(&m.path),
                    path: m.path.clone(),
                    item: item.id,
                    via: Via::Mentioned(m.anchor.clone()),
                });
                seen.push(m);
            }
        }
    }
    for (d, doc) in docs.iter().enumerate() {
        for (n, line) in doc.lines.iter().enumerate() {
            if doc.literal[n] {
                continue;
            }
            for tok in hash_tokens(line) {
                if let Some(Ref::Item(item) | Ref::Legacy(item)) = idx.classify(&tok.token) {
                    out.push(Reference {
                        doc: Some(d),
                        path: doc.rel.clone(),
                        item: item.id,
                        via: Via::Cited { section: doc.section_at(n), line: n },
                    });
                }
            }
        }
    }
    out
}

/// Lexically clean a path: drop `.`, fold `..` into its parent. Paths aren't
/// canonicalized, so they stay comparable with ones built the same way (and
/// Windows doesn't hand back `\\?\` forms).
pub fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` relative to `root`, with forward slashes, if it lies inside it.
pub fn relative(root: &Path, path: &Path) -> Option<String> {
    let rel = clean(path).strip_prefix(clean(root)).ok()?.to_path_buf();
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

/// The project's docs, sorted by path. Unreadable files (not UTF-8, say) are
/// reported on stderr and skipped rather than failing every command.
pub fn load(root: &Path, dirs: &[String]) -> Vec<Doc> {
    let mut files = Vec::new();
    for dir in dirs {
        walk(&root.join(dir), &mut files);
    }
    files.sort();
    files.dedup();
    let mut docs = Vec::new();
    for path in files {
        let Some(rel) = relative(root, &path) else { continue };
        match Doc::read(rel, path) {
            Ok(doc) => docs.push(doc),
            Err(e) => eprintln!("note: skipping doc: {e}"),
        }
    }
    docs
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if path.is_dir() {
            walk(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        {
            out.push(path);
        }
    }
}

/// The doc a user means by `query`: its path (from the project root or the
/// current directory), its file name with or without extension, or a unique
/// prefix of its file name.
pub fn resolve<'a>(docs: &'a [Doc], root: &Path, cwd: &Path, query: &str) -> Result<&'a Doc, String> {
    let q = query.trim().replace('\\', "/");
    let q = q.trim_start_matches("./");
    if q.is_empty() {
        return Err("empty doc name".to_string());
    }
    let from_cwd = relative(root, &cwd.join(q));
    if let Some(d) = docs.iter().find(|d| d.rel == q || Some(&d.rel) == from_cwd.as_ref()) {
        return Ok(d);
    }
    let stem = |d: &Doc| {
        d.path
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let name = |d: &Doc| {
        d.path
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let lower = q.to_lowercase();
    let exact: Vec<&Doc> = docs.iter().filter(|d| stem(d) == lower || name(d) == lower).collect();
    let hits = if exact.is_empty() {
        docs.iter()
            .filter(|d| stem(d).starts_with(&lower) || d.rel.to_lowercase().starts_with(&lower))
            .collect()
    } else {
        exact
    };
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("no doc matches '{query}' (see `bugs docs`)")),
        many => {
            let mut msg = format!("'{query}' matches more than one doc:");
            for d in many {
                msg.push_str(&format!("\n  {}", d.rel));
            }
            Err(msg)
        }
    }
}

/// Check a doc link typed by a user and return it in canonical form: the path
/// relative to the project root, and the section's full anchor (so a prefix or
/// heading text typed by the user is stored the way a browser would follow
/// it). The file may be any file in the project, not only one in a doc
/// directory.
pub fn canonical_link(root: &Path, cwd: &Path, link: &DocLink) -> Result<DocLink, String> {
    let given = Path::new(&link.path);
    let path = [root.join(given), cwd.join(given)]
        .into_iter()
        .map(|p| clean(&p))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("no file {} in the project", link.path))?;
    let rel = relative(root, &path)
        .ok_or_else(|| format!("{} is outside the project", link.path))?;
    let section = match &link.section {
        None => None,
        Some(s) => {
            let doc = Doc::read(rel.clone(), path)?;
            let i = doc.find_section(s)?;
            Some(doc.sections[i].anchor.clone())
        }
    };
    Ok(DocLink { path: rel, section })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;

    fn doc(text: &str) -> Doc {
        Doc::parse("docs/t.md".into(), PathBuf::from("docs/t.md"), text)
    }

    #[test]
    fn slugs_match_the_forge() {
        assert_eq!(slugify("Overlays (feature parity, #hn41 and #2ve5)"), "overlays-feature-parity-hn41-and-2ve5");
        assert_eq!(slugify("Findings from steps 1–3"), "findings-from-steps-13");
        assert_eq!(slugify("`kit` and CMake"), "kit-and-cmake");
        assert_eq!(slugify("Moving ONI off Unity's runtime"), "moving-oni-off-unitys-runtime");
    }

    #[test]
    fn parses_sections_skipping_code_and_front_matter() {
        let d = doc("---\ntitle: The Title\nstatus: obsolete\n---\nintro\n# Top\ntext\n```sh\n# not a heading\n```\n## Sub\nmore\n## Sub\n#nospace\n### Deep ###\n# Second\n");
        assert_eq!(d.title, "The Title");
        assert_eq!(d.status(), Some("obsolete"));
        let heads: Vec<(usize, &str, &str)> = d
            .sections
            .iter()
            .skip(1)
            .map(|s| (s.level, s.heading.as_str(), s.anchor.as_str()))
            .collect();
        assert_eq!(
            heads,
            [(1, "Top", "top"), (2, "Sub", "sub"), (2, "Sub", "sub-1"), (3, "Deep", "deep"), (1, "Second", "second")]
        );
        assert!(d.literal[1] && d.literal[7] && d.literal[8] && !d.literal[6]);
        // The preamble holds "intro".
        assert_eq!((d.sections[0].line, d.sections[0].end), (4, 5));
        // A section's span includes its subsections; its own text doesn't.
        let sub1 = 3;
        assert_eq!(d.sections[sub1].anchor, "sub-1");
        assert_eq!(d.span(sub1), (12, 15));
        assert_eq!(d.sections[sub1].end, 14);
        assert_eq!(d.breadcrumb(4), ["Top", "Sub", "Deep"]);
        assert_eq!(d.section_at(13), sub1);
    }

    #[test]
    fn title_falls_back_to_the_first_heading_then_the_file() {
        assert_eq!(doc("## Only a sub\n").title, "Only a sub");
        assert_eq!(doc("plain text\n").title, "t");
    }

    #[test]
    fn finds_sections_by_anchor_prefix_or_heading() {
        let d = doc("# A\n## Overlays (feature parity, #hn41)\n## Over there\n## Rollback\n");
        assert_eq!(d.find_section("rollback").unwrap(), 4);
        assert_eq!(d.find_section("Rollback").unwrap(), 4);
        assert_eq!(d.find_section("overlays").unwrap(), 2);
        assert!(d.find_section("over").unwrap_err().contains("more than one"));
        assert!(d.find_section("nope").unwrap_err().contains("#rollback"));
    }

    #[test]
    fn hash_tokens_stand_alone() {
        let toks = |s: &str| hash_tokens(s).into_iter().map(|t| t.token).collect::<Vec<_>>();
        assert_eq!(toks("see #hn41 and (#2ve5), #52."), ["hn41", "2ve5", "52"]);
        assert!(toks("libsdl-org/SDL#16314 C# &#39; a.md#x ## h `#k7q2`").is_empty());
        assert_eq!(toks("#k7q2 at start"), ["k7q2"]);
        assert!(toks("#hn41-foo").is_empty());
    }

    fn items() -> Vec<Item> {
        let mut a = Item::new(Kind::Bug, "a".into(), String::new());
        a.id = "hn41c9fhw4tam1x8v0bd3r6pzm".parse().unwrap();
        a.legacy_id = Some(52);
        let mut b = Item::new(Kind::Bug, "b".into(), String::new());
        b.id = "hn4x0000000000000000000000".parse().unwrap();
        vec![a, b]
    }

    #[test]
    fn classifies_tokens() {
        let items = items();
        let idx = ItemIndex::new(&items);
        assert!(matches!(idx.classify("hn41"), Some(Ref::Item(i)) if i.title == "a"));
        assert!(matches!(idx.classify("52"), Some(Ref::Legacy(i)) if i.title == "a"));
        assert!(idx.classify("hn4").is_none(), "shorter than any printed id");
        assert!(matches!(idx.classify("hn4c"), Some(Ref::Dangling)));
        assert!(idx.classify("1").is_none(), "a number no item had");
        assert!(idx.classify("todo").is_none(), "a word");
        let mut c = items[0].clone();
        c.id = "hn41c0000000000000000000000"[..26].parse().unwrap();
        let more = vec![items[0].clone(), c];
        let idx = ItemIndex::new(&more);
        assert!(matches!(idx.classify("hn41"), Some(Ref::Ambiguous(v)) if v.len() == 2));
    }

    #[test]
    fn finds_doc_paths_in_text() {
        let dirs = vec!["docs".to_string()];
        let m = mentions(
            "see docs/netplay.md, and docs/unity-exit.md#overlays. Not mydocs/x.md or docs/ or docs/img.png",
            &dirs,
        );
        assert_eq!(
            m,
            [
                Mention { path: "docs/netplay.md".into(), anchor: None },
                Mention { path: "docs/unity-exit.md".into(), anchor: Some("overlays".into()) },
            ]
        );
    }

    #[test]
    fn references_join_both_directions() {
        let mut items = items();
        items[1].description = "Background in docs/t.md#top".into();
        items[1].docs.push(DocLink { path: "docs/t.md".into(), section: None });
        let idx = ItemIndex::new(&items);
        let docs = vec![doc("# Top\nFixed by #hn41 (was #52).\n```\n#hn4x\n```\n")];
        let refs = references(&docs, &idx, &["docs".to_string()]);
        let vias: Vec<(&str, Via)> = refs
            .iter()
            .map(|r| (idx.get(&r.item).unwrap().title.as_str(), r.via.clone()))
            .collect();
        assert_eq!(
            vias,
            [
                ("b", Via::Linked(None)),
                ("b", Via::Mentioned(Some("top".into()))),
                ("a", Via::Cited { section: 1, line: 1 }),
                ("a", Via::Cited { section: 1, line: 1 }),
            ]
        );
    }

    #[test]
    fn canonical_links_store_the_full_anchor() {
        let root = std::env::temp_dir().join(format!("bugcat-canon-{}", std::process::id()));
        fs::remove_dir_all(&root).ok();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("docs/n.md"), "# Netplay\n## Rollback and resync\n").unwrap();
        let link = |path: &str, section: Option<&str>, cwd: &Path| {
            canonical_link(&root, cwd, &DocLink { path: path.into(), section: section.map(Into::into) })
        };
        let got = link("docs/n.md", Some("rollback"), &root).unwrap();
        assert_eq!(got.to_string(), "docs/n.md#rollback-and-resync");
        let from_docs = link("n.md", None, &root.join("docs")).unwrap();
        assert_eq!(from_docs.path, "docs/n.md", "a path from the current directory");
        assert!(link("docs/n.md", Some("nope"), &root).unwrap_err().contains("#rollback-and-resync"));
        assert!(link("docs/gone.md", None, &root).is_err());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn breadcrumbs_leave_out_the_title_heading() {
        let d = doc("# T\n## A\n### B\n");
        assert_eq!(d.breadcrumb(3), ["A", "B"]);
        assert_eq!(d.breadcrumb(1), ["T"]);
    }

    #[test]
    fn relative_paths_are_clean_and_forward_slashed() {
        let root = Path::new("/p");
        assert_eq!(relative(root, Path::new("/p/docs/../docs/./a.md")).as_deref(), Some("docs/a.md"));
        assert_eq!(relative(root, Path::new("/q/a.md")), None);
    }
}
