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
    /// Lệnh trả mã thoát khác 0.
    CommandFailed { command: String, status: String },
    /// Chép file lỗi.
    CopyFailed { name: String, reason: String },
    /// Bước chưa được hỗ trợ ở tầng này.
    Unsupported(String),
}

impl core::fmt::Display for ExecError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ExecError::Gate(e) => write!(f, "cong an toan chan: {e}"),
            ExecError::CommandFailed { command, status } => {
                write!(f, "lenh that bai ({status}): {command}")
            }
            ExecError::CopyFailed { name, reason } => {
                write!(f, "chep {name} that bai: {reason}")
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
/// * `copy` — chép một file `(nguồn, đích)`.
/// * `dry_run` — `true` ⇒ chỉ ghi nhật ký, không chạy gì.
pub fn execute(
    script: &WriteScript,
    probe: &dyn Fn() -> Option<Device>,
    run: &dyn Fn(&[String]) -> Result<(), String>,
    copy: &dyn Fn(&str, &str) -> Result<(), String>,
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

    // --- 1. Bước `pre` (tạo phân vùng) ---------------------------------
    for a in &script.pre {
        // Kiểm LẠI ngay trước bước phá huỷ: `clean` xoá bảng phân vùng, nên
        // trạng thái đọc lúc đầu không đủ để tin.
        let now = probe().ok_or(ExecError::Unsupported(
            "mat trang thai thiet bi truoc buoc pha huy — dung".to_string(),
        ))?;
        writer::final_gate(script, &now).map_err(ExecError::Gate)?;
        exec_action(a, script, run, copy, dry_run, &mut rep)?;
    }

    // --- 2. Bước `post` (chép file + boot entry) -----------------------
    for a in &script.post {
        exec_action(a, script, run, copy, dry_run, &mut rep)?;
    }

    Ok(rep)
}

/// Chạy MỘT bước.
fn exec_action(
    a: &WriteAction,
    script: &WriteScript,
    run: &dyn Fn(&[String]) -> Result<(), String>,
    copy: &dyn Fn(&str, &str) -> Result<(), String>,
    dry_run: bool,
    rep: &mut Report,
) -> Result<(), ExecError> {
    match a {
        WriteAction::Diskpart {
            disk_number,
            label,
            assign,
        } => {
            let text = render_diskpart_script(*disk_number, label, *assign);
            // Ghi script ra file tạm rồi `diskpart /s <file>`; `diskpart` không
            // nhận lệnh qua stdin theo cách ổn định.
            let path = diskpart_script_path(script);
            let cmd = vec!["diskpart".to_string(), "/s".to_string(), path.clone()];
            rep.steps.push(format!(
                "diskpart: select disk {disk_number} + clean + format fat16"
            ));
            if dry_run {
                return Ok(());
            }
            std::fs::write(&path, text.as_bytes()).map_err(|e| ExecError::CommandFailed {
                command: format!("ghi {path}"),
                status: e.to_string(),
            })?;
            run(&cmd).map_err(|s| ExecError::CommandFailed {
                command: cmd.join(" "),
                status: s,
            })
        }
        WriteAction::CopyFile { name, dest, .. } => {
            rep.steps.push(format!("copy {name} -> {dest}"));
            if dry_run {
                return Ok(());
            }
            // `src` lấy từ tên file trong thư mục nguồn caller đã đặt; ở tầng
            // này chỉ có tên, nên đích là `dest/name` và nguồn do caller lo.
            copy(name, dest).map_err(|reason| ExecError::CopyFailed {
                name: name.clone(),
                reason,
            })
        }
        WriteAction::BootEntry { disk_number, .. } => {
            rep.steps
                .push(format!("boot entry tren disk {disk_number}"));
            // CHUA LAM: `bcdedit` sua BCD cua MAY DANG CHAY, va can GUID volume
            // cua ESP. Phai do tren ESP that truoc khi viet — khong doan.
            Err(ExecError::Unsupported(
                "boot entry (bcdedit) chua duoc do tren ESP that".to_string(),
            ))
        }
    }
}

/// Nội dung script `diskpart`. Hàm thuần để test được.
///
/// `clean` xoá sạch bảng phân vùng — lệnh phá huỷ nhất trong quy trình, và nó
/// chỉ được sinh từ đường `WholeDevice`.
///
/// `assign` ghim **chữ cái ổ** để tầng trên biết chép `.iso` vào đâu; `None`
/// ⇒ `assign` trần, Windows tự chọn (rồi phải đi dò lại — đường vòng).
pub fn render_diskpart_script(disk_number: u32, label: &str, assign: Option<char>) -> String {
    // `label` chỉ cho phép chữ/số/gạch — nhãn FAT không nhận ký tự khác, và
    // đây cũng là chỗ chặn nhãn do người dùng nhập lọt vào script.
    let safe: String = label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(11)
        .collect();
    let assign_line = match assign {
        Some(c) if c.is_ascii_alphabetic() => {
            format!("assign letter={}", c.to_ascii_uppercase())
        }
        _ => "assign".to_string(),
    };
    format!(
        "select disk {disk_number}\n\
         clean\n\
         create partition primary\n\
         format fs={} quick label=\"{safe}\"\n\
         active\n\
         {assign_line}\n",
        FAT16_TOKEN
    )
}

/// Token `diskpart` để tạo **FAT16** trên Windows.
///
/// ## Vì sao KHÔNG phải `fat16` (đã ĐO, không đoán — `OD-130`)
///
/// `format fs=fat16` **luôn** lỗi trên Windows 11 26100:
///
/// ```text
/// Virtual Disk Service error: The file system is incompatible.
/// ```
///
/// Đã cô lập bằng thực nghiệm có kiểm soát trên VHD ảo — **chỉ `fat16` hỏng**;
/// `ntfs`, `fat`, `fat32` đều thành công, ở mọi kích thước thử (256 MB →
/// 2048 MB), có/không `select partition 1`. Đây là hạn chế của Windows, không
/// phải lỗi cú pháp của ta.
///
/// `fs=fat` **cho ra đúng FAT16**: đọc thẳng boot sector (trường `0x36`) sau
/// khi format cho `FAT16` ở cả 256/1024/2048/4096 MB, với 65 196–65 499 cluster
/// — sát trần 65 524 của FAT16. Trần ~4 GB cũng khớp FAT16.
///
/// ⚠️ **Hệ quả cần biết:** vì `fat` là "để Windows tự chọn", nó chọn theo DUNG
/// LƯỢNG. Trên đĩa nhỏ nó sẽ ra FAT12/FAT32 — **không** khớp bố cục FAT16 mà
/// `mkmedia::build_fat16` sinh ra. Vì vậy tầng gọi **phải** kiểm `fat_bytes`
/// nằm trong dải mà `fat` cho ra FAT16 (xem [`fat16_token_is_safe_for`]).
pub const FAT16_TOKEN: &str = "fat";

/// Dải byte mà `fs=fat` chắc chắn cho ra **FAT16**.
///
/// Đo được (`OD-130`): 256 MB → 4096 MB đều ra FAT16. Lấy **256 MB** làm cận
/// dưới và **4 GB** làm cận trên; ngoài dải này Windows có thể chọn FAT12
/// (nhỏ hơn) hoặc từ chối (lớn hơn), cả hai đều không khớp `build_fat16`.
pub const FAT16_SAFE_MIN: u64 = 256 * 1024 * 1024;
pub const FAT16_SAFE_MAX: u64 = 4 * 1024 * 1024 * 1024;

/// Kích thước này có an toàn để `fs=fat` cho ra FAT16 không.
pub fn fat16_token_is_safe_for(partition_bytes: u64) -> bool {
    (FAT16_SAFE_MIN..=FAT16_SAFE_MAX).contains(&partition_bytes)
}

/// Đường dẫn file script `diskpart` tạm cho một lần ghi.
fn diskpart_script_path(script: &WriteScript) -> String {
    let n = writer::physical_drive_number(&script.device_path).unwrap_or(0);
    std::env::temp_dir()
        .join(format!("sezoy-diskpart-{n}.txt"))
        .to_string_lossy()
        .to_string()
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
            is_admin: true,
            confirmations: crate::device::MIN_CONFIRMATIONS_WHOLE_DEVICE,
            payload_bytes: 4 * 1024 * 1024,
        })
        .expect("phai cho qua");
        crate::writer::build_script(&p, &d, "E:\\", &files()).expect("phai dung duoc")
    }

    /// Runner giả ghi lại lệnh; copier giả ghi lại (nguồn, đích).
    #[derive(Default)]
    struct Spy {
        cmds: RefCell<Vec<String>>,
        copies: RefCell<Vec<String>>,
    }

    fn run_spy(spy: &Spy) -> impl Fn(&[String]) -> Result<(), String> + '_ {
        move |c: &[String]| {
            spy.cmds.borrow_mut().push(c.join(" "));
            Ok(())
        }
    }

    fn copy_spy(spy: &Spy) -> impl Fn(&str, &str) -> Result<(), String> + '_ {
        move |from: &str, to: &str| {
            spy.copies.borrow_mut().push(format!("{from} -> {to}"));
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
        let r = execute(&s, &probe, &run_spy(&spy), &copy_spy(&spy), true).expect("phai xong");
        assert!(r.dry_run);
        assert!(spy.cmds.borrow().is_empty(), "dry run KHONG duoc chay lenh");
        assert!(spy.copies.borrow().is_empty(), "dry run KHONG duoc chep");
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
        let e = execute(&s, &probe, &run_spy(&spy), &copy_spy(&spy), false).unwrap_err();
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
        let e = execute(&s, &probe, &run_spy(&spy), &copy_spy(&spy), false).unwrap_err();
        assert!(matches!(e, ExecError::Gate(_)), "{e:?}");
        assert!(spy.cmds.borrow().is_empty());
    }

    /// Không đọc được trạng thái thiết bị ⇒ **dừng**, không đoán.
    #[test]
    fn unreadable_device_state_blocks_everything() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let probe = || None;
        let e = execute(&s, &probe, &run_spy(&spy), &copy_spy(&spy), false).unwrap_err();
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
        let e = execute(&s, &probe, &run_spy(&spy), &copy_spy(&spy), false).unwrap_err();
        assert!(matches!(e, ExecError::Gate(_)), "{e:?}");
        assert!(
            spy.cmds.borrow().is_empty(),
            "phai dung TRUOC diskpart: {:?}",
            spy.cmds.borrow()
        );
    }

    // ---------------- chạy thật (runner giả) ----------------

    #[test]
    fn happy_path_runs_diskpart_then_copies() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let probe = || Some(usb());
        let r = execute(&s, &probe, &run_spy(&spy), &copy_spy(&spy), false).expect("phai xong");
        assert!(!r.dry_run);
        let cmds = spy.cmds.borrow();
        assert_eq!(cmds.len(), 1, "{cmds:?}");
        assert!(cmds[0].starts_with("diskpart /s "), "{cmds:?}");
        assert_eq!(spy.copies.borrow().len(), 1, "phai chep dung 1 file");
    }

    #[test]
    fn failing_command_stops_with_error() {
        let s = script_whole_dev(usb());
        let probe = || Some(usb());
        let fail = |_c: &[String]| Err("exit 1".to_string());
        let noop = |_f: &str, _t: &str| Ok(());
        let e = execute(&s, &probe, &fail, &noop, false).unwrap_err();
        assert!(matches!(e, ExecError::CommandFailed { .. }), "{e:?}");
    }

    /// Lệnh `diskpart` lỗi ⇒ **không** được chép file lên phân vùng có thể
    /// chưa tồn tại.
    #[test]
    fn failed_diskpart_does_not_copy_files() {
        let spy = Spy::default();
        let s = script_whole_dev(usb());
        let probe = || Some(usb());
        let fail = |_c: &[String]| Err("exit 1".to_string());
        let _ = execute(&s, &probe, &fail, &copy_spy(&spy), false);
        assert!(
            spy.copies.borrow().is_empty(),
            "khong duoc chep khi diskpart loi"
        );
    }

    // ---------------- script diskpart ----------------

    #[test]
    fn diskpart_script_targets_the_given_disk() {
        let t = render_diskpart_script(3, "SEZOY", Some('E'));
        assert!(t.contains("select disk 3"), "{t}");
        assert!(t.contains("clean"), "{t}");
        assert!(t.contains("format fs=fat"), "{t}");
        // KHONG duoc dung token `fat16` (Windows tu choi — OD-130).
        assert!(
            !t.contains("fs=fat16"),
            "token fat16 hong tren Windows: {t}"
        );
        assert!(t.contains("active"), "{t}");
        assert!(t.contains("assign letter=E"), "phai ghim chu cai: {t}");
    }

    /// Do dai ma `fs=fat` cho ra FAT16 (do o OD-130).
    #[test]
    fn fat16_safe_range_matches_measurement() {
        assert!(fat16_token_is_safe_for(256 * 1024 * 1024));
        assert!(fat16_token_is_safe_for(1024 * 1024 * 1024));
        assert!(fat16_token_is_safe_for(4 * 1024 * 1024 * 1024));
        // Ngoai dai => KHONG an toan (Windows co the chon FAT12/FAT32).
        assert!(!fat16_token_is_safe_for(64 * 1024 * 1024));
        assert!(!fat16_token_is_safe_for(8 * 1024 * 1024 * 1024));
    }

    /// Nhãn do người dùng nhập không được lọt ký tự lạ vào script — script này
    /// chạy với quyền xoá phân vùng.
    ///
    /// ⚠️ Lần đầu test này **sai** (không phải code sai): nó kiểm
    /// `!t.contains("clean\nc")`, nhưng `clean` là lệnh **hợp lệ** của script
    /// và `create` đứng ngay sau ⇒ chuỗi đó luôn xuất hiện. Test đo nhầm thứ.
    /// Phải đo đúng tính chất: nhãn **rút gọn về một dòng duy nhất**, và số
    /// lệnh trong script **không tăng** so với nhãn sạch.
    #[test]
    fn diskpart_label_is_sanitized() {
        let clean = render_diskpart_script(1, "SEZOY", None);
        let evil = render_diskpart_script(1, "a\"b\nclean\nc", None);

        // 1. Cung so dong ⇒ nhãn độc KHÔNG chèn được lệnh mới.
        assert_eq!(
            clean.lines().count(),
            evil.lines().count(),
            "nhan doc chen duoc dong lenh:\n{evil}"
        );
        // 2. Dòng `label=` chỉ chứa chữ/số/gạch/ngoặc kép bao ngoài.
        let line = evil.lines().find(|l| l.contains("label=")).unwrap();
        let inner = line
            .split("label=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .unwrap_or("");
        assert!(
            inner
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "nhan con ky tu la: {inner:?}"
        );
        assert!(inner.len() <= 11, "nhan qua dai: {inner:?}");
    }
}
