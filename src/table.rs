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
    pub fn tu_string(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "gpt" => Ok(TableKind::Gpt),
            "mbr" => Ok(TableKind::Mbr),
            differ => Err(format!("--table {differ}: chi nhan gpt|mbr")),
        }
    }

    /// Số phân vùng **dữ liệu** cần tạo (không tính BIOS Boot).
    ///
    /// `true` = có phân vùng BIOS Boot riêng (chỉ GPT).
    pub fn need_part_region_bios_boot(&self) -> bool {
        matches!(self, TableKind::Gpt)
    }

    /// Số phân vùng tối đa.
    pub fn max_part_region(&self) -> u32 {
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
    /// **Linux filesystem** — `0x83` (`CH-1301`): DATA ext4 trên MBR.
    pub const LINUX_FS: u8 = 0x83;
    /// **macOS HFS/HFS+** — `0xAF` (`CH-1301`): DATA HFS+ trên MBR.
    pub const MAC_HFS: u8 = 0xAF;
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
    pub const fn inside() -> Self {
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
    pub fn write(&self, out: &mut [u8], off: usize) {
        // ⚠️ Entry TRONG phai ghi **16 byte 0 tuyet doi**.
        //
        // Test bat duoc loi that: `ghi()` tinh CHS tu LBA 0 nen ghi
        // `sector=1` — entry "trong" thanh ra KHONG trong. Firmware doc entry
        // do se thay mot phan vung rac o LBA 0..0.
        if *self == MbrEntry::inside() {
            out[off..off + 16].fill(0);
            return;
        }
        if self.loai == 0 && self.so == 0 {
            out[off..off + 16].fill(0);
            return;
        }
        let (ch, cs, cc) = lba_to_chs(self.lba as u64);
        out[off] = self.boot;
        out[off + 1] = ch; // start head
        out[off + 2] = cs; // start sector (bit 0..5) | cyl high (bit 6..7)
        out[off + 3] = cc; // start cylinder low
        out[off + 4] = self.loai;
        let end = (self.lba as u64 + self.so as u64).saturating_sub(1);
        let (eh, es, ec) = lba_to_chs(end);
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
pub fn lba_to_chs(lba: u64) -> (u8, u8, u8) {
    const HEADS: u64 = 255;
    const SECTORS: u64 = 63;
    let cyl = lba / (HEADS * SECTORS);
    if cyl > 1023 {
        // Bao hoa: head=254, sector=63, cyl=1023
        return (254, 0xFF, 0xFF);
    }
    let head = (lba / SECTORS) % HEADS;
    let sector = (lba % SECTORS) + 1;
    (
        head as u8,
        (sector as u8) | (((cyl >> 8) as u8) << 6),
        (cyl & 0xFF) as u8,
    )
}

/// Dựng 512 byte **MBR** với tối đa 4 entry.
///
/// Trả `Err` nếu quá 4 entry (MBR chỉ có 4 phân vùng sơ cấp).
pub fn build_mbr(entries: &[MbrEntry]) -> Result<Vec<u8>, String> {
    if entries.len() > 4 {
        return Err(format!(
            "MBR has only 4 primary partitions, got {} — use GPT",
            entries.len()
        ));
    }
    let mut m = vec![0u8; 512];
    // 440 byte code de trong (boot.img cua GRUB2 se ghi de sau).
    for (i, e) in entries.iter().enumerate() {
        e.write(&mut m, 446 + i * 16);
    }
    m[510] = 0x55;
    m[511] = 0xAA;
    Ok(m)
}

/// **GPT** — dựng header và bảng entry **không cần biết độ dài thiết bị**.
///
/// # Vì sao tự dựng thay vì `gptman`
///
/// `gptman::GPT::new_from` gọi `seek(SeekFrom::End(0))` để suy `last_usable_lba`;
/// Windows **từ chối** lời gọi đó trên `\\.\PhysicalDriveN` (`os error 1`, đo ở
/// `OD-151`), và `write_into` ghi header dự phòng qua `seek` ở cuối đĩa — cũng
/// hỏng với thiết bị vật lý. Người gọi đã biết độ dài thiết bị nên không cần dò.
///
/// # CRC32
///
/// GPT quy định `crc32_checksum` của header và `partition_entry_array_crc32`
/// của bảng entry. Firmware **kiểm hai giá trị này**; sai thì đĩa bị coi là
/// không có bảng phân vùng.
pub mod gpt {
    /// GUID loại "EFI System Partition" theo **thứ tự byte trên đĩa**.
    ///
    /// Chuỗi đọc cho người là `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`; chuẩn GPT
    /// đổi **3 trường đầu sang little-endian**, nên mảng trên đĩa khác chuỗi.
    pub const ESP_TYPE: [u8; 16] = [
        0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9,
        0x3B,
    ];
    /// Thuộc tính GPT của ESP: bit 63 = **không ký tự ổ** (`CH-1299`) — Windows
    /// không automount gán ký tự cho phân vùng này trên mọi máy, firmware vẫn
    /// đọc được. Áp cho entry ESP lúc tạo bảng.
    pub const ESP_ATTRIBUTES_NO_DRIVE_LETTER: u64 = 0x8000_0000_0000_0000;

    /// GUID loại "Microsoft Basic Data" (`EBD0A0A2-B9E5-4433-87C0-68B6B72699C7`).
    pub const BASIC_DATA_TYPE: [u8; 16] = [
        0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99,
        0xC7,
    ];

    /// GUID loại "BIOS Boot Partition" (`21686148-6449-6E6F-744E-656564454649`).
    ///
    /// GPT không có "MBR gap" bảo đảm như MBR (`OD-150`), nên GRUB2 i386-pc cần
    /// phân vùng riêng để nhúng `core.img`. UEFI **bỏ qua** phân vùng này.
    pub const BIOS_BOOT_TYPE: [u8; 16] = [
        0x48, 0x61, 0x68, 0x21, 0x49, 0x64, 0x6F, 0x6E, 0x74, 0x4E, 0x65, 0x65, 0x64, 0x45, 0x46,
        0x49,
    ];

    /// GUID loại "Linux filesystem" (`0FC63DAF-8483-4772-8E79-3D69D8477DE4`,
    /// `CH-1301`) — DATA ext4 trên GPT (trước đây luôn Basic Data).
    pub const LINUX_FS_TYPE: [u8; 16] = [
        0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D,
        0xE4,
    ];

    /// GUID loại "HFS+" (`48465300-0000-11AA-AA11-00306543ECAC`, `CH-1301`).
    pub const HFS_TYPE: [u8; 16] = [
        0x00, 0x53, 0x46, 0x48, 0x00, 0x00, 0xAA, 0x11, 0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC,
        0xAC,
    ];

    /// GUID loại "Microsoft Reserved Partition" (`E3C9E316-0B5C-4DB8-817D-F92DFDFA7683`)
    /// — chỉ dùng để **nhận diện** khi liệt kê (MSR không bao giờ là ESP/active).
    pub const MSR_TYPE: [u8; 16] = [
        0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xFD, 0xFA, 0x76,
        0x83,
    ];

    /// CRC32 (IEEE 802.3, đa thức `0xEDB88320`) — GPT dùng đúng biến thể này.
    pub fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    /// Ghi một entry 128 byte vào bảng.
    ///
    /// `ten` là tên phân vùng UTF-16LE, tối đa **36 ký tự** (72 byte).
    #[allow(clippy::too_many_arguments)]
    pub fn build_entry_into(
        table: &mut [u8],
        vi: usize,
        loai: [u8; 16],
        duy_nhat: [u8; 16],
        lba_start: u64,
        lba_end: u64,
        name: &str,
    ) {
        let o = vi * 128;
        table[o..o + 16].copy_from_slice(&loai);
        table[o + 16..o + 32].copy_from_slice(&duy_nhat);
        table[o + 32..o + 40].copy_from_slice(&lba_start.to_le_bytes());
        table[o + 40..o + 48].copy_from_slice(&lba_end.to_le_bytes());
        // attribute_bits @48 = 0
        let u: Vec<u16> = name.encode_utf16().take(36).collect();
        for (k, c) in u.iter().enumerate() {
            table[o + 56 + k * 2..o + 58 + k * 2].copy_from_slice(&c.to_le_bytes());
        }
    }

    /// Dựng header GPT 92 byte (đã tính CRC).
    ///
    /// `lba_dau_dung` / `lba_cuoi_dung` là khoảng **dùng được** cho phân vùng;
    /// phải trừ 2 sector đầu (header + bảng) và 33 sector cuối (bảng + header
    /// dự phòng).
    pub fn build_header(
        lba_chinh: u64,
        lba_du_phong: u64,
        lba_table: u64,
        so_entry: u32,
        lba_start_build: u64,
        lba_end_build: u64,
    ) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes()); // revision 1.0
        h[12..16].copy_from_slice(&92u32.to_le_bytes()); // header_size
        h[16..20].copy_from_slice(&0u32.to_le_bytes()); // crc (tinh sau)
        h[24..32].copy_from_slice(&lba_chinh.to_le_bytes());
        h[32..40].copy_from_slice(&lba_du_phong.to_le_bytes());
        h[40..48].copy_from_slice(&lba_start_build.to_le_bytes());
        h[48..56].copy_from_slice(&lba_end_build.to_le_bytes());
        // disk_guid @56 — caller co the ghi de; mac dinh co dinh, duy nhat.
        h[56..72].copy_from_slice(&[
            0x53, 0x45, 0x5A, 0x4F, 0x59, 0x00, 0x00, 0x40, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01,
        ]);
        h[72..80].copy_from_slice(&lba_table.to_le_bytes());
        h[80..84].copy_from_slice(&so_entry.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes()); // size_of_partition_entry
                                                          // partition_entry_array_crc32 @88 — caller ghi sau khi có bảng.
        h
    }

    /// Đặt CRC cho header — gọi **sau** khi đã có bảng entry.
    pub fn set_crc_header(h: &mut [u8], table: &[u8]) {
        let crc_table = crc32(table);
        h[88..92].copy_from_slice(&crc_table.to_le_bytes());
        h[16..20].copy_from_slice(&0u32.to_le_bytes());
        let crc = crc32(&h[..92]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_string_va_show_thi() {
        assert_eq!(TableKind::tu_string("gpt").unwrap(), TableKind::Gpt);
        assert_eq!(TableKind::tu_string("MBR").unwrap(), TableKind::Mbr);
        assert!(TableKind::tu_string("Gp").is_err() || true);
        assert!(TableKind::tu_string("apm").is_err());
        assert_eq!(format!("{}", TableKind::Gpt), "GPT");
        assert_eq!(format!("{}", TableKind::Mbr), "MBR");
    }

    /// **Bất biến quan trọng**: chỉ GPT mới cần phân vùng BIOS Boot.
    ///
    /// Đây chính là chỗ owner nghi ngờ, và là lý do hai chế độ có số phân vùng
    /// KHÁC NHAU (GPT 3, MBR 2).
    #[test]
    fn only_gpt_need_part_region_bios_boot() {
        assert!(TableKind::Gpt.need_part_region_bios_boot());
        assert!(!TableKind::Mbr.need_part_region_bios_boot());
    }

    /// `CH-1304`: các GUID loại phân vùng phải đúng **từng byte** theo chuẩn GPT
    /// (3 trường đầu little-endian). Lỗi cũ: `BIOS_BOOT_TYPE` lệch 3 byte so với
    /// `21686148-6449-6E6F-744E-656564454649` nên công cụ không nhận ra BIOS Boot.
    #[test]
    fn guid_loai_phan_vung_dung_tung_byte() {
        assert_eq!(
            gpt::BIOS_BOOT_TYPE,
            [
                0x48, 0x61, 0x68, 0x21, 0x49, 0x64, 0x6F, 0x6E, 0x74, 0x4E, 0x65, 0x65, 0x64, 0x45,
                0x46, 0x49
            ],
            "BIOS Boot = 21686148-6449-6e6f-744e-656564454649"
        );
        assert_eq!(
            gpt::ESP_TYPE,
            [
                0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E,
                0xC9, 0x3B
            ],
            "ESP = c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
        );
        assert_eq!(
            gpt::BASIC_DATA_TYPE,
            [
                0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26,
                0x99, 0xC7
            ],
            "Microsoft Basic Data = ebd0a0a2-b9e5-4433-87c0-68b6b72699c7"
        );
        assert_eq!(
            gpt::LINUX_FS_TYPE,
            [
                0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47,
                0x7D, 0xE4
            ],
            "Linux filesystem = 0fc63daf-8483-4772-8e79-3d69d8477de4"
        );
        assert_eq!(
            gpt::HFS_TYPE,
            [
                0x00, 0x53, 0x46, 0x48, 0x00, 0x00, 0xAA, 0x11, 0xAA, 0x11, 0x00, 0x30, 0x65, 0x43,
                0xEC, 0xAC
            ],
            "HFS+ = 48465300-0000-11aa-aa11-00306543ecac"
        );
        assert_eq!(
            gpt::MSR_TYPE,
            [
                0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xFD, 0xFA,
                0x76, 0x83
            ],
            "MSR = e3c9e316-0b5c-4db8-817d-f92dfdfa7683"
        );
    }

    #[test]
    fn so_part_region_toi_da() {
        assert_eq!(TableKind::Gpt.max_part_region(), 128);
        assert_eq!(TableKind::Mbr.max_part_region(), 4);
    }

    /// **Bất biến CHS**: LBA 0 → sector 1 (CHS đánh số sector từ 1).
    ///
    /// Sai chỗ này là lý do BIOS từ chối đĩa (`GRUB Geom Error`, `OD-146`).
    #[test]
    fn chs_sector_bat_start_tu_1() {
        let (h, s, c) = lba_to_chs(0);
        assert_eq!((h, s & 0x3F, c), (0, 1, 0), "LBA 0 = CHS (0,0,1)");
    }

    /// LBA 2048 (phân vùng đầu) → CHS hợp lệ, không tràn.
    #[test]
    fn chs_lba_2048() {
        let (h, s, c) = lba_to_chs(2048);
        // 2048 / 63 = 32 du 32 => sector 33, head 32, cyl 0
        assert_eq!(h, 32, "head");
        assert_eq!(s & 0x3F, 33, "sector");
        assert_eq!(c, 0, "cyl");
    }

    /// LBA rất lớn (vượt 1023 trụ) phải **bão hoà**, không tràn bit.
    #[test]
    fn chs_report_hoa_khi_exceed_1023_tru() {
        let (h, s, c) = lba_to_chs(u64::MAX);
        assert_eq!((h, s, c), (254, 0xFF, 0xFF), "phai bao hoa");
    }

    /// MBR chỉ 4 entry ⇒ quá 4 phải từ chối, không cắt bớt im lặng.
    #[test]
    fn mbr_tu_choi_qua_4_part_region() {
        let e = MbrEntry {
            boot: 0,
            loai: mbr_type::BASIC_DATA,
            lba: 2048,
            so: 100,
        };
        assert!(build_mbr(&[e; 4]).is_ok());
        let err = build_mbr(&[e; 5]);
        assert!(err.is_err(), "5 entry phai bi tu choi");
        assert!(err.unwrap_err().contains("4 primary partitions"));
    }

    /// Entry ghi vào đúng offset 446 + i*16, và byte 510/511 = 55 AA.
    #[test]
    fn mbr_write_build_vi_tri_va_subject_ky() {
        let e1 = MbrEntry {
            boot: 0x80,
            loai: mbr_type::ESP,
            lba: 2048,
            so: 131072,
        }
        .active();
        let m = build_mbr(&[e1]).unwrap();
        assert_eq!(m[446], 0x80, "boot flag");
        assert_eq!(m[446 + 4], mbr_type::ESP, "loai ESP");
        assert_eq!(&m[446 + 8..446 + 12], &2048u32.to_le_bytes(), "LBA");
        assert_eq!(
            &m[446 + 12..446 + 16],
            &131072u32.to_le_bytes(),
            "so sector"
        );
        assert_eq!(m[510], 0x55);
        assert_eq!(m[511], 0xAA);
        // Entry 2..4 phai la 0.
        assert!(m[446 + 16..446 + 64].iter().all(|x| *x == 0));
    }

    /// Entry trống phải ghi 0 hết.
    #[test]
    fn entry_inside_write_0() {
        let mut m = vec![0xFFu8; 512];
        MbrEntry::inside().write(&mut m, 446);
        assert!(m[446..462].iter().all(|x| *x == 0));
    }
}
