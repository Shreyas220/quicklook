//! Segment storage - immutable sorted files containing PK entries.
//!
//! Segments are the on-disk representation of index data. Each segment:
//! - Contains sorted PK entries in columnar format
//! - Has a bloom filter for fast negative lookups
//! - Is immutable once written (never modified, only deleted)
//!
//! # Usage
//!
//! ```ignore
//! use pk_index::segment::{SegmentWriter, SegmentReader};
//!
//! // Write a segment
//! let mut writer = SegmentWriter::new(dir, "seg-001")?;
//! writer.write_entries(&sorted_entries)?;
//! let meta = writer.finish()?;
//!
//! // Read a segment
//! let reader = SegmentReader::open(&path)?;
//! if let Some(location) = reader.lookup_location(&pk)? {
//!     println!("Found at file {}, row {}", location.file_id, location.row_pos);
//! }
//! ```

pub mod format;
pub mod reader;
pub mod writer;

pub use format::{SegmentMeta, SEGMENT_MAGIC, SEGMENT_VERSION};
pub use reader::{SegmentIterator, SegmentReader};
pub use writer::SegmentWriter;
