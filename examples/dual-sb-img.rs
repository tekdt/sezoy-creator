//! `dual-sb-img` — ảnh **MBR** boot được **Legacy BIOS** VÀ **UEFI + Secure Boot BẬT**,
//! dùng **chuỗi shim đã ký** (đường `OD-111` đã chứng minh), không dùng GRUB
//! standalone chưa ký.
//!
//! # Vì sao phải là shim đã ký
//!
//! Khi Secure Boot bật, firmware **chỉ nạp binary đã ký**. Đo được: `BOOTX64.EFI`
//! của GRUB standalone có `CertificateTable size = 0` ⇒ firmware VMware từ chối
//! nạp dù thấy ổ (không liên quan USB hay ổ trong).
//!
//! Chuỗi ĐÚNG (`OD-111`, đo trên QEMU/OVMF có PK thật):
//! ```text
//! firmware
//!  -> BOOTX64.EFI   = shim Canonical (Microsoft UEFI CA ký)
//!  -> grubx64.efi   = GRUB2 Canonical (đã ký; $prefix = /EFI/ubuntu)
//!  -> /EFI/ubuntu/grub.cfg -> source /boot/grub/grub.cfg (hai nhánh)
//!  -> shim_ipxe.efi = shim iPXE (Microsoft ký)
//!  -> IPXE.EFI      = iPXE (iPXE CA ký)
//! ```
//!
//! # Bố cục
//!
//! ```text
//! LBA 0    boot.img(440B) + MBR (p1 FAT16 @2048, active)
//! LBA 1    core.img (i386-pc, sinh bang grub-mkimage, prefix (hd0,1)/boot/grub)
//! LBA 2048 FAT16: shim+grub+modules+ipxe shim/IPXE.EFI + grub.cfg hai nhánh
//! ```
//!
//! Chỉ ghi ra FILE ảnh; không mở thiết bị vật lý.

use std::io::Write;

const SECTOR: u64 = 512;
const IMG: &str = r"D:\sezoy-lab\partres\out\dual-sb.img";
const IMG_MB: u64 = 128;
const PART_LBA: u32 = 2048;

const ESP: &str = r"D:\sezoy-lab\saasboot\esp";
const GRUB_TOOLKIT: &str = r"D:\sezoy-lab\official\grubwin\grub-2.16-for-windows";
const MKIMAGE: &str = r"D:\sezoy-lab\official\grubwin\grub-2.16-for-windows\grub-mkimage.exe";
const IPXE_ISO: &str = r"D:\sezoy-lab\ipxe-official\ipxe-x86_64-sb.iso";
const IPXE_LKRN: &str = r"D:\sezoy-lab\ipxe-official\ipxe.lkrn";

fn main() {
    if let Err(e) = run() {
        eprintln!("LOI: {e}");
        std::process::exit(1);
    }
}

fn walk(dir: &std::path::Path, goc: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, goc, out);
        } else if let Ok(b) = std::fs::read(&p) {
            if let Ok(rel) = p.strip_prefix(goc) {
                out.push((rel.to_string_lossy().replace('\\', "/"), b));
            }
        }
    }
}

fn extract_member(iso: &str, member: &str) -> Result<Vec<u8>, String> {
    let out = std::process::Command::new(r"C:\Program Files\7-Zip\7z.exe")
        .args(["e", "-so", iso, member])
        .output()
        .map_err(|e| format!("7z: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(format!("7z {member}: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(out.stdout)
}

/// Sinh core.img i386-pc với prefix `(hd0,1)/boot/grub` + module cần cho nhánh BIOS.
fn build_core() -> Result<Vec<u8>, String> {
    let out = std::env::temp_dir().join("sezoy-dual-sb-core.img");
    let mods = [
        "biosdisk", "part_msdos", "fat", "normal", "linux", "echo", "test", "search", "configfile",
    ];
    let mut args: Vec<String> = vec![
        "-O".into(),
        "i386-pc".into(),
        "-p".into(),
        "(hd0,1)/boot/grub".into(),
        "-o".into(),
        out.to_string_lossy().to_string(),
    ];
    args.extend(mods.iter().map(|s| s.to_string()));
    let st = std::process::Command::new(MKIMAGE)
        .args(&args)
        .output()
        .map_err(|e| format!("grub-mkimage: {e}"))?;
    if !st.status.success() {
        return Err(format!("grub-mkimage loi: {}", String::from_utf8_lossy(&st.stderr)));
    }
    std::fs::read(&out).map_err(|e| e.to_string())
}

fn run() -> Result<(), String> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();

    // --- Module GRUB2 cho UEFI: tail vao /boot/grub/x86_64-efi ---
    let mod_dir = format!(r"{ESP}\boot\grub\x86_64-efi");
    let mut mods = Vec::new();
    walk(std::path::Path::new(&mod_dir), std::path::Path::new(&mod_dir), &mut mods);
    for (rel, b) in mods {
        files.push((format!("boot/grub/x86_64-efi/{rel}"), b));
    }

    // --- Module i386-pc (nhánh BIOS) ---
    let bios_mod = format!(r"{GRUB_TOOLKIT}\i386-pc");
    let mut bm = Vec::new();
    walk(std::path::Path::new(&bios_mod), std::path::Path::new(&bios_mod), &mut bm);
    for (rel, b) in bm {
        files.push((format!("boot/grub/i386-pc/{rel}"), b));
    }

    // --- Chuỗi shim ĐÃ KÝ (đường OD-111) ---
    // BOOTX64.EFI = shim GRUB (Canonical, MS ký); nó nạp grubx64.efi cùng thư mục.
    // $prefix nhúng sẵn = /EFI/ubuntu -> phải đặt grub.cfg Ở ĐÓ.
    for (dich, nguon) in [
        ("EFI/BOOT/BOOTX64.EFI", format!(r"{ESP}\EFI\BOOT\BOOTX64.EFI")),
        ("EFI/BOOT/grubx64.efi", format!(r"{ESP}\EFI\BOOT\grubx64.efi")),
        ("EFI/BOOT/shim_ipxe.efi", format!(r"{ESP}\EFI\BOOT\shim_ipxe.efi")),
        ("EFI/BOOT/IPXE.EFI", format!(r"{ESP}\EFI\BOOT\IPXE.EFI")),
        ("boot/ipxe.lkrn", IPXE_LKRN.to_string()),
    ] {
        let b = std::fs::read(&nguon).map_err(|e| format!("{nguon}: {e}"))?;
        files.push((dich.to_string(), b));
    }

    // esp.img (chứa iPXE EFI + shim iPXE) cho nhánh UEFI chain qua shim.
    let esp_bytes = extract_member(IPXE_ISO, "esp.img")?;
    files.push(("esp.img".to_string(), esp_bytes));

    // --- grub.cfg HAI NHANH (SB Bật) ---
    let plan = sezoy_creator::bootplan::plan(&sezoy_creator::bootplan::Target::new(
        sezoy_creator::TargetArch::X86_64,
        sezoy_creator::bootplan::Firmware::Uefi,
        sezoy_creator::bootplan::SecureBoot::On,
    ))
    .map_err(|e| format!("bootplan: {e}"))?;

    // UEFI + SB BẬT: chain shim trong esp.img.
    let cfg = sezoy_creator::grubcfg::render_dual(&plan, "/esp.img", "/boot/ipxe.lkrn")?;
    files.push(("boot/grub/grub.cfg".to_string(), cfg.into_bytes()));

    // $prefix Canonical = /EFI/ubuntu -> entry point.
    let entry = sezoy_creator::grubcfg::render_prefix_entry("/boot/grub/grub.cfg");
    files.push(("EFI/ubuntu/grub.cfg".to_string(), entry.into_bytes()));

    let tong: u64 = files.iter().map(|(_, b)| b.len() as u64).sum();
    println!("{} file / {tong} B", files.len());

    // --- FAT16 + MBR ---
    let part_bytes = IMG_MB * 1024 * 1024 - PART_LBA as u64 * SECTOR;
    let mf: Vec<sezoy_creator::mkmedia::MediaFile> = files
        .iter()
        .map(|(p, b)| sezoy_creator::mkmedia::MediaFile::new(format!("/{p}"), b.clone()))
        .collect();
    let fat = sezoy_creator::mkmedia::build_fat16(part_bytes, &mf)?;

    let mut img = vec![0u8; (PART_LBA as u64 * SECTOR) as usize + fat.len()];
    img[PART_LBA as usize * 512..].copy_from_slice(&fat);

    // core.img @ LBA 1 (không patch blocklist — đã đúng).
    let core = build_core()?;
    let mut core2 = core.clone();
    let can = (core2.len() + 511) / 512 * 512;
    core2.resize(can, 0);
    if img.len() < 512 + core2.len() {
        return Err("anh nho hon core.img".into());
    }
    img[512..512 + core2.len()].copy_from_slice(&core2);

    // boot.img 440 B + bảng phân vùng.
    let boot512 = std::fs::read(format!(r"{GRUB_TOOLKIT}\i386-pc\boot.img"))
        .map_err(|e| format!("boot.img: {e}"))?;
    let part_sec = (fat.len() / 512) as u32;
    img[..440].copy_from_slice(&boot512[..440]);
    let p = 446;
    img[p] = 0x80;
    img[p + 1..p + 4].copy_from_slice(&[0x01, 0x01, 0x00]);
    img[p + 4] = 0x0E;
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
