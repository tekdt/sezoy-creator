//! `legacy.rs` — nhúng GRUB2 **Legacy BIOS** vào media GPT, để **cùng một media**
//! khởi động được **cả UEFI lẫn Legacy BIOS** (yêu cầu BẮT BUỘC của owner).
//!
//! # Vì sao cần phân vùng riêng trên GPT
//!
//! GNU GRUB Manual 2.16 §4.4 *BIOS installation*:
//!
//! > *"With this format, it is possible to reserve a whole partition for GRUB,
//! > called the BIOS Boot Partition. GRUB can then be embedded into that
//! > partition without the risk of being overwritten by other software. (…)
//! > you should make sure that it is at least 31 KiB in size. (…) **You must
//! > also make sure that it has the proper partition type** (…) With
//! > partitioning programs that require setting the GUID directly, it should be
//! > `21686148-6449-6e6f-744e656564454649`."*
//!
//! Trên **MBR**, GRUB nhúng vào "MBR gap" (~1 MiB trước phân vùng đầu). Trên
//! **GPT** không có khoảng đó một cách bảo đảm ⇒ **phải có phân vùng riêng**
//! đúng type `0xEF02`.
//!
//! # Cơ chế nhúng (đọc từ nguồn GRUB2 2.12, không suy đoán)
//!
//! ## Bước 1 — `boot.img` vào LBA 0
//!
//! `include/grub/i386/pc/boot.h`:
//!
//! | offset | hằng số | ý nghĩa |
//! |---|---|---|
//! | `0x5C` | `GRUB_BOOT_MACHINE_KERNEL_SECTOR` | LBA 32 bit **thấp** của `core.img` |
//! | `0x60` | (liền sau) | LBA 32 bit **cao** |
//! | `0x64` | `GRUB_BOOT_MACHINE_BOOT_DRIVE` | `0xFF` = "dùng đĩa đang boot" |
//! | `0x1BE` | `GRUB_BOOT_MACHINE_PART_START` | bảng phân vùng |
//!
//! ⚠️ **Không có trường "last_sector"** ở `0x60`. Bản trước của module này
//! (`OD-146`) đọc `0x60` thành "last_sector" rồi đặt `286` ⇒
//! `kernel_sector_high = 286` ⇒ LBA = `1 + 286 × 2^32` ⇒ `GRUB Geom Error`.
//! Gói `boot.img` của **cả** GRUB2 chính thức **và** Ventoy đều có
//! `kernel_sector = 1`, `high = 0`, `boot_drive = 0xFF`. `high = 0` là **ĐÚNG**.
//!
//! ## Bước 2 — `core.img` vào sector đầu của BIOS Boot Partition
//!
//! `grub-core/boot/i386/pc/diskboot.S`: sector đầu của `core.img` đọc bảng
//! **blocklist** ở **cuối chính sector đó**, rồi nạp phần còn lại **từ LBA
//! tuyệt đối ghi trong bảng**. `grub-mkimage` để mặc định `start = 2` (giả định
//! `core.img` nằm ngay sau `boot.img`) ⇒ đặt vào phân vùng mà **không patch**
//! thì `diskboot` đọc vùng trống và **đứng ở `GRUB loading...` mãi mãi**.
//!
//! Bố cục blocklist (**12 byte**, `GRUB_BOOT_MACHINE_LIST_SIZE = 12`):
//!
//! ```text
//! 0x1F4  start  (u32)   LBA sector TIẾP THEO cần đọc
//! 0x1F8  high   (u32)   32 bit cao của LBA
//! 0x1FC  len    (u16)   số sector cần đọc
//! 0x1FE  seg    (u16)   segment đích (giữ nguyên 0x0820)
//! ```
//!
//! ⚠️ Bố cục này phải đọc trên `core.img` **GỐC chưa bị patch**. Lần đầu tôi
//! suy sai (10 byte, `len` ở `0x1FA`) vì đọc trên một **file ảnh đã bị ghi đè
//! trước đó**, thấy hai ô `29 01` cạnh nhau.
//!
//! # An toàn
//!
//! Module này **gọi `grub-mkimage`** (sinh `core.img`) — đọc/ghi **file**, không
//! chạm thiết bị. Nó **KHÔNG** gọi `grub-bios-setup.exe`/`grub-install`: đo được
//! rằng bản Windows của công cụ đó in `PhysicalDrive0,gpt5` và đọc **sector 0
//! của ổ đĩa máy** để dò hệ thống file ⇒ rủi ro không đáng.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Command;

/// GUID loại **BIOS Boot Partition** = `21686148-6449-6E6F-744E-656564454649`
/// theo thứ tự byte trên đĩa. `CH-1304`: dùng chung hằng với `table::gpt` để
/// không còn hai bản sao lệch nhau (bản trong `table` từng lệch 3 byte).
pub use crate::table::gpt::BIOS_BOOT_TYPE;

/// Kích thước BIOS Boot Partition mặc định: **1 MiB**.
///
/// Manual GRUB nói tối thiểu **31 KiB** và khuyến nghị "lớn hơn, ví dụ 1 MiB,
/// để còn chỗ phát triển". `core.img` của ta ~160 KB ⇒ 1 MiB dư.
pub const BIOS_BOOT_BYTES: u64 = 1024 * 1024;

/// Offset các trường blocklist trong sector đầu của `core.img`.
pub const BL_START: usize = 0x1F4;
pub const BL_HIGH: usize = 0x1F8;
pub const BL_LEN: usize = 0x1FC;
pub const BL_SEG: usize = 0x1FE;

/// Offset các trường trong `boot.img`.
pub const KERNEL_SECTOR_LO: usize = 0x5C;
pub const KERNEL_SECTOR_HI: usize = 0x60;
pub const BOOT_DRIVE_OFF: usize = 0x64;
/// `boot_drive = 0xFF` nghĩa là "dùng đĩa mà firmware vừa khởi động từ nó".
pub const BOOT_DRIVE_FIRMWARE: u8 = 0xFF;

/// Số byte **code** của `boot.img` cần chép vào LBA 0.
///
/// 440, không phải 512: bytes `440..510` là **bảng phân vùng MBR**, và ta
/// **giữ nguyên** bảng do `gptman` ghi (MBR bảo vệ `0xEE`). Ghi đè cả 512 sẽ
/// phá bảng phân vùng.
pub const BOOT_IMG_CODE_BYTES: usize = 440;

/// Lý do nhúng thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyError {
    /// Thiếu `boot.img` hoặc `core.img`.
    ThieuFile { path: String, reason_do: String },
    /// `boot.img` không phải 512 byte.
    BootImgSaiKichThuoc(usize),
    /// `core.img` lớn hơn BIOS Boot Partition.
    CoreQuaLon { need: u64, co: u64 },
    /// Không tìm thấy phân vùng BIOS Boot trong bảng GPT.
    KhongCoPhanVungBios,
    /// Lỗi vào/ra.
    Io(String),
    /// `grub-mkimage` thất bại.
    MkImage(String),
    /// `OD-176`: file `core.img` bị **phân mảnh** — blocklist GRUB một dãy
    /// không mô tả được; phải dừng, không ghi bừa.
    PhanManh { so_manh: usize, chi_tiet: String },
    /// `OD-176`: blocklist dựng ra không trỏ đúng LBA của `core.img`.
    BlocklistSai { mong_doi: u64, thuc_te: u64 },
}

impl core::fmt::Display for LegacyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            LegacyError::ThieuFile { path, reason_do } => {
                write!(f, "missing {path}: {reason_do}")
            }
            LegacyError::BootImgSaiKichThuoc(n) => {
                write!(f, "boot.img must be 512 bytes, got {n}")
            }
            LegacyError::CoreQuaLon { need, co } => {
                write!(f, "core.img {need} bytes exceed the {co}-byte partition")
            }
            LegacyError::KhongCoPhanVungBios => {
                write!(f, "no BIOS Boot partition (type 0xEF02) in GPT")
            }
            LegacyError::Io(m) => write!(f, "I/O error: {m}"),
            LegacyError::MkImage(m) => write!(f, "grub-mkimage: {m}"),
            LegacyError::PhanManh { so_manh, chi_tiet } => write!(
                f,
                "core.img is fragmented ({so_manh} extents): a single-chunk blocklist will not work — {chi_tiet}"
            ),
            LegacyError::BlocklistSai { mong_doi, thuc_te } => write!(
                f,
                "wrong blocklist: should point to LBA {mong_doi}, points to {thuc_te}"
            ),
        }
    }
}

/// Sinh `core.img` cho **BIOS** bằng `grub-mkimage` của gói chính thức.
///
/// `prefix` **phải** theo bảng phân vùng của media: `(,gpt1)/boot/grub` cho
/// GPT, `(,msdos1)/boot/grub` cho MBR. Sai bảng ⇒ GRUB2 không tìm được
/// `$prefix` và rơi vào prompt `grub>`.
pub fn sinh_core_img(
    grub_mkimage: &Path,
    module_dir: &Path,
    prefix: &str,
    core_out: &Path,
) -> Result<(), LegacyError> {
    // Danh sách module BẮT BUỘC cho đường BIOS:
    //  * `biosdisk`   — truy cập đĩa qua INT 13h (BIOS không có driver riêng).
    //  * `part_gpt`   — media của ta là GPT (thiếu nó ⇒ không thấy phân vùng).
    //  * `part_msdos` — vẫn cần cho ca MBR và cho đĩa lai.
    //  * `fat`        — ESP là FAT16.
    //  * `linux16`    — nạp `ipxe.lkrn` dạng kernel Linux 16-bit (`OD-119`).
    //  * `search*`    — tìm phân vùng chứa `grub.cfg` lúc chạy.
    //  * `serial`/`terminal` — in ra serial để ĐỌC ĐƯỢC kết quả từ QEMU/VM.
    const MODULES: &[&str] = &[
        "biosdisk",
        "part_msdos",
        "part_gpt",
        "fat",
        "ext2",
        "normal",
        "linux",
        "linux16",
        "echo",
        "test",
        "search",
        "search_fs_file",
        "search_label",
        "serial",
        "terminal",
    ];

    let out = Command::new(grub_mkimage)
        .arg("-O")
        .arg("i386-pc")
        .arg("-d")
        .arg(module_dir)
        .arg("-p")
        .arg(prefix)
        .arg("-o")
        .arg(core_out)
        .args(MODULES)
        // `MSYS_NO_PATHCONV` chi co y nghia tren Git Bash; dat o day de an toan
        // khi nguoi dung chay tu shell do.
        .env("MSYS_NO_PATHCONV", "1")
        .output()
        .map_err(|e| LegacyError::MkImage(format!("run: {e}")))?;
    if !out.status.success() {
        return Err(LegacyError::MkImage(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    if !core_out.exists() {
        return Err(LegacyError::MkImage("did not produce core.img".into()));
    }
    Ok(())
}

/// **Patch `boot.img`** thành 512 byte sẵn sàng ghi vào LBA 0.
///
/// `mbr_goc` là 72 byte **hiện có** ở `440..512` của đĩa (bảng phân vùng + chữ
/// ký `55AA`) — thường là MBR bảo vệ `0xEE` do `gptman` ghi. Hàm **giữ nguyên**
/// phần này.
pub fn patch_boot_img(
    boot_img: &[u8],
    lba_core: u64,
    mbr_goc: &[u8],
) -> Result<Vec<u8>, LegacyError> {
    if boot_img.len() != 512 {
        return Err(LegacyError::BootImgSaiKichThuoc(boot_img.len()));
    }
    if mbr_goc.len() != 72 {
        return Err(LegacyError::Io(format!(
            "mbr must be 72 bytes (440..512), got {}",
            mbr_goc.len()
        )));
    }
    let mut s = vec![0u8; 512];
    s[..BOOT_IMG_CODE_BYTES].copy_from_slice(&boot_img[..BOOT_IMG_CODE_BYTES]);
    // LBA 64 bit: thap @0x5C, cao @0x60. `high` de 0 khi dia < 2 TiB.
    s[KERNEL_SECTOR_LO..KERNEL_SECTOR_LO + 4]
        .copy_from_slice(&((lba_core & 0xFFFF_FFFF) as u32).to_le_bytes());
    s[KERNEL_SECTOR_HI..KERNEL_SECTOR_HI + 4].copy_from_slice(&0u32.to_le_bytes());
    s[BOOT_DRIVE_OFF] = BOOT_DRIVE_FIRMWARE;
    s[440..512].copy_from_slice(mbr_goc);
    // ⚠️ **BẢO ĐẢM chữ ký `55AA`**, không tin đĩa đã có.
    //
    // Phát hiện bằng test: nếu đĩa chưa có PMBR (ví dụ ảnh vừa tạo), `440..512`
    // toàn 0 và boot sector **không có `55AA`** ⇒ BIOS từ chối ("not a bootable
    // disk") dù mọi thứ khác đúng. `gptman::write_protective_mbr_into` có ghi
    // `55AA`, nhưng không được phép giả định thứ tự gọi.
    s[510] = 0x55;
    s[511] = 0xAA;
    Ok(s)
}

/// **Patch blocklist** trong sector đầu của `core.img`.
///
/// `boot.img` đã nạp sector `lba_core`; blocklist mô tả các sector **còn lại**
/// ⇒ `start = lba_core + 1`, `len = só_sector - 1`. `high` = 0, `seg` giữ nguyên.
pub fn patch_blocklist(
    core: &mut [u8],
    lba_core: u64,
    sector_count: u64,
) -> Result<(), LegacyError> {
    if sector_count < 2 {
        return Err(LegacyError::Io(format!(
            "core.img only {sector_count} sectors — must be >= 2"
        )));
    }
    if core.len() < BL_SEG + 2 {
        return Err(LegacyError::Io("core.img qua nho".into()));
    }
    let con = (sector_count - 1) as u16;
    core[BL_START..BL_START + 4]
        .copy_from_slice(&(((lba_core + 1) & 0xFFFF_FFFF) as u32).to_le_bytes());
    core[BL_HIGH..BL_HIGH + 4].copy_from_slice(&0u32.to_le_bytes());
    core[BL_LEN..BL_LEN + 2].copy_from_slice(&con.to_le_bytes());
    Ok(())
}

/// Kết quả nhúng — để tầng trên hiển thị và kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KetQuaLegacy {
    /// LBA sector đầu của phân vùng BIOS Boot.
    pub lba_bios: u64,
    /// Số sector của `core.img`.
    pub core_sector: u64,
    /// Số sector còn lại mà blocklist mô tả.
    pub blocklist_len: u16,
}

/// Nhúng `boot.img` + `core.img` vào `dev` đã có sẵn bảng GPT với phân vùng
/// BIOS Boot (type `0xEF02`).
///
/// Hàm này **không** tạo phân vùng — việc đó ở tầng GPT (`ghidja`). Nó chỉ ghi
/// byte vào đúng chỗ. Tách như vậy để test được phần dễ sai (offset, blocklist)
/// mà không cần đĩa.
pub fn but_legacy<D: Read + Write + Seek>(
    dev: &mut D,
    boot_img: &[u8],
) -> Result<KetQuaLegacy, LegacyError> {
    // --- Doc GPT de tim phan vung BIOS Boot ---
    let gpt = gptman::GPT::read_from(dev, 512).map_err(|e| LegacyError::Io(e.to_string()))?;
    let (_, p) = gpt
        .iter()
        .find(|(_, p)| p.is_used() && p.partition_type_guid == BIOS_BOOT_TYPE)
        .ok_or(LegacyError::KhongCoPhanVungBios)?;
    let lba = p.starting_lba;
    let pv_bytes = (p.ending_lba - p.starting_lba + 1) * 512;

    // --- Doc core.img tu chinh dev (da duoc ghi truoc do o tang GPT) ---
    // ⚠️ Ở đây ta doc lai de patch; nguon `core.img` do caller ghi truoc bang
    // `ghi_core_img`.
    let mut core = vec![0u8; pv_bytes as usize];
    dev.seek(SeekFrom::Start(lba * 512))
        .map_err(|e| LegacyError::Io(e.to_string()))?;
    dev.read_exact(&mut core)
        .map_err(|e| LegacyError::Io(e.to_string()))?;

    // Tim do dai that cua core.img: blocklist goc cho `len` (tinh tu start=2).
    // Ta doc `len` GOC truoc khi patch.
    let len_goc = u16::from_le_bytes([core[BL_LEN], core[BL_LEN + 1]]) as u64;
    // So sector that = len_goc + 1 (sector dau + cac sector con lai).
    let sector_count = len_goc + 1;

    patch_blocklist(
        &mut core[..(sector_count * 512) as usize],
        lba,
        sector_count,
    )?;
    dev.seek(SeekFrom::Start(lba * 512))
        .map_err(|e| LegacyError::Io(e.to_string()))?;
    dev.write_all(&core[..(sector_count * 512) as usize])
        .map_err(|e| LegacyError::Io(e.to_string()))?;

    // --- Doc 72 byte MBR hien co (bang phan vung + 55AA) ---
    let mut mbr = [0u8; 72];
    dev.seek(SeekFrom::Start(440))
        .map_err(|e| LegacyError::Io(e.to_string()))?;
    dev.read_exact(&mut mbr)
        .map_err(|e| LegacyError::Io(e.to_string()))?;

    // --- boot.img da patch -> LBA 0 ---
    let s0 = patch_boot_img(boot_img, lba, &mbr)?;
    dev.seek(SeekFrom::Start(0))
        .map_err(|e| LegacyError::Io(e.to_string()))?;
    dev.write_all(&s0)
        .map_err(|e| LegacyError::Io(e.to_string()))?;

    Ok(KetQuaLegacy {
        lba_bios: lba,
        core_sector: sector_count,
        blocklist_len: (sector_count - 1) as u16,
    })
}

/// Đọc `boot.img` và `core.img` từ đĩa và **kiểm bất biến** sau khi nhúng.
///
/// Dùng sau [`nhung_legacy`] để chứng minh bằng byte, không tin lời gọi.
pub fn check_after_khi_but<D: Read + Seek>(dev: &mut D) -> Result<KiemLegacy, LegacyError> {
    let mut s0 = [0u8; 512];
    dev.seek(SeekFrom::Start(0))
        .map_err(|e| LegacyError::Io(e.to_string()))?;
    dev.read_exact(&mut s0)
        .map_err(|e| LegacyError::Io(e.to_string()))?;

    let lba = u32::from_le_bytes(
        s0[KERNEL_SECTOR_LO..KERNEL_SECTOR_LO + 4]
            .try_into()
            .unwrap(),
    ) as u64;
    let high = u32::from_le_bytes(
        s0[KERNEL_SECTOR_HI..KERNEL_SECTOR_HI + 4]
            .try_into()
            .unwrap(),
    );

    let mut bl = [0u8; 512];
    dev.seek(SeekFrom::Start(lba * 512))
        .map_err(|e| LegacyError::Io(e.to_string()))?;
    dev.read_exact(&mut bl)
        .map_err(|e| LegacyError::Io(e.to_string()))?;
    let start = u32::from_le_bytes(bl[BL_START..BL_START + 4].try_into().unwrap()) as u64;
    let bl_high = u32::from_le_bytes(bl[BL_HIGH..BL_HIGH + 4].try_into().unwrap());
    let len = u16::from_le_bytes(bl[BL_LEN..BL_LEN + 2].try_into().unwrap());
    let seg = u16::from_le_bytes(bl[BL_SEG..BL_SEG + 2].try_into().unwrap());

    Ok(KiemLegacy {
        lba_core: lba,
        high,
        sig_55aa: s0[510] == 0x55 && s0[511] == 0xAA,
        boot_drive: s0[BOOT_DRIVE_OFF],
        bl_start: start,
        bl_high,
        bl_len: len,
        bl_seg: seg,
    })
}

/// Kết quả kiểm sau khi nhúng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KiemLegacy {
    pub lba_core: u64,
    pub high: u32,
    pub sig_55aa: bool,
    pub boot_drive: u8,
    pub bl_start: u64,
    pub bl_high: u32,
    pub bl_len: u16,
    pub bl_seg: u16,
}

impl KiemLegacy {
    /// Mọi bất biến đúng?
    pub fn set(&self) -> bool {
        self.sig_55aa
            && self.high == 0
            && self.boot_drive == BOOT_DRIVE_FIRMWARE
            && self.bl_start == self.lba_core + 1
            && self.bl_high == 0
            && self.bl_len > 0
    }
}

/// Đọc `core.img` từ file (tiện cho caller).
pub fn read_file(p: &str) -> Result<Vec<u8>, LegacyError> {
    fs::read(p).map_err(|e| LegacyError::ThieuFile {
        path: p.to_string(),
        reason_do: e.to_string(),
    })
}

/// **`OD-176` Legacy sidecar:** `core.img` nằm trong **volume thường** (không
/// phải MBR gap / BIOS Boot Partition) ⇒ blocklist phải trỏ tới cluster thật
/// của file, và boot sector phải tự nạp sector đầu từ LBA thật.
///
/// # Vì sao đọc `setup.c` của GRUB chứ không tự nghĩ
///
/// Bản trước của tôi giả định "blocklist chỉ có một dãy ⇒ từ chối file phân
/// mảnh". **Sai.** Đọc `grub-2.16/util/setup.c:150-199` (`save_blocklists`):
/// blocklist là **mảng 12 byte** nằm ở cuối sector đầu, `first_block` tại
/// `512 - 12 = 0x1F4`, và `bl->block--` lùi dần khi file bị phân mảnh. Mỗi mục:
///
/// ```text
/// 0  start   u64   LBA tuyệt đối
/// 8  len     u16   số sector
/// 10 segment u16   segment đích (tăng dần theo sector đã nạp)
/// ```
///
/// `diskboot.S:366` bắt đầu từ mục CUỐI (thấp nhất) rồi cộng `+12` mỗi vòng,
/// nên thứ tự trên đĩa là **từ cuối file lùi về đầu**. `segment` của mục đầu
/// là `0x820` (kernel), mỗi `seclen` sector thì tăng `seclen << 5` paragraph
/// (`setup.c:197`, `GRUB_DISK_SECTOR_BITS - 4`) — track 32 sector thì +`0x400`.
///
/// Sector đầu của `core.img` do `boot.img` nạp riêng (không nằm trong
/// blocklist) — vì vậy blocklist mô tả phần từ sector thứ **1** trở đi, còn
/// `segment` tính từ `0x820` (đó là mục ĐẦU, do `boot.img` đã nạp sector 0
/// vào `0x8000`).
///
/// Với cluster: nếu file liên tục, mọi sector nằm ở một dãy và số mục là
/// `ceil(512 × (len-1) / 65535)`; file phân mảnh thì gộp mảnh liền kề như
/// `save_blocklists` (dòng 183-191).

/// `GRUB_BOOT_MACHINE_KERNEL_SEG` — segment gốc của vùng kernel, tức nơi
/// `boot.img` chép **sector đầu** của `core.img`
/// (`GRUB_BOOT_MACHINE_KERNEL_ADDR = KERNEL_SEG << 4`).
///
/// ⚠️ **`0x800`, không phải `0x820`.** Đo trực tiếp trên `diskboot.img` thật:
/// 12 byte cuối sector (offset `0x1F4`) là `start=2, len=0, segment=0x0820`;
/// `diskboot.S` khai mục mặc định đó bằng `(GRUB_BOOT_MACHINE_KERNEL_SEG +
/// 0x20)` ⇒ `KERNEL_SEG = 0x800`. Bản trước đặt `0x820` rồi **cộng thêm**
/// `0x20` ⇒ `0x840`: `diskboot` chép kernel vào `0x8400` thay vì `0x8200`,
/// để lại 512 byte rác ở `0x8200` và **lệch toàn bộ kernel** ⇒ entry Legacy
/// BIOS nạp hỏng (`OD-176`, đo trong VM: rơi vào Automatic Repair).
pub const KERNEL_SEG: u16 = 0x800;
/// Số mục blocklist tối đa chứa được trong sector đầu — để lại chỗ cho phần
/// kernel header (`GRUB_KERNEL_I386_PC_*`) mà `grub-mkimage` đã tính.
///
/// `grub-mkimage` đặt `len` ở mục cuối (`mkimage.c`, `num = 0` lúc đó) rồi
/// `setup.c` điền; vùng an toàn cho ta là từ `0x1F4` lùi tới `0x200 − header`.
/// Đo trên `core.img` thật (2 136 B): header kết thúc trước `0x1F4` rất xa.
const BL_SLOT_BYTES: usize = 12;
/// Offset đầu mảng blocklist trong sector đầu của `core.img`.
const BL_FIRST: usize = 512 - BL_SLOT_BYTES;

/// Dựng **boot sector 512 byte** cho file `core.img` nằm trên volume thường.
///
/// `boot_code` là 440 byte mã boot lấy từ `boot.img` của gói GRUB (phần chịu
/// trách nhiệm nạp sector đầu của `core.img`, rồi `diskboot.S` đọc nốt theo
/// blocklist).
///
/// `kernel_sector` của `boot.img` **bị ghi đè** bằng `lba_core` thật (file
/// không nằm ngay sau MBR). `boot_drive` = `0xFF` để `boot.S:244` dùng `%dl`
/// mà firmware truyền — không hardcode `0x80`.
///
/// Chữ ký `55AA` đặt tường minh: file này không có bảng phân vùng đi kèm.
pub fn bootsector_cho_core_file(boot_code: &[u8], lba_core: u64) -> Result<Vec<u8>, LegacyError> {
    if boot_code.len() < 440 {
        return Err(LegacyError::Io(format!(
            "boot.img code must be >= 440 bytes, got {}",
            boot_code.len()
        )));
    }
    let mut s = vec![0u8; 512];
    s[..440].copy_from_slice(&boot_code[..440]);
    s[KERNEL_SECTOR_LO..KERNEL_SECTOR_LO + 4]
        .copy_from_slice(&((lba_core & 0xFFFF_FFFF) as u32).to_le_bytes());
    s[KERNEL_SECTOR_HI..KERNEL_SECTOR_HI + 4]
        .copy_from_slice(&(((lba_core >> 32) & 0xFFFF_FFFF) as u32).to_le_bytes());
    s[BOOT_DRIVE_OFF] = BOOT_DRIVE_FIRMWARE;
    s[510] = 0x55;
    s[511] = 0xAA;
    Ok(s)
}

/// Một dãy **sector** liên tiếp trên đĩa mà `core.img` chiếm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManhCore {
    /// LBA tuyệt đối (sector 512 B) của sector đầu mảnh.
    pub lba: u64,
    /// Số sector liên tiếp trong mảnh.
    pub so_sector: u16,
}

/// Gộp các cluster (đã đổi sang LBA) thành **dãy liên tiếp** — đúng cách
/// `save_blocklists` (`setup.c:183-191`) gộp hai mục khi liền nhau.
///
/// `lba_theo_sector` là LBA tuyệt đối của (các) sector của file, **đã bỏ
/// sector 0** (sector đầu do `boot.img` nạp riêng). Mỗi phần tử được coi là
/// một sector.
///
/// Trả `PhanManh` khi số dãy khiến blocklist tràn sector đầu, hoặc có mảnh
/// `> u16::MAX` sector (không xảy ra với file ≤ 32 MiB, nhưng chặn tường minh).
pub fn gop_manh(lba_theo_sector: &[u64]) -> Result<Vec<ManhCore>, LegacyError> {
    if lba_theo_sector.is_empty() {
        return Err(LegacyError::Io("empty blocklist".into()));
    }
    let mut manh: Vec<ManhCore> = Vec::with_capacity(8);
    for &lba in lba_theo_sector {
        let cuoi = manh.last().copied();
        match cuoi {
            // Nối vào mảnh trước nếu liền sector và chưa tràn `u16`.
            Some(m) if m.lba + m.so_sector as u64 == lba && m.so_sector < u16::MAX => {
                let last = manh.last_mut().expect("just checked");
                last.so_sector += 1;
            }
            _ => manh.push(ManhCore { lba, so_sector: 1 }),
        }
    }
    // Mỗi mục 12 byte nên địa chỉ vùng blocklist co lại theo số mục.
    let dung = manh.len() * BL_SLOT_BYTES;
    if BL_FIRST + BL_SLOT_BYTES > 512 || dung > BL_FIRST {
        return Err(LegacyError::PhanManh {
            so_manh: manh.len(),
            chi_tiet: format!("{dung} bytes of blocklist > {BL_FIRST} bytes free in the first sector"),
        });
    }
    Ok(manh)
}

/// Vá **cả mảng blocklist** của `core.img` theo các mảnh thật trên đĩa.
///
/// Thứ tự ghi: mục **đầu** tiên (LBA thấp nhất của mảng, `0x1F4`) là mảnh
/// **CUỐI** của file — vì `diskboot.S` đọc từ `LOCAL(firstlist)` rồi `+12`,
/// còn `setup.c` thì điền `bl->block` từ `first_block` **lùi xuống**.
pub fn patch_blocklist_nhieu_manh(core: &mut [u8], manh: &[ManhCore]) -> Result<(), LegacyError> {
    if core.len() < 512 {
        return Err(LegacyError::Io(format!(
            "core.img must be >= 1 sector, got {} bytes",
            core.len()
        )));
    }
    if manh.is_empty() {
        return Err(LegacyError::Io("no extents".into()));
    }
    let dung = manh.len() * BL_SLOT_BYTES;
    if dung > BL_FIRST {
        return Err(LegacyError::PhanManh {
            so_manh: manh.len(),
            chi_tiet: format!("{dung} bytes > {BL_FIRST} bytes free"),
        });
    }
    // Segment tăng 0x200 mỗi 32 sector — đúng `setup.c:196`.
    let mut seg = KERNEL_SEG + 0x20;
    // `diskboot.S` đọc mục 0x1F4 trước rồi lùi 12 byte ⇒ mục 0x1F4 là mảnh
    // ĐẦU của file, các mục sau nằm ở offset THẤP hơn.
    for (i, m) in manh.iter().enumerate() {
        let slot = BL_FIRST - i * BL_SLOT_BYTES;
        if slot < 8 + 2 {
            return Err(LegacyError::PhanManh {
                so_manh: manh.len(),
                chi_tiet: "blocklist lui qua dau sector core.img".into(),
            });
        }
        core[slot..slot + 8].copy_from_slice(&m.lba.to_le_bytes());
        core[slot + 8..slot + 10].copy_from_slice(&m.so_sector.to_le_bytes());
        core[slot + 10..slot + 12].copy_from_slice(&seg.to_le_bytes());
        seg = seg.saturating_add((m.so_sector as u16) << 5);
    }
    // KHÔNG ghi thêm "mục kết thúc": `grub-mkimage` để `len = 0` cho phần
    // sau mục đã dùng (vùng đệm vốn toàn 0), và `diskboot.S` thoát vòng khi
    // `len == 0`. Ghi đè vào đây là xoá `len` của CHÍNH mục vừa vá.
    Ok(())
}

/// Kiểm blocklist vừa vá bằng chính byte trên đĩa: từng mục phải khớp mảnh.
pub fn kiem_blocklist(core: &[u8], manh: &[ManhCore]) -> Result<(), LegacyError> {
    if core.len() < 512 {
        return Err(LegacyError::Io("core.img qua nho".into()));
    }
    for (i, m) in manh.iter().enumerate() {
        let slot = BL_FIRST - i * BL_SLOT_BYTES;
        let lba = u64::from_le_bytes(core[slot..slot + 8].try_into().unwrap());
        let len = u16::from_le_bytes(core[slot + 8..slot + 10].try_into().unwrap());
        if lba != m.lba || len != m.so_sector {
            // (thong bao dung byte that, de chan doan nhanh)
            return Err(LegacyError::BlocklistSai {
                mong_doi: m.lba,
                thuc_te: lba,
            });
        }
    }
    Ok(())
}

/// Ghi `core.img` vào sector đầu của phân vùng BIOS Boot (**trước** khi gọi
/// [`nhung_legacy`], vì hàm đó đọc lại từ đĩa để patch).
pub fn write_core_img<D: Write + Seek>(
    dev: &mut D,
    lba: u64,
    core: &[u8],
) -> Result<(), LegacyError> {
    dev.seek(SeekFrom::Start(lba * 512))
        .map_err(|e| LegacyError::Io(e.to_string()))?;
    dev.write_all(core)
        .map_err(|e| LegacyError::Io(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn boot_img_gia() -> Vec<u8> {
        // Giong boot.img that: jmp 3 byte, phan con lai 0, kernel_sector=1.
        let mut b = vec![0u8; 512];
        b[0] = 0xEB;
        b[1] = 0x63;
        b[2] = 0x90;
        b[KERNEL_SECTOR_LO..KERNEL_SECTOR_LO + 4].copy_from_slice(&1u32.to_le_bytes());
        b[BOOT_DRIVE_OFF] = 0xFF;
        b[510] = 0x55;
        b[511] = 0xAA;
        b
    }

    /// `boot.img` sai kich thuoc ⇒ tu choi, khong ghi nua.
    #[test]
    fn boot_img_must_be_exactly_512() {
        let e = patch_boot_img(&[0u8; 100], 2048, &[0u8; 72]);
        assert!(
            matches!(e, Err(LegacyError::BootImgSaiKichThuoc(100))),
            "{e:?}"
        );
    }

    /// **Bất biến trung tâm**: `kernel_sector` = LBA phân vùng, và `0x60` = **0**
    /// (32 bit CAO), KHÔNG phải "last_sector".
    ///
    /// Đây là lỗi đã làm mất nhiều giờ ở `OD-146`; test ghim để không tái phát.
    #[test]
    fn patches_kernel_sector_and_keeps_high_zero() {
        let mbr = [0xEEu8; 72];
        let s = patch_boot_img(&boot_img_gia(), 206848, &mbr).unwrap();
        let lo = u32::from_le_bytes(
            s[KERNEL_SECTOR_LO..KERNEL_SECTOR_LO + 4]
                .try_into()
                .unwrap(),
        );
        let hi = u32::from_le_bytes(
            s[KERNEL_SECTOR_HI..KERNEL_SECTOR_HI + 4]
                .try_into()
                .unwrap(),
        );
        assert_eq!(lo, 206848, "kernel_sector phai = LBA phan vung");
        assert_eq!(
            hi, 0,
            "0x60 la 32 bit CAO cua LBA — phai la 0, KHONG phai last_sector"
        );
        assert_eq!(s[BOOT_DRIVE_OFF], 0xFF, "boot_drive = dung dia dang boot");
    }

    /// Bang phan vung + chu ky `55AA` cua MBR **duoc giu nguyen**.
    ///
    /// Sai chỗ này ⇒ firmware không thấy đĩa "đã dùng" và bảng phân vùng hỏng.
    #[test]
    fn keeps_existing_partition_table_and_signature() {
        let mut mbr = [0u8; 72];
        mbr[0] = 0x80; // boot flag
        mbr[4] = 0xEE; // protective
        mbr[70] = 0x55;
        mbr[71] = 0xAA;
        let s = patch_boot_img(&boot_img_gia(), 2048, &mbr).unwrap();
        assert_eq!(s[440], 0x80);
        assert_eq!(s[444], 0xEE);
        assert_eq!(s[510], 0x55);
        assert_eq!(s[511], 0xAA);
        // 440 byte code lay tu boot.img.
        assert_eq!(s[0], 0xEB);
    }

    /// MBR phai dung **72** byte (440..512), khong phai 512.
    #[test]
    fn rejects_wrong_mbr_length() {
        let e = patch_boot_img(&boot_img_gia(), 2048, &[0u8; 512]);
        assert!(matches!(e, Err(LegacyError::Io(_))), "{e:?}");
    }

    /// **Bất biến của blocklist**: `start = lba + 1`, `len = so_sector - 1`,
    /// `high = 0`, `seg` **giu nguyen**.
    ///
    /// `seg` phải giữ vì đó là `GRUB_BOOT_MACHINE_KERNEL_SEG + 0x20` — sửa nó
    /// thì `diskboot` chép kernel vào sai đoạn bộ nhớ.
    #[test]
    fn patches_blocklist_relative_to_partition() {
        let mut core = vec![0u8; 4096];
        // Gia lap gia tri goc: start=2, high=0, len=7, seg=0x0820.
        core[BL_START..BL_START + 4].copy_from_slice(&2u32.to_le_bytes());
        core[BL_LEN..BL_LEN + 2].copy_from_slice(&7u16.to_le_bytes());
        core[BL_SEG..BL_SEG + 2].copy_from_slice(&0x0820u16.to_le_bytes());

        patch_blocklist(&mut core, 206848, 8).unwrap();

        let start = u32::from_le_bytes(core[BL_START..BL_START + 4].try_into().unwrap());
        let high = u32::from_le_bytes(core[BL_HIGH..BL_HIGH + 4].try_into().unwrap());
        let len = u16::from_le_bytes(core[BL_LEN..BL_LEN + 2].try_into().unwrap());
        let seg = u16::from_le_bytes(core[BL_SEG..BL_SEG + 2].try_into().unwrap());

        assert_eq!(start, 206849, "start = lba+1 (boot.img da nap sector dau)");
        assert_eq!(high, 0);
        assert_eq!(len, 7, "len = so_sector-1");
        assert_eq!(seg, 0x0820, "seg PHAI giu nguyen");
    }

    /// `core.img` 1 sector ⇒ tu choi: khong con sector nao de blocklist mo ta.
    #[test]
    fn refuses_single_sector_core() {
        let mut core = vec![0u8; 4096];
        let e = patch_blocklist(&mut core, 2048, 1);
        assert!(matches!(e, Err(LegacyError::Io(_))), "{e:?}");
    }

    /// Doc lai sau khi nhung: `start` phai tro dung sector ke tiep.
    ///
    /// Dung `Cursor` lam "thiet bi" nen khong cham dia nao.
    #[test]
    fn round_trip_check_reads_back_what_we_wrote() {
        // Dung anh gia 4 MiB voi GPT chua phan vung BIOS Boot o LBA 2048.
        let mut anh = Cursor::new(vec![0u8; 4 * 1024 * 1024]);
        {
            let mut gpt = gptman::GPT::new_from(&mut anh, 512, [0x11; 16]).expect("tao GPT");
            let bat = 2048u64;
            let so = BIOS_BOOT_BYTES / 512;
            gpt[1] = gptman::GPTPartitionEntry {
                partition_type_guid: BIOS_BOOT_TYPE,
                unique_partition_guid: [0x33; 16],
                starting_lba: bat,
                ending_lba: bat + so - 1,
                attribute_bits: 0,
                partition_name: "SEZOY_BIOS".into(),
            };
            gpt.write_into(&mut anh).expect("ghi GPT");
        }
        // Ghi core.img gia (8 sector) vao phan vung.
        let mut core = vec![0u8; 8 * 512];
        core[BL_LEN..BL_LEN + 2].copy_from_slice(&7u16.to_le_bytes());
        core[BL_SEG..BL_SEG + 2].copy_from_slice(&0x0820u16.to_le_bytes());
        write_core_img(&mut anh, 2048, &core).expect("ghi core");

        let kq = but_legacy(&mut anh, &boot_img_gia()).expect("nhung");
        assert_eq!(kq.lba_bios, 2048);
        assert_eq!(kq.core_sector, 8);

        let k = check_after_khi_but(&mut anh).expect("kiem");
        assert!(k.set(), "bat bien phai dat: {k:?}");
        assert_eq!(k.lba_core, 2048);
        assert_eq!(k.bl_start, 2049, "start = lba+1");
        assert_eq!(k.bl_len, 7);
        assert_eq!(k.boot_drive, 0xFF);
        assert!(k.sig_55aa);
    }

    /// **Khong co phan vung BIOS Boot ⇒ dung**, khong ghi bua vao dau.
    #[test]
    fn refuses_when_no_bios_boot_partition() {
        let mut anh = Cursor::new(vec![0u8; 4 * 1024 * 1024]);
        {
            let mut gpt = gptman::GPT::new_from(&mut anh, 512, [0x11; 16]).expect("tao GPT");
            // Phan vung ESP, KHONG phai BIOS Boot.
            gpt[1] = gptman::GPTPartitionEntry {
                partition_type_guid: [0xEE; 16],
                unique_partition_guid: [0x44; 16],
                starting_lba: 2048,
                ending_lba: 4095,
                attribute_bits: 0,
                partition_name: "ESP".into(),
            };
            gpt.write_into(&mut anh).expect("ghi GPT");
        }
        let before = anh.clone().into_inner();
        let e = but_legacy(&mut anh, &boot_img_gia());
        assert!(matches!(e, Err(LegacyError::KhongCoPhanVungBios)), "{e:?}");
        // Va KHONG duoc ghi gi.
        assert_eq!(
            anh.into_inner(),
            before,
            "khong duoc ghi khi thieu phan vung"
        );
    }

    // ---------------- `OD-176`: Legacy sidecar tren volume thuong -------------

    // ------------- `OD-176`: blocklist sidecar (nhieu manh) -------------------

    /// Boot sector phai mang **LBA that** cua core.img, khong phai `1` nhu
    /// `boot.img` goc (file nam trong volume, khong nam sau MBR).
    #[test]
    fn bootsector_cho_file_dung_lba_that() {
        let s = bootsector_cho_core_file(&boot_img_gia()[..440], (1u64 << 32) | 0x1234).unwrap();
        assert_eq!(s.len(), 512);
        assert_eq!(
            u32::from_le_bytes(
                s[KERNEL_SECTOR_LO..KERNEL_SECTOR_LO + 4]
                    .try_into()
                    .unwrap()
            ),
            0x1234
        );
        assert_eq!(
            u32::from_le_bytes(
                s[KERNEL_SECTOR_HI..KERNEL_SECTOR_HI + 4]
                    .try_into()
                    .unwrap()
            ),
            1
        );
        assert_eq!(
            s[BOOT_DRIVE_OFF], BOOT_DRIVE_FIRMWARE,
            "phai de firmware chon dia"
        );
        assert_eq!((s[510], s[511]), (0x55, 0xAA));
    }

    #[test]
    fn bootsector_refuses_short_boot_code() {
        assert!(matches!(
            bootsector_cho_core_file(&[0u8; 100], 2048),
            Err(LegacyError::Io(_))
        ));
    }

    /// File **lien tuc** ⇒ MOT manh, `len` = so sector - 1.
    #[test]
    fn gop_manh_gop_file_lien_tuc() {
        let m = gop_manh(&[100, 101, 102, 103]).unwrap();
        assert_eq!(
            m,
            vec![ManhCore {
                lba: 100,
                so_sector: 4
            }]
        );
    }

    /// File **phan manh** ⇒ nhieu manh, moi manh giu so sector cua no.
    #[test]
    fn gop_manh_giu_file_phan_manh() {
        let m = gop_manh(&[100, 101, 500, 501, 502, 900]).unwrap();
        assert_eq!(
            m,
            vec![
                ManhCore {
                    lba: 100,
                    so_sector: 2
                },
                ManhCore {
                    lba: 500,
                    so_sector: 3
                },
                ManhCore {
                    lba: 900,
                    so_sector: 1
                },
            ]
        );
    }

    /// Vá blocklist nhieu manh: muc CUOI cua mang la manh DAU cua file.
    /// Doc lai phai ra dung tung manh.
    #[test]
    fn patch_nhieu_manh_ghi_nguoc_va_kiem_lai() {
        let manh = [
            ManhCore {
                lba: 100,
                so_sector: 2,
            },
            ManhCore {
                lba: 500,
                so_sector: 3,
            },
        ];
        let mut core = vec![0u8; 1024];
        patch_blocklist_nhieu_manh(&mut core, &manh).unwrap();
        kiem_blocklist(&core, &manh).unwrap();
        // `diskboot.S` đọc `firstlist` (0x1F4) TRƯỚC rồi `subw $12, %di`
        // (lùi 12 byte) mỗi vòng ⇒ mục 0x1F4 là mảnh ĐẦU của file.
        let first = BL_FIRST;
        assert_eq!(
            u64::from_le_bytes(core[first..first + 8].try_into().unwrap()),
            100,
            "muc 0x1F4 phai la manh DAU cua file"
        );
        assert_eq!(
            u16::from_le_bytes(core[first + 8..first + 10].try_into().unwrap()),
            2
        );
        // Mục kế tiếp nằm LÙI 12 byte.
        let second = BL_FIRST - 12;
        assert_eq!(
            u64::from_le_bytes(core[second..second + 8].try_into().unwrap()),
            500
        );
        // Segment: mảnh đầu vào 0x820; mảnh sau cộng `so_sector << 5`.
        let seg_dau = u16::from_le_bytes(core[first + 10..first + 12].try_into().unwrap());
        let seg_sau = u16::from_le_bytes(core[second + 10..second + 12].try_into().unwrap());
        assert_eq!(seg_dau, KERNEL_SEG + 0x20);
        // Ghim **số đo trên `diskboot.img` thật**: 12 byte cuối sector là
        // `02 00 00 00 00 00 00 00 00 00 20 08` ⇒ `segment = 0x0820`.
        // Nếu hằng số bị đổi, test này đỏ ngay chứ không để hỏng ở VM.
        assert_eq!(seg_dau, 0x0820, "segment mục đầu phải khớp diskboot.img");
        assert_eq!(KERNEL_SEG, 0x800, "boot.img nạp sector đầu vào 0x8000");
        assert_eq!(seg_sau, KERNEL_SEG + 0x20 + (2 << 5));
    }

    /// Byte bi sua sau khi vá ⇒ `kiem_blocklist` bat duoc.
    #[test]
    fn kiem_blocklist_bat_byte_bi_sua() {
        let manh = [ManhCore {
            lba: 100,
            so_sector: 2,
        }];
        let mut core = vec![0u8; 1024];
        patch_blocklist_nhieu_manh(&mut core, &manh).unwrap();
        core[BL_FIRST] ^= 0xFF;
        assert!(matches!(
            kiem_blocklist(&core, &manh),
            Err(LegacyError::BlocklistSai { .. })
        ));
    }

    /// Qua nhieu manh ⇒ tu choi thay vi tran vao phan kernel header.
    #[test]
    fn gop_manh_tu_choi_khi_tran_vung() {
        // 50 mảnh rời rạc ⇒ 600 byte > 500 byte trống trong sector đầu.
        let roi: Vec<u64> = (0..50).map(|i| 1000 + i * 10).collect();
        let e = gop_manh(&roi).unwrap_err();
        assert!(matches!(e, LegacyError::PhanManh { .. }), "{e:?}");
    }
}
