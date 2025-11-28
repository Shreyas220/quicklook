//! Core types for the PK Index.
//!
//! This module contains the fundamental data structures used throughout
//! the index. These types are re-exported at the crate root for convenience.
//!
//! # Types
//!
//! - [`PrimaryKey`] - The key type, optimized for small keys (≤16 bytes)
//! - [`PkEntry`] - An entry in the index (pk → location or tombstone)
//! - [`Location`] - The result of a lookup (file_id, row_pos, seq)
//! - [`Config`] - Configuration for the index
//! - [`PkIndexError`] - Error types
//!
//! # Example
//!
//! ```
//! use pk_index::{PrimaryKey, PkEntry, Config};
//!
//! // Create a primary key
//! let pk = PrimaryKey::new(b"user_12345");
//!
//! // Create an entry
//! let entry = PkEntry::new(pk, 42, 1000, 1);
//!
//! // Create a config
//! let config = Config::default();
//! ```

pub mod config;
pub mod entry;
pub mod error;
pub mod pk;

// Re-export main types at module level
pub use config::{Config, ConfigBuilder, SyncPolicy};
pub use entry::{Location, PkEntry};
pub use error::{PkIndexError, Result};
pub use pk::PrimaryKey;
