use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

/// The fallback identity we store ourselves, in the OS app-data/config dir —
/// deliberately NOT inside the project's `.bugs/`, so it never gets committed.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct StoredConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// A resolved author, plus a human-readable note about where it came from.
pub struct Resolved {
    /// Canonical `Name <email>` (or just `Name`) string stored on items/notes.
    pub field: String,
    pub source: &'static str,
}

/// Combine a name and optional email into git's canonical `Name <email>` form.
fn format_identity(name: &str, email: Option<&str>) -> String {
    match email {
        Some(e) if !e.is_empty() => format!("{name} <{e}>"),
        _ => name.to_string(),
    }
}

/// The display-name portion of a `Name <email>` field (or the whole thing).
pub fn name_of(field: &str) -> &str {
    match field.find('<') {
        Some(i) => field[..i].trim(),
        None => field.trim(),
    }
}

/// The email inside a `Name <email>` field, if present.
pub fn email_of(field: &str) -> Option<&str> {
    let start = field.find('<')?;
    let end = field[start..].find('>')? + start;
    Some(field[start + 1..end].trim())
}

/// Case-insensitive substring match of `query` against an author field.
pub fn matches(item_author: &str, query: &str) -> bool {
    item_author.to_lowercase().contains(&query.to_lowercase())
}

/// Path to our own config file, e.g. `~/.config/bug-catcher/config.toml`.
pub fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("bug-catcher").join("config.toml"))
}

pub fn load_stored() -> StoredConfig {
    let Some(path) = config_path() else {
        return StoredConfig::default();
    };
    match fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).unwrap_or_default(),
        Err(_) => StoredConfig::default(),
    }
}

/// Persist the fallback identity, creating the config directory if needed.
pub fn save_stored(cfg: &StoredConfig) -> Result<PathBuf, String> {
    let path = config_path().ok_or("could not determine a config directory for this OS")?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    let text = toml::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(path)
}

/// Read a single git config value, running git rooted at `dir`.
/// Returns `None` if git is missing, the key is unset, or the value is empty.
fn git_config(dir: &Path, key: &str) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["config", "--get", key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!val.is_empty()).then_some(val)
}

/// Resolve the current author, trying each source in priority order.
pub fn resolve(project_dir: &Path) -> Resolved {
    // 1. Explicit override for scripts/CI.
    if let Ok(val) = std::env::var("BUGS_AUTHOR") {
        let val = val.trim().to_string();
        if !val.is_empty() {
            return Resolved { field: val, source: "BUGS_AUTHOR env" };
        }
    }

    // 2. Reuse the project's git identity when available.
    if let Some(name) = git_config(project_dir, "user.name") {
        let email = git_config(project_dir, "user.email");
        return Resolved {
            field: format_identity(&name, email.as_deref()),
            source: "git config",
        };
    }

    // 3. Our own stored fallback identity.
    let stored = load_stored();
    if let Some(name) = stored.name.as_deref().filter(|n| !n.is_empty()) {
        return Resolved {
            field: format_identity(name, stored.email.as_deref()),
            source: "bug-catcher config",
        };
    }

    // 4. Last resort: the OS username.
    if let Ok(user) = std::env::var("USER").or_else(|_| std::env::var("USERNAME")) {
        if !user.is_empty() {
            return Resolved { field: user, source: "system username" };
        }
    }

    Resolved { field: "unknown".to_string(), source: "default" }
}
