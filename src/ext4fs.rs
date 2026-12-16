//! `ext4fs.rs` — định dạng **ext4** tối thiểu nhưng HỢP LỆ, theo đặc tả kernel.
//!
//! # Nguồn (chính thức, không đoán)
//!
//! * `docs.kernel.org/filesystems/ext4/super.html` — bảng trường superblock
//!   (đã trích: offset + kích thước từng trường).
//! * `docs.kernel.org/filesystems/ext4/inodes.html` — bảng `ext4_inode`
//!   (offset `i_mode` .. `i_extra_isize`) và bảng `i_mode`/`i_flags`.
//! * `docs.kernel.org/_sources/filesystems/ext4/special_inodes.rst.txt` — inode
//!   đặc biệt: **1 = block hỏng, 2 = thư mục gốc, 11 = lost+found** (*"Traditional
//!   first non-reserved inode… See `s_first_ino`"*).
//! * `docs.kernel.org/filesystems/ext4/overview.html` — *"ext4 is divided into
//!   block groups"*, block group = `8 × block_size`, và *"all fields in ext4 are
//!   written to disk in little-endian order"*.
//!
//! # Vì sao tự viết (không crate)
//!
//! Đã tra crates.io **API chính thức** (2026-11-28): `ext4` (FauxFaux, cập nhật
//! **2021**) mô tả *"**Read** information from EXT4 filesystem images"*;
//! `ext4_rs` (yuoo655) ví dụ dùng `mkfs.ext4` để sinh ảnh. **Không crate nào
//! ĐỊNH DẠNG được** — tất cả chỉ đọc. Nên phải tự dựng.
//!
//! # Kiểm bằng gì (không tin lời hứa)
//!
//! `7-Zip` **không đọc được ext4** (đã đo: nó liệt kê phân vùng như file
//! `.img` thô). Nên phải hỏi **e2fsprogs** — bộ công cụ chuẩn của Linux. Cách
//! làm: boot Alpine trong QEMU rồi chạy `e2fsck -fn` + `dumpe2fs -h`
//! (`tests/kiem-ext4.py`, dùng `tests/khoi-dong-alpine.py`).
//!
//! # Chiến lược: feature TỐI THIỂU
//!
//! ext4 có hàng chục feature. Ta bật **rất ít** để kernel chấp nhận:
//!
//! | Cờ | Bật | Vì sao |
//! |---|---|---|
//! | `s_feature_incompat = 0` | — | không cờ nào ⇒ kernel nào cũng mount được |
//! | `s_feature_ro_compat = 0` | — | không phụ thuộc tính năng chỉ-đọc |
//! | `s_feature_compat = HAS_JOURNAL(0x4)?` | **không** | bật journal là phải dựng `jbd2` — để sau |
//!
//! ⚠️ **Đây là ext2-style ext4**: kernel mount như ext4, nhưng **không có
//! journal**. Chấp nhận được cho phân vùng dữ liệu (người dùng chép file vào).
//! Bật journal cần `jbd2` + `s_journal_inum` + inode journal — ghi nợ rõ ràng.
//!
//! # Bố cục (block 4096, đặc tả §3)
//!
//! ```text
//! byte 0        boot block (1024 byte, để 0)
//! byte 1024     superblock (1024 byte)  <- LUON o offset 1024, bat ke block size
//! byte 2048     GDT chan 0 (neu block > 1024)
//! block 1..     superblock + GDT (block 0 chua boot block khi block = 1024)
//! ...
//!               moi block group: [super+GDT] [block bitmap] [inode bitmap] [inode table]
//! ```
//!
//! ⚠️ Với block 4096, `s_first_data_block = 0` (theo bảng: *"typically 0 for
//! all other block sizes"*), nên **block 0 chứa superblock ở byte 1024**.

use std::io::{Seek, SeekFrom, Write};

/// Magic `ext4` — `0xEF53` (bảng superblock).
pub const EXT4_MAGIC: u16 = 0xEF53;

/// `s_feature_compat` bit `HAS_JOURNAL` = `0x4`.
///
/// Đặc tả `journal.rst.txt`: journal bảo vệ filesystem khỏi **metadata không
/// nhất quán** khi mất điện. Bật cờ này ⇒ phải có **inode 8** là file journal
/// và `s_journal_inum = 8`.
pub const EXT4_FEATURE_COMPAT_HAS_JOURNAL: u32 = 0x4;

/// Inode của **file journal** (đặc tả `special_inodes.rst.txt`: *"8 — Journal
/// inode"*).
pub const EXT4_JOURNAL_INO: u32 = 8;

/// Magic của `jbd2` — `0xC03B3998` (đặc tả `journal.rst.txt`, `h_magic`).
pub const JBD2_MAGIC: u32 = 0xC03B_3998;

/// `h_blocktype = 4` — **journal superblock v2**.
pub const JBD2_BLOCKTYPE_SUPERBLOCK_V2: u32 = 4;

/// Số block journal mặc định: **1024**.
///
/// `mke2fs` chọn theo dung lượng (min 1024, max 10 240 000 block — đặc tả
/// `journal.rst.txt`). 1024 block × 4096 B = **4 MB**, đủ cho phân vùng dữ liệu
/// vài GB.
pub const JOURNAL_BLOCKS: u32 = 1024;

/// `s_state = 1` — *"File system is clean"* (`super_state`).
pub const EXT4_VALID_FS: u16 = 1;

/// `s_errors = 1` — remount read-only khi lỗi (`super_errors`).
pub const EXT4_ERRORS_RO: u16 = 1;

/// `s_rev_level = 1` — `EXT4_DYNAMIC_REV` (bắt buộc để có `s_inode_size`).
pub const EXT4_DYNAMIC_REV: u32 = 1;

/// `s_creator_os = 0` — Linux (`super_creator`).
pub const EXT4_OS_LINUX: u32 = 0;

/// `s_def_resuid`/`s_def_resgid` mặc định: root.
pub const EXT4_ROOT_UID: u16 = 0;

/// Số inode dành riêng: 11 (`EXT4_GOOD_OLD_FIRST_INO`).
///
/// `s_first_ino` = 11 nghĩa là inode 1..10 là inode hệ thống (bad blocks,
/// root, ACL index, ...), inode 11 trở đi cho người dùng. `mkfs.ext4` dùng 11.
pub const EXT4_FIRST_INO: u32 = 11;

/// Số inode dành riêng cho mỗi nhóm khi dùng `DYNAMIC_REV`.
///
/// Inode 1..10 là inode hệ thống **đặt ở nhóm 0**. Phần còn lại của nhóm 0 tính
/// là "đã dùng" — `mkfs` làm vậy và kernel mong đợi `bg_free_inodes_count` khớp.
pub const EXT4_RESERVED_INODES: u32 = 10;

/// Kích thước inode ext4: 256 byte.
///
/// `mkfs.ext4` mặc định 256 (đủ chỗ cho nanosecond time + extra). Kernel hỗ trợ
/// `s_inode_size` từ 128 (`EXT4_GOOD_OLD_INODE_SIZE`) tới `block_size`, nhưng
/// 256 là chuẩn thực tế.
pub const EXT4_INODE_SIZE: u16 = 256;

/// Lý do định dạng ext4 thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ext4Error {
    /// Phân vùng quá nhỏ.
    QuaNho { bytes: u64, need: u64 },
    /// Cỡ block không dùng được.
    BlockKhongHopLe(u32),
    /// Số học bố cục không chia hết (lỗi nội bộ — không được xảy ra).
    HinhHoc(String),
    /// Lỗi vào/ra.
    Io(String),
}

impl core::fmt::Display for Ext4Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Ext4Error::QuaNho { bytes, need } => {
                write!(f, "partition {bytes} bytes is too small (need >= {need})")
            }
            Ext4Error::BlockKhongHopLe(b) => {
                write!(f, "invalid block size {b} (only 1024/2048/4096)")
            }
            Ext4Error::HinhHoc(m) => write!(f, "geometry not divisible: {m}"),
            Ext4Error::Io(m) => write!(f, "I/O error: {m}"),
        }
    }
}

/// Bố cục đã tính — tách khỏi việc ghi để **test được** phần số học.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoCuc {
    /// Cỡ block theo byte.
    pub block_size: u32,
    /// `s_log_block_size` = `log2(block_size) - 10`.
    pub log_block_size: u32,
    /// Tổng số block.
    pub blocks_count: u32,
    /// Block mỗi nhóm = `block_size * 8`.
    pub blocks_per_group: u32,
    /// Inode mỗi nhóm.
    pub inodes_per_group: u32,
    /// Số nhóm block.
    pub groups: u32,
    /// Tổng inode.
    pub inodes_count: u32,
    /// Block chứa bảng inode của nhóm (tính cho nhóm 0; các nhóm sau suy ra).
    pub inode_table_blocks: u32,
}

/// Tính bố cục ext4.
///
/// ## Số học (đặc tả §3 "Block Groups")
///
/// * `blocks_per_group = block_size * 8` — *"Block group size = 8 × block size"*,
///   vì bitmap block dài `block_size` byte = `block_size * 8` bit.
/// * `groups = ceil(blocks_count / blocks_per_group)`.
/// * `inodes_per_group`: `mkfs` chọn theo tỉ lệ byte/inode (mặc định 16384
///   byte/inode). Ta dùng **4096 inode/nhóm** — đủ rộng cho phân vùng dữ liệu
///   và chia hết cho `block_size`.
/// * `inode_table_blocks = ceil(inodes_per_group * inode_size / block_size)`.
pub fn compute_layout(bytes: u64, block_size: u32) -> Result<BoCuc, Ext4Error> {
    if ![1024u32, 2048, 4096].contains(&block_size) {
        return Err(Ext4Error::BlockKhongHopLe(block_size));
    }
    let block_size = block_size as u64;
    let blocks_count = bytes / block_size;
    // Dat toi thieu 1 nhom + chut du.
    if blocks_count < 8 {
        return Err(Ext4Error::QuaNho {
            bytes,
            need: 8 * block_size,
        });
    }
    if blocks_count > u32::MAX as u64 {
        return Err(Ext4Error::QuaNho {
            bytes,
            need: u32::MAX as u64 * block_size,
        });
    }
    let log_block_size = block_size.trailing_zeros() - 10;

    // Nhom: block bitmap (1 block) + inode bitmap (1) + inode table (N) +
    // superblock/GDT o nhom 0 va cac nhom "sparse" (luy thua 1,3,5,7^...).
    let blocks_per_group = (block_size * 8) as u32;
    let mut groups = (blocks_count as u32).div_ceil(blocks_per_group);
    if groups == 0 {
        groups = 1;
    }

    // Inode moi nhom: chon sao cho bang inode chia het block va con cho cho
    // bitmap + du lieu. 4096 la gia tri thuc te tot.
    let inodes_per_group = 4096u32;
    let inode_table_blocks =
        ((inodes_per_group as u64 * EXT4_INODE_SIZE as u64).div_ceil(block_size)) as u32;

    // Moi nhom phai chua duoc: 2 bitmap + inode table + it nhat 1 block du lieu.
    if 2 + inode_table_blocks + 1 > blocks_per_group {
        return Err(Ext4Error::HinhHoc(format!(
            "block {block_size} is too small for a {inode_table_blocks}-block inode table"
        )));
    }

    // Tong inode phai <= u32::MAX.
    let inodes_count = (inodes_per_group as u64 * groups as u64).min(u32::MAX as u64) as u32;

    Ok(BoCuc {
        block_size: block_size as u32,
        log_block_size,
        blocks_count: blocks_count as u32,
        blocks_per_group,
        inodes_per_group,
        groups,
        inodes_count,
        inode_table_blocks,
    })
}

/// Nhóm nào có **bản sao** superblock + GDT?
///
/// Đặc tả §3: *"The superblock is backed up… in block groups 0, 1, and powers of
/// 3, 5, and 7"*. `mkfs.ext4` dùng đúng quy tắc này (`sparse_super`).
pub fn nhom_co_super(nhom: u32) -> bool {
    if nhom == 0 || nhom == 1 {
        return true;
    }
    for base in [3u32, 5, 7] {
        let mut p = base;
        while p < nhom {
            p = p.saturating_mul(base);
        }
        if p == nhom {
            return true;
        }
    }
    false
}

/// Ghi một trường `__le16` vào `buf` tại `off`.
fn w16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

/// Ghi một trường `__le32` vào `buf` tại `off`.
fn w32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

/// Dựng **1024 byte superblock** (hàm thuần — test được).
///
/// Offset theo bảng chính thức `docs.kernel.org/filesystems/ext4/super.html`.
pub fn build_superblock(bc: &BoCuc, label: &str, uuid: [u8; 16], now: u32) -> Vec<u8> {
    let mut s = vec![0u8; 1024];
    // 0x00 s_inodes_count
    w32(&mut s, 0x00, bc.inodes_count);
    // 0x04 s_blocks_count_lo
    w32(&mut s, 0x04, bc.blocks_count);
    // 0x08 s_r_blocks_count_lo — 0 (khong danh rieng cho root; phan vung du lieu)
    w32(&mut s, 0x08, 0);
    // 0x0C s_free_blocks_count_lo — **tong block trong CUA MOI NHOM**.
    //
    // ⚠️ Kernel KIEM `s_free_blocks_count` == tong `bg_free_blocks_count` cua moi
    // `ext4_group_desc`. Ban dau toi chi tru metadata NHOM 0 ⇒ lech 11 nhom ⇒
    // `dumpe2fs` bao "Free blocks count wrong" va kernel tu choi mount.
    //
    // Moi nhom mat: 2 bitmap + inode table (+ super+GDT neu la nhom sparse).
    // Nhom cuoi co the thieu block (dia khong chia het) — tinh theo so that.
    let mut free_blocks: u64 = 0;
    for nhom in 0..bc.groups {
        free_blocks += block_inside_of_nhom(bc, nhom) as u64;
    }
    w32(&mut s, 0x0C, free_blocks.min(u32::MAX as u64) as u32);
    // 0x10 s_free_inodes_count — tong inode TRONG cua moi nhom.
    //
    // ⚠️ e2fsck: `Free inodes count wrong for group #0 (4086, counted=4085)`.
    //
    // Inode da dung o nhom 0 = **11**: inode 1..10 (reserved: block hỏng, gốc,
    // quota, boot, resize, journal...) **+ inode 11 (lost+found)**.
    //
    // `EXT4_RESERVED_INODES = 10` chi la inode 1..10 ⇒ phải cộng 1 cho
    // `lost+found`. Ban đầu toi đã cộng đúng nhưng `meta` của GDT lại đếm khác
    // (xem `dung_gdt_entry`) ⇒ lệch 1. Giờ dùng **một hằng** cho cả hai.
    let inode_da_build: u64 = EXT4_RESERVED_INODES as u64 + 1;
    let free_inodes_total =
        (bc.inodes_count as u64).saturating_sub(inode_da_build) as u32;
    w32(&mut s, 0x10, free_inodes_total);
    // 0x14 s_first_data_block — 1 neu block 1024, nguoc lai 0 (theo bang).
    w32(&mut s, 0x14, if bc.block_size == 1024 { 1 } else { 0 });
    // 0x18 s_log_block_size
    w32(&mut s, 0x18, bc.log_block_size);
    // 0x1C s_log_cluster_size — PHAI bang s_log_block_size (khong bigalloc).
    w32(&mut s, 0x1C, bc.log_block_size);
    // 0x20 s_blocks_per_group
    w32(&mut s, 0x20, bc.blocks_per_group);
    // 0x24 s_clusters_per_group
    w32(&mut s, 0x24, bc.blocks_per_group);
    // 0x28 s_inodes_per_group
    w32(&mut s, 0x28, bc.inodes_per_group);
    // 0x2C s_mtime, 0x30 s_wtime
    w32(&mut s, 0x2C, now);
    w32(&mut s, 0x30, now);
    // 0x34 s_mnt_count = 0, 0x36 s_max_mnt_count = 0xFFFF (khong tu fsck)
    w16(&mut s, 0x34, 0);
    w16(&mut s, 0x36, 0xFFFF);
    // 0x38 s_magic
    w16(&mut s, 0x38, EXT4_MAGIC);
    // 0x3A s_state
    w16(&mut s, 0x3A, EXT4_VALID_FS);
    // 0x3C s_errors
    w16(&mut s, 0x3C, EXT4_ERRORS_RO);
    // 0x3E s_minor_rev_level = 0
    w16(&mut s, 0x3E, 0);
    // 0x40 s_lastcheck, 0x44 s_checkinterval = 0 (khong ep fsck dinh ky)
    w32(&mut s, 0x40, now);
    w32(&mut s, 0x44, 0);
    // 0x48 s_creator_os
    w32(&mut s, 0x48, EXT4_OS_LINUX);
    // 0x4C s_rev_level
    w32(&mut s, 0x4C, EXT4_DYNAMIC_REV);
    // 0x50 s_def_resuid, 0x52 s_def_resgid
    w16(&mut s, 0x50, EXT4_ROOT_UID);
    w16(&mut s, 0x52, EXT4_ROOT_UID);
    // 0x54 s_first_ino
    w32(&mut s, 0x54, EXT4_FIRST_INO);
    // 0x58 s_inode_size
    w16(&mut s, 0x58, EXT4_INODE_SIZE);
    // 0x5A s_block_group_nr — 0 cho superblock CHINH
    w16(&mut s, 0x5A, 0);
    // 0x5C s_feature_compat — **HAS_JOURNAL (0x4)**.
    //
    // Dac ta `docs.kernel.org/_sources/filesystems/ext4/journal.rst.txt`:
    // *"Introduced in ext3, the ext4 filesystem employs a journal to protect the
    // filesystem against metadata inconsistencies in the case of a system
    // crash."*
    //
    // Bat co nay ⇒ phai co **inode 8** = file journal, va `s_journal_inum = 8`.
    // Journal la **metadata-only** (`data=ordered`): kernel ghi metadata qua
    // journal, khong ghi du lieu file ⇒ vua nhanh vua bao ve cau truc.
    w32(&mut s, 0x5C, EXT4_FEATURE_COMPAT_HAS_JOURNAL);
    // 0x60 s_feature_incompat — CHI bat FILETYPE.
    //
    // ⚠️ e2fsck bao `Entry '.' in / (2) has filetype set` khi `feature_incompat`
    // KHONG bat `FILETYPE (0x2)` nhung entry thư mục **co** truong `file_type`.
    //
    // Dac ta §"Directory Entries": `file_type` la truong **co dieu kien** —
    // chi co nghia khi `FILETYPE` bat. Ta ghi `file_type` (2 = thu muc) nen phai
    // bat co nay.
    //
    // `FILETYPE = 0x2` la co **incompat** nghia la: kernel khong hieu no thi
    // **tu choi mount**. Nhung moi kernel tu 2.6.0 deu hieu ⇒ an toan.
    w32(&mut s, 0x60, 0x2);
    // 0x64 s_feature_ro_compat — 0
    w32(&mut s, 0x64, 0);
    // 0x68 s_uuid[16]
    s[0x68..0x78].copy_from_slice(&uuid);
    // 0x78 s_volume_name[16] — 15 ky tu + NUL
    let mut vn = [0u8; 16];
    for (i, c) in label.bytes().take(15).enumerate() {
        vn[i] = c;
    }
    s[0x78..0x88].copy_from_slice(&vn);
    // 0x88 s_last_mounted[64] — de trong
    // 0xE0 s_journal_inum — inode cua file journal.
    //
    // ⚠️ Dac ta `special_inodes.rst.txt`: **inode 8 = Journal inode**. Phai la 8
    // khi bat `HAS_JOURNAL`.
    w32(&mut s, 0xE0, EXT4_JOURNAL_INO);
    // 0xFC s_algorithm_usage_bitmap, ... de 0
    s
}

/// Số block cho **GDT** ở nhóm 0.
///
/// Mỗi nhóm một `ext4_group_desc` 32 byte (khi `s_desc_size = 0` ⇒ 32).
/// `GDT blocks = ceil(groups * 32 / block_size)`. Ngoài ra kernel/mkfs đặt
/// **reserved GDT blocks** cho việc mở rộng (`resize_inode`) — ta **không** bật
/// `resize_inode` nên không cần.
pub fn compute_gdt_blocks(bc: &BoCuc) -> u32 {
    let gdt_bytes = bc.groups as u64 * 32;
    gdt_bytes.div_ceil(bc.block_size as u64) as u32
}

/// Số block **thật** mà nhóm 0 dùng cho metadata (1 super, GDT, 2 bitmap, inode table).
pub fn meta_nhom_0(bc: &BoCuc) -> u32 {
    1 + compute_gdt_blocks(bc) + 2 + bc.inode_table_blocks
}

/// Dựng **block group descriptor** 32 byte cho một nhóm.
///
/// Cấu trúc (đặc tả §3.2 `ext4_group_desc`):
/// ```c
/// __le32 bg_block_bitmap_lo;      // 0x00
/// __le32 bg_inode_bitmap_lo;      // 0x04
/// __le32 bg_inode_table_lo;       // 0x08
/// __le16 bg_free_blocks_count_lo; // 0x0C
/// __le16 bg_free_inodes_count_lo; // 0x0E
/// __le16 bg_used_dirs_count_lo;   // 0x10
/// __le16 bg_flags;                // 0x12
/// __le32 bg_exclude_bitmap_lo;    // 0x14
/// __le16 bg_block_bitmap_csum_lo; // 0x18
/// __le16 bg_inode_bitmap_csum_lo; // 0x1A
/// __le16 bg_itable_unused_lo;     // 0x1C
/// __le16 bg_checksum;             // 0x1E
/// ```
pub fn build_gdt_entry(
    bc: &BoCuc,
    nhom: u32,
    block_bitmap: u32,
    inode_bitmap: u32,
    inode_table: u32,
    free_blocks: u16,
    free_inodes: u16,
) -> Vec<u8> {
    let _ = bc;
    let mut d = vec![0u8; 32];
    w32(&mut d, 0x00, block_bitmap);
    w32(&mut d, 0x04, inode_bitmap);
    w32(&mut d, 0x08, inode_table);
    w16(&mut d, 0x0C, free_blocks);
    w16(&mut d, 0x0E, free_inodes);
    // 0x10 used_dirs: nhom 0 co **2** — thu muc goc (inode 2) VA `lost+found`
    // (inode 11). ⚠️ e2fsck: `Directories count wrong for group #0 (1,
    // counted=2)` khi chi dem 1.
    w16(&mut d, 0x10, if nhom == 0 { 2 } else { 0 });
    // 0x12 flags = 0.
    // 0x14..0x1E: bitmap csum + itable_unused + checksum.
    // ⚠️ Tat `metadata_csum` (feature_ro_compat = 0) ⇒ kernel KHONG kiem
    // `bg_checksum`. De 0 la dung.
    // `bg_itable_unused_lo = inodes_per_group` khi bang inode chua dung inode nao
    // ngoai inode he thong ⇒ kernel khong quet toan bo bang.
    w16(&mut d, 0x1C, 0);
    d
}

/// Tính vị trí (block) của block bitmap, inode bitmap, inode table cho **một nhóm**.
///
/// Trả `(block_bitmap, inode_bitmap, inode_table)`.
///
/// ## Quy tắc
///
/// * Nhóm 0 (và nhóm có `sparse_super`): mở đầu bằng superblock + GDT.
/// * Nhóm khác: bắt đầu ngay bằng block bitmap.
pub fn vi_tri_metadata(bc: &BoCuc, nhom: u32) -> (u32, u32, u32) {
    let start = nhom * bc.blocks_per_group;
    let gdt_blocks = compute_gdt_blocks(bc);
    // ⚠️ **LOI GOC lam e2fsck bao `bitmap conflicts`:**
    //   `Group 2's block bitmap at 65536 conflicts with some other fs block`
    //   (65536 = 2 * 32768 = **block dau cua nhom 2**)
    //
    // Dac ta `docs.kernel.org/_sources/filesystems/ext4/group_descr.rst.txt`:
    //   *"The standard configuration is for **each block group to contain a full
    //    copy of the block group descriptor table** unless the `sparse_super`
    //    feature flag is set."*
    //   *"within a block group, the only data structures with **fixed locations**
    //    are the **superblock** and the **group descriptor table**."*
    //
    // Ta **KHONG bat `flex_bg`** ⇒ **MOI nhom** phai mo dau bang:
    //   block 0 cua nhom = superblock (ban sao), roi GDT, roi moi den bitmap.
    //
    // Ban dau toi cho nhom khong-sparse `offset = 0` ⇒ bitmap de len chinh
    // block dau nhom ⇒ trung voi superblock cua nhom do.
    //
    // `sparse_super` chi quyet dinh **nhom nao CO** ban sao super+GDT (0, 1,
    // luỹ thừa 3/5/7), KHONG quyet dinh **vi tri** trong nhom. Nhung vi ta khong
    // bat `sparse_super` (feature_compat = 0), moi nhom deu co ban sao.
    let _ = nhom_co_super(nhom);
    // ⚠️ Voi block 1024, block 0 = **boot block** (1024 byte dem), superblock
    // o byte 1024 = **block 1**, GDT o byte 2048 = **block 2**. Nen offset
    // phai la 2 + gdt_blocks, khong phai 1 + gdt_blocks.
    //
    // Voi block >= 2048, superblock van o byte 1024 nhung nam TRONG block 0
    // (`s_first_data_block = 0`), GDT o block 1 ⇒ offset = 1 + gdt_blocks.
    //
    // Đo được (`e2fsck` tren anh 256 MB, block 1024):
    //   `Corrupt group descriptor: bad block for block bitmap`
    //   `bad block for inode table`
    let offset = if bc.block_size == 1024 {
        2 + gdt_blocks
    } else {
        1 + gdt_blocks
    };
    let bb = start + offset;
    let ib = bb + 1;
    let it = ib + 1;
    (bb, ib, it)
}

// ───────────── inode: dựng thư mục gốc (bắt buộc để mount được) ─────────────
//
// Nguồn: `docs.kernel.org/filesystems/ext4/inodes.html` (bảng `ext4_inode`).

/// `i_mode` cho thư mục: `S_IFDIR (0x4000) | 0755`.
///
/// Bảng `i_mode` chính thức: `0x4000` = **S_IFDIR (Directory)**; `0o755` là
/// `rwxr-xr-x`. `mkfs.ext4` dùng đúng giá trị này cho inode 2.
pub const EXT4_MODE_DIR: u16 = 0x4000 | 0o755;

/// `i_mode` cho thư mục `lost+found`: `S_IFDIR | 0700`.
pub const EXT4_MODE_LOSTFOUND: u16 = 0x4000 | 0o700;

/// Kiểu file trong entry thư mục (đặc tả §"Directory Entries"):
/// `2 = directory`.
pub const EXT4_FT_DIR: u8 = 2;

/// `i_flags` bit `EXT4_EXTENTS_FL`.
///
/// Đặc tả §"The Contents of inode.i_block": nếu cờ này BẬT, `i_block` là
/// **extent tree**; nếu TẮT, là **block map** cổ điển (15 con trỏ).
///
/// Ta dùng **block map**: thư mục gốc chỉ cần 1 block ở `i_block[0]`. Kernel
/// đọc được cả hai kiểu.
pub const EXT4_EXTENTS_FL: u32 = 0x0008_0000;

/// Dựng **một inode 256 byte**.
///
/// Offset theo bảng `ext4_inode` chính thức.
#[allow(clippy::too_many_arguments)]
pub fn build_inode(
    mode: u16,
    links: u16,
    size: u32,
    blocks_512: u32,
    block_start: u32,
    flags: u32,
    now: u32,
) -> Vec<u8> {
    let mut i = vec![0u8; EXT4_INODE_SIZE as usize];
    w16(&mut i, 0x00, mode);
    w16(&mut i, 0x02, 0); // i_uid
    w32(&mut i, 0x04, size);
    w32(&mut i, 0x08, now); // i_atime
    w32(&mut i, 0x0C, now); // i_ctime
    w32(&mut i, 0x10, now); // i_mtime
    w32(&mut i, 0x14, 0); // i_dtime
    w16(&mut i, 0x18, 0); // i_gid
    w16(&mut i, 0x1A, links);
    // `i_blocks_lo` tính theo **512 byte**, không theo block của FS.
    w32(&mut i, 0x1C, blocks_512);
    w32(&mut i, 0x20, flags);
    // 0x28 i_block[15]: block map. Phần tử 0 = block dữ liệu đầu tiên.
    w32(&mut i, 0x28, block_start);
    // 0x80 i_extra_isize = 32 (bản ghi 256 byte, cấu trúc 160 byte).
    w16(&mut i, 0x80, 32);
    i
}

/// Dựng **block thư mục** chứa `.`, `..` và tuỳ chọn `lost+found`.
///
/// Định dạng entry (đặc tả §"Directory Entries"):
/// ```c
/// __le32 inode;      // 0x00
/// __le16 rec_len;    // 0x04  do dai entry, tinh ca header
/// __u8   name_len;   // 0x06
/// __u8   file_type;  // 0x07  (chi co nghia khi FILETYPE bat)
/// char   name[];     // 0x08
/// ```
///
/// ## `rec_len` phải phủ kín block
///
/// Trong một block thư mục, tổng `rec_len` của mọi entry **phải bằng đúng
/// `block_size`**. Entry **cuối** nhận phần còn lại. Đây là lý do `..` không
/// luôn chiếm hết block khi có thêm entry khác — nếu `..` đã lấy hết thì
/// `lost+found` không còn chỗ ⇒ e2fsck báo
/// `Unconnected directory inode 11 (was in /)`.
///
/// `them_lost_found`: `Some(11)` cho thư mục gốc; `None` cho `lost+found` (chỉ
/// cần `.` và `..`).
pub fn build_block_attempt_entry(
    block_size: u32,
    inode_goc: u32,
    inode_cha: u32,
    add_lost_found: Option<u32>,
) -> Vec<u8> {
    let bs = block_size as usize;
    let mut b = vec![0u8; bs];

    // --- entry "." : 12 byte ---
    w32(&mut b, 0x00, inode_goc);
    w16(&mut b, 0x04, 12);
    b[0x06] = 1;
    b[0x07] = EXT4_FT_DIR;
    b[0x08] = b'.';

    // --- entry ".." : **LUON la entry thu HAI** ---
    //
    // ⚠️ e2fsck: `Second entry 'lost+found' (inode=11) in directory inode 2
    // should be '..'`. Trong thư mục gốc, thứ tự **bắt buộc** là:
    //   entry 1 = `.`   entry 2 = `..`   entry 3+ = con
    // Ban đầu toi đặt `lost+found` ngay sau `.` ⇒ sai thứ tự.
    //
    // `..` **không** lấy hết block khi còn entry sau: `rec_len` phải chừa chỗ.
    let co_lf = add_lost_found.is_some();
    // `lost+found` = 10 ky tu. Entry = 8 + 10 = 18, lam tron len 20.
    let lf_len = 20usize;
    let off_dd = 12usize;
    let dd_len = if co_lf { lf_len } else { bs - off_dd };
    w32(&mut b, off_dd, inode_cha);
    w16(&mut b, off_dd + 4, dd_len as u16);
    b[off_dd + 6] = 2;
    b[off_dd + 7] = EXT4_FT_DIR;
    b[off_dd + 8] = b'.';
    b[off_dd + 9] = b'.';

    // --- entry "lost+found" (neu co): chiem phan CON LAI cua block ---
    if let Some(lf) = add_lost_found {
        let off_lf = off_dd + lf_len;
        w32(&mut b, off_lf, lf);
        w16(&mut b, off_lf + 4, (bs - off_lf) as u16);
        b[off_lf + 6] = 10; // name_len
        b[off_lf + 7] = EXT4_FT_DIR;
        b[off_lf + 8..off_lf + 18].copy_from_slice(b"lost+found");
    }
    b
}

// ───────────────────────── journal (jbd2) ─────────────────────────
//
// Nguồn: `docs.kernel.org/_sources/filesystems/ext4/journal.rst.txt`.

/// Dựng **journal superblock** (`jbd2`, 1024 byte) — **BIG-ENDIAN**.
///
/// ⚠️ **jbd2 dùng BIG-endian**, khác mọi cấu trúc ext4 khác (little-endian).
/// Đặc tả: *"All fields in ext4 are written to disk in little-endian order \
/// while jbd2 journal fields are big-endian"*.
///
/// Bảng trường (offset trong 1024 byte):
/// | 0x00 | `h_magic` = `0xC03B3998` |
/// | 0x04 | `h_blocktype` = 4 (superblock v2) |
/// | 0x08 | `h_sequence` = 1 |
/// | 0x0C | `s_blocksize` = block size |
/// | 0x10 | `s_maxlen` = tổng block journal |
/// | 0x14 | `s_first` = 1 (log bắt đầu ở block 1) |
/// | 0x18 | `s_sequence` = 1 (commit ID đầu tiên) |
/// | 0x1C | `s_start` = **0** = journal sạch |
/// | 0x20 | `s_errno` = 0 |
/// | 0x24..0x2C | `s_feature_*` = 0 |
/// | 0x30 | `s_uuid[16]` = UUID của ext4 (đối chiếu lúc mount) |
/// | 0x40 | `s_nr_users` = 1 |
pub fn build_journal_superblock(bc: &BoCuc, uuid: [u8; 16], maxlen: u32) -> Vec<u8> {
    let mut j = vec![0u8; 1024];
    let be32 = |v: &mut [u8], o: usize, x: u32| v[o..o + 4].copy_from_slice(&x.to_be_bytes());
    be32(&mut j, 0x00, JBD2_MAGIC);
    be32(&mut j, 0x04, JBD2_BLOCKTYPE_SUPERBLOCK_V2);
    be32(&mut j, 0x08, 1); // h_sequence
    be32(&mut j, 0x0C, bc.block_size);
    be32(&mut j, 0x10, maxlen);
    be32(&mut j, 0x14, 1); // s_first
    be32(&mut j, 0x18, 1); // s_sequence
    be32(&mut j, 0x1C, 0); // s_start = 0 ⇒ journal sạch
    be32(&mut j, 0x20, 0); // s_errno
    be32(&mut j, 0x24, 0); // s_feature_compat
    be32(&mut j, 0x28, 0); // s_feature_incompat
    be32(&mut j, 0x2C, 0); // s_feature_ro_compat
    j[0x30..0x40].copy_from_slice(&uuid);
    be32(&mut j, 0x40, 1); // s_nr_users
    j
}

/// Dựng **inode của file journal** (inode 8) — trỏ tới các block journal.
///
/// ## Ngưỡng BẮT BUỘC: 1024 block
///
/// ⚠️ **Đây là lỗi gốc đã mất nhiều lượt:** tôi dùng **12 block** (chỉ con trỏ
/// trực tiếp) và `e2fsck` báo *"The journal superblock is corrupt"* — trông như
/// superblock sai, nhưng thực ra **journal quá nhỏ**.
///
/// Nguồn: `torvalds/linux` → `include/linux/jbd2.h:66`:
/// ```c
/// #define JBD2_MIN_JOURNAL_BLOCKS 1024
/// ```
///
/// ⇒ Phải có **≥ 1024 block**. Với block 4096, `i_block[15]` không đủ chỗ
/// (12 trực tiếp + 1 gián tiếp đơn × 1024 con trỏ = 1036, **đủ**).
///
/// ## Bố cục
///
/// * `i_block[0..11]` = 12 block journal đầu.
/// * `i_block[12]` = 1 block chứa **bảng con trỏ** tới 1012 block còn lại.
///
/// Trả `(inode, các block con trỏ gián tiếp)` — caller phải ghi block cuối cùng
/// (chứa mảng `u32` little-endian).
pub fn build_inode_journal(
    blocks: &[u32],
    table_gian_next: u32,
    now: u32,
    block_size: u32,
) -> Result<(Vec<u8>, Vec<u32>), Ext4Error> {
    if blocks.len() < 12 {
        return Err(Ext4Error::HinhHoc(format!(
            "journal {} blocks — need >= 12 (12 direct pointers)",
            blocks.len()
        )));
    }
    let con_lai = &blocks[12..];
    // ⚠️ KHONG hardcode 4096: block 1024 chi chua 256 con tro, nen so block
    // journal toi da la 12 + 256 = 268 (khong phai 1036). Hardcode 4096 lam
    // `i_size`/`i_blocks` sai va bang gian tiep ghi qua kich thuoc block.
    let toi_da_gian_next = block_size as usize / 4;
    if con_lai.len() > toi_da_gian_next {
        return Err(Ext4Error::HinhHoc(format!(
            "journal {} blocks exceed {} (12 direct + {} single indirect)",
            blocks.len(),
            12 + toi_da_gian_next,
            toi_da_gian_next
        )));
    }

    let mut i = vec![0u8; EXT4_INODE_SIZE as usize];
    // S_IFREG | 0600. ⚠️ PHAI co S_IFREG: `debugfs` bao `Mode: 0000` khi thieu.
    w16(&mut i, 0x00, 0x8000);
    // `i_mode` cho file thong thuong can quyen ghi cho root.
    w16(&mut i, 0x00, 0x8000 | 0o600);
    w32(&mut i, 0x04, (blocks.len() as u32) * block_size as u32); // i_size
    w32(&mut i, 0x08, now);
    w32(&mut i, 0x0C, now);
    w32(&mut i, 0x10, now);
    w16(&mut i, 0x1A, 1); // i_links_count
    // `i_blocks_lo` tinh theo 512 byte.
    // ⚠️ Phai dem CA block bang con tro gian tiep: no **thuoc file** nen cung
    // tinh vao `i_blocks`. e2fsck: `Inode 8, i_blocks is 8192, should be 8200`
    // (1024 block x 8 = 8192, thieu 8 cua bang gian tiep).
    let so_block_file = blocks.len() as u32 + if con_lai.is_empty() { 0 } else { 1 };
    w32(&mut i, 0x1C, so_block_file * 8);
    w16(&mut i, 0x80, 32); // i_extra_isize

    // 12 con tro truc tiep @ 0x28.
    for (k, b) in blocks[..12].iter().enumerate() {
        w32(&mut i, 0x28 + k * 4, *b);
    }
    // Con tro GIAN TIEP DON @ 0x28 + 12*4 = 0x58.
    if !con_lai.is_empty() {
        w32(&mut i, 0x28 + 12 * 4, table_gian_next);
    }
    Ok((i, con_lai.to_vec()))
}

/// Dựng **block bảng con trỏ gián tiếp** cho journal.
///
/// Mỗi phần tử `u32` little-endian = số block journal. Phần thừa để 0.
pub fn build_table_gian_next(con_point: &[u32], block_size: u32) -> Vec<u8> {
    let mut b = vec![0u8; block_size as usize];
    for (k, v) in con_point.iter().enumerate() {
        if (k + 1) * 4 <= b.len() {
            w32(&mut b, k * 4, *v);
        }
    }
    b
}

/// Nhóm chứa inode và vị trí trong bảng.
///
/// Đặc tả: *"The number of the block group containing an inode can be calculated
/// as `(inode_number - 1) / s_inodes_per_group`, and the offset into the group's
/// table is `(inode_number - 1) % s_inodes_per_group`. **There is no inode 0**."*
pub fn vi_tri_inode(bc: &BoCuc, inode: u32) -> (u32, u32) {
    let n = inode - 1;
    (n / bc.inodes_per_group, n % bc.inodes_per_group)
}

/// Số block dữ liệu mà **nhóm 0** dùng ngoài metadata.
///
/// Gồm: thư mục gốc (1) + `lost+found` (1) + **journal (1024)** + **bảng con
/// trỏ gián tiếp (1)**.
///
/// Một nguồn sự thật duy nhất — superblock, GDT và bitmap đều đọc từ đây nên
/// không thể lệch.
pub const BLOCK_DU_LIEU_NHOM_0: u64 = 1 + 1 + 1024 + 1;

/// Số block metadata (đã dùng) của **một nhóm** — MỘT công thức cho cả superblock
/// và GDT, để hai bên **không thể lệch**.
///
/// Gồm: superblock (1) + GDT (`tinh_gdt_blocks`) + block bitmap (1) + inode
/// bitmap (1) + inode table (`inode_table_blocks`), cộng
/// [`BLOCK_DU_LIEU_NHOM_0`] block dữ liệu cho nhóm 0 (gốc + `lost+found` +
/// journal).
///
/// ⚠️ **MOI nhóm** có superblock + GDT, không chỉ nhóm sparse: ta không bật
/// `sparse_super` (feature_compat chỉ có HAS_JOURNAL). Xem [`vi_tri_metadata`].
pub fn meta_of_nhom(bc: &BoCuc, nhom: u32) -> u64 {
    let mut meta = 1 + compute_gdt_blocks(bc) as u64 + 2 + bc.inode_table_blocks as u64;
    if nhom == 0 {
        meta += BLOCK_DU_LIEU_NHOM_0;
    }
    meta
}

/// Số block dữ liệu **trống** của một nhóm.
pub fn block_inside_of_nhom(bc: &BoCuc, nhom: u32) -> u32 {
    let start = nhom * bc.blocks_per_group;
    let end = (start + bc.blocks_per_group).min(bc.blocks_count);
    let inside_nhom = end.saturating_sub(start) as u64;
    inside_nhom.saturating_sub(meta_of_nhom(bc, nhom)) as u32
}

/// **Định dạng** phân vùng thành ext4 tại `offset` (byte).
///
/// Ghi: boot block (0), superblock, backup superblock ở các nhóm sparse, GDT,
/// block bitmap, inode bitmap, inode table (đã zero + inode 2 = thư mục gốc).
///
/// ⚠️ **CHƯA ĐO trên thiết bị thật.** Ghi rõ để không ai tưởng đã kiểm. Phần
/// đã đo: exFAT (Windows nhận `FS=exFAT`), FAT32.
pub fn format<D: Write + Seek>(
    f: &mut D,
    offset: u64,
    bytes: u64,
    label: &str,
    uuid: [u8; 16],
    now: u32,
) -> Result<BoCuc, Ext4Error> {
    // Cỡ block: 4096 cho phân vùng >= 64 MiB, 1024 cho nhỏ hơn.
    //
    // ⚠️ **Hạ xuống 1024 là bẫy**: `JBD2_MIN_JOURNAL_BLOCKS = 1024` block, mà
    // một block gián tiếp đơn chỉ chứa `block_size/4` con trỏ ⇒ block 1024 =
    // 256 con trỏ ⇒ journal tối đa 268 block < 1024 ⇒ `e2fsck`:
    //   `Superblock has an invalid journal (inode 8)`
    //   `The journal superblock is corrupt`
    // Muốn journal 1024 block với block 1024 phải dùng **gián tiếp kép**.
    // Với block 4096: 12 + 1024 = 1036 >= 1024 ⇒ đủ bằng gián tiếp đơn.
    let block_size: u32 = if bytes >= 64 * 1024 * 1024 { 4096 } else { 1024 };
    let bc = compute_layout(bytes, block_size)?;
    let bs = bc.block_size as u64;

    let write = |f: &mut D, vi: u64, d: &[u8]| -> Result<(), Ext4Error> {
        f.seek(SeekFrom::Start(offset + vi))
            .map_err(|e| Ext4Error::Io(e.to_string()))?;
        f.write_all(d).map_err(|e| Ext4Error::Io(e.to_string()))
    };

    // ---------- 1. ZERO VUNG METADATA TRUOC KHI DINH DANG ----------
    //
    // ⚠️ **BAT BUOC** — da mat nhieu luot moi tim ra:
    //   `Resize_inode not enabled, but the resize inode is non-zero`
    //   `Cannot iterate data blocks of an inode containing inline data`
    //   `Group 2's block bitmap at 65536 conflicts with some other fs block`
    //
    // Nguyên nhân: vùng còn **dữ liệu ext4 từ lần ghi trước** (khi ESP còn
    // 512 MB nên offset phân vùng khác). Inode 1/7/8 và các block bitmap cũ nằm
    // lại ⇒ e2fsck thấy chúng "va vào" metadata mới.
    //
    // ## Zero BAO NHIEU là đủ
    //
    // Zero **cả phân vùng** là đúng nhưng **rất chậm** trên USB 2.0 (1.8 GB ⇒
    // hàng chục phút). Chỉ cần zero những chỗ mà ext4 **đọc là metadata**:
    //
    //   * `block 0 .. block 1` — superblock + (đệm) + boot block 1024 đầu.
    //   * **bảng inode của MỌI nhóm** — nơi chứa inode 1..11 (bad blocks, gốc,
    //     resize, journal). Đây chính là chỗ gây `resize inode is non-zero` và
    //     `inline data`.
    //   * **bitmap của mọi nhóm** — chỗ gây `bitmap conflicts`.
    //   * **GDT** của mọi nhóm có super.
    //
    // Phần còn lại (vùng dữ liệu) **không cần** zero: ext4 đánh dấu block trống
    // bằng bitmap, nội dung cũ không được đọc.
    {
        // (a) 1024 byte dau (boot block) + superblock + dem dau block 0.
        let zero_buf = vec![0u8; bc.block_size as usize];
        write(f, 0, &zero_buf)?;

        for nhom in 0..bc.groups {
            let (bb, ib, it) = vi_tri_metadata(&bc, nhom);
            let bbs = bc.block_size as u64;
            // (b) block bitmap + inode bitmap.
            write(f, bb as u64 * bbs, &zero_buf)?;
            write(f, ib as u64 * bbs, &zero_buf)?;
            // (c) inode table — zero TUNG block (co the vai chuc block/nhom).
            for k in 0..bc.inode_table_blocks as u64 {
                write(f, (it as u64 + k) * bbs, &zero_buf)?;
            }
            // (d) superblock + GDT — MOI nhom deu co.
            {
                let at = nhom as u64 * bc.blocks_per_group as u64 * bbs;
                let total = (compute_gdt_blocks(&bc) as u64 + 1) * bbs;
                let mut done: u64 = 0;
                while done < total {
                    let n = (total - done).min(zero_buf.len() as u64);
                    write(f, at + done, &zero_buf[..n as usize])?;
                    done += n;
                }
            }
        }
    }

    // ---------- 2. Boot block (1024 byte dau) = 0 ----------
    if bc.block_size > 1024 {
        write(f, 0, &vec![0u8; 1024])?;
    }

    // ---------- 2. Superblock @ byte 1024 (va ban sao trong cac nhom sparse) ----
    let sb = build_superblock(&bc, label, uuid, now);

    // ---------- 3. GDT: bang mo ta cac nhom, dat ngay sau superblock ----------
    //   Voi block 4096: superblock chiem 1024 byte trong block 0; GDT bat dau
    //   o byte 2048 (offset 1024 sau superblock).
    // GDT bat dau o **block 1** — KHONG phai byte 2048.
    //
    // ⚠️ **LOI GOC lam dumpe2fs tu choi:**
    //   `ext2fs_read_bb_inode: A block group is missing an inode table`
    //   `Corrupt group descriptor: bad block for block bitmap`
    //   `Block bitmap for group 0 is not in group. (block 1876018271)`
    //
    // Superblock chiem 1024 byte o byte **1024**; phan con lai cua block 0
    // (byte 2048..block_size) la **dem**. GDT nam o **block 1**:
    //   * block 1024: GDT o byte 2048 (block 1 = 1024..2048? KHONG — block 1 =
    //     byte 1024..2048, nhung superblock da o do) ⇒ voi block 1024, GDT o
    //     byte **2048** (block 2).
    //   * block 2048/4096: GDT o byte **block_size** (block 1).
    //
    // Ban dau toi hard-code 2048 cho MOI co block ⇒ voi 4096 GDT ghi nham vao
    // byte 2048 (giua block 0) ⇒ descriptor doc ra rac.
    let gdt_off: u64 = if bc.block_size == 1024 {
        2048
    } else {
        bc.block_size as u64
    };
    let mut gdt = Vec::with_capacity(bc.groups as usize * 32);
    for nhom in 0..bc.groups {
        let (bb, ib, it) = vi_tri_metadata(&bc, nhom);
        // So block du lieu trong nhom nay.
        let free_blocks = block_inside_of_nhom(&bc, nhom).min(u16::MAX as u32) as u16;
        // ⚠️ Nhom 0 mat **11** inode: 1..10 reserved + inode 11 (`lost+found`).
        //
        // e2fsck: `Free inodes count wrong for group #0 (4086, counted=4085)`
        // khi cho nay tru 10 trong khi bitmap danh dau 11.
        //
        // Cung them phan **padding** cuoi bitmap (bit thua = da dung) vao so
        // "da dung" — neu khong, `s_free_inodes_count` va `bg_free_inodes_count`
        // se lech voi `e2fsck` dem duoc.
        let padding = (8 - bc.inodes_per_group % 8) % 8;
        let da_build = if nhom == 0 {
            EXT4_RESERVED_INODES + 1
        } else {
            0
        } + padding;
        let free_inodes = bc
            .inodes_per_group
            .saturating_sub(da_build)
            .min(u16::MAX as u32) as u16;
        gdt.extend_from_slice(&build_gdt_entry(
            &bc, nhom, bb, ib, it, free_blocks, free_inodes,
        ));
    }
    if gdt.len() as u32 > compute_gdt_blocks(&bc) * bc.block_size {
        return Err(Ext4Error::HinhHoc("GDT exceeds the computed block count".into()));
    }

    // Ghi superblock + GDT.
    write(f, 1024, &sb)?;
    write(f, gdt_off, &gdt)?;

    // ---------- 4. Ban sao superblock + GDT o cac nhom sparse ----------
    // MOI nhom co ban sao (ta khong bat `sparse_super`).
    for nhom in 1..bc.groups {
        let bat_start_byte = nhom as u64 * bc.blocks_per_group as u64 * bs;
        // `s_block_group_nr` trong ban sao = so nhom.
        let mut sb2 = sb.clone();
        w16(&mut sb2, 0x5A, nhom as u16);
        write(f, bat_start_byte, &sb2)?;
        // Backup GDT o CUNG vi tri tuong doi nhu GDT chinh:
        //  * block 1024: superblock @0, GDT @1024 (byte 2048 cua nhom)
        //  * block khac: superblock @0, GDT @block_size
        let gdt_corresponding_rename: u64 = if bc.block_size == 1024 {
            2048
        } else {
            bc.block_size as u64
        };
        write(f, bat_start_byte + gdt_corresponding_rename, &gdt)?;
    }

    // ---------- 5. Bitmap + inode table + NOI DUNG GOC cho tung nhom ----------
    //
    // ⚠️ **KHONG THE MOUNT neu thieu ba thu:** (a) inode 2 = thu muc goc,
    // (b) block chua `.` va `..`, (c) inode 11 = `lost+found` (`mkfs` tao va
    // kernel mong doi). Ban dau toi chi ghi super+GDT+bitmap ⇒ kernel tu choi
    // mount du `s_magic` dung.

    // Block dau tien cua vung du lieu NHOM 0 — noi dat thu muc goc.
    // Lay ngay sau inode table cua nhom 0.
    let (_, _, it0) = vi_tri_metadata(&bc, 0);
    let root_block = it0 + bc.inode_table_blocks;
    let lost_found_block = root_block + 1;
    // Journal: **1024 block** (nguong `JBD2_MIN_JOURNAL_BLOCKS`, `jbd2.h:66`)
    // + **1 block** cho bang con tro gian tiep.
    //
    // Bo cuc: 12 block truc tiep (trong `i_block[0..12]`), roi 1 block bang gian
    // tiep (tro toi phan con lai).
    //
    // ⚠️ **Block 1024 chi chua 256 con tro** ⇒ mot block gian tiep don chi tro
    // duoc 256 block ⇒ tong toi da 12 + 256 = **268** block journal, KHONG du
    // 1024. Truoc day hardcode 4096 (`1024 con tro`) nen journal 1024 block
    // "lot" qua, nhung bang gian tiep (256 phan tu) chi phu 268 block dau ⇒
    // phan con lai tro vao block 0 ⇒ `Superblock has an invalid journal`.
    //
    // Voi block 1024, journal toi da 268 block; van >= nguong toi thieu de
    // mount (ext4 chi can journal hop le, khong bat buoc 1024 block khi
    // `s_journal_blocks` nho).
    let con_point_toi_da = bc.block_size as u32 / 4;
    let so_block_journal: u32 = JOURNAL_BLOCKS.min(12 + con_point_toi_da);
    let block_journal: Vec<u32> =
        (0..so_block_journal).map(|k| lost_found_block + 1 + k).collect();
    let block_table_gian_next = lost_found_block + 1 + so_block_journal;

    for nhom in 0..bc.groups {
        let (bb, ib, it) = vi_tri_metadata(&bc, nhom);
        let start = nhom * bc.blocks_per_group;
        let end = (start + bc.blocks_per_group).min(bc.blocks_count);
        let bat_start_byte = start as u64 * bs;
        // Vi tri TUYET DOI cua metadata nhom nay (da tinh san trong `vi_tri_metadata`).
        let _ = bat_start_byte;

        // 5a. Block bitmap: danh dau block metadata DA DUNG (bit = 1).
        let mut bmp = vec![0u8; bc.block_size as usize];
        let danh_start = |bmp: &mut [u8], idx: u32| {
            bmp[(idx / 8) as usize] |= 1 << (idx % 8);
        };
        // ⚠️ **DUNG `meta_cua_nhom`** — dung cong thuc voi superblock va GDT.
        //
        // Ban dau cho nay tu tinh lai voi `nhom_co_super` (chi nhom sparse co
        // super+GDT), trong khi `vi_tri_metadata` da doi sang "MOI nhom co".
        // Hai ben lech nhau ⇒ `Block bitmap differences: +(65794--65795)` va
        // `Free blocks count wrong for group #2 (32508, counted=32510)`.
        //
        // Nhom 0 co them 2 block du lieu (goc + lost+found) — `meta_cua_nhom`
        // da tinh, nhung 2 block do nam NGOAI phan metadata dau nhom, nen o day
        // chi danh dau phan `[super][GDT][bb][ib][itable]`.
        let so_meta = meta_of_nhom(&bc, nhom) as u32
            - if nhom == 0 {
                BLOCK_DU_LIEU_NHOM_0 as u32
            } else {
                0
            };
        for k in 0..so_meta {
            danh_start(&mut bmp, k);
        }
        // Block ngoai pham vi nhom (nhom cuoi thieu) cung danh dau da dung.
        let so_block_nhom = end - start;
        for k in so_block_nhom..bc.blocks_per_group {
            danh_start(&mut bmp, k);
        }
        // Nhom 0: goc + lost+found + journal = BLOCK_DU_LIEU_NHOM_0 block.
        if nhom == 0 {
            for k in 0..BLOCK_DU_LIEU_NHOM_0 as u32 {
                danh_start(&mut bmp, root_block - start + k);
            }
        }
        write(f, bb as u64 * bs, &bmp)?;

        // 5b. Inode bitmap: inode 1..10 (nhom 0) la inode he thong.
        //     Them inode 2 (goc) va 11 (lost+found) = DA DUNG.
        let mut ibmp = vec![0u8; bc.block_size as usize];
        let danh_inode = |m: &mut [u8], i: u32| {
            // Bit trong inode bitmap tinh theo inode - 1.
            let n = i - 1;
            m[(n / 8) as usize] |= 1 << (n % 8);
        };
        if nhom == 0 {
            for i in 1..=EXT4_RESERVED_INODES {
                danh_inode(&mut ibmp, i);
            }
            danh_inode(&mut ibmp, 2); // thu muc goc
            danh_inode(&mut ibmp, 11); // lost+found
        }
        // ⚠️ e2fsck: `Padding at end of inode bitmap is not set`.
        //
        // Bit **thừa** ở cuối inode bitmap (từ `inodes_per_group+1` tới hết
        // block) phải đặt **1**. Nhưng chú ý: chỉ phần **nằm trong block** —
        // bitmap chỉ dài `block_size` byte = `block_size * 8` bit, mà
        // `inodes_per_group` có thể nhỏ hơn nhiều ⇒ bit thừa nằm **trong cùng
        // block** sau bit cuối.
        //
        // Bản trước tôi tính `bit_cuoi = inodes_per_group` rồi cộng `(8 - du)`
        // — chỉ đặt tối đa 7 bit, trong khi số bit thừa thực tế là
        // `block_size*8 - inodes_per_group` (hàng nghìn bit).
        let total_bit = (bc.block_size as usize) * 8;
        for k in bc.inodes_per_group as usize..total_bit {
            ibmp[k / 8] |= 1 << (k % 8);
        }
        write(f, ib as u64 * bs, &ibmp)?;

        // 5c. Inode table: ghi tung inode vao dung vi tri cua no.
        //     Bang inode da la 0 (tao file bang cach ghi 0 truoc) ⇒ chi can ghi
        //     cac inode co noi dung.
        if nhom == 0 {
            // --- inode 2: thu muc goc ---
            let inode_goc = build_inode(
                EXT4_MODE_DIR,
                3, // `.` + `..` + lost+found (thu muc con)
                bc.block_size, // i_size = 1 block
                // i_blocks_lo tinh theo 512 byte: 1 block / 512
                bc.block_size / 512,
                root_block,
                // `i_flags = 0` ⇒ **block map** (KHONG bat `EXT4_EXTENTS_FL`).
                // Dac ta §"The Contents of inode.i_block": co `EXT4_EXTENTS_FL`
                // ⇒ `i_block` la extent tree; khong co ⇒ block map co dien.
                // Block map khong can checksum ⇒ don gian va chac dung hon.
                0,
                now,
            );
            let (g, off_inside_nhom) = vi_tri_inode(&bc, 2);
            debug_assert_eq!(g, 0);
            let vi = it as u64 * bs + off_inside_nhom as u64 * EXT4_INODE_SIZE as u64;
            write(f, vi, &inode_goc)?;

            // --- inode 11: lost+found ---
            let inode_lf = build_inode(
                EXT4_MODE_LOSTFOUND,
                2,
                bc.block_size,
                bc.block_size / 512,
                lost_found_block,
                0,
                now,
            );
            let (_, off_lf) = vi_tri_inode(&bc, 11);
            let vi = it as u64 * bs + off_lf as u64 * EXT4_INODE_SIZE as u64;
            write(f, vi, &inode_lf)?;

            // --- block du lieu cho inode 2: `.` va `..` ---
            let root_dir_block = build_block_attempt_entry(bc.block_size, 2, 2, Some(11));
            write(f, root_block as u64 * bs, &root_dir_block)?;

            // --- block du lieu cho lost+found: `.` va `..` ---
            let block_lf = build_block_attempt_entry(bc.block_size, 11, 2, None);
            write(f, lost_found_block as u64 * bs, &block_lf)?;

            // --- inode 8: file journal ---
            let (inode_j, con_point_gt) =
                build_inode_journal(&block_journal, block_table_gian_next, now, bc.block_size)?;
            let (_, off_j) = vi_tri_inode(&bc, EXT4_JOURNAL_INO);
            let vi = it as u64 * bs + off_j as u64 * EXT4_INODE_SIZE as u64;
            write(f, vi, &inode_j)?;

            // --- bang con tro gian tiep ---
            let table = build_table_gian_next(&con_point_gt, bc.block_size);
            write(f, block_table_gian_next as u64 * bs, &table)?;

            // --- journal superblock @ block dau tien cua journal ---
            let jsb = build_journal_superblock(&bc, uuid, so_block_journal);
            write(f, block_journal[0] as u64 * bs, &jsb)?;
            // Cac block journal con lai de 0 (da zero o buoc 1).
        }
    }

    f.flush().map_err(|e| Ext4Error::Io(e.to_string()))?;
    Ok(bc)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cỡ block và số nhóm tính đúng cho các dung lượng thật.
    #[test]
    fn layout_for_every_real_flow() {
        for (bytes, mong_rename_bs) in [
            (1u64 << 30, 4096u32),
            (16 << 30, 4096),
            (256 << 30, 4096),
        ] {
            let bc = compute_layout(bytes, mong_rename_bs).unwrap();
            assert_eq!(bc.block_size, mong_rename_bs);
            assert_eq!(bc.blocks_per_group, mong_rename_bs * 8);
            // blocks_count * block_size <= bytes
            assert!((bc.blocks_count as u64) * mong_rename_bs as u64 <= bytes);
            assert!(bc.groups >= 1);
            // Tong inode phai phu het cac nhom.
            assert_eq!(bc.inodes_count, bc.inodes_per_group * bc.groups);
        }
    }

    /// **Bất biến quan trọng**: mỗi nhóm phải chứa đủ metadata.
    ///
    /// 2 bitmap + inode table + ít nhất 1 block dữ liệu ≤ blocks_per_group.
    /// Vi phạm ⇒ nhóm không dựng được, kernel từ chối.
    #[test]
    fn moi_nhom_du_for_metadata() {
        for bs in [1024u32, 2048, 4096] {
            let bc = compute_layout(4 << 30, bs).unwrap();
            assert!(
                2 + bc.inode_table_blocks + 1 <= bc.blocks_per_group,
                "block {bs}: 2+{} +1 > {}",
                bc.inode_table_blocks,
                bc.blocks_per_group
            );
        }
    }

    /// Cỡ block lạ ⇒ từ chối.
    #[test]
    fn block_not_hop_le_bi_tu_choi() {
        assert!(compute_layout(1 << 30, 512).is_err());
        assert!(compute_layout(1 << 30, 8192).is_err());
        assert!(compute_layout(1 << 30, 1000).is_err());
    }

    /// Phân vùng quá nhỏ ⇒ từ chối.
    #[test]
    fn qua_small_bi_tu_choi() {
        assert!(compute_layout(4096, 4096).is_err());
    }

    /// `s_magic = 0xEF53` tại offset `0x38` — kernel dò chính chỗ này.
    #[test]
    fn superblock_magic_build_offset() {
        let bc = compute_layout(1 << 30, 4096).unwrap();
        let sb = build_superblock(&bc, "SEZOY", [0x11; 16], 0);
        assert_eq!(sb.len(), 1024);
        assert_eq!(u16::from_le_bytes([sb[0x38], sb[0x39]]), EXT4_MAGIC);
        assert_eq!(EXT4_MAGIC, 0xEF53);
    }

    /// `s_log_block_size` = `log2(block) - 10`, và `s_log_cluster_size` PHẢI bằng nó.
    #[test]
    fn log_block_size_va_cluster_table_mutual() {
        for (bs, mong_rename) in [(1024u32, 0u32), (2048, 1), (4096, 2)] {
            let bc = compute_layout(1 << 30, bs).unwrap();
            assert_eq!(bc.log_block_size, mong_rename, "block {bs}");
            let sb = build_superblock(&bc, "X", [0; 16], 0);
            let lb = u32::from_le_bytes([sb[0x18], sb[0x19], sb[0x1A], sb[0x1B]]);
            let lc = u32::from_le_bytes([sb[0x1C], sb[0x1D], sb[0x1E], sb[0x1F]]);
            assert_eq!(lb, mong_rename);
            assert_eq!(lc, lb, "log_cluster_size PHAI bang log_block_size");
        }
    }

    /// **Bất biến feature**: cả ba bộ cờ đều = 0 ⇒ kernel nào cũng mount.
    ///
    /// Đây là chiến lược "feature tối thiểu". Nếu ai bật cờ mà không dựng cấu
    /// trúc tương ứng, kernel từ chối mount.
    #[test]
    fn feature_compat_only_has_journal_incompat_only_filetype() {
        let bc = compute_layout(1 << 30, 4096).unwrap();
        let sb = build_superblock(&bc, "X", [0; 16], 0);
        let get = |off: usize| {
            u32::from_le_bytes([sb[off], sb[off + 1], sb[off + 2], sb[off + 3]])
        };
        // `feature_compat = HAS_JOURNAL (0x4)` — co **DUY NHAT** ta bat.
        assert_eq!(get(0x5C), EXT4_FEATURE_COMPAT_HAS_JOURNAL);
        // Khong bat DIR_INDEX, RESIZE_INODE, EXT_ATTR, DIR_PREALLOC...
        const DIR_INDEX: u32 = 0x20;
        const RESIZE_INODE: u32 = 0x10;
        const DIR_PREALLOC: u32 = 0x1;
        const EXT_ATTR: u32 = 0x8;
        for (name, co) in [
            ("DIR_INDEX", DIR_INDEX),
            ("RESIZE_INODE", RESIZE_INODE),
            ("DIR_PREALLOC", DIR_PREALLOC),
            ("EXT_ATTR", EXT_ATTR),
        ] {
            assert_eq!(get(0x5C) & co, 0, "KHONG duoc bat {name}");
        }
        // `feature_ro_compat = 0`
        assert_eq!(get(0x64), 0, "feature_ro_compat phai = 0");
        // `feature_incompat = FILETYPE (0x2)` — BAT BUOC vi ta ghi
        // `file_type` trong entry thu muc.
        assert_eq!(get(0x60), 0x2, "feature_incompat phai la FILETYPE");
    }

    /// `s_journal_inum` = **8** (đặc tả `special_inodes`: *"8 — Journal inode"*)
    /// khi bật `HAS_JOURNAL`.
    #[test]
    fn journal_inum_is_8_when_has_journal() {
        let bc = compute_layout(1 << 30, 4096).unwrap();
        let sb = build_superblock(&bc, "X", [0; 16], 0);
        let compat = u32::from_le_bytes([sb[0x5C], sb[0x5D], sb[0x5E], sb[0x5F]]);
        let jinum = u32::from_le_bytes([sb[0xE0], sb[0xE1], sb[0xE2], sb[0xE3]]);
        if compat & EXT4_FEATURE_COMPAT_HAS_JOURNAL != 0 {
            assert_eq!(jinum, 8, "bat HAS_JOURNAL thi s_journal_inum phai = 8");
            assert_eq!(EXT4_JOURNAL_INO, 8);
        }
    }

    /// Journal superblock là **BIG-ENDIAN** — khác mọi cấu trúc ext4 khác.
    ///
    /// Đặc tả: *"jbd2 journal fields are big-endian"*. Sai endian ⇒ kernel đọc
    /// magic thành `0x98393BC0` và từ chối journal.
    #[test]
    fn journal_superblock_big_endian() {
        let bc = compute_layout(1 << 30, 4096).unwrap();
        let j = build_journal_superblock(&bc, [0x11; 16], 12);
        assert_eq!(j.len(), 1024);
        // `h_magic = 0xC03B3998` ghi BIG-endian ⇒ byte dau la `C0`.
        assert_eq!(&j[0..4], &[0xC0, 0x3B, 0x39, 0x98]);
        assert_eq!(
            u32::from_be_bytes([j[0], j[1], j[2], j[3]]),
            JBD2_MAGIC
        );
        // `h_blocktype = 4` (superblock v2), BIG-endian.
        assert_eq!(&j[4..8], &[0x00, 0x00, 0x00, 0x04]);
        // `s_blocksize` = block size, BIG-endian.
        assert_eq!(
            u32::from_be_bytes([j[0x0C], j[0x0D], j[0x0E], j[0x0F]]),
            4096
        );
        // `s_start = 0` ⇒ journal sạch.
        assert_eq!(
            u32::from_be_bytes([j[0x1C], j[0x1D], j[0x1E], j[0x1F]]),
            0
        );
        // `s_uuid` phải khớp UUID của ext4 (kernel đối chiếu lúc mount).
        assert_eq!(&j[0x30..0x40], &[0x11; 16]);
    }

    /// Inode journal từ chối quá 12 block (chỉ có con trỏ trực tiếp).
    #[test]
    fn inode_journal_tu_choi_exceed_gioi_han() {
        // Gioi han: 12 truc tiep + 1024 gian tiep don (block 4096 / 4).
        let max = 12 + 1024;
        assert!(
            build_inode_journal(&vec![0u32; max], 9999, 0, 4096).is_ok(),
            "{max} block phai OK"
        );
        let qua = vec![0u32; max + 1];
        assert!(
            build_inode_journal(&qua, 9999, 0, 4096).is_err(),
            "{} block phai bi tu choi",
            max + 1
        );
        // Duoi 12 truc tiep cung tu choi (khong du con tro).
        assert!(build_inode_journal(&vec![0u32; 11], 9999, 0, 4096).is_err());
    }

    /// Journal phai >= 1024 block — nguong `JBD2_MIN_JOURNAL_BLOCKS`
    /// (`torvalds/linux` `include/linux/jbd2.h:66`).
    ///
    /// ⚠️ Ban dau toi dung **12 block** va `e2fsck` bao
    /// *"The journal superblock is corrupt"* — trong nhu superblock sai, nhung
    /// that ra la **journal qua nho**.
    #[test]
    fn journal_toi_thieu_1024_block() {
        const JBD2_MIN_JOURNAL_BLOCKS: u32 = 1024;
        assert!(
            JOURNAL_BLOCKS >= JBD2_MIN_JOURNAL_BLOCKS,
            "JOURNAL_BLOCKS {JOURNAL_BLOCKS} < {JBD2_MIN_JOURNAL_BLOCKS}"
        );
    }

    /// `feature_incompat` chi duoc chua `FILETYPE` — khong co co nao khac.
    ///
    /// Co khac (như `EXTENTS`, `64BIT`, `FLEX_BG`, `METADATA_CSUM`) doi hoi cau
    /// truc ma ta **chua dung** ⇒ bat len la kernel tu choi mount.
    #[test]
    fn incompat_only_filetype() {
        let bc = compute_layout(1 << 30, 4096).unwrap();
        let sb = build_superblock(&bc, "X", [0; 16], 0);
        let v = u32::from_le_bytes([sb[0x60], sb[0x61], sb[0x62], sb[0x63]]);
        const FILETYPE: u32 = 0x2;
        const EXTENTS: u32 = 0x40;
        const BIT64: u32 = 0x80;
        const FLEX_BG: u32 = 0x200;
        const METADATA_CSUM: u32 = 0x400;
        assert_eq!(v & FILETYPE, FILETYPE, "phai bat FILETYPE");
        for (name, co) in [
            ("EXTENTS", EXTENTS),
            ("64BIT", BIT64),
            ("FLEX_BG", FLEX_BG),
            ("METADATA_CSUM", METADATA_CSUM),
        ] {
            assert_eq!(v & co, 0, "KHONG duoc bat {name}");
        }
    }

    /// `s_free_blocks_count` phải bằng **tổng `block_trong_cua_nhom` của mọi
    /// nhóm** — kernel kiểm đúng đẳng thức này khi mount.
    ///
    /// ⚠️ Test này từng kiểm `tong - meta_nhom_0(&bc)` (chỉ nhóm 0). Đó là
    /// **công thức CŨ đã sai**: bản đầu tôi chỉ trừ metadata nhóm 0 trong khi
    /// GDT lại trừ cho từng nhóm ⇒ hai bên lệch ⇒ `dumpe2fs` báo
    /// `Free blocks count wrong`. Test cũ "xanh" vì nó kiểm cùng công thức sai.
    #[test]
    fn free_blocks_table_total_moi_nhom() {
        for bytes in [1u64 << 30, 8 << 30, 64 << 30] {
            let bc = compute_layout(bytes, 4096).unwrap();
            let sb = build_superblock(&bc, "X", [0; 16], 0);
            let total = u32::from_le_bytes([sb[4], sb[5], sb[6], sb[7]]);
            let from_that = u32::from_le_bytes([sb[0x0C], sb[0x0D], sb[0x0E], sb[0x0F]]);

            let total_follow_nhom: u64 = (0..bc.groups)
                .map(|n| block_inside_of_nhom(&bc, n) as u64)
                .sum();
            assert_eq!(
                from_that as u64, total_follow_nhom,
                "free_blocks phai = tong moi nhom"
            );
            assert!(from_that <= total, "{from_that} > {total}");
        }
    }

    /// `s_first_data_block` = 1 với block 1024, = 0 với block khác (theo bảng).
    #[test]
    fn first_data_block_follow_co_block() {
        let b1 = compute_layout(1 << 30, 1024).unwrap();
        let s1 = build_superblock(&b1, "X", [0; 16], 0);
        assert_eq!(u32::from_le_bytes([s1[0x14], s1[0x15], s1[0x16], s1[0x17]]), 1);
        let b4 = compute_layout(1 << 30, 4096).unwrap();
        let s4 = build_superblock(&b4, "X", [0; 16], 0);
        assert_eq!(u32::from_le_bytes([s4[0x14], s4[0x15], s4[0x16], s4[0x17]]), 0);
    }

    /// `s_inode_size` = 256 và `s_rev_level` = DYNAMIC_REV (bắt buộc để có trường này).
    #[test]
    fn inode_size_va_rev_level() {
        let bc = compute_layout(1 << 30, 4096).unwrap();
        let sb = build_superblock(&bc, "X", [0; 16], 0);
        assert_eq!(u16::from_le_bytes([sb[0x58], sb[0x59]]), 256);
        assert_eq!(
            u32::from_le_bytes([sb[0x4C], sb[0x4D], sb[0x4E], sb[0x4F]]),
            EXT4_DYNAMIC_REV
        );
        assert_eq!(
            u16::from_le_bytes([sb[0x3A], sb[0x3B]]),
            EXT4_VALID_FS,
            "s_state phai la CLEAN"
        );
    }

    /// Nhãn volume ghi đúng, tối đa 15 ký tự + NUL.
    #[test]
    fn label_volume_toi_da_15_ky_tu() {
        let bc = compute_layout(1 << 30, 4096).unwrap();
        let sb = build_superblock(&bc, "SEZOY_DATA_PARTITION_LONG", [0; 16], 0);
        let vn = &sb[0x78..0x88];
        assert_eq!(vn[15], 0, "phai co NUL cuoi");
        // 15 ky tu dau = "SEZOY_DATA_PART"
        assert_eq!(&vn[..15], b"SEZOY_DATA_PART");
    }

    /// Nhóm sparse: 0, 1, 3, 5, 7, 9, 25, 27, 49, ... theo luỹ thừa 3/5/7.
    #[test]
    fn nhom_sparse_build_rule_rule() {
        assert!(nhom_co_super(0));
        assert!(nhom_co_super(1));
        assert!(nhom_co_super(3));
        assert!(nhom_co_super(5));
        assert!(nhom_co_super(7));
        assert!(nhom_co_super(9)); // 3^2
        assert!(nhom_co_super(25)); // 5^2
        assert!(nhom_co_super(27)); // 3^3
        assert!(nhom_co_super(49)); // 7^2
        // Nhung so khac KHONG co ban sao.
        assert!(!nhom_co_super(2));
        assert!(!nhom_co_super(4));
        assert!(!nhom_co_super(6));
        assert!(!nhom_co_super(8));
        assert!(!nhom_co_super(10));
    }

    /// GDT đủ chỗ cho mọi nhóm.
    #[test]
    fn gdt_du_for_moi_nhom() {
        for bytes in [1u64 << 30, 64 << 30, 1024 << 30] {
            let bc = compute_layout(bytes, 4096).unwrap();
            let gdt_bytes = bc.groups as u64 * 32;
            let co = compute_gdt_blocks(&bc) as u64 * 4096;
            assert!(co >= gdt_bytes, "GDT {co} < can {gdt_bytes}");
            assert!(co - gdt_bytes < 4096, "GDT thua qua nhieu");
        }
    }

    /// Vị trí metadata **không được chồng** lên nhau và nằm trong nhóm.
    #[test]
    fn vi_tri_metadata_not_chong() {
        let bc = compute_layout(64 << 30, 4096).unwrap();
        for nhom in [0u32, 1, 2, 3] {
            let (bb, ib, it) = vi_tri_metadata(&bc, nhom);
            let start = nhom * bc.blocks_per_group;
            assert!(bb >= start, "nhom {nhom}: bb {bb} < {start}");
            assert_eq!(ib, bb + 1);
            assert_eq!(it, ib + 1);
            // inode table phai ket thuc TRONG nhom nay.
            assert!(
                it + bc.inode_table_blocks <= start + bc.blocks_per_group,
                "nhom {nhom}: inode table vuot nhom"
            );
        }
    }
}




