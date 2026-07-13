use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};

/// What kind of item this is. The tracker is deliberately loose about this —
/// it's just a label for filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Bug,
    Todo,
    Note,
}

impl Default for Kind {
    fn default() -> Self {
        Kind::Bug
    }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Open,
    Closed,
}

impl Default for State {
    fn default() -> Self {
        State::Open
    }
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
    #[serde(default)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
}
