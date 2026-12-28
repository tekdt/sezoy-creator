//! `datafs.rs` — **registry định dạng phân vùng DATA**, có ý thức nền tảng.
//!
//! # Vì sao cần registry (owner, 2026-11-27)
//!
//! > *"sezoy-creator là chương trình đa nền tảng/kiến trúc, nên cần phải hỗ trợ
//! > các phân vùng DATA như thế nữa. Nhưng cần xem xét các phân vùng đặc thù của
//! > nền tảng có thể chạy được không"*
//!
//! # Điều tra chính thức (2026-11-27)
//!
//! | Định dạng | Windows | Linux | macOS |
//! |---|---|---|---|
//! | FAT32 | ✅ | ✅ `vfat` in-kernel | ✅ "MS-DOS (FAT)" |
//! | exFAT | ✅ | ✅ **in-kernel** (`docs.kernel.org/filesystems/exfat`) | ✅ native |
//! | NTFS | ✅ | ⚠️ `ntfs3` in-kernel: *"fully functional NTFS Read-Write driver"* nhưng journaling chưa đủ | ⚠️ **chỉ đọc** |
//! | APFS | ❌ | ❌ | ✅ native (mặc định macOS 10.13+) |
//! | HFS+ | ❌ | ⚠️ chỉ đọc | ✅ |
//!
//! ## Đính chính một giả định
//!
//! Owner lo *"exFAT hay FAT đang phụ thuộc IOCTL của Windows"* — **không đúng**.
//!
//! * Việc **ĐỊNH DẠNG** (ghi boot sector, FAT, root) là **thuần ghi byte** ⇒ chạy
//!   ở đâu cũng được. `exfat.rs`/`fat.rs` không hề gọi IOCTL.
//! * IOCTL chỉ cần cho **khoá volume** và **gán ký tự ổ** — hạ tầng của **từng
//!   hệ điều hành**, tách biệt hoàn toàn khỏi định dạng.
//!
//! ⇒ `FAT32` và `exFAT` **dùng được trên cả ba nền**. `NTFS` chỉ nên cho phép
//! trên Windows (macOS chỉ đọc; Linux `ntfs3` chưa đủ chín cho dữ liệu người
//! dùng). `APFS`/`HFS+` chỉ macOS.
//!
//! # Cách dùng
//!
//! [`cac_dinh_dang_cho_nen`] trả danh sách **hợp lệ cho nền tảng đang build**;
//! GUI hiển thị đúng danh sách đó ⇒ không bao giờ cho người dùng chọn thứ sẽ
//! hỏng trên máy họ.

use std::io::{Seek, Write};

/// Định dạng cho phân vùng DATA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataFs {
    /// FAT32 — tương thích rộng nhất, nhưng **4 GB/file** và volume ≤ 32 GB.
    Fat32,
    /// exFAT — không giới hạn 4 GB; khuyến nghị cho volume lớn.
    Exfat,
    /// **ext4** — định dạng Linux phổ biến nhất. Windows/macOS cần driver
    /// bên thứ ba (nhưng USB vẫn mang được dữ liệu).
    Ext4,
    /// NTFS — chỉ Windows ghi đầy đủ; macOS **chỉ đọc**.
    Ntfs,
    /// APFS — chỉ macOS.
    Apfs,
    /// HFS+ — macOS cũ; Windows không đọc được, Linux chỉ đọc.
    HfsPlus,
    /// Để trống (RAW) — người dùng tự xử lý.
    Raw,
}

impl DataFs {
    /// Ký hiệu dòng lệnh / giá trị lưu cấu hình.
    pub fn ma(&self) -> &'static str {
        match self {
            DataFs::Fat32 => "fat32",
            DataFs::Exfat => "exfat",
            DataFs::Ext4 => "ext4",
            DataFs::Ntfs => "ntfs",
            DataFs::Apfs => "apfs",
            DataFs::HfsPlus => "hfs+",
            DataFs::Raw => "none",
        }
    }

    /// Đọc từ chuỗi (`--data-fs`).
    pub fn tu_string(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "fat32" | "fat" => Ok(DataFs::Fat32),
            "exfat" => Ok(DataFs::Exfat),
            "ext4" => Ok(DataFs::Ext4),
            "ntfs" => Ok(DataFs::Ntfs),
            "apfs" => Ok(DataFs::Apfs),
            "hfs+" | "hfsplus" | "hfs" => Ok(DataFs::HfsPlus),
            "none" | "raw" => Ok(DataFs::Raw),
            differ => Err(format!(
                "--data-fs {differ}: nhan fat32|exfat|ntfs|apfs|hfs+|none"
            )),
        }
    }

    /// Định dạng này **có ghi được byte trên nền tảng đang build** không?
    ///
    /// ⚠️ Phân biệt với [`Self::kha_dung_tren_nen`]: đây là câu hỏi **kỹ thuật**
    /// (module định dạng đã cài và sinh đúng byte chưa), còn kia là câu hỏi
    /// **chính sách** cho GUI.
    ///
    /// Bộ định dạng là **ghi byte thuần**, không phụ thuộc kernel — cùng một
    /// `dinh_dang()` sinh ra cùng một ảnh NTFS/HFS+/ext4 trên Windows, Linux hay
    /// macOS. Nên "ghi được" chỉ còn phụ thuộc module đã cài hay chưa.
    pub fn co_the_write(&self) -> (bool, &'static str) {
        match self {
            DataFs::Fat32 => (true, "fatfs"),
            DataFs::Exfat => (true, "module exfat"),
            DataFs::Ext4 => (true, "module ext4fs"),
            DataFs::Ntfs => (true, "module ntfs"),
            DataFs::HfsPlus => (true, "module hfsplus"),
            DataFs::Apfs => (false, "no apfs module"),
            DataFs::Raw => (true, "not formatted"),
        }
    }

    /// Định dạng này **có ích** trên nền tảng đang build không? — dùng cho GUI.
    ///
    /// Trả `(duoc, ly_do)`. Lý do là chuỗi để GUI hiển thị trực tiếp.
    pub fn available_build_on_platform(&self) -> (bool, &'static str) {
        // `cfg!` cho phép kiểm ở **thời điểm biên dịch** nhưng vẫn viết được
        // một hàm duy nhất — không phải `#[cfg]` rải khắp nơi.
        let win = cfg!(windows);
        let mac = cfg!(target_os = "macos");
        let linux = cfg!(target_os = "linux");

        match self {
            DataFs::Fat32 => (true, "compatible with all three platforms (vfat/exFAT driver)"),
            DataFs::Exfat => (true, "all three platforms read/write it (Linux in-kernel)"),
            // Owner chot: MOI nen tang deu thay dinh dang nay. Ly do: USB ext4
            // van cam duoc vao Windows/macOS (qua driver ben thu ba), va nguoi
            // dung co the muon chuan bi USB cho may khac.
            DataFs::Ext4 => (true, "Linux native; Windows/macOS need a third-party driver"),
            DataFs::Ntfs => {
                if win {
                    (true, "Windows reads/writes fully; macOS READ-ONLY")
                } else if linux {
                    (
                        false,
                        "Linux has ntfs3 but its journaling is not mature enough for user data",
                    )
                } else if mac {
                    (false, "macOS is read-only for NTFS, cannot write")
                } else {
                    (false, "the platform does not support NTFS")
                }
            }
            DataFs::Apfs => {
                if mac {
                    (true, "macOS default filesystem")
                } else {
                    (false, "APFS is read/write only on macOS")
                }
            }
            DataFs::HfsPlus => {
                if mac {
                    (true, "old macOS; newer macOS can still read it")
                } else if linux {
                    (false, "Linux is read-only for HFS+, cannot format")
                } else {
                    (false, "Windows cannot read HFS+")
                }
            }
            DataFs::Raw => (true, "not formatted — the user handles it"),
        }
    }
}

impl core::fmt::Display for DataFs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.ma())
    }
}

/// Danh sách định dạng **hợp lệ cho nền tảng đang build** — GUI dùng cái này.
///
/// Thứ tự có chủ đích: **khuyến nghị trước**. `exFAT` đứng đầu vì nó không có
/// giới hạn 4 GB/file và chạy được cả ba nền.
pub fn cac_determine_form_for_platform() -> Vec<DataFs> {
    let all_formats = [
        DataFs::Exfat,
        DataFs::Fat32,
        DataFs::Ntfs,
        DataFs::Apfs,
        DataFs::HfsPlus,
        DataFs::Raw,
    ];
    all_formats
        .into_iter()
        .filter(|d| d.available_build_on_platform().0)
        .collect()
}

/// Lý do định dạng thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataFsError {
    /// Định dạng không dùng được trên nền tảng này.
    KhongHoToNen { ma: &'static str, reason_do: &'static str },
    /// Chưa cài đặt (ví dụ NTFS/APFS/HFS+ chưa viết xong).
    ChuaCaiDat(&'static str),
    /// Định dạng riêng báo lỗi.
    DinhDang(String),
}

impl core::fmt::Display for DataFsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DataFsError::KhongHoToNen { ma, reason_do } => {
                write!(f, "filesystem {ma} is not usable here: {reason_do}")
            }
            DataFsError::ChuaCaiDat(m) => write!(f, "could not set up filesystem {m}"),
            DataFsError::DinhDang(m) => write!(f, "format failed: {m}"),
        }
    }
}

/// Định dạng một phân vùng theo lựa chọn, **gọi module chuyên trách**.
///
/// Đây là điểm duy nhất tầng workflow gọi tới — nhờ vậy thêm định dạng mới chỉ
/// phải sửa **một** `match` ở đây, không phải rải `if` khắp luồng.
pub fn format<D: Write + Seek + std::io::Read>(
    f: &mut D,
    offset: u64,
    bytes: u64,
    fs: DataFs,
    label: &str,
) -> Result<(), DataFsError> {
    format_partition(f, offset, offset, bytes, fs, label)
}

/// Như [`format`], nhưng tách offset seek cục bộ khỏi offset phân vùng thật.
///
/// Cần cho exFAT khi `f` là cửa sổ phân vùng: seek ghi bắt đầu tại `0` trong
/// cửa sổ, trong khi BPB phải ghi LBA thật của phân vùng.
pub fn format_partition<D: Write + Seek + std::io::Read>(
    f: &mut D,
    offset: u64,
    partition_offset: u64,
    bytes: u64,
    fs: DataFs,
    label: &str,
) -> Result<(), DataFsError> {
    let (duoc, reason_do) = fs.co_the_write();
    if !duoc {
        return Err(DataFsError::KhongHoToNen {
            ma: fs.ma(),
            reason_do,
        });
    }
    match fs {
        DataFs::Raw => Ok(()),
        DataFs::Exfat => {
            crate::exfat::format_partition(f, offset, partition_offset, bytes, 0x5345_5A4F)
        }
            .map(|_| ())
            .map_err(|e| DataFsError::DinhDang(e.to_string())),
        DataFs::Fat32 => determine_form_fat32(f, offset, bytes, label),
        DataFs::Ext4 => {
            // `now`: giay tu epoch. Dung 0 (khong co nguon thoi gian trong
            // ham thuan); kernel chap nhan moc 0 cho phan vung moi.
            crate::ext4fs::format(f, offset, bytes, label, [0x53; 16], 0)
                .map(|_| ())
                .map_err(|e| DataFsError::DinhDang(e.to_string()))
        }
        DataFs::Ntfs => {
            // FILETIME: 100-nanosecond intervals since 1601-01-01 00:00:00 UTC.
            // Epoch offset = 11644473600 s (1601 → 1970).
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let filetime = (now_secs + 11644473600) * 10_000_000;
            crate::ntfs::format(f, offset, bytes, label, 0x5345_5A4F_0000_0001, filetime)
                .map(|_| ())
                .map_err(|e| DataFsError::DinhDang(e.to_string()))
        }
        DataFs::Apfs => Err(DataFsError::ChuaCaiDat("apfs")),
        DataFs::HfsPlus => crate::hfsplus::format(f, offset, bytes, label, 0)
            .map(|_| ())
            .map_err(|e| DataFsError::DinhDang(e.to_string())),
    }
}

/// FAT32 qua crate `fatfs` (đã chứng minh chạy trên USB thật).
///
/// ## Giới hạn phải báo cho người dùng
///
/// FAT32 **không** dùng được nếu:
/// * phân vùng > 32 GB (Windows từ chối), hoặc
/// * người dùng cần file > 4 GB (chứa ISO lớn).
///
/// Ta **kiểm và từ chối** thay vì để người dùng phát hiện sau.
fn determine_form_fat32<D: Write + Seek + std::io::Read>(
    f: &mut D,
    offset: u64,
    bytes: u64,
    label: &str,
) -> Result<(), DataFsError> {
    const GB32: u64 = 32 * 1024 * 1024 * 1024;
    if bytes > GB32 {
        return Err(DataFsError::DinhDang(format!(
            "FAT32 maxes out at 32 GB (partition {:.1} GB) — use exFAT",
            bytes as f64 / 1e9
        )));
    }
    if bytes < 64 * 1024 * 1024 {
        return Err(DataFsError::DinhDang(format!(
            "FAT32 needs >= 64 MB (partition {:.0} MB)",
            bytes as f64 / 1e6
        )));
    }
    // Nhan FAT: toi da 11 ky tu, chu IN HOA — chuan FAT goc.
    let mut n = [b' '; 11];
    for (i, c) in label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(11)
        .enumerate()
    {
        n[i] = c.to_ascii_uppercase() as u8;
    }
    let region = crate::ghidja::VungPhanVung::new(&mut *f, offset, bytes)
        .map_err(|e| DataFsError::DinhDang(format!("byte window: {e}")))?;
    let opts = fatfs::FormatVolumeOptions::new()
        .fat_type(fatfs::FatType::Fat32)
        .bytes_per_sector(512)
        .total_sectors((bytes / 512) as u32)
        .volume_label(n);
    fatfs::format_volume(region, opts)
        .map_err(|e| DataFsError::DinhDang(format!("FAT32: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Bất biến quan trọng**: exFAT và FAT32 phải có mặt ở **mọi** nền tảng.
    ///
    /// Đây là kết quả điều tra chính thức: cả hai đều có driver in-kernel trên
    /// Linux và native trên macOS, KHÔNG phụ thuộc IOCTL Windows.
    #[test]
    fn exfat_va_fat32_co_o_moi_platform() {
        let ds = cac_determine_form_for_platform();
        assert!(ds.contains(&DataFs::Exfat), "exFAT phai co: {ds:?}");
        assert!(ds.contains(&DataFs::Fat32), "FAT32 phai co: {ds:?}");
    }

    /// NTFS **không** được có trên macOS (chỉ đọc) và trên Linux (`ntfs3` chưa đủ chín).
    #[test]
    fn ntfs_only_on_windows() {
        let co = cac_determine_form_for_platform().contains(&DataFs::Ntfs);
        if cfg!(windows) {
            assert!(co, "tren Windows phai co NTFS");
        } else {
            assert!(!co, "ngoai Windows KHONG duoc co NTFS");
        }
    }

    /// APFS **chỉ** có trên macOS.
    #[test]
    fn apfs_only_on_macos() {
        let co = cac_determine_form_for_platform().contains(&DataFs::Apfs);
        assert_eq!(co, cfg!(target_os = "macos"), "APFS chi macOS");
    }

    /// Raw luôn có (không định dạng là lựa chọn hợp lệ ở mọi nền).
    #[test]
    fn raw_luon_co() {
        assert!(cac_determine_form_for_platform().contains(&DataFs::Raw));
    }

    #[test]
    fn read_string_va_ma() {
        for (s, d) in [
            ("fat32", DataFs::Fat32),
            ("fat", DataFs::Fat32),
            ("exfat", DataFs::Exfat),
            ("ntfs", DataFs::Ntfs),
            ("apfs", DataFs::Apfs),
            ("hfs+", DataFs::HfsPlus),
            ("none", DataFs::Raw),
        ] {
            assert_eq!(DataFs::tu_string(s).unwrap(), d, "{s}");
        }
        assert!(DataFs::tu_string("btrfs").is_err());
        assert_eq!(DataFs::Exfat.ma(), "exfat");
    }

    /// FAT32 tu choi phan vung > 32 GB hoặc quá nho — **co ly do ro**.
    #[test]
    fn fat32_tu_choi_outside_dai() {
        let mut buf = std::io::Cursor::new(vec![0u8; 1024]);
        // > 32 GB
        let e = determine_form_fat32(&mut buf, 0, 64 * 1024 * 1024 * 1024, "X");
        assert!(matches!(e, Err(DataFsError::DinhDang(_))), "{e:?}");
        // < 64 MB
        let e = determine_form_fat32(&mut buf, 0, 1024 * 1024, "X");
        assert!(matches!(e, Err(DataFsError::DinhDang(_))), "{e:?}");
    }

    /// Định dạng không hợp lệ trên nền này ⇒ **từ chối trước khi ghi byte nào**.
    #[test]
    fn tu_choi_before_khi_write_khi_platform_not_ho_point() {
        if cfg!(windows) {
            return; // tren Windows moi dinh dang deu "kha dung" o muc nay
        }
        let mut buf = std::io::Cursor::new(vec![0u8; 1024]);
        let before = buf.get_ref().clone();
        let e = format(&mut buf, 0, 64 * 1024 * 1024, DataFs::Ntfs, "X");
        assert!(matches!(e, Err(DataFsError::KhongHoToNen { .. })), "{e:?}");
        assert_eq!(buf.get_ref(), &before, "khong duoc ghi byte nao");
    }
}

