//! **Bộ định dạng HFS+** (Mac OS Extended) — viết byte theo đặc tả chính thức
//! của Apple: *Technical Note TN1150 — HFS Plus Volume Format*.
//!
//! Nguồn duy nhất: TN1150 (`developer.apple.com/library/archive/technotes/tn/tn1150.html`)
//! và `apple-oss-distributions/hfs/core/hfs_format.h`. **Không** suy diễn bố cục
//! từ trí nhớ: mọi offset đều đối chiếu với ảnh mẫu `mkfs.hfsplus` và chấm bằng
//! `fsck.hfsplus` (hfsprogs 540.1.linux3).
//!
//! # Bố cục đĩa (đo được, `mkfs.hfsplus` 200 MB, block 4096)
//!
//! ```text
//! byte 0       1024 byte dự trữ (boot block) — TN1150: "reserved"
//! byte 1024    volume header (512 byte)      — TN1150 §Volume Header
//! block 1..    allocation file (bitmap)
//! ...          extents overflow file (B-tree)
//! ...          attributes file (B-tree)
//! ...          catalog file (B-tree, chứa thư mục gốc CNID 2)
//! byte (size-1024)   alternate volume header
//! block cuối         dự trữ cho alternate volume header
//! ```
//!
//! # Bốn bẫy đã đo (mỗi cái `fsck.hfsplus` đều bắt)
//!
//! 1. **`BTHeaderRec` dài 106 byte**, không phải 58: `reserved3[16]` là **16 ×
//!    u32 = 64 byte**, không phải 16 byte.
//! 2. **Bảng offset nằm ở CUỐI node và đọc ngược**: `offs[i]` ở vị trí
//!    `nodeSize - 2*(i+1)`, nên `offs[0]` (record đầu) nằm ở `nodeSize-2` và
//!    `offs[n]` (vùng trống) nằm ở `nodeSize-2*(n+1)`.
//! 3. **Allocation bitmap dùng thứ tự bit MSB-first** trong mỗi byte, và bit 1 =
//!    **đã dùng**. `freeBlocks` trong volume header phải khớp **chính xác** số
//!    bit 0.
//! 4. **Block cuối + block 0 luôn đã dùng** (dự trữ) kể cả khi alternate volume
//!    header không rơi vào đó (TN1150 §Volume Header).

use std::io::{Seek, SeekFrom, Write};

/// Chữ ký HFS+ `'H+'` (`kHFSPlusSigWord`). HFSX (`'HX'`) là biến thể
/// phân biệt hoa/thường — ta **không** dùng.
pub const HFS_PLUS_SIG: u16 = 0x482B;
/// Phiên bản định dạng HFS+ (`kHFSPlusVersion`).
pub const HFS_PLUS_VERSION: u16 = 4;

/// CNID của thư mục gốc (`kHFSRootFolderID`).
pub const K_HFS_ROOT_FOLDER_CNID: u32 = 2;
/// CNID "cha của thư mục gốc" (`kHFSRootParentID`) — cha của gốc là chính nó.
pub const K_HFS_ROOT_PARENT_CNID: u32 = 1;
/// Bit `kHFSVolumeUnmountedBit` trong `attributes` — **bắt buộc** để `fsck` coi
/// volume được tháo gắn an toàn.
pub const K_HFS_VOLUME_UNMOUNTED_MASK: u32 = 0x0000_0100;

/// Ngày HFS+ tính bằng **giây kể từ 1904-01-01 00:00 UTC**; Unix tính từ
/// 1970-01-01. Chênh lệch cố định 2 082 844 800 giây.
pub const HFS_EPOCH_OFFSET: u32 = 2_082_844_800;

/// Số đơn vị cấp phát tối thiểu (đủ cho header + bitmap + 3 B-tree nhỏ).
pub const MIN_BLOCKS: u32 = 1024;

/// Loại B-tree (`btreeType`) — HFS+ chỉ dùng `0` (`kHFSBTreeType`).
pub const K_HFS_BTREE_TYPE: u8 = 0;
/// `keyCompareType` của catalog = `kHFSCaseFolding` (so sánh không phân biệt
/// hoa/thường). Đo được trên mẫu: `0xCF`.
pub const K_HFS_CASE_FOLDING: u8 = 0xCF;

/// Cờ `attributes` của `BTHeaderRec` (TN1150 §B-tree header).
pub const K_BT_BIG_KEYS_MASK: u32 = 0x0000_0002;
/// Khoá biến độ dài (chỉ catalog dùng).
pub const K_BT_VARIABLE_INDEX_KEYS_MASK: u32 = 0x0000_0004;

/// Độ dài tối đa khoá catalog (`kHFSPlusCatalogKeyMaximumLength`).
pub const MAX_KEY_CATALOG: u16 = 516;
/// Độ dài tối đa khoá extents (`kHFSPlusExtentKeyMaximumLength`).
pub const MAX_KEY_EXTENTS: u16 = 10;
/// Độ dài tối đa khoá attributes (`kHFSPlusAttrKeyMaximumLength`).
pub const MAX_KEY_ATTRIBUTES: u16 = 266;

/// Loại bản ghi trong catalog.
pub mod rec {
    /// Bản ghi thư mục (`kHFSPlusFolderRecord`).
    pub const FOLDER: u16 = 1;
    /// Bản ghi tệp (`kHFSPlusFileRecord`).
    pub const FILE: u16 = 2;
    /// Bản ghi luồng thư mục (`kHFSPlusFolderThreadRecord`).
    pub const FOLDER_THREAD: u16 = 3;
    /// Bản ghi luồng tệp (`kHFSPlusFileThreadRecord`).
    pub const FILE_THREAD: u16 = 4;
}

/// Loại node B-tree (`BTNodeDescriptor.kind`).
pub const K_BT_LEAF_NODE: i8 = -1; // 0xFF
/// Node chỉ mục (nhánh) — không dùng cho cây một tầng.
pub const K_BT_INDEX_NODE: i8 = 0;
/// Node header — luôn là node 0 của mỗi B-tree.
pub const K_BT_HEADER_NODE: i8 = 1;
/// Node bản đồ (bitmap node) — chỉ trong node header.
pub const K_BT_MAP_NODE: i8 = 2;

/// Lỗi định dạng HFS+.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HfsError {
    /// Volume nhỏ hơn mức tối thiểu.
    QuaNho { bytes: u64, need: u64 },
    /// Hình học không hợp lệ (kích thước không chia hết, quá nhiều block...).
    HinhHoc(String),
    /// Lỗi vào/ra.
    Io(String),
}

impl core::fmt::Display for HfsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            HfsError::QuaNho { bytes, need } => {
                write!(f, "volume {bytes} byte qua nho (can >= {need})")
            }
            HfsError::HinhHoc(s) => write!(f, "hinh hoc HFS+ khong hop le: {s}"),
            HfsError::Io(s) => write!(f, "loi vao/ra: {s}"),
        }
    }
}

impl std::error::Error for HfsError {}

fn be16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_be_bytes());
}
fn be32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_be_bytes());
}
fn be64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_be_bytes());
}

/// Hình học volume HFS+ (đã tính, chưa ghi).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoCuc {
    /// Kích thước một **allocation block** (byte) — luôn là luỹ thừa của 2.
    pub block_size: u32,
    /// Tổng số allocation block trên volume.
    pub total_blocks: u32,
    /// Kích thước một **node B-tree** (byte).
    pub node_size: u32,
    /// Block bắt đầu của allocation file.
    pub lcn_alloc: u32,
    /// Số block của allocation file.
    pub n_alloc: u32,
    /// Block bắt đầu của extents overflow file.
    pub lcn_extents: u32,
    /// Số **node** của extents file.
    pub n_extents: u32,
    /// Block bắt đầu của attributes file.
    pub lcn_attributes: u32,
    /// Số **node** của attributes file.
    pub n_attributes: u32,
    /// Block bắt đầu của catalog file.
    pub lcn_catalog: u32,
    /// Số **node** của catalog file.
    pub n_catalog: u32,
}

impl BoCuc {
    /// Block cuối cùng **đã dùng** bởi metadata (dùng để đánh dấu bitmap).
    pub fn block_metadata_end(&self) -> u32 {
        self.lcn_catalog + self.n_catalog - 1
    }
    /// Số block mà một file B-tree `n` node chiếm.
    pub fn block_of_btree(&self, n_node: u32) -> u32 {
        (n_node * self.node_size) / self.block_size
    }
}

/// Tính hình học volume cho `bytes` byte.
///
/// Chọn `block_size = 4096` (khuyến nghị của TN1150: *"optimized for 4K
/// allocation blocks"*). Volume < 4 MiB bị từ chối — phân vùng DATA thực tế lớn
/// hơn rất nhiều, và từ chối rõ ràng tốt hơn một HFS+ méo mó.
///
/// Số node mỗi B-tree: đủ để cây hoạt động và để `fsck` chấp nhận, nhưng không
/// phí như `mkfs` (nó cấp 400 node ≈ 1.6 MB cho mỗi cây).
pub fn tinh_remove_cuc(bytes: u64) -> Result<BoCuc, HfsError> {
    const BLOCK: u32 = 4096;
    let total_blocks = (bytes / BLOCK as u64) as u32;
    if total_blocks < MIN_BLOCKS {
        return Err(HfsError::QuaNho {
            bytes,
            need: MIN_BLOCKS as u64 * BLOCK as u64,
        });
    }
    let node_size = BLOCK;

    // Allocation file: bitmap `ceil(total_blocks/8)` byte, làm tròn lên block.
    let bitmap_bytes = (total_blocks as u64 + 7) / 8;
    let n_alloc = (bitmap_bytes.div_ceil(BLOCK as u64)) as u32;

    // Số node mỗi B-tree. Extents/attributes rỗng vẫn cần node header.
    let n_extents: u32 = 8;
    let n_attributes: u32 = 8;
    let n_catalog: u32 = 16;

    let lcn_alloc = 1u32;
    let lcn_extents = lcn_alloc + n_alloc;
    let lcn_attributes = lcn_extents + (n_extents * node_size / BLOCK);
    let lcn_catalog = lcn_attributes + (n_attributes * node_size / BLOCK);

    let bc = BoCuc {
        block_size: BLOCK,
        total_blocks,
        node_size,
        lcn_alloc,
        n_alloc,
        lcn_extents,
        n_extents,
        lcn_attributes,
        n_attributes,
        lcn_catalog,
        n_catalog,
    };

    // Phải chừa chỗ cho vùng dữ liệu + block cuối (alternate volume header).
    if bc.block_metadata_end() + 1 >= total_blocks {
        return Err(HfsError::QuaNho {
            bytes,
            need: (bc.block_metadata_end() as u64 + 2) * BLOCK as u64,
        });
    }
    Ok(bc)
}

/// Dựng **`HFSPlusForkData`** 80 byte (TN1150 §Fork Data Structure).
///
/// ```text
/// 0x00 u64 logicalSize   0x08 u32 clumpSize   0x0C u32 totalBlocks
/// 0x10 8 × (u32 startBlock, u32 blockCount)
/// ```
pub fn build_fork(logical_size: u64, clump: u32, total_blocks: u32, extent: (u32, u32)) -> [u8; 80] {
    let mut d = [0u8; 80];
    be64(&mut d, 0x00, logical_size);
    be32(&mut d, 0x08, clump);
    be32(&mut d, 0x0C, total_blocks);
    be32(&mut d, 0x10, extent.0);
    be32(&mut d, 0x14, extent.1);
    d
}

/// Dựng **volume header** 512 byte (TN1150 §Volume Header).
///
/// Thứ tự trường **bắt buộc** theo đặc tả; `allocationFile` ở `0x70`, mỗi fork
/// cách nhau **80 byte**.
pub fn build_volume_header(bc: &BoCuc, label: &str, now: u32) -> Vec<u8> {
    let mut v = vec![0u8; 512];
    let ngay = now.wrapping_add(HFS_EPOCH_OFFSET);

    be16(&mut v, 0x00, HFS_PLUS_SIG);
    be16(&mut v, 0x02, HFS_PLUS_VERSION);
    // `attributes`: chi bit unmounted. TN1150: volume sach phai bat bit nay.
    be32(&mut v, 0x04, K_HFS_VOLUME_UNMOUNTED_MASK);
    // `lastMountedVersion` = '10.0' — mẫu mkfs dùng đúng giá trị này để đánh
    // dấu "không journal".
    v[0x08..0x0C].copy_from_slice(b"10.0");
    be32(&mut v, 0x0C, 0); // journalInfoBlock = 0 ⇒ khong journal
    be32(&mut v, 0x10, ngay); // createDate
    be32(&mut v, 0x14, ngay); // modifyDate
    be32(&mut v, 0x18, 0); // backupDate
    be32(&mut v, 0x1C, ngay); // checkedDate
    be32(&mut v, 0x20, 0); // fileCount
    be32(&mut v, 0x24, 0); // folderCount
    be32(&mut v, 0x28, bc.block_size);
    be32(&mut v, 0x2C, bc.total_blocks);

    // `freeBlocks` = so bit 0 trong bitmap = tong - (metadata + block cuoi).
    let used = bc.block_metadata_end() + 1; // block 0..=cuoi
    let reserved_end = 1; // block cuoi (alternate volume header)
    be32(&mut v, 0x30, bc.total_blocks - used - reserved_end);

    be32(&mut v, 0x34, used); // nextAllocation
    be32(&mut v, 0x38, 65536); // rsrcClumpSize
    be32(&mut v, 0x3C, 65536); // dataClumpSize
    be32(&mut v, 0x40, 16); // nextCatalogID
    be32(&mut v, 0x44, 0); // writeCount
    be64(&mut v, 0x48, 1); // encodingsBitmap: MacRoman
    // finderInfo[32] @0x50 — để 0 (không cần cho fsck).
    let _ = label; // nhãn nằm trong catalog (thread record), không ở đây.

    let bs = bc.block_size as u64;
    let n_cat_blocks = bc.block_of_btree(bc.n_catalog);
    let n_attr_blocks = bc.block_of_btree(bc.n_attributes);
    let n_ext_blocks = bc.block_of_btree(bc.n_extents);

    let alloc = build_fork(
        bc.n_alloc as u64 * bs,
        (bc.n_alloc as u64 * bs) as u32,
        bc.n_alloc,
        (bc.lcn_alloc, bc.n_alloc),
    );
    let extents = build_fork(
        n_ext_blocks as u64 * bs,
        (n_ext_blocks as u64 * bs) as u32,
        n_ext_blocks,
        (bc.lcn_extents, n_ext_blocks),
    );
    let catalog = build_fork(
        n_cat_blocks as u64 * bs,
        (n_cat_blocks as u64 * bs) as u32,
        n_cat_blocks,
        (bc.lcn_catalog, n_cat_blocks),
    );
    let attributes = build_fork(
        n_attr_blocks as u64 * bs,
        (n_attr_blocks as u64 * bs) as u32,
        n_attr_blocks,
        (bc.lcn_attributes, n_attr_blocks),
    );
    let startup = build_fork(0, 0, 0, (0, 0));

    v[0x70..0x70 + 80].copy_from_slice(&alloc);
    v[0xC0..0xC0 + 80].copy_from_slice(&extents);
    v[0x110..0x110 + 80].copy_from_slice(&catalog);
    v[0x160..0x160 + 80].copy_from_slice(&attributes);
    v[0x1B0..0x1B0 + 80].copy_from_slice(&startup);
    v
}

/// Dựng **allocation file** (bitmap) với các block metadata đã đánh dấu.
///
/// Thứ tự bit **MSB-first** trong mỗi byte; bit 1 = **đã dùng** (TN1150
/// §Allocation File).
pub fn build_allocation_file(bc: &BoCuc) -> Vec<u8> {
    let mut b = vec![0u8; bc.n_alloc as usize * bc.block_size as usize];
    let mut danh_start = |idx: u32| {
        b[(idx / 8) as usize] |= 0x80 >> (idx % 8);
    };
    for idx in 0..=bc.block_metadata_end() {
        danh_start(idx);
    }
    // Block cuoi: du tru cho alternate volume header (TN1150 bat buoc danh dau
    // ke ca khi header phu khong roi vao do).
    danh_start(bc.total_blocks - 1);
    b
}

/// Ghi **descriptor 14 byte** + **`BTHeaderRec` 106 byte** vào node header.
///
/// Trả về offset kết thúc của record 0 (để caller biết chỗ đặt record kế).
fn build_bt_header_rec(bc: &BoCuc, so: &SoBTree) -> Vec<u8> {
    let mut h = vec![0u8; 106];
    be16(&mut h, 0x00, so.tree_depth);
    be32(&mut h, 0x02, so.root_node);
    be32(&mut h, 0x06, so.leaf_records);
    be32(&mut h, 0x0A, so.first_leaf);
    be32(&mut h, 0x0E, so.last_leaf);
    be16(&mut h, 0x12, bc.node_size as u16);
    be16(&mut h, 0x14, so.max_key_len);
    be32(&mut h, 0x16, so.total_nodes);
    be32(&mut h, 0x1A, so.free_nodes);
    be16(&mut h, 0x1E, 0); // reserved1
    be32(&mut h, 0x20, so.clump_size);
    h[0x24] = K_HFS_BTREE_TYPE;
    h[0x25] = so.key_compare;
    be32(&mut h, 0x26, so.attributes);
    // reserved3[16] @0x2A..0x6A — để 0.
    h
}

/// Tham số cho một B-tree HFS+.
#[derive(Debug, Clone, Copy)]
pub struct SoBTree {
    /// Độ sâu cây (`treeDepth`): 0 = rỗng, 1 = chỉ có node lá.
    pub tree_depth: u16,
    /// Node gốc (`rootNode`): 0 = cây rỗng.
    pub root_node: u32,
    /// Tổng số bản ghi trong các node lá.
    pub leaf_records: u32,
    /// Node lá đầu / cuối.
    pub first_leaf: u32,
    pub last_leaf: u32,
    /// Khoá dài nhất của cây này.
    pub max_key_len: u16,
    /// Tổng số node / số node còn trống.
    pub total_nodes: u32,
    pub free_nodes: u32,
    /// `clumpSize` — gợi ý cấp phát.
    pub clump_size: u32,
    /// `keyCompareType`.
    pub key_compare: u8,
    /// Cờ `attributes` của header.
    pub attributes: u32,
}

/// Dựng **node header** (node 0) của một B-tree.
///
/// Node gồm 3 record: `BTHeaderRec` (106 B), bản ghi người dùng (128 B, để 0),
/// và bản ghi bản đồ (bitmap node đã dùng). Bảng offset nằm ở **cuối node** và
/// **đọc ngược** — xem hằng số trong `dung_node_offsets`.
pub fn build_header_node(bc: &BoCuc, so: &SoBTree) -> Vec<u8> {
    let ns = bc.node_size as usize;
    let mut n = vec![0u8; ns];

    // BTNodeDescriptor @0 (14 byte).
    be32(&mut n, 0x00, 0); // fLink
    be32(&mut n, 0x04, 0); // bLink
    n[0x08] = K_BT_HEADER_NODE as u8;
    n[0x09] = 0; // height
    be16(&mut n, 0x0A, 3); // numRecords = 3
    be16(&mut n, 0x0C, 0); // reserved

    // Record 0: BTHeaderRec @14.
    let hdr = build_bt_header_rec(bc, so);
    n[14..14 + 106].copy_from_slice(&hdr);

    // Record 1: ban ghi nguoi dung @120 (128 byte, de 0) — TN1150 cho phep.
    // Record 2: ban do node @248 — 1 bit/node, MSB-first.
    let map_off = 248usize;
    let map_len = ns - 2 * 4 - map_off; // tru bang offset 4 u16
    let mut map = vec![0u8; map_len];
    let mut set = |idx: u32| {
        if (idx as usize) < map_len * 8 {
            map[(idx / 8) as usize] |= 0x80 >> (idx % 8);
        }
    };
    // Cac node da dung: 0..=root (hoac chi 0 neu cay rong).
    let node_end_build = if so.root_node == 0 { 0 } else { so.root_node };
    for idx in 0..=node_end_build {
        set(idx);
    }
    n[map_off..map_off + map_len].copy_from_slice(&map);

    // Bang offset @cuoi node: offs[0]=14, offs[1]=120, offs[2]=248,
    // offs[3]=248+map_len (vung trong).
    let offs = [14u16, 120, 248, (map_off + map_len) as u16];
    write_node_offsets(&mut n, &offs);
    n
}

/// Ghi **bảng offset** vào cuối node theo quy ước HFS+.
///
/// ⚠️ Đây là chỗ dễ sai nhất: bảng nằm ở **cuối** node và `offs[i]` được ghi tại
/// vị trí `nodeSize - 2*(i+1)`, nên `offs[0]` ở **sát cuối nhất**. Đọc lại bằng
/// `offs[i] = be16(node, nodeSize - 2*(i+1))`.
pub fn write_node_offsets(n: &mut [u8], offs: &[u16]) {
    let ns = n.len();
    for (i, o) in offs.iter().enumerate() {
        be16(n, ns - 2 * (i + 1), *o);
    }
}

/// Dựng **khoá catalog** (`HFSPlusCatalogKey`).
///
/// ```text
/// 0x00 u16 keyLength (= 6 + 2*len(ten))
/// 0x02 u32 parentID
/// 0x06 u16 nodeName.length
/// 0x08 ...  nodeName.unicode[length]  (UTF-16 BIG-endian)
/// ```
pub fn build_catalog_key(parent_id: u32, name: &str) -> Vec<u8> {
    let u: Vec<u16> = name.encode_utf16().collect();
    let mut k = vec![0u8; 8 + u.len() * 2];
    be16(&mut k, 0x00, (6 + u.len() * 2) as u16);
    be32(&mut k, 0x02, parent_id);
    be16(&mut k, 0x06, u.len() as u16);
    for (i, c) in u.iter().enumerate() {
        be16(&mut k, 0x08 + i * 2, *c);
    }
    k
}

/// Dựng **bản ghi thư mục** (`HFSPlusCatalogFolder`, 88 byte).
pub fn build_folder_record(folder_id: u32, ngay: u32, mode: u16) -> Vec<u8> {
    let mut r = vec![0u8; 88];
    be16(&mut r, 0x00, rec::FOLDER);
    be16(&mut r, 0x02, 0); // flags
    be32(&mut r, 0x04, 0); // valence = 0 (ta chua tao muc con)
    be32(&mut r, 0x08, folder_id);
    be32(&mut r, 0x0C, ngay); // createDate
    be32(&mut r, 0x10, ngay); // contentModDate
    be32(&mut r, 0x14, 0); // attributeModDate
    be32(&mut r, 0x18, 0); // accessDate
    be32(&mut r, 0x1C, 0); // backupDate
    // HFSPlusBSDInfo @0x20 (16 byte): ownerID, groupID, adminFlags, ownerFlags,
    // fileMode, special.
    be32(&mut r, 0x20, 0); // ownerID (root)
    be32(&mut r, 0x24, 0); // groupID (wheel)
    r[0x28] = 0; // adminFlags
    r[0x29] = 0; // ownerFlags
    be16(&mut r, 0x2A, mode);
    be32(&mut r, 0x2C, 0); // special
    r
}

/// Dựng **bản ghi luồng** (`HFSPlusCatalogThread`, 30 + 2*len(ten) byte).
///
/// Luồng là thứ cho phép tìm bản ghi theo **tên**: khoá của luồng dùng
/// `parentID = CNID của chính nó` và tên rỗng; bản ghi trỏ ngược lên cha thật.
pub fn build_thread_record(loai: u16, parent_id: u32, name: &str) -> Vec<u8> {
    let u: Vec<u16> = name.encode_utf16().collect();
    let mut r = vec![0u8; 10 + u.len() * 2];
    be16(&mut r, 0x00, loai);
    be16(&mut r, 0x02, 0); // reserved
    be32(&mut r, 0x04, parent_id);
    be16(&mut r, 0x08, u.len() as u16);
    for (i, c) in u.iter().enumerate() {
        be16(&mut r, 0x0A + i * 2, *c);
    }
    r
}

/// Dựng một **node lá** chứa các cặp `(khoá, bản ghi)`.
///
/// Trả `None` nếu tổng vượt node — **từ chối** thay vì cắt cụt.
pub fn build_leaf_node(
    bc: &BoCuc,
    alloc: &[(Vec<u8>, Vec<u8>)],
    flink: u32,
    blink: u32,
    height: u8,
) -> Option<Vec<u8>> {
    let ns = bc.node_size as usize;
    let mut n = vec![0u8; ns];

    be32(&mut n, 0x00, flink);
    be32(&mut n, 0x04, blink);
    n[0x08] = K_BT_LEAF_NODE as u8;
    n[0x09] = height;
    be16(&mut n, 0x0A, alloc.len() as u16);
    be16(&mut n, 0x0C, 0);

    let mut o = 14usize;
    let mut offs: Vec<u16> = Vec::with_capacity(alloc.len() + 1);
    for (k, r) in alloc {
        offs.push(o as u16);
        n[o..o + k.len()].copy_from_slice(k);
        o += k.len();
        n[o..o + r.len()].copy_from_slice(r);
        o += r.len();
    }
    offs.push(o as u16);
    if o + offs.len() * 2 > ns {
        return None;
    }
    write_node_offsets(&mut n, &offs);
    Some(n)
}

/// **Định dạng** phân vùng thành HFS+ tại `offset` (byte).
///
/// Ghi: boot block (0) + volume header, allocation file, ba B-tree (extents,
/// attributes, catalog), và alternate volume header ở `size - 1024`.
///
/// `catalog` chứa **thư mục gốc** (CNID 2) và **luồng** của nó (mang tên volume)
/// — thiếu luồng thì `fsck` báo `missing thread record`.
pub fn format<D: Write + Seek>(
    f: &mut D,
    offset: u64,
    bytes: u64,
    label: &str,
    now: u32,
) -> Result<BoCuc, HfsError> {
    let bc = tinh_remove_cuc(bytes)?;
    let bs = bc.block_size as u64;
    let ns = bc.node_size as u64;
    let ngay = now.wrapping_add(HFS_EPOCH_OFFSET);

    let write = |f: &mut D, vi: u64, d: &[u8]| -> Result<(), HfsError> {
        f.seek(SeekFrom::Start(offset + vi))
            .map_err(|e| HfsError::Io(e.to_string()))?;
        f.write_all(d).map_err(|e| HfsError::Io(e.to_string()))
    };

    // ---------- 1. Xoa vung metadata (tranh rac tu lan ghi truoc) ----------
    {
        let not = vec![0u8; bc.block_size as usize];
        for b in 0..=bc.block_metadata_end() {
            write(f, b as u64 * bs, &not)?;
        }
        // Boot block (1024 byte dau) + vung alternate volume header.
        write(f, 0, &vec![0u8; 1024])?;
        write(f, bytes - 1024, &vec![0u8; 1024])?;
    }

    // ---------- 2. Ba B-tree (extents / attributes trong, catalog co goc) ----
    let bt_extents = SoBTree {
        tree_depth: 0,
        root_node: 0,
        leaf_records: 0,
        first_leaf: 0,
        last_leaf: 0,
        max_key_len: MAX_KEY_EXTENTS,
        total_nodes: bc.n_extents,
        free_nodes: bc.n_extents - 1,
        clump_size: bc.n_extents * bc.node_size,
        key_compare: 0,
        attributes: K_BT_BIG_KEYS_MASK,
    };
    let bt_attributes = SoBTree {
        tree_depth: 0,
        root_node: 0,
        leaf_records: 0,
        first_leaf: 0,
        last_leaf: 0,
        max_key_len: MAX_KEY_ATTRIBUTES,
        total_nodes: bc.n_attributes,
        free_nodes: bc.n_attributes - 1,
        clump_size: bc.n_attributes * bc.node_size,
        key_compare: 0,
        attributes: K_BT_BIG_KEYS_MASK | K_BT_VARIABLE_INDEX_KEYS_MASK,
    };
    let mut bt_catalog = SoBTree {
        tree_depth: 1,
        root_node: 1,
        leaf_records: 2,
        first_leaf: 1,
        last_leaf: 1,
        max_key_len: MAX_KEY_CATALOG,
        total_nodes: bc.n_catalog,
        free_nodes: bc.n_catalog - 2,
        clump_size: bc.n_catalog * bc.node_size,
        key_compare: K_HFS_CASE_FOLDING,
        attributes: K_BT_BIG_KEYS_MASK | K_BT_VARIABLE_INDEX_KEYS_MASK,
    };
    // Neu catalog chi co 1 node thi khong the chua ca header lan leaf.
    if bc.n_catalog < 2 {
        return Err(HfsError::HinhHoc("catalog can >= 2 node".into()));
    }
    let _ = &mut bt_catalog;

    let hdr_ext = build_header_node(&bc, &bt_extents);
    let hdr_attr = build_header_node(&bc, &bt_attributes);
    let hdr_cat = build_header_node(&bc, &bt_catalog);
    write(f, bc.lcn_extents as u64 * bs, &hdr_ext)?;
    write(f, bc.lcn_attributes as u64 * bs, &hdr_attr)?;
    write(f, bc.lcn_catalog as u64 * bs, &hdr_cat)?;

    // ---------- 3. Catalog leaf: thu muc goc + luong cua no ----------
    let lock_goc = build_catalog_key(K_HFS_ROOT_PARENT_CNID, label);
    let rec_goc = build_folder_record(K_HFS_ROOT_FOLDER_CNID, ngay, 0o755 | 0o040000);
    let lock_flow = build_catalog_key(K_HFS_ROOT_FOLDER_CNID, "");
    let rec_flow = build_thread_record(rec::FOLDER_THREAD, K_HFS_ROOT_PARENT_CNID, label);
    let leaf = build_leaf_node(
        &bc,
        &[(lock_goc, rec_goc), (lock_flow, rec_flow)],
        0,
        0,
        1,
    )
    .ok_or_else(|| HfsError::HinhHoc("catalog leaf khong du cho".into()))?;
    write(f, bc.lcn_catalog as u64 * bs + ns, &leaf)?;

    // ---------- 4. Allocation file (bitmap) ----------
    let alloc = build_allocation_file(&bc);
    write(f, bc.lcn_alloc as u64 * bs, &alloc)?;

    // ---------- 5. Volume header + ban phu ----------
    let vh = build_volume_header(&bc, label, now);
    write(f, 1024, &vh)?;
    write(f, bytes - 1024, &vh)?;

    f.flush().map_err(|e| HfsError::Io(e.to_string()))?;
    Ok(bc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_cuc_200mb_build_geometry_geometry() {
        let bc = tinh_remove_cuc(200 * 1024 * 1024).unwrap();
        assert_eq!(bc.block_size, 4096);
        assert_eq!(bc.total_blocks, 51200);
        // Metadata khong duoc chong len nhau.
        assert!(bc.lcn_alloc >= 1);
        assert!(bc.lcn_extents > bc.lcn_alloc);
        assert!(bc.lcn_attributes > bc.lcn_extents);
        assert!(bc.lcn_catalog > bc.lcn_attributes);
        assert!(bc.block_metadata_end() < bc.total_blocks - 1);
    }

    #[test]
    fn tu_choi_volume_qua_small() {
        assert!(tinh_remove_cuc(1024 * 1024).is_err());
    }

    #[test]
    fn volume_header_build_hang_so() {
        let bc = tinh_remove_cuc(200 * 1024 * 1024).unwrap();
        let v = build_volume_header(&bc, "SEZOY_DATA", 0);
        assert_eq!(v.len(), 512);
        assert_eq!(&v[0..2], &[0x48, 0x2B]); // 'H+'
        assert_eq!(u16::from_be_bytes([v[2], v[3]]), HFS_PLUS_VERSION);
        assert_eq!(&v[8..12], b"10.0");
        assert_eq!(u32::from_be_bytes([v[0x28], v[0x29], v[0x2A], v[0x2B]]), 4096);
        assert_eq!(
            u32::from_be_bytes([v[0x2C], v[0x2D], v[0x2E], v[0x2F]]),
            bc.total_blocks
        );
    }

    /// `freeBlocks` phai khop **chinh xac** so bit 0 trong bitmap.
    #[test]
    fn free_blocks_khop_bitmap() {
        let bc = tinh_remove_cuc(200 * 1024 * 1024).unwrap();
        let v = build_volume_header(&bc, "X", 0);
        let free = u32::from_be_bytes([v[0x30], v[0x31], v[0x32], v[0x33]]);
        let bmp = build_allocation_file(&bc);
        let mut count_0 = 0u32;
        for idx in 0..bc.total_blocks {
            if bmp[(idx / 8) as usize] & (0x80 >> (idx % 8)) == 0 {
                count_0 += 1;
            }
        }
        assert_eq!(free, count_0);
    }

    /// Bitmap phai danh dau block 0 va block cuoi.
    #[test]
    fn bitmap_danh_start_block_0_va_end() {
        let bc = tinh_remove_cuc(200 * 1024 * 1024).unwrap();
        let bmp = build_allocation_file(&bc);
        assert_ne!(bmp[0] & 0x80, 0, "block 0 phai da dung");
        let end = bc.total_blocks - 1;
        assert_ne!(
            bmp[(end / 8) as usize] & (0x80 >> (end % 8)),
            0,
            "block cuoi phai da dung"
        );
    }

    /// Bang offset doc nguoc tu cuoi node — kiem bang cach doc lai.
    #[test]
    fn table_offset_read_lai_build() {
        let bc = tinh_remove_cuc(200 * 1024 * 1024).unwrap();
        let so = SoBTree {
            tree_depth: 0,
            root_node: 0,
            leaf_records: 0,
            first_leaf: 0,
            last_leaf: 0,
            max_key_len: MAX_KEY_EXTENTS,
            total_nodes: bc.n_extents,
            free_nodes: bc.n_extents - 1,
            clump_size: 0,
            key_compare: 0,
            attributes: K_BT_BIG_KEYS_MASK,
        };
        let n = build_header_node(&bc, &so);
        let ns = n.len();
        let read = |i: usize| u16::from_be_bytes([n[ns - 2 * (i + 1)], n[ns - 2 * (i + 1) + 1]]);
        assert_eq!(read(0), 14, "record 0 = BTHeaderRec @14");
        assert_eq!(read(1), 120);
        assert_eq!(read(2), 248);
        assert!(read(3) > 248 && read(3) < ns as u16, "vung trong cuoi node");
    }

    #[test]
    fn catalog_key_build_do_dai() {
        let k = build_catalog_key(1, "SEZOY_DATA");
        // keyLength = 6 + 2*10 = 26
        assert_eq!(u16::from_be_bytes([k[0], k[1]]), 26);
        assert_eq!(&k[2..6], &[0, 0, 0, 1]); // parentID
        assert_eq!(u16::from_be_bytes([k[6], k[7]]), 10);
        assert_eq!(k.len(), 28);
    }

    #[test]
    fn thread_record_empty_build_do_dai() {
        let t = build_thread_record(rec::FOLDER_THREAD, 1, "");
        assert_eq!(t.len(), 10);
        assert_eq!(u16::from_be_bytes([t[0], t[1]]), rec::FOLDER_THREAD);
    }

    #[test]
    fn folder_record_build_88_byte() {
        let r = build_folder_record(2, 12345, 0o40755);
        assert_eq!(r.len(), 88);
        assert_eq!(u16::from_be_bytes([r[0], r[1]]), rec::FOLDER);
        assert_eq!(&r[8..12], &[0, 0, 0, 2]); // folderID
    }
}
