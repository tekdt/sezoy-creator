//! `hfs-test` — dinh dang HFS+ ra FILE ANH de kiem bang `fsck.hfsplus`.

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let ra = a
        .get(1)
        .cloned()
        .unwrap_or_else(|| r"D:\sezoy-lab\partres\out\hfs-test.img".to_string());
    let mb: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(200);
    if let Err(e) = run(&ra, mb) {
        eprintln!("LOI: {e}");
        std::process::exit(1);
    }
}

fn run(ra: &str, mb: u64) -> Result<(), String> {
    let bytes = mb * 1024 * 1024;
    println!("## Dinh dang HFS+: {ra} ({mb} MB)");
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(ra)
        .map_err(|e| format!("mo {ra}: {e}"))?;
    f.set_len(bytes).map_err(|e| e.to_string())?;
    let mut f = f;

    let bc = sezoy_creator::hfsplus::dinh_dang(&mut f, 0, bytes, "SEZOY_DATA", 0)
        .map_err(|e| format!("hfs+: {e}"))?;

    println!("   block_size   : {}", bc.block_size);
    println!("   total_blocks : {}", bc.total_blocks);
    println!("   alloc        : LCN {} ({} block)", bc.lcn_alloc, bc.n_alloc);
    println!("   extents      : LCN {} ({} node)", bc.lcn_extents, bc.n_extents);
    println!("   attributes   : LCN {} ({} node)", bc.lcn_attributes, bc.n_attributes);
    println!("   catalog      : LCN {} ({} node)", bc.lcn_catalog, bc.n_catalog);
    println!();
    println!("PASS  da ghi anh HFS+: {ra}");
    Ok(())
}
