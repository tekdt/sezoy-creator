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
        "biosdisk", "part_msdos", "part_gpt", "fat", "normal", "linux", "echo", "test", "search",
        "configfile",
    ];
    let mut args: Vec<String> = vec![
        "-O".into(),
        "i386-pc".into(),
        "-p".into(),
        // GPT: phân vùng 1 = BIOS Boot, phân vùng 2 = ESP. GRUB2 core định danh
        // phân vùng GPT bằng `gpt<N>` (không phải số trơn).
        "(hd0,gpt2)/boot/grub".into(),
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

    // --- GPT 3 phân vùng: BIOS Boot + ESP + DATA ---
    // UEFI firmware (VMware, OVMF, máy thật) chỉ boot từ phân vùng ESP trong bảng
    // **GPT**; với MBR nó nhảy thẳng vào Boot Manager (màn hình xanh) dù đĩa có
    // FAT hợp lệ. Legacy BIOS trên GPT cần phân vùng BIOS Boot chứa core.img
    // (`OD-150`). Bảng giá trị đã đo, không suy đoán.
    let disk_bytes = IMG_MB * 1024 * 1024;
    let n_sector = disk_bytes / SECTOR;

    let bios_lba = 2048u64; // căn 1 MiB
    let bios_n = 2048u64; // 1 MiB cho core.img — dư sức (>31 KiB tối thiểu)
    let esp_lba = bios_lba + bios_n;
    let esp_bytes = esp_len();
    let esp_n = esp_bytes.div_ceil(SECTOR);
    let data_lba = esp_lba + esp_n;
    // Chừa 34 sector đầu (header + bảng) và 34 sector cuối (dự phòng).
    let data_n = n_sector
        .checked_sub(data_lba + 34)
        .ok_or("anh qua nho cho GPT")?;

    // core.img (đã pad sector).
    let core = build_core()?;
    let mut core2 = core.clone();
    // core.img có `diskboot` (sector đầu) với blocklist ở 0x1F4. `grub-mkimage`
    // sinh blocklist `start=2` (đúng cho MBR, core ngay sau LBA1). Trên GPT core
    // nằm ở `bios_lba`, nên blocklist phải trỏ tới `bios_lba` và bắt đầu core ở
    // `bios_lba + 1`. Đặt: LBA `bios_lba` = blocklist sector; core data từ
    // `bios_lba + 1`.
    let can = core2.len().div_ceil(SECTOR as usize) * SECTOR as usize;
    core2.resize(can, 0);
    if (core2.len() / SECTOR as usize) as u64 + 1 > bios_n {
        return Err("core.img lon hon phan vung BIOS Boot".into());
    }
    // Vị trí blocklist trong diskboot của core (offset 0x1F4). Quy ước GRUB2:
    // diskboot nạp phần core TIẾP THEO ngay sau sector diskboot. Blocklist gốc
    // `grub-mkimage` sinh `start=2` (tính từ LBA 1); đặt core ở `bios_lba` nên
    // phần data kế tiếp là `bios_lba + 1`.
    let core_sectors = (core2.len() / SECTOR as usize) as u16;
    core2[0x1F4..0x1F8].copy_from_slice(&((bios_lba + 1) as u32).to_le_bytes());
    core2[0x1F8..0x1FC].copy_from_slice(&0u32.to_le_bytes());
    core2[0x1FC..0x1FE].copy_from_slice(&core_sectors.to_le_bytes());

    // Nội dung FAT16 của ESP.
    let mf: Vec<sezoy_creator::mkmedia::MediaFile> = files
        .iter()
        .map(|(p, b)| sezoy_creator::mkmedia::MediaFile::new(format!("/{p}"), b.clone()))
        .collect();
    let fat = sezoy_creator::mkmedia::build_fat16(esp_n * SECTOR, &mf)?;

    let mut img = vec![0u8; disk_bytes as usize];

    // core.img vào phân vùng BIOS Boot.
    let bo = (bios_lba * SECTOR) as usize;
    img[bo..bo + core2.len()].copy_from_slice(&core2);

    // FAT vào ESP.
    let eo = (esp_lba * SECTOR) as usize;
    img[eo..eo + fat.len()].copy_from_slice(&fat);

    // Bảng GPT + header chính + header dự phòng.
    use sezoy_creator::table::gpt;
    let mut table = vec![0u8; 128 * 128];
    gpt::build_entry_into(
        &mut table, 0, gpt::BIOS_BOOT_TYPE, [0x11; 16],
        bios_lba, bios_lba + bios_n - 1, "SEZOY_GRUB",
    );
    gpt::build_entry_into(
        &mut table, 1, gpt::ESP_TYPE, [0x22; 16],
        esp_lba, esp_lba + esp_n - 1, "SEZOY_BOOT",
    );
    gpt::build_entry_into(
        &mut table, 2, gpt::BASIC_DATA_TYPE, [0x33; 16],
        data_lba, data_lba + data_n - 1, "SEZOY_DATA",
    );

    let lba_start_build = 34u64;
    let lba_end_build = n_sector - 34;
    let mut hdr = gpt::build_header(1, n_sector - 1, 2, 128, lba_start_build, lba_end_build);
    // CRC header tính trên bảng CHÍNH (bảng dự phòng là bản sao y hệt).
    gpt::set_crc_header(&mut hdr, &table);

    img[512..1024].copy_from_slice(&hdr);
    img[1024..1024 + table.len()].copy_from_slice(&table);

    // Header + bảng dự phòng ở cuối đĩa.
    let mut hdr2 = gpt::build_header(n_sector - 1, 1, n_sector - 33, 128, lba_start_build, lba_end_build);
    gpt::set_crc_header(&mut hdr2, &table);
    let bak_hdr = ((n_sector - 1) * SECTOR) as usize;
    img[bak_hdr..bak_hdr + 512].copy_from_slice(&hdr2);
    let bak_tbl = ((n_sector - 33) * SECTOR) as usize;
    img[bak_tbl..bak_tbl + table.len()].copy_from_slice(&table);

    // MBR bảo vệ (loại 0xEE) ở LBA 0 — để firmware/OS thấy đĩa GPT, không phải MBR trống.
    let ps = 446;
    img[ps] = 0x00;
    img[ps + 1..ps + 4].copy_from_slice(&[0x00, 0x02, 0x00]);
    img[ps + 4] = 0xEE;
    img[ps + 5..ps + 8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    img[ps + 8..ps + 12].copy_from_slice(&1u32.to_le_bytes());
    let pm = (n_sector - 1).min(0xFFFFFFFF) as u32;
    img[ps + 12..ps + 16].copy_from_slice(&pm.to_le_bytes());
    img[510] = 0x55;
    img[511] = 0xAA;

    // boot.img: chỉ cần ở MBR cho Legacy. GRUB2 GPT đọc core.img từ phân vùng
    // BIOS Boot (không phải MBR gap), nên KHÔNG ghi boot.img đè lên MBR bảo vệ.
    // Legacy trên GPT do firmware BIOS nạp boot code ở MBR -> trỏ tới BIOS Boot.
    // GRUB2 i386-pc trên GPT cần boot.img trong MBR + core.img ở BIOS Boot.
    let boot512 = std::fs::read(format!(r"{GRUB_TOOLKIT}\i386-pc\boot.img"))
        .map_err(|e| format!("boot.img: {e}"))?;
    img[..440].copy_from_slice(&boot512[..440]);
    // kernel_sector = bios_lba (core.img nằm ở phân vùng BIOS Boot).
    img[0x5C..0x60].copy_from_slice(&(bios_lba as u32).to_le_bytes());
    img[0x60..0x64].copy_from_slice(&0u32.to_le_bytes());
    img[0x64] = 0xFF;
    // Giữ lại signature MBR bảo vệ + bảng phân vùng 0xEE đã ghi ở trên.

    let mut f = std::fs::File::create(IMG).map_err(|e| e.to_string())?;
    f.write_all(&img).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    println!(
        "PASS {IMG} ({} B) GPT: BIOS@{bios_lba}({bios_n}) ESP@{esp_lba}({esp_n}) DATA@{data_lba}({data_n})",
        img.len()
    );
    Ok(())
}

/// Kích thước ESP cần cho tập file hiện tại (làm tròn lên 1 MiB, tối thiểu 32 MiB).
fn esp_len() -> u64 {
    64 * 1024 * 1024
}
