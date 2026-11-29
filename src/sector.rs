//! `sector.rs` — **kích thước sector là DỮ LIỆU, không phải hằng số**.
//!
//! # Vì sao (owner, 2026-11-27)
//!
//! > *"không phải các thiết bị đều cố định thiết bị sector 512 đâu, mà mỗi thiết
//! > bị có một kiểu sector khác nhau"*
//!
//! > *"ngoài sector 512, 4K thì còn sector nào nữa, có một biến để bao phủ hết,
//! > thay vì hardcode ở khắp mọi nơi 512 hay 4096, vì khi mở rộng sẽ dễ sót"*
//!
//! Đúng cả hai. Bản trước hard-code `SECTOR: u64 = 512` ở **mọi** file; rồi bản
//! sửa đầu tiên lại dùng `enum { S512, S4096 }` — **cũng là hard-code trá hình**,
//! vì thêm 2048 (sector của CD/ISO9660) là phải sửa `match` ở khắp nơi.
//!
//! # Các giá trị có thật
//!
//! | Giá trị | Dùng ở đâu |
//! |---|---|
//! | **512** | phổ biến nhất (HDD, hầu hết USB) |
//! | **1024** | hiếm, một số flash cũ |
//! | **2048** | **CD/DVD, ISO9660** — quan trọng vì ta xử lý `.iso` |
//! | **4096** | 4Kn native (SSD/NVMe mới, USB đời mới) |
//! | 520 / 528 | SAS/SCSI data-integrity — **không phải luỹ thừa 2** |
//!
//! # Thiết kế
//!
//! [`SectorSize`] là **newtype bọc `u32`**, không phải enum. Hợp lệ khi là **luỹ
//! thừa của 2** trong `[MIN, MAX]`. Nhờ vậy:
//!
//! * Thêm giá trị mới (2048, 8192) **không phải sửa chỗ nào** — chỉ là dữ liệu.
//! * Giá trị lạ (520, 528, 0, 1000) bị **từ chối tại cửa vào**, không âm thầm
//!   gây ghi lệch.
//! * Vẫn có hằng tiện dụng `S512`/`S2048`/`S4096` cho chỗ đọc dễ hiểu.
//!
//! # Giới hạn đã đo
//!
//! Đĩa lab hiện tại đều báo **512** (`Get-Disk | Select LogicalSectorSize`):
//! NVMe `512/512`, SanDisk USB `512/512`, **Kingston DataTraveler 2.0 `512/512`**.
//! Nhánh 2048/4096 **chưa đo được trên thiết bị thật** — chỉ test bằng file.
//! Ghi rõ ở đây để không ai tưởng đã đo.

use core::fmt;

/// Kích thước sector nhỏ nhất được UEFI/ATA công nhận.
pub const MIN: u32 = 512;
/// Lớn nhất thực tế gặp trên thiết bị khối (4Kn; 8192 có nhưng rất hiếm).
pub const MAX: u32 = 8192;

/// Kích thước sector — **newtype có kiểm tra**, không phải enum.
///
/// Bất biến (giữ bởi [`SectorSize::new`]): giá trị **luôn** là luỹ thừa của 2
/// trong `[MIN, MAX]`. Mọi nơi nhận `SectorSize` được yên tâm về điều đó.
///
/// ```ignore
/// let ss = SectorSize::new(4096).unwrap();
/// assert_eq!(ss.bytes(), 4096);
/// assert!(SectorSize::new(520).is_err()); // SAS data-integrity, khong phai 2^n
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SectorSize(u32);

impl SectorSize {
    /// 512 byte — chuẩn phổ biến nhất.
    pub const S512: SectorSize = SectorSize(512);
    /// 2048 byte — CD/DVD, ISO9660.
    pub const S2048: SectorSize = SectorSize(2048);
    /// 4096 byte — "4Kn" native.
    pub const S4096: SectorSize = SectorSize(4096);

    /// Kiểm và tạo. Từ chối nếu không phải luỹ thừa 2 trong `[MIN, MAX]`.
    ///
    /// Trả `Err` (không panic) để tầng trên **dừng** và báo người dùng, thay vì
    /// đoán — đúng nguyên tắc `OD-104`/`OD-128`.
    pub const fn new(b: u32) -> Result<Self, SectorError> {
        if b < MIN {
            return Err(SectorError::QuaNho(b));
        }
        if b > MAX {
            return Err(SectorError::QuaLon(b));
        }
        if !b.is_power_of_two() {
            return Err(SectorError::KhongPhaiLuyThua2(b));
        }
        Ok(SectorSize(b))
    }

    /// Như [`Self::new`] nhưng nhận `u64` (tiện khi đọc từ `Get-Disk`).
    pub fn tu_u64(b: u64) -> Result<Self, SectorError> {
        u32::try_from(b)
            .map_err(|_| SectorError::QuaLon(u32::MAX))
            .and_then(Self::new)
    }

    /// Giá trị theo byte.
    pub const fn bytes(&self) -> u32 {
        self.0
    }

    /// Giá trị theo `u64` — tiện cho phép nhân với LBA.
    pub const fn bytes_u64(&self) -> u64 {
        self.0 as u64
    }

    /// Số sector chứa `bytes` byte, **làm tròn LÊN**.
    pub const fn sector_of(&self, bytes: u64) -> u64 {
        bytes.div_ceil(self.bytes_u64())
    }

    /// `true` nếu `vi_tri` căn theo sector này.
    pub const fn need(&self, vi_tri: u64) -> bool {
        vi_tri.is_multiple_of(self.bytes_u64())
    }

    /// Làm tròn `vi_tri` **lên** mốc sector kế tiếp.
    pub const fn need_len(&self, vi_tri: u64) -> u64 {
        vi_tri.div_ceil(self.bytes_u64()) * self.bytes_u64()
    }
}

impl fmt::Display for SectorSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Vì sao một giá trị không dùng được làm kích thước sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectorError {
    QuaNho(u32),
    QuaLon(u32),
    KhongPhaiLuyThua2(u32),
}

impl fmt::Display for SectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SectorError::QuaNho(b) => {
                write!(f, "kich thuoc sector {b} < {MIN}")
            }
            SectorError::QuaLon(b) => {
                write!(f, "kich thuoc sector {b} > {MAX}")
            }
            SectorError::KhongPhaiLuyThua2(b) => write!(
                f,
                "kich thuoc sector {b} khong phai luy thua cua 2 \
                 (520/528 la SAS data-integrity, khong dung duoc)"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_gia_tri_thuc_te_every_hop_le() {
        // 512 (HDD/USB), 1024 (flash cu), 2048 (CD/ISO9660), 4096 (4Kn).
        for b in [512u32, 1024, 2048, 4096] {
            let ss = SectorSize::new(b).unwrap_or_else(|e| panic!("{b} phai hop le: {e}"));
            assert_eq!(ss.bytes(), b);
        }
        assert_eq!(SectorSize::S512.bytes(), 512);
        assert_eq!(SectorSize::S2048.bytes(), 2048);
        assert_eq!(SectorSize::S4096.bytes(), 4096);
    }

    /// 520/528 (SAS data-integrity) KHONG phai luy thua 2 ⇒ tu choi.
    ///
    /// Day la gia tri CO THAT tren dia SAS; nham no voi 512 se ghi lech.
    #[test]
    fn sas_520_528_bi_tu_choi() {
        for b in [520u32, 528] {
            assert_eq!(
                SectorSize::new(b),
                Err(SectorError::KhongPhaiLuyThua2(b)),
                "{b} phai bi tu choi"
            );
        }
    }

    /// Ngoai dai ⇒ tu choi, va noi RO vi sao.
    #[test]
    fn outside_dai_bi_tu_choi() {
        assert_eq!(SectorSize::new(256), Err(SectorError::QuaNho(256)));
        assert_eq!(SectorSize::new(0), Err(SectorError::QuaNho(0)));
        assert_eq!(SectorSize::new(65536), Err(SectorError::QuaLon(65536)));
        // 1000 khong phai 2^n.
        assert_eq!(SectorSize::new(1000), Err(SectorError::KhongPhaiLuyThua2(1000)));
    }

    /// **Bat bien trung tam**: cung so byte, so sector KHAC nhau theo sector size.
    ///
    /// Day chinh la ly do khong duoc hard-code.
    #[test]
    fn same_byte_differ_so_sector() {
        let mot_mib = 1024 * 1024u64;
        assert_eq!(SectorSize::S512.sector_of(mot_mib), 2048);
        assert_eq!(SectorSize::S2048.sector_of(mot_mib), 512);
        assert_eq!(SectorSize::S4096.sector_of(mot_mib), 256);
    }

    #[test]
    fn lam_tron_len() {
        assert_eq!(SectorSize::S512.sector_of(513), 2);
        assert_eq!(SectorSize::S4096.sector_of(4097), 2);
        assert_eq!(SectorSize::S4096.sector_of(1), 1);
        assert_eq!(SectorSize::S4096.sector_of(0), 0);
    }

    #[test]
    fn need_va_need_len() {
        let ss = SectorSize::S4096;
        assert!(ss.need(0));
        assert!(ss.need(8192));
        assert!(!ss.need(1));
        assert!(!ss.need(4095));
        assert_eq!(ss.need_len(0), 0);
        assert_eq!(ss.need_len(1), 4096);
        assert_eq!(ss.need_len(4096), 4096);
        assert_eq!(ss.need_len(4097), 8192);
    }

    /// `tu_u64` ghep dung: gia tri vuot `u32` bi coi la qua lon.
    #[test]
    fn tu_u64_xu_reason_tran() {
        assert_eq!(SectorSize::tu_u64(512).unwrap(), SectorSize::S512);
        assert!(SectorSize::tu_u64(u64::MAX).is_err());
    }
}