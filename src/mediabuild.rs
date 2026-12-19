//! `mediabuild.rs` — LẮP **nội dung media hoàn chỉnh** (danh sách file ESP) cho
//! đường ghi đĩa thật, dùng chung **CLI (`build-media`) và GUI (`start_ghi_dia`)**.
//!
//! # Vì sao tách khỏi `media::layout`
//!
//! `media::layout` dựng media theo **một** nhánh boot (`plan.ipxe` cố định) — đủ
//! cho kiểm đơn vị. Đường ghi đĩa thật cần **một ảnh chạy cả Legacy lẫn UEFI,
//! cả Secure Boot Bật lẫn Tắt**. Điều đó cần thêm ba thứ mà `layout` không làm:
//!
//! 1. `grub.cfg` **hai nhánh lúc chạy** (`$grub_platform` × `$shim_lock`) —
//!    [`crate::grubcfg::render_universal`].
//! 2. `autoexec.ipxe` ở **gốc ESP** (iPXE dò `file:/autoexec.ipxe` trên FAT nó
//!    nạp từ — đo 2026-11-30).
//! 3. `boot.img` 440 byte + `core.img` cho nhánh BIOS (tầng ghi lo).
//!
//! # Bằng chứng (đã đo)
//!
//! Ảnh do hàm này sinh đã boot thật trên **VMware Secure Boot Bật** và trên
//! QEMU/OVMF/SeaBIOS, cả MBR lẫn GPT (`OD-167`).

use crate::assetsdir::AssetDir;
use crate::bootplan::{self, SecureBoot, Target};
use crate::grubcfg;
use crate::ipxeauth::{self, SaasAuth};
use crate::TargetArch;

/// Tham số lắp nội dung.
pub struct YeuCauNoiDung<'a> {
    /// Đích (arch × firmware × SB). Với media đa năng, dùng `Uefi` + `SecureBoot::On`
    /// để có nhánh shim; `grub.cfg` vẫn tự rẽ nhánh lúc chạy.
    pub target: Target,
    /// Thư mục asset (shim, grubx64, module… đã kiểm hash).
    pub assets: &'a AssetDir,
    /// `.iso` iPXE: `(đường dẫn trên media, nội dung)`. **Giữ nguyên byte.**
    pub isos: Vec<(String, Vec<u8>)>,
    /// Cây module GRUB2 `(đường dẫn trên media, nội dung)` — ví dụ
    /// `/boot/grub/x86_64-efi/*.mod`, `/boot/grub/i386-pc/*.mod`.
    pub extra: Vec<(String, Vec<u8>)>,
    /// Base URL dịch vụ xác thực cho `autoexec.ipxe` (mặc định
    /// `http://child.tekdt.org`). Token nằm trong `auth`.
    pub auth: Option<SaasAuth>,
    /// Đường `ipxe.lkrn` **trên media** (nhánh BIOS nạp nó).
    pub lkrn_path: String,
    /// Đường `esp.img` **trên media** (nhánh UEFI `loopback` tới nó). Nếu nội
    /// dung ESP đã có `IPXE.EFI` trực tiếp, để `None` và dùng đường trực tiếp.
    pub esp_img_path: Option<String>,
    /// `CH-1308`: ghi ké UEFI lên **ESP của Linux đang chạy** — đặt toàn bộ
    /// file vào thư mục riêng `/EFI/SEZOY` (entry trỏ vào đó), không đụng
    /// `/EFI/BOOT` (fallback của distro) hay `/EFI/ubuntu` (prefix nhúng).
    /// Caller chỉ đặt `true` khi intent=`Sidecar` và host là Linux.
    pub sidecar_linux: bool,
}

/// Nội dung đã lắp: danh sách file ESP + `boot.img` (cho MBR gap).
pub struct NoiDung {
    /// File theo đường dẫn trong phân vùng ESP (`/EFI/BOOT/...`).
    pub files: Vec<(String, Vec<u8>)>,
    /// `boot.img` 440 byte (nhánh BIOS trên MBR); `None` nếu không có asset.
    pub boot_img_440: Option<Vec<u8>>,
}

/// Lắp nội dung hoàn chỉnh. Hàm **thuần** (asset qua `assets`, không mở đĩa).
pub fn lap(yc: &YeuCauNoiDung<'_>) -> Result<NoiDung, String> {
    let plan = bootplan::plan(&yc.target).map_err(|e| format!("bootplan: {e}"))?;
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut push = |p: String, d: Vec<u8>| files.push((p, d));

    // `CH-1308`: thư mục EFI đích trên ESP. Sidecar Linux phải vào thư mục
    // RIÊNG `/EFI/SEZOY` — ghi đè `/EFI/BOOT/BOOT<arch>.EFI` là phá boot
    // fallback của distro (owner chốt 2027-01-11). Nhánh nosb đã đo trên VM
    // Alpine: GRUB core nạp từ `/EFI/SEZOY/BOOTX64.EFI` tự tìm
    // `/EFI/SEZOY/grub.cfg`. SB bật thì shim nạp core với prefix nhúng
    // `/EFI/ubuntu` ⇒ thư mục riêng không tới được ⇒ từ chối thẳng thay vì
    // ghi đè file của distro.
    let efi_dir: &str = if yc.sidecar_linux {
        if plan.shim_for_grub == bootplan::ShimNeed::Required {
            return Err(
                "Secure Boot sidecar on a Linux ESP is not supported: the signed GRUB core \
                 looks for grub.cfg under its embedded /EFI/ubuntu prefix, so a private \
                 /EFI/SEZOY directory would never be reached — use the nosb target or WholeDevice"
                    .into(),
            );
        }
        "/EFI/SEZOY"
    } else {
        "/EFI/BOOT"
    };

    // --- 1. Asset bắt buộc theo phương án (shim/grub/ipxe) ---
    for kind in crate::assets::required_for(&plan, yc.target.arch) {
        if let Some(bytes) = (yc.assets.reader())(kind) {
            let dest = match kind {
                crate::assets::AssetKind::GrubShim => {
                    format!("{efi_dir}/{}", yc.target.arch.efi_boot_name())
                }
                crate::assets::AssetKind::GrubCore => match plan.grub {
                    bootplan::GrubFlavor::X86_64Efi => format!("{efi_dir}/grubx64.efi"),
                    bootplan::GrubFlavor::I386Efi => format!("{efi_dir}/grubia32.efi"),
                    bootplan::GrubFlavor::Arm64Efi => format!("{efi_dir}/grubaa64.efi"),
                    bootplan::GrubFlavor::I386Pc => continue,
                },
                crate::assets::AssetKind::IpxeShim | crate::assets::AssetKind::IpxeShimAa64 => {
                    format!("{efi_dir}/shim_ipxe.efi")
                }
                crate::assets::AssetKind::IpxeBinary | crate::assets::AssetKind::IpxeBinaryAa64 => {
                    format!("{efi_dir}/IPXE.EFI")
                }
                _ => continue,
            };
            // `OD-174`: khi Secure Boot TẮT, firmware nạp thẳng
            // `\EFI\BOOT\BOOT<ARCH>.EFI`. Nếu chỉ có `grubx64.efi` thì file
            // đó KHÔNG tồn tại → firmware không nạp được gì (boot entry đúng
            // sẽ rơi vào lỗi). Chép GRUB core thành `BOOT<ARCH>.EFI` khi
            // không có shim. (`media::assemble` đã làm đúng; đường thật này
            // thiếu — đo với entry trỏ `\EFI\BOOT\BOOTX64.EFI` trong VM.)
            let boot_name = kind == crate::assets::AssetKind::GrubCore
                && plan.shim_for_grub == bootplan::ShimNeed::NotNeeded
                && plan.grub != bootplan::GrubFlavor::I386Pc;
            let copy_to =
                boot_name.then(|| format!("{efi_dir}/{}", yc.target.arch.efi_boot_name()));
            push(dest, bytes.clone());
            if let Some(b) = copy_to {
                push(b, bytes);
            }
        }
    }

    // --- 2. grub.cfg HAI NHÁNH lúc chạy ---
    // Nhánh UEFI `chainloader` TRỰC TIẾP một file PE trên ESP hiện tại (KHÔNG
    // `loopback` — đó là lỗi ô 2 `OD-179`: `loopback` chỉ dùng cho ẢNH). File PE
    // phải là **shim** (ký) khi SB Bật, `IPXE.EFI` trần khi SB Tắt: cả hai nằm
    // cùng `/EFI/BOOT/`. `render_dual` chain đúng đường dẫn được đưa.
    let efi_file = if plan.shim_for_ipxe == bootplan::ShimNeed::Required {
        format!("{efi_dir}/shim_ipxe.efi")
    } else {
        format!("{efi_dir}/IPXE.EFI")
    };
    let cfg = match &yc.esp_img_path {
        Some(esp) => grubcfg::render_universal(&plan, esp, &yc.lkrn_path)?,
        None => grubcfg::render_dual(&plan, &efi_file, &yc.lkrn_path)?,
    };
    push("/boot/grub/grub.cfg".into(), cfg.into_bytes());

    // --- 3. Điểm vào $prefix của grubx64.efi (Canonical đặt /EFI/ubuntu) ---
    // LỖI THẬT (OD-179, boot VMware UEFI-nosb): khi KHÔNG có shim, firmware nạp
    // thẳng `EFI/BOOT/BOOT<ARCH>.EFI` = GRUB2 core Canonical, KHÔNG shim nào đặt
    // `prefix` — GRUB2 tự dùng prefix **nhúng sẵn** trong binary, đo được là
    // `/EFI/BOOT` (chuỗi `/EFI/BOOT` nằm trong `grubx64.efi`). Chỉ đặt cfg ở
    // `/EFI/ubuntu/grub.cfg` ⇒ GRUB tìm `/EFI/BOOT/grub.cfg` KHÔNG thấy ⇒ rơi
    // vào prompt `grub>`. Ghi thêm điểm vào ở `/EFI/BOOT/grub.cfg` cho nhánh
    // KHÔNG shim. Nhánh CÓ shim (`uefi-sb`) giữ nguyên `/EFI/ubuntu` (shim nạp
    // GRUB2 với `prefix=/EFI/ubuntu`, bootplan.rs:226).
    // `CH-1308`: sidecar Linux chỉ đặt cầu nối trong thư mục riêng — core
    // nosb tìm `grub.cfg` ở thư mục chứa chính nó (đo VM). Ghi thêm ở
    // `/EFI/ubuntu` hay `/EFI/BOOT` là đụng file của distro.
    if yc.sidecar_linux && plan.grub_prefix.is_some() {
        let entry = grubcfg::render_prefix_entry(grubcfg::LOOPBACK_CFG);
        push(format!("{efi_dir}/grub.cfg"), entry.into_bytes());
    } else if let Some(prefix) = plan.grub_prefix {
        let entry = grubcfg::render_prefix_entry(grubcfg::LOOPBACK_CFG);
        push(format!("{prefix}/grub.cfg"), entry.clone().into_bytes());
        // `OD-188`: điểm vào phải có ở **MỌI** nhánh UEFI, không chỉ nhánh
        // KHÔNG shim. Sự thật đo được (đọc chuỗi trong `grubx64.efi`):
        // prefix nhúng của binary Canonical là `/EFI/ubuntu` ở mọi bản. Khi
        // SB Bật, shim nạp GRUB2 **không truyền `$prefix`** — GRUB2 vẫn dùng
        // `/EFI/ubuntu`. Nhưng nếu một firmware/chain khác nạp thẳng
        // `EFI/BOOT/BOOTX64.EFI` (hoặc GRUB tự rơi về mặc định), GRUB tìm
        // `/EFI/BOOT/grub.cfg`; thiếu ⇒ prompt `grub>`. Trước `OD-188` chỉ
        // ghi `/EFI/BOOT/grub.cfg` khi `shim_for_grub == NotNeeded` ⇒ media
        // `x86_64-uefi-sb` KHÔNG có điểm vào này (đo: cây ESP chỉ có
        // `EFI/ubuntu/grub.cfg`). Ghi **cả hai** là vô hại và bịt lỗ.
        if prefix != "/EFI/BOOT" {
            push("/EFI/BOOT/grub.cfg".into(), entry.into_bytes());
        }
    }

    // --- 4. autoexec.ipxe ở GỐC ESP (iPXE dò file:/autoexec.ipxe) ---
    if let Some(auth) = &yc.auth {
        push(
            "/autoexec.ipxe".into(),
            ipxeauth::render_phase1(auth).into_bytes(),
        );
    }

    // --- 5. Cây module + .iso (giữ nguyên byte) ---
    for (p, d) in &yc.extra {
        push(p.clone(), d.clone());
    }
    for (p, d) in &yc.isos {
        push(p.clone(), d.clone());
    }

    // --- 6. boot.img cho MBR gap ---
    // `CH-1253`: nhánh BIOS của `grub.cfg` (`linux16 <lkrn>`) cần `ipxe.lkrn`
    // **trên media**. Trước đây `lap` bỏ sót: CLI tự thêm tay còn GUI thì
    // không ⇒ BIOS dừng ở `linux16` dù có core.img. Đặt ở đây để cả CLI lẫn
    // GUI cùng có (một đường duy nhất).
    if let Some(lkrn) = (yc.assets.reader())(crate::assets::AssetKind::IpxeLkrn) {
        push(yc.lkrn_path.clone(), lkrn);
    }
    // `boot.img` KHÔNG phải asset media (nó nằm trong gói công cụ GRUB). Tầng
    // ghi (legacy) lấy nó khi có `grub-mkimage`/`boot.img`. Ở tầng lắp nội dung
    // này để `None`; nếu người gọi đã có sẵn thì truyền qua tham số riêng.
    Ok(NoiDung {
        files,
        boot_img_440: None,
    })
}

/// Tiện ích: target mặc định cho media **đa năng** x86_64 (UEFI + shim; grub.cfg
/// tự rẽ nhánh Legacy/UEFI và SB Bật/Tắt lúc chạy).
pub fn target_da_nang(arch: TargetArch) -> Target {
    Target::new(arch, bootplan::Firmware::Uefi, SecureBoot::On)
}

/// Sinh `(core.img, boot.img_440)` cho nhánh **Legacy trên MBR** từ bộ GRUB2.
///
/// `toolkit_dir` là thư mục `grub-2.16-for-windows/` (có `grub-mkimage` + cây
/// module `i386-pc`). `prefix` là nơi GRUB2 core tìm `grub.cfg` lúc chạy —
/// cho MBR là `(hd0,1)/boot/grub` (phân vùng 1 = ESP @2048).
///
/// Trả `None` khi thiếu bộ công cụ (media vẫn dùng được, chỉ không có Legacy).
pub fn sinh_legacy_mbr(toolkit_dir: &std::path::Path) -> Option<(Vec<u8>, Vec<u8>)> {
    sinh_legacy(toolkit_dir, crate::table::TableKind::Mbr)
}

/// Như [`sinh_legacy_mbr`] nhưng `prefix` theo **bảng phân vùng**:
/// * MBR: ESP là phân vùng 1 ⇒ `(hd0,1)/boot/grub`;
/// * GPT: ESP là phân vùng 2 (sau BIOS Boot) ⇒ `(hd0,gpt2)/boot/grub`.
pub fn sinh_legacy(
    toolkit_dir: &std::path::Path,
    table: crate::table::TableKind,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let tk = crate::mkimage::Toolkit::new(toolkit_dir);
    let (prefix, core) = match table {
        // MBR: ESP là phân vùng 1 — prefix cố định đủ tin (đã đo PASS).
        crate::table::TableKind::Mbr => {
            let c = tk
                .generate(crate::bootplan::GrubFlavor::I386Pc, "(hd0,1)/boot/grub")
                .ok()?;
            ("(hd0,1)/boot/grub", c)
        }
        // GPT: prefix cố định KHÔNG đủ tin (GRUB đánh số GPT khác nhau tuỳ
        // firmware). Nhúng `search` vào core để tự dò phân vùng chứa grub.cfg.
        crate::table::TableKind::Gpt => {
            // Giống ảnh GPT đã ĐO PASS (examples/dual-sb-img): prefix `(hd0,2)`,
            // KHÔNG nhúng config `-c`. Config nhúng gây `find_file` lỗi trước khi
            // tới cfg thật (đo 2026-12-01). GRUB BIOS đánh số phân vùng trơn
            // theo thứ tự (BIOS Boot=1, ESP=2).
            let c = tk
                .generate(crate::bootplan::GrubFlavor::I386Pc, "(hd0,2)/boot/grub")
                .ok()?;
            ("(hd0,2)/boot/grub", c)
        }
    };
    let _ = prefix;
    let boot = tk.boot_img_440().ok()?;
    Some((core, boot))
}

/// Sinh `(core.img, boot.img_440)` cho đường **sidecar Legacy** (`OD-176`): cây
/// media được chép lên **volume đang chạy** (phân vùng active của Windows),
/// KHÔNG phải media USB mới.
///
/// Khác `sinh_legacy(Mbr)` ở một điểm sống còn: prefix **không được cứng**
/// `(hd0,1)`. Trên máy thật, phân vùng active không chắc là phân vùng 1 —
/// đo trong VM Win10 x32 (`diskpart list partition`): **P1 = System Reserved
/// 50 MB**, **P2 = C: 29 GB**. Prefix cứng `(hd0,1)` trỏ nhầm System Reserved
/// ⇒ GRUB không thấy `grub.cfg` và dừng ở prompt trơ (đã đo: màn hình chỉ in
/// `GRUB`). Vì vậy nhúng config `-c` để core **tự dò** phân vùng chứa
/// `\boot\grub\grub.cfg` rồi đặt `prefix` theo đó.
///
/// Module `ntfs` (đã có trong `BIOS_MODULES`) là bắt buộc để đọc được `C:`.
pub fn sinh_legacy_sidecar(toolkit_dir: &std::path::Path) -> Option<(Vec<u8>, Vec<u8>)> {
    let tk = crate::mkimage::Toolkit::new(toolkit_dir);
    // Config nhúng chạy NGAY trong core trước khi vào `normal`: dò phân vùng
    // (bất kể số thứ tự) chứa `grub.cfg` của Creator, đặt `prefix`, rồi giao
    // lại cho `normal`. `search` đã có trong danh sách module BIOS.
    let cfg = "search --no-floppy --set=root --file /boot/grub/grub.cfg\n\
               if [ -n \"$root\" ]; then set prefix=($root)/boot/grub; fi\n\
               normal\n";
    // prefix chỉ là giá trị mồi — `search` trong config sẽ ghi đè khi tìm thấy.
    let core = tk
        .generate_with_config(
            crate::bootplan::GrubFlavor::I386Pc,
            "(hd0,1)/boot/grub",
            Some(cfg),
        )
        .ok()?;
    let boot = tk.boot_img_440().ok()?;
    Some((core, boot))
}
/// Như [`lap`] nhưng trả [`crate::media::MediaLayout`] — để CLI (`build-media`)
/// dùng lại được `sanity_check`/`pack` mà không đổi nhiều chỗ.
pub fn lap_as_layout(yc: &YeuCauNoiDung<'_>) -> Result<crate::media::MediaLayout, String> {
    let plan = crate::bootplan::plan(&yc.target).map_err(|e| format!("bootplan: {e}"))?;
    let nd = lap(yc)?;
    let files = nd
        .files
        .into_iter()
        .map(|(p, d)| crate::mkmedia::MediaFile::new(p, d))
        .collect();
    Ok(crate::media::MediaLayout { files, plan })
}

/// `OD-189`: gom cây module GRUB2 có trong `assets` dir (nếu có) dưới dạng
/// `(đường dẫn trên media, nội dung)` để đưa vào [`YeuCauNoiDung::extra`].
///
/// Module phải nằm ở **thư mục con** đúng tên arch trong `assets`
/// (`assets/x86_64-efi/`, `assets/i386-pc/`…), giống `--grub-modules
/// x86_64-efi=<dir>` của CLI. Thư mục con **không tồn tại** ⇒ bỏ qua (media
/// vẫn chạy: `grubx64.efi` standalone đã nhúng module cần). KHÔNG đọc cả
/// `assets` dir — làm vậy sẽ nhân bản `shimx64.efi`/`ipxe.efi` vào
/// `/boot/grub/<arch>/` và tạo cây sai.
pub fn grub_modules_from_assets(assets: &crate::assetsdir::AssetDir) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    for sub in crate::assetsdir::GRUB_MODULE_DIRS {
        let dir = assets.dir().join(sub);
        if !dir.is_dir() {
            continue;
        }
        if let Ok(files) = crate::assetsdir::read_grub_modules(sub, &dir) {
            out.extend(files);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::AssetKind;
    use crate::assetsdir::AssetDir;

    /// `OD-174`: khi Secure Boot TẮT và không có shim, GRUB core **phải** được
    /// chép thành `\EFI\BOOT\BOOTX64.EFI` (tên firmware nạp), không chỉ ở
    /// `grubx64.efi`. Đây là lỗi đường thật đo với entry trỏ `\EFI\BOOT\BOOTX64.EFI`.
    #[test]
    fn sb_off_copies_grub_core_to_the_firmware_boot_name() {
        let dir = std::env::temp_dir().join(format!("mb174-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Tên file ghim cho GrubCore/IpxeBinary lấy từ bảng `assets`.
        let core = b"CORE".to_vec();
        let ipxe = b"IPXE".to_vec();
        std::fs::write(dir.join("grubx64.efi"), &core).unwrap();
        std::fs::write(dir.join("ipxe.efi"), &ipxe).unwrap();
        let assets = AssetDir::new(&dir);
        let target = crate::assetsdir::parse_target("x86_64-uefi-nosb").unwrap();
        let yc = YeuCauNoiDung {
            target,
            assets: &assets,
            isos: Vec::new(),
            extra: Vec::new(),
            auth: None,
            lkrn_path: "/boot/ipxe.lkrn".into(),
            esp_img_path: None,
            sidecar_linux: false,
        };
        let nd = lap(&yc).unwrap();
        let find = |p: &str| {
            nd.files
                .iter()
                .find(|(k, _)| k == p)
                .map(|(_, d)| d.clone())
        };
        assert_eq!(
            find("/EFI/BOOT/BOOTX64.EFI").as_deref(),
            Some(core.as_slice()),
            "thieu BOOTX64.EFI = GRUB core (firmware nap file nay)"
        );
        assert_eq!(
            find("/EFI/BOOT/grubx64.efi").as_deref(),
            Some(core.as_slice())
        );
        let _ = AssetKind::GrubCore;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `CH-1308`: sidecar Linux nosb đặt **mọi** file EFI vào `/EFI/SEZOY` —
    /// không đụng `/EFI/BOOT` (fallback của distro) hay `/EFI/ubuntu`
    /// (prefix nhúng của GRUB core Canonical).
    #[test]
    fn sidecar_linux_uses_private_efi_dir() {
        let dir = std::env::temp_dir().join(format!("mb1308-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let core = b"CORE".to_vec();
        let ipxe = b"IPXE".to_vec();
        std::fs::write(dir.join("grubx64.efi"), &core).unwrap();
        std::fs::write(dir.join("ipxe.efi"), &ipxe).unwrap();
        let assets = AssetDir::new(&dir);
        let target = crate::assetsdir::parse_target("x86_64-uefi-nosb").unwrap();
        let yc = YeuCauNoiDung {
            target,
            assets: &assets,
            isos: Vec::new(),
            extra: Vec::new(),
            auth: None,
            lkrn_path: "/boot/ipxe.lkrn".into(),
            esp_img_path: None,
            sidecar_linux: true,
        };
        let nd = lap(&yc).unwrap();
        let find = |p: &str| {
            nd.files
                .iter()
                .find(|(k, _)| k == p)
                .map(|(_, d)| d.clone())
        };
        assert_eq!(
            find("/EFI/SEZOY/BOOTX64.EFI").as_deref(),
            Some(core.as_slice()),
            "GRUB core phai nam o thu muc rieng de entry tro vao"
        );
        assert_eq!(find("/EFI/SEZOY/grubx64.efi").as_deref(), Some(core.as_slice()));
        assert_eq!(find("/EFI/SEZOY/IPXE.EFI").as_deref(), Some(ipxe.as_slice()));
        assert!(
            find("/EFI/SEZOY/grub.cfg").is_some(),
            "cau noi phai nam cung thu muc voi core (core tu tim theo thu muc chua no)"
        );
        for (p, _) in &nd.files {
            assert!(
                !p.starts_with("/EFI/BOOT"),
                "sidecar Linux khong duoc ghi vao fallback cua distro: {p}"
            );
            assert!(
                !p.starts_with("/EFI/ubuntu"),
                "sidecar Linux khong duoc ghi vao prefix nhung cua distro: {p}"
            );
        }
        let main_cfg = find("/boot/grub/grub.cfg").expect("thieu grub.cfg chinh");
        let main_cfg = String::from_utf8_lossy(&main_cfg);
        assert!(
            main_cfg.contains("/EFI/SEZOY/IPXE.EFI"),
            "grub.cfg chinh phai chainload IPXE trong thu muc rieng:\n{main_cfg}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `CH-1308`: sidecar Linux + Secure Boot bật bị **từ chối** — shim nạp
    /// core với prefix nhúng `/EFI/ubuntu` nên thư mục riêng không tới được;
    /// ghi đè `/EFI/BOOT` thay vào đó là phá boot của distro.
    #[test]
    fn sidecar_linux_secure_boot_is_refused() {
        let dir = std::env::temp_dir().join(format!("mb1308sb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("grubx64.efi"), b"CORE").unwrap();
        std::fs::write(dir.join("ipxe.efi"), b"IPXE").unwrap();
        let assets = AssetDir::new(&dir);
        let target = crate::assetsdir::parse_target("x86_64-uefi-sb").unwrap();
        let yc = YeuCauNoiDung {
            target,
            assets: &assets,
            isos: Vec::new(),
            extra: Vec::new(),
            auth: None,
            lkrn_path: "/boot/ipxe.lkrn".into(),
            esp_img_path: None,
            sidecar_linux: true,
        };
        let err = match lap(&yc) {
            Ok(_) => panic!("sidecar Linux + Secure Boot phai bi tu choi"),
            Err(e) => e,
        };
        assert!(
            err.contains("Secure Boot sidecar on a Linux ESP is not supported"),
            "phai tu choi ro rang, duoc: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `OD-176`: core.img cho **sidecar** phải tự dò phân vùng (nhúng config
    /// `-c`) vì phân vùng active không chắc là phân vùng 1 (đo trong VM Win10
    /// x32: C: là phân vùng 2). Không có bộ công cụ ⇒ trả `None`, KHÔNG panic.
    #[test]
    fn sidecar_legacy_without_toolkit_returns_none_not_panic() {
        let missing = std::path::Path::new("/khong/co/grubkit-od176");
        assert!(sinh_legacy_sidecar(missing).is_none());
    }

    /// `CH-1253`: `lap` phải đặt `/boot/ipxe.lkrn` lên media khi asset có mặt —
    /// nhánh BIOS của `grub.cfg` (`linux16 <lkrn>`) cần file này. Trước đây chỉ
    /// CLI tự thêm tay, GUI thì không ⇒ BIOS dừng ở `linux16`.
    #[test]
    fn lap_places_ipxe_lkrn_for_the_bios_branch() {
        let dir = std::env::temp_dir().join(format!("mb1253-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("grubx64.efi"), b"CORE").unwrap();
        std::fs::write(dir.join("ipxe.efi"), b"IPXE").unwrap();
        std::fs::write(dir.join("ipxe.lkrn"), b"LKRNDATA").unwrap();
        let assets = AssetDir::new(&dir);
        let target = crate::assetsdir::parse_target("x86_64-uefi-nosb").unwrap();
        let yc = YeuCauNoiDung {
            target,
            assets: &assets,
            isos: Vec::new(),
            extra: Vec::new(),
            auth: None,
            lkrn_path: "/boot/ipxe.lkrn".into(),
            esp_img_path: None,
            sidecar_linux: false,
        };
        let nd = lap(&yc).unwrap();
        let lkrn = nd.files.iter().find(|(k, _)| k == "/boot/ipxe.lkrn");
        assert_eq!(
            lkrn.map(|(_, d)| d.as_slice()),
            Some(b"LKRNDATA".as_slice()),
            "lap phai dat ipxe.lkrn cho nhanh BIOS"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Thiếu `ipxe.lkrn` (target UEFI) ⇒ `lap` không panic, chỉ không đặt file
    /// (media vẫn UEFI-boot được). Lỗi rõ ràng cho nhánh BIOS nằm ở CLI.
    #[test]
    fn lap_without_lkrn_asset_omits_it_not_panics() {
        let dir = std::env::temp_dir().join(format!("mb1253b-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("grubx64.efi"), b"CORE").unwrap();
        std::fs::write(dir.join("ipxe.efi"), b"IPXE").unwrap();
        let assets = AssetDir::new(&dir);
        let target = crate::assetsdir::parse_target("x86_64-uefi-nosb").unwrap();
        let yc = YeuCauNoiDung {
            target,
            assets: &assets,
            isos: Vec::new(),
            extra: Vec::new(),
            auth: None,
            lkrn_path: "/boot/ipxe.lkrn".into(),
            esp_img_path: None,
            sidecar_linux: false,
        };
        let nd = lap(&yc).unwrap();
        assert!(nd.files.iter().all(|(k, _)| k != "/boot/ipxe.lkrn"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `OD-189`: GUI (`serve`) phải tạo media **y hệt** CLI. Ba điều kiện tối
    /// thiểu để media boot được qua Internet:
    ///  1. **CÓ** `autoexec.ipxe` ở gốc ESP khi `auth = Some` (nếu thiếu ⇒ iPXE
    ///     `No more network devices`). Trước `OD-189` `start_cay` để `auth:None`.
    ///  2. **CÓ** `EFI/BOOT/grub.cfg` cho **cả** nhánh SB (nếu thiếu ⇒ `grub>`).
    ///  3. `autoexec.ipxe` trỏ base **tầng bootloader**, không phải base cha.
    #[test]
    fn od189_media_has_autoexec_and_prefix_entry_for_sb() {
        let dir = std::env::temp_dir().join(format!("od189-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Đủ asset cho nhánh SB (shim GRUB + core + shim iPXE + ipxe).
        for f in ["shimx64.efi", "grubx64.efi", "ipxe-shim.efi", "ipxe.efi"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let assets = AssetDir::new(&dir);
        let target = crate::assetsdir::parse_target("x86_64-uefi-sb").unwrap();
        let auth = Some(crate::ipxeauth::SaasAuth::new(
            crate::DEFAULT_AUTH_BASE.to_string(),
            "CHILDID123".to_string(),
        ));
        let yc = YeuCauNoiDung {
            target,
            assets: &assets,
            isos: vec![("/ipxe.iso".to_string(), b"ISO".to_vec())],
            extra: Vec::new(),
            auth,
            lkrn_path: "/boot/ipxe.lkrn".to_string(),
            esp_img_path: None,
            sidecar_linux: false,
        };
        let nd = lap(&yc).unwrap();
        let names: Vec<&str> = nd.files.iter().map(|(p, _)| p.as_str()).collect();
        assert!(
            names.contains(&"/autoexec.ipxe"),
            "missing autoexec.ipxe (iPXE will report 'No more network devices'): {names:?}"
        );
        assert!(
            names.contains(&"/EFI/BOOT/grub.cfg"),
            "missing /EFI/BOOT/grub.cfg entry point for the Secure Boot branch (GRUB will drop to 'grub>'): {names:?}"
        );
        // Base trong autoexec phai la base tang bootloader.
        let script = nd
            .files
            .iter()
            .find(|(p, _)| p == "/autoexec.ipxe")
            .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
            .unwrap();
        assert!(
            script.contains(crate::DEFAULT_AUTH_BASE),
            "autoexec phai tro base tang bootloader: {script}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `OD-189`: không có auth ⇒ **không** nhúng `autoexec.ipxe` (media lab/ghi
    /// đĩa nội bộ), và điều đó phải tường minh — hàm thuần, không đoán.
    #[test]
    fn od189_media_without_auth_has_no_autoexec() {
        let dir = std::env::temp_dir().join(format!("od189b-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["shimx64.efi", "grubx64.efi", "ipxe-shim.efi", "ipxe.efi"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let assets = AssetDir::new(&dir);
        let target = crate::assetsdir::parse_target("x86_64-uefi-sb").unwrap();
        let yc = YeuCauNoiDung {
            target,
            assets: &assets,
            isos: vec![("/ipxe.iso".to_string(), b"ISO".to_vec())],
            extra: Vec::new(),
            auth: None,
            lkrn_path: "/boot/ipxe.lkrn".to_string(),
            esp_img_path: None,
            sidecar_linux: false,
        };
        let nd = lap(&yc).unwrap();
        assert!(
            !nd.files.iter().any(|(p, _)| p == "/autoexec.ipxe"),
            "khong co auth => khong duoc co autoexec.ipxe"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
