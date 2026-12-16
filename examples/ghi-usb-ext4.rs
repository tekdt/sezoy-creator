//! `ghi-usb-ext4` — ghi USB that voi DATA = ext4 (do that, khong tuyen bo suong).
use std::io::{Seek, SeekFrom, Write};

const SECTOR: u64 = 512;
/// Phan vung boot: **64 MB** — con so da chot o `OD-133`
/// (`ghidja::PHAN_VUNG_BOOT_BYTES`). Noi dung that do duoc: 865 file / 19.0 MB
/// ⇒ 64 MB du 3 lan. Ban dau toi dung 512 MB — sai, thua 8 lan (owner phat hien).
const ESP_BYTES: u64 = sezoy_creator::ghidja::PHAN_VUNG_BOOT_BYTES;

fn main() {
    if let Err(e) = run() { eprintln!("ERROR: {e}"); std::process::exit(1); }
}

fn run() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let so: u32 = a.iter().position(|x| x == "--disk").and_then(|i| a.get(i+1))
        .and_then(|s| s.parse().ok()).ok_or("--disk <N>")?;
    // Raw string can HAI dau gach nguoc cho moi `\` that trong duong dan.
    let path = format!(r"\\.\PhysicalDrive{so}");

    // Don + ghi bang phan vung MBR 2 phan vung.
    // ⚠️ KHONG dung `seek(End(0))` tren thiet bi vat ly: Windows tra
    // `Incorrect function (os error 1)`. Doc dung luong qua `Get-Disk` cua
    // he dieu hanh (hoac `IOCTL_DISK_GET_LENGTH_INFO`).
    let total: u64 = {
        let ps = format!("(Get-Disk -Number {so}).Size");
        let o = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .output()
            .map_err(|e| format!("powershell: {e}"))?;
        String::from_utf8_lossy(&o.stdout)
            .trim()
            .parse()
            .map_err(|_| "khong doc duoc dung luong dia".to_string())?
    };
    // Khoa + dismount volume TRUOC (neu khong Windows giu handle => os error 5).
    let lock = sezoy_creator::volumelock::volumes_on_disk(so)
        .map_err(|e| format!("liet ke volume: {e}"))?;
    let mut keep = Vec::new();
    for v in &lock {
        match sezoy_creator::volumelock::lock_and_dismount(v) {
            Ok(h) => { println!("   khoa+dismount {v}"); keep.push(h); }
            Err(e) => println!("   bo qua {v}: {e}"),
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(500));

    let file = std::fs::OpenOptions::new().read(true).write(true).open(&path)
        .map_err(|e| format!("mo {path}: {e}"))?;
    // ⚠️ Boc bang NEM SECTOR: thiet bi vat ly doi moi WriteFile can 512 va dai
    // boi so 512, neu khong => `os error 87`. Module `devicebuf` lo viec nay.
    let ss = sezoy_creator::sector::SectorSize::S512;
    let mut f = sezoy_creator::devicebuf::ThietBiDem::moi(file, total, ss);
    let n_sector = total / SECTOR;
    println!("disk {so}: {:.2} GB = {n_sector} sector", total as f64 / 1e9);

    let esp_lba = 2048u64;
    let esp_n = ESP_BYTES / SECTOR;
    let d_lba = esp_lba + esp_n;
    let d_n = n_sector - d_lba;
    println!("#1 ESP  LBA {esp_lba}..{}", esp_lba + esp_n - 1);
    println!("#2 DATA LBA {d_lba}..{} ({:.2} GB)", d_lba + d_n - 1, (d_n * SECTOR) as f64 / 1e9);

    // MBR
    let mut mbr = vec![0u8; 512];
    let p = 446;
    mbr[p] = 0x80; mbr[p+4] = 0xEF;
    mbr[p+8..p+12].copy_from_slice(&(esp_lba as u32).to_le_bytes());
    mbr[p+12..p+16].copy_from_slice(&(esp_n as u32).to_le_bytes());
    let p2 = 446 + 16;
    mbr[p2+4] = 0x83; // Linux
    mbr[p2+8..p2+12].copy_from_slice(&(d_lba as u32).to_le_bytes());
    mbr[p2+12..p2+16].copy_from_slice(&(d_n as u32).to_le_bytes());
    mbr[510] = 0x55; mbr[511] = 0xAA;
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    f.write_all(&mbr).map_err(|e| e.to_string())?;
    println!("MBR: #1 type 0xEF, #2 type 0x83 (Linux)");

    // ESP: FAT16 THAT qua `fatfs` — KHONG chi ghi boot sector.
    //
    // ⚠️ Ban dau toi chi ghi 512 byte boot sector FAT16 (khong bang FAT, khong
    // thu muc goc). Windows thay boot sector hop le ⇒ mount ⇒ doc bang FAT
    // rac ⇒ hien TEN FILE RAC va kich thuoc hang GB, nhan = ky tu Unicode
    // khong phan giai (o vuong). Owner phat hien dung nghich ly nay.
    //
    // ⇒ Phai dinh dang FAT16 THAT, dung cung duong da chay cho USB chinh.
    sezoy_creator::datafs::format(
        &mut f, esp_lba * SECTOR, ESP_BYTES,
        sezoy_creator::datafs::DataFs::Fat32, "SEZOY_BOOT")
        .map_err(|e| format!("ESP FAT: {e}"))?;
    println!("ESP: FAT32 that (bang FAT + thu muc goc)");
    // DATA: ext4
    println!("\n## Dinh dang ext4...");
    let bc = sezoy_creator::ext4fs::format(
        &mut f, d_lba * SECTOR, d_n * SECTOR, "SEZOY_DATA", [0x53; 16], 0)
        .map_err(|e| format!("ext4: {e}"))?;
    println!("   block_size={} blocks={} groups={} inodes={}",
        bc.block_size, bc.blocks_count, bc.groups, bc.inodes_count);
    println!("   blocks_per_group={} inode_table={} block",
        bc.blocks_per_group, bc.inode_table_blocks);
    f.flush().map_err(|e| e.to_string())?;
    drop(keep);
    drop(f);

    // ⚠️ **ESP KHONG DUOC CO KY TU O** (owner). Windows tu gan ky tu cho MOI
    // phan vung FAT hop le khi handle dong ⇒ ESP (64 MB) bi gan `E:`.
    // Phai GO ngay; chi DATA moi duoc co ky tu.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let vols = sezoy_creator::volumelock::volumes_on_disk(so).unwrap_or_default();
    println!("\n## Go ky tu ESP, giu DATA ({} volume)", vols.len());
    for v in &vols { println!("   [vol] {v}"); }
    for v in &vols {
        // Volume nao CO ky tu ⇒ kiem xem la DATA hay ESP.
        if let Some(kt) = sezoy_creator::drivemount::drive_letter_of(v) {
            println!("   {v} currently has {kt}:");
            // ESP la phan vung DAU; go het ky tu cua no.
            // Cach phan biet: doc kich thuoc — ESP 64 MB, DATA > 1 GB.
            let is_esp = volume_small_hon(v, 128 * 1024 * 1024);
            if is_esp {
                match sezoy_creator::drivemount::remove_drive_letter(v) {
                    Ok(n) => println!("   -> GO {kt}: (ESP, {n} diem gan)"),
                    Err(e) => println!("   -> go that bai: {e}"),
                }
            } else {
                println!("   -> giu (DATA)");
            }
        }
    }
    Ok(())
}



/// Volume co dung luong **nho hon** `nguong` byte khong?
///
/// Dung `Get-Volume` cua he dieu hanh — khong doan tu thu tu.
fn volume_small_hon(volume: &str, nguong: u64) -> bool {
    let ps = format!(
        "(Get-Volume -Path '{volume}' -ErrorAction SilentlyContinue).Size"
    );
    let o = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output();
    match o {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .trim()
            .parse::<u64>()
            .map(|s| s < nguong)
            .unwrap_or(false),
        Err(_) => false,
    }
}

