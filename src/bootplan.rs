//! `bootplan.rs` — phân giải **đích** (arch × firmware × Secure Boot) thành
//! **phương án boot** cụ thể. Đây là thi hành mã nguồn của ma trận ở `OD-107`
//! PHẦN 3, kèm 5 quyết định owner `OD-108` (D1–D5).
//!
//! ## Vì sao tách riêng một module thuần tuý
//!
//! Quyết định "đích này boot bằng gì" là **logic nghiệp vụ**, không phải I/O.
//! Tách thành hàm thuần (`plan`) ⇒ kiểm được toàn bộ ma trận bằng test không
//! cần đĩa, không cần VM. Phần ghi đĩa (`mkmedia`) sẽ *tiêu thụ* `BootPlan`,
//! và đó là chỗ duy nhất cần quyền Admin/sudo (D4).
//!
//! ## Ràng buộc đã đo (không suy đoán)
//!
//! * **D1** — `i386 + UEFI + SB BẬT` = **ĐIỂM GÃY**: iPXE chỉ ký x86_64/aarch64
//!   (`OD-105`, esp.img bản `-sb` chỉ có 2 shim), nên **không có shim iPXE cho
//!   i386**. Owner tạm bỏ ⇒ `plan()` **trả `Err`**, không đoán bừa.
//! * **D2** — luôn ghi **cả** nhánh BIOS **và** UEFI lên cùng media (như Ventoy).
//! * **D3** — arm64 dùng GRUB2 **đã ký sẵn của distro**, không tự build.
//! * **D5** — luôn đi qua GRUB2; GRUB2 tự đọc SB state (`rhboot/grub2`
//!   `kern/efi/sb.c:226-257`) nên Creator **không** phải phát hiện hộ.
//!
//! ## Chuỗi boot khi SB BẬT (đã đo ở `OD-111`)
//!
//! `firmware → shim GRUB2 (MS ký) → GRUB2 (distro ký) → shim iPXE (MS ký) →
//!  IPXE.EFI (iPXE CA) → iPXE`. Cả hai shim đều qua được `db` mặc định vì cùng
//! được **Microsoft UEFI CA 2011** ký.

use crate::TargetArch;

/// Firmware của máy đích.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Firmware {
    /// Legacy BIOS / CSM.
    Bios,
    /// UEFI.
    Uefi,
}

/// Trạng thái Secure Boot của máy đích.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecureBoot {
    /// Không áp dụng — chỉ hợp lệ với [`Firmware::Bios`] (BIOS không có SB).
    NotApplicable,
    Off,
    On,
}

/// Đích mà Creator đang tạo media cho. **Không** nhất thiết là máy đang chạy
/// Creator (owner: người dùng có thể tạo USB cho máy khác) ⇒ phải khai báo
/// tường minh, không tự dò.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub arch: TargetArch,
    pub firmware: Firmware,
    pub secure_boot: SecureBoot,
}

impl Target {
    pub fn new(arch: TargetArch, firmware: Firmware, secure_boot: SecureBoot) -> Self {
        Target {
            arch,
            firmware,
            secure_boot,
        }
    }
}

/// Loại GRUB2 dùng làm cầu nối (D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrubFlavor {
    /// `i386-pc` — BIOS. GRUB2 của GNU, **không cần ký** (BIOS không kiểm chữ ký).
    I386Pc,
    /// `x86_64-efi`.
    X86_64Efi,
    /// `i386-efi` — chỉ dùng khi SB TẮT (đường còn lại của D1).
    I386Efi,
    /// `arm64-efi` — đóng gói sẵn từ distro (D3).
    Arm64Efi,
}

/// Nhánh iPXE. BIOS nạp `ipxe.lkrn` (qua `linux`/`initrd` của GRUB2); UEFI nạp
/// `IPXE.EFI` bằng `chainloader` (`OD-104`/`OD-105`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpxeFlavor {
    /// `ipxe.lkrn` + `autoexec.ipxe` — đường Linux của GRUB2 (BIOS).
    Lkrn,
    /// `IPXE.EFI` x86_64.
    Efi64,
    /// `IPXE.EFI` i386 (chỉ khi SB tắt).
    Efi32,
    /// `IPXE.EFI` aarch64.
    EfiAa64,
}

/// Một mắt xích shim có cần hay không.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShimNeed {
    /// SB tắt ⇒ GRUB2 bỏ qua shim hoàn toàn (`sb.c:226-231`). Không đóng gói.
    NotNeeded,
    /// SB bật ⇒ bắt buộc, shim do **Microsoft** ký (qua `db` mặc định).
    Required,
}

/// Phương án boot đầy đủ cho một [`Target`]. Đây là *hợp đồng* giữa tầng quyết
/// định (module này) và tầng ghi đĩa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootPlan {
    pub grub: GrubFlavor,
    /// Shim **dưới** GRUB2 (shim nạp GRUB2). `NotNeeded` khi SB tắt.
    pub shim_for_grub: ShimNeed,
    /// Thư mục module GRUB2 phải kèm (`x86_64-efi/`, ...). `None` cho `i386-pc`
    /// (GRUB2 BIOS nằm trong MBR/boot sector, không cần cây module rời).
    pub grub_module_dir: Option<&'static str>,
    /// `$prefix` **nhúng sẵn** trong binary GRUB2 đã ký — Creator phải đặt
    /// `grub.cfg` đúng chỗ này. Phát hiện ở `OD-111`: `grubx64.efi` của Canonical
    /// hardcode `/EFI/ubuntu`; đặt sai chỗ ⇒ GRUB rơi vào prompt `grub>` dù chuỗi
    /// đã qua Secure Boot.
    pub grub_prefix: Option<&'static str>,
    /// Shim **dưới** iPXE (shim nạp `IPXE.EFI`).
    pub shim_for_ipxe: ShimNeed,
    pub ipxe: IpxeFlavor,
    /// D2 — có ghi nhánh BIOS (MBR + GRUB2 i386-pc) không.
    pub write_bios_branch: bool,
    /// D2 — có ghi nhánh UEFI (FAT + `EFI/BOOT`) không.
    pub write_uefi_branch: bool,
}

/// Lý do một đích **không** tạo được media. Trả `Err` thay vì đoán bừa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    /// D1 — `i386 + UEFI + SB BẬT`: không có shim iPXE cho i386 (`OD-105`).
    /// Owner tạm bỏ; có cờ để bật lại khi có shim i386.
    I386UefiSecureBootUnsupported,
    /// BIOS không có Secure Boot ⇒ `NotApplicable` là giá trị duy nhất hợp lệ.
    SecureBootOnBios,
    /// aarch64 chỉ có UEFI (UEFI spec: arm64 không có đường legacy BIOS).
    Arm64HasNoBios,
}

impl core::fmt::Display for PlanError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PlanError::I386UefiSecureBootUnsupported => write!(
                f,
                "i386 with UEFI and Secure Boot enabled is not supported: iPXE is \
                 signed for x86_64/aarch64 only, so there is no iPXE shim for i386. \
                 Workaround: enroll the iPXE CA in MOK, or boot GRUB2 as the second \
                 stage when the shim allows it."
            ),
            PlanError::SecureBootOnBios => write!(
                f,
                "BIOS does not support Secure Boot: for a BIOS target leave Secure \
                 Boot as not applicable."
            ),
            PlanError::Arm64HasNoBios => write!(
                f,
                "aarch64 khong co duong legacy BIOS: firmware phai la UEFI."
            ),
        }
    }
}

impl core::fmt::Display for TargetArch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = match self {
            TargetArch::X86_64 => "x86_64",
            TargetArch::I386 => "i386",
            TargetArch::Aarch64 => "aarch64",
        };
        f.write_str(s)
    }
}

/// Bộ phân giải chính: `Target` → `BootPlan`, hoặc lý do từ chối.
///
/// Hàm **thuần** (không I/O, không đọc môi trường) ⇒ toàn bộ ma trận kiểm được
/// bằng test.
pub fn plan(t: &Target) -> Result<BootPlan, PlanError> {
    // --- Kiểm tổ hợp vô lý trước (báo lỗi rõ, không rơi vào nhánh sai) ---
    if t.firmware == Firmware::Bios && t.secure_boot != SecureBoot::NotApplicable {
        return Err(PlanError::SecureBootOnBios);
    }
    if t.arch == TargetArch::Aarch64 && t.firmware == Firmware::Bios {
        return Err(PlanError::Arm64HasNoBios);
    }
    // D1 — điểm gãy đã biết.
    if t.arch == TargetArch::I386 && t.firmware == Firmware::Uefi && t.secure_boot == SecureBoot::On
    {
        return Err(PlanError::I386UefiSecureBootUnsupported);
    }

    // D2 — media mang CẢ HAI nhánh (trừ aarch64: UEFI-only).
    let write_bios_branch = t.arch != TargetArch::Aarch64;
    let write_uefi_branch = true;

    let sb_on = t.secure_boot == SecureBoot::On;
    // D5 — SB bật ⇒ GRUB2 có shim ở dưới; shim iPXE bắt buộc cho stage iPXE.
    let shim_for_grub = if sb_on {
        ShimNeed::Required
    } else {
        ShimNeed::NotNeeded
    };
    let shim_for_ipxe = if sb_on {
        ShimNeed::Required
    } else {
        ShimNeed::NotNeeded
    };

    let p = match (t.arch, t.firmware) {
        // ---------- x86_64 ----------
        (TargetArch::X86_64, Firmware::Bios) => BootPlan {
            grub: GrubFlavor::I386Pc,
            shim_for_grub: ShimNeed::NotNeeded,
            grub_module_dir: None,
            grub_prefix: None,
            shim_for_ipxe: ShimNeed::NotNeeded,
            ipxe: IpxeFlavor::Lkrn,
            write_bios_branch,
            write_uefi_branch,
        },
        (TargetArch::X86_64, Firmware::Uefi) => BootPlan {
            grub: GrubFlavor::X86_64Efi,
            shim_for_grub,
            grub_module_dir: Some("x86_64-efi"),
            // Prefix nhúng sẵn của `grubx64.efi` Canonical (OD-111).
            grub_prefix: Some("/EFI/ubuntu"),
            shim_for_ipxe,
            ipxe: IpxeFlavor::Efi64,
            write_bios_branch,
            write_uefi_branch,
        },
        // ---------- i386 ----------
        (TargetArch::I386, Firmware::Bios) => BootPlan {
            grub: GrubFlavor::I386Pc,
            shim_for_grub: ShimNeed::NotNeeded,
            grub_module_dir: None,
            grub_prefix: None,
            shim_for_ipxe: ShimNeed::NotNeeded,
            ipxe: IpxeFlavor::Lkrn,
            write_bios_branch,
            write_uefi_branch,
        },
        // (i386, Uefi, On) đã bị chặn ở trên.
        (TargetArch::I386, Firmware::Uefi) => BootPlan {
            grub: GrubFlavor::I386Efi,
            shim_for_grub: ShimNeed::NotNeeded, // SB tắt (On đã Err)
            grub_module_dir: Some("i386-efi"),
            grub_prefix: Some("/EFI/ubuntu"),
            shim_for_ipxe: ShimNeed::NotNeeded,
            ipxe: IpxeFlavor::Efi32,
            write_bios_branch,
            write_uefi_branch,
        },
        // ---------- aarch64 (UEFI-only) ----------
        (TargetArch::Aarch64, Firmware::Uefi) => BootPlan {
            grub: GrubFlavor::Arm64Efi,
            shim_for_grub,
            grub_module_dir: Some("arm64-efi"),
            grub_prefix: Some("/EFI/ubuntu"),
            shim_for_ipxe,
            ipxe: IpxeFlavor::EfiAa64,
            write_bios_branch, // false
            write_uefi_branch,
        },
        // (aarch64, Bios) đã bị chặn ở trên; trả lại lỗi (không panic) để hàm
        // vẫn toàn vẹn nếu thứ tự guard đổi về sau.
        (TargetArch::Aarch64, Firmware::Bios) => return Err(PlanError::Arm64HasNoBios),
    };
    Ok(p)
}

/// Các mục **còn nợ** cho một phương án — in ra để người dùng biết cái gì chưa
/// kiểm. Đây là mã hoá của luật **L2** (`OD-107` PHẦN 0): ứng viên phải ghi rõ
/// là ứng viên.
pub fn open_debts(p: &BootPlan, t: &Target) -> Vec<&'static str> {
    let mut v = Vec::new();
    if t.arch == TargetArch::Aarch64 {
        v.push("arm64: not measured yet on a real VM or machine");
    }
    if p.grub == GrubFlavor::I386Efi {
        v.push("i386-efi: GRUB2 i386-efi not measured yet on an i386 machine with Secure Boot off");
    }
    if p.grub == GrubFlavor::I386Pc {
        v.push("BIOS: the ipxe.lkrn path is measured, the full media is not");
    }
    if p.shim_for_ipxe == ShimNeed::Required {
        v.push("Secure Boot on: the chain is measured under QEMU/OVMF, not re-measured under VMware");
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(arch: TargetArch, fw: Firmware, sb: SecureBoot) -> Target {
        Target::new(arch, fw, sb)
    }

    #[test]
    fn matrix_all_eight_rows_resolve() {
        use Firmware::*;
        use SecureBoot::*;
        use TargetArch::*;
        // 7 tổ hợp hợp lệ (i386+UEFI+ON là điểm gãy D1, kiểm riêng).
        let ok = [
            (X86_64, Bios, NotApplicable),
            (X86_64, Uefi, Off),
            (X86_64, Uefi, On),
            (I386, Bios, NotApplicable),
            (I386, Uefi, Off),
            (Aarch64, Uefi, Off),
            (Aarch64, Uefi, On),
        ];
        for (a, f, s) in ok {
            assert!(
                plan(&t(a, f, s)).is_ok(),
                "{a} {f:?} {s:?} phai co phuong an"
            );
        }
    }

    #[test]
    fn d1_i386_uefi_secureboot_is_rejected() {
        let e = plan(&t(TargetArch::I386, Firmware::Uefi, SecureBoot::On)).unwrap_err();
        assert_eq!(e, PlanError::I386UefiSecureBootUnsupported);
        // Thong bao phai neu duong quay lai (L3) va KHONG lo ma ke hoach /
        // ten kieu Rust ra cho nguoi dung cuoi.
        let msg = format!("{e}");
        assert!(msg.contains("Workaround"), "phai co duong lui: {msg}");
        assert!(
            !msg.contains("SecureBoot::"),
            "khong duoc lo ten kieu Rust: {msg}"
        );
    }

    #[test]
    fn bios_with_secure_boot_is_rejected() {
        assert_eq!(
            plan(&t(TargetArch::X86_64, Firmware::Bios, SecureBoot::On)).unwrap_err(),
            PlanError::SecureBootOnBios
        );
        assert_eq!(
            plan(&t(TargetArch::I386, Firmware::Bios, SecureBoot::Off)).unwrap_err(),
            PlanError::SecureBootOnBios
        );
    }

    #[test]
    fn aarch64_has_no_bios_path() {
        assert_eq!(
            plan(&t(
                TargetArch::Aarch64,
                Firmware::Bios,
                SecureBoot::NotApplicable
            ))
            .unwrap_err(),
            PlanError::Arm64HasNoBios
        );
    }

    #[test]
    fn d2_media_carries_both_branches_except_aarch64() {
        let x = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        assert!(
            x.write_bios_branch && x.write_uefi_branch,
            "D2: ca hai nhanh"
        );
        let i = plan(&t(
            TargetArch::I386,
            Firmware::Bios,
            SecureBoot::NotApplicable,
        ))
        .unwrap();
        assert!(
            i.write_bios_branch && i.write_uefi_branch,
            "D2: ca hai nhanh"
        );
        let a = plan(&t(TargetArch::Aarch64, Firmware::Uefi, SecureBoot::On)).unwrap();
        assert!(!a.write_bios_branch, "aarch64 khong co nhanh BIOS");
        assert!(a.write_uefi_branch);
    }

    #[test]
    fn secure_boot_on_requires_both_shims() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        assert_eq!(p.shim_for_grub, ShimNeed::Required);
        assert_eq!(p.shim_for_ipxe, ShimNeed::Required);
        // Va shim do Microsoft ky (mo ta o doc), nen khong can enroll MOK.
        let a = plan(&t(TargetArch::Aarch64, Firmware::Uefi, SecureBoot::On)).unwrap();
        assert_eq!(a.shim_for_grub, ShimNeed::Required);
        assert_eq!(a.shim_for_ipxe, ShimNeed::Required);
    }

    #[test]
    fn secure_boot_off_needs_no_shim() {
        // sb.c:226-231 — "Secure Boot is off. Ignore shim."
        for a in [TargetArch::X86_64, TargetArch::I386, TargetArch::Aarch64] {
            let p = plan(&t(a, Firmware::Uefi, SecureBoot::Off)).unwrap();
            assert_eq!(p.shim_for_grub, ShimNeed::NotNeeded, "{a}");
            assert_eq!(p.shim_for_ipxe, ShimNeed::NotNeeded, "{a}");
        }
    }

    #[test]
    fn bios_uses_lkrn_and_no_module_dir() {
        for a in [TargetArch::X86_64, TargetArch::I386] {
            let p = plan(&t(a, Firmware::Bios, SecureBoot::NotApplicable)).unwrap();
            assert_eq!(p.grub, GrubFlavor::I386Pc);
            assert_eq!(p.ipxe, IpxeFlavor::Lkrn, "BIOS dung ipxe.lkrn");
            assert_eq!(p.grub_module_dir, None, "i386-pc khong can cay module roi");
            assert_eq!(p.grub_prefix, None);
        }
    }

    #[test]
    fn efi_targets_declare_module_dir_and_prefix() {
        // OD-111: prefix nhung san cua Canonical la /EFI/ubuntu.
        let cases = [
            (TargetArch::X86_64, "x86_64-efi"),
            (TargetArch::I386, "i386-efi"),
            (TargetArch::Aarch64, "arm64-efi"),
        ];
        for (a, dir) in cases {
            let p = plan(&t(a, Firmware::Uefi, SecureBoot::Off)).unwrap();
            assert_eq!(p.grub_module_dir, Some(dir), "{a}");
            assert_eq!(p.grub_prefix, Some("/EFI/ubuntu"), "{a} phai biet prefix");
        }
    }

    #[test]
    fn ipxe_flavor_matches_arch() {
        assert_eq!(
            plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On))
                .unwrap()
                .ipxe,
            IpxeFlavor::Efi64
        );
        assert_eq!(
            plan(&t(TargetArch::I386, Firmware::Uefi, SecureBoot::Off))
                .unwrap()
                .ipxe,
            IpxeFlavor::Efi32
        );
        assert_eq!(
            plan(&t(TargetArch::Aarch64, Firmware::Uefi, SecureBoot::On))
                .unwrap()
                .ipxe,
            IpxeFlavor::EfiAa64
        );
    }

    #[test]
    fn open_debts_names_the_unverified_parts() {
        // L2: ung vien phai duoc ghi ro la ung vien — bang cau nguoi dung
        // doc duoc, khong bang ma ke hoach.
        let tg = t(TargetArch::Aarch64, Firmware::Uefi, SecureBoot::On);
        let p = plan(&tg).unwrap();
        let d = open_debts(&p, &tg);
        assert!(
            d.iter().any(|s| s.contains("not measured yet on a real")),
            "arm64 phai neu chua do that: {d:?}"
        );
        assert!(
            d.iter().any(|s| s.contains("VMware")),
            "Secure Boot on phai neu chua do VMware"
        );
        // Duong BIOS khong con no arm64.
        let tb = t(
            TargetArch::X86_64,
            Firmware::Bios,
            SecureBoot::NotApplicable,
        );
        let pb = plan(&tb).unwrap();
        assert!(!open_debts(&pb, &tb)
            .iter()
            .any(|s| s.contains("not measured yet on a real")));
    }
}
