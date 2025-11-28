# pk-index

A high-performance, embedded primary key index library for data lake engines. Maps `pk → (file_id, row_pos)` with sub-microsecond lookups, designed for deduplication and upsert workloads at TB scale.

## Overview

```
┌─────────────────────────────────────────────────────────────────┐
│                         PK INDEX                                │
│                                                                 │
│   pk: "user_123"  ───►  { file_id: 42, row_pos: 1000 }         │
│                                                                 │
│   Use case: "Does this key exist? Where is it?"                │
└─────────────────────────────────────────────────────────────────┘
```

**Target workloads:**
- Deduplication during ingestion (key exists? → skip/update)
- Upsert operations (find existing row to overwrite)
- Point lookups by primary key

**Not for:** Range scans, secondary indexes, full-text search

## Architecture

LSM-tree style with hash-bucketed partitioning:

```
                    ┌─────────────────────────────────────────┐
                    │              PkIndex                    │
                    │                                         │
  write ──────────► │  ┌─────┐  ┌─────┐       ┌─────┐        │
                    │  │ WAL │  │Bucket│ ...  │Bucket│        │
                    │  └──┬──┘  │  0  │       │ 255 │        │
                    │     │     └──┬──┘       └──┬──┘        │
                    │     │        │             │            │
                    │     ▼        ▼             ▼            │
                    │  ┌─────────────────────────────────┐   │
                    │  │  Memtables (in-memory BTreeMap) │   │
                    │  └─────────────────────────────────┘   │
                    │              │ flush                    │
                    │              ▼                          │
                    │  ┌─────────────────────────────────┐   │
                    │  │  Segments (immutable, sorted)   │   │
                    │  │  + Bloom filters for fast skip  │   │
                    │  └─────────────────────────────────┘   │
                    └─────────────────────────────────────────┘
```

**Key components:**

| Component | Purpose |
|-----------|---------|
| **WAL** | Durability - survives crashes |
| **Memtable** | In-memory buffer (BTreeMap per bucket) |
| **Segment** | Immutable sorted file with bloom filter |
| **Bloom Filter** | Fast negative lookups (skip segments) |
| **Manifest** | Atomic state management |

## Usage

```rust
use pk_index::{PkIndex, Config, Result};

fn main() -> Result<()> {
    // Open or create index
    let config = Config::builder()
        .num_buckets(256)        // Hash partitions
        .memtable_size_mb(64)    // Flush threshold
        .build()?;

    let index = PkIndex::open("/path/to/index", config)?;

    // Add entries (single)
    index.add(b"user_123", /*file_id=*/42, /*row_pos=*/1000)?;

    // Add entries (batch - much faster)
    let batch = vec![
        (b"key1".as_slice(), 1u64, 100u64),
        (b"key2".as_slice(), 1u64, 200u64),
        (b"key3".as_slice(), 2u64, 300u64),
    ];
    index.add_batch(batch.into_iter())?;

    // Lookup
    if let Some(loc) = index.lookup(b"user_123")? {
        println!("Found at file {}, row {}", loc.file_id, loc.row_pos);
    }

    // Delete (creates tombstone)
    index.delete(b"user_123")?;

    // Graceful shutdown
    index.close()?;

    Ok(())
}
```

## Performance

Benchmarked on Apple M-series, 100K keys:

```
╔═══════════════════════════════════════════════════════════════╗
║  OPERATION              THROUGHPUT         LATENCY            ║
╠═══════════════════════════════════════════════════════════════╣
║  Batch writes           244K ops/sec       4.1 µs/op          ║
║  Reads (existing)       3.0M ops/sec       0.33 µs/op         ║
║  Reads (missing)        18M ops/sec        0.06 µs/op  ◄──┐   ║
║                                                            │   ║
║  Bloom filter fast-path ────────────────────────────────┘   ║
╚═══════════════════════════════════════════════════════════════╝

Latency percentiles (reads):
  p50:  291 ns
  p90:  334 ns
  p99:  667 ns
  max:  8 µs
```

**At 100GB scale (2B keys, extrapolated):**

| Scenario | Latency |
|----------|---------|
| Miss (hot, RAM) | ~1 µs |
| Miss (cold, SSD page fault) | 80-200 µs |
| Hit (bloom + bsearch, RAM) | 1-5 µs |
| Hit (data on S3) | 25-40 ms p50 |

## Segment File Format

Columnar layout optimized for point lookups:

```
┌────────────────────────────────────────────────────────────┐
│ HEADER (32 bytes)                                          │
│   magic: 0xDEADBEEF, version, num_entries, bucket_id, etc │
├────────────────────────────────────────────────────────────┤
│ PK OFFSETS    [u32; n]     ← locate keys quickly          │
├────────────────────────────────────────────────────────────┤
│ PK DATA       [bytes]      ← variable-length keys         │
├────────────────────────────────────────────────────────────┤
│ FILE IDS      [u64; n]                                     │
├────────────────────────────────────────────────────────────┤
│ ROW POSITIONS [u64; n]                                     │
├────────────────────────────────────────────────────────────┤
│ SEQUENCES     [u64; n]     ← for MVCC ordering            │
├────────────────────────────────────────────────────────────┤
│ FLAGS         [u8; n]      ← tombstone markers            │
├────────────────────────────────────────────────────────────┤
│ BLOOM FILTER  [bytes]      ← 1% FPR, ~1.2 bytes/key       │
├────────────────────────────────────────────────────────────┤
│ FOOTER (92 bytes)          ← offsets to all sections      │
└────────────────────────────────────────────────────────────┘
```

## Configuration

```rust
let config = Config::builder()
    .num_buckets(256)           // More = better parallelism, more files
    .memtable_size_mb(64)       // Larger = fewer flushes, more memory
    .bloom_fpr(0.01)            // Lower = fewer false positives, more memory
    .build()?;
```

| Parameter | Default | Tradeoff |
|-----------|---------|----------|
| `num_buckets` | 256 | More buckets = better write parallelism, more segment files |
| `memtable_size_mb` | 64 | Larger = fewer flushes, higher memory usage |
| `bloom_fpr` | 0.01 | Lower FPR = fewer false positives, larger bloom filters |

## Memory Footprint

For 100GB index (~2B keys):

```
Bloom filters:   ~2 GB   (1.2 bytes/key × 2B keys, loaded on startup)
Memtables:       ~4 GB   (256 buckets × 16 MB average)
Total:           ~6 GB
```

## Recovery

On startup:
1. Load manifest (atomic JSON file)
2. Load segment metadata + bloom filters
3. Replay WAL entries since last checkpoint
4. Ready to serve queries

Recovery time: ~140ms for 100K keys (scales with WAL size, not total data)

## Durability Guarantees

- **WAL fsync**: Every batch write is fsync'd before returning
- **Manifest atomic swap**: Write to temp file, rename (POSIX atomic)
- **Crash recovery**: Replay WAL entries not yet flushed to segments

## Roadmap

- [x] Core index (WAL, memtable, segments, bloom)
- [x] Batch writes
- [x] Recovery
- [ ] Compaction (merge segments, GC tombstones)
- [ ] Object storage sync (S3/GCS)
- [ ] Concurrent bucket flushes
- [ ] Memory-mapped segments

## License

MIT

## Acknowledgments

Inspired by:
- Apache Hudi's Record Level Index
- RocksDB/LevelDB LSM architecture
- Apache Iceberg's metadata design
