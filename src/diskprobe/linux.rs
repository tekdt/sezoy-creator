//! Enumerator đĩa **Linux** (chỉ đọc) — nguồn thật cho [`super::OsSource`].
//!
//! Không shell-out (`lsblk`/`df`/`parted`), không parse text bản địa hoá: đọc
//! thẳng `sysfs` + `/proc/mounts`, và **1024 byte đầu** của thiết bị để phân
//! biệt GPT/MBR. Mọi thao tác chỉ đọc; mở `/dev/<disk>` cần quyền (Creator chạy
//! Admin/sudo theo `D4`).
//!
//! Tương ứng bên Windows (`sezoy-win/.../drive.rs`) — ở đây `sysfs` là nguồn
//! tương đương cho: dung lượng (`size` × 512), tháo rời (`removable`), bảng
//! phân vùng (`<disk>N/{start,size}`), định danh (`wwid`/`serial`).
//!
//! `free_in_largest` để `0` (bảo thủ) — hậu quả chỉ là **chặt hơn**. Nhưng
//! `volumes` (`OD-171`) đọc chỗ trống THẬT bằng `statvfs` vì đó là đường dữ
//! liệu của `Sidecar`; thiếu nó thì ghi ké không bao giờ chạy được trên Linux.

use std::fs;
use std::io::Read;

use super::{RawDisk, RawPartition, RawTable, RawVolume};

/// Tiền tố thiết bị **ảo** không phải đích format.
const VIRTUAL_PREFIXES: &[&str] = &["loop", "ram", "zram", "dm-", "md", "sr", "nbd", "fd"];

/// `(đĩa, offset byte)` của volume chứa một điểm gắn.
///
/// Cùng vai trò với `win::volume_location`: tầng gọi cần biết phân vùng nằm ở
/// đâu trên đĩa để tính LBA tuyệt đối cho blocklist (`OD-176`).
///
/// Linux: `stat(2)` trên điểm gắn → `st_dev` → `/sys/dev/block/<maj>:<min>` →
/// resolve symlink ra `<đĩa>/<phân vùng>` → đọc `start` (đơn vị 512 byte) của
/// phân vùng và `size` của đĩa. Thuần đọc `sysfs`, không shell-out.
pub fn volume_location(mount: &str) -> Option<(u32, u64)> {
    let st = std::fs::metadata(mount).ok()?;
    let dev = std::os::unix::fs::MetadataExt::dev(&st);
    let major = (dev >> 8) & 0xfff;
    let minor = dev & 0xff;
    let link = format!("/sys/dev/block/{major}:{minor}");
    let real = fs::canonicalize(&link).ok()?;
    // .../<đĩa>/<phân vùng>  — phân vùng luôn là một mục con của đĩa.
    let part = real.file_name()?.to_string_lossy().into_owned();
    let disk_dir = real.parent()?;
    let disk = disk_dir.file_name()?.to_string_lossy().into_owned();
    let start = read_num(&format!("/sys/block/{disk}/{part}/start"))?;
    let disk_index = disk_index_of(&disk)?;
    Some((disk_index, start * 512))
}

/// Số hiệu "đĩa" ổn định để ghép với `\.\PhysicalDriveN`/`/dev/sdX`.
///
/// Linux không có số đĩa như Windows; dùng `dev_t` của đĩa (major/minor) làm
/// khoá. Nhánh Legacy sidecar không dùng số này để ghi (nó ghi qua điểm gắn),
/// nên chỉ cần **nhất quán trong một lần chạy** — không cần ổn định qua reboot.
fn disk_index_of(disk: &str) -> Option<u32> {
    let text = fs::read_to_string(format!("/sys/block/{disk}/dev")).ok()?;
    let (maj, min) = text.trim().split_once(':')?;
    let maj: u32 = maj.parse().ok()?;
    let min: u32 = min.parse().ok()?;
    Some((maj << 12) | (min & 0xfff))
}

/// Vị trí **các cluster** của một file — Linux dùng `FIEMAP`.
///
/// Chưa nối: nhánh Legacy sidecar hiện chỉ cần trên Windows (Creator chạy trên
/// Windows full, `OD-174`). Trả `None` tường minh thay vì đoán — caller dừng.
pub fn file_clusters(_path: &std::path::Path) -> Option<Vec<u64>> {
    None
}

/// Liệt kê mọi đĩa vật lý từ `/sys/block`. Chỉ đọc.
pub fn enumerate() -> Result<Vec<RawDisk>, String> {
    let systems = system_disk_names();
    let mut out = Vec::new();
    let dir = fs::read_dir("/sys/block").map_err(|e| format!("reading /sys/block failed: {e}"))?;
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_virtual(&name) {
            continue;
        }
        let base = format!("/sys/block/{name}");
        // `/sys/block/<d>/size` luôn tính theo đơn vị 512 byte.
        let size = read_num(&format!("{base}/size"))
            .unwrap_or(0)
            .saturating_mul(512);
        let removable = read_trim(&format!("{base}/removable")).as_deref() == Some("1");
        let sector_size = read_num(&format!("{base}/queue/logical_block_size")).unwrap_or(0);
        let (table, table_id, partitions) = read_layout(&name);
        let serial = read_first(&[
            format!("{base}/device/wwid"),
            format!("{base}/device/serial"),
            format!("{base}/serial"),
        ]);
        // `CH-1255`: hang san xuat + model de GUI hien ten chinh (hang + dung
        // luong). File rong ⇒ None, khong dua chuoi rong vao ten.
        let vendor = read_trim(&format!("{base}/device/vendor")).filter(|s| !s.is_empty());
        let model = read_trim(&format!("{base}/device/model")).filter(|s| !s.is_empty());
        out.push(RawDisk {
            path: format!("/dev/{name}"),
            system: systems.iter().any(|s| s == &name),
            size,
            removable,
            table,
            partitions: partitions.clone(),
            free_in_largest: 0,
            table_id,
            serial,
            vendor,
            model,
            // `OD-171`: volume đã gắn — đường dữ liệu cho `Sidecar`.
            volumes: mounted_volumes(&name, &partitions),
            name,
            sector_size,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Mọi volume **đã gắn** của đĩa `name`, kèm chỗ trống đọc bằng `statvfs`.
///
/// `Sidecar` ghi qua **điểm gắn**, nên chỉ volume có mặt trong `/proc/mounts`
/// mới dùng được — phân vùng chưa gắn bị bỏ (không đoán đường dẫn).
fn mounted_volumes(disk: &str, parts: &[RawPartition]) -> Vec<RawVolume> {
    let Ok(mounts) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let (Some(source), Some(mount)) = (fields.next(), fields.next()) else {
            continue;
        };
        // Chỉ nhận thiết bị thuộc đúng đĩa này (`/dev/sda1`, `/dev/nvme0n1p1`).
        if parent_disk(source).as_deref() != Some(disk) {
            continue;
        }
        let idx = partition_index(disk, source);
        let offset = idx
            .and_then(|i| parts.iter().find(|p| p.index == i))
            .map(|p| p.offset)
            .unwrap_or(0);
        let Some(free) = statvfs_free(mount) else {
            continue;
        };
        out.push(RawVolume {
            mount: mount.to_string(),
            offset,
            free_bytes: free,
            label: String::new(),
        });
    }
    out
}

/// `(/dev/sda2, sda)` → `Some(1)`; `(/dev/nvme0n1p1, nvme0n1)` → `Some(0)`.
fn partition_index(disk: &str, source: &str) -> Option<u32> {
    let rest = source.strip_prefix("/dev/")?.strip_prefix(disk)?;
    // `sda2` → "2"; `nvme0n1p1` → "p1" (bỏ 'p').
    let digits = rest.strip_prefix('p').unwrap_or(rest);
    digits.parse::<u32>().ok().map(|n| n.saturating_sub(1))
}

/// `f_bavail × f_frsize` qua `statvfs(3)` (libc có sẵn, không thêm dependency).
fn statvfs_free(mount: &str) -> Option<u64> {
    let c = std::ffi::CString::new(mount).ok()?;
    // SAFETY: `statvfs` ghi vào struct của ta; con trỏ hợp lệ và chuỗi NUL-kết.
    unsafe {
        let mut st: libc::statvfs = core::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return None;
        }
        Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
    }
}

/// Thiết bị ảo (loop/ram/dm/md/sr/nbd/...) — không phải đích ghi.
fn is_virtual(name: &str) -> bool {
    VIRTUAL_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Phân loại một type GUID GPT (16 byte trên đĩa, LE) (`CH-1301`).
fn kind_of_gpt_bytes(type_guid: &[u8]) -> crate::assess::PartKind {
    use crate::assess::PartKind;
    if type_guid.iter().all(|b| *b == 0) {
        return PartKind::Unknown;
    }
    match format_guid_le(type_guid).as_str() {
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => PartKind::Esp,
        "21686148-6449-6E6F-744E-656564454649" => PartKind::BiosBoot,
        "E3C9E316-0B5C-4DB8-817D-F92DFDFA7683" => PartKind::Msr,
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => PartKind::BasicData,
        _ => PartKind::Other,
    }
}

/// Đọc bảng phân vùng: GPT/MBR từ đầu đĩa, phân vùng từ `sysfs` (`CH-1301`:
/// kèm kind/active theo type thật, không theo thứ tự).
fn read_layout(name: &str) -> (RawTable, Option<String>, Vec<RawPartition>) {
    let mut partitions = read_partitions(name);
    let mut table = RawTable::None;
    let mut table_id = None;
    if let Some(bytes) = read_head(name, 1024) {
        if bytes.len() >= 520 && &bytes[512..520] == b"EFI PART" {
            let entries = read_u32_le(&bytes, 592).unwrap_or(128);
            table = RawTable::Gpt { entries };
            // Disk GUID ở offset 512+56 (little-endian theo trường GUID).
            if bytes.len() >= 584 {
                table_id = Some(format_guid_le(&bytes[568..584]));
            }
            // Entries ở LBA `entries_lba` (u64 @512+72), mỗi entry `entry_size`
            // byte (@512+84). Đọc 33 sector đầu (đủ 128×128 mặc định).
            let entries_lba = read_u64_le(&bytes, 584).unwrap_or(2) as usize;
            let entry_size = read_u32_le(&bytes, 596).unwrap_or(128) as usize;
            if entry_size >= 16 {
                if let Some(all) = read_head(name, (entries_lba + 32) * 512) {
                    for p in partitions.iter_mut() {
                        let off = entries_lba * 512 + p.index as usize * entry_size;
                        if let Some(t) = all.get(off..off + 16) {
                            p.kind = kind_of_gpt_bytes(t);
                        }
                    }
                }
            }
        } else if bytes.len() >= 512 && bytes[510] == 0x55 && bytes[511] == 0xAA {
            table = RawTable::Mbr;
            if let Some(sig) = read_u32_le(&bytes, 440) {
                table_id = Some(format!("{sig:08X}"));
            }
            // 4 entry MBR @446: boot flag + type byte (`CH-1301`).
            for p in partitions.iter_mut().filter(|p| p.index < 4) {
                let off = 446 + p.index as usize * 16;
                if off + 5 <= bytes.len() {
                    // sysfs index là số phân vùng kernel - 1; slot MBR khớp với
                    // đúng thứ tự đó trên đĩa một bảng MBR thông thường.
                    let boot = bytes[off];
                    let ty = bytes[off + 4];
                    p.active = boot != 0;
                    p.kind = match ty {
                        0xEF => crate::assess::PartKind::Esp,
                        0x00 => crate::assess::PartKind::Unknown,
                        0x07 | 0x0B | 0x0C | 0x0E => crate::assess::PartKind::BasicData,
                        _ => crate::assess::PartKind::Other,
                    };
                }
            }
        }
    }
    (table, table_id, partitions)
}

/// Đọc `u64` little-endian tại `offset`; `None` khi thiếu byte.
fn read_u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes(slice.try_into().ok()?))
}

/// Phân vùng của một đĩa, đọc `/sys/block/<d>/<d>N/{start,size}`.
fn read_partitions(name: &str) -> Vec<RawPartition> {
    let base = format!("/sys/block/{name}");
    let mut parts = Vec::new();
    let Ok(entries) = fs::read_dir(&base) else {
        return parts;
    };
    for entry in entries.flatten() {
        let pname = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = pname.strip_prefix(name) else {
            continue;
        };
        // `sda1` → "1"; `nvme0n1p1` → "p1" → "1".
        let digits = rest.strip_prefix('p').unwrap_or(rest);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(index) = digits.parse::<u32>() else {
            continue;
        };
        let pbase = format!("{base}/{pname}");
        let start = read_num(&format!("{pbase}/start")).unwrap_or(0);
        let size = read_num(&format!("{pbase}/size")).unwrap_or(0);
        parts.push(RawPartition {
            offset: start.saturating_mul(512),
            size: size.saturating_mul(512),
            index: index.saturating_sub(1),
            kind: crate::assess::PartKind::Unknown,
            active: false,
        });
    }
    parts.sort_by_key(|p| p.offset);
    parts
}

/// Mọi đĩa vật lý mang hệ thống đang chạy (`CH-1301`): đĩa chứa `/`, `/boot`
/// hoặc `/boot/efi`. Trước đây chỉ nhìn `/` và chỉ khi source là `/dev/<p>`
/// trực tiếp — root trên LVM (`/dev/mapper/...`) rơi về "không đĩa nào là hệ
/// thống", mở đường ghi toàn đĩa lên đĩa hệ thống gắn ngoài (USB live).
fn system_disk_names() -> Vec<String> {
    let Ok(mounts) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    system_disks_from_mounts(&mounts, &|source: &str| resolve_source_disks(source))
}

/// Phần thuần của [`system_disk_names`] — `resolve` ánh xạ source → tên đĩa
/// vật lý (trực tiếp hoặc qua dm/LVM chậm).
fn system_disks_from_mounts(mounts: &str, resolve: &dyn Fn(&str) -> Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let (Some(source), Some(mount)) = (fields.next(), fields.next()) else {
            continue;
        };
        if !matches!(mount, "/" | "/boot" | "/boot/efi") {
            continue;
        }
        for d in resolve(source) {
            if !out.contains(&d) {
                out.push(d);
            }
        }
    }
    out
}

/// Ánh xạ một source trong `/proc/mounts` về tên đĩa vật lý: trực tiếp, hoặc
/// qua device-mapper (LVM) bằng `/sys/block/dm-*/slaves`.
fn resolve_source_disks(source: &str) -> Vec<String> {
    if let Some(d) = parent_disk(source) {
        return vec![d];
    }
    // `/dev/mapper/<vg>-<lv>` hoặc `/dev/dm-*`: tìm dm mang tên này rồi lấy slaves.
    let want = source.rsplit('/').next().unwrap_or_default();
    let Ok(entries) = fs::read_dir("/sys/block") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("dm-") {
            continue;
        }
        let dm_name =
            read_trim(&format!("/sys/block/{name}/dm/name")).unwrap_or_default();
        if dm_name != want && name != want {
            continue;
        }
        if let Ok(slaves) = fs::read_dir(format!("/sys/block/{name}/slaves")) {
            for s in slaves.flatten() {
                let sname = s.file_name().to_string_lossy().into_owned();
                if let Some(d) = parent_disk(&format!("/dev/{sname}")) {
                    if !out.contains(&d) {
                        out.push(d);
                    }
                }
            }
        }
    }
    out
}

/// `/dev/sda2` → `Some("sda")`; `/dev/nvme0n1p1` → `Some("nvme0n1")`.
///
/// `None` khi nguồn không phải thiết bị khối `/dev/...` (overlay, tmpfs, mapper).
fn parent_disk(source: &str) -> Option<String> {
    let base = source.strip_prefix("/dev/")?;
    if base.is_empty() || base.contains('/') {
        return None;
    }
    let without_digits = base.trim_end_matches(|c: char| c.is_ascii_digit());
    // `nvme0n1p` / `mmcblk0p` → bỏ `p` cuối.
    let disk = without_digits.strip_suffix('p').unwrap_or(without_digits);
    if disk.is_empty() {
        None
    } else {
        Some(disk.to_string())
    }
}

/// Đọc tối đa `len` byte đầu của `/dev/<name>` (chỉ đọc).
fn read_head(name: &str, len: usize) -> Option<Vec<u8>> {
    let mut file = fs::File::open(format!("/dev/{name}")).ok()?;
    let mut buffer = vec![0u8; len];
    let mut filled = 0usize;
    while filled < len {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => return None,
        }
    }
    buffer.truncate(filled);
    Some(buffer)
}

/// Nội dung file đã `trim`; `None` nếu không đọc được.
fn read_trim(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// Số `u64` đầu tiên trong file (dạng sysfs chỉ có một số).
fn read_num(path: &str) -> Option<u64> {
    read_trim(path)?.parse().ok()
}

/// Nội dung `trim` của file **đầu tiên** đọc được (bỏ qua file thiếu).
fn read_first(paths: &[String]) -> Option<String> {
    paths
        .iter()
        .filter_map(|p| read_trim(p))
        .find(|s| !s.is_empty())
}

/// `u32` little-endian tại `offset`; `None` khi thiếu byte.
fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// GUID 16 byte (little-endian theo trường) → chuỗi uppercase, **cùng dạng**
/// `format_gpt_guid` của Windows để định danh khớp giữa hai nền.
fn format_guid_le(bytes: &[u8]) -> String {
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    format!(
        "{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}


/// Bytes mỗi cluster của volume — Linux chưa nối (`FIEMAP`), trả `None`.
pub fn cluster_bytes_of(_mount: &str) -> Option<u64> {
    None
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_devices_are_skipped() {
        for name in ["loop0", "ram0", "zram0", "dm-0", "md0", "sr0", "nbd0"] {
            assert!(is_virtual(name), "{name} phai bi bo qua");
        }
        for name in ["sda", "nvme0n1", "vda", "mmcblk0", "hda"] {
            assert!(!is_virtual(name), "{name} phai duoc giu");
        }
    }

    #[test]
    fn parent_disk_strips_partition_suffix() {
        assert_eq!(parent_disk("/dev/sda").as_deref(), Some("sda"));
        assert_eq!(parent_disk("/dev/sda2").as_deref(), Some("sda"));
        assert_eq!(parent_disk("/dev/nvme0n1p1").as_deref(), Some("nvme0n1"));
        assert_eq!(parent_disk("/dev/mmcblk0p3").as_deref(), Some("mmcblk0"));
        assert_eq!(parent_disk("overlay"), None);
        assert_eq!(parent_disk("/dev/mapper/vg-root"), None);
    }

    #[test]
    fn guid_format_matches_windows_layout() {
        // GUID "3547b724-89e6-407e-a537-b02ac9f20a3e" ở dạng byte on-disk.
        let mut b = Vec::new();
        b.extend_from_slice(&0x3547_b724u32.to_le_bytes());
        b.extend_from_slice(&0x89e6u16.to_le_bytes());
        b.extend_from_slice(&0x407eu16.to_le_bytes());
        b.extend_from_slice(&[0xa5, 0x37, 0xb0, 0x2a, 0xc9, 0xf2, 0x0a, 0x3e]);
        assert_eq!(format_guid_le(&b), "3547B724-89E6-407E-A537-B02AC9F20A3E");
    }

    /// `CH-1301`: đĩa hệ thống gồm cả đĩa chứa `/boot/efi` và đĩa LVM sau dm.
    #[test]
    fn system_disks_cover_boot_efi_and_lvm() {
        let mounts = "/dev/sda2 / ext4 rw 0 0\n/dev/mapper/vg-boot /boot ext4 rw 0 0\n/dev/nvme0n1p1 /boot/efi vfat rw 0 0\noverlay /media/x overlay rw 0 0\n";
        let resolve = |src: &str| -> Vec<String> {
            match parent_disk(src) {
                Some(d) => vec![d],
                None if src.starts_with("/dev/mapper/") => vec!["sda".into()],
                None => Vec::new(),
            }
        };
        let mut got = system_disks_from_mounts(mounts, &resolve);
        got.sort();
        assert_eq!(got, vec!["nvme0n1".to_string(), "sda".to_string()]);
    }

    /// `CH-1301`: ESP/BIOS Boot nhận diện theo GUID thật, entry trống = Unknown.
    #[test]
    fn gpt_kind_recognizes_esp_and_bios_boot() {
        use crate::assess::PartKind;
        assert_eq!(kind_of_gpt_bytes(&crate::table::gpt::ESP_TYPE), PartKind::Esp);
        assert_eq!(
            kind_of_gpt_bytes(&crate::table::gpt::BIOS_BOOT_TYPE),
            PartKind::BiosBoot
        );
        assert_eq!(kind_of_gpt_bytes(&[0u8; 16]), PartKind::Unknown);
    }
}
