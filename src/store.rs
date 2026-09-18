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
/// without diffing every item. Two equal fingerprints mean "nothing worth
/// reloading."
///
/// This records one entry *per file* rather than a count plus the newest mtime.
/// The summarized form had two blind spots that lose a change permanently
/// rather than merely delaying it, because once the poll decides nothing moved
/// it never looks again:
///
/// * An edit that doesn't advance the *maximum* mtime is invisible. Anything
///   that restores timestamps — `rsync -t`, `cp -p`, `tar -x`, a file-sync
///   client, a checkout from a backup — writes an item whose mtime is older
///   than some other item's, so the max never moves.
/// * An edit landing in the same timestamp tick as the previous read is
///   invisible, since mtime granularity is per-filesystem (nanoseconds on ext4
///   with 256-byte inodes, but one second with 128-byte inodes, two on exFAT,
///   and coarser still on some network mounts).
///
/// Per-file entries close both: any file whose size or mtime differs, and any
/// file added or removed, moves the fingerprint regardless of what the other
/// files did. Size comes free from the `stat` the mtime already needs. The one
/// remaining gap — an edit that preserves both size and mtime — would require
/// hashing every file on every tick, which isn't worth it on a poll loop.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct DirFingerprint {
    /// `(file name, byte length, mtime)` for each item file, sorted by name so
    /// the comparison doesn't depend on `read_dir` order — which is arbitrary
    /// and unstable across filesystems.
    entries: Vec<(String, u64, Option<SystemTime>)>,
}

/// A handle to an on-disk tracker database (a `.bugs` directory).
pub struct Store {
    root: PathBuf,
    items_dir: PathBuf,
}

impl Store {
    /// Create a new tracker rooted at `dir/.bugs`, initializing directories.
    pub fn init(dir: &Path) -> io::Result<Store> {
        let root = dir.join(DATA_DIR);
        let items_dir = root.join(ITEMS_SUBDIR);
        fs::create_dir_all(&items_dir)?;
        Ok(Store { root, items_dir })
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
                    root: candidate,
                });
            }
            cur = dir.parent();
        }
        None
    }

    /// The `.bugs` directory itself. Items live in a subdirectory of this;
    /// project-level configuration sits directly inside it.
    pub fn root(&self) -> &Path {
        &self.root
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

    /// A cheap [`DirFingerprint`] of the items directory: name, size and mtime
    /// for every item file. Cost is one `read_dir` plus a stat per file —
    /// trivial for a hand-sized tracker, so it's fine to call on a polling
    /// tick. Non-item files are skipped, so an editor's swap or backup file
    /// doesn't read as a change. A file whose metadata can't be read records a
    /// `None` mtime rather than dropping out, so it still counts toward
    /// add/remove detection.
    pub fn fingerprint(&self) -> DirFingerprint {
        let mut fp = DirFingerprint::default();
        let entries = match fs::read_dir(&self.items_dir) {
            Ok(e) => e,
            Err(_) => return fp,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let (len, modified) = match entry.metadata() {
                Ok(meta) => (meta.len(), meta.modified().ok()),
                Err(_) => (0, None),
            };
            fp.entries.push((name, len, modified));
        }
        // `read_dir` yields entries in whatever order the filesystem hands
        // back, which is not stable between calls on every filesystem.
        fp.entries.sort();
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
            remotes: Vec::new(),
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

    /// An edit that leaves the file count alone still has to move the
    /// fingerprint even when its mtime is *not* the newest in the directory —
    /// the case any timestamp-preserving copy (`rsync -t`, `cp -p`, `tar -x`,
    /// a sync client) produces. Summarizing to a max mtime lost these
    /// permanently, since the poll never revisits a directory it judged
    /// unchanged.
    #[test]
    fn edit_under_a_preserved_mtime_moves_the_fingerprint() {
        let root = temp_root("preserved-mtime");
        let store = Store::init(&root).unwrap();

        let mut first = item(1);
        store.save(&mut first).unwrap();
        // A second, newer item so #1 is not the one holding the max mtime.
        store.save(&mut item(2)).unwrap();
        let before = store.fingerprint();

        // Rewrite #1 with more content, then wind its mtime back to where it
        // was — the file is different, but no timestamp in the directory grew.
        let path = store.item_path(1);
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        first.title = "a substantially longer title than it had before".into();
        store.save(&mut first).unwrap();
        set_mtime(&path, stamp);

        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            stamp,
            "test precondition: the mtime really was restored"
        );
        assert_ne!(
            before,
            store.fingerprint(),
            "an edit hidden behind a preserved mtime must still be noticed"
        );

        fs::remove_dir_all(&root).ok();
    }

    /// The same guarantee where mtime granularity is too coarse to separate the
    /// edit from the previous read — one second on ext4 with 128-byte inodes,
    /// two on exFAT. Simulated by pinning the mtime, which is what a
    /// same-tick write looks like from `stat`.
    #[test]
    fn edit_within_one_mtime_tick_moves_the_fingerprint() {
        let root = temp_root("coarse-mtime");
        let store = Store::init(&root).unwrap();

        let mut only = item(1);
        store.save(&mut only).unwrap();
        let path = store.item_path(1);
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        let before = store.fingerprint();

        only.description = "a description added by another process".into();
        store.save(&mut only).unwrap();
        set_mtime(&path, stamp);

        assert_ne!(
            before,
            store.fingerprint(),
            "an edit inside a single mtime tick must still be noticed"
        );

        fs::remove_dir_all(&root).ok();
    }

    /// Files unrelated to the tracker must not read as changes, or an editor's
    /// swap file would spin the TUI through pointless reloads.
    #[test]
    fn unrelated_files_leave_the_fingerprint_alone() {
        let root = temp_root("unrelated");
        let store = Store::init(&root).unwrap();
        store.save(&mut item(1)).unwrap();
        let before = store.fingerprint();

        fs::write(store.items_dir.join(".1.toml.swp"), "vim swap").unwrap();
        fs::write(store.items_dir.join("notes.txt"), "scratch").unwrap();

        assert_eq!(
            before,
            store.fingerprint(),
            "non-item files must not trigger a reload"
        );

        fs::remove_dir_all(&root).ok();
    }

    /// Pin a file's mtime to `stamp`, so a test can stage a write that the
    /// filesystem's own timestamps would not distinguish.
    fn set_mtime(path: &Path, stamp: SystemTime) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(stamp).unwrap();
        file.sync_all().unwrap();
    }
}
