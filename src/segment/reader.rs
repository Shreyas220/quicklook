//! Segment reader - reads and queries segment files.

use std::cmp::Ordering;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::bloom::BloomFilter;
use crate::types::entry::{Location, PkEntry};
use crate::types::error::{PkIndexError, Result};
use crate::types::pk::PrimaryKey;

use super::format::*;

/// Reads and queries a segment file.
pub struct SegmentReader {
    /// Path to the segment file.
    #[allow(dead_code)]
    path: PathBuf,

    /// Segment ID (filename without extension).
    segment_id: String,

    /// File contents (memory mapped in production, loaded for simplicity now).
    data: Vec<u8>,

    /// Parsed header.
    header: SegmentHeader,

    /// Parsed footer.
    footer: SegmentFooter,

    /// Loaded bloom filter.
    bloom: BloomFilter,
}

impl SegmentReader {
    /// Open a segment file for reading.
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;

        if data.len() < HEADER_SIZE + FOOTER_SIZE {
            return Err(PkIndexError::SegmentCorruption {
                segment_id: path.to_string_lossy().to_string(),
                message: "File too small".to_string(),
            });
        }

        // Parse header
        let header_bytes: [u8; HEADER_SIZE] = data[0..HEADER_SIZE].try_into().unwrap();
        let header = SegmentHeader::from_bytes(&header_bytes);

        // Verify magic
        if header.magic != SEGMENT_MAGIC {
            return Err(PkIndexError::InvalidMagic {
                expected: SEGMENT_MAGIC,
                actual: header.magic,
            });
        }

        // Verify version
        if header.version > SEGMENT_VERSION {
            return Err(PkIndexError::UnsupportedVersion {
                file_version: header.version,
                max_supported: SEGMENT_VERSION,
            });
        }

        // Parse footer
        let footer_start = data.len() - FOOTER_SIZE;
        let footer_bytes: [u8; FOOTER_SIZE] = data[footer_start..].try_into().unwrap();
        let footer = SegmentFooter::from_bytes(&footer_bytes);

        // Verify footer magic
        if data[data.len() - 4..] != SEGMENT_MAGIC {
            return Err(PkIndexError::SegmentCorruption {
                segment_id: path.to_string_lossy().to_string(),
                message: "Invalid footer magic".to_string(),
            });
        }

        // Load bloom filter
        let bloom_start = footer.bloom_offset as usize;
        let bloom_end = bloom_start + footer.bloom_len as usize;
        let bloom = BloomFilter::from_bytes(&data[bloom_start..bloom_end])?;

        let segment_id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();

        Ok(Self {
            path: path.to_path_buf(),
            segment_id,
            data,
            header,
            footer,
            bloom,
        })
    }

    /// Get the segment ID.
    pub fn segment_id(&self) -> &str {
        &self.segment_id
    }

    /// Get the number of entries in this segment.
    pub fn num_entries(&self) -> u64 {
        self.header.num_entries
    }

    /// Check if the key might be in this segment (bloom filter check).
    #[inline]
    pub fn might_contain(&self, pk: &PrimaryKey) -> bool {
        self.bloom.might_contain(pk.as_bytes())
    }

    /// Lookup a key in this segment.
    ///
    /// Returns None if the key is not found or if it's a tombstone.
    pub fn lookup(&self, pk: &PrimaryKey) -> Result<Option<PkEntry>> {
        // Fast path: bloom filter check
        if !self.might_contain(pk) {
            return Ok(None);
        }

        // Binary search for the key
        let idx = self.binary_search(pk)?;

        match idx {
            Some(i) => {
                let entry = self.read_entry(i)?;
                Ok(Some(entry))
            }
            None => Ok(None),
        }
    }

    /// Lookup and return just the location (for the common case).
    pub fn lookup_location(&self, pk: &PrimaryKey) -> Result<Option<Location>> {
        if !self.might_contain(pk) {
            return Ok(None);
        }

        let idx = self.binary_search(pk)?;

        match idx {
            Some(i) => {
                // Check if tombstone
                let flag = self.read_flag(i)?;
                if flag & FLAG_TOMBSTONE != 0 {
                    return Ok(None);
                }

                let file_id = self.read_file_id(i)?;
                let row_pos = self.read_row_pos(i)?;
                let seq = self.read_seq(i)?;

                Ok(Some(Location::new(file_id, row_pos, seq)))
            }
            None => Ok(None),
        }
    }

    /// Read all entries (for compaction).
    pub fn iter(&self) -> SegmentIterator<'_> {
        SegmentIterator {
            reader: self,
            index: 0,
        }
    }

    /// Binary search for a key, returns the index if found.
    fn binary_search(&self, pk: &PrimaryKey) -> Result<Option<usize>> {
        let n = self.header.num_entries as usize;
        if n == 0 {
            return Ok(None);
        }

        let mut left = 0;
        let mut right = n;

        while left < right {
            let mid = left + (right - left) / 2;
            let mid_pk = self.read_pk(mid)?;

            match mid_pk.as_bytes().cmp(pk.as_bytes()) {
                Ordering::Equal => return Ok(Some(mid)),
                Ordering::Less => left = mid + 1,
                Ordering::Greater => right = mid,
            }
        }

        Ok(None)
    }

    /// Read PK at given index.
    fn read_pk(&self, index: usize) -> Result<PrimaryKey> {
        let n = self.header.num_entries as usize;

        // Get offset from pk_offsets array
        let offsets_start = self.footer.pk_offsets_offset as usize;
        let offset_pos = offsets_start + index * 4;
        let pk_start_offset =
            u32::from_le_bytes(self.data[offset_pos..offset_pos + 4].try_into().unwrap());

        // Get end offset (either next entry's offset or end of pk_data)
        let pk_end_offset = if index + 1 < n {
            let next_offset_pos = offsets_start + (index + 1) * 4;
            u32::from_le_bytes(self.data[next_offset_pos..next_offset_pos + 4].try_into().unwrap())
        } else {
            self.footer.pk_data_len as u32
        };

        // Read pk bytes
        let pk_data_start = self.footer.pk_data_offset as usize;
        let start = pk_data_start + pk_start_offset as usize;
        let end = pk_data_start + pk_end_offset as usize;

        Ok(PrimaryKey::new(&self.data[start..end]))
    }

    /// Read file_id at given index.
    fn read_file_id(&self, index: usize) -> Result<u64> {
        let offset = self.footer.file_ids_offset as usize + index * 8;
        Ok(u64::from_le_bytes(
            self.data[offset..offset + 8].try_into().unwrap(),
        ))
    }

    /// Read row_pos at given index.
    fn read_row_pos(&self, index: usize) -> Result<u64> {
        let offset = self.footer.row_positions_offset as usize + index * 8;
        Ok(u64::from_le_bytes(
            self.data[offset..offset + 8].try_into().unwrap(),
        ))
    }

    /// Read seq at given index.
    fn read_seq(&self, index: usize) -> Result<u64> {
        let offset = self.footer.sequences_offset as usize + index * 8;
        Ok(u64::from_le_bytes(
            self.data[offset..offset + 8].try_into().unwrap(),
        ))
    }

    /// Read flag at given index.
    fn read_flag(&self, index: usize) -> Result<u8> {
        let offset = self.footer.flags_offset as usize + index;
        Ok(self.data[offset])
    }

    /// Read complete entry at given index.
    fn read_entry(&self, index: usize) -> Result<PkEntry> {
        let pk = self.read_pk(index)?;
        let file_id = self.read_file_id(index)?;
        let row_pos = self.read_row_pos(index)?;
        let seq = self.read_seq(index)?;
        let flag = self.read_flag(index)?;

        if flag & FLAG_TOMBSTONE != 0 {
            Ok(PkEntry::tombstone(pk, seq))
        } else {
            Ok(PkEntry::new(pk, file_id, row_pos, seq))
        }
    }
}

/// Iterator over segment entries.
pub struct SegmentIterator<'a> {
    reader: &'a SegmentReader,
    index: usize,
}

impl<'a> Iterator for SegmentIterator<'a> {
    type Item = Result<PkEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.reader.header.num_entries as usize {
            return None;
        }

        let result = self.reader.read_entry(self.index);
        self.index += 1;
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segment::writer::SegmentWriter;
    use tempfile::TempDir;

    fn create_test_segment(dir: &Path, entries: &[PkEntry]) -> PathBuf {
        let mut writer = SegmentWriter::new(dir, "test-seg").unwrap();
        writer.write_entries(entries).unwrap();
        let meta = writer.finish().unwrap();
        dir.join(format!("{}.seg", meta.segment_id))
    }

    #[test]
    fn test_read_segment() {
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
        entries.sort_by(|a, b| a.pk().cmp(b.pk()));

        let path = create_test_segment(dir.path(), &entries);
        let reader = SegmentReader::open(&path).unwrap();

        assert_eq!(reader.num_entries(), 100);
    }

    #[test]
    fn test_lookup_existing_key() {
        let dir = TempDir::new().unwrap();

        let mut entries = vec![
            PkEntry::new(PrimaryKey::new(b"apple"), 1, 10, 1),
            PkEntry::new(PrimaryKey::new(b"banana"), 2, 20, 2),
            PkEntry::new(PrimaryKey::new(b"cherry"), 3, 30, 3),
        ];
        entries.sort_by(|a, b| a.pk().cmp(b.pk()));

        let path = create_test_segment(dir.path(), &entries);
        let reader = SegmentReader::open(&path).unwrap();

        // Lookup existing key
        let pk = PrimaryKey::new(b"banana");
        let result = reader.lookup(&pk).unwrap();
        assert!(result.is_some());
        let entry = result.unwrap();
        assert_eq!(entry.file_id(), 2);
        assert_eq!(entry.row_pos(), 20);
    }

    #[test]
    fn test_lookup_missing_key() {
        let dir = TempDir::new().unwrap();

        let mut entries = vec![
            PkEntry::new(PrimaryKey::new(b"apple"), 1, 10, 1),
            PkEntry::new(PrimaryKey::new(b"cherry"), 3, 30, 3),
        ];
        entries.sort_by(|a, b| a.pk().cmp(b.pk()));

        let path = create_test_segment(dir.path(), &entries);
        let reader = SegmentReader::open(&path).unwrap();

        // Lookup missing key
        let pk = PrimaryKey::new(b"banana");
        let result = reader.lookup(&pk).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_lookup_tombstone() {
        let dir = TempDir::new().unwrap();

        let mut entries = vec![
            PkEntry::new(PrimaryKey::new(b"apple"), 1, 10, 1),
            PkEntry::tombstone(PrimaryKey::new(b"banana"), 2),
            PkEntry::new(PrimaryKey::new(b"cherry"), 3, 30, 3),
        ];
        entries.sort_by(|a, b| a.pk().cmp(b.pk()));

        let path = create_test_segment(dir.path(), &entries);
        let reader = SegmentReader::open(&path).unwrap();

        // Lookup tombstone - should find entry but it's marked as tombstone
        let pk = PrimaryKey::new(b"banana");
        let result = reader.lookup(&pk).unwrap();
        assert!(result.is_some());
        assert!(result.unwrap().is_tombstone());

        // lookup_location should return None for tombstone
        let loc = reader.lookup_location(&pk).unwrap();
        assert!(loc.is_none());
    }

    #[test]
    fn test_iterate_entries() {
        let dir = TempDir::new().unwrap();

        let mut entries = vec![
            PkEntry::new(PrimaryKey::new(b"a"), 1, 10, 1),
            PkEntry::new(PrimaryKey::new(b"b"), 2, 20, 2),
            PkEntry::new(PrimaryKey::new(b"c"), 3, 30, 3),
        ];
        entries.sort_by(|a, b| a.pk().cmp(b.pk()));

        let path = create_test_segment(dir.path(), &entries);
        let reader = SegmentReader::open(&path).unwrap();

        let read_entries: Vec<PkEntry> = reader.iter().map(|r| r.unwrap()).collect();
        assert_eq!(read_entries.len(), 3);
        assert_eq!(read_entries[0].pk().as_bytes(), b"a");
        assert_eq!(read_entries[1].pk().as_bytes(), b"b");
        assert_eq!(read_entries[2].pk().as_bytes(), b"c");
    }

    #[test]
    fn test_bloom_filter_integration() {
        let dir = TempDir::new().unwrap();

        let mut entries: Vec<PkEntry> = (0..1000)
            .map(|i| {
                PkEntry::new(
                    PrimaryKey::new(format!("key_{:04}", i).as_bytes()),
                    i as u64,
                    i as u64,
                    i as u64,
                )
            })
            .collect();
        entries.sort_by(|a, b| a.pk().cmp(b.pk()));

        let path = create_test_segment(dir.path(), &entries);
        let reader = SegmentReader::open(&path).unwrap();

        // All existing keys should pass bloom filter
        for i in 0..1000 {
            let pk = PrimaryKey::new(format!("key_{:04}", i).as_bytes());
            assert!(reader.might_contain(&pk));
        }

        // Most non-existing keys should fail bloom filter
        let mut false_positives = 0;
        for i in 0..1000 {
            let pk = PrimaryKey::new(format!("nonexistent_{:04}", i).as_bytes());
            if reader.might_contain(&pk) {
                false_positives += 1;
            }
        }
        // Should be roughly 1% (10) or less
        assert!(false_positives < 50, "Too many false positives: {}", false_positives);
    }
}
