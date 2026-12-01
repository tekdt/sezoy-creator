//! `executor.rs` — **tầng THỰC THI**: chạy các bước của một [`WriteScript`].
//!
//! ## Ranh giới an toàn: đây là nơi DUY NHẤT chạm thiết bị
//!
//! `device` quyết định, `writer` dựng lệnh, module này **chạy**. Nó là thứ duy
//! nhất trong Creator mở thiết bị để ghi, nên cũng là thứ duy nhất cần Admin.
//!
//! ## Hai cơ chế bảo vệ, cả hai đều BẮT BUỘC
//!
//! 1. **`dry_run`** — in ra đúng thứ sẽ chạy, không chạy gì. Mặc định của mọi
//!    giao diện nên là `true`; người dùng phải chủ động mới thành `false`.
//! 2. **Kiểm lại thiết bị trước MỖI bước phá huỷ.** Không chỉ một lần ở đầu:
//!    `diskpart clean` có thể mất vài giây, và trên Windows số đĩa **đánh số
//!    lại** khi ai đó cắm/rút thiết bị. Vì vậy mỗi bước nguy hiểm tự gọi lại
//!    [`writer::final_gate`] với trạng thái **đọc tại chỗ**.
//!
//! ## Vì sao tách `Runner` ra thành tham số
//!
//! Để test được **thứ tự và điều kiện** gọi lệnh mà không cần chạy `diskpart`
//! thật. Test đưa vào một runner giả ghi lại lệnh; nhờ vậy kiểm được "không
//! chạy gì khi `dry_run`" và "dừng ngay nếu định danh đổi" mà **không chạm
//! đĩa nào**.

use crate::device::Device;
use crate::writer::{self, WriteAction, WriteError, WriteScript};

/// Lý do dừng giữa chừng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecError {
    /// Cổng an toàn chặn (định danh đổi, đĩa hệ thống...).
    Gate(WriteError),
    /// Ghi phân vùng lỗi (đường thuần Rust, không gán ký tự ổ đĩa).
    WriteFailed { device: String, reason: String },
    /// Lệnh trả mã thoát khác 0.
    CommandFailed { command: String, status: String },
    /// Bước chưa được hỗ trợ ở tầng này.
    Unsupported(String),
}

impl core::fmt::Display for ExecError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ExecError::Gate(e) => write!(f, "cong an toan chan: {e}"),
            ExecError::WriteFailed { device, reason } => {
                write!(f, "ghi {device} that bai: {reason}")
            }
            ExecError::CommandFailed { command, status } => {
                write!(f, "lenh that bai ({status}): {command}")
            }
            ExecError::Unsupported(m) => write!(f, "chua ho tro: {m}"),
        }
    }
}

/// Nhật ký chạy — dùng để hiển thị và để test đối chiếu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Các bước đã chạy (hoặc sẽ chạy, nếu `dry_run`).
    pub steps: Vec<String>,
    /// True khi không chạy thật.
    pub dry_run: bool,
}

/// Chạy một `WriteScript`.
///
/// Ba tham số hàm được truyền vào để tách **quyết định** khỏi **thực thi**:
/// test đưa bản giả và kiểm được thứ tự/điều kiện gọi lệnh mà **không chạm
/// đĩa nào**.
///
/// * `probe` — đọc lại thiết bị tại chỗ. `None` ⇒ **dừng ngay** (không đọc
///   được trạng thái thì không được phép ghi).
/// * `run` — chạy một lệnh ngoài; `Err` kèm mô tả khi mã thoát khác 0.
/// * `ghi` — **ghi bảng phân vùng + nội dung qua offset byte** (thuần Rust,
///   không gán ký tự ổ đĩa). Nhận `(đường dẫn thiết bị, số byte phân vùng)`.
///   Nội dung cụ thể do tầng trên đóng lại trong closure — tầng này không cần
///   biết media gồm file gì.
/// * `dry_run` — `true` ⇒ chỉ ghi nhật ký, không chạy gì.
pub fn execute(
    script: &WriteScript,
    probe: &dyn Fn() -> Option<Device>,
    run: &dyn Fn(&[String]) -> Result<(), String>,
    write: &dyn Fn(&str, u64) -> Result<(), String>,
    dry_run: bool,
) -> Result<Report, ExecError> {
    let mut rep = Report {
        steps: Vec::new(),
        dry_run,
    };

    // --- 0. Cổng đầu: xác minh trước khi làm bất cứ gì ------------------
    let before = probe().ok_or(ExecError::Unsupported(
        "khong doc duoc trang thai thiet bi — dung, khong ghi".to_string(),
    ))?;
    writer::final_gate(script, &before).map_err(ExecError::Gate)?;
    rep.steps.push(format!(
        "gate: {} ({}) OK",
        script.device_path, script.device_id
    ));

    // --- 1. Bước `pre` (tạo phân vùng + ghi nội dung) -------------------
    for a in &script.pre {
        // Kiểm LẠI ngay trước bước phá huỷ: ghi bảng phân vùng xoá dấu hiệu
        // phân vùng cũ, nên trạng thái đọc lúc đầu không đủ để tin.
        let now = probe().ok_or(ExecError::Unsupported(
            "mat trang thai thiet bi truoc buoc pha huy — dung".to_string(),
        ))?;
        writer::final_gate(script, &now).map_err(ExecError::Gate)?;
        exec_action(a, script, run, write, dry_run, &mut rep)?;
    }

    // --- 2. Bước `post` (boot entry) -----------------------------------
    for a in &script.post {
        exec_action(a, script, run, write, dry_run, &mut rep)?;
    }

    Ok(rep)
}

/// Chạy MỘT bước.
///
/// `write_partition` là hàm **thuần Rust** ghi bảng phân vùng + nội dung qua
/// offset byte (không gán ký tự ổ đĩa). Đưa vào dạng tham số để tầng này
/// **không** phụ thuộc trực tiếp `gptman`/`fatfs` ⇒ test được bằng hàm giả mà
/// không chạm đĩa nào.
fn exec_action(
    a: &WriteAction,
    script: &WriteScript,
    run: &dyn Fn(&[String]) -> Result<(), String>,
    write: &dyn Fn(&str, u64) -> Result<(), String>,
    dry_run: bool,
    rep: &mut Report,
) -> Result<(), ExecError> {
    match a {
        WriteAction::TaoPhanVungRoiGhi { partition_bytes } => {
            rep.steps.push(format!(
                "tao GPT + phan vung {} byte + ghi noi dung QUA OFFSET (khong ky tu o dia)",
                partition_bytes
            ));
            if dry_run {
                return Ok(());
            }
            write(&script.device_path, *partition_bytes).map_err(|reason| ExecError::WriteFailed {
                device: script.device_path.clone(),
                reason,
            })
        }
        WriteAction::GhiKe { mount } => {
            // `Sidecar` — chep cay file media vao volume DA GAN. Khong tao bang
            // phan vung, khong ghi sector 0 (`OD-171`).
            rep.steps
                .push(format!("ghi ke vao volume {mount} (khong format)"));
            if dry_run {
                return Ok(());
            }
            // `write` cua ngu canh kieu `TaoPhanVungRoiGhi` nhan (device, bytes).
            // Voi ghi ke, doi tuong la DIEM GAN chu khong phai thiet bi; truyen
            // `mount` + 0 byte de tang goi phan biet.
            write(mount, 0).map_err(|reason| ExecError::WriteFailed {
                device: mount.clone(),
                reason,
            })
        }
        WriteAction::BootEntry { disk_number, .. } => {
            // Kenh ghi boot entry PHU THUOC NEN. Tren USB thi KHONG can entry
            // (firmware tu do `\EFI\BOOT\BOOTX64.EFI` — do o OD-148); chi ghi
            // ke len o he thong moi bat buoc.
            #[cfg(target_os = "linux")]
            {
                rep.steps.push(format!(
                    "boot entry UEFI bang efibootmgr tren disk {disk_number}"
                ));
                if dry_run {
                    return Ok(());
                }
                let cmd = vec![
                    "efibootmgr".to_string(),
                    "-c".to_string(),
                    "-d".to_string(),
                    script.device_path.clone(),
                    "-p".to_string(),
                    "1".to_string(),
                    "-L".to_string(),
                    "SEZOY".to_string(),
                    "-l".to_string(),
                    BOOT_ENTRY_EFI_PATH.to_string(),
                ];
                return run(&cmd).map_err(|s| ExecError::CommandFailed {
                    command: cmd.join(" "),
                    status: s,
                });
            }
            #[cfg(not(target_os = "linux"))]
            {
                // Windows: `bcdedit` sửa **BCD store**, nên bị giới hạn chặt
                // (`OD-173`). Ba lớp chốt, thiếu một lớp là từ chối:
                //
                //  1. Người vận hành phải bật `SEZOY_ALLOW_BOOT_ENTRY=1`.
                //  2. `{bootmgr}` của máy hiện tại phải KHÔNG tồn tại — tức là
                //     đang chạy WinPE, không phải Windows cài đặt. Trên Windows
                //     cài đặt, mọi lệnh sẽ đụng boot của chính máy ⇒ từ chối.
                //  3. Luôn dùng `/store <BCD>` trỏ vào store của media đã ghi;
                //     KHÔNG BAO GIỜ gọi `bcdedit` không có `/store`.
                let _ = disk_number;
                rep.steps.push(format!(
                    "boot entry UEFI bang bcdedit /store {BOOT_ENTRY_EFI_PATH} ({})",
                    script.device_path
                ));
                if dry_run {
                    return Ok(());
                }
                if std::env::var("SEZOY_ALLOW_BOOT_ENTRY").as_deref() != Ok("1") {
                    return Err(ExecError::Unsupported(
                        "boot entry Windows CAN co SEZOY_ALLOW_BOOT_ENTRY=1 (chi dung trong may ao/lab, OD-173)".to_string(),
                    ));
                }
                let (co_bootmgr, _out) = run_capture(&[
                    "bcdedit".to_string(),
                    "/enum".to_string(),
                    "{bootmgr}".to_string(),
                ])
                .map_err(|s| ExecError::CommandFailed {
                    command: "bcdedit /enum {bootmgr}".to_string(),
                    status: s,
                })?;
                if co_bootmgr {
                    return Err(ExecError::Unsupported(
                        "DANG CHAY TREN WINDOWS CAI DAT ({bootmgr} ton tai) — TU CHOI sua boot cua may nay (OD-172/OD-173)".to_string(),
                    ));
                }
                let Some(mount) = boot_entry_mount(&script.device_path) else {
                    return Err(ExecError::Unsupported(
                        "khong suy duoc diem gan cua media — khong ghi mu".to_string(),
                    ));
                };
                // CACH CUA SAN PHAM (`WinPE/Modules/_WORKFLOW.au3:687-707`):
                // `bcdboot` ghi vao NVRAM THAT cua firmware — do la ly do con
                // phai co `SEZOY_ALLOW_BOOT_ENTRY` (kiem o tren).
                // `bcdboot <ESP> /f UEFI` tao bootloader + entry firmware, roi
                // `{fwbootmgr} displayorder {bootmgr} /addfirst` dua len dau.
                //
                // KHONG dat `{bootmgr} path` — do la ghi de Windows Boot
                // Manager cua MAY, dung cai ma OD-172 cam (`OD-173` sua lai).
                let bcdboot = vec![
                    "cmd".to_string(),
                    "/c".to_string(),
                    "bcdboot".to_string(),
                    format!("{mount}Windows"),
                    "/s".to_string(),
                    mount.clone(),
                    "/f".to_string(),
                    "UEFI".to_string(),
                ];
                run(&bcdboot).map_err(|s| ExecError::CommandFailed {
                    command: bcdboot.join(" "),
                    status: s,
                })?;
                let order = vec![
                    "cmd".to_string(),
                    "/c".to_string(),
                    "bcdedit".to_string(),
                    "/set".to_string(),
                    "{fwbootmgr}".to_string(),
                    "displayorder".to_string(),
                    "{bootmgr}".to_string(),
                    "/addfirst".to_string(),
                ];
                run(&order).map_err(|s| ExecError::CommandFailed {
                    command: order.join(" "),
                    status: s,
                })
            }
        }
    }
}

/// Đường dẫn EFI ghi vào biến boot của firmware.
///
/// ⚠️ **Luôn dùng `\` (dấu gạch ngược), bất kể nền.** Đây là đường dẫn
/// **UEFI device path**, không phải đường dẫn hệ điều hành: `efibootmgr -l`
/// nhận nó rồi biến thành `File()` node.
///
/// Đo thật trên UEFI shell (`FS0:\`, `OD-149`): `fs0:\EFI\PROBE\PROBE.BIN`,
/// `fs0:/EFI/PROBE/PROBE.BIN` **và** `\EFI\PROBE\PROBE.BIN` đều cho **cùng một
/// DevPath** `\EFI\PROBE\PROBE.BIN`. Chỉ dạng **bắt đầu bằng `/` không có tiền
/// tố ổ** mới hỏng (`/EFI/PROBE/PROBE.BIN` → `bcfg: Unknown flag`) — vì `/`
/// đứng đầu bị shell hiểu là **cờ dòng lệnh**.
///
/// ⇒ Trên Linux **không** gặp vấn đề tương tự: `efibootmgr` không đi qua shell
/// nào, nó parse chuỗi này bằng `libefivar` và **tự dựng** `File()` node với
/// UTF-16 `\` (nguồn: `efibootmgr.c` gọi `efidp_*` từ `libefivar`;
/// `efidp_format_device_path` in ra `\` — đọc ở `libefivar/src/dp.c`).
///
/// Điểm cần nhớ khi viết code đa nền tảng: **đây là hằng số, không phải đường
/// dẫn file**. Không dùng `PathBuf::join` (trên Windows sẽ ra `\`, trên Linux ra
/// `/`) — nối chuỗi thủ công với `\` và ghim bằng test.
pub const BOOT_ENTRY_EFI_PATH: &str = r"\EFI\BOOT\BOOTX64.EFI";

/// Điểm gắn (kèm dấu phân cách cuối) của **ESP trên media đã ghi** — đích của
/// `bcdboot /s` (`OD-173`).
///
/// `C:\` → `C:\` , `/boot/efi` → `/boot/efi/`
///
/// Trả `None` cho đường dẫn thiết bị thô (`\\.\PhysicalDriveN`, `/dev/sdX`) —
/// thiết bị thô không có điểm gắn. Caller phải **từ chối**, không đoán bừa.
#[cfg(not(target_os = "linux"))]
pub fn boot_entry_mount(device_path: &str) -> Option<String> {
    // Thiet bi phai tro toi MOT volume da gan (Sidecar). Khong nhan dia tho.
    let mount = device_path.trim();
    if mount.is_empty() || mount.starts_with(r"\\") || mount.starts_with("/dev/") {
        return None;
    }
    let sep = std::path::MAIN_SEPARATOR;
    let base = mount.trim_end_matches(|c| c == '\\' || c == '/');
    if base.is_empty() {
        return None;
    }
    Some(format!("{base}{sep}"))
}

/// Chạy một lệnh Windows và **đọc stdout**, trả `(thanh_cong, stdout)`.
///
/// Dùng cho phép **dò trạng thái** trước khi ghi (ví dụ `bcdedit /enum
/// {bootmgr}` để biết đang ở Windows cài đặt hay WinPE). Không dùng cho lệnh
/// ghi — lệnh ghi đi qua `run` của nền tảng để tầng trên kiểm soát được.
#[cfg(not(target_os = "linux"))]
fn run_capture(cmd: &[String]) -> Result<(bool, String), String> {
    let (prog, args) = cmd.split_first().ok_or("lenh rong")?;
    let out = std::process::Command::new(prog)
        .args(args)
        .output()
        .map_err(|e| format!("chay {prog}: {e}"))?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{plan_write, Intent, Request, Volume};
    use std::cell::RefCell;

    fn usb() -> Device {
        Device {
            id: "USB-AAAA".into(),
            path: r"\\.\PhysicalDrive2".into(),
            size_bytes: 32 * 1024 * 1024 * 1024,
            removable: true,
            system_disk: false,
            volumes: vec![Volume {
                mount: "E:\\".into(),
                size_bytes: 30 * 1024 * 1024 * 1024,
            }],
        }
    }

    fn sysdisk() -> Device {
        Device {
            id: "SYS-0001".into(),
            path: r"\\.\PhysicalDrive0".into(),
            size_bytes: 512 * 1024 * 1024 * 1024,
            removable: false,
            system_disk: true,
            volumes: vec![Volume {
                mount: "C:\\".into(),
                size_bytes: 400 * 1024 * 1024 * 1024,
            }],
        }
    }

    fn files() -> Vec<(String, u64)> {
        vec![("ipxe-x86_64-sb.iso".to_string(), 4 * 1024 * 1024)]
    }

    fn script_whole_dev(d: Device) -> WriteScript {
        let p = plan_write(&Request {
            device: d.clone(),
            intent: Intent::WholeDevice,
            allow_system_disk_sidecar: false,
            is_admin: true,
            confirmations: crate::device::MIN_CONFIRMATIONS_WHOLE_DEVICE,
            payload_bytes: 4 * 1024 * 1024,
        })
        .expect("phai cho qua");
        crate::writer::build_script(&p, &d, &files()).expect("phai dung duoc")
    }

    /// Runner giả ghi lại lệnh ngoài; ham ghi giả ghi lại (thiết bị, byte).
    #[derive(Default)]
    struct Spy {
        cmds: RefCell<Vec<String>>,
        write: RefCell<Vec<String>>,
    }

    fn run_spy(spy: &Spy) -> impl Fn(&[String]) -> Result<(), String> + '_ {
        move |c: &[String]| {
            spy.cmds.borrow_mut().push(c.join(" "));
            Ok(())
        }
    }

    fn write_spy(spy: &Spy) -> impl Fn(&str, u64) -> Result<(), String> + '_ {
        move |dev: &str, bytes: u64| {
            spy.write.borrow_mut().push(format!("{dev} :: {bytes}"));
            Ok(())
        }
    }

    // ---------------- dry run ----------------

    /// Mặc định phải KHÔNG ghi gì. Đây là bất biến quan trọng nhất của giao diện.
    #[test]
    fn dry_run_runs_nothing() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let probe = || Some(usb());
        let r = execute(&s, &probe, &run_spy(&spy), &write_spy(&spy), true).expect("phai xong");
        assert!(r.dry_run);
        assert!(spy.cmds.borrow().is_empty(), "dry run KHONG duoc chay lenh");
        assert!(spy.write.borrow().is_empty(), "dry run KHONG duoc chep");
        assert!(!r.steps.is_empty(), "nhung phai mo ta du dinh lam gi");
    }

    // ---------------- cổng an toàn ----------------

    /// Nếu lúc chạy thiết bị đã thành ĐĨA HỆ THỐNG (cùng định danh), phải dừng
    /// trước khi chạy `diskpart clean`.
    #[test]
    fn system_disk_at_start_blocks_everything() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        // Định danh khớp nhưng thiết bị giờ là đĩa hệ thống.
        let mut now = sysdisk();
        now.id = s.device_id.clone();
        let probe = move || Some(now.clone());
        let e = execute(&s, &probe, &run_spy(&spy), &write_spy(&spy), false).unwrap_err();
        assert!(matches!(e, ExecError::Gate(_)), "{e:?}");
        assert!(
            spy.cmds.borrow().is_empty(),
            "khong duoc chay lenh nao: {:?}",
            spy.cmds.borrow()
        );
    }

    #[test]
    fn changed_identity_blocks_everything() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let mut now = usb();
        now.id = "USB-DIFFERENT".into();
        let probe = move || Some(now.clone());
        let e = execute(&s, &probe, &run_spy(&spy), &write_spy(&spy), false).unwrap_err();
        assert!(matches!(e, ExecError::Gate(_)), "{e:?}");
        assert!(spy.cmds.borrow().is_empty());
    }

    /// Không đọc được trạng thái thiết bị ⇒ **dừng**, không đoán.
    #[test]
    fn unreadable_device_state_blocks_everything() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let probe = || None;
        let e = execute(&s, &probe, &run_spy(&spy), &write_spy(&spy), false).unwrap_err();
        assert!(matches!(e, ExecError::Unsupported(_)), "{e:?}");
        assert!(spy.cmds.borrow().is_empty());
    }

    /// Cổng được kiểm **lại ngay trước bước phá huỷ**: lần dò đầu trả USB, lần
    /// thứ hai trả đĩa hệ thống ⇒ phải dừng trước khi chạy `diskpart`.
    #[test]
    fn gate_is_rechecked_before_the_destructive_step() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let calls = RefCell::new(0);
        let mut fake = sysdisk();
        fake.id = s.device_id.clone();
        let probe = || {
            let mut n = calls.borrow_mut();
            *n += 1;
            // Lan 1: USB (qua cong dau). Lan 2: dia he thong.
            Some(if *n <= 1 { usb() } else { fake.clone() })
        };
        let e = execute(&s, &probe, &run_spy(&spy), &write_spy(&spy), false).unwrap_err();
        assert!(matches!(e, ExecError::Gate(_)), "{e:?}");
        assert!(
            spy.cmds.borrow().is_empty(),
            "phai dung TRUOC diskpart: {:?}",
            spy.cmds.borrow()
        );
    }

    // ---------------- chạy thật (hàm ghi giả) ----------------

    /// Đường lành: một bước ghi (thuần Rust) và **không** lệnh ngoài nào.
    #[test]
    fn happy_path_writes_in_process_with_no_external_command() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let probe = || Some(usb());
        let r = execute(&s, &probe, &run_spy(&spy), &write_spy(&spy), false).expect("phai xong");
        assert!(!r.dry_run);
        assert_eq!(spy.write.borrow().len(), 1, "phai ghi dung 1 lan");
        assert!(
            spy.cmds.borrow().is_empty(),
            "duong moi KHONG goi lenh ngoai: {:?}",
            spy.cmds.borrow()
        );
    }

    #[test]
    fn failing_write_stops_with_error() {
        let s = script_whole_dev(usb());
        let probe = || Some(usb());
        let noop = |_c: &[String]| Ok(());
        let fail = |_d: &str, _b: u64| Err("o dia loi".to_string());
        let e = execute(&s, &probe, &noop, &fail, false).unwrap_err();
        assert!(matches!(e, ExecError::WriteFailed { .. }), "{e:?}");
    }

    /// Ghi lỗi ⇒ **không** chạy bước `post` (boot entry trỏ vào file không có).
    #[test]
    fn failed_write_does_not_run_boot_entry() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let probe = || Some(usb());
        let fail = |_d: &str, _b: u64| Err("o dia loi".to_string());
        let _ = execute(&s, &probe, &run_spy(&spy), &fail, false);
        assert!(
            spy.cmds.borrow().is_empty(),
            "khong duoc chay boot entry khi ghi loi: {:?}",
            spy.cmds.borrow()
        );
    }

    // ---------------- Đường dẫn EFI cho boot entry ----------------

    /// **Bất biến đa nền tảng** (owner hỏi 2026-11-27): đường dẫn EFI ghi vào
    /// biến boot của firmware **luôn** dùng `\`, trên **mọi** nền.
    ///
    /// Đây là UEFI device path, không phải đường dẫn hệ điều hành. Ghim để ai
    /// đó không "sửa" nó thành `std::path::MAIN_SEPARATOR` (trên Linux sẽ ra
    /// `/`) — làm vậy thì firmware không tìm thấy file.
    #[test]
    /// `OD-173`: đường BCD store phải suy từ điểm gắn và KHÔNG bao giờ nhận
    /// đường dẫn thiết bị thô (thiết bị thô không có store để sửa).
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn boot_entry_mount_is_derived_from_a_mount_only() {
        // `bcdboot /s` can DIEM GAN co dau phan cach cuoi.
        assert_eq!(boot_entry_mount("C:\\").as_deref(), Some("C:\\"));
        assert_eq!(boot_entry_mount("E:").as_deref(), Some("E:\\"));
        assert!(
            boot_entry_mount(r"\\.\PhysicalDrive0").is_none(),
            "thiet bi tho khong co diem gan"
        );
        assert!(boot_entry_mount("/dev/sda1").is_none());
        assert!(boot_entry_mount("").is_none());
    }

    /// `OD-173`: mặc định PHẢI từ chối — không có biến môi trường thì không ghi.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn boot_entry_is_refused_without_the_explicit_env() {
        std::env::remove_var("SEZOY_ALLOW_BOOT_ENTRY");
        let spy = Spy::default();
        let mut d = sysdisk();
        d.system_disk = false; // gia lap: media tren mot volume
        d.path = "E:\\".into();
        let p = plan_write(&Request {
            device: d.clone(),
            intent: Intent::Sidecar,
            allow_system_disk_sidecar: true,
            is_admin: true,
            confirmations: 0,
            payload_bytes: 4 * 1024 * 1024,
        })
        .expect("phai cho qua");
        let s = crate::writer::build_script(&p, &d, &files()).expect("phai dung duoc");
        let probe = move || Some(d.clone());
        let e = execute(&s, &probe, &run_spy(&spy), &write_spy(&spy), false).unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("SEZOY_ALLOW_BOOT_ENTRY"), "{msg}");
        assert!(
            spy.cmds.borrow().is_empty(),
            "chua duoc chay lenh: {:?}",
            spy.cmds.borrow()
        );
    }

    fn boot_entry_efi_path_always_uses_backslash_on_every_platform() {
        assert_eq!(BOOT_ENTRY_EFI_PATH, r"\EFI\BOOT\BOOTX64.EFI");
        assert!(
            !BOOT_ENTRY_EFI_PATH.contains('/'),
            "duong dan EFI KHONG duoc chua '/': {BOOT_ENTRY_EFI_PATH}"
        );
        assert!(
            BOOT_ENTRY_EFI_PATH.starts_with('\\'),
            "phai bat dau bang '\\': {BOOT_ENTRY_EFI_PATH}"
        );
    }
}
