//! `sb-probe-img` — ảnh **MBR + ESP** tối giản để ĐO Secure Boot bằng QEMU/OVMF.
//!
//! Chỉ để trả lời: firmware UEFI (Secure Boot bật) có nạp `BOOTX64.EFI` (shim
//! Canonical đã ký) → `grubx64.efi` → `grub.cfg` không, và tại `grub.cfg` thì
//! `$grub_platform` / `$shim_lock` bằng gì. `grub.cfg` in marker rồi `sleep` để
//! đọc serial.
//!
//! Không có `linux`/`loopback`/`.iso` — cô lập phép đo.

use std::io::Write;

const IMG: &str = r"D:\sezoy-lab\n1n2\sb-probe.img";
const ESP_BYTES: u64 = 64 * 1024 * 1024;
const PART_LBA: u32 = 2048;
const ESP: &str = r"D:\sezoy-lab\saasboot\esp";
const TOOLKIT: &str = r"D:\sezoy-lab\official\grubwin\grub-2.16-for-windows";

fn main() {
    if let Err(e) = run() {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn walk(d: &std::path::Path, g: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
    let Ok(rd) = std::fs::read_dir(d) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, g, out);
        } else if let Ok(b) = std::fs::read(&p) {
            if let Ok(rel) = p.strip_prefix(g) {
                out.push((rel.to_string_lossy().replace('\\', "/"), b));
            }
        }
    }
}

fn run() -> Result<(), String> {
    let mut files = Vec::new();

    // Module GRUB2 x86_64-efi (grubx64.efi cần cho normal/search/...).
    let md = format!(r"{ESP}\boot\grub\x86_64-efi");
    let mut m = Vec::new();
    walk(std::path::Path::new(&md), std::path::Path::new(&md), &mut m);
    for (r, b) in m {
        files.push((format!("boot/grub/x86_64-efi/{r}"), b));
    }

    // Chuỗi shim đã ký. BOOTX64.EFI = shim Canonical; nạp grubx64.efi cạnh nó.
    for (d, s) in [
        ("EFI/BOOT/BOOTX64.EFI", format!(r"{ESP}\EFI\BOOT\BOOTX64.EFI")),
        ("EFI/BOOT/grubx64.efi", format!(r"{ESP}\EFI\BOOT\grubx64.efi")),
    ] {
        files.push((d.to_string(), std::fs::read(&s).map_err(|e| format!("{s}: {e}"))?));
    }

    // grub.cfg: in marker rồi sleep. Không insmod gì ngoài echo/sleep.
    let cfg = "\
insmod echo
insmod sleep
echo \"SEZOY_MARK platform=$grub_platform cpu=$grub_cpu shim_lock=$shim_lock\"
sleep 30
";
    files.push(("boot/grub/grub.cfg".to_string(), cfg.as_bytes().to_vec()));
    // $prefix của grubx64.efi Canonical = /EFI/ubuntu.
    let entry = format!(
        "search --no-floppy --set=root --file /boot/grub/grub.cfg\n\
         set prefix=($root)/boot/grub\n\
         if ! source ($root)/boot/grub/grub.cfg; then echo \"SEZOY_FAIL source\"; fi\n"
    );
    files.push(("EFI/ubuntu/grub.cfg".to_string(), entry.into_bytes()));

    // FAT16 ESP.
    let mf: Vec<sezoy_creator::mkmedia::MediaFile> = files
        .iter()
        .map(|(p, b)| sezoy_creator::mkmedia::MediaFile::new(format!("/{p}"), b.clone()))
        .collect();
    let fat = sezoy_creator::mkmedia::build_fat16(ESP_BYTES, &mf)?;

    // MBR + 1 phân vùng FAT16 LBA @2048 (active).
    let mut img = vec![0u8; PART_LBA as usize * 512 + fat.len()];
    img[PART_LBA as usize * 512..].copy_from_slice(&fat);
    let p = 446;
    img[p] = 0x80;
    img[p + 1..p + 4].copy_from_slice(&[0x01, 0x01, 0x00]);
    img[p + 4] = 0x0E;
    img[p + 5..p + 8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    img[p + 8..p + 12].copy_from_slice(&PART_LBA.to_le_bytes());
    img[p + 12..p + 16].copy_from_slice(&((fat.len() / 512) as u32).to_le_bytes());
    img[440..444].copy_from_slice(&0x5E201125u32.to_le_bytes());
    img[510] = 0x55;
    img[511] = 0xAA;

    let _ = TOOLKIT;
    let mut f = std::fs::File::create(IMG).map_err(|e| e.to_string())?;
    f.write_all(&img).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    println!("PASS {IMG} {} B ({} file)", img.len(), files.len());
    Ok(())
}