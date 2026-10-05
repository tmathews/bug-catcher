use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};

use crate::id::{self, ItemId};
use crate::model::Item;

/// Name of the data directory created in (or found above) the working dir.
pub const DATA_DIR: &str = ".bugs";
const ITEMS_SUBDIR: &str = "items";

/// File inside `.bugs` recording the on-disk format version.
const VERSION_FILE: &str = "version";

/// The format this build writes. 1 was integer ids (and had no version file);
/// 2 is UUID ids.
pub const FORMAT_VERSION: u32 = 2;

/// One item moved by [`Store::migrate`].
pub struct Migrated {
    pub legacy_id: u64,
    pub id: ItemId,
    pub title: String,
    /// The item was already on disk under its new id (migrated on another
    /// branch), so the two copies were combined rather than renamed.
    pub merged: bool,
}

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
        let store = Store { root, items_dir };
        // Re-running `init` over an old tracker mustn't claim it's current.
        if !store.root.join(VERSION_FILE).exists() && store.legacy_count() == 0 {
            store.write_version()?;
        }
        Ok(store)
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

    fn item_path(&self, id: &ItemId) -> PathBuf {
        self.items_dir.join(format!("{id}.toml"))
    }

    /// The on-disk format version: the number in `.bugs/version`, or 1 for a
    /// tracker from before that file existed (integer ids).
    pub fn format_version(&self) -> io::Result<u32> {
        match fs::read_to_string(self.root.join(VERSION_FILE)) {
            Ok(text) => text.trim().parse().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unreadable {}/{VERSION_FILE}: {:?}", self.root.display(), text.trim()),
                )
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(1),
            Err(e) => Err(e),
        }
    }

    fn write_version(&self) -> io::Result<()> {
        fs::write(self.root.join(VERSION_FILE), format!("{FORMAT_VERSION}\n"))
    }

    /// Load every item, oldest first.
    ///
    /// Old-style `<number>.toml` files load alongside new ones, under the id
    /// they will migrate to (see [`parse_item`]). If an item exists both ways —
    /// a branch from before the migration merged into one after it — the two
    /// copies are combined with [`Item::merge`], so callers only ever see each
    /// id once, and writing the item back finishes the migration.
    pub fn load_all(&self) -> io::Result<Vec<Item>> {
        let mut items: Vec<Item> = Vec::new();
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
            let item = parse_item(&path, &text).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("failed to parse {}: {e}", path.display()),
                )
            })?;
            match items.iter().position(|i| i.id == item.id) {
                Some(pos) => {
                    let existing = items.swap_remove(pos);
                    items.push(existing.merge(item));
                }
                None => items.push(item),
            }
        }
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        Ok(items)
    }

    /// Load a single item by id.
    pub fn load(&self, id: &ItemId) -> io::Result<Option<Item>> {
        Ok(self.load_all()?.into_iter().find(|i| &i.id == id))
    }

    /// Persist an item, stamping `updated_at`.
    pub fn save(&self, item: &mut Item) -> io::Result<()> {
        item.updated_at = Utc::now();
        self.write(item)
    }

    /// Write an item to its file as-is. An item read from an old-style file
    /// moves to its new name here, which is all migrating one item takes.
    fn write(&self, item: &mut Item) -> io::Result<()> {
        fs::write(self.item_path(&item.id), serialize(item)?)?;
        if let Some(old) = item.legacy_file.take() {
            remove_if_present(&old)?;
        }
        Ok(())
    }

    /// Write a brand-new item. Never overwrites: on the (astronomically
    /// unlikely) chance its id is already on disk, it draws a fresh one.
    pub fn create(&self, item: &mut Item) -> io::Result<()> {
        item.updated_at = Utc::now();
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.item_path(&item.id))
            {
                Ok(mut file) => return file.write_all(serialize(item)?.as_bytes()),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => item.id = ItemId::new(),
                Err(e) => return Err(e),
            }
        }
    }

    /// Delete an item by id — every file it lives in, old-style or new.
    /// Returns true if anything was removed.
    pub fn delete(&self, id: &ItemId) -> io::Result<bool> {
        let legacy = self.load(id)?.and_then(|i| i.legacy_file);
        let mut removed = remove_if_present(&self.item_path(id))?;
        if let Some(old) = legacy {
            removed |= remove_if_present(&old)?;
        }
        Ok(removed)
    }

    /// How many item files still use the old `<number>.toml` naming. Only
    /// looks at file names, so it's cheap enough to check on every command.
    pub fn legacy_count(&self) -> usize {
        let Ok(entries) = fs::read_dir(&self.items_dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|e| {
                let path = e.path();
                path.extension().and_then(|x| x.to_str()) == Some("toml")
                    && path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            })
            .count()
    }

    /// Move every old-style item file to its new id, and mark the tracker as
    /// the current format. With `dry_run`, only reports what would happen.
    ///
    /// Safe to run any number of times, on any branch: the new ids are derived
    /// from the old items rather than drawn at random, and an item that has
    /// already been migrated elsewhere is merged with, not duplicated.
    pub fn migrate(&self, dry_run: bool) -> io::Result<Vec<Migrated>> {
        let mut report = Vec::new();
        for mut item in self.load_all()? {
            if item.legacy_file.is_none() {
                continue;
            }
            report.push(Migrated {
                legacy_id: item.legacy_id.unwrap_or_default(),
                id: item.id,
                title: item.title.clone(),
                merged: self.item_path(&item.id).exists(),
            });
            if !dry_run {
                self.write(&mut item)?;
            }
        }
        if !dry_run {
            self.write_version()?;
        }
        Ok(report)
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

fn serialize(item: &Item) -> io::Result<String> {
    toml::to_string_pretty(item).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

fn remove_if_present(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Parse one item file, read from `path`.
///
/// A file from before the UUID migration has `id = <integer>`. It loads under
/// the id it migrates to ([`ItemId::from_legacy`]), with the number kept as
/// `legacy_id` and the file remembered in `legacy_file` so the next write
/// moves it.
pub fn parse_item(path: &Path, text: &str) -> Result<Item, String> {
    let mut table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let legacy = match table.get("id") {
        Some(toml::Value::Integer(n)) => {
            let n = u64::try_from(*n).map_err(|_| format!("negative id {n}"))?;
            let created: DateTime<Utc> = table
                .get("created_at")
                .cloned()
                .ok_or("missing created_at")?
                .try_into()
                .map_err(|e: toml::de::Error| e.to_string())?;
            let id = ItemId::from_legacy(n, created);
            table.insert("id".into(), toml::Value::String(id.to_string()));
            table.insert("legacy_id".into(), toml::Value::Integer(n as i64));
            true
        }
        _ => false,
    };
    let mut item: Item = table.try_into().map_err(|e: toml::de::Error| e.to_string())?;
    if legacy {
        item.legacy_file = Some(path.to_path_buf());
    }
    Ok(item)
}

/// Find the item a user means by `query`, the way they'd type it in a command:
///
/// * a prefix of the item's id (`k7q2`), optionally written `#k7q2`;
/// * the full id, or the id as a standard UUID;
/// * an old-style number (`7`, `#7`), matched against `legacy_id`.
///
/// Ambiguity is an error listing the candidates, never a guess.
pub fn resolve<'a>(items: &'a [Item], query: &str) -> Result<&'a Item, String> {
    let q = query.trim();
    let q = q.strip_prefix('#').unwrap_or(q);
    if q.is_empty() {
        return Err("empty item id".to_string());
    }
    let not_found = || format!("no item with id {query}");

    // Old numbers first: an all-digit query is far more likely to be a `#7`
    // from a commit message than a prefix, and abbreviations are never printed
    // all-digit (see `ItemId::short`), so the two can't be confused.
    if q.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(n) = q.parse::<u64>() {
            let hits: Vec<&Item> = items.iter().filter(|i| i.legacy_id == Some(n)).collect();
            match hits.len() {
                0 => {}
                1 => return Ok(hits[0]),
                _ => {
                    return Err(candidates(
                        items,
                        &hits,
                        &format!(
                            "#{n} was used by more than one item before ids became unique; pick one:"
                        ),
                    ))
                }
            }
        }
    }

    if let Ok(id) = q.parse::<ItemId>() {
        if let Some(item) = items.iter().find(|i| i.id == id) {
            return Ok(item);
        }
    }

    let prefix = id::normalize(q).ok_or_else(not_found)?;
    let hits: Vec<&Item> = items
        .iter()
        .filter(|i| i.id.to_string().starts_with(&prefix))
        .collect();
    match hits.len() {
        0 => Err(not_found()),
        1 => Ok(hits[0]),
        _ => Err(candidates(
            items,
            &hits,
            &format!("id '{q}' matches more than one item; use more characters:"),
        )),
    }
}

fn candidates(items: &[Item], hits: &[&Item], headline: &str) -> String {
    let len = id::abbrev_len(items.iter().map(|i| &i.id));
    let mut out = headline.to_string();
    for item in hits {
        out.push_str(&format!("\n  #{}  {}", item.id.short(len), item.title));
    }
    out
}

#[cfg(test)]
mod fingerprint_tests {
    use super::*;
    use crate::model::{Item, Kind};
    use std::env;

    fn item(n: u64) -> Item {
        Item::new(Kind::Bug, format!("item {n}"), String::new())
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
        let mut second = item(2);
        store.save(&mut second).unwrap();
        let two = store.fingerprint();
        assert_ne!(one, two, "a second file must change the fingerprint");

        // Deleting returns to the one-item count (and thus a different print).
        store.delete(&second.id).unwrap();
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
        let path = store.item_path(&first.id);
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
        let path = store.item_path(&only.id);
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

#[cfg(test)]
mod id_tests {
    use super::*;
    use crate::model::{Item, Kind, Note};
    use std::env;

    fn temp_store(tag: &str) -> (PathBuf, Store) {
        let dir = env::temp_dir().join(format!("bugcat-id-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let store = Store::init(&dir).unwrap();
        (dir, store)
    }

    /// An item file as the integer-id format wrote it.
    fn write_legacy(store: &Store, n: u64, title: &str, created: &str) -> PathBuf {
        let path = store.items_dir.join(format!("{n}.toml"));
        fs::write(
            &path,
            format!(
                "id = {n}\nkind = \"bug\"\ntitle = \"{title}\"\nstate = \"open\"\n\
                 created_at = \"{created}\"\nupdated_at = \"{created}\"\n"
            ),
        )
        .unwrap();
        path
    }

    fn files(store: &Store) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&store.items_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn resolves_prefixes_full_ids_uuids_and_old_numbers() {
        let mut a = Item::new(Kind::Bug, "a".into(), String::new());
        a.id = "k7q2c9fhw4tam1x8v0bd3r6pzm".parse().unwrap();
        a.legacy_id = Some(7);
        let mut b = Item::new(Kind::Bug, "b".into(), String::new());
        b.id = "k7x90000000000000000000000".parse().unwrap();
        let items = vec![a.clone(), b.clone()];

        assert_eq!(resolve(&items, "k7q").unwrap().id, a.id);
        assert_eq!(resolve(&items, "#K7Q2").unwrap().id, a.id, "case and # don't matter");
        assert_eq!(resolve(&items, &a.id.to_string()).unwrap().id, a.id);
        assert_eq!(resolve(&items, &a.id.uuid().to_string()).unwrap().id, a.id);
        assert_eq!(resolve(&items, "7").unwrap().id, a.id);
        assert_eq!(resolve(&items, "#7").unwrap().id, a.id);

        let err = resolve(&items, "k7").unwrap_err();
        assert!(err.contains("more than one") && err.contains("a") && err.contains("b"), "{err}");
        assert!(resolve(&items, "zz").unwrap_err().contains("no item"));
        assert!(resolve(&items, "8").unwrap_err().contains("no item"));
        assert!(resolve(&items, "").is_err());
    }

    #[test]
    fn an_old_number_two_items_shared_is_ambiguous() {
        let mut a = Item::new(Kind::Bug, "from laptop".into(), String::new());
        a.legacy_id = Some(7);
        let mut b = Item::new(Kind::Bug, "from desktop".into(), String::new());
        b.legacy_id = Some(7);
        let err = resolve(&[a, b], "7").unwrap_err();
        assert!(err.contains("from laptop") && err.contains("from desktop"), "{err}");
    }

    #[test]
    fn create_never_overwrites() {
        let (dir, store) = temp_store("create");
        let mut first = Item::new(Kind::Bug, "first".into(), String::new());
        store.create(&mut first).unwrap();
        let mut second = Item::new(Kind::Bug, "second".into(), String::new());
        second.id = first.id;
        store.create(&mut second).unwrap();
        assert_ne!(second.id, first.id, "a clashing id is redrawn");
        assert_eq!(store.load(&first.id).unwrap().unwrap().title, "first");
        assert_eq!(store.load_all().unwrap().len(), 2);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn old_and_new_files_load_together_and_migrate() {
        let (dir, store) = temp_store("migrate");
        fs::remove_file(store.root.join(VERSION_FILE)).unwrap();
        let t = "2026-07-12T22:43:19.966292556Z";
        write_legacy(&store, 1, "old one", t);
        let mut fresh = Item::new(Kind::Todo, "new one".into(), String::new());
        store.create(&mut fresh).unwrap();

        assert_eq!(store.format_version().unwrap(), 1);
        assert_eq!(store.legacy_count(), 1);
        let items = store.load_all().unwrap();
        assert_eq!(items.len(), 2);
        let old = items.iter().find(|i| i.legacy_id == Some(1)).unwrap();
        let created = DateTime::parse_from_rfc3339(t).unwrap().with_timezone(&Utc);
        assert_eq!(old.id, ItemId::from_legacy(1, created));

        let dry = store.migrate(true).unwrap();
        assert_eq!(dry.len(), 1);
        assert_eq!(store.legacy_count(), 1, "a dry run touches nothing");

        let done = store.migrate(false).unwrap();
        assert_eq!(done.len(), 1);
        assert!(!done[0].merged);
        assert_eq!(store.legacy_count(), 0);
        assert_eq!(store.format_version().unwrap(), FORMAT_VERSION);
        let migrated = store.load(&old.id).unwrap().unwrap();
        assert_eq!(migrated.title, "old one");
        assert_eq!(migrated.legacy_id, Some(1));
        assert_eq!(migrated.updated_at, old.updated_at, "migrating isn't an edit");
        assert_eq!(files(&store).len(), 2);

        assert!(store.migrate(false).unwrap().is_empty(), "re-running is a no-op");
        fs::remove_dir_all(&dir).ok();
    }

    /// A branch from before the migration still has `3.toml`, with a note
    /// added there; merged into a migrated main, both copies are on disk.
    #[test]
    fn a_reappearing_old_file_is_merged_not_duplicated() {
        let (dir, store) = temp_store("remerge");
        let t = "2026-07-12T22:43:19.966292556Z";
        let old_path = write_legacy(&store, 3, "shared", t);
        let before = fs::read_to_string(&old_path).unwrap();
        store.migrate(false).unwrap();

        // Main adds a note to the migrated copy...
        let id = store.load_all().unwrap()[0].id;
        let mut on_main = store.load(&id).unwrap().unwrap();
        on_main.notes.push(Note {
            timestamp: Utc::now(),
            author: String::new(),
            body: "from main".into(),
        });
        store.save(&mut on_main).unwrap();

        // ...and the old branch's copy, with its own note, comes back.
        fs::write(
            &old_path,
            format!("{before}\n[[notes]]\ntimestamp = \"{t}\"\nbody = \"from old branch\"\n"),
        )
        .unwrap();

        let items = store.load_all().unwrap();
        assert_eq!(items.len(), 1, "one item, not two");
        assert_eq!(items[0].notes.len(), 2);

        let report = store.migrate(false).unwrap();
        assert_eq!(report.len(), 1);
        assert!(report[0].merged);
        assert_eq!(files(&store), vec![format!("{id}.toml")]);
        let bodies: Vec<_> = store.load(&id).unwrap().unwrap().notes.into_iter().map(|n| n.body).collect();
        assert_eq!(bodies, ["from old branch", "from main"]);
        fs::remove_dir_all(&dir).ok();
    }

    /// Two branches both filed a #7 under the old scheme — the collision this
    /// whole change exists for. Migration has to keep both.
    #[test]
    fn colliding_old_numbers_get_distinct_ids() {
        let (dir, store) = temp_store("collide");
        write_legacy(&store, 7, "laptop's #7", "2026-07-12T22:43:19Z");
        // The other branch's #7 arrives under a different name (a rename
        // made while resolving the merge conflict).
        let other = write_legacy(&store, 77, "desktop's #7", "2026-07-13T09:00:00Z");
        let text = fs::read_to_string(&other).unwrap().replace("id = 77", "id = 7");
        fs::write(&other, text).unwrap();

        store.migrate(false).unwrap();
        let items = store.load_all().unwrap();
        assert_eq!(items.len(), 2);
        assert_ne!(items[0].id, items[1].id);
        assert!(resolve(&items, "7").unwrap_err().contains("more than one"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn deleting_an_unmigrated_item_removes_its_old_file() {
        let (dir, store) = temp_store("delete");
        write_legacy(&store, 2, "doomed", "2026-07-12T22:43:19Z");
        let id = store.load_all().unwrap()[0].id;
        assert!(store.delete(&id).unwrap());
        assert!(files(&store).is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn saving_an_unmigrated_item_moves_it() {
        let (dir, store) = temp_store("lazy");
        write_legacy(&store, 4, "touched", "2026-07-12T22:43:19Z");
        let mut item = store.load_all().unwrap().remove(0);
        item.title = "edited".into();
        store.save(&mut item).unwrap();
        assert_eq!(files(&store), vec![format!("{}.toml", item.id)]);
        assert_eq!(store.load(&item.id).unwrap().unwrap().legacy_id, Some(4));
        fs::remove_dir_all(&dir).ok();
    }
}
