//! Primary Key type with small buffer optimization.
//!
//! Design decisions:
//!
//! 1. SmallVec<[u8; 16]> - Most PKs are UUIDs (16 bytes) or smaller.
//!    Using SmallVec means no heap allocation for the common case.
//!    Larger keys fall back to heap allocation automatically.
//!
//! 2. Pre-computed hash - We hash for bucket routing on every operation.
//!    Computing hash once at construction time saves repeated work.
//!    We store the hash alongside the bytes.
//!
//! 3. Ord implementation - Required for binary search in segments.
//!    We compare bytes lexicographically, which is simple and fast.
//!
//! 4. The hash is NOT part of equality - Two keys with same bytes are
//!    equal even if constructed differently. Hash is purely for routing.

use smallvec::SmallVec;
use xxhash_rust::xxh3::xxh3_64;
use std::cmp::Ordering;
use std::fmt;

/// Inline buffer size for SmallVec.
/// 16 bytes = UUID size, the most common PK type.
const INLINE_SIZE: usize = 16;

/// A primary key for the index.
///
/// This represents the key that maps to a (file_id, row_pos) location.
/// Optimized for the common case of UUID-sized keys (16 bytes or less)
/// to avoid heap allocation.
///
/// # Examples
///
/// ```
/// use pk_index::PrimaryKey;
///
/// // From bytes (common case)
/// let pk = PrimaryKey::new(b"user_12345");
///
/// // From UUID bytes
/// let uuid_bytes: [u8; 16] = [0; 16];
/// let pk = PrimaryKey::new(&uuid_bytes);
///
/// // Get the bucket for routing
/// let bucket = pk.bucket(256);
/// assert!(bucket < 256);
/// ```
#[derive(Clone)]
pub struct PrimaryKey {
    /// The key bytes. Uses SmallVec for inline storage of small keys.
    bytes: SmallVec<[u8; INLINE_SIZE]>,

    /// Pre-computed hash for bucket routing.
    /// Computed once at construction to avoid repeated hashing.
    hash: u64,
}

impl PrimaryKey {
    /// Create a new PrimaryKey from bytes.
    ///
    /// The hash is computed immediately and cached for later use.
    /// For keys <= 16 bytes, no heap allocation occurs.
    #[inline]
    pub fn new(bytes: &[u8]) -> Self {
        let hash = xxh3_64(bytes);
        Self {
            bytes: SmallVec::from_slice(bytes),
            hash,
        }
    }

    /// Get the raw bytes of this key.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Get the length of this key in bytes.
    #[inline]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Check if this key is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Get the pre-computed hash.
    ///
    /// This is a 64-bit xxh3 hash of the key bytes.
    /// Used for bucket routing and bloom filter probing.
    #[inline]
    pub fn hash(&self) -> u64 {
        self.hash
    }

    /// Compute which bucket this key belongs to.
    ///
    /// Returns a value in range [0, num_buckets).
    /// This is a simple modulo of the hash.
    ///
    /// # Arguments
    /// * `num_buckets` - Total number of buckets (typically 256)
    #[inline]
    pub fn bucket(&self, num_buckets: usize) -> usize {
        (self.hash as usize) % num_buckets
    }
}

// Equality based on bytes only, not hash.
// Two keys with same bytes are equal regardless of how they were constructed.
impl PartialEq for PrimaryKey {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

impl Eq for PrimaryKey {}

// Ordering based on bytes only (lexicographic).
// This is used for binary search in sorted segments.
impl Ord for PrimaryKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.bytes.cmp(&other.bytes)
    }
}

impl PartialOrd for PrimaryKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// Hash trait implementation uses pre-computed hash.
// This allows PrimaryKey to be used in HashMaps efficiently.
impl std::hash::Hash for PrimaryKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // We use the pre-computed xxh3 hash, not the bytes.
        // This is faster and the hash is already high quality.
        state.write_u64(self.hash);
    }
}

// Debug format shows hex bytes for readability.
impl fmt::Debug for PrimaryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PrimaryKey(")?;
        for byte in self.bytes.iter() {
            write!(f, "{:02x}", byte)?;
        }
        write!(f, ")")
    }
}

// Display format - same as debug for now.
impl fmt::Display for PrimaryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

// Convenient conversion from common types.
impl From<&[u8]> for PrimaryKey {
    fn from(bytes: &[u8]) -> Self {
        Self::new(bytes)
    }
}

impl From<Vec<u8>> for PrimaryKey {
    fn from(bytes: Vec<u8>) -> Self {
        Self::new(&bytes)
    }
}

impl From<&str> for PrimaryKey {
    fn from(s: &str) -> Self {
        Self::new(s.as_bytes())
    }
}

impl From<String> for PrimaryKey {
    fn from(s: String) -> Self {
        Self::new(s.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_new_small_key() {
        // Small key should not allocate on heap
        let pk = PrimaryKey::new(b"hello");
        assert_eq!(pk.len(), 5);
        assert_eq!(pk.as_bytes(), b"hello");
    }

    #[test]
    fn test_new_uuid_sized_key() {
        // UUID-sized key (16 bytes) should be inline
        let bytes: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let pk = PrimaryKey::new(&bytes);
        assert_eq!(pk.len(), 16);
        assert_eq!(pk.as_bytes(), &bytes);
    }

    #[test]
    fn test_new_large_key() {
        // Large key falls back to heap (still works, just allocates)
        let bytes = vec![42u8; 100];
        let pk = PrimaryKey::new(&bytes);
        assert_eq!(pk.len(), 100);
        assert_eq!(pk.as_bytes(), &bytes[..]);
    }

    #[test]
    fn test_hash_consistency() {
        // Same bytes should produce same hash
        let pk1 = PrimaryKey::new(b"test_key");
        let pk2 = PrimaryKey::new(b"test_key");
        assert_eq!(pk1.hash(), pk2.hash());
    }

    #[test]
    fn test_hash_distribution() {
        // Different keys should (usually) produce different hashes
        let pk1 = PrimaryKey::new(b"key_1");
        let pk2 = PrimaryKey::new(b"key_2");
        assert_ne!(pk1.hash(), pk2.hash());
    }

    #[test]
    fn test_bucket_routing() {
        let pk = PrimaryKey::new(b"test_key");

        // Bucket should be in valid range
        let bucket = pk.bucket(256);
        assert!(bucket < 256);

        // Same key should always route to same bucket
        assert_eq!(pk.bucket(256), pk.bucket(256));
    }

    #[test]
    fn test_equality() {
        let pk1 = PrimaryKey::new(b"same");
        let pk2 = PrimaryKey::new(b"same");
        let pk3 = PrimaryKey::new(b"different");

        assert_eq!(pk1, pk2);
        assert_ne!(pk1, pk3);
    }

    #[test]
    fn test_ordering() {
        let pk_a = PrimaryKey::new(b"aaa");
        let pk_b = PrimaryKey::new(b"bbb");
        let pk_aa = PrimaryKey::new(b"aa");

        // Lexicographic ordering
        assert!(pk_a < pk_b);
        assert!(pk_aa < pk_a); // Shorter comes first if prefix matches
    }

    #[test]
    fn test_hash_trait_for_hashmap() {
        // PrimaryKey should work as HashMap key
        let mut set = HashSet::new();
        set.insert(PrimaryKey::new(b"key1"));
        set.insert(PrimaryKey::new(b"key2"));
        set.insert(PrimaryKey::new(b"key1")); // Duplicate

        assert_eq!(set.len(), 2);
        assert!(set.contains(&PrimaryKey::new(b"key1")));
    }

    #[test]
    fn test_from_conversions() {
        let pk1 = PrimaryKey::from("hello");
        let pk2 = PrimaryKey::from(String::from("hello"));
        let pk3 = PrimaryKey::from(b"hello".as_slice());
        let pk4 = PrimaryKey::from(vec![b'h', b'e', b'l', b'l', b'o']);

        assert_eq!(pk1, pk2);
        assert_eq!(pk2, pk3);
        assert_eq!(pk3, pk4);
    }

    #[test]
    fn test_debug_format() {
        let pk = PrimaryKey::new(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let debug = format!("{:?}", pk);
        assert!(debug.contains("deadbeef"));
    }
}
