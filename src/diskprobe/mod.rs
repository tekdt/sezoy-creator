//! `diskprobe` — **nguồn liệt kê đĩa thật** cho hai view (`OD-014`/`OD-133`).
//!
//! `assess.rs` chỉ *quyết định* trên một [`DeviceSnapshot`] đã có; `devicesrc.rs`
//! định nghĩa hợp đồng [`DeviceSource`]. Module này là **enumerator HĐH**: đọc
//! đĩa vật lý thật rồi dựng [`DeviceSnapshot`] cho view HTTP/CLI.
//!
//! ## Tách phần thuần khỏi phần I/O
//!
//! Phần **quyết định chọn thiết bị** (định danh ổn định, ánh xạ kiểu bảng phân
//! vùng, thứ tự phân vùng) nằm ở file này và **test được không cần cắm đĩa**.
//! Phần **đọc HĐH** nằm ở module con theo nền:
//!
//! * [`win`](platform) — Windows: `CreateFileW` + `IOCTL_DISK_GET_DRIVE_LAYOUT_EX`
//!   + `IOCTL_DISK_GET_LENGTH_INFO` + `IOCTL_STORAGE_QUERY_PROPERTY`.
//! * [`linux`](platform) — Linux: `/sys/block`, `/proc/mounts`, đọc 1024 byte
//!   đầu của `/dev/<disk>` để phân biệt GPT/MBR.
//!
//! ## Vì sao dùng `IOCTL` thay `WMI`/`diskpart`
//!
//! Đây là kết luận đã có trong `sezoy-win` (`D-037`): `wmic.exe`/WMI là gói
//! **tuỳ chọn** trên WinPE, còn `diskpart` phải parse text bản địa hoá. Port
//! sang Creator giữ nguyên tinh thần đó — chỉ đọc trạng thái số của kernel.
//! Nguồn port: `rust/crates/sezoy-win/src/sys/drive.rs` (các hàm ghi `file:line`
//! trong module con). Nguồn AutoIt gốc: `WinPE/Modules/_LEGACY.au3:748-789`
//! (`_GetAllPhysicalDiskNumbers`), `_HELPERS.au3:1199-1248` (`_GetDiskSizeViaAPI`),
//! `_HELPERS.au3:1117-1141` (`detail disk` → `Disk ID`), `_HELPERS.au3:250-275`
//! (`list disk` → cột `Gpt`), `_LEGACY.au3:14-82` (`list partition`).
//!
//! ## Bất biến an toàn
//!
//! * `system_disk` **phải** đúng: `device::format_precondition` và view HTTP dựa
//!   vào nó để từ chối format đĩa đang chạy. Windows suy ra từ ổ chứa thư mục
//!   Windows; WinPE (OS chạy trong RAM) ⇒ **không** đĩa vật lý nào là hệ thống.
//! * `id` phải **ổn định** qua các lần `list()` (dùng `device::verify_identity`
//!   ở tầng ghi). Ưu tiên GUID GPT / chữ ký MBR; nếu đĩa trắng thì dùng serial
//!   ổ; cuối cùng mới tới tên thiết bị.

use crate::assess::{DeviceSnapshot, ExistingPartition, MountedVolume, TableKind};
use crate::devicesrc::DeviceSource;

/// Kiểu bảng phân vùng **thô** do enumerator đọc được.
///
/// Tách khỏi [`TableKind`] để phần I/O không phụ thuộc kiểu đánh giá, và để
/// `TableKind::Gpt` mang đúng số entry mà header đĩa khai báo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawTable {
    /// Chưa có bảng phân vùng hợp lệ (`PARTITION_STYLE_RAW` / sector đầu không
    /// phải MBR/GPT).
    None,
    /// MBR — tối đa 4 entry sơ cấp.
    Mbr,
    /// GPT — `entries` đọc từ header (`NumberOfPartitionEntry`/`MaxPartitionCount`).
    Gpt { entries: u32 },
}

/// Một phân vùng thô: vị trí/dung lượng byte trên đĩa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPartition {
    /// Byte bắt đầu phân vùng trên đĩa.
    pub offset: u64,
    /// Dung lượng phân vùng (byte).
    pub size: u64,
    /// Chỉ số 0-based (GPT entry / MBR slot). Không dùng để quyết định an toàn;
    /// chỉ để hiển thị và đối chiếu.
    pub index: u32,
    /// Loại theo type GUID/byte thật (`CH-1301`) — khoá nối để selector ghi ké
    /// nhận diện ESP/BIOS Boot thay vì đoán theo thứ tự/dung lượng.
    pub kind: crate::assess::PartKind,
    /// Entry MBR mang cờ active `0x80` (GPT: luôn `false`).
    pub active: bool,
}

/// Một phân vùng **đã gắn** trên đĩa — đầu vào của chế độ `Sidecar` (`OD-171`).
///
/// Không có danh sách này thì `device::plan_write(Intent::Sidecar)` luôn trả
/// `Refusal::NoMountedVolume`, nên không đường nào ghi ké được (đúng lỗ
/// hổng `OD-170` đo được: GUI ép `volumes: Vec::new()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawVolume {
    /// Điểm gắn: `"C:\\"` (Windows) hoặc `"/boot/efi"` (Linux). Rỗng ⇒ bỏ qua.
    pub mount: String,
    /// Byte bắt đầu phân vùng chứa volume này — dùng để ghép volume với
    /// [`RawPartition`] (không tin thứ tự).
    pub offset: u64,
    /// Chỗ **trống** còn lại trong volume (byte) — thứ `Sidecar` thật sự cần.
    pub free_bytes: u64,
    /// Nhãn/loại volume nếu đọc được (hiển thị cho người dùng chọn đúng).
    pub label: String,
}

/// Một đĩa vật lý **thô** — kết quả enumerator HĐH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDisk {
    /// Tên thiết bị (`PhysicalDrive0`, `sda`, `nvme0n1`).
    pub name: String,
    /// Đường dẫn thô để mở (`\\.\PhysicalDrive0`, `/dev/sda`).
    pub path: String,
    pub size: u64,
    /// Tháo rời được (USB/thẻ nhớ) — điều kiện để format toàn đĩa.
    pub removable: bool,
    /// Đĩa đang mang HĐH đang chạy.
    pub system: bool,
    pub table: RawTable,
    pub partitions: Vec<RawPartition>,
    /// Dung lượng trống lớn nhất trong một phân vùng **đã gắn** (byte).
    ///
    /// Đo bằng `GetDiskFreeSpaceExW` (Windows). Linux để `0` cho tới khi có
    /// đường `statvfs` — đây là giá trị **bảo thủ** (chỉ làm chặt hơn quyết
    /// định, không nới lỏng).
    pub free_in_largest: u64,
    /// Định danh ổn định đọc từ bảng phân vùng (GPT GUID / chữ ký MBR).
    pub table_id: Option<String>,
    /// Serial ổ (fallback khi đĩa trắng, chưa có bảng phân vùng).
    pub serial: Option<String>,
    /// Hãng sản xuất (`StorageDeviceDescriptor.VendorId` trên Windows,
    /// `/sys/block/<d>/device/vendor` trên Linux). Chỉ để hiển thị.
    pub vendor: Option<String>,
    /// Model/sản phẩm (`ProductId` / `/sys/block/<d>/device/model`). Chỉ để hiển thị.
    pub model: Option<String>,
    /// Volume **đã gắn** của đĩa này (`OD-171`). Rỗng hợp lệ (Linux chưa
    /// gắn gì). `assess` dùng nó để biết ghi ké được vào đâu.
    pub volumes: Vec<RawVolume>,
    /// Kích thước sector logic (byte); `0` = không đo được (`CH-1301`).
    pub sector_size: u64,
}

/// Định danh **ổn định** của thiết bị, theo thứ tự ưu tiên:
///
/// 1. `table_id` — GUID GPT / chữ ký MBR, đúng thứ `device.rs` mô tả
///    (`Get-Disk .Guid`/`.Signature`).
/// 2. `serial` — serial ổ, cho đĩa trắng chưa có bảng phân vùng.
/// 3. `name` — tên thiết bị, phương án cuối (không ổn định bằng hai cái trên
///    nhưng vẫn phân biệt được trong một lần chạy).
///
/// Tiền tố (`DISK:`/`SN:`/`DEV:`) cho biết nguồn gốc, tránh hai nguồn khác
/// nhau tình cờ trùng chuỗi.
pub fn stable_id(table_id: Option<&str>, serial: Option<&str>, name: &str) -> String {
    if let Some(id) = table_id.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("DISK:{}", id.to_ascii_uppercase());
    }
    if let Some(sn) = serial.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("SN:{sn}");
    }
    format!("DEV:{name}")
}

/// Ánh xạ **thuần** một [`RawDisk`] sang [`DeviceSnapshot`] cho `assess`.
///
/// Phân vùng được **sắp theo `offset`** (hợp đồng của `DeviceSnapshot`), nên
/// `free_runs`/`largest_free_run` không phải tự sắp lại.
pub fn snapshot_from_raw(raw: &RawDisk) -> DeviceSnapshot {
    let mut partitions: Vec<ExistingPartition> = raw
        .partitions
        .iter()
        .map(|p| ExistingPartition {
            offset: p.offset,
            size: p.size,
            index: p.index,
            kind: p.kind,
            active: p.active,
        })
        .collect();
    partitions.sort_by_key(|p| p.offset);
    let table = match raw.table {
        RawTable::None => TableKind::None,
        RawTable::Mbr => TableKind::Mbr,
        RawTable::Gpt { entries } => TableKind::Gpt { entries },
    };
    DeviceSnapshot {
        id: stable_id(raw.table_id.as_deref(), raw.serial.as_deref(), &raw.name),
        path: raw.path.clone(),
        size: raw.size,
        vendor: raw.vendor.clone().unwrap_or_default(),
        model: raw.model.clone().unwrap_or_default(),
        serial: raw.serial.clone().unwrap_or_default(),
        removable: raw.removable,
        system_disk: raw.system,
        table,
        partitions,
        // Quyết định `shrink` cần biết filesystem; enumerator chỉ đọc bảng phân
        // vùng nên để `false` (= chưa chứng minh bị chặn). Đây là hướng an toàn
        // cho phần *hiển thị*; tầng ghi vẫn kiểm lại trước khi làm.
        shrink_blocked: false,
        free_in_largest: raw.free_in_largest,
        // `OD-171`: volume đã gắn là đường dữ liệu cho `Sidecar`. Không có nó
        // thì ghi ké không bao giờ chạy được (`NoMountedVolume`).
        mounted: raw
            .volumes
            .iter()
            .filter(|v| !v.mount.trim().is_empty())
            .map(|v| MountedVolume {
                mount: v.mount.clone(),
                free_bytes: v.free_bytes,
                label: v.label.clone(),
                offset: v.offset,
            })
            .collect(),
        sector_size: raw.sector_size,
    }
}

/// `DeviceSource` dùng enumerator HĐH thật.
///
/// `serve` cắm nguồn này khi **không** có `--devices-json`; `--devices-json`
/// vẫn là đường lab/CI để chạy GUI mà không cần quyền Admin.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsSource;

impl DeviceSource for OsSource {
    fn list(&self) -> Result<Vec<DeviceSnapshot>, String> {
        let raws = platform::enumerate()?;
        Ok(raws.iter().map(snapshot_from_raw).collect())
    }
}

/// Liệt kê đĩa qua enumerator HĐH — API công khai cho tầng ghi/CLI.
///
/// `DeviceSource` là trait nội bộ (dùng bởi `serve`), nên tầng ngoài gọi hàm
/// này. Chạy cả Windows (`win.rs`) lẫn Linux (`linux.rs`).
pub fn list_snapshots() -> Result<Vec<DeviceSnapshot>, String> {
    OsSource.list()
}

/// `(số đĩa, offset byte)` của volume chứa điểm gắn (`E:\`).
///
/// `OD-176` Legacy sidecar: blocklist GRUB nhận **LBA tuyệt đối** trên đĩa,
/// nên phải biết phân vùng bắt đầu ở đâu. `None` ⇒ caller dừng, không đoán.
pub fn volume_location(mount: &str) -> Option<(u32, u64)> {
    platform::volume_location(mount)
}

/// Offset byte của các cluster chứa một file trên đĩa — dựng blocklist
/// `core.img` cho nhánh Legacy (`OD-176`).
pub fn file_clusters(path: &std::path::Path) -> Option<Vec<u64>> {
    platform::file_clusters(path)
}

/// Số byte mỗi cluster của volume chứa điểm gắn (`E:\`).
///
/// Đọc từ chính filesystem, **không** suy từ khoảng cách giữa hai cluster của
/// một file (file phân mảnh sẽ cho số sai ⇒ blocklist sai ⇒ GRUB đứng).
pub fn cluster_bytes_of(mount: &str) -> Option<u64> {
    platform::cluster_bytes_of(mount)
}

/// Trải các **extent** `(Lcn, số cluster)` của một file thành danh sách LCN
/// **theo thứ tự file, mỗi cluster một phần tử** (`OD-176`).
///
/// Một extent `(lcn, len)` phủ `len` cluster **liên tiếp** trên đĩa: cluster
/// thứ `k` nằm ở `lcn + k`. Hàm này là phần thuần của đường đo LCN (tách khỏi
/// `FSCTL_GET_RETRIEVAL_POINTERS` để test được ở mọi nền).
///
/// Vì sao tách ra: bản đầu của `file_lcns` (`win.rs`) trả **cùng một LCN** cho
/// mọi cluster của một extent (`repeat(lcn).take(len)`) ⇒ blocklist GRUB toàn
/// LBA trùng nhau ⇒ `diskboot.S` đọc lại sector 0 hết vòng ⇒ màn hình đứng ở
/// `GRUB ` (`OD-176`, đo trong VM Win10 x32). Đường QEMU trong
/// `examples/legacy-sidecar-chain` không lộ bug vì tự dựng `lba_core + i`.
pub fn trai_extent_lcn(extents: &[(i64, i64)]) -> Vec<i64> {
    let mut out = Vec::new();
    for &(lcn, len) in extents {
        if len <= 0 {
            continue;
        }
        out.extend((0..len).map(|k| lcn + k));
    }
    out
}

#[cfg(windows)]
#[path = "win.rs"]
mod platform;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;

#[cfg(not(any(windows, target_os = "linux")))]
#[path = "other.rs"]
mod platform;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assess::{assess, Verdict};
    use crate::device::format_precondition;

    fn part(offset: u64, size: u64, index: u32) -> RawPartition {
        RawPartition {
            offset,
            size,
            index,
            kind: crate::assess::PartKind::Unknown,
            active: false,
        }
    }

    /// `OD-176`: extent phải trải thành LCN **tăng dần**, không lặp một LCN.
    /// Hồi quy: `file_lcns` từng trả `repeat(lcn)` ⇒ blocklist GRUB toàn LBA
    /// trùng ⇒ kernel đứng ở `GRUB ` trong VM Win10 x32.
    #[test]
    fn extent_trai_thanh_lcn_tang_dan() {
        // Một extent liền (như core.img trên NTFS): 40 cluster từ LCN 100.
        let mot = trai_extent_lcn(&[(100, 40)]);
        assert_eq!(mot.len(), 40);
        assert_eq!(mot[0], 100);
        assert_eq!(mot[1], 101); // KHÔNG được lặp lại 100
        assert_eq!(mot[39], 139);

        // Hai extent rời: cluster thứ k của mỗi extent là lcn + k.
        let hai = trai_extent_lcn(&[(100, 3), (500, 2)]);
        assert_eq!(hai, vec![100, 101, 102, 500, 501]);

        // Extent rỗng/âm bị bỏ qua, không sinh phần tử.
        assert!(trai_extent_lcn(&[(7, 0), (9, -1)]).is_empty());
    }

    fn usb() -> RawDisk {
        RawDisk {
            name: "PhysicalDrive2".into(),
            path: r"\\.\PhysicalDrive2".into(),
            size: 32 * 1024 * 1024 * 1024,
            removable: true,
            system: false,
            table: RawTable::Gpt { entries: 128 },
            partitions: vec![part(1 << 20, 30 * 1024 * 1024 * 1024, 0)],
            free_in_largest: 0,
            table_id: Some("3547b724-89e6-407e-a537-b02ac9f20a3e".into()),
            serial: Some("IGNORED-WHEN-TABLE-ID".into()),
            vendor: Some("Kingston".into()),
            model: Some("DataTraveler 2.0".into()),
            volumes: Vec::new(),
            sector_size: 512,
        }
    }

    // ---------- định danh ổn định ----------

    #[test]
    fn stable_id_prefers_table_id() {
        // GUID/signature thắng serial; chuẩn hoá uppercase để hai lần đọc khớp.
        assert_eq!(
            stable_id(Some("3547b724-89e6"), Some("SN123"), "sda"),
            "DISK:3547B724-89E6"
        );
    }

    #[test]
    fn stable_id_falls_back_to_serial_then_name() {
        assert_eq!(stable_id(None, Some("  WD-42 "), "sda"), "SN:WD-42");
        assert_eq!(stable_id(None, None, "nvme0n1"), "DEV:nvme0n1");
        // Chuỗi rỗng coi như không có, không sinh id rỗng.
        assert_eq!(stable_id(Some("  "), Some(""), "sda"), "DEV:sda");
    }

    // ---------- ánh xạ snapshot ----------

    #[test]
    fn snapshot_maps_gpt_and_sorts_partitions_by_offset() {
        let raw = RawDisk {
            partitions: vec![part(40 << 20, 10 << 20, 1), part(1 << 20, 10 << 20, 0)],
            ..usb()
        };
        let snap = snapshot_from_raw(&raw);
        assert_eq!(snap.table, TableKind::Gpt { entries: 128 });
        assert_eq!(snap.partitions.len(), 2);
        // Đầu vào ngược thứ tự; đầu ra phải theo offset tăng dần.
        assert!(snap.partitions[0].offset < snap.partitions[1].offset);
        assert_eq!(snap.path, r"\\.\PhysicalDrive2");
        assert_eq!(snap.id, "DISK:3547B724-89E6-407E-A537-B02AC9F20A3E");
    }

    #[test]
    fn snapshot_maps_mbr_and_none_tables() {
        let mbr = snapshot_from_raw(&RawDisk {
            table: RawTable::Mbr,
            ..usb()
        });
        assert_eq!(mbr.table, TableKind::Mbr);

        let none = snapshot_from_raw(&RawDisk {
            table: RawTable::None,
            ..usb()
        });
        assert_eq!(none.table, TableKind::None);
    }

    #[test]
    fn snapshot_carries_system_and_removable_flags() {
        let snap = snapshot_from_raw(&RawDisk {
            system: true,
            removable: false,
            ..usb()
        });
        assert!(snap.system_disk);
        assert!(!snap.removable);
    }

    #[test]
    fn snapshot_carries_display_fields() {
        // `CH-1255`: GUI can vendor/model/serial de hien ten chinh (hang + dung
        // luong) va thong tin phu (serial) — tach khoi `id`.
        let snap = snapshot_from_raw(&usb());
        assert_eq!(snap.vendor, "Kingston");
        assert_eq!(snap.model, "DataTraveler 2.0");
        assert_eq!(snap.serial, "IGNORED-WHEN-TABLE-ID");
        // `id` van la khoa on dinh (table_id thang serial), khong bi doi.
        assert_eq!(snap.id, "DISK:3547B724-89E6-407E-A537-B02AC9F20A3E");
    }

    // ---------- nối với tầng quyết định (bất biến an toàn) ----------

    #[test]
    fn blank_removable_usb_is_non_destructive() {
        let snap = snapshot_from_raw(&RawDisk {
            table: RawTable::None,
            partitions: Vec::new(),
            ..usb()
        });
        let a = assess(&snap);
        assert_eq!(a.verdict, Verdict::NonDestructive);
        assert!(format_precondition(snap.system_disk, snap.removable).is_none());
    }

    #[test]
    fn system_disk_is_never_formattable() {
        let snap = snapshot_from_raw(&RawDisk {
            system: true,
            removable: true,
            ..usb()
        });
        let refusal = format_precondition(snap.system_disk, snap.removable);
        assert_eq!(refusal.map(|r| r.kind()), Some("system_disk"));
    }
}
