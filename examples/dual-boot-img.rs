//! `dual-boot-img` — dựng ảnh MBR boot được bằng **CẢ Legacy BIOS lẫn UEFI**,
//! rồi kiểm cả hai bằng QEMU.
//!
//! # Vì sao một ảnh MBR (không phải GPT) cho bài này
//!
//! Với MBR, `boot.img` của GRUB2 nằm ở LBA 0 và `core.img` ở LBA 1 — **không cần
//! phân vùng BIOS Boot** như GPT đòi (GPT không có "MBR gap" bảo đảm). Đó đúng là
//! cách Ventoy chọn khi đĩa ở MBR (`disk_layout.html`). UEFI đọc MBR cũng được
//! (UEFI spec cho phép), nên **một** bảng MBR phục vụ cả hai.
//!
//! # Bố cục
//!
//! ```text
//! LBA 0     boot.img (440 B) + MBR (p1 FAT16 @2048, active)
//! LBA 1..N  core.img (GRUB2 i386-pc, đã patch blocklist về LBA 2)
//! LBA 2048  FAT16: EFI/BOOT/BOOTX64.EFI, grubx64.efi, /boot/grub/grub.cfg
//!                   (hai nhánh), /boot/ipxe.lkrn, /ipxe.iso
//! ```
//!
//! # An toàn
//!
//! Chỉ ghi ra **file ảnh**. Không có đường nào mở `\\.\PhysicalDriveN` ở đây.

use std::io::Write;

const SECTOR: u64 = 512;
const IMG: &str = r"D:\sezoy-lab\partres\out\dual.img";
const IMG_MB: u64 = 128;
const PART_LBA: u32 = 2048;

const ESP: &str = r"D:\sezoy-lab\saasboot\esp";
const GRUB_TOOLKIT: &str = r"D:\sezoy-lab\official\grubwin\grub-2.16-for-windows";
const CORE_IMG: &str = r"D:\sezoy-lab\partres\out\core-hd01.img";
const IPXE_ISO: &str = r"D:\sezoy-lab\ipxe-official\ipxe-x86_64-sb.iso";
const IPXE_LKRN: &str = r"D:\sezoy-lab\ipxe-official\ipxe.lkrn";
/// `grub-mkstandalone` — dựng GRUB2 EFI standalone với config nhúng sẵn.
const STANDALONE_TOOL: &str =
    r"D:\sezoy-lab\official\grubwin\grub-2.16-for-windows\grub-mkstandalone.exe";

fn main() {
    if let Err(e) = run() {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

/// Bóc một file khỏi `.iso` (dùng `7z -so`). Không tự viết parser ISO9660 —
/// công cụ sẵn có, đã được kiểm.
fn extract_member(iso: &str, member: &str) -> Result<Vec<u8>, String> {
    let sevenzip = r"C:\Program Files\7-Zip\7z.exe";
    let out = std::process::Command::new(sevenzip)
        .args(["e", "-so", iso, member])
        .output()
        .map_err(|e| format!("chay 7z: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(format!(
            "7z e {member} tu {iso} that bai: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(out.stdout)
}

fn walk(dir: &std::path::Path, goc: &std::path::Path, ra: &mut Vec<(String, Vec<u8>)>) {    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, goc, ra);
        } else if let Ok(b) = std::fs::read(&p) {
            if let Ok(rel) = p.strip_prefix(goc) {
                ra.push((rel.to_string_lossy().replace('\\', "/"), b));
            }
        }
    }
}

fn run() -> Result<(), String> {
    // --- 1. Nội dung FAT ---
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();

    // Cay module GRUB2 -> /boot/grub/x86_64-efi (prefix CHUAN, khong phai /EFI/ubuntu)
    let mod_dir = format!(r"{ESP}\boot\grub\x86_64-efi");
    let mut mods = Vec::new();
    walk(std::path::Path::new(&mod_dir), std::path::Path::new(&mod_dir), &mut mods);
    for (rel, b) in mods {
        files.push((format!("boot/grub/x86_64-efi/{rel}"), b));
    }
    println!("module GRUB2: {}", files.len());

    // Module i386-pc cho NHANH BIOS. `normal.mod` cua BIOS tim theo prefix
    // `(hd0,1)/boot/grub/i386-pc`. Thieu => `find_file` loi 4 lan va
    // "you need to load the kernel" (da do).
    let bios_mod = r"D:\sezoy-lab\official\grubwin\grub-2.16-for-windows\i386-pc";
    let mut bm = Vec::new();
    walk(std::path::Path::new(bios_mod), std::path::Path::new(bios_mod), &mut bm);
    for (rel, b) in bm {
        files.push((format!("boot/grub/i386-pc/{rel}"), b));
    }
    println!("module BIOS i386-pc: {}", files.iter().filter(|(p,_)| p.contains("i386-pc")).count());

    // --- 2. grub.cfg HAI NHANH ---
    // GRUB2 EFI standalone chay config NHUNG trong memdisk (do duoc: dat file
    // `boot/grub/grub.cfg` tren FAT van chi thay menu nhung cu). Vi vay ta patch
    // thang config nhung bang `patch-standalone`.
    let plan = sezoy_creator::bootplan::plan(&sezoy_creator::bootplan::Target::new(
        sezoy_creator::TargetArch::X86_64,
        sezoy_creator::bootplan::Firmware::Uefi,
        sezoy_creator::bootplan::SecureBoot::Off,
    ))
    .map_err(|e| format!("bootplan: {e}"))?;
    let cfg = sezoy_creator::grubcfg::render_dual(&plan, "/esp.img", "/boot/ipxe.lkrn")?;

    // Dung standalone EFI voi config HAI NHANH nhung san qua graft point.
    // `grub-mkstandalone` chap nhan `/boot/grub/grub.cfg=<file>` de dat config
    // vao memdisk. Ta KHONG patch binary (vung config cu chi 78 B, khong du).
    let cfg_tmp = std::env::temp_dir().join("sezoy-dual-grub.cfg");
    std::fs::write(&cfg_tmp, cfg.as_bytes()).map_err(|e| e.to_string())?;
    let efi_out = std::env::temp_dir().join("sezoy-dual-BOOTX64.EFI");
    let graft = format!("/boot/grub/grub.cfg={}", cfg_tmp.display());
    let st = std::process::Command::new(STANDALONE_TOOL)
        .args([
            "--format=x86_64-efi",
            "--output",
            &efi_out.to_string_lossy(),
            "--fonts=",
            "--locales=",
            "--themes=",
            &graft,
        ])
        .output()
        .map_err(|e| format!("chay grub-mkstandalone: {e}"))?;
    if !st.status.success() {
        return Err(format!(
            "grub-mkstandalone loi: {}",
            String::from_utf8_lossy(&st.stderr)
        ));
    }
    let efi_patched = std::fs::read(&efi_out).map_err(|e| format!("{efi_out:?}: {e}"))?;
    println!("standalone: {} B (config {} B nhung san)", efi_patched.len(), cfg.len());

    // `esp.img` TACH ra FAT (boc tu `.iso`). UEFI chain THANG `(root)/esp.img`
    // -> it tang, de chung minh. `.iso` khong con can tren FAT.
    let esp_bytes = extract_member(IPXE_ISO, "esp.img")?;
    println!("esp.img tach: {} B", esp_bytes.len());

    files.push(("EFI/BOOT/BOOTX64.EFI".to_string(), efi_patched));
    files.push((
        "boot/ipxe.lkrn".to_string(),
        std::fs::read(IPXE_LKRN).map_err(|e| format!("{IPXE_LKRN}: {e}"))?,
    ));
    files.push(("esp.img".to_string(), esp_bytes));
    files.push(("boot/grub/grub.cfg".to_string(), cfg.into_bytes()));

    let tong: u64 = files.iter().map(|(_, b)| b.len() as u64).sum();
    println!("{} file / {tong} B", files.len());

    // --- 3. FAT16 trong bo nho ---
    let part_bytes = IMG_MB * 1024 * 1024 - PART_LBA as u64 * SECTOR;
    let mf: Vec<sezoy_creator::mkmedia::MediaFile> = files
        .iter()
        .map(|(p, b)| sezoy_creator::mkmedia::MediaFile::new(format!("/{p}"), b.clone()))
        .collect();
    let fat = sezoy_creator::mkmedia::build_fat16(part_bytes, &mf).map_err(|e| e)?;
    println!("FAT16: {} B", fat.len());

    // --- 4. Ghep anh + MBR + core.img ---
    let mut img = vec![0u8; (PART_LBA as u64 * SECTOR) as usize + fat.len()];
    img[PART_LBA as usize * 512..].copy_from_slice(&fat);

    // core.img
    let core = std::fs::read(CORE_IMG).map_err(|e| format!("core.img: {e}"))?;
    // ⚠️ KHONG patch blocklist. `grub-mkimage` da dat san blocklist DUNG o
    // 0x1F4..0x204 (do duoc: start=2, len=0x11f). Ban truoc ghi de 0x1F8..0x1FC
    // = 0 => xoa truong `len` => boot.img doc 0 sector core => "could not read
    // the boot disk". Chi can dem cho tron sector o CUOI.
    let mut core2 = core.clone();
    let can = ((core2.len() + 511) / 512) * 512;
    core2.resize(can, 0);
    if img.len() < 512 + core2.len() {
        return Err("anh nho hon core.img".into());
    }
    img[512..512 + core2.len()].copy_from_slice(&core2);

    // MBR: boot.img 440 B + bang phan vung
    let boot512 = std::fs::read(format!(r"{GRUB_TOOLKIT}\i386-pc\boot.img"))
        .map_err(|e| format!("boot.img: {e}"))?;
    let part_sec = (fat.len() / 512) as u32;
    img[..440].copy_from_slice(&boot512[..440]);
    let p = 446;
    img[p] = 0x80; // active
    img[p + 1..p + 4].copy_from_slice(&[0x01, 0x01, 0x00]);
    img[p + 4] = 0x0E; // FAT16 LBA
    img[p + 5..p + 8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    img[p + 8..p + 12].copy_from_slice(&PART_LBA.to_le_bytes());
    img[p + 12..p + 16].copy_from_slice(&part_sec.to_le_bytes());
    img[440..444].copy_from_slice(&0x5E201125u32.to_le_bytes());
    img[510] = 0x55;
    img[511] = 0xAA;

    let mut f = std::fs::File::create(IMG).map_err(|e| e.to_string())?;
    f.write_all(&img).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    println!("PASS {IMG} ({} B)", img.len());
    Ok(())
}
