# Đặc tả triển khai APFS cho `sezoy-creator`

> Trạng thái: **CHƯA CÀI ĐẶT** — hỗ trợ sau. `datafs::DataFs::Apfs` trả
> `ChuaCaiDat("apfs")`. Tài liệu này ghi lại **đúng những gì đã đo được** để
> phiên sau làm tiếp mà không phải mò lại, kèm danh sách việc còn phải đo.
>
> Ngày đo: 2026-11-28. Công cụ: `mkapfs` (apfsprogs 0.2.1),
> `fsapfsinfo` (libfsapfs 20240429), WSL2 Ubuntu.

---

## 0. Vì sao APFS khó hơn HFS+ nhiều lần

| | HFS+ | APFS |
|---|---|---|
| Đặc tả | Apple TN1150, công khai đầy đủ | Chỉ có *Apple File System Reference* (PDF), nhiều chỗ không nói rõ |
| Một superblock | `HFSPlusVolumeHeader` @ byte 1024 | **Checkpoint**: NXSB ở block 0 **và** bản sao trong vùng checkpoint |
| Không checksum | Không | **Mọi object có Fletcher-64 checksum** |
| Cấp phát | Bitmap (`allocation file`) | `spaceman` + `chunk info block` + `cab` |
| Ánh xạ object | Trực tiếp block | **`omap`** (B-tree) — phải tra `oid → paddr` |
| B-tree | Không checksum, node 4 KiB | Node có checksum, `btn_data` bảng offset riêng |
| Oracle | `fsck.hfsplus` (đầy đủ) | `fsapfsinfo` (chỉ **đọc**, không chấm "mount được") |

⇒ Không có công cụ nào trên Linux chấm "APFS này mount được". Thước đo duy nhất
là **`fsapfsinfo` đọc ra đúng cấu trúc ta định ghi**. Phải nói rõ giới hạn này
khi báo cáo, **không** được nói "đã hoạt động 100%".

---

## 1. Header object — NGUYÊN NHÂN GỐC của mọi lỗi đọc lệch

`apfs_obj_phys_t` (32 byte), **`o_cksum` nằm ĐẦU TIÊN**:

```text
0x00  u64  o_cksum     Fletcher-64 của TOÀN BỘ block (trường này tính là 0)
0x08  u64  o_oid       object id
0x10  u64  o_xid       transaction id
0x18  u32  o_type      loại object; bit 31 (0x80000000) = lưu bền (ephemeral=0)
0x1C  u32  o_subtype
```

⚠️ **Bẫy đã mắc:** tôi đọc `o_oid` ở offset 0 và `o_type` ở 16 ⇒ mọi trường lệch
8 byte, `cpm_count` đọc ra số rác, `range()` nhận giá trị đó và in **11 GB** ra
file log. Bài học: **mọi cấu trúc APFS đều bắt đầu sau `o_cksum`**; khi một
trường ra số vô lý, kiểm lại offset header **trước khi** nghi ngờ dữ liệu.

Các `o_type` đã đo:

| `o_type` | Object |
|---|---|
| `0x80000001` | `NXSB` — container superblock |
| `0x4000000B` | `omap_phys` |
| `0x4000000C` | `checkpoint_map_phys` |
| `0x80000011` | reaper |
| `0x40000002` | B-tree root node (`btn`) |
| `0x0000000D` | `APSB` — volume superblock (đã gặp `0x4000000D` biến thể) |

---

## 2. Bố cục ảnh mẫu (đo được, `mkapfs` 200 MB)

```text
block 0   NXSB  (container superblock, o_type=0x80000001)
block 1   checkpoint map (o_type=0x4000000C)
block 2   NXSB bản sao trong checkpoint (cùng o_xid)
block 3.. vùng checkpoint data
...
nx_xp_desc_base = 1      (block đầu vùng descriptor checkpoint)
nx_xp_desc_blocks = 8
nx_xp_data_base = 9
nx_xp_data_blocks = 320
nx_spaceman_oid = 1024
nx_omap_oid = 329
nx_reaper_oid = 1025
nx_fs_oid[0] = 1026      (volume — nhưng paddr phải tra qua omap)
```

**Điểm quan trọng:** `nx_spaceman_oid = 1024` **không phải block 1024**. Đó là
**`oid`**, phải tra `omap` để ra `paddr`. Đọc thẳng block 1024 ra toàn 0 — đây là
bằng chứng `omap` là bắt buộc, không thể bỏ qua.

---

## 3. `NXSB` — container superblock

Offset **tuyệt đối trong block** (đã cộng 32 byte header):

```text
0x20  u32  nx_magic                 = 'NXSB'
0x24  u32  nx_block_size            = 4096
0x28  u64  nx_block_count           = 51200
0x30  u64  nx_features
0x38  u64  nx_readonly_compatible_features
0x40  u64  nx_incompatible_features = 0x2 trên mẫu
0x48  u8[16] nx_uuid
0x58  u64  nx_next_oid
0x60  u64  nx_next_xid
0x68  u32  nx_xp_desc_blocks
0x6C  u32  nx_xp_data_blocks
0x70  u64  nx_xp_desc_base
0x78  u64  nx_xp_data_base
0x80  u32  nx_xp_desc_next
0x84  u32  nx_xp_data_next
0x88  u32  nx_xp_desc_index
0x8C  u32  nx_xp_desc_len
0x90  u32  nx_xp_data_index
0x94  u32  nx_xp_data_len
0x98  u64  nx_spaceman_oid
0xA0  u64  nx_omap_oid
0xA8  u64  nx_reaper_oid
0xB0  u32  nx_test_type
0xB4  u32  nx_max_file_systems
0xB8  u64[100] nx_fs_oid
0x3D8 u64[4]   nx_counters
```

---

## 4. `checkpoint_map_phys` — bản đồ checkpoint

```text
0x20  u32  cpm_flags        (0x1 = last checkpoint)
0x24  u32  cpm_count
0x28  checkpoint_map_entry_t cpm_map[cpm_count]     // MỖI ENTRY 40 BYTE
```

```c
typedef struct {
    uint32_t cpm_type;      // +0x00  (vd 0x80000011, 0x80000005)
    uint32_t cpm_subtype;   // +0x04
    uint32_t cpm_size;      // +0x08  (vd 0x1000 = block_size)
    uint32_t cpm_pad;       // +0x0C
    uint64_t cpm_fs_oid;    // +0x10
    uint64_t cpm_oid;       // +0x18
    uint64_t cpm_paddr;     // +0x20
} checkpoint_map_entry_t;   // 40 byte
```

⚠️ **Bẫy:** `cpm_type` đứng **trước**, không phải `cpm_xid`. Bản giải mã đầu tiên
của tôi đọc `xid` trước nên ra những số như `40802189314`.

---

## 5. `omap_phys` — bảng ánh xạ object

```text
0x20  u32  om_flags
0x24  u32  om_snap_count
0x28  u32  om_tree_type
0x2C  u32  om_snapshot_tree_type
0x30  u64  om_tree_oid
0x38  u64  om_snapshot_tree_oid
0x40  u64  om_most_recent_snap
0x48  u64  om_pending_revert_min
0x50  u64  om_pending_revert_max
```

`om_tree_oid` trỏ tới **B-tree ánh xạ**: khoá = `oid`, giá trị = `(xid, flags,
paddr)` — đây là đường **duy nhất** để từ `oid` ra block thật.

---

## 6. `spaceman_phys` — bộ cấp phát

```text
0x20  u32  sm_block_size
0x24  u32  sm_blocks_per_chunk
0x28  u32  sm_chunks_per_cib
0x2C  u32  sm_cibs_per_cab
0x30  spaceman_device_t sm_dev[]     // mỗi phần tử 24 byte
0x48  u32  sm_flags
0x4C  u32  sm_ip_bm_tx_multiplier
0x50  u64  sm_ip_block_count
0x58  u32  sm_ip_bm_size_in_blocks
0x5C  u32  sm_ip_bm_block_count
0x60  u64  sm_ip_bm_base
0x68  u64  sm_ip_base
0x70  u64  sm_fs_reserve_block_count
...
```

`sm_dev[]`:
```c
typedef struct { uint64_t sm_block_count; uint64_t sm_chunk_count;
                 uint32_t sm_cib_count; uint32_t sm_cab_count;
                 uint64_t sm_free_count; } spaceman_device_t;  // 32 byte
```

**Việc còn phải đo:** `chunk_info_block` (CIB) và `chunk_info_addr` (CAB) — cấu
trúc bitmap cấp phát thật. Chưa giải mã.

---

## 7. `APSB` — volume superblock

```text
0x20  u32  apfs_magic                = 'APSB'
0x24  u32  apfs_fs_index
0x28  u64  apfs_features
0x30  u64  apfs_readonly_compatible_features
0x38  u64  apfs_incompatible_features     = 0x1 (case-insensitive) trên mẫu
0x40  u64  apfs_unmount_time
0x48  u64  apfs_fs_reserve_block_count
0x50  u64  apfs_fs_quota_block_count
0x58  u64  apfs_fs_alloc_count
0x60  u32  apfs_meta_crypto_id
0x64  u32  apfs_root_tree_type
0x68  u32  apfs_extentref_tree_type
0x6C  u32  apfs_snap_meta_tree_type
0x70  u64  apfs_omap_oid
0x78  u64  apfs_root_tree_oid       // B-tree gốc của volume (file system tree)
0x80  u64  apfs_extentref_tree_oid
0x88  u64  apfs_snap_meta_tree_oid
0x90  u64  apfs_revert_to_xid
0x98  u64  apfs_revert_to_sblock_oid
0xA0  u64  apfs_next_obj_id
0xA8  u64  apfs_num_files
0xB0  u64  apfs_num_directories
0xB8  u64  apfs_num_symlinks
0xC0  u64  apfs_num_other_fsobjects
0xC8  u64  apfs_num_snapshots
0xD0  u64  apfs_total_blocks_alloced
0xD8  u64  apfs_total_blocks_freed
0xE0  u8[16] apfs_vol_uuid
0xF0  u64  apfs_last_mod_time
...
0x2C0 char[256] apfs_volname        (UTF-8, không kết thúc bằng NUL bắt buộc)
0x3C0 u32  apfs_next_doc_id
0x3C4 u16  apfs_role
```

---

## 8. B-tree APFS (`btn`, `btree_node_phys`)

```text
0x00  (đã qua 32 byte object header)
0x20  u16  btn_flags
0x22  u16  btn_level     (0 = lá)
0x24  u32  btn_nkeys
0x28  nloc_t btn_table_space    (4 byte: off, len)
0x2C  nloc_t btn_free_space
0x30  nloc_t btn_key_free_list
0x34  nloc_t btn_val_free_list
0x38  u64[]  btn_data           // vị trí thật phụ thuộc độ dài các nloc
```

Khoá/giá trị nằm trong vùng `btn_data`, **tra bằng bảng offset riêng**, không
phải bảng offset cuối node như HFS+. Node có checksum ⇒ **mỗi node phải tính
Fletcher-64 trước khi ghi**.

---

## 9. Fletcher-64 — phần khó nhất, chưa làm

APFS dùng Fletcher-64 trên **mỗi block 4096 byte**, chia thành các word 32-bit
little-endian, với modulo `0xFFFFFFFF`. Bản mô tả tham chiếu (từ `apfs-fuse` /
libfsapfs, **chưa đối chiếu 1-1 trong phiên này**):

```text
s1 = 0, s2 = 0
for mỗi word 32-bit w (little-endian) trong nửa đầu rồi nửa sau:
    s1 = (s1 + w)  mod 0xFFFFFFFF
    s2 = (s2 + s1) mod 0xFFFFFFFF
checksum = (s2 << 32) | s1
```

**Việc phải làm trước khi viết code:** đối chiếu công thức này với
`libfsapfs/libfsapfs/libfsapfs_checksum.c` (nguồn mở, đóng gói trong Ubuntu) và
kiểm bằng cách tính lại checksum của **block 0 trong ảnh mẫu `mkapfs`** — phải
ra đúng 8 byte đầu `7c 96 c6 3e 0e 19 39 81` (ảnh 200 MB ngày 2026-11-28). Không
đạt bước này thì **không viết gì thêm**.

---

## 10. Thứ tự triển khai đề xuất

1. **Fletcher-64** + test: tính lại checksum block 0 của ảnh mẫu, so khớp byte.
2. `apfs_obj_phys_t` + `NXSB` (ghi được block 0, checksum đúng).
3. `checkpoint_map_phys` + checkpoint NXSB (block 1, 2).
4. `omap_phys` + B-tree ánh xạ (một node, checksum đúng).
5. `spaceman_phys` (tối thiểu: đủ để `fsapfsinfo` không báo lỗi).
6. `APSB` + B-tree gốc của volume có **thư mục gốc** + **inode gốc**.
7. Chấm bằng `fsapfsinfo -v`: phải đọc ra đúng UUID, tên volume, số block.

**Tiêu chí hoàn thành (đo được, không suy diễn):** `fsapfsinfo -v <img>` in ra
đúng tên volume, đúng UUID container, đúng số block, **không cảnh báo** — và ghi
rõ trong báo cáo rằng **chưa** chứng minh mount được trên macOS thật.

---

## 11. Công cụ đã cài sẵn (WSL Ubuntu)

```bash
sudo apt-get install -y apfsprogs libfsapfs-utils
mkapfs -L SEZOY_DATA ref.img        # tạo ảnh mẫu
fsapfsinfo -v ref.img               # xem cấu trúc (thước đo duy nhất)
python3 -c "import fsapfs"          # binding Python để soi sâu hơn
```

Ảnh mẫu đang có: `D:\sezoy-lab\partres\out\ref-apfs.img` (200 MB).
Script soi đã viết: `tests/soi-apfs.py`, `tests/soi-apfs2.py`.

---

## 12. Bài học đã trả giá trong phiên này

- **Đọc lệch 8 byte header ⇒ `range()` nhận số rác ⇒ ghi 11 GB log.** Mọi script
  soi cấu trúc nhị phân **phải** có: kiểm biên (`if n<0 or n>=n_block: return None`)
  và **trần cứng** cho mọi vòng lặp đọc từ dữ liệu (`if count > 4096: count = 0`).
- `oid` **không phải** `paddr`. Chỉ `omap` cho ra block thật.
- Không suy ra "APFS hỏng" từ một trường vô lý — kiểm offset trước.