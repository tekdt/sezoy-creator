//! `legacy-sidecar-chain` — đo **chuỗi BIOS sidecar** bằng QEMU, không cần
//! Windows guest.
//!
//! ## Đo cái gì
//!
//! `OD-176` dựng một file boot sector 512 B + `core.img` trên volume thường:
//! `bootmgr` chainload boot sector → `boot.S` nạp sector đầu `core.img` theo
//! **LBA tuyệt đối** → `diskboot.S` nạp phần còn lại theo **blocklist**.
//! Hai chỗ dễ sai là (a) `kernel_sector` trong boot sector, (b) `segment` của
//! mục blocklist đầu (`0x820`, không phải `0x840`).
//!
//! Bài này dựng **đúng** media của sản phẩm (`mkmedia::build_fat16` +
//! `wrap_in_mbr`, cùng hàm `MediaLayout::pack`), đặt `core.img` thành file
//! thật, vá blocklist theo LBA thật của cluster, rồi để QEMU boot ảnh đó.
//! Nếu chuỗi đúng, GRUB in marker ra **serial** (đọc được, không cần ảnh).
//!
//! ## An toàn
//!
//! Chỉ ghi file `.img` trong `D:\sezoy-lab`. Không đụng thiết bị thật.
//!
//! Chạy: `cargo run --release --example legacy-sidecar-chain -- <grubkit> <out.img>`

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const QEMU: &str = r"C:\Program Files\qemu\qemu-system-i386.exe";
// Ảnh mẫu là volume FAT đặt tại LBA 0 (xem chú thích ở phần dựng ảnh).

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("dung: legacy-sidecar-chain <grubkit-dir> <out.img> [--no-boot]");
        std::process::exit(2);
    }
    let grubkit = PathBuf::from(&args[1]);
    let out = PathBuf::from(&args[2]);
    let run_qemu = !args.iter().any(|a| a == "--no-boot");

    // --- 1. core.img + 440 byte boot code, đúng đường sản phẩm ---
    // `sinh_legacy(Mbr)` sinh core với `prefix = (hd0,1)/boot/grub` (media
    // thật: FAT lên phân vùng 1). Ảnh mẫu này wrap FAT thẳng lên đĩa nên cần
    // prefix `(hd0)/boot/grub`; sinh bằng cùng `Toolkit::generate` để vẫn đi
    // đúng cổng module của sản phẩm.
    let tk = sezoy_creator::mkimage::Toolkit::new(&grubkit);
    let core = tk
        .generate(
            sezoy_creator::bootplan::GrubFlavor::I386Pc,
            "(hd0)/boot/grub",
        )
        .unwrap_or_else(|e| {
            eprintln!("sinh core.img: {e}");
            std::process::exit(1);
        });
    let boot440 = tk.boot_img_440().unwrap_or_else(|e| {
        eprintln!("boot.img: {e}");
        std::process::exit(1);
    });
    println!("core.img   {} B, boot.img 440 B", core.len());

    // --- 2. cây media: core.img + grub.cfg in marker ra serial ---
    //
    // `sinh_legacy(Mbr)` sinh core với `prefix = (hd0,1)/boot/grub`. Ảnh mẫu
    // này **wrap FAT16 trực tiếp lên đĩa** (không có bảng phân vùng) để chỉ đo
    // chuỗi `boot.img -> core.img` như trong guest; vì vậy phải dựng lại core
    // với prefix `(hd0)/boot/grub`. Bài này sinh core **hai lần** để không lệ
    // thuộc vào hằng prefix của sản phẩm.
    let cfg = b"set timeout=0\n\
serial --unit=0 --speed=115200\n\
terminal_input console serial\n\
terminal_output console serial\n\
echo SEZOY-LEGACY-CORE-OK\n\
sleep 30\n"
        .to_vec();
    let _ = cfg;
    let files = vec![
        sezoy_creator::mkmedia::MediaFile::new("/sezoy_grub_core.img", core.clone()),
        sezoy_creator::mkmedia::MediaFile::new("/boot/grub/grub.cfg", cfg.clone()),
    ];
    // Đĩa mẫu này **chính là volume FAT16** (như VBR thật của phân vùng): đặt
    // FAT ở LBA 0, KHÔNG có MBR/bảng phân vùng ở trước — nếu wrap MBR thì
    // `biosdisk` sẽ thấy FAT ở LBA 2048 và `(hd0)` không còn là filesystem.
    let mut image = sezoy_creator::mkmedia::build_fat16(64 * 1024 * 1024, &files).expect("fat16");
    println!("anh FAT (volume) {} B", image.len());

    // --- 3. LBA thật của core.img trong ảnh (đọc bảng FAT, khớp tên 8.3) ---
    let lba_core = find_file_lba(&image, 0).unwrap_or_else(|| {
        eprintln!("khong thay core.img trong root dir");
        std::process::exit(1);
    });
    println!("core.img o LBA {lba_core}");

    // --- 4. vá blocklist + dựng boot sector (đúng hàm sản phẩm) ---
    let sectors = core.len().div_ceil(512) as u64;
    let mut lba_vec: Vec<u64> = (0..sectors).map(|i| lba_core + i).collect();
    let first = lba_vec.remove(0);
    let manh = sezoy_creator::legacy::gop_manh(&lba_vec).expect("gop manh");
    let mut core2 = core.clone();
    sezoy_creator::legacy::patch_blocklist_nhieu_manh(&mut core2, &manh).expect("patch");
    sezoy_creator::legacy::kiem_blocklist(&core2, &manh).expect("kiem");
    let seg_dau = u16::from_le_bytes([core2[512 - 12 + 10], core2[512 - 12 + 11]]);
    println!("blocklist  {} manh, seg muc dau = 0x{seg_dau:04X}", manh.len());

    let off = (first * 512) as usize;
    image[off..off + core2.len()].copy_from_slice(&core2);
    // Boot sector thật là **FILE** `\sezoy_legacy.bin`; VBR của volume giữ
    // nguyên BPB. Ở đây ta boot thẳng từ LBA 0 nên chép 440 byte code vào
    // VBR rồi **đặt lại BPB + 0x55AA** — đúng cách `grub-install` làm.
    let bs = sezoy_creator::legacy::bootsector_cho_core_file(&boot440, first).expect("bootsector");
    let mut vbr = bs.clone();
    vbr[3..90].copy_from_slice(&image[3..90]);
    image[0..512].copy_from_slice(&vbr);
    println!("boot sector kernel_sector = {first} (BPB giu nguyen trong VBR)");

    let mut f = std::fs::File::create(&out).expect("tao anh");
    f.write_all(&image).expect("ghi anh");
    println!("ghi {} ({} B)", out.display(), image.len());

    if !run_qemu {
        return;
    }
    // --- 5. QEMU: đọc serial, chứng minh core.img chạy ---
    let log = out.with_extension("serial.log");
    let _ = std::fs::remove_file(&log);
    println!("QEMU boot (serial -> {}) ...", log.display());
    let mut child = Command::new(QEMU)
        .args(["-drive", &format!("file={},format=raw,if=ide", out.display())])
        .args(["-display", "none", "-serial", &format!("file:{}", log.display())])
        .args(["-no-reboot"])
        .spawn()
        .expect("chay qemu");
    // Chờ marker xuất hiện hoặc quá 60 s.
    let bat_dau = std::time::Instant::now();
    let mut ok = false;
    while bat_dau.elapsed().as_secs() < 60 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if let Ok(d) = std::fs::read(&log) {
            if d.windows(19).any(|w| w == b"SEZOY-LEGACY-CORE-OK") {
                ok = true;
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let tail: String = text.chars().rev().take(600).collect::<String>().chars().rev().collect();
    println!("--- serial (cuoi) ---\n{tail}\n---");
    if ok {
        println!("PASS legacy-sidecar-chain: core.img chay, marker ra serial");
    } else {
        eprintln!("FAIL legacy-sidecar-chain: khong thay marker trong serial");
        std::process::exit(1);
    }
}

/// LBA tuyệt đối của cluster đầu `sezoy_grub_core.img` trong FAT16 đặt tại
/// sector `base_lba` của ảnh. Tên 8.3 do `sfn()` sinh có thể bị cắt
/// (`SEZOY_GRUB_CORE.IMG` → `SEZOY_GR`) và kèm entry LFN, nên so theo
/// **tiền tố** thay vì tên đầy đủ.
fn find_file_lba(img: &[u8], base_lba: u64) -> Option<u64> {
    let b = &img[base_lba as usize * 512..];
    let spc = b[13] as u32;
    let res = u16::from_le_bytes([b[14], b[15]]) as u32;
    let nfat = b[16] as u32;
    let root = u16::from_le_bytes([b[17], b[18]]) as u32;
    let spf = u16::from_le_bytes([b[22], b[23]]) as u32;
    let root_off = (res as u64 + nfat as u64 * spf as u64) * 512;
    let data_lba = base_lba + res as u64 + nfat as u64 * spf as u64 + root as u64;
    for i in 0..(root as usize * 512 / 32) {
        let e = &b[root_off as usize + i * 32..root_off as usize + i * 32 + 32];
        if e[0] == 0 {
            break;
        }
        if e[11] & 0x08 != 0 {
            continue; // volume label
        }
        let n: String = e[0..11].iter().map(|&c| c as char).collect();
        if n.starts_with("SEZOY_GR") {
            let cl = u16::from_le_bytes([e[26], e[27]]) as u64;
            return Some(data_lba + (cl - 2) * spc as u64);
        }
    }
    None
}