use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Project-level configuration, kept inside the tracker directory as
/// `.bugs/config.toml`.
///
/// This file is **committed with the repository**, unlike the personal
/// identity fallback in `author.rs`, which deliberately lives in the OS config
/// directory. The split matches who each thing belongs to: your name is yours,
/// while which trackers a project talks to is the team's, and a teammate who
/// clones the repo should get the wiring for free.
///
/// Because it's committed, it holds no credentials. A backend names an
/// environment variable to read its token from; the token itself never lands
/// here (see [`reject_secret_setting`]).
pub const CONFIG_FILE: &str = "config.toml";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ProjectConfig {
    /// Backend used by commands that don't name one. Set automatically when
    /// the first backend is added, so the single-backend case never has to
    /// think about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_backend: Option<String>,
    /// Directories holding the project's docs, relative to the project root.
    /// Unset means `docs` (see [`ProjectConfig::docs_dirs`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<Vec<String>>,
    /// Configured backends, keyed by the alias used in `backend#id`
    /// references. A `BTreeMap` so the file stays in a stable order and
    /// re-saving it produces no spurious diff.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub backends: BTreeMap<String, BackendConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendConfig {
    /// Which tracker this is — `shortcut`, `redmine`, ... Distinct from the
    /// alias, so two aliases can point at two instances of the same tracker.
    pub kind: String,
    /// Name of the environment variable holding this backend's API token.
    pub token_env: String,
    /// Backend-specific settings, left uninterpreted here.
    ///
    /// The values that vary per organization — Shortcut's group and workflow
    /// ids, Redmine's project and tracker ids, the host to talk to — are
    /// exactly the ones no shared abstraction can model, so they're absorbed
    /// as opaque configuration and validated by the backend that understands
    /// them. Declared last because TOML wants tables after scalars.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub settings: toml::Table,
}

impl ProjectConfig {
    pub fn path(bugs_dir: &Path) -> PathBuf {
        bugs_dir.join(CONFIG_FILE)
    }

    /// Read the project config, treating a missing file as an empty one so
    /// every tracker has a usable config whether or not it has been set up.
    pub fn load(bugs_dir: &Path) -> Result<ProjectConfig, String> {
        let path = Self::path(bugs_dir);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("could not read {}: {e}", path.display())),
        };
        toml::from_str(&text).map_err(|e| format!("could not parse {}: {e}", path.display()))
    }

    /// The doc directories in effect: the configured ones, or `docs`.
    pub fn docs_dirs(&self) -> Vec<String> {
        match &self.docs {
            Some(dirs) => dirs.clone(),
            None => vec![crate::docs::DEFAULT_DIR.to_string()],
        }
    }

    pub fn save(&self, bugs_dir: &Path) -> Result<PathBuf, String> {
        let path = Self::path(bugs_dir);
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, text).map_err(|e| format!("could not write {}: {e}", path.display()))?;
        Ok(path)
    }
}

/// The environment variable a backend of this kind reads its token from unless
/// told otherwise: `shortcut` gives `SHORTCUT_API_KEY`, `redmine` gives
/// `REDMINE_API_KEY`.
///
/// Derived mechanically from the kind rather than from a table of known
/// trackers, so adding a backend needs no change here.
pub fn default_token_env(kind: &str) -> String {
    format!("{}_API_KEY", kind.to_ascii_uppercase().replace('-', "_"))
}

/// Substrings that suggest a setting holds a credential. See
/// [`reject_secret_setting`].
const SECRET_HINTS: [&str; 6] = [
    "token",
    "secret",
    "password",
    "api_key",
    "apikey",
    "credential",
];

/// Refuse to store a setting whose name suggests it holds a credential.
///
/// `.bugs/config.toml` is committed, so a token written here would be pushed
/// to wherever the repository lives and, in practice, would stay in the
/// history after being "removed". The check is a heuristic on the key name,
/// which is enough to catch the honest mistake it's aimed at.
pub fn reject_secret_setting(key: &str) -> Result<(), String> {
    let lowered = key.to_ascii_lowercase();
    if let Some(hint) = SECRET_HINTS.iter().find(|h| lowered.contains(*h)) {
        return Err(format!(
            "refusing to store '{key}' in {CONFIG_FILE}: the name suggests a credential \
             ('{hint}'), and this file is committed with the repository.\n\
             Put the credential in an environment variable and name that variable with \
             --token-env instead."
        ));
    }
    Ok(())
}

/// Parse a `--set key=value` pair.
///
/// The value is typed by inspection — integers and booleans keep their TOML
/// types, everything else is a string — because settings like Shortcut's
/// `default_group_id` are numeric and a backend shouldn't have to re-parse a
/// quoted number.
pub fn parse_setting(arg: &str) -> Result<(String, toml::Value), String> {
    let Some((key, value)) = arg.split_once('=') else {
        return Err(format!("setting '{arg}' must be written key=value"));
    };
    let key = key.trim();
    if key.is_empty() {
        return Err(format!("setting '{arg}' is missing a key"));
    }
    reject_secret_setting(key)?;

    let value = value.trim();
    let typed = if let Ok(i) = value.parse::<i64>() {
        toml::Value::Integer(i)
    } else if let Ok(b) = value.parse::<bool>() {
        toml::Value::Boolean(b)
    } else {
        toml::Value::String(value.to_string())
    };
    Ok((key.to_string(), typed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_env_is_derived_from_the_kind() {
        assert_eq!(default_token_env("shortcut"), "SHORTCUT_API_KEY");
        assert_eq!(default_token_env("redmine"), "REDMINE_API_KEY");
        assert_eq!(default_token_env("my-tracker"), "MY_TRACKER_API_KEY");
    }

    /// The file is committed, so the honest mistake of pasting a token into it
    /// has to be caught at the point of entry.
    #[test]
    fn settings_that_look_like_credentials_are_refused() {
        for key in ["token", "api_token", "API_KEY", "shortcut_secret", "password"] {
            assert!(
                reject_secret_setting(key).is_err(),
                "'{key}' must not be storable"
            );
            assert!(parse_setting(&format!("{key}=abc123")).is_err());
        }
        // The point is to catch credentials, not to block ordinary settings.
        for key in ["workspace", "default_group_id", "host", "project_id"] {
            assert!(
                reject_secret_setting(key).is_ok(),
                "'{key}' must remain storable"
            );
        }
    }

    #[test]
    fn settings_keep_their_types() {
        assert_eq!(
            parse_setting("default_group_id=500000").unwrap().1,
            toml::Value::Integer(500000)
        );
        assert_eq!(
            parse_setting("archived=true").unwrap().1,
            toml::Value::Boolean(true)
        );
        assert_eq!(
            parse_setting("workspace=acme").unwrap().1,
            toml::Value::String("acme".into())
        );
        // A value containing '=' keeps everything after the first one.
        assert_eq!(
            parse_setting("query=state=open").unwrap().1,
            toml::Value::String("state=open".into())
        );
        assert!(parse_setting("novalue").is_err());
        assert!(parse_setting("=orphan").is_err());
    }

    #[test]
    fn a_missing_file_loads_as_an_empty_config() {
        let dir = std::env::temp_dir().join(format!("bugcat-cfg-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();

        let cfg = ProjectConfig::load(&dir).unwrap();
        assert!(cfg.backends.is_empty());
        assert!(cfg.default_backend.is_none());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn survives_a_round_trip_through_the_file() {
        let dir = std::env::temp_dir().join(format!("bugcat-cfg-rt-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();

        let mut cfg = ProjectConfig::default();
        let mut settings = toml::Table::new();
        settings.insert("workspace".into(), toml::Value::String("acme".into()));
        settings.insert("default_group_id".into(), toml::Value::Integer(7));
        cfg.backends.insert(
            "sc".into(),
            BackendConfig {
                kind: "shortcut".into(),
                token_env: "SHORTCUT_API_KEY".into(),
                settings,
            },
        );
        cfg.default_backend = Some("sc".into());
        cfg.save(&dir).unwrap();

        let back = ProjectConfig::load(&dir).unwrap();
        assert_eq!(back.default_backend.as_deref(), Some("sc"));
        let sc = back.backends.get("sc").expect("backend survives the trip");
        assert_eq!(sc.kind, "shortcut");
        assert_eq!(sc.token_env, "SHORTCUT_API_KEY");
        assert_eq!(sc.settings["default_group_id"], toml::Value::Integer(7));

        // No credential should ever appear in the written file.
        let text = fs::read_to_string(ProjectConfig::path(&dir)).unwrap();
        assert!(text.contains("token_env"), "the variable name is stored");
        assert!(!text.contains("SHORTCUT_API_KEY=") , "but never a value");

        fs::remove_dir_all(&dir).ok();
    }
}
