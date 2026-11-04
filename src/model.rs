use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use chrono::{DateTime, Utc};

use crate::id::ItemId;
use crate::remote::RemoteRef;

/// What kind of item this is. The tracker is deliberately loose about this —
/// it's just a label for filtering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Bug,
    Todo,
    Note,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Kind::Bug => "bug",
            Kind::Todo => "todo",
            Kind::Note => "note",
        };
        f.write_str(s)
    }
}

impl FromStr for Kind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "bug" => Ok(Kind::Bug),
            "todo" => Ok(Kind::Todo),
            "note" => Ok(Kind::Note),
            other => Err(format!("unknown kind '{other}' (expected: bug, todo, note)")),
        }
    }
}

/// Lifecycle state of an item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    #[default]
    Open,
    Closed,
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            State::Open => "open",
            State::Closed => "closed",
        };
        f.write_str(s)
    }
}

impl FromStr for State {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "open" => Ok(State::Open),
            "closed" => Ok(State::Closed),
            other => Err(format!("unknown state '{other}' (expected: open, closed)")),
        }
    }
}

/// Why an item was closed. Only meaningful once an item is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Resolution {
    Fixed,
    WontFix,
    Duplicate,
    Invalid,
    Done,
}

impl fmt::Display for Resolution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Resolution::Fixed => "fixed",
            Resolution::WontFix => "wont-fix",
            Resolution::Duplicate => "duplicate",
            Resolution::Invalid => "invalid",
            Resolution::Done => "done",
        };
        f.write_str(s)
    }
}

impl FromStr for Resolution {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().replace('_', "-").as_str() {
            "fixed" => Ok(Resolution::Fixed),
            "wont-fix" | "wontfix" => Ok(Resolution::WontFix),
            "duplicate" | "dup" => Ok(Resolution::Duplicate),
            "invalid" => Ok(Resolution::Invalid),
            "done" => Ok(Resolution::Done),
            other => Err(format!(
                "unknown resolution '{other}' (expected: fixed, wont-fix, duplicate, invalid, done)"
            )),
        }
    }
}

/// Importance of an item on a `0..=5` scale, where **0 is the most important**
/// and 5 the least. Stored as a bare integer in TOML (`severity = 2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Severity(u8);

impl Severity {
    /// Most important end of the scale.
    pub const MOST: u8 = 0;
    /// Least important end of the scale.
    pub const LEAST: u8 = 5;

    /// Wrap a raw level, rejecting anything outside `0..=5`.
    pub fn new(level: u8) -> Result<Self, String> {
        if level <= Self::LEAST {
            Ok(Severity(level))
        } else {
            Err(format!(
                "severity must be {}..={} (0 = most important), got {level}",
                Self::MOST,
                Self::LEAST
            ))
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for Severity {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let level: u8 = s.trim().parse().map_err(|_| {
            format!(
                "severity must be an integer {}..={} (0 = most important)",
                Self::MOST,
                Self::LEAST
            )
        })?;
        Severity::new(level)
    }
}

// Serialize/deserialize as a bare integer, validating the range on the way in so
// a hand-edited file can't smuggle in an out-of-range level.
impl Serialize for Severity {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.0)
    }
}

impl<'de> Deserialize<'de> for Severity {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let level = u8::deserialize(deserializer)?;
        Severity::new(level).map_err(serde::de::Error::custom)
    }
}

/// A single entry in an item's comment thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    pub body: String,
}

/// A pointer from an item to a project doc, optionally to one section of it.
///
/// ```toml
/// [[doc]]
/// path = "docs/netplay.md"
/// section = "rollback"
/// ```
///
/// `path` is relative to the project root (the directory holding `.bugs`),
/// with forward slashes. `section` is a heading's anchor, or a unique prefix of
/// one, so a link can survive a heading growing a few words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocLink {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

impl fmt::Display for DocLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.section {
            Some(s) => write!(f, "{}#{s}", self.path),
            None => f.write_str(&self.path),
        }
    }
}

/// A tracked item: bug, todo, or note.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    /// The number this item had under the old integer-id scheme, kept so
    /// references like `#7` in commits and notes still resolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_id: Option<u64>,
    #[serde(default)]
    pub kind: Kind,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// Importance level; `None` means untriaged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    #[serde(default)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Issues in external trackers this item points at. Pointers only — see
    /// [`RemoteRef`] for why nothing from the remote side is stored here.
    ///
    /// Serialized as `[[remote]]`, and declared ahead of `notes` so both
    /// arrays of tables land after the scalar fields, where TOML needs them.
    #[serde(default, rename = "remote", skip_serializing_if = "Vec::is_empty")]
    pub remotes: Vec<RemoteRef>,
    /// Project docs this item points at, serialized as `[[doc]]`. Like
    /// `remotes`, a pointer only: the doc stays where it is, in the repository.
    #[serde(default, rename = "doc", skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<DocLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    /// Set when this item was read from an old-style `<number>.toml` file: the
    /// file to remove once the item is written back under its new id. Never
    /// serialized — it describes where the item came from, not the item.
    #[serde(skip)]
    pub legacy_file: Option<PathBuf>,
}

impl Item {
    /// A new open item with a fresh id, created now.
    pub fn new(kind: Kind, title: String, author: String) -> Item {
        let now = Utc::now();
        Item {
            id: ItemId::new(),
            legacy_id: None,
            kind,
            title,
            description: String::new(),
            author,
            severity: None,
            state: State::Open,
            resolution: None,
            created_at: now,
            updated_at: now,
            remotes: Vec::new(),
            docs: Vec::new(),
            notes: Vec::new(),
            legacy_file: None,
        }
    }

    /// Combine two copies of the same item — what's left after a branch that
    /// predates the id migration is merged into one that has it, so the item
    /// exists both under its old number and its new id.
    ///
    /// Threads and remote references are unioned, since either side may have
    /// added to them. Everything else comes from whichever copy was updated
    /// last; on a tie, `self` wins.
    pub fn merge(self, other: Item) -> Item {
        let (mut base, rest) = if other.updated_at > self.updated_at {
            (other, self)
        } else {
            (self, other)
        };
        for note in rest.notes {
            if !base.notes.contains(&note) {
                base.notes.push(note);
            }
        }
        base.notes.sort_by_key(|n| n.timestamp);
        for r in rest.remotes {
            if !base.remotes.iter().any(|b| b.same_target(&r)) {
                base.remotes.push(r);
            }
        }
        for d in rest.docs {
            if !base.docs.contains(&d) {
                base.docs.push(d);
            }
        }
        base.legacy_id = base.legacy_id.or(rest.legacy_id);
        base.legacy_file = base.legacy_file.or(rest.legacy_file);
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(secs: i64, body: &str) -> Note {
        Note {
            timestamp: DateTime::from_timestamp(secs, 0).unwrap(),
            author: String::new(),
            body: body.into(),
        }
    }

    #[test]
    fn merge_unions_threads_and_keeps_the_newer_fields() {
        let mut old = Item::new(Kind::Bug, "old title".into(), String::new());
        old.notes = vec![note(1, "shared"), note(3, "only on the old branch")];
        old.legacy_id = Some(7);
        let mut new = old.clone();
        new.title = "new title".into();
        new.updated_at = old.updated_at + chrono::Duration::seconds(5);
        new.notes = vec![note(1, "shared"), note(2, "only on main")];
        new.legacy_id = None;
        new.remotes = vec!["sc#1".parse().unwrap()];

        let merged = old.merge(new);
        assert_eq!(merged.title, "new title");
        let bodies: Vec<_> = merged.notes.iter().map(|n| n.body.as_str()).collect();
        assert_eq!(bodies, ["shared", "only on main", "only on the old branch"]);
        assert_eq!(merged.remotes.len(), 1);
        assert_eq!(merged.legacy_id, Some(7));
    }
}
