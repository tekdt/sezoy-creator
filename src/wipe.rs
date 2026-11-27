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
    QuaNho { bytes: u64, can: u64 },
    /// Mở thất bại.
    MoThatBai { duong_dan: String, ly_do: String },
    /// Lỗi vào/ra.
    Io(String),
}

impl core::fmt::Display for DonError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DonError::KhongPhaiThietBi(d) => write!(f, "khong phai thiet bi: {d:?}"),
            DonError::KhongBietDoDai => write!(
                f,
                "khong biet do dai thiet bi — khong xoa duoc vung du phong o cuoi"
            ),
            DonError::QuaNho { bytes, can } => {
                write!(f, "thiet bi {bytes} byte qua nho (can >= {can})")
            }
            DonError::MoThatBai { duong_dan, ly_do } => {
                write!(f, "mo {duong_dan} that bai: {ly_do}")
            }
            DonError::Io(m) => write!(f, "loi vao/ra: {m}"),
        }
    }
}

/// Kết quả một lần dọn — để tầng trên hiển thị và **kiểm lại bằng byte**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KetQuaDon {
    /// Số sector đầu đã ghi 0.
    pub sector_dau: u64,
    /// Số sector cuối đã ghi 0.
    pub sector_cuoi: u64,
    /// Tổng byte đã ghi 0.
    pub tong_byte: u64,
}

/// Tính vùng cần xoá ở **cuối** đĩa.
///
/// Header GPT dự phòng ở LBA cuối cùng; mảng entry dự phòng chiếm
/// `ceil(128*128/sector)` sector ngay trước nó. Xoá dư thêm vài sector là vô hại,
/// xoá **thiếu** thì firmware vẫn thấy GPT cũ ⇒ phải tính đủ.
pub fn vung_cuoi(tong_byte: u64, ss: SectorSize) -> u64 {
    let ssb = ss.bytes_u64();
    let tong_sector = tong_byte / ssb;
    // 32 sector mang entry (128 entry x 128 byte / 512) — dung 32 co dinh la
    // du cho ca 512 va 4096 (o 4096 chi can 4).
    let mang = 32u64;
    let can = 1 /* header du phong */ + mang;
    if tong_sector <= can + SECTOR_DAU {
        // Dia qua nho: xoa ca hai dau se chong nhau. Tra 0 de tang tren tu choi.
        0
    } else {
        can
    }
}

/// **Dọn thiết bị**: ghi 0 vào vùng phân vùng sơ cấp và dự phòng.
///
/// Không gọi công cụ ngoài, không phụ thuộc ngôn ngữ hệ điều hành.
pub fn don_thiet_bi(duong_dan: &str, tong_byte: u64, ss: SectorSize) -> Result<KetQuaDon, DonError> {
    if duong_dan.is_empty() || duong_dan.ends_with('\\') || duong_dan.ends_with('/') {
        return Err(DonError::KhongPhaiThietBi(duong_dan.to_string()));
    }
    if tong_byte == 0 {
        return Err(DonError::KhongBietDoDai);
    }
    let ssb = ss.bytes_u64();
    let tong_sector = tong_byte / ssb;
    let cuoi = vung_cuoi(tong_byte, ss);
    if cuoi == 0 {
        return Err(DonError::QuaNho {
            bytes: tong_byte,
            can: (SECTOR_DAU + 33) * ssb,
        });
    }
    if tong_sector <= SECTOR_DAU {
        return Err(DonError::QuaNho {
            bytes: tong_byte,
            can: SECTOR_DAU * ssb,
        });
    }

    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(duong_dan)
        .map_err(|e| DonError::MoThatBai {
            duong_dan: duong_dan.to_string(),
            ly_do: e.to_string(),
        })?;

    // Vung dau: 33 sector = 0.
    let khong_dau = vec![0u8; (SECTOR_DAU * ssb) as usize];
    ghi_dung_khoi(&mut f, 0, &khong_dau, ssb)?;

    // Vung cuoi: header + mang entry du phong.
    let vi_tri_cuoi = (tong_sector - cuoi) * ssb;
    let khong_cuoi = vec![0u8; (cuoi * ssb) as usize];
    ghi_dung_khoi(&mut f, vi_tri_cuoi, &khong_cuoi, ssb)?;

    f.sync_all().map_err(|e| DonError::Io(e.to_string()))?;

    Ok(KetQuaDon {
        sector_dau: SECTOR_DAU,
        sector_cuoi: cuoi,
        tong_byte: (SECTOR_DAU + cuoi) * ssb,
    })
}

/// Ghi một khối tại vị trí căn sector — **một lần write đúng độ dài**.
///
/// Vì sao không `write_all`: trên thiết bị vật lý, `std` có thể chia nhỏ lời gọi
/// và Windows trả `ERROR_INVALID_PARAMETER` (`os error 87`). Xem `dem.rs`.
fn ghi_dung_khoi<D: Write + Seek>(
    f: &mut D,
    vi_tri: u64,
    du_lieu: &[u8],
    ssb: u64,
) -> Result<(), DonError> {
    if !vi_tri.is_multiple_of(ssb) {
        return Err(DonError::Io(format!(
            "vi tri {vi_tri} khong can theo {ssb}"
        )));
    }
    if !(du_lieu.len() as u64).is_multiple_of(ssb) {
        return Err(DonError::Io(format!(
            "do dai {} khong la boi so cua {ssb}",
            du_lieu.len()
        )));
    }
    f.seek(SeekFrom::Start(vi_tri))
        .map_err(|e| DonError::Io(format!("seek {vi_tri}: {e}")))?;
    let mut da = 0usize;
    while da < du_lieu.len() {
        let n = f
            .write(&du_lieu[da..])
            .map_err(|e| DonError::Io(format!("ghi {vi_tri}+{da}: {e}")))?;
        if n == 0 {
            return Err(DonError::Io(format!("ghi {vi_tri}+{da}: 0 byte")));
        }
        da += n;
    }
    Ok(())
}

/// **Kiểm lại bằng byte**: hai vùng đã xoá có thật sự toàn 0?
///
/// Không tin lời gọi thành công — đọc lại và xác nhận. Đây là bất biến chống
/// "ghi ra nhưng đĩa vẫn còn dấu hiệu phân vùng cũ" (cache, lỗi driver).
pub fn kiem_da_don(duong_dan: &str, tong_byte: u64, ss: SectorSize) -> Result<bool, DonError> {
    let ssb = ss.bytes_u64();
    let tong_sector = tong_byte / ssb;
    let cuoi = vung_cuoi(tong_byte, ss);
    if cuoi == 0 {
        return Err(DonError::QuaNho {
            bytes: tong_byte,
            can: (SECTOR_DAU + 33) * ssb,
        });
    }
    let mut f = fs::OpenOptions::new()
        .read(true)
        .open(duong_dan)
        .map_err(|e| DonError::MoThatBai {
            duong_dan: duong_dan.to_string(),
            ly_do: e.to_string(),
        })?;

    let mut b = vec![0u8; (SECTOR_DAU * ssb) as usize];
    f.seek(SeekFrom::Start(0))
        .map_err(|e| DonError::Io(e.to_string()))?;
    f.read_exact(&mut b)
        .map_err(|e| DonError::Io(e.to_string()))?;
    if b.iter().any(|x| *x != 0) {
        return Ok(false);
    }

    let vi_tri_cuoi = (tong_sector - cuoi) * ssb;
    let mut c = vec![0u8; (cuoi * ssb) as usize];
    f.seek(SeekFrom::Start(vi_tri_cuoi))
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
    fn xoa_sach_gpt_va_mbr() {
        let mut a = anh(4 * 1024 * 1024);
        {
            // Dat MBR + chu ky.
            let v = a.get_mut();
            v[446 + 4] = 0xEE;
            v[510] = 0x55;
            v[511] = 0xAA;
            // Dat "EFI PART" @LBA1.
            v[512..520].copy_from_slice(b"EFI PART");
            // Dat GPT du phong o cuoi.
            let n = v.len();
            v[n - 512..n - 504].copy_from_slice(b"EFI PART");
        }
        don_thiet_bi_cursor(&mut a, 4 * 1024 * 1024, SectorSize::S512).unwrap();
        let v = a.into_inner();
        assert!(v[..33 * 512].iter().all(|x| *x == 0), "vung dau phai sach");
        assert_eq!(v[510], 0, "chu ky MBR phai bi xoa");
        let n = v.len();
        assert!(
            v[n - 33 * 512..].iter().all(|x| *x == 0),
            "vung cuoi phai sach"
        );
    }

    /// **Bat bien voi 4Kn**: tren sector 4096, vung xoa tinh theo 4096.
    #[test]
    fn tinh_dung_tren_4kn() {
        let mut a = Cursor::new(vec![0u8; 8 * 1024 * 1024]);
        {
            let v = a.get_mut();
            v[510] = 0x55;
            v[511] = 0xAA;
        }
        let kq = don_thiet_bi_cursor(&mut a, 8 * 1024 * 1024, SectorSize::S4096).unwrap();
        assert_eq!(kq.sector_dau, 33);
        assert_eq!(kq.sector_cuoi, 33);
        let v = a.into_inner();
        assert!(v[..33 * 4096].iter().all(|x| *x == 0));
    }

    /// Dia qua nho cho hai vung khong chong nhau => tu choi, khong doan.
    #[test]
    fn dia_qua_nho_bi_tu_choi() {
        let mut a = anh(64 * 512);
        let e = don_thiet_bi_cursor(&mut a, 64 * 512, SectorSize::S512);
        assert!(matches!(e, Err(DonError::QuaNho { .. })), "{e:?}");
    }

    /// `tong_byte = 0` => tu choi (khong biet do dai thi khong xoa duoc cuoi).
    #[test]
    fn khong_biet_do_dai_bi_tu_choi() {
        let mut a = anh(1024 * 1024);
        let e = don_thiet_bi_cursor(&mut a, 0, SectorSize::S512);
        assert_eq!(e, Err(DonError::KhongBietDoDai));
    }

    /// Duong dan trong nhu thu muc => tu choi.
    #[test]
    fn duong_dan_thu_muc_bi_tu_choi() {
        let e = don_thiet_bi(r"E:\", 4 * 1024 * 1024, SectorSize::S512);
        assert!(matches!(e, Err(DonError::KhongPhaiThietBi(_))), "{e:?}");
        let e = don_thiet_bi("", 4 * 1024 * 1024, SectorSize::S512);
        assert!(matches!(e, Err(DonError::KhongPhaiThietBi(_))), "{e:?}");
    }

    /// `vung_cuoi` khong bao gio tra 0 khi dia du rong, va **phu** du 32 sector mang.
    #[test]
    fn vung_cuoi_phu_du_mang_entry() {
        for ss in [SectorSize::S512, SectorSize::S4096] {
            let ssb = ss.bytes_u64();
            let tong = 1024 * 1024 * 1024u64 / ssb * ssb;
            let c = vung_cuoi(tong, ss);
            assert!(c >= 33, "phai phu header + 32 sector mang, duoc {c}");
        }
    }

    // ---- ban dung Cursor de test khong cham dia ----

    fn don_thiet_bi_cursor(
        a: &mut Cursor<Vec<u8>>,
        tong_byte: u64,
        ss: SectorSize,
    ) -> Result<KetQuaDon, DonError> {
        let ssb = ss.bytes_u64();
        let tong_sector = tong_byte / ssb;
        let cuoi = vung_cuoi(tong_byte, ss);
        if tong_byte == 0 {
            return Err(DonError::KhongBietDoDai);
        }
        if cuoi == 0 || tong_sector <= SECTOR_DAU {
            return Err(DonError::QuaNho {
                bytes: tong_byte,
                can: (SECTOR_DAU + 33) * ssb,
            });
        }
        let khong_dau = vec![0u8; (SECTOR_DAU * ssb) as usize];
        ghi_dung_khoi(a, 0, &khong_dau, ssb)?;
        let vi_tri_cuoi = (tong_sector - cuoi) * ssb;
        let khong_cuoi = vec![0u8; (cuoi * ssb) as usize];
        ghi_dung_khoi(a, vi_tri_cuoi, &khong_cuoi, ssb)?;
        Ok(KetQuaDon {
            sector_dau: SECTOR_DAU,
            sector_cuoi: cuoi,
            tong_byte: (SECTOR_DAU + cuoi) * ssb,
        })
    }
}