// With no backend implementation compiled in, nothing constructs these types.
// The trait and the shapes it speaks in are the contract, which exists whether
// or not a given build ships an implementation of it.
#![cfg_attr(not(feature = "shortcut"), allow(dead_code))]

use std::fmt;

use chrono::{DateTime, Utc};

use crate::config::{BackendConfig, ProjectConfig};

#[cfg(feature = "shortcut")]
use crate::shortcut;

/// An issue as it exists in someone else's tracker, normalized for display.
///
/// This type deliberately has no `Serialize` impl and no path into [`Store`]:
/// remote data is fetched, shown, and dropped. That's the invariant the whole
/// design rests on — an item file holds a [`RemoteRef`] pointer and nothing
/// else — and making it a property of the type keeps it from eroding into a
/// convention someone eventually breaks.
///
/// [`Store`]: crate::store::Store
/// [`RemoteRef`]: crate::remote::RemoteRef
#[derive(Debug, Clone)]
pub struct RemoteTicket {
    pub id: String,
    pub title: String,
    pub description: String,
    pub status: TicketStatus,
    /// The tracker's own word for what this is — Shortcut's `story_type`,
    /// Redmine's tracker name. Passed through rather than mapped onto
    /// [`Kind`](crate::model::Kind), because the vocabularies don't line up.
    pub kind: Option<String>,
    pub url: Option<String>,
    pub labels: Vec<String>,
    /// Empty for listings, which fetch a summary shape; populated by
    /// [`Backend::show`].
    pub comments: Vec<RemoteComment>,
}

#[derive(Debug, Clone)]
pub struct RemoteComment {
    pub author: Option<String>,
    pub timestamp: Option<DateTime<Utc>>,
    pub body: String,
}

/// How far along an issue is.
///
/// Note the asymmetry this encodes: *writing* a tracker's state is not
/// portable, because both Shortcut and Redmine key it on workspace-configured
/// ids that mean nothing across installations. *Reading* it is, because both
/// expose a coarse started/finished signal derived from that state. So this
/// enum is a display type only, and nothing in the [`Backend`] trait sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketStatus {
    Unstarted,
    Started,
    Done,
}

impl fmt::Display for TicketStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TicketStatus::Unstarted => "unstarted",
            TicketStatus::Started => "started",
            TicketStatus::Done => "done",
        })
    }
}

/// Which issues a listing should return.
///
/// Every field here maps onto a filter both trackers can express natively, so
/// a listing stays one request. Anything workspace-specific belongs in the
/// backend's own configuration, not here.
#[derive(Debug, Default, Clone)]
pub struct ListFilter {
    /// Coarse workflow position: `unstarted`, `started`, `backlog`, `done`.
    pub states: Vec<String>,
    /// The tracker's issue type, in its own vocabulary.
    pub kind: Option<String>,
    pub label: Option<String>,
}

/// Read access to an external tracker.
///
/// Deliberately two methods. Everything a shared abstraction can honestly
/// promise across trackers is here; everything that varies per workspace —
/// which state means "done", which group new issues land in — is absorbed by
/// [`BackendConfig::settings`] and handled by the implementation that
/// understands it.
pub trait Backend {
    /// Issues matching a filter. One request; returns a summary shape, so
    /// [`RemoteTicket::comments`] is empty.
    fn list(&self, filter: &ListFilter) -> Result<Vec<RemoteTicket>, String>;

    /// A single issue in full, including its comment thread.
    fn show(&self, id: &str) -> Result<RemoteTicket, String>;
}

/// Build the backend for a configured alias.
///
/// Resolution happens here rather than at parse time so a `.bugs/` tree stays
/// readable without configuration: `bugs link` accepts any well-formed alias,
/// and only commands that actually reach the network need it to resolve.
pub fn open(cfg: &ProjectConfig, alias: &str) -> Result<Box<dyn Backend>, String> {
    let Some(backend) = cfg.backends.get(alias) else {
        if cfg.backends.is_empty() {
            return Err(format!(
                "no backend '{alias}' is configured.\n\
                 Add one with: bugs config backend add {alias} --kind <tracker>"
            ));
        }
        let known: Vec<&str> = cfg.backends.keys().map(String::as_str).collect();
        return Err(format!(
            "no backend '{alias}' is configured (configured: {})",
            known.join(", ")
        ));
    };
    build(alias, backend)
}

/// Pick which backend a command should talk to when the user didn't name one.
pub fn resolve_alias<'a>(cfg: &'a ProjectConfig, requested: Option<&'a str>) -> Result<&'a str, String> {
    if let Some(alias) = requested {
        return Ok(alias);
    }
    if let Some(default) = cfg.default_backend.as_deref() {
        return Ok(default);
    }
    match cfg.backends.len() {
        0 => Err("no backends are configured.\n\
                  Add one with: bugs config backend add <alias> --kind <tracker>"
            .to_string()),
        _ => Err("more than one backend is configured and none is the default.\n\
                  Name one with --backend, or set a default with \
                  `bugs config backend set <alias> --default`"
            .to_string()),
    }
}

/// Read a backend's API token out of the environment it names.
///
/// Tokens only ever live in environment variables — `.bugs/config.toml` is
/// committed and records the variable's *name*, never its value.
pub fn token_of(alias: &str, cfg: &BackendConfig) -> Result<String, String> {
    match std::env::var(&cfg.token_env) {
        Ok(v) if !v.trim().is_empty() => Ok(v.trim().to_string()),
        _ => Err(format!(
            "backend '{alias}' reads its token from {}, which is not set in this environment",
            cfg.token_env
        )),
    }
}

#[cfg(feature = "shortcut")]
fn build(alias: &str, cfg: &BackendConfig) -> Result<Box<dyn Backend>, String> {
    match cfg.kind.as_str() {
        "shortcut" => Ok(Box::new(shortcut::Shortcut::new(alias, cfg)?)),
        other => Err(unsupported_kind(alias, other)),
    }
}

#[cfg(not(feature = "shortcut"))]
fn build(alias: &str, cfg: &BackendConfig) -> Result<Box<dyn Backend>, String> {
    Err(unsupported_kind(alias, &cfg.kind))
}

/// The kinds this binary was actually built with. Compiled-out backends are a
/// build-time choice, so the message says so rather than implying the kind
/// doesn't exist.
fn unsupported_kind(alias: &str, kind: &str) -> String {
    let built: &[&str] = &[
        #[cfg(feature = "shortcut")]
        "shortcut",
    ];
    if built.is_empty() {
        return format!(
            "backend '{alias}' has kind '{kind}', but this build has no backend \
             support compiled in (rebuild without --no-default-features)"
        );
    }
    format!(
        "backend '{alias}' has kind '{kind}', which this build doesn't support \
         (available: {})",
        built.join(", ")
    )
}
