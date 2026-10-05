//! Item identifiers.
//!
//! An item's id is a UUID, so any number of branches, machines and people can
//! file items at once without coordinating and never hand out the same one.
//! The old scheme — one past the highest number on disk — collided as soon as
//! two branches each filed "the next" item.
//!
//! On disk and on screen a UUID is spelled as 26 lowercase base32 characters
//! (Crockford's alphabet, which drops `i l o u` so ids can't be misread), not
//! the 36-character hex form. Nobody has to type all 26: like git hashes, any
//! unique prefix names an item, and listings print the shortest prefix that is
//! unique across the tracker (see [`abbrev_len`]).

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Crockford base32, lowercased.
const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// Characters in a full id: 128 bits at 5 bits a character, rounded up.
pub const LEN: usize = 26;

/// Shortest abbreviation ever printed, however few items a tracker holds, so
/// an id typed from a listing keeps working as the tracker grows a little.
pub const MIN_ABBREV: usize = 4;

/// Namespace for the UUIDv5s that migrated items get. Fixed forever: changing
/// it would give the same legacy item a different id on every machine that
/// migrated after the change.
const LEGACY_NAMESPACE: Uuid = Uuid::from_u128(0x6b1c_0f57_3c8e_4d4a_9a0e_52b6_0b1d_e7a1);

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(Uuid);

impl ItemId {
    /// A fresh random (v4) id.
    pub fn new() -> ItemId {
        ItemId(Uuid::new_v4())
    }

    /// The id an item numbered `n` under the old scheme migrates to.
    ///
    /// Deterministic, so every branch and machine that migrates the same item
    /// lands on the same id, and migrating twice never duplicates anything.
    /// The creation time is mixed in because the old numbers collided: two
    /// different items that were both `#7` on different branches were created
    /// at different moments, so they come out with different ids.
    pub fn from_legacy(n: u64, created_at: DateTime<Utc>) -> ItemId {
        let name = format!(
            "legacy:{n}:{}",
            created_at.to_rfc3339_opts(SecondsFormat::Nanos, true)
        );
        ItemId(Uuid::new_v5(&LEGACY_NAMESPACE, name.as_bytes()))
    }

    /// The canonical hyphenated UUID, for anything outside this tool.
    pub fn uuid(&self) -> Uuid {
        self.0
    }

    /// The id cut to `len` characters for display. An abbreviation made only of
    /// digits would read as an old-style number (which `bugs show 7` looks up
    /// as a legacy id), so it is lengthened until it includes a letter.
    pub fn short(&self, len: usize) -> String {
        let full = self.to_string();
        let mut end = len.clamp(1, LEN);
        while end < LEN && full[..end].bytes().all(|b| b.is_ascii_digit()) {
            end += 1;
        }
        full[..end].to_string()
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Left-aligned: the first 25 characters carry 125 bits and the last
        // carries the final 3, padded with two zero bits. Putting the padding
        // at the end rather than the front keeps the leading character a full
        // 5 bits of randomness, which is what short prefixes are made of.
        let v = self.0.as_u128();
        let mut out = String::with_capacity(LEN);
        for i in 0..LEN - 1 {
            out.push(ALPHABET[((v >> (123 - 5 * i)) & 31) as usize] as char);
        }
        out.push(ALPHABET[((v & 0b111) << 2) as usize] as char);
        f.write_str(&out)
    }
}

impl fmt::Debug for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ItemId({self})")
    }
}

impl FromStr for ItemId {
    type Err = String;

    /// Parses the 26-character base32 form, or a standard UUID (hyphenated or
    /// not) pasted from elsewhere.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.len() != LEN {
            return Uuid::parse_str(s)
                .map(ItemId)
                .map_err(|_| format!("'{s}' is not an item id"));
        }
        let digits = normalize(s).ok_or_else(|| format!("'{s}' is not an item id"))?;
        let mut v: u128 = 0;
        for (i, b) in digits.bytes().enumerate() {
            let d = ALPHABET.iter().position(|&a| a == b).unwrap() as u128;
            if i < LEN - 1 {
                v = (v << 5) | d;
            } else {
                // Only 3 of the last character's 5 bits are real; the padding
                // must be zero or two spellings would name one id.
                if d & 0b11 != 0 {
                    return Err(format!("'{s}' is not an item id"));
                }
                v = (v << 3) | (d >> 2);
            }
        }
        Ok(ItemId(Uuid::from_u128(v)))
    }
}

impl Serialize for ItemId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ItemId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Fold user input onto the id alphabet the way Crockford base32 intends:
/// case-insensitive, with the easily-confused `i`/`l` read as `1` and `o` as
/// `0`. `None` if anything else is outside the alphabet.
pub fn normalize(s: &str) -> Option<String> {
    s.chars()
        .map(|c| match c.to_ascii_lowercase() {
            'i' | 'l' => Some('1'),
            'o' => Some('0'),
            c if ALPHABET.contains(&(c as u8)) && c.is_ascii() => Some(c),
            _ => None,
        })
        .collect()
}

/// How many characters to print ids at: the shortest length at which every id
/// in `ids` is distinct, and never less than [`MIN_ABBREV`]. One length for
/// the whole tracker keeps listing columns aligned.
pub fn abbrev_len<'a>(ids: impl IntoIterator<Item = &'a ItemId>) -> usize {
    let mut spelled: Vec<String> = ids.into_iter().map(|id| id.to_string()).collect();
    spelled.sort();
    spelled.dedup();
    let longest_shared = spelled
        .windows(2)
        .map(|w| {
            w[0].bytes()
                .zip(w[1].bytes())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()
        .unwrap_or(0);
    (longest_shared + 1).clamp(MIN_ABBREV, LEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_base32() {
        for _ in 0..200 {
            let id = ItemId::new();
            let text = id.to_string();
            assert_eq!(text.len(), LEN);
            assert_eq!(text.parse::<ItemId>().unwrap(), id);
        }
        for v in [0u128, u128::MAX, 1, 1 << 127] {
            let id = ItemId(Uuid::from_u128(v));
            assert_eq!(id.to_string().parse::<ItemId>().unwrap(), id);
        }
    }

    #[test]
    fn the_leading_character_uses_the_whole_alphabet() {
        // Top five bits all set → the last alphabet character, which a
        // front-padded encoding could never produce.
        let id = ItemId(Uuid::from_u128(u128::MAX));
        assert!(id.to_string().starts_with('z'));
        assert!(
            id.to_string().ends_with('w'),
            "last char holds 3 bits + 2 zero pad"
        );
    }

    #[test]
    fn accepts_a_canonical_uuid_and_crockford_lookalikes() {
        let id = ItemId::new();
        assert_eq!(id.uuid().to_string().parse::<ItemId>().unwrap(), id);
        assert_eq!(
            id.uuid().simple().to_string().parse::<ItemId>().unwrap(),
            id
        );
        assert_eq!(id.to_string().to_uppercase().parse::<ItemId>().unwrap(), id);
        assert_eq!(normalize("Lo1I").as_deref(), Some("1011"));
        assert_eq!(normalize("k7u"), None, "u is not in the alphabet");
    }

    #[test]
    fn rejects_nonzero_padding() {
        let mut text = ItemId::new().to_string();
        text.pop();
        text.push('1');
        assert!(text.parse::<ItemId>().is_err());
    }

    #[test]
    fn legacy_ids_are_deterministic_and_separate_collisions() {
        let t = DateTime::parse_from_rfc3339("2026-07-12T22:43:19.966292556Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(ItemId::from_legacy(7, t), ItemId::from_legacy(7, t));
        assert_ne!(ItemId::from_legacy(7, t), ItemId::from_legacy(8, t));
        let later = t + chrono::Duration::nanoseconds(1);
        assert_ne!(
            ItemId::from_legacy(7, t),
            ItemId::from_legacy(7, later),
            "two different items that both became #7 must not merge"
        );
        assert_eq!(ItemId::from_legacy(7, t).uuid().get_version_num(), 5);
    }

    #[test]
    fn abbreviates_to_the_shortest_unique_length() {
        let a: ItemId = "k7q2c9fhw4tam1x8v0bd3r6pzm".parse().unwrap();
        let b: ItemId = "k7q2c0000000000000000000000"
            .get(..LEN)
            .unwrap()
            .parse()
            .unwrap();
        let c: ItemId = "m3xa0000000000000000000000".parse().unwrap();
        assert_eq!(abbrev_len([&a, &c]), MIN_ABBREV);
        assert_eq!(
            abbrev_len([&a, &b, &c]),
            6,
            "k7q2c shared, so six characters"
        );
        assert_eq!(abbrev_len([]), MIN_ABBREV);
        assert_eq!(abbrev_len([&a, &a]), MIN_ABBREV, "duplicates don't count");
    }

    #[test]
    fn an_all_digit_abbreviation_is_lengthened() {
        let id: ItemId = "12345a0000000000000000000000"
            .get(..LEN)
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(id.short(4), "12345a");
        let lettered: ItemId = "k2340000000000000000000000".parse().unwrap();
        assert_eq!(lettered.short(4), "k234");
    }
}
