use pk_index::{Config, PkIndex, Result};
use std::time::{Duration, Instant};

fn main() -> Result<()> {
    println!("═══════════════════════════════════════════════════════════════════");
    println!("                    PK INDEX BENCHMARK");
    println!("═══════════════════════════════════════════════════════════════════\n");

    let dir = "/tmp/pk-index-benchmark";

    // Test with 100K keys
    let _ = std::fs::remove_dir_all(dir);
    run_benchmark(dir, 100_000)?;

    Ok(())
}

fn run_benchmark(dir: &str, num_keys: usize) -> Result<()> {
    println!("Benchmarking with {} keys\n", format_num(num_keys));

    let config = Config::builder()
        .num_buckets(256)
        .memtable_size_mb(32)
        .build()
        .unwrap();

    // Pre-generate keys
    let keys: Vec<Vec<u8>> = (0..num_keys)
        .map(|i| format!("pk_{:016}", i).into_bytes())
        .collect();

    // ═══════════════════════════════════════════════════════════════════
    // BATCH WRITE BENCHMARK
    // ═══════════════════════════════════════════════════════════════════

    let index = PkIndex::open(dir, config.clone())?;

    let batch_size = 1000;
    let num_batches = num_keys / batch_size;

    let start = Instant::now();
    for batch_idx in 0..num_batches {
        let batch_start = batch_idx * batch_size;
        let batch_end = batch_start + batch_size;

        let batch_iter = keys[batch_start..batch_end]
            .iter()
            .enumerate()
            .map(|(i, key)| {
                let idx = batch_start + i;
                (key.as_slice(), idx as u64, idx as u64 * 10)
            });

        index.add_batch(batch_iter)?;
    }
    let batch_write_duration = start.elapsed();

    let batch_writes_per_sec = num_keys as f64 / batch_write_duration.as_secs_f64();

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  BATCH WRITES (batch_size={})                              │", batch_size);
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Total time:       {:>12}                              │", format_duration(batch_write_duration));
    println!("│  Throughput:       {:>12.0} ops/sec                       │", batch_writes_per_sec);
    println!("│  Latency:          {:>12.2} µs/op                         │", batch_write_duration.as_micros() as f64 / num_keys as f64);
    println!("└─────────────────────────────────────────────────────────────────┘");
    println!();

    // ═══════════════════════════════════════════════════════════════════
    // FLUSH
    // ═══════════════════════════════════════════════════════════════════

    let start = Instant::now();
    index.flush()?;
    let flush_duration = start.elapsed();

    println!("  Flush time:        {:>12}", format_duration(flush_duration));
    println!();

    // ═══════════════════════════════════════════════════════════════════
    // READ BENCHMARK (existing keys)
    // ═══════════════════════════════════════════════════════════════════

    let start = Instant::now();
    for key in &keys {
        let _ = index.lookup(key)?;
    }
    let read_duration = start.elapsed();

    let reads_per_sec = num_keys as f64 / read_duration.as_secs_f64();

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  READS (existing keys)                                         │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Total time:       {:>12}                              │", format_duration(read_duration));
    println!("│  Throughput:       {:>12.0} ops/sec                       │", reads_per_sec);
    println!("│  Latency:          {:>12.2} µs/op                         │", read_duration.as_micros() as f64 / num_keys as f64);
    println!("└─────────────────────────────────────────────────────────────────┘");
    println!();

    // ═══════════════════════════════════════════════════════════════════
    // READ BENCHMARK (missing keys)
    // ═══════════════════════════════════════════════════════════════════

    let missing_keys: Vec<Vec<u8>> = (0..num_keys)
        .map(|i| format!("missing_{:016}", i).into_bytes())
        .collect();

    let start = Instant::now();
    for key in &missing_keys {
        let _ = index.lookup(key)?;
    }
    let miss_duration = start.elapsed();

    let misses_per_sec = num_keys as f64 / miss_duration.as_secs_f64();

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  READS (missing keys - bloom filter fast path)                 │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Total time:       {:>12}                              │", format_duration(miss_duration));
    println!("│  Throughput:       {:>12.0} ops/sec                       │", misses_per_sec);
    println!("│  Latency:          {:>12.2} µs/op                         │", miss_duration.as_micros() as f64 / num_keys as f64);
    println!("└─────────────────────────────────────────────────────────────────┘");
    println!();

    // ═══════════════════════════════════════════════════════════════════
    // LATENCY PERCENTILES
    // ═══════════════════════════════════════════════════════════════════

    let sample_size = num_keys.min(10_000);
    let mut latencies: Vec<Duration> = Vec::with_capacity(sample_size);

    for key in keys.iter().take(sample_size) {
        let start = Instant::now();
        let _ = index.lookup(key)?;
        latencies.push(start.elapsed());
    }

    latencies.sort();

    let p50 = latencies[sample_size * 50 / 100];
    let p90 = latencies[sample_size * 90 / 100];
    let p99 = latencies[sample_size * 99 / 100];
    let p999 = latencies[sample_size * 999 / 1000];
    let max = latencies[sample_size - 1];

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  READ LATENCY PERCENTILES (n={})                          │", sample_size);
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  p50:              {:>12}                              │", format_duration_precise(p50));
    println!("│  p90:              {:>12}                              │", format_duration_precise(p90));
    println!("│  p99:              {:>12}                              │", format_duration_precise(p99));
    println!("│  p99.9:            {:>12}                              │", format_duration_precise(p999));
    println!("│  max:              {:>12}                              │", format_duration_precise(max));
    println!("└─────────────────────────────────────────────────────────────────┘");
    println!();

    // ═══════════════════════════════════════════════════════════════════
    // RESTART BENCHMARK
    // ═══════════════════════════════════════════════════════════════════

    index.close()?;

    let start = Instant::now();
    let index = PkIndex::open(dir, config)?;
    let restart_duration = start.elapsed();

    // Verify data
    let _ = index.lookup(&keys[0])?.expect("First key should exist");

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  RECOVERY                                                       │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Restart time:     {:>12}                              │", format_duration(restart_duration));
    println!("└─────────────────────────────────────────────────────────────────┘");
    println!();

    index.close()?;

    // ═══════════════════════════════════════════════════════════════════
    // STORAGE
    // ═══════════════════════════════════════════════════════════════════

    let disk_usage = get_dir_size(dir);

    println!("┌─────────────────────────────────────────────────────────────────┐");
    println!("│  STORAGE                                                        │");
    println!("├─────────────────────────────────────────────────────────────────┤");
    println!("│  Total size:       {:>12}                              │", format_bytes(disk_usage));
    println!("│  Bytes per key:    {:>12.1}                              │", disk_usage as f64 / num_keys as f64);
    println!("└─────────────────────────────────────────────────────────────────┘");
    println!();

    Ok(())
}

fn format_num(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{}K", n / 1000)
    } else {
        format!("{}", n)
    }
}

fn format_duration(d: Duration) -> String {
    let us = d.as_micros();
    if us >= 1_000_000 {
        format!("{:.2} s", d.as_secs_f64())
    } else if us >= 1_000 {
        format!("{:.2} ms", us as f64 / 1000.0)
    } else {
        format!("{} µs", us)
    }
}

fn format_duration_precise(d: Duration) -> String {
    let ns = d.as_nanos();
    if ns >= 1_000_000 {
        format!("{:.2} ms", ns as f64 / 1_000_000.0)
    } else if ns >= 1_000 {
        format!("{:.2} µs", ns as f64 / 1_000.0)
    } else {
        format!("{} ns", ns)
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.2} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

fn get_dir_size(path: &str) -> u64 {
    let mut size = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if let Ok(m) = entry.metadata() {
                if m.is_file() {
                    size += m.len();
                } else if m.is_dir() {
                    size += get_dir_size(entry.path().to_str().unwrap_or(""));
                }
            }
        }
    }
    size
}
