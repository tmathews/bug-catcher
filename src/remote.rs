use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Check a backend alias and return it normalized.
///
/// Configuration and references share this deliberately: an alias you can
/// configure but not write in a `backend#id` reference would be useless, so
/// both sides are held to one set of rules. Aliases are lowercased because
/// they're matched against configuration; issue ids never are, because they
/// belong to the tracker.
pub fn normalize_backend(alias: &str) -> Result<String, String> {
    let alias = alias.trim().to_ascii_lowercase();
    if alias.is_empty() {
        return Err("backend name may not be empty".to_string());
    }
    if !alias
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "backend name '{alias}' may only contain letters, digits, '-' and '_'"
        ));
    }
    Ok(alias)
}

/// A pointer from a local item to an issue in someone else's tracker.
///
/// Deliberately *only* a pointer. No title, no state, no timestamps, no thread
/// — nothing about the remote issue is copied into the item file. That keeps
/// the two sides cleanly split: a `.bugs/` tree stays readable with no network
/// and no credentials, nothing here can drift out of date with the tracker,
/// and there is no merge policy to get wrong because there is no duplicated
/// data to reconcile.
///
/// Fetching what a reference points at is the job of the `bugs backend`
/// commands. This struct is the entire persisted footprint of that link:
///
/// ```toml
/// [[remote]]
/// backend = "sc"
/// id = "4821"
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRef {
    /// Backend alias, naming which tracker `id` belongs to. Matches a key
    /// configured for the project; unknown aliases are still storable, so a
    /// reference can be recorded before (or without) wiring up the backend.
    pub backend: String,
    /// The issue id as that backend spells it. Held as a string because
    /// trackers disagree: Shortcut and Redmine number their issues, Jira
    /// writes `PROJ-123`. We never do arithmetic on it, only carry it.
    pub id: String,
    /// Optional browse URL, recorded so `bugs show` can print a link without
    /// needing backend configuration or a round-trip to construct one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl RemoteRef {
    /// Whether two references point at the same issue, ignoring any recorded
    /// URL — that's display sugar, not part of the identity.
    pub fn same_target(&self, other: &RemoteRef) -> bool {
        self.backend == other.backend && self.id == other.id
    }

    /// `backend#id`, followed by the browse URL when one was recorded. Used
    /// wherever a reference is shown on a line of its own.
    pub fn labeled(&self) -> String {
        match &self.url {
            Some(u) => format!("{self}  {u}"),
            None => self.to_string(),
        }
    }
}

impl fmt::Display for RemoteRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.backend, self.id)
    }
}

impl FromStr for RemoteRef {
    type Err = String;

    /// Parse the `backend#id` spelling, e.g. `sc#4821`.
    ///
    /// The `#` is required even though a bare number would be less to type:
    /// local ids and remote ids are both small integers, and a reference that
    /// can be mistaken for a local id is a reference that will eventually be
    /// acted on as one.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let Some((backend, id)) = s.split_once('#') else {
            return Err(format!(
                "remote reference '{s}' must be written backend#id (e.g. sc#4821)"
            ));
        };
        if backend.trim().is_empty() {
            return Err(format!("remote reference '{s}' is missing a backend name"));
        }
        let backend = normalize_backend(backend)?;
        let id = id.trim();

        if id.is_empty() {
            return Err(format!("remote reference '{s}' is missing an issue id"));
        }
        if id.chars().any(char::is_whitespace) {
            return Err(format!("issue id '{id}' may not contain whitespace"));
        }

        Ok(RemoteRef {
            backend,
            id: id.to_string(),
            url: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_backend_hash_id_form() {
        let r: RemoteRef = "sc#4821".parse().unwrap();
        assert_eq!(r.backend, "sc");
        assert_eq!(r.id, "4821");
        assert_eq!(r.url, None);
        assert_eq!(r.to_string(), "sc#4821");
    }

    /// Ids are opaque strings, so trackers that don't use integers work too.
    #[test]
    fn accepts_non_numeric_ids() {
        let r: RemoteRef = "jira#PROJ-123".parse().unwrap();
        assert_eq!(r.id, "PROJ-123", "an id's own spelling is preserved");
    }

    /// Backend aliases are matched against configuration, so they normalize;
    /// ids are the tracker's to spell and must not be touched.
    #[test]
    fn normalizes_the_backend_but_not_the_id() {
        let r: RemoteRef = "  SC # PROJ-123  ".parse().unwrap();
        assert_eq!(r.backend, "sc");
        assert_eq!(r.id, "PROJ-123");
    }

    /// A bare number is the dangerous input: it's also a valid local id, so it
    /// must be rejected rather than guessed at.
    #[test]
    fn rejects_a_reference_without_a_backend() {
        for bad in ["4821", "#4821", " #4821"] {
            assert!(
                bad.parse::<RemoteRef>().is_err(),
                "'{bad}' must not parse as a remote reference"
            );
        }
    }

    #[test]
    fn rejects_an_empty_or_malformed_id() {
        assert!("sc#".parse::<RemoteRef>().is_err());
        assert!("sc#48 21".parse::<RemoteRef>().is_err());
        assert!("a b#4821".parse::<RemoteRef>().is_err());
    }

    /// The URL is display sugar; two references to the same issue are the same
    /// reference whether or not one of them remembers a link.
    #[test]
    fn same_target_ignores_the_url() {
        let bare: RemoteRef = "sc#4821".parse().unwrap();
        let linked = RemoteRef {
            url: Some("https://app.shortcut.com/x/story/4821".into()),
            ..bare.clone()
        };
        assert!(bare.same_target(&linked));
        assert!(!bare.same_target(&"sc#4822".parse().unwrap()));
        assert!(!bare.same_target(&"redmine#4821".parse().unwrap()));
    }

    /// Anything configurable must also be writable as a reference; the shared
    /// validator is what keeps that true.
    #[test]
    fn configurable_aliases_are_linkable_aliases() {
        for good in ["sc", "redmine", "my-tracker", "jira_2"] {
            let alias = normalize_backend(good).unwrap();
            let r: RemoteRef = format!("{alias}#1").parse().unwrap();
            assert_eq!(r.backend, alias);
        }
        for bad in ["", "  ", "two words", "has.dot", "sc#x"] {
            assert!(normalize_backend(bad).is_err(), "'{bad}' must be rejected");
        }
    }

    /// Round-trips through the on-disk form the item file actually uses.
    #[test]
    fn survives_a_toml_round_trip() {
        #[derive(Serialize, Deserialize)]
        struct Holder {
            #[serde(default, rename = "remote", skip_serializing_if = "Vec::is_empty")]
            remotes: Vec<RemoteRef>,
        }

        let holder = Holder {
            remotes: vec!["sc#4821".parse().unwrap(), "redmine#99".parse().unwrap()],
        };
        let text = toml::to_string_pretty(&holder).unwrap();
        assert!(text.contains("[[remote]]"), "serializes as an array of tables:\n{text}");

        let back: Holder = toml::from_str(&text).unwrap();
        assert_eq!(back.remotes, holder.remotes);

        // An item file written before this field existed still loads.
        let empty: Holder = toml::from_str("").unwrap();
        assert!(empty.remotes.is_empty());
    }
}
