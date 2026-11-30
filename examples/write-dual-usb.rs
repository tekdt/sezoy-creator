//! `write-dual-usb` — ghi ảnh **hai nhánh (BIOS + UEFI)** lên USB thật, có cổng
//! an toàn chặt. Đây là bước cuối để chứng minh trên **phần cứng thật**, không
//! chỉ QEMU.
//!
//! # Cổng an toàn (dừng TRƯỚC khi mở handle ghi)
//!
//! 1. `InterfaceType` phải là `USB`.
//! 2. **Model + Serial + dung lượng phải khớp CHÍNH XÁC** USB đã nhận diện —
//!    chặn mọi thiết bị khác, kể cả ổ trong.
//! 3. Đĩa 0 (NVMe trong) bị từ chối tường minh, không dựa vào Model.
//!
//! # An toàn dữ liệu
//!
//! Mỗi lần ghi **xoá sạch** USB này. Owner đã cho phép với đúng USB này.
//! Không có nhánh nào chạm ổ trong.
//!
//! Chạy: `cargo run --release --example write-dual-usb`

use std::io::{Seek, SeekFrom, Write};

const IMG: &str = r"D:\sezoy-lab\partres\out\dual-sb.img";
/// USB Kingston đã đo: serial, model, dung lượng (byte).
const USB_SERIAL: &str = "5D74EAC3";
const USB_MODEL: &str = "Kingston DataTraveler 2.0";
const USB_BYTES: u64 = 2_006_968_320;

fn die(m: &str) -> ! {
    eprintln!("DUNG: {m}");
    std::process::exit(2);
}

/// Đọc `(Index, Model, InterfaceType, Size, SerialNumber)` của mọi đĩa vật lý.
fn disks() -> Vec<(u32, String, String, u64, String)> {
    let ps = "Get-CimInstance Win32_DiskDrive | ForEach-Object { \
        '{0}|{1}|{2}|{3}|{4}' -f $_.Index,$_.Model,$_.InterfaceType,$_.Size,$_.SerialNumber }";
    let o = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .output()
        .expect("powershell");
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.trim().split('|').collect();
            if p.len() < 5 {
                return None;
            }
            Some((
                p[0].parse().ok()?,
                p[1].to_string(),
                p[2].to_string(),
                p[3].parse().ok()?,
                p[4].to_string(),
            ))
        })
        .collect()
}

fn main() {
    // Cho phép chọn ảnh qua env `SEZOY_WRITE_IMG` (harness ma trận ghi nhiều ảnh).
    let path = std::env::var("SEZOY_WRITE_IMG").unwrap_or_else(|_| IMG.to_string());
    let img = std::fs::read(&path).unwrap_or_else(|e| die(&format!("doc {path}: {e}")));
    println!("anh: {path} ({} B)", img.len());

    let ds = disks();
    println!("## Dia vat ly:");
    for (i, m, t, s, sn) in &ds {
        println!("   {i}: {m} | {t} | {s} B | SN={sn}");
    }

    // --- Cong an toan: tim DUNG USB da nhan dien ---
    let mut ung_vien = Vec::new();
    for (i, m, t, s, sn) in &ds {
        let la_usb = t.eq_ignore_ascii_case("USB");
        let khop_serial = sn.eq_ignore_ascii_case(USB_SERIAL);
        let khop_model = m.contains(USB_MODEL);
        let khop_size = (*s as i64 - USB_BYTES as i64).unsigned_abs() < 16 * 1024 * 1024;
        if la_usb && khop_serial && khop_model && khop_size {
            ung_vien.push(*i);
        }
    }
    if ung_vien.len() != 1 {
        die(&format!(
            "phai khop DUNG MOT USB ({USB_MODEL}/{USB_SERIAL}/{USB_BYTES}B), thay {ung_vien:?}"
        ));
    }
    let disk = ung_vien[0];
    if disk == 0 {
        die("dia 0 la NVMe trong — tu choi tuyet doi");
    }
    println!("## Cổng an toàn: QUA — USB = đĩa {disk}");

    // --- Khoá + dismount volume TRƯỚC khi mở handle (OD-151) ---
    let vols = sezoy_creator::volumelock::volumes_on_disk(disk).unwrap_or_default();
    let mut giu = Vec::new();
    for v in &vols {
        match sezoy_creator::volumelock::lock_and_dismount(v) {
            Ok(h) => {
                println!("   khoá+dismount {v}");
                giu.push(h);
            }
            Err(e) => println!("   bo qua {v}: {e}"),
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(600));

    let path = format!(r"\\.\PhysicalDrive{disk}");
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap_or_else(|e| die(&format!("mo {path} (can Admin?): {e}")));

    // --- Ghi tuan tu, theo boi so 512 ---
    if img.len() as u64 > USB_BYTES {
        die("anh lon hon USB");
    }
    // Xoa phan con lai cua USB (de khong con dau vet phan vung cu).
    let zero = vec![0u8; 1024 * 1024];
    let mut off = 0u64;
    while off < USB_BYTES {
        let n = ((USB_BYTES - off) as usize).min(zero.len());
        f.seek(SeekFrom::Start(off)).unwrap_or_else(|e| die(&format!("seek: {e}")));
        f.write_all(&zero[..n]).unwrap_or_else(|e| die(&format!("zero: {e}")));
        off += n as u64;
    }
    println!("   đã xoá sạch {USB_BYTES} B");
    // Ghi anh.
    f.seek(SeekFrom::Start(0)).unwrap_or_else(|e| die(&format!("seek: {e}")));
    f.write_all(&img).unwrap_or_else(|e| die(&format!("ghi anh: {e}")));
    f.sync_all().unwrap_or_else(|e| die(&format!("sync: {e}")));
    println!("   đã ghi {} B", img.len());

    drop(giu);
    drop(f);
    println!("\nPASS — ghi hai nhánh lên {path}");
    println!("Boot thử: cắm USB vào máy, chọn Legacy hoặc UEFI trong BIOS/firmware.");
}
