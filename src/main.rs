mod author;
mod backend;
mod config;
mod doccheck;
mod doccmd;
mod docs;
mod editor;
mod id;
mod model;
mod remote;
mod search;
#[cfg(feature = "shortcut")]
mod shortcut;
mod store;
mod tui;

use std::env;
use std::path::Path;
use std::process::ExitCode;
use std::str::FromStr;

use chrono::Utc;
use clap::{Args, CommandFactory, Parser, Subcommand};

use backend::{ListFilter, RemoteTicket};
use config::{BackendConfig, ProjectConfig};
use docs::ItemIndex;
use doccmd::{
    cmd_config_docs, cmd_docs, cmd_search, describe_place, doc_lines_for_item, print_doc_number_hint,
    print_project_docs_for_agents, project_root, DocsCtx,
};
use model::{DocLink, Item, Kind, Resolution, Severity, State};
use remote::RemoteRef;
use store::Store;

#[derive(Parser)]
#[command(
    name = "bugs",
    about = "A tiny file-based task/bug tracker you can commit alongside your project",
    version
)]
struct Cli {
    /// Print the agent usage manual (for CLAUDE.md/AGENTS.md startup reading) and exit
    #[arg(long)]
    agents_manual: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

/// The agent-facing usage manual, embedded at build time and printed by
/// `bugs --agents-manual`. Kept as a standalone markdown file so it renders on
/// its own and stays the single source of truth.
const AGENTS_MANUAL: &str = include_str!("../docs/agents-manual.md");

#[derive(Subcommand)]
enum Command {
    /// Initialize a tracker (.bugs) in the current directory
    Init,
    /// Create a new item
    New(NewArgs),
    /// List items
    List(ListArgs),
    /// Show a single item with its full thread
    Show(ShowArgs),
    /// Edit an item's fields
    Edit(EditArgs),
    /// Add a note to an item's thread (omit the body to open your editor)
    Comment(CommentArgs),
    /// Point an item at a project doc (docs/netplay.md#rollback) or an
    /// external tracker issue (sc#4821)
    Link(LinkArgs),
    /// Drop a doc link or external tracker reference from an item
    Unlink(UnlinkArgs),
    /// Search items and project docs together
    Search(SearchArgs),
    /// List, read and check the project's docs
    Docs(DocsArgs),
    /// Read issues from an external tracker (the only commands that use the network)
    Backend(RemoteArgs),
    /// Close an item, optionally with a resolution
    Close(CloseArgs),
    /// Reopen a closed item
    Reopen {
        /// Item id: a prefix such as k7q2, or an old number such as 7
        id: String,
    },
    /// Delete an item permanently
    Delete {
        /// Item id: a prefix such as k7q2, or an old number such as 7
        id: String,
    },
    /// Move items from old numeric ids to collision-free ones (safe to re-run)
    Migrate {
        /// Show what would change without touching any files
        #[arg(long)]
        dry_run: bool,
    },
    /// Show the resolved author identity and where it comes from
    Whoami,
    /// Configure your fallback author identity, or this project's backends
    Config(ConfigArgs),
    /// Launch the interactive terminal UI
    Tui,
}

#[derive(Args)]
struct ConfigArgs {
    /// Set the fallback author name
    #[arg(long)]
    name: Option<String>,
    /// Set the fallback author email
    #[arg(long)]
    email: Option<String>,
    #[command(subcommand)]
    command: Option<ConfigCommand>,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Manage this project's external tracker backends (.bugs/config.toml)
    Backend {
        #[command(subcommand)]
        command: BackendCommand,
    },
    /// Show or set the directories holding this project's docs (default: docs)
    Docs {
        /// Directories relative to the project root; omit to show the current ones
        dirs: Vec<String>,
        /// Go back to the default (docs)
        #[arg(long, conflicts_with = "dirs")]
        reset: bool,
    },
}

#[derive(Subcommand)]
enum BackendCommand {
    /// Configure a new backend
    Add(BackendAddArgs),
    /// Show the configured backends
    List,
    /// Change an existing backend
    Set(BackendSetArgs),
    /// Remove a backend
    Remove {
        /// Alias of the backend to remove
        alias: String,
    },
}

#[derive(Args)]
struct BackendAddArgs {
    /// Alias used in references, e.g. the `sc` in sc#4821
    alias: String,
    /// Which tracker this is: shortcut, redmine, ...
    #[arg(long)]
    kind: String,
    /// Environment variable holding the API token (default: <KIND>_API_KEY)
    #[arg(long)]
    token_env: Option<String>,
    /// Backend-specific setting; repeatable (e.g. --set workspace=acme)
    #[arg(long = "set", value_name = "KEY=VALUE")]
    settings: Vec<String>,
}

#[derive(Args)]
struct BackendSetArgs {
    /// Alias of the backend to change
    alias: String,
    /// Change which tracker this is
    #[arg(long)]
    kind: Option<String>,
    /// Change the environment variable holding the API token
    #[arg(long)]
    token_env: Option<String>,
    /// Set a backend-specific setting; repeatable
    #[arg(long = "set", value_name = "KEY=VALUE")]
    settings: Vec<String>,
    /// Remove a backend-specific setting; repeatable
    #[arg(long = "unset", value_name = "KEY")]
    unset: Vec<String>,
    /// Make this the backend commands use when none is named
    #[arg(long)]
    default: bool,
}

#[derive(Args)]
struct NewArgs {
    /// Short one-line title
    title: String,
    /// Kind: bug, todo, or note
    #[arg(short, long, default_value = "bug")]
    kind: Kind,
    /// Longer description
    #[arg(short, long, default_value = "")]
    description: String,
    /// Importance level 0..=5 (0 = most important, 5 = least; omit for untriaged)
    #[arg(short, long)]
    severity: Option<Severity>,
    /// Open $EDITOR to write the description (seeded with --description if given)
    #[arg(short, long)]
    edit: bool,
    /// Point the new item at a doc (docs/netplay.md#rollback) or a remote
    /// issue (sc#4821); repeatable
    #[arg(long)]
    link: Vec<LinkTarget>,
}

#[derive(Args)]
struct ListArgs {
    /// Only show items in this state: open or closed
    #[arg(short, long)]
    state: Option<State>,
    /// Only show items of this kind: bug, todo, or note
    #[arg(short, long)]
    kind: Option<Kind>,
    /// Include closed items (by default only open are shown)
    #[arg(short, long)]
    all: bool,
    /// Only show items you authored (your resolved identity)
    #[arg(long)]
    mine: bool,
    /// Only show items whose author matches this (case-insensitive substring)
    #[arg(long)]
    author: Option<String>,
    /// Only show items at exactly this importance level (0..=5)
    #[arg(long)]
    severity: Option<Severity>,
}

#[derive(Args)]
struct EditArgs {
    /// Item id: a prefix such as k7q2, or an old number such as 7
    id: String,
    /// New title
    #[arg(short, long)]
    title: Option<String>,
    /// New description
    #[arg(short, long)]
    description: Option<String>,
    /// New kind: bug, todo, or note
    #[arg(short, long)]
    kind: Option<Kind>,
    /// New state: open or closed
    #[arg(short, long)]
    state: Option<State>,
    /// New importance level 0..=5 (0 = most important, 5 = least)
    #[arg(long)]
    severity: Option<Severity>,
    /// New resolution: fixed, wont-fix, duplicate, invalid, done
    #[arg(short, long)]
    resolution: Option<Resolution>,
    /// Open $EDITOR to revise the description (seeded with the current text)
    #[arg(short, long)]
    edit: bool,
}

#[derive(Args)]
struct CommentArgs {
    /// Item id: a prefix such as k7q2, or an old number such as 7
    id: String,
    /// Note body; if omitted, your $EDITOR opens to compose it
    body: Option<String>,
}

#[derive(Args)]
struct ShowArgs {
    /// Item id: a prefix such as k7q2, or an old number such as 7
    id: String,
    /// Also fetch and show the external issues this item references (network)
    #[arg(long)]
    remote: bool,
}

#[derive(Args)]
struct RemoteArgs {
    #[command(subcommand)]
    command: RemoteCommand,
}

#[derive(Subcommand)]
enum RemoteCommand {
    /// List issues in the tracker
    List(RemoteListArgs),
    /// Show one issue in full, including its comment thread
    Show(RemoteShowArgs),
}

#[derive(Args)]
struct RemoteListArgs {
    /// Backend to talk to (default: the project's default backend)
    #[arg(long)]
    backend: Option<String>,
    /// Workflow position: unstarted, started, backlog, done. Repeatable;
    /// defaults to `started`
    #[arg(long)]
    state: Vec<String>,
    /// Issue type in the tracker's own words (e.g. bug, feature, chore)
    #[arg(long)]
    kind: Option<String>,
    /// Only issues carrying this label
    #[arg(long)]
    label: Option<String>,
    /// Most rows to print
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

#[derive(Args)]
struct RemoteShowArgs {
    /// Issue to show: backend#id (e.g. sc#4821), or a bare id with --backend
    reference: String,
    /// Backend to talk to, when the reference is a bare id
    #[arg(long)]
    backend: Option<String>,
}

#[derive(Args)]
struct LinkArgs {
    /// Local item id: a prefix such as k7q2, or an old number such as 7
    id: String,
    /// A doc, written as a path with an optional section
    /// (docs/netplay.md#rollback), or a remote issue, written backend#id
    /// (sc#4821)
    reference: LinkTarget,
    /// Browse URL for the remote issue, recorded for offline display
    #[arg(long)]
    url: Option<String>,
}

#[derive(Args)]
struct UnlinkArgs {
    /// Local item id: a prefix such as k7q2, or an old number such as 7
    id: String,
    /// Doc or remote issue to unlink; a doc path without a section drops every
    /// link to that doc. Omit together with --all
    reference: Option<LinkTarget>,
    /// Drop every doc link and remote reference on the item
    #[arg(long)]
    all: bool,
}

/// What `bugs link` points an item at.
#[derive(Clone, Debug)]
enum LinkTarget {
    Remote(RemoteRef),
    Doc(DocLink),
}

impl FromStr for LinkTarget {
    type Err = String;

    /// A doc is anything written as a path — it has a `/`, `\` or `.` before
    /// any `#` — which a backend alias never does, so the two can't be
    /// confused.
    fn from_str(s: &str) -> Result<Self, String> {
        let (path, fragment) = match s.split_once('#') {
            Some((p, f)) => (p, Some(f)),
            None => (s, None),
        };
        if path.contains(['/', '\\', '.']) {
            let path = path.replace('\\', "/");
            return Ok(LinkTarget::Doc(DocLink {
                path: path.trim_start_matches("./").to_string(),
                section: fragment.map(docs::slugify).filter(|f| !f.is_empty()),
            }));
        }
        s.parse().map(LinkTarget::Remote).map_err(|e: String| {
            format!("{e} (a doc is written as a path, e.g. docs/netplay.md#rollback)")
        })
    }
}

#[derive(Args)]
struct SearchArgs {
    /// What to find. Every term must appear in a result; quote a phrase to
    /// keep its words together. Case-insensitive unless a term has a capital
    #[arg(required = true)]
    terms: Vec<String>,
    /// Search only docs
    #[arg(long, conflicts_with = "items")]
    docs: bool,
    /// Search only items
    #[arg(long)]
    items: bool,
    /// Only open items
    #[arg(long)]
    open: bool,
    /// Only items of this kind: bug, todo, or note
    #[arg(short, long)]
    kind: Option<Kind>,
    /// Most results to print of each (items, docs)
    #[arg(long, default_value_t = 10)]
    limit: usize,
    /// Print JSON instead of text
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
struct DocsArgs {
    #[command(subcommand)]
    command: Option<DocsCommand>,
    #[command(flatten)]
    list: DocsListArgs,
}

#[derive(Subcommand)]
enum DocsCommand {
    /// List the project's docs (the default)
    List(DocsListArgs),
    /// Show a doc's outline and the items tied to it, or one section's text
    Show(DocsShowArgs),
    /// Check references between docs and items; --fix rewrites old item numbers
    Check(DocsCheckArgs),
}

#[derive(Args)]
struct DocsListArgs {
    /// Only docs that may be out of date: items they reference were closed
    /// after the doc last changed, or the doc says `status: obsolete`
    #[arg(long)]
    stale: bool,
    /// Print a markdown list of links, for a README
    #[arg(long, conflicts_with = "json")]
    markdown: bool,
    /// Print JSON instead of text
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct DocsShowArgs {
    /// The doc: a path, a file name, or a unique prefix of one; add #section
    /// to print that section's text (netplay#rollback)
    doc: String,
}

#[derive(Args)]
struct DocsCheckArgs {
    /// Rewrite old item numbers in docs (#52) to the items' ids
    #[arg(long)]
    fix: bool,
}

#[derive(Args)]
struct CloseArgs {
    /// Item id: a prefix such as k7q2, or an old number such as 7
    id: String,
    /// Resolution: fixed, wont-fix, duplicate, invalid, done
    #[arg(short, long, default_value = "fixed")]
    resolution: Resolution,
}

/// Restore the default SIGPIPE behavior so that piping into tools like `head`
/// terminates us quietly instead of panicking. Rust ignores SIGPIPE by default.
#[cfg(unix)]
fn reset_sigpipe() {
    // Safety: setting a signal disposition to the default handler is sound.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

fn main() -> ExitCode {
    reset_sigpipe();
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    if cli.agents_manual {
        print!("{AGENTS_MANUAL}");
        print_project_docs_for_agents();
        return Ok(());
    }
    // No subcommand (and no --agents-manual): show the normal help and stop.
    let Some(command) = cli.command else {
        Cli::command().print_help().map_err(|e| e.to_string())?;
        println!();
        return Ok(());
    };
    let cwd = env::current_dir().map_err(|e| e.to_string())?;
    match command {
        Command::Init => cmd_init(&cwd),
        Command::New(args) => cmd_new(&cwd, args),
        Command::List(args) => cmd_list(&cwd, args),
        Command::Show(args) => cmd_show(&cwd, args),
        Command::Edit(args) => cmd_edit(&cwd, args),
        Command::Comment(args) => cmd_comment(&cwd, args),
        Command::Link(args) => cmd_link(&cwd, args),
        Command::Unlink(args) => cmd_unlink(&cwd, args),
        Command::Search(args) => cmd_search(&cwd, args),
        Command::Docs(args) => cmd_docs(&cwd, args),
        Command::Backend(args) => cmd_backend(&cwd, args),
        Command::Close(args) => cmd_close(&cwd, args),
        Command::Reopen { id } => cmd_reopen(&cwd, &id),
        Command::Delete { id } => cmd_delete(&cwd, &id),
        Command::Migrate { dry_run } => cmd_migrate(&cwd, dry_run),
        Command::Whoami => cmd_whoami(&cwd),
        Command::Config(args) => cmd_config(&cwd, args),
        Command::Tui => tui::run(&cwd),
    }
}

/// Truncate `s` to at most `max` characters, adding an ellipsis if shortened.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

/// Open an existing tracker or fail with a friendly hint. Nudges toward
/// `bugs migrate` while any items still use old numeric ids.
fn open_store(cwd: &Path) -> Result<Store, String> {
    let store = discover_store(cwd)?;
    match store.legacy_count() {
        0 => {}
        1 => eprintln!("note: 1 item uses an old numeric id \u{2014} run `bugs migrate`"),
        n => eprintln!("note: {n} items use old numeric ids \u{2014} run `bugs migrate`"),
    }
    Ok(store)
}

/// [`open_store`] without the migration nudge.
fn discover_store(cwd: &Path) -> Result<Store, String> {
    let store = Store::discover(cwd)
        .ok_or_else(|| "no tracker found. Run `bugs init` first.".to_string())?;
    let version = store.format_version().map_err(|e| e.to_string())?;
    if version > store::FORMAT_VERSION {
        return Err(format!(
            "this tracker uses format {version}, newer than this build of bugs understands \
             ({}); upgrade bugs",
            store::FORMAT_VERSION
        ));
    }
    Ok(store)
}

/// Every item on disk, and the length ids print at across them.
fn load_with_id_len(store: &Store) -> Result<(Vec<Item>, usize), String> {
    let items = store.load_all().map_err(|e| e.to_string())?;
    let len = id::abbrev_len(items.iter().map(|i| &i.id));
    Ok((items, len))
}

/// The item a user-typed id names (see [`store::resolve`]), and the length
/// ids print at.
fn find(store: &Store, query: &str) -> Result<(Item, usize), String> {
    let (items, len) = load_with_id_len(store)?;
    let item = store::resolve(&items, query)?.clone();
    Ok((item, len))
}

fn cmd_init(cwd: &Path) -> Result<(), String> {
    Store::init(cwd).map_err(|e| e.to_string())?;
    println!("Initialized empty tracker in {}", cwd.join(store::DATA_DIR).display());
    Ok(())
}

fn cmd_new(cwd: &Path, args: NewArgs) -> Result<(), String> {
    let store = open_store(cwd)?;

    let description = if args.edit {
        let seed = format!(
            "{}\n\n# Write the description above. Lines starting with '#' are ignored.\n",
            args.description
        );
        editor::edit_text(&seed, "description.md")?
    } else {
        args.description
    };

    let mut item = Item::new(args.kind, args.title, author::resolve(cwd).field);
    item.description = description;
    item.severity = args.severity;
    let root = project_root(&store);
    for target in args.link {
        match target {
            LinkTarget::Remote(r) => item.remotes.push(r),
            LinkTarget::Doc(d) => item.docs.push(docs::canonical_link(&root, cwd, &d)?),
        }
    }
    store.create(&mut item).map_err(|e| e.to_string())?;
    let (_, len) = load_with_id_len(&store)?;
    let id = item.id.short(len);
    println!("Created {} #{id}: {}", item.kind, item.title);
    for d in &item.docs {
        println!("Linked #{id} \u{2192} {d}");
    }
    for r in &item.remotes {
        println!("Linked #{id} \u{2192} {r}");
    }
    Ok(())
}

fn cmd_list(cwd: &Path, args: ListArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (items, id_len) = load_with_id_len(&store)?;

    // Build an author query from --author, or from --mine (the resolved
    // identity, keyed on email when we have one, else the name).
    let author_query: Option<String> = if let Some(a) = &args.author {
        Some(a.clone())
    } else if args.mine {
        let me = author::resolve(cwd).field;
        Some(author::email_of(&me).unwrap_or_else(|| author::name_of(&me)).to_string())
    } else {
        None
    };

    let filtered: Vec<&Item> = items
        .iter()
        .filter(|i| {
            // State filter: explicit --state wins; otherwise hide closed unless --all.
            match args.state {
                Some(s) => i.state == s,
                None => args.all || i.state == State::Open,
            }
        })
        .filter(|i| args.kind.is_none_or(|k| i.kind == k))
        .filter(|i| args.severity.is_none_or(|s| i.severity == Some(s)))
        .filter(|i| {
            author_query
                .as_ref()
                .is_none_or(|q| author::matches(&i.author, q))
        })
        .collect();

    if filtered.is_empty() {
        println!("No matching items.");
        return Ok(());
    }

    for i in filtered {
        let mark = match i.state {
            State::Open => "[ ]",
            State::Closed => "[x]",
        };
        let res = i
            .resolution
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        let thread = if i.notes.is_empty() {
            String::new()
        } else {
            format!(" \u{1f4ac}{}", i.notes.len())
        };
        // Bind to Strings first: width specifiers are ignored by custom
        // Display impls that write directly to the formatter.
        let id = format!("#{}", i.id.short(id_len));
        let kind = i.kind.to_string();
        let sev = match i.severity {
            Some(s) => format!("S{s}"),
            None => "S-".to_string(),
        };
        let who = truncate(author::name_of(&i.author), 14);
        // Only the first reference fits a list row; the rest get a count.
        let refs = match i.remotes.split_first() {
            None => String::new(),
            Some((first, [])) => format!(" \u{2192}{first}"),
            Some((first, rest)) => format!(" \u{2192}{first} +{}", rest.len()),
        };
        println!(
            "{mark} {id:<w$} {kind:<4} {sev:<3} {who:<14} {}{}{}{}",
            i.title,
            res,
            thread,
            refs,
            w = id_len + 1
        );
    }
    Ok(())
}

fn cmd_show(cwd: &Path, args: ShowArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (items, len) = load_with_id_len(&store)?;
    let item = store::resolve(&items, &args.id)?.clone();

    println!("#{} {} [{}]", item.id.short(len), item.title, item.state);
    println!("id:         {}  (uuid {})", item.id, item.id.uuid());
    if let Some(n) = item.legacy_id {
        println!("legacy id:  #{n}");
    }
    println!("kind:       {}", item.kind);
    if !item.author.is_empty() {
        println!("author:     {}", item.author);
    }
    if let Some(s) = item.severity {
        println!("severity:   {s}  (0 = most important, 5 = least)");
    }
    if let Some(r) = item.resolution {
        println!("resolution: {r}");
    }
    for r in &item.remotes {
        println!("remote:     {}", r.labeled());
    }
    // Docs never stop `show`: a broken config or unreadable doc only costs
    // these lines.
    if let Ok(ctx) = DocsCtx::load(&store) {
        let idx = ItemIndex::new(&items);
        for line in doc_lines_for_item(&ctx, &idx, &item) {
            println!("{line}");
        }
    }
    println!("created:    {}", item.created_at.format("%Y-%m-%d %H:%M"));
    println!("updated:    {}", item.updated_at.format("%Y-%m-%d %H:%M"));
    if !item.description.is_empty() {
        println!("\n{}", item.description);
    }
    if !item.notes.is_empty() {
        println!("\n--- thread ({}) ---", item.notes.len());
        for note in &item.notes {
            let who = if note.author.is_empty() {
                String::new()
            } else {
                format!(" — {}", note.author)
            };
            println!("\n[{}]{}", note.timestamp.format("%Y-%m-%d %H:%M"), who);
            println!("{}", note.body);
        }
    }

    // Everything above came off the local disk. Only --remote reaches out, and
    // only for the references this item already carries.
    if args.remote {
        if item.remotes.is_empty() {
            println!("\n(no remote references on this item)");
            return Ok(());
        }
        let cfg = ProjectConfig::load(store.root())?;
        for r in &item.remotes {
            println!("\n=== {r} ===");
            // One unreachable tracker shouldn't hide the others, so a failure
            // is reported in place and the remaining references still resolve.
            match backend::open(&cfg, &r.backend).and_then(|b| b.show(&r.id)) {
                Ok(ticket) => print_remote_ticket(&ticket),
                Err(e) => println!("error: {e}"),
            }
        }
    }
    Ok(())
}

/// Render a fetched issue. Nothing here is written back to the item file —
/// see [`backend::RemoteTicket`].
fn print_remote_ticket(t: &RemoteTicket) {
    println!("{} [{}]", t.title, t.status);
    if let Some(kind) = &t.kind {
        println!("type:    {kind}");
    }
    if !t.labels.is_empty() {
        println!("labels:  {}", t.labels.join(", "));
    }
    if let Some(url) = &t.url {
        println!("url:     {url}");
    }
    if !t.description.is_empty() {
        println!("\n{}", t.description.trim_end());
    }
    if !t.comments.is_empty() {
        println!("\n--- remote thread ({}) ---", t.comments.len());
        for c in &t.comments {
            let when = c
                .timestamp
                .map(|ts| ts.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "unknown date".to_string());
            let who = c
                .author
                .as_deref()
                .map(|a| format!(" \u{2014} {a}"))
                .unwrap_or_default();
            println!("\n[{when}]{who}");
            println!("{}", c.body.trim_end());
        }
    }
}

fn cmd_backend(cwd: &Path, args: RemoteArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let cfg = ProjectConfig::load(store.root())?;

    match args.command {
        RemoteCommand::List(args) => {
            let alias = backend::resolve_alias(&cfg, args.backend.as_deref())?;
            let backend = backend::open(&cfg, alias)?;
            // Default to work in flight: an unfiltered listing of a real
            // workspace is thousands of rows and useful to nobody.
            let states = if args.state.is_empty() {
                vec!["started".to_string()]
            } else {
                args.state.clone()
            };
            let filter = ListFilter {
                states: states.clone(),
                kind: args.kind.clone(),
                label: args.label.clone(),
            };
            let tickets = backend.list(&filter)?;

            // Say what was asked for, so a short listing never reads as "the
            // tracker is empty" when it was really the default filter.
            let mut applied = vec![format!("state={}", states.join("/"))];
            if let Some(k) = &args.kind {
                applied.push(format!("type={k}"));
            }
            if let Some(l) = &args.label {
                applied.push(format!("label={l}"));
            }
            println!("{alias}: {} ({})", plural(tickets.len(), "issue"), applied.join(", "));

            for t in tickets.iter().take(args.limit) {
                let kind = t.kind.clone().unwrap_or_default();
                let reference = format!("{alias}#{}", t.id);
                let status = t.status.to_string();
                println!("{reference:<12} {status:<10} {kind:<8} {}", t.title);
            }
            if tickets.len() > args.limit {
                println!(
                    "({} more not shown; raise --limit to see them)",
                    tickets.len() - args.limit
                );
            }
            if !tickets.is_empty() {
                println!("\nLink one to a local item: bugs link <item-id> {alias}#<issue-id>");
            }
        }

        RemoteCommand::Show(args) => {
            // Accept the `backend#id` spelling, or a bare id alongside
            // --backend for when you're already working in one tracker.
            let (alias, id) = match args.reference.parse::<remote::RemoteRef>() {
                Ok(r) => (r.backend, r.id),
                Err(e) => {
                    if args.reference.chars().all(|c| c.is_ascii_digit())
                        && !args.reference.is_empty()
                    {
                        (
                            backend::resolve_alias(&cfg, args.backend.as_deref())?.to_string(),
                            args.reference.clone(),
                        )
                    } else {
                        return Err(e);
                    }
                }
            };
            let backend = backend::open(&cfg, &alias)?;
            let ticket = backend.show(&id)?;
            println!("{alias}#{}", ticket.id);
            print_remote_ticket(&ticket);
        }
    }
    Ok(())
}

/// "1 issue" / "3 issues".
fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("{n} {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn cmd_edit(cwd: &Path, args: EditArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (mut item, len) = find(&store, &args.id)?;

    let mut changed = false;
    if let Some(t) = args.title {
        item.title = t;
        changed = true;
    }
    if let Some(d) = args.description {
        item.description = d;
        changed = true;
    }
    if args.edit {
        let seed = format!(
            "{}\n\n# Edit the description above. Lines starting with '#' are ignored.\n",
            item.description
        );
        item.description = editor::edit_text(&seed, "description.md")?;
        changed = true;
    }
    if let Some(k) = args.kind {
        item.kind = k;
        changed = true;
    }
    if let Some(sev) = args.severity {
        item.severity = Some(sev);
        changed = true;
    }
    if let Some(s) = args.state {
        item.state = s;
        // Clearing back to open drops any stale resolution.
        if s == State::Open {
            item.resolution = None;
        }
        changed = true;
    }
    if let Some(r) = args.resolution {
        item.resolution = Some(r);
        changed = true;
    }

    if !changed {
        return Err("nothing to edit — pass at least one field to change".to_string());
    }
    store.save(&mut item).map_err(|e| e.to_string())?;
    println!("Updated #{}", item.id.short(len));
    Ok(())
}

fn cmd_comment(cwd: &Path, args: CommentArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (mut item, len) = find(&store, &args.id)?;

    let body = match args.body {
        Some(b) => b,
        None => {
            let seed = "\n# Write your note above. Lines starting with '#' are ignored.\n";
            editor::edit_text(seed, "comment.md")?
        }
    };
    if body.is_empty() {
        return Err("empty note; nothing added".to_string());
    }

    item.notes.push(model::Note {
        timestamp: Utc::now(),
        author: author::resolve(cwd).field,
        body,
    });
    store.save(&mut item).map_err(|e| e.to_string())?;
    println!(
        "Added note to #{} (thread now {} entries)",
        item.id.short(len),
        item.notes.len()
    );
    Ok(())
}

fn cmd_link(cwd: &Path, args: LinkArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (mut item, len) = find(&store, &args.id)?;

    let mut reference = match args.reference {
        LinkTarget::Remote(r) => r,
        LinkTarget::Doc(d) => {
            if args.url.is_some() {
                return Err("--url is for remote issues; a doc link is its path".to_string());
            }
            let link = docs::canonical_link(&project_root(&store), cwd, &d)?;
            if item.docs.contains(&link) {
                return Err(format!("#{} is already linked to {link}", item.id.short(len)));
            }
            let label = link.to_string();
            item.docs.push(link);
            store.save(&mut item).map_err(|e| e.to_string())?;
            println!("Linked #{} \u{2192} {label}", item.id.short(len));
            return Ok(());
        }
    };

    // Linking the same issue twice is a mistake rather than a no-op: the
    // second one almost always means a typo in the id.
    if item.remotes.iter().any(|r| r.same_target(&reference)) {
        return Err(format!(
            "#{} is already linked to {}",
            item.id.short(len),
            reference
        ));
    }

    reference.url = args.url;
    let label = reference.to_string();
    item.remotes.push(reference);
    store.save(&mut item).map_err(|e| e.to_string())?;
    println!("Linked #{} \u{2192} {label}", item.id.short(len));
    Ok(())
}

fn cmd_unlink(cwd: &Path, args: UnlinkArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (mut item, len) = find(&store, &args.id)?;

    if args.all {
        if args.reference.is_some() {
            return Err("pass either a reference or --all, not both".to_string());
        }
        let count = item.remotes.len() + item.docs.len();
        if count == 0 {
            return Err(format!("#{} has no doc links or remote references", item.id.short(len)));
        }
        item.remotes.clear();
        item.docs.clear();
        store.save(&mut item).map_err(|e| e.to_string())?;
        let plural = if count == 1 { "reference" } else { "references" };
        println!("Unlinked {count} {plural} from #{}", item.id.short(len));
        return Ok(());
    }

    let reference = match args
        .reference
        .ok_or("pass a reference to unlink, or --all to drop every one")?
    {
        LinkTarget::Remote(r) => r,
        LinkTarget::Doc(d) => {
            // The file may be gone (that's often why a link is dropped), so
            // fall back to the path as typed when it can't be resolved.
            let root = project_root(&store);
            let bare = DocLink { path: d.path.clone(), section: None };
            let path = docs::canonical_link(&root, cwd, &bare)
                .map(|l| l.path)
                .unwrap_or_else(|_| d.path.clone());
            // Links store full anchors; a prefix still names one if the
            // section is there to resolve it against.
            let section = d.section.as_ref().map(|s| {
                let typed = DocLink { path: path.clone(), section: Some(s.clone()) };
                docs::canonical_link(&root, cwd, &typed)
                    .ok()
                    .and_then(|l| l.section)
                    .unwrap_or_else(|| s.clone())
            });
            let before = item.docs.len();
            item.docs.retain(|l| !(l.path == path && (section.is_none() || l.section == section)));
            let removed = before - item.docs.len();
            if removed == 0 {
                return Err(format!("#{} is not linked to {d}", item.id.short(len)));
            }
            store.save(&mut item).map_err(|e| e.to_string())?;
            if removed == 1 {
                println!("Unlinked {d} from #{}", item.id.short(len));
            } else {
                println!("Unlinked {removed} links to {path} from #{}", item.id.short(len));
            }
            return Ok(());
        }
    };
    let Some(pos) = item.remotes.iter().position(|r| r.same_target(&reference)) else {
        return Err(format!("#{} is not linked to {reference}", item.id.short(len)));
    };
    item.remotes.remove(pos);
    store.save(&mut item).map_err(|e| e.to_string())?;
    println!("Unlinked {reference} from #{}", item.id.short(len));
    Ok(())
}

fn cmd_close(cwd: &Path, args: CloseArgs) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (mut item, len) = find(&store, &args.id)?;
    item.state = State::Closed;
    item.resolution = Some(args.resolution);
    store.save(&mut item).map_err(|e| e.to_string())?;
    println!("Closed #{} ({})", item.id.short(len), args.resolution);

    // A doc that describes this item as open work, or as a known problem, is
    // now out of date. Say which ones while the change is fresh.
    if let (Ok(ctx), Ok((items, _))) = (DocsCtx::load(&store), load_with_id_len(&store)) {
        let idx = ItemIndex::new(&items);
        let mut places: Vec<String> = Vec::new();
        for r in docs::references(&ctx.docs, &idx, &ctx.dirs) {
            if r.item == item.id && r.doc.is_some() {
                let place = describe_place(&ctx, &r);
                if !places.contains(&place) {
                    places.push(place);
                }
            }
        }
        if !places.is_empty() {
            println!("Docs that reference #{}; update them if this changes what they say:", item.id.short(len));
            for p in places {
                println!("  {p}");
            }
        }
    }
    Ok(())
}

fn cmd_reopen(cwd: &Path, id: &str) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (mut item, len) = find(&store, id)?;
    item.state = State::Open;
    item.resolution = None;
    store.save(&mut item).map_err(|e| e.to_string())?;
    println!("Reopened #{}", item.id.short(len));
    Ok(())
}

fn cmd_delete(cwd: &Path, id: &str) -> Result<(), String> {
    let store = open_store(cwd)?;
    let (item, len) = find(&store, id)?;
    store.delete(&item.id).map_err(|e| e.to_string())?;
    println!("Deleted #{}: {}", item.id.short(len), item.title);
    Ok(())
}

fn cmd_migrate(cwd: &Path, dry_run: bool) -> Result<(), String> {
    let store = discover_store(cwd)?;
    let moved = store.migrate(dry_run).map_err(|e| e.to_string())?;
    if moved.is_empty() {
        println!("Nothing to migrate: every item already has a collision-free id.");
        print_doc_number_hint(&store);
        return Ok(());
    }
    let (_, len) = load_with_id_len(&store)?;
    for m in &moved {
        let how = if m.merged { "  (merged with the copy already migrated)" } else { "" };
        println!("#{} \u{2192} #{}  {}{how}", m.legacy_id, m.id.short(len), m.title);
    }
    let count = plural(moved.len(), "item");
    if dry_run {
        println!("\nWould migrate {count}. Run `bugs migrate` to apply.");
    } else {
        println!("\nMigrated {count}. Old numbers still work: `bugs show 7` finds the item that was #7.");
        println!("Commit .bugs/ to share the change.");
    }
    print_doc_number_hint(&store);
    Ok(())
}

fn cmd_config_backend(cwd: &Path, command: BackendCommand) -> Result<(), String> {
    let store = open_store(cwd)?;
    let bugs_dir = store.root().to_path_buf();
    let mut cfg = ProjectConfig::load(&bugs_dir)?;

    match command {
        BackendCommand::List => {
            if cfg.backends.is_empty() {
                println!("No backends configured.");
                println!("Add one with: bugs config backend add <alias> --kind <tracker>");
                return Ok(());
            }
            for (alias, b) in &cfg.backends {
                // Report whether the token is *present*, never what it is —
                // "configured but the variable is unset" is the common
                // failure and is otherwise invisible until a command fails.
                let present = std::env::var(&b.token_env)
                    .is_ok_and(|v| !v.trim().is_empty());
                let token = if present { "set" } else { "NOT SET" };
                let default = if cfg.default_backend.as_deref() == Some(alias.as_str()) {
                    "  (default)"
                } else {
                    ""
                };
                // "NAME=set" would read as the variable holding the literal
                // text "set"; this file must never suggest it holds a value.
                println!(
                    "{alias}  kind={}  token: {} ({token}){default}",
                    b.kind, b.token_env
                );
                for (k, v) in &b.settings {
                    println!("    {k} = {v}");
                }
            }
            return Ok(());
        }

        BackendCommand::Add(args) => {
            // Validated with the same rules a reference must satisfy, so an
            // alias can never be configurable but unlinkable.
            let alias = remote::normalize_backend(&args.alias)?;
            let kind = remote::normalize_backend(&args.kind)
                .map_err(|e| e.replace("backend name", "backend kind"))?;
            if cfg.backends.contains_key(&alias) {
                return Err(format!(
                    "backend '{alias}' already exists; change it with `bugs config backend set {alias}`"
                ));
            }
            let token_env = args
                .token_env
                .unwrap_or_else(|| config::default_token_env(&kind));
            let mut settings = toml::Table::new();
            for raw in &args.settings {
                let (k, v) = config::parse_setting(raw)?;
                settings.insert(k, v);
            }
            cfg.backends.insert(
                alias.clone(),
                BackendConfig { kind, token_env: token_env.clone(), settings },
            );
            // The first backend becomes the default, so a single-backend
            // project never has to name one.
            if cfg.default_backend.is_none() {
                cfg.default_backend = Some(alias.clone());
            }
            let path = cfg.save(&bugs_dir)?;
            println!("Added backend '{alias}' to {}", path.display());
            println!("Reference its issues as {alias}#<id>, e.g. `bugs link <item-id> {alias}#4821`.");
            if std::env::var(&token_env).is_ok_and(|v| !v.trim().is_empty()) {
                println!("Token: {token_env} is set.");
            } else {
                println!("Token: {token_env} is not set in this environment yet.");
            }
        }

        BackendCommand::Set(args) => {
            let alias = remote::normalize_backend(&args.alias)?;
            let Some(backend) = cfg.backends.get_mut(&alias) else {
                return Err(format!("no backend '{alias}' is configured"));
            };
            let mut changed = false;
            if let Some(kind) = args.kind {
                backend.kind = remote::normalize_backend(&kind)
                    .map_err(|e| e.replace("backend name", "backend kind"))?;
                changed = true;
            }
            if let Some(env) = args.token_env {
                backend.token_env = env;
                changed = true;
            }
            for raw in &args.settings {
                let (k, v) = config::parse_setting(raw)?;
                backend.settings.insert(k, v);
                changed = true;
            }
            for key in &args.unset {
                if backend.settings.remove(key).is_none() {
                    return Err(format!("backend '{alias}' has no setting '{key}'"));
                }
                changed = true;
            }
            if args.default {
                cfg.default_backend = Some(alias.clone());
                changed = true;
            }
            if !changed {
                return Err(
                    "nothing to change — pass at least one of --kind, --token-env, --set, --unset, --default"
                        .to_string(),
                );
            }
            let path = cfg.save(&bugs_dir)?;
            println!("Updated backend '{alias}' in {}", path.display());
        }

        BackendCommand::Remove { alias } => {
            let alias = remote::normalize_backend(&alias)?;
            if cfg.backends.remove(&alias).is_none() {
                return Err(format!("no backend '{alias}' is configured"));
            }
            // Never leave the default pointing at a backend that's gone; fall
            // back to the sole survivor when there is exactly one.
            if cfg.default_backend.as_deref() == Some(alias.as_str()) {
                cfg.default_backend = match cfg.backends.len() {
                    1 => cfg.backends.keys().next().cloned(),
                    _ => None,
                };
            }
            let path = cfg.save(&bugs_dir)?;
            println!("Removed backend '{alias}' from {}", path.display());
            // Items keep their references: a reference is just text, and
            // dropping the wiring shouldn't quietly rewrite tracked items.
            println!("Existing {alias}#<id> references on items were left alone.");
        }
    }
    Ok(())
}

fn cmd_whoami(cwd: &Path) -> Result<(), String> {
    let resolved = author::resolve(cwd);
    println!("{}", resolved.field);
    println!("(source: {})", resolved.source);
    Ok(())
}

fn cmd_config(cwd: &Path, args: ConfigArgs) -> Result<(), String> {
    // `bugs config backend ...` writes the project's committed config; the
    // bare `bugs config` below writes your personal identity fallback. Two
    // destinations under one command, because they answer to different owners
    // — every message below names the file it touched.
    match args.command {
        Some(ConfigCommand::Backend { command }) => return cmd_config_backend(cwd, command),
        Some(ConfigCommand::Docs { dirs, reset }) => return cmd_config_docs(cwd, dirs, reset),
        None => {}
    }

    // With a --name/--email flag, update the stored fallback identity.
    if args.name.is_some() || args.email.is_some() {
        let mut cfg = author::load_stored();
        if let Some(name) = args.name {
            cfg.name = Some(name);
        }
        if let Some(email) = args.email {
            cfg.email = Some(email);
        }
        let path = author::save_stored(&cfg)?;
        println!("Saved fallback identity to {}", path.display());
    } else if let Some(path) = author::config_path() {
        println!("Config file: {}", path.display());
    }

    // Always report what actually resolves right now, and from where.
    let resolved = author::resolve(cwd);
    println!("Resolved author: {} (source: {})", resolved.field, resolved.source);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_targets_tell_docs_from_remote_issues() {
        let doc = |s: &str| match s.parse::<LinkTarget>().unwrap() {
            LinkTarget::Doc(d) => d.to_string(),
            LinkTarget::Remote(r) => panic!("{s} parsed as remote {r}"),
        };
        assert_eq!(doc("docs/netplay.md#Rollback"), "docs/netplay.md#rollback");
        assert_eq!(doc(r"./docs\a.md"), "docs/a.md");
        assert_eq!(doc("README.md#"), "README.md");
        assert!(matches!("sc#4821".parse::<LinkTarget>().unwrap(), LinkTarget::Remote(_)));
        let err = "nohash".parse::<LinkTarget>().unwrap_err();
        assert!(err.contains("docs/netplay.md#rollback"), "{err}");
    }
}
