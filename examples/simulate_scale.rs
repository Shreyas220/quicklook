//! Simulate 100GB-scale query patterns without storing 100GB.
//!
//! Strategy:
//! 1. Create realistic segment sizes (1M keys each)
//! 2. Stack multiple segments per bucket (simulating compaction backlog)
//! 3. Measure bloom filter check overhead across segments
//! 4. Measure binary search on large segments
//! 5. Extrapolate to full scale

use pk_index::bloom::{BloomBuilder, BloomFilter};
use std::time::{Duration, Instant};

fn main() {
    println!("═══════════════════════════════════════════════════════════════════");
    println!("            100GB SCALE SIMULATION");
    println!("═══════════════════════════════════════════════════════════════════\n");

    // Parameters for 100GB scale
    let total_keys: u64 = 2_000_000_000; // 2B keys
    let num_buckets = 256;
    let keys_per_bucket = total_keys / num_buckets as u64; // ~8M
    let keys_per_segment = 1_000_000; // 1M keys per segment
    let segments_per_bucket = (keys_per_bucket / keys_per_segment as u64) as usize; // ~8

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  SCALE PARAMETERS                                               │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Total keys:           {:>15}                      │", format_num(total_keys as usize));
    println!("│  Buckets:              {:>15}                      │", num_buckets);
    println!("│  Keys per bucket:      {:>15}                      │", format_num(keys_per_bucket as usize));
    println!("│  Keys per segment:     {:>15}                      │", format_num(keys_per_segment));
    println!("│  Segments per bucket:  {:>15}                      │", segments_per_bucket);
    println!("└─────────────────────────────────────────────────────────────────┘\n");

    // ═══════════════════════════════════════════════════════════════════
    // COMPONENT 1: Bloom Filter at Scale
    // ═══════════════════════════════════════════════════════════════════

    println!("Building 1M-key bloom filter (simulating real segment size)...");
    let start = Instant::now();
    let mut builder = BloomBuilder::new(keys_per_segment, 0.01);
    for i in 0..keys_per_segment {
        builder.add(format!("key_{:016}", i).as_bytes());
    }
    let bloom = builder.build();
    let build_time = start.elapsed();

    let bloom_bytes = bloom.to_bytes();
    println!("  Bloom filter size: {} KB", bloom_bytes.len() / 1024);
    println!("  Build time: {:?}\n", build_time);

    // Measure bloom filter query time (hits)
    let iterations = 100_000;
    let start = Instant::now();
    for i in 0..iterations {
        let key = format!("key_{:016}", i % keys_per_segment);
        let _ = bloom.might_contain(key.as_bytes());
    }
    let bloom_hit_time = start.elapsed();
    let bloom_hit_ns = bloom_hit_time.as_nanos() as f64 / iterations as f64;

    // Measure bloom filter query time (misses)
    let start = Instant::now();
    for i in 0..iterations {
        let key = format!("miss_{:016}", i);
        let _ = bloom.might_contain(key.as_bytes());
    }
    let bloom_miss_time = start.elapsed();
    let bloom_miss_ns = bloom_miss_time.as_nanos() as f64 / iterations as f64;

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  BLOOM FILTER (1M keys, 1% FPR)                                 │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Query (hit):          {:>12.1} ns                        │", bloom_hit_ns);
    println!("│  Query (miss):         {:>12.1} ns                        │", bloom_miss_ns);
    println!("│  Size:                 {:>12} KB                        │", bloom_bytes.len() / 1024);
    println!("└─────────────────────────────────────────────────────────────────┘\n");

    // ═══════════════════════════════════════════════════════════════════
    // COMPONENT 2: Binary Search Simulation
    // ═══════════════════════════════════════════════════════════════════

    // Create a sorted array of 1M keys to simulate segment binary search
    println!("Building 1M-key sorted array (simulating segment data)...");
    let start = Instant::now();
    let mut keys: Vec<String> = (0..keys_per_segment)
        .map(|i| format!("key_{:016}", i))
        .collect();
    keys.sort(); // Already sorted by construction, but let's be explicit
    let build_time = start.elapsed();
    println!("  Build time: {:?}\n", build_time);

    // Measure binary search time
    let start = Instant::now();
    for i in 0..iterations {
        let target = format!("key_{:016}", i % keys_per_segment);
        let _ = keys.binary_search(&target);
    }
    let bsearch_time = start.elapsed();
    let bsearch_ns = bsearch_time.as_nanos() as f64 / iterations as f64;

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  BINARY SEARCH (1M keys)                                        │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Comparisons:          {:>12} (log₂ 1M)                 │", (keys_per_segment as f64).log2().ceil() as u32);
    println!("│  Query time:           {:>12.1} ns                        │", bsearch_ns);
    println!("└─────────────────────────────────────────────────────────────────┘\n");

    // ═══════════════════════════════════════════════════════════════════
    // COMPONENT 3: Multi-Segment Scan Simulation
    // ═══════════════════════════════════════════════════════════════════

    // Create multiple bloom filters to simulate checking N segments
    println!("Building {} bloom filters (simulating segments per bucket)...", segments_per_bucket);

    let mut blooms: Vec<BloomFilter> = Vec::with_capacity(segments_per_bucket);
    for seg_idx in 0..segments_per_bucket {
        let mut builder = BloomBuilder::new(keys_per_segment, 0.01);
        let start_key = seg_idx * keys_per_segment;
        for i in 0..keys_per_segment {
            builder.add(format!("key_{:016}", start_key + i).as_bytes());
        }
        blooms.push(builder.build());
    }
    println!("  Done.\n");

    // Simulate: key is in the LAST segment (worst case)
    // Must check all bloom filters before finding it
    let worst_case_key = format!("key_{:016}", (segments_per_bucket - 1) * keys_per_segment + 500);

    let start = Instant::now();
    for _ in 0..iterations {
        for bloom in &blooms {
            if bloom.might_contain(worst_case_key.as_bytes()) {
                // Would do binary search here
                break;
            }
        }
    }
    let worst_scan_time = start.elapsed();
    let worst_scan_ns = worst_scan_time.as_nanos() as f64 / iterations as f64;

    // Simulate: key is in the FIRST segment (best case)
    let best_case_key = format!("key_{:016}", 500);

    let start = Instant::now();
    for _ in 0..iterations {
        for bloom in &blooms {
            if bloom.might_contain(best_case_key.as_bytes()) {
                break;
            }
        }
    }
    let best_scan_time = start.elapsed();
    let best_scan_ns = best_scan_time.as_nanos() as f64 / iterations as f64;

    // Simulate: key doesn't exist (must check ALL bloom filters)
    let missing_key = b"nonexistent_key_12345";

    let start = Instant::now();
    for _ in 0..iterations {
        for bloom in &blooms {
            let _ = bloom.might_contain(missing_key);
        }
    }
    let miss_scan_time = start.elapsed();
    let miss_scan_ns = miss_scan_time.as_nanos() as f64 / iterations as f64;

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  MULTI-SEGMENT SCAN ({} segments)                              │", segments_per_bucket);
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Best case (first seg):    {:>8.1} ns                        │", best_scan_ns);
    println!("│  Worst case (last seg):    {:>8.1} ns                        │", worst_scan_ns);
    println!("│  Missing key (all segs):   {:>8.1} ns                        │", miss_scan_ns);
    println!("└─────────────────────────────────────────────────────────────────┘\n");

    // ═══════════════════════════════════════════════════════════════════
    // EXTRAPOLATED QUERY LATENCY
    // ═══════════════════════════════════════════════════════════════════

    // Full query = bloom checks + binary search + data fetch
    let avg_segments_checked = segments_per_bucket as f64 / 2.0; // Average case
    let estimated_hit_ns = (avg_segments_checked * bloom_hit_ns) + bsearch_ns + 50.0; // +50ns for data fetch
    let estimated_miss_ns = segments_per_bucket as f64 * bloom_miss_ns;

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  EXTRAPOLATED 100GB QUERY LATENCY                               │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│                                                                 │");
    println!("│  Hit (average case):                                            │");
    println!("│    {} bloom checks × {:.0}ns + bsearch {:.0}ns              │",
             avg_segments_checked as u32, bloom_hit_ns, bsearch_ns);
    println!("│    = {:>8.1} ns  ({:.2} µs)                                  │",
             estimated_hit_ns, estimated_hit_ns / 1000.0);
    println!("│                                                                 │");
    println!("│  Miss (all blooms checked):                                     │");
    println!("│    {} bloom checks × {:.0}ns                                  │",
             segments_per_bucket, bloom_miss_ns);
    println!("│    = {:>8.1} ns  ({:.2} µs)                                  │",
             estimated_miss_ns, estimated_miss_ns / 1000.0);
    println!("│                                                                 │");
    println!("│  NOTE: This assumes data is in OS page cache (hot path).        │");
    println!("│  Cold reads would add ~100-500µs for SSD page fault.           │");
    println!("└─────────────────────────────────────────────────────────────────┘\n");

    // ═══════════════════════════════════════════════════════════════════
    // MEMORY FOOTPRINT ESTIMATION
    // ═══════════════════════════════════════════════════════════════════

    let bloom_size_kb = bloom_bytes.len() / 1024;
    let total_segments = num_buckets * segments_per_bucket;
    let total_bloom_mb = (total_segments * bloom_size_kb) / 1024;

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  MEMORY FOOTPRINT (100GB scale)                                 │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Bloom filters:       {:>6} MB  ({} × {} KB)              │",
             total_bloom_mb, total_segments, bloom_size_kb);
    println!("│  Memtables (est):     {:>6} MB  (256 × 64MB ÷ 4)              │", 256 * 16);
    println!("│  Total hot memory:    {:>6} MB                                │", total_bloom_mb + 256 * 16);
    println!("└─────────────────────────────────────────────────────────────────┘\n");

    // ═══════════════════════════════════════════════════════════════════
    // COMPARISON WITH BENCHMARK
    // ═══════════════════════════════════════════════════════════════════

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  COMPARISON: 100K benchmark vs 100GB extrapolation              │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│                          100K actual    100GB estimated         │");
    println!("│  Read latency (hit):       0.33 µs        {:.2} µs              │", estimated_hit_ns / 1000.0);
    println!("│  Read latency (miss):      0.06 µs        {:.2} µs              │", estimated_miss_ns / 1000.0);
    println!("│  Memory footprint:          ~5 MB        ~{} GB               │", (total_bloom_mb + 256 * 16) / 1024);
    println!("└─────────────────────────────────────────────────────────────────┘");
}

fn format_num(n: usize) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{}K", n / 1000)
    } else {
        format!("{}", n)
    }
}
