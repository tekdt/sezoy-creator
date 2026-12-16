//! `don.rs` — **dọn thiết bị bằng Rust thuần**, không gọi `diskpart`.
//!
//! # Vì sao bỏ `diskpart` (owner, 2026-11-27)
//!
//! > *"Hành vi kernel luôn gán ký tự ổ đĩa khi sử dụng diskpart. Vậy nên, tôi nghĩ
//! > cần viết một module Rust để dọn dẹp ổ USB thay vì phụ thuộc vào diskpart
//! > (còn phụ thuộc ngôn ngữ hệ điều hành nữa)"*
//!
//! Ba lý do, mỗi cái đều đã cắn thật trong `OD-151`:
//!
//! 1. **Phụ thuộc NGÔN NGỮ.** `chay_diskpart` của ta đọc stdout để biết thành/bại
//!    (`DiskPart succeeded`, `Virtual Disk Service error`). Trên Windows bản
//!    Việt/Nhật/Pháp các chuỗi đó **khác** ⇒ code im lặng sai. Đây là lỗi tiềm ẩn
//!    nghiêm trọng, không phải khó chịu về phong cách.
//! 2. **Kernel tự mount.** `diskpart clean` khiến kernel quét lại và **gán ký tự
//!    ổ** cho phân vùng vừa hiện ra ⇒ khoá thiết bị ⇒ `os error 5`/`21`.
//! 3. **Không kiểm soát được byte.** Ta chỉ thấy kết quả cuối, không biết
//!    `diskpart` ghi gì vào đâu.
//!
//! # Cách làm
//!
//! Xoá dấu hiệu phân vùng cũ bằng cách **ghi 0** vào đúng các vùng đĩa:
//!
//! * **LBA 0** — MBR / PMBR (bảng phân vùng sơ cấp).
//! * **LBA 1..33** — header GPT + mảng entry (64 sector dự phòng cho 4096).
//! * **Cuối đĩa** — header GPT **dự phòng** + mảng entry dự phòng.
//!
//! Sau đó đĩa trông như "trống hoàn toàn" với firmware và với Windows, nên
//! kernel **không** mount gì và **không** gán ký tự ổ.
//!
//! # Ranh giới an toàn
//!
//! Module này **không** tự chọn thiết bị. Nó nhận đường dẫn đã qua cổng an toàn
//! của tầng trên (`ghi-usb::kiem_cong`, 8 test). Nhưng nó **tự chặn** thêm:
//!
//! * Đường dẫn không phải dạng thiết bị ⇒ từ chối.
//! * `bytes` = 0 ⇒ từ chối (không biết đĩa dài bao nhiêu thì không xoá được
//!   phần cuối — xoá sai chỗ là phá dữ liệu).

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};

use crate::sector::SectorSize;

/// Số sector đầu cần xoá: LBA 0 (MBR) + LBA 1 (header GPT) + mảng entry.
///
/// Mảng entry GPT mặc định là **128 entry × 128 byte = 16 KiB = 32 sector**
/// (với 512). Với 4096 chỉ cần 4 sector, nhưng xoá dư 32 sector đầu là **vô hại**
/// (vùng đó luôn là reserved). Dùng 33 để chắc chắn phủ hết cả hai trường hợp.
const SECTOR_DAU: u64 = 33;

/// Lý do dọn thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DonError {
    /// Đường dẫn rỗng hoặc trông như thư mục.
    KhongPhaiThietBi(String),
    /// Không biết độ dài thiết bị ⇒ không xoá được phần cuối.
    KhongBietDoDai,
    /// Thiết bị quá nhỏ cho thao tác an toàn.
    QuaNho { bytes: u64, need: u64 },
    /// Mở thất bại.
    MoThatBai { path: String, reason_do: String },
    /// Lỗi vào/ra.
    Io(String),
}

impl core::fmt::Display for DonError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DonError::KhongPhaiThietBi(d) => write!(f, "not a device: {d:?}"),
            DonError::KhongBietDoDai => write!(
                f,
                "unknown device size — cannot wipe the spare area at tail_of"
            ),
            DonError::QuaNho { bytes, need } => {
                write!(f, "device {bytes} bytes is too small (need >= {need})")
            }
            DonError::MoThatBai { path, reason_do } => {
                write!(f, "opening {path} failed: {reason_do}")
            }
            DonError::Io(m) => write!(f, "I/O error: {m}"),
        }
    }
}

/// Kết quả một lần dọn — để tầng trên hiển thị và **kiểm lại bằng byte**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KetQuaDon {
    /// Số sector đầu đã ghi 0.
    pub sector_start: u64,
    /// Số sector cuối đã ghi 0.
    pub sector_end: u64,
    /// Tổng byte đã ghi 0.
    pub total_byte: u64,
}

/// Tính vùng cần xoá ở **cuối** đĩa.
///
/// Header GPT dự phòng ở LBA cuối cùng; mảng entry dự phòng chiếm
/// `ceil(128*128/sector)` sector ngay trước nó. Xoá dư thêm vài sector là vô hại,
/// xoá **thiếu** thì firmware vẫn thấy GPT cũ ⇒ phải tính đủ.
pub fn tail_region(total_byte: u64, ss: SectorSize) -> u64 {
    let ssb = ss.bytes_u64();
    let total_sector = total_byte / ssb;
    // 32 sector mang entry (128 entry x 128 byte / 512) — dung 32 co dinh la
    // du cho ca 512 va 4096 (o 4096 chi can 4).
    let carry = 32u64;
    let need = 1 /* header du phong */ + carry;
    if total_sector <= need + SECTOR_DAU {
        // Dia qua nho: xoa ca hai dau se chong nhau. Tra 0 de tang tren tu choi.
        0
    } else {
        need
    }
}

/// **Dọn thiết bị**: ghi 0 vào vùng phân vùng sơ cấp và dự phòng.
///
/// Không gọi công cụ ngoài, không phụ thuộc ngôn ngữ hệ điều hành.
pub fn wipe_device(path: &str, total_byte: u64, ss: SectorSize) -> Result<KetQuaDon, DonError> {
    if path.is_empty() || path.ends_with('\\') || path.ends_with('/') {
        return Err(DonError::KhongPhaiThietBi(path.to_string()));
    }
    if total_byte == 0 {
        return Err(DonError::KhongBietDoDai);
    }
    let ssb = ss.bytes_u64();
    let total_sector = total_byte / ssb;
    let end = tail_region(total_byte, ss);
    if end == 0 {
        return Err(DonError::QuaNho {
            bytes: total_byte,
            need: (SECTOR_DAU + 33) * ssb,
        });
    }
    if total_sector <= SECTOR_DAU {
        return Err(DonError::QuaNho {
            bytes: total_byte,
            need: SECTOR_DAU * ssb,
        });
    }

    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| DonError::MoThatBai {
            path: path.to_string(),
            reason_do: e.to_string(),
        })?;

    // Vung dau: 33 sector = 0.
    let not_start = vec![0u8; (SECTOR_DAU * ssb) as usize];
    write_build_block(&mut f, 0, &not_start, ssb)?;

    // Vung tail_of: header + mang entry du phong.
    let vi_tri_end = (total_sector - end) * ssb;
    let not_end = vec![0u8; (end * ssb) as usize];
    write_build_block(&mut f, vi_tri_end, &not_end, ssb)?;

    f.sync_all().map_err(|e| DonError::Io(e.to_string()))?;

    Ok(KetQuaDon {
        sector_start: SECTOR_DAU,
        sector_end: end,
        total_byte: (SECTOR_DAU + end) * ssb,
    })
}

/// Ghi một khối tại vị trí căn sector — **một lần write đúng độ dài**.
///
/// Vì sao không `write_all`: trên thiết bị vật lý, `std` có thể chia nhỏ lời gọi
/// và Windows trả `ERROR_INVALID_PARAMETER` (`os error 87`). Xem `dem.rs`.
fn write_build_block<D: Write + Seek>(
    f: &mut D,
    vi_tri: u64,
    du_lieu: &[u8],
    ssb: u64,
) -> Result<(), DonError> {
    if !vi_tri.is_multiple_of(ssb) {
        return Err(DonError::Io(format!(
            "position {vi_tri} not aligned to {ssb}"
        )));
    }
    if !(du_lieu.len() as u64).is_multiple_of(ssb) {
        return Err(DonError::Io(format!(
            "length {} is not a multiple of {ssb}",
            du_lieu.len()
        )));
    }
    f.seek(SeekFrom::Start(vi_tri))
        .map_err(|e| DonError::Io(format!("seek {vi_tri}: {e}")))?;
    let mut da = 0usize;
    while da < du_lieu.len() {
        let n = f
            .write(&du_lieu[da..])
            .map_err(|e| DonError::Io(format!("write {vi_tri}+{da}: {e}")))?;
        if n == 0 {
            return Err(DonError::Io(format!("write {vi_tri}+{da}: 0 bytes")));
        }
        da += n;
    }
    Ok(())
}

/// **Kiểm lại bằng byte**: hai vùng đã xoá có thật sự toàn 0?
///
/// Không tin lời gọi thành công — đọc lại và xác nhận. Đây là bất biến chống
/// "ghi ra nhưng đĩa vẫn còn dấu hiệu phân vùng cũ" (cache, lỗi driver).
pub fn verify_wiped(path: &str, total_byte: u64, ss: SectorSize) -> Result<bool, DonError> {
    let ssb = ss.bytes_u64();
    let total_sector = total_byte / ssb;
    let end = tail_region(total_byte, ss);
    if end == 0 {
        return Err(DonError::QuaNho {
            bytes: total_byte,
            need: (SECTOR_DAU + 33) * ssb,
        });
    }
    let mut f = fs::OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|e| DonError::MoThatBai {
            path: path.to_string(),
            reason_do: e.to_string(),
        })?;

    let mut b = vec![0u8; (SECTOR_DAU * ssb) as usize];
    f.seek(SeekFrom::Start(0))
        .map_err(|e| DonError::Io(e.to_string()))?;
    f.read_exact(&mut b)
        .map_err(|e| DonError::Io(e.to_string()))?;
    if b.iter().any(|x| *x != 0) {
        return Ok(false);
    }

    let vi_tri_end = (total_sector - end) * ssb;
    let mut c = vec![0u8; (end * ssb) as usize];
    f.seek(SeekFrom::Start(vi_tri_end))
        .map_err(|e| DonError::Io(e.to_string()))?;
    f.read_exact(&mut c)
        .map_err(|e| DonError::Io(e.to_string()))?;
    Ok(c.iter().all(|x| *x == 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn anh(bytes: usize) -> Cursor<Vec<u8>> {
        Cursor::new(vec![0u8; bytes])
    }

    /// Sau khi dọn, vùng đầu và vùng cuối đều 0 — **kể cả khi trước đó có GPT**.
    #[test]
    fn erase_clean_gpt_va_mbr() {
        let mut a = anh(4 * 1024 * 1024);
        {
            // Dat MBR + chu ky.
            let v = a.get_mut();
            v[446 + 4] = 0xEE;
            v[510] = 0x55;
            v[511] = 0xAA;
            // Dat "EFI PART" @LBA1.
            v[512..520].copy_from_slice(b"EFI PART");
            // Dat GPT du phong o tail_of.
            let n = v.len();
            v[n - 512..n - 504].copy_from_slice(b"EFI PART");
        }
        wipe_device_cursor(&mut a, 4 * 1024 * 1024, SectorSize::S512).unwrap();
        let v = a.into_inner();
        assert!(v[..33 * 512].iter().all(|x| *x == 0), "vung dau phai sach");
        assert_eq!(v[510], 0, "chu ky MBR phai bi xoa");
        let n = v.len();
        assert!(
            v[n - 33 * 512..].iter().all(|x| *x == 0),
            "vung tail_of phai sach"
        );
    }

    /// **Bat bien voi 4Kn**: tren sector 4096, vung xoa tinh theo 4096.
    #[test]
    fn works_on_4kn() {
        let mut a = Cursor::new(vec![0u8; 8 * 1024 * 1024]);
        {
            let v = a.get_mut();
            v[510] = 0x55;
            v[511] = 0xAA;
        }
        let kq = wipe_device_cursor(&mut a, 8 * 1024 * 1024, SectorSize::S4096).unwrap();
        assert_eq!(kq.sector_start, 33);
        assert_eq!(kq.sector_end, 33);
        let v = a.into_inner();
        assert!(v[..33 * 4096].iter().all(|x| *x == 0));
    }

    /// Dia qua nho cho hai vung khong chong nhau => tu choi, khong doan.
    #[test]
    fn disk_qua_small_bi_tu_choi() {
        let mut a = anh(64 * 512);
        let e = wipe_device_cursor(&mut a, 64 * 512, SectorSize::S512);
        assert!(matches!(e, Err(DonError::QuaNho { .. })), "{e:?}");
    }

    /// `tong_byte = 0` => tu choi (khong biet do dai thi khong xoa duoc tail_of).
    #[test]
    fn unknown_length_is_rejected() {
        let mut a = anh(1024 * 1024);
        let e = wipe_device_cursor(&mut a, 0, SectorSize::S512);
        assert_eq!(e, Err(DonError::KhongBietDoDai));
    }

    /// Duong dan trong nhu thu muc => tu choi.
    #[test]
    fn duong_dan_attempt_entry_bi_tu_choi() {
        let e = wipe_device(r"E:\", 4 * 1024 * 1024, SectorSize::S512);
        assert!(matches!(e, Err(DonError::KhongPhaiThietBi(_))), "{e:?}");
        let e = wipe_device("", 4 * 1024 * 1024, SectorSize::S512);
        assert!(matches!(e, Err(DonError::KhongPhaiThietBi(_))), "{e:?}");
    }

    /// `tail_region` khong bao gio tra 0 khi dia du rong, va **phu** du 32 sector mang.
    #[test]
    fn tail_region_covers_32_sectors() {
        for ss in [SectorSize::S512, SectorSize::S4096] {
            let ssb = ss.bytes_u64();
            let buf_len = 1024 * 1024 * 1024u64 / ssb * ssb;
            let c = tail_region(buf_len, ss);
            assert!(c >= 33, "must extra header + 32 sector carry, duoc {c}");
        }
    }

    // ---- ban dung Cursor de test khong cham dia ----

    fn wipe_device_cursor(
        a: &mut Cursor<Vec<u8>>,
        tong_byte: u64,
        ss: SectorSize,
    ) -> Result<KetQuaDon, DonError> {
        let ssb = ss.bytes_u64();
        let total_sector = tong_byte / ssb;
        let tail_of = tail_region(tong_byte, ss);
        if tong_byte == 0 {
            return Err(DonError::KhongBietDoDai);
        }
        if tail_of == 0 || total_sector <= SECTOR_DAU {
            return Err(DonError::QuaNho {
                bytes: tong_byte,
                need: (SECTOR_DAU + 33) * ssb,
            });
        }
        let zero_head = vec![0u8; (SECTOR_DAU * ssb) as usize];
        write_build_block(a, 0, &zero_head, ssb)?;
        let tail_pos = (total_sector - tail_of) * ssb;
        let zero_tail = vec![0u8; (tail_of * ssb) as usize];
        write_build_block(a, tail_pos, &zero_tail, ssb)?;
        Ok(KetQuaDon {
            sector_start: SECTOR_DAU,
            sector_end: tail_of,
            total_byte: (SECTOR_DAU + tail_of) * ssb,
        })
    }
}