//! Manifest - the source of truth for index state.
//!
//! The manifest tracks:
//! - Which segments exist for each bucket
//! - The WAL sequence checkpoint (entries before this are in segments)
//! - Version number for atomic updates
//!
//! The manifest is updated atomically via write-then-rename.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::types::error::{PkIndexError, Result};

/// The manifest file name.
const MANIFEST_FILE: &str = "MANIFEST";

/// Temporary manifest file name during update.
const MANIFEST_TMP: &str = "MANIFEST.tmp";

/// Current version file.
const CURRENT_FILE: &str = "CURRENT";

/// The manifest structure.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Manifest version (incremented on each update).
    pub version: u64,

    /// WAL sequence number checkpoint.
    /// Entries with seq <= this are in segments.
    pub wal_seq: u64,

    /// Segments per bucket.
    /// Key: bucket_id as string (JSON doesn't support integer keys)
    /// Value: list of segment IDs (newest first)
    pub buckets: HashMap<String, Vec<String>>,
}

impl Manifest {
    /// Create a new empty manifest.
    pub fn new() -> Self {
        Self {
            version: 0,
            wal_seq: 0,
            buckets: HashMap::new(),
        }
    }

    /// Load manifest from directory.
    ///
    /// Returns a new empty manifest if no manifest exists.
    pub fn load(dir: &Path) -> Result<Self> {
        let manifest_path = dir.join(MANIFEST_FILE);

        if !manifest_path.exists() {
            return Ok(Self::new());
        }

        let content = fs::read_to_string(&manifest_path)?;
        let manifest: Manifest = serde_json::from_str(&content).map_err(|e| {
            PkIndexError::Corruption {
                message: format!("Failed to parse manifest: {}", e),
            }
        })?;

        Ok(manifest)
    }

    /// Save manifest atomically.
    ///
    /// Uses write-to-temp + rename for atomicity.
    pub fn save(&mut self, dir: &Path) -> Result<()> {
        self.version += 1;

        let manifest_path = dir.join(MANIFEST_FILE);
        let tmp_path = dir.join(MANIFEST_TMP);

        // Write to temp file
        let content = serde_json::to_string_pretty(self).map_err(|e| {
            PkIndexError::Corruption {
                message: format!("Failed to serialize manifest: {}", e),
            }
        })?;

        {
            let mut file = File::create(&tmp_path)?;
            file.write_all(content.as_bytes())?;
            file.sync_all()?;
        }

        // Atomic rename
        fs::rename(&tmp_path, &manifest_path)?;

        // Sync directory
        if let Ok(dir_file) = File::open(dir) {
            let _ = dir_file.sync_all();
        }

        // Update CURRENT file
        let current_path = dir.join(CURRENT_FILE);
        fs::write(&current_path, format!("{}", self.version))?;

        Ok(())
    }

    /// Add a segment to a bucket.
    pub fn add_segment(&mut self, bucket_id: u16, segment_id: String) {
        let key = bucket_id.to_string();
        let segments = self.buckets.entry(key).or_insert_with(Vec::new);
        segments.insert(0, segment_id); // Insert at front (newest first)
    }

    /// Remove segments from a bucket.
    pub fn remove_segments(&mut self, bucket_id: u16, segment_ids: &[String]) {
        let key = bucket_id.to_string();
        if let Some(segments) = self.buckets.get_mut(&key) {
            segments.retain(|id| !segment_ids.contains(id));
        }
    }

    /// Get segments for a bucket.
    pub fn get_segments(&self, bucket_id: u16) -> Vec<String> {
        let key = bucket_id.to_string();
        self.buckets.get(&key).cloned().unwrap_or_default()
    }

    /// Set WAL sequence checkpoint.
    pub fn set_wal_seq(&mut self, seq: u64) {
        self.wal_seq = seq;
    }

    /// Get all segment IDs across all buckets.
    pub fn all_segments(&self) -> Vec<String> {
        self.buckets
            .values()
            .flat_map(|v| v.iter().cloned())
            .collect()
    }
}

impl Default for Manifest {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_new_manifest() {
        let manifest = Manifest::new();
        assert_eq!(manifest.version, 0);
        assert_eq!(manifest.wal_seq, 0);
        assert!(manifest.buckets.is_empty());
    }

    #[test]
    fn test_add_segment() {
        let mut manifest = Manifest::new();
        manifest.add_segment(0, "seg-001".to_string());
        manifest.add_segment(0, "seg-002".to_string());
        manifest.add_segment(1, "seg-003".to_string());

        let bucket_0 = manifest.get_segments(0);
        assert_eq!(bucket_0, vec!["seg-002", "seg-001"]); // Newest first

        let bucket_1 = manifest.get_segments(1);
        assert_eq!(bucket_1, vec!["seg-003"]);
    }

    #[test]
    fn test_remove_segments() {
        let mut manifest = Manifest::new();
        manifest.add_segment(0, "seg-001".to_string());
        manifest.add_segment(0, "seg-002".to_string());
        manifest.add_segment(0, "seg-003".to_string());

        manifest.remove_segments(0, &["seg-001".to_string(), "seg-002".to_string()]);

        let segments = manifest.get_segments(0);
        assert_eq!(segments, vec!["seg-003"]);
    }

    #[test]
    fn test_save_and_load() {
        let dir = TempDir::new().unwrap();
        let mut manifest = Manifest::new();

        manifest.add_segment(0, "seg-001".to_string());
        manifest.set_wal_seq(100);
        manifest.save(dir.path()).unwrap();

        let loaded = Manifest::load(dir.path()).unwrap();
        assert_eq!(loaded.version, 1);
        assert_eq!(loaded.wal_seq, 100);
        assert_eq!(loaded.get_segments(0), vec!["seg-001"]);
    }

    #[test]
    fn test_load_nonexistent() {
        let dir = TempDir::new().unwrap();
        let manifest = Manifest::load(dir.path()).unwrap();
        assert_eq!(manifest.version, 0);
    }

    #[test]
    fn test_version_increment() {
        let dir = TempDir::new().unwrap();
        let mut manifest = Manifest::new();

        manifest.save(dir.path()).unwrap();
        assert_eq!(manifest.version, 1);

        manifest.save(dir.path()).unwrap();
        assert_eq!(manifest.version, 2);

        manifest.save(dir.path()).unwrap();
        assert_eq!(manifest.version, 3);
    }

    #[test]
    fn test_all_segments() {
        let mut manifest = Manifest::new();
        manifest.add_segment(0, "seg-001".to_string());
        manifest.add_segment(0, "seg-002".to_string());
        manifest.add_segment(1, "seg-003".to_string());

        let all = manifest.all_segments();
        assert_eq!(all.len(), 3);
        assert!(all.contains(&"seg-001".to_string()));
        assert!(all.contains(&"seg-002".to_string()));
        assert!(all.contains(&"seg-003".to_string()));
    }
}
