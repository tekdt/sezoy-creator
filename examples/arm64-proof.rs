//! `arm64-proof` — dựng media ARM64 (Secure Boot) và ghi ra file để boot.
//!
//! ## Vì sao ARM64 khác x86
//!
//! `boot.ipxe.org` **không có `.iso` cho arm64** (chỉ có `.efi`). Nên media
//! arm64 **không** đi đường `loopback .iso` như x86 — mà **chainload trực tiếp**
//! các file EFI trên phân vùng FAT. Đây là khác biệt **phải đo**, không suy diễn.
//!
//! ## Chuỗi arm64 (đã kiểm chéo `OD-136`)
//!
//! ```text
//! firmware (MS)
//!   └─ BOOTAA64.EFI      shim GRUB2  (Ubuntu, Canonical ky, MS tin)
//!        └─ grubaa64.efi GRUB2       (Canonical ky)
//!             └─ shim_ipxe_aa64.efi  shim iPXE (iPXE CA ky, MS tin)
//!                  └─ ipxe.efi       iPXE arm64
//! ```
//!
//! ## `$prefix = /EFI/ubuntu` là BẮT BUỘC
//!
//! `grubaa64.efi.signed` hardcode `/EFI/ubuntu` (đo: offset `0x2d1d98`) — khác
//! đường unsigned nơi Creator tự chọn prefix (`OD-134`). Nên `grub.cfg` điểm vào
//! **phải** nằm ở `/EFI/ubuntu/grub.cfg`, và cây module ở
//! `/EFI/ubuntu/arm64-efi/`.
//!
//! Chạy: `cargo run --example arm64-proof`

use sezoy_creator::mkmedia::{self, MediaFile};
use std::path::{Path, PathBuf};

const LAB: &str = r"D:\sezoy-lab\arm64proof";
const OUT: &str = r"D:\sezoy-lab\arm64proof\arm64.img";

/// Nguồn tài nguyên (đều từ NGUỒN CHÍNH THỨC — xem `OD-135`/`OD-136`).
const SHIM_GRUB: &str = r"D:\sezoy-lab\arm64\shimsigned\usr\lib\shim\shimaa64.efi";
const GRUB_AA64: &str =
    r"D:\sezoy-lab\arm64\signed2\usr\lib\grub\arm64-efi-signed\grubaa64.efi.signed";
const MODULE_DIR: &str = r"D:\sezoy-lab\arm64\bin\usr\lib\grub\arm64-efi";
const IPXE_SHIM: &str = r"D:\sezoy-lab\ipxe-official\shimaa64.efi";
const IPXE_BIN: &str = r"D:\sezoy-lab\ipxe-official\arm64-efi-sb-ipxe.efi";
/// `.iso` iPXE arm64 — từ **GitHub Releases** của dự án iPXE (`OD-137`).
/// Trước đó tôi tưởng không có, chỉ vì `boot.ipxe.org` không liệt kê.
const IPXE_ISO: &str = r"D:\sezoy-lab\ipxe-official\ipxe-arm64-sb.iso";

/// Điểm vào mà binary Canonical **bắt buộc** tìm (`$prefix` hardcode).
const PREFIX: &str = "/EFI/ubuntu";

fn main() {
    if let Err(e) = run() {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    std::fs::create_dir_all(LAB).map_err(|e| e.to_string())?;

    // Kiem tai nguyen TRUOC — bao ro thieu gi, khong doan.
    for (p, what) in [
        (SHIM_GRUB, "shim GRUB2 arm64 (Ubuntu)"),
        (GRUB_AA64, "GRUB2 arm64 da ky (Ubuntu)"),
        (MODULE_DIR, "cay module arm64-efi"),
        (IPXE_SHIM, "shim iPXE arm64"),
        (IPXE_BIN, "iPXE arm64"),
        (IPXE_ISO, "iPXE arm64 .iso (GitHub release)"),
    ] {
        if !Path::new(p).exists() {
            return Err(format!("missing {what}: {p}"));
        }
    }

    let mut files: Vec<MediaFile> = Vec::new();

    // --- 1. Shim GRUB2: firmware nap ten `BOOTAA64.EFI` -------------------
    let shim = std::fs::read(SHIM_GRUB).map_err(|e| e.to_string())?;
    files.push(MediaFile::new("/EFI/BOOT/BOOTAA64.EFI", shim.clone()));
    // Mot so firmware tim ten `grubaa64.efi` canh shim — dat ca hai cho chac.
    println!("shim GRUB2     {} B -> /EFI/BOOT/BOOTAA64.EFI", shim.len());

    // --- 2. GRUB2 da ky --------------------------------------------------
    let grub = std::fs::read(GRUB_AA64).map_err(|e| e.to_string())?;
    files.push(MediaFile::new("/EFI/BOOT/grubaa64.efi", grub.clone()));
    println!("GRUB2 arm64    {} B -> /EFI/BOOT/grubaa64.efi", grub.len());

    // --- 3. Cay module DUOI $prefix (bat buoc) ---------------------------
    let mut mods = 0usize;
    for e in walkdir(Path::new(MODULE_DIR)) {
        let name = e
            .strip_prefix(MODULE_DIR)
            .map_err(|_| "strip_prefix".to_string())?
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        let data = std::fs::read(&e).map_err(|x| x.to_string())?;
        // Duong dan PHAI khop `$prefix` nhung trong binary (`/EFI/ubuntu`).
        files.push(MediaFile::new(format!("{PREFIX}/arm64-efi/{name}"), data));
        mods += 1;
    }
    println!("module arm64   {mods} file -> {PREFIX}/arm64-efi/");

    // --- 4. grub.cfg DIEM VAO tai $prefix --------------------------------
    let prefix_cfg = concat!(
        "# diem vao ma GRUB2 arm64 da ky tim ($prefix hardcode /EFI/ubuntu)\n",
        "search --no-floppy --set=root --file /boot/grub/grub.cfg\n",
        "set prefix=($root)/boot/grub\n",
        "source ($root)/boot/grub/grub.cfg\n",
        "echo \"SEZOY: khong nap duoc /boot/grub/grub.cfg\"\n",
    );
    files.push(MediaFile::new(
        format!("{PREFIX}/grub.cfg"),
        prefix_cfg.as_bytes().to_vec(),
    ));

    // --- 5. shim iPXE + iPXE (khong co .iso cho arm64) --------------------
    let ishim = std::fs::read(IPXE_SHIM).map_err(|e| e.to_string())?;
    let ibin = std::fs::read(IPXE_BIN).map_err(|e| e.to_string())?;
    files.push(MediaFile::new(
        "/EFI/BOOT/shim_ipxe_aa64.efi",
        ishim.clone(),
    ));
    files.push(MediaFile::new("/EFI/BOOT/ipxe.efi", ibin.clone()));
    println!(
        "shim iPXE      {} B -> /EFI/BOOT/shim_ipxe_aa64.efi",
        ishim.len()
    );
    println!("iPXE arm64     {} B -> /EFI/BOOT/ipxe.efi", ibin.len());

    // --- 6. grub.cfg THAT: chainload TRUC TIEP (khong loopback) ----------
    // Voi x86 ta loopback `.iso`; arm64 KHONG co `.iso` => chainload thang.
    let real_cfg = concat!(
        "# grub.cfg - media ARM64 do sezoy-creator sinh.\n",
        "insmod part_gpt\n",
        "insmod part_msdos\n",
        "insmod fat\n",
        "insmod search\n",
        "insmod search_fs_file\n",
        "insmod chain\n",
        "insmod echo\n",
        "search --no-floppy --set=root --file /boot/grub/grub.cfg\n",
        "echo SEZOY_ARM64_GRUB\n",
        "if [ \"$shim_lock\" = \"y\" ]; then\n",
        "    echo SEZOY_SB=on\n",
        "    chainloader /EFI/BOOT/shim_ipxe_aa64.efi\n",
        "else\n",
        "    echo SEZOY_SB=off\n",
        "    chainloader /EFI/BOOT/shim_ipxe_aa64.efi\n",
        "fi\n",
        "boot\n",
    );
    files.push(MediaFile::new(
        "/boot/grub/grub.cfg",
        real_cfg.as_bytes().to_vec(),
    ));

    // --- 6b. .iso iPXE arm64 (loopback — nay CO, tu GitHub release) -------
    let iso = std::fs::read(IPXE_ISO).map_err(|e| e.to_string())?;
    files.push(MediaFile::new("/ipxe-arm64-sb.iso", iso.clone()));
    println!("iPXE .iso      {} B -> /ipxe-arm64-sb.iso", iso.len());

    // --- 7. Dung FAT roi boc MBR -----------------------------------------
    let fat_bytes = 64 * 1024 * 1024;
    let fat = mkmedia::build_fat16(fat_bytes, &files)?;
    let img = mkmedia::wrap_in_mbr(&fat, mkmedia::DEFAULT_PART_START_LBA)?;
    std::fs::write(OUT, &img).map_err(|e| e.to_string())?;

    println!();
    println!("---");
    println!(
        "PASS  media arm64: {} file, {} B, sha256 {}",
        files.len(),
        img.len(),
        mkmedia::sha256_hex(&img)
    );
    println!("      {OUT}");
    Ok(())
}

fn walkdir(d: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                v.extend(walkdir(&p));
            } else {
                v.push(p);
            }
        }
    }
    v
}
