//! `write-usb-bios` — ghi **nhánh Legacy (BIOS)** lên USB thật.
//!
//! ## Vì sao Legacy cần đường riêng (không thể chỉ copy file)
//!
//! UEFI nạp file trong phân vùng FAT theo tên `BOOT<ARCH>.EFI`. **BIOS không
//! đọc FAT**: firmware nạp **512 byte đầu đĩa** (`boot.img` của GRUB2), rồi
//! `boot.img` nhảy tới `core.img` ở **LBA 1**. Vì vậy Legacy **buộc** phải ghi
//! vào **vùng MBR + LBA 1** của đĩa — không thể chỉ chép file vào phân vùng.
//!
//! ## Bố cục (đúng `OD-119`, đã đo chạy được)
//!
//! ```text
//! LBA 0      boot.img (CHI 440 byte dau) + bang phan vung MBR (ta tu ghi)
//! LBA 1..N   core.img  (sinh bang grub-mkimage, OD-139)
//! LBA 2048   phan vung FAT (boot): grub.cfg + .lkrn
//! ```
//!
//! ⚠️ **440 byte, không phải 512**: bytes `440..510` của `boot.img` là **code
//! nhánh floppy** — chỉ `grub-install` mới patch cho ổ cứng. Mang nguyên 512
//! byte là **hỏng** (đã đo ở `OD-119`).
//!
//! Chạy: `cargo run --example write-usb-bios` (CẦN Admin).

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};

const SECTOR: u64 = 512;
/// Vị trí `boot.img` trong gói công cụ GRUB2.
const GRUB_TOOLKIT: &str = r"D:\sezoy-lab\official\grubwin\grub-2.16-for-windows";
/// `core.img` sinh sẵn ở `OD-139` (prefix `(,msdos1)/boot/grub`).
const CORE_IMG: &str = r"D:\sezoy-lab\grubbuild\core.img";
/// `ipxe.lkrn` — iPXE dạng Linux kernel, BIOS nạp bằng `linux16` (`OD-119`).
const IPXE_LKRN: &str = r"D:\sezoy-lab\ipxe-official\ipxe.lkrn";

/// Đích ghi. `None` ⇒ chỉ dựng file kiểm, KHÔNG ghi thiết bị.
fn target_disk() -> Option<u32> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == "--disk")
        .and_then(|i| a.get(i + 1))
        .and_then(|s| s.parse::<u32>().ok())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    // --- Kiem tai nguyen ---
    let boot512 = std::fs::read(format!(r"{GRUB_TOOLKIT}\i386-pc\boot.img"))
        .map_err(|e| format!("thieu boot.img: {e}"))?;
    if boot512.len() != 512 {
        return Err(format!("boot.img phai 512 B, duoc {}", boot512.len()));
    }
    let core = std::fs::read(CORE_IMG).map_err(|e| format!("thieu core.img: {e}"))?;
    let lkrn = std::fs::read(IPXE_LKRN).map_err(|e| format!("thieu ipxe.lkrn: {e}"))?;
    println!("boot.img  512 B (lay 440 byte dau)");
    println!(
        "core.img  {} B ({} sector)",
        core.len(),
        core.len().div_ceil(512)
    );
    println!("ipxe.lkrn {} B", lkrn.len());

    let Some(disk) = target_disk() else {
        println!();
        println!("(no --disk => check only, NEVER writes to a device)");
        println!("usage: cargo run --example write-usb-bios -- --disk 1");
        return Ok(());
    };

    let path = format!(r"\\.\PhysicalDrive{disk}");
    println!();
    println!("## GHI vao {path}");

    // ⚠️ Mo o che do GHI thang vao thiet bi — chi lam khi da xac minh ben ngoai.
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| format!("mo {path} that bai (can Admin?): {e}"))?;

    // --- 1. boot.img (440 byte) + bang phan vung ---
    let mut mbr = vec![0u8; 512];
    mbr[..440].copy_from_slice(&boot512[..440]);
    mbr[440..444].copy_from_slice(&0x5E201125u32.to_le_bytes());
    // p1: FAT16 LBA @ 2048, active, kich thuoc = 64 MiB.
    let boot_sec: u32 = (64 * 1024 * 1024) / 512;
    let p = 446;
    mbr[p] = 0x80;
    mbr[p + 1..p + 4].copy_from_slice(&[0x01, 0x01, 0x00]);
    mbr[p + 4] = 0x0E;
    mbr[p + 5..p + 8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    mbr[p + 8..p + 12].copy_from_slice(&2048u32.to_le_bytes());
    mbr[p + 12..p + 16].copy_from_slice(&boot_sec.to_le_bytes());
    // p2: exFAT LBA @ 2048+131072, het dia (dung 0xFFFFFFFF = "toi het").
    let p2 = 446 + 16;
    let data_lba: u32 = 2048 + boot_sec;
    mbr[p2] = 0x00;
    mbr[p2 + 1..p2 + 4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    mbr[p2 + 4] = 0x07; // NTFS/exFAT
    mbr[p2 + 5..p2 + 8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    mbr[p2 + 8..p2 + 12].copy_from_slice(&data_lba.to_le_bytes());
    mbr[p2 + 12..p2 + 16].copy_from_slice(&0xFFFFFFFFu32.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    f.write_all(&mbr).map_err(|e| e.to_string())?;
    println!("  LBA 0    : boot.img 440 B + MBR (p1 FAT @2048, p2 exFAT @{data_lba})");

    // --- 2. core.img @ LBA 1 ---
    f.seek(SeekFrom::Start(SECTOR)).map_err(|e| e.to_string())?;
    f.write_all(&core).map_err(|e| e.to_string())?;
    println!(
        "  LBA 1    : core.img ({} sector)",
        core.len().div_ceil(512)
    );

    // --- 3. ipxe.lkrn vao phan vung FAT boot canh grub.cfg ---
    // TODO: ghi `ipxe.lkrn` + `grub.cfg` BIOS vao FAT. O buoc nay ta MOI ghi
    // vung MBR + core.img; phan vung FAT (da co tu OD-145) can them `ipxe.lkrn`
    // va `boot/grub/grub.cfg` re nhanh `$grub_platform = pc`.
    println!();
    println!("  (phan vung FAT: chua ghi o day — xem buoc sau)");
    let _ = lkrn;

    f.sync_all().map_err(|e| e.to_string())?;
    println!();
    println!("PASS  da ghi MBR + core.img vao {path}");
    Ok(())
}
