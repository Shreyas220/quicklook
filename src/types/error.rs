//! Error types for the PK Index.
//!
//! Design philosophy:
//! - Errors should be specific enough to be actionable
//! - IO errors preserve the underlying std::io::Error
//! - Corruption errors include location info for debugging
//! - All errors implement std::error::Error via thiserror

use std::path::PathBuf;
use thiserror::Error;

/// The main error type for PK Index operations.
///
/// This enum covers all error conditions that can occur during index
/// operations. Callers can match on specific variants to decide how
/// to handle different failure modes.
#[derive(Error, Debug)]
pub enum PkIndexError {
    /// IO error during file operations.
    ///
    /// This wraps std::io::Error and is used for all file system operations
    /// including reads, writes, fsyncs, and directory operations.
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// Data corruption detected.
    ///
    /// This indicates the index data on disk doesn't match expected format
    /// or checksums don't validate. The index may need repair or rebuild.
    #[error("Data corruption: {message}")]
    Corruption {
        message: String,
    },

    /// WAL (Write-Ahead Log) corruption detected.
    ///
    /// More specific than general corruption - includes the file and offset
    /// where corruption was detected. Recovery may be able to truncate the
    /// WAL at this point and recover data up to the corruption.
    #[error("WAL corruption in {path:?} at offset {offset}: {message}")]
    WalCorruption {
        path: PathBuf,
        offset: u64,
        message: String,
    },

    /// Segment file corruption detected.
    ///
    /// Includes segment ID for targeted repair. The segment may need to be
    /// rebuilt from WAL or marked as unavailable.
    #[error("Segment corruption in {segment_id}: {message}")]
    SegmentCorruption {
        segment_id: String,
        message: String,
    },

    /// Manifest file not found.
    ///
    /// This is expected on first startup (create new index) but unexpected
    /// on restart (indicates data loss or wrong directory).
    #[error("Manifest not found at {path:?}")]
    ManifestNotFound {
        path: PathBuf,
    },

    /// Manifest references a segment that doesn't exist on disk.
    ///
    /// This indicates either:
    /// - Segment files were deleted externally
    /// - Incomplete sync to object storage
    /// - Bug in segment lifecycle management
    #[error("Segment not found: {segment_id} referenced by manifest but missing from disk")]
    SegmentNotFound {
        segment_id: String,
    },

    /// Invalid configuration provided.
    ///
    /// Returned when Config validation fails (e.g., zero buckets,
    /// invalid bloom FPR, etc.)
    #[error("Invalid configuration: {message}")]
    InvalidConfig {
        message: String,
    },

    /// Checksum mismatch detected.
    ///
    /// The computed checksum doesn't match the stored checksum.
    /// This is a specific form of corruption.
    #[error("Checksum mismatch: expected {expected:#x}, got {actual:#x}")]
    ChecksumMismatch {
        expected: u32,
        actual: u32,
    },

    /// Invalid magic bytes in file header/footer.
    ///
    /// The file doesn't appear to be a valid PK Index file.
    #[error("Invalid magic bytes: expected {expected:?}, got {actual:?}")]
    InvalidMagic {
        expected: [u8; 4],
        actual: [u8; 4],
    },

    /// Unsupported format version.
    ///
    /// The file was written by a newer version of the library.
    #[error("Unsupported version: file has version {file_version}, max supported is {max_supported}")]
    UnsupportedVersion {
        file_version: u16,
        max_supported: u16,
    },
}

/// Result type alias for PK Index operations.
pub type Result<T> = std::result::Result<T, PkIndexError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_display() {
        // Verify error messages are human-readable
        let err = PkIndexError::ChecksumMismatch {
            expected: 0xDEADBEEF,
            actual: 0xCAFEBABE,
        };
        let msg = format!("{}", err);
        // Note: {:#x} formats as lowercase hex
        assert!(msg.contains("deadbeef") || msg.contains("DEADBEEF"));
        assert!(msg.contains("cafebabe") || msg.contains("CAFEBABE"));
    }

    #[test]
    fn test_io_error_conversion() {
        // Verify std::io::Error converts to PkIndexError
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let pk_err: PkIndexError = io_err.into();
        assert!(matches!(pk_err, PkIndexError::Io(_)));
    }
}
