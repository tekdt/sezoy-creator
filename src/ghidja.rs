//! `ghidja.rs` — ghi bảng phân vùng + nội dung **thuần Rust**, **không gán ký
//! tự ổ đĩa**.
//!
//! # Vì sao module này tồn tại
//!
//! Yêu cầu **bắt buộc** của owner (2026-11-26, `OD-147`):
//!
//! > *"Quan trọng, nếu có thể ghi mà không cần set ký tự ổ đĩa thì tốt, hạn chế
//! > làm gì mà ghi ký tự ổ đĩa lên phân vùng mới nhé. Vì không set ký tự ổ đĩa
//! > mà vẫn xử lý được mới là chuyên nghiệp"* — và *"đó là bắt buộc"*.
//!
//! Bản cũ dựng script `diskpart` + `assign letter=X` + `copy X:\...`. Ba hệ quả
//! thật, không chỉ là vấn đề thẩm mỹ:
//!
//! 1. **Chiếm chữ cái ổ của máy người dùng.** `A:`..`Z:` là tài nguyên dùng
//!    chung; người dùng có thể đã dùng hết ⇒ phải đi dò chữ cái trống, mỗi lần
//!    dò là một lần đua với tiến trình khác.
//! 2. **Khoảng đua thật.** `assign` trả về **trước khi** volume sẵn sàng ghi.
//! 3. **Không kiểm soát được byte.** `diskpart` nhận lệnh dạng văn bản; ta chỉ
//!    thấy kết quả cuối, không kiểm được từng sector.
//!
//! Cách ở đây: bọc **đúng khoảng byte** của phân vùng thành một đối tượng
//! `Read + Write + Seek`, rồi để `fatfs` ghi **thẳng qua offset**.
//!
//! # Kiến trúc đã đo (không phải suy đoán)
//!
//! * **`gptman` 3.1.1** (MIT OR Apache-2.0) — tạo GPT, tự căn chỉnh 1 MiB, tự
//!   ghi MBR bảo vệ. Chọn thay `gpt` vì `gpt` **không tự căn chỉnh**: đo được
//!   `add_partition(..., None)` đặt phân vùng ở **LBA 34** (16 KiB) ⇒ lệch khối
//!   xoá flash.
//! * **`fatfs` 0.3.6** (MIT) — định dạng FAT16 + ghi cây file.
//!
//! Bằng chứng đầy đủ ở `D:\sezoy-lab\partres\BAO_CAO_THU_VIEN.md`; firmware UEFI
//! nạp được GRUB2 2.12 từ phân vùng do module này ghi.
//!
//! # Cảnh báo an toàn
//!
//! Module này **không tự chọn thiết bị**. Nó nhận đường dẫn đã qua
//! [`crate::device::plan_write`] và [`crate::writer::final_gate`]. Nhưng vì nó
//! mở thiết bị ở chế độ ghi, nó **tự chặn** thêm hai thứ:
//!
//! * Đường dẫn **kết thúc** bằng `/` hoặc `\` (thư mục, không phải thiết bị).
//! * Đường dẫn **rỗng**.
//!
//! Không chặn theo danh sách trắng thiết bị: trên Linux là `/dev/sdX`, trên
//! Windows là `\\.\PhysicalDriveN`, và **danh sách trắng sẽ chặn nhầm** thiết bị
//! hợp lệ ở nền khác. Việc chọn đúng thiết bị là trách nhiệm của `device`.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Kích thước sector dùng cho đĩa USB (512 B — chuẩn của USB mass storage).
pub const SECTOR: u64 = 512;

/// Phân vùng boot mặc định: **64 MiB** — con số đã chốt ở `OD-133`.
///
/// Đủ chứa cây GRUB2 + iPXE + shim của **cả hai arch** (đo được: 865 file /
/// 19.0 MB, xem `usb-that.rs`), còn dư cho `grub.cfg` sinh theo phương án.
pub const PHAN_VUNG_BOOT_BYTES: u64 = 64 * 1024 * 1024;

/// GUID loại "EFI System Partition" (`C12A7328-F81F-11D2-BA4B-00A0C93EC93B`)
/// ghi theo **thứ tự byte trên đĩa**.
///
/// Vì sao hardcode mảng 16 byte thay vì chuỗi UUID: chuẩn GPT đổi **3 trường
/// đầu sang little-endian**, nên chuỗi đọc cho người và mảng byte trên đĩa
/// **khác nhau**. Viết thẳng mảng thì không thể nhầm.
const ESP_TYPE_GUID: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];

/// GUID ổ đĩa mặc định cho bảng phân vùng do Creator sinh.
///
/// Cố định (không ngẫu nhiên) để **cùng nội dung ⇒ cùng byte**: nhờ vậy kiểm
/// được bằng so sha256 giữa hai lần ghi, và `mkmedia` vẫn giữ tính tất định.
/// Đây là GUID **của cả bảng**, không phải của phân vùng.
pub const DISK_GUID_MAC_DINH: [u8; 16] = [
    0x4F, 0x5A, 0x45, 0x53, 0x00, 0x59, 0x22, 0x11, 0x33, 0x44, 0x53, 0x45, 0x5A, 0x4F, 0x59, 0x01,
];

/// Lý do ghi thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhiError {
    /// Đường dẫn không phải thiết bị (rỗng, hoặc là thư mục).
    KhongPhaiThietBi(String),
    /// Mở thiết bị thất bại (thiếu quyền, thiết bị bận...).
    MoThatBai { path: String, reason_do: String },
    /// Lỗi vào/ra khi ghi.
    Io(String),
    /// Nội dung vượt kích thước phân vùng.
    QuaNho { need: u64, co: u64 },
    /// Dựng bảng GPT thất bại.
    Gpt(String),
    /// Dựng FAT hoặc ghi file thất bại.
    Fat(String),
}

impl core::fmt::Display for GhiError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            GhiError::KhongPhaiThietBi(d) => write!(f, "not a device: {d}"),
            GhiError::MoThatBai { path, reason_do } => {
                write!(f, "opening {path} failed: {reason_do}")
            }
            GhiError::Io(m) => write!(f, "I/O error: {m}"),
            GhiError::QuaNho { need, co } => {
                write!(f, "content of {need} bytes exceeds the {co}-byte partition")
            }
            GhiError::Gpt(m) => write!(f, "partition table: {m}"),
            GhiError::Fat(m) => write!(f, "filesystem: {m}"),
        }
    }
}

/// Một **cửa sổ byte** trên thiết bị: mọi thao tác bị dịch đi `offset`.
///
/// Nhờ nó, `fatfs` chỉ thấy "một ổ đĩa bắt đầu từ byte 0" trong khi thật ra ta
/// đang ghi vào byte `offset` của thiết bị — tức là **vào phân vùng**, mà không
/// cần hệ điều hành biết phân vùng đó tồn tại.
pub struct VungPhanVung<D> {
    dev: D,
    offset: u64,
    len: u64,
    pos: u64,
}

impl<D: Seek> VungPhanVung<D> {
    pub fn new(mut dev: D, offset: u64, len: u64) -> io::Result<Self> {
        dev.seek(SeekFrom::Start(offset))?;
        Ok(VungPhanVung {
            dev,
            offset,
            len,
            pos: 0,
        })
    }
}

impl<D: Read + Seek> Read for VungPhanVung<D> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Không đọc quá ranh giới phân vùng: thiếu chốt này, `fatfs` đọc lấn
        // sang phân vùng sau và dựng bảng FAT sai mà không báo lỗi.
        let con = self.len.saturating_sub(self.pos);
        if con == 0 {
            return Ok(0);
        }
        let n = buf.len().min(con as usize);
        self.dev.seek(SeekFrom::Start(self.offset + self.pos))?;
        let read = self.dev.read(&mut buf[..n])?;
        self.pos += read as u64;
        Ok(read)
    }
}

impl<D: Write + Seek> Write for VungPhanVung<D> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let con = self.len.saturating_sub(self.pos);
        if con == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "write past the partition boundary",
            ));
        }
        let n = buf.len().min(con as usize);
        self.dev.seek(SeekFrom::Start(self.offset + self.pos))?;
        let write = self.dev.write(&buf[..n])?;
        self.pos += write as u64;
        Ok(write)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.dev.flush()
    }
}

impl<D: Seek> Seek for VungPhanVung<D> {
    fn seek(&mut self, vi: SeekFrom) -> io::Result<u64> {
        let moi = match vi {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(n) => self.len as i64 + n,
            SeekFrom::Current(n) => self.pos as i64 + n,
        };
        if moi < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative seek within the partition",
            ));
        }
        self.pos = moi as u64;
        self.dev.seek(SeekFrom::Start(self.offset + self.pos))?;
        Ok(self.pos)
    }
}

/// Kết quả một lần ghi: dùng để hiển thị và để kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KetQua {
    /// Byte đầu của phân vùng (đọc từ bảng GPT vừa ghi).
    pub offset_part_region: u64,
    /// Kích thước phân vùng.
    pub part_region_bytes: u64,
    /// Số file đã ghi.
    pub so_file: usize,
    /// Tổng byte đã ghi.
    pub total_byte: u64,
}

/// Chặn đường dẫn **không thể là thiết bị**.
///
/// Vì sao **không** dùng danh sách trắng: trên Linux là `/dev/sdX`, trên Windows
/// là `\\.\PhysicalDriveN`; danh sách trắng sẽ **chặn nhầm** nền kia. Chọn đúng
/// thiết bị là việc của [`crate::device`]. Ở đây chỉ loại hai thứ **chắc chắn
/// sai**: rỗng, và kết thúc bằng dấu phân cách (thư mục).
fn check_path(p: &str) -> Result<(), GhiError> {
    if p.is_empty() {
        return Err(GhiError::KhongPhaiThietBi("empty path".into()));
    }
    if p.ends_with('/') || p.ends_with('\\') {
        return Err(GhiError::KhongPhaiThietBi(format!(
            "{p} ends with a separator — this is a directory, not a device"
        )));
    }
    Ok(())
}

/// Ghi bảng phân vùng GPT + một phân vùng ESP, rồi ghi cây file vào đó.
///
/// ## Không có tham số chữ cái ổ đĩa — cố ý
///
/// Chữ ký hàm **không** nhận `mount`/`letter`. Muốn gán ký tự ổ đĩa thì phải
/// sửa chữ ký, tức là phải sửa **mọi** chỗ gọi ⇒ hành vi sai trở thành lỗi biên
/// dịch, không phải lỗi lúc chạy.
///
/// ## `files` giữ nguyên byte
///
/// Đường dẫn trong `files` dùng `/` làm phân cách (định dạng chuẩn nội bộ, xem
/// [`crate::mkmedia`]). `firmware` UEFI tìm theo `\`, nhưng `fatfs` **nhận cả
/// hai** và tự chuẩn hoá; đã đo thật (`OD-149`).
pub fn write_part_region_va_chain_build(
    path: &str,
    part_region_bytes: u64,
    files: &[(String, Vec<u8>)],
    disk_guid: [u8; 16],
) -> Result<KetQua, GhiError> {
    check_path(path)?;

    let total: u64 = files.iter().map(|(_, b)| b.len() as u64).sum();
    if total > part_region_bytes {
        return Err(GhiError::QuaNho {
            need: total,
            co: part_region_bytes,
        });
    }

    // ⚠️ Mở **read + write**: `DiskDevice`/`fatfs` đều cần `Read + Write + Seek`.
    // Mở chỉ-write cho ra `Access is denied (os error 5)` lúc ghi header (đo
    // trên Windows — `OD-147`). Mở read+write chạy đúng ở **cả hai** nền.
    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(Path::new(path))
        .map_err(|e| GhiError::MoThatBai {
            path: path.to_string(),
            reason_do: e.to_string(),
        })?;

    // --- 1. Bảng phân vùng GPT -------------------------------------------
    // `new_from` đọc ĐỘ DÀI thiết bị để suy `last_usable_lba`; nó **không ghi**
    // gì ở bước này.
    let mut gpt = gptman::GPT::new_from(&mut f, SECTOR, disk_guid)
        .map_err(|e| GhiError::Gpt(e.to_string()))?;

    // `find_first_place` tự căn theo `align` (mặc định 2048 sector = 1 MiB) —
    // đúng nơi cần cho phân vùng FAT, và khớp khối xoá flash.
    let sector_count = part_region_bytes / SECTOR;
    let bat = gpt
        .find_first_place(sector_count)
        .ok_or_else(|| GhiError::Gpt("could not find a place to put the partition".into()))?;

    gpt[1] = gptman::GPTPartitionEntry {
        partition_type_guid: ESP_TYPE_GUID,
        unique_partition_guid: [0x22; 16],
        starting_lba: bat,
        ending_lba: bat + sector_count - 1,
        attribute_bits: 0,
        partition_name: "SEZOY_BOOT".into(),
    };
    gpt.write_into(&mut f)
        .map_err(|e| GhiError::Gpt(e.to_string()))?;
    // MBR bảo vệ (loại 0xEE): firmware legacy thấy đĩa "đã dùng", Windows
    // không hiểu nhầm thành đĩa trống.
    gptman::GPT::write_protective_mbr_into(&mut f, SECTOR)
        .map_err(|e| GhiError::Gpt(e.to_string()))?;

    let offset = bat * SECTOR;

    // --- 2. FAT16 + nội dung, ghi QUA OFFSET ------------------------------
    let kq = write_fat16(&mut f, offset, part_region_bytes, files)?;
    f.sync_all().map_err(|e| GhiError::Io(e.to_string()))?;

    Ok(KetQua {
        offset_part_region: offset,
        part_region_bytes,
        so_file: kq.0,
        total_byte: kq.1,
    })
}

/// Định dạng FAT16 trong khoảng byte `[offset, offset+len)` rồi ghi `files`.
fn write_fat16<D: Read + Write + Seek>(
    dev: &mut D,
    offset: u64,
    len: u64,
    files: &[(String, Vec<u8>)],
) -> Result<(usize, u64), GhiError> {
    // Ghim FAT16 (không để `fatfs` tự chọn): firmware UEFI đọc FAT16 chắc chắn
    // nhất, và đó cũng là loại `diskpart fs=fat` sinh ra trên phân vùng 64 MiB
    // (đo: boot sector 0x36 = "FAT16", 65 196–65 499 cluster).
    let opts = fatfs::FormatVolumeOptions::new()
        .fat_type(fatfs::FatType::Fat16)
        .bytes_per_sector(SECTOR as u16)
        .total_sectors((len / SECTOR) as u32)
        .volume_label(*b"SEZOYBOOT  ");

    fatfs::format_volume(
        VungPhanVung::new(&mut *dev, offset, len).map_err(|e| GhiError::Io(e.to_string()))?,
        opts,
    )
    .map_err(|e| GhiError::Fat(format!("format: {e}")))?;

    let fs = fatfs::FileSystem::new(
        VungPhanVung::new(&mut *dev, offset, len).map_err(|e| GhiError::Io(e.to_string()))?,
        fatfs::FsOptions::new(),
    )
    .map_err(|e| GhiError::Fat(format!("reopen: {e}")))?;

    // ⚠️ Khối BẮT BUỘC: `root_dir()` trả `Dir<'b, T>` **mượn** `fs`, nên
    // `fs.unmount()` (nhận `self` theo giá trị) không gọi được khi còn ai mượn.
    let (so, total) = {
        let goc = fs.root_dir();
        let mut so = 0usize;
        let mut total = 0u64;
        for (duong, content) in files {
            // Thư mục cha tạo theo từng đoạn. `create_dir` lỗi khi đã tồn tại ⇒
            // chuyển sang `open_dir`, đúng cho cả hai ca.
            let part: Vec<&str> = duong.split('/').collect();
            let mut tm = goc.clone();
            for d in &part[..part.len() - 1] {
                tm = match tm.create_dir(d) {
                    Ok(x) => x,
                    Err(_) => tm
                        .open_dir(d)
                        .map_err(|e| GhiError::Fat(format!("open directory {d}: {e}")))?,
                };
            }
            let mut fh = tm
                .create_file(part[part.len() - 1])
                .map_err(|e| GhiError::Fat(format!("create {duong}: {e}")))?;
            fh.write_all(content)
                .map_err(|e| GhiError::Fat(format!("write {duong}: {e}")))?;
            fh.flush()
                .map_err(|e| GhiError::Fat(format!("flush {duong}: {e}")))?;
            so += 1;
            total += content.len() as u64;
        }
        (so, total)
    };
    fs.unmount()
        .map_err(|e| GhiError::Fat(format!("unmount: {e}")))?;

    // ⚠️ `fatfs` 0.3.6 sinh mục LFN rác trước `.`/`..` của thư mục con và
    // không cập nhật `FSInfo` (xem [`crate::fatfix`] — có trích dẫn đặc tả
    // Microsoft FAT32 v1.03). Sửa ở tầng byte sau khi thư viện ghi xong.
    let mut region2 =
        VungPhanVung::new(&mut *dev, offset, len).map_err(|e| GhiError::Io(e.to_string()))?;
    crate::fatfix::fix_dot_entries(&mut region2).map_err(|e| GhiError::Fat(e))?;
    crate::fatfix::write_fsinfo(&mut region2).map_err(|e| GhiError::Fat(e))?;
    Ok((so, total))
}

/// Đọc lại phân vùng **qua offset** và đếm cây file — dùng để kiểm sau khi ghi
/// mà **không** gán ký tự ổ đĩa.
///
/// Vì sao cần hàm riêng: nếu kiểm bằng `std::fs::metadata("E:\\file")` thì phép
/// kiểm **phụ thuộc chính thứ ta vừa bỏ** (ký tự ổ đĩa), và không chứng minh
/// được yêu cầu owner. Đọc qua `fatfs` + offset kiểm đúng cái đã ghi.
///
/// Trả `(số file, tổng byte)`.
pub fn read_back_count(path: &str, part_region_bytes_start: u64) -> Result<(usize, u64), GhiError> {
    let _ = part_region_bytes_start; // kích thước đọc từ chính bảng GPT
    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(Path::new(path))
        .map_err(|e| GhiError::MoThatBai {
            path: path.to_string(),
            reason_do: e.to_string(),
        })?;

    // Đọc bảng GPT để biết phân vùng nằm ở đâu — **không** hard-code LBA, vì
    // Windows đặt phân vùng ở 64 KiB cho ổ nhỏ còn ta ở 1 MiB (`OD-147`).
    let gpt = gptman::GPT::read_from(&mut f, SECTOR).map_err(|e| GhiError::Gpt(e.to_string()))?;
    let (so, p) = gpt
        .iter()
        .find(|(_, p)| p.is_used())
        .ok_or_else(|| GhiError::Gpt("no partitions".into()))?;
    let _ = so;
    let offset = p.starting_lba * SECTOR;
    let len = (p.ending_lba - p.starting_lba + 1) * SECTOR;

    let fs2 = fatfs::FileSystem::new(
        VungPhanVung::new(&mut f, offset, len).map_err(|e| GhiError::Io(e.to_string()))?,
        fatfs::FsOptions::new(),
    )
    .map_err(|e| GhiError::Fat(format!("mo: {e}")))?;

    let (so_file, total) = {
        let goc = fs2.root_dir();
        count_after(&goc, 0)
    };
    fs2.unmount()
        .map_err(|e| GhiError::Fat(format!("unmount: {e}")))?;
    Ok((so_file, total))
}

/// Đếm đệ quy số file + tổng byte.
///
/// ⚠️ `sau` là chốt chống đệ quy vô hạn — đã mắc thật: `stack overflow` khi
/// duyệt cây, vì entry `..` trỏ ngược lên cha. `Dir::iter()` của FatFS **có**
/// bỏ qua `.`/`..`, nhưng vẫn phải chặn độ sâu để một ảnh hỏng không treo tiến
/// trình.
fn count_after<T: fatfs::ReadWriteSeek>(dir: &fatfs::Dir<T>, after: u32) -> (usize, u64) {
    let mut so = 0usize;
    let mut total = 0u64;
    if after > 16 {
        return (so, total);
    }
    for e in dir.iter() {
        let Ok(e) = e else { continue };
        let name = e.file_name();
        if name == "." || name == ".." {
            continue;
        }
        if e.is_dir() {
            if let Ok(d) = dir.open_dir(&name) {
                let (s, t) = count_after(&d, after + 1);
                so += s;
                total += t;
            }
        } else {
            so += 1;
            total += e.len();
        }
    }
    (so, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Đường dẫn rỗng hoặc kết thúc bằng dấu phân cách ⇒ từ chối **trước khi**
    /// mở thiết bị (không để lỗi mơ hồ kiểu "không mở được").
    #[test]
    fn rejects_paths_that_are_not_devices() {
        assert!(matches!(
            check_path(""),
            Err(GhiError::KhongPhaiThietBi(_))
        ));
        assert!(matches!(
            check_path("E:\\"),
            Err(GhiError::KhongPhaiThietBi(_))
        ));
        assert!(matches!(
            check_path("/mnt/usb/"),
            Err(GhiError::KhongPhaiThietBi(_))
        ));
        // Duong dan thiet bi that: ca hai nen deu qua.
        assert!(check_path(r"\\.\PhysicalDrive2").is_ok());
        assert!(check_path("/dev/sdb").is_ok());
        assert!(check_path("out/test.img").is_ok());
    }

    /// Nội dung vượt phân vùng ⇒ từ chối **trước khi** mở thiết bị.
    ///
    /// Quan trọng vì ngược lại ta đã ghi bảng phân vùng vào đĩa rồi mới phát
    /// hiện thiếu chỗ — đĩa đã bị phá.
    #[test]
    fn refuses_before_touching_device_when_payload_too_big() {
        let files = vec![("a.bin".to_string(), vec![0u8; 4096])];
        let e = write_part_region_va_chain_build("/dev/khong-ton-tai", 1024, &files, [0u8; 16]);
        // Phai la QuaNho, KHONG phai MoThatBai ⇒ chứng minh nó chặn TRƯỚC khi mở.
        assert!(matches!(e, Err(GhiError::QuaNho { .. })), "{e:?}");
    }

    /// Cửa sổ byte không cho đọc/ghi vượt ranh giới phân vùng.
    ///
    /// Đây là bất biến an toàn: thiếu nó, `fatfs` ghi lấn sang vùng dữ liệu
    /// (hoặc sang đĩa khác trong ảnh) mà không báo lỗi.
    #[test]
    fn byte_window_never_reads_or_writes_past_its_end() {
        let mut goc = std::io::Cursor::new(vec![0u8; 4096]);
        let mut v = VungPhanVung::new(&mut goc, 1024, 512).unwrap();
        // Ghi 600 byte vao cua so 512 byte: fatfs se doi 512, ta phai tu choi phan du.
        let du = vec![0xAAu8; 600];
        let write = v.write(&du).unwrap();
        assert_eq!(write, 512, "chi duoc ghi trong cua so");
        // Da het cho: ghi tiep phai loi, khong im lang bo qua.
        assert!(v.write(&[1u8]).is_err(), "ghi qua cuoi phai loi");
        // Doc cung vay.
        v.seek(SeekFrom::Start(0)).unwrap();
        let mut buf = vec![0u8; 4096];
        let n = v.read(&mut buf).unwrap();
        assert_eq!(n, 512, "chi doc duoc trong cua so");
    }

    /// `seek` dịch đúng theo `offset` — nếu sai, ta ghi nhầm vào vùng khác của
    /// đĩa (ví dụ đè lên bảng phân vùng).
    #[test]
    fn seek_translates_by_partition_offset() {
        let mut goc = std::io::Cursor::new(vec![0u8; 4096]);
        let mut v = VungPhanVung::new(&mut goc, 2048, 1024).unwrap();
        v.seek(SeekFrom::Start(100)).unwrap();
        v.write_all(b"X").unwrap();
        let report = goc.into_inner();
        // Byte phai roi vao 2048 + 100 = 2148, KHONG phai 100.
        assert_eq!(report[2148], b'X');
        assert_eq!(report[100], 0, "khong duoc cham vao offset 100");
    }

    /// Bốn byte đầu của phân vùng, sau khi ghi, phải là boot sector FAT hợp lệ
    /// và **nằm đúng chỗ** — đây là phép kiểm "ghi đúng nơi" không cần đĩa thật.
    #[test]
    fn writes_a_valid_fat_boot_sector_at_the_right_offset() {
        let mut anh = tempfile_like(8 * 1024 * 1024);
        let files = vec![("EFI/BOOT/x.efi".to_string(), vec![0x5Au8; 300])];
        let kq = write_part_region_va_chain_build_cursor(&mut anh, 2 * 1024 * 1024, &files)
            .expect("phai ghi duoc");
        assert_eq!(kq.so_file, 1);
        assert_eq!(kq.total_byte, 300);
        let o = kq.offset_part_region as usize;
        let b = anh.into_inner();
        assert_eq!(b[o + 510], 0x55);
        assert_eq!(b[o + 511], 0xAA);
        // Truoc phan vung (vung LBA 0..) phai KHONG phai boot sector FAT.
        assert_ne!(b[510], 0x55, "khong duoc ghi FAT vao LBA 0");
        assert_ne!(b[511], 0xAA, "khong duoc ghi FAT vao LBA 0");
    }

    /// Bản dùng `Cursor` của `ghi_phan_vung_va_noi_dung` để test không cần đĩa.
    fn write_part_region_va_chain_build_cursor(
        dev: &mut std::io::Cursor<Vec<u8>>,
        part_region_bytes: u64,
        files: &[(String, Vec<u8>)],
    ) -> Result<KetQua, GhiError> {
        let mut gpt = gptman::GPT::new_from(&mut *dev, SECTOR, [0x11; 16])
            .map_err(|e| GhiError::Gpt(e.to_string()))?;
        let so = part_region_bytes / SECTOR;
        let bat = gpt
            .find_first_place(so)
            .ok_or_else(|| GhiError::Gpt("het cho".into()))?;
        gpt[1] = gptman::GPTPartitionEntry {
            partition_type_guid: ESP_TYPE_GUID,
            unique_partition_guid: [0x22; 16],
            starting_lba: bat,
            ending_lba: bat + so - 1,
            attribute_bits: 0,
            partition_name: "SEZOY_BOOT".into(),
        };
        gpt.write_into(&mut *dev)
            .map_err(|e| GhiError::Gpt(e.to_string()))?;
        let offset = bat * SECTOR;
        let (so_file, total) = write_fat16(&mut *dev, offset, part_region_bytes, files)?;
        Ok(KetQua {
            offset_part_region: offset,
            part_region_bytes,
            so_file,
            total_byte: total,
        })
    }

    /// "Thiết bị" giả: `Cursor` trên `Vec` (không chạm đĩa nào).
    fn tempfile_like(n: usize) -> std::io::Cursor<Vec<u8>> {
        std::io::Cursor::new(vec![0u8; n])
    }
}
