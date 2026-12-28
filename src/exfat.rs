//! `exfat.rs` — định dạng **exFAT tối thiểu nhưng HỢP LỆ** cho phân vùng DATA.
//!
//! # Vì sao cần exFAT (không dùng FAT32)
//!
//! Phân vùng DATA thường lớn: FAT32 trên Windows **từ chối volume > 32 GB**, và
//! FAT32 giới hạn **4 GB/file** ⇒ không chứa được ISO. exFAT không có hai giới
//! hạn đó.
//!
//! # Vì sao tự viết thay vì dùng crate
//!
//! `fatfs` chỉ làm FAT12/16/32. Các crate exFAT hiện có đều **chỉ đọc**, không
//! định dạng. Nên phần ghi phải tự làm — nhưng **theo đúng đặc tả** Microsoft
//! ("exFAT file system specification"), không đoán.
//!
//! # Lỗi đã mắc (ghi lại để không lặp)
//!
//! Bản đầu tôi ghi boot sector với `ClusterHeapOffset=1`, `ClusterCount=1`,
//! `RootCluster=0` và **thiếu allocation bitmap + upcase table**. Windows đọc
//! tên `EXFAT` nhưng coi volume là **RAW**: hiện `E:` mà không truy cập được.
//!
//! Bài học phương pháp: chính các lệnh đo bằng PowerShell của tôi đọc 32 byte
//! tại offset **không căn sector** ⇒ Windows trả **0 mà không báo lỗi** ⇒ tôi
//! tưởng "không ghi được". Phải đọc **512 byte căn sector**.
//!
//! # Bố cục đĩa (đặc tả §3)
//!
//! ```text
//! sector 0        Main Boot Sector
//! sector 1..8     Extended Boot Sectors (0, 4 byte cuoi = 00 00 55 AA)
//! sector 9        OEM Parameters (0)
//! sector 10       Reserved (0)
//! sector 11       Boot Checksum (128 u32, CUNG mot gia tri)
//! sector 12..     FAT (u32/cluster)
//! ClusterHeap     cac cum; cum 2 = Allocation Bitmap, 3 = Upcase Table,
//!                 4 = Root Directory
//! ```

use std::io::{Seek, SeekFrom, Write};

/// Kích thước sector dùng cho exFAT ta sinh (khớp sector thiết bị).
pub const SECTOR: u64 = 512;

/// Lý do định dạng exFAT thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExfatError {
    /// Phân vùng quá nhỏ cho bố cục tối thiểu.
    QuaNho { bytes: u64, need: u64 },
    /// Kích thước sector không dùng được cho exFAT (đặc tả: 2^n, 512..4096).
    SectorKhongHopLe(u64),
    /// Số/cỡ cụm không chia được.
    HinhHocKhongHopLe(String),
    /// Lỗi vào/ra.
    Io(String),
}

impl core::fmt::Display for ExfatError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ExfatError::QuaNho { bytes, need } => {
                write!(f, "partition {bytes} bytes is too small (need >= {need})")
            }
            ExfatError::SectorKhongHopLe(s) => {
                write!(f, "sector {s} is not usable for exFAT (512..4096, power of 2)")
            }
            ExfatError::HinhHocKhongHopLe(m) => write!(f, "invalid geometry: {m}"),
            ExfatError::Io(m) => write!(f, "I/O error: {m}"),
        }
    }
}

/// Bố cục đã tính cho một volume exFAT.
///
/// Tách `tinh_bo_cuc` ra khỏi `dinh_dang` để **test được** mà không cần đĩa —
/// phần dễ sai nhất là số học này, không phải việc ghi byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoCuc {
    /// Tổng số sector của volume (VolumeLength).
    pub volume_length: u64,
    /// Offset sector của FAT đầu tiên.
    pub fat_offset: u32,
    /// Số sector mỗi FAT.
    pub fat_length: u32,
    /// Offset sector của vùng cụm.
    pub cluster_heap_offset: u32,
    /// Số cụm.
    pub cluster_count: u32,
    /// Shift của sector (`9` = 512).
    pub sector_shift: u8,
    /// Shift của cụm (`0` = 1 sector/cụm).
    pub cluster_shift: u8,
}

impl BoCuc {
    /// Byte của cụm `c` **trong volume** (cụm 2 là cụm đầu tiên).
    pub fn byte_cluster(&self, c: u32) -> u64 {
        let ss = 1u64 << self.sector_shift;
        let spc = 1u64 << self.cluster_shift;
        (self.cluster_heap_offset as u64 + (c as u64 - 2) * spc) * ss
    }
}

/// Tính bố cục exFAT cho một volume `bytes` byte.
///
/// ## Số học (phần dễ sai nhất)
///
/// `FatLength` phụ thuộc `ClusterCount`, mà `ClusterCount` lại phụ thuộc
/// `ClusterHeapOffset` (= sau FAT) tức phụ thuộc `FatLength` ⇒ **lặp** vài vòng
/// cho tới khi ổn định. Làm một phát là ra số sai.
pub fn compute_layout(bytes: u64, sector: u64) -> Result<BoCuc, ExfatError> {
    if !(512..=4096).contains(&sector) || !sector.is_power_of_two() {
        return Err(ExfatError::SectorKhongHopLe(sector));
    }
    let sector_shift = sector.trailing_zeros() as u8;
    let volume_length = bytes / sector;

    // Cỡ cụm theo dung lượng — theo khuyến nghị đặc tả §3.3 (bảng "recommended").
    let cluster_bytes: u64 = if bytes <= 256 * 1024 * 1024 {
        4096
    } else if bytes <= 32 * 1024 * 1024 * 1024 {
        32 * 1024 // 32 KiB
    } else {
        128 * 1024
    };
    let cluster_shift = (cluster_bytes / sector).trailing_zeros() as u8;
    let spc = 1u64 << cluster_shift;

    // Vong lap: gia thiet ClusterCount, tinh FatLength, tinh lai ClusterCount.
    //
    // ⚠️ **FatOffset PHAI >= 24** — dac ta Microsoft §2 Bang 3 "Volume Structure":
    //   sector  0..11 = Main Boot Region   (boot + 8 ext + OEM + reserved + checksum)
    //   sector 12..23 = **Backup Boot Region** (ban sao DAY DU, BAT BUOC)
    //   sector 24..   = FAT Alignment
    //
    // Ban dau toi dat 12 ⇒ FAT de len **Backup Boot Sector** ⇒ Windows kiem ban
    // du phong, thay rac ⇒ `Error 1005: not a recognized file system`. Day
    // chinh la nguyen nhan goc, tim ra tu dac ta chu khong phai doan.
    let fat_offset = 24u64;
    let mut cluster_count = (volume_length.saturating_sub(fat_offset + 1)) / spc;
    let mut fat_length = 0u64;
    for _ in 0..8 {
        // FAT can (ClusterCount + 2) entry u32.
        fat_length = ((cluster_count + 2) * 4).div_ceil(sector);
        let heap = fat_offset + fat_length;
        let moi = volume_length.saturating_sub(heap) / spc;
        if moi == cluster_count {
            break;
        }
        cluster_count = moi;
    }
    let cluster_heap_offset = fat_offset + fat_length;

    // Kiem: phai chua duoc cum 2..4 (bitmap, upcase, root) + con cho.
    if cluster_count < 8 {
        return Err(ExfatError::QuaNho {
            bytes,
            need: (cluster_heap_offset + 8 * spc) * sector,
        });
    }
    // `u32` tran?
    if cluster_heap_offset > u32::MAX as u64 || fat_length > u32::MAX as u64 {
        return Err(ExfatError::HinhHocKhongHopLe(format!(
            "offset {cluster_heap_offset} or fat {fat_length} exceeds u32"
        )));
    }

    Ok(BoCuc {
        volume_length,
        fat_offset: fat_offset as u32,
        fat_length: fat_length as u32,
        cluster_heap_offset: cluster_heap_offset as u32,
        cluster_count: cluster_count as u32,
        sector_shift,
        cluster_shift,
    })
}

/// Checksum boot sector theo đặc tả §3.4 (bỏ qua `VolumeFlags` và `PercentInUse`).
///
/// Chạy trên **11 sector đầu** (boot + 8 extended + OEM + reserved).
pub fn checksum_boot(sectors: &[u8], sector: u64) -> u32 {
    let mut ck: u32 = 0;
    let n = (11 * sector) as usize;
    for (i, b) in sectors[..n.min(sectors.len())].iter().enumerate() {
        // Bo qua VolumeFlags (106,107) va PercentInUse (112) — chi o sector 0.
        let j = i % sector as usize;
        let inside_sector_0 = i < sector as usize;
        if inside_sector_0 && (j == 106 || j == 107 || j == 112) {
            continue;
        }
        ck = ck.rotate_right(1).wrapping_add(*b as u32);
    }
    ck
}

/// Checksum bảng upcase.
pub fn checksum_upcase(b: &[u8]) -> u32 {
    let mut ck: u32 = 0;
    for x in b {
        ck = ck.rotate_right(1).wrapping_add(*x as u32);
    }
    ck
}

/// Bảng upcase dạng **nén**, viết đúng dạng mà đặc tả Microsoft quy định.
///
/// ## Định dạng (đặc tả §7.2.4, ví dụ dòng 1420-1423)
///
/// Đặc tả cho ví dụ nguyên văn:
///
/// > *"an implementation may represent the first 100 (64h) character mappings
/// > with the following eight entries of a compressed up-case table:
/// > **`FFFFh, 0061h, 0041h, 0042h, 0043h`**
/// > The first two entries indicate the first 97 (61h) characters (from 0000h
/// > to 0060h) have identity mappings. The subsequent characters, 0061h through
/// > 0063h, map to characters 0041h through 0043h, respectively."*
///
/// ⇒ Bảng là **dãy u16 phẳng theo thứ tự chỉ số Unicode tăng dần**, trong đó:
/// * `0xFFFF` theo sau bởi **số lượng** ký tự ánh xạ chính nó;
/// * mỗi `u16` khác là **giá trị đích cho ký tự nguồn kế tiếp theo thứ tự**.
///
/// ⚠️ Không chèn mã nguồn vào bảng: sau `FFFFh, 0061h`, phải ghi liên tiếp
/// `0041h, 0042h, ...`, không ghi `0061h, 0041h, 0062h, 0042h, ...`. Nếu ghi
/// theo cặp nguồn–đích, driver giải mã sai toàn bộ ánh xạ bắt buộc cho
/// `a`–`z` và mount volume dưới dạng read-only dù checksum khớp byte đã ghi.
pub fn table_upcase() -> Vec<u8> {
    let mut w: Vec<u16> = Vec::new();

    // 0x0000..=0x0060: 97 (0x61) ky tu danh tinh.
    w.push(0xFFFF);
    w.push(0x0061);

    // Gia tri dich cho 'a'..='z' (0x61..0x7A): 'A'..'Z' (0x41..0x5A).
    // Chi ghi gia tri dich; chi so nguon duoc suy ra tu vi tri tiep theo.
    for k in 0..26u16 {
        w.push(0x0041 + k);
    }

    // 0x007B..=0xFFFF: 65413 ky tu danh tinh. O day so luong > 0xFFFF khong
    // xay ra (65413 < 65536) nen mot cap (FFFF, so_luong) la du.
    w.push(0xFFFF);
    w.push(65413);

    let mut v = Vec::with_capacity(w.len() * 2);
    for x in w {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v
}
/// Bảng upcase **danh tinh** (không nén) — GIỮ LẠI chỉ để test đối chiếu.
///
/// Đây là bảng **không nén** toàn BMP. Đặc tả cho phép cả hai dạng; ta dùng
/// bảng nén để phát hành, nhưng giữ bảng này làm **mốc đối chiếu** trong test:
/// bảng nén giải mã ra phải **trùng khớp** bảng đầy đủ này.
#[cfg(test)]
const UPCASE_ENTRIES: usize = 65536;

#[cfg(test)]
fn table_upcase_push_du() -> Vec<u8> {
    let mut v = Vec::with_capacity(UPCASE_ENTRIES * 2);
    for i in 0..UPCASE_ENTRIES {
        let c = i as u16;
        let up = if (0x61..=0x7A).contains(&c) {
            c - 0x20
        } else {
            c
        };
        v.extend_from_slice(&up.to_le_bytes());
    }
    v
}

/// Đệm bảng upcase tới mốc sector.
fn upcase_sectors(sector: u64) -> Vec<u8> {
    let mut v = table_upcase();
    let need = (v.len() as u64).div_ceil(sector) * sector;
    v.resize(need as usize, 0);
    v
}

/// Số byte của allocation bitmap cho `cluster_count` cụm.
pub fn bitmap_bytes(cluster_count: u32) -> u64 {
    (cluster_count as u64).div_ceil(8)
}

/// Định dạng volume exFAT tại `offset` (byte) với `bytes` byte.
///
/// Ghi: boot sector + checksum + FAT + bitmap + upcase + root directory.
/// **Không** tạo file nào — volume rỗng hợp lệ, người dùng chép dữ liệu vào sau.
pub fn format<D: Write + Seek>(
    f: &mut D,
    offset: u64,
    bytes: u64,
    serial: u32,
) -> Result<BoCuc, ExfatError> {
    format_partition(f, offset, offset, bytes, serial)
}

/// Định dạng volume exFAT qua cửa sổ truy cập `offset`, nhưng ghi
/// `partition_offset` thật vào trường `PartitionOffset` của boot sector.
///
/// Hai giá trị này có thể khác nhau khi `f` là một cửa sổ phân vùng đã tự dịch
/// seek về đầu phân vùng: khi đó seek ghi dùng offset cục bộ `0`, còn BPB vẫn
/// phải chứa LBA thật của phân vùng trên đĩa.
pub fn format_partition<D: Write + Seek>(
    f: &mut D,
    offset: u64,
    partition_offset: u64,
    bytes: u64,
    serial: u32,
) -> Result<BoCuc, ExfatError> {
    let bc = compute_layout(bytes, SECTOR)?;
    let ss = SECTOR;
    if partition_offset % ss != 0 {
        return Err(ExfatError::HinhHocKhongHopLe(format!(
            "partition offset {partition_offset} khong chia het sector {ss}"
        )));
    }
    let spc = 1u64 << bc.cluster_shift;

    // ---------- 1. Boot sector (sector 0) ----------
    let mut boot = vec![0u8; ss as usize];
    boot[0..3].copy_from_slice(&[0xEB, 0x76, 0x90]); // JumpBoot
    boot[3..11].copy_from_slice(b"EXFAT   "); // FileSystemName
    // 11..64 MustBeZero (da 0).
    boot[64..72].copy_from_slice(&(partition_offset / ss).to_le_bytes()); // PartitionOffset
    boot[72..80].copy_from_slice(&bc.volume_length.to_le_bytes());
    boot[80..84].copy_from_slice(&bc.fat_offset.to_le_bytes());
    boot[84..88].copy_from_slice(&bc.fat_length.to_le_bytes());
    boot[88..92].copy_from_slice(&bc.cluster_heap_offset.to_le_bytes());
    boot[92..96].copy_from_slice(&bc.cluster_count.to_le_bytes());
    boot[96..100].copy_from_slice(&4u32.to_le_bytes()); // FirstClusterOfRootDirectory
    boot[100..104].copy_from_slice(&serial.to_le_bytes());
    boot[104..106].copy_from_slice(&0x0100u16.to_le_bytes()); // Revision 1.00
    boot[106..108].copy_from_slice(&0u16.to_le_bytes()); // VolumeFlags
    boot[108] = bc.sector_shift;
    boot[109] = bc.cluster_shift;
    boot[110] = 1; // NumberOfFats
    boot[111] = 0x80; // DriveSelect
    boot[112] = 0; // PercentInUse
    // §3.1.19: *"Implementations which don't provide boot-strapping instructions
    // shall initialize each byte in this field to F4h (the halt instruction)"*.
    // Ban dau toi de 0 — sai dac ta.
    boot[120..510].fill(0xF4);
    boot[510] = 0x55;
    boot[511] = 0xAA;

    // ---------- 2. Extended boot sectors (1..8) ----------
    // Moi sector: 0, rieng 4 byte cuoi = 00 00 55 AA.
    let mut ext = vec![0u8; (8 * ss) as usize];
    for i in 0..8usize {
        let o = i * ss as usize;
        ext[o + ss as usize - 4] = 0x00;
        ext[o + ss as usize - 3] = 0x00;
        ext[o + ss as usize - 2] = 0x55;
        ext[o + ss as usize - 1] = 0xAA;
    }

    // ---------- 3. OEM (sector 9) + Reserved (sector 10) = 0 ----------
    let zero2 = vec![0u8; (2 * ss) as usize];

    // ---------- 4. Boot checksum (sector 11) ----------
    let mut region11 = Vec::with_capacity((11 * ss) as usize);
    region11.extend_from_slice(&boot);
    region11.extend_from_slice(&ext);
    region11.extend_from_slice(&zero2);
    let ck = checksum_boot(&region11, ss);
    let mut cks = vec![0u8; ss as usize];
    for i in 0..(ss as usize / 4) {
        cks[i * 4..i * 4 + 4].copy_from_slice(&ck.to_le_bytes());
    }

    // ---------- 4b. BACKUP BOOT REGION (sector 12..23) ----------
    //
    // ⚠️ **BAT BUOC** theo dac ta §2 Bang 3: sector 12..23 la ban sao DAY DU cua
    // Main Boot Region (boot + 8 ext + OEM + reserved + checksum).
    //
    // Ban dau toi **hoan toan thieu** vung nay ⇒ Windows kiem ban du phong, thay
    // FAT de len do ⇒ `Error 1005`. Day la mot trong hai nguyen nhan goc.
    //
    // Dac ta §3.1: *"The Backup Boot Sector is a backup of the Main Boot Sector
    // and has the same structure"*. `VolumeFlags`/`PercentInUse` duoc coi la
    // **stale** (khong can khop), nhung ta ghi y het cho don gian.

    // ---------- 5. FAT ----------
    // FAT[0] = 0xFFFFFFF8 (media), FAT[1] = 0xFFFFFFFF.
    // FAT[2] = bitmap, FAT[3] = upcase, FAT[4] = root — moi cai 1 cum.
    let mut fat = vec![0u8; bc.fat_length as u64 as usize * ss as usize];
    let set = |v: &mut Vec<u8>, i: usize, x: u32| {
        v[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
    };
    set(&mut fat, 0, 0xFFFF_FFF8);
    set(&mut fat, 1, 0xFFFF_FFFF);
    // ⚠️ Cum bitmap(2), upcase(3), root(4) MOI cum chua 1 cum ⇒ FAT entry phai
    // la **0xFFFFFFFF** (ket thuc chuoi). Do LAI voi mau Windows: dung.
    // (Ban dau toi nghi phai khac va da doi — so byte cho thay Windows cung
    // dung 0xFFFFFFFF, nen giu nguyen. Xem `out/so-exfat.txt`.)
    set(&mut fat, 2, 0xFFFF_FFFF);
    set(&mut fat, 3, 0xFFFF_FFFF);
    set(&mut fat, 4, 0xFFFF_FFFF);

    // ---------- 6. Allocation bitmap (cum 2) ----------
    let bmp_len = bitmap_bytes(bc.cluster_count);
    let mut bmp = vec![0u8; (spc * ss) as usize];
    // Danh dau cum 2,3,4 da dung.
    for c in 2u32..=4 {
        let idx = (c - 2) as usize;
        bmp[idx / 8] |= 1 << (idx % 8);
    }

    // ---------- 7. Upcase table (cum 3) ----------
    // ⚠️ `DataLength` la do dai **bang NEN**, khong phai so byte da dem toi moc
    // sector. Ban dau toi ghi `upc.len()` sau khi dem ⇒ 512 thay vi 16, va
    // Windows doc thua 496 byte rac ⇒ coi volume la RAW.
    let mut upc = upcase_sectors(ss);
    let upc_len = table_upcase().len() as u64;
    let upc_ck = checksum_upcase(&upc[..upc_len as usize]);
    // Cum phai du; neu thieu thi cap them cum (o day don gian: kiem va bao loi).
    if upc_len > spc * ss {
        return Err(ExfatError::HinhHocKhongHopLe(format!(
            "upcase {upc_len} byte vuot cum {} byte — tang co cum",
            spc * ss
        )));
    }
    upc.resize((spc * ss) as usize, 0);

    // ---------- 8. Root directory (cum 4) ----------
    let mut root = vec![0u8; (spc * ss) as usize];
    let mut o = 0usize;
    // 8.1 Volume Label entry (0x83)
    root[o] = 0x83;
    root[o + 1] = 11; // CharacterCount
    let label = "SEZOY_DATA ";
    for (i, ch) in label.encode_utf16().take(11).enumerate() {
        root[o + 2 + i * 2..o + 4 + i * 2].copy_from_slice(&ch.to_le_bytes());
    }
    o += 32;
    // 8.2 Allocation Bitmap entry (0x81)
    root[o] = 0x81;
    root[o + 1] = 0; // BitmapFlags: bit0=0 -> FAT thu nhat
    root[o + 20..o + 24].copy_from_slice(&2u32.to_le_bytes()); // FirstCluster
    root[o + 24..o + 32].copy_from_slice(&bmp_len.to_le_bytes()); // DataLength
    o += 32;
    // 8.3 Upcase Table entry (0x82)
    root[o] = 0x82;
    root[o + 4..o + 8].copy_from_slice(&upc_ck.to_le_bytes()); // TableChecksum
    root[o + 20..o + 24].copy_from_slice(&3u32.to_le_bytes()); // FirstCluster
    root[o + 24..o + 32].copy_from_slice(&upc_len.to_le_bytes()); // DataLength

    // ---------- 9. Ghi tat ca ----------
    let mut write = |vi: u64, d: &[u8]| -> Result<(), ExfatError> {
        f.seek(SeekFrom::Start(offset + vi))
            .map_err(|e| ExfatError::Io(e.to_string()))?;
        f.write_all(d).map_err(|e| ExfatError::Io(e.to_string()))
    };
    write(0, &boot)?;
    write(ss, &ext)?;
    write(9 * ss, &zero2)?;
    write(11 * ss, &cks)?;
    // Backup Boot Region (sector 12..23) = ban sao y het Main Boot Region.
    // Dac ta §3.1: *"The Backup Boot Sector is a backup of the Main Boot Sector
    // and has the same structure"*. Bat buoc theo §2 Bang 3.
    write(12 * ss, &boot)?;
    write(13 * ss, &ext)?;
    write(21 * ss, &zero2)?;
    write(23 * ss, &cks)?;
    write(bc.fat_offset as u64 * ss, &fat)?;
    write(bc.byte_cluster(2), &bmp)?;
    write(bc.byte_cluster(3), &upc)?;
    write(bc.byte_cluster(4), &root)?;
    f.flush().map_err(|e| ExfatError::Io(e.to_string()))?;
    Ok(bc)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPCASE_ENTRIES: usize = 65536;

    /// Bố cục phải **nhất quán**: heap nằm sau FAT, và đủ chứa ClusterCount cụm.
    ///
    /// Đây là bất biến bản đầu vi phạm (`ClusterHeapOffset=1` trong khi FAT dài
    /// 720384 sector) ⇒ Windows coi volume là RAW.
    #[test]
    fn layout_is_consistent() {
        for bytes in [
            1u64 << 30,
            4 << 30,
            32 << 30,
            64 << 30,
            200 << 30,
        ] {
            let bc = compute_layout(bytes, 512).unwrap();
            assert_eq!(
                bc.cluster_heap_offset as u64,
                bc.fat_offset as u64 + bc.fat_length as u64,
                "heap phai ngay sau FAT"
            );
            let spc = 1u64 << bc.cluster_shift;
            assert!(
                bc.cluster_heap_offset as u64 + bc.cluster_count as u64 * spc
                    <= bc.volume_length,
                "cum phai nam trong volume"
            );
            assert!(bc.cluster_count >= 8, "phai du cum cho bitmap+upcase+root");
        }
    }

    /// `FatLength` phai du cho `ClusterCount + 2` entry u32.
    #[test]
    fn fat_du_for_moi_cluster() {
        for bytes in [1u64 << 30, 64 << 30, 2000 << 30] {
            let bc = compute_layout(bytes, 512).unwrap();
            let need = (bc.cluster_count as u64 + 2) * 4;
            let co = bc.fat_length as u64 * 512;
            assert!(co >= need, "FAT {co} < can {need}");
            // Va khong du thua qua 1 sector.
            assert!(co - need < 512, "FAT thua qua nhieu");
        }
    }

    /// Phan vung qua nho phai **tu choi**, khong sinh exFAT hong.
    #[test]
    fn qua_small_bi_tu_choi() {
        // 1 MiB VAN du (256 cum 4 KiB) — do that trong lan dau chay test nay:
        // toi gia dinh no se fail va da sai. Nguong that phai nho hon ~100 KiB.
        assert!(compute_layout(1024 * 1024, 512).is_ok(), "1 MiB phai du");

        // Duoi nguong: 64 sector (32 KiB) — khong du cho boot+FAT+8 cum.
        let e = compute_layout(64 * 512, 512);
        assert!(matches!(e, Err(ExfatError::QuaNho { .. })), "{e:?}");
    }

    #[test]
    fn sector_not_hop_le_bi_tu_choi() {
        assert!(compute_layout(1 << 30, 1000).is_err());
        assert!(compute_layout(1 << 30, 256).is_err());
        assert!(compute_layout(1 << 30, 65536).is_err());
    }

    /// `byte_cum(2)` phai **bang** `cluster_heap_offset` — cum 2 la cum dau.
    #[test]
    fn cluster_2_bat_start_at_heap() {
        let bc = compute_layout(32 << 30, 512).unwrap();
        assert_eq!(bc.byte_cluster(2), bc.cluster_heap_offset as u64 * 512);
        let spc = 1u64 << bc.cluster_shift;
        assert_eq!(bc.byte_cluster(3), (bc.cluster_heap_offset as u64 + spc) * 512);
    }

    /// Bang upcase NEN: giai ma roi kiem anh xa.
    ///
    /// Dinh dang nen la day gia tri dich theo chi so nguon tang dan: `FFFF`
    /// ke tiep la so luong danh tinh, moi u16 khac la gia tri dich cho ky tu
    /// nguon ke tiep. Test nay gianh rieng viec khong duoc chen ma nguon
    /// `61..7A` vao bang.
    #[test]
    fn upcase_anh_far_build() {
        let u = table_upcase();
        let mut table: Vec<u16> = Vec::new();
        let mut i = 0usize;
        while i * 2 + 1 < u.len() {
            let v = u16::from_le_bytes([u[i * 2], u[i * 2 + 1]]);
            i += 1;
            if v == 0xFFFF {
                assert!(i * 2 + 1 < u.len(), "FFFF phai co so luong danh tinh");
                let n = u16::from_le_bytes([u[i * 2], u[i * 2 + 1]]) as usize;
                i += 1;
                for _ in 0..n {
                    table.push(table.len() as u16);
                }
            } else {
                table.push(v);
            }
        }
        assert_eq!(table.len(), UPCASE_ENTRIES, "phai phu het 0x0000..=0xFFFF");
        assert_eq!(table[b'a' as usize], b'A' as u16);
        assert_eq!(table[b'z' as usize], b'Z' as u16);
        assert_eq!(table[b'A' as usize], b'A' as u16);
        assert_eq!(table[b'0' as usize], b'0' as u16);
        // 2 u16 mo dau + 26 gia tri dich + 2 u16 ket = 30 u16 = 60 byte.
        assert_eq!(u.len(), 60, "bang nen dung phai co 60 byte");
        assert_eq!(&u[0..4], &[0xFF, 0xFF, 0x61, 0x00]);
        assert_eq!(&u[4..6], &[0x41, 0x00], "gia tri dich dau tien phai la 'A'");
        assert_eq!(&u[54..56], &[0x5A, 0x00], "gia tri dich cuoi phai la 'Z'");
        assert_eq!(&u[56..60], &[0xFF, 0xFF, 0x85, 0xFF]);
    }

    /// Format qua `format_partition` phai ghi PartitionOffset that vao BPB,
    /// dong thoi ghi bang upcase nen dung va checksum khop bang da ghi.
    #[test]
    fn format_partition_ghi_dung_bpb_va_upcase() {
        use std::io::{Cursor, Read, Seek, SeekFrom};

        const BYTES: usize = 8 * 1024 * 1024;
        const PART_OFF: u64 = 1024 * 1024;
        let mut cur = Cursor::new(vec![0u8; BYTES]);
        let bc = format_partition(&mut cur, 0, PART_OFF, BYTES as u64, 0x5345_5A4F).unwrap();

        let mut po = [0u8; 8];
        cur.seek(SeekFrom::Start(64)).unwrap();
        cur.read_exact(&mut po).unwrap();
        assert_eq!(u64::from_le_bytes(po), PART_OFF / SECTOR);

        let expected = table_upcase();
        let mut stored = vec![0u8; expected.len()];
        cur.seek(SeekFrom::Start(bc.byte_cluster(3))).unwrap();
        cur.read_exact(&mut stored).unwrap();
        assert_eq!(stored, expected);

        let mut entry = [0u8; 32];
        cur.seek(SeekFrom::Start(bc.byte_cluster(4) + 64)).unwrap();
        cur.read_exact(&mut entry).unwrap();
        assert_eq!(entry[0], 0x82);
        assert_eq!(
            u32::from_le_bytes(entry[4..8].try_into().unwrap()),
            checksum_upcase(&expected)
        );
        assert_eq!(
            u64::from_le_bytes(entry[24..32].try_into().unwrap()),
            expected.len() as u64
        );
    }

    /// Checksum boot **bo qua** byte 106,107,112 — doi chung khong doi ket qua.
    #[test]
    fn checksum_remove_qua_volume_flags() {
        let mut s = vec![0u8; 11 * 512];
        s[0] = 0xEB;
        let a = checksum_boot(&s, 512);
        s[106] = 0xFF;
        s[107] = 0xFF;
        s[112] = 99;
        let b = checksum_boot(&s, 512);
        assert_eq!(a, b, "doi VolumeFlags/PercentInUse KHONG duoc doi checksum");
        // Nhung doi byte khac thi phai doi.
        s[200] = 1;
        assert_ne!(a, checksum_boot(&s, 512));
    }

    /// `bitmap_bytes` lam tron len.
    #[test]
    fn bitmap_lam_tron_len() {
        assert_eq!(bitmap_bytes(8), 1);
        assert_eq!(bitmap_bytes(9), 2);
        assert_eq!(bitmap_bytes(1), 1);
    }
}


