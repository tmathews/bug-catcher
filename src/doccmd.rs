//! The commands that read project docs: `bugs docs`, `bugs docs show`,
//! `bugs docs check`, `bugs search`, and the doc lines other commands print.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use chrono::{DateTime, Local, NaiveDate};
use serde_json::{json, Value};

use crate::config::ProjectConfig;
use crate::doccheck::{self, Level};
use crate::docs::{self, Doc, ItemIndex, Reference, Via};
use crate::model::{Item, State};
use crate::search::{self, Query};
use crate::store::Store;
use crate::{
    discover_store, load_with_id_len, open_store, plural, truncate, DocsArgs, DocsCheckArgs, DocsCommand,
    DocsListArgs, DocsShowArgs, SearchArgs,
};

/// The project root (the directory holding `.bugs`), its doc directories and
/// their docs.
pub struct DocsCtx {
    pub root: PathBuf,
    pub dirs: Vec<String>,
    pub docs: Vec<Doc>,
}

impl DocsCtx {
    pub fn load(store: &Store) -> Result<DocsCtx, String> {
        let cfg = ProjectConfig::load(store.root())?;
        let root = project_root(store);
        let dirs = cfg.docs_dirs();
        let docs = docs::load(&root, &dirs);
        Ok(DocsCtx { root, dirs, docs })
    }

    fn dirs_label(&self) -> String {
        self.dirs.iter().map(|d| format!("{d}/")).collect::<Vec<_>>().join(", ")
    }
}

pub fn project_root(store: &Store) -> PathBuf {
    store.root().parent().unwrap_or(store.root()).to_path_buf()
}

/// `[ ] #k7q2 bug  Title`
fn item_line(idx: &ItemIndex, item: &Item) -> String {
    let mark = match item.state {
        State::Open => "[ ]",
        State::Closed => "[x]",
    };
    let kind = item.kind.to_string();
    format!("{mark} #{} {kind:<4} {}", idx.short(item), item.title)
}

/// Where in a doc a reference lands, for one line of output:
/// `docs/netplay.md#rollback (linked)`, `docs/a.md:12 Open questions (cites it)`.
pub fn describe_place(ctx: &DocsCtx, r: &Reference) -> String {
    let doc = r.doc.map(|d| &ctx.docs[d]);
    let section_name = |anchor: &Option<String>| -> String {
        match (anchor, doc) {
            (Some(a), Some(d)) => match d.find_section(a) {
                Ok(s) => format!("#{a}  {}", d.breadcrumb(s).join(" \u{203a} ")),
                Err(_) => format!("#{a}  (no such section)"),
            },
            (Some(a), None) => format!("#{a}"),
            (None, _) => String::new(),
        }
    };
    match &r.via {
        Via::Linked(a) => format!("{}{} (linked)", r.path, section_name(a)),
        Via::Mentioned(a) => format!("{}{} (mentioned)", r.path, section_name(a)),
        Via::Cited { section, line } => {
            let crumb = doc.map(|d| d.breadcrumb(*section).join(" \u{203a} ")).unwrap_or_default();
            format!("{}:{}  {crumb} (cites it)", r.path, line + 1)
        }
    }
}

/// The doc lines of `bugs show`: what the item links, what its text
/// mentions, and which docs cite it.
pub fn doc_lines_for_item(ctx: &DocsCtx, idx: &ItemIndex, item: &Item) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in docs::references(&ctx.docs, idx, &ctx.dirs) {
        if r.item != item.id {
            continue;
        }
        let place = describe_place(ctx, &r);
        let missing = r.doc.is_none() && !ctx.root.join(&r.path).exists();
        let label = match r.via {
            Via::Linked(_) => "doc:",
            Via::Mentioned(_) => "mentions:",
            Via::Cited { .. } => "cited in:",
        };
        let place = place
            .trim_end_matches(" (linked)")
            .trim_end_matches(" (mentioned)")
            .trim_end_matches(" (cites it)");
        // Padded to line up with the other fields of `bugs show`.
        let line = if missing {
            format!("{label:<12}{place}  (missing; see `bugs docs check`)")
        } else {
            format!("{label:<12}{place}")
        };
        if !out.contains(&line) {
            out.push(line);
        }
    }
    out
}

/// After a migration: say whether docs still use old item numbers.
pub fn print_doc_number_hint(store: &Store) {
    let (Ok(ctx), Ok((items, _))) = (DocsCtx::load(store), load_with_id_len(store)) else {
        return;
    };
    let idx = ItemIndex::new(&items);
    let (_, fixes) = doccheck::check(&ctx.root, &ctx.docs, &idx, &ctx.dirs);
    if !fixes.is_empty() {
        println!(
            "{} in {} use old item numbers; `bugs docs check --fix` rewrites them to ids.",
            plural(fixes.len(), "reference"),
            ctx.dirs_label()
        );
    }
}

/// The tail of `bugs --agents-manual` when run inside a project: its docs.
pub fn print_project_docs_for_agents() {
    let Ok(cwd) = std::env::current_dir() else { return };
    let Some(store) = Store::discover(&cwd) else { return };
    let Ok(ctx) = DocsCtx::load(&store) else { return };
    if ctx.docs.is_empty() {
        return;
    }
    println!("\n## This project's docs\n");
    println!("Read the ones that bear on your task before changing what they describe.\n");
    for d in &ctx.docs {
        println!("- `{}`: {}", d.rel, d.title);
    }
}

// ---- bugs search -----------------------------------------------------------

pub fn cmd_search(cwd: &Path, args: SearchArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let query = Query::new(&args.terms)?;
    let (items, _) = load_with_id_len(&store)?;
    let idx = ItemIndex::new(&items);
    let ctx = DocsCtx::load(&store)?;

    let item_hits = if args.docs {
        Vec::new()
    } else {
        search::items(&items, &query)
            .into_iter()
            .filter(|r| !args.open || r.item.state == State::Open)
            .filter(|r| args.kind.is_none_or(|k| r.item.kind == k))
            .collect()
    };
    let doc_hits = if args.items { Vec::new() } else { search::docs(&ctx.docs, &query) };

    if args.json {
        let items_json: Vec<Value> = item_hits
            .iter()
            .take(args.limit)
            .map(|r| {
                json!({
                    "id": r.item.id.to_string(),
                    "short": idx.short(r.item),
                    "title": r.item.title,
                    "kind": r.item.kind.to_string(),
                    "state": r.item.state.to_string(),
                    "severity": r.item.severity.map(|s| s.to_string().parse::<u8>().unwrap_or(0)),
                    "hits": r.hits.iter().take(20).map(|h| json!({"where": h.label, "text": h.snippet})).collect::<Vec<_>>(),
                })
            })
            .collect();
        let docs_json: Vec<Value> = doc_hits
            .iter()
            .take(args.limit)
            .map(|r| {
                let s = &r.doc.sections[r.section];
                json!({
                    "path": r.doc.rel,
                    "anchor": s.anchor,
                    "line": s.line + 1,
                    "headings": r.doc.breadcrumb(r.section),
                    "hits": r.hits.iter().take(20).map(|h| json!({"line": h.line, "text": h.snippet})).collect::<Vec<_>>(),
                })
            })
            .collect();
        let out = json!({
            "items": items_json,
            "items_total": item_hits.len(),
            "docs": docs_json,
            "docs_total": doc_hits.len(),
        });
        println!("{}", serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?);
        return Ok(());
    }

    if item_hits.is_empty() && doc_hits.is_empty() {
        println!("No matches.");
        return Ok(());
    }
    const SHOWN: usize = 3;
    if !args.docs {
        println!("Items: {}", plural(item_hits.len(), "item"));
        for r in item_hits.iter().take(args.limit) {
            println!("{}", item_line(&idx, r.item));
            let body: Vec<_> = r.hits.iter().filter(|h| h.label != "title").collect();
            for h in body.iter().take(SHOWN) {
                println!("      {}: {}", h.label, h.snippet);
            }
            if body.len() > SHOWN {
                println!("      (+{} more)", body.len() - SHOWN);
            }
        }
        more(item_hits.len(), args.limit);
    }
    if !args.items {
        if !args.docs {
            println!();
        }
        println!("Docs: {}", plural(doc_hits.len(), "section"));
        for r in doc_hits.iter().take(args.limit) {
            let s = &r.doc.sections[r.section];
            if s.level == 0 {
                println!("{}  (before the first heading)", r.doc.rel);
            } else {
                println!("{}#{}", r.doc.rel, s.anchor);
                println!("      {}", r.doc.breadcrumb(r.section).join(" \u{203a} "));
            }
            for h in r.hits.iter().take(SHOWN) {
                println!("      {}: {}", h.label, h.snippet);
            }
            if r.hits.len() > SHOWN {
                println!("      (+{} more lines)", r.hits.len() - SHOWN);
            }
        }
        more(doc_hits.len(), args.limit);
    }
    Ok(())
}

fn more(total: usize, limit: usize) {
    if total > limit {
        println!("({} more not shown; raise --limit to see them)", total - limit);
    }
}

// ---- bugs docs -------------------------------------------------------------

pub fn cmd_docs(cwd: &Path, args: DocsArgs) -> Result<(), String> {
    match args.command {
        None => cmd_docs_list(cwd, args.list),
        Some(DocsCommand::List(list)) => cmd_docs_list(cwd, list),
        Some(DocsCommand::Show(show)) => cmd_docs_show(cwd, show),
        Some(DocsCommand::Check(check)) => cmd_docs_check(cwd, check),
    }
}

/// When a doc last changed: its last commit, or today if it has uncommitted
/// changes, or its modification time outside git.
struct Changed {
    date: Option<NaiveDate>,
    uncommitted: bool,
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Process::new("git").args(args).current_dir(root).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Docs with uncommitted changes, by path relative to `root`. Empty when git
/// isn't there.
fn uncommitted(root: &Path, dirs: &[String]) -> HashSet<String> {
    let mut set = HashSet::new();
    let mut tracked = vec!["diff", "--name-only", "--relative", "HEAD", "--"];
    tracked.extend(dirs.iter().map(String::as_str));
    let mut untracked = vec!["ls-files", "--others", "--exclude-standard", "--"];
    untracked.extend(dirs.iter().map(String::as_str));
    for args in [tracked, untracked] {
        if let Some(out) = git(root, &args) {
            set.extend(out.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()));
        }
    }
    set
}

fn last_change(root: &Path, doc: &Doc, dirty: &HashSet<String>) -> Changed {
    if dirty.contains(&doc.rel) {
        return Changed { date: Some(Local::now().date_naive()), uncommitted: true };
    }
    let committed = git(root, &["log", "-1", "--format=%cs", "--", &doc.rel])
        .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok());
    let date = committed.or_else(|| {
        let modified = fs::metadata(&doc.path).ok()?.modified().ok()?;
        Some(DateTime::<Local>::from(modified).date_naive())
    });
    Changed { date, uncommitted: false }
}

/// Why a doc may be out of date: items it's tied to that closed after it last
/// changed, and an `obsolete` status. Closing time is taken from the item's
/// last update, which is when it closed unless it was edited afterwards.
fn stale_reasons(doc: &Doc, changed: &Changed, items: &[&Item], idx: &ItemIndex) -> Vec<String> {
    let mut out = Vec::new();
    if doc.status().is_some_and(|s| s.eq_ignore_ascii_case("obsolete")) {
        out.push("marked status: obsolete".to_string());
    }
    if let Some(date) = changed.date {
        for item in items {
            let closed = item.updated_at.with_timezone(&Local).date_naive();
            if item.state == State::Closed && closed > date {
                out.push(format!("#{} closed {closed}, after the doc's last change: {}", idx.short(item), item.title));
            }
        }
    }
    out
}

/// The distinct items tied to each doc, by doc index.
fn items_by_doc<'a>(ctx: &DocsCtx, idx: &ItemIndex<'a>) -> Vec<Vec<&'a Item>> {
    let mut by_doc: Vec<Vec<&Item>> = vec![Vec::new(); ctx.docs.len()];
    for r in docs::references(&ctx.docs, idx, &ctx.dirs) {
        if let (Some(d), Some(item)) = (r.doc, idx.get(&r.item)) {
            if !by_doc[d].iter().any(|i| i.id == item.id) {
                by_doc[d].push(item);
            }
        }
    }
    by_doc
}

fn cmd_docs_list(cwd: &Path, args: DocsListArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let ctx = DocsCtx::load(&store)?;
    if ctx.docs.is_empty() {
        println!("No docs in {}.", ctx.dirs_label());
        println!("Point bugs at other directories with `bugs config docs <dir>...`.");
        return Ok(());
    }
    if args.markdown {
        for d in &ctx.docs {
            println!("- [{}]({})", d.title, d.rel);
        }
        return Ok(());
    }

    let (items, _) = load_with_id_len(&store)?;
    let idx = ItemIndex::new(&items);
    let by_doc = items_by_doc(&ctx, &idx);
    let dirty = uncommitted(&ctx.root, &ctx.dirs);

    struct Row<'a> {
        doc: &'a Doc,
        changed: Changed,
        open: usize,
        closed: usize,
        stale: Vec<String>,
    }
    let rows: Vec<Row> = ctx
        .docs
        .iter()
        .zip(&by_doc)
        .map(|(doc, tied)| {
            let changed = last_change(&ctx.root, doc, &dirty);
            let stale = stale_reasons(doc, &changed, tied, &idx);
            let open = tied.iter().filter(|i| i.state == State::Open).count();
            Row { doc, changed, open, closed: tied.len() - open, stale }
        })
        .filter(|r| !args.stale || !r.stale.is_empty())
        .collect();

    if args.json {
        let out: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "path": r.doc.rel,
                    "title": r.doc.title,
                    "status": r.doc.status(),
                    "verified": r.doc.meta.get("verified"),
                    "last_change": r.changed.date.map(|d| d.to_string()),
                    "uncommitted": r.changed.uncommitted,
                    "open_items": r.open,
                    "closed_items": r.closed,
                    "stale": r.stale,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?);
        return Ok(());
    }

    if rows.is_empty() {
        println!("No doc looks out of date.");
        return Ok(());
    }
    let width = rows.iter().map(|r| r.doc.rel.chars().count()).max().unwrap_or(0);
    for r in &rows {
        let date = match (&r.changed.date, r.changed.uncommitted) {
            (_, true) => "uncommitted".to_string(),
            (Some(d), false) => d.to_string(),
            (None, false) => "-".to_string(),
        };
        let tied = match (r.open, r.closed) {
            (0, 0) => String::new(),
            (o, c) => format!("{o} open, {c} closed"),
        };
        let mut flags = Vec::new();
        if let Some(s) = r.doc.status() {
            flags.push(s.to_string());
        }
        if let Some(v) = r.doc.meta.get("verified") {
            flags.push(format!("verified {v}"));
        }
        if !r.stale.is_empty() && !args.stale {
            flags.push("stale?".to_string());
        }
        let flags = if flags.is_empty() { String::new() } else { format!("  [{}]", flags.join(", ")) };
        let path = &r.doc.rel;
        let title = truncate(&r.doc.title, 40);
        println!("{path:<width$}  {title:<40}  {date:<11}  {tied}{flags}");
        if args.stale {
            for reason in &r.stale {
                println!("    {reason}");
            }
        }
    }
    if !args.stale && rows.iter().any(|r| !r.stale.is_empty()) {
        println!("\n`bugs docs --stale` says why a doc may be out of date.");
    }
    Ok(())
}

fn cmd_docs_show(cwd: &Path, args: DocsShowArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let ctx = DocsCtx::load(&store)?;
    let (name, fragment) = match args.doc.split_once('#') {
        Some((n, f)) => (n, Some(f)),
        None => (args.doc.as_str(), None),
    };
    let doc = docs::resolve(&ctx.docs, &ctx.root, cwd, name)?;
    let d = ctx.docs.iter().position(|x| x.rel == doc.rel).unwrap();
    let (items, _) = load_with_id_len(&store)?;
    let idx = ItemIndex::new(&items);

    // Which section each reference lands in; `None` for the doc as a whole.
    let mut tied: Vec<(Option<usize>, &Item, &'static str)> = Vec::new();
    for r in docs::references(&ctx.docs, &idx, &ctx.dirs) {
        if r.doc != Some(d) {
            continue;
        }
        let Some(item) = idx.get(&r.item) else { continue };
        let (section, how) = match &r.via {
            Via::Linked(a) => (a.as_ref().and_then(|a| doc.find_section(a).ok()), "linked"),
            Via::Mentioned(a) => (a.as_ref().and_then(|a| doc.find_section(a).ok()), "mentions it"),
            Via::Cited { section, .. } => (Some(*section), "cited"),
        };
        if !tied.iter().any(|(s, i, h)| *s == section && i.id == item.id && *h == how) {
            tied.push((section, item, how));
        }
    }
    let print_tied = |section: Option<usize>, indent: &str| {
        for (_, item, how) in tied.iter().filter(|(s, _, _)| *s == section) {
            println!("{indent}{}  ({how})", item_line(&idx, item));
        }
    };

    if let Some(fragment) = fragment {
        let s = doc.find_section(fragment)?;
        let (start, end) = doc.span(s);
        println!("{}#{}  (lines {}\u{2013}{})", doc.rel, doc.sections[s].anchor, start + 1, end);
        println!("{}\n", doc.breadcrumb(s).join(" \u{203a} "));
        for line in &doc.lines[start..end] {
            println!("{line}");
        }
        let inside: Vec<usize> = (s..doc.sections.len())
            .take_while(|&i| i == s || doc.sections[i].line < end)
            .collect();
        if tied.iter().any(|(sec, _, _)| sec.is_some_and(|x| inside.contains(&x))) {
            println!("\n--- items ---");
            for i in inside {
                print_tied(Some(i), "");
            }
        }
        return Ok(());
    }

    println!("{}  {}", doc.rel, doc.title);
    let dirty = uncommitted(&ctx.root, &ctx.dirs);
    let changed = last_change(&ctx.root, doc, &dirty);
    let mut facts = Vec::new();
    match (changed.date, changed.uncommitted) {
        (_, true) => facts.push("last change: uncommitted".to_string()),
        (Some(date), false) => facts.push(format!("last change: {date}")),
        _ => {}
    }
    for (k, v) in &doc.meta {
        if k != "title" {
            facts.push(format!("{k}: {v}"));
        }
    }
    if !facts.is_empty() {
        println!("{}", facts.join("   "));
    }
    if tied.iter().any(|(s, _, _)| s.is_none()) {
        println!();
        print_tied(None, "");
    }
    println!();
    for (i, s) in doc.sections.iter().enumerate().skip(1) {
        let indent = "  ".repeat(s.level - 1);
        println!("{indent}{}  #{}", s.heading, s.anchor);
        print_tied(Some(i), &format!("{indent}    "));
    }
    println!("\nRead a section: bugs docs show {}#<anchor>", name);
    Ok(())
}

fn cmd_docs_check(cwd: &Path, args: DocsCheckArgs) -> Result<(), String> {
    // No migration nudge here: the report covers what a migration would.
    let store = discover_store(cwd)?;
    let ctx = DocsCtx::load(&store)?;
    let (items, _) = load_with_id_len(&store)?;
    let idx = ItemIndex::new(&items);
    let (mut problems, fixes) = doccheck::check(&ctx.root, &ctx.docs, &idx, &ctx.dirs);

    if args.fix && !fixes.is_empty() {
        let n = doccheck::apply(&ctx.docs, &fixes)?;
        println!("Rewrote {} to item ids.", plural(n, "old item number"));
        let ctx = DocsCtx::load(&store)?;
        problems = doccheck::check(&ctx.root, &ctx.docs, &idx, &ctx.dirs).0;
    }

    for p in &problems {
        let level = match p.level {
            Level::Error => "error",
            Level::Warning => "warning",
        };
        println!("{}: {level}: {}", p.place, p.message);
    }
    let errors = problems.iter().filter(|p| p.level == Level::Error).count();
    let warnings = problems.len() - errors;
    if problems.is_empty() {
        println!(
            "{} and {} checked: no problems.",
            plural(ctx.docs.len(), "doc"),
            plural(items.len(), "item")
        );
        return Ok(());
    }
    println!("\n{}, {}", plural(errors, "error"), plural(warnings, "warning"));
    if !args.fix && !fixes.is_empty() {
        println!("`bugs docs check --fix` rewrites the {} old item numbers.", fixes.len());
    }
    if errors > 0 {
        return Err(format!("docs check found {}", plural(errors, "error")));
    }
    Ok(())
}

// ---- bugs config docs ------------------------------------------------------

pub fn cmd_config_docs(cwd: &Path, dirs: Vec<String>, reset: bool) -> Result<(), String> {
    let store = open_store(cwd)?;
    let mut cfg = ProjectConfig::load(store.root())?;
    let root = project_root(&store);
    if reset {
        cfg.docs = None;
        let path = cfg.save(store.root())?;
        println!("Docs directories back to the default in {}", path.display());
    } else if !dirs.is_empty() {
        let mut clean = Vec::new();
        for d in dirs {
            let d = d.replace('\\', "/").trim_end_matches('/').trim_start_matches("./").to_string();
            if d.is_empty() || d.starts_with('/') || d.split('/').any(|p| p == "..") {
                return Err(format!("'{d}' must be a directory inside the project, relative to {}", root.display()));
            }
            if !root.join(&d).is_dir() {
                eprintln!("note: {d}/ doesn't exist yet");
            }
            if !clean.contains(&d) {
                clean.push(d);
            }
        }
        cfg.docs = Some(clean);
        let path = cfg.save(store.root())?;
        println!("Saved docs directories to {}", path.display());
    }
    let dirs = cfg.docs_dirs();
    let docs = docs::load(&root, &dirs);
    let label: Vec<String> = dirs.iter().map(|d| format!("{d}/")).collect();
    let how = if cfg.docs.is_some() { "" } else { " (default)" };
    println!("Docs: {}{how}: {}", label.join(", "), plural(docs.len(), "doc"));
    Ok(())
}
