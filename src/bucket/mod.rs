//! Bucket - a partition of the index.
//!
//! Each bucket owns:
//! - A memtable (in-memory buffer)
//! - A list of segments (on-disk sorted files)
//!
//! Keys are routed to buckets via hash(pk) % num_buckets.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use crate::memtable::Memtable;
use crate::segment::{SegmentMeta, SegmentReader, SegmentWriter};
use crate::types::entry::{Location, PkEntry};
use crate::types::error::Result;
use crate::types::pk::PrimaryKey;

/// A partition of the index.
pub struct Bucket {
    /// Bucket ID (0..num_buckets).
    id: u16,

    /// Directory for segment files.
    dir: PathBuf,

    /// In-memory buffer of recent writes.
    memtable: RwLock<Memtable>,

    /// Segment readers, newest first.
    segments: RwLock<Vec<SegmentReader>>,

    /// Counter for generating segment IDs.
    next_segment_num: RwLock<u64>,
}

impl Bucket {
    /// Create a new bucket.
    pub fn new(id: u16, dir: &Path) -> Result<Self> {
        let bucket_dir = dir.join(format!("bucket-{:03}", id));
        std::fs::create_dir_all(&bucket_dir)?;

        Ok(Self {
            id,
            dir: bucket_dir,
            memtable: RwLock::new(Memtable::new()),
            segments: RwLock::new(Vec::new()),
            next_segment_num: RwLock::new(1),
        })
    }

    /// Get bucket ID.
    pub fn id(&self) -> u16 {
        self.id
    }

    /// Insert an entry into the memtable.
    pub fn insert(&self, entry: PkEntry) {
        let mut memtable = self.memtable.write().unwrap();
        memtable.insert(entry);
    }

    /// Lookup a key.
    ///
    /// Checks memtable first, then segments (newest to oldest).
    /// Returns None if not found or if found as tombstone.
    pub fn lookup(&self, pk: &PrimaryKey) -> Result<Option<Location>> {
        // Check memtable first
        {
            let memtable = self.memtable.read().unwrap();
            if let Some(entry) = memtable.get(pk) {
                if entry.is_tombstone() {
                    return Ok(None);
                }
                return Ok(Some(Location::from(entry)));
            }
        }

        // Check segments (newest first)
        let segments = self.segments.read().unwrap();
        for segment in segments.iter() {
            if let Some(location) = segment.lookup_location(pk)? {
                return Ok(Some(location));
            }
            // If segment has a tombstone for this key, stop searching
            if segment.might_contain(pk) {
                if let Some(entry) = segment.lookup(pk)? {
                    if entry.is_tombstone() {
                        return Ok(None);
                    }
                }
            }
        }

        Ok(None)
    }

    /// Check if memtable should be flushed.
    pub fn should_flush(&self, threshold_bytes: usize) -> bool {
        let memtable = self.memtable.read().unwrap();
        memtable.size_bytes() >= threshold_bytes
    }

    /// Get memtable size.
    pub fn memtable_size(&self) -> usize {
        self.memtable.read().unwrap().size_bytes()
    }

    /// Get segment count.
    pub fn segment_count(&self) -> usize {
        self.segments.read().unwrap().len()
    }

    /// Flush memtable to a new segment.
    ///
    /// Returns segment metadata if flush occurred, None if memtable was empty.
    pub fn flush(&self) -> Result<Option<SegmentMeta>> {
        // Drain entries from memtable
        let entries = {
            let mut memtable = self.memtable.write().unwrap();
            if memtable.is_empty() {
                return Ok(None);
            }
            memtable.drain_sorted()
        };

        // Generate segment ID
        let segment_id = {
            let mut num = self.next_segment_num.write().unwrap();
            let id = format!("seg-{:03}-{:06}", self.id, *num);
            *num += 1;
            id
        };

        // Write segment
        let mut writer = SegmentWriter::new(&self.dir, &segment_id)?;
        writer.write_entries(&entries)?;
        let meta = writer.finish()?;

        // Open reader and add to segments list
        let path = self.dir.join(format!("{}.seg", segment_id));
        let reader = SegmentReader::open(&path)?;

        {
            let mut segments = self.segments.write().unwrap();
            segments.insert(0, reader); // Insert at front (newest first)
        }

        Ok(Some(meta))
    }

    /// Add a segment reader (for recovery).
    pub fn add_segment(&self, reader: SegmentReader) {
        let mut segments = self.segments.write().unwrap();
        segments.push(reader);
    }

    /// Get segment IDs (for manifest).
    pub fn segment_ids(&self) -> Vec<String> {
        self.segments
            .read()
            .unwrap()
            .iter()
            .map(|s| s.segment_id().to_string())
            .collect()
    }

    /// Get the bucket directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_insert_and_lookup() {
        let dir = TempDir::new().unwrap();
        let bucket = Bucket::new(0, dir.path()).unwrap();

        let pk = PrimaryKey::new(b"test_key");
        let entry = PkEntry::new(pk.clone(), 42, 100, 1);
        bucket.insert(entry);

        let result = bucket.lookup(&pk).unwrap();
        assert!(result.is_some());
        let loc = result.unwrap();
        assert_eq!(loc.file_id, 42);
        assert_eq!(loc.row_pos, 100);
    }

    #[test]
    fn test_tombstone() {
        let dir = TempDir::new().unwrap();
        let bucket = Bucket::new(0, dir.path()).unwrap();

        let pk = PrimaryKey::new(b"key");

        // Insert then delete
        bucket.insert(PkEntry::new(pk.clone(), 1, 10, 1));
        bucket.insert(PkEntry::tombstone(pk.clone(), 2));

        let result = bucket.lookup(&pk).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_flush() {
        let dir = TempDir::new().unwrap();
        let bucket = Bucket::new(0, dir.path()).unwrap();

        // Insert some entries
        for i in 0..100 {
            let pk = PrimaryKey::new(format!("key_{:04}", i).as_bytes());
            bucket.insert(PkEntry::new(pk, i as u64, i as u64 * 10, i as u64));
        }

        // Flush
        let meta = bucket.flush().unwrap();
        assert!(meta.is_some());
        let meta = meta.unwrap();
        assert_eq!(meta.num_entries, 100);

        // Memtable should be empty now
        assert_eq!(bucket.memtable_size(), 0);
        assert_eq!(bucket.segment_count(), 1);

        // Lookup should still work (from segment)
        let pk = PrimaryKey::new(b"key_0050");
        let result = bucket.lookup(&pk).unwrap();
        assert!(result.is_some());
    }

    #[test]
    fn test_memtable_shadows_segment() {
        let dir = TempDir::new().unwrap();
        let bucket = Bucket::new(0, dir.path()).unwrap();

        let pk = PrimaryKey::new(b"key");

        // Insert and flush
        bucket.insert(PkEntry::new(pk.clone(), 1, 10, 1));
        bucket.flush().unwrap();

        // Update in memtable
        bucket.insert(PkEntry::new(pk.clone(), 2, 20, 2));

        // Lookup should return memtable version
        let result = bucket.lookup(&pk).unwrap().unwrap();
        assert_eq!(result.file_id, 2);
        assert_eq!(result.row_pos, 20);
    }

    #[test]
    fn test_should_flush() {
        let dir = TempDir::new().unwrap();
        let bucket = Bucket::new(0, dir.path()).unwrap();

        assert!(!bucket.should_flush(1000));

        // Insert until we exceed threshold
        for i in 0..100 {
            let pk = PrimaryKey::new(format!("key_{:04}", i).as_bytes());
            bucket.insert(PkEntry::new(pk, i as u64, i as u64, i as u64));
        }

        assert!(bucket.should_flush(100)); // Low threshold for test
    }
}
