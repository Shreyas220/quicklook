//! PkIndex - the main public API.
//!
//! This is the primary interface for the PK index library.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use crate::bucket::Bucket;
use crate::manifest::Manifest;
use crate::segment::SegmentReader;
use crate::types::config::Config;
use crate::types::entry::{Location, PkEntry};
use crate::types::error::Result;
use crate::types::pk::PrimaryKey;
use crate::wal::{WalReader, WalWriter};

/// The main PK index.
///
/// Provides a durable, fast mapping from primary keys to file locations.
///
/// # Example
///
/// ```ignore
/// use pk_index::{PkIndex, Config};
///
/// let config = Config::default();
/// let index = PkIndex::open("/path/to/index", config)?;
///
/// // Add an entry
/// index.add(b"user_123", 42, 1000)?;
///
/// // Lookup
/// if let Some(loc) = index.lookup(b"user_123")? {
///     println!("Found at file {}, row {}", loc.file_id, loc.row_pos);
/// }
///
/// // Delete
/// index.delete(b"user_123")?;
///
/// // Shutdown
/// index.close()?;
/// ```
pub struct PkIndex {
    /// Data directory.
    dir: PathBuf,

    /// Configuration.
    config: Config,

    /// Manifest (source of truth).
    manifest: RwLock<Manifest>,

    /// Buckets.
    buckets: Vec<Bucket>,

    /// WAL writer.
    wal: RwLock<WalWriter>,
}

impl PkIndex {
    /// Open or create an index at the given directory.
    pub fn open<P: AsRef<Path>>(dir: P, config: Config) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;

        // Load or create manifest
        let manifest = Manifest::load(&dir)?;

        // Create buckets
        let mut buckets = Vec::with_capacity(config.num_buckets());
        for i in 0..config.num_buckets() {
            buckets.push(Bucket::new(i as u16, &dir)?);
        }

        // Load segments into buckets
        for (bucket_id_str, segment_ids) in &manifest.buckets {
            let bucket_id: u16 = bucket_id_str.parse().unwrap_or(0);
            if (bucket_id as usize) < buckets.len() {
                let bucket = &buckets[bucket_id as usize];
                for seg_id in segment_ids {
                    let seg_path = bucket.dir().join(format!("{}.seg", seg_id));
                    if seg_path.exists() {
                        let reader = SegmentReader::open(&seg_path)?;
                        bucket.add_segment(reader);
                    }
                }
            }
        }

        // Replay WAL
        let wal_path = dir.join("wal.log");
        let mut max_seq = manifest.wal_seq;

        if wal_path.exists() {
            let mut reader = WalReader::open(&wal_path)?;
            while let Ok(Some(record)) = reader.next_record() {
                if record.seq > manifest.wal_seq {
                    // Apply to bucket
                    let bucket_id = record.bucket_id as usize;
                    if bucket_id < buckets.len() {
                        buckets[bucket_id].insert(record.entry);
                    }
                    max_seq = max_seq.max(record.seq);
                }
            }
        }

        // Open WAL for writing
        let wal = WalWriter::new(&dir, max_seq + 1)?;

        Ok(Self {
            dir,
            config,
            manifest: RwLock::new(manifest),
            buckets,
            wal: RwLock::new(wal),
        })
    }

    /// Add or update a primary key mapping.
    ///
    /// This syncs to disk immediately for maximum durability.
    /// For better throughput, use `add_batch()` instead.
    ///
    /// # Arguments
    ///
    /// * `pk` - The primary key bytes
    /// * `file_id` - Opaque file identifier
    /// * `row_pos` - Row position within the file
    pub fn add(&self, pk: &[u8], file_id: u64, row_pos: u64) -> Result<()> {
        let pk = PrimaryKey::new(pk);
        let bucket_id = pk.bucket(self.config.num_buckets()) as u16;

        // Append to WAL
        let seq = {
            let mut wal = self.wal.write().unwrap();
            let seq = wal.append_insert(&pk, file_id, row_pos, bucket_id)?;
            wal.sync()?;
            seq
        };

        // Insert into bucket
        let entry = PkEntry::new(pk, file_id, row_pos, seq);
        self.buckets[bucket_id as usize].insert(entry);

        // Check if flush needed
        self.maybe_flush(bucket_id)?;

        Ok(())
    }

    /// Add multiple entries in a batch.
    ///
    /// This is much faster than calling `add()` repeatedly because
    /// it only syncs to disk once at the end of the batch.
    ///
    /// # Arguments
    ///
    /// * `entries` - Iterator of (pk, file_id, row_pos) tuples
    ///
    /// # Example
    ///
    /// ```ignore
    /// let batch = vec![
    ///     (b"key1".to_vec(), 1, 100),
    ///     (b"key2".to_vec(), 1, 200),
    ///     (b"key3".to_vec(), 2, 300),
    /// ];
    /// index.add_batch(batch.iter().map(|(pk, fid, rp)| (pk.as_slice(), *fid, *rp)))?;
    /// ```
    pub fn add_batch<'a>(
        &self,
        entries: impl Iterator<Item = (&'a [u8], u64, u64)>,
    ) -> Result<usize> {
        let mut count = 0;
        let mut wal = self.wal.write().unwrap();
        let mut affected_buckets = std::collections::HashSet::new();

        for (pk_bytes, file_id, row_pos) in entries {
            let pk = PrimaryKey::new(pk_bytes);
            let bucket_id = pk.bucket(self.config.num_buckets()) as u16;

            // Append to WAL (no sync yet)
            let seq = wal.append_insert(&pk, file_id, row_pos, bucket_id)?;

            // Insert into bucket
            let entry = PkEntry::new(pk, file_id, row_pos, seq);
            self.buckets[bucket_id as usize].insert(entry);

            affected_buckets.insert(bucket_id);
            count += 1;
        }

        // Sync WAL once for entire batch
        wal.sync()?;
        drop(wal);

        // Check flush for affected buckets
        for bucket_id in affected_buckets {
            self.maybe_flush(bucket_id)?;
        }

        Ok(count)
    }

    /// Delete a primary key.
    ///
    /// This creates a tombstone that shadows the previous entry.
    pub fn delete(&self, pk: &[u8]) -> Result<()> {
        let pk = PrimaryKey::new(pk);
        let bucket_id = pk.bucket(self.config.num_buckets()) as u16;

        // Append to WAL
        let seq = {
            let mut wal = self.wal.write().unwrap();
            let seq = wal.append_delete(&pk, bucket_id)?;
            wal.sync()?;
            seq
        };

        // Insert tombstone into bucket
        let entry = PkEntry::tombstone(pk, seq);
        self.buckets[bucket_id as usize].insert(entry);

        // Check if flush needed
        self.maybe_flush(bucket_id)?;

        Ok(())
    }

    /// Lookup a primary key.
    ///
    /// Returns None if the key doesn't exist or has been deleted.
    pub fn lookup(&self, pk: &[u8]) -> Result<Option<Location>> {
        let pk = PrimaryKey::new(pk);
        let bucket_id = pk.bucket(self.config.num_buckets());
        self.buckets[bucket_id].lookup(&pk)
    }

    /// Flush all buckets.
    pub fn flush(&self) -> Result<()> {
        for (i, bucket) in self.buckets.iter().enumerate() {
            if let Some(meta) = bucket.flush()? {
                let mut manifest = self.manifest.write().unwrap();
                manifest.add_segment(i as u16, meta.segment_id);
                manifest.set_wal_seq(self.wal.read().unwrap().current_seq());
                manifest.save(&self.dir)?;
            }
        }
        Ok(())
    }

    /// Close the index gracefully.
    ///
    /// Flushes all pending data and syncs to disk.
    pub fn close(self) -> Result<()> {
        // Flush all buckets
        for (i, bucket) in self.buckets.iter().enumerate() {
            if let Some(meta) = bucket.flush()? {
                let mut manifest = self.manifest.write().unwrap();
                manifest.add_segment(i as u16, meta.segment_id);
            }
        }

        // Save manifest
        {
            let mut manifest = self.manifest.write().unwrap();
            manifest.set_wal_seq(self.wal.read().unwrap().current_seq());
            manifest.save(&self.dir)?;
        }

        // Sync WAL
        self.wal.write().unwrap().sync()?;

        Ok(())
    }

    /// Get the data directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Get configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Check if bucket should be flushed and flush if needed.
    fn maybe_flush(&self, bucket_id: u16) -> Result<()> {
        let bucket = &self.buckets[bucket_id as usize];

        if bucket.should_flush(self.config.memtable_size()) {
            if let Some(meta) = bucket.flush()? {
                let mut manifest = self.manifest.write().unwrap();
                manifest.add_segment(bucket_id, meta.segment_id);
                manifest.set_wal_seq(self.wal.read().unwrap().current_seq());
                manifest.save(&self.dir)?;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_config() -> Config {
        Config::builder()
            .num_buckets(4)
            .memtable_size_mb(1)
            .build()
            .unwrap()
    }

    #[test]
    fn test_open_new_index() {
        let dir = TempDir::new().unwrap();
        let index = PkIndex::open(dir.path(), test_config()).unwrap();
        assert!(index.dir().exists());
    }

    #[test]
    fn test_add_and_lookup() {
        let dir = TempDir::new().unwrap();
        let index = PkIndex::open(dir.path(), test_config()).unwrap();

        index.add(b"key1", 42, 100).unwrap();

        let result = index.lookup(b"key1").unwrap();
        assert!(result.is_some());
        let loc = result.unwrap();
        assert_eq!(loc.file_id, 42);
        assert_eq!(loc.row_pos, 100);
    }

    #[test]
    fn test_lookup_missing() {
        let dir = TempDir::new().unwrap();
        let index = PkIndex::open(dir.path(), test_config()).unwrap();

        let result = index.lookup(b"nonexistent").unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_delete() {
        let dir = TempDir::new().unwrap();
        let index = PkIndex::open(dir.path(), test_config()).unwrap();

        index.add(b"key1", 42, 100).unwrap();
        assert!(index.lookup(b"key1").unwrap().is_some());

        index.delete(b"key1").unwrap();
        assert!(index.lookup(b"key1").unwrap().is_none());
    }

    #[test]
    fn test_update() {
        let dir = TempDir::new().unwrap();
        let index = PkIndex::open(dir.path(), test_config()).unwrap();

        index.add(b"key1", 1, 10).unwrap();
        index.add(b"key1", 2, 20).unwrap();

        let loc = index.lookup(b"key1").unwrap().unwrap();
        assert_eq!(loc.file_id, 2);
        assert_eq!(loc.row_pos, 20);
    }

    #[test]
    fn test_restart() {
        let dir = TempDir::new().unwrap();

        // First session
        {
            let index = PkIndex::open(dir.path(), test_config()).unwrap();
            index.add(b"key1", 42, 100).unwrap();
            index.add(b"key2", 43, 200).unwrap();
            index.close().unwrap();
        }

        // Second session - should recover data
        {
            let index = PkIndex::open(dir.path(), test_config()).unwrap();

            let loc1 = index.lookup(b"key1").unwrap().unwrap();
            assert_eq!(loc1.file_id, 42);

            let loc2 = index.lookup(b"key2").unwrap().unwrap();
            assert_eq!(loc2.file_id, 43);
        }
    }

    #[test]
    fn test_flush_and_restart() {
        let dir = TempDir::new().unwrap();

        // First session
        {
            let index = PkIndex::open(dir.path(), test_config()).unwrap();
            for i in 0..100 {
                index
                    .add(format!("key_{:04}", i).as_bytes(), i as u64, i as u64 * 10)
                    .unwrap();
            }
            index.flush().unwrap();
            index.close().unwrap();
        }

        // Second session
        {
            let index = PkIndex::open(dir.path(), test_config()).unwrap();
            for i in 0..100 {
                let loc = index.lookup(format!("key_{:04}", i).as_bytes()).unwrap();
                assert!(loc.is_some(), "Key {} not found", i);
                let loc = loc.unwrap();
                assert_eq!(loc.file_id, i as u64);
            }
        }
    }

    #[test]
    fn test_many_keys() {
        let dir = TempDir::new().unwrap();
        let index = PkIndex::open(dir.path(), test_config()).unwrap();

        for i in 0..1000 {
            index
                .add(format!("key_{:04}", i).as_bytes(), i as u64, i as u64)
                .unwrap();
        }

        for i in 0..1000 {
            let loc = index.lookup(format!("key_{:04}", i).as_bytes()).unwrap();
            assert!(loc.is_some());
            assert_eq!(loc.unwrap().file_id, i as u64);
        }
    }
}
