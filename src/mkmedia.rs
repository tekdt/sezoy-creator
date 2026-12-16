//! `mkmedia.rs` — dựng **nội dung** media boot (FAT16 + bảng phân vùng MBR).
//!
//! ## Phạm vi: phần THUẦN, không đụng thiết bị
//!
//! Module này chỉ **sinh byte**. Việc ghi ra `\\.\PhysicalDriveN` (Windows) hay
//! `/dev/sdX` (Linux) cần quyền Admin/sudo (D4) và nằm ở tầng khác — nhờ vậy
//! toàn bộ phần dễ sai nhất (bố cục FAT, LFN, MBR) **kiểm được bằng test**, không
//! cần quyền và không cần cắm USB.
//!
//! ## Vì sao chỉ FAT16
//!
//! `tests/disc013/mkfat.py` được kiểm **byte-exact** cho nhánh FAT16 (sha256
//! của `grub.cfg`/`BOOTX64.EFI`/`chain.mod` khớp nguồn sau khi bóc bằng 7z) và
//! dùng cho ESP thật ở `OD-111`. Nhánh FAT32 của chính script đó **chưa đạt
//! parity** (7z từ chối mọi biến thể tự dựng) — nên ở đây FAT32 bị **từ chối
//! tường minh** thay vì chép một nhánh chưa kiểm sang ngôn ngữ khác.
//!
//! ESP 64 MiB dùng FAT16 là hợp lệ (Microsoft FAT spec: FAT16 tới 2 GiB với
//! 64 KiB cluster); UEFI đọc được FAT12/16/32.
//!
//! ## Media có MBR + phân vùng (khác `mkfat.py`)
//!
//! Bài học từ bằng chứng ARM64 (`SECURITY_HARDENING_PROGRESS.md` dòng 112):
//! *"superfloppy khong duoc Windows auto-mount"*. Vì vậy media thật **phải** có
//! MBR + phân vùng, không phải FAT trần ở sector 0.

use sha2::{Digest, Sha256};

pub const SECTOR: usize = 512;
const ATTR_LFN: u8 = 0x0F;
const ATTR_DIR: u8 = 0x10;
const ATTR_ARCH: u8 = 0x20;
/// Kiểu phân vùng MBR cho FAT16 LBA.
pub const PART_TYPE_FAT16_LBA: u8 = 0x0E;

/// Một file cần ghi vào FAT: đường dẫn tuyệt đối trong ảnh + nội dung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFile {
    /// Ví dụ `/EFI/BOOT/BOOTX64.EFI`.
    pub path: String,
    pub data: Vec<u8>,
}

impl MediaFile {
    pub fn new(path: impl Into<String>, data: Vec<u8>) -> Self {
        MediaFile {
            path: path.into(),
            data,
        }
    }
}

/// Tham số bố cục FAT16.
#[derive(Debug, Clone, Copy)]
pub struct Fat16Layout {
    pub total_sectors: u32,
    pub reserved_sectors: u16,
    pub num_fats: u8,
    pub root_entries: u16,
    pub sectors_per_cluster: u8,
    pub fat_sectors: u16,
    pub data_start_sector: u32,
    pub cluster_count: u32,
}

impl Fat16Layout {
    /// Chọn tham số cho một kích thước ảnh (byte). Bám `mkfat.py` nhánh FAT16:
    /// `reserved=1`, `nfats=2`, `root_ents=512`, `spc=4`.
    pub fn for_size(total_bytes: u64) -> Result<Self, String> {
        let total_sectors = u32::try_from(total_bytes / SECTOR as u64)
            .map_err(|_| format!("image too large: {total_bytes} B"))?;
        if total_sectors < 1024 {
            return Err(format!("image too small: {total_sectors} sectors (need >= 1024)"));
        }
        let reserved_sectors: u16 = 1;
        let num_fats: u8 = 2;
        let root_entries: u16 = 512;
        let sectors_per_cluster: u8 = 4;
        let root_sectors = (root_entries as u32 * 32).div_ceil(SECTOR as u32);
        // Giai phuong trinh tim FATSz nho nhat du (giong mkfat.py `_layout`).
        let mut fat_sectors: u16 = 16;
        loop {
            let data_start =
                reserved_sectors as u32 + num_fats as u32 * fat_sectors as u32 + root_sectors;
            if data_start >= total_sectors {
                return Err(format!("image too small for FAT16: {total_sectors} sectors"));
            }
            let n = (total_sectors - data_start) / sectors_per_cluster as u32;
            let need = (n as u64 * 2).div_ceil(SECTOR as u64);
            if need <= fat_sectors as u64 {
                let cluster_count = (total_sectors - data_start) / sectors_per_cluster as u32;
                // FAT16 hop le trong [4085, 65524] cluster (Microsoft FAT spec).
                if !(4085..=65524).contains(&cluster_count) {
                    return Err(format!(
                        "FAT16 needs 4085..65524 clusters, the image gives {cluster_count} \
                         (change the image size or use FAT32 — not supported yet)"
                    ));
                }
                return Ok(Fat16Layout {
                    total_sectors,
                    reserved_sectors,
                    num_fats,
                    root_entries,
                    sectors_per_cluster,
                    // PHAI luu bien vong lap (`fat_sectors`), KHONG phai `need`.
                    // `data_start_sector` ben duoi duoc tinh bang `fat_sectors`;
                    // luu `need` (nho hon) lam lech bo cuc => bo ghi va bo doc
                    // le nhau 2 sector (loi da mac, bat bang round-trip test).
                    fat_sectors,
                    data_start_sector: data_start,
                    cluster_count,
                });
            }
            fat_sectors = u16::try_from(need + 1).map_err(|_| "FAT qua lon".to_string())?;
        }
    }

    pub fn bytes_per_cluster(&self) -> usize {
        self.sectors_per_cluster as usize * SECTOR
    }

    pub fn root_dir_sector(&self) -> u32 {
        self.reserved_sectors as u32 + self.num_fats as u32 * self.fat_sectors as u32
    }
}

// ---------------------------------------------------------------------------
// Ten 8.3 + LFN
// ---------------------------------------------------------------------------

/// Sinh tên 8.3 từ tên dài. Bám `mkfat.py::_sfn`.
fn sfn(name: &str) -> [u8; 11] {
    let up = name.to_uppercase();
    let (base, ext) = match up.split_once('.') {
        Some((b, e)) => (b.to_string(), e.to_string()),
        None => (up.clone(), String::new()),
    };
    // Python (`mkfat._sfn`): base rong thi dung "_", con extension rong thi de
    // TRONG (khong duoc "_"). Sai cho nay lam "boot" thanh "BOOT    _  ".
    let clean = |s: &str, max: usize, empty_fallback: bool| -> String {
        let v: String = s
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "$%'-_@~`!(){}^#&".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .take(max)
            .collect();
        if v.is_empty() && empty_fallback {
            "_".to_string()
        } else {
            v
        }
    };
    let b = clean(&base, 8, true);
    let e = clean(&ext, 3, false);
    let mut out = [b' '; 11];
    for (i, c) in b.bytes().take(8).enumerate() {
        out[i] = c;
    }
    for (i, c) in e.bytes().take(3).enumerate() {
        out[8 + i] = c;
    }
    out
}

fn needs_lfn(name: &str) -> bool {
    let up = name.to_uppercase();
    let (base, ext) = match up.split_once('.') {
        Some((b, e)) => (b, e),
        None => (up.as_str(), ""),
    };
    !(base.len() <= 8
        && ext.len() <= 3
        && name == up
        && base
            .chars()
            .chain(ext.chars())
            .all(|c| c.is_ascii_alphanumeric() || "$%'-_@~`!(){}^#&".contains(c)))
}

fn lfn_checksum(sfn11: &[u8; 11]) -> u8 {
    let mut s: u8 = 0;
    for &c in sfn11 {
        s = s.rotate_right(1).wrapping_add(c);
    }
    s
}

/// Entry LFN, thứ tự NGƯỢC (FAT lưu ngược). Bám `mkfat.py::_lfn_entries` —
/// **NUL kết thúc nằm trong chunk cuối**, không tách chunk rỗng riêng (đó là lỗi
/// đã mắc và đã sửa, xem `OD-111` mục 5).
fn lfn_entries(name: &str, csum: u8) -> Vec<[u8; 32]> {
    let mut u: Vec<u8> = Vec::new();
    for unit in name.encode_utf16() {
        u.extend_from_slice(&unit.to_le_bytes());
    }
    u.extend_from_slice(&[0, 0]); // NUL terminator
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    let mut i = 0;
    while i < u.len() {
        let end = (i + 26).min(u.len());
        chunks.push(u[i..end].to_vec());
        i = end;
    }
    let n = chunks.len();
    let mut out: Vec<[u8; 32]> = Vec::with_capacity(n);
    for (idx, ch) in chunks.iter().enumerate() {
        let mut e = [0u8; 32];
        let seq = (idx + 1) as u8;
        let last = seq == n as u8;
        e[0] = seq | if last { 0x40 } else { 0 };
        e[11] = ATTR_LFN;
        e[12] = 0;
        e[13] = csum;
        e[26] = 0;
        e[27] = 0;
        let mut pad = ch.clone();
        pad.resize(26, 0xFF);
        for (k, off) in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30]
            .into_iter()
            .enumerate()
        {
            e[off] = pad[k * 2];
            e[off + 1] = pad[k * 2 + 1];
        }
        out.push(e);
    }
    out.reverse();
    out
}

fn dirent(name11: &[u8; 11], attr: u8, clus: u16, size: u32) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[..11].copy_from_slice(name11);
    e[11] = attr;
    e[26..28].copy_from_slice(&clus.to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
    e
}

fn name_entries(name: &str, clus: u16, size: u32, attr: u8) -> Vec<[u8; 32]> {
    let s11 = sfn(name);
    if !needs_lfn(name) {
        return vec![dirent(&s11, attr, clus, size)];
    }
    let csum = lfn_checksum(&s11);
    let mut v = lfn_entries(name, csum);
    v.push(dirent(&s11, attr, clus, size));
    v
}

// ---------------------------------------------------------------------------
// Dung FAT16
// ---------------------------------------------------------------------------

struct Builder {
    layout: Fat16Layout,
    blob: Vec<u8>,
    fat: Vec<u8>,
    next_cluster: u16,
}

impl Builder {
    fn new(layout: Fat16Layout) -> Self {
        // Vung du lieu phai phu HET phan con lai cua anh, khong dung o cluster
        // cuoi: `cluster_count * bytes_per_cluster` nho hon dung 1 phan cluster
        // cuoi => anh ngan hon kich thuoc yeu cau, 7z bao "Unexpected end of
        // archive" (loi da mac, bat bang doi chieu voi mkfat.py).
        let data_bytes =
            (layout.total_sectors as usize - layout.data_start_sector as usize) * SECTOR;
        let total = layout.data_start_sector as usize * SECTOR + data_bytes;
        Builder {
            layout,
            blob: vec![0u8; total],
            fat: vec![0u8; layout.fat_sectors as usize * SECTOR],
            next_cluster: 2,
        }
    }

    fn put_fat(&mut self, clus: u16, val: u16) {
        let o = clus as usize * 2;
        self.fat[o..o + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn alloc(&mut self, data: &[u8]) -> (u16, usize) {
        if data.is_empty() {
            return (0, 0);
        }
        let cbytes = self.layout.bytes_per_cluster();
        let n = data.len().div_ceil(cbytes);
        let first = self.next_cluster;
        if first as u32 + n as u32 > self.layout.cluster_count + 2 {
            return (0xFFFF, 0); // het cho — caller phai bao loi
        }
        for i in 0..n {
            let c = first + i as u16;
            let v = if i == n - 1 { 0xFFFF } else { c + 1 };
            self.put_fat(c, v);
        }
        self.next_cluster = first + n as u16;
        let off = self.layout.data_start_sector as usize * SECTOR + (first as usize - 2) * cbytes;
        self.blob[off..off + data.len()].copy_from_slice(data);
        (first, n)
    }

    fn write_boot_sector(&mut self, label: &[u8; 11]) {
        let l = self.layout;
        let mut bs = [0u8; SECTOR];
        bs[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
        bs[3..11].copy_from_slice(b"SEZOY   ");
        bs[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
        bs[13] = l.sectors_per_cluster;
        bs[14..16].copy_from_slice(&l.reserved_sectors.to_le_bytes());
        bs[16] = l.num_fats;
        bs[17..19].copy_from_slice(&l.root_entries.to_le_bytes());
        // TotSec16 = 0 khi >= 65536 sector; khi do dung TotSec32 (offset 32).
        let tot16 = if l.total_sectors < 65536 {
            l.total_sectors as u16
        } else {
            0
        };
        bs[19..21].copy_from_slice(&tot16.to_le_bytes());
        bs[21] = 0xF8; // media descriptor: fixed disk
        bs[22..24].copy_from_slice(&l.fat_sectors.to_le_bytes());
        bs[24..26].copy_from_slice(&32u16.to_le_bytes()); // SecPerTrk
        bs[26..28].copy_from_slice(&64u16.to_le_bytes()); // NumHeads
        bs[28..32].copy_from_slice(&0u32.to_le_bytes()); // HiddSec
        if tot16 == 0 {
            bs[32..36].copy_from_slice(&l.total_sectors.to_le_bytes());
        }
        bs[36] = 0x80; // DrvNum
        bs[38] = 0x29; // BootSig
        bs[39..43].copy_from_slice(&0x5E20_1125u32.to_le_bytes());
        bs[43..54].copy_from_slice(label);
        bs[54..62].copy_from_slice(b"FAT16   ");
        bs[510] = 0x55;
        bs[511] = 0xAA;
        self.blob[0..SECTOR].copy_from_slice(&bs);
    }

    fn flush_fats(&mut self) {
        let l = self.layout;
        let fat_bytes = l.fat_sectors as usize * SECTOR;
        for i in 0..l.num_fats as usize {
            let off = (l.reserved_sectors as usize + i * l.fat_sectors as usize) * SECTOR;
            self.blob[off..off + fat_bytes].copy_from_slice(&self.fat);
        }
    }
}

/// Dựng ảnh FAT16 (superfloppy: FAT ở sector 0) từ danh sách file.
///
/// Dùng cho ESP. Muốn media có MBR thì bọc bằng [`wrap_in_mbr`].
pub fn build_fat16(total_bytes: u64, files: &[MediaFile]) -> Result<Vec<u8>, String> {
    let layout = Fat16Layout::for_size(total_bytes)?;
    let mut b = Builder::new(layout);
    // FAT[0] = media + EOC, FAT[1] = EOC
    b.put_fat(0, 0xFFF8);
    b.put_fat(1, 0xFFFF);
    b.write_boot_sector(b"SEZOY      ");

    // Gom cay thu muc: duong dan thu muc -> danh sach (ten, con, size, is_dir)
    let mut dirs: Vec<String> = Vec::new();
    for f in files {
        let parts: Vec<&str> = f.path.trim_matches('/').split('/').collect();
        for k in 1..parts.len() {
            let d = parts[..k].join("/");
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    dirs.sort();
    let parent_of = |p: &str| -> String {
        match p.rsplit_once('/') {
            Some((a, _)) => a.to_string(),
            None => String::new(),
        }
    };

    // Cap phat file truoc (thu tu duong dan, xac dinh).
    let mut sorted: Vec<&MediaFile> = files.iter().collect();
    sorted.sort_by(|a, c| a.path.cmp(&c.path));
    let mut file_clus: Vec<(String, u16, u32)> = Vec::new();
    for f in &sorted {
        let (clus, _) = b.alloc(&f.data);
        if clus == 0xFFFF {
            return Err(format!("out of FAT space for {}", f.path));
        }
        file_clus.push((f.path.clone(), clus, f.data.len() as u32));
    }

    // Thu muc con, sau nhat truoc (de biet cluster con truoc khi ghi cha).
    let mut clus_of: Vec<(String, u16)> = Vec::new();
    for d in dirs.iter().rev() {
        let mut body: Vec<u8> = Vec::new();
        // Entry file trong thu muc nay
        for (path, clus, size) in &file_clus {
            if parent_of(path.trim_start_matches('/')) == d.trim_start_matches('/') {
                let name = path.rsplit('/').next().unwrap_or("");
                for e in name_entries(name, *clus, *size, ATTR_ARCH) {
                    body.extend_from_slice(&e);
                }
            }
        }
        // Thu muc con
        let mut subs: Vec<&String> = dirs.iter().filter(|s| parent_of(s) == *d).collect();
        subs.sort();
        for s in subs {
            let name = s.rsplit('/').next().unwrap_or("");
            let c = clus_of
                .iter()
                .find(|(p, _)| p == s)
                .map(|(_, c)| *c)
                .unwrap_or(0);
            for e in name_entries(name, c, 0, ATTR_DIR) {
                body.extend_from_slice(&e);
            }
        }
        // "." va ".." (FAT16 dung entry thuong tai cluster 0 = root)
        let mut full = Vec::new();
        full.extend_from_slice(&dirent(
            &{
                let mut n = [b' '; 11];
                n[0] = b'.';
                n
            },
            ATTR_DIR,
            0,
            0,
        ));
        full.extend_from_slice(&dirent(
            &{
                let mut n = [b' '; 11];
                n[0] = b'.';
                n[1] = b'.';
                n
            },
            ATTR_DIR,
            0,
            0,
        ));
        full.extend_from_slice(&body);
        while full.len() % 32 != 0 {
            full.push(0);
        }
        let (c, _) = b.alloc(&full);
        if c == 0xFFFF {
            return Err(format!("out of FAT space for directory {d}"));
        }
        clus_of.push((d.clone(), c));
    }

    // Root
    let mut root: Vec<u8> = Vec::new();
    for (path, clus, size) in &file_clus {
        let p = path.trim_start_matches('/');
        if !p.contains('/') {
            for e in name_entries(p, *clus, *size, ATTR_ARCH) {
                root.extend_from_slice(&e);
            }
        }
    }
    for d in &dirs {
        if !d.contains('/') {
            let c = clus_of
                .iter()
                .find(|(p, _)| p == d)
                .map(|(_, c)| *c)
                .unwrap_or(0);
            for e in name_entries(d, c, 0, ATTR_DIR) {
                root.extend_from_slice(&e);
            }
        }
    }
    let root_off = layout.root_dir_sector() as usize * SECTOR;
    let root_bytes = layout.root_entries as usize * 32;
    if root.len() > root_bytes {
        return Err(format!(
            "root dir tran: {} > {} byte ({} entry)",
            root.len(),
            root_bytes,
            root.len() / 32
        ));
    }
    b.blob[root_off..root_off + root.len()].copy_from_slice(&root);

    b.flush_fats();
    Ok(b.blob)
}

/// Bọc ảnh FAT trong MBR với **một** phân vùng (type `0x0E` FAT16 LBA) bắt đầu ở
/// sector `start_lba`, active (0x80) để BIOS thử nhánh trước.
///
/// Media thật **phải** có MBR + phân vùng: superfloppy không được Windows
/// auto-mount (bằng chứng ARM64 trong `SECURITY_HARDENING_PROGRESS.md` dòng 112).
pub fn wrap_in_mbr(fat: &[u8], start_lba: u32) -> Result<Vec<u8>, String> {
    if !fat.len().is_multiple_of(SECTOR) {
        return Err("FAT image is not a multiple of 512-byte sectors".into());
    }
    let sectors = (fat.len() / SECTOR) as u32;
    let mbr_bytes = start_lba as usize * SECTOR;
    let mut out = vec![0u8; mbr_bytes + fat.len()];
    // --- MBR ---
    let m = &mut out[0..SECTOR];
    m[440..444].copy_from_slice(&0x5E201125u32.to_le_bytes()); // disk signature
    let p = &mut m[446..446 + 16];
    p[0] = 0x80; // active
                 // CHS start: sector 2048 -> head 1, sector 1, cyl 0 (khong quan trong voi LBA)
    p[1..4].copy_from_slice(&[0x01, 0x01, 0x00]);
    p[4] = PART_TYPE_FAT16_LBA;
    p[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]); // CHS end (bao "het")
    p[8..12].copy_from_slice(&start_lba.to_le_bytes());
    p[12..16].copy_from_slice(&sectors.to_le_bytes());
    m[510] = 0x55;
    m[511] = 0xAA;
    out[mbr_bytes..].copy_from_slice(fat);
    Ok(out)
}

/// `OD-188`: bọc ảnh FAT trong **bảng phân vùng GPT** (protective MBR + GPT
/// header chính + bảng entry @LBA2 + header dự phòng ở sector cuối).
///
/// # Vì sao cần
///
/// `--image` trước đây luôn gọi [`wrap_in_mbr`] bất kể `--table`; người dùng
/// xin `--table gpt` vẫn nhận ảnh MBR (đo: ảnh 68 MiB có phân vùng type `0x0E`
/// @LBA 2048, `EFI PART` = 0). Ảnh GPT mới boot được trên firmware UEFI thật
/// và khớp với đĩa do `create_media` ghi.
///
/// Bố cục (khớp `create_media`): LBA 0 protective MBR · LBA 1 GPT header ·
/// LBA 2..33 bảng entry (128 entry) · `start_lba` dữ liệu FAT · 33 sector cuối
/// (bảng + header dự phòng). Trả ảnh có tổng sector = `start_lba + fat_sectors
/// + 33`.
pub fn wrap_in_gpt(fat: &[u8], start_lba: u32) -> Result<Vec<u8>, String> {
    use crate::table::gpt;
    if !fat.len().is_multiple_of(SECTOR) {
        return Err("FAT image is not a multiple of 512-byte sectors".into());
    }
    // EFI System Partition GUID: C12A7328-F81F-11D2-BA4B-00A0C93EC93B
    const ESP_GUID: [u8; 16] = [
        0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9,
        0x3B,
    ];
    let fat_sectors = (fat.len() / SECTOR) as u64;
    // 128 entry * 128 B = 16384 B = 32 sector
    const N_ENT: u32 = 128;
    const TBL_SECTORS: u64 = (N_ENT as u64 * 128) / SECTOR as u64; // 32
    let data_start = start_lba as u64;
    let data_end = data_start + fat_sectors - 1;
    let last_lba = data_end + TBL_SECTORS + 1; // + backup table + backup header
    let total_sectors = last_lba + 1;
    let mut out = vec![0u8; total_sectors as usize * SECTOR as usize];

    // --- Protective MBR @LBA0 ---
    {
        let m = &mut out[0..SECTOR];
        m[440..444].copy_from_slice(&0x5E201125u32.to_le_bytes());
        let p = &mut m[446..446 + 16];
        p[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
        p[4] = 0xEE; // GPT protective
        p[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
        p[8..12].copy_from_slice(&1u32.to_le_bytes());
        p[12..16].copy_from_slice(&((total_sectors.min(u32::MAX as u64) - 1) as u32).to_le_bytes());
        m[510] = 0x55;
        m[511] = 0xAA;
    }

    // --- Bảng entry @LBA2 ---
    let mut table = vec![0u8; (N_ENT as usize) * 128];
    gpt::build_entry_into(
        &mut table, 0, ESP_GUID, [0x11; 16], data_start, data_end, "SEZOY",
    );
    let tbl_off = 2 * SECTOR as usize;
    out[tbl_off..tbl_off + table.len()].copy_from_slice(&table);

    // --- Header chính @LBA1 ---
    let mut h = gpt::build_header(1, last_lba, 2, N_ENT, data_start, data_end);
    gpt::set_crc_header(&mut h, &table);
    out[SECTOR as usize..2 * SECTOR as usize].copy_from_slice(&h);

    // --- Header dự phòng @last_lba + bảng dự phòng ngay trước ---
    let bak_tbl_off = (last_lba - TBL_SECTORS + 1) as usize * SECTOR as usize;
    out[bak_tbl_off..bak_tbl_off + table.len()].copy_from_slice(&table);
    let mut hb = gpt::build_header(
        last_lba,
        1,
        last_lba - TBL_SECTORS + 1,
        N_ENT,
        data_start,
        data_end,
    );
    gpt::set_crc_header(&mut hb, &table);
    out[last_lba as usize * SECTOR as usize..(last_lba + 1) as usize * SECTOR as usize]
        .copy_from_slice(&hb);

    // --- Dữ liệu FAT ---
    let d = data_start as usize * SECTOR as usize;
    out[d..d + fat.len()].copy_from_slice(fat);
    Ok(out)
}

/// `OD-191`: bọc ảnh FAT trong **GPT + mã boot Legacy BIOS** — dành cho media
/// **GPT + BIOS** (ô O4/O6 của ma trận 6 ô).
///
/// # Vì sao cần (lỗi thật đo 2026-12-07)
///
/// [`wrap_in_gpt`] chỉ có **một** entry (ESP @`start_lba`). Trên GPT, BIOS không
/// có "MBR gap" để chứa `core.img`: nó cần một **phân vùng BIOS Boot** riêng
/// (type `0xEF02`). Đường `--image` cũ (`pack_full`) lại ghi `core.img` vào
/// **byte 512 = LBA 1** — đúng chỗ **GPT header** — nên **xoá sạch** header +
/// bảng phân vùng vừa dựng. Kết quả đo trên VM `win10x86` boot ảnh O4: GRUB
/// nạp được (boot.img @LBA0 đúng) nhưng `part_gpt` không tìm thấy bảng ⇒
/// prefix `(hd0,2)` vô nghĩa ⇒ rơi `grub>` shell.
///
/// # Bố cục (khớp `examples/dual-sb-img.rs::layout_gpt` đã ĐO PASS)
///
/// ```text
/// LBA 0        protective MBR (type 0xEE), boot.img trỏ BIOS Boot
/// LBA 1        GPT header chính
/// LBA 2..33    bảng entry (128)
/// LBA 2048     P1 BIOS Boot (0xEF02, 1024 KiB) — chứa core.img, vá blocklist
/// LBA 3072     P2 ESP (C12A7328-.., fat_sectors) — chứa dữ liệu FAT
/// LBA cuối     header dự phòng; ngay trước nó là bảng dự phòng
/// ```
///
/// `boot_img` phải là **512 byte gốc** của `boot.img` (KHÔNG cắt 440 — hàm này
/// tự chép 440 byte mã rồi giữ nguyên bảng phân vùng bảo vệ đã dựng).
pub fn wrap_in_gpt_legacy(fat: &[u8], core: &[u8], boot_img: &[u8]) -> Result<Vec<u8>, String> {
    use crate::legacy::{patch_blocklist, patch_boot_img};
    use crate::table::gpt;
    if !fat.len().is_multiple_of(SECTOR) {
        return Err("FAT image is not a multiple of 512-byte sectors".into());
    }
    if boot_img.len() != 512 {
        return Err(format!("boot.img must be 512 bytes, got {}", boot_img.len()));
    }
    let core_sectors = (core.len().div_ceil(SECTOR)) as u64;
    const BIOS_LBA: u64 = DEFAULT_PART_START_LBA as u64; // 2048
    const BIOS_N: u64 = 2048; // 1024 KiB — đủ cho core.img i386-pc
    if core_sectors > BIOS_N {
        return Err(format!(
            "core.img {core_sectors} sectors exceed the BIOS Boot partition {BIOS_N}"
        ));
    }
    let esp_lba = BIOS_LBA + BIOS_N; // 3072
    let esp_n = (fat.len() / SECTOR) as u64;
    let data_end = esp_lba + esp_n - 1;
    const N_ENT: u32 = 128;
    const TBL_SECTORS: u64 = (N_ENT as u64 * 128) / SECTOR as u64; // 32
    let last_lba = data_end + TBL_SECTORS + 1;
    let total_sectors = last_lba + 1;
    let mut out = vec![0u8; total_sectors as usize * SECTOR];

    // --- 1. core.img @BIOS Boot, vá blocklist trỏ lba+1 (không phải LBA2) ---
    {
        let mut c = core.to_vec();
        let can = (core_sectors as usize) * SECTOR;
        c.resize(can, 0);
        patch_blocklist(&mut c, BIOS_LBA, core_sectors)
            .map_err(|e| format!("patch blocklist: {e}"))?;
        let off = BIOS_LBA as usize * SECTOR;
        out[off..off + c.len()].copy_from_slice(&c);
    }

    // --- 2. Dữ liệu FAT @ESP ---
    {
        let d = esp_lba as usize * SECTOR;
        out[d..d + fat.len()].copy_from_slice(fat);
    }

    // --- 3. Bảng entry @LBA2 (P1 BIOS Boot 0xEF02, P2 ESP) ---
    let mut table = vec![0u8; (N_ENT as usize) * 128];
    gpt::build_entry_into(
        &mut table,
        0,
        gpt::BIOS_BOOT_TYPE,
        [0x11; 16],
        BIOS_LBA,
        BIOS_LBA + BIOS_N - 1,
        "SEZOY_GRUB",
    );
    gpt::build_entry_into(
        &mut table,
        1,
        gpt::ESP_TYPE,
        [0x22; 16],
        esp_lba,
        data_end,
        "SEZOY_BOOT",
    );
    let tbl_off = 2 * SECTOR;
    out[tbl_off..tbl_off + table.len()].copy_from_slice(&table);

    // --- 4. Header chính @LBA1 + header/bảng dự phòng ở cuối ---
    // Dải "usable" 34..(last_lba-33) theo chuẩn GPT.
    let usable_start = 34u64;
    let usable_end = last_lba - TBL_SECTORS - 1;
    let mut h = gpt::build_header(1, last_lba, 2, N_ENT, usable_start, usable_end);
    gpt::set_crc_header(&mut h, &table);
    out[SECTOR..2 * SECTOR].copy_from_slice(&h);
    let bak_tbl_off = (last_lba - TBL_SECTORS + 1) as usize * SECTOR;
    out[bak_tbl_off..bak_tbl_off + table.len()].copy_from_slice(&table);
    let mut hb = gpt::build_header(
        last_lba,
        1,
        last_lba - TBL_SECTORS + 1,
        N_ENT,
        usable_start,
        usable_end,
    );
    gpt::set_crc_header(&mut hb, &table);
    out[last_lba as usize * SECTOR..(last_lba + 1) as usize * SECTOR].copy_from_slice(&hb);

    // --- 5. Protective MBR @LBA0 (dựng trước) rồi boot.img trỏ BIOS Boot ---
    {
        let m = &mut out[0..SECTOR];
        let p = &mut m[446..446 + 16];
        p[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
        p[4] = 0xEE; // GPT protective
        p[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
        p[8..12].copy_from_slice(&1u32.to_le_bytes());
        p[12..16].copy_from_slice(&((total_sectors.min(u32::MAX as u64) - 1) as u32).to_le_bytes());
        m[510] = 0x55;
        m[511] = 0xAA;
    }
    let mbr_goc = out[440..512].to_vec(); // 72 byte: bảng phân vùng + 55AA
    let s0 =
        patch_boot_img(boot_img, BIOS_LBA, &mbr_goc).map_err(|e| format!("patch boot.img: {e}"))?;
    out[0..SECTOR].copy_from_slice(&s0);

    Ok(out)
}

/// sha256 của một blob — dùng cho test byte-exact.
pub fn sha256_hex(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    h.finalize().iter().map(|x| format!("{x:02x}")).collect()
}

/// Kích thước mặc định cho ESP: 64 MiB (khớp `OD-111`).
pub const DEFAULT_ESP_BYTES: u64 = 64 * 1024 * 1024;
/// LBA bắt đầu mặc định cho phân vùng đầu (1 MiB — chuẩn cho media USB).
pub const DEFAULT_PART_START_LBA: u32 = 2048;

#[cfg(test)]
mod tests {
    use super::*;

    /// Bộ đọc FAT16 TỐI THIỂU — viết ĐỘC LẬP với bộ ghi, để round-trip thật sự có
    /// ý nghĩa (dùng chung hàm thì lỗi sẽ tự che đi).
    struct Reader<'a> {
        b: &'a [u8],
        layout: Fat16Layout,
    }

    impl<'a> Reader<'a> {
        fn new(b: &'a [u8]) -> Self {
            let total = (b.len() / SECTOR) as u32;
            let spc = b[13];
            let reserved = u16::from_le_bytes([b[14], b[15]]);
            let nfats = b[16];
            let root_ents = u16::from_le_bytes([b[17], b[18]]);
            let fatsz = u16::from_le_bytes([b[22], b[23]]);
            let root_sec = (root_ents as u32 * 32).div_ceil(512);
            let data_start = reserved as u32 + nfats as u32 * fatsz as u32 + root_sec;
            let nclusters = (total - data_start) / spc as u32;
            Reader {
                b,
                layout: Fat16Layout {
                    total_sectors: total,
                    reserved_sectors: reserved,
                    num_fats: nfats,
                    root_entries: root_ents,
                    sectors_per_cluster: spc,
                    fat_sectors: fatsz,
                    data_start_sector: data_start,
                    cluster_count: nclusters,
                },
            }
        }

        fn fat(&self, c: u16) -> u16 {
            let o = self.layout.reserved_sectors as usize * SECTOR + c as usize * 2;
            u16::from_le_bytes([self.b[o], self.b[o + 1]])
        }

        fn cluster_bytes(&self, c: u16) -> &'a [u8] {
            // cluster 0/1 la marker, khong phai vung du lieu (truong hop thu muc
            // con chua duoc gan cluster => tra rong thay vi panic).
            if c < 2 {
                return &self.b[0..0];
            }
            let cb = self.layout.bytes_per_cluster();
            let off = self.layout.data_start_sector as usize * SECTOR + (c as usize - 2) * cb;
            &self.b[off..off + cb]
        }

        fn dir_entries(&self, cluster: u16) -> Vec<[u8; 32]> {
            let mut out = Vec::new();
            let mut c = cluster;
            loop {
                let cb = self.cluster_bytes(c);
                if cb.is_empty() {
                    return out;
                }
                for i in (0..cb.len()).step_by(32) {
                    let mut e = [0u8; 32];
                    e.copy_from_slice(&cb[i..i + 32]);
                    if e[0] == 0 {
                        return out;
                    }
                    out.push(e);
                }
                let n = self.fat(c);
                if n >= 0xFFF8 {
                    return out;
                }
                c = n;
            }
        }

        /// FAT16: root directory la vung CO DINH (`root_entries` * 32 byte tai
        /// `root_dir_sector()`), KHONG phai mot cluster. `list(0)` dung ham nay.
        fn root_entries(&self) -> Vec<[u8; 32]> {
            let off = self.layout.root_dir_sector() as usize * SECTOR;
            let mut out = Vec::new();
            for i in (0..self.layout.root_entries as usize * 32).step_by(32) {
                let mut e = [0u8; 32];
                e.copy_from_slice(&self.b[off + i..off + i + 32]);
                if e[0] == 0 {
                    break;
                }
                out.push(e);
            }
            out
        }

        /// Cluster 0 = doc vung root co dinh; cluster >= 2 = thu muc thuong.
        fn entries_of(&self, cluster: u16) -> Vec<[u8; 32]> {
            if cluster == 0 {
                self.root_entries()
            } else {
                self.dir_entries(cluster)
            }
        }

        /// Liet ke (ten, la_thu_muc, cluster, size) trong mot thu muc.
        fn list(&self, cluster: u16) -> Vec<(String, bool, u16, u32)> {
            let mut out = Vec::new();
            let mut lfn: Vec<u8> = Vec::new();
            for e in self.entries_of(cluster) {
                if e[11] == ATTR_LFN {
                    let mut part = Vec::new();
                    for off in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30] {
                        part.push(e[off]);
                        part.push(e[off + 1]);
                    }
                    lfn.splice(0..0, part);
                    continue;
                }
                let raw = &e[0..11];
                let name = if !lfn.is_empty() {
                    let u16s: Vec<u16> = lfn
                        .chunks(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let s: String = String::from_utf16_lossy(&u16s);
                    lfn.clear();
                    // Cat tai NUL DAU TIEN: phan dem sau la 0xFFFF, khong phai
                    // ky tu that.
                    s.split('\u{0}').next().unwrap_or("").to_string()
                } else {
                    let base = String::from_utf8_lossy(&raw[0..8]).trim_end().to_string();
                    let ext = String::from_utf8_lossy(&raw[8..11]).trim_end().to_string();
                    if ext.is_empty() {
                        base
                    } else {
                        format!("{base}.{ext}")
                    }
                };
                let is_dir = e[11] & ATTR_DIR != 0;
                if name == "." || name == ".." {
                    continue;
                }
                let clus = u16::from_le_bytes([e[26], e[27]]);
                let size = u32::from_le_bytes([e[28], e[29], e[30], e[31]]);
                out.push((name, is_dir, clus, size));
            }
            out
        }

        fn read_file(&self, clus: u16, size: u32) -> Vec<u8> {
            let mut out = Vec::new();
            let mut c = clus;
            while out.len() < size as usize && c >= 2 {
                out.extend_from_slice(self.cluster_bytes(c));
                let n = self.fat(c);
                if n >= 0xFFF8 {
                    break;
                }
                c = n;
            }
            out.truncate(size as usize);
            out
        }
    }

    fn sample_files() -> Vec<MediaFile> {
        vec![
            MediaFile::new("/EFI/BOOT/BOOTX64.EFI", vec![0xAA; 5000]),
            MediaFile::new("/EFI/BOOT/grubx64.efi", vec![0xBB; 300]),
            MediaFile::new("/EFI/BOOT/IPXE.EFI", vec![0xCC; 1]),
            MediaFile::new(
                "/boot/grub/x86_64-efi/chain.mod",
                (0..9000).map(|i| (i % 251) as u8).collect(),
            ),
            MediaFile::new("/boot/grub/grub.cfg", b"echo hello\n".to_vec()),
            MediaFile::new(
                "/EFI/ubuntu/grub.cfg",
                b"set prefix=($root)/boot/grub\n".to_vec(),
            ),
        ]
    }

    #[test]
    fn layout_for_64mib_matches_known_values() {
        // mkfat.py voi 64 MiB FAT16 cho: spc=4, clusters=32695 (OD-111).
        let l = Fat16Layout::for_size(DEFAULT_ESP_BYTES).unwrap();
        assert_eq!(l.sectors_per_cluster, 4);
        assert_eq!(l.cluster_count, 32695, "khop ket qua mkfat.py");
        assert_eq!(l.root_entries, 512);
        assert_eq!(l.num_fats, 2);
        assert_eq!(l.reserved_sectors, 1);
    }

    #[test]
    fn layout_rejects_absurd_sizes() {
        assert!(Fat16Layout::for_size(64 * 1024).is_err(), "qua nho");
        assert!(
            Fat16Layout::for_size(4 * 1024 * 1024 * 1024).is_err(),
            "4 GiB qua nhieu cluster cho FAT16"
        );
    }

    #[test]
    fn sfn_matches_python_reference() {
        // Gia tri lay tu chay mkfat._sfn (OD-111).
        let cases = [
            ("boot", "BOOT       "),
            ("x86_64-efi", "X86_64-E   "),
            ("grub.cfg", "GRUB    CFG"),
            ("IPXE.EFI", "IPXE    EFI"),
            ("shim_ipxe.efi", "SHIM_IPXEFI"),
            ("mmx64.efi", "MMX64   EFI"),
            ("BOOTX64.EFI", "BOOTX64 EFI"),
        ];
        for (input, want) in cases {
            let got = String::from_utf8_lossy(&sfn(input)).to_string();
            assert_eq!(got, want, "sfn({input})");
        }
    }

    #[test]
    fn needs_lfn_classification() {
        assert!(!needs_lfn("IPXE.EFI"));
        assert!(!needs_lfn("BOOTX64.EFI"));
        assert!(needs_lfn("boot"), "chu thuong => can LFN");
        assert!(needs_lfn("x86_64-efi"), "10 ky tu => can LFN");
        assert!(needs_lfn("grub.cfg"), "co khoang trong SFN => can LFN");
    }

    #[test]
    fn lfn_checksum_matches_python() {
        // mkfat._lfn_checksum: 'BOOT       ' = 0xDD, 'X86_64-E   ' = 0x4D,
        // 'GRUB    CFG' = 0x92.
        assert_eq!(lfn_checksum(&sfn("boot")), 0xDD);
        assert_eq!(lfn_checksum(&sfn("x86_64-efi")), 0x4D);
        assert_eq!(lfn_checksum(&sfn("grub.cfg")), 0x92);
    }

    #[test]
    fn output_size_equals_requested_size() {
        // Loi da mac: anh ngan hon yeu cau 1 phan cluster => 7z "Unexpected end
        // of archive". Doi chieu mkfat.py (OD-111): 64 MiB -> 67108864 B dung.
        let img = build_fat16(DEFAULT_ESP_BYTES, &sample_files()).unwrap();
        assert_eq!(img.len() as u64, DEFAULT_ESP_BYTES);
        for mib in [32u64, 64, 128] {
            let n = mib * 1024 * 1024;
            let im = build_fat16(n, &sample_files()).unwrap();
            assert_eq!(im.len() as u64, n, "{mib} MiB phai ra dung kich thuoc");
        }
    }

    #[test]
    fn roundtrip_recovers_every_file() {
        let files = sample_files();
        let img = build_fat16(DEFAULT_ESP_BYTES, &files).unwrap();
        let r = Reader::new(&img);

        let root = r.list(0);
        let names: Vec<&str> = root.iter().map(|(n, ..)| n.as_str()).collect();
        assert!(names.contains(&"EFI"), "root thieu EFI: {names:?}");
        assert!(names.contains(&"boot"), "root thieu boot: {names:?}");
        assert!(
            root.iter().find(|(n, ..)| n == "EFI").unwrap().1,
            "EFI la thu muc"
        );

        let efi_clus = root.iter().find(|(n, ..)| n == "EFI").unwrap().2;
        let efi = r.list(efi_clus);
        assert!(
            efi.iter().any(|(n, d, ..)| n == "BOOT" && *d),
            "EFI/BOOT: {efi:?}"
        );
        let boot_clus = efi.iter().find(|(n, ..)| n == "BOOT").unwrap().2;
        let boot = r.list(boot_clus);
        let bnames: Vec<&str> = boot.iter().map(|(n, ..)| n.as_str()).collect();
        for want in ["BOOTX64.EFI", "grubx64.efi", "IPXE.EFI"] {
            assert!(bnames.contains(&want), "thieu {want} trong {bnames:?}");
        }

        // Noi dung tung file phai khop byte.
        for f in &files {
            let mut c = 0u16;
            let parts: Vec<&str> = f.path.trim_matches('/').split('/').collect();
            let mut found: Option<(u16, u32)> = None;
            for (i, part) in parts.iter().enumerate() {
                let entries = r.list(c);
                let e = entries
                    .iter()
                    .find(|(n, ..)| n == part)
                    .unwrap_or_else(|| panic!("khong thay {part} trong {}", f.path));
                if i == parts.len() - 1 {
                    found = Some((e.2, e.3));
                } else {
                    c = e.2;
                }
            }
            let (clus, size) = found.unwrap();
            let got = r.read_file(clus, size);
            assert_eq!(got.len(), f.data.len(), "kich thuoc {} sai", f.path);
            assert_eq!(got, f.data, "noi dung {} sai", f.path);
        }
    }

    #[test]
    fn lfn_name_survives_roundtrip() {
        // 'x86_64-efi' la 10 ky tu => phai qua LFN, khong duoc mat thanh SFN.
        let files = vec![MediaFile::new(
            "/boot/grub/x86_64-efi/chain.mod",
            vec![1, 2, 3],
        )];
        let img = build_fat16(DEFAULT_ESP_BYTES, &files).unwrap();
        let r = Reader::new(&img);
        let boot = r.list(0);
        let bc = boot.iter().find(|(n, ..)| n == "boot").unwrap().2;
        let grub = r.list(bc);
        let gc = grub.iter().find(|(n, ..)| n == "grub").unwrap().2;
        let names: Vec<String> = r.list(gc).iter().map(|(n, ..)| n.clone()).collect();
        assert!(
            names.iter().any(|n| n == "x86_64-efi"),
            "LFN bi mat, con: {names:?}"
        );
    }

    #[test]
    fn output_is_deterministic() {
        let a = build_fat16(DEFAULT_ESP_BYTES, &sample_files()).unwrap();
        let b = build_fat16(DEFAULT_ESP_BYTES, &sample_files()).unwrap();
        assert_eq!(sha256_hex(&a), sha256_hex(&b));
    }

    #[test]
    fn oversized_root_is_rejected() {
        // root_entries=512 => toi da ~512 entry. 600 file o root phai bao loi.
        let many: Vec<MediaFile> = (0..600)
            .map(|i| MediaFile::new(format!("/F{i:04}.BIN"), vec![0u8; 16]))
            .collect();
        assert!(
            build_fat16(DEFAULT_ESP_BYTES, &many).is_err(),
            "phai bao tran root"
        );
    }

    #[test]
    fn mbr_wraps_partition_correctly() {
        let fat = build_fat16(DEFAULT_ESP_BYTES, &sample_files()).unwrap();
        let media = wrap_in_mbr(&fat, DEFAULT_PART_START_LBA).unwrap();
        assert_eq!(&media[510..512], &[0x55, 0xAA], "MBR signature");
        let p = &media[446..462];
        assert_eq!(p[0], 0x80, "active");
        assert_eq!(p[4], PART_TYPE_FAT16_LBA);
        let lba = u32::from_le_bytes([p[8], p[9], p[10], p[11]]);
        assert_eq!(lba, DEFAULT_PART_START_LBA);
        let count = u32::from_le_bytes([p[12], p[13], p[14], p[15]]);
        assert_eq!(count as usize * SECTOR, fat.len());
        let off = DEFAULT_PART_START_LBA as usize * SECTOR;
        assert_eq!(&media[off..off + 3], &[0xEB, 0x3C, 0x90], "boot sector FAT");
        assert_eq!(&media[off..off + fat.len()], &fat[..]);
        assert!(
            media[462..510].iter().all(|&b| b == 0),
            "khong phan vung thua"
        );
    }

    #[test]
    fn mbr_rejects_unaligned_fat() {
        assert!(wrap_in_mbr(&[0u8; 100], 2048).is_err());
    }

    #[test]
    fn root_dir_entries_use_dir_attribute() {
        // Loi da mac o mkfat.py: thu muc bi ghi ATTR_ARCH (0x20) => firmware
        // liet ke EFI/BOOT nhu FILE. Kiem lai byte attribute truc tiep.
        let img = build_fat16(DEFAULT_ESP_BYTES, &sample_files()).unwrap();
        let r = Reader::new(&img);
        let root_off = r.layout.root_dir_sector() as usize * SECTOR;
        let mut seen = false;
        for i in (0..r.layout.root_entries as usize * 32).step_by(32) {
            let e = &img[root_off + i..root_off + i + 32];
            if e[0] == 0 {
                break;
            }
            if e[11] == ATTR_LFN {
                continue;
            }
            if &e[0..8] == b"EFI     " {
                assert_eq!(e[11] & ATTR_DIR, ATTR_DIR, "EFI phai co bit directory");
                seen = true;
            }
        }
        assert!(seen, "khong tim thay entry EFI trong root");
    }
}

#[cfg(test)]
mod od188_tests {
    use super::*;

    /// `OD-188`: `--image --table gpt` phải sinh **bảng GPT thật**, không phải
    /// MBR. Trước sửa: protective MBR type = 0x0E, `EFI PART` = 0.
    #[test]
    fn wrap_in_gpt_produces_real_gpt_table() {
        let fat = build_fat16(64 * 1024 * 1024, &[]).expect("fat");
        let img = wrap_in_gpt(&fat, 2048).expect("gpt");
        // Protective MBR
        assert_eq!(img[450], 0xEE, "protective partition type phai la 0xEE");
        assert_eq!(&img[510..512], &[0x55, 0xAA], "MBR signature");
        // Primary header
        assert_eq!(&img[512..520], b"EFI PART", "GPT header @LBA1");
        let tbl_lba = u64::from_le_bytes(img[512 + 72..512 + 80].try_into().unwrap());
        assert_eq!(tbl_lba, 2, "bang entry @LBA2");
        // ESP entry type C12A7328-F81F-11D2-BA4B-00A0C93EC93B
        let t = 2 * 512;
        assert_eq!(
            img[t..t + 16].to_vec(),
            vec![
                0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E,
                0xC9, 0x3B
            ],
            "P1 phai la EFI System Partition"
        );
        let start = u64::from_le_bytes(img[t + 32..t + 40].try_into().unwrap());
        assert_eq!(start, 2048, "du lieu FAT bat dau @LBA 2048");
        // Backup header o sector cuoi
        let last = img.len() / 512 - 1;
        assert_eq!(
            &img[last * 512..last * 512 + 8],
            b"EFI PART",
            "backup header"
        );
    }

    /// Toàn vẹn dữ liệu FAT: byte FAT phải nằm đúng `start_lba`.
    #[test]
    fn wrap_in_gpt_places_fat_at_start_lba() {
        let files = vec![MediaFile::new("/A.TXT", b"hello".to_vec())];
        let fat = build_fat16(32 * 1024 * 1024, &files).expect("fat");
        let img = wrap_in_gpt(&fat, 2048).expect("gpt");
        let off = 2048 * 512;
        assert_eq!(&img[off..off + fat.len()], &fat[..], "du lieu FAT khop");
        assert!(img.len() > off + fat.len(), "co backup tail");
    }
}
