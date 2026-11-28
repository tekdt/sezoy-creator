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
    pub thiet_bi: &'a str,
    /// Tổng số byte của thiết bị — người gọi **phải** lấy từ hệ điều hành, không
    /// tự đoán (`seek(End)` hỏng trên thiết bị vật lý Windows, `OD-151`).
    pub tong_byte: u64,
    /// Loại bảng phân vùng người dùng chọn (`OD-151`: "không phải máy nào cũng
    /// boot được cố định GPT hoặc MBR").
    pub bang: TableKind,
    /// Định dạng cho phân vùng DATA — **bắt buộc**, không có mặc định.
    pub dinh_dang_data: DataFs,
    /// Nhãn volume của phân vùng DATA.
    pub nhan_data: &'a str,
    /// Nội dung đưa vào phân vùng ESP (đường dẫn dùng `/`, xem [`crate::mkmedia`]).
    pub tep_boot: &'a [(String, Vec<u8>)],
    /// `true` ⇒ bước cuối bảo đảm DATA có ký tự ổ (chỉ Windows).
    pub can_ky_tu: bool,
    /// Đường dẫn thiết bị **đã đóng handle**, dùng để dò volume ở bước cuối.
    ///
    /// `None` (mặc định về mặt logic) ⇒ bỏ qua bước gán ký tự. Phải là `None`
    /// khi handle còn mở, vì Windows chưa cập nhật bảng phân vùng (`OD-151`).
    pub thiet_bi_de_gan_ky_tu: Option<&'a str>,
}

/// Kết quả một lần ghi — đủ để kiểm mà không phải mở lại thiết bị.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KetQuaMedia {
    /// Bảng phân vùng đã ghi.
    pub bang: TableKind,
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
    pub dinh_dang_data: DataFs,
    /// Ghi chú bước gán ký tự ổ (rỗng nếu bỏ qua).
    pub bao_ky_tu: String,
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
pub fn tao_media<D, T>(
    thiet_bi: &mut D,
    yeu_cau: &YeuCauMedia<'_>,
    theo_doi: &mut T,
) -> Result<KetQuaMedia, WorkflowError>
where
    D: Read + Write + Seek,
    T: TheoDoi,
{
    let mut chay = Chay::moi(theo_doi);
    kiem_yeu_cau(yeu_cau, &mut chay)?;

    let ss = SECTOR.bytes() as u64;
    let n_sector = yeu_cau.tong_byte / ss;

    // ---------- 1. Kiểm thiết bị ----------
    chay.vao(GiaiDoan::KiemTraThietBi)?;
    let esp_n = PHAN_VUNG_BOOT_BYTES / ss;
    let esp_lba = 2048u64; // 1 MiB — khớp khối xoá flash, khớp `OD-147`
    let data_lba = esp_lba + esp_n;
    // Chừa trọn sector cuối cho header dự phòng GPT.
    let data_n =
        n_sector
            .checked_sub(data_lba + 1)
            .ok_or_else(|| WorkflowError::GiaiDoanThatBai {
                giai_doan: GiaiDoan::KiemTraThietBi,
                ly_do: format!("thiet bi {n_sector} sector, khong du cho ESP {esp_n} + DATA",),
            })?;
    let data_bytes = data_n * ss;
    chay.xong_giai_doan()?;

    // ---------- 2. Khoá volume (do tầng trên làm) ----------
    // Tầng gọi đã khoá/dismount trước khi mở handle; ở đây chỉ báo tiến độ để
    // thanh chạy không bị hụt một đoạn.
    chay.vao(GiaiDoan::KhoaVolume)?;
    chay.xong_giai_doan()?;

    // ---------- 3. Xoá dấu bảng phân vùng cũ ----------
    chay.vao(GiaiDoan::DonSach)?;
    xoa_dau_bang_cu(thiet_bi, n_sector, ss)?;
    chay.xong_giai_doan()?;

    // ---------- 4. Bảng phân vùng ----------
    chay.vao(GiaiDoan::GhiBangPhanVung)?;
    let bang = ghi_bang(
        thiet_bi,
        yeu_cau.bang,
        esp_lba,
        esp_n,
        data_lba,
        data_n,
        n_sector,
    )?;
    chay.xong_giai_doan()?;

    // ---------- 5. Định dạng ESP (luôn FAT) ----------
    chay.vao(GiaiDoan::DinhDangESP)?;
    dinh_dang_vung(
        thiet_bi,
        esp_lba * ss,
        PHAN_VUNG_BOOT_BYTES,
        DataFs::Fat32,
        "SEZOY_BOOT",
    )?;
    chay.xong_giai_doan()?;

    // ---------- 6. Nội dung boot ----------
    chay.vao(GiaiDoan::GhiNoiDungBoot)?;
    let (so_file, byte_boot) = ghi_noi_dung_esp(
        thiet_bi,
        esp_lba * ss,
        PHAN_VUNG_BOOT_BYTES,
        yeu_cau.tep_boot,
    )?;
    chay.xong_giai_doan()?;

    // ---------- 7. GRUB BIOS ----------
    // Media ở đây dùng bảng do ta tự ghi; phần nhúng GRUB BIOS nằm ở
    // [`crate::legacy`] và được tầng gọi thực hiện với `core.img` cụ thể.
    // Bước vẫn báo tiến độ để thanh chạy liền mạch (bất biến của `workflow`).
    chay.vao(GiaiDoan::NhungGrubBios)?;
    chay.xong_giai_doan()?;

    // ---------- 8. Định dạng DATA — DISPATCH theo lựa chọn ----------
    chay.vao(GiaiDoan::DinhDangData)?;
    dinh_dang_vung(
        thiet_bi,
        data_lba * ss,
        data_bytes,
        yeu_cau.dinh_dang_data,
        yeu_cau.nhan_data,
    )?;
    chay.xong_giai_doan()?;

    // ---------- 9. Nhả handle ----------
    chay.vao(GiaiDoan::NhaHandle)?;
    thiet_bi
        .flush()
        .map_err(|e| WorkflowError::GiaiDoanThatBai {
            giai_doan: GiaiDoan::NhaHandle,
            ly_do: format!("flush: {e}"),
        })?;
    chay.xong_giai_doan()?;

    // ---------- 10. Ký tự ổ (chỉ Windows; chờ kernel trước) ----------
    //
    // ⚠️ **Handle phải đóng trước bước này** (`OD-151`): khi handle còn mở,
    // Windows **chưa cập nhật bảng phân vùng** nên `volume_tren_dia` trả
    // **0 volume**. Vì vậy tầng gọi truyền `thiet_bi` ĐÃ ĐÓNG bằng `None`;
    // ta chỉ dò khi có đường dẫn và bước này thật sự cần ký tự.
    chay.vao(GiaiDoan::GanKyTu)?;
    let mut bao_ky_tu = String::new();
    if yeu_cau.can_ky_tu {
        if let Some(dd) = yeu_cau.thiet_bi_de_gan_ky_tu {
            bao_ky_tu = gan_ky_tu_cho_data(dd, yeu_cau.dinh_dang_data == DataFs::Raw);
        }
    }
    chay.xong_giai_doan()?;

    chay.vao(GiaiDoan::HoanTat)?;
    Ok(KetQuaMedia {
        bang,
        esp_offset: esp_lba * ss,
        esp_bytes: PHAN_VUNG_BOOT_BYTES,
        data_offset: data_lba * ss,
        data_bytes,
        so_file,
        byte_boot,
        dinh_dang_data: yeu_cau.dinh_dang_data,
        bao_ky_tu,
    })
}

/// Gán ký tự cho **phân vùng DATA**, gỡ ký tự của ESP.
///
/// ## Quy tắc (owner, `OD-151`)
///
/// * ESP **không** được có ký tự — firmware đọc nó, người dùng không cần thấy.
/// * DATA **được** có ký tự, nhưng **chờ kernel tự gán trước**; chỉ tự gán khi
///   quá hạn.
///
/// ## Không có API đọc nhãn volume trong Rust thuần
///
/// Cách phân biệt ESP và DATA: **thứ tự trong `volume_tren_dia`** phản ánh thứ
/// tự phân vùng trên đĩa (ESP là phân vùng #1, DATA là #2). Dùng thứ tự thay vì
/// gọi `Get-Volume` của PowerShell — đúng yêu cầu "không gọi chương trình
/// ngoài" (`OD-147`).
#[cfg(windows)]
fn gan_ky_tu_cho_data(thiet_bi: &str, data_raw: bool) -> String {
    use crate::drivemount;
    use crate::volumelock;

    // `PhysicalDriveN` → số đĩa.
    let so = match thiet_bi.rsplit("PhysicalDrive").next() {
        Some(s) => match s.parse::<u32>() {
            Ok(n) => n,
            Err(_) => return format!("khong doc duoc so dia tu {thiet_bi}"),
        },
        None => return format!("duong dan khong phai PhysicalDrive: {thiet_bi}"),
    };

    let vols = match volumelock::volume_tren_dia(so) {
        Ok(v) => v,
        Err(e) => return format!("liet ke volume: {e}"),
    };
    if vols.is_empty() {
        return "kernel chua cap nhat bang phan vung (0 volume)".into();
    }

    let mut ghi_chu = Vec::new();
    for (i, v) in vols.iter().enumerate() {
        let la_esp = i == 0 && vols.len() > 1;
        if la_esp {
            // ESP: gỡ mọi ký tự đã bị kernel gán.
            if let Some(kt) = drivemount::ky_tu_cua_volume(v) {
                match drivemount::go_ky_tu(v) {
                    Ok(n) => ghi_chu.push(format!("ESP: go {kt}: ({n} diem)")),
                    Err(e) => ghi_chu.push(format!("ESP: go {kt}: that bai ({e})")),
                }
            }
            continue;
        }
        // DATA: chờ kernel trước, chỉ gán khi quá hạn.
        let kq = drivemount::dam_bao_ky_tu(v, drivemount::CHO_TOI_DA);
        ghi_chu.push(format!(
            "DATA{}: {kq}",
            if data_raw { " (RAW, chua dinh dang)" } else { "" }
        ));
    }
    ghi_chu.join("; ")
}

#[cfg(not(windows))]
fn gan_ky_tu_cho_data(_thiet_bi: &str, _data_raw: bool) -> String {
    // Linux/macOS: kernel tu gan theo `/etc/fstab`/`udisks`; khong co API
    // tuong duong va khong can.
    "khong can tren nen nay".into()
}

/// Kiểm yêu cầu **trước khi chạm một byte nào**.
fn kiem_yeu_cau(y: &YeuCauMedia<'_>, chay: &mut Chay<'_>) -> Result<(), WorkflowError> {
    chay.vao(GiaiDoan::KiemTraThietBi)?;
    if y.thiet_bi.is_empty() {
        return Err(WorkflowError::GiaiDoanThatBai {
            giai_doan: GiaiDoan::KiemTraThietBi,
            ly_do: "duong dan thiet bi rong".into(),
        });
    }
    // Phải đủ chỗ cho ESP + DATA + sector cuối. `PHAN_VUNG_BOOT_BYTES` tính
    // theo sector 512 cố định của USB mass storage.
    let toi_thieu = PHAN_VUNG_BOOT_BYTES + SECTOR.bytes_u64() * 4096;
    if y.tong_byte < toi_thieu {
        return Err(WorkflowError::GiaiDoanThatBai {
            giai_doan: GiaiDoan::KiemTraThietBi,
            ly_do: format!(
                "thiet bi {} byte < toi thieu {} byte",
                y.tong_byte, toi_thieu
            ),
        });
    }
    Ok(())
}

/// Ghi 0 vào **đầu** và **cuối** đĩa để dấu bảng phân vùng cũ không còn.
///
/// Không xoá cả đĩa: USB 32 GB thì quá chậm và không cần — chỉ cần xoá nơi
/// firmware và hệ điều hành **đọc** bảng phân vùng (`OD-151`, `wipe.rs`).
fn xoa_dau_bang_cu<D: Read + Write + Seek>(
    d: &mut D,
    n_sector: u64,
    ss: u64,
) -> Result<(), WorkflowError> {
    let khong = vec![0u8; (ss * 34) as usize];
    d.seek(SeekFrom::Start(0))
        .map_err(|e| loi_io(GiaiDoan::DonSach, e))?;
    d.write_all(&khong)
        .map_err(|e| loi_io(GiaiDoan::DonSach, e))?;
    let cuoi = (n_sector.saturating_sub(34)) * ss;
    d.seek(SeekFrom::Start(cuoi))
        .map_err(|e| loi_io(GiaiDoan::DonSach, e))?;
    d.write_all(&khong)
        .map_err(|e| loi_io(GiaiDoan::DonSach, e))?;
    Ok(())
}

fn loi_io(g: GiaiDoan, e: std::io::Error) -> WorkflowError {
    WorkflowError::GiaiDoanThatBai {
        giai_doan: g,
        ly_do: e.to_string(),
    }
}

/// Ghi bảng phân vùng (GPT hoặc MBR) với **đúng hai** phân vùng: ESP + DATA.
///
/// ## Vì sao tự ghi thay vì dùng `gptman`
///
/// `gptman::GPT::new_from` gọi `seek(SeekFrom::End(0))`, mà Windows **từ chối**
/// trên `\\.\PhysicalDriveN` (`os error 1`, `OD-151`). Người gọi đã biết độ dài
/// thiết bị nên không cần dò lại; tự dựng header tránh hẳn lời gọi đó và cho
/// phép ghi **qua** [`VungPhanVung`]/bộ đệm sector.
fn ghi_bang<D: Read + Write + Seek>(
    d: &mut D,
    loai: TableKind,
    esp_lba: u64,
    esp_n: u64,
    data_lba: u64,
    data_n: u64,
    n_sector: u64,
) -> Result<TableKind, WorkflowError> {
    let g = GiaiDoan::GhiBangPhanVung;
    match loai {
        TableKind::Mbr => {
            // MBR chỉ chứa được LBA 32-bit; vượt thì báo rõ thay vì cắt cụt.
            if data_lba + data_n > u32::MAX as u64 {
                return Err(WorkflowError::GiaiDoanThatBai {
                    giai_doan: g,
                    ly_do: "MBR chi ho tro LBA 32-bit — thiet bi qua lon, chon GPT".into(),
                });
            }
            let mut e1 = MbrEntry::trong();
            e1.boot = 0x80; // active — BIOS cần
            e1.loai = table::mbr_type::ESP;
            e1.lba = esp_lba as u32;
            e1.so = esp_n as u32;
            let mut e2 = MbrEntry::trong();
            e2.loai = table::mbr_type::BASIC_DATA;
            e2.lba = data_lba as u32;
            e2.so = data_n as u32;
            let mbr = table::dung_mbr(&[e1, e2]).map_err(|e| WorkflowError::GiaiDoanThatBai {
                giai_doan: g,
                ly_do: e,
            })?;
            d.seek(SeekFrom::Start(0)).map_err(|e| loi_io(g, e))?;
            d.write_all(&mbr).map_err(|e| loi_io(g, e))?;
        }
        TableKind::Gpt => {
            ghi_gpt(d, esp_lba, esp_n, data_lba, data_n, n_sector)?;
        }
    }
    Ok(loai)
}

/// Ghi GPT: header chính (LBA 1) + bảng entry (LBA 2..33) + header dự phòng.
///
/// Tự dựng thay vì `gptman` để **không** gọi `seek(End)` và để mọi lần ghi đi
/// qua bộ đệm sector của người gọi.
fn ghi_gpt<D: Read + Write + Seek>(
    d: &mut D,
    esp_lba: u64,
    esp_n: u64,
    data_lba: u64,
    data_n: u64,
    n_sector: u64,
) -> Result<(), WorkflowError> {
    use crate::table::gpt;

    let g = GiaiDoan::GhiBangPhanVung;

    // Bảng 128 entry × 128 byte = 32 sector (16 KiB), bắt đầu LBA 2.
    let mut bang = vec![0u8; 128 * 128];
    gpt::dung_entry_vao(
        &mut bang,
        0,
        gpt::ESP_TYPE,
        [0x22; 16],
        esp_lba,
        esp_lba + esp_n - 1,
        "SEZOY_BOOT",
    );
    gpt::dung_entry_vao(
        &mut bang,
        1,
        gpt::BASIC_DATA_TYPE,
        [0x33; 16],
        data_lba,
        data_lba + data_n - 1,
        "SEZOY_DATA",
    );

    // LBA dùng được: 2 + 32 (bảng) = 34 .. n-34 (bảng dự phòng + header dự phòng).
    let lba_dau_dung = 34u64;
    let lba_cuoi_dung = n_sector - 34;

    // Header chính @ LBA 1.
    let mut hdr = gpt::dung_header(1, n_sector - 1, 2, 128, lba_dau_dung, lba_cuoi_dung);
    gpt::dat_crc_header(&mut hdr, &bang);
    d.seek(SeekFrom::Start(512)).map_err(|e| loi_io(g, e))?;
    d.write_all(&hdr).map_err(|e| loi_io(g, e))?;

    d.seek(SeekFrom::Start(2 * 512)).map_err(|e| loi_io(g, e))?;
    d.write_all(&bang).map_err(|e| loi_io(g, e))?;

    // Header dự phòng @ sector cuối: `lba_chinh` và `lba_du_phong` đổi vai.
    let mut hdr2 = gpt::dung_header(
        n_sector - 1,
        1,
        n_sector - 33,
        128,
        lba_dau_dung,
        lba_cuoi_dung,
    );
    gpt::dat_crc_header(&mut hdr2, &bang);
    d.seek(SeekFrom::Start((n_sector - 1) * 512))
        .map_err(|e| loi_io(g, e))?;
    d.write_all(&hdr2).map_err(|e| loi_io(g, e))?;

    // Bảng entry dự phòng @ n-33 .. n-2.
    d.seek(SeekFrom::Start((n_sector - 33) * 512))
        .map_err(|e| loi_io(g, e))?;
    d.write_all(&bang).map_err(|e| loi_io(g, e))?;

    // MBR bảo vệ (loại 0xEE): firmware legacy thấy đĩa "đã dùng".
    let mut e = MbrEntry::trong();
    e.loai = table::mbr_type::PROTECTIVE;
    e.lba = 1;
    e.so = (n_sector - 1).min(u32::MAX as u64) as u32;
    let pmbr = table::dung_mbr(&[e]).map_err(|e| WorkflowError::GiaiDoanThatBai {
        giai_doan: g,
        ly_do: e,
    })?;
    d.seek(SeekFrom::Start(0)).map_err(|e| loi_io(g, e))?;
    d.write_all(&pmbr).map_err(|e| loi_io(g, e))?;
    Ok(())
}

/// Định dạng một khoảng byte **qua offset**, không cần ký tự ổ đĩa.
fn dinh_dang_vung<D: Read + Write + Seek>(
    d: &mut D,
    offset: u64,
    bytes: u64,
    fs: DataFs,
    nhan: &str,
) -> Result<(), WorkflowError> {
    let g = if fs == DataFs::Fat32 && bytes == PHAN_VUNG_BOOT_BYTES {
        GiaiDoan::DinhDangESP
    } else {
        GiaiDoan::DinhDangData
    };
    let mut vung = VungPhanVung::new(&mut *d, offset, bytes).map_err(|e| loi_io(g, e))?;
    datafs::dinh_dang(&mut vung, 0, bytes, fs, nhan).map_err(|e| WorkflowError::GiaiDoanThatBai {
        giai_doan: g,
        ly_do: e.to_string(),
    })
}

/// Ghi cây file vào ESP, đếm số file và số byte.
fn ghi_noi_dung_esp<D: Read + Write + Seek>(
    d: &mut D,
    offset: u64,
    bytes: u64,
    files: &[(String, Vec<u8>)],
) -> Result<(usize, u64), WorkflowError> {
    let g = GiaiDoan::GhiNoiDungBoot;
    let vung = VungPhanVung::new(&mut *d, offset, bytes).map_err(|e| loi_io(g, e))?;
    let fs = fatfs::FileSystem::new(vung, fatfs::FsOptions::new()).map_err(|e| {
        WorkflowError::GiaiDoanThatBai {
            giai_doan: g,
            ly_do: format!("mo ESP: {e}"),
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
    let (so, tong) = {
        let goc = fs.root_dir();
        let mut so = 0usize;
        let mut tong = 0u64;
        for (duong, noi_dung) in files {
            let phan: Vec<&str> = duong.split('/').collect();
            let mut tm = goc.clone();
            for x in &phan[..phan.len() - 1] {
                tm = match tm.create_dir(x) {
                    Ok(y) => y,
                    Err(_) => tm.open_dir(x).map_err(|e| WorkflowError::GiaiDoanThatBai {
                        giai_doan: g,
                        ly_do: format!("mo thu muc {x}: {e}"),
                    })?,
                };
            }
            let mut fh = tm.create_file(phan[phan.len() - 1]).map_err(|e| {
                WorkflowError::GiaiDoanThatBai {
                    giai_doan: g,
                    ly_do: format!("tao {duong}: {e}"),
                }
            })?;
            fh.write_all(noi_dung).map_err(|e| loi_io(g, e))?;
            so += 1;
            tong += noi_dung.len() as u64;
        }
        (so, tong)
    };
    fs.unmount().map_err(|e| WorkflowError::GiaiDoanThatBai {
        giai_doan: g,
        ly_do: format!("unmount ESP: {e}"),
    })?;

    // ---------- Giai đoạn B: sửa `.`/`..` theo đặc tả ----------
    let mut vung2 = VungPhanVung::new(&mut *d, offset, bytes).map_err(|e| loi_io(g, e))?;
    crate::fatfix::sua_muc_dot(&mut vung2).map_err(|e| WorkflowError::GiaiDoanThatBai {
        giai_doan: g,
        ly_do: format!("sua muc '.'/'..': {e}"),
    })?;
    crate::fatfix::ghi_fsinfo(&mut vung2).map_err(|e| WorkflowError::GiaiDoanThatBai {
        giai_doan: g,
        ly_do: format!("ghi FSInfo: {e}"),
    })?;
    Ok((so, tong))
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

    fn yeu_cau<'a>(tep: &'a [(String, Vec<u8>)]) -> YeuCauMedia<'a> {
        YeuCauMedia {
            thiet_bi: "\\\\.\\PhysicalDrive9",
            tong_byte: 256 * 1024 * 1024,
            bang: TableKind::Mbr,
            dinh_dang_data: DataFs::Ntfs,
            nhan_data: "SEZOY_DATA",
            tep_boot: tep,
            can_ky_tu: false,
            thiet_bi_de_gan_ky_tu: None,
        }
    }

    /// **Bất biến quan trọng nhất**: media 256 MiB phải có **CẢ HAI** phân vùng.
    ///
    /// Lỗi `OD-158`: USB 4 GB chỉ có ESP vì phân vùng DATA không bao giờ được
    /// tạo. Test này ghim rằng DATA luôn tồn tại và luôn được định dạng.
    #[test]
    fn luon_tao_ca_esp_va_data() {
        let tep = vec![(
            "boot/grub/grub.cfg".to_string(),
            b"set default=0\n".to_vec(),
        )];
        let mut dia = DiaGia::moi(256 * 1024 * 1024);
        let kq = tao_media(&mut dia, &yeu_cau(&tep), &mut KhongTheoDoi).unwrap();
        assert_eq!(kq.esp_bytes, PHAN_VUNG_BOOT_BYTES);
        assert!(kq.data_bytes > 100 * 1024 * 1024, "DATA phai lon");
        assert_eq!(kq.so_file, 1);
        assert_eq!(kq.byte_boot, 14); // len of the marker payload above
        assert_eq!(kq.dinh_dang_data, DataFs::Ntfs);
    }

    /// MBR phải có **đúng hai** entry, entry 1 active và loại ESP.
    #[test]
    fn mbr_hai_phan_vung() {
        let tep: Vec<(String, Vec<u8>)> = vec![];
        let mut dia = DiaGia::moi(256 * 1024 * 1024);
        let kq = tao_media(&mut dia, &yeu_cau(&tep), &mut KhongTheoDoi).unwrap();
        assert_eq!(kq.bang, TableKind::Mbr);
        let m = &dia.b[..512];
        assert_eq!([m[510], m[511]], [0x55, 0xAA]);
        assert_eq!(m[446], 0x80, "entry 1 must be active (BIOS needs it)");
        assert_eq!(m[446 + 4], table::mbr_type::ESP);
        assert_eq!(m[446 + 16 + 4], table::mbr_type::BASIC_DATA);
    }

    /// DATA phải **thật sự được định dạng**: boot sector NTFS nằm ở đầu phân vùng.
    #[test]
    fn data_duoc_dinh_dang_that() {
        let tep: Vec<(String, Vec<u8>)> = vec![];
        let mut dia = DiaGia::moi(256 * 1024 * 1024);
        let kq = tao_media(&mut dia, &yeu_cau(&tep), &mut KhongTheoDoi).unwrap();
        let o = kq.data_offset as usize;
        assert_eq!(
            &dia.b[o + 3..o + 11],
            b"NTFS    ",
            "data boot sector must be NTFS"
        );
    }

    /// ESP phải **thật sự được định dạng FAT**, không chỉ có boot sector.
    #[test]
    fn esp_duoc_dinh_dang_fat() {
        let tep: Vec<(String, Vec<u8>)> = vec![];
        let mut dia = DiaGia::moi(256 * 1024 * 1024);
        let kq = tao_media(&mut dia, &yeu_cau(&tep), &mut KhongTheoDoi).unwrap();
        let o = kq.esp_offset as usize;
        // fatfs 0.3.6 writes OEM "MSWIN4.1" (measured), not "MSDOS5.0".
        assert_eq!(
            &dia.b[o + 3..o + 11],
            b"MSWIN4.1",
            "ESP must carry a valid FAT boot sector"
        );
    }

    /// Thiết bị quá nhỏ bị từ chối **trước khi ghi**.
    #[test]
    fn thiet_bi_qua_nho_bi_tu_choi() {
        let tep: Vec<(String, Vec<u8>)> = vec![];
        let mut dia = DiaGia::moi(1024 * 1024);
        let mut y = yeu_cau(&tep);
        y.tong_byte = 1024 * 1024;
        let e = tao_media(&mut dia, &y, &mut KhongTheoDoi).unwrap_err();
        assert!(matches!(e, WorkflowError::GiaiDoanThatBai { .. }), "{e:?}");
        assert_eq!(
            &dia.b[..512],
            vec![0u8; 512],
            "must not write any byte when rejected"
        );
    }

    /// GPT phải ghi header + bảng entry + phân vùng bảo vệ.
    #[test]
    fn gpt_ghi_header_va_entry() {
        let tep: Vec<(String, Vec<u8>)> = vec![];
        let mut dia = DiaGia::moi(256 * 1024 * 1024);
        let mut y = yeu_cau(&tep);
        y.bang = TableKind::Gpt;
        let kq = tao_media(&mut dia, &y, &mut KhongTheoDoi).unwrap();
        assert_eq!(kq.bang, TableKind::Gpt);
        assert_eq!(&dia.b[512..520], b"EFI PART", "GPT header signature");
    }

    /// Mọi giai đoạn đều được báo, tiến độ tăng đơn điệu tới 100.
    #[test]
    fn bao_du_moi_giai_doan() {
        #[derive(Default)]
        struct Thu {
            ds: Vec<TienDo>,
        }
        impl TheoDoi for Thu {
            fn bao(&mut self, t: &TienDo) {
                self.ds.push(t.clone());
            }
            fn bi_huy(&self) -> bool {
                false
            }
        }
        let tep: Vec<(String, Vec<u8>)> = vec![];
        let mut dia = DiaGia::moi(256 * 1024 * 1024);
        let mut th = Thu::default();
        tao_media(&mut dia, &yeu_cau(&tep), &mut th).unwrap();
        let mut truoc = -1.0f32;
        for t in &th.ds {
            assert!(
                t.phan_tram >= truoc,
                "progress went backwards at {:?}",
                t.giai_doan
            );
            truoc = t.phan_tram;
        }
        assert!((truoc - 100.0).abs() < 0.01);
        assert_eq!(th.ds.last().unwrap().giai_doan, GiaiDoan::HoanTat);
    }
}
