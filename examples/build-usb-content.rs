//! `build-usb-content` — dựng NỘI DUNG USB đa arch ra thư mục, để chép lên USB.
//!
//! ## Vì sao dựng ra THƯ MỤC (không phải ảnh)
//!
//! Kiến trúc chốt (`OD-133`): USB = **[phân vùng boot FAT] + [phân vùng dữ liệu]**,
//! và tầng ghi chép **file** vào phân vùng boot — **không** ghi ảnh toàn đĩa
//! (ảnh `.usb` đã bị loại, `OD-117`). Nên nội dung phải là **cây file thật**.
//!
//! ## Bố cục đa arch trong MỘT phân vùng (chứng minh ở `OD-136`)
//!
//! Firmware chọn theo **tên file** `BOOT<ARCH>.EFI`, nên nhiều arch nằm chung
//! một phân vùng là **đúng chuẩn**. Điểm phải nhớ:
//!
//! * `grubx64.efi`/`grubaa64.efi` của Canonical **đều** hardcode `$prefix =
//!   /EFI/ubuntu` ⇒ `grub.cfg` điểm vào **dùng chung MỘT file** được, nhưng
//!   cây module **phải riêng theo arch** (`x86_64-efi/` vs `arm64-efi/`).
//! * `i386-pc` (Legacy BIOS) **không** nằm trong FAT — nó là `core.img` ghi vào
//!   vùng MBR. Phần đó do tầng ghi lo (chưa làm ở đơn vị này).
//!
//! Chạy: `cargo run --example build-usb-content`

use std::path::{Path, PathBuf};

const OUT: &str = r"D:\sezoy-lab\usbcontent";

// --- x86_64 (Canonical, ky) ---
const X64_SHIM: &str = r"D:\sezoy-lab\saasboot\esp\EFI\BOOT\BOOTX64.EFI";
const X64_GRUB: &str = r"D:\sezoy-lab\saasboot\esp\EFI\BOOT\grubx64.efi";
const X64_MODS: &str = r"D:\sezoy-lab\saasboot\esp\boot\grub\x86_64-efi";
// --- arm64 (Canonical, ky) ---
const AA64_SHIM: &str = r"D:\sezoy-lab\arm64\shimsigned\usr\lib\shim\shimaa64.efi";
const AA64_GRUB: &str =
    r"D:\sezoy-lab\arm64\signed2\usr\lib\grub\arm64-efi-signed\grubaa64.efi.signed";
const AA64_MODS: &str = r"D:\sezoy-lab\arm64\bin\usr\lib\grub\arm64-efi";
// --- iPXE (GitHub Releases, OD-141) ---
// iPXE theo arch: shim (MS ky) + payload, dat CANH NHAU trong /EFI/BOOT.
// KHONG dung .iso + loopback: shim tim payload CANH NO (`\EFI\BOOT\ipxe.efi`),
// giong het shim GRUB2 tim `grub<arch>.efi` (do o OD-143).
const IPXE_X64_SHIM: &str = r"D:\sezoy-lab\saasboot\esp\EFI\BOOT\shim_ipxe.efi";
const IPXE_X64_BIN: &str = r"D:\sezoy-lab\saasboot\esp\EFI\BOOT\IPXE.EFI";
const IPXE_AA64_SHIM: &str = r"D:\sezoy-lab\ipxe-official\shimaa64.efi";
const IPXE_AA64_BIN: &str = r"D:\sezoy-lab\ipxe-official\arm64-efi-sb-ipxe.efi";
/// `ipxe.lkrn` — iPXE dạng Linux kernel cho **BIOS/legacy**. BIOS không đọc FAT
/// từ firmware, nên GRUB2 (`core.img` ở LBA 1) nạp `ipxe.lkrn` bằng `linux16`
/// (`OD-119`). File nằm trên phân vùng FAT.
const IPXE_LKRN: &str = r"D:\sezoy-lab\ipxe-official\ipxe.lkrn";
/// Cay module `i386-pc` — GRUB2 BIOS nap module tu `$prefix/i386-pc/` luc
/// chay (`insmod all_video` trong grub.cfg). Thieu cay nay => GRUB2 bao
/// `grub_dl_resolve_name: no module name found` roi Aborted (`OD-146`).
const GRUB_I386PC_MODS: &str = r"D:\sezoy-lab\official\grubwin\grub-2.16-for-windows\i386-pc";

fn main() {
    if let Err(e) = run() {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn copy(src: &str, dst: &Path) -> Result<u64, String> {
    let s = Path::new(src);
    if !s.exists() {
        return Err(format!("thieu nguon: {src}"));
    }
    std::fs::create_dir_all(dst.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::copy(s, dst).map_err(|e| e.to_string())?;
    Ok(std::fs::metadata(dst).map_err(|e| e.to_string())?.len())
}

fn copy_tree(src_dir: &str, dst_dir: &Path) -> Result<usize, String> {
    let mut n = 0;
    for e in walkdir(Path::new(src_dir)) {
        let rel = e.strip_prefix(src_dir).map_err(|_| "strip")?;
        let dst = dst_dir.join(rel);
        std::fs::create_dir_all(dst.parent().unwrap()).map_err(|x| x.to_string())?;
        std::fs::copy(&e, &dst).map_err(|x| x.to_string())?;
        n += 1;
    }
    Ok(n)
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

fn run() -> Result<(), String> {
    let out = Path::new(OUT);
    let _ = std::fs::remove_dir_all(out);
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;

    // --- 1. EFI/BOOT: firmware nap theo TEN FILE ---
    let n = copy(X64_SHIM, &out.join("EFI/BOOT/BOOTX64.EFI"))?;
    println!("BOOTX64.EFI   {n:>9} B  (shim GRUB2 x86_64, Canonical ky)");
    let n = copy(AA64_SHIM, &out.join("EFI/BOOT/BOOTAA64.EFI"))?;
    println!("BOOTAA64.EFI  {n:>9} B  (shim GRUB2 arm64, Canonical ky)");

    // --- 2. GRUB2 CORE phai nam CANH SHIM (do that, OD-143) ---
    // Shim KHONG tim GRUB2 theo `$prefix` — no tim `grub<arch>.efi` CANH CHINH NO
    // (thu muc cua shim). Do duoc: `Failed to open \EFI\BOOT\grubaa64.efi` khi
    // dat o /EFI/ubuntu/. `$prefix` chi dung cho GRUB2 tim MODULE + grub.cfg.
    let n = copy(X64_GRUB, &out.join("EFI/BOOT/grubx64.efi"))?;
    println!("grubx64.efi   {n:>9} B  -> /EFI/BOOT/ (canh shim)");
    let n = copy(AA64_GRUB, &out.join("EFI/BOOT/grubaa64.efi"))?;
    println!("grubaa64.efi  {n:>9} B  -> /EFI/BOOT/ (canh shim)");

    // --- 3. Cay module RIENG theo arch, duoi $prefix ---
    let x = copy_tree(X64_MODS, &out.join("EFI/ubuntu/x86_64-efi"))?;
    println!("x86_64-efi    {x:>9} file");
    let a = copy_tree(AA64_MODS, &out.join("EFI/ubuntu/arm64-efi"))?;
    println!("arm64-efi     {a:>9} file");

    // --- 4. grub.cfg DIEM VAO ($prefix) — dung chung cho ca hai arch ---
    let entry = concat!(
        "# /EFI/ubuntu/grub.cfg — diem vao ma GRUB2 DA KY cua Canonical tim.\n",
        "# CA HAI arch deu hardcode prefix nay, nen file nay dung chung.\n",
        "search --no-floppy --set=root --file /boot/grub/grub.cfg\n",
        "set prefix=($root)/boot/grub\n",
        "source ($root)/boot/grub/grub.cfg\n",
        "echo \"SEZOY: khong nap duoc /boot/grub/grub.cfg\"\n",
    );
    std::fs::write(out.join("EFI/ubuntu/grub.cfg"), entry).map_err(|e| e.to_string())?;
    println!("grub.cfg                -> /EFI/ubuntu/ (diem vao)");

    // --- 5. grub.cfg THAT: re nhanh theo $grub_cpu (arch) VA $shim_lock ---
    let real = concat!(
        "# grub.cfg - media da arch do sezoy-creator sinh.\n",
        "insmod all_video\n",
        "insmod part_gpt\n",
        "insmod part_msdos\n",
        "insmod fat\n",
        "insmod iso9660\n",
        "insmod search\n",
        "insmod search_fs_file\n",
        "insmod search_label\n",
        "insmod loopback\n",
        "insmod chain\n",
        "insmod echo\n",
        // Bat console ra SERIAL de doc duoc ket qua tu QEMU/VMware (nhu OD-119).
        // Grub BIOS in ra VGA theo mac dinh, khong ra serial.
        "insmod serial\n",
        "insmod terminal\n",
        "serial --unit=0 --speed=115200\n",
        "terminal_output --append serial\n",
        "insmod test\n",
        "search --no-floppy --set=root --file /boot/grub/grub.cfg\n",
        "echo SEZOY_MULTIARCH_GRUB\n",
        "echo SEZOY_CPU=$grub_cpu\n",
        "echo SEZOY_PLATFORM=$grub_platform\n",
        "if [ \"$shim_lock\" = \"y\" ]; then set sezoy_sb=on; else set sezoy_sb=off; fi\n",
        "echo SEZOY_SB=$sezoy_sb\n",
        "# --- Legacy/BIOS: firmware nap boot.img -> core.img -> day. BIOS khong doc\n",
        "# FAT, nen GRUB2 core nap `ipxe.lkrn` bang `linux16` (OD-119).\n",
        "if [ \"$grub_platform\" = \"pc\" ]; then\n",
        "    echo SEZOY_BOOT=bios\n",
        "    linux16 /ipxe.lkrn\n",
        "    boot\n",
        "fi\n",
        "# --- iPXE: chain THANG shim (khong loopback iso) ---\n",
        "# Shim iPXE tim payload ten CO DINH `ipxe.efi` CANH NO, nen moi arch mot\n",
        "# thu muc rieng: /EFI/sezoy/aa64/ va /EFI/sezoy/x64/ (OD-143).\n",
        "if [ \"$grub_cpu\" = \"arm64\" ]; then\n",
        "    echo SEZOY_BOOT=arm64\n",
        "    chainloader /EFI/sezoy/aa64/shim.efi\n",
        "    boot\n",
        "fi\n",
        "if [ \"$grub_cpu\" = \"x86_64\" ]; then\n",
        "    echo SEZOY_BOOT=x86_64\n",
        "    chainloader /EFI/sezoy/x64/shim.efi\n",
        "    boot\n",
        "fi\n",
        "echo SEZOY: arch khong duoc ho tro ($grub_cpu)\n",
        "sleep 10\n",
    );
    std::fs::create_dir_all(out.join("boot/grub")).map_err(|e| e.to_string())?;
    std::fs::write(out.join("boot/grub/grub.cfg"), real).map_err(|e| e.to_string())?;
    println!("grub.cfg                -> /boot/grub/ (re nhanh theo arch)");

    // --- 6. iPXE: MOI ARCH MOT THU MUC RIENG ----------------------------
    // ⚠️ Shim iPXE tim payload theo ten CO DINH `ipxe.efi` CANH NO (do duoc:
    // ca `shimaa64.efi` va `shim_ipxe.efi` deu chua chuoi `ipxe.efi`), nen
    // KHONG the dat hai arch chung `/EFI/BOOT` voi ten rieng — ca hai se tim
    // cung mot `ipxe.efi` va nap sai arch. Moi arch mot thu muc:
    let n = copy(IPXE_X64_SHIM, &out.join("EFI/sezoy/x64/shim.efi"))?;
    println!("EFI/sezoy/x64/shim.efi   {n:>9} B");
    let n = copy(IPXE_X64_BIN, &out.join("EFI/sezoy/x64/ipxe.efi"))?;
    println!("EFI/sezoy/x64/ipxe.efi   {n:>9} B");
    let n = copy(IPXE_AA64_SHIM, &out.join("EFI/sezoy/aa64/shim.efi"))?;
    println!("EFI/sezoy/aa64/shim.efi  {n:>9} B");
    let n = copy(IPXE_AA64_BIN, &out.join("EFI/sezoy/aa64/ipxe.efi"))?;
    println!("EFI/sezoy/aa64/ipxe.efi  {n:>9} B");

    // --- 6b. Nhanh Legacy (BIOS) ----------------------------------------
    // BIOS khong doc FAT tu firmware => `core.img` (LBA 1) nap `ipxe.lkrn`
    // bang `linux16`. File nay nam trong phan vung FAT, canh `grub.cfg`.
    let n = copy(IPXE_LKRN, &out.join("ipxe.lkrn"))?;
    println!("ipxe.lkrn (BIOS)         {n:>9} B");
    // Cay module i386-pc cho GRUB2 BIOS: `insmod` luc chay can file .mod.
    let m = copy_tree(GRUB_I386PC_MODS, &out.join("boot/grub/i386-pc"))?;
    println!("boot/grub/i386-pc        {m:>9} file");

    // --- 7. Tong ket ---
    let all = walkdir(out);
    let total: u64 = all
        .iter()
        .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .sum();
    println!();
    println!("---");
    println!(
        "PASS  {} file, {:.1} MB -> {}",
        all.len(),
        total as f64 / 1048576.0,
        OUT
    );
    if total > 64 * 1024 * 1024 {
        return Err(format!(
            "noi dung {:.1} MB VUOT phan vung boot 64 MB — phai tang kich thuoc",
            total as f64 / 1048576.0
        ));
    }
    println!("      (vua phan vung boot 64 MB)");
    Ok(())
}
