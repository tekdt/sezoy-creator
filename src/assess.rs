//! `assess.rs` — **ĐÁNH GIÁ TRƯỚC KHI GHI**: cái gì làm được mà không phá dữ liệu.
//!
//! ## Vì sao module này tồn tại (owner, `OD-133`)
//!
//! > *"Cần có một module đánh giá khả năng không phá hủy, để khi người dùng chọn
//! > vào USB hay phân vùng ổ cứng thì module đánh giá sẽ chạy để đưa ra kết luận
//! > **trước**, để người dùng biết rõ... trạng thái đánh giá có thể đặt ngay dưới
//! > combobox chọn thiết bị... Như vậy người dùng sẽ biết rõ tiếp theo creator sẽ
//! > làm gì. Và cũng cần đánh giá xem từng loại cấu trúc GPT/MBR thì số lượng
//! > phân vùng còn lại có đủ để tạo mới / không phá hủy / phá hủy để tạo từ đầu."*
//!
//! Nguyên tắc: **kết luận TRƯỚC, không phải cảnh báo lúc đã ghi**. Giao diện
//! chỉ hiển thị [`Assessment::headline`] + [`Assessment::detail`]; toàn bộ logic
//! nằm ở đây, **hàm thuần**, test được không cần cắm thiết bị.
//!
//! ## Ba mức kết luận
//!
//! | Mức | Nghĩa |
//! |---|---|
//! | [`Verdict::NonDestructive`] | Thêm phân vùng, **không đụng** phân vùng nào |
//! | [`Verdict::Destructive`] | Phải xoá bảng phân vùng (hoặc người dùng chọn vậy) |
//! | [`Verdict::Impossible`] | **Không làm được** — lý do cụ thể bên dưới |
//!
//! ## Vì sao đo `NonDestructive` theo **vùng trống chưa cấp phát**, không theo "slot còn"
//!
//! Slot GPT còn (đo thật: USB 128 entry, 3 dùng ⇒ 125 slot) **không đủ** — một
//! entry mới vẫn cần **chỗ vật lý liền mạch**. USB thật đã đo: `Shrink` cho
//! **0 GB** (exFAT chặn bởi file 8.5 GB), vùng trống chưa cấp phát ~1 MB ⇒
//! **KHÔNG** thêm được dù còn 125 slot. Vì vậy cả hai điều kiện đều phải đúng.

use serde::{Deserialize, Serialize};

/// Loại bảng phân vùng của thiết bị đích.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableKind {
    /// Chưa có bảng phân vùng (đĩa trắng hoặc RAW).
    None,
    /// MBR — tối đa **4** entry sơ cấp (một là extended thì chứa thêm logical).
    Mbr,
    /// GPT — số entry đọc từ header (`NumberOfPartitionEntry`, thường 128).
    Gpt { entries: u32 },
}

/// Loại phân vùng đã biết (`CH-1301`) — đủ để selector ghi ké nhận diện ESP/
/// BIOS Boot/active **theo type thật**, không theo thứ tự hay dung lượng lớn nhất.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PartKind {
    /// Chưa đọc được type (enumerator cũ/JSON cũ) — selector phải từ chối
    /// các ô cần type, không đoán.
    #[default]
    Unknown,
    /// ESP: GPT `C12A7328-...` hoặc MBR `0xEF`.
    Esp,
    /// GPT BIOS Boot (`21686148-...`, `0xEF02` trong ghi chú GRUB).
    BiosBoot,
    /// GPT Microsoft Reserved (`E3C9E316-...`) — không bao giờ là đích ghi ké.
    Msr,
    /// Basic Data (GPT `EBD0A0A2-...`, MBR `0x07`/`0x0B`/`0x0C`/`0x0E`...).
    BasicData,
    /// Type khác (Linux `0x83`/GPT Linux, HFS+, ...).
    Other,
}

/// Một phân vùng đang có.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExistingPartition {
    /// Vị trí bắt đầu (byte) — để tính khoảng trống.
    pub offset: u64,
    pub size: u64,
    /// 0-based: GPT entry index, hoặc MBR slot 0..3.
    pub index: u32,
    /// Loại phân vùng theo type GUID/byte thật (`CH-1301`).
    #[serde(default)]
    pub kind: PartKind,
    /// Cờ boot/active của entry MBR (`0x80`); GPT luôn `false`.
    #[serde(default)]
    pub active: bool,
}

/// Ảnh chụp thiết bị đích **tại thời điểm đánh giá**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSnapshot {
    /// Định danh ổn định (GUID/serial) — dùng lại cho `device::verify_identity`.
    pub id: String,
    pub path: String,
    pub size: u64,
    /// Hãng sản xuất (nhãn thô đọc từ HĐH); rỗng ⇒ không đọc được.
    ///
    /// `CH-1255`: GUI lấy **hãng + dung lượng** làm tên chính của đĩa (thay cho
    /// `id` trước đây) nên nhãn này là dữ liệu hiển thị, không tham gia quyết định.
    #[serde(default)]
    pub vendor: String,
    /// Model/sản phẩm; rỗng ⇒ không đọc được. Dùng làm phương án dự phòng cho
    /// tên chính khi không có `vendor`.
    #[serde(default)]
    pub model: String,
    /// Serial ổ — **thông tin phụ** để người dùng nhận diện đúng đĩa.
    ///
    /// Khác `id`: `id` là khoá ổn định chống ghi nhầm; serial chỉ để hiển thị,
    /// nên GUI **không** dùng nó làm tên chính (`CH-1255`).
    #[serde(default)]
    pub serial: String,
    pub removable: bool,
    pub system_disk: bool,
    pub table: TableKind,
    /// Phân vùng đang có (đã sắp theo `offset`).
    pub partitions: Vec<ExistingPartition>,
    /// Có file hệ thống không thể di chuyển chặn `shrink` (đo được: exFAT + ISO
    /// 8.5 GB ⇒ `Get-PartitionSupportedSize` trả `SizeMin = Size`).
    pub shrink_blocked: bool,
    /// Dung lượng đã dùng trong phân vùng lớn nhất (để báo "còn trống bao nhiêu").
    pub free_in_largest: u64,
    /// Volume **đã gắn** (`OD-171`): đích của `Sidecar`. Rỗng ⇒ không ghi ké
    /// được (`device::Refusal::NoMountedVolume`).
    #[serde(default)]
    pub mounted: Vec<MountedVolume>,
    /// Kích thước sector (byte) đo từ HĐH (`CH-1301`); `0` = chưa đo.
    /// Ghi toàn đĩa hiện chỉ hỗ trợ 512.
    #[serde(default)]
    pub sector_size: u64,
}

/// Volume đã gắn trên một đĩa — đủ để `device::plan_write(Intent::Sidecar)`
/// quyết định, và để GUI hiện cho người dùng chọn ghi ké vào đâu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountedVolume {
    /// `"C:\\"` hoặc `"/boot/efi"`.
    pub mount: String,
    /// Chỗ trống còn lại (byte) — `Sidecar` chỉ cần chừng này.
    pub free_bytes: u64,
    /// Nhãn đọc được (rỗng nếu không có).
    #[serde(default)]
    pub label: String,
    /// Offset byte của phân vùng chứa volume này (`CH-1301`) — khoá nối với
    /// `ExistingPartition` để biết volume nằm trên ESP/active/thường.
    /// `0` = chưa đo (JSON cũ) ⇒ selector theo type sẽ không nối được.
    #[serde(default)]
    pub offset: u64,
}

/// Cái Creator có thể làm trên thiết bị này.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assessment {
    pub verdict: Verdict,
    /// Câu một dòng cho ngay dưới combobox.
    pub headline: String,
    /// Chi tiết nhiều dòng (số slot, vùng trống, vì sao).
    pub detail: Vec<String>,
    /// Các phương án **làm được**, xếp theo mức ưu tiên (ít phá huỷ trước).
    pub options: Vec<Option_>,
}

/// Mức kết luận.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Làm được **mà không xoá** phân vùng nào.
    NonDestructive,
    /// **Phải xoá** — nêu rõ cái gì mất.
    Destructive,
    /// **Không làm được**, kèm lý do.
    Impossible(String),
}

impl Verdict {
    /// Nhãn **ổn định** cho JSON/GUI (`non_destructive`/`destructive`/`impossible`).
    ///
    /// View HTTP và CLI cùng dùng nhãn này làm khoá i18n (`verdict_<kind>`);
    /// đừng đổi chuỗi mà không sửa cả hai phía.
    pub fn kind(&self) -> &'static str {
        match self {
            Verdict::NonDestructive => "non_destructive",
            Verdict::Destructive => "destructive",
            Verdict::Impossible(_) => "impossible",
        }
    }
}

/// Một phương án ghi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Option_ {
    /// Tạo phân vùng boot MỚI ở vùng trống, giữ nguyên phần còn lại.
    AddBootPartition { at_offset: u64 },
    /// Ghi ké vào phân vùng **có sẵn** (ESP) — không tạo phân vùng.
    Sidecar,
    /// Xoá bảng phân vùng rồi tạo từ đầu (mất hết).
    Reformat,
}

/// Kích thước phân vùng boot: **64 MiB** (chốt `OD-133`).
///
/// Vì sao 64 chứ không 16: cây GRUB2 UEFI ~5 MB + cây `i386-pc` cho **Legacy**
/// ~3.6 MB + `core.img` + `.iso` iPXE **mỗi arch 4 MB**. 16 MB chỉ vừa khít
/// **một** nhánh; 64 MB chứa được Legacy + UEFI + nhiều arch `.iso`.
pub const BOOT_PARTITION_BYTES: u64 = 64 * 1024 * 1024;

/// Căn lề phân vùng (1 MiB) — chuẩn cho media USB, tránh phân vùng lệch sector.
pub const ALIGN_BYTES: u64 = 1024 * 1024;

/// Số slot còn lại của bảng phân vùng. `None` khi không xác định được.
pub fn free_slots(table: TableKind, used: usize) -> Option<u32> {
    match table {
        TableKind::None => None,
        // MBR: 4 entry sơ cấp. Extended chiếm 1 slot nhưng chứa logical — ta
        // KHÔNG tự tạo extended (quá phức tạp, dễ sai), nên coi là 4.
        TableKind::Mbr => Some((4usize).saturating_sub(used) as u32),
        TableKind::Gpt { entries } => Some((entries as usize).saturating_sub(used) as u32),
    }
}

/// Các khoảng trống **liền mạch** đủ chứa một phân vùng `need` byte.
///
/// Xét vùng chưa cấp phát giữa các phân vùng, cộng đầu đĩa (sau 1 MiB căn lề)
/// và cuối đĩa (trừ 1 MiB dự phòng cho GPT backup).
pub fn free_runs(dev: &DeviceSnapshot, need: u64) -> Vec<u64> {
    let mut runs = Vec::new();
    let mut cursor = ALIGN_BYTES; // chừa đầu đĩa (MBR/boot sector + căn lề)
    let mut ps = dev.partitions.clone();
    ps.sort_by_key(|p| p.offset);
    for p in &ps {
        if p.offset > cursor {
            let gap = p.offset - cursor;
            if gap >= need {
                runs.push(cursor);
            }
        }
        cursor = cursor.max(p.offset + p.size);
    }
    // Chừa đuôi 1 MiB cho GPT backup header.
    let end = dev.size.saturating_sub(ALIGN_BYTES);
    if end > cursor && end - cursor >= need {
        runs.push(cursor);
    }
    runs
}

/// Vùng trống lớn nhất (byte) — để báo "còn chỗ bao nhiêu".
pub fn largest_free_run(dev: &DeviceSnapshot) -> u64 {
    let mut best = 0u64;
    let mut cursor = ALIGN_BYTES;
    let mut ps = dev.partitions.clone();
    ps.sort_by_key(|p| p.offset);
    for p in &ps {
        if p.offset > cursor {
            best = best.max(p.offset - cursor);
        }
        cursor = cursor.max(p.offset + p.size);
    }
    let end = dev.size.saturating_sub(ALIGN_BYTES);
    if end > cursor {
        best = best.max(end - cursor);
    }
    best
}

/// Volume đã gắn **tốt nhất** để ghi ké cho firmware đích (`CH-1301`).
///
/// Nối volume với phân vùng **theo offset** rồi ủy quyền cho selector duy nhất
/// [`crate::device::pick_sidecar_volume`] — `assess`, HTTP và `writer` không thể
/// chọn ba volume khác nhau nữa. `firmware` quyết định luật: BIOS ⇒ partition
/// active; UEFI (Linux **và** Windows) ⇒ ESP (FAT, firmware đọc được).
/// Kiểm dung lượng chính xác theo payload nằm ở `device::plan_write`.
pub fn best_sidecar_volume_fw(
    dev: &DeviceSnapshot,
    firmware: crate::bootplan::Firmware,
) -> Option<&MountedVolume> {
    let vols: Vec<crate::device::Volume> = dev
        .mounted
        .iter()
        .map(|v| {
            let p = dev.partitions.iter().find(|p| p.offset == v.offset);
            crate::device::Volume {
                mount: v.mount.clone(),
                size_bytes: p.map(|p| p.size).unwrap_or(0),
                free_bytes: v.free_bytes,
                offset: v.offset,
                kind: p.map(|p| p.kind).unwrap_or_default(),
                active: p.map(|p| p.active).unwrap_or(false),
                index: p.map(|p| p.index).unwrap_or(u32::MAX),
            }
        })
        .collect();
    let picked = crate::device::pick_sidecar_volume(&vols, firmware)?;
    dev.mounted.iter().find(|v| v.mount == picked.mount)
}

/// Như trên với firmware mặc định UEFI (đường `assess()` chưa biết firmware đích).
pub fn best_sidecar_volume(dev: &DeviceSnapshot) -> Option<&MountedVolume> {
    best_sidecar_volume_fw(dev, crate::bootplan::Firmware::Uefi)
}

/// **Hàm đánh giá chính.** Hàm thuần: cùng đầu vào ⇒ cùng kết luận.
pub fn assess(dev: &DeviceSnapshot) -> Assessment {
    let mut detail = Vec::new();
    let mut options = Vec::new();

    // --- 1. Đĩa hệ thống: tuyệt đối không ghi toàn bộ ---
    if dev.system_disk {
        detail.push("This is the RUNNING SYSTEM DISK.".to_string());
        // `Sidecar` (ghi ké) là đường DUY NHẤT hợp lệ trên đĩa hệ thống
        // (`OD-128`). Điều kiện thật là có volume ĐÃ GẮN còn đủ chỗ
        // (`OD-171`) — không phải `free_in_largest`, vốn chỉ là con số tổng.
        // `CH-1309`: verdict phai chap nhan ca hai duong — UEFI (ESP) hoac
        // BIOS (active/volume da gan). Truoc day chi xet UEFI nen dia MBR
        // luon Impossible du target BIOS co duong ghi ke hop le.
        if let Some(v) = best_sidecar_volume_fw(dev, crate::bootplan::Firmware::Uefi)
            .or_else(|| best_sidecar_volume_fw(dev, crate::bootplan::Firmware::Bios))
        {
            detail.push(format!(
                "Sidecar write to {} ({:.1} MB free) — NO format, NO partition deletion.",
                v.mount,
                v.free_bytes as f64 / 1048576.0
            ));
            options.push(Option_::Sidecar);
            return Assessment {
                verdict: Verdict::NonDestructive,
                headline: "System disk — SIDECAR WRITE only (no partition deleted)".to_string(),
                detail,
                options,
            };
        }
        detail.push(
            "No mounted volume matches the sidecar rules for the target firmware \
             (UEFI: ESP on Linux and Windows; BIOS: active MBR partition)."
                .to_string(),
        );
        return Assessment {
            verdict: Verdict::Impossible(
                "not enough space for a sidecar write; and partitions on the system disk must not be deleted".to_string(),
            ),
            headline: "IMPOSSIBLE: system disk, not enough space for a sidecar write".to_string(),
            detail,
            options: Vec::new(),
        };
    }

    // --- 2. Đếm slot & vùng trống ---
    let used = dev.partitions.len();
    let slots = free_slots(dev.table, used);
    let free = largest_free_run(dev);
    let need = BOOT_PARTITION_BYTES;

    detail.push(format!(
        "Partition table: {} — {} partitions in use{}.",
        match dev.table {
            TableKind::None => "NONE".to_string(),
            TableKind::Mbr => "MBR".to_string(),
            TableKind::Gpt { entries } => format!("GPT ({entries} entry)"),
        },
        used,
        match slots {
            Some(n) => format!(", {n} free partition slots"),
            None => String::new(),
        }
    ));
    detail.push(format!(
        "Largest contiguous free region: {:.1} MB (the boot partition needs {} MB).",
        free as f64 / 1048576.0,
        need / 1048576
    ));

    let slot_ok = slots.map(|n| n >= 1).unwrap_or(true); // None = đĩa trắng
    let space_ok = free >= need;

    // --- 3. Đĩa trắng: dễ nhất ---
    if dev.table == TableKind::None {
        options.push(Option_::AddBootPartition {
            at_offset: ALIGN_BYTES,
        });
        options.push(Option_::Reformat);
        return Assessment {
            verdict: Verdict::NonDestructive,
            headline: "Blank disk — create a boot partition, no data loss".to_string(),
            detail,
            options,
        };
    }

    // --- 4. Đủ slot + đủ chỗ ⇒ THÊM, KHÔNG phá huỷ ---
    if slot_ok && space_ok {
        let at = free_runs(dev, need).first().copied().unwrap_or(ALIGN_BYTES);
        options.push(Option_::AddBootPartition { at_offset: at });
        options.push(Option_::Reformat);
        detail.push(format!(
            "=> Can CREATE a new boot partition at offset {:.1} MB, KEEPING existing data.",
            at as f64 / 1048576.0
        ));
        return Assessment {
            verdict: Verdict::NonDestructive,
            headline: "Add a boot partition — NO data loss".to_string(),
            detail,
            options,
        };
    }

    // --- 5a. Hết SLOT nhưng CÒN chỗ ⇒ lý do là slot (không phải chỗ) --------
    // Tách nhánh riêng để thông điệp nói ĐÚNG nguyên nhân: người dùng có thể
    // xoá một phân vùng nhỏ để lấy slot, thay vì xoá cả đĩa.
    if !slot_ok && space_ok {
        detail.push(format!(
            "NO SLOTS LEFT ({} entries used) — cannot add a new entry even with {:.1} MB free.",
            used,
            free as f64 / 1048576.0
        ));
        detail.push(
            "You may delete ONE small partition to free a slot, or delete the whole partition table.".to_string(),
        );
        options.push(Option_::Reformat);
        let lost_mb = dev.partitions.iter().map(|p| p.size).sum::<u64>() as f64 / 1048576.0;
        return Assessment {
            verdict: Verdict::Destructive,
            headline: format!(
                "Partition slots exhausted — must delete at least one partition ({lost_mb:.0} MB)"
            ),
            detail,
            options,
        };
    }

    // --- 5. Thiếu chỗ hoặc thiếu slot, nhưng `shrink` có thể cứu ---
    if !space_ok && !dev.shrink_blocked {
        detail
            .push("Can SHRINK the largest partition to free space — no data loss.".to_string());
        if slot_ok {
            options.push(Option_::AddBootPartition { at_offset: 0 });
            options.push(Option_::Reformat);
            return Assessment {
                verdict: Verdict::NonDestructive,
                headline: "Shrink a partition then add boot — NO data loss".to_string(),
                detail,
                options,
            };
        }
        // Hết slot MBR ⇒ phải xoá. GPT thì không bao giờ hết slot trước khi hết chỗ.
        detail.push("But partition slots are exhausted => the partition table must be deleted.".to_string());
    }
    if !space_ok && dev.shrink_blocked {
        detail.push(
            "Cannot shrink: an unmovable file blocks it (measured: exFAT + 8.5 GB ISO)."
                .to_string(),
        );
    }

    // --- 6. Không cứu được ⇒ PHÁ HUỶ (nêu rõ mất gì) ---
    options.push(Option_::Reformat);
    let lost_mb = dev.partitions.iter().map(|p| p.size).sum::<u64>() as f64 / 1048576.0;
    detail.push(format!(
        "The only remaining option: DELETE the partition table — loses {lost_mb:.0} MB of existing data."
    ));
    Assessment {
        verdict: Verdict::Destructive,
        headline: format!("Must DELETE all partitions ({:.0} MB of data)", lost_mb),
        detail,
        options,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(offset: u64, size: u64, index: u32) -> ExistingPartition {
        ExistingPartition { kind: crate::assess::PartKind::Unknown, active: false, 
            offset,
            size,
            index,
        }
    }

    /// Đĩa trắng 32 GB.
    fn blank() -> DeviceSnapshot {
        DeviceSnapshot { sector_size: 0, 
            id: "BLANK".into(),
            path: r"\\.\PhysicalDrive5".into(),
            size: 32 * 1024 * 1024 * 1024,
            vendor: String::new(),
            model: String::new(),
            serial: String::new(),
            removable: true,
            system_disk: false,
            table: TableKind::None,
            partitions: vec![],
            shrink_blocked: false,
            free_in_largest: 0,
            mounted: Vec::new(),
        }
    }

    // ---------- slot ----------

    #[test]
    fn gpt_slot_count_follows_header_value() {
        assert_eq!(free_slots(TableKind::Gpt { entries: 128 }, 3), Some(125));
        assert_eq!(free_slots(TableKind::Gpt { entries: 128 }, 128), Some(0));
    }

    #[test]
    fn mbr_has_four_slots() {
        assert_eq!(free_slots(TableKind::Mbr, 0), Some(4));
        assert_eq!(free_slots(TableKind::Mbr, 4), Some(0));
        // Nhieu hon 4 (extended/logical) khong am => saturating.
        assert_eq!(free_slots(TableKind::Mbr, 6), Some(0));
    }

    #[test]
    fn blank_table_has_unknown_slots() {
        assert_eq!(free_slots(TableKind::None, 0), None);
    }

    // ---------- vùng trống ----------

    #[test]
    fn free_runs_finds_gaps_between_partitions() {
        let d = DeviceSnapshot {
            size: 100 * 1024 * 1024,
            table: TableKind::Gpt { entries: 128 },
            partitions: vec![
                part(1024 * 1024, 10 * 1024 * 1024, 0),
                part(40 * 1024 * 1024, 10 * 1024 * 1024, 1),
            ],
            ..blank()
        };
        // Khoang 11..40 = 29 MB, cuoi 50..99 = 49 MB.
        let runs = free_runs(&d, 20 * 1024 * 1024);
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_eq!(runs[0], 11 * 1024 * 1024);
        assert_eq!(largest_free_run(&d), 49 * 1024 * 1024);
    }

    #[test]
    fn free_runs_rejects_gaps_too_small() {
        let d = DeviceSnapshot {
            size: 100 * 1024 * 1024,
            table: TableKind::Gpt { entries: 128 },
            partitions: vec![part(1024 * 1024, 10 * 1024 * 1024, 0)],
            ..blank()
        };
        // Can 200 MB, dia chi 100 MB.
        assert!(free_runs(&d, 200 * 1024 * 1024).is_empty());
    }

    // ---------- kết luận ----------

    #[test]
    fn blank_disk_is_non_destructive() {
        let a = assess(&blank());
        assert_eq!(a.verdict, Verdict::NonDestructive);
        assert!(a
            .options
            .iter()
            .any(|o| matches!(o, Option_::AddBootPartition { .. })));
    }

    /// Ca **quan trọng nhất**: còn slot + còn chỗ ⇒ thêm được, KHÔNG mất dữ liệu.
    #[test]
    fn free_space_and_slots_is_non_destructive() {
        let d = DeviceSnapshot {
            size: 32 * 1024 * 1024 * 1024,
            table: TableKind::Gpt { entries: 128 },
            partitions: vec![part(1 << 20, 1024 << 20, 0)],
            ..blank()
        };
        let a = assess(&d);
        assert_eq!(a.verdict, Verdict::NonDestructive, "{:?}", a.detail);
        assert!(a.headline.contains("NO data loss"), "{}", a.headline);
    }

    /// Ca **USB thật đã đo**: GPT 128 entry, 3 phân vùng, `shrink` bị chặn,
    /// vùng trống chỉ ~1 MB ⇒ slot thừa KHÔNG cứu được ⇒ phải PHÁ HUỶ.
    ///
    /// Đây là lý do `NonDestructive` phải xét **cả** slot **và** chỗ vật lý.
    #[test]
    fn slots_without_space_is_destructive() {
        let d = DeviceSnapshot { sector_size: 0, 
            id: "3547b724-89e6-407e-a537-b02ac9f20a3e".into(),
            path: r"\\.\PhysicalDrive1".into(),
            size: 30_765_219_840,
            vendor: String::new(),
            model: String::new(),
            serial: String::new(),
            removable: true,
            system_disk: false,
            table: TableKind::Gpt { entries: 128 },
            partitions: vec![
                part(1_048_576, 30_714_881_536, 0),
                part(30_714_867_712, 33_554_432, 1),
                part(30_748_442_624, 15_728_640, 2),
            ],
            shrink_blocked: true,
            free_in_largest: 19 * 1024 * 1024 * 1024,
            mounted: Vec::new(),
        };
        let a = assess(&d);
        assert_eq!(a.verdict, Verdict::Destructive, "{:?}", a.detail);
        assert!(a.headline.contains("DELETE"), "{}", a.headline);
        assert!(
            a.detail
                .iter()
                .any(|s| s.contains("125 free partition slots")),
            "phai noi ro con 125 slot nhung khong du cho: {:?}",
            a.detail
        );
        assert!(
            a.detail.iter().any(|s| s.contains("Cannot shrink")),
            "phai giai thich vi sao shrink hong: {:?}",
            a.detail
        );
    }

    /// MBR hết slot ⇒ phải phá huỷ, dù còn chỗ.
    #[test]
    fn mbr_out_of_slots_is_destructive() {
        let d = DeviceSnapshot {
            size: 32 * 1024 * 1024 * 1024,
            table: TableKind::Mbr,
            partitions: vec![
                part(1 << 20, 100 << 20, 0),
                part(101 << 20, 100 << 20, 1),
                part(201 << 20, 100 << 20, 2),
                part(301 << 20, 100 << 20, 3),
            ],
            ..blank()
        };
        let a = assess(&d);
        assert_eq!(a.verdict, Verdict::Destructive, "{:?}", a.detail);
        assert!(
            a.detail.iter().any(|s| s.contains("NO SLOTS LEFT")),
            "{:?}",
            a.detail
        );
    }

    /// `shrink` được ⇒ vẫn không phá huỷ.
    ///
    /// ⚠️ Lần đầu test này dựng SAI: đĩa 32 GB với phân vùng 30 GB vẫn còn
    /// ~1.9 GB trống ⇒ chỗ đó đủ 64 MB, nên code đi nhánh "thêm trực tiếp"
    /// (đúng). Nay dùng đĩa VỪA KHÍT (phân vùng chiếm gần hết) để buộc phải
    /// đi nhánh `shrink`.
    #[test]
    fn shrinkable_is_non_destructive() {
        let d = DeviceSnapshot {
            size: 10 * 1024 * 1024 * 1024,
            table: TableKind::Gpt { entries: 128 },
            // Chiếm 10 GB - 2 MB: gan nhu het cho.
            partitions: vec![part(1 << 20, 10 * 1024 * 1024 * 1024 - 2 * 1024 * 1024, 0)],
            shrink_blocked: false,
            ..blank()
        };
        let a = assess(&d);
        assert_eq!(a.verdict, Verdict::NonDestructive, "{:?}", a.detail);
        assert!(a.headline.contains("Shrink a partition"), "{}", a.headline);
    }

    // ---------- đĩa hệ thống ----------

    /// Đĩa hệ thống: **không bao giờ** `Reformat`, kể cả khi hết chỗ.
    #[test]
    fn system_disk_never_offers_reformat() {
        let d = DeviceSnapshot {
            system_disk: true,
            table: TableKind::Gpt { entries: 128 },
            partitions: vec![part(1 << 20, 100 << 20, 0)],
            shrink_blocked: true,
            free_in_largest: 40 * 1024 * 1024,
            ..blank()
        };
        let a = assess(&d);
        assert!(
            !a.options.iter().any(|o| matches!(o, Option_::Reformat)),
            "KHONG duoc de xuat Reformat tren dia he thong: {:?}",
            a.options
        );
        assert_eq!(
            a.verdict,
            Verdict::Impossible(
                "not enough space for a sidecar write; and partitions on the system disk must not be deleted".into()
            )
        );
    }

    #[test]
    fn system_disk_with_mounted_volume_offers_sidecar_only() {
        // `OD-171`: dieu kien that cua `Sidecar` la co VOLUME DA GAN con du
        // cho — khong phai `free_in_largest` (chi la con so tong).
        let d = DeviceSnapshot {
            system_disk: true,
            table: TableKind::Gpt { entries: 128 },
            // `CH-1307`: UEFI chi ghi ke len ESP (FAT) — fixture phai la ESP.
            partitions: vec![ExistingPartition {
                kind: PartKind::Esp,
                active: false,
                offset: 0,
                size: 100 << 20,
                index: 0,
            }],
            mounted: vec![MountedVolume { offset: 0,
                mount: r"S:\\".into(),
                free_bytes: 500 * 1024 * 1024,
                label: "ESP".into(),
            }],
            ..blank()
        };
        let a = assess(&d);
        assert_eq!(a.verdict, Verdict::NonDestructive, "{:?}", a.detail);
        assert_eq!(a.options, vec![Option_::Sidecar]);
        assert_eq!(
            best_sidecar_volume(&d).map(|v| v.mount.as_str()),
            Some(r"S:\\")
        );
    }

    /// `CH-1309`: đĩa hệ thống MBR — active là System Reserved không gắn
    /// letter, `C:` đã gắn nhưng không active — vẫn phải có đường BIOS
    /// (đo trên VM Win BIOS/MBR: trước đây `assess` luôn Impossible).
    #[test]
    fn system_disk_mbr_bios_sidecar_via_mounted_volume() {
        let d = DeviceSnapshot {
            system_disk: true,
            table: TableKind::Mbr,
            partitions: vec![
                ExistingPartition {
                    kind: PartKind::BasicData,
                    active: true,
                    offset: 1 << 20,
                    size: 500 << 20,
                    index: 0,
                },
                ExistingPartition {
                    kind: PartKind::BasicData,
                    active: false,
                    offset: (501 << 20),
                    size: 40_000 << 20,
                    index: 1,
                },
            ],
            mounted: vec![MountedVolume {
                offset: 501 << 20,
                mount: "C:\\".into(),
                free_bytes: 20_000_000_000,
                label: "Windows".into(),
            }],
            ..blank()
        };
        let a = assess(&d);
        assert_eq!(a.verdict, Verdict::NonDestructive, "{:?}", a.detail);
        assert_eq!(a.options, vec![Option_::Sidecar]);
        assert_eq!(
            best_sidecar_volume_fw(&d, crate::bootplan::Firmware::Bios)
                .map(|v| v.mount.as_str()),
            Some("C:\\")
        );
    }

    #[test]
    fn system_disk_free_in_largest_alone_is_not_enough() {
        // Cung con so do nhung KHONG co volume da gan ⇒ khong ghi ke duoc.
        // Day chinh la loi `OD-170`: GUI doc `free_in_largest` roi tuong la du.
        let d = DeviceSnapshot {
            system_disk: true,
            table: TableKind::Gpt { entries: 128 },
            partitions: vec![part(1 << 20, 100 << 20, 0)],
            free_in_largest: 500 * 1024 * 1024,
            ..blank()
        };
        let a = assess(&d);
        assert!(
            matches!(a.verdict, Verdict::Impossible(_)),
            "{:?}",
            a.verdict
        );
        assert!(best_sidecar_volume(&d).is_none());
    }

    // ---------- hằng số ----------

    #[test]
    fn boot_partition_is_64_mib() {
        assert_eq!(BOOT_PARTITION_BYTES, 64 * 1024 * 1024);
        // Du cho: GRUB2 UEFI ~5MB + i386-pc ~3.6MB (Legacy) + core.img + iso.
        // 64MB la dieu kien CHOT o OD-133; ghim bang hang so o tren.
        // (Bo assert so sanh vi la hằng số — clippy bao "constant value".)
    }
}
