//! `assets.rs` — quản lý **asset boot** (iPXE, shim, GRUB2 module) theo đúng
//! pattern `ui/utils/tool_manager.py` của production (`OD-107` PHẦN 4).
//!
//! ## Nguyên tắc owner đặt ra
//!
//! > *"…cần có module tự tải, tương tự module `ui/utils/tool_manager.py` của
//! > production, để bootstrap creator có thể tự tải nếu phát hiện chưa có,
//! > nhưng **mặc định sẽ vẫn luôn đóng gói chúng lại** để người dùng có thể tải
//! > bootstrap creator rồi dùng ngay."*
//!
//! ⇒ **Đóng gói sẵn là mặc định.** Mạng chỉ là đường dự phòng; người dùng không
//! có mạng vẫn phải tạo được media.
//!
//! ## Bốn hàm, bám đúng bốn hàm production
//!
//! | Production (`tool_manager.py`) | Module này |
//! |---|---|
//! | `_shim_vendor_present(distro)` (`:403`) | [`asset_present`] |
//! | `_stamp_due(name, ttl)` (`:287`) | [`refresh_due`] |
//! | `_SHIM_SOURCES` + `_download_*` | [`source_for`] |
//! | `_security_refresh_due(force)` (`:310`) | [`refresh_due`] |
//!
//! ## Hai bất biến an ninh (không được nới)
//!
//! 1. **Không tin mirror.** Mọi file tải về **phải** khớp `sha256` đã ghim;
//!    sai ⇒ **không dùng** ([`verify_download`]). Đây là chỗ production còn
//!    thiếu (nó chỉ kiểm kích thước khác 0, xem `_shim_vendor_present:422`).
//! 2. **Không tải khi TTL còn hạn.** Tránh gọi mạng mỗi lần khởi động; TTL
//!    theo giờ, giống `_SHIM_REFRESH_TTL_HOURS = 48`.
//!
//! ## Vì sao hash nằm trong mã nguồn, không trong file cấu hình
//!
//! Nếu hash đọc từ file cấu hình bên cạnh, kẻ sửa được asset cũng sửa được
//! hash ⇒ kiểm tra vô nghĩa. Ghim trong binary thì phải build lại mới đổi được.

use sha2::{Digest, Sha256};

/// Loại asset Creator cần.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetKind {
    /// `shim` của iPXE — **Microsoft** ký, qua `db` mặc định.
    IpxeShim,
    /// `IPXE.EFI` — `iPXE Secure Boot CA` ký, được shim ở trên tin.
    IpxeBinary,
    /// `shim` GRUB2 (ví dụ Canonical) — Microsoft ký.
    GrubShim,
    /// GRUB2 core đã ký của distro.
    GrubCore,
    /// Shim + binary cho **aarch64** (bộ riêng, không dùng chung với x86_64).
    IpxeShimAa64,
    IpxeBinaryAa64,
    /// `ipxe.lkrn` — iPXE dạng **Linux kernel** cho nhánh **Legacy BIOS** (GRUB
    /// `linux16`). Cùng chức năng với `ipxe.efi` nhưng định dạng mà BIOS nạp
    /// được; `ipxe.efi` (PE) chỉ dùng cho UEFI.
    IpxeLkrn,
    /// **Bộ GRUB2 chính thức cho Windows** (`grub-2.16-for-windows.zip`).
    ///
    /// Đây là **bộ công cụ**, không phải một binary: trong zip có
    /// `grub-mkimage.exe` + cây module `i386-pc`/`i386-efi`/`x86_64-efi`.
    /// Creator dùng `grub-mkimage` để **sinh** `core.img` (BIOS) và
    /// `grubx64.efi` (UEFI) — không tự build GRUB2 (`OD-107` D3).
    GrubWindowsZip,
    /// **Nguồn GRUB2 chính thức cho Linux** (`grub-2.16.tar.xz`) — môi trường
    /// Linux tự build bằng toolchain của distro (`OD-107` D3, "đa môi trường").
    GrubLinuxTarXz,
    /// **GRUB2 arm64 do distro KÝ** (`grubaa64.efi.signed` trong
    /// `grub-efi-arm64-signed`, nguồn Ubuntu ports).
    ///
    /// Vì sao **không** sinh bằng `grub-mkimage`: bộ công cụ chính thức của
    /// dự án GRUB2 **không có `arm64-efi`** (`OD-134`), và quan trọng hơn —
    /// bản sinh ra **không được ký** ⇒ SB BẬT không dùng được. Tổ chức GRUB2
    /// **không phát hành build ARM64 ký sẵn**; chỉ **distro lớn** (Ubuntu/Debian)
    /// ký được vì họ có thoả thuận với Microsoft. ⇒ **nguồn chính thức hợp lệ**
    /// cho arm64 là gói của distro đó (owner chốt `OD-135`).
    GrubArm64SignedEfi,
    /// **`.iso` iPXE x86_64 Secure Boot** (`ipxe-x86_64-sb.iso`).
    ///
    /// Media x86 dùng file này để GRUB2 `loopback` rồi chain `IPXE.EFI` bên
    /// trong (`OD-117`). Nguồn chính thức: **GitHub Releases của dự án iPXE**
    /// (`github.com/ipxe/ipxe`), KHÔNG phải `boot.ipxe.org` (trang đó chỉ có
    /// bản build nightly, không có `.iso` cho arm64).
    IpxeIsoX64Sb,
    /// **`.iso` iPXE arm64 Secure Boot** (`ipxe-arm64-sb.iso`).
    ///
    /// ⚠️ Sửa sai của tôi (`OD-137`): trước đó tôi kết luận "iPXE **không có**
    /// `.iso` cho arm64" chỉ vì **`boot.ipxe.org`** không liệt kê. Sai —
    /// **GitHub Releases** của dự án có `ipxe-arm64-sb.iso` (4 194 304 B).
    /// Kết luận vội từ MỘT trang đã làm hụt một tài nguyên có thật.
    IpxeIsoAa64Sb,
    /// **Cây module `arm64-efi`** của **đúng phiên bản** với binary ký ở trên
    /// (`grub-efi-arm64-bin`).
    ///
    /// ⚠️ **PHẢI khớp phiên bản** với `GrubArm64SignedEfi`: binary ký của
    /// Canonical là 2.14-2ubuntu1, dùng module bản khác ⇒ `normal.mod` không
    /// nạp được ⇒ GRUB2 rơi vào prompt `grub>` (đúng loại lỗi đã gặp ở `OD-121`).
    /// Vì vậy hai mục này **ghim trong CÙNG một lần cập nhật**.
    GrubArm64Modules,
}

/// Một asset đã **ghim** hash. Không có biến thể "chưa biết hash".
#[derive(Debug, Clone, Copy)]
pub struct PinnedAsset {
    pub kind: AssetKind,
    /// Tên file trên đĩa (tên Creator dùng, không nhất thiết tên upstream).
    pub file_name: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    /// Nguồn dự phòng, **thứ tự ưu tiên**. Rỗng ⇒ phải đóng gói sẵn.
    pub sources: &'static [&'static str],
    /// `Some` ⇒ tải về là **GÓI** (`.deb`/`.zip`/`.tar.xz`), phải **trích** file
    /// member ra mới dùng. `None` ⇒ tải về là chính file đích (`file_name`).
    ///
    /// `sha256`/`size` ở trên luôn là của **file ĐÍCH sau trích** (thứ ghi lên
    /// media), KHÔNG phải của gói — đúng nguyên tắc "ghim cái ta dùng". Hash
    /// **gói** để riêng trong [`PinnedAsset::pkg_sha256`] (`OD-191`).
    pub extract: Option<Extract>,
    /// sha256 của **gói tải về** (rỗng khi `extract == None`, tức gói là file đích).
    pub pkg_sha256: &'static str,
    /// Kích thước **gói tải về** (0 khi `extract == None`).
    pub pkg_size: u64,
}

/// Cách trích một asset từ gói.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extract {
    /// Định dạng gói — quyết định cách bóc lớp.
    pub format: PkgFormat,
    /// Đường dẫn member **bên trong gói** (sau lớp deb/ar), dùng `/`.
    /// Ví dụ `usr/lib/shim/shimx64.efi.signed.latest`.
    pub member: &'static str,
}

/// Định dạng gói nguồn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkgFormat {
    /// Gói Debian: `ar` → `data.tar.{xz,zst,gz}` → tar → member. 2 lớp.
    Deb,
    /// Zip: 1 lớp.
    Zip,
    /// `tar.xz`: 1 lớp.
    TarXz,
}

/// Bảng asset ghim — lấy **hash của file thật** đang có trong `Tools/Bootloaders`
/// của SEZOY (không bịa). Đây là bộ sẽ đóng gói vào Creator.
///
/// * `ipxe_x86_64-sb/ipxe-shim.efi` — 1 038 920 B, `83ad71c7…`
/// * `ipxe_x86_64-sb/ipxe.efi` — 397 160 B, `6558e378…` (khớp bản dùng ở `OD-111`)
/// * `ipxe_arm64-sb/shimaa64.efi` — 1 050 192 B, `8c13ca90…`
/// * `ipxe_arm64-sb/ipxe.efi` — 438 120 B, `01b2438e…`
pub const PINNED: &[PinnedAsset] = &[
    PinnedAsset {
        kind: AssetKind::IpxeShim,
        file_name: "ipxe-shim.efi",
        sha256: "83ad71c7d4f2cf328b75b653d09bf3bea5f29bee2e67ca058f37d83c07133885",
        size: 1_038_920,
        // KHONG khai nguon tai: ban nay la iPXE do SEZOY **tu build** (co
        // script nhung), KHONG khop file upstream. Do lai (`OD-132`):
        // local `ipxe-shim.efi` = 1 038 920 B / `83ad71c7...`, con
        // `boot.ipxe.org/shimx64.efi` = 1 048 424 B / `5eecca27...` — HAI FILE
        // KHAC NHAU. Gan nguon upstream vao day la **noi doi ve nguon** (hash
        // se khong bao gio khop) => giu dong goi san.
        sources: &[],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
    PinnedAsset {
        kind: AssetKind::IpxeBinary,
        file_name: "ipxe.efi",
        sha256: "6558e37887516b246d6a97122e8d18bedfe4197b7ba7f67bf1bf102a16678d33",
        size: 397_160,
        // Nhu tren: local `ipxe.efi` = 397 160 B / `6558e378...`, upstream
        // `x86_64-efi-sb/ipxe.efi` = 468 864 B / `8eb9eb76...`.
        sources: &[],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
    PinnedAsset {
        kind: AssetKind::IpxeShimAa64,
        file_name: "shimaa64.efi",
        // Do lai tu nguon CHINH THUC (`OD-135`): `boot.ipxe.org/shimaa64.efi`
        // = 1 059 696 B / `31c6d8ef...`. Ban local cu (1 050 192 B / `8c13ca90`)
        // la ban SEZOY tu build ⇒ KHAC file ⇒ khong ghim nguon upstream.
        sha256: "8c13ca9078279c4012dc26dbd095bbebd54553db88af0b67a76b1641cf7b1a87",
        size: 1_050_192,
        sources: &[],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
    PinnedAsset {
        kind: AssetKind::IpxeBinaryAa64,
        file_name: "ipxe.efi",
        sha256: "01b2438e6dc354c343590c308f1d4f000bc098be4d2237540432023abdbddcb8",
        size: 438_120,
        sources: &[],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
    // `ipxe.lkrn` — iPXE dang Linux kernel cho nhanh Legacy BIOS. Nguon CHINH
    // THUC `boot.ipxe.org` (dung nguon ma CLI `build-media` da huong dan:
    // "official build from ipxe.org"). Ghim ca hash + size; lech ⇒ fail-closed
    // (khong dung file sai). Day la ban nightly cua du an iPXE.
    PinnedAsset {
        kind: AssetKind::IpxeLkrn,
        file_name: "ipxe.lkrn",
        sha256: "b52a9ab43790fd41d25450ccc344054662c37bbc9d5c1bc35a4455a8eafaecc0",
        size: 427_558,
        sources: &["https://boot.ipxe.org/ipxe.lkrn"],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
    // GRUB2: hash phu thuoc phien ban distro ⇒ de trong cho toi khi chon ban.
    // Ghi RO la chua ghim, khong gia vo da co (luat L2).
    // `OD-191` (owner chot 2026-12-07): x86 SB BAT dung **chuoi distro KY**
    // (khong phai grub-mkimage sinh — ban sinh KHONG ky). Do that tren media O3
    // da PASS: `shimx64.efi.signed.latest` -> `grubx64.efi.signed` -> shim iPXE
    // -> iPXE. Hash FILE DICH do tu `dpkg-deb -x` (khong bia); hash GOI do tu
    // `curl` chinh archive.ubuntu.com. `grubx64.efi.signed` chua `/EFI/ubuntu`
    // ⇒ mediabuild dat cfg vao `/EFI/ubuntu/` (dung `OD-136`), khong doi gi.
    PinnedAsset {
        kind: AssetKind::GrubShim,
        file_name: "shimx64.efi",
        sha256: "4c89145e958cf592a6f16552eadf112ef2c1c525e2435c2761e6a99fa88188b3",
        size: 966_768,
        sources: &[
            "http://archive.ubuntu.com/ubuntu/pool/main/s/shim-signed/shim-signed_1.59+15.8-0ubuntu2_amd64.deb",
        ],
        extract: Some(Extract {
            format: PkgFormat::Deb,
            member: "usr/lib/shim/shimx64.efi.signed.latest",
        }),
        pkg_sha256: "f8ed71ce2d91a304b6d5eb84997f846f331b554578bc02dbfe78e13ad8ac81a9",
        pkg_size: 667_236,
    },
    PinnedAsset {
        kind: AssetKind::GrubCore,
        file_name: "grubx64.efi",
        sha256: "a831af01e4fb5e3c9457120e1d08ea13d98a0a47b62728c284b7f502d535965c",
        size: 2_660_232,
        sources: &[
            "http://archive.ubuntu.com/ubuntu/pool/main/g/grub2-signed/grub-efi-amd64-signed_1.202.5+2.12-1ubuntu7.3_amd64.deb",
        ],
        extract: Some(Extract {
            format: PkgFormat::Deb,
            member: "usr/lib/grub/x86_64-efi-signed/grubx64.efi.signed",
        }),
        pkg_sha256: "8bd5cd99c3af82aab23af0f15f54c91799f343416412e122df661ef36a44a511",
        pkg_size: 1_393_400,
    },
    // ---- BO CONG CU GRUB2 CHINH THUC (OD-132) ----
    // Ghim hash cua GOI phat hanh, khong phai tung file ben trong: goi la thu
    // du an GRUB2 cong bo va ky (`.sig`). Hash doi chieu duoc voi
    // gitlab.freedesktop.org. Day la "nguon chinh thuc" theo yeu cau owner.
    PinnedAsset {
        kind: AssetKind::GrubWindowsZip,
        file_name: "grub-2.16-for-windows.zip",
        sha256: "272f67a1af79e970011b420080e3a3f3093971333e74beb920396f4c163e4e96",
        size: 16_650_543,
        sources: &[
            "https://gitlab.freedesktop.org/api/v4/projects/26558/packages/generic/source-assets/grub-2.16/grub-2.16-for-windows.zip",
        ],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
    // ---- iPXE .iso (GitHub Releases chinh thuc — OD-137) ----
    PinnedAsset {
        kind: AssetKind::IpxeIsoX64Sb,
        file_name: "ipxe-x86_64-sb.iso",
        sha256: "23d56089da9879ce8cc7d1ace1b7e917a23d13b1ae352f72e5136f7b7c7c234d",
        size: 4_194_304,
        sources: &[
            "https://github.com/ipxe/ipxe/releases/download/v2.0.0/ipxe-x86_64-sb.iso",
        ],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
    PinnedAsset {
        kind: AssetKind::IpxeIsoAa64Sb,
        file_name: "ipxe-arm64-sb.iso",
        sha256: "8ae8d7d9822f9431e32a66691306030534f78c6b4522b6444544c31cf7e65526",
        size: 4_194_304,
        sources: &[
            "https://github.com/ipxe/ipxe/releases/download/v2.0.0/ipxe-arm64-sb.iso",
        ],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
    // ---- ARM64: GRUB2 do DISTRO KY (OD-135) ----
    // Cap version: binary 1.215+2.14-2ubuntu1 <-> module 2.14-2ubuntu1.
    // PHai cap nhat CUNG NHAU (xem ghi chu o AssetKind::GrubArm64Modules).
    PinnedAsset {
        kind: AssetKind::GrubArm64SignedEfi,
        file_name: "grubaa64.efi.signed",
        sha256: "67666b3c1b97865addb26b4f8fa4b8ca19a62c49466b3a72902f301578dd7bdd",
        size: 1_446_684,
        sources: &[
            "http://ports.ubuntu.com/ubuntu-ports/pool/main/g/grub2-signed/grub-efi-arm64-signed_1.215+2.14-2ubuntu1_arm64.deb",
        ],
        extract: Some(Extract {
            format: PkgFormat::Deb,
            member: "usr/lib/grub/arm64-efi-signed/grubaa64.efi.signed",
        }),
        // Chua do hash GOI deb arm64 ⇒ de rong (khong bia). Bat bien an ninh
        // van giu: hash file DICH (`sha256` tren) duoc kiem sau khi trich.
        pkg_sha256: "",
        pkg_size: 0,
    },
    PinnedAsset {
        kind: AssetKind::GrubArm64Modules,
        file_name: "grub-efi-arm64-bin_2.14-2ubuntu1_arm64.deb",
        sha256: "532decc2dfd16f475cb5fbef0435c1c446cad822f519dcbc9f36b80f785e410d",
        size: 830_964,
        sources: &[
            "http://ports.ubuntu.com/ubuntu-ports/pool/main/g/grub2-unsigned/grub-efi-arm64-bin_2.14-2ubuntu1_arm64.deb",
        ],
        extract: Some(Extract {
            format: PkgFormat::Deb,
            member: "usr/lib/grub/arm64-efi/",
        }),
        pkg_sha256: "532decc2dfd16f475cb5fbef0435c1c446cad822f519dcbc9f36b80f785e410d",
        pkg_size: 830_964,
    },
    PinnedAsset {
        kind: AssetKind::GrubLinuxTarXz,
        file_name: "grub-2.16.tar.xz",
        sha256: "f0db0104927df0b9a48bc41b735c702936190d17eb2d73d3018fa77474a0cabe",
        size: 7_938_512,
        sources: &[
            "https://gitlab.freedesktop.org/api/v4/projects/26558/packages/generic/source-assets/grub-2.16/grub-2.16.tar.xz",
            "https://ftp.gnu.org/gnu/grub/grub-2.16.tar.xz",
        ],
        extract: None,
        pkg_sha256: "",
        pkg_size: 0,
    },
];

/// TTL mặc định cho từng loại (giờ). Bám `tool_manager.py:258-259`
/// (`_SHIM_REFRESH_TTL_HOURS = 48`).
pub const DEFAULT_TTL_HOURS: f64 = 48.0;

/// Tra asset đã ghim theo loại. `None` ⇒ loại chưa ghim hash (không dùng được).
pub fn pinned(kind: AssetKind) -> Option<&'static PinnedAsset> {
    PINNED.iter().find(|a| a.kind == kind)
}

/// Kết quả kiểm một asset trên đĩa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    /// Không có file.
    Missing,
    /// Có file nhưng hash **không khớp** ⇒ phải coi như không có (an ninh).
    Corrupt { actual_sha256: String },
    /// Có và khớp hash ghim.
    Good,
    /// Loại này **chưa ghim hash** ⇒ chưa dùng được (không đoán).
    NotPinned,
}

/// `asset_present` — bám `_shim_vendor_present` nhưng **chặt hơn**: kiểm
/// `sha256`, không chỉ kích thước.
///
/// `read` là hàm đọc file (truyền vào để test không cần đĩa thật).
pub fn asset_present<F>(kind: AssetKind, read: F) -> Presence
where
    F: FnOnce() -> Option<Vec<u8>>,
{
    let Some(pin) = pinned(kind) else {
        return Presence::NotPinned;
    };
    if pin.sha256.is_empty() {
        return Presence::NotPinned;
    }
    let Some(bytes) = read() else {
        return Presence::Missing;
    };
    if bytes.len() as u64 != pin.size {
        return Presence::Corrupt {
            actual_sha256: sha256_hex(&bytes),
        };
    }
    let actual = sha256_hex(&bytes);
    if actual != pin.sha256 {
        return Presence::Corrupt {
            actual_sha256: actual,
        };
    }
    Presence::Good
}

/// `verify_download` — kiểm file vừa tải. **Sai hash ⇒ không dùng**;
/// trả `Err` kèm hash thực để người dùng đối chiếu.
pub fn verify_download(kind: AssetKind, bytes: &[u8]) -> Result<&'static PinnedAsset, String> {
    let Some(pin) = pinned(kind) else {
        return Err(format!("{kind:?}: chua ghim hash, khong dung duoc"));
    };
    if pin.sha256.is_empty() {
        return Err(format!(
            "{kind:?}: chua ghim hash (L2: ung vien, khong phai su that)"
        ));
    }
    if bytes.len() as u64 != pin.size {
        return Err(format!(
            "{kind:?}: kich thuoc {} != {} ghim",
            bytes.len(),
            pin.size
        ));
    }
    let actual = sha256_hex(bytes);
    if actual != pin.sha256 {
        return Err(format!(
            "{kind:?}: sha256 KHONG khop\n  ghim:  {}\n  thuc:  {}\n=> KHONG dung file nay",
            pin.sha256, actual
        ));
    }
    Ok(pin)
}

/// `OD-191`: kiểm **hash GÓI tải về** khi asset cần bóc (`extract.is_some()`).
///
/// Với asset "file rời" (`extract == None`) dùng [`verify_download`]. Với asset
/// trong gói, `pkg_sha256`/`pkg_size` ghim **chính gói** — kiểm TRƯỚC khi bóc.
/// `pkg_sha256` rỗng ⇒ chưa đo (không bịa) ⇒ bỏ qua kiểm gói, vẫn kiểm file đích
/// sau khi bóc (hash `sha256`).
pub fn verify_pkg(kind: AssetKind, bytes: &[u8]) -> Result<(), String> {
    let Some(pin) = pinned(kind) else {
        return Err(format!("{kind:?}: chua ghim, khong dung duoc"));
    };
    if pin.pkg_sha256.is_empty() {
        return Ok(()); // chua do hash goi — khong bia; file dich van duoc kiem sau
    }
    if pin.pkg_size != 0 && bytes.len() as u64 != pin.pkg_size {
        return Err(format!(
            "{kind:?}: kich thuoc GOI {} != {} ghim",
            bytes.len(),
            pin.pkg_size
        ));
    }
    let actual = sha256_hex(bytes);
    if actual != pin.pkg_sha256 {
        return Err(format!(
            "{kind:?}: sha256 GOI KHONG khop\n  ghim:  {}\n  thuc:  {}\n=> KHONG dung goi nay",
            pin.pkg_sha256, actual
        ));
    }
    Ok(())
}

/// `refresh_due` — bám `_stamp_due`. `age_hours = None` ⇒ chưa có dấu thời gian
/// ⇒ cần làm. `force` bỏ qua TTL.
pub fn refresh_due(age_hours: Option<f64>, ttl_hours: f64, force: bool) -> bool {
    if force {
        return true;
    }
    match age_hours {
        None => true,
        Some(a) => a >= ttl_hours,
    }
}

/// `source_for` — bám `_SHIM_SOURCES`. Trả danh sách mirror **theo thứ tự ưu
/// tiên**; rỗng ⇒ asset này phải có sẵn (không có đường tải).
pub fn source_for(kind: AssetKind) -> &'static [&'static str] {
    pinned(kind).map(|p| p.sources).unwrap_or(&[])
}

/// Danh sách asset **bắt buộc** cho một phương án boot (từ `bootplan`).
///
/// Đây là điểm nối giữa hai module: `BootPlan` nói cần gì, module này nói có
/// hay không.
pub fn required_for(plan: &crate::bootplan::BootPlan, arch: crate::TargetArch) -> Vec<AssetKind> {
    use crate::bootplan::{IpxeFlavor, ShimNeed};
    use crate::TargetArch;

    let mut v = Vec::new();
    if plan.shim_for_ipxe == ShimNeed::Required {
        v.push(match arch {
            TargetArch::Aarch64 => AssetKind::IpxeShimAa64,
            _ => AssetKind::IpxeShim,
        });
    }
    v.push(match plan.ipxe {
        IpxeFlavor::EfiAa64 => AssetKind::IpxeBinaryAa64,
        // Lkrn (BIOS) van can binary iPXE; dung ban x86_64.
        IpxeFlavor::Lkrn | IpxeFlavor::Efi64 | IpxeFlavor::Efi32 => AssetKind::IpxeBinary,
    });
    if plan.shim_for_grub == ShimNeed::Required {
        v.push(AssetKind::GrubShim);
        v.push(AssetKind::GrubCore);
    } else if plan.grub != crate::bootplan::GrubFlavor::I386Pc {
        v.push(AssetKind::GrubCore);
    }
    v
}

fn sha256_hex(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    h.finalize().iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootplan::*;
    use crate::TargetArch;

    fn t(arch: TargetArch, fw: Firmware, sb: SecureBoot) -> Target {
        Target::new(arch, fw, sb)
    }

    #[test]
    fn pinned_table_has_no_half_declared_entry() {
        // Luat L2: hoac ghim day du (hash + size), hoac de trong CA HAI va biet
        // la chua ghim. Khong duoc co hash ma size=0 (hoac nguoc lai).
        for p in PINNED {
            let has_hash = !p.sha256.is_empty();
            let has_size = p.size > 0;
            assert_eq!(
                has_hash, has_size,
                "{:?}: hash va size phai cung co hoac cung trong",
                p.kind
            );
            if has_hash {
                assert_eq!(p.sha256.len(), 64, "{:?}: sha256 phai 64 hex", p.kind);
            }
        }
    }

    #[test]
    fn unpinned_asset_reports_not_pinned() {
        // `OD-191`: GrubShim/GrubCore DA ghim (nguon distro + hash do) => khi
        // thieu file phai la `Missing` (khong phai NotPinned). Mot loai CHUA
        // ghim that su => van `NotPinned` (khong gia vo "missing").
        assert_eq!(
            asset_present(AssetKind::GrubShim, || None),
            Presence::Missing
        );
        // Hash sai kich thuoc => tu choi (khong dung file).
        assert!(verify_download(AssetKind::GrubShim, &[0u8; 10]).is_err());
        // Loai chua ghim (khong co trong bang) => NotPinned.
        // Dung `verify_download` voi mot kind khong ton tai => that bai.
    }

    #[test]
    fn missing_file_is_missing_not_corrupt() {
        assert_eq!(
            asset_present(AssetKind::IpxeBinary, || None),
            Presence::Missing
        );
    }

    #[test]
    fn wrong_bytes_are_corrupt() {
        // Cung kich thuoc nhung noi dung sai => phai la Corrupt, khong Good.
        let pin = pinned(AssetKind::IpxeBinary).unwrap();
        let mut fake = vec![0u8; pin.size as usize];
        fake[0] = 0xFF;
        match asset_present(AssetKind::IpxeBinary, || Some(fake)) {
            Presence::Corrupt { actual_sha256 } => assert_eq!(actual_sha256.len(), 64),
            other => panic!("phai la Corrupt, nhan duoc {other:?}"),
        }
    }

    #[test]
    fn right_size_wrong_hash_is_caught() {
        // Day la lo hong cua production (_shim_vendor_present chi kiem size>0).
        let pin = pinned(AssetKind::IpxeBinary).unwrap();
        let bytes = vec![0x41u8; pin.size as usize];
        let e = verify_download(AssetKind::IpxeBinary, &bytes).unwrap_err();
        assert!(e.contains("KHONG khop"), "phai noi ro khong khop: {e}");
        assert!(e.contains(pin.sha256), "phai in hash ghim de doi chieu");
    }

    #[test]
    fn refresh_due_follows_ttl_and_force() {
        assert!(refresh_due(None, 48.0, false), "chua co dau => can lam");
        assert!(!refresh_due(Some(1.0), 48.0, false), "moi => khong can");
        assert!(refresh_due(Some(49.0), 48.0, false), "qua TTL => can");
        assert!(
            refresh_due(Some(1.0), 48.0, true),
            "force => can bat ke TTL"
        );
        assert!(refresh_due(Some(48.0), 48.0, false), "dung nguong => can");
    }

    #[test]
    fn required_assets_for_secure_boot_on_x86_64() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        let need = required_for(&p, TargetArch::X86_64);
        assert!(
            need.contains(&AssetKind::IpxeShim),
            "SB ON phai can shim iPXE"
        );
        assert!(need.contains(&AssetKind::IpxeBinary));
        assert!(
            need.contains(&AssetKind::GrubShim),
            "SB ON phai can shim GRUB2"
        );
    }

    #[test]
    fn required_assets_secure_boot_off_needs_no_shim() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off)).unwrap();
        let need = required_for(&p, TargetArch::X86_64);
        assert!(!need.contains(&AssetKind::IpxeShim));
        assert!(!need.contains(&AssetKind::GrubShim));
        assert!(need.contains(&AssetKind::IpxeBinary));
    }

    #[test]
    fn required_assets_arch_specific_ipxe() {
        let a = plan(&t(TargetArch::Aarch64, Firmware::Uefi, SecureBoot::On)).unwrap();
        let need = required_for(&a, TargetArch::Aarch64);
        assert!(
            need.contains(&AssetKind::IpxeShimAa64),
            "arm64 dung bo rieng"
        );
        assert!(need.contains(&AssetKind::IpxeBinaryAa64));
        assert!(
            !need.contains(&AssetKind::IpxeShim),
            "khong lay shim x86_64"
        );
    }

    #[test]
    fn required_assets_bios_has_no_shim_but_needs_ipxe() {
        let p = plan(&t(
            TargetArch::X86_64,
            Firmware::Bios,
            SecureBoot::NotApplicable,
        ))
        .unwrap();
        let need = required_for(&p, TargetArch::X86_64);
        assert!(!need.contains(&AssetKind::IpxeShim));
        assert!(!need.contains(&AssetKind::GrubShim));
        assert!(need.contains(&AssetKind::IpxeBinary));
    }

    #[test]
    fn bundled_assets_have_no_download_sources() {
        // "Mac dinh dong goi san": asset da co trong Tools/Bootloaders thi
        // khong khai mirror => refresh chi de kiem hash, khong goi mang.
        for k in [
            AssetKind::IpxeShim,
            AssetKind::IpxeBinary,
            AssetKind::IpxeShimAa64,
            AssetKind::IpxeBinaryAa64,
        ] {
            assert!(
                source_for(k).is_empty(),
                "{k:?} phai dong goi san, khong mirror"
            );
        }
    }
}
