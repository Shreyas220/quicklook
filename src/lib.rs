//! # PK Index
//!
//! A fast, embedded primary key to file location index for data lake engines.
//!
//! ## Overview
//!
//! This library provides an embedded index that maps primary keys to their
//! locations in data files. It's designed for ingestion engines that need to:
//!
//! - Track where each primary key is stored (file ID + row position)
//! - Quickly look up locations to generate positional deletes
//! - Survive crashes without losing acknowledged writes
//! - Scale to billions of keys with millisecond lookups
//!
//! ## Architecture
//!
//! The index uses an LSM-tree inspired design:
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────────┐
//! │                        Write Path                               │
//! │                                                                 │
//! │  pk,file,row,seq → WAL (fsync) → Memtable → Segment (flush)    │
//! └─────────────────────────────────────────────────────────────────┘
//!
//! ┌─────────────────────────────────────────────────────────────────┐
//! │                        Read Path                                │
//! │                                                                 │
//! │  pk → Bucket → Memtable → Segments (bloom + binary search)     │
//! └─────────────────────────────────────────────────────────────────┘
//! ```
//!
//! Key components:
//! - **Buckets**: Hash-partitioned for parallelism (default 256)
//! - **WAL**: Write-ahead log for durability
//! - **Memtable**: In-memory buffer per bucket
//! - **Segments**: Immutable, sorted, compressed files with bloom filters
//! - **Manifest**: Atomic state management for crash recovery
//!
//! ## Quick Start
//!
//! ```ignore
//! use pk_index::{PkIndex, Config};
//!
//! // Open or create an index
//! let config = Config::default();
//! let index = PkIndex::open("/path/to/index", config)?;
//!
//! // Add entries
//! index.add(b"user_123", file_id, row_pos)?;
//!
//! // Look up a key
//! if let Some(location) = index.lookup(b"user_123")? {
//!     println!("Found at file {}, row {}", location.file_id, location.row_pos);
//! }
//!
//! // Delete a key (creates tombstone)
//! index.delete(b"user_123")?;
//!
//! // Graceful shutdown
//! index.close()?;
//! ```
//!
//! ## Design Principles
//!
//! 1. **Durability before acknowledgment**: Writes are not acknowledged until
//!    they're on disk (WAL fsync). Crash after acknowledgment = data preserved.
//!
//! 2. **Immutable segments**: Once written, segment files are never modified.
//!    This simplifies crash recovery and enables object storage replication.
//!
//! 3. **Manifest as truth**: The manifest file defines what segments exist.
//!    Orphan files are cleaned up; missing files are errors.
//!
//! 4. **Bucket isolation**: Each bucket operates independently. Hot buckets
//!    don't block cold buckets.
//!
//! ## Configuration
//!
//! Use [`Config::builder()`] to customize:
//!
//! ```
//! use pk_index::Config;
//!
//! let config = Config::builder()
//!     .num_buckets(512)           // More parallelism
//!     .memtable_size_mb(128)      // Larger buffers
//!     .bloom_fpr(0.005)           // Fewer false positives
//!     .build()
//!     .expect("valid config");
//! ```

// Modules (will be added as we build them)
pub mod types;
pub mod bloom;          // Phase 2
pub mod segment;        // Phase 3-4
pub mod wal;            // Phase 5
pub mod memtable;       // Phase 5
pub mod bucket;         // Phase 6
pub mod manifest;       // Phase 7
pub mod index;          // Phase 8-9: Recovery + Public API
// pub mod compaction; // Phase 10
// pub mod cloud;      // Phase 11

// Re-export core types at crate root for convenience.
// Users can `use pk_index::PrimaryKey` instead of `use pk_index::types::pk::PrimaryKey`.
pub use types::{
    Config,
    ConfigBuilder,
    Location,
    PkEntry,
    PkIndexError,
    PrimaryKey,
    Result,
    SyncPolicy,
};

// Re-export the main index type
pub use index::PkIndex;

// Version information
/// Current format version for segments.
pub const SEGMENT_VERSION: u16 = 1;

/// Magic bytes for segment files.
pub const SEGMENT_MAGIC: [u8; 4] = *b"PKIX";

/// Magic bytes for WAL files.
pub const WAL_MAGIC: [u8; 4] = *b"PWAL";
