//! Bloom filter for fast negative lookups.
//!
//! This module provides a bloom filter implementation optimized for our
//! PK index use case. The bloom filter is used in segments to quickly
//! skip segments that definitely don't contain a key.
//!
//! # Overview
//!
//! A bloom filter is a probabilistic data structure that can:
//! - Definitely say "not in set" (no false negatives)
//! - Possibly say "in set" incorrectly (false positives)
//!
//! For our use case, false positives mean occasionally doing an
//! unnecessary binary search. That's acceptable. False negatives
//! would mean missing data - unacceptable.
//!
//! # Usage
//!
//! ```
//! use pk_index::bloom::{BloomBuilder, BloomFilter, optimal_params};
//!
//! // Calculate optimal parameters
//! let (bits, hashes) = optimal_params(100_000, 0.01);
//! println!("Need {} bits and {} hashes", bits, hashes);
//!
//! // Build a filter
//! let mut builder = BloomBuilder::new(100_000, 0.01);
//! for i in 0..100_000 {
//!     builder.add(format!("key_{}", i).as_bytes());
//! }
//! let filter = builder.build();
//!
//! // Query the filter
//! if filter.might_contain(b"key_42") {
//!     println!("Key might exist, check the segment");
//! } else {
//!     println!("Key definitely doesn't exist, skip segment");
//! }
//!
//! // Serialize for storage
//! let bytes = filter.to_bytes();
//! let restored = BloomFilter::from_bytes(&bytes).unwrap();
//! ```
//!
//! # Performance
//!
//! - Add: O(k) hash computations (k ≈ 7 for 1% FPR)
//! - Query: O(k) hash computations + O(k) memory lookups
//! - Space: ~10 bits per key for 1% FPR
//!
//! For 800K keys (typical segment size):
//! - Size: ~960KB
//! - Query time: ~50-100 nanoseconds

mod filter;

pub use filter::{estimated_fpr, optimal_params, BloomBuilder, BloomFilter};
