//! `sezoy_creator` — Bootstrap Creator (lib).
//!
//! Repo: `github.com/tekdt/sezoy-creator` (private). Thu tu owner chot:
//! **kien truc → module core + test → dich vu xac thuc → GUI**.
//!
//! Module hien co:
//!   * [`mok`] — sinh/kiem `.cer` cho MOK, dung xuyen suot du an (`OD-110`).
//!
//! ## Nguyen tac an ninh (bat buoc, `OD-110` muc 5)
//!
//! 1. **Khong hardcode mat khau/khoa** trong ma nguon.
//! 2. Sinh khoa bang **CSPRNG that** — voi khoa MOK, tinh tai tao la LO HONG.
//! 3. Repo chi chua **public key** (`.cer`/`.pem`).
//! 4. Nguoi dung **xac nhan fingerprint** truoc khi enroll.

/// Base **tầng bootloader** mặc định nhúng vào `autoexec.ipxe` (`OD-177`,
/// `OD-189`). Mọi firmware (Legacy + UEFI) xác thực child token qua
/// `http://child.tekdt.org`; không firmware nào gọi thẳng `https://tekdt.org/auth/`.
/// Đặt ở lib để cả CLI (`main.rs`) lẫn GUI (`httpview.rs`) dùng **một** nguồn.
pub const DEFAULT_AUTH_BASE: &str = "http://child.tekdt.org";

pub mod assess;
pub mod assets;
pub mod assetsdir;
pub mod auth;
pub mod bootplan;
pub mod childtokens;
pub mod datafs;
pub mod device;
pub mod devicebuf;
pub mod devicesrc;
pub mod diskprobe;
pub mod drivemount;
pub mod executor;
pub mod exfat;
pub mod ext4fs;
pub mod fatfix;
pub mod fetch;
pub mod ghidja;
pub mod grubcfg;
pub mod hfsplus;
pub mod httpview;
pub mod i18n;
pub mod ipxeauth;
pub mod job;
pub mod legacy;
pub mod logo;
pub mod media;
pub mod mediabuild;
pub mod mediapipe;
pub mod mkimage;
pub mod mkmedia;
pub mod mok;
pub mod ntfs;
pub mod obf;
pub mod pkg_extract;
pub mod saas;
pub mod sector;
pub mod session;
pub mod table;
#[cfg(windows)]
pub mod volumelock;
pub mod webflow;
pub mod wipe;
pub mod workflow;
pub mod writer;

/// The build variant the Creator targets (owner: da moi truong, bat buoc —
/// `OD-014`, `OD-108` D2/D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetArch {
    X86_64,
    I386,
    Aarch64,
}

impl TargetArch {
    /// Ten thu muc EFI cho arch nay (`EFI/BOOT/BOOT<arch>.EFI`).
    pub fn efi_boot_name(&self) -> &'static str {
        match self {
            TargetArch::X86_64 => "BOOTX64.EFI",
            TargetArch::I386 => "BOOTIA32.EFI",
            TargetArch::Aarch64 => "BOOTAA64.EFI",
        }
    }

    /// Ten MokManager tuong ung (`shim.h:151`: `\\mm` EFI_ARCH `.efi`).
    pub fn mok_manager_name(&self) -> Option<&'static str> {
        match self {
            // iPXE phat hanh mmx64/mmaa64; KHONG co cho i386 (OD-105[2]).
            TargetArch::X86_64 => Some("mmx64.efi"),
            TargetArch::Aarch64 => Some("mmaa64.efi"),
            TargetArch::I386 => None,
        }
    }
}
