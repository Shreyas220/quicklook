//! PkEntry - the core data structure of the index.
//!
//! Design decisions:
//!
//! 1. Separate struct, not tuple - Makes code self-documenting.
//!    `entry.file_id` is clearer than `entry.1`.
//!
//! 2. file_id is u64 - Consumer provides opaque ID, not string path.
//!    8 bytes vs 60-100 bytes per entry. At billions of entries, this matters.
//!
//! 3. row_pos is u64 - Supports files up to 2^64 rows.
//!    u32 would limit to 4B rows per file. Not enough for large parquet files.
//!
//! 4. seq is u64 - Global monotonic sequence number.
//!    Used to determine "newest" entry when same pk appears multiple times.
//!    Higher seq = newer = wins in lookup.
//!
//! 5. is_tombstone flag - Explicit delete marker.
//!    When true, file_id and row_pos are meaningless (set to 0).
//!    Lookup returns None for tombstoned keys.
//!
//! Memory layout (approximate):
//!   - pk: 16-24 bytes (SmallVec overhead + inline bytes)
//!   - file_id: 8 bytes
//!   - row_pos: 8 bytes
//!   - seq: 8 bytes
//!   - is_tombstone: 1 byte (but aligned to 8)
//!   Total: ~48 bytes per entry (matching our back-of-envelope estimate)

use crate::types::pk::PrimaryKey;
use std::cmp::Ordering;

/// An entry in the PK index.
///
/// Represents either:
/// - A mapping from pk to (file_id, row_pos) location
/// - A tombstone indicating the pk has been deleted
///
/// # Examples
///
/// ```
/// use pk_index::{PrimaryKey, PkEntry};
///
/// // Create a normal entry
/// let entry = PkEntry::new(
///     PrimaryKey::new(b"user_123"),
///     42,     // file_id
///     1000,   // row_pos
///     1,      // seq
/// );
/// assert!(!entry.is_tombstone());
///
/// // Create a tombstone (delete marker)
/// let tombstone = PkEntry::tombstone(
///     PrimaryKey::new(b"user_123"),
///     2,      // seq (higher than original)
/// );
/// assert!(tombstone.is_tombstone());
/// ```
#[derive(Clone, Debug)]
pub struct PkEntry {
    /// The primary key.
    pk: PrimaryKey,

    /// The file identifier.
    /// Opaque u64 provided by consumer. Meaningless if is_tombstone is true.
    file_id: u64,

    /// The row position within the file.
    /// Zero-indexed. Meaningless if is_tombstone is true.
    row_pos: u64,

    /// Sequence number for ordering.
    /// Higher sequence = newer entry = wins in lookups.
    /// Monotonically increasing across all writes to the index.
    seq: u64,

    /// Whether this is a tombstone (delete marker).
    /// If true, this entry means "pk was deleted as of seq".
    /// Lookup returns None for tombstoned keys.
    is_tombstone: bool,
}

impl PkEntry {
    /// Create a new entry mapping pk to (file_id, row_pos).
    ///
    /// # Arguments
    /// * `pk` - The primary key
    /// * `file_id` - Opaque file identifier from consumer
    /// * `row_pos` - Row position within the file
    /// * `seq` - Sequence number for ordering
    pub fn new(pk: PrimaryKey, file_id: u64, row_pos: u64, seq: u64) -> Self {
        Self {
            pk,
            file_id,
            row_pos,
            seq,
            is_tombstone: false,
        }
    }

    /// Create a tombstone entry (delete marker).
    ///
    /// A tombstone shadows any earlier entry for the same pk.
    /// file_id and row_pos are set to 0 (meaningless).
    ///
    /// # Arguments
    /// * `pk` - The primary key being deleted
    /// * `seq` - Sequence number (must be higher than the entry being deleted)
    pub fn tombstone(pk: PrimaryKey, seq: u64) -> Self {
        Self {
            pk,
            file_id: 0,
            row_pos: 0,
            seq,
            is_tombstone: true,
        }
    }

    /// Get the primary key.
    #[inline]
    pub fn pk(&self) -> &PrimaryKey {
        &self.pk
    }

    /// Get the file ID.
    /// Returns 0 if this is a tombstone.
    #[inline]
    pub fn file_id(&self) -> u64 {
        self.file_id
    }

    /// Get the row position.
    /// Returns 0 if this is a tombstone.
    #[inline]
    pub fn row_pos(&self) -> u64 {
        self.row_pos
    }

    /// Get the sequence number.
    #[inline]
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Check if this is a tombstone (delete marker).
    #[inline]
    pub fn is_tombstone(&self) -> bool {
        self.is_tombstone
    }

    /// Get the bucket this entry belongs to.
    ///
    /// Delegates to the primary key's bucket calculation.
    #[inline]
    pub fn bucket(&self, num_buckets: usize) -> usize {
        self.pk.bucket(num_buckets)
    }

    /// Compare by pk only (for sorting in segments).
    ///
    /// Segments are sorted by pk for binary search.
    /// This method compares only the pk, ignoring other fields.
    pub fn cmp_by_pk(&self, other: &Self) -> Ordering {
        self.pk.cmp(&other.pk)
    }

    /// Compare by pk first, then by seq descending (for deduplication).
    ///
    /// Used during compaction to group by pk and take highest seq.
    /// Same pk? Higher seq comes first (is "less" in sort order).
    pub fn cmp_by_pk_then_seq_desc(&self, other: &Self) -> Ordering {
        match self.pk.cmp(&other.pk) {
            Ordering::Equal => other.seq.cmp(&self.seq), // Descending seq
            ord => ord,
        }
    }
}

// PartialEq: Two entries are equal if all fields match.
impl PartialEq for PkEntry {
    fn eq(&self, other: &Self) -> bool {
        self.pk == other.pk
            && self.file_id == other.file_id
            && self.row_pos == other.row_pos
            && self.seq == other.seq
            && self.is_tombstone == other.is_tombstone
    }
}

impl Eq for PkEntry {}

/// The location portion of an entry (what lookup returns).
///
/// This is a smaller struct for returning lookup results.
/// Consumer doesn't need to see the pk (they already have it)
/// or is_tombstone (lookup returns None for tombstones).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// The file identifier.
    pub file_id: u64,

    /// The row position within the file.
    pub row_pos: u64,

    /// The sequence number when this location was recorded.
    pub seq: u64,
}

impl Location {
    /// Create a new Location.
    pub fn new(file_id: u64, row_pos: u64, seq: u64) -> Self {
        Self { file_id, row_pos, seq }
    }
}

impl From<&PkEntry> for Location {
    fn from(entry: &PkEntry) -> Self {
        Self {
            file_id: entry.file_id,
            row_pos: entry.row_pos,
            seq: entry.seq,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_entry() {
        let pk = PrimaryKey::new(b"test_key");
        let entry = PkEntry::new(pk.clone(), 42, 1000, 1);

        assert_eq!(entry.pk(), &pk);
        assert_eq!(entry.file_id(), 42);
        assert_eq!(entry.row_pos(), 1000);
        assert_eq!(entry.seq(), 1);
        assert!(!entry.is_tombstone());
    }

    #[test]
    fn test_tombstone() {
        let pk = PrimaryKey::new(b"deleted_key");
        let tombstone = PkEntry::tombstone(pk.clone(), 5);

        assert_eq!(tombstone.pk(), &pk);
        assert_eq!(tombstone.file_id(), 0);
        assert_eq!(tombstone.row_pos(), 0);
        assert_eq!(tombstone.seq(), 5);
        assert!(tombstone.is_tombstone());
    }

    #[test]
    fn test_bucket_routing() {
        let entry = PkEntry::new(
            PrimaryKey::new(b"test_key"),
            1,
            1,
            1,
        );

        let bucket = entry.bucket(256);
        assert!(bucket < 256);

        // Same pk should route to same bucket
        let pk = PrimaryKey::new(b"test_key");
        assert_eq!(entry.bucket(256), pk.bucket(256));
    }

    #[test]
    fn test_cmp_by_pk() {
        let entry_a = PkEntry::new(PrimaryKey::new(b"aaa"), 1, 1, 1);
        let entry_b = PkEntry::new(PrimaryKey::new(b"bbb"), 2, 2, 2);
        let entry_a2 = PkEntry::new(PrimaryKey::new(b"aaa"), 3, 3, 3);

        assert_eq!(entry_a.cmp_by_pk(&entry_a2), Ordering::Equal);
        assert_eq!(entry_a.cmp_by_pk(&entry_b), Ordering::Less);
        assert_eq!(entry_b.cmp_by_pk(&entry_a), Ordering::Greater);
    }

    #[test]
    fn test_cmp_by_pk_then_seq_desc() {
        let entry_low_seq = PkEntry::new(PrimaryKey::new(b"same"), 1, 1, 10);
        let entry_high_seq = PkEntry::new(PrimaryKey::new(b"same"), 2, 2, 20);

        // Higher seq should come first (less in sort order)
        assert_eq!(
            entry_low_seq.cmp_by_pk_then_seq_desc(&entry_high_seq),
            Ordering::Greater
        );
        assert_eq!(
            entry_high_seq.cmp_by_pk_then_seq_desc(&entry_low_seq),
            Ordering::Less
        );
    }

    #[test]
    fn test_location_from_entry() {
        let entry = PkEntry::new(PrimaryKey::new(b"key"), 42, 1000, 5);
        let location = Location::from(&entry);

        assert_eq!(location.file_id, 42);
        assert_eq!(location.row_pos, 1000);
        assert_eq!(location.seq, 5);
    }

    #[test]
    fn test_entry_equality() {
        let e1 = PkEntry::new(PrimaryKey::new(b"key"), 1, 2, 3);
        let e2 = PkEntry::new(PrimaryKey::new(b"key"), 1, 2, 3);
        let e3 = PkEntry::new(PrimaryKey::new(b"key"), 1, 2, 4); // Different seq

        assert_eq!(e1, e2);
        assert_ne!(e1, e3);
    }
}
