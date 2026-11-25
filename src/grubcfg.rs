//! `grubcfg.rs` — sinh `grub.cfg` và script iPXE cho media boot.
//!
//! ## Vì sao tách riêng
//!
//! `grub.cfg` là **văn bản**, không phải I/O. Sinh nó là hàm thuần ⇒ kiểm được
//! toàn bộ bằng test, không cần đĩa, không cần VM. Đây là phần đã được đo thật ở
//! `OD-116`..`OD-121`, nay đưa vào mã nguồn.
//!
//! ## Ba biến rẽ nhánh — ĐÃ ĐO (không suy đoán)
//!
//! | Biến | Giá trị đo | Nguồn |
//! |---|---|---|
//! | `$grub_cpu` | `x86_64` / `i386` / `arm64` | `OD-117` (QEMU x86_64), `OD-118` (arm64) |
//! | `$grub_platform` | `efi` / `pc` | `OD-119` (BIOS: `pc`), `OD-118` (`efi`) |
//! | `$shim_lock` | `y` khi SB bật, RỖNG khi SB tắt | `OD-111`, `OD-119` |
//!
//! **CẢNH BÁO:** `$secureboot` **KHÔNG** dùng được — GRUB2 không export biến đó
//! (đo ở `OD-111`: rỗng ở cả 3 ca). Chỉ `$shim_lock` là đáng tin.
//!
//! ## Không tự dò `$prefix` bằng văn bản
//!
//! `$prefix` do **binary** GRUB2 quyết định (`OD-111`: Canonical nhúng
//! `/EFI/ubuntu`), nên `grub.cfg` phải nằm đúng chỗ binary tìm. Tài liệu này
//! **không** sinh `EFI/ubuntu/grub.cfg`; đó là việc của tầng lắp media, dùng
//! [`BootPlan::grub_prefix`](crate::bootplan::BootPlan).

use crate::bootplan::{BootPlan, GrubFlavor, IpxeFlavor, ShimNeed};

/// Trích xuất **tên file** từ đường dẫn kiểu POSIX, không cần `Path` (để hàm
/// thuần, không phụ thuộc hệ điều hành).
fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// Đường dẫn trong media (bắt đầu bằng `/`) tới `grub.cfg` con — file mà
/// `$prefix/grub.cfg` sẽ `source`.
pub const LOOPBACK_CFG: &str = "/boot/grub/grub.cfg";

/// Sinh `grub.cfg` cho một phương án boot.
///
/// `isos` là danh sách đường dẫn `.iso` **trên media** (ví dụ `/ipxe-x86_64-sb.iso`).
/// Hàm chọn `.iso` theo `$grub_cpu` khi có nhiều bản; nếu chỉ một `.iso` thì
/// dùng luôn (không phụ thuộc `grub_cpu`).
///
/// Trả `Err` khi phương án **không có** đường boot hợp lệ — thà báo lỗi còn hơn
/// sinh `grub.cfg` sẽ hỏng lúc chạy.
pub fn render(plan: &BootPlan, isos: &[&str]) -> Result<String, String> {
    if isos.is_empty() {
        return Err("khong co .iso nao de boot".into());
    }
    for iso in isos {
        if !iso.starts_with('/') {
            return Err(format!("duong dan .iso phai bat dau bang '/': {iso}"));
        }
    }

    let mut s = String::new();
    s.push_str("# grub.cfg — sinh boi sezoy-creator.\n");
    s.push_str("# KHONG sua tay: file nay duoc sinh lai moi lan tao media.\n");
    s.push_str("# Bien do duoc: $grub_cpu, $grub_platform, $shim_lock (OD-111/117/118/119).\n\n");

    // --- Nạp module cần thiết ---
    s.push_str(&render_insmods(plan));

    // --- Phân giải phân vùng chứa file ---
    s.push_str(
        "\n# Tim phan vung vua boot (khong gia dinh so hieu).\n\
         search --no-floppy --set=root --file ",
    );
    s.push_str(LOOPBACK_CFG);
    s.push('\n');

    // --- Rẽ nhánh ---
    s.push_str("\nif [ \"$shim_lock\" = \"y\" ]; then\n");
    s.push_str("    set sezoy_sb=on\n");
    s.push_str("else\n");
    s.push_str("    set sezoy_sb=off\n");
    s.push_str("fi\n");

    let iso = pick_iso(plan, isos);
    s.push_str(&render_chain(plan, iso));

    Ok(s)
}

/// Chọn `.iso`. Chỉ một `.iso` ⇒ dùng luôn. Nhiều `.iso` ⇒ **luôn rẽ nhánh theo
/// `$grub_cpu` lúc chạy**, vì media có thể được boot bởi arch khác với arch mà
/// Creator đang chạy (người dùng tạo USB cho máy khác — owner, `OD-107`).
fn pick_iso<'a>(plan: &BootPlan, isos: &[&'a str]) -> IsoChoice<'a> {
    let _ = plan;
    if isos.len() == 1 {
        IsoChoice::Single(isos[0])
    } else {
        IsoChoice::CpuDispatch(isos.to_vec())
    }
}

enum IsoChoice<'a> {
    /// Một `.iso` duy nhất (hoặc đã chọn sẵn theo arch).
    Single(&'a str),
    /// Nhiều `.iso`, chưa gán được arch ⇒ sinh nhánh `$grub_cpu` lúc chạy.
    CpuDispatch(Vec<&'a str>),
}

fn render_insmods(plan: &BootPlan) -> String {
    let mut v: Vec<&str> = vec!["echo", "test", "loopback", "iso9660", "fat"];
    match plan.ipxe {
        // BIOS nạp ipxe.lkrn bằng đường Linux của GRUB2.
        IpxeFlavor::Lkrn => v.extend(["linux", "linux16", "biosdisk"]),
        // UEFI chainload .efi.
        _ => v.push("chain"),
    }
    if plan.grub_module_dir.is_some() {
        v.push("part_gpt");
        v.push("part_msdos");
    }
    let mut s = String::new();
    for m in v {
        s.push_str("insmod ");
        s.push_str(m);
        s.push('\n');
    }
    s
}

fn render_chain(plan: &BootPlan, iso: IsoChoice<'_>) -> String {
    let mut s = String::new();
    match iso {
        IsoChoice::Single(p) => s.push_str(&render_one(plan, p)),
        IsoChoice::CpuDispatch(list) => {
            s.push_str("# Nhieu .iso: chon theo $grub_cpu.\n");
            let mut first = true;
            for p in &list {
                let arch = if p.contains("arm64") {
                    "arm64"
                } else if p.contains("i386") {
                    "i386"
                } else {
                    "x86_64"
                };
                s.push_str(&format!(
                    "{}if [ \"$grub_cpu\" = \"{arch}\" ]; then\n",
                    if first { "" } else { "elif " }
                ));
                for line in render_one(plan, p).lines() {
                    s.push_str("    ");
                    s.push_str(line);
                    s.push('\n');
                }
                first = false;
            }
            s.push_str("else\n");
            s.push_str("    echo \"SEZOY: khong co .iso cho $grub_cpu=$grub_cpu — dung arch nay chua ho tro\"\n");
            s.push_str("    sleep 10\n");
            s.push_str("fi\n");
        }
    }
    s
}

/// Sinh thân cho MỘT `.iso`.
///
/// Đường boot phụ thuộc nền **và** trạng thái SB (đã đo):
/// * BIOS: `loopback` rồi `linux16 /ipxe.lkrn` (không có shim — BIOS không có SB).
/// * UEFI + SB TẮT: `loopback` ISO, `loopback` `esp.img` bên trong, chain
///   `IPXE.EFI` **trực tiếp**.
/// * UEFI + SB BẬT: như trên nhưng chain **shim** (`BOOTX64.EFI`/`BOOTAA64.EFI`)
///   — chính shim này mới được `db` tin (`OD-111`).
fn render_one(plan: &BootPlan, iso: &str) -> String {
    let mut s = String::new();
    if plan.ipxe == IpxeFlavor::Lkrn {
        // --- BIOS ---
        s.push_str("loopback lb ");
        s.push_str(iso);
        s.push('\n');
        s.push_str("linux16 (lb)/ipxe.lkrn\n");
        s.push_str("boot\n");
        return s;
    }
    // --- UEFI: loopback HAI lop (ISO -> esp.img) ---
    s.push_str("loopback lb ");
    s.push_str(iso);
    s.push('\n');
    s.push_str("loopback lb2 (lb)/esp.img\n");
    let (shim, direct) = match plan.ipxe {
        IpxeFlavor::EfiAa64 => ("BOOTAA64.EFI", "IPXE.EFI"),
        IpxeFlavor::Efi32 => ("BOOTIA32.EFI", "IPXE.EFI"),
        _ => ("BOOTX64.EFI", "IPXE.EFI"),
    };
    if plan.shim_for_ipxe == ShimNeed::Required {
        s.push_str(&format!("chainloader (lb2)/EFI/BOOT/{shim}\n"));
    } else {
        s.push_str(&format!("chainloader (lb2)/EFI/BOOT/{direct}\n"));
    }
    s.push_str("boot\n");
    s
}

/// Sinh `grub.cfg` **cầu nối** đặt tại `$prefix` (`/EFI/ubuntu/grub.cfg` với
/// binary Canonical — `OD-111`). Nhiệm vụ: trỏ về [`LOOPBACK_CFG`] rồi `source`.
///
/// Cần thiết vì `$prefix` nhúng trong binary: nếu file ở đó không tồn tại, GRUB2
/// rơi vào prompt `grub>` **dù chuỗi đã qua Secure Boot** (`OD-111`).
pub fn render_prefix_entry(goto: &str) -> String {
    // Dung `search` thay vi dua vao `$root`: `$root` la phan vung firmware nap,
    // va no CO THE doi khi chainloader/loopback chay. Do that (OD-123): ban dau
    // dung `($root)` va In ra "khong nap duoc /boot/grub/grub.cfg" du file co.
    format!(
        "# {goto} — diem vao ma binary GRUB2 da ky tim ($prefix).\n\
         # Sinh boi sezoy-creator; xem OD-111. Luu y: `search` chu khong dung\n\
         # `$root` (OD-123: `$root` doi sau chainloader/loopback).\n\
         search --no-floppy --set=root --file {goto}\n\
         set prefix=($root)/boot/grub\n\
         source ($root){goto}\n\
         # Neu source that bai, bao ro thay vi im lang roi vao prompt.\n\
         echo \"SEZOY: khong nap duoc {goto} — kiem media\"\n"
    )
}

/// Script iPXE sinh sẵn để nhúng vào `.iso`/cấp qua DHCP.
///
/// Đây là mẫu đã **chạy thật** ở `OD-119` trên cả Legacy và UEFI. `server` là
/// gốc URL của SaaS/backend (ví dụ `https://sezoy.example`).
pub fn render_ipxe_script(server: &str, child_token: &str) -> String {
    format!(
        "#!ipxe\n\
         # Sinh boi sezoy-creator — chay tren CA Legacy va UEFI (OD-119).\n\
         echo SEZOY: platform=${{platform}} arch=${{buildarch}} mac=${{mac}}\n\
         dhcp || goto no_dhcp\n\
         echo SEZOY: ip=${{net0/ip}} gw=${{net0/gateway}}\n\
         chain {server}/boot/token/{child_token} || goto failed\n\
         :no_dhcp\n\
         echo SEZOY: khong lay duoc DHCP\n\
         sleep 5\n\
         exit\n\
         :failed\n\
         echo SEZOY: khong chain duoc toi {server}\n\
         sleep 10\n\
         exit\n"
    )
}

/// Tên file `.cfg` cho một flavour GRUB2 — dùng để ghi vào media.
pub fn cfg_name(flavor: GrubFlavor) -> &'static str {
    match flavor {
        GrubFlavor::I386Pc => "grub.cfg",
        _ => "grub.cfg",
    }
}

/// Nhắc lại `basename` cho tầng trên (giữ đối xứng API).
pub fn file_name_of(path: &str) -> &str {
    basename(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootplan::{plan, Firmware, SecureBoot, Target};
    use crate::TargetArch;

    fn t(a: TargetArch, f: Firmware, s: SecureBoot) -> Target {
        Target::new(a, f, s)
    }

    #[test]
    fn x86_64_uefi_sb_on_chains_shim() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        let cfg = render(&p, &["/ipxe-x86_64-sb.iso"]).unwrap();
        assert!(cfg.contains("loopback lb /ipxe-x86_64-sb.iso"));
        assert!(
            cfg.contains("loopback lb2 (lb)/esp.img"),
            "phai loopback 2 lop"
        );
        assert!(
            cfg.contains("chainloader (lb2)/EFI/BOOT/BOOTX64.EFI"),
            "SB ON phai chain shim, khong phai IPXE.EFI: {cfg}"
        );
        assert!(!cfg.contains("chainloader (lb2)/EFI/BOOT/IPXE.EFI"));
        assert!(cfg.contains("insmod chain"));
    }

    #[test]
    fn x86_64_uefi_sb_off_chains_ipxe_directly() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off)).unwrap();
        let cfg = render(&p, &["/ipxe-x86_64-sb.iso"]).unwrap();
        assert!(
            cfg.contains("chainloader (lb2)/EFI/BOOT/IPXE.EFI"),
            "SB OFF phai chain IPXE.EFI truc tiep: {cfg}"
        );
        assert!(!cfg.contains("BOOTX64.EFI"));
    }

    #[test]
    fn bios_uses_linux16_lkrn() {
        let p = plan(&t(
            TargetArch::X86_64,
            Firmware::Bios,
            SecureBoot::NotApplicable,
        ))
        .unwrap();
        let cfg = render(&p, &["/ipxe.iso"]).unwrap();
        assert!(cfg.contains("linux16 (lb)/ipxe.lkrn"), "{cfg}");
        assert!(cfg.contains("insmod linux16"));
        assert!(cfg.contains("insmod biosdisk"));
        assert!(!cfg.contains("chainloader"), "BIOS khong chain: {cfg}");
    }

    #[test]
    fn arm64_chains_aa64_shim() {
        let p = plan(&t(TargetArch::Aarch64, Firmware::Uefi, SecureBoot::On)).unwrap();
        let cfg = render(&p, &["/ipxe-arm64-sb.iso"]).unwrap();
        assert!(
            cfg.contains("chainloader (lb2)/EFI/BOOT/BOOTAA64.EFI"),
            "{cfg}"
        );
    }

    #[test]
    fn multiple_isos_dispatch_on_grub_cpu() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        // Hai .iso khac arch => phai re nhanh theo $grub_cpu.
        let cfg = render(&p, &["/ipxe-arm64-sb.iso", "/ipxe-x86_64-sb.iso"]).unwrap();
        assert!(
            cfg.contains("$grub_cpu"),
            "phai re nhanh theo grub_cpu: {cfg}"
        );
        assert!(cfg.contains("arm64"));
        assert!(cfg.contains("x86_64"));
        assert!(cfg.contains("khong co .iso cho"), "phai co nhanh bao loi");
    }

    #[test]
    fn single_iso_needs_no_cpu_dispatch() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        let cfg = render(&p, &["/only.iso"]).unwrap();
        // Kiem CAU TRUC re nhanh, khong chi chuoi con (comment dau file cung co
        // chu "$grub_cpu" => dung `contains("grub_cpu")` se khop sai).
        assert!(
            !cfg.contains("if [ \"$grub_cpu\""),
            "1 iso thi khong can re nhanh: {cfg}"
        );
        assert!(cfg.contains("loopback lb /only.iso"));
    }

    #[test]
    fn empty_iso_list_is_rejected() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        assert!(render(&p, &[]).is_err());
    }

    #[test]
    fn iso_path_must_be_absolute() {
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        assert!(render(&p, &["ipxe.iso"]).is_err(), "thieu '/' phai bao loi");
    }

    #[test]
    fn sb_branch_uses_shim_lock_not_secureboot() {
        // Ghim bat bien OD-111: $secureboot KHONG dung duoc, chi $shim_lock.
        let p = plan(&t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On)).unwrap();
        let cfg = render(&p, &["/a.iso"]).unwrap();
        assert!(cfg.contains("shim_lock"), "{cfg}");
        assert!(
            !cfg.contains("secureboot"),
            "KHONG duoc dung $secureboot: {cfg}"
        );
    }

    #[test]
    fn prefix_entry_sources_the_config() {
        let e = render_prefix_entry(LOOPBACK_CFG);
        assert!(e.contains("source ($root)/boot/grub/grub.cfg"), "{e}");
        assert!(e.contains("set prefix=($root)/boot/grub"), "{e}");
    }

    #[test]
    fn prefix_entry_searches_instead_of_trusting_root() {
        // OD-123: `$root` doi sau chainloader/loopback => phai `search`.
        let e = render_prefix_entry(LOOPBACK_CFG);
        assert!(
            e.contains("search --no-floppy --set=root --file /boot/grub/grub.cfg"),
            "phai search thay vi tin $root: {e}"
        );
    }

    #[test]
    fn ipxe_script_has_dhcp_and_chain() {
        let sc = render_ipxe_script("https://sezoy.example", "TOKEN123");
        assert!(sc.starts_with("#!ipxe"), "phai co shebang iPXE");
        assert!(sc.contains("dhcp ||"));
        assert!(sc.contains("chain https://sezoy.example/boot/token/TOKEN123"));
        assert!(sc.contains(":no_dhcp"), "phai co nhanh loi DHCP");
        assert!(sc.contains(":failed"), "phai co nhanh loi chain");
    }

    #[test]
    fn ipxe_script_reports_platform_and_arch() {
        // OD-119: hai nen bao ${platform}/${buildarch} khac nhau — script phai in.
        let sc = render_ipxe_script("https://x", "T");
        assert!(sc.contains("${platform}"));
        assert!(sc.contains("${buildarch}"));
        assert!(sc.contains("${mac}"));
    }
}
