//! In-memory buffer for recent writes (memtable).
//!
//! The memtable holds entries that haven't been flushed to segments yet.
//! It uses a BTreeMap for O(log n) operations and sorted iteration.

use std::collections::BTreeMap;

use crate::types::entry::PkEntry;
use crate::types::pk::PrimaryKey;

/// In-memory table of PK entries.
///
/// Uses BTreeMap to maintain sort order (needed for flush to segment).
pub struct Memtable {
    /// Entries keyed by primary key.
    /// For duplicate keys, we keep the one with highest seq.
    entries: BTreeMap<PrimaryKey, PkEntry>,

    /// Approximate size in bytes.
    size_bytes: usize,
}

impl Memtable {
    /// Create a new empty memtable.
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            size_bytes: 0,
        }
    }

    /// Insert or update an entry.
    ///
    /// If an entry with the same pk exists, it's replaced only if
    /// the new entry has a higher sequence number.
    pub fn insert(&mut self, entry: PkEntry) {
        let pk = entry.pk().clone();
        let entry_size = Self::estimate_entry_size(&entry);

        match self.entries.get(&pk) {
            Some(existing) if existing.seq() >= entry.seq() => {
                // Existing entry is newer or same, ignore
                return;
            }
            Some(existing) => {
                // Remove old entry size
                self.size_bytes -= Self::estimate_entry_size(existing);
            }
            None => {}
        }

        self.size_bytes += entry_size;
        self.entries.insert(pk, entry);
    }

    /// Get an entry by primary key.
    pub fn get(&self, pk: &PrimaryKey) -> Option<&PkEntry> {
        self.entries.get(pk)
    }

    /// Check if the memtable contains a key.
    pub fn contains(&self, pk: &PrimaryKey) -> bool {
        self.entries.contains_key(pk)
    }

    /// Get the number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Check if the memtable is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Get approximate size in bytes.
    pub fn size_bytes(&self) -> usize {
        self.size_bytes
    }

    /// Drain all entries in sorted order (for flush).
    ///
    /// Consumes the memtable contents.
    pub fn drain_sorted(&mut self) -> Vec<PkEntry> {
        self.size_bytes = 0;
        std::mem::take(&mut self.entries)
            .into_values()
            .collect()
    }

    /// Clear the memtable.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.size_bytes = 0;
    }

    /// Estimate size of an entry in bytes.
    fn estimate_entry_size(entry: &PkEntry) -> usize {
        // pk bytes + SmallVec overhead + file_id + row_pos + seq + flags
        entry.pk().len() + 24 + 8 + 8 + 8 + 1
    }
}

impl Default for Memtable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_insert_and_get() {
        let mut mt = Memtable::new();

        let entry = PkEntry::new(PrimaryKey::new(b"key1"), 1, 10, 1);
        mt.insert(entry);

        let pk = PrimaryKey::new(b"key1");
        let result = mt.get(&pk);
        assert!(result.is_some());
        assert_eq!(result.unwrap().file_id(), 1);
    }

    #[test]
    fn test_newer_entry_wins() {
        let mut mt = Memtable::new();

        let old = PkEntry::new(PrimaryKey::new(b"key"), 1, 10, 1);
        let new = PkEntry::new(PrimaryKey::new(b"key"), 2, 20, 2);

        mt.insert(old);
        mt.insert(new);

        let pk = PrimaryKey::new(b"key");
        let result = mt.get(&pk).unwrap();
        assert_eq!(result.seq(), 2);
        assert_eq!(result.file_id(), 2);
    }

    #[test]
    fn test_older_entry_ignored() {
        let mut mt = Memtable::new();

        let new = PkEntry::new(PrimaryKey::new(b"key"), 2, 20, 2);
        let old = PkEntry::new(PrimaryKey::new(b"key"), 1, 10, 1);

        mt.insert(new);
        mt.insert(old); // Should be ignored

        let pk = PrimaryKey::new(b"key");
        let result = mt.get(&pk).unwrap();
        assert_eq!(result.seq(), 2);
    }

    #[test]
    fn test_drain_sorted() {
        let mut mt = Memtable::new();

        mt.insert(PkEntry::new(PrimaryKey::new(b"c"), 3, 30, 3));
        mt.insert(PkEntry::new(PrimaryKey::new(b"a"), 1, 10, 1));
        mt.insert(PkEntry::new(PrimaryKey::new(b"b"), 2, 20, 2));

        let entries = mt.drain_sorted();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].pk().as_bytes(), b"a");
        assert_eq!(entries[1].pk().as_bytes(), b"b");
        assert_eq!(entries[2].pk().as_bytes(), b"c");

        assert!(mt.is_empty());
    }

    #[test]
    fn test_size_tracking() {
        let mut mt = Memtable::new();
        assert_eq!(mt.size_bytes(), 0);

        mt.insert(PkEntry::new(PrimaryKey::new(b"key"), 1, 10, 1));
        assert!(mt.size_bytes() > 0);

        let size_before = mt.size_bytes();
        mt.insert(PkEntry::new(PrimaryKey::new(b"key2"), 2, 20, 2));
        assert!(mt.size_bytes() > size_before);
    }

    #[test]
    fn test_tombstone() {
        let mut mt = Memtable::new();

        mt.insert(PkEntry::new(PrimaryKey::new(b"key"), 1, 10, 1));
        mt.insert(PkEntry::tombstone(PrimaryKey::new(b"key"), 2));

        let pk = PrimaryKey::new(b"key");
        let result = mt.get(&pk).unwrap();
        assert!(result.is_tombstone());
    }
}
