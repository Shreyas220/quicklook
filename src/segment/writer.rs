//! Segment writer - writes sorted entries to a segment file.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use xxhash_rust::xxh3::xxh3_64;

use crate::bloom::BloomBuilder;
use crate::types::entry::PkEntry;
use crate::types::error::{PkIndexError, Result};

use super::format::*;

/// Writes sorted entries to a segment file.
pub struct SegmentWriter {
    path: PathBuf,
    writer: BufWriter<File>,
    num_entries: u64,
    min_seq: u64,
    max_seq: u64,
    bytes_written: u64,
}

impl SegmentWriter {
    /// Create a new segment writer.
    ///
    /// The segment ID should be unique (e.g., UUID or timestamp-based).
    pub fn new(dir: &Path, segment_id: &str) -> Result<Self> {
        let path = dir.join(format!("{}.seg", segment_id));
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;

        let writer = BufWriter::with_capacity(64 * 1024, file);

        Ok(Self {
            path,
            writer,
            num_entries: 0,
            min_seq: u64::MAX,
            max_seq: 0,
            bytes_written: 0,
        })
    }

    /// Write sorted entries to the segment.
    ///
    /// IMPORTANT: Entries MUST be sorted by pk before calling this method.
    pub fn write_entries(&mut self, entries: &[PkEntry]) -> Result<()> {
        if entries.is_empty() {
            return Err(PkIndexError::InvalidConfig {
                message: "Cannot write empty segment".to_string(),
            });
        }

        self.num_entries = entries.len() as u64;

        // Track sequence range
        for entry in entries {
            self.min_seq = self.min_seq.min(entry.seq());
            self.max_seq = self.max_seq.max(entry.seq());
        }

        // Build bloom filter
        let mut bloom_builder = BloomBuilder::new(entries.len(), 0.01);
        for entry in entries {
            bloom_builder.add(entry.pk().as_bytes());
        }
        let bloom = bloom_builder.build();
        let bloom_bytes = bloom.to_bytes();

        // Calculate sizes
        let pk_offsets_size = entries.len() * 4;
        let pk_data_size: usize = entries.iter().map(|e| e.pk().len()).sum();
        let file_ids_size = entries.len() * 8;
        let row_positions_size = entries.len() * 8;
        let sequences_size = entries.len() * 8;
        let flags_size = entries.len();

        // Calculate offsets
        let pk_offsets_offset = HEADER_SIZE as u64;
        let pk_data_offset = pk_offsets_offset + pk_offsets_size as u64;
        let file_ids_offset = pk_data_offset + pk_data_size as u64;
        let row_positions_offset = file_ids_offset + file_ids_size as u64;
        let sequences_offset = row_positions_offset + row_positions_size as u64;
        let flags_offset = sequences_offset + sequences_size as u64;
        let bloom_offset = flags_offset + flags_size as u64;

        // Write header
        let header = SegmentHeader::new(self.num_entries, self.min_seq, self.max_seq);
        self.writer.write_all(&header.to_bytes())?;
        self.bytes_written += HEADER_SIZE as u64;

        // Write pk offsets
        let mut pk_offset: u32 = 0;
        for entry in entries {
            self.writer.write_all(&pk_offset.to_le_bytes())?;
            pk_offset += entry.pk().len() as u32;
        }
        self.bytes_written += pk_offsets_size as u64;

        // Write pk data
        for entry in entries {
            self.writer.write_all(entry.pk().as_bytes())?;
        }
        self.bytes_written += pk_data_size as u64;

        // Write file IDs
        for entry in entries {
            self.writer.write_all(&entry.file_id().to_le_bytes())?;
        }
        self.bytes_written += file_ids_size as u64;

        // Write row positions
        for entry in entries {
            self.writer.write_all(&entry.row_pos().to_le_bytes())?;
        }
        self.bytes_written += row_positions_size as u64;

        // Write sequences
        for entry in entries {
            self.writer.write_all(&entry.seq().to_le_bytes())?;
        }
        self.bytes_written += sequences_size as u64;

        // Write flags
        for entry in entries {
            let flag = if entry.is_tombstone() { FLAG_TOMBSTONE } else { 0 };
            self.writer.write_all(&[flag])?;
        }
        self.bytes_written += flags_size as u64;

        // Write bloom filter
        self.writer.write_all(&bloom_bytes)?;
        self.bytes_written += bloom_bytes.len() as u64;

        // Calculate checksum of everything written so far
        self.writer.flush()?;
        let checksum = self.calculate_checksum()?;

        // Write footer
        let footer = SegmentFooter {
            pk_offsets_offset,
            pk_offsets_len: pk_offsets_size as u64,
            pk_data_offset,
            pk_data_len: pk_data_size as u64,
            file_ids_offset,
            row_positions_offset,
            sequences_offset,
            flags_offset,
            bloom_offset,
            bloom_len: bloom_bytes.len() as u64,
            checksum,
        };
        self.writer.write_all(&footer.to_bytes())?;
        self.bytes_written += FOOTER_SIZE as u64;

        Ok(())
    }

    /// Finish writing and sync to disk.
    ///
    /// Returns metadata about the written segment.
    pub fn finish(mut self) -> Result<SegmentMeta> {
        self.writer.flush()?;
        self.writer.get_ref().sync_all()?;

        let segment_id = self
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();

        Ok(SegmentMeta {
            segment_id,
            num_entries: self.num_entries,
            min_seq: self.min_seq,
            max_seq: self.max_seq,
            size_bytes: self.bytes_written,
        })
    }

    /// Get the path of the segment file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Calculate checksum of file contents (excluding footer).
    fn calculate_checksum(&self) -> Result<u32> {
        let data = std::fs::read(&self.path)?;
        Ok(xxh3_64(&data) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::pk::PrimaryKey;
    use tempfile::TempDir;

    #[test]
    fn test_write_segment() {
        let dir = TempDir::new().unwrap();

        let mut entries: Vec<PkEntry> = (0..100)
            .map(|i| {
                PkEntry::new(
                    PrimaryKey::new(format!("key_{:04}", i).as_bytes()),
                    i as u64,
                    i as u64 * 10,
                    i as u64,
                )
            })
            .collect();

        // Sort by pk
        entries.sort_by(|a, b| a.pk().cmp(b.pk()));

        let mut writer = SegmentWriter::new(dir.path(), "test-seg-001").unwrap();
        writer.write_entries(&entries).unwrap();
        let meta = writer.finish().unwrap();

        assert_eq!(meta.num_entries, 100);
        assert_eq!(meta.segment_id, "test-seg-001");
        assert!(meta.size_bytes > 0);
    }

    #[test]
    fn test_write_with_tombstones() {
        let dir = TempDir::new().unwrap();

        let mut entries = vec![
            PkEntry::new(PrimaryKey::new(b"a"), 1, 10, 1),
            PkEntry::tombstone(PrimaryKey::new(b"b"), 2),
            PkEntry::new(PrimaryKey::new(b"c"), 3, 30, 3),
        ];
        entries.sort_by(|a, b| a.pk().cmp(b.pk()));

        let mut writer = SegmentWriter::new(dir.path(), "test-seg-002").unwrap();
        writer.write_entries(&entries).unwrap();
        let meta = writer.finish().unwrap();

        assert_eq!(meta.num_entries, 3);
    }

    #[test]
    fn test_empty_segment_fails() {
        let dir = TempDir::new().unwrap();
        let mut writer = SegmentWriter::new(dir.path(), "empty").unwrap();
        let result = writer.write_entries(&[]);
        assert!(result.is_err());
    }
}
