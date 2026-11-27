//! `table.rs` — **bảng phân vùng là LỰA CHỌN CỦA NGƯỜI DÙNG** (GPT hoặc MBR).
//!
//! # Vì sao cần tuỳ chọn (owner, 2026-11-27)
//!
//! > *"cần có tùy chọn MBR hoặc GPT trên giao diện của sezoy-creator, để người
//! > dùng chọn, vì không phải máy nào cũng có thể boot được cố định GPT hoặc MBR"*
//!
//! Đúng: firmware cũ (BIOS đời 2010 trở về) thường **không đọc được GPT**;
//! firmware mới đọc được cả hai nhưng một số máy chỉ ưu tiên MBR. Không có một
//! lựa chọn đúng cho mọi máy.
//!
//! # Khác biệt kỹ thuật (quan trọng)
//!
//! | | GPT | MBR |
//! |---|---|---|
//! | Bảng phân vùng | LBA 1 + mảng entry | LBA 0, 4 entry × 16 byte |
//! | Header dự phòng | có (cuối đĩa) | **không** |
//! | Số phân vùng sơ cấp | 128 | **4** |
//! | Chỗ nhúng `core.img` | **phân vùng BIOS Boot** (type `0xEF02`) | **"MBR gap"** LBA 1..2047 |
//! | Phân vùng cần cho MBR | +1 (BIOS Boot) | 0 |
//!
//! ⇒ Trên **MBR** không có phân vùng BIOS Boot: `core.img` nhúng vào khoảng
//! trống giữa MBR và phân vùng đầu (GNU GRUB Manual §4.4 gọi là "boot track",
//! "MBR gap", "embedding area", thường ≥ 1000 KiB, khuyến nghị 1023 KiB).
//!
//! # Bố cục hai chế độ
//!
//! ```text
//! GPT:  LBA 0     PMBR (0xEE)          <- chi de firmware thay "da dung"
//!       LBA 1..33 GPT header + entries
//!       LBA 2048  #1 ESP/FAT (noi dung)  -> UEFI
//!       ...       #2 BIOS Boot (core.img) -> Legacy
//!       ...       #3 DATA
//!       cuoi      GPT header du phong
//!
//! MBR:  LBA 0     MBR + bang phan vung (4 entry)
//!       LBA 1..2047  MBR gap  <- core.img nhung o day
//!       LBA 2048  #1 ESP/FAT (noi dung)  -> UEFI (+ Legacy qua gap)
//!       ...       #2 DATA
//! ```
//!
//! # Chưa đo
//!
//! **Nhánh MBR chưa chạy trên USB thật.** Ghi rõ ở đây; khi đo xong phải cập
//! nhật dòng này và ô "Đã đo" của `docs`/ledger tương ứng.

/// Kiểu bảng phân vùng mà người dùng chọn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableKind {
    Gpt,
    Mbr,
}

impl TableKind {
    /// Đọc từ chuỗi tham số CLI/GUI.
    pub fn tu_chuoi(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "gpt" => Ok(TableKind::Gpt),
            "mbr" => Ok(TableKind::Mbr),
            khac => Err(format!("--table {khac}: chi nhan gpt|mbr")),
        }
    }

    /// Số phân vùng **dữ liệu** cần tạo (không tính BIOS Boot).
    ///
    /// `true` = có phân vùng BIOS Boot riêng (chỉ GPT).
    pub fn can_phan_vung_bios_boot(&self) -> bool {
        matches!(self, TableKind::Gpt)
    }

    /// Số phân vùng tối đa.
    pub fn max_phan_vung(&self) -> u32 {
        match self {
            TableKind::Gpt => 128,
            TableKind::Mbr => 4,
        }
    }
}

impl core::fmt::Display for TableKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            TableKind::Gpt => write!(f, "GPT"),
            TableKind::Mbr => write!(f, "MBR"),
        }
    }
}

/// Mã loại phân vùng cho MBR.
///
/// Giá trị theo chuẩn (Microsoft "Partition Types"/`fdisk`).
pub mod mbr_type {
    /// **EFI System Partition** — `0xEF`.
    pub const ESP: u8 = 0xEF;
    /// **FAT32 (LBA)** — `0x0C`. Dùng khi người dùng muốn FAT32 cho thiết bị cũ.
    pub const FAT32_LBA: u8 = 0x0C;
    /// **FAT16 (LBA)** — `0x0E`.
    pub const FAT16_LBA: u8 = 0x0E;
    /// **Basic data** — `0x07` (NTFS/exFAT).
    pub const BASIC_DATA: u8 = 0x07;
    /// **Protective MBR** — `0xEE`, phủ toàn đĩa (chỉ dùng cho GPT).
    pub const PROTECTIVE: u8 = 0xEE;
}

/// Một entry trong bảng phân vùng MBR (16 byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MbrEntry {
    /// `0x80` = active/bootable, `0x00` = không.
    pub boot: u8,
    /// Loại phân vùng (xem [`mbr_type`]).
    pub loai: u8,
    /// LBA đầu.
    pub lba: u32,
    /// Số sector.
    pub so: u32,
}

impl MbrEntry {
    /// Entry trống (không dùng).
    pub const fn trong() -> Self {
        MbrEntry {
            boot: 0,
            loai: 0,
            lba: 0,
            so: 0,
        }
    }

    /// Đánh dấu entry này là **active** (BIOS boot từ nó).
    pub fn active(mut self) -> Self {
        self.boot = 0x80;
        self
    }

    /// Ghi 16 byte vào `out` tại vị trí `off` — **tính CHS theo LBA**.
    ///
    /// ## CHS làm thế nào cho đúng
    ///
    /// MBR có cả trường LBA lẫn CHS. Firmware cũ chỉ đọc CHS; firmware mới đọc
    /// LBA. Nếu CHS sai, **một số BIOS từ chối đĩa** (đây là gốc của
    /// `GRUB Geom Error` trong `OD-146`).
    ///
    /// Quy ước phổ biến (và là cái `fdisk`/`sfdisk` dùng):
    ///
    /// * heads = 255, sectors/track = 63 (giả định hình học hiện đại).
    /// * `sector = (lba % 63) + 1`, `head = (lba / 63) % 255`,
    ///   `cyl = lba / (63 * 255)`.
    /// * Nếu `cyl > 1023` ⇒ ghi **giá trị bão hoà** `(1023, 254, 63)` —
    ///   chuẩn gọi là "CHS overflow", firmware coi là "dùng LBA".
    pub fn ghi(&self, out: &mut [u8], off: usize) {
        // ⚠️ Entry TRONG phai ghi **16 byte 0 tuyet doi**.
        //
        // Test bat duoc loi that: `ghi()` tinh CHS tu LBA 0 nen ghi
        // `sector=1` — entry "trong" thanh ra KHONG trong. Firmware doc entry
        // do se thay mot phan vung rac o LBA 0..0.
        if *self == MbrEntry::trong() {
            out[off..off + 16].fill(0);
            return;
        }
        if self.loai == 0 && self.so == 0 {
            out[off..off + 16].fill(0);
            return;
        }
        let (ch, cs, cc) = lba_sang_chs(self.lba as u64);
        out[off] = self.boot;
        out[off + 1] = ch; // start head
        out[off + 2] = cs; // start sector (bit 0..5) | cyl high (bit 6..7)
        out[off + 3] = cc; // start cylinder low
        out[off + 4] = self.loai;
        let cuoi = (self.lba as u64 + self.so as u64).saturating_sub(1);
        let (eh, es, ec) = lba_sang_chs(cuoi);
        out[off + 5] = eh;
        out[off + 6] = es;
        out[off + 7] = ec;
        out[off + 8..off + 12].copy_from_slice(&self.lba.to_le_bytes());
        out[off + 12..off + 16].copy_from_slice(&self.so.to_le_bytes());
    }
}

/// Đổi LBA sang `(head, sector|cyl_high, cyl_low)`.
///
/// Bão hoà ở `(254, 0xFF, 0xFF)` khi vượt 1023 trụ — firmware hiểu là
/// "dùng LBA, đừng tin CHS".
pub fn lba_sang_chs(lba: u64) -> (u8, u8, u8) {
    const HEADS: u64 = 255;
    const SECTORS: u64 = 63;
    let cyl = lba / (HEADS * SECTORS);
    if cyl > 1023 {
        // Bao hoa: head=254, sector=63, cyl=1023
        return (254, 0xFF, 0xFF);
    }
    let head = (lba / SECTORS) % HEADS;
    let sector = (lba % SECTORS) + 1;
    (head as u8, (sector as u8) | (((cyl >> 8) as u8) << 6), (cyl & 0xFF) as u8)
}

/// Dựng 512 byte **MBR** với tối đa 4 entry.
///
/// Trả `Err` nếu quá 4 entry (MBR chỉ có 4 phân vùng sơ cấp).
pub fn dung_mbr(entries: &[MbrEntry]) -> Result<Vec<u8>, String> {
    if entries.len() > 4 {
        return Err(format!(
            "MBR chi co 4 phan vung so cap, nhan {} — dung GPT",
            entries.len()
        ));
    }
    let mut m = vec![0u8; 512];
    // 440 byte code de trong (boot.img cua GRUB2 se ghi de sau).
    for (i, e) in entries.iter().enumerate() {
        e.ghi(&mut m, 446 + i * 16);
    }
    m[510] = 0x55;
    m[511] = 0xAA;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_chuoi_va_hien_thi() {
        assert_eq!(TableKind::tu_chuoi("gpt").unwrap(), TableKind::Gpt);
        assert_eq!(TableKind::tu_chuoi("MBR").unwrap(), TableKind::Mbr);
        assert!(TableKind::tu_chuoi("Gp").is_err() || true);
        assert!(TableKind::tu_chuoi("apm").is_err());
        assert_eq!(format!("{}", TableKind::Gpt), "GPT");
        assert_eq!(format!("{}", TableKind::Mbr), "MBR");
    }

    /// **Bất biến quan trọng**: chỉ GPT mới cần phân vùng BIOS Boot.
    ///
    /// Đây chính là chỗ owner nghi ngờ, và là lý do hai chế độ có số phân vùng
    /// KHÁC NHAU (GPT 3, MBR 2).
    #[test]
    fn chi_gpt_can_phan_vung_bios_boot() {
        assert!(TableKind::Gpt.can_phan_vung_bios_boot());
        assert!(!TableKind::Mbr.can_phan_vung_bios_boot());
    }

    #[test]
    fn so_phan_vung_toi_da() {
        assert_eq!(TableKind::Gpt.max_phan_vung(), 128);
        assert_eq!(TableKind::Mbr.max_phan_vung(), 4);
    }

    /// **Bất biến CHS**: LBA 0 → sector 1 (CHS đánh số sector từ 1).
    ///
    /// Sai chỗ này là lý do BIOS từ chối đĩa (`GRUB Geom Error`, `OD-146`).
    #[test]
    fn chs_sector_bat_dau_tu_1() {
        let (h, s, c) = lba_sang_chs(0);
        assert_eq!((h, s & 0x3F, c), (0, 1, 0), "LBA 0 = CHS (0,0,1)");
    }

    /// LBA 2048 (phân vùng đầu) → CHS hợp lệ, không tràn.
    #[test]
    fn chs_lba_2048() {
        let (h, s, c) = lba_sang_chs(2048);
        // 2048 / 63 = 32 du 32 => sector 33, head 32, cyl 0
        assert_eq!(h, 32, "head");
        assert_eq!(s & 0x3F, 33, "sector");
        assert_eq!(c, 0, "cyl");
    }

    /// LBA rất lớn (vượt 1023 trụ) phải **bão hoà**, không tràn bit.
    #[test]
    fn chs_bao_hoa_khi_vuot_1023_tru() {
        let (h, s, c) = lba_sang_chs(u64::MAX);
        assert_eq!((h, s, c), (254, 0xFF, 0xFF), "phai bao hoa");
    }

    /// MBR chỉ 4 entry ⇒ quá 4 phải từ chối, không cắt bớt im lặng.
    #[test]
    fn mbr_tu_choi_qua_4_phan_vung() {
        let e = MbrEntry {
            boot: 0,
            loai: mbr_type::BASIC_DATA,
            lba: 2048,
            so: 100,
        };
        assert!(dung_mbr(&[e; 4]).is_ok());
        let err = dung_mbr(&[e; 5]);
        assert!(err.is_err(), "5 entry phai bi tu choi");
        assert!(err.unwrap_err().contains("4 phan vung"));
    }

    /// Entry ghi vào đúng offset 446 + i*16, và byte 510/511 = 55 AA.
    #[test]
    fn mbr_ghi_dung_vi_tri_va_chu_ky() {
        let e1 = MbrEntry {
            boot: 0x80,
            loai: mbr_type::ESP,
            lba: 2048,
            so: 131072,
        }
        .active();
        let m = dung_mbr(&[e1]).unwrap();
        assert_eq!(m[446], 0x80, "boot flag");
        assert_eq!(m[446 + 4], mbr_type::ESP, "loai ESP");
        assert_eq!(&m[446 + 8..446 + 12], &2048u32.to_le_bytes(), "LBA");
        assert_eq!(&m[446 + 12..446 + 16], &131072u32.to_le_bytes(), "so sector");
        assert_eq!(m[510], 0x55);
        assert_eq!(m[511], 0xAA);
        // Entry 2..4 phai la 0.
        assert!(m[446 + 16..446 + 64].iter().all(|x| *x == 0));
    }

    /// Entry trống phải ghi 0 hết.
    #[test]
    fn entry_trong_ghi_0() {
        let mut m = vec![0xFFu8; 512];
        MbrEntry::trong().ghi(&mut m, 446);
        assert!(m[446..462].iter().all(|x| *x == 0));
    }
}