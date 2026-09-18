use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};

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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    pub body: String,
}

/// A tracked item: bug, todo, or note.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
}
