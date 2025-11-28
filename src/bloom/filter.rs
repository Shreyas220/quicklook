//! Bloom filter implementation.
//!
//! A bloom filter is a space-efficient probabilistic data structure that
//! answers set membership queries. It can have false positives but never
//! false negatives.
//!
//! - "Definitely not in set" → correct (0% false negative)
//! - "Maybe in set" → might be wrong (FPR% false positive)
//!
//! We use double hashing to generate k hash values from a single xxh3_128
//! computation, following the Kirsch-Mitzenmacher technique.
//!
//! References:
//! - Bloom (1970): "Space/Time Trade-offs in Hash Coding with Allowable Errors"
//! - Kirsch & Mitzenmacher (2006): "Less Hashing, Same Performance"

use xxhash_rust::xxh3::xxh3_128;
use crate::types::error::{PkIndexError, Result};

/// Magic bytes for bloom filter files.
const BLOOM_MAGIC: [u8; 4] = *b"BLOM";

/// Current format version.
const BLOOM_VERSION: u8 = 1;

/// Header size in bytes.
const HEADER_SIZE: usize = 24;

/// A bloom filter for fast set membership testing.
///
/// This is an immutable structure - once built, it cannot be modified.
/// Use [`BloomBuilder`] to construct a bloom filter.
#[derive(Clone)]
pub struct BloomFilter {
    /// Bit array stored as u64s for efficiency.
    bits: Vec<u64>,

    /// Number of bits in the filter (m).
    num_bits: u64,

    /// Number of hash functions (k).
    num_hashes: u8,
}

impl BloomFilter {
    /// Check if the key might be in the set.
    ///
    /// Returns:
    /// - `false` → key is definitely NOT in the set
    /// - `true` → key MIGHT be in the set (possible false positive)
    ///
    /// # Example
    ///
    /// ```
    /// use pk_index::bloom::BloomBuilder;
    ///
    /// let mut builder = BloomBuilder::new(1000, 0.01);
    /// builder.add(b"hello");
    /// let filter = builder.build();
    ///
    /// assert!(filter.might_contain(b"hello"));   // Definitely true
    /// // filter.might_contain(b"world") might be true or false
    /// ```
    #[inline]
    pub fn might_contain(&self, key: &[u8]) -> bool {
        let (h1, h2) = self.hash_pair(key);

        for i in 0..self.num_hashes as u64 {
            let bit_idx = self.nth_hash(h1, h2, i);
            if !self.get_bit(bit_idx) {
                return false; // Definitely not in set
            }
        }

        true // Maybe in set
    }

    /// Get the number of bits in this filter.
    pub fn num_bits(&self) -> u64 {
        self.num_bits
    }

    /// Get the number of hash functions.
    pub fn num_hashes(&self) -> u8 {
        self.num_hashes
    }

    /// Get the size in bytes when serialized.
    pub fn size_bytes(&self) -> usize {
        HEADER_SIZE + self.bits.len() * 8
    }

    /// Serialize the bloom filter to bytes.
    ///
    /// Format:
    /// - 4 bytes: magic "BLOM"
    /// - 1 byte: version
    /// - 1 byte: num_hashes
    /// - 2 bytes: reserved
    /// - 8 bytes: num_bits
    /// - 8 bytes: num_u64s
    /// - N*8 bytes: bit data
    pub fn to_bytes(&self) -> Vec<u8> {
        let num_u64s = self.bits.len() as u64;
        let total_size = HEADER_SIZE + (num_u64s as usize * 8);
        let mut bytes = Vec::with_capacity(total_size);

        // Header
        bytes.extend_from_slice(&BLOOM_MAGIC);
        bytes.push(BLOOM_VERSION);
        bytes.push(self.num_hashes);
        bytes.extend_from_slice(&[0u8; 2]); // reserved
        bytes.extend_from_slice(&self.num_bits.to_le_bytes());
        bytes.extend_from_slice(&num_u64s.to_le_bytes());

        // Bit data
        for &word in &self.bits {
            bytes.extend_from_slice(&word.to_le_bytes());
        }

        bytes
    }

    /// Deserialize a bloom filter from bytes.
    ///
    /// Returns an error if the format is invalid.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < HEADER_SIZE {
            return Err(PkIndexError::Corruption {
                message: format!(
                    "Bloom filter too small: {} bytes, need at least {}",
                    bytes.len(),
                    HEADER_SIZE
                ),
            });
        }

        // Check magic
        let magic: [u8; 4] = bytes[0..4].try_into().unwrap();
        if magic != BLOOM_MAGIC {
            return Err(PkIndexError::InvalidMagic {
                expected: BLOOM_MAGIC,
                actual: magic,
            });
        }

        // Check version
        let version = bytes[4];
        if version > BLOOM_VERSION {
            return Err(PkIndexError::UnsupportedVersion {
                file_version: version as u16,
                max_supported: BLOOM_VERSION as u16,
            });
        }

        let num_hashes = bytes[5];
        // bytes[6..8] are reserved

        let num_bits = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let num_u64s = u64::from_le_bytes(bytes[16..24].try_into().unwrap());

        // Validate size
        let expected_size = HEADER_SIZE + (num_u64s as usize * 8);
        if bytes.len() < expected_size {
            return Err(PkIndexError::Corruption {
                message: format!(
                    "Bloom filter truncated: {} bytes, expected {}",
                    bytes.len(),
                    expected_size
                ),
            });
        }

        // Read bit data
        let mut bits = Vec::with_capacity(num_u64s as usize);
        for i in 0..num_u64s as usize {
            let offset = HEADER_SIZE + i * 8;
            let word = u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            bits.push(word);
        }

        Ok(Self {
            bits,
            num_bits,
            num_hashes,
        })
    }

    /// Compute hash pair using xxh3_128.
    ///
    /// Returns (h1, h2) where:
    /// - h1 = lower 64 bits of xxh3_128
    /// - h2 = upper 64 bits of xxh3_128
    #[inline]
    fn hash_pair(&self, key: &[u8]) -> (u64, u64) {
        let hash = xxh3_128(key);
        let h1 = hash as u64;           // Lower 64 bits
        let h2 = (hash >> 64) as u64;   // Upper 64 bits
        (h1, h2)
    }

    /// Compute the i-th hash value using double hashing.
    ///
    /// h_i = (h1 + i * h2) mod num_bits
    #[inline]
    fn nth_hash(&self, h1: u64, h2: u64, i: u64) -> u64 {
        // Use wrapping operations to avoid overflow
        h1.wrapping_add(i.wrapping_mul(h2)) % self.num_bits
    }

    /// Get the value of a specific bit.
    #[inline]
    fn get_bit(&self, bit_idx: u64) -> bool {
        let word_idx = (bit_idx / 64) as usize;
        let bit_offset = bit_idx % 64;

        if word_idx >= self.bits.len() {
            return false;
        }

        (self.bits[word_idx] >> bit_offset) & 1 == 1
    }
}

impl std::fmt::Debug for BloomFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BloomFilter")
            .field("num_bits", &self.num_bits)
            .field("num_hashes", &self.num_hashes)
            .field("size_bytes", &self.size_bytes())
            .finish()
    }
}

/// Builder for constructing a BloomFilter.
///
/// # Example
///
/// ```
/// use pk_index::bloom::BloomBuilder;
///
/// // Create builder for 10000 items with 1% FPR
/// let mut builder = BloomBuilder::new(10000, 0.01);
///
/// // Add items
/// builder.add(b"key1");
/// builder.add(b"key2");
/// builder.add(b"key3");
///
/// // Build the filter
/// let filter = builder.build();
///
/// assert!(filter.might_contain(b"key1"));
/// assert!(filter.might_contain(b"key2"));
/// ```
pub struct BloomBuilder {
    /// Bit array being constructed.
    bits: Vec<u64>,

    /// Number of bits (m).
    num_bits: u64,

    /// Number of hash functions (k).
    num_hashes: u8,
}

impl BloomBuilder {
    /// Create a new BloomBuilder.
    ///
    /// # Arguments
    ///
    /// * `expected_items` - Expected number of items to be added
    /// * `fpr` - Target false positive rate (0 < fpr < 1)
    ///
    /// # Panics
    ///
    /// Panics if `expected_items` is 0 or `fpr` is not in (0, 1).
    ///
    /// # Math
    ///
    /// Optimal parameters:
    /// - m = -n * ln(p) / (ln(2))²  (number of bits)
    /// - k = (m/n) * ln(2)          (number of hash functions)
    ///
    /// where n = expected_items, p = fpr
    pub fn new(expected_items: usize, fpr: f64) -> Self {
        assert!(expected_items > 0, "expected_items must be > 0");
        assert!(fpr > 0.0 && fpr < 1.0, "fpr must be in (0, 1)");

        let n = expected_items as f64;
        let p = fpr;

        // Calculate optimal number of bits
        // m = -n * ln(p) / (ln(2))²
        let ln2 = std::f64::consts::LN_2;
        let ln2_squared = ln2 * ln2;
        let m = (-n * p.ln() / ln2_squared).ceil() as u64;

        // Calculate optimal number of hash functions
        // k = (m/n) * ln(2)
        let k = ((m as f64 / n) * ln2).round() as u8;
        let k = k.max(1).min(16); // Clamp to reasonable range

        // Round up to multiple of 64 for alignment
        let num_u64s = ((m + 63) / 64) as usize;
        let num_bits = num_u64s as u64 * 64;

        Self {
            bits: vec![0u64; num_u64s],
            num_bits,
            num_hashes: k,
        }
    }

    /// Create a builder with explicit parameters.
    ///
    /// Use this when you need exact control over the filter size.
    pub fn with_params(num_bits: u64, num_hashes: u8) -> Self {
        assert!(num_bits > 0, "num_bits must be > 0");
        assert!(num_hashes > 0, "num_hashes must be > 0");

        let num_u64s = ((num_bits + 63) / 64) as usize;
        let num_bits = num_u64s as u64 * 64;

        Self {
            bits: vec![0u64; num_u64s],
            num_bits,
            num_hashes,
        }
    }

    /// Add a key to the bloom filter.
    pub fn add(&mut self, key: &[u8]) {
        let (h1, h2) = self.hash_pair(key);

        for i in 0..self.num_hashes as u64 {
            let bit_idx = self.nth_hash(h1, h2, i);
            self.set_bit(bit_idx);
        }
    }

    /// Build the immutable BloomFilter.
    ///
    /// Consumes the builder.
    pub fn build(self) -> BloomFilter {
        BloomFilter {
            bits: self.bits,
            num_bits: self.num_bits,
            num_hashes: self.num_hashes,
        }
    }

    /// Get current parameters (for debugging/testing).
    pub fn params(&self) -> (u64, u8) {
        (self.num_bits, self.num_hashes)
    }

    /// Compute hash pair (same as BloomFilter).
    #[inline]
    fn hash_pair(&self, key: &[u8]) -> (u64, u64) {
        let hash = xxh3_128(key);
        let h1 = hash as u64;
        let h2 = (hash >> 64) as u64;
        (h1, h2)
    }

    /// Compute nth hash (same as BloomFilter).
    #[inline]
    fn nth_hash(&self, h1: u64, h2: u64, i: u64) -> u64 {
        h1.wrapping_add(i.wrapping_mul(h2)) % self.num_bits
    }

    /// Set a specific bit to 1.
    #[inline]
    fn set_bit(&mut self, bit_idx: u64) {
        let word_idx = (bit_idx / 64) as usize;
        let bit_offset = bit_idx % 64;
        self.bits[word_idx] |= 1u64 << bit_offset;
    }
}

/// Calculate the optimal parameters for a bloom filter.
///
/// Returns (num_bits, num_hashes) for the given expected items and FPR.
/// Useful for capacity planning.
///
/// # Example
///
/// ```
/// use pk_index::bloom::optimal_params;
///
/// let (bits, hashes) = optimal_params(1_000_000, 0.01);
/// println!("For 1M items at 1% FPR: {} bits, {} hashes", bits, hashes);
/// // Approximately: 9.6M bits (~1.2MB), 7 hashes
/// ```
pub fn optimal_params(expected_items: usize, fpr: f64) -> (u64, u8) {
    let n = expected_items as f64;
    let p = fpr;
    let ln2 = std::f64::consts::LN_2;
    let ln2_squared = ln2 * ln2;

    let m = (-n * p.ln() / ln2_squared).ceil() as u64;
    let k = ((m as f64 / n) * ln2).round() as u8;
    let k = k.max(1).min(16);

    // Round to multiple of 64
    let num_u64s = (m + 63) / 64;
    let num_bits = num_u64s * 64;

    (num_bits, k)
}

/// Estimate the actual false positive rate for given parameters.
///
/// This is useful for verifying that your configuration achieves
/// the desired FPR.
///
/// # Formula
///
/// FPR ≈ (1 - e^(-kn/m))^k
///
/// where k = num_hashes, n = num_items, m = num_bits
pub fn estimated_fpr(num_bits: u64, num_hashes: u8, num_items: usize) -> f64 {
    let m = num_bits as f64;
    let k = num_hashes as f64;
    let n = num_items as f64;

    // (1 - e^(-kn/m))^k
    let exponent = -k * n / m;
    let base = 1.0 - exponent.exp();
    base.powf(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_operations() {
        let mut builder = BloomBuilder::new(100, 0.01);
        builder.add(b"hello");
        builder.add(b"world");
        let filter = builder.build();

        // Added keys should be found
        assert!(filter.might_contain(b"hello"));
        assert!(filter.might_contain(b"world"));
    }

    #[test]
    fn test_no_false_negatives() {
        // Add 1000 random keys, verify all are found
        let mut builder = BloomBuilder::new(1000, 0.01);
        let keys: Vec<Vec<u8>> = (0..1000)
            .map(|i| format!("key_{}", i).into_bytes())
            .collect();

        for key in &keys {
            builder.add(key);
        }

        let filter = builder.build();

        // Every added key MUST be found (no false negatives)
        for key in &keys {
            assert!(
                filter.might_contain(key),
                "False negative for key: {:?}",
                key
            );
        }
    }

    #[test]
    fn test_false_positive_rate() {
        // Create filter for 10000 items at 1% FPR
        let num_items = 10000;
        let target_fpr = 0.01;

        let mut builder = BloomBuilder::new(num_items, target_fpr);
        for i in 0..num_items {
            builder.add(format!("item_{}", i).as_bytes());
        }
        let filter = builder.build();

        // Test 100000 keys that were NOT added
        let mut false_positives = 0;
        let test_count = 100000;
        for i in 0..test_count {
            let key = format!("not_added_{}", i);
            if filter.might_contain(key.as_bytes()) {
                false_positives += 1;
            }
        }

        let actual_fpr = false_positives as f64 / test_count as f64;

        // Allow 2x tolerance due to randomness
        assert!(
            actual_fpr < target_fpr * 2.0,
            "FPR too high: {:.4} (target: {:.4})",
            actual_fpr,
            target_fpr
        );
    }

    #[test]
    fn test_serialization_roundtrip() {
        let mut builder = BloomBuilder::new(100, 0.01);
        for i in 0..100 {
            builder.add(format!("key_{}", i).as_bytes());
        }
        let original = builder.build();

        // Serialize
        let bytes = original.to_bytes();

        // Deserialize
        let restored = BloomFilter::from_bytes(&bytes).unwrap();

        // Verify same parameters
        assert_eq!(original.num_bits(), restored.num_bits());
        assert_eq!(original.num_hashes(), restored.num_hashes());

        // Verify same behavior
        for i in 0..100 {
            let key = format!("key_{}", i);
            assert_eq!(
                original.might_contain(key.as_bytes()),
                restored.might_contain(key.as_bytes())
            );
        }
    }

    #[test]
    fn test_serialization_invalid_magic() {
        let mut bytes = vec![0u8; 100];
        bytes[0..4].copy_from_slice(b"XXXX");

        let result = BloomFilter::from_bytes(&bytes);
        assert!(matches!(result, Err(PkIndexError::InvalidMagic { .. })));
    }

    #[test]
    fn test_serialization_truncated() {
        let bytes = vec![0u8; 10]; // Too short

        let result = BloomFilter::from_bytes(&bytes);
        assert!(matches!(result, Err(PkIndexError::Corruption { .. })));
    }

    #[test]
    fn test_optimal_params() {
        // 1M items at 1% FPR
        let (bits, hashes) = optimal_params(1_000_000, 0.01);

        // Should be approximately 9.6M bits
        assert!(bits > 9_000_000 && bits < 10_000_000);

        // Should be 7 hashes
        assert_eq!(hashes, 7);
    }

    #[test]
    fn test_estimated_fpr() {
        let (bits, hashes) = optimal_params(10000, 0.01);
        let estimated = estimated_fpr(bits, hashes, 10000);

        // Should be close to target
        assert!(estimated < 0.02, "Estimated FPR: {}", estimated);
    }

    #[test]
    fn test_with_params() {
        let builder = BloomBuilder::with_params(1024, 5);
        let (bits, hashes) = builder.params();

        assert_eq!(bits, 1024);
        assert_eq!(hashes, 5);
    }

    #[test]
    fn test_empty_key() {
        let mut builder = BloomBuilder::new(10, 0.01);
        builder.add(b"");
        let filter = builder.build();

        assert!(filter.might_contain(b""));
    }

    #[test]
    fn test_large_key() {
        let large_key = vec![42u8; 10000];
        let mut builder = BloomBuilder::new(10, 0.01);
        builder.add(&large_key);
        let filter = builder.build();

        assert!(filter.might_contain(&large_key));
    }

    #[test]
    fn test_size_bytes() {
        let builder = BloomBuilder::new(1000, 0.01);
        let filter = builder.build();

        let expected = HEADER_SIZE + filter.bits.len() * 8;
        assert_eq!(filter.size_bytes(), expected);
        assert_eq!(filter.to_bytes().len(), expected);
    }
}
