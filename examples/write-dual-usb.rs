//! `write-dual-usb` — ghi ảnh media lên **USB thật**, đa nền (Windows/Linux).
//!
//! # Cổng an toàn (dừng TRƯỚC khi mở handle ghi)
//!
//! 1. Thiết bị phải **tháo rời được** (USB/thẻ nhớ).
//! 2. **Không** phải đĩa đang mang HĐH.
//! 3. Serial (hoặc tên nếu không có serial) phải khớp `SEZOY_USB_SERIAL` khi
//!    biến đó được đặt — chặn ghi nhầm USB khác.
//! 4. Dung lượng ảnh phải ≤ dung lượng đĩa.
//!
//! # Vì sao dùng `diskprobe` thay vì gọi lệnh ngoài
//!
//! `diskprobe` là tầng trừu tượng ĐÃ CÓ: Windows đọc WMI/`Win32_DiskDrive`,
//! Linux đọc `/sys/block`. Nhờ vậy cùng một logic an toàn chạy cả hai nền.
//!
//! Chạy:
//!   `SEZOY_WRITE_IMG=out.img SEZOY_USB_SERIAL=XXXX ./write-dual-usb`
//! (để trống `SEZOY_USB_SERIAL` ⇒ chỉ cần thoả 1–2, hữu ích khi thử lần đầu).

use std::io::{Seek, SeekFrom, Write};

fn die(m: &str) -> ! {
    eprintln!("DUNG: {m}");
    std::process::exit(2);
}

fn main() {
    let img_path = std::env::var("SEZOY_WRITE_IMG").unwrap_or_else(|_| {
        die("thieu SEZOY_WRITE_IMG — dat duong dan anh can ghi")
    });
    let img = std::fs::read(&img_path).unwrap_or_else(|e| die(&format!("doc {img_path}: {e}")));
    println!("anh: {img_path} ({} B)", img.len());

    let want_serial = std::env::var("SEZOY_USB_SERIAL").ok().map(|s| s.to_uppercase());

    // --- Liệt kê đĩa qua tầng trừu tượng (cả hai nền) ---
    let raw = sezoy_creator::diskprobe::list_snapshots()
        .unwrap_or_else(|e| die(&format!("liet ke dia: {e}")));
    println!("## Dia:");
    for d in &raw {
        println!(
            "   {} | {} | {} B | removable={} system={}",
            d.id, d.path, d.size, d.removable, d.system_disk
        );
    }

    // --- Cổng an toàn ---
    let mut ung_vien: Vec<&sezoy_creator::assess::DeviceSnapshot> = raw
        .iter()
        .filter(|d| d.removable && !d.system_disk && d.size >= img.len() as u64)
        .filter(|d| match &want_serial {
            Some(w) => {
                let have = d.id.to_uppercase();
                let have_path = d.path.to_uppercase();
                have.contains(w.as_str()) || have_path.contains(w.as_str())
            }
            None => true,
        })
        .collect();

    if ung_vien.is_empty() {
        die("khong co USB nao thoa (removable, khong phai dia he thong, du cho, dung serial neu dat)");
    }
    if ung_vien.len() > 1 {
        let names: Vec<&str> = ung_vien.iter().map(|d| d.path.as_str()).collect();
        die(&format!(
            "khop NHIEU dia {names:?} — dat SEZOY_USB_SERIAL de chon dung mot cai"
        ));
    }
    let disk = ung_vien.remove(0).clone();
    println!("\n## Cổng an toàn: QUA — ghi vào {}", disk.path);

    // --- Windows: khoá + dismount volume TRƯỚC khi mở handle (OD-151) ---
    // Windows giữ volume của đĩa vừa plug => ghi thẳng bị `Access is denied
    // (os error 5)`. Khoá+dismount giải phóng. Linux không cần (mở /dev/sdX
    // thô là đủ khi không mount).
    #[cfg(windows)]
    {
        // Lấy số đĩa từ tên `PhysicalDriveN`.
        if let Some(n) = disk.path.rsplit("PhysicalDrive").next().and_then(|s| s.parse::<u32>().ok()) {
            if let Ok(vols) = sezoy_creator::volumelock::volumes_on_disk(n) {
                let mut giu = Vec::new();
                for v in &vols {
                    if let Ok(h) = sezoy_creator::volumelock::lock_and_dismount(v) {
                        println!("   khoá+dismount {v}");
                        giu.push(h);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(600));
                // giữ handle tới hết hàm
                std::mem::forget(giu);
            }
        }
    }

    // --- Ghi: xoá sạch rồi ghi ảnh, căn sector ---
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&disk.path)
        .unwrap_or_else(|e| {
            die(&format!(
                "mo {} that bai (Linux can root / Windows can Admin): {e}",
                disk.path
            ))
        });

    let zero = vec![0u8; 1024 * 1024];
    let mut off = 0u64;
    while off < disk.size {
        let n = ((disk.size - off) as usize).min(zero.len());
        f.seek(SeekFrom::Start(off)).unwrap_or_else(|e| die(&format!("seek: {e}")));
        f.write_all(&zero[..n]).unwrap_or_else(|e| die(&format!("zero: {e}")));
        off += n as u64;
    }
    println!("   đã xoá sạch {} B", disk.size);

    f.seek(SeekFrom::Start(0)).unwrap_or_else(|e| die(&format!("seek: {e}")));
    f.write_all(&img).unwrap_or_else(|e| die(&format!("ghi anh: {e}")));
    f.sync_all().unwrap_or_else(|e| die(&format!("sync: {e}")));
    println!("   đã ghi {} B", img.len());

    println!("\nPASS — đã ghi {}", disk.path);
}