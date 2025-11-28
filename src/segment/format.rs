//! Segment file format constants and structures.
//!
//! A segment file contains sorted PK entries in columnar format.
//! The format is designed for fast binary search and minimal I/O.
//!
//! File Layout:
//! ```text
//! ┌──────────────────────────────────────────────────────────────────┐
//! │ HEADER (32 bytes)                                                │
//! │   magic: [u8; 4] = "PKIX"                                       │
//! │   version: u16                                                   │
//! │   flags: u16                                                     │
//! │   num_entries: u64                                               │
//! │   min_seq: u64                                                   │
//! │   max_seq: u64                                                   │
//! ├──────────────────────────────────────────────────────────────────┤
//! │ PK_OFFSETS: [u32; num_entries]                                   │
//! │   Offset into PK_DATA for each entry                            │
//! ├──────────────────────────────────────────────────────────────────┤
//! │ PK_DATA: [u8; variable]                                         │
//! │   Concatenated PK bytes                                          │
//! ├──────────────────────────────────────────────────────────────────┤
//! │ FILE_IDS: [u64; num_entries]                                    │
//! ├──────────────────────────────────────────────────────────────────┤
//! │ ROW_POSITIONS: [u64; num_entries]                               │
//! ├──────────────────────────────────────────────────────────────────┤
//! │ SEQUENCES: [u64; num_entries]                                   │
//! ├──────────────────────────────────────────────────────────────────┤
//! │ FLAGS: [u8; num_entries]                                        │
//! │   bit 0: is_tombstone                                            │
//! ├──────────────────────────────────────────────────────────────────┤
//! │ BLOOM: [u8; variable]                                           │
//! │   Serialized bloom filter                                        │
//! ├──────────────────────────────────────────────────────────────────┤
//! │ FOOTER (96 bytes)                                               │
//! │   pk_offsets_offset: u64                                        │
//! │   pk_offsets_len: u64                                           │
//! │   pk_data_offset: u64                                           │
//! │   pk_data_len: u64                                              │
//! │   file_ids_offset: u64                                          │
//! │   row_positions_offset: u64                                     │
//! │   sequences_offset: u64                                         │
//! │   flags_offset: u64                                             │
//! │   bloom_offset: u64                                             │
//! │   bloom_len: u64                                                │
//! │   checksum: u32                                                 │
//! │   reserved: [u8; 4]                                             │
//! │   magic: [u8; 4] = "PKIX"                                       │
//! └──────────────────────────────────────────────────────────────────┘
//! ```

/// Magic bytes for segment files.
pub const SEGMENT_MAGIC: [u8; 4] = *b"PKIX";

/// Current segment format version.
pub const SEGMENT_VERSION: u16 = 1;

/// Header size in bytes.
pub const HEADER_SIZE: usize = 32;

/// Footer size in bytes.
/// 10 * u64 (80) + checksum u32 (4) + reserved (4) + magic (4) = 92
pub const FOOTER_SIZE: usize = 92;

/// Flag bit for tombstone entries.
pub const FLAG_TOMBSTONE: u8 = 0x01;

/// Segment header.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct SegmentHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub flags: u16,
    pub num_entries: u64,
    pub min_seq: u64,
    pub max_seq: u64,
}

impl SegmentHeader {
    pub fn new(num_entries: u64, min_seq: u64, max_seq: u64) -> Self {
        Self {
            magic: SEGMENT_MAGIC,
            version: SEGMENT_VERSION,
            flags: 0,
            num_entries,
            min_seq,
            max_seq,
        }
    }

    pub fn to_bytes(&self) -> [u8; HEADER_SIZE] {
        let mut bytes = [0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(&self.magic);
        bytes[4..6].copy_from_slice(&self.version.to_le_bytes());
        bytes[6..8].copy_from_slice(&self.flags.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.num_entries.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.min_seq.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.max_seq.to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: &[u8; HEADER_SIZE]) -> Self {
        Self {
            magic: bytes[0..4].try_into().unwrap(),
            version: u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
            flags: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
            num_entries: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            min_seq: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            max_seq: u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
        }
    }
}

/// Segment footer containing offsets to each section.
#[derive(Debug, Clone, Copy)]
pub struct SegmentFooter {
    pub pk_offsets_offset: u64,
    pub pk_offsets_len: u64,
    pub pk_data_offset: u64,
    pub pk_data_len: u64,
    pub file_ids_offset: u64,
    pub row_positions_offset: u64,
    pub sequences_offset: u64,
    pub flags_offset: u64,
    pub bloom_offset: u64,
    pub bloom_len: u64,
    pub checksum: u32,
}

impl SegmentFooter {
    pub fn to_bytes(&self) -> [u8; FOOTER_SIZE] {
        let mut bytes = [0u8; FOOTER_SIZE];

        bytes[0..8].copy_from_slice(&self.pk_offsets_offset.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.pk_offsets_len.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.pk_data_offset.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.pk_data_len.to_le_bytes());
        bytes[32..40].copy_from_slice(&self.file_ids_offset.to_le_bytes());
        bytes[40..48].copy_from_slice(&self.row_positions_offset.to_le_bytes());
        bytes[48..56].copy_from_slice(&self.sequences_offset.to_le_bytes());
        bytes[56..64].copy_from_slice(&self.flags_offset.to_le_bytes());
        bytes[64..72].copy_from_slice(&self.bloom_offset.to_le_bytes());
        bytes[72..80].copy_from_slice(&self.bloom_len.to_le_bytes());
        bytes[80..84].copy_from_slice(&self.checksum.to_le_bytes());
        // bytes[84..88] reserved (zeros)
        bytes[88..92].copy_from_slice(&SEGMENT_MAGIC);

        bytes
    }

    pub fn from_bytes(bytes: &[u8; FOOTER_SIZE]) -> Self {
        Self {
            pk_offsets_offset: u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            pk_offsets_len: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            pk_data_offset: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            pk_data_len: u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
            file_ids_offset: u64::from_le_bytes(bytes[32..40].try_into().unwrap()),
            row_positions_offset: u64::from_le_bytes(bytes[40..48].try_into().unwrap()),
            sequences_offset: u64::from_le_bytes(bytes[48..56].try_into().unwrap()),
            flags_offset: u64::from_le_bytes(bytes[56..64].try_into().unwrap()),
            bloom_offset: u64::from_le_bytes(bytes[64..72].try_into().unwrap()),
            bloom_len: u64::from_le_bytes(bytes[72..80].try_into().unwrap()),
            checksum: u32::from_le_bytes(bytes[80..84].try_into().unwrap()),
        }
    }
}

/// Metadata about a written segment.
#[derive(Debug, Clone)]
pub struct SegmentMeta {
    /// Unique segment identifier.
    pub segment_id: String,
    /// Number of entries in the segment.
    pub num_entries: u64,
    /// Minimum sequence number in the segment.
    pub min_seq: u64,
    /// Maximum sequence number in the segment.
    pub max_seq: u64,
    /// Size of the segment file in bytes.
    pub size_bytes: u64,
}
