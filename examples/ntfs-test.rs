//! `ntfs-test` — dinh dang NTFS ra FILE ANH (khong cham thiet bi) de kiem bang
//! `ntfsinfo`/`ntfsfix` cua `ntfs-3g` trong WSL.
//!
//! Chay: `cargo run --release --example ntfs-test -- <ra.img> [MB]`

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let ra = a.get(1).cloned().unwrap_or_else(|| {
        r"D:\sezoy-lab\partres\out\ntfs-test.img".to_string()
    });
    let mb: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(200);

    if let Err(e) = run(&ra, mb) {
        eprintln!("LOI: {e}");
        std::process::exit(1);
    }
}

fn run(ra: &str, mb: u64) -> Result<(), String> {
    let bytes = mb * 1024 * 1024;
    println!("## Dinh dang NTFS: {ra} ({mb} MB)");

    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(ra)
        .map_err(|e| format!("mo {ra}: {e}"))?;
    f.set_len(bytes).map_err(|e| e.to_string())?;
    let mut f = f;

    // FILETIME: 100 ns ke tu 1601-01-01. Dung 2026-01-01 lam moc co dinh
    // (tat dinh => cung dau vao cho cung byte).
    const FILETIME_2026: u64 = 133_700_000_000_000_000;

    let bc = sezoy_creator::ntfs::dinh_dang(
        &mut f,
        0,
        bytes,
        "SEZOY_DATA",
        0x5345_5A4F_0000_0001,
        FILETIME_2026,
    )
    .map_err(|e| format!("ntfs: {e}"))?;

    println!("   cluster      : {} B ({} sector)", bc.cluster_bytes, bc.sectors_per_cluster);
    println!("   total_clusters: {}", bc.total_clusters);
    println!("   MFT @ LCN    : {} ({} cum)", bc.mft_lcn, bc.mft_clusters);
    println!("   MFTMirr @ LCN: {}", bc.mftmirr_lcn);
    println!();
    println!("PASS  da ghi anh NTFS: {ra}");
    Ok(())
}