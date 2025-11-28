use pk_index::{Config, PkIndex, Result};

fn main() -> Result<()> {
    let dir = "/tmp/pk-index-demo";

    // Clean start
    let _ = std::fs::remove_dir_all(dir);

    println!("Opening index at {}", dir);
    let index = PkIndex::open(dir, Config::default())?;

    // Add some entries
    println!("\nAdding entries...");
    for i in 0..10 {
        let pk = format!("user_{}", i);
        index.add(pk.as_bytes(), i as u64, i as u64 * 100)?;
        println!("  Added {} -> file:{}, row:{}", pk, i, i * 100);
    }

    // Lookup
    println!("\nLooking up user_5...");
    if let Some(loc) = index.lookup(b"user_5")? {
        println!("  Found: file_id={}, row_pos={}", loc.file_id, loc.row_pos);
    }

    // Update
    println!("\nUpdating user_5 to new location...");
    index.add(b"user_5", 999, 8888)?;
    if let Some(loc) = index.lookup(b"user_5")? {
        println!(
            "  New location: file_id={}, row_pos={}",
            loc.file_id, loc.row_pos
        );
    }

    // Delete
    println!("\nDeleting user_3...");
    index.delete(b"user_3")?;
    if index.lookup(b"user_3")?.is_none() {
        println!("  user_3 is gone!");
    }

    // Close and reopen
    println!("\nClosing and reopening...");
    index.close()?;

    let index = PkIndex::open(dir, Config::default())?;
    println!("  Data survived restart!");

    if let Some(loc) = index.lookup(b"user_5")? {
        println!(
            "  user_5 still at file_id={}, row_pos={}",
            loc.file_id, loc.row_pos
        );
    }

    index.close()?;
    println!("\nDone!");

    Ok(())
}
