//! `mkimage.rs` — **SINH** `core.img` / `grubx64.efi` bằng `grub-mkimage` chính thức.
//!
//! ## Vì sao cần sinh, thay vì đóng gói binary của distro
//!
//! Trước `OD-134`, Creator phải **mượn** `grubx64.efi` của Canonical kèm điều
//! kiện ngặt: `$prefix` của nó hardcode `/EFI/ubuntu` (`OD-111`), và phải mang
//! theo **đúng cây module của distro đó**. Đổi distro ⇒ đổi cả cây.
//!
//! `grub-mkimage` của **dự án GRUB2** (`grub-2.16-for-windows.zip`, nguồn chính
//! thức `gitlab.freedesktop.org`) giải quyết việc này: Creator **tự sinh** nhị
//! phân với **`$prefix` do mình chọn** và **đúng bộ module mình cần**. Bộ công
//! cụ nằm trong zip đã ghim hash (`assets::GrubWindowsZip`).
//!
//! ## PHẠM VI TRUNG THỰC: sinh ra **KHÔNG** được ký
//!
//! `grub-mkimage` tạo nhị phân **không chữ ký Authenticode**. Hệ quả **phải nói
//! rõ**, không được hứa quá:
//!
//! | Secure Boot | Dùng được nhị phân sinh ra? |
//! |---|---|
//! | **TẮT** | **Có** — mọi arch: `i386-pc` (Legacy), `i386-efi`, `x86_64-efi` |
//! | **BẬT** | **Không** — firmware/shim từ chối nhị phân không ký |
//!
//! SB BẬT vẫn phải đi đường **GRUB2 do distro ký + shim do Microsoft ký**
//! (`OD-111`), tức là **mượn** binary đã ký như trước. Đó là lý do `ShimNeed`
//! vẫn còn trong `BootPlan`: hai đường **cùng tồn tại**, không đường nào thay
//! thế đường nào.
//!
//! ⚠️ Không được nói "Creator tự do ký GRUB2": **cá nhân không thể lấy chứng
//! thư Secure Boot** (`OD-108` D3). Nhị phân sinh ra chỉ dùng được khi SB TẮT.

use crate::bootplan::GrubFlavor;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Lý do không sinh được.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MkError {
    /// Thiếu bộ công cụ (chưa tải/giải nén `grub-2.16-for-windows.zip`).
    MissingToolkit(String),
    /// Arch này không sinh bằng đường này (ví dụ arm64 — xem `OD-107` D3).
    Unsupported(&'static str),
    /// `grub-mkimage` trả mã thoát khác 0.
    Tool { code: i32, stderr: String },
    /// Không đọc lại được file kết quả.
    Io(String),
}

impl core::fmt::Display for MkError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            MkError::MissingToolkit(p) => {
                write!(f, "missing the grub-mkimage toolset: {p}")
            }
            MkError::Unsupported(m) => write!(f, "unsupported: {m}"),
            MkError::Tool { code, stderr } => {
                write!(f, "grub-mkimage exit {code}: {stderr}")
            }
            MkError::Io(m) => write!(f, "read/write error: {m}"),
        }
    }
}

/// Thư mục module + prefix cho một `GrubFlavor`.
///
/// `prefix` là **biến Creator TỰ CHỌN** — đây chính là điểm hơn hẳn cách mượn
/// binary distro (bị hardcode `/EFI/ubuntu`).
pub struct FlavorSpec {
    /// Tên thư mục module trong bộ công cụ (`i386-pc`, `x86_64-efi`, ...).
    pub module_dir: &'static str,
    /// `-O` truyền cho `grub-mkimage`.
    pub target: &'static str,
    /// Tên file kết quả trên media.
    pub out_name: &'static str,
    /// Danh sách module **bắt buộc** cho đường boot của Creator.
    pub modules: &'static [&'static str],
}

/// Module cần cho **BIOS** (`i386-pc`): đọc FAT/ISO9660, `loopback` để lặp `.iso`,
/// `linux`/`linux16` để nạp `ipxe.lkrn`, `search` để tự dò phân vùng (`OD-119`).
///
/// ⚠️ `search` là **bắt buộc** — thiếu nó GRUB2 rơi vào prompt `grub>` (`OD-119`).
const BIOS_MODULES: &[&str] = &[
    "biosdisk",
    "part_msdos",
    "part_gpt",
    "fat",
    "iso9660",
    // `OD-176`: đường **sidecar Legacy** ghi cây media lên volume đang chạy —
    // thường là **NTFS** (`C:` của Windows). Thiếu `ntfs` thì core.img không
    // đọc nổi `\boot\grub\grub.cfg` và rơi vào prompt trơ (đã đo trong VM
    // Win10 x32: `diskpart` cho C: = phân vùng 2 kiểu NTFS). `exfat`/`ext2`
    // phủ nốt volume dữ liệu khi sidecar trỏ ổ ngoài.
    "ntfs",
    "exfat",
    "ext2",
    "search",
    "search_fs_file",
    "search_label",
    "echo",
    "test",
    "loopback",
    // `OD-185`: `grub.cfg` nhánh Legacy nạp iPXE bằng `linux16`/`initrd16`.
    // Thiếu `linux16` thì GRUB dừng ở prompt trơ (`can't find command 'linux16'`)
    // — đo thật trên media MBR (VMware BIOS, VM `win10x86`). Chỉ `linux` KHÔNG đủ
    // (`linux.mod` = 32-bit boot protocol). **KHÔNG thêm `initrd16`**: bộ công cụ
    // GRUB2 không có `initrd16.mod` (lệnh do chính `linux16.mod` đăng ký); thêm
    // vào làm `grub-mkimage` fail hẳn ⇒ creator bỏ cả nhánh Legacy.
    "linux16",
    "linux",
    "normal",
    "configfile",
];

/// Module cho **UEFI x86_64**.
const EFI64_MODULES: &[&str] = &[
    "part_gpt",
    "part_msdos",
    "fat",
    "iso9660",
    "search",
    "search_fs_file",
    "search_label",
    "echo",
    "test",
    "loopback",
    "chain",
    "linux",
    "normal",
    "configfile",
    "efifwsetup",
    "efi_gop",
    "all_video",
];

/// Module cho **UEFI i386** (SB tắt).
const EFI32_MODULES: &[&str] = &[
    "part_gpt",
    "part_msdos",
    "fat",
    "iso9660",
    "search",
    "search_fs_file",
    "echo",
    "test",
    "loopback",
    "chain",
    "normal",
    "configfile",
];

/// Quy cách sinh cho một flavor. `None` ⇒ flavor đó **không sinh** ở đường này.
pub fn spec_for(flavor: GrubFlavor) -> Option<FlavorSpec> {
    match flavor {
        GrubFlavor::I386Pc => Some(FlavorSpec {
            module_dir: "i386-pc",
            target: "i386-pc",
            out_name: "core.img",
            modules: BIOS_MODULES,
        }),
        GrubFlavor::X86_64Efi => Some(FlavorSpec {
            module_dir: "x86_64-efi",
            target: "x86_64-efi",
            out_name: "grubx64.efi",
            modules: EFI64_MODULES,
        }),
        GrubFlavor::I386Efi => Some(FlavorSpec {
            module_dir: "i386-efi",
            target: "i386-efi",
            out_name: "grubia32.efi",
            modules: EFI32_MODULES,
        }),
        // arm64: `OD-107` D3 — KHONG tu build (khong the ky SB), va bo Windows
        // chinh thuc KHONG co `arm64-efi`. Phai lay tu distro ARM.
        GrubFlavor::Arm64Efi => None,
    }
}

/// `grub-mkimage` trong bộ công cụ (tên exe khác nhau theo nền).
fn tool_path(tool_dir: &Path, exe: &str) -> PathBuf {
    let p = tool_dir.join(exe);
    if p.exists() {
        return p;
    }
    // Windows: khong co duoi .exe trong mot so ban.
    tool_dir.join(format!("{exe}.exe"))
}

/// Bộ công cụ đã giải nén (`grub-2.16-for-windows/`).
pub struct Toolkit {
    pub dir: PathBuf,
}

impl Toolkit {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Toolkit { dir: dir.into() }
    }

    /// Bộ công cụ có đủ để sinh `flavor` không.
    pub fn ready_for(&self, flavor: GrubFlavor) -> Result<(), MkError> {
        let Some(spec) = spec_for(flavor) else {
            return Err(MkError::Unsupported(
                "arm64 media cannot be produced from the Windows toolkit",
            ));
        };
        if !self.dir.is_dir() {
            return Err(MkError::MissingToolkit(self.dir.display().to_string()));
        }
        if !tool_path(&self.dir, "grub-mkimage").exists() {
            return Err(MkError::MissingToolkit(format!(
                "{} (missing grub-mkimage)",
                self.dir.display()
            )));
        }
        let md = self.dir.join(spec.module_dir);
        if !md.is_dir() {
            return Err(MkError::MissingToolkit(format!(
                "{} (missing module tree {})",
                md.display(),
                spec.module_dir
            )));
        }
        Ok(())
    }

    /// **Sinh** nhị phân GRUB2 cho `flavor` với `prefix` do Creator chọn.
    ///
    /// `prefix` là **điểm khác biệt cốt lõi** so với mượn binary distro: ta tự
    /// quyết `$prefix`, nên `grub.cfg` đặt ở đâu cũng được — không phải đoán
    /// `/EFI/ubuntu` như `OD-111`.
    ///
    /// Trả **byte** của file kết quả (không ghi ra đĩa — caller quyết định).
    pub fn generate(&self, flavor: GrubFlavor, prefix: &str) -> Result<Vec<u8>, MkError> {
        self.generate_with_config(flavor, prefix, None)
    }

    /// Như [`generate`](Self::generate) nhưng nhúng **config khởi động** (`-c`).
    ///
    /// Cần cho **GPT + Legacy**: prefix cố định `(hd0,gpt2)/boot/grub` có thể
    /// không khớp nếu GRUB đánh số khác; nhúng `search` + `set root` +
    /// `configfile` vào core thì GRUB tự dò đúng phân vùng.
    pub fn generate_with_config(
        &self,
        flavor: GrubFlavor,
        prefix: &str,
        config: Option<&str>,
    ) -> Result<Vec<u8>, MkError> {
        self.ready_for(flavor)?;
        let spec = spec_for(flavor).expect("already checked in ready_for");

        let tmp_dir = std::env::temp_dir().join(format!(
            "sezoy-mkimage-{}-{}",
            std::process::id(),
            spec.target
        ));
        std::fs::create_dir_all(&tmp_dir).map_err(|e| MkError::Io(e.to_string()))?;
        let out = tmp_dir.join(spec.out_name);
        let _ = std::fs::remove_file(&out);

        let mut cmd = Command::new(tool_path(&self.dir, "grub-mkimage"));
        cmd.arg("-d")
            .arg(self.dir.join(spec.module_dir))
            .arg("-p")
            .arg(prefix)
            .arg("-O")
            .arg(spec.target)
            .arg("-o")
            .arg(&out);
        // Config khởi động nhúng (tùy chọn).
        let cfg_path = if let Some(c) = config {
            let p = tmp_dir.join("embed.cfg");
            std::fs::write(&p, c).map_err(|e| MkError::Io(e.to_string()))?;
            cmd.arg("-c").arg(&p);
            Some(p)
        } else {
            None
        };
        for m in spec.modules {
            cmd.arg(m);
        }
        let res = cmd.output().map_err(|e| MkError::Io(e.to_string()))?;
        if !res.status.success() {
            return Err(MkError::Tool {
                code: res.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&res.stderr).trim().to_string(),
            });
        }
        let bytes = std::fs::read(&out).map_err(|e| MkError::Io(e.to_string()))?;
        if let Some(p) = cfg_path {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_dir(&tmp_dir);
        if bytes.is_empty() {
            return Err(MkError::Tool {
                code: 0,
                stderr: "grub-mkimage succeeded but produced an empty file".to_string(),
            });
        }
        Ok(bytes)
    }

    /// `boot.img` của `i386-pc`, **chỉ 440 byte đầu**.
    ///
    /// ⚠️ Bytes **440..510 là code nhánh floppy** (`OD-118`) — chỉ `grub-install`
    /// mới patch cho ổ cứng. Creator tự ghi bảng phân vùng ở 446, nên phải cắt
    /// đúng 440 byte đầu; mang nguyên 512 byte là **hỏng** (`OD-119`).
    pub fn boot_img_440(&self) -> Result<Vec<u8>, MkError> {
        let p = self.dir.join("i386-pc").join("boot.img");
        let b = std::fs::read(&p).map_err(|e| MkError::Io(e.to_string()))?;
        if b.len() < 440 {
            return Err(MkError::Io(format!(
                "boot.img qua nho: {} byte (can >= 440)",
                b.len()
            )));
        }
        Ok(b[..440].to_vec())
    }

    /// `OD-191`: 512 byte **gốc** của `boot.img` — dành cho đường GPT+BIOS, nơi
    /// `wrap_in_gpt_legacy` tự chép 440 byte mã rồi **giữ nguyên** bảng phân vùng
    /// bảo vệ `0xEE` nó tự dựng (`patch_boot_img` làm việc này). Vì sao không tái
    /// dùng [`boot_img_440`](Self::boot_img_440): nó cắt mất 72 byte bảng phân
    /// vùng, và `patch_boot_img` đòi 512 byte để biết `mbr_goc`.
    pub fn boot_img_512(&self) -> Result<Vec<u8>, MkError> {
        let p = self.dir.join("i386-pc").join("boot.img");
        let b = std::fs::read(&p).map_err(|e| MkError::Io(e.to_string()))?;
        if b.len() != 512 {
            return Err(MkError::Io(format!(
                "boot.img must be 512 bytes, got {}",
                b.len()
            )));
        }
        Ok(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------------- quy cách ----------------

    #[test]
    fn bios_spec_is_i386_pc_with_search() {
        let s = spec_for(GrubFlavor::I386Pc).unwrap();
        assert_eq!(s.module_dir, "i386-pc");
        assert_eq!(s.target, "i386-pc");
        assert_eq!(s.out_name, "core.img");
        // `search` BAT BUOC (OD-119: thieu => roi vao prompt grub>).
        assert!(
            s.modules.contains(&"search"),
            "thieu search: {:?}",
            s.modules
        );
        // `loopback` de lap .iso, `linux` de nap ipxe.lkrn.
        assert!(s.modules.contains(&"loopback"));
        assert!(s.modules.contains(&"linux"));
        // `OD-176`: duong sidecar ghi len volume dang chay (thuong NTFS) —
        // thieu `ntfs` thi core.img khong doc noi grub.cfg (do trong VM Win10
        // x32: C: = phan vung 2 NTFS, GRUB dung o prompt tro).
        assert!(s.modules.contains(&"ntfs"), "thieu ntfs: {:?}", s.modules);
    }

    #[test]
    fn uefi64_spec_uses_x86_64_efi() {
        let s = spec_for(GrubFlavor::X86_64Efi).unwrap();
        assert_eq!(s.module_dir, "x86_64-efi");
        assert_eq!(s.out_name, "grubx64.efi");
        assert!(s.modules.contains(&"chain"));
        assert!(s.modules.contains(&"search"));
    }

    /// arm64 **không** sinh được từ bộ Windows — phải nói thật, không đoán.
    #[test]
    fn arm64_is_not_generatable_from_windows_toolkit() {
        assert!(spec_for(GrubFlavor::Arm64Efi).is_none());
        let t = Toolkit::new("/khong/ton/tai");
        assert!(matches!(
            t.ready_for(GrubFlavor::Arm64Efi),
            Err(MkError::Unsupported(_))
        ));
    }

    // ---------------- thiếu toolkit ----------------

    #[test]
    fn missing_toolkit_is_reported_not_panicked() {
        let t = Toolkit::new("/duong/dan/khong/co");
        let e = t.ready_for(GrubFlavor::I386Pc).unwrap_err();
        assert!(matches!(e, MkError::MissingToolkit(_)), "{e:?}");
        assert!(t
            .generate(GrubFlavor::I386Pc, "(,msdos1)/boot/grub")
            .is_err());
    }

    // ---------------- sinh THẬT (nếu có bộ công cụ) ----------------

    /// Sinh thật khi bộ công cụ có mặt. Bỏ qua (không đỏ) khi máy CI không có.
    ///
    /// Đặt `SEZOY_GRUB_TOOLKIT` trỏ tới thư mục `grub-2.16-for-windows`.
    #[test]
    fn generates_real_artifacts_when_toolkit_present() {
        let Ok(dir) = std::env::var("SEZOY_GRUB_TOOLKIT") else {
            eprintln!("SKIP: SEZOY_GRUB_TOOLKIT not set");
            return;
        };
        let t = Toolkit::new(&dir);
        if t.ready_for(GrubFlavor::I386Pc).is_err() {
            eprintln!("SKIP: toolkit not ready at {dir}");
            return;
        }

        // BIOS: core.img
        //
        // ⚠️ KHONG khang dinh `core.img` chua prefix dang CHUOI THO — da do
        // (`OD-134`): `grub-mkimage` KHONG luu prefix nhu chuoi lanh trong
        // `core.img` (ca voi `-C none`, kich thuoc y het). Khang dinh vay la
        // SAI (da mac). Kiem cau truc, va **chung minh that bang boot** —
        // bai hoc `OD-105`/`OD-106`: dung ket luan tu viec doc ma/binary.
        let core = t
            .generate(GrubFlavor::I386Pc, "(,msdos1)/boot/grub")
            .unwrap();
        assert!(core.len() > 50_000, "core.img qua nho: {}", core.len());
        // `core.img` cua GRUB2 KHONG phai PE (do la anh core, khong phai EFI).
        assert_ne!(&core[..2], b"MZ", "core.img khong duoc la PE");

        // UEFI x64: grubx64.efi — PE. Voi EFI thi prefix CO trong file (do duoc
        // `OD-134`: `grubx64.efi` chua chuoi `/EFI/BOOT`).
        let ef = t.generate(GrubFlavor::X86_64Efi, "/EFI/BOOT").unwrap();
        assert_eq!(&ef[..2], b"MZ", "grubx64.efi phai la PE");
        assert!(
            ef.windows(9).any(|w| w == b"/EFI/BOOT"),
            "grubx64.efi phai chua prefix do ta chon"
        );
        // UEFI i386
        let ef32 = t.generate(GrubFlavor::I386Efi, "/EFI/BOOT").unwrap();
        assert_eq!(&ef32[..2], b"MZ");

        // boot.img: DUNG 440 byte.
        let b = t.boot_img_440().unwrap();
        assert_eq!(b.len(), 440);
    }
}
