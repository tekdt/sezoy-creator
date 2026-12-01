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
    PropertyStandardQuery, StorageDeviceProperty, DISK_EXTENT, DRIVE_LAYOUT_INFORMATION_EX,
    DRIVE_LAYOUT_INFORMATION_GPT, GET_LENGTH_INFORMATION, IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
    IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_QUERY_PROPERTY, PARTITION_INFORMATION_EX,
    PARTITION_STYLE_GPT, PARTITION_STYLE_MBR, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
    VOLUME_DISK_EXTENTS,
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
}

/// Bảng phân vùng đọc được từ một lần `IOCTL_DISK_GET_DRIVE_LAYOUT_EX`.
struct Layout {
    table: RawTable,
    table_id: Option<String>,
    partitions: Vec<RawPartition>,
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
        unsafe { CloseHandle(handle) };

        let (table, table_id, partitions) = match layout {
            Some(l) => (l.table, l.table_id, l.partitions),
            // Không đọc nổi layout (đĩa RAW/không quyền) ⇒ coi là đĩa trắng, vẫn
            // giữ trong danh sách để người dùng thấy và chọn.
            None => (RawTable::None, None, Vec::new()),
        };
        let removable = desc
            .as_ref()
            .map(|d| d.removable || d.bus_type == BusTypeUsb || d.bus_type == BusType1394)
            .unwrap_or(false);
        let serial = desc.as_ref().and_then(|d| d.serial.clone());
        let free = free_in_largest(n, &partitions, &extents);
        // `OD-171`: ghép volume đã gắn vào phân vùng theo (disk, offset) —
        // cùng khoá `free_in_largest` dùng, nên hai bên không thể lệch.
        let volumes = mounted_volumes(n, &partitions, &extents);

        out.push(RawDisk {
            name: format!("PhysicalDrive{n}"),
            path: format!(r"\\.\PhysicalDrive{n}"),
            size,
            removable,
            system: system == Some(n),
            table,
            partitions,
            free_in_largest: free,
            table_id,
            serial,
            volumes,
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

    let mut partitions = Vec::with_capacity(count);
    for index in 0..count {
        let entry = unsafe {
            ptr::read_unaligned(
                base.add(HEADER + index * LAYOUT_ENTRY_BYTES)
                    .cast::<PARTITION_INFORMATION_EX>(),
            )
        };
        partitions.push(RawPartition {
            offset: entry.StartingOffset.max(0) as u64,
            size: entry.PartitionLength.max(0) as u64,
            // `assess` cần `index` 0-based; `PartitionNumber` là 1-based.
            index: entry.PartitionNumber.saturating_sub(1),
        });
    }

    Some(Layout {
        table,
        table_id,
        partitions,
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
    const OFF_BUS: usize = offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
    if (returned as usize) < OFF_BUS + size_of::<i32>() {
        return None;
    }
    let removable = *buffer.get(OFF_REMOVABLE)? != 0;
    let bus_type = read_i32_at(&buffer, OFF_BUS)?;
    let serial_offset = read_u32_at(&buffer, OFF_SERIAL)? as usize;
    let serial = read_ascii_at(&buffer, serial_offset);
    Some(Desc {
        removable,
        bus_type,
        serial: (!serial.trim().is_empty()).then(|| serial.trim().to_string()),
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
