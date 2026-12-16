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
fn img() -> std::path::PathBuf { out_dir().join("dual-sb.img") }
fn img_gpt() -> std::path::PathBuf { out_dir().join("dual-sb-gpt.img") }
fn img_sboff() -> std::path::PathBuf { out_dir().join("dual-sboff.img") }
fn img_gpt_sboff() -> std::path::PathBuf { out_dir().join("dual-sboff-gpt.img") }
fn img_univ() -> std::path::PathBuf { out_dir().join("univ.img") }
fn img_univ_gpt() -> std::path::PathBuf { out_dir().join("univ-gpt.img") }
// Gốc asset/out lấy từ env khi có (harness), mặc định đường lab. KHÔNG hard-code
// một nền: dùng `Path` + join, để chạy được cả Windows lẫn Linux.
fn lab_root() -> std::path::PathBuf {
    std::env::var("SEZOY_LAB").map(Into::into).unwrap_or_else(|_| {
        if cfg!(windows) {
            std::path::PathBuf::from(r"D:\sezoy-lab")
        } else {
            std::path::PathBuf::from("/sezoy-lab")
        }
    })
}
fn out_dir() -> std::path::PathBuf {
    std::env::var("SEZOY_OUT").map(Into::into).unwrap_or_else(|_| lab_root().join("partres/out"))
}
fn esp_dir() -> std::path::PathBuf {
    lab_root().join("saasboot/esp")
}
fn grub_toolkit() -> std::path::PathBuf {
    lab_root().join("official/grubwin/grub-2.16-for-windows")
}
fn ipxe_iso() -> std::path::PathBuf {
    lab_root().join("ipxe-official/ipxe-x86_64-sb.iso")
}
fn ipxe_lkrn() -> std::path::PathBuf {
    lab_root().join("ipxe-official/ipxe.lkrn")
}

/// `7z` theo nền: Windows là `7z.exe` (mặc định Program Files, đổi qua
/// `SEZOY_7Z`), Linux là `7zz` (Tools_Linux/7z/7zz hoặc binary trên PATH).
fn mkimage_tool() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("SEZOY_GRUB_MKIMAGE") {
        return p.into();
    }
    let name = if cfg!(windows) { "grub-mkimage.exe" } else { "grub-mkimage" };
    let in_lab = grub_toolkit().join(name);
    // Không có trong lab (Linux hay dùng gói `grub-common` của hệ thống) =>
    // dùng tên trần để OS tìm trên PATH.
    if in_lab.exists() {
        in_lab
    } else {
        std::path::PathBuf::from(name)
    }
}

/// Thư mục module GRUB: bộ trong lab, hoặc `/usr/lib/grub` của bản hệ thống.
fn grub_module_dir(arch: &str) -> std::path::PathBuf {
    let in_lab = grub_toolkit().join(arch);
    if in_lab.exists() {
        in_lab
    } else {
        std::path::PathBuf::from("/usr/lib/grub").join(arch)
    }
}

fn seven_zip() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("SEZOY_7Z") {
        return p.into();
    }
    if cfg!(windows) {
        std::path::PathBuf::from(r"C:\Program Files\7-Zip\7z.exe")
    } else {
        // Tools_Linux bundle có sẵn `7zz`; nếu không, dùng `7z`/`7zz` trên PATH.
        let bundle = std::path::PathBuf::from("/sezoy/Tools_Linux/7z/7zz");
        if bundle.exists() {
            bundle
        } else {
            std::path::PathBuf::from("7zz")
        }
    }
}

const IMG_MB: u64 = 128;
const PART_LBA: u32 = 2048;

fn main() {
    if let Err(e) = run() {
        eprintln!("ERROR: {e}");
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
    let out = std::process::Command::new(seven_zip())
        .args(["e", "-so", iso, member])
        .output()
        .map_err(|e| format!("7z: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(format!("7z {member}: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(out.stdout)
}

/// Sinh core.img i386-pc. `prefix` là nơi core tìm `grub.cfg`/module lúc chạy
/// (MBR: `(hd0,1)/boot/grub`; GPT: `(hd0,2)/boot/grub` vì ESP là phân vùng 2).
fn build_core(prefix: &str) -> Result<Vec<u8>, String> {
    let out = std::env::temp_dir().join("sezoy-dual-sb-core.img");
    let mods = [
        "biosdisk", "part_msdos", "part_gpt", "fat", "normal", "linux", "echo", "test", "search",
        "configfile",
    ];
    let mut args: Vec<String> = vec![
        "-O".into(),
        "i386-pc".into(),
        "-p".into(),
        prefix.into(),
        "-o".into(),
        out.to_string_lossy().to_string(),
    ];
    args.extend(mods.iter().map(|s| s.to_string()));
    let st = std::process::Command::new(crate::mkimage_tool())
        .args(&args)
        .output()
        .map_err(|e| format!("grub-mkimage: {e}"))?;
    if !st.status.success() {
        return Err(format!("grub-mkimage loi: {}", String::from_utf8_lossy(&st.stderr)));
    }
    std::fs::read(&out).map_err(|e| e.to_string())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    // --sb-off : ảnh cho Secure Boot TẮT. `chainloader` của GRUB2 CÓ verifier
    // shim_lock: khi chain một binary KHÔNG có chữ ký shim (IPXE.EFI trần) mà
    // firmware KHÔNG bật SB, GRUB từ chối (`Access Denied`, đã đo). Phải `insmod
    // shim_lock; shim_lock -d` để tắt verifier đó.
    let sb_off = args.iter().any(|a| a == "--sb-off");
    let gpt = args.iter().any(|a| a == "--gpt");
    // --universal: MỘT ảnh cho cả SB Bật lẫn Tắt (rẽ nhánh lúc chạy theo
    // $shim_lock). Luôn đi qua shim GRUB2; grub.cfg tự chọn shim iPXE hay IPXE.EFI.
    let universal = args.iter().any(|a| a == "--universal");
    let files = build_files(sb_off, universal)?;
    let out = if universal {
        if gpt { img_univ_gpt() } else { img_univ() }
    } else {
        match (gpt, sb_off) {
            (false, false) => img(),
            (false, true) => img_sboff(),
            (true, false) => img_gpt(),
            (true, true) => img_gpt_sboff(),
        }
    };
    let img = if gpt { layout_gpt(&files)? } else { layout_mbr(&files)? };
    write_img(&out, &img)?;
    println!("PASS {} ({} B) {}", out.display(), img.len(), if gpt { "GPT" } else { "MBR" });
    Ok(())
}

fn write_img(path: &std::path::Path, img: &[u8]) -> Result<(), String> {
    let mut f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    f.write_all(img).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())
}

/// Bố cục MBR: core.img ở MBR gap (LBA 1..2047), ESP type 0xEF @2048, DATA.
fn layout_mbr(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let disk_bytes = IMG_MB * 1024 * 1024;
    let esp_start = PART_LBA as u64 * SECTOR;
    let esp_n = esp_len().div_ceil(SECTOR);
    let data_lba = PART_LBA as u64 + esp_n;
    let n_sector = disk_bytes / SECTOR;
    let data_n = n_sector.checked_sub(data_lba).ok_or("anh qua nho")?;

    let mf: Vec<sezoy_creator::mkmedia::MediaFile> = files
        .iter()
        .map(|(p, b)| sezoy_creator::mkmedia::MediaFile::new(format!("/{p}"), b.clone()))
        .collect();
    let fat = sezoy_creator::mkmedia::build_fat16(esp_n * SECTOR, &mf)?;

    let mut img = vec![0u8; disk_bytes as usize];
    img[esp_start as usize..esp_start as usize + fat.len()].copy_from_slice(&fat);

    let mut core2 = build_core("(hd0,1)/boot/grub")?;
    let can = core2.len().div_ceil(SECTOR as usize) * SECTOR as usize;
    core2.resize(can, 0);
    if 512 + core2.len() > esp_start as usize {
        return Err("core.img tran vao ESP".into());
    }
    img[512..512 + core2.len()].copy_from_slice(&core2);

    let boot512 = std::fs::read(grub_module_dir("i386-pc").join("boot.img").to_string_lossy().to_string())
        .map_err(|e| format!("boot.img: {e}"))?;
    img[..440].copy_from_slice(&boot512[..440]);
    img[0x5C..0x60].copy_from_slice(&1u32.to_le_bytes());
    img[0x60..0x64].copy_from_slice(&0u32.to_le_bytes());
    img[0x64] = 0xFF;

    let p = 446;
    img[p] = 0x80;
    img[p + 1..p + 4].copy_from_slice(&[0x01, 0x01, 0x00]);
    img[p + 4] = sezoy_creator::table::mbr_type::ESP; // 0xEF
    img[p + 5..p + 8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    img[p + 8..p + 12].copy_from_slice(&PART_LBA.to_le_bytes());
    img[p + 12..p + 16].copy_from_slice(&(esp_n as u32).to_le_bytes());

    let p2 = 446 + 16;
    img[p2 + 1..p2 + 4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    img[p2 + 4] = sezoy_creator::table::mbr_type::BASIC_DATA;
    img[p2 + 5..p2 + 8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    img[p2 + 8..p2 + 12].copy_from_slice(&(data_lba as u32).to_le_bytes());
    img[p2 + 12..p2 + 16].copy_from_slice(&(data_n as u32).to_le_bytes());

    img[440..444].copy_from_slice(&0x5E201125u32.to_le_bytes());
    img[510] = 0x55;
    img[511] = 0xAA;
    Ok(img)
}

/// Kích thước ESP.
fn esp_len() -> u64 {
    64 * 1024 * 1024
}

/// Kích thước ESP cần cho tập file hiện tại (làm tròn lên 1 MiB, tối thiểu 32 MiB).

/// Dựng danh sách file ESP — dùng chung cho MBR và GPT.
fn build_files(sb_off: bool, universal: bool) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mod_dir = esp_dir().join("boot/grub/x86_64-efi");
    let mut mods = Vec::new();
    walk(&mod_dir, &mod_dir, &mut mods);
    for (rel, b) in mods {
        files.push((format!("boot/grub/x86_64-efi/{rel}"), b));
    }
    let bios_mod = grub_module_dir("i386-pc");
    let mut bm = Vec::new();
    walk(&bios_mod, &bios_mod, &mut bm);
    for (rel, b) in bm {
        files.push((format!("boot/grub/i386-pc/{rel}"), b));
    }
    for (dich, nguon) in [
        ("EFI/BOOT/grubx64.efi", esp_dir().join("EFI/BOOT/grubx64.efi").to_string_lossy().to_string()),
        ("EFI/BOOT/shim_ipxe.efi", esp_dir().join("EFI/BOOT/shim_ipxe.efi").to_string_lossy().to_string()),
        ("EFI/BOOT/IPXE.EFI", esp_dir().join("EFI/BOOT/IPXE.EFI").to_string_lossy().to_string()),
        ("boot/ipxe.lkrn", ipxe_lkrn().to_string_lossy().to_string()),
    ] {
        files.push((dich.to_string(), std::fs::read(&nguon).map_err(|e| format!("{nguon}: {e}"))?));
    }

    // BOOTX64.EFI — firmware nạp tên này.
    //  SB ON : shim Canonical (Microsoft ký). Shim bật verifier shim_lock, nên
    //          chain phải đi qua shim iPXE đã ký (đúng đường OD-111).
    //  SB OFF: KHÔNG dùng shim. GRUB2 phát hiện shim đã nạp và bật verifier nội
    //          bộ, từ chối chain IPXE.EFI trần (`bad shim signature`, đã đo — module
    //          `shim_lock` không có trong bộ GRUB này để tắt). SB tắt thì firmware
    //          không kiểm chữ ký, nên đặt THẲNG `grubx64.efi` làm BOOTX64.EFI:
    //          GRUB chạy trực tiếp, verifier không bật, chain IPXE.EFI trần OK.
    if sb_off && !universal {
        let g = std::fs::read(esp_dir().join("EFI/BOOT/grubx64.efi").to_string_lossy().to_string())
            .map_err(|e| format!("grubx64.efi: {e}"))?;
        files.push(("EFI/BOOT/BOOTX64.EFI".to_string(), g));
    } else {
        // SB-On VÀ universal đều dùng shim: shim nạp grubx64.efi, GRUB rẽ nhánh
        // lúc chạy (universal) hoặc cố định theo plan (dual).
        let s = std::fs::read(esp_dir().join("EFI/BOOT/BOOTX64.EFI").to_string_lossy().to_string())
            .map_err(|e| format!("shim: {e}"))?;
        files.push(("EFI/BOOT/BOOTX64.EFI".to_string(), s));
    }
    // esp.img tách ra FAT (nhánh UEFI chain THẲNG esp.img -> ít tầng).
    let esp_bytes = extract_member(&ipxe_iso().to_string_lossy(), "esp.img")?;
    files.push(("esp.img".to_string(), esp_bytes));

    // Script pha 1. ĐÍCH là `http://child.tekdt.org` (KHÔNG https, KHÔNG phải
    // saas.tekdt.org): iPXE BIOS (undionly.kpxe/ipxe.pxe) KHÔNG có TLS stack
    // (`src/config/general.h` `#undef DOWNLOAD_PROTO_HTTPS` cho PLATFORM_pcbios),
    // nên child token phải xác thực qua HTTP. `child.tekdt.org` là edge HTTP
    // DUY NHẤT, trả `text/plain` + 200 (proxy byte-for-byte sang
    // https://tekdt.org/auth/<token> phía sau). Xem `OD-127`/`OD-154`,
    // `docs/SAAS_CONNECTION_PLAN.md` §10, và module PHP
    // `child.tekdt.org/index.php`. Token/UUID là THAM SỐ, không phải secret.
    {
        let base = std::env::var("SEZOY_CHILD_BASE")
            .unwrap_or_else(|_| "http://child.tekdt.org".to_string());
        let tok = std::env::var("SEZOY_CHILD_TOKEN").unwrap_or_else(|_| "TESTTOKEN".to_string());
        let auth = sezoy_creator::ipxeauth::SaasAuth::new(&base, &tok);
        files.push((
            "autoexec.ipxe".to_string(),
            sezoy_creator::ipxeauth::render_phase1(&auth).into_bytes(),
        ));
    }

    let sb = if sb_off && !universal {
        sezoy_creator::bootplan::SecureBoot::Off
    } else {
        sezoy_creator::bootplan::SecureBoot::On
    };
    let plan = sezoy_creator::bootplan::plan(&sezoy_creator::bootplan::Target::new(
        sezoy_creator::TargetArch::X86_64,
        sezoy_creator::bootplan::Firmware::Uefi,
        sb,
    ))
    .map_err(|e| format!("bootplan: {e}"))?;
    let cfg = if universal {
        sezoy_creator::grubcfg::render_universal(&plan, "/esp.img", "/boot/ipxe.lkrn")?
    } else {
        sezoy_creator::grubcfg::render_dual(&plan, "/esp.img", "/boot/ipxe.lkrn")?
    };
    files.push(("boot/grub/grub.cfg".to_string(), cfg.into_bytes()));
    let entry = sezoy_creator::grubcfg::render_prefix_entry("/boot/grub/grub.cfg");
    files.push(("EFI/ubuntu/grub.cfg".to_string(), entry.into_bytes()));
    Ok(files)
}

/// Bố cục GPT: BIOS Boot @2048 (core.img) + ESP @4096 (type EFI System) + DATA.
fn layout_gpt(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let disk_bytes = IMG_MB * 1024 * 1024;
    let n_sector = disk_bytes / SECTOR;
    let bios_lba = 2048u64;
    let bios_n = 2048u64;
    let esp_lba = bios_lba + bios_n;
    let esp_n = esp_len().div_ceil(SECTOR);
    let data_lba = esp_lba + esp_n;
    let data_n = n_sector
        .checked_sub(data_lba + 34)
        .ok_or("anh qua nho cho GPT")?;

    let mut core = build_core("(hd0,2)/boot/grub")?;
    let can = core.len().div_ceil(SECTOR as usize) * SECTOR as usize;
    core.resize(can, 0);
    if (core.len() as u64) > bios_n * SECTOR {
        return Err("core.img lon hon BIOS Boot".into());
    }
    // Blocklist của core (0x1F4) mặc định `start=2` — đúng cho MBR (core ở LBA 1,
    // phần tiếp ở LBA 2). Trên GPT core ở `bios_lba`, nên phần TIẾP THEO là
    // `bios_lba + 1`. Không patch thì diskboot đọc LBA 2 = bảng GPT ⇒ "GRUB loading..."
    // treo (đã đo trên USB thật).
    let core_sectors = (core.len() / SECTOR as usize) as u16;
    core[0x1F4..0x1F8].copy_from_slice(&((bios_lba + 1) as u32).to_le_bytes());
    core[0x1F8..0x1FC].copy_from_slice(&0u32.to_le_bytes());
    core[0x1FC..0x1FE].copy_from_slice(&core_sectors.to_le_bytes());

    let mf: Vec<sezoy_creator::mkmedia::MediaFile> = files
        .iter()
        .map(|(p, b)| sezoy_creator::mkmedia::MediaFile::new(format!("/{p}"), b.clone()))
        .collect();
    let fat = sezoy_creator::mkmedia::build_fat16(esp_n * SECTOR, &mf)?;

    let mut img = vec![0u8; disk_bytes as usize];
    let bo = (bios_lba * SECTOR) as usize;
    img[bo..bo + core.len()].copy_from_slice(&core);
    let eo = (esp_lba * SECTOR) as usize;
    img[eo..eo + fat.len()].copy_from_slice(&fat);

    use sezoy_creator::table::gpt;
    let mut table = vec![0u8; 128 * 128];
    gpt::build_entry_into(&mut table, 0, gpt::BIOS_BOOT_TYPE, [0x11; 16],
        bios_lba, bios_lba + bios_n - 1, "SEZOY_GRUB");
    gpt::build_entry_into(&mut table, 1, gpt::ESP_TYPE, [0x22; 16],
        esp_lba, esp_lba + esp_n - 1, "SEZOY_BOOT");
    gpt::build_entry_into(&mut table, 2, gpt::BASIC_DATA_TYPE, [0x33; 16],
        data_lba, data_lba + data_n - 1, "SEZOY_DATA");

    let start = 34u64;
    let end = n_sector - 34;
    let mut hdr = gpt::build_header(1, n_sector - 1, 2, 128, start, end);
    gpt::set_crc_header(&mut hdr, &table);
    img[512..1024].copy_from_slice(&hdr);
    img[1024..1024 + table.len()].copy_from_slice(&table);
    let mut hdr2 = gpt::build_header(n_sector - 1, 1, n_sector - 33, 128, start, end);
    gpt::set_crc_header(&mut hdr2, &table);
    let bh = ((n_sector - 1) * SECTOR) as usize;
    img[bh..bh + 512].copy_from_slice(&hdr2);
    let bt = ((n_sector - 33) * SECTOR) as usize;
    img[bt..bt + table.len()].copy_from_slice(&table);

    // Protective MBR, boot.img trỏ core.img ở BIOS Boot.
    let ps = 446;
    img[ps + 1..ps + 4].copy_from_slice(&[0x00, 0x02, 0x00]);
    img[ps + 4] = 0xEE;
    img[ps + 5..ps + 8].copy_from_slice(&[0xFF; 3]);
    img[ps + 8..ps + 12].copy_from_slice(&1u32.to_le_bytes());
    img[ps + 12..ps + 16].copy_from_slice(&((n_sector - 1).min(0xFFFFFFFF) as u32).to_le_bytes());
    let boot512 = std::fs::read(grub_module_dir("i386-pc").join("boot.img").to_string_lossy().to_string())
        .map_err(|e| format!("boot.img: {e}"))?;
    img[..440].copy_from_slice(&boot512[..440]);
    img[0x5C..0x60].copy_from_slice(&(bios_lba as u32).to_le_bytes());
    img[0x60..0x64].copy_from_slice(&0u32.to_le_bytes());
    img[0x64] = 0xFF;
    img[510] = 0x55;
    img[511] = 0xAA;
    Ok(img)
}
