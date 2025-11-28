//! Write-Ahead Log for durability.
//!
//! The WAL ensures durability: once a write is acknowledged, it survives crashes.
//!
//! Record format:
//! ```text
//! ┌─────────────────────────────────────────────────────────────────┐
//! │ len: u32  │ crc: u32  │ seq: u64 │ bucket: u16 │ type: u8 │ ... │
//! └─────────────────────────────────────────────────────────────────┘
//! ```
//!
//! - len: Total record length (including header)
//! - crc: CRC32 of data after this field
//! - seq: Global sequence number
//! - bucket: Target bucket ID
//! - type: 0x01 = Insert, 0x02 = Delete

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use xxhash_rust::xxh3::xxh3_64;

use crate::types::entry::PkEntry;
use crate::types::error::{PkIndexError, Result};
use crate::types::pk::PrimaryKey;

/// WAL record type: Insert
const RECORD_INSERT: u8 = 0x01;

/// WAL record type: Delete (tombstone)
const RECORD_DELETE: u8 = 0x02;

/// WAL header size (len + crc + seq + bucket + type = 4 + 4 + 8 + 2 + 1 = 19)
const RECORD_HEADER_SIZE: usize = 19;

/// WAL writer for appending records.
pub struct WalWriter {
    path: PathBuf,
    writer: BufWriter<File>,
    current_seq: u64,
    bytes_written: u64,
}

impl WalWriter {
    /// Create or open a WAL file.
    pub fn new(dir: &Path, start_seq: u64) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("wal.log");

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;

        let bytes_written = file.metadata()?.len();

        Ok(Self {
            path,
            writer: BufWriter::new(file),
            current_seq: start_seq,
            bytes_written,
        })
    }

    /// Append an insert record.
    ///
    /// Returns the sequence number assigned to this write.
    pub fn append_insert(
        &mut self,
        pk: &PrimaryKey,
        file_id: u64,
        row_pos: u64,
        bucket_id: u16,
    ) -> Result<u64> {
        let seq = self.current_seq;
        self.current_seq += 1;

        // Build payload: pk_len (2) + pk + file_id (8) + row_pos (8)
        let pk_bytes = pk.as_bytes();
        let payload_len = 2 + pk_bytes.len() + 8 + 8;
        let total_len = RECORD_HEADER_SIZE + payload_len;

        // Build record (excluding len and crc which we'll prepend)
        let mut data = Vec::with_capacity(payload_len + 8 + 2 + 1);
        data.extend_from_slice(&seq.to_le_bytes());
        data.extend_from_slice(&bucket_id.to_le_bytes());
        data.push(RECORD_INSERT);
        data.extend_from_slice(&(pk_bytes.len() as u16).to_le_bytes());
        data.extend_from_slice(pk_bytes);
        data.extend_from_slice(&file_id.to_le_bytes());
        data.extend_from_slice(&row_pos.to_le_bytes());

        // Calculate CRC
        let crc = (xxh3_64(&data) & 0xFFFFFFFF) as u32;

        // Write: len, crc, data
        self.writer.write_all(&(total_len as u32).to_le_bytes())?;
        self.writer.write_all(&crc.to_le_bytes())?;
        self.writer.write_all(&data)?;
        self.bytes_written += total_len as u64;

        Ok(seq)
    }

    /// Append a delete record (tombstone).
    pub fn append_delete(&mut self, pk: &PrimaryKey, bucket_id: u16) -> Result<u64> {
        let seq = self.current_seq;
        self.current_seq += 1;

        // Build payload: pk_len (2) + pk
        let pk_bytes = pk.as_bytes();
        let payload_len = 2 + pk_bytes.len();
        let total_len = RECORD_HEADER_SIZE + payload_len;

        // Build record
        let mut data = Vec::with_capacity(payload_len + 8 + 2 + 1);
        data.extend_from_slice(&seq.to_le_bytes());
        data.extend_from_slice(&bucket_id.to_le_bytes());
        data.push(RECORD_DELETE);
        data.extend_from_slice(&(pk_bytes.len() as u16).to_le_bytes());
        data.extend_from_slice(pk_bytes);

        // Calculate CRC
        let crc = (xxh3_64(&data) & 0xFFFFFFFF) as u32;

        // Write
        self.writer.write_all(&(total_len as u32).to_le_bytes())?;
        self.writer.write_all(&crc.to_le_bytes())?;
        self.writer.write_all(&data)?;
        self.bytes_written += total_len as u64;

        Ok(seq)
    }

    /// Sync the WAL to disk.
    pub fn sync(&mut self) -> Result<()> {
        self.writer.flush()?;
        self.writer.get_ref().sync_all()?;
        Ok(())
    }

    /// Get current sequence number.
    pub fn current_seq(&self) -> u64 {
        self.current_seq
    }

    /// Get bytes written.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Get path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// A record read from the WAL.
#[derive(Debug, Clone)]
pub struct WalRecord {
    pub seq: u64,
    pub bucket_id: u16,
    pub entry: PkEntry,
}

/// WAL reader for replay.
pub struct WalReader {
    path: PathBuf,
    reader: BufReader<File>,
    last_valid_offset: u64,
}

impl WalReader {
    /// Open a WAL file for reading.
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            reader: BufReader::new(file),
            last_valid_offset: 0,
        })
    }

    /// Read the next record.
    ///
    /// Returns None at EOF, Err on corruption.
    pub fn next_record(&mut self) -> Result<Option<WalRecord>> {
        let current_offset = self.reader.stream_position()?;

        // Read length
        let mut len_bytes = [0u8; 4];
        match self.reader.read_exact(&mut len_bytes) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        }
        let len = u32::from_le_bytes(len_bytes) as usize;

        if len < RECORD_HEADER_SIZE {
            return Err(PkIndexError::WalCorruption {
                path: self.path.clone(),
                offset: current_offset,
                message: format!("Invalid record length: {}", len),
            });
        }

        // Read CRC
        let mut crc_bytes = [0u8; 4];
        self.reader.read_exact(&mut crc_bytes)?;
        let expected_crc = u32::from_le_bytes(crc_bytes);

        // Read rest of record
        let data_len = len - 8; // Subtract len and crc
        let mut data = vec![0u8; data_len];
        self.reader.read_exact(&mut data)?;

        // Verify CRC
        let actual_crc = (xxh3_64(&data) & 0xFFFFFFFF) as u32;
        if actual_crc != expected_crc {
            return Err(PkIndexError::WalCorruption {
                path: self.path.clone(),
                offset: current_offset,
                message: format!(
                    "CRC mismatch: expected {:08x}, got {:08x}",
                    expected_crc, actual_crc
                ),
            });
        }

        // Parse record
        let seq = u64::from_le_bytes(data[0..8].try_into().unwrap());
        let bucket_id = u16::from_le_bytes(data[8..10].try_into().unwrap());
        let record_type = data[10];
        let pk_len = u16::from_le_bytes(data[11..13].try_into().unwrap()) as usize;
        let pk = PrimaryKey::new(&data[13..13 + pk_len]);

        let entry = match record_type {
            RECORD_INSERT => {
                let offset = 13 + pk_len;
                let file_id = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
                let row_pos =
                    u64::from_le_bytes(data[offset + 8..offset + 16].try_into().unwrap());
                PkEntry::new(pk, file_id, row_pos, seq)
            }
            RECORD_DELETE => PkEntry::tombstone(pk, seq),
            _ => {
                return Err(PkIndexError::WalCorruption {
                    path: self.path.clone(),
                    offset: current_offset,
                    message: format!("Unknown record type: {}", record_type),
                });
            }
        };

        self.last_valid_offset = self.reader.stream_position()?;

        Ok(Some(WalRecord {
            seq,
            bucket_id,
            entry,
        }))
    }

    /// Get all records from the WAL.
    pub fn read_all(&mut self) -> Result<Vec<WalRecord>> {
        self.reader.seek(SeekFrom::Start(0))?;
        let mut records = Vec::new();
        while let Some(record) = self.next_record()? {
            records.push(record);
        }
        Ok(records)
    }

    /// Get last valid offset (for truncation after corruption).
    pub fn last_valid_offset(&self) -> u64 {
        self.last_valid_offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_write_and_read_insert() {
        let dir = TempDir::new().unwrap();
        let pk = PrimaryKey::new(b"test_key");

        // Write
        let mut writer = WalWriter::new(dir.path(), 1).unwrap();
        let seq = writer.append_insert(&pk, 42, 100, 5).unwrap();
        writer.sync().unwrap();
        assert_eq!(seq, 1);

        // Read
        let mut reader = WalReader::open(&dir.path().join("wal.log")).unwrap();
        let record = reader.next_record().unwrap().unwrap();
        assert_eq!(record.seq, 1);
        assert_eq!(record.bucket_id, 5);
        assert_eq!(record.entry.pk().as_bytes(), b"test_key");
        assert_eq!(record.entry.file_id(), 42);
        assert_eq!(record.entry.row_pos(), 100);
        assert!(!record.entry.is_tombstone());
    }

    #[test]
    fn test_write_and_read_delete() {
        let dir = TempDir::new().unwrap();
        let pk = PrimaryKey::new(b"deleted_key");

        // Write
        let mut writer = WalWriter::new(dir.path(), 1).unwrap();
        let seq = writer.append_delete(&pk, 10).unwrap();
        writer.sync().unwrap();
        assert_eq!(seq, 1);

        // Read
        let mut reader = WalReader::open(&dir.path().join("wal.log")).unwrap();
        let record = reader.next_record().unwrap().unwrap();
        assert!(record.entry.is_tombstone());
    }

    #[test]
    fn test_multiple_records() {
        let dir = TempDir::new().unwrap();

        let mut writer = WalWriter::new(dir.path(), 1).unwrap();
        for i in 0..100 {
            let pk = PrimaryKey::new(format!("key_{}", i).as_bytes());
            writer.append_insert(&pk, i as u64, i as u64 * 10, (i % 256) as u16).unwrap();
        }
        writer.sync().unwrap();

        let mut reader = WalReader::open(&dir.path().join("wal.log")).unwrap();
        let records = reader.read_all().unwrap();
        assert_eq!(records.len(), 100);
    }

    #[test]
    fn test_sequence_numbers() {
        let dir = TempDir::new().unwrap();

        let mut writer = WalWriter::new(dir.path(), 100).unwrap();
        let seq1 = writer.append_insert(&PrimaryKey::new(b"a"), 1, 1, 0).unwrap();
        let seq2 = writer.append_insert(&PrimaryKey::new(b"b"), 2, 2, 0).unwrap();
        let seq3 = writer.append_delete(&PrimaryKey::new(b"c"), 0).unwrap();

        assert_eq!(seq1, 100);
        assert_eq!(seq2, 101);
        assert_eq!(seq3, 102);
        assert_eq!(writer.current_seq(), 103);
    }
}
