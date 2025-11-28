//! Configuration for the PK Index.
//!
//! Design decisions:
//!
//! 1. Sensible defaults - Should work well for most workloads without tuning.
//!    256 buckets, 64MB memtables, 1% bloom FPR are reasonable starting points.
//!
//! 2. Builder pattern - Makes it easy to override just what you need:
//!    `Config::builder().memtable_size_mb(128).build()`
//!
//! 3. Validation on build - Fail fast with clear error messages.
//!    Don't let someone create a config with 0 buckets and discover it later.
//!
//! 4. Units in method names - `memtable_size_mb()` not `memtable_size()`.
//!    Prevents "is this bytes or megabytes?" confusion.
//!
//! 5. Immutable after build - Config is used throughout the system.
//!    Mutating it mid-operation would be chaos.

use std::path::PathBuf;
use crate::types::error::{PkIndexError, Result};

/// Default number of buckets.
/// 256 is a good balance - enough parallelism, not too much overhead.
/// Powers of 2 make modulo operations slightly faster.
pub const DEFAULT_NUM_BUCKETS: usize = 256;

/// Default memtable size in bytes (64 MB).
/// Larger = fewer flushes, but more memory and longer recovery.
pub const DEFAULT_MEMTABLE_SIZE: usize = 64 * 1024 * 1024;

/// Default bloom filter false positive rate (1%).
/// Lower = more memory for blooms, fewer disk reads.
/// 1% is a good balance for most workloads.
pub const DEFAULT_BLOOM_FPR: f64 = 0.01;

/// Default max segments per bucket before compaction triggers.
/// More segments = more bloom checks per lookup.
/// 12 keeps worst-case lookup bounded.
pub const DEFAULT_MAX_SEGMENTS_PER_BUCKET: usize = 12;

/// WAL sync policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPolicy {
    /// Sync (fsync) after every write.
    /// Most durable: acknowledged write is always on disk.
    /// Slower: fsync is expensive (~1ms on SSD).
    Immediate,

    /// Sync periodically or when buffer is full.
    /// Less durable: crash can lose recent writes.
    /// Faster: fewer fsyncs, better throughput.
    /// NOT RECOMMENDED for production.
    Batched {
        /// Maximum bytes before forced sync.
        max_bytes: usize,
    },
}

impl Default for SyncPolicy {
    fn default() -> Self {
        // Default to immediate sync for durability
        SyncPolicy::Immediate
    }
}

/// Configuration for the PK Index.
///
/// Create using `Config::builder()` or `Config::default()`.
///
/// # Examples
///
/// ```
/// use pk_index::Config;
///
/// // Use defaults (recommended starting point)
/// let config = Config::default();
///
/// // Customize for your workload
/// let config = Config::builder()
///     .memtable_size_mb(128)      // Larger memtables
///     .bloom_fpr(0.005)           // More aggressive bloom filtering
///     .build()
///     .expect("valid config");
/// ```
#[derive(Debug, Clone)]
pub struct Config {
    /// Number of buckets for partitioning.
    /// Keys are routed to buckets via hash(pk) % num_buckets.
    num_buckets: usize,

    /// Memtable size threshold in bytes.
    /// When a bucket's memtable exceeds this, it triggers a flush.
    memtable_size: usize,

    /// Bloom filter false positive rate.
    /// Lower values use more memory but skip more disk reads.
    bloom_fpr: f64,

    /// Maximum segments per bucket before compaction.
    max_segments_per_bucket: usize,

    /// WAL sync policy.
    sync_policy: SyncPolicy,

    /// Data directory path.
    /// If None, must be provided when opening the index.
    data_dir: Option<PathBuf>,
}

impl Config {
    /// Create a new ConfigBuilder.
    pub fn builder() -> ConfigBuilder {
        ConfigBuilder::new()
    }

    /// Get the number of buckets.
    pub fn num_buckets(&self) -> usize {
        self.num_buckets
    }

    /// Get the memtable size threshold in bytes.
    pub fn memtable_size(&self) -> usize {
        self.memtable_size
    }

    /// Get the bloom filter false positive rate.
    pub fn bloom_fpr(&self) -> f64 {
        self.bloom_fpr
    }

    /// Get the maximum segments per bucket.
    pub fn max_segments_per_bucket(&self) -> usize {
        self.max_segments_per_bucket
    }

    /// Get the sync policy.
    pub fn sync_policy(&self) -> SyncPolicy {
        self.sync_policy
    }

    /// Get the data directory, if configured.
    pub fn data_dir(&self) -> Option<&PathBuf> {
        self.data_dir.as_ref()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            num_buckets: DEFAULT_NUM_BUCKETS,
            memtable_size: DEFAULT_MEMTABLE_SIZE,
            bloom_fpr: DEFAULT_BLOOM_FPR,
            max_segments_per_bucket: DEFAULT_MAX_SEGMENTS_PER_BUCKET,
            sync_policy: SyncPolicy::default(),
            data_dir: None,
        }
    }
}

/// Builder for Config.
///
/// Allows fluent configuration with validation on build.
#[derive(Debug, Clone)]
pub struct ConfigBuilder {
    config: Config,
}

impl ConfigBuilder {
    /// Create a new builder with default values.
    pub fn new() -> Self {
        Self {
            config: Config::default(),
        }
    }

    /// Set the number of buckets.
    ///
    /// Must be at least 1. Powers of 2 are recommended for even distribution.
    pub fn num_buckets(mut self, n: usize) -> Self {
        self.config.num_buckets = n;
        self
    }

    /// Set the memtable size in megabytes.
    ///
    /// This is per-bucket. Larger values mean fewer flushes but more memory.
    pub fn memtable_size_mb(mut self, mb: usize) -> Self {
        self.config.memtable_size = mb * 1024 * 1024;
        self
    }

    /// Set the memtable size in bytes.
    ///
    /// Prefer `memtable_size_mb()` for readability.
    pub fn memtable_size_bytes(mut self, bytes: usize) -> Self {
        self.config.memtable_size = bytes;
        self
    }

    /// Set the bloom filter false positive rate.
    ///
    /// Must be between 0 and 1 (exclusive).
    /// Lower values use more memory but reduce disk reads.
    /// Typical values: 0.01 (1%) to 0.001 (0.1%).
    pub fn bloom_fpr(mut self, fpr: f64) -> Self {
        self.config.bloom_fpr = fpr;
        self
    }

    /// Set the maximum segments per bucket before compaction.
    ///
    /// Lower values mean more frequent compaction but fewer segments to check.
    pub fn max_segments_per_bucket(mut self, n: usize) -> Self {
        self.config.max_segments_per_bucket = n;
        self
    }

    /// Set the WAL sync policy.
    pub fn sync_policy(mut self, policy: SyncPolicy) -> Self {
        self.config.sync_policy = policy;
        self
    }

    /// Set the data directory.
    pub fn data_dir<P: Into<PathBuf>>(mut self, path: P) -> Self {
        self.config.data_dir = Some(path.into());
        self
    }

    /// Build the config, validating all values.
    ///
    /// Returns an error if any values are invalid.
    pub fn build(self) -> Result<Config> {
        self.validate()?;
        Ok(self.config)
    }

    /// Validate the configuration.
    fn validate(&self) -> Result<()> {
        if self.config.num_buckets == 0 {
            return Err(PkIndexError::InvalidConfig {
                message: "num_buckets must be at least 1".to_string(),
            });
        }

        if self.config.memtable_size == 0 {
            return Err(PkIndexError::InvalidConfig {
                message: "memtable_size must be at least 1 byte".to_string(),
            });
        }

        if self.config.bloom_fpr <= 0.0 || self.config.bloom_fpr >= 1.0 {
            return Err(PkIndexError::InvalidConfig {
                message: format!(
                    "bloom_fpr must be between 0 and 1 (exclusive), got {}",
                    self.config.bloom_fpr
                ),
            });
        }

        if self.config.max_segments_per_bucket == 0 {
            return Err(PkIndexError::InvalidConfig {
                message: "max_segments_per_bucket must be at least 1".to_string(),
            });
        }

        Ok(())
    }
}

impl Default for ConfigBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = Config::default();

        assert_eq!(config.num_buckets(), DEFAULT_NUM_BUCKETS);
        assert_eq!(config.memtable_size(), DEFAULT_MEMTABLE_SIZE);
        assert_eq!(config.bloom_fpr(), DEFAULT_BLOOM_FPR);
        assert_eq!(config.max_segments_per_bucket(), DEFAULT_MAX_SEGMENTS_PER_BUCKET);
        assert_eq!(config.sync_policy(), SyncPolicy::Immediate);
        assert!(config.data_dir().is_none());
    }

    #[test]
    fn test_builder_memtable_size_mb() {
        let config = Config::builder()
            .memtable_size_mb(128)
            .build()
            .unwrap();

        assert_eq!(config.memtable_size(), 128 * 1024 * 1024);
    }

    #[test]
    fn test_builder_all_options() {
        let config = Config::builder()
            .num_buckets(512)
            .memtable_size_mb(256)
            .bloom_fpr(0.005)
            .max_segments_per_bucket(8)
            .sync_policy(SyncPolicy::Batched { max_bytes: 1024 * 1024 })
            .data_dir("/tmp/pk-index")
            .build()
            .unwrap();

        assert_eq!(config.num_buckets(), 512);
        assert_eq!(config.memtable_size(), 256 * 1024 * 1024);
        assert_eq!(config.bloom_fpr(), 0.005);
        assert_eq!(config.max_segments_per_bucket(), 8);
        assert!(matches!(config.sync_policy(), SyncPolicy::Batched { .. }));
        assert_eq!(config.data_dir().unwrap().to_str().unwrap(), "/tmp/pk-index");
    }

    #[test]
    fn test_validation_zero_buckets() {
        let result = Config::builder()
            .num_buckets(0)
            .build();

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, PkIndexError::InvalidConfig { .. }));
    }

    #[test]
    fn test_validation_zero_memtable() {
        let result = Config::builder()
            .memtable_size_bytes(0)
            .build();

        assert!(result.is_err());
    }

    #[test]
    fn test_validation_invalid_bloom_fpr() {
        // FPR = 0 is invalid
        let result = Config::builder()
            .bloom_fpr(0.0)
            .build();
        assert!(result.is_err());

        // FPR = 1 is invalid
        let result = Config::builder()
            .bloom_fpr(1.0)
            .build();
        assert!(result.is_err());

        // FPR > 1 is invalid
        let result = Config::builder()
            .bloom_fpr(1.5)
            .build();
        assert!(result.is_err());

        // Negative FPR is invalid
        let result = Config::builder()
            .bloom_fpr(-0.1)
            .build();
        assert!(result.is_err());
    }

    #[test]
    fn test_validation_zero_max_segments() {
        let result = Config::builder()
            .max_segments_per_bucket(0)
            .build();

        assert!(result.is_err());
    }

    #[test]
    fn test_sync_policy_default() {
        assert_eq!(SyncPolicy::default(), SyncPolicy::Immediate);
    }
}
