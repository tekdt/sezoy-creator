//! `ntfs.rs` — định dạng **NTFS** tối thiểu nhưng hợp lệ, theo đặc tả libyal.
//!
//! # Nguồn (chính thức)
//!
//! * `libyal/libfsntfs` → `documentation/New Technologies File System (NTFS).asciidoc`
//!   (137 KB): volume header (bảng trường có offset), MFT entry, attribute.
//! * Đối chiếu **mẫu chuẩn** sinh bằng `mkntfs` (`ntfs-3g` 2022.10.3) trên WSL:
//!   `tests/doc-ntfs.py` đọc lại từng byte để so.
//!
//! # NTFS cần gì (khác hẳn ext4)
//!
//! NTFS **không** có "block group" hay superblock kiểu ext. Nó có:
//!
//! ```text
//! [volume header 512 B]         <- boot sector + BPB (thay cho superblock)
//! [$MFT]                        <- Master File Table: mảng MFT entry 1 KB
//!    entry 0 = $MFT
//!    entry 1 = $MFTMirr
//!    entry 2 = $LogFile
//!    entry 3 = $Volume
//!    entry 4 = $AttrDef
//!    entry 5 = .          (thư mục gốc)
//!    entry 6 = $Bitmap
//!    entry 7 = $Boot
//!    entry 8 = $BadClus
//!    entry 9 = $Secure
//!    entry 10 = $UpCase
//!    entry 11 = $Extend   (thư mục)
//! ```
//!
//! Mỗi MFT entry: header 48 B + các **attribute** (`$STANDARD_INFORMATION`,
//! `$FILE_NAME`, `$DATA`, `$INDEX_ROOT`, `$BITMAP`...).
//!
//! # Bất biến quan trọng nhất: **USA (Update Sequence Array)**
//!
//! Mỗi MFT entry 1024 B được chia thành các "sector" 512 B. **2 byte cuối mỗi
//! sector** bị thay bằng **số thứ tự cập nhật** (USA), và giá trị gốc được lưu
//! ở đầu entry. NTFS làm vậy để phát hiện ghi dở (torn write). Windows **kiểm**
//! cơ chế này; sai ⇒ entry bị coi là hỏng.
//!
//! Với entry 1024 B: `usa_offset = 48`, `usa_count = 3` (2 sector + 1 từ đếm).
//! * `[usa_offset]` = số thứ tự (ta dùng `1`).
//! * Với mỗi sector `i`: byte cuối sector = số thứ tự; giá trị gốc lưu ở
//!   `usa_offset + 2*(i+1)`.

use std::io::{Seek, SeekFrom, Write};

/// Kích thước 1 sector NTFS (theo mẫu `mkntfs`: 512).
pub const SECTOR: u64 = 512;

/// Chữ ký volume header.
pub const NTFS_OEM: &[u8; 8] = b"NTFS    ";

/// Chữ ký MFT entry.
pub const MFT_SIGNATURE: &[u8; 4] = b"FILE";

/// `flags` của MFT entry: đang dùng.
pub const MFT_IN_USE: u16 = 0x0001;
/// `flags` của MFT entry: là thư mục.
pub const MFT_IS_DIR: u16 = 0x0002;
/// `flags` của MFT entry: là **view index** (record `$Secure` — đo trên
/// mẫu Windows: `flags = 0x9` = in-use | view-index).
pub const MFT_IS_VIEW_INDEX: u16 = 0x0008;

/// Nghĩa của "âm" trong `MFT entry size`: `2^(-n)` byte.
///
/// Mẫu `mkntfs` cho `MFT entry size = 246` (= `0xF6` = `-10`) ⇒ `2^10 = 1024`.
/// Đây là quy ước NTFS: giá trị **có dấu**, âm nghĩa là luỹ thừa 2.
pub fn mft_entry_bytes(b: u8, cluster_bytes: u64) -> u64 {
    let n = b as i8;
    if n < 0 {
        1u64 << (-(n as i32))
    } else {
        (n as u64) * cluster_bytes
    }
}

/// Loại attribute NTFS (đặc tả §"Attribute types").
pub mod attr {
    pub const STANDARD_INFORMATION: u32 = 0x10;
    pub const ATTRIBUTE_LIST: u32 = 0x20;
    pub const FILE_NAME: u32 = 0x30;
    pub const OBJECT_ID: u32 = 0x40;
    pub const SECURITY_DESCRIPTOR: u32 = 0x50;
    pub const VOLUME_NAME: u32 = 0x60;
    pub const VOLUME_INFORMATION: u32 = 0x70;
    pub const DATA: u32 = 0x80;
    pub const INDEX_ROOT: u32 = 0x90;
    pub const INDEX_ALLOCATION: u32 = 0xA0;
    pub const BITMAP: u32 = 0xB0;
    pub const END: u32 = 0xFFFF_FFFF;
}

/// Ghi số `u16` little-endian.
fn w16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
/// Ghi số `u32` little-endian.
fn w32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
/// Ghi số `u64` little-endian.
fn w64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

/// Lý do định dạng NTFS thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NtfsError {
    /// Phân vùng quá nhỏ.
    QuaNho { bytes: u64, need: u64 },
    /// Cỡ cụm không hợp lệ.
    CumKhongHopLe(u32),
    /// Số học bố cục sai (lỗi nội bộ).
    HinhHoc(String),
    /// Lỗi vào/ra.
    Io(String),
}

impl core::fmt::Display for NtfsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            NtfsError::QuaNho { bytes, need } => {
                write!(f, "partition {bytes} bytes is too small (need >= {need})")
            }
            NtfsError::CumKhongHopLe(c) => write!(
                f,
                "invalid cluster size {c} (mkntfs: 512..=65536, power of 2)"
            ),
            NtfsError::HinhHoc(m) => write!(f, "invalid geometry: {m}"),
            NtfsError::Io(m) => write!(f, "I/O error: {m}"),
        }
    }
}

/// Bố cục đã tính — tách khỏi việc ghi để **test được** phần số học.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoCuc {
    /// Byte mỗi sector (512).
    pub sector_bytes: u32,
    /// Sector mỗi cụm.
    pub sectors_per_cluster: u8,
    /// Byte mỗi cụm.
    pub cluster_bytes: u32,
    /// Tổng sector của volume.
    pub total_sectors: u64,
    /// Tổng cụm.
    pub total_clusters: u64,
    /// Byte mỗi MFT entry (1024).
    pub mft_record_bytes: u32,
    /// Cluster chứa `$MFT`.
    pub mft_lcn: u64,
    /// Cluster chứa `$MFTMirr`.
    pub mftmirr_lcn: u64,
    /// Số cụm mà `$MFT` chiếm (đủ cho 12 entry + dư).
    pub mft_clusters: u64,
}

/// Số MFT entry mà ta dựng: **16** (`$MFT`..`$Extend` + 4 record dự trữ
/// 12..15). Đặc tả/reserved zone của NTFS gồm 16 record đầu; bản Windows
/// tạo đủ 16 (record 12..15 là stub `FILE` không tên, chỉ SI+SD+DATA rỗng).
/// Chỉ cấp 12 ⇒ driver đọc record 12+ chạm vùng lease khác.
pub const SO_MFT_ENTRY: u64 = 16;

/// Số record hệ thống có tên thật (`$MFT`..`$Extend`).
pub const SO_MFT_NAMED: u64 = 12;

/// Tổng số record cấp phát ban đầu trong `$MFT`: 0..15 (12 record có tên +
/// 4 stub dự trữ), 8 slot trống 16..23, và 3 record con của `$Extend`
/// (`$Quota` 24, `$ObjId` 25, `$Reparse` 26). Mẫu `mkntfs`/`ref.vhd`: `$MFT`
/// `data_size = 27 * 1024 = 27648`, chiếm 7 cluster.
pub const SO_MFT_RECORDS: u64 = 27;

/// Số entry mà `$MFTMirr` sao lại — đặc tả: *"Back up of the **first 4 entries**
/// of the Master File Table"*.
pub const MFTMIRR_ENTRIES: u64 = 4;

/// Tính bố cục NTFS.
///
/// ## Chọn cỡ cụm
///
/// `mkntfs` (đo được): với volume ≤ 512 MiB dùng cụm **4096** (`sectors/cluster
/// = 8`). Ta theo đúng quy tắc đó để khớp mẫu chuẩn.
///
/// ## MFT ở đâu
///
/// Đặc tả không cố định; `mkntfs` đo được đặt `$MFT` ở **LCN 4** (ngay sau
/// `$Boot` — `$Boot` là entry 7 nhưng dữ liệu của nó ở cluster 0, và 4 cluster
/// đầu dành cho metadata khởi động). Ta dùng **LCN 4** cho `$MFT` và
/// `$MFTMirr` ở **giữa volume** (mẫu: `total_clusters/2`).
pub fn compute_layout(bytes: u64) -> Result<BoCuc, NtfsError> {
    let sector_bytes = 512u32;
    let cluster_bytes: u32 = if bytes <= 512 * 1024 * 1024 {
        4096
    } else if bytes <= 8 * 1024 * 1024 * 1024 {
        4096
    } else {
        8192
    };
    if cluster_bytes < 512 || cluster_bytes > 65536 || !cluster_bytes.is_power_of_two() {
        return Err(NtfsError::CumKhongHopLe(cluster_bytes));
    }
    let total_sectors_thi = bytes / sector_bytes as u64;
    let total_clusters = bytes / cluster_bytes as u64;
    // ⚠️ NTFS danh **sector cuoi cung** cho ban sao boot sector, nen
    // `number_of_sectors` trong boot sector = tong - 1 (`ntfsfix.c:1338-1341`:
    // "The alternate boot sector is usually in the last sector of a partition,
    //  which should not be used by the file system (the sector count in the
    //  boot sector should be less than the total sector count in the
    //  partition)"). Ghi bang tong ⇒ `ntfsfix` roi vao nhanh overflow va bao
    // `Failed to fix the alternate boot sector`.
    let total_sectors = total_sectors_thi.saturating_sub(1);
    // Can toi thieu: $Boot (1) + $MFT + du lieu.
    if total_clusters < 64 {
        return Err(NtfsError::QuaNho {
            bytes,
            need: 64 * cluster_bytes as u64,
        });
    }
    let mft_record_bytes = 1024u32;
    // `$MFT` chua SO_MFT_RECORDS entry; 1 cum chua du neu cluster >= 1024.
    let mft_clusters =
        ((SO_MFT_RECORDS * mft_record_bytes as u64).div_ceil(cluster_bytes as u64)).max(1);
    let mft_lcn = 4u64;
    // **$MFTMirr**: NTFS đặt ở **giữa hoặc cuối volume** (không phải đầu LCN 2)
    // để bảo vệ metadata khi đầu volume hỏng. Đo trên mẫu Windows thật
    // (`ref.vhd` 128 MB, 16127 cụm): `mftmirr_lcn = 8063` (gần cuối, cách cuối
    // ~8064 cụm). Công thức chuẩn: `total_clusters / 2` (giữa volume).
    let mftmirr_lcn = total_clusters / 2;
    // MFTMirr chi chiem 1 cum (4 record * 1024 B = 4096 B).
    let mirr_clusters =
        (MFTMIRR_ENTRIES as u64 * mft_record_bytes as u64).div_ceil(cluster_bytes as u64);
    if mft_lcn + mft_clusters >= total_clusters || mftmirr_lcn + mirr_clusters >= total_clusters {
        return Err(NtfsError::QuaNho {
            bytes,
            need: (mft_lcn + mft_clusters + 1) * cluster_bytes as u64,
        });
    }
    Ok(BoCuc {
        sector_bytes,
        sectors_per_cluster: (cluster_bytes / sector_bytes) as u8,
        cluster_bytes,
        total_sectors,
        total_clusters,
        mft_record_bytes,
        mft_lcn,
        mftmirr_lcn,
        mft_clusters,
    })
}

/// Dựng **volume header 512 byte** (boot sector + BPB).
///
/// Offset theo bảng chính thức (đặc tả libyal §"The volume header"), **đã đo
/// lại** với mẫu `mkntfs`.
pub fn build_volume_header(bc: &BoCuc, serial: u64, offset: u64) -> Vec<u8> {
    let mut v = vec![0u8; 512];
    // 0x00 jmp 0x52 + nop (theo mau: eb 52 90).
    v[0..3].copy_from_slice(&[0xEB, 0x52, 0x90]);
    // 0x03 OEM "NTFS    "
    v[3..11].copy_from_slice(NTFS_OEM);
    // 0x0B bytes/sector
    w16(&mut v, 11, bc.sector_bytes as u16);
    // 0x0D sectors/cluster
    v[13] = bc.sectors_per_cluster;
    w16(&mut v, 14, 0); // reserved
    v[16] = 0; // num FATs = 0
    w16(&mut v, 17, 0); // root entries = 0
    w16(&mut v, 19, 0); // total sect16
    v[21] = 0xF8; // media descriptor
    w16(&mut v, 22, 0); // sect/FAT = 0
    w16(&mut v, 24, 0); // sect/track
    w16(&mut v, 26, 0); // heads
    // 0x1C hidden sectors — số sector từ đầu đĩa đến đầu phân vùng này.
    // Windows dùng để tính địa chỉ tuyệt đối; để sai ⇒ driver báo MFT
    // record hỏng khi đọc $MFTMirr (vì tính sai offset).
    let hidden_sectors = (offset / bc.sector_bytes as u64) as u32;
    w32(&mut v, 28, hidden_sectors);
    w32(&mut v, 32, 0); // total sect32 = 0
    v[36] = 0x80; // drive number
    v[37] = 0x00; // flags
    v[38] = 0x80; // BPB version signature
    v[39] = 0x00; // reserved
    // 0x28 total sectors 64-bit
    w64(&mut v, 40, bc.total_sectors);
    // 0x30 MFT cluster
    w64(&mut v, 48, bc.mft_lcn);
    // 0x38 MFTMirr cluster
    w64(&mut v, 56, bc.mftmirr_lcn);
    // 0x40 MFT entry size — CO DAU: 1024 B => -10 => 0xF6.
    v[64] = (256i32 - bc.mft_record_bytes.trailing_zeros() as i32) as u8;
    // 0x41..0x44 reserved
    // 0x44 index entry size — mau: 1 => 4096 B (1 cum).
    v[68] = 1;
    // 0x45..0x48 reserved
    // 0x48 volume serial
    w64(&mut v, 72, serial);
    // 0x50 checksum = 0
    w32(&mut v, 80, 0);
    // 0x54 boot code — theo mau, bat dau bang ma lenh that.
    // Ta de 0 (khong can boot tu NTFS; GRUB2 nap rieng).
    v[510] = 0x55;
    v[511] = 0xAA;
    v
}

/// Áp **Update Sequence Array** cho một MFT entry.
///
/// ## Cơ chế (bất biến quan trọng nhất của NTFS)
///
/// Mỗi entry 1024 B chia thành `usa_count - 1` sector 512 B. **2 byte cuối** mỗi
/// sector bị **thay** bằng số thứ tự cập nhật; giá trị gốc lưu vào USA ở đầu
/// entry. Windows dùng để phát hiện ghi dở.
///
/// Bố cục (theo mẫu `mkntfs`, entry 1024 B):
/// ```text
/// usa_offset = 48   usa_count = 3   (2 sector + 1 tu dem)
/// [48..50] = so thu tu (ta dung 1)
/// [50..52] = gia tri goc cua sector 0 (2 byte cuoi sector 0)
/// [52..54] = gia tri goc cua sector 1
/// ```
///
/// ⚠️ Entry 1024 B dùng `usa_count = 3`, **không phải 2**: phần tử đầu là số thứ
/// tự, rồi `usa_count - 1` giá trị gốc.
pub fn ap_usa(entry: &mut [u8], usa_offset: usize, usa_count: u16, so_attempt_tu: u16) {
    let sector_count = (usa_count - 1) as usize;
    // Luu gia tri goc roi ghi so thu tu vao cuoi MOI sector.
    for i in 0..sector_count {
        let vi_tri_end = (i + 1) * 512 - 2;
        if vi_tri_end + 2 > entry.len() {
            break;
        }
        let goc = [entry[vi_tri_end], entry[vi_tri_end + 1]];
        entry[usa_offset + 2 + i * 2] = goc[0];
        entry[usa_offset + 2 + i * 2 + 1] = goc[1];
        entry[vi_tri_end] = so_attempt_tu as u8;
        entry[vi_tri_end + 1] = (so_attempt_tu >> 8) as u8;
    }
    // So thu tu o VI TRI DAU cua USA.
    entry[usa_offset] = so_attempt_tu as u8;
    entry[usa_offset + 1] = (so_attempt_tu >> 8) as u8;
}

/// Dựng **header 48 byte** của một MFT entry (trước khi thêm attribute).
///
/// Offset theo mẫu `mkntfs` đã đo:
/// ```text
/// 0x00 "FILE"            0x04 usa_offset = 48     0x06 usa_count
/// 0x08 lsn               0x10 sequence number     0x12 hard links
/// 0x14 attribute offset  0x16 flags               0x18 used size
/// 0x1C allocated size    0x20 base record         0x28 next attribute id
/// ```
pub fn build_mft_header(
    flags: u16,
    sequence: u16,
    record_index: u32,
    used_size: u32,
    alloc_size: u32,
    next_attr_id: u16,
) -> Vec<u8> {
    let mut h = vec![0u8; 48];
    h[0..4].copy_from_slice(MFT_SIGNATURE);
    w16(&mut h, 4, 48); // usa_offset
    w16(&mut h, 6, 3); // usa_count
    // 0x08 LSN (log sequence number): phai >0 de Windows coi record hop le.
    // Mau Windows: LSN khac 0 (vd 0x001055110c, 0x0010511097 cho rec 1/3).
    // Formatter khong co journal thuc nen dat LSN toi thieu = 1.
    w64(&mut h, 8, 1);
    w16(&mut h, 16, sequence);
    w16(&mut h, 18, 1); // hard links
    w16(&mut h, 20, 56); // attribute offset (48 header + 8 USA)
    w16(&mut h, 22, flags);
    w32(&mut h, 24, used_size);
    w32(&mut h, 28, alloc_size);
    // 0x20 base record = 0 (khong phai entry phu)
    w16(&mut h, 40, next_attr_id);
    // 0x2C (NTFS 3.1): so thu tu cua chinh record trong $MFT. Ban Windows
    // ghi dung chi so (record 3 => 3); de 0 cho moi record bi driver coi
    // la record hong. Truong 0x2A..0x2C truoc do la reserved.
    w32(&mut h, 44, record_index);
    h
}

// ───────────────────────── attribute ─────────────────────────
//
// Nguồn: dac ta libyal §"MFT attribute header" / "Resident" / "Non-resident" /
// "Data runs".

/// Header attribute — **16 byte** (đặc tả §"MFT attribute header").
///
/// ```text
/// 0x00 u32 type           0x04 u32 size (gom ca header)
/// 0x08 u8  non_resident   0x09 u8  name_size
/// 0x0A u16 name_offset    0x0C u16 data_flags
/// 0x0E u16 id
/// ```
pub const ATTR_HEADER_BYTES: usize = 16;

/// **Attribute resident** (`non_resident = 0`) — dữ liệu nằm ngay trong entry.
///
/// Đặc tả: thêm **8 byte** sau header:
/// ```text
/// 0x00 u32 data_size    0x04 u16 data_offset    0x06 u8 indexed    0x07 u8 pad
/// ```
pub fn build_attr_resident(
    loai: u32,
    du_lieu: &[u8],
    id: u16,
    name_utf16: Option<&[u16]>,
) -> Vec<u8> {
    build_attr_resident_flags(loai, du_lieu, id, name_utf16, 0)
}

/// `dung_attr_resident_flags` — attribute **resident** có tên.
///
/// ## Bố cục ĐÓNG ĐƯỢC ĐO (`tests/raw-attr.py`, entry 10 attr[3])
///
/// ```text
/// CHUAN: 80 00 00 00 48 00 00 00 | 00 05 18 00 | 00 00 02 00
///        type=0x80   size=0x48    | res=0  namelen=5 | name_off=0x18 | flags=0 | id=2
///        -> 20 00 00 00 | 28 00 00 00 | 24 00 49 00 6e 00 66 00 6f 00
///           data_size=0x20  data_off=0x28   "$Info"
/// ```
///
/// ⇒ **tên nằm SAU** 8 byte header resident, **không phải trước**.
/// `name_offset` = 24 (16 header + 8 resident header), `data_offset` = 24 + ten_len*2.
///
/// Ban đầu tôi đặt tên **trước** header resident ⇒ `ntfsfix`:
/// `Corrupt resident attribute 0x80 in MFT record 10`.
pub fn build_attr_resident_flags(
    loai: u32,
    du_lieu: &[u8],
    id: u16,
    name_utf16: Option<&[u16]>,
    data_flags: u16,
) -> Vec<u8> {
    build_attr_resident_flags_idx(loai, du_lieu, id, name_utf16, data_flags, 0)
}

/// Như [`build_attr_resident_flags`] nhưng **ghim cờ `indexed`**
/// (byte `+6` của header resident).
///
/// ⚠️ Đo trên mẫu Windows: mọi `$FILE_NAME` của file hệ thống có
/// `indexed = 1` (file nằm trong index thư mục). Ghi `0` ⇒ Windows báo
/// file record hỏng khi duyệt thư mục gốc.
pub fn build_attr_resident_flags_idx(
    loai: u32,
    du_lieu: &[u8],
    id: u16,
    name_utf16: Option<&[u16]>,
    data_flags: u16,
    indexed: u8,
) -> Vec<u8> {
    let name_len = name_utf16.map(|n| n.len()).unwrap_or(0);
    // 16 header + 8 resident header + ten + du lieu.
    let name_off = 16 + 8;
    // Windows yêu cầu data_offset của attribute resident **căn 8 byte**
    // (đo trên `ref.vhd`: mọi attribute resident có tên — $Info, $SDH, $SII,
    // $I30 — đều có data_offset = 32/40/48, không lệch). Không căn ⇒
    // `$UpCase:$Info` doff=34 ⇒ Windows báo record 10 hỏng.
    let raw_off = name_off + name_len * 2;
    let data_off = (raw_off + 7) / 8 * 8;
    let total = data_off + du_lieu.len();
    let total_need = (total + 7) / 8 * 8;

    let mut a = vec![0u8; total_need];
    w32(&mut a, 0x00, loai);
    w32(&mut a, 0x04, total_need as u32);
    a[0x08] = 0; // resident
    a[0x09] = name_len as u8;
    // ⚠️ `name_offset` luon = 24 (sau header resident), ke ca khi khong co ten.
    w16(&mut a, 0x0A, name_off as u16);
    w16(&mut a, 0x0C, data_flags);
    w16(&mut a, 0x0E, id);
    // Resident header @16.
    w32(&mut a, 16, du_lieu.len() as u32);
    w16(&mut a, 16 + 4, data_off as u16);
    a[16 + 6] = indexed; // indexed ($FILE_NAME cua file he thong = 1)
                   // Ten @24, du lieu @24+ten.
    if let Some(n) = name_utf16 {
        for (k, c) in n.iter().enumerate() {
            w16(&mut a, name_off + k * 2, *c);
        }
    }
    a[data_off..total].copy_from_slice(du_lieu);
    a
}

/// **Attribute non-resident** (`non_resident = 1`) — dữ liệu nằm ở cluster khác.
///
/// Đặc tả §"Non-resident MFT attribute": thêm **48 byte** sau header:
/// ```text
/// 0x00 u64 first_vcn   0x08 u64 last_vcn   0x10 u16 runs_offset
/// 0x12 u16 compression 0x14 u32 pad
/// 0x18 u64 allocated   0x20 u64 data_size  0x28 u64 valid_size
/// ```
/// `runs_offset` tính **từ đầu attribute** (không phải từ đầu khối 48 byte).
pub fn build_attr_nonresident(
    loai: u32,
    runs: &[u8],
    allocated: u64,
    data_size: u64,
    id: u16,
) -> Vec<u8> {
    build_attr_nonresident_name(loai, runs, allocated, data_size, id, None, data_size)
}

/// Như [`dung_attr_nonresident`] nhưng **có tên** và **valid_size riêng**.
///
/// Bố cục khi có tên (đo được `tests/trich-bad-secure.py`, `$BadClus:$Bad` và
/// `$Secure:$SDS`):
/// ```text
/// 0x00..0x10  header attribute (name_offset = 0x40)
/// 0x10..0x40  khối non-resident 48 B
/// 0x40..0x40+n*2   tên UTF-16
/// sau tên     runlist
/// ```
/// `runs_offset` vì vậy = `0x40 + n*2` (không phải luôn `0x40`).
pub fn build_attr_nonresident_name(
    loai: u32,
    runs: &[u8],
    allocated: u64,
    data_size: u64,
    id: u16,
    name: Option<&[u16]>,
    valid_size: u64,
) -> Vec<u8> {
    let name_len = name.map(|t| t.len()).unwrap_or(0);
    let runs_off = 16 + 48 + name_len * 2;
    let total_need = (runs_off + runs.len() + 7) / 8 * 8;
    let mut a = vec![0u8; total_need];
    w32(&mut a, 0x00, loai);
    w32(&mut a, 0x04, total_need as u32);
    a[0x08] = 1; // non-resident
    a[0x09] = name_len as u8;
    // ⚠️ `name_offset` phai = **vi tri khoi non-resident header** = 16 + 48 = 64
    // (`0x40`). Do duoc (`tests/raw-attr.py`, entry 10 attr[2]):
    //   TA = 00  |  CHUAN = 0x40
    // Sai ⇒ `ntfsfix` bao `Corrupt resident attribute 0x80`.
    w16(&mut a, 0x0A, 0x40); // name offset
    w16(&mut a, 0x0C, 0); // data flags
    w16(&mut a, 0x0E, id);

    // ⚠️ Khối non-resident 48 byte nằm **SAU** header 16 byte ⇒ moi truong phai
    // cong 16. Ban dau toi ghi offset tuyet doi (0x10, 0x18...) ⇒ ghi de vao
    // header va tran ra ngoai (panic `range end index 72 out of range for slice
    // of length 68`).
    //
    // Bang dac ta (offset TRONG khoi 48 byte):
    //   0x00 first_vcn   0x08 last_vcn   0x10 runs_offset
    //   0x12 compression 0x18 allocated  0x20 data_size  0x28 valid_size
    const K: usize = 16;
    w64(&mut a, K + 0x00, 0); // first VCN
    w64(&mut a, K + 0x08, 0); // last VCN (dat sau qua `dat_last_vcn`)
    w16(&mut a, K + 0x10, runs_off as u16);
    w16(&mut a, K + 0x12, 0); // compression unit size
    w64(&mut a, K + 0x18, allocated);
    w64(&mut a, K + 0x20, data_size);
    w64(&mut a, K + 0x28, valid_size);
    if let Some(n) = name {
        for (k, c) in n.iter().enumerate() {
            w16(&mut a, 0x40 + k * 2, *c);
        }
    }
    a[runs_off..runs_off + runs.len()].copy_from_slice(runs);
    a
}

/// Đặt `last_vcn` cho attribute non-resident.
///
/// ⚠️ Offset **`16 + 0x08`** = 24, không phải 0x18 tuyệt đối.
pub fn set_last_vcn(a: &mut [u8], last_vcn: u64) {
    w64(a, 16 + 0x08, last_vcn);
}

/// Mã hoá **một runlist element**: `(số cụm, cluster bắt đầu)`.
///
/// Đặc tả §"Data runs": byte đầu chia 2 nibble — **nibble thấp** = số byte của
/// *độ dài*, **nibble cao** = số byte của *offset*. Độ dài là số **không dấu**;
/// offset là số **có dấu** và **tương đối** so với offset trước.
///
/// ⚠️ **Sparse run ≠ run tại LCN 0** (lỗi gốc khiến NTFS không mount được):
/// * `cluster_bat_start = None` ⇒ **sparse hole**: nibble cao = 0, **không có**
///   trường offset, vùng đọc ra toàn 0. Dùng cho `$BadClus:$Bad`.
/// * `Some(0)` ⇒ run thật tại **LCN 0**: offset delta = 0 vẫn phải mã hoá
///   **1 byte** (`0x00`). Trước đây `delta == 0` bị mã hoá thành sparse ⇒
///   `$Boot` (2 cụm tại LCN 0) đọc ra toàn 0.
///
/// Trả `(bytes, offset_moi)` — caller truyền `offset_truoc` và nhận offset mới.
/// Sparse **không** đổi offset trước (run tiếp theo vẫn tương đối so với LCN
/// thật gần nhất).
pub fn ma_hoa_run(
    so_cluster: u64,
    cluster_bat_start: Option<u64>,
    cluster_before: i64,
) -> (Vec<u8>, i64) {
    let len_bytes = so_byte_small_nhat(so_cluster);
    let (off_bytes, delta) = match cluster_bat_start {
        None => (0usize, 0i64),
        Some(lcn) => {
            let d = lcn as i64 - cluster_before;
            (so_byte_co_start(d), d)
        }
    };
    let mut v = Vec::with_capacity(1 + len_bytes + off_bytes);
    v.push(((off_bytes as u8) << 4) | (len_bytes as u8));
    for k in 0..len_bytes {
        v.push((so_cluster >> (8 * k)) as u8);
    }
    for k in 0..off_bytes {
        v.push((delta >> (8 * k)) as u8);
    }
    let moi = match cluster_bat_start {
        None => cluster_before,
        Some(lcn) => lcn as i64,
    };
    (v, moi)
}

/// Số byte nhỏ nhất để chứa `v` **không dấu** (0 ⇒ 0 byte theo NTFS).
fn so_byte_small_nhat(v: u64) -> usize {
    if v == 0 {
        return 0;
    }
    let mut n = 0;
    let mut x = v;
    while x > 0 {
        n += 1;
        x >>= 8;
    }
    n
}

/// Số byte nhỏ nhất để chứa `v` **có dấu** (dùng bit dấu).
fn so_byte_co_start(v: i64) -> usize {
    for n in 1..=8usize {
        let bits = n * 8;
        let min = -(1i64 << (bits - 1));
        let max = (1i64 << (bits - 1)) - 1;
        if v >= min && v <= max {
            return n;
        }
    }
    8
}

/// Kết thúc runlist: một byte `0`.
pub const RUNLIST_END: u8 = 0;

// ───────────────────── nội dung attribute cụ thể ─────────────────────

/// `$STANDARD_INFORMATION` — **72 byte** (bản NTFS 3.0).
///
/// Đặc tả §"The standard information attribute":
/// ```text
/// 0x00 FILETIME created   0x08 FILETIME modified
/// 0x10 FILETIME mft_chg   0x18 FILETIME accessed
/// 0x20 u32 file_attributes
/// 0x24 u32 max_versions   0x28 u32 version   0x2C u32 class_id
/// 0x30 u32 owner_id       0x34 u32 security_id   (NTFS 3.0)
/// 0x38 u64 quota_charged  0x40 u64 usn          (NTFS 3.0)
/// ```
///
/// `file_attributes`: `0x20` = `FILE_ATTRIBUTE_ARCHIVE` cho file thường;
/// `0x10000000` = `FILE_ATTRIBUTE_DIRECTORY` cho thư mục.
pub fn si_data(filetime: u64, attrs: u32, security_id: u32) -> Vec<u8> {
    let mut d = vec![0u8; 72];
    for o in [0x00, 0x08, 0x10, 0x18] {
        w64(&mut d, o, filetime);
    }
    w32(&mut d, 0x20, attrs);
    w32(&mut d, 0x34, security_id);
    d
}

/// `$STANDARD_INFORMATION` **48 byte** (NTFS 1.2 layout, không có `security_id`).
///
/// Windows dùng dạng này cho file có **`$SECURITY_DESCRIPTOR` resident (0x50)**
/// — record 7 (`$Boot`) và stub 12..15 trên mẫu `ref.vhd` (`SI_dsize=48`,
/// `sec_id=None`). Ghi SI 72 có `security_id` **cùng** SD resident ⇒ chkdsk báo
/// `Security descriptor for file 7/C/D/E/F is missing or invalid`.
pub fn si_data_legacy(filetime: u64, attrs: u32) -> Vec<u8> {
    let mut d = si_data(filetime, attrs, 0);
    d.truncate(48);
    d
}

/// `$FILE_NAME` — độ dài thay đổi.
///
/// Đặc tả §"The file name attribute":
/// ```text
/// 0x00 u64 parent_reference   0x08..0x28 bon FILETIME
/// 0x28 u64 allocated_size     0x30 u64 file_size
/// 0x38 u32 file_attributes    0x3C u32 extended_data
/// 0x40 u8  name_size          0x41 u8 namespace   0x42 ten UTF-16LE
/// ```
///
/// `namespace`: `1` = `POSIX`, **`3` = `WIN32_AND_DOS`** (giá trị `mkntfs` và
/// Windows dùng cho tên thường).
///
/// ⚠️ `parent_reference` = **`entry_index | (sequence << 48)`** — KHÔNG phải
/// chỉ số entry trần. Sai phần sequence ⇒ Windows không thấy file trong thư mục
/// cha.
pub fn fn_data(
    parent_ref: u64,
    filetime: u64,
    alloc_size: u64,
    file_size: u64,
    attrs: u32,
    name: &str,
) -> Vec<u8> {
    let name_u16: Vec<u16> = name.encode_utf16().collect();
    let mut d = vec![0u8; 66 + name_u16.len() * 2];
    w64(&mut d, 0x00, parent_ref);
    for o in [0x08, 0x10, 0x18, 0x20] {
        w64(&mut d, o, filetime);
    }
    w64(&mut d, 0x28, alloc_size);
    w64(&mut d, 0x30, file_size);
    w32(&mut d, 0x38, attrs);
    d[0x40] = name_u16.len() as u8;
    d[0x41] = 3; // WIN32_AND_DOS
    for (k, c) in name_u16.iter().enumerate() {
        w16(&mut d, 0x42 + k * 2, *c);
    }
    d
}

/// Ghép **tham chiếu file**: `entry_index | (sequence << 48)`.
pub fn tham_chieu_file(entry: u64, sequence: u16) -> u64 {
    (entry & 0x0000_FFFF_FFFF_FFFF) | ((sequence as u64) << 48)
}

/// `$VOLUME_INFORMATION` — **12 byte**.
///
/// ```text
/// 0x00 u64 reserved   0x08 u8 major_version   0x09 u8 minor_version
/// 0x0A u16 flags
/// ```
///
/// NTFS 3.1 = major 3, minor 1. `flags` bit 0 = dirty.
pub fn volume_information_data() -> Vec<u8> {
    let mut d = vec![0u8; 12];
    d[0x08] = 3; // major
    d[0x09] = 1; // minor
    w16(&mut d, 0x0A, 0); // flags: sach
    d
}

/// Dựng **`$AttrDef` entry** — caller truyền 2560 byte chuẩn.
///
/// Không tự sinh bảng: nội dung là **định nghĩa do Microsoft công bố**, phải
/// dùng đúng bảng chuẩn (`data/ntfs-attrdef.bin`, trích từ `mkntfs`).
pub const BANG_ATTRDEF: &[u8] = include_bytes!("../data/ntfs-attrdef.bin");

/// `$Secure:$SDS` — bảng security descriptor mặc định của volume.
///
/// NT-3G **bắt buộc** `$Secure` phải mở được ngay khi mount (`libntfs-3g/security.c:4499`
/// — báo lỗi cứng với NTFS ≥ 3.0), và để mở nó phải tìm được file theo **tên
/// trong index thư mục gốc**. Nội dung `$SDS` là do NTFS quy định; dùng đúng
/// dữ liệu chuẩn trích từ `mkntfs` (`tests/trich-ntfs-cau-truc.py`).
pub const BANG_SDS: &[u8] = include_bytes!("../data/ntfs-sds.bin");

/// `SECURITY_DESCRIPTOR` mặc định cho `$Volume` (100 byte, rev 1, self-relative).
pub const VOLUME_SD: &[u8] = include_bytes!("../data/ntfs-volume-sd.bin");

/// `SECURITY_DESCRIPTOR` của thư mục gốc (record 5) — 228 byte, trích từ
/// `ref.vhd` (ACL: Administrators/SYSTEM Full, Authenticated Users Modify,
/// Users Read&Execute). Dùng `sec_id=256` của SDS ⇒ ACL chỉ đọc, user không
/// tạo được file dù volume Healthy.
pub const ROOT_SD: &[u8] = include_bytes!("../data/ntfs-root-sd.bin");

/// Bảng ký tự hoa chuẩn — **131072 byte** (128 KiB).
pub const BANG_UPCASE: &[u8] = include_bytes!("../data/ntfs-upcase.bin");

/// `$Boot` chuẩn — **8192 byte** (16 sector × 512): volume header + mã boot +
/// bản sao.
pub const BOOT_STUB: &[u8] = include_bytes!("../data/ntfs-boot.bin");

// ───────────────────── ráp một MFT entry ─────────────────────

/// Một attribute để đưa vào MFT entry.
pub enum Attr<'a> {
    /// Attribute **resident**: dữ liệu nằm ngay trong entry.
    Res {
        loai: u32,
        du_lieu: Vec<u8>,
        id: u16,
        name: Option<&'a str>,
    },
    /// Như [`Attr::Res`] nhưng **ghim `data_flags`**.
    ///
    /// ⚠️ Đo được: `$UpCase` (entry 10) có `data_flags = 0x01` (sparse) chứ
    /// **không phải 0**; thiếu ⇒ `ntfsfix` báo `Corrupt resident attribute 0x80
    /// in MFT record 10`.
    ResFlags {
        loai: u32,
        du_lieu: Vec<u8>,
        id: u16,
        name: Option<&'a str>,
        data_flags: u16,
    },
    /// Attribute **resident** với cờ `indexed = 1` — dùng cho `$FILE_NAME`
    /// của file hệ thống (đo trên mẫu Windows/format chuẩn: luôn `indexed=1`).
    ResIdx {
        loai: u32,
        du_lieu: Vec<u8>,
        id: u16,
        name: Option<&'a str>,
    },
    /// Attribute **non-resident**: dữ liệu ở cluster khác, mô tả bằng runlist.
    NonRes {
        loai: u32,
        /// `(số cụm, cluster bắt đầu)` — theo thứ tự. `None` = **sparse hole**
        /// (không có trường offset); `Some(lcn)` = run thật tại LCN đó
        /// (kể cả `Some(0)` — xem [`ma_hoa_run`]).
        runs: Vec<(u64, Option<u64>)>,
        data_size: u64,
        /// `initialized_size` riêng khi khác `data_size` (`$BadClus:$Bad`
        /// chuẩn: `data = dung lượng volume`, `init = 0`). `None` ⇒ bằng
        /// `data_size`.
        valid_size: Option<u64>,
        id: u16,
        name: Option<&'a str>,
    },
}

/// Ráp một **MFT entry 1024 byte** từ danh sách attribute.
///
/// ## Vì sao phải có hàm này
///
/// Một MFT entry gồm: header 48 B + USA 8 B + các attribute + `END`. Việc ráp
/// phải đồng thời:
///
/// 1. Tính `used_size` = offset kết thúc (sau `END`).
/// 2. **Áp USA** sau khi đã có nội dung (vì USA ghi vào 2 byte cuối mỗi sector
///    512 B, có thể **đè lên attribute** ⇒ phải làm cuối cùng).
/// 3. Ghi `next_attr_id` = id lớn nhất + 1.
///
/// Trả `None` nếu tổng vượt `record_bytes` (entry đầy) — **từ chối** thay vì
/// cắt cụt.
pub fn rap_mft_entry(
    record_bytes: u32,
    flags: u16,
    sequence: u16,
    record_index: u32,
    attrs: &[Attr<'_>],
) -> Option<Vec<u8>> {
    rap_mft_entry_id(record_bytes, flags, sequence, record_index, attrs, None)
}

/// Như [`rap_mft_entry`] nhưng **ghim `next_attr_id`**.
///
/// ⚠️ NTFS **không** dùng `max(id) + 1`: id attribute tăng **theo lịch sử**
/// (kể cả attribute đã xoá), nên `next_attr_id` có thể **lớn hơn** mọi id hiện
/// có. Đo được (`tests/so-mft.py`): `$UpCase` (entry 10) của mẫu chuẩn có
/// `next_attr_id = 10` dù id lớn nhất chỉ là 3.
///
/// Không ghim được ⇒ `ntfsfix` báo `Corrupt resident attribute 0x80` vì id
/// trùng/không theo thứ tự.
pub fn rap_mft_entry_id(
    record_bytes: u32,
    flags: u16,
    sequence: u16,
    record_index: u32,
    attrs: &[Attr<'_>],
    next_attr_id: Option<u16>,
) -> Option<Vec<u8>> {
    rap_mft_entry_full(
        record_bytes,
        flags,
        sequence,
        record_index,
        attrs,
        next_attr_id,
        4096,
    )
}

/// Như [`rap_mft_entry_id`] nhưng **nêu rõ kích thước cluster** (để tính
/// `allocated_size` của attribute non-resident đúng).
pub fn rap_mft_entry_full(
    record_bytes: u32,
    flags: u16,
    sequence: u16,
    record_index: u32,
    attrs: &[Attr<'_>],
    next_attr_id: Option<u16>,
    cluster_bytes: u64,
) -> Option<Vec<u8>> {
    let mut e = vec![0u8; record_bytes as usize];
    // Header + USA chiem 56 byte dau (48 header + 8 USA cho entry 1024).
    let mut o = 56usize;
    let mut id_large_nhat: u16 = 0;

    for a in attrs {
        let bytes = match a {
            Attr::Res {
                loai,
                du_lieu,
                id,
                name,
            } => {
                id_large_nhat = id_large_nhat.max(*id);
                let n: Option<Vec<u16>> = name.map(|t| t.encode_utf16().collect());
                build_attr_resident(*loai, du_lieu, *id, n.as_deref())
            }
            Attr::ResFlags {
                loai,
                du_lieu,
                id,
                name,
                data_flags,
            } => {
                id_large_nhat = id_large_nhat.max(*id);
                let n: Option<Vec<u16>> = name.map(|t| t.encode_utf16().collect());
                build_attr_resident_flags(*loai, du_lieu, *id, n.as_deref(), *data_flags)
            }
            Attr::ResIdx {
                loai,
                du_lieu,
                id,
                name,
            } => {
                id_large_nhat = id_large_nhat.max(*id);
                let n: Option<Vec<u16>> = name.map(|t| t.encode_utf16().collect());
                build_attr_resident_flags_idx(*loai, du_lieu, *id, n.as_deref(), 0, 1)
            }
            Attr::NonRes {
                loai,
                runs,
                data_size,
                valid_size,
                id,
                name,
            } => {
                id_large_nhat = id_large_nhat.max(*id);
                let n: Option<Vec<u16>> = name.map(|t| t.encode_utf16().collect());
                let mut rl = Vec::new();
                let mut before: i64 = 0;
                for (so, bat) in runs {
                    let (b, moi) = ma_hoa_run(*so, *bat, before);
                    rl.extend_from_slice(&b);
                    before = moi;
                }
                rl.push(RUNLIST_END);
                // ⚠️ `allocated` phai theo CLUSTER BYTE cua volume, khong duoc
                // hardcode 4096. Ban dau toi viet `so * 4096` ⇒ chi dung khi
                // cluster = 4096; o cluster khac thi `allocated` sai.
                // (Sparse run van tinh vao allocated theo dung luong no phu —
                //  mau chuan $BadClus: allocated = data = dung luong volume.)
                let alloc: u64 = runs.iter().map(|(so, _)| so).sum::<u64>() * cluster_bytes;
                let mut at = build_attr_nonresident_name(
                    *loai,
                    &rl,
                    alloc,
                    *data_size,
                    *id,
                    n.as_deref(),
                    valid_size.unwrap_or(*data_size),
                );
                let last = runs.iter().map(|(so, _)| so).sum::<u64>();
                let last_vcn = if last == 0 { 0 } else { last - 1 };
                set_last_vcn(&mut at, last_vcn);
                at
            }
        };
        if o + bytes.len() + 8 > record_bytes as usize {
            return None;
        }
        e[o..o + bytes.len()].copy_from_slice(&bytes);
        o += bytes.len();
    }

    // `END` marker.
    w32(&mut e, o, attr::END);
    o += 4;
    // `used_size` gom ca END va duoc lam tron len 8 (NTFS can).
    let used = ((o + 7) / 8) * 8;

    let next_id = next_attr_id.unwrap_or(id_large_nhat + 1);
    let h = build_mft_header(
        flags,
        sequence,
        record_index,
        used as u32,
        record_bytes,
        next_id,
    );
    e[..48].copy_from_slice(&h);
    // USA: 2 byte cuoi MOI sector 512 phai la so thu tu.
    ap_usa(&mut e, 48, 3, sequence);
    Some(e)
}

/// **Định dạng** phân vùng thành NTFS tại `offset` (byte).
///
/// Ghi: volume header + 12 MFT entry + dữ liệu của chúng (`$AttrDef`, `$UpCase`,
/// `$Boot`, `$Bitmap`, `$MFTMirr`).
///
/// ## Bố cục cụm (theo mẫu `mkntfs`, đo được)
///
/// ```text
/// LCN 0     $Boot (8192 B = 2 cum)
/// LCN 2..3  (de trong, mkntfs cung vay)
/// LCN 4..   $MFT
/// LCN giua  $MFTMirr
/// ```
///
/// `$AttrDef`, `$UpCase`, `$Bitmap` nằm **rải** trong vùng dữ liệu; ta cấp từ
/// LCN kế sau `$MFT`.
pub fn format<D: Write + Seek>(
    f: &mut D,
    offset: u64,
    bytes: u64,
    label: &str,
    serial: u64,
    filetime: u64,
) -> Result<BoCuc, NtfsError> {
    let bc = compute_layout(bytes)?;
    let cs = bc.cluster_bytes as u64;
    let rec = bc.mft_record_bytes as usize;

    let write = |f: &mut D, vi: u64, d: &[u8]| -> Result<(), NtfsError> {
        f.seek(SeekFrom::Start(offset + vi))
            .map_err(|e| NtfsError::Io(e.to_string()))?;
        f.write_all(d).map_err(|e| NtfsError::Io(e.to_string()))
    };

    // ---------- 0. Xoa vung metadata (tranh rac tu lan ghi truoc) ----------
    // NTFS doc MFT entry theo LCN co dinh; rac cu o do lam `ntfsinfo` bao loi.
    {
        let not = vec![0u8; cs as usize];
        // $Boot (2 cum) + $MFT + $MFTMirr + vung du lieu dau (cho AttrDef/UpCase/Bitmap).
        for lcn in 0..(bc.mft_lcn + bc.mft_clusters + 1024).min(bc.total_clusters) {
            write(f, lcn * cs, &not)?;
        }
        for lcn in bc.mftmirr_lcn..(bc.mftmirr_lcn + (MFTMIRR_ENTRIES as u64 * rec as u64).div_ceil(cs)).min(bc.total_clusters) {
            write(f, lcn * cs, &not)?;
        }
    }

    // ---------- 1. Volume header ----------
    let vh = build_volume_header(&bc, serial, offset);
    write(f, 0, &vh)?;

    // ---------- 2. Cap phat vung du lieu cho cac file metadata ----------
    // Bat dau ngay sau $MFT.
    let mut lcn_next = bc.mft_lcn + bc.mft_clusters;
    // Tra ve **(lcn_bat_dau, so_cum)**: ban dau ham chi tra LCN, va code dung
    // gia tri do nhu the la **so byte** ⇒ `$LogFile` duoc ghi `lcn*cs` byte
    // thay vi `512*cs` byte (do duoc: chi 44/512 cum = 180224 byte, phan con
    // lai la `00` ⇒ ntfs-3g bao "not empty").
    let mut alloc = |so_cluster: u64| -> (u64, u64) {
        let r = lcn_next;
        lcn_next += so_cluster;
        (r, so_cluster)
    };
    let (c_attrdef, n_attrdef) = alloc(BANG_ATTRDEF.len().div_ceil(cs as usize) as u64);
    let (c_upcase, n_upcase) = alloc(BANG_UPCASE.len().div_ceil(cs as usize) as u64);
    // $Bitmap (volume): data_size = so byte can cho total_clusters bit,
    // lam tron len boi 8 (mau Windows: 32495 cum => 4064 byte).
    let bitmap_data_size = ((bc.total_clusters.div_ceil(8)) + 7) / 8 * 8;
    let (c_bitmap, n_bitmap) =
        alloc(bitmap_data_size.div_ceil(cs).max(1));
    let (c_root_idx, n_root_idx) = alloc(1); // INDEX_ALLOCATION cua thu muc goc
    let (c_logfile, n_logfile) = alloc(512); // 2 MB
    let (c_sds, n_sds) = alloc(BANG_SDS.len().div_ceil(cs as usize) as u64);
    // $MFT:$BITMAP o LCN 2 (giua $Boot 0..2 va $MFT LCN 4 — mẫu mkntfs/REF);
    // cluster 3 de trong. Khong cap phat qua `alloc` de giu dung vi tri nay.
    let c_mftbmp = 2u64;
    let _ = (n_attrdef, n_upcase, n_root_idx);

    // Metadata đã cấp phát xong; kiểm tra không chồng MFTMirr.
    // MFTMirr ở LCN 2 (1 cluster), metadata bắt đầu từ bc.mft_lcn + bc.mft_clusters.
    // Vì MFT ở LCN 4 trở đi nên metadata không bao giờ chạm LCN 2 — không cần kiểm tra.

    // ---------- 3. Ghi du lieu cac file metadata ----------
    write(f, c_attrdef * cs, BANG_ATTRDEF)?;
    write(f, c_upcase * cs, BANG_UPCASE)?;
    write(f, c_sds * cs, BANG_SDS)?;
    // $Boot: 8192 B (boot stub chuan).
    write(f, 0, BOOT_STUB)?;
    // Ghi lai volume header SAU boot stub (BOOT_STUB chua header cua mkntfs voi
    // serial khac; ta ghi de bang header cua ta).
    write(f, 0, &vh)?;

    // $Bitmap: chi danh dau cluster **thuc su duoc cap** — boot (0..2),
    // $MFT:$BITMAP (2), $MFT..metadata (mft_lcn..lcn_next) va $MFTMirr.
    // Khoang 3 (giua $MFT:$BITMAP va $MFT) KHONG thuoc file nao ⇒ de 0;
    // neu danh dau thua chkdsk bao "The Volume Bitmap is incorrect".
    let mut bmp = vec![0u8; (n_bitmap * cs) as usize];
    let mut mark = |lcn: u64| {
        let byte = (lcn / 8) as usize;
        if byte < bmp.len() {
            bmp[byte] |= 1 << (lcn % 8);
        }
    };
    for lcn in 0..2 {
        mark(lcn);
    }
    mark(c_mftbmp);
    for lcn in bc.mft_lcn..lcn_next {
        mark(lcn);
    }
    mark(bc.mftmirr_lcn);
    // Bit dem cuoi cung (tu total_clusters den het byte) phai = 1: mkntfs va
    // Windows (ref.vhd) deu set, thieu chung ⇒ chkdsk bao "The Volume Bitmap
    // is incorrect" va /f sua dung cac bit nay.
    for bit in bc.total_clusters..(n_bitmap * cs * 8) {
        let byte = (bit / 8) as usize;
        if byte < bmp.len() {
            bmp[byte] |= 1 << (bit % 8);
        }
    }
    write(f, c_bitmap * cs, &bmp)?;

    // $MFT:$BITMAP — bit cua tung record dang dung: 0..15 (co ten + stub) va
    // 24..26 ($Quota/$ObjId/$Reparse). Slot 16..23 tontai nhung chua dung ⇒
    // bit = 0 (mẫu mkntfs: `ff ff 00 07 00 00 00 00`).
    let mut mftbmp = vec![0u8; cs as usize];
    for r in 0..SO_MFT_ENTRY {
        mftbmp[(r / 8) as usize] |= 1 << (r % 8);
    }
    for r in 24..SO_MFT_RECORDS {
        mftbmp[(r / 8) as usize] |= 1 << (r % 8);
    }
    write(f, c_mftbmp * cs, &mftbmp)?;

    // $LogFile: KHONG de rong. Xem [`dung_logfile`] — phai la empty record
    // (`FF FF FF FF`), khong phai `00`.
    write(f, c_logfile * cs, &build_logfile(n_logfile * cs))?;

    // ---------- 4. Rap 12 MFT entry ----------
    // Thu tu va attribute theo mau `mkntfs` (xem `tests/dump-mft.py`).
    // File he thong NTFS: HIDDEN|SYSTEM (0x06) — đo trên mẫu Windows cho
    // moi record 0..11 (SI va FN giong nhau). Ghi 0x20 (archive) hoac 0
    // lam Windows bao file record hong.
    let a_sys = 0x0006u32;
    // Thu muc he thong: DIRECTORY|HIDDEN|SYSTEM (root "." va $Extend).
    let a_sys_dir = 0x1000_0006u32;
    // $Secure: view-index flags trong ca SI/FN (0x20000000) | HIDDEN|SYSTEM.
    let a_secure = 0x2000_0006u32;
    // security_id trong $SDS chuan: 0x100 = SD mac dinh cua volume,
    // 0x101 = SD cua $Volume/$Secure (hai descriptor trong BANG_SDS).
    let sec_vol = 256u32;
    let sec_self = 257u32;
    let p_root = tham_chieu_file(5, 5); // thu muc goc = entry 5

    let name_up16 = |s: &str| -> u64 { s.encode_utf16().count() as u64 };

    let mut entries: Vec<Vec<u8>> = Vec::new();

    // (0) $MFT — DATA + BITMAP non-resident (BITMAP o LCN 2)
    let mft_data_size = SO_MFT_RECORDS * rec as u64;
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            1,
            0,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_vol),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(
                        p_root,
                        filetime,
                        bc.mft_clusters * cs,
                        mft_data_size,
                        a_sys,
                        "$MFT",
                    ),
                    id: 2,
                    name: None,
                },
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(bc.mft_clusters, Some(bc.mft_lcn))],
                    data_size: mft_data_size,
                    valid_size: None,
                    id: 1,
                    name: None,
                },
                Attr::NonRes {
                    loai: attr::BITMAP,
                    runs: vec![(1, Some(c_mftbmp))],
                    data_size: ((SO_MFT_ENTRY + 7) / 8).max(8),
                    valid_size: None,
                    id: 3,
                    name: None,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 0 ($MFT) is full".into()))?,
    );

    // (1) $MFTMirr — chi 4 record dau = MFTMIRR_ENTRIES * 1024 = 4096 B (1 cum)
    let mirr_bytes = MFTMIRR_ENTRIES * rec as u64;
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            1,
            1,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_vol),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_root, filetime, mirr_bytes, mirr_bytes, a_sys, "$MFTMirr"),
                    id: 2,
                    name: None,
                },
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(mirr_bytes.div_ceil(cs), Some(bc.mftmirr_lcn))],
                    data_size: mirr_bytes,
                    valid_size: None,
                    id: 1,
                    name: None,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 1 ($MFTMirr) is full".into()))?,
    );

    // (2) $LogFile
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            2,
            2,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_vol),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_root, filetime, 512 * cs, 512 * cs, a_sys, "$LogFile"),
                    id: 2,
                    name: None,
                },
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(512, Some(c_logfile))],
                    data_size: 512 * cs,
                    valid_size: None,
                    id: 1,
                    name: None,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 2 ($LogFile) is full".into()))?,
    );

    // (3) $Volume — VOLUME_NAME + VOLUME_INFORMATION (SD nam o $Boot theo
    // mau Windows; record 3 khong co 0x50).
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            3,
            3,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_self),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_root, filetime, 0, 0, a_sys, "$Volume"),
                    id: 1,
                    name: None,
                },
                Attr::Res {
                    loai: attr::VOLUME_NAME,
                    du_lieu: label.encode_utf16().flat_map(|c| c.to_le_bytes()).collect(),
                    id: 4,
                    name: None,
                },
                Attr::Res {
                    loai: attr::VOLUME_INFORMATION,
                    du_lieu: volume_information_data(),
                    id: 5,
                    name: None,
                },
                Attr::Res {
                    loai: attr::DATA,
                    du_lieu: Vec::new(),
                    id: 3,
                    name: None,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 3 ($Volume) is full".into()))?,
    );

    // (4) $AttrDef
    let attrdef_bytes = BANG_ATTRDEF.len() as u64;
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            4,
            4,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_vol),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(
                        p_root,
                        filetime,
                        n_attrdef * cs,
                        attrdef_bytes,
                        a_sys,
                        "$AttrDef",
                    ),
                    id: 2,
                    name: None,
                },
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(n_attrdef, Some(c_attrdef))],
                    data_size: attrdef_bytes,
                    valid_size: None,
                    id: 1,
                    name: None,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 4 ($AttrDef) is full".into()))?,
    );

    // (5) . — thu muc goc
    //
    // ⚠️ **Bat buoc** phai co `INDEX_ALLOCATION` + `BITMAP` voi day du 12 muc:
    // ntfs-3g mo `$Secure` bang `ntfs_pathname_to_inode(vol, NULL, "$Secure")`
    // (`libntfs-3g/security.c:4499`), tuc **tim theo ten trong index thu muc
    // goc**. Index rong ⇒ `ENOENT` ⇒ `Failed to open $Secure` ⇒ mount hong,
    // du MFT/MFTMirr hoan toan sach.
    let entry: Vec<MucIndex> = {
        let ds: [(u64, u16, &str, u32, u64, u64); SO_MFT_NAMED as usize] = [
            (0, 1, "$MFT", a_sys, bc.mft_clusters * cs, mft_data_size),
            (1, 1, "$MFTMirr", a_sys, MFTMIRR_ENTRIES * rec as u64, mirr_bytes),
            (2, 2, "$LogFile", a_sys, c_logfile * cs, c_logfile * cs),
            (3, 3, "$Volume", a_sys, 0, 0),
            (4, 4, "$AttrDef", a_sys, n_attrdef * cs, attrdef_bytes),
            (5, 5, ".", a_sys_dir, 0, 0),
            (6, 6, "$Bitmap", a_sys, n_bitmap * cs, bitmap_data_size),
            (7, 7, "$Boot", a_sys, 8192, 8192),
            (8, 8, "$BadClus", a_sys, 0, 0),
            (9, 9, "$Secure", a_secure, 0, 0),
            (10, 10, "$UpCase", a_sys, BANG_UPCASE.len() as u64, BANG_UPCASE.len() as u64),
            (11, 11, "$Extend", a_sys_dir, 0, 0),
        ];
        ds.iter()
            .map(|&(idx, seq, name, attrs, alloc, size)| MucIndex {
                tham_chieu: tham_chieu_file(idx, seq),
                name: name.to_string(),
                lock: fn_data(tham_chieu_file(5, 5), filetime, alloc, size, attrs, name),
            })
            .collect()
    };
    let indx = build_indx_block(bc.cluster_bytes, &entry, 1);
    if indx.is_empty() {
        return Err(NtfsError::HinhHoc("INDX too small".into()));
    }
    write(f, c_root_idx * cs, &indx)?;

    // BITMAP cua $I30: 1 byte, bit 0 = block VCN 0 da dung.
    let mut i30_bmp = vec![0u8; 8];
    i30_bmp[0] = 0x01;

    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE | MFT_IS_DIR,
            5,
            5,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data_legacy(filetime, a_sys),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(tham_chieu_file(5, 5), filetime, 0, 0, a_sys_dir, "."),
                    id: 1,
                    name: None,
                },
                Attr::Res {
                    loai: attr::SECURITY_DESCRIPTOR,
                    du_lieu: ROOT_SD.to_vec(),
                    id: 2,
                    name: None,
                },
                Attr::Res {
                    loai: attr::INDEX_ROOT,
                    du_lieu: index_root_large_i30(bc.cluster_bytes),
                    id: 3,
                    name: Some("$I30"),
                },
                Attr::NonRes {
                    loai: attr::INDEX_ALLOCATION,
                    runs: vec![(1, Some(c_root_idx))],
                    data_size: bc.cluster_bytes as u64,
                    valid_size: None,
                    id: 5,
                    name: Some("$I30"),
                },
                Attr::Res {
                    loai: attr::BITMAP,
                    du_lieu: i30_bmp.clone(),
                    id: 4,
                    name: Some("$I30"),
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 5 (root) is full".into()))?,
    );

    // (6) $Bitmap
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            6,
            6,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_vol),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(
                        p_root,
                        filetime,
                        n_bitmap * cs,
                        bitmap_data_size,
                        a_sys,
                        "$Bitmap",
                    ),
                    id: 2,
                    name: None,
                },
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(n_bitmap, Some(c_bitmap))],
                    data_size: bitmap_data_size,
                    valid_size: None,
                    id: 1,
                    name: None,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 6 ($Bitmap) is full".into()))?,
    );

    // (7) $Boot — DATA thật tại LCN 0 (`Some(0)`, KHÔNG phải sparse) + SD
    // 100 byte (mau Windows dat SECURITY_DESCRIPTOR ở đây).
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            7,
            7,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data_legacy(filetime, a_sys),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_root, filetime, 8192, 8192, a_sys, "$Boot"),
                    id: 2,
                    name: None,
                },
                Attr::Res {
                    loai: attr::SECURITY_DESCRIPTOR,
                    du_lieu: VOLUME_SD.to_vec(),
                    id: 3,
                    name: None,
                },
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(2, Some(0))], // 2 cum tu LCN 0 (run THẬT)
                    data_size: 8192,
                    valid_size: None,
                    id: 1,
                    name: None,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 7 ($Boot) is full".into()))?,
    );

    // (8) $BadClus — $Bad là **sparse run** phủ toàn volume, init=0
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            8,
            8,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_vol),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_root, filetime, 0, 0, a_sys, "$BadClus"),
                    id: 3,
                    name: None,
                },
                Attr::Res {
                    loai: attr::DATA,
                    du_lieu: Vec::new(),
                    id: 2,
                    name: None,
                },
                // $Bad (co ten) — DATA non-resident sparse phu TOAN BO volume.
                // allocated = data = total_clusters * cs, initialised = 0
                // (mau Windows: init=0; truoc day ta ghi init=data).
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(bc.total_clusters, None)],
                    data_size: bc.total_clusters * cs,
                    valid_size: Some(0),
                    id: 1,
                    name: Some("$Bad"),
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 8 ($BadClus) is full".into()))?,
    );

    // (9) $Secure — $SDS + INDEX_ROOT small index cho $SDH/$SII.
    // Moi entry SDS trong BANG_SDS phai co entry tuong ung trong ca hai index
    // (`$SII` key=id, `$SDH` key=hash+id, value=header SDS 20 B) — thieu entry
    // ⇒ chkdsk Stage 3 bao "Security descriptor for file ... is missing or invalid".
    let sds_entries = bang_sds_entries();
    let mut sii_entries: Vec<MucChung> = sds_entries
        .iter()
        .map(|h| {
            let id = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
            MucChung {
                tham_chieu: 0x0014_0014,
                key: id.to_le_bytes().to_vec(),
                value: h.to_vec(),
            }
        })
        .collect();
    sii_entries.sort_by_key(|m| m.key.clone());
    let mut sdh_entries: Vec<MucChung> = sds_entries
        .iter()
        .map(|h| MucChung {
            tham_chieu: 0x0014_0018,
            key: h[0..8].to_vec(),
            value: h.to_vec(),
        })
        .collect();
    sdh_entries.sort_by_key(|m| u32::from_le_bytes([m.key[0], m.key[1], m.key[2], m.key[3]]));
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE | MFT_IS_VIEW_INDEX,
            9,
            9,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_secure, sec_self),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_root, filetime, 0, 0, a_secure, "$Secure"),
                    id: 1,
                    name: None,
                },
                // $SDS la bang 260 KB ⇒ non-resident (mau mkntfs: runs=[(6409,65)]).
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(n_sds, Some(c_sds))],
                    data_size: bang_sds_data_size(),
                    valid_size: None,
                    id: 2,
                    name: Some("$SDS"),
                },
                Attr::Res {
                    loai: attr::INDEX_ROOT,
                    du_lieu: index_root_muc_chung(bc.cluster_bytes, 18, &sdh_entries),
                    id: 3,
                    name: Some("$SDH"),
                },
                Attr::Res {
                    loai: attr::INDEX_ROOT,
                    du_lieu: index_root_muc_chung(bc.cluster_bytes, 16, &sii_entries),
                    id: 4,
                    name: Some("$SII"),
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 9 ($Secure) is full".into()))?,
    );

    // (10) $UpCase
    let upcase_bytes = BANG_UPCASE.len() as u64;
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            10,
            10,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_vol),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_root, filetime, upcase_bytes, upcase_bytes, a_sys, "$UpCase"),
                    id: 2,
                    name: None,
                },
                // ⚠️ **THU TU** (do duoc `tests/so-attr.py`, entry 10):
                //   mau `mkntfs` [2]: namelen=0, name_offset=0x40  => **$UpCase**
                //                     (KHONG ten, name_offset = 0x40 = 64 =
                //                      vi tri khoi runlist)
                //   mau `mkntfs` [3]: namelen=5, name_offset=0x18  => **$Info**
                //
                // ⇒ `$UpCase` (non-resident) dung TRUOC, `$Info` (resident) sau.
                Attr::NonRes {
                    loai: attr::DATA,
                    runs: vec![(n_upcase, Some(c_upcase))],
                    data_size: upcase_bytes,
                    valid_size: None,
                    id: 1,
                    name: None,
                },
                Attr::ResFlags {
                    loai: attr::DATA,
                    du_lieu: {
                        let mut d = vec![0u8; 32];
                        w64(&mut d, 0, filetime);
                        w64(&mut d, 8, filetime);
                        d
                    },
                    id: 4,
                    name: Some("$Info"),
                    data_flags: 0x0001,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 10 ($UpCase) is full".into()))?,
    );

    // (11) $Extend — thu muc, INDEX_ROOT $I30 chua 3 con bat buoc
    // (`$ObjId` 25, `$Quota` 24, `$Reparse` 26 — mẫu mkntfs/REF). Thieu cac
    // con nay ⇒ Windows mount sua/tao lai va danh volume "Full Repair Needed"
    // + event NTFS 55.
    let a_extend_child = 0x2000_0026u32; // HIDDEN|SYSTEM|ARCHIVE|0x20000000
    let p_extend = tham_chieu_file(11, 11);
    let extend_children: [(u64, &str); 3] = [(25, "$ObjId"), (24, "$Quota"), (26, "$Reparse")];
    let extend_root = index_root_entries(
        attr::FILE_NAME,
        1,
        bc.cluster_bytes,
        &extend_children
            .iter()
            .map(|&(r, name)| MucChung {
                tham_chieu: tham_chieu_file(r, 1),
                key: fn_data(p_extend, filetime, 0, 0, a_extend_child, name),
                value: Vec::new(),
            })
            .collect::<Vec<_>>(),
    );
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE | MFT_IS_DIR,
            11,
            11,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_sys, sec_vol),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_root, filetime, 0, 0, a_sys_dir, "$Extend"),
                    id: 1,
                    name: None,
                },
                Attr::Res {
                    loai: attr::INDEX_ROOT,
                    du_lieu: extend_root,
                    id: 2,
                    name: Some("$I30"),
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 11 ($Extend) is full".into()))?,
    );

    // (12..15) 4 record dự trữ (reserved zone) — stub FILE không tên: SI +
    // SECURITY_DESCRIPTOR + DATA rỗng, hard links = 0 (mẫu Windows).
    for r in SO_MFT_NAMED..SO_MFT_ENTRY {
        let mut stub = rap_mft_entry(
            bc.mft_record_bytes,
            MFT_IN_USE,
            r as u16,
            r as u32,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data_legacy(filetime, a_sys),
                    id: 0,
                    name: None,
                },
                Attr::Res {
                    loai: attr::SECURITY_DESCRIPTOR,
                    du_lieu: VOLUME_SD.to_vec(),
                    id: 2,
                    name: None,
                },
                Attr::Res {
                    loai: attr::DATA,
                    du_lieu: Vec::new(),
                    id: 1,
                    name: None,
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc(format!("entry {r} (reserved) is full")))?;
        // hard links = 0 cho stub (build_mft_header ghi 1 cho record có tên)
        w16(&mut stub, 0x12, 0);
        entries.push(stub);
    }

    // (16..23) 8 slot trong MFT chua dung (bit bitmap = 0): FILE header flags=0,
    // sequence = chi so slot, LSN=0, hard links=0, recnum=0, chi co SI 48 B
    // (mẫu mkntfs; record index 0x2C = 0).
    for r in SO_MFT_ENTRY..24 {
        let mut empty = rap_mft_entry(
            bc.mft_record_bytes,
            0,
            r as u16,
            0,
            &[Attr::Res {
                loai: attr::STANDARD_INFORMATION,
                du_lieu: si_data_legacy(filetime, a_sys),
                id: 0,
                name: None,
            }],
        )
        .ok_or_else(|| NtfsError::HinhHoc(format!("entry {r} (empty) is full")))?;
        w16(&mut empty, 0x12, 0); // hard links = 0
        w64(&mut empty, 8, 0); // LSN = 0 (mẫu mkntfs cho slot trong)
        entries.push(empty);
    }

    // (24) $Quota — con $Extend, flags 0xD (IN_USE|0x4|0x8), SI/FN attrs
    // 0x20000026, index $O + $Q resident.
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            0x000D,
            1,
            24,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_extend_child, sec_self),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_extend, filetime, 0, 0, a_extend_child, "$Quota"),
                    id: 1,
                    name: None,
                },
                Attr::Res {
                    loai: attr::INDEX_ROOT,
                    du_lieu: index_root_quota_o(bc.cluster_bytes),
                    id: 3,
                    name: Some("$O"),
                },
                Attr::Res {
                    loai: attr::INDEX_ROOT,
                    du_lieu: index_root_quota_q(bc.cluster_bytes, filetime),
                    id: 2,
                    name: Some("$Q"),
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 24 ($Quota) is full".into()))?,
    );

    // (25) $ObjId — con $Extend, index $O rong (collation 19).
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            0x000D,
            1,
            25,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_extend_child, sec_self),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_extend, filetime, 0, 0, a_extend_child, "$ObjId"),
                    id: 1,
                    name: None,
                },
                Attr::Res {
                    loai: attr::INDEX_ROOT,
                    du_lieu: index_root_empty(0, 19, bc.cluster_bytes),
                    id: 2,
                    name: Some("$O"),
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 25 ($ObjId) is full".into()))?,
    );

    // (26) $Reparse — con $Extend, index $R rong (collation 19).
    entries.push(
        rap_mft_entry(
            bc.mft_record_bytes,
            0x000D,
            1,
            26,
            &[
                Attr::Res {
                    loai: attr::STANDARD_INFORMATION,
                    du_lieu: si_data(filetime, a_extend_child, sec_self),
                    id: 0,
                    name: None,
                },
                Attr::ResIdx {
                    loai: attr::FILE_NAME,
                    du_lieu: fn_data(p_extend, filetime, 0, 0, a_extend_child, "$Reparse"),
                    id: 1,
                    name: None,
                },
                Attr::Res {
                    loai: attr::INDEX_ROOT,
                    du_lieu: index_root_empty(0, 19, bc.cluster_bytes),
                    id: 2,
                    name: Some("$R"),
                },
            ],
        )
        .ok_or_else(|| NtfsError::HinhHoc("entry 26 ($Reparse) is full".into()))?,
    );

    let _ = name_up16; // (giu cho de doc)

    // Ghi MFT (SO_MFT_RECORDS record).
    for (n, e) in entries.iter().enumerate() {
        write(f, bc.mft_lcn * cs + n as u64 * rec as u64, e)?;
    }

    // $MFTMirr = ban sao 4 entry dau.
    for n in 0..MFTMIRR_ENTRIES as usize {
        write(f, bc.mftmirr_lcn * cs + n as u64 * rec as u64, &entries[n])?;
    }

    // Backup boot sector @ **sector cuoi cua PHAN VUNG**.
    //
    // ⚠️ BUG DA SUA (do duoc tren anh GPT qua `mediapipe`): truoc day toi ghi o
    // `total_clusters * cs - 512`. Cong thuc do chi dung khi `bytes` chia het
    // cho `cluster_bytes`. Phan vung thuc te KHONG chia het (200 277 504 B /
    // 4096 = 48 895.875) ⇒ backup roi som hon sector cuoi **3584 byte**
    // ⇒ `ntfsfix`: `Checking the alternate boot sector... BAD`.
    //
    // Dac ta: header phu o **sector cuoi cung cua volume**. Vi vay phai la
    // `bytes - sector_bytes`, khong qua `total_clusters`.
    let backup_off = bytes - 512;
    let backup = build_backup_boot(&vh, bytes / 512);
    write(f, backup_off, &backup)?;

    f.flush().map_err(|e| NtfsError::Io(e.to_string()))?;
    Ok(bc)
}

/// `$INDEX_ROOT` **rỗng** — dạng **small index** (không có `INDEX_ALLOCATION`).
///
/// ## Bố cục ĐÓNG ĐƯỢC ĐO (`tests/giai-ma-index.py` + `tests/phan-tich-index.py`)
///
/// Mẫu `mkntfs` cho thư mục rỗng, `$I30` (entry 5), value **56 byte**:
/// ```text
/// 0x00 u32 indexed_type  = 0x30 ($FILE_NAME)
/// 0x04 u32 collation     = 1
/// 0x08 u32 block_bytes   = 0x1000 (cluster)
/// 0x0C u8  clusters/blk  = 1
/// 0x10 node_header (16 B): entry_offset=16  used=40  alloc=40  flags=0x01
/// 0x20 INDEX_ENTRY (24 B): file_ref=0  length=0x18  key_len=0  flags=0x0003
///                          + con tro node con (u64) = 0
/// ```
///
/// Node **rỗng** của ta dùng **small index**: `flags=0x00`, entry cuối chỉ
/// **16 byte** (`length=16`, `flags=0x0002` = `LAST_ENTRY`), tổng value 48 byte.
///
/// ## ⚠️ Bốn lỗi đã từng mắc (mỗi cái `ntfsfix` đều báo)
///
/// 1. **Tên `$I30` KHÔNG nằm trong value.** Nó nằm ở **header attribute**
///    (`name_len=4`, `name_offset`). Em từng nhét thêm tên vào value ⇒ lệch
///    toàn bộ + `used` sai (32 thay vì 40).
/// 2. **`flags` của `INDEX_ENTRY` ở `+0x0C`**, không phải `+0x0A`. `+0x0A` là
///    `key_length` (u16), `+0x0C` mới là `flags` (u16). Đặt `0x0003` vào
///    `+0x0A` ⇒ ntfs-3g đọc ra entry rác ⇒ `Corrupt index entry stream`.
/// 3. **`flags` của node** quyết định có node con hay không. `0x01` (*large
///    index*) **bắt buộc** phải đi kèm `INDEX_ALLOCATION` (`INDX`) + `BITMAP`;
///    thiếu ⇒ ntfs-3g đi tìm node con không tồn tại ⇒ **đúng** thông báo
///    `Corrupt index entry stream in inode 5`. Ta chọn `0x00` (*small index*)
///    hợp lệ cho thư mục rỗng.
/// 4. `used`/`alloc` tính **từ đầu node header**, không từ đầu attribute.
pub fn index_root_empty(indexed_type: u32, collation: u32, cluster_bytes: u32) -> Vec<u8> {
    const ROOT_HDR: usize = 16;
    const NODE_HDR: usize = 16;
    const ENTRY: usize = 16;
    let total = ROOT_HDR + NODE_HDR + ENTRY; // 48

    let mut d = vec![0u8; total];
    w32(&mut d, 0x00, indexed_type);
    w32(&mut d, 0x04, collation);
    w32(&mut d, 0x08, cluster_bytes);
    d[0x0C] = 1; // clusters per index block

    let nh = ROOT_HDR;
    w32(&mut d, nh + 0x00, NODE_HDR as u32); // entry offset (tinh tu node header)
    w32(&mut d, nh + 0x04, (NODE_HDR + ENTRY) as u32); // used = 32
    w32(&mut d, nh + 0x08, (NODE_HDR + ENTRY) as u32); // alloc = 32
    d[nh + 0x0C] = 0x00; // small index: khong co node con

    let e = nh + NODE_HDR; // 32
    w64(&mut d, e, 0); // file reference
    w16(&mut d, e + 8, ENTRY as u16); // length = 16
    w16(&mut d, e + 10, 0); // key length = 0
    w16(&mut d, e + 12, 0x0002); // flags = LAST_ENTRY
    d
}

/// `$INDEX_ROOT` rỗng cho chỉ mục thư mục `$I30` (`indexed_type = FILE_NAME`).
pub fn index_root_i30(cluster_bytes: u32) -> Vec<u8> {
    index_root_empty(attr::FILE_NAME, 1, cluster_bytes)
}

/// `$INDEX_ROOT` rỗng cho chỉ mục **chung** (`$SDH`/`$SII` của `$Secure`).
pub fn index_root_chung(cluster_bytes: u32, collation: u32) -> Vec<u8> {
    index_root_empty(0, collation, cluster_bytes)
}

/// Một entry của chỉ mục **chung** (`$SII`/`$SDH` của `$Secure`).
pub struct MucChung {
    pub tham_chieu: u64,
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

/// `$INDEX_ROOT` small index có entry (dùng cho `$I30` của `$Extend`, các
/// index `$O`/`$Q`/`$R` của `$Extend` con, và `$SDH`/`$SII` của `$Secure`).
///
/// Mỗi entry: header 16 B + key + value, làm tròn 8; entry cuối 16 B
/// `LAST_ENTRY`. Node header ghi `used = alloc`, `flags = 0` (small index).
pub fn index_root_entries(
    indexed_type: u32,
    collation: u32,
    cluster_bytes: u32,
    entries: &[MucChung],
) -> Vec<u8> {
    const ROOT_HDR: usize = 16;
    const NODE_HDR: usize = 16;
    let mut body = Vec::new();
    for m in entries {
        let raw = 16 + m.key.len() + m.value.len();
        let len = (raw + 7) / 8 * 8;
        let mut e = vec![0u8; len];
        w64(&mut e, 0, m.tham_chieu);
        w16(&mut e, 8, len as u16);
        w16(&mut e, 10, m.key.len() as u16);
        w16(&mut e, 12, 0); // flags
        e[16..16 + m.key.len()].copy_from_slice(&m.key);
        e[16 + m.key.len()..16 + m.key.len() + m.value.len()].copy_from_slice(&m.value);
        body.extend_from_slice(&e);
    }
    let end = 16usize;
    let used = NODE_HDR + body.len() + end;
    let mut d = vec![0u8; ROOT_HDR + used];
    w32(&mut d, 0x00, indexed_type);
    w32(&mut d, 0x04, collation);
    w32(&mut d, 0x08, cluster_bytes);
    d[0x0C] = 1;
    let nh = ROOT_HDR;
    w32(&mut d, nh, NODE_HDR as u32);
    w32(&mut d, nh + 4, used as u32);
    w32(&mut d, nh + 8, used as u32);
    d[nh + 0x0C] = 0x00; // small index
    d[nh + NODE_HDR..nh + NODE_HDR + body.len()].copy_from_slice(&body);
    let e = nh + NODE_HDR + body.len();
    w64(&mut d, e, 0);
    w16(&mut d, e + 8, end as u16);
    w16(&mut d, e + 10, 0);
    w16(&mut d, e + 12, 0x0002); // LAST_ENTRY
    d
}

/// `$INDEX_ROOT` small index có entry cho `$SII`/`$SDH`.
///
/// Format đo trên `ref.vhd` / Windows mount:
/// - `$SII`: key = `security_id` LE (4 B), value = header SDS (20 B:
///   hash/id/offset/len), ref = `0x00140014`.
/// - `$SDH`: key = hash LE + id LE (8 B), value = header SDS (20 B),
///   ref = `0x00140018`; sắp xếp theo hash tăng dần.
pub fn index_root_muc_chung(
    cluster_bytes: u32,
    collation: u32,
    entries: &[MucChung],
) -> Vec<u8> {
    index_root_entries(0, collation, cluster_bytes, entries)
}

/// Giá trị entry `$Q` (quota index) của `$Quota` — mẫu `mkntfs`.
/// `trailing` là phần đuôi sau 16 byte `0xFF` (52 hoặc 68 byte tổng).
fn quota_value(filetime: u64, trailing: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8; 40];
    w32(&mut v, 0, 2);
    w32(&mut v, 4, 1);
    w64(&mut v, 16, filetime);
    for b in &mut v[24..40] {
        *b = 0xFF;
    }
    v.extend_from_slice(trailing);
    v
}

/// Hai index root `$O`/`$Q` của record 24 (`$Quota`) — mẫu `mkntfs`
/// (collation 17/16, key cố định; timestamp trong value là thời điểm tạo).
pub fn index_root_quota_o(cluster_bytes: u32) -> Vec<u8> {
    index_root_entries(
        0,
        17,
        cluster_bytes,
        &[MucChung {
            tham_chieu: 0x0004_0020,
            key: vec![
                0x01, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x20, 0x00, 0x00, 0x00, 0x20, 0x02,
                0x00, 0x00,
            ],
            value: vec![0x00, 0x01, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00],
        }],
    )
}

/// `$Q` index root của record 24 (`$Quota`): 2 entry key `1`/`256`,
/// value quota control (thời điểm tạo trong `filetime`).
pub fn index_root_quota_q(cluster_bytes: u32, filetime: u64) -> Vec<u8> {
    let mut tail2 = vec![0u8; 8];
    tail2.extend_from_slice(&[
        0x01, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x20, 0x00, 0x00, 0x00, 0x20, 0x02, 0x00,
        0x00,
    ]);
    tail2.extend_from_slice(&[0u8; 4]);
    index_root_entries(
        0,
        16,
        cluster_bytes,
        &[
            MucChung {
                tham_chieu: 0x0030_0014,
                key: vec![0x01, 0x00, 0x00, 0x00],
                value: quota_value(filetime, &[0u8; 12]),
            },
            MucChung {
                tham_chieu: 0x0040_0014,
                key: vec![0x00, 0x01, 0x00, 0x00],
                value: quota_value(filetime, &tail2),
            },
        ],
    )
}

/// Đọc các header entry (20 B) trong `BANG_SDS` (entry dài `align16(len)`).
pub fn bang_sds_entries() -> Vec<[u8; 20]> {
    let b = BANG_SDS;
    let mut out = Vec::new();
    let mut p = 0usize;
    while p + 20 <= b.len() {
        let hdr: [u8; 20] = b[p..p + 20].try_into().unwrap();
        let hash = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let id = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let len = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]) as usize;
        if id == 0 || hash == 0 || len < 20 {
            break;
        }
        out.push(hdr);
        p = (p + len + 15) / 16 * 16;
    }
    out
}

/// `data_size` thật của `$Secure:$SDS` như mkntfs: `0x40000 + end(entry cuối)`.
///
/// `BANG_SDS` chứa đủ 65 cluster (đệm zero sau entry), nhưng Windows dùng
/// `data_size` để biết chỗ append entry mới; khai bằng `BANG_SDS.len()`
/// (266240) khiến Windows ghi lệch (offset 0x1000) và chkdsk Stage 3 báo
/// "Security descriptor for file ... is missing or invalid".
pub fn bang_sds_data_size() -> u64 {
    let b = BANG_SDS;
    let mut p = 0usize;
    let mut end = 0usize;
    while p + 20 <= b.len() {
        let id = u32::from_le_bytes([b[p + 4], b[p + 5], b[p + 6], b[p + 7]]);
        let hash = u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]);
        let len = u32::from_le_bytes([b[p + 16], b[p + 17], b[p + 18], b[p + 19]]) as usize;
        if id == 0 || hash == 0 || len < 20 {
            break;
        }
        end = p + len;
        p = (p + len + 15) / 16 * 16;
    }
    0x40000u64 + end as u64
}

/// Một mục trong chỉ mục thư mục (`$I30`).
pub struct MucIndex {
    /// Tham chiếu file: `entry | (sequence << 48)`.
    pub tham_chieu: u64,
    /// Tên hiển thị (dùng để sắp xếp theo collation `FILE_NAME`).
    pub name: String,
    /// Khoá = **value của attribute `$FILE_NAME`**.
    pub lock: Vec<u8>,
}

/// Sắp xếp `$I30` theo collation `FILE_NAME` (so sánh **chữ hoa** UTF-16).
///
/// Mẫu `mkntfs` xếp: `$AttrDef`, `$BadClus`, `$Bitmap`, `$Boot`, `$Extend`,
/// `$LogFile`, `$MFT`, `$MFTMirr`, `$Secure`, `$UpCase`, `$Volume`, `.`
/// (`tests/soi-indx.py`) — đúng thứ tự `$` (0x24) < `.` (0x2E) và ASCII hoa.
fn lock_sort_key_sort(name: &str) -> Vec<u16> {
    name.encode_utf16()
        .map(|c| {
            // Upcase ASCII du cho ten he thong; ngoai ASCII giu nguyen.
            if (0x61..=0x7A).contains(&c) {
                c - 0x20
            } else {
                c
            }
        })
        .collect()
}

/// `$INDEX_ROOT` cho thư mục **có `INDEX_ALLOCATION`** (large index).
///
/// Mẫu `mkntfs` cho thư mục gốc (`tests/phan-tich-index.py`, `ntfs-i30-root.bin`):
/// ```text
/// 0x00 u32 0x30  0x04 u32 1  0x08 u32 block_bytes  0x0C u8 1
/// 0x10 node: entry_offset=16  used=40  alloc=40  flags=0x01 (LARGE)
/// 0x20 INDEX_ENTRY 24 B: file_ref=0  size=0x18  key_len=0  flags=0x0003
///                       + u64 VCN = 0  (tro toi INDX block VCN 0)
/// ```
///
/// `flags = 0x0003` = `INDEX_ENTRY_END` (bit 1) | `INDEX_ENTRY_NODE` (bit 0).
/// Thiếu bit 0 ⇒ ntfs-3g coi node là **lá** và **không** đi xuống
/// `INDEX_ALLOCATION` ⇒ không tìm thấy file nào ⇒ `ntfs_pathname_to_inode`
/// trả `ENOENT` ⇒ `Failed to open $Secure` (`libntfs-3g/security.c:4499`).
pub fn index_root_large_i30(cluster_bytes: u32) -> Vec<u8> {
    index_root_large(attr::FILE_NAME, 1, cluster_bytes)
}

/// Như [`index_root_large_i30`] nhưng **chỉ định loại + collation** — dùng
/// cho `$SDH` (indexed_type=0, collation=18/0x12) và `$SII` (0, 16/0x10)
/// của `$Secure` (đo trên mẫu Windows: INDEX_ROOT 56 byte, entry cuối
/// `flags=0x0003` trỏ VCN 0).
pub fn index_root_large(indexed_type: u32, collation: u32, cluster_bytes: u32) -> Vec<u8> {
    const ROOT_HDR: usize = 16;
    const NODE_HDR: usize = 16;
    const ENTRY: usize = 24; // 16 header + 8 VCN
    let mut d = vec![0u8; ROOT_HDR + NODE_HDR + ENTRY];

    w32(&mut d, 0x00, indexed_type);
    w32(&mut d, 0x04, collation);
    w32(&mut d, 0x08, cluster_bytes);
    d[0x0C] = 1;

    let nh = ROOT_HDR;
    w32(&mut d, nh + 0x00, NODE_HDR as u32);
    w32(&mut d, nh + 0x04, (NODE_HDR + ENTRY) as u32); // used = 40
    w32(&mut d, nh + 0x08, (NODE_HDR + ENTRY) as u32); // alloc = 40
    d[nh + 0x0C] = 0x01; // LARGE INDEX: co node con

    let e = nh + NODE_HDR; // 32
    w64(&mut d, e, 0);
    w16(&mut d, e + 8, ENTRY as u16);
    w16(&mut d, e + 10, 0); // key length
    w16(&mut d, e + 12, 0x0003); // END | NODE
    w64(&mut d, e + 16, 0); // VCN cua INDX block dau tien
    d
}

/// Dựng một **`INDX` block** (một cluster) cho `INDEX_ALLOCATION`.
///
/// ## Bố cục ĐÓNG ĐƯỢC ĐO (`tests/soi-indx.py`, `ntfs-indx.bin`)
///
/// ```text
/// 0x00 "INDX"      0x04 u16 usa_offset (=0x28)   0x06 u16 usa_count (=sectors+1)
/// 0x08 u64 LSN     0x10 u64 VCN
/// 0x18 node header (16 B): entry_offset, used, alloc, flags
/// 0x28 USA (usa_count u16)
/// 0x40.. INDEX_ENTRY, entry cuoi 16 B flags=0x0002
/// ```
///
/// `entry_offset` **tính từ đầu node header** (`0x18`), nên giá trị `0x28` nghĩa
/// là entry đầu ở `0x18 + 0x28 = 0x40` (sau vùng USA).
/// `alloc` = `cluster_bytes - 0x18` (`24` byte đầu là header `INDX`).
pub fn build_indx_block(cluster_bytes: u32, entry: &[MucIndex], usn: u16) -> Vec<u8> {
    let cb = cluster_bytes as usize;
    let usa_cnt = (cb / 512 + 1) as u16;
    // Vung USA nam ngay sau node header (0x18 + 16 = 0x28).
    let usa_off = 0x28usize;
    let nh = 0x18usize;
    // entry_offset (tu node header) = 16 + usa bytes, lam tron 8.
    let entry_rel = ((16 + usa_cnt as usize * 2) + 7) / 8 * 8;
    let mut o = nh + entry_rel;

    let mut d = vec![0u8; cb];
    d[0..4].copy_from_slice(b"INDX");
    w16(&mut d, 4, usa_off as u16);
    w16(&mut d, 6, usa_cnt);

    let mut da_sort_key: Vec<&MucIndex> = entry.iter().collect();
    da_sort_key.sort_by_key(|m| lock_sort_key_sort(&m.name));

    for m in da_sort_key {
        // 16 header + key, lam tron 8.
        let co_key = (16 + m.lock.len() + 7) / 8 * 8;
        if o + co_key + 16 > cb {
            return Vec::new(); // khong du cho: tu choi thay vi cat cut
        }
        w64(&mut d, o, m.tham_chieu);
        w16(&mut d, o + 8, co_key as u16);
        w16(&mut d, o + 10, m.lock.len() as u16);
        w16(&mut d, o + 12, 0); // flags
        d[o + 16..o + 16 + m.lock.len()].copy_from_slice(&m.lock);
        o += co_key;
    }

    // Entry ket thuc 16 B.
    if o + 16 > cb {
        return Vec::new();
    }
    w64(&mut d, o, 0);
    w16(&mut d, o + 8, 16);
    w16(&mut d, o + 10, 0);
    w16(&mut d, o + 12, 0x0002); // END
    o += 16;

    // Node header: entry_offset/used/alloc tinh tu `nh`.
    w32(&mut d, nh, entry_rel as u32);
    w32(&mut d, nh + 4, (o - nh) as u32); // used
    w32(&mut d, nh + 8, (cb - nh) as u32); // alloc
    d[nh + 12] = 0x00; // la node

    // USA: thay 2 byte cuoi MOI sector 512 bang USN, luu goc vao USA.
    let mut goc = vec![0u8; usa_cnt as usize * 2];
    w16(&mut goc, 0, usn);
    for i in 0..(usa_cnt as usize - 1) {
        let end = (i + 1) * 512 - 2;
        goc[2 + i * 2] = d[end];
        goc[2 + i * 2 + 1] = d[end + 1];
        w16(&mut d, end, usn);
    }
    d[usa_off..usa_off + goc.len()].copy_from_slice(&goc);
    d
}

/// Dựng nội dung `$LogFile` ở trạng thái **sạch**.
///
/// `ntfs-3g` (`libntfs-3g/logfile.c:557`) coi log là sạch nếu mọi trang đọc
/// được đều là **empty record**, tức 4 byte đầu = `magic_empty` =
/// `0xFFFFFFFF` (`include/ntfs-3g/layout.h:125`). Ghi toàn `0x00` **không**
/// phải empty record ⇒ ntfs-3g báo
/// `Did not find any restart pages in $LogFile and it was not empty` rồi
/// "fix" journal và làm hỏng volume (mọi lệnh ghi sau đó trả
/// `Input/output error`).
///
/// ⚠️ Phải là **toàn bộ `0xFF`**, không phải `FF FF FF FF` + `00...`.
/// `ntfs_empty_logfile` (`libntfs-3g/logfile.c:735`) dùng đúng
/// `memset(buf, -1, ...)` để đánh dấu log rỗng — đó là hành vi chuẩn của
/// chính ntfs-3g. Đo được: `FF` + `00` vẫn bị báo "not empty".
pub fn build_logfile(logfile_bytes: u64) -> Vec<u8> {
    vec![0xFFu8; logfile_bytes as usize]
}

/// Ghi **bản sao volume header** ở sector cuối (backup boot sector).
///
/// NTFS quy định sector cuối volume chứa bản sao header (`[MS-DOS]`), và
/// `ntfsfix` báo `Failed to fix the alternate boot sector` khi thiếu.
pub fn build_backup_boot(vh: &[u8], total_sectors: u64) -> Vec<u8> {
    let mut b = vh.to_vec();
    // `total_sectors`/MFT cluster giu nguyen; chi khac o cho mot so ban sao
    // ghi `0x00000000` o `total_sectors`... nhung ntfs-3g doi hoi giong het
    // phan cau truc. Giu nguyen ban chinh.
    let _ = total_sectors;
    b.truncate(512);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `MFT entry size` mã hoá **có dấu**: `246` (`0xF6` = `-10`) ⇒ **1024 byte**.
    ///
    /// Đây là chỗ dễ hiểu sai nhất của volume header NTFS.
    #[test]
    fn mft_entry_size_ma_hoa_co_start() {
        // Mau mkntfs: v[64] = 246 (0xF6) => 1024.
        assert_eq!(mft_entry_bytes(246, 4096), 1024);
        // 0xF6 = -10 => 2^10.
        assert_eq!(246u8 as i8, -10);
        // Gia tri duong = so CUM.
        assert_eq!(mft_entry_bytes(2, 4096), 8192);
        // Cac gia tri thuc te khac.
        assert_eq!(mft_entry_bytes(0xF4, 4096), 4096); // -12 => 2^12
        assert_eq!(mft_entry_bytes(0xF9, 4096), 128); // -7 => 2^7
    }

    /// Bố cục: `$MFT` và `$MFTMirr` phải nằm **trong** volume, không chồng nhau.
    #[test]
    fn layout_inside_volume_without_overlap() {
        for bytes in [200u64 << 20, 1 << 30, 8 << 30] {
            let bc = compute_layout(bytes).unwrap();
            assert_eq!(bc.sector_bytes, 512);
            assert!(bc.cluster_bytes.is_power_of_two());
            assert_eq!(
                bc.cluster_bytes,
                bc.sector_bytes * bc.sectors_per_cluster as u32
            );
            assert_eq!(bc.total_clusters, bytes / bc.cluster_bytes as u64);
            // $MFT trong volume.
            assert!(bc.mft_lcn + bc.mft_clusters < bc.total_clusters);
            // $MFTMirr trong volume va KHONG chong $MFT.
            // MFTMirr chi chiem 1 cum (4 record * 1024 B = 4096 B = 1 cluster).
            let mirr_clusters = (MFTMIRR_ENTRIES as u64 * bc.mft_record_bytes as u64)
                .div_ceil(bc.cluster_bytes as u64);
            assert!(bc.mftmirr_lcn + mirr_clusters < bc.total_clusters);
            assert!(
                bc.mftmirr_lcn >= bc.mft_lcn + bc.mft_clusters
                    || bc.mft_lcn >= bc.mftmirr_lcn + mirr_clusters,
                "$MFT va $MFTMirr chong nhau"
            );
        }
    }

    /// Volume header: cac truong **hang so** theo dac ta + mau `mkntfs`.
    #[test]
    fn volume_header_build_hang_so() {
        let bc = compute_layout(200 << 20).unwrap();
        let v = build_volume_header(&bc, 0x5fe9ce3563a4257c, 0);
        assert_eq!(&v[0..3], &[0xEB, 0x52, 0x90], "jmp 0x52 + nop");
        assert_eq!(&v[3..11], b"NTFS    ", "OEM");
        assert_eq!(u16::from_le_bytes([v[11], v[12]]), 512);
        assert_eq!(v[13], 8, "8 sector/cum = 4096 B");
        // Theo [MSDN]: cac truong nay PHAI la 0.
        assert_eq!(u16::from_le_bytes([v[14], v[15]]), 0, "reserved");
        assert_eq!(v[16], 0, "num FATs");
        assert_eq!(u16::from_le_bytes([v[17], v[18]]), 0, "root entries");
        assert_eq!(u16::from_le_bytes([v[22], v[23]]), 0, "sect/FAT");
        assert_eq!(
            u32::from_le_bytes([v[32], v[33], v[34], v[35]]),
            0,
            "total32"
        );
        assert_eq!(
            u32::from_le_bytes([v[80], v[81], v[82], v[83]]),
            0,
            "checksum"
        );
        // Hang so khac.
        assert_eq!(v[21], 0xF8, "media descriptor");
        assert_eq!(v[36], 0x80, "drive number");
        assert_eq!(v[38], 0x80, "BPB version signature");
        assert_eq!(u16::from_le_bytes([v[510], v[511]]), 0xAA55);
    }

    /// `total_sectors`, `MFT cluster`, `MFTMirr cluster` ghi đúng.
    #[test]
    fn volume_header_write_build_vi_tri_mft() {
        let bc = compute_layout(200 << 20).unwrap();
        let v = build_volume_header(&bc, 0x1234, 0);
        assert_eq!(
            u64::from_le_bytes(v[40..48].try_into().unwrap()),
            bc.total_sectors
        );
        assert_eq!(
            u64::from_le_bytes(v[48..56].try_into().unwrap()),
            bc.mft_lcn
        );
        assert_eq!(
            u64::from_le_bytes(v[56..64].try_into().unwrap()),
            bc.mftmirr_lcn
        );
        assert_eq!(u64::from_le_bytes(v[72..80].try_into().unwrap()), 0x1234);
        // v[64] phai la gia tri CO DAU cho 1024.
        assert_eq!(v[64], 246, "1024 B => 0xF6");
    }

    /// **Bất biến USA**: 2 byte cuối mỗi sector 512 phải bằng số thứ tự, và giá
    /// trị gốc phải được lưu ở đầu entry.
    ///
    /// Đây là cơ chế NTFS dùng để phát hiện ghi dở; sai ⇒ Windows coi entry hỏng.
    #[test]
    fn usa_thay_va_luu_gia_tri_goc() {
        let mut e = vec![0xAAu8; 1024];
        // Dat gia tri phan biet o 2 byte cuoi moi sector.
        e[510] = 0x11;
        e[511] = 0x22;
        e[1022] = 0x33;
        e[1023] = 0x44;
        ap_usa(&mut e, 48, 3, 7);
        // So thu tu o dau USA.
        assert_eq!(u16::from_le_bytes([e[48], e[49]]), 7);
        // Gia tri goc luu ngay sau.
        assert_eq!(e[50], 0x11);
        assert_eq!(e[51], 0x22);
        assert_eq!(e[52], 0x33);
        assert_eq!(e[53], 0x44);
        // Cuoi moi sector gio la so thu tu.
        assert_eq!(u16::from_le_bytes([e[510], e[511]]), 7);
        assert_eq!(u16::from_le_bytes([e[1022], e[1023]]), 7);
    }

    /// Header MFT entry: cac offset theo mau `mkntfs`.
    #[test]
    fn mft_header_build_offset() {
        let h = build_mft_header(MFT_IN_USE, 1, 0, 408, 1024, 4);
        assert_eq!(h.len(), 48);
        assert_eq!(&h[0..4], b"FILE");
        assert_eq!(u16::from_le_bytes([h[4], h[5]]), 48, "usa_offset");
        assert_eq!(u16::from_le_bytes([h[6], h[7]]), 3, "usa_count");
        assert_eq!(u16::from_le_bytes([h[16], h[17]]), 1, "sequence");
        assert_eq!(u16::from_le_bytes([h[18], h[19]]), 1, "hard links");
        assert_eq!(u16::from_le_bytes([h[20], h[21]]), 56, "attr offset");
        assert_eq!(u16::from_le_bytes([h[22], h[23]]), MFT_IN_USE);
        assert_eq!(u32::from_le_bytes([h[24], h[25], h[26], h[27]]), 408);
        assert_eq!(u32::from_le_bytes([h[28], h[29], h[30], h[31]]), 1024);
        assert_eq!(u16::from_le_bytes([h[40], h[41]]), 4, "next attr id");
    }

    /// Volume quá nhỏ ⇒ từ chối, không sinh NTFS hỏng.
    #[test]
    fn qua_small_bi_tu_choi() {
        // 1 MiB = 256 cum ⇒ VAN du. Nguong that thap hon nhieu.\n        assert!(tinh_bo_cuc(1024 * 1024).is_ok(), "1 MiB phai du");\n        assert!(tinh_bo_cuc(64 * 1024).is_err(), "64 KiB phai bi tu choi");
    }

    /// Số MFT entry và số entry `$MFTMirr` sao lại — theo đặc tả.
    #[test]
    fn hang_so_follow_dac_ta() {
        assert_eq!(SO_MFT_ENTRY, 16, "reserved zone = 16 record (0..15)");
        assert_eq!(SO_MFT_NAMED, 12, "named files: $MFT..$Extend");
        assert_eq!(
            MFTMIRR_ENTRIES, 4,
            "dac ta: 'Back up of the first 4 entries'"
        );
        assert_eq!(SO_MFT_RECORDS, 27, "16 + 8 empty + $Quota/$ObjId/$Reparse");
    }

    /// `hidden_sectors` = offset phân vùng / bytes-sector; `$MFT` chiếm 7 cluster
    /// (27 record) với volume 128 MB.
    #[test]
    fn volume_header_offset_va_mft_27_record() {
        let bc = compute_layout(128 << 20).unwrap();
        let v = build_volume_header(&bc, 0x1234, 133_120 * 512);
        assert_eq!(u32::from_le_bytes(v[28..32].try_into().unwrap()), 133_120);
        assert_eq!(bc.mft_clusters, 7);
        assert_eq!(SO_MFT_RECORDS * 1024, 27_648);
    }

    /// Attribute resident có tên: `data_offset` căn 8 byte (`$UpCase:$Info` 5 ký tự
    /// ⇒ 34 → 40), không lệch như trước.
    #[test]
    fn attr_resident_data_offset_can_8() {
        let name: Vec<u16> = "$Info".encode_utf16().collect();
        let a = build_attr_resident_flags_idx(attr::INDEX_ROOT, &[0u8; 11], 2, Some(&name), 0, 0);
        let data_off = u16::from_le_bytes([a[16 + 4], a[16 + 5]]) as usize;
        assert_eq!(data_off, 40);
        assert_eq!(a.len() % 8, 0);
        assert_eq!(u32::from_le_bytes(a[16..20].try_into().unwrap()), 11);
    }

    /// SI 48 byte (legacy) khi record có `$SECURITY_DESCRIPTOR` resident.
    #[test]
    fn si_legacy_48_byte() {
        let si = si_data_legacy(1234, 0x26);
        assert_eq!(si.len(), 48);
        let si72 = si_data(1234, 0x26, 256);
        assert_eq!(si72.len(), 72);
        assert_eq!(&si[..], &si72[..48]);
    }

    /// `index_root_entries` tạo small index: entry cuối 16 B `LAST_ENTRY`,
    /// `used == alloc`, entry đầu mang đúng key/value.
    #[test]
    fn index_root_entries_small_index() {
        let key = vec![0xAAu8; 16];
        let value = vec![0xBBu8; 8];
        let root = index_root_entries(
            0x30,
            1,
            4096,
            &[MucChung {
                tham_chieu: 0x0001_0000_0000_0018,
                key: key.clone(),
                value: value.clone(),
            }],
        );
        assert_eq!(u32::from_le_bytes(root[0..4].try_into().unwrap()), 0x30);
        assert_eq!(u32::from_le_bytes(root[4..8].try_into().unwrap()), 1);
        assert_eq!(
            u32::from_le_bytes(root[16 + 4..16 + 8].try_into().unwrap()) as usize,
            root.len() - 16
        );
        let entry_len = 16 + key.len() + value.len();
        assert_eq!(u64::from_le_bytes(root[32..40].try_into().unwrap()), 0x0001_0000_0000_0018);
        assert_eq!(&root[32 + 16..32 + 16 + key.len()], &key[..]);
        let last = 32 + entry_len;
        assert_eq!(u16::from_le_bytes(root[last + 8..last + 10].try_into().unwrap()) as usize, 16);
        assert_eq!(u16::from_le_bytes(root[last + 12..last + 14].try_into().unwrap()), 0x0002);
    }

    /// Bảng SDS: 2 entry (SID 256/257), `data_size = 0x40000 + end(entry cuối)`
    /// = 262396 (mẫu mkntfs).
    #[test]
    fn sds_entries_va_data_size() {
        let entries = bang_sds_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(bang_sds_data_size(), 262_396);
    }
}
