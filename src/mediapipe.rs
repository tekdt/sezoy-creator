//! `mediapipe.rs` — **luồng ghi media HOÀN CHỈNH**, một chỗ duy nhất.
//!
//! # Vì sao module này tồn tại (`OD-158`)
//!
//! Ba mảnh đã có nhưng **rời nhau**, và chưa mảnh nào được gọi từ đường sản
//! xuất:
//!
//! | Mảnh | Trước đây | Vấn đề |
//! |---|---|---|
//! | [`crate::datafs`] | chỉ test gọi | 6 định dạng đã sạch nhưng **không ai dùng** |
//! | [`crate::workflow`] | chỉ test gọi | không có tiến độ thật cho GUI |
//! | [`crate::drivemount`] | chỉ `examples/` gọi | gán ký tự nằm ngoài luồng |
//!
//! Module này nối chúng lại thành **một** hàm [`tao_media`], và **mọi** chỗ ghi
//! media (CLI, GUI, harness) gọi đúng hàm đó.
//!
//! # Ba chốt chống tái diễn lỗi
//!
//! 1. **`DataFs` là tham số bắt buộc**, không có giá trị mặc định ⇒ muốn định
//!    dạng DATA thì phải nghĩ tới nó.
//! 2. **Phân vùng DATA luôn được tạo bảng phân vùng** ⇒ không còn khả năng
//!    "quên" DATA (usb 4 GB chỉ có ESP — lỗi `OD-158`).
//! 3. **`TheoDoi` là tham số bắt buộc** ⇒ mọi luồng đều báo tiến độ; GUI không
//!    phải tự dò trạng thái.
//!
//! # Bố cục (đúng `OD-150`, đã boot thật cả UEFI và Legacy)
//!
//! ```text
//! #1 ESP   64 MiB   FAT32   (firmware UEFI đọc)
//! #2 DATA  phần còn lại      `DataFs` người dùng chọn
//! ```
//!
//! `OD-150` đo được bố cục 3 phân vùng (ESP / BIOS Boot / DATA) khi cần GRUB
//! BIOS trên **GPT**. Ở đây để **2** phân vùng và nhúng GRUB BIOS vào vùng MBR
//! (MBR gap) — cách này khớp với media 2 phân vùng đã boot thật, và chừa nhiều
//! chỗ nhất cho dữ liệu.
//!
//! # Không gán ký tự ổ đĩa (owner, `OD-147`)
//!
//! Suốt quá trình ghi, phân vùng **không** có ký tự: mọi byte đi qua
//! [`VungPhanVung`] theo **offset tuyệt đối**. Ký tự chỉ được bàn tới ở bước
//! cuối, và kể cả bước đó cũng **chờ kernel tự gán** trước (`dam_bao_ky_tu`).

use std::io::{Read, Seek, SeekFrom, Write};

use crate::datafs::{self, DataFs};
use crate::ghidja::{VungPhanVung, PHAN_VUNG_BOOT_BYTES};
use crate::sector::SectorSize;
use crate::table::{self, MbrEntry, TableKind};
use crate::workflow::{Chay, GiaiDoan, TheoDoi, WorkflowError};

/// Kích thước sector của USB mass storage — chuẩn phổ biến nhất.
///
/// Dùng [`SectorSize`] thay vì số trần để mọi phép tính đi qua một chỗ.
pub const SECTOR: SectorSize = SectorSize::S512;

/// Cấu hình một lần ghi media.
#[derive(Debug, Clone)]
pub struct YeuCauMedia<'a> {
    /// Đường dẫn thiết bị đã qua cổng an toàn (`\\.\PhysicalDriveN` hoặc `/dev/sdX`).
    pub device: &'a str,
    /// Tổng số byte của thiết bị — người gọi **phải** lấy từ hệ điều hành, không
    /// tự đoán (`seek(End)` hỏng trên thiết bị vật lý Windows, `OD-151`).
    pub total_byte: u64,
    /// Loại bảng phân vùng người dùng chọn (`OD-151`: "không phải máy nào cũng
    /// boot được cố định GPT hoặc MBR").
    pub table: TableKind,
    /// Định dạng cho phân vùng DATA — **bắt buộc**, không có mặc định.
    pub determine_form_data: DataFs,
    /// Nhãn volume của phân vùng DATA.
    pub label_data: &'a str,
    /// Nội dung đưa vào phân vùng ESP (đường dẫn dùng `/`, xem [`crate::mkmedia`]).
    pub file_boot: &'a [(String, Vec<u8>)],
    /// `true` ⇒ bước cuối bảo đảm DATA có ký tự ổ (chỉ Windows).
    pub need_ky_tu: bool,
    /// Đường dẫn thiết bị **đã đóng handle**, dùng để dò volume ở bước cuối.
    ///
    /// `None` (mặc định về mặt logic) ⇒ bỏ qua bước gán ký tự. Phải là `None`
    /// khi handle còn mở, vì Windows chưa cập nhật bảng phân vùng (`OD-151`).
    pub device_bi_de_assign_ky_tu: Option<&'a str>,
    /// `core.img` cho nhánh Legacy (bắt buộc khi ghi **MBR** mà muốn boot BIOS).
    ///
    /// Nhúng vào "MBR gap" (LBA 1..2047, trước ESP @2048). `None` ⇒ bỏ qua
    /// nhánh Legacy (media vẫn boot UEFI). Không dùng cho GPT ở đây.
    pub core_img: Option<&'a [u8]>,
    /// `boot.img` 440 byte của GRUB2 i386-pc — phần mã boot cho MBR sector 0.
    ///
    /// `None` ⇒ bước nhúng Legacy bị bỏ (không có mã boot thì BIOS không nạp).
    pub boot_img_440: Option<&'a [u8]>,
    /// Kích thước sector vật lý/logic của thiết bị (`CH-1301`). `0` = không đo
    /// được (đường test cũ) ⇒ coi như 512. Khác 512 ⇒ **từ chối** ở
    /// `create_media`: toàn bộ phép tính LBA/GPT của module này neo ở 512.
    pub sector_size: u64,
}

/// Kết quả một lần ghi — đủ để kiểm mà không phải mở lại thiết bị.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KetQuaMedia {
    /// Bảng phân vùng đã ghi.
    pub table: TableKind,
    /// Byte đầu / kích thước phân vùng ESP.
    pub esp_offset: u64,
    pub esp_bytes: u64,
    /// Byte đầu / kích thước phân vùng DATA.
    pub data_offset: u64,
    pub data_bytes: u64,
    /// Số file / tổng byte đã ghi vào ESP.
    pub so_file: usize,
    pub byte_boot: u64,
    /// Định dạng đã áp cho DATA.
    pub determine_form_data: DataFs,
    /// Ghi chú bước gán ký tự ổ (rỗng nếu bỏ qua).
    pub report_ky_tu: String,
}

impl KetQuaMedia {
    /// Kết quả của đường `Sidecar` (`OD-171`): KHÔNG có bảng phân vùng trên
    /// thiết bị, chỉ có `so_file` file đã chép vào `mount`.
    pub fn sidecar(mount: &str, so_file: usize) -> Self {
        KetQuaMedia {
            // `Sidecar` KHONG dung bang phan vung; `table` o day chi la gia
            // tri dien cho, khong duoc doc de quyet dinh gi.
            table: TableKind::Mbr,
            esp_offset: 0,
            esp_bytes: 0,
            data_offset: 0,
            data_bytes: 0,
            so_file,
            byte_boot: 0,
            determine_form_data: DataFs::Raw,
            report_ky_tu: format!("sidecar write to {mount}"),
        }
    }
}

/// **Tạo media hoàn chỉnh** trên thiết bị: bảng phân vùng + ESP + DATA.
///
/// Đây là **hàm duy nhất** sản xuất được gọi. Mọi bước đều báo tiến độ qua
/// `theo_doi`, và mỗi bước kiểm huỷ trước khi làm.
///
/// ## Không tự chọn thiết bị
///
/// Hàm này **không** kiểm tra "đây có phải USB không", "có phải đĩa hệ thống
/// không" — việc đó thuộc [`crate::device::plan_write`] +
/// [`crate::writer::final_gate`]. Nó chỉ từ chối hai thứ chắc chắn sai: đường
/// dẫn rỗng, và thiết bị nhỏ hơn mức tối thiểu.
pub fn create_media<D, T>(
    device: &mut D,
    yeu_require: &YeuCauMedia<'_>,
    follow_rename: &mut T,
) -> Result<KetQuaMedia, WorkflowError>
where
    D: Read + Write + Seek,
    T: TheoDoi,
{
    let mut chay = Chay::moi(follow_rename);
    check_request(yeu_require, &mut chay)?;

    let ss = SECTOR.bytes() as u64;
    // `CH-1301`: đĩa sector 4K (Advanced Format) — GPT/LBA trong module neo ở
    // 512. Đo được khác 512 phải dừng thẳng, không tính sai lặng lẽ.
    if yeu_require.sector_size != 0 && yeu_require.sector_size != ss {
        return Err(WorkflowError::GiaiDoanThatBai {
            phase: GiaiDoan::KiemTraThietBi,
            reason_do: format!(
                "device sector size is {} B (this build supports 512 B only)",
                yeu_require.sector_size
            ),
        });
    }
    let n_sector = yeu_require.total_byte / ss;

    // ---------- 1. Kiểm thiết bị ----------
    chay.enter(GiaiDoan::KiemTraThietBi)?;
    let esp_n = PHAN_VUNG_BOOT_BYTES / ss;
    // GPT cần phân vùng **BIOS Boot** riêng cho nhánh Legacy (GPT không có
    // "MBR gap"). Chèn nó trước ESP: BIOS Boot @2048 (1 MiB), ESP @4096.
    // MBR không cần (dùng gap) ⇒ giữ ESP @2048 như cũ.
    let co_legacy_gpt = yeu_require.table == TableKind::Gpt
        && yeu_require.core_img.is_some()
        && yeu_require.boot_img_440.is_some();
    let bios_n = (crate::legacy::BIOS_BOOT_BYTES / ss).max(2048); // >= 1 MiB
    let (bios_lba, esp_lba) = if co_legacy_gpt {
        (2048u64, 2048 + bios_n)
    } else {
        (0u64, 2048u64) // bios_lba=0 nghĩa là không có phân vùng BIOS Boot
    };
    let data_lba = esp_lba + esp_n;
    // `CH-1303`: chừa đuôi đĩa theo ĐÚNG kích thước bảng dự phòng.
    //
    // GPT dùng 32 sector cho bảng entry dự phòng (LBA n-33..n-2) + 1 sector
    // header dự phòng (LBA n-1) ⇒ DATA **phải** kết thúc ở `last_usable_lba`
    // = n-34. Trước đây chỉ trừ 1 sector, nên phân vùng DATA phủ lên bảng dự
    // phòng: NTFS/exFAT ghi backup boot sector ở cuối phân vùng sẽ xoá entry
    // dự phòng và làm GPT không còn hợp lệ (`last_usable_lba` cũng bị vi phạm).
    let tail = if yeu_require.table == TableKind::Gpt {
        33u64
    } else {
        1u64
    };
    let data_n =
        n_sector
            .checked_sub(data_lba + tail)
            .ok_or_else(|| WorkflowError::GiaiDoanThatBai {
                phase: GiaiDoan::KiemTraThietBi,
                reason_do: format!(
                    "device {n_sector} sectors, not enough for ESP {esp_n} + DATA + {tail} tail sectors",
                ),
            })?;
    let data_bytes = data_n * ss;
    chay.ghi_chu(format!(
        "layout: {} table, ESP {} bytes @ {}, DATA {} bytes @ {}, {} sector(s) x {} B",
        yeu_require.table,
        esp_n * ss,
        esp_lba * ss,
        data_bytes,
        data_lba * ss,
        n_sector,
        ss
    ))?;
    chay.finish_phase()?;

    // ---------- 2. Khoá volume (do tầng trên làm) ----------
    // Tầng gọi đã khoá/dismount trước khi mở handle; ở đây chỉ báo tiến độ để
    // thanh chạy không bị hụt một đoạn.
    chay.enter(GiaiDoan::KhoaVolume)?;
    chay.finish_phase()?;

    // ---------- 3. Xoá dấu bảng phân vùng cũ ----------
    chay.enter(GiaiDoan::DonSach)?;
    erase_start_table_old(device, n_sector, ss)?;
    chay.finish_phase()?;

    // ---------- 4. Bảng phân vùng ----------
    chay.enter(GiaiDoan::GhiBangPhanVung)?;
    let table = write_table(
        device,
        yeu_require.table,
        yeu_require.determine_form_data,
        esp_lba,
        esp_n,
        data_lba,
        data_n,
        n_sector,
        bios_lba,
        bios_n,
    )?;
    chay.finish_phase()?;

    // ---------- 5+6. ESP: dựng FAT16 bằng `mkmedia`, ghi MỘT lần ----------
    //
    // ⚠️ SỬA 2026-12-01: ESP giờ do `mkmedia::build_fat16` dựng (boot sector
    // `SEZOY`, spc 4), KHÔNG qua `fatfs` (OEM `MSWIN4.1`, FAT32). Ánh đã đo
    // PASS dùng FAT16 của mkmedia; BIOS GRUB trên GPT không đọc được FAT32 của
    // fatfs (so byte 2 ESP). Đây cũng gộp `.`/`..` đúng đặc tả sẵn (mkmedia đã
    // kiểm byte-exact), bỏ được bước fatfix.
    chay.enter(GiaiDoan::DinhDangESP)?;
    let mf: Vec<crate::mkmedia::MediaFile> = yeu_require
        .file_boot
        .iter()
        .map(|(p, b)| crate::mkmedia::MediaFile::new(p.clone(), b.clone()))
        .collect();
    let fat_img = crate::mkmedia::build_fat16(PHAN_VUNG_BOOT_BYTES, &mf).map_err(|e| {
        WorkflowError::GiaiDoanThatBai {
            phase: GiaiDoan::DinhDangESP,
            reason_do: format!("use FAT16 for the ESP: {e}"),
        }
    })?;
    let (so_file, byte_boot) = (yeu_require.file_boot.len(), fat_img.len() as u64);
    chay.ghi_chu(format!(
        "boot files: {} file(s), FAT16 image {} bytes",
        so_file, byte_boot
    ))?;
    chay.finish_phase()?;
    chay.enter(GiaiDoan::GhiNoiDungBoot)?;
    {
        device.seek(SeekFrom::Start(esp_lba * ss)).map_err(|e| error_io(GiaiDoan::GhiNoiDungBoot, e))?;
        device.write_all(&fat_img).map_err(|e| error_io(GiaiDoan::GhiNoiDungBoot, e))?;
    }
    chay.finish_phase()?;
    // (không còn bước 6 riêng — đã ghi ở trên)


    // ---------- 7. GRUB BIOS ----------
    // Media ở đây dùng bảng do ta tự ghi; phần nhúng GRUB BIOS nằm ở
    // [`crate::legacy`] và được tầng gọi thực hiện với `core.img` cụ thể.
    chay.enter(GiaiDoan::NhungGrubBios)?;
    // MBR: `core.img` vào "MBR gap" (LBA 1..2047), `boot.img` 440 B vào LBA 0.
    // GPT: phân vùng BIOS Boot riêng do `write_gpt` tạo — nhúng ở đó (chưa nối).
    if let (Some(core), Some(boot440)) = (yeu_require.core_img, yeu_require.boot_img_440) {
        chay.ghi_chu(format!(
            "GRUB BIOS: core.img {} bytes, boot.img 440 B, {} table",
            core.len(),
            yeu_require.table
        ))?;
        match yeu_require.table {
            TableKind::Mbr => nhung_grub_bios_mbr(device, core, boot440, ss)?,
            TableKind::Gpt if bios_lba != 0 => {
                nhung_grub_bios_gpt(device, core, boot440, bios_lba, bios_n, ss)?
            }
            _ => {}
        }
    } else {
        chay.ghi_chu("GRUB BIOS: skipped (no core.img)")?;
    }
    chay.finish_phase()?;

    // ---------- 8. Định dạng DATA — DISPATCH theo lựa chọn ----------
    chay.enter(GiaiDoan::DinhDangData)?;
    chay.ghi_chu(format!(
        "data: {} bytes @ {}, {}, label {}",
        data_bytes,
        data_lba * ss,
        yeu_require.determine_form_data,
        yeu_require.label_data
    ))?;
    determine_form_region(
        device,
        data_lba * ss,
        data_bytes,
        yeu_require.determine_form_data,
        yeu_require.label_data,
    )?;
    chay.finish_phase()?;

    // ---------- 9. Nhả handle ----------
    chay.enter(GiaiDoan::NhaHandle)?;
    device
        .flush()
        .map_err(|e| WorkflowError::GiaiDoanThatBai {
            phase: GiaiDoan::NhaHandle,
            reason_do: format!("flush: {e}"),
        })?;
    chay.finish_phase()?;

    // ---------- 10. Ký tự ổ (chỉ Windows; chờ kernel trước) ----------
    //
    // ⚠️ **Handle phải đóng trước bước này** (`OD-151`): khi handle còn mở,
    // Windows **chưa cập nhật bảng phân vùng** nên `volume_tren_dia` trả
    // **0 volume**. Vì vậy tầng gọi truyền `thiet_bi` ĐÃ ĐÓNG bằng `None`;
    // ta chỉ dò khi có đường dẫn và bước này thật sự cần ký tự.
    chay.enter(GiaiDoan::GanKyTu)?;
    let mut report_ky_tu = String::new();
    if yeu_require.need_ky_tu {
        if let Some(dd) = yeu_require.device_bi_de_assign_ky_tu {
            report_ky_tu = assign_ky_tu_for_data(
                dd,
                yeu_require.determine_form_data == DataFs::Raw,
                esp_lba * ss,
                data_lba * ss,
            );
            if !report_ky_tu.trim().is_empty() {
                chay.ghi_chu(format!("drive letter: {}", report_ky_tu.trim()))?;
            }
        }
    }
    chay.finish_phase()?;

    chay.enter(GiaiDoan::HoanTat)?;
    Ok(KetQuaMedia {
        table,
        esp_offset: esp_lba * ss,
        esp_bytes: PHAN_VUNG_BOOT_BYTES,
        data_offset: data_lba * ss,
        data_bytes,
        so_file,
        byte_boot,
        determine_form_data: yeu_require.determine_form_data,
        report_ky_tu,
    })
}

/// Phân loại một volume theo offset byte đầu của nó (`CH-1299`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoaiVolume {
    Esp,
    Data,
    Khac,
}

/// Nhận diện ESP/DATA theo **offset thật** trên đĩa (thay thứ tự liệt kê volume).
fn phan_loai_volume(offset: u64, esp_offset: u64, data_offset: u64) -> LoaiVolume {
    if offset == esp_offset {
        LoaiVolume::Esp
    } else if offset == data_offset {
        LoaiVolume::Data
    } else {
        LoaiVolume::Khac
    }
}

/// Gán ký tự cho **phân vùng DATA**, gỡ ký tự của ESP.
///
/// ## Quy tắc (owner, `OD-151`)
///
/// * ESP **không** được có ký tự — firmware đọc nó, người dùng không cần thấy.
/// * DATA **được** có ký tự, nhưng **chờ kernel tự gán trước**; chỉ tự gán khi
///   quá hạn.
///
/// ## Nhận diện ESP/DATA theo offset (`CH-1299`)
///
/// Trước đây phân biệt bằng **thứ tự liệt kê volume** (`vols[0]` = ESP) — thứ tự
/// của `FindFirstVolumeW` không được đảm bảo theo offset, và từ khi layout GPT
/// có phân vùng BIOS Boot ở slot 0 thì ESP không còn chắc chắn đứng đầu danh
/// sách: ESP bị xử lý như DATA và được gán ký tự. Nay đối chiếu **offset byte
/// đầu extent** của volume với offset ESP/DATA đã tạo; volume khác (BIOS Boot)
/// bỏ qua hoàn toàn. DATA xử lý trước, ESP gỡ ký tự **sau cùng** và thử lại
/// tới hạn chờ để kernel không gán lại sau khi gỡ.
#[cfg(windows)]
fn assign_ky_tu_for_data(
    device: &str,
    data_raw: bool,
    esp_offset: u64,
    data_offset: u64,
) -> String {
    use crate::drivemount;
    use crate::volumelock;

    // `PhysicalDriveN` → số đĩa.
    let so = match device.rsplit("PhysicalDrive").next() {
        Some(s) => match s.parse::<u32>() {
            Ok(n) => n,
            Err(_) => return format!("cannot read the disk number from {device}"),
        },
        None => return format!("path is not a PhysicalDrive: {device}"),
    };

    let vols = match volumelock::volumes_on_disk_with_offset(so) {
        Ok(v) => v,
        Err(e) => return format!("liet ke volume: {e}"),
    };
    if vols.is_empty() {
        return "kernel has not updated the partition table (0 volumes)".into();
    }

    let mut write_subject = Vec::new();
    // DATA trước: chờ kernel tự gán, chỉ tự gán khi quá hạn.
    for (v, off) in &vols {
        if phan_loai_volume(*off, esp_offset, data_offset) == LoaiVolume::Data {
            let kq = drivemount::ensure_drive_letter(v, drivemount::CHO_TOI_DA);
            write_subject.push(format!(
                "DATA{}: {kq}",
                if data_raw { " (RAW, not formatted)" } else { "" }
            ));
        }
    }
    // ESP sau cùng: gỡ mọi ký tự kernel đã gán, thử lại tới hạn chờ — gỡ trong
    // lúc kernel còn đang rescan có thể bị gán lại ngay sau đó.
    for (v, off) in &vols {
        if phan_loai_volume(*off, esp_offset, data_offset) == LoaiVolume::Esp {
            write_subject.push(go_ky_tu_esp(v));
        }
    }
    write_subject.join("; ")
}

/// Gỡ ký tự của ESP, thử lại tới hạn `CHO_TOI_DA` (`CH-1299`).
#[cfg(windows)]
fn go_ky_tu_esp(volume: &str) -> String {
    use crate::drivemount;

    let deadline = std::time::Instant::now() + drivemount::CHO_TOI_DA;
    loop {
        match drivemount::drive_letter_of(volume) {
            None => return "ESP: khong co ky tu".into(),
            Some(kt) => match drivemount::remove_drive_letter(volume) {
                Ok(n) => {
                    if drivemount::drive_letter_of(volume).is_none() {
                        return format!("ESP: go {kt}: ({n} diem)");
                    }
                }
                Err(e) => {
                    if std::time::Instant::now() >= deadline {
                        return format!("ESP: remove {kt}: failed ({e})");
                    }
                }
            },
        }
        if std::time::Instant::now() >= deadline {
            let con = drivemount::drive_letter_of(volume);
            return format!("ESP: van con ky tu {con:?} sau khi go (can kiem tra lai)");
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

#[cfg(not(windows))]
fn assign_ky_tu_for_data(_device_bi: &str, _data_raw: bool, _esp_offset: u64, _data_offset: u64) -> String {
    // Linux/macOS: kernel tu gan theo `/etc/fstab`/`udisks`; khong co API
    // tuong duong va khong can.
    "not needed on this platform".into()
}

/// Kiểm yêu cầu **trước khi chạm một byte nào**.
fn check_request(y: &YeuCauMedia<'_>, chay: &mut Chay<'_>) -> Result<(), WorkflowError> {
    chay.enter(GiaiDoan::KiemTraThietBi)?;
    if y.device.is_empty() {
        return Err(WorkflowError::GiaiDoanThatBai {
            phase: GiaiDoan::KiemTraThietBi,
            reason_do: "empty device path".into(),
        });
    }
    // Phải đủ chỗ cho ESP + DATA + sector cuối. `PHAN_VUNG_BOOT_BYTES` tính
    // theo sector 512 cố định của USB mass storage.
    let toi_thieu = PHAN_VUNG_BOOT_BYTES + SECTOR.bytes_u64() * 4096;
    if y.total_byte < toi_thieu {
        return Err(WorkflowError::GiaiDoanThatBai {
            phase: GiaiDoan::KiemTraThietBi,
            reason_do: format!(
                "device {} bytes < minimum {} bytes",
                y.total_byte, toi_thieu
            ),
        });
    }
    Ok(())
}

/// Ghi 0 vào **đầu** và **cuối** đĩa để dấu bảng phân vùng cũ không còn.
///
/// Không xoá cả đĩa: USB 32 GB thì quá chậm và không cần — chỉ cần xoá nơi
/// firmware và hệ điều hành **đọc** bảng phân vùng (`OD-151`, `wipe.rs`).
fn erase_start_table_old<D: Read + Write + Seek>(
    d: &mut D,
    n_sector: u64,
    ss: u64,
) -> Result<(), WorkflowError> {
    let not = vec![0u8; (ss * 34) as usize];
    d.seek(SeekFrom::Start(0))
        .map_err(|e| error_io(GiaiDoan::DonSach, e))?;
    d.write_all(&not)
        .map_err(|e| error_io(GiaiDoan::DonSach, e))?;
    let end = (n_sector.saturating_sub(34)) * ss;
    d.seek(SeekFrom::Start(end))
        .map_err(|e| error_io(GiaiDoan::DonSach, e))?;
    d.write_all(&not)
        .map_err(|e| error_io(GiaiDoan::DonSach, e))?;
    Ok(())
}

fn error_io(g: GiaiDoan, e: std::io::Error) -> WorkflowError {
    WorkflowError::GiaiDoanThatBai {
        phase: g,
        reason_do: e.to_string(),
    }
}

/// Nhúng GRUB2 i386-pc vào **MBR gap** (LBA 1..2047) cho nhánh Legacy.
///
/// `boot.img` (440 B) vào LBA 0 với `kernel_sector=1`; `core.img` từ LBA 1,
/// blocklist `start=2` (phần còn lại ngay sau diskboot). Giữ nguyên bảng phân
/// vùng MBR đã ghi (`440..512`). Dùng lại `legacy::patch_boot_img/patch_blocklist`.
///
/// ⚠️ Đây là đường MBR; trên GPT dùng phân vùng BIOS Boot (chưa nối ở đây).
fn nhung_grub_bios_mbr<D: Read + Write + Seek>(
    d: &mut D,
    core: &[u8],
    boot440: &[u8],
    ss: u64,
) -> Result<(), WorkflowError> {
    let g = GiaiDoan::NhungGrubBios;
    let core_sectors = (core.len() as u64).div_ceil(ss);
    // Phải vừa gap: LBA 1..2047 = 2047 sector.
    if core_sectors > 2046 {
        return Err(WorkflowError::GiaiDoanThatBai {
            phase: g,
            reason_do: format!("core.img {core_sectors} sector — vuot MBR gap (2046)"),
        });
    }
    // 1. Ghi core.img từ LBA 1 (đã pad cho tròn sector).
    let mut core_pad = core.to_vec();
    core_pad.resize((core_sectors * ss) as usize, 0);
    d.seek(SeekFrom::Start(ss)).map_err(|e| error_io(g, e))?;
    d.write_all(&core_pad).map_err(|e| error_io(g, e))?;

    // 2. Đọc bảng phân vùng hiện có (440..512) để giữ lại.
    let mut mbr = [0u8; 512];
    d.seek(SeekFrom::Start(0)).map_err(|e| error_io(g, e))?;
    d.read_exact(&mut mbr).map_err(|e| error_io(g, e))?;
    let mbr_goc = &mbr[440..512];

    // 3. MBR sector 0: 440 byte mã boot + kernel_sector=1 + giữ bảng phân vùng
    //    + chữ ký 55AA. (Tự ghép; `patch_boot_img` cần boot.img đủ 512 B, ta
    //    chỉ có 440 B mã boot.)
    let mut s0 = [0u8; 512];
    s0[..440].copy_from_slice(boot440);
    s0[0x5C..0x60].copy_from_slice(&1u32.to_le_bytes()); // kernel_sector = 1
    s0[0x60..0x64].copy_from_slice(&0u32.to_le_bytes()); // high = 0
    s0[0x64] = 0xFF; // boot_drive = firmware
    s0[440..512].copy_from_slice(mbr_goc);
    s0[510] = 0x55;
    s0[511] = 0xAA;
    d.seek(SeekFrom::Start(0)).map_err(|e| error_io(g, e))?;
    d.write_all(&s0).map_err(|e| error_io(g, e))?;
    Ok(())
}

/// Nhúng GRUB2 i386-pc vào **phân vùng BIOS Boot** (GPT) cho nhánh Legacy.
///
/// Khác MBR: `core.img` nằm trong phân vùng BIOS Boot (`bios_lba`), không phải
/// "MBR gap". `boot.img` (440 B) vào sector 0 với `kernel_sector = bios_lba`,
/// blocklist trong `core.img` phải trỏ `bios_lba + 1` (phần core tiếp theo).
/// Giữ nguyên PMBR (bảng `0xEE`) đã ghi.
fn nhung_grub_bios_gpt<D: Read + Write + Seek>(
    d: &mut D,
    core: &[u8],
    boot440: &[u8],
    bios_lba: u64,
    bios_n: u64,
    ss: u64,
) -> Result<(), WorkflowError> {
    let g = GiaiDoan::NhungGrubBios;
    let core_sectors = (core.len() as u64).div_ceil(ss);
    // `CH-1303`: `core.img` phải nằm TRỌN trong phân vùng BIOS Boot. Không có
    // chốt này thì core lớn hơn 1 MiB sẽ tràn sang ESP (ngay sau BIOS Boot) và
    // phá nội dung boot vừa ghi.
    if core_sectors > bios_n {
        return Err(WorkflowError::GiaiDoanThatBai {
            phase: g,
            reason_do: format!(
                "core.img {core_sectors} sectors exceeds the BIOS Boot partition ({bios_n} sectors)"
            ),
        });
    }
    // Blocklist: `start = bios_lba + 1`, `len = core_sectors` (đoạn còn lại).
    let mut core_pad = core.to_vec();
    core_pad.resize((core_sectors * ss) as usize, 0);
    if core_pad.len() >= 0x1FE {
        // diskboot blocklist @0x1F4 (start 4B, high 4B) + len 2B @0x1FC.
        core_pad[0x1F4..0x1F8].copy_from_slice(&((bios_lba + 1) as u32).to_le_bytes());
        core_pad[0x1F8..0x1FC].copy_from_slice(&0u32.to_le_bytes());
        // ⚠️ `len` = TỔNG sector core (gồm sector diskboot), khớp công thức ảnh
        // đã đo PASS (`examples/dual-sb-img`: `core.len()/512`), KHÔNG trừ 1.
        let len = core_sectors.min(u16::MAX as u64) as u16;
        core_pad[0x1FC..0x1FE].copy_from_slice(&len.to_le_bytes());
    }
    // Ghi core.img vào đầu phân vùng BIOS Boot.
    d.seek(SeekFrom::Start(bios_lba * ss))
        .map_err(|e| error_io(g, e))?;
    d.write_all(&core_pad).map_err(|e| error_io(g, e))?;

    // Sector 0: boot.img[0..440] + kernel_sector=bios_lba + PMBR + 55AA.
    let mut mbr = [0u8; 512];
    d.seek(SeekFrom::Start(0)).map_err(|e| error_io(g, e))?;
    d.read_exact(&mut mbr).map_err(|e| error_io(g, e))?;
    let pmbr = &mbr[440..512];
    let mut s0 = [0u8; 512];
    s0[..440].copy_from_slice(boot440);
    s0[0x5C..0x60].copy_from_slice(&((bios_lba & 0xFFFF_FFFF) as u32).to_le_bytes());
    s0[0x60..0x64].copy_from_slice(&((bios_lba >> 32) as u32).to_le_bytes());
    s0[0x64] = 0xFF;
    s0[440..512].copy_from_slice(pmbr);
    s0[510] = 0x55;
    s0[511] = 0xAA;
    d.seek(SeekFrom::Start(0)).map_err(|e| error_io(g, e))?;
    d.write_all(&s0).map_err(|e| error_io(g, e))?;
    Ok(())
}

/// Ghi bảng phân vùng (GPT hoặc MBR) với **đúng hai** phân vùng: ESP + DATA.
///
/// ## Vì sao tự ghi thay vì dùng `gptman`
///
/// `gptman::GPT::new_from` gọi `seek(SeekFrom::End(0))`, mà Windows **từ chối**
/// trên `\\.\PhysicalDriveN` (`os error 1`, `OD-151`). Người gọi đã biết độ dài
/// thiết bị nên không cần dò lại; tự dựng header tránh hẳn lời gọi đó và cho
/// phép ghi **qua** [`VungPhanVung`]/bộ đệm sector.
/// Mã loại MBR cho phân vùng DATA theo filesystem (`CH-1301`) — trước đây luôn
/// `0x07` kể cả khi DATA là ext4/HFS+ (Windows/Linux đọc sai loại).
fn mbr_type_for_data(fs: DataFs) -> u8 {
    match fs {
        DataFs::Fat32 => table::mbr_type::FAT32_LBA,
        DataFs::Ext4 => table::mbr_type::LINUX_FS,
        DataFs::HfsPlus => table::mbr_type::MAC_HFS,
        // RAW: chưa định dạng — giữ Basic Data trung tính như trước.
        DataFs::Exfat | DataFs::Ntfs | DataFs::Apfs | DataFs::Raw => {
            table::mbr_type::BASIC_DATA
        }
    }
}

/// GUID loại GPT cho phân vùng DATA theo filesystem (`CH-1301`).
fn gpt_type_for_data(fs: DataFs) -> [u8; 16] {
    match fs {
        DataFs::Ext4 => table::gpt::LINUX_FS_TYPE,
        DataFs::HfsPlus => table::gpt::HFS_TYPE,
        DataFs::Fat32 | DataFs::Exfat | DataFs::Ntfs | DataFs::Apfs | DataFs::Raw => {
            table::gpt::BASIC_DATA_TYPE
        }
    }
}

fn write_table<D: Read + Write + Seek>(
    d: &mut D,
    loai: TableKind,
    data_fs: DataFs,
    esp_lba: u64,
    esp_n: u64,
    data_lba: u64,
    data_n: u64,
    n_sector: u64,
    bios_lba: u64,
    bios_n: u64,
) -> Result<TableKind, WorkflowError> {
    let g = GiaiDoan::GhiBangPhanVung;
    match loai {
        TableKind::Mbr => {
            // MBR chỉ chứa được LBA 32-bit; vượt thì báo rõ thay vì cắt cụt.
            if data_lba + data_n > u32::MAX as u64 {
                return Err(WorkflowError::GiaiDoanThatBai {
                    phase: g,
                    reason_do: "MBR supports only 32-bit LBA — device too large, choose GPT".into(),
                });
            }
            let mut e1 = MbrEntry::inside();
            e1.boot = 0x80; // active — BIOS cần
            e1.loai = table::mbr_type::ESP;
            e1.lba = esp_lba as u32;
            e1.so = esp_n as u32;
            let mut e2 = MbrEntry::inside();
            e2.loai = mbr_type_for_data(data_fs);
            e2.lba = data_lba as u32;
            e2.so = data_n as u32;
            let mbr = table::build_mbr(&[e1, e2]).map_err(|e| WorkflowError::GiaiDoanThatBai {
                phase: g,
                reason_do: e,
            })?;
            d.seek(SeekFrom::Start(0)).map_err(|e| error_io(g, e))?;
            d.write_all(&mbr).map_err(|e| error_io(g, e))?;
        }
        TableKind::Gpt => {
            write_gpt(
                d,
                data_fs,
                esp_lba,
                esp_n,
                data_lba,
                data_n,
                n_sector,
                bios_lba,
                bios_n,
            )?;
        }
    }
    Ok(loai)
}

/// Ghi GPT: header chính (LBA 1) + bảng entry (LBA 2..33) + header dự phòng.
///
/// Tự dựng thay vì `gptman` để **không** gọi `seek(End)` và để mọi lần ghi đi
/// qua bộ đệm sector của người gọi.
fn write_gpt<D: Read + Write + Seek>(
    d: &mut D,
    data_fs: DataFs,
    esp_lba: u64,
    esp_n: u64,
    data_lba: u64,
    data_n: u64,
    n_sector: u64,
    bios_lba: u64,
    bios_n: u64,
) -> Result<(), WorkflowError> {
    use crate::table::gpt;

    let g = GiaiDoan::GhiBangPhanVung;

    // Bảng 128 entry × 128 byte = 32 sector (16 KiB), bắt đầu LBA 2.
    let mut table = vec![0u8; 128 * 128];
    // Phân vùng BIOS Boot (0xEF02) chỉ khi cần Legacy (bios_lba != 0). UEFI bỏ qua.
    let esp_slot = if bios_lba != 0 {
        gpt::build_entry_into(
            &mut table,
            0,
            gpt::BIOS_BOOT_TYPE,
            [0x11; 16],
            bios_lba,
            bios_lba + bios_n - 1,
            "SEZOY_GRUB",
        );
        1
    } else {
        0
    };
    gpt::build_entry_into(
        &mut table,
        esp_slot,
        gpt::ESP_TYPE,
        [0x22; 16],
        esp_lba,
        esp_lba + esp_n - 1,
        "SEZOY_BOOT",
    );
    // `CH-1299`: cờ "không ký tự ổ" cho ESP ngay từ khi tạo bảng — automount của
    // Windows không gán ký tự cho phân vùng này trên bất kỳ máy nào.
    table[esp_slot * 128 + 48..esp_slot * 128 + 56]
        .copy_from_slice(&gpt::ESP_ATTRIBUTES_NO_DRIVE_LETTER.to_le_bytes());
    gpt::build_entry_into(
        &mut table,
        esp_slot + 1,
        gpt_type_for_data(data_fs),
        [0x33; 16],
        data_lba,
        data_lba + data_n - 1,
        "SEZOY_DATA",
    );

    // LBA dùng được: 2 + 32 (bảng) = 34 .. n-34 (bảng dự phòng + header dự phòng).
    let lba_start_build = 34u64;
    let lba_end_build = n_sector - 34;

    // Header chính @ LBA 1.
    let mut hdr = gpt::build_header(1, n_sector - 1, 2, 128, lba_start_build, lba_end_build);
    gpt::set_crc_header(&mut hdr, &table);
    d.seek(SeekFrom::Start(512)).map_err(|e| error_io(g, e))?;
    d.write_all(&hdr).map_err(|e| error_io(g, e))?;

    d.seek(SeekFrom::Start(2 * 512)).map_err(|e| error_io(g, e))?;
    d.write_all(&table).map_err(|e| error_io(g, e))?;

    // Header dự phòng @ sector cuối: `lba_chinh` và `lba_du_phong` đổi vai.
    let mut hdr2 = gpt::build_header(
        n_sector - 1,
        1,
        n_sector - 33,
        128,
        lba_start_build,
        lba_end_build,
    );
    gpt::set_crc_header(&mut hdr2, &table);
    d.seek(SeekFrom::Start((n_sector - 1) * 512))
        .map_err(|e| error_io(g, e))?;
    d.write_all(&hdr2).map_err(|e| error_io(g, e))?;

    // Bảng entry dự phòng @ n-33 .. n-2.
    d.seek(SeekFrom::Start((n_sector - 33) * 512))
        .map_err(|e| error_io(g, e))?;
    d.write_all(&table).map_err(|e| error_io(g, e))?;

    // MBR bảo vệ (loại 0xEE): firmware legacy thấy đĩa "đã dùng".
    let mut e = MbrEntry::inside();
    e.loai = table::mbr_type::PROTECTIVE;
    e.lba = 1;
    e.so = (n_sector - 1).min(u32::MAX as u64) as u32;
    let mut pmbr = table::build_mbr(&[e]).map_err(|e| WorkflowError::GiaiDoanThatBai {
        phase: g,
        reason_do: e,
    })?;
    // ⚠️ PMBR CHS **phải bão hoà** `(0xFE, 0xFF, 0xFF)` — KHÔNG tính CHS thật.
    // Với đĩa nhỏ (cyl < 1023) `lba_to_chs` tính ra CHS thật, và SeaBIOS tin CHS
    // ⇒ đọc sai vị trí ⇒ không thấy phân vùng GTB ⇒ "find_file" (đã đo 2026-12-01).
    // Thông lệ GPT: CHS start = (0,0,2), CHS end = (0xFE,0xFF,0xFF) = "dùng LBA".
    pmbr[446 + 1] = 0x00; // start head
    pmbr[446 + 2] = 0x02; // start sector
    pmbr[446 + 3] = 0x00; // start cyl
    pmbr[446 + 5] = 0xFF; // end head
    pmbr[446 + 6] = 0xFF; // end sector|cyl_hi
    pmbr[446 + 7] = 0xFF; // end cyl_lo
    d.seek(SeekFrom::Start(0)).map_err(|e| error_io(g, e))?;
    d.write_all(&pmbr).map_err(|e| error_io(g, e))?;
    Ok(())
}

/// Định dạng một khoảng byte **qua offset**, không cần ký tự ổ đĩa.
fn determine_form_region<D: Read + Write + Seek>(
    d: &mut D,
    offset: u64,
    bytes: u64,
    fs: DataFs,
    label: &str,
) -> Result<(), WorkflowError> {
    let g = if fs == DataFs::Fat32 && bytes == PHAN_VUNG_BOOT_BYTES {
        GiaiDoan::DinhDangESP
    } else {
        GiaiDoan::DinhDangData
    };
    let mut region = VungPhanVung::new(&mut *d, offset, bytes).map_err(|e| error_io(g, e))?;
    datafs::format_partition(&mut region, 0, offset, bytes, fs, label)
        .map_err(|e| WorkflowError::GiaiDoanThatBai {
        phase: g,
        reason_do: e.to_string(),
    })
}

/// Ghi cây file vào ESP, đếm số file và số byte.
// GIU LAI lam tai lieu: day la duong `fatfs` CU (FAT32, OEM MSWIN4.1) ma BIOS
// GRUB tren GPT KHONG doc duoc. Da thay bang `mkmedia::build_fat16` o buoc 5/6.
// Xoa han sau khi xac nhan khong con duong nao can `fatfix`/`fatfs` cho ESP.
#[allow(dead_code)]
fn write_esp_content<D: Read + Write + Seek>(
    d: &mut D,
    offset: u64,
    bytes: u64,
    files: &[(String, Vec<u8>)],
) -> Result<(usize, u64), WorkflowError> {
    let g = GiaiDoan::GhiNoiDungBoot;
    let region = VungPhanVung::new(&mut *d, offset, bytes).map_err(|e| error_io(g, e))?;
    let fs = fatfs::FileSystem::new(region, fatfs::FsOptions::new()).map_err(|e| {
        WorkflowError::GiaiDoanThatBai {
            phase: g,
            reason_do: format!("mo ESP: {e}"),
        }
    })?;
    // ------------------------------------------------------------------
    // ⚠️ **Lỗi thật của `fatfs` 0.3.6** — đo được, đối chiếu đặc tả Microsoft
    // (*FAT32 File System Specification v1.03*, 2000-12-06, §"FAT Directory
    // Structure").
    //
    // `Dir::write_entry` (`fatfs src/dir.rs:446`) **luôn** gọi
    // `LfnEntriesGenerator::new`, không phân biệt tên. Vì vậy `create_dir`
    // sinh một mục **LFN cho tên `.`** (và một cho `..`) rồi mới tới mục SFN:
    //
    // ```text
    // slot 0: LFN  (attr 0x0F, nội dung rác "A.")
    // slot 1: "."  (attr 0x10)
    // slot 2: LFN  (attr 0x0F)
    // slot 3: ".."
    // slot 4: mục con đầu tiên / v.v.
    // ```
    //
    // Đặc tả nói **ngược lại**:
    //   * *"you need to create two special entries in the **first two 32-byte
    //     directory entries** of the directory"* ⇒ `.` ở slot 0, `..` ở slot 1.
    //   * *"If the directory is the **root** directory, you are done (there are
    //     **no** dot or dotdot entries in the root directory)"*.
    //   * Mục LFN được định nghĩa là *"associated with a **single** short
    //     directory entry"* ⇒ **không** có chỗ cho LFN của `.`/`..`.
    //
    // Hệ quả đo được: `fsck.fat 4.2` báo
    //   `Expected a valid '.' entry in this slot. Moving entry down.`
    //   `Bad short file name (..). Auto-renaming it.`
    // (ESP **vẫn boot được** — đã chứng minh `OD-149`/`OD-151` — nhưng đây là
    // sai đặc tả, và `fsck` coi là hỏng.)
    //
    // Cách sửa **không** phải vá `fatfs`: sau khi ghi xong, ta dựng lại
    // **cluster đầu** của **mỗi thư mục con** cho đúng đặc tả. Đây là thao tác
    // byte thuần, không phụ thuộc thư viện.
    // ------------------------------------------------------------------

    // ---------- Giai đoạn A: `fatfs` tạo thư mục + ghi file ----------
    let (so, total) = {
        let goc = fs.root_dir();
        let mut so = 0usize;
        let mut total = 0u64;
        for (duong, content) in files {
            let part: Vec<&str> = duong.split('/').collect();
            let mut tm = goc.clone();
            for x in &part[..part.len() - 1] {
                tm = match tm.create_dir(x) {
                    Ok(y) => y,
                    Err(_) => tm.open_dir(x).map_err(|e| WorkflowError::GiaiDoanThatBai {
                        phase: g,
                        reason_do: format!("open directory {x}: {e}"),
                    })?,
                };
            }
            let mut fh = tm.create_file(part[part.len() - 1]).map_err(|e| {
                WorkflowError::GiaiDoanThatBai {
                    phase: g,
                    reason_do: format!("create {duong}: {e}"),
                }
            })?;
            fh.write_all(content).map_err(|e| error_io(g, e))?;
            so += 1;
            total += content.len() as u64;
        }
        (so, total)
    };
    fs.unmount().map_err(|e| WorkflowError::GiaiDoanThatBai {
        phase: g,
        reason_do: format!("unmount ESP: {e}"),
    })?;

    // ---------- Giai đoạn B: sửa `.`/`..` theo đặc tả ----------
    let mut region2 = VungPhanVung::new(&mut *d, offset, bytes).map_err(|e| error_io(g, e))?;
    crate::fatfix::fix_dot_entries(&mut region2).map_err(|e| WorkflowError::GiaiDoanThatBai {
        phase: g,
        reason_do: format!("fix '.'/'..' entries: {e}"),
    })?;
    crate::fatfix::write_fsinfo(&mut region2).map_err(|e| WorkflowError::GiaiDoanThatBai {
        phase: g,
        reason_do: format!("write FSInfo: {e}"),
    })?;
    Ok((so, total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::{KhongTheoDoi, TienDo};

    /// Đĩa giả `Read + Write + Seek` trong bộ nhớ.
    struct DiaGia {
        b: Vec<u8>,
        pos: u64,
    }
    impl DiaGia {
        fn moi(bytes: u64) -> Self {
            DiaGia {
                b: vec![0u8; bytes as usize],
                pos: 0,
            }
        }
    }
    impl Read for DiaGia {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let p = self.pos as usize;
            let n = buf.len().min(self.b.len().saturating_sub(p));
            buf[..n].copy_from_slice(&self.b[p..p + n]);
            self.pos += n as u64;
            Ok(n)
        }
    }
    impl Write for DiaGia {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let p = self.pos as usize;
            if p + buf.len() > self.b.len() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "write past fake disk end",
                ));
            }
            self.b[p..p + buf.len()].copy_from_slice(buf);
            self.pos += buf.len() as u64;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Seek for DiaGia {
        fn seek(&mut self, f: SeekFrom) -> std::io::Result<u64> {
            let n = match f {
                SeekFrom::Start(n) => n as i64,
                SeekFrom::End(n) => self.b.len() as i64 + n,
                SeekFrom::Current(n) => self.pos as i64 + n,
            };
            if n < 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "negative seek",
                ));
            }
            self.pos = n as u64;
            Ok(self.pos)
        }
    }

    fn yeu_require<'a>(file: &'a [(String, Vec<u8>)]) -> YeuCauMedia<'a> {
        YeuCauMedia {
            device: "\\\\.\\PhysicalDrive9",
            total_byte: 256 * 1024 * 1024,
            table: TableKind::Mbr,
            determine_form_data: DataFs::Ntfs,
            label_data: "SEZOY_DATA",
            core_img: None,
            boot_img_440: None,
            file_boot: file,
            need_ky_tu: false,
            device_bi_de_assign_ky_tu: None,
            sector_size: 512,
        }
    }

    /// `CH-1299`: phân loại volume theo offset — BIOS Boot ở slot 0 không bao giờ
    /// bị nhầm thành ESP (lỗi cũ: ESP bị gán ký tự như DATA).
    #[test]
    fn phan_loai_volume_theo_offset() {
        let esp = 4096 * 512;
        let data = esp + 64 * 1024 * 1024;
        assert_eq!(super::phan_loai_volume(2048 * 512, esp, data), super::LoaiVolume::Khac);
        assert_eq!(super::phan_loai_volume(esp, esp, data), super::LoaiVolume::Esp);
        assert_eq!(super::phan_loai_volume(data, esp, data), super::LoaiVolume::Data);
        assert_eq!(super::phan_loai_volume(0, esp, data), super::LoaiVolume::Khac);
    }

    #[test]
    fn gpt_legacy_embed_adds_bios_boot_partition() {
        use crate::table::gpt;
        // core.img giả 4 sector, boot.img 440 B.
        let core = vec![0xAAu8; 4 * 512];
        let mut boot = vec![0u8; 440];
        boot[0] = 0xEB;
        let file = vec![("boot/grub/grub.cfg".to_string(), b"echo x\n".to_vec())];
        let mut d = DiaGia::moi(256 * 1024 * 1024);
        let mut y = yeu_require(&file);
        y.table = TableKind::Gpt;
        y.core_img = Some(&core);
        y.boot_img_440 = Some(&boot);
        let mut td = crate::workflow::KhongTheoDoi;
        create_media(&mut d, &y, &mut td).expect("create_media");
        let img = d.b;
        // Sector 0: boot.img + kernel_sector = BIOS Boot LBA (2048) + PMBR 0xEE.
        assert_eq!(img[0], 0xEB);
        let ks = u32::from_le_bytes([img[0x5C], img[0x5D], img[0x5E], img[0x5F]]);
        assert_eq!(ks, 2048, "kernel_sector phai tro BIOS Boot @2048");
        assert_eq!(img[446 + 4], crate::table::mbr_type::PROTECTIVE, "PMBR 0xEE");
        // Bảng GPT entry 0 = BIOS Boot 0xEF02 @2048; entry 1 = ESP @4096.
        let t = &img[1024..1024 + 384];
        assert_eq!(&t[0..16], &gpt::BIOS_BOOT_TYPE, "entry0 = BIOS Boot");
        assert_eq!(u64::from_le_bytes(t[32..40].try_into().unwrap()), 2048);
        assert_eq!(&t[128..144], &gpt::ESP_TYPE, "entry1 = ESP");
        assert_eq!(u64::from_le_bytes(t[128 + 32..128 + 40].try_into().unwrap()), 4096);
        // `CH-1299`: ESP mang cờ GPT "không ký tự ổ" ngay từ khi tạo bảng.
        assert_eq!(
            u64::from_le_bytes(t[128 + 48..128 + 56].try_into().unwrap()),
            gpt::ESP_ATTRIBUTES_NO_DRIVE_LETTER,
            "ESP phai co thuoc tinh khong ky tu o"
        );
        assert_eq!(
            u64::from_le_bytes(t[48..56].try_into().unwrap()),
            0,
            "BIOS Boot khong dat thuoc tinh ESP"
        );
        // core.img bat dau tai phan vung BIOS Boot (LBA 2048 * 512).
        assert_eq!(img[2048 * 512], 0xAA, "core.img phai o BIOS Boot");
    }

    /// Bất biến quan trọng nhất**: media 256 MiB phải có **CẢ HAI** phân vùng.
    ///
    /// Lỗi `OD-158`: USB 4 GB chỉ có ESP vì phân vùng DATA không bao giờ được
    /// tạo. Test này ghim rằng DATA luôn tồn tại và luôn được định dạng.
    #[test]
    fn mbr_legacy_embed_writes_core_and_boot_img() {
        // `core.img` giả 4 sector, `boot.img` 440 B đặc trưng.
        let core = vec![0xAAu8; 4 * 512];
        let mut boot = vec![0u8; 440];
        boot[0] = 0xEB; // mã boot GRUB
        let file = vec![("boot/grub/grub.cfg".to_string(), b"echo x\n".to_vec())];
        let mut d = DiaGia::moi(256 * 1024 * 1024);
        let mut y = yeu_require(&file);
        y.core_img = Some(&core);
        y.boot_img_440 = Some(&boot);
        let mut td = crate::workflow::KhongTheoDoi;
        create_media(&mut d, &y, &mut td).expect("create_media");
        let img = d.b;
        // LBA 0: mã boot + kernel_sector=1 + 55AA.
        assert_eq!(img[0], 0xEB, "boot.img phai o LBA0");
        assert_eq!(u32::from_le_bytes([img[0x5C], img[0x5D], img[0x5E], img[0x5F]]), 1);
        assert_eq!(&img[510..512], &[0x55, 0xAA]);
        // LBA 1..5: core.img (0xAA).
        assert_eq!(img[512], 0xAA, "core.img phai bat dau LBA 1");
        assert_eq!(img[5 * 512 - 1], 0xAA);
    }

    #[test]
    fn always_creates_both_esp_and_data() {
        let file = vec![(
            "boot/grub/grub.cfg".to_string(),
            b"set default=0\n".to_vec(),
        )];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let kq = create_media(&mut disk, &yeu_require(&file), &mut KhongTheoDoi).unwrap();
        assert_eq!(kq.esp_bytes, PHAN_VUNG_BOOT_BYTES);
        assert!(kq.data_bytes > 100 * 1024 * 1024, "DATA phai lon");
        assert_eq!(kq.so_file, 1);
        // ESP ghi bằng mkmedia FAT16 => byte_boot = cả ảnh FAT (PHAN_VUNG_BOOT_BYTES).
        assert_eq!(kq.byte_boot, PHAN_VUNG_BOOT_BYTES);
        assert_eq!(kq.determine_form_data, DataFs::Ntfs);
    }

    /// MBR phải có **đúng hai** entry, entry 1 active và loại ESP.
    #[test]
    fn mbr_two_part_region() {
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let kq = create_media(&mut disk, &yeu_require(&file), &mut KhongTheoDoi).unwrap();
        assert_eq!(kq.table, TableKind::Mbr);
        let m = &disk.b[..512];
        assert_eq!([m[510], m[511]], [0x55, 0xAA]);
        assert_eq!(m[446], 0x80, "entry 1 must be active (BIOS needs it)");
        assert_eq!(m[446 + 4], table::mbr_type::ESP);
        assert_eq!(m[446 + 16 + 4], table::mbr_type::BASIC_DATA);
    }

    /// DATA phải **thật sự được định dạng**: boot sector NTFS nằm ở đầu phân vùng.
    #[test]
    fn data_duoc_determine_form_that() {
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let kq = create_media(&mut disk, &yeu_require(&file), &mut KhongTheoDoi).unwrap();
        let o = kq.data_offset as usize;
        assert_eq!(
            &disk.b[o + 3..o + 11],
            b"NTFS    ",
            "data boot sector must be NTFS"
        );
    }

    /// ESP phải **thật sự được định dạng FAT**, không chỉ có boot sector.
    #[test]
    fn esp_duoc_determine_form_fat() {
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let kq = create_media(&mut disk, &yeu_require(&file), &mut KhongTheoDoi).unwrap();
        let o = kq.esp_offset as usize;
        // ESP dùng mkmedia::build_fat16 => OEM "SEZOY   " + FAT16 (spc=4).
        assert_eq!(
            &disk.b[o + 3..o + 11],
            b"SEZOY   ",
            "ESP phai mang boot sector FAT16 cua mkmedia"
        );
        assert_eq!(&disk.b[o + 54..o + 62], b"FAT16   ", "ESP phai la FAT16");
    }

    /// `CH-1301`: DATA ext4 tren MBR phai mang type Linux 0x83, khong phai
    /// Basic Data 0x07 nhu truoc day (Windows/Linux doc sai loai).
    #[test]
    fn mbr_data_ext4_co_type_linux() {
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let mut y = yeu_require(&file);
        y.determine_form_data = DataFs::Ext4;
        create_media(&mut disk, &y, &mut KhongTheoDoi).unwrap();
        let m = &disk.b[..512];
        assert_eq!(m[446 + 16 + 4], crate::table::mbr_type::LINUX_FS);
        assert_eq!(m[446 + 4], crate::table::mbr_type::ESP, "ESP giu nguyen");
    }

    /// `CH-1301`: DATA ext4 tren GPT phai mang GUID Linux filesystem.
    #[test]
    fn gpt_data_ext4_co_type_linux() {
        use crate::table::gpt;
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let mut y = yeu_require(&file);
        y.table = TableKind::Gpt;
        y.determine_form_data = DataFs::Ext4;
        create_media(&mut disk, &y, &mut KhongTheoDoi).unwrap();
        // Khong co BIOS Boot: entry0 = ESP, entry1 = DATA.
        let t = &disk.b[1024..1024 + 384];
        assert_eq!(&t[0..16], &gpt::ESP_TYPE);
        assert_eq!(&t[128..144], &gpt::LINUX_FS_TYPE, "DATA ext4 = Linux FS GUID");
    }

    /// `CH-1301`: dia sector 4K bi tu choi truoc khi ghi byte nao (toan bo
    /// LBA/GPT neo o 512, tinh tiep se sai lech).
    #[test]
    fn sector_4k_bi_tu_choi_truoc_khi_ghi() {
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let mut y = yeu_require(&file);
        y.sector_size = 4096;
        let e = create_media(&mut disk, &y, &mut KhongTheoDoi).unwrap_err();
        assert!(matches!(e, WorkflowError::GiaiDoanThatBai { .. }), "{e:?}");
        assert_eq!(&disk.b[..512], vec![0u8; 512], "khong duoc ghi byte nao");
    }

    /// Thiết bị quá nhỏ bị từ chối **trước khi ghi**.
    #[test]
    fn device_bi_qua_small_bi_tu_choi() {
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(1024 * 1024);
        let mut y = yeu_require(&file);
        y.total_byte = 1024 * 1024;
        let e = create_media(&mut disk, &y, &mut KhongTheoDoi).unwrap_err();
        assert!(matches!(e, WorkflowError::GiaiDoanThatBai { .. }), "{e:?}");
        assert_eq!(
            &disk.b[..512],
            vec![0u8; 512],
            "must not write any byte when rejected"
        );
    }

    /// GPT phải ghi header + bảng entry + phân vùng bảo vệ.
    #[test]
    fn gpt_write_header_va_entry() {
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let mut y = yeu_require(&file);
        y.table = TableKind::Gpt;
        let kq = create_media(&mut disk, &y, &mut KhongTheoDoi).unwrap();
        assert_eq!(kq.table, TableKind::Gpt);
        assert_eq!(&disk.b[512..520], b"EFI PART", "GPT header signature");
    }

    /// `CH-1303`: phân vùng DATA trên GPT **không** được phủ lên bảng dự phòng
    /// (LBA n-33..n-2) hay header dự phòng (LBA n-1).
    ///
    /// Lỗi cũ: chỉ trừ 1 sector ⇒ DATA kéo tới LBA n-2. exFAT/NTFS ghi **backup
    /// boot sector** ở sector cuối phân vùng ⇒ xoá đúng bảng entry dự phòng, và
    /// `last_usable_lba` (n-34) bị vi phạm ⇒ GPT mất hiệu lực.
    #[test]
    fn gpt_data_khong_de_len_bang_du_phong() {
        let n_sector = (256u64 * 1024 * 1024) / 512;
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let mut y = yeu_require(&[]);
        y.table = TableKind::Gpt;
        // exFAT ghi backup boot sector ở sector cuối vùng — đúng ca thật.
        y.determine_form_data = DataFs::Exfat;
        let kq = create_media(&mut disk, &y, &mut KhongTheoDoi).unwrap();
        let cuoi_data = kq.data_offset + kq.data_bytes;
        // Kết thúc **exclusive** phải <= LBA bảng dự phòng (n-33) ⇒ sector cuối
        // của DATA là n-34, đúng `last_usable_lba`.
        assert!(
            cuoi_data <= (n_sector - 33) * 512,
            "DATA ends at {cuoi_data}, overlapping the backup GPT at {}",
            (n_sector - 33) * 512
        );
        // Header dự phòng (sector cuối) vẫn còn nguyên.
        let last = ((n_sector - 1) * 512) as usize;
        assert_eq!(&disk.b[last..last + 8], b"EFI PART", "backup GPT header");
        // Bảng entry dự phòng (32 sector ngay trước header) vẫn mang entry DATA.
        let backup_table = ((n_sector - 33) * 512) as usize;
        assert!(
            disk.b[backup_table..backup_table + 128]
                .iter()
                .any(|b| *b != 0),
            "backup GPT entry array was wiped"
        );
    }

    /// Mọi giai đoạn đều được báo, tiến độ tăng đơn điệu tới 100.
    #[test]
    fn report_du_moi_giai_doan() {
        #[derive(Default)]
        struct Thu {
            ds: Vec<TienDo>,
        }
        impl TheoDoi for Thu {
            fn report(&mut self, t: &TienDo) {
                self.ds.push(t.clone());
            }
            fn cancelled(&self) -> bool {
                false
            }
        }
        let file: Vec<(String, Vec<u8>)> = vec![];
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let mut th = Thu::default();
        create_media(&mut disk, &yeu_require(&file), &mut th).unwrap();
        let mut before = -1.0f32;
        for t in &th.ds {
            assert!(
                t.part_tram >= before,
                "progress went backwards at {:?}",
                t.phase
            );
            before = t.part_tram;
        }
        assert!((before - 100.0).abs() < 0.01);
        assert_eq!(th.ds.last().unwrap().phase, GiaiDoan::HoanTat);
    }
}
