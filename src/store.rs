use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::Utc;

use crate::model::Item;

/// Name of the data directory created in (or found above) the working dir.
pub const DATA_DIR: &str = ".bugs";
const ITEMS_SUBDIR: &str = "items";

/// A cheap summary of the items directory, used to notice when something on
/// disk changed (a CLI command in another terminal, a second TUI, a `git pull`)
/// without diffing every item. Additions and deletions move `count`; an in-place
/// edit bumps `latest`. Two equal fingerprints mean "nothing worth reloading."
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct DirFingerprint {
    count: usize,
    latest: Option<SystemTime>,
}

/// A handle to an on-disk tracker database (a `.bugs` directory).
pub struct Store {
    items_dir: PathBuf,
}

impl Store {
    /// Create a new tracker rooted at `dir/.bugs`, initializing directories.
    pub fn init(dir: &Path) -> io::Result<Store> {
        let items_dir = dir.join(DATA_DIR).join(ITEMS_SUBDIR);
        fs::create_dir_all(&items_dir)?;
        Ok(Store { items_dir })
    }

    /// Locate an existing `.bugs` directory by walking up from `start`.
    /// Returns `None` if no tracker has been initialized.
    pub fn discover(start: &Path) -> Option<Store> {
        let mut cur: Option<&Path> = Some(start);
        while let Some(dir) = cur {
            let candidate = dir.join(DATA_DIR);
            if candidate.is_dir() {
                return Some(Store {
                    items_dir: candidate.join(ITEMS_SUBDIR),
                });
            }
            cur = dir.parent();
        }
        None
    }

    fn item_path(&self, id: u64) -> PathBuf {
        self.items_dir.join(format!("{id}.toml"))
    }

    /// Load every item, sorted by id ascending.
    pub fn load_all(&self) -> io::Result<Vec<Item>> {
        let mut items = Vec::new();
        let entries = match fs::read_dir(&self.items_dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(items),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let text = fs::read_to_string(&path)?;
            match toml::from_str::<Item>(&text) {
                Ok(item) => items.push(item),
                Err(e) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("failed to parse {}: {e}", path.display()),
                    ))
                }
            }
        }
        items.sort_by_key(|i| i.id);
        Ok(items)
    }

    /// Load a single item by id.
    pub fn load(&self, id: u64) -> io::Result<Option<Item>> {
        let path = self.item_path(id);
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str::<Item>(&text)
                .map(Some)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Persist an item, stamping `updated_at`.
    pub fn save(&self, item: &mut Item) -> io::Result<()> {
        item.updated_at = Utc::now();
        let text = toml::to_string_pretty(item)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        fs::write(self.item_path(item.id), text)
    }

    /// Delete an item by id. Returns true if a file was removed.
    pub fn delete(&self, id: u64) -> io::Result<bool> {
        let path = self.item_path(id);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Compute the next id: one past the current maximum on disk.
    pub fn next_id(&self) -> io::Result<u64> {
        let max = self.load_all()?.iter().map(|i| i.id).max().unwrap_or(0);
        Ok(max + 1)
    }

    /// A cheap [`DirFingerprint`] of the items directory: the number of item
    /// files and the newest mtime among them (and the directory itself, so an
    /// add or delete registers even where a file's own mtime wouldn't). Cost is
    /// one `read_dir` plus a stat per file — trivial for a hand-sized tracker,
    /// so it's fine to call on a polling tick. All errors degrade to a smaller
    /// fingerprint rather than failing; a genuine change still moves it.
    pub fn fingerprint(&self) -> DirFingerprint {
        let mut fp = DirFingerprint::default();
        if let Ok(m) = fs::metadata(&self.items_dir).and_then(|meta| meta.modified()) {
            fp.latest = Some(m);
        }
        let entries = match fs::read_dir(&self.items_dir) {
            Ok(e) => e,
            Err(_) => return fp,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            fp.count += 1;
            if let Ok(m) = entry.metadata().and_then(|meta| meta.modified()) {
                fp.latest = Some(fp.latest.map_or(m, |cur| cur.max(m)));
            }
        }
        fp
    }
}

#[cfg(test)]
mod fingerprint_tests {
    use super::*;
    use crate::model::{Item, Kind, State};
    use std::env;

    fn item(id: u64) -> Item {
        let now = Utc::now();
        Item {
            id,
            kind: Kind::Bug,
            title: format!("item {id}"),
            description: String::new(),
            author: String::new(),
            severity: None,
            state: State::Open,
            resolution: None,
            created_at: now,
            updated_at: now,
            notes: Vec::new(),
        }
    }

    /// A fresh temp directory unique to this test run.
    fn temp_root(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("bugcat-fp-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        dir
    }

    #[test]
    fn count_moves_the_fingerprint() {
        let root = temp_root("count");
        let store = Store::init(&root).unwrap();

        // Empty tracker vs one holding an item: distinct fingerprints.
        let empty = store.fingerprint();
        store.save(&mut item(1)).unwrap();
        let one = store.fingerprint();
        assert_ne!(empty, one, "adding a file must change the fingerprint");

        // A second item moves it again.
        store.save(&mut item(2)).unwrap();
        let two = store.fingerprint();
        assert_ne!(one, two, "a second file must change the fingerprint");

        // Deleting returns to the one-item count (and thus a different print).
        store.delete(2).unwrap();
        assert_ne!(two, store.fingerprint(), "deleting must change the fingerprint");

        // Recomputing over an unchanged directory is stable.
        assert_eq!(store.fingerprint(), store.fingerprint());

        fs::remove_dir_all(&root).ok();
    }
}
