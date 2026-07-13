use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::Utc;

use crate::model::Item;

/// Name of the data directory created in (or found above) the working dir.
pub const DATA_DIR: &str = ".bugs";
const ITEMS_SUBDIR: &str = "items";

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
}
