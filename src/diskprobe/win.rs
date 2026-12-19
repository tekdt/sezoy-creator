//! Enumerator đĩa **Windows** (chỉ đọc) — nguồn thật cho [`super::OsSource`].
//!
//! Port các phép đọc mà `sezoy-win` đã port từ AutoIt, gộp lại thành **một**
//! lần liệt kê đĩa cho Creator:
//!
//! | Việc | Win32 | Nguồn port |
//! |---|---|---|
//! | Mở/đóng đĩa chỉ-đọc | `CreateFileW`/`CloseHandle` | `sezoy-win/.../drive.rs:775` |
//! | Dung lượng | `IOCTL_DISK_GET_LENGTH_INFO` | `drive.rs:943` |
//! | Bảng phân vùng + style + `Disk ID` | `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` | `drive.rs:347`, `:1145` |
//! | Tháo rời / bus / serial | `IOCTL_STORAGE_QUERY_PROPERTY` | `drive.rs:1072` |
//! | Ổ chứa HĐH | `GetWindowsDirectoryW` + `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` | `drive.rs:172`, `:976` |
//! | Chỗ trống phân vùng | `GetDiskFreeSpaceExW` | `drive.rs:116` |
//!
//! AutoIt gốc: `_GetAllPhysicalDiskNumbers` (`WinPE/Modules/_LEGACY.au3:748-789`),
//! `_GetDiskSizeViaAPI` (`_HELPERS.au3:1199-1248`), `detail disk` → `Disk ID`
//! (`_HELPERS.au3:1117-1141`).
//!
//! **Chỉ đọc**: mọi handle mở `GENERIC_READ` + share read/write rồi đóng ngay,
//! không khoá volume đang gắn, không ghi byte nào.

use core::mem::{offset_of, size_of};
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, GENERIC_READ, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BusType1394, BusTypeUsb, CreateFileW, GetDiskFreeSpaceExW, GetLogicalDrives,
    GetVolumeNameForVolumeMountPointW, FILE_SHARE_READ, FILE_SHARE_WRITE,
    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
};
use windows_sys::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, DISK_EXTENT, DISK_GEOMETRY_EX,
    DRIVE_LAYOUT_INFORMATION_EX,
    DRIVE_LAYOUT_INFORMATION_GPT, FSCTL_GET_RETRIEVAL_POINTERS, GET_LENGTH_INFORMATION,
    IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_DISK_GET_LENGTH_INFO,
    IOCTL_STORAGE_QUERY_PROPERTY,
    PARTITION_INFORMATION_EX, PARTITION_STYLE_GPT, PARTITION_STYLE_MBR, STARTING_VCN_INPUT_BUFFER,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, VOLUME_DISK_EXTENTS,
};
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::{RawDisk, RawPartition, RawTable, RawVolume};

/// Trần số hiệu đĩa thử mở (`\\.\PhysicalDriveN`). Windows đánh số liên tục từ 0.
const MAX_PHYSICAL_DRIVES: u32 = 64;
/// Buffer ban đầu cho `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` (đủ 128 entry GPT).
const LAYOUT_START_ENTRIES: usize = 128;
/// Trần buffer layout — driver lạ không được làm phình cấp phát.
const LAYOUT_MAX_BYTES: usize = 1 << 20;
/// Buffer `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceProperty`).
const STORAGE_DESCRIPTOR_BYTES: usize = 1024;
/// Buffer `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`.
const VOLUME_EXTENTS_BYTES: usize = 1024;
/// Số WCHAR buffer cho volume GUID path (MSDN tối thiểu 50; giữ 64).
const VOLUME_GUID_CHARS: usize = 64;

/// `sizeof(PARTITION_INFORMATION_EX)` — phần tử của flexible array.
const LAYOUT_ENTRY_BYTES: usize = size_of::<PARTITION_INFORMATION_EX>();

/// Một mảnh volume → phân vùng (chỉ cần disk + offset).
#[derive(Clone)]
struct Extent {
    /// `"C:"` (chữ hoa, kèm dấu `:`).
    letter: String,
    disk: u32,
    offset: u64,
}

/// Ba trường cần cho việc chọn thiết bị.
struct Desc {
    removable: bool,
    bus_type: i32,
    serial: Option<String>,
    /// Hãng sản xuất (`VendorIdOffset`) — hiển thị trên GUI.
    vendor: Option<String>,
    /// Model/sản phẩm (`ProductIdOffset`) — hiển thị trên GUI.
    model: Option<String>,
}

/// Bảng phân vùng đọc được từ một lần `IOCTL_DISK_GET_DRIVE_LAYOUT_EX`.
struct Layout {
    table: RawTable,
    table_id: Option<String>,
    partitions: Vec<RawPartition>,
    /// `BytesPerSector` của layout IOCTL (`CH-1301`).
    sector_size: u64,
}

/// Phân loại một entry GPT theo type GUID đã format (`CH-1301`).
fn kind_of_gpt(guid: &str) -> crate::assess::PartKind {
    use crate::assess::PartKind;
    // GUID chuỗi uppercase dạng chuẩn từ `format_gpt_guid`.
    match guid {
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => PartKind::Esp,
        "21686148-6449-6E6F-744E-656564454649" => PartKind::BiosBoot,
        "E3C9E316-0B5C-4DB8-817D-F92DFDFA7683" => PartKind::Msr,
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => PartKind::BasicData,
        _ => PartKind::Other,
    }
}

/// Phân loại một entry MBR theo mã type (`CH-1301`).
fn kind_of_mbr(partition_type: u32, boot_indicator: u8) -> (crate::assess::PartKind, bool) {
    use crate::assess::PartKind;
    let active = boot_indicator != 0;
    let kind = match partition_type & 0xFF {
        0xEF => PartKind::Esp,
        0x07 | 0x0B | 0x0C | 0x0E => PartKind::BasicData,
        0x00 => PartKind::Unknown,
        _ => PartKind::Other,
    };
    (kind, active)
}

/// Liệt kê mọi đĩa vật lý. Chỉ đọc.
pub fn enumerate() -> Result<Vec<RawDisk>, String> {
    let extents = volume_extents();
    let system = system_disk_number(&extents);
    let mut out = Vec::new();
    for n in 0..MAX_PHYSICAL_DRIVES {
        let Some(handle) = open_physical_drive(n) else {
            continue;
        };
        let desc = query_storage_descriptor(handle);
        let size = query_length_info(handle).unwrap_or(0).max(0) as u64;
        let layout = query_drive_layout(handle).and_then(|b| parse_drive_layout(&b));
        let geom_sector = query_sector_size(handle);
        unsafe { CloseHandle(handle) };

        let (table, table_id, partitions, mut sector_size) = match layout {
            Some(l) => (l.table, l.table_id, l.partitions, l.sector_size),
            // Không đọc nổi layout (đĩa RAW/không quyền) ⇒ coi là đĩa trắng, vẫn
            // giữ trong danh sách để người dùng thấy và chọn.
            None => (RawTable::None, None, Vec::new(), 0),
        };
        if sector_size == 0 {
            sector_size = geom_sector;
        }
        let removable = desc
            .as_ref()
            .map(|d| d.removable || d.bus_type == BusTypeUsb || d.bus_type == BusType1394)
            .unwrap_or(false);
        let serial = desc.as_ref().and_then(|d| d.serial.clone());
        let vendor = desc.as_ref().and_then(|d| d.vendor.clone());
        let model = desc.as_ref().and_then(|d| d.model.clone());
        let system_disk = system == Some(n);
        // `CH-1307`: ESP của Windows thường **không có ký tự ổ** nên
        // `volume_extents()` (chỉ `GetLogicalDrives`) không thấy nó. Firmware
        // UEFI chỉ đọc FAT, nên ghi ké lên `C:` (NTFS) rồi trỏ entry firmware
        // vào đó hỏng `0xc000007b`. Với **đĩa hệ thống** — đường `Sidecar` duy
        // nhất — mount tạm mọi ESP theo GPT type/offset để selector thấy nó.
        // Không mount ESP của đĩa khác: enumerate không được gán ký tự hàng
        // loạt cho phân vùng boot của mọi ổ trong máy.
        let mut disk_extents = extents.clone();
        if system_disk {
            disk_extents.extend(mount_missing_esp_letters(n, &partitions, &extents));
        }
        let free = free_in_largest(n, &partitions, &disk_extents);
        // `OD-171`: ghép volume đã gắn vào phân vùng theo (disk, offset) —
        // cùng khoá `free_in_largest` dùng, nên hai bên không thể lệch.
        let volumes = mounted_volumes(n, &partitions, &disk_extents);

        out.push(RawDisk {
            name: format!("PhysicalDrive{n}"),
            path: format!(r"\\.\PhysicalDrive{n}"),
            size,
            removable,
            system: system_disk,
            table,
            partitions,
            free_in_largest: free,
            table_id,
            serial,
            vendor,
            model,
            volumes,
            sector_size,
        });
    }
    Ok(out)
}

/// Số hiệu đĩa chứa **thư mục Windows đang chạy**.
///
/// `None` khi ổ hệ thống không ánh xạ tới đĩa vật lý nào — đúng trường hợp
/// WinPE (OS chạy trong RAM đĩa `X:`) ⇒ **không** đĩa vật lý nào là hệ thống,
/// nên vẫn tạo được USB boot.
fn system_disk_number(extents: &[Extent]) -> Option<u32> {
    let dir = windows_directory()?;
    let letter = dir.chars().next()?.to_ascii_uppercase();
    let want = format!("{letter}:");
    extents.iter().find(|e| e.letter == want).map(|e| e.disk)
}

/// `GetWindowsDirectoryW` — `C:\Windows` (cài đặt) hay `X:\Windows` (WinPE).
fn windows_directory() -> Option<String> {
    let mut buffer = [0u16; 260];
    let len = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if len == 0 {
        return None;
    }
    let len = (len as usize).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

/// Mọi mảnh volume → `(letter, disk, offset)` cho các ổ đang có.
fn volume_extents() -> Vec<Extent> {
    let mask = unsafe { GetLogicalDrives() };
    let mut rows = Vec::new();
    for bit in 0..26u32 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        let letter = format!("{}:", char::from(b'A' + bit as u8));
        let root = format!("{letter}\\");
        let Some(volume) = volume_guid_for(&root) else {
            continue;
        };
        let Some(spans) = query_volume_disk_extents(&volume) else {
            continue;
        };
        for (disk, offset) in spans {
            rows.push(Extent {
                letter: letter.clone(),
                disk,
                offset,
            });
        }
    }
    rows
}

/// Chỗ trống lớn nhất trong một phân vùng **đã gắn** của đĩa `disk`.
fn free_in_largest(disk: u32, parts: &[RawPartition], extents: &[Extent]) -> u64 {
    let mut best = 0u64;
    for p in parts {
        if let Some(e) = extents
            .iter()
            .find(|e| e.disk == disk && e.offset == p.offset)
        {
            if let Some(free) = free_bytes(&format!("{}\\", e.letter)) {
                best = best.max(free);
            }
        }
    }
    best
}

/// Mọi volume **đã gắn** của đĩa `disk`, kèm chỗ trống thật.
///
/// Ghép theo `(disk, offset)` với [`RawPartition`] — cùng khoá
/// `free_in_largest` dùng. Volume không ánh xạ tới phân vùng nào bị **bỏ**
/// (không đoán), vì `Sidecar` ghi qua điểm gắn nên điểm gắn không tồn tại trên
/// đĩa là vô nghĩa.
fn mounted_volumes(disk: u32, parts: &[RawPartition], extents: &[Extent]) -> Vec<RawVolume> {
    let mut out = Vec::new();
    for p in parts {
        let Some(e) = extents
            .iter()
            .find(|e| e.disk == disk && e.offset == p.offset)
        else {
            continue;
        };
        let root = format!("{}\\", e.letter);
        let Some(free) = free_bytes(&root) else {
            continue;
        };
        out.push(RawVolume {
            mount: root,
            offset: p.offset,
            free_bytes: free,
            label: String::new(), // nhãn cần `GetVolumeInformationW`; bỏ tới khi cần
        });
    }
    out
}

/// `CH-1307`: mount tạm các phân vùng **ESP** chưa có ký tự ổ trên `disk`.
///
/// Vì sao không dựa vào `GetLogicalDrives`: Windows không gán ký tự cho ESP của
/// đĩa hệ thống (đúng thiết kế — người dùng không cần thấy phân vùng boot). Nhưng
/// firmware UEFI chỉ đọc FAT, nên đường ghi ké bắt buộc phải chép EFI loader vào
/// ESP. Hàm này đối chiếu **offset byte** của volume (`FindFirstVolumeW` +
/// `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`) với `RawPartition.kind == Esp` rồi
/// dùng [`crate::drivemount::ensure_drive_letter`] để lấy ký tự.
///
/// Chỉ trả `Extent` cho volume mount được; ESP không mount được bị bỏ qua (không
/// đoán ký tự) ⇒ selector sẽ báo `NoMountedVolume` thay vì ghi nhầm chỗ.
fn mount_missing_esp_letters(
    disk: u32,
    parts: &[RawPartition],
    extents: &[Extent],
) -> Vec<Extent> {
    use crate::assess::PartKind;
    use crate::drivemount::{ensure_drive_letter, KyTuKetQua, CHO_TOI_DA};

    let missing: Vec<&RawPartition> = parts
        .iter()
        .filter(|p| p.kind == PartKind::Esp)
        .filter(|p| {
            !extents
                .iter()
                .any(|e| e.disk == disk && e.offset == p.offset)
        })
        .collect();
    if missing.is_empty() {
        return Vec::new();
    }
    // Liệt kê volume theo GUID (không qua ký tự) để lấy tên volume của ESP.
    let volumes = match crate::volumelock::volumes_on_disk_with_offset(disk) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for p in missing {
        let Some((name, _)) = volumes.iter().find(|(_, offset)| *offset == p.offset) else {
            continue;
        };
        let letter = match ensure_drive_letter(name, CHO_TOI_DA) {
            KyTuKetQua::KernelTuGan(c) | KyTuKetQua::TaDaGan(c) => c,
            _ => continue,
        };
        out.push(Extent {
            letter: format!("{letter}:"),
            disk,
            offset: p.offset,
        });
    }
    out
}

/// `GetDiskFreeSpaceExW().TotalNumberOfFreeBytes` — `None` khi ổ chưa sẵn sàng.
fn free_bytes(root: &str) -> Option<u64> {
    let wide = to_wide(root);
    let mut free_to_caller = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_to_caller,
            &mut total,
            &mut total_free,
        )
    };
    (ok != 0).then_some(total_free)
}

/// `GetVolumeNameForVolumeMountPointW(root)` → `\\?\Volume{GUID}\`.
fn volume_guid_for(root: &str) -> Option<String> {
    let wide = to_wide(root);
    let mut buffer = [0u16; VOLUME_GUID_CHARS];
    let ok = unsafe {
        GetVolumeNameForVolumeMountPointW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32)
    };
    if ok == 0 {
        return None;
    }
    let text = nul_terminated(&buffer);
    (!text.is_empty()).then_some(text)
}

/// `(đĩa chứa volume, offset byte của volume trên đĩa)` cho một điểm gắn
/// (`C:\`, `E:\`).
///
/// Cùng nguồn với [`volume_extents`] (`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`),
/// nên volume đã chọn để ghi ké và phân vùng dùng để tính LBA **không thể
/// lệch** nhau — lệch ở đây là blocklist trỏ sai chỗ và GRUB đứng.
///
/// `None` ⇒ không suy được; caller phải **dừng**, không đoán.
pub fn volume_location(mount: &str) -> Option<(u32, u64)> {
    let root = if mount.ends_with('\\') || mount.ends_with('/') {
        mount.to_string()
    } else {
        format!("{mount}\\")
    };
    let guid = volume_guid_for(&root)?;
    let spans = query_volume_disk_extents(&guid)?;
    // Volume nhiều extent (spanned/RAID) không dùng được cho blocklist: một dãy
    // LBA tuyến tính không mô tả nổi. Từ chối tường minh.
    if spans.len() != 1 {
        return None;
    }
    Some(spans[0])
}

/// `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` trên volume GUID (`(disk, offset)`).
///
/// `CreateFileW` cần bỏ `\` cuối của `\\?\Volume{GUID}\`.
fn query_volume_disk_extents(volume: &str) -> Option<Vec<(u32, u64)>> {
    let handle = open_device_read(volume.trim_end_matches('\\'));
    if handle == INVALID_HANDLE_VALUE || handle == ptr::null_mut() {
        return None;
    }
    let mut buffer = vec![0u8; VOLUME_EXTENTS_BYTES];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }
    let header = unsafe { ptr::read_unaligned(buffer.as_ptr().cast::<VOLUME_DISK_EXTENTS>()) };
    let count = header.NumberOfDiskExtents as usize;
    let base = offset_of!(VOLUME_DISK_EXTENTS, Extents);
    if count == 0 || buffer.len() < base + count * size_of::<DISK_EXTENT>() {
        return None;
    }
    let mut spans = Vec::with_capacity(count);
    for index in 0..count {
        let extent = unsafe {
            ptr::read_unaligned(
                buffer
                    .as_ptr()
                    .add(base + index * size_of::<DISK_EXTENT>())
                    .cast::<DISK_EXTENT>(),
            )
        };
        spans.push((extent.DiskNumber, extent.StartingOffset.max(0) as u64));
    }
    Some(spans)
}

/// Mở `\\.\PhysicalDriveN` chỉ-đọc, share read/write (không khoá volume gắn).
fn open_physical_drive(disk_number: u32) -> Option<HANDLE> {
    let handle = open_device_read(&format!(r"\\.\PhysicalDrive{disk_number}"));
    (handle != INVALID_HANDLE_VALUE && handle != ptr::null_mut()).then_some(handle)
}

/// Vị trí **các cluster** của một file trên volume — dựng blocklist GRUB cho
/// nhánh Legacy (`OD-176`).
///
/// Vì sao cần: `core.img` nằm trong **file** trên phân vùng active (sidecar),
/// còn blocklist của `diskboot.S` chỉ nhận **LBA tuyệt đối** của đĩa. Không
/// biết file nằm ở cluster nào thì `patch_blocklist` không có gì để vá và GRUB
/// đứng ở `GRUB loading...` (đã mắc ở `OD-146` theo kiểu khác).
///
/// Trả **offset byte trên đĩa** (đã cộng offset volume) cho từng cluster, theo
/// thứ tự file. Đơn vị byte để tầng trên chia lại theo sector của chính nó,
/// không phải đoán cluster size từ Windows.
///
/// Cách đo: `FSCTL_GET_RETRIEVAL_POINTERS` trên chính **file** → danh sách
/// `(NextVcn, Lcn)`. `Lcn == -1` là **sparse hole** ⇒ trả `None` (file boot
/// không bao giờ sparse; gặp là bất thường, không được bịa LBA).
///
/// Trả `None` khi: file không tồn tại, volume không hỗ trợ, query lỗi, có
/// hole, hoặc không suy được vị trí volume. Caller **dừng**, không đoán.
pub fn file_clusters(path: &std::path::Path) -> Option<Vec<u64>> {
    // Cần biết mỗi LCN nặng bao nhiêu byte VÀ volume nằm ở đâu trên đĩa.
    let (cluster_bytes, volume_byte_offset) = file_volume_geometry(path)?;
    let lcns = file_lcns(path)?;
    Some(
        lcns.into_iter()
            .map(|lcn| volume_byte_offset + (lcn.max(0) as u64) * cluster_bytes)
            .collect(),
    )
}

/// `(số byte mỗi cluster, offset byte của volume trên đĩa)` cho một file.
///
/// Hai số này đọc từ **cùng** handle volume nên không thể lệch nhau:
/// `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` cho cluster size, và volume layout cho
/// vị trí phân vùng.
fn file_volume_geometry(path: &std::path::Path) -> Option<(u64, u64)> {
    // Chỉ chấp nhận đường dẫn tuyệt đối dạng `<ổ>:\...` — cùng điều kiện với
    // `boot_entry_mount`; đường UNC/device path không có geometry đọc được.
    let text = path.to_string_lossy().into_owned();
    let b = text.as_bytes();
    if b.len() < 4 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return None;
    }
    let root = text[..3].to_string();
    let (_, offset) = volume_location(&root)?;
    // `cluster_bytes` không nằm trong `PARTITION_INFORMATION_EX`; đọc từ
    // `GetDiskFreeSpaceW` của ổ (sectors-per-cluster × bytes-per-sector).
    let cluster_bytes = cluster_bytes_of(&root)?;
    Some((cluster_bytes, offset))
}

/// Bytes mỗi cluster của volume tại `root` (`X:\`).
pub fn cluster_bytes_of(root: &str) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceW;
    let wide = to_wide(root);
    let mut sectors = 0u32;
    let mut per_sector = 0u32;
    let mut free = 0u32;
    let mut total = 0u32;
    let ok = unsafe {
        GetDiskFreeSpaceW(
            wide.as_ptr(),
            &mut sectors,
            &mut per_sector,
            &mut free,
            &mut total,
        )
    };
    if ok == 0 || sectors == 0 || per_sector == 0 {
        return None;
    }
    Some(sectors as u64 * per_sector as u64)
}

/// Danh sách LCN **theo thứ tự file** (mỗi cluster một phần tử).
fn file_lcns(path: &std::path::Path) -> Option<Vec<i64>> {
    // Mở **chỉ-đọc**, không khoá: đây là file của ta vừa ghi trên volume đang
    // chạy; mở khoá sẽ chặn chính bước sau (ghi đè core.img).
    let handle = open_device_read(&path.to_string_lossy());
    if handle == INVALID_HANDLE_VALUE || handle == ptr::null_mut() {
        return None;
    }
    // Gom extent `(Lcn, số cluster)` rồi trải thành dãy LCN bằng hàm thuần
    // [`super::trai_extent_lcn`] (test được ở mọi nền).
    let mut extents: Vec<(i64, i64)> = Vec::new();
    // Bắt đầu từ VCN 0; lặp khi buffer chưa đủ (`ERROR_MORE_DATA`, mã 234).
    let mut buffer = vec![0u8; RP_BUFFER_START];
    let mut start = STARTING_VCN_INPUT_BUFFER { StartingVcn: 0 };
    // VCN kế tiếp cần đọc; API trả `NextVcn` chứ không trả `Vcn` từng mảnh.
    let mut vcn_hien_tai: i64 = 0;
    loop {
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_GET_RETRIEVAL_POINTERS,
                (&mut start as *mut STARTING_VCN_INPUT_BUFFER).cast(),
                size_of::<STARTING_VCN_INPUT_BUFFER>() as u32,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        let last = unsafe { GetLastError() };
        if ok == 0 && last != ERROR_MORE_DATA {
            unsafe { CloseHandle(handle) };
            return None;
        }
        let header = unsafe { ptr::read_unaligned(buffer.as_ptr().cast::<RP_HEADER>()) };
        let count = header.ExtentCount as usize;
        let base = offset_of!(RP_HEADER, Extents);
        if count == 0 {
            break;
        }
        if buffer.len() < base + count * size_of::<RP_EXTENT>() {
            unsafe { CloseHandle(handle) };
            return None;
        }
        for index in 0..count {
            let extent = unsafe {
                ptr::read_unaligned(
                    buffer
                        .as_ptr()
                        .add(base + index * size_of::<RP_EXTENT>())
                        .cast::<RP_EXTENT>(),
                )
            };
            if extent.Lcn == RP_SPARSE {
                unsafe { CloseHandle(handle) };
                return None;
            }
            let len = extent.NextVcn - vcn_hien_tai;
            if extent.NextVcn <= vcn_hien_tai {
                unsafe { CloseHandle(handle) };
                return None;
            }
            // `[vcn_hien_tai, NextVcn)` ánh xạ LCN **tăng dần** từ `extent.Lcn`.
            extents.push((extent.Lcn, len));
            vcn_hien_tai = extent.NextVcn;
        }
        // `ok != 0` (không phải MORE_DATA) ⇒ một lần đọc đủ cả file.
        if ok != 0 {
            break;
        }
        start.StartingVcn = vcn_hien_tai;
    }
    unsafe { CloseHandle(handle) };
    let out = super::trai_extent_lcn(&extents);
    (!out.is_empty()).then_some(out)
}

/// Đầu `RETRIEVAL_POINTERS_BUFFER` — đọc `ExtentCount` + từng extent.
///
/// Dùng struct riêng thay vì `windows_sys::...::RETRIEVAL_POINTERS_BUFFER`:
/// bản của crate khai `Extents: [..; 1]` (mảng kích thước 1) nên lấy phần tử
/// thứ N phải tự tính offset — dùng thẳng crate sẽ panic khi N > 1.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_snake_case)] // field names mirror the Win32 API layout
struct RP_HEADER {
    ExtentCount: u32,
    StartingVcn: i64,
    Extents: [RP_EXTENT; 1],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_snake_case)] // field names mirror the Win32 API layout
struct RP_EXTENT {
    NextVcn: i64,
    Lcn: i64,
}

/// `LCN` của **sparse hole** trong `RETRIEVAL_POINTERS_BUFFER` (chữ ký `i64`).
const RP_SPARSE: i64 = -1;
/// Buffer khởi đầu cho `FSCTL_GET_RETRIEVAL_POINTERS` (đủ vài trăm extent).
const RP_BUFFER_START: usize = 64 * 1024;

/// `CreateFileW(path, GENERIC_READ, SHARE_READ|SHARE_WRITE, OPEN_EXISTING)`.
fn open_device_read(path: &str) -> HANDLE {
    let wide = to_wide(path);
    unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    }
}

/// `IOCTL_DISK_GET_LENGTH_INFO` — tổng dung lượng byte; `None` khi lỗi.
/// BytesPerSector qua `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` (`CH-1301`).
fn query_sector_size(handle: HANDLE) -> u64 {
    let mut geom = DISK_GEOMETRY_EX::default();
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
            ptr::null(),
            0,
            ptr::addr_of_mut!(geom).cast(),
            size_of::<DISK_GEOMETRY_EX>() as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    if ok != 0 && geom.Geometry.BytesPerSector > 0 {
        geom.Geometry.BytesPerSector as u64
    } else {
        0
    }
}

fn query_length_info(handle: HANDLE) -> Option<i64> {
    let mut length = GET_LENGTH_INFORMATION { Length: 0 };
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_GET_LENGTH_INFO,
            ptr::null(),
            0,
            ptr::addr_of_mut!(length).cast(),
            size_of::<GET_LENGTH_INFORMATION>() as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    (ok != 0).then_some(length.Length)
}

/// `IOCTL_DISK_GET_DRIVE_LAYOUT_EX`, nới buffer khi driver đòi thêm chỗ.
fn query_drive_layout(handle: HANDLE) -> Option<Vec<u8>> {
    let header = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
    let mut size = header + LAYOUT_ENTRY_BYTES * LAYOUT_START_ENTRIES;
    loop {
        let mut buffer = vec![0u8; size];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
                ptr::null(),
                0,
                buffer.as_mut_ptr().cast(),
                size as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok != 0 {
            return Some(buffer);
        }
        let error = unsafe { GetLastError() };
        let retryable = error == ERROR_INSUFFICIENT_BUFFER || error == ERROR_MORE_DATA;
        if !retryable || size >= LAYOUT_MAX_BYTES {
            return None;
        }
        size = (size * 2).min(LAYOUT_MAX_BYTES);
    }
}

/// Bóc `DRIVE_LAYOUT_INFORMATION_EX` khỏi buffer thô.
fn parse_drive_layout(bytes: &[u8]) -> Option<Layout> {
    const OFF_STYLE: usize = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionStyle);
    const OFF_COUNT: usize = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionCount);
    const OFF_UNION: usize = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, Anonymous);
    const HEADER: usize = offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
    /// `DRIVE_LAYOUT_INFORMATION_GPT.DiskId` nằm đầu union.
    const OFF_GPT_DISK_ID: usize = offset_of!(DRIVE_LAYOUT_INFORMATION_GPT, DiskId);
    /// `DRIVE_LAYOUT_INFORMATION_MBR.Signature` nằm đầu union.
    const OFF_MBR_SIGNATURE: usize = 0;
    const OFF_GPT_MAX: usize = offset_of!(DRIVE_LAYOUT_INFORMATION_GPT, MaxPartitionCount);

    if bytes.len() < HEADER {
        return None;
    }
    let base = bytes.as_ptr();
    let style_raw = unsafe { ptr::read_unaligned(base.add(OFF_STYLE).cast::<u32>()) };
    let count = unsafe { ptr::read_unaligned(base.add(OFF_COUNT).cast::<u32>()) } as usize;
    let needed = count.checked_mul(LAYOUT_ENTRY_BYTES)?;
    if bytes.len() < HEADER + needed {
        // Driver trả thiếu entry: coi như hỏng, không đoán.
        return None;
    }

    let (table, table_id) = match style_raw {
        raw if raw == PARTITION_STYLE_GPT as u32 => {
            let guid = unsafe {
                ptr::read_unaligned(
                    base.add(OFF_UNION + OFF_GPT_DISK_ID)
                        .cast::<windows_sys::core::GUID>(),
                )
            };
            let entries = read_u32_at(bytes, OFF_UNION + OFF_GPT_MAX).unwrap_or(128);
            (RawTable::Gpt { entries }, Some(format_gpt_guid(&guid)))
        }
        raw if raw == PARTITION_STYLE_MBR as u32 => {
            let signature = unsafe {
                ptr::read_unaligned(base.add(OFF_UNION + OFF_MBR_SIGNATURE).cast::<u32>())
            };
            (RawTable::Mbr, Some(format_mbr_signature(signature)))
        }
        _ => (RawTable::None, None),
    };

    let is_gpt = style_raw == PARTITION_STYLE_GPT as u32;
    let is_mbr = style_raw == PARTITION_STYLE_MBR as u32;
    let mut partitions = Vec::with_capacity(count);
    for index in 0..count {
        let entry = unsafe {
            ptr::read_unaligned(
                base.add(HEADER + index * LAYOUT_ENTRY_BYTES)
                    .cast::<PARTITION_INFORMATION_EX>(),
            )
        };
        // `CH-1301`: đọc type thật để ghi ké không đoán ESP/active.
        let (kind, active) = if is_gpt {
            let g = format_gpt_guid(unsafe { &entry.Anonymous.Gpt.PartitionType });
            (kind_of_gpt(&g), false)
        } else if is_mbr {
            kind_of_mbr(
                unsafe { entry.Anonymous.Mbr.PartitionType } as u32,
                unsafe { entry.Anonymous.Mbr.BootIndicator } as u8,
            )
        } else {
            (crate::assess::PartKind::Unknown, false)
        };
        partitions.push(RawPartition {
            offset: entry.StartingOffset.max(0) as u64,
            size: entry.PartitionLength.max(0) as u64,
            // `assess` cần `index` 0-based; `PartitionNumber` là 1-based.
            index: entry.PartitionNumber.saturating_sub(1),
            kind,
            active,
        });
    }

    Some(Layout {
        table,
        table_id,
        partitions,
        // `BytesPerSector` không nằm trong DRIVE_LAYOUT_INFORMATION_EX của
        // windows-sys này — lấy riêng bằng GEOMETRY_EX ở `enumerate`.
        sector_size: 0,
    })
}

/// `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceProperty`) — tháo rời/bus/serial.
fn query_storage_descriptor(handle: HANDLE) -> Option<Desc> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut buffer = vec![0u8; STORAGE_DESCRIPTOR_BYTES];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            ptr::addr_of!(query).cast(),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            buffer.as_mut_ptr().cast(),
            STORAGE_DESCRIPTOR_BYTES as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    const OFF_REMOVABLE: usize = offset_of!(STORAGE_DEVICE_DESCRIPTOR, RemovableMedia);
    const OFF_SERIAL: usize = offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset);
    const OFF_VENDOR: usize = offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset);
    const OFF_PRODUCT: usize = offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset);
    const OFF_BUS: usize = offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
    if (returned as usize) < OFF_BUS + size_of::<i32>() {
        return None;
    }
    let removable = *buffer.get(OFF_REMOVABLE)? != 0;
    let bus_type = read_i32_at(&buffer, OFF_BUS)?;
    let serial_offset = read_u32_at(&buffer, OFF_SERIAL)? as usize;
    let serial = read_ascii_at(&buffer, serial_offset);
    // `CH-1255`: VendorIdOffset/ProductIdOffset = 0 nghia la KHONG co (MSDN),
    // nen tra None thay vi doc byte nhi phan o offset 0 thanh chuoi rac.
    let read_opt = |off: u32| -> Option<String> {
        if off == 0 {
            return None;
        }
        let s = read_ascii_at(&buffer, off as usize);
        (!s.trim().is_empty()).then(|| s.trim().to_string())
    };
    let vendor = read_opt(read_u32_at(&buffer, OFF_VENDOR)?);
    let product = read_opt(read_u32_at(&buffer, OFF_PRODUCT)?);
    Some(Desc {
        removable,
        bus_type,
        serial: (!serial.trim().is_empty()).then(|| serial.trim().to_string()),
        vendor,
        model: product,
    })
}

/// `Disk ID` GPT: GUID dạng `format_gpt_guid` của `sezoy-win` (uppercase, bỏ `{}`).
fn format_gpt_guid(guid: &windows_sys::core::GUID) -> String {
    let [b0, b1, b2, b3, b4, b5, b6, b7] = guid.data4;
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        guid.data1, guid.data2, guid.data3, b0, b1, b2, b3, b4, b5, b6, b7
    )
}

/// `Disk ID` MBR: chữ ký 32-bit in `%08X` (8 ký tự hex).
fn format_mbr_signature(signature: u32) -> String {
    format!("{signature:08X}")
}

/// `u32` little-endian tại `offset`; `None` khi buffer không đủ.
fn read_u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// `i32` little-endian tại `offset`.
fn read_i32_at(bytes: &[u8], offset: usize) -> Option<i32> {
    read_u32_at(bytes, offset).map(|value| value as i32)
}

/// Chuỗi ASCII kết NUL tại `offset` của buffer descriptor; rỗng khi vô lệ.
fn read_ascii_at(bytes: &[u8], offset: usize) -> String {
    let Some(rest) = bytes.get(offset..) else {
        return String::new();
    };
    let end = rest
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(rest.len());
    String::from_utf8_lossy(&rest[..end]).into_owned()
}

/// UTF-16 có NUL cuối.
fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Chuỗi UTF-16 do Win32 ghi vào buffer, cắt tại NUL đầu tiên.
fn nul_terminated(buffer: &[u16]) -> String {
    let len = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

#[cfg(test)]
mod tests {
    use super::file_clusters;
    use std::path::Path;

    /// `OD-176`: đo vị trí THẬT của một file liền mạch trên NTFS này. Bất biến
    /// sống còn: các cluster phải **tăng dần liên tiếp** (blocklist GRUB cần
    /// vậy), không được trả về cùng một LCN lặp lại — bug cũ khiến kernel đứng
    /// ở `GRUB `. Test này chạy trên chính máy đo nên bắt được hồi quy ngay.
    #[test]
    fn file_clusters_tra_extent_lien_mach_tang_dan() {
        let dir = std::env::temp_dir();
        let p = dir.join(format!("od176-clusters-{}.bin", std::process::id()));
        // Kích thước lẻ để chắc chắn nhiều cluster (>1) và không bội số cluster.
        std::fs::write(&p, vec![0xA5u8; 200_000]).unwrap();
        let clusters = file_clusters(&p);
        let _ = std::fs::remove_file(&p);
        let clusters = clusters.expect("do duoc cluster (NTFS ho tro retrieval pointers)");
        assert!(clusters.len() >= 2, "200_000 B phai phu nhieu cluster");
        // Bất biến của file liền mạch: chênh lệch bằng đúng bước cluster (4096).
        let step = clusters[1] - clusters[0];
        assert!(step > 0, "cluster phai TANG dan, khong lap: {clusters:?}");
        for w in clusters.windows(2) {
            assert_eq!(w[1] - w[0], step, "phai lien mach deu buoc: {clusters:?}");
        }
    }

    /// Đường gắn tạm không phải `<ổ>:\...` ⇒ phải trả `None` (không đoán bừa).
    #[test]
    fn file_clusters_tu_choi_duong_dan_khong_phai_o_dia() {
        assert!(file_clusters(Path::new(r"\\?\C:\x")).is_none());
    }
}
