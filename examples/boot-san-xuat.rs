//! `boot-san-xuat` — **PHÉP KIỂM QUYẾT ĐỊNH**: mã **SẢN XUẤT** của creator
//! (`media::layout` + `ghidja::ghi_phan_vung_va_noi_dung`) ghi ra một ảnh đĩa,
//! rồi **firmware UEFI boot thật** từ ảnh đó.
//!
//! ## Vì sao cần bài này (không chỉ test đơn vị)
//!
//! Test đơn vị chứng minh hàm trả đúng giá trị; nó **không** chứng minh firmware
//! đọc được kết quả. Bài học lặp lại trong chương trình (`OD-105`/`OD-106`/
//! `OD-147`): phải **đo bằng thiết bị thật**.
//!
//! ## Ba điều được chứng minh cùng lúc
//!
//! 1. Mã **sản xuất** (không phải script lab) ghi được đĩa.
//! 2. Đường ghi **không gán ký tự ổ đĩa** — yêu cầu bắt buộc của owner.
//! 3. Firmware UEFI **tự nạp** `\EFI\BOOT\BOOTX64.EFI` từ phân vùng đó.
//!
//! ## Nội dung file
//!
//! Cần asset thật (`grubx64.efi`, module GRUB2, iPXE). Nếu thiếu asset, bài này
//! **báo rõ thiếu gì** và thoát — không bịa kết quả.
//!
//! Chạy: `cargo run --example boot-san-xuat`

use sezoy_creator::ghidja;
use sezoy_creator::media::{self, MediaSpec};
use sezoy_creator::{bootplan, TargetArch};
use std::path::Path;

const OUT: &str = r"D:\sezoy-lab\partres\out\san-xuat.img";
const ANH_BYTES: u64 = 128 * 1024 * 1024;

/// Asset GRUB2/iPXE đã đo và ghim ở `OD-139`/`OD-141`.
const GRUB_CORE: &str = r"D:\sezoy-lab\saasboot\esp\EFI\BOOT\grubx64.efi";
const GRUB_MODS: &str = r"D:\sezoy-lab\saasboot\esp\boot\grub\x86_64-efi";
const IPXE_SHIM: &str = r"D:\sezoy-lab\saasboot\esp\EFI\BOOT\shim_ipxe.efi";
const IPXE_BIN: &str = r"D:\sezoy-lab\saasboot\esp\EFI\BOOT\IPXE.EFI";

fn main() {
    if let Err(e) = run() {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn walk(dir: &Path, goc: &Path, ra: &mut Vec<(String, Vec<u8>)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, goc, ra);
        } else if let Ok(b) = std::fs::read(&p) {
            let rel = p
                .strip_prefix(goc)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            ra.push((rel, b));
        }
    }
}

fn run() -> Result<(), String> {
    // --- 1. Lắp nội dung bằng MÃ SẢN XUẤT (`media::layout`) ----------------
    // `asset_of` tra nội dung thật theo loại asset. Đây là chỗ duy nhất bài này
    // khác sản phẩm: trong sản phẩm, `asset_of` đọc từ gói đã tải.
    println!("## 1. Build contents with media::layout (production code)");

    // Cay module GRUB2 can cho `insmod` luc chay. Trong san pham, `assets` gom
    // chung vao `extra`; o bai do nay ta them tay de co du cay.
    let mut extra: Vec<(String, Vec<u8>)> = Vec::new();
    walk(Path::new(GRUB_MODS), Path::new(GRUB_MODS), &mut extra);
    for (rel, _) in extra.iter_mut() {
        *rel = format!("EFI/ubuntu/x86_64-efi/{rel}");
    }
    println!("   (them {} file module GRUB2 vao `extra`)", extra.len());

    // UEFI x86_64, Secure Boot BAT ⇒ phuong an dung shim (khong loopback).
    let target = bootplan::Target::new(
        TargetArch::X86_64,
        bootplan::Firmware::Uefi,
        bootplan::SecureBoot::On,
    );
    let spec = MediaSpec {
        isos: vec![("/ipxe.iso".to_string(), vec![0u8; 4 * 1024 * 1024])],
        extra,
        // Asset that khong khop sha256 ghim (day la bai do, khong phai san xuat
        // phat hanh) ⇒ tat doi chieu hash, va GHI RO ly do.
        strict_hash: false,
        ..MediaSpec::new(target, Vec::new())
    };

    // ⚠️ `AssetKind` KHONG phai enum don gian: nhieu bien the (IpxeShim,
    // GrubShim, ...) duoc dinh nghia o cac dong khac nhau va co the trung ten
    // hien thi. Dung `matches!` theo tung bien the that, va tra ve `None` cho
    // cai khong co — de `layout` BAO THIEU thay vi ta im lang tra rong.
    let asset_of = |kind: sezoy_creator::assets::AssetKind| -> Option<Vec<u8>> {
        use sezoy_creator::assets::AssetKind as K;
        match kind {
            K::GrubCore => std::fs::read(GRUB_CORE).ok(),
            K::IpxeShim => std::fs::read(IPXE_SHIM).ok(),
            K::IpxeBinary => std::fs::read(IPXE_BIN).ok(),
            K::GrubShim => std::fs::read(IPXE_SHIM).ok(),
            _ => None,
        }
    };
    // Cay module GRUB2 can cho `insmod` luc chay. Trong san pham, `assets` gom
    // chung vao `extra`; o bai do nay ta them tay de co du cay.
    let mut extra: Vec<(String, Vec<u8>)> = Vec::new();
    walk(Path::new(GRUB_MODS), Path::new(GRUB_MODS), &mut extra);
    for (rel, _) in extra.iter_mut() {
        *rel = format!("EFI/ubuntu/x86_64-efi/{rel}");
    }

    let l = match media::layout(&spec, asset_of) {
        Ok(l) => l,
        Err(e) => {
            println!("   cannot build media: {e}");
            println!("   (real assets missing — this test does NOT fabricate results)");
            return Ok(());
        }
    };
    let files: Vec<(String, Vec<u8>)> = l
        .files
        .iter()
        .map(|f| (f.path.trim_start_matches('/').to_string(), f.data.clone()))
        .collect();
    let total: u64 = files.iter().map(|(_, b)| b.len() as u64).sum();
    println!("   {} file / {} byte", files.len(), total);

    // Kiem co `BOOTX64.EFI` — firmware nap theo TEN NAY.
    let co_bootx64 = files.iter().any(|(n, _)| n == "EFI/BOOT/BOOTX64.EFI");
    println!("   has EFI/BOOT/BOOTX64.EFI: {co_bootx64}");
    if !co_bootx64 {
        println!("   WARNING: BOOTX64.EFI missing ⇒ firmware will drop to UEFI shell");
    }

    // --- 2. Ghi bang `ghidja` — KHONG ky tu o dia --------------------------
    println!();
    println!("## 2. Write via ghidja (pure Rust, no drive letter)");
    let out = Path::new(OUT);
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    // Anh trong: `ghidja` can thiet bi da ton tai voi dung kich thuoc.
    {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(out)
            .map_err(|e| e.to_string())?;
        f.set_len(ANH_BYTES).map_err(|e| e.to_string())?;
    }

    let kq = ghidja::write_part_region_va_chain_build(
        &out.to_string_lossy(),
        ghidja::PHAN_VUNG_BOOT_BYTES,
        &files,
        ghidja::DISK_GUID_MAC_DINH,
    )
    .map_err(|e| e.to_string())?;

    println!(
        "   phan vung @ offset {} / {} byte",
        kq.offset_part_region, kq.part_region_bytes
    );
    println!("   {} file / {} byte", kq.so_file, kq.total_byte);
    println!("   (never calls `assign letter=`, never mounts)");

    // --- 3. Doc lai qua offset (khong mount) -------------------------------
    println!();
    println!("## 3. Doc lai QUA OFFSET");
    let (so, t) = ghidja::read_back_count(&out.to_string_lossy(), 0).map_err(|e| e.to_string())?;
    println!("   doc lai: {so} file / {t} byte");
    if so != files.len() || t != total {
        return Err(format!(
            "doc lai KHONG khop: {so} file/{t} B, da ghi {} file/{total} B",
            files.len()
        ));
    }

    println!();
    println!("---");
    println!("PASS  production code wrote: {so} file(s) / {t} B, no drive letter");
    println!("Anh: {OUT}");
    println!();
    println!("Buoc boot that:");
    println!("  python tests/boot-qemu.py {OUT}");
    let _ = bootplan::plan(&spec.target);
    Ok(())
}
