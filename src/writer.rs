//! `writer.rs` — biến [`WritePlan`] đã được cho qua thành **lệnh ghi cụ thể**.
//!
//! ## Phạm vi: phần THUẦN
//!
//! Module này **không** chạy lệnh nào. Nó chỉ *dựng* lệnh và *kiểm lại* lần
//! cuối. Việc thực thi nằm ở tầng trên (cần Admin, và phải test trên VM — xem
//! `AGENTS.md` mục 19: **tuyệt đối không dùng máy DEV để tương tác phân vùng**).
//!
//! Nhờ tách như vậy, toàn bộ phần dễ sai (thứ tự bước, kiểm đĩa hệ thống, xác
//! minh định danh) **test được không cần quyền, không cần cắm USB**.
//!
//! ## Vì sao phải kiểm LẠI ở đây, khi `device::plan_write` đã kiểm rồi
//!
//! `plan_write` chạy lúc người dùng **chọn** thiết bị. `build_script` chạy lúc
//! **sắp ghi**. Giữa hai thời điểm đó, trên Windows, `\\.\PhysicalDriveN` có
//! thể **đánh số lại** vì ai đó cắm/rút thiết bị. Nghĩa là cái đã được cho qua
//! và cái sắp bị ghi có thể là **hai thiết bị khác nhau**.
//!
//! Vì vậy cửa vào của module này bắt buộc có [`Device`] **đọc lại tại thời điểm
//! ghi**, và gọi [`device::verify_identity`] trước khi dựng lệnh. Ngoài ra nó
//! kiểm lại `intent` + `system_disk` một lần nữa — **kiểm lại không bao giờ là
//! thừa với thao tác phá huỷ**, và đây là chốt chặn cuối cùng trước đĩa.
//!
//! ## Ba đường code khác nhau (plan §OD-107 PHẦN E)
//!
//! | Nền | Công cụ | Ghi chú |
//! |---|---|---|
//! | Windows | `diskpart` | ổn định hơn `bcdedit` cho phần phân vùng/format |
//! | Linux   | `sfdisk` + `mkfs.vfat` | và `efibootmgr` cho entry UEFI |
//! | BIOS    | `grub-install` | **cấm** trên máy DEV (`OD-118`) |
//!
//! Module này mới dựng đường **Windows** (máy này là Windows). Hai đường kia để
//! lại có chủ đích — không viết đường chưa đo được.

use crate::device::{self, Device, Intent, Refusal, Step, WritePlan};

/// Lệnh ghi đã dựng xong, chưa chạy.
///
/// `pre_commands` / `post_commands` tách nhau để tầng thực thi có thể log rõ
/// ranh giới: `post_commands` (chép file) chỉ chạy **sau khi** `pre_commands`
/// (tạo phân vùng/format) thành công.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteScript {
    /// Định danh thiết bị **đã xác minh** tại thời điểm dựng lệnh.
    pub device_id: String,
    /// Đường dẫn thô sẽ ghi.
    pub device_path: String,
    pub intent: Intent,
    /// Lệnh tạo phân vùng/format. Rỗng với `Sidecar`.
    pub pre_commands: Vec<Vec<String>>,
    /// Lệnh chép dữ liệu vào phân vùng/ESP. Rỗng với `WholeDevice`
    /// (ảnh đã ghi trọn ở `pre`).
    pub post_commands: Vec<Vec<String>>,
    /// Cảnh báo phải hiện cho người dùng trước khi chạy.
    pub warnings: Vec<String>,
}

/// Dựng **nội dung script `diskpart`** để tạo một phân vùng FAT16 active.
///
/// Vì sao sinh **text** chứ không gọi `diskpart` trực tiếp: script là thứ người
/// dùng **đọc được trước khi chạy**. Với thao tác xoá phân vùng, "xem đúng cái
/// sắp chạy" quan trọng hơn "ít dòng code".
///
/// ⚠️ `diskpart` **chọn đĩa theo SỐ**, nên số phải lấy từ thiết bị đã xác minh
/// định danh (`device::verify_identity`) — không được truyền số thô từ giao
/// diện. Hàm này chỉ *định dạng*, không kiểm; việc kiểm nằm ở [`final_gate`].
///
/// Trả `Err` khi `disk_number` không suy được từ đường dẫn.
pub fn render_diskpart_script(device_path: &str) -> Result<String, WriteError> {
    let n = physical_drive_number(device_path).ok_or(WriteError::Unsupported(
        "khong suy duoc so dia vat ly tu duong dan (chi ho tro Windows)",
    ))?;
    // `clean` xoá sạch bảng phân vùng — đây là lệnh phá huỷ nhất trong cả quy
    // trình, và nó CHỈ xuất hiện ở đường `WholeDevice` (caller quyết định).
    Ok(format!(
        "# sezoy-creator: tao phan vung FAT16 active\n\
         select disk {n}\n\
         clean\n\
         create partition primary\n\
         format fs=fat16 quick label=\"SEZOY\"\n\
         active\n\
         assign\n"
    ))
}

/// Suy số đĩa vật lý từ `\\.\PhysicalDriveN`. `None` khi không khớp dạng.
pub fn physical_drive_number(path: &str) -> Option<u32> {
    let tail = path.strip_prefix(r"\\.\PhysicalDrive")?;
    tail.parse::<u32>().ok()
}

/// Lý do **không dựng được** lệnh ghi. Gồm cả lý do tới từ `device`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// `device::plan_write` từ chối (quyền, đĩa hệ thống, dung lượng...).
    Refused(Refusal),
    /// Định danh thiết bị đã đổi giữa lúc chọn và lúc ghi.
    IdentityChanged(String),
    /// Kế hoạch có bước mà tầng này chưa hỗ trợ — dừng thay vì bỏ qua im lặng.
    UnsupportedStep(Step),
    /// Nền/kịch bản chưa có đường code (ví dụ ghi trên Linux).
    Unsupported(&'static str),
}

impl core::fmt::Display for WriteError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            WriteError::Refused(r) => write!(f, "{r}"),
            WriteError::IdentityChanged(m) => write!(f, "{m}"),
            WriteError::UnsupportedStep(s) => {
                write!(f, "buoc chua duoc ho tro: {s:?} — dung lai, khong bo qua")
            }
            WriteError::Unsupported(m) => write!(f, "chua ho tro: {m}"),
        }
    }
}

/// Dựng lệnh ghi từ kế hoạch đã cho qua.
///
/// `plan` là kết quả của [`device::plan_write`] **lúc người dùng chọn**.
/// `now` là [`Device`] **đọc lại ngay trước khi ghi** — dùng để xác minh định
/// danh. Truyền `now` là **bắt buộc**, không có biến thể "bỏ qua kiểm".
///
/// `mount` là điểm gắn kết của phân vùng đích; rỗng ⇒ lỗi.
///
/// `files` là danh sách `(tên, số byte)` sẽ **chép lên phân vùng đích**. Phải
/// truyền vào vì bản thân [`WritePlan`] chỉ mô tả thao tác trên **đĩa** (tạo
/// phân vùng, thêm entry) — nó không biết nội dung media. Tổng `files` được
/// dùng để **kiểm dung lượng lại lần hai**.
pub fn build_script(
    plan: &WritePlan,
    now: &Device,
    mount: &str,
    files: &[(String, u64)],
) -> Result<WriteScript, WriteError> {
    if files.is_empty() {
        return Err(WriteError::Unsupported("khong co file nao de ghi"));
    }
    let payload_bytes: u64 = files.iter().map(|(_, b)| *b).sum();

    // --- 1. Xác minh thiết bị CHƯA ĐỔI ---------------------------------
    device::verify_identity(&plan.device_id, now).map_err(WriteError::IdentityChanged)?;

    // --- 2. Kiểm LẠI chốt chặn cuối trước khi chạm đĩa -----------------
    // Không tin `plan` chỉ vì nó đã qua một lần. `plan_write` gọi lại ở đây
    // với `now` — nếu `now` là đĩa hệ thống mà ý định là ghi toàn bộ, hàm này
    // từ chối, đúng như lần đầu.
    let rep = crate::device::plan_write(&crate::device::Request {
        device: now.clone(),
        intent: plan.intent,
        // Quyền đã được xác nhận ở tầng gọi (`plan_write` gốc); ở đây ta chỉ
        // cần nó đúng lại một lần nữa trên cùng dữ liệu thiết bị.
        is_admin: true,
        confirmations: crate::device::MIN_CONFIRMATIONS_WHOLE_DEVICE,
        payload_bytes,
    })
    .map_err(WriteError::Refused)?;

    // Kế hoạch dựng lại phải khớp kế hoạch ban đầu — nếu không, có gì đó đã
    // đổi giữa hai lần (thiết bị khác) và ta dừng.
    if rep.steps != plan.steps {
        return Err(WriteError::IdentityChanged(
            "ke hoach dung lai khac ke hoach ban dau — thiet bi da doi".into(),
        ));
    }

    let mut pre_commands = Vec::new();
    let mut post_commands = Vec::new();

    for s in &plan.steps {
        match s {
            // ==================== TAO PHAN VUNG ====================
            Step::CreatePartitionFat16 { size_bytes } => {
                // Day la buoc DUY NHAT o `pre`: tao phan vung. KHONG ghi anh
                // toan dia — kien truc la tao phan vung roi COPY file vao.
                let _ = size_bytes;
                pre_commands.push(vec![
                    "diskpart".into(),
                    "/s".into(),
                    format!("<script:{}>", plan.device_path),
                ]);
            }
            Step::AddBootEntry => {
                // UEFI trên Windows: `bcdedit` tạo entry trỏ shim GRUB2.
                post_commands.push(vec!["bcdedit".into(), "<tao entry tro GRUB2>".into()]);
            }
        }
    }

    // --- 4. Buoc CHEP FILE (tu danh sach caller) ------------------------
    // Ca hai che do deu can diem gan ket: `WholeDevice` gan phan vung vua tao,
    // con `Sidecar` gan ESP co san.
    if mount.is_empty() {
        return Err(WriteError::Unsupported(
            "can diem gan ket de chep file vao phan vung dich",
        ));
    }
    for (name, bytes) in files {
        post_commands.push(vec![
            "copy".into(),
            format!("--name={name}"),
            format!("--bytes={bytes}"),
            format!("--to={mount}"),
        ]);
    }

    // Bất biến: `Sidecar` KHÔNG được sinh lệnh tạo phân vùng/format. Kiểm lại
    // ở đây (không chỉ tin `device`), vì đây là chốt cuối.
    if plan.intent == Intent::Sidecar && !pre_commands.is_empty() {
        return Err(WriteError::UnsupportedStep(Step::CreatePartitionFat16 {
            size_bytes: 0,
        }));
    }
    // Bất biến ngược lại: `WholeDevice` phải có bước tạo phân vùng.
    if plan.intent == Intent::WholeDevice && pre_commands.is_empty() {
        return Err(WriteError::UnsupportedStep(Step::CreatePartitionFat16 {
            size_bytes: 0,
        }));
    }

    Ok(WriteScript {
        device_id: plan.device_id.clone(),
        device_path: plan.device_path.clone(),
        intent: plan.intent,
        pre_commands,
        post_commands,
        warnings: plan.warnings.clone(),
    })
}

/// Cổng an toàn **cuối cùng**, gọi ngay trước khi thực thi bất kỳ lệnh nào.
///
/// Trả `Err` nếu có bất kỳ điều kiện nào không còn đúng. Tầng thực thi **phải**
/// gọi hàm này; nếu không, việc kiểm ở `build_script` là vô nghĩa (thời gian
/// giữa dựng lệnh và chạy lệnh vẫn có thể làm thiết bị đổi).
pub fn final_gate(script: &WriteScript, now: &Device) -> Result<(), WriteError> {
    device::verify_identity(&script.device_id, now).map_err(WriteError::IdentityChanged)?;
    if script.intent == Intent::WholeDevice && now.system_disk {
        return Err(WriteError::Refused(Refusal::SystemDisk));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{plan_write, Device, Request, Volume};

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

    /// Danh sach file gia de test (ten, byte).
    fn sample_files() -> Vec<(String, u64)> {
        vec![
            ("ipxe-x86_64-sb.iso".to_string(), 4 * 1024 * 1024),
            ("autoexec.ipxe".to_string(), 512),
        ]
    }

    fn plan_for(d: Device, intent: Intent, bytes: u64) -> WritePlan {
        plan_write(&Request {
            device: d,
            intent,
            is_admin: true,
            confirmations: crate::device::MIN_CONFIRMATIONS_WHOLE_DEVICE,
            payload_bytes: bytes,
        })
        .expect("phai cho qua")
    }

    // ---------------- Xác minh định danh ----------------

    #[test]
    fn identity_mismatch_blocks_building_script() {
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let mut now = usb();
        now.id = "USB-DIFFERENT".into();
        let e = build_script(&p, &now, "", &sample_files()).unwrap_err();
        assert!(matches!(e, WriteError::IdentityChanged(_)), "{e:?}");
    }

    // ---------------- Chốt chặn cuối ----------------

    /// Bất biến trung tâm: kể cả khi kế hoạch đã được cho qua cho một USB,
    /// nếu lúc ghi thiết bị **đã thành đĩa hệ thống** thì phải dừng.
    ///
    /// Cách dựng ca này: kế hoạch cho `SYS-0001` với `Sidecar` (hợp lệ trên đĩa
    /// hệ thống), rồi lần ghi lại hỏi `WholeDevice` trên cùng định danh ⇒
    /// `plan_write` từ chối `SystemDisk`.
    #[test]
    fn whole_device_on_system_disk_is_refused_at_write_time() {
        let d = sysdisk();
        // Kế hoạch hợp lệ cho Sidecar trên đĩa hệ thống.
        let sidecar = plan_for(d, Intent::Sidecar, 1024 * 1024);
        // Giả lập kế hoạch WholeDevice (dựng tay) trên đĩa hệ thống.
        let forged = WritePlan {
            device_id: sidecar.device_id.clone(),
            device_path: sidecar.device_path.clone(),
            intent: Intent::WholeDevice,
            steps: sidecar.steps.clone(),
            warnings: vec![],
        };
        let e = build_script(&forged, &sysdisk(), "C:\\", &sample_files()).unwrap_err();
        assert!(
            matches!(e, WriteError::Refused(Refusal::SystemDisk)),
            "phai tu choi SystemDisk: {e:?}"
        );
    }

    #[test]
    fn final_gate_blocks_system_disk_whole_device() {
        let usb_dev = usb();
        let p = plan_for(usb_dev.clone(), Intent::WholeDevice, 1024 * 1024);
        let s = build_script(&p, &usb_dev, "E:\\", &sample_files()).expect("phai dung duoc");
        // Lúc chạy, thiết bị đã thành đĩa hệ thống cùng định danh.
        let mut now = sysdisk();
        now.id = s.device_id.clone();
        assert!(matches!(
            final_gate(&s, &now),
            Err(WriteError::Refused(Refusal::SystemDisk))
        ));
    }

    // ---------------- Bất biến Sidecar ----------------

    #[test]
    fn sidecar_has_no_pre_commands() {
        let d = sysdisk();
        let p = plan_for(d.clone(), Intent::Sidecar, 4 * 1024 * 1024);
        let s = build_script(&p, &d, "C:\\", &sample_files()).expect("phai dung duoc");
        assert!(
            s.pre_commands.is_empty(),
            "Sidecar KHONG duoc format/ghi anh: {:?}",
            s.pre_commands
        );
        assert!(!s.post_commands.is_empty(), "phai co buoc chep");
    }

    #[test]
    fn sidecar_requires_mount_point() {
        let d = sysdisk();
        let p = plan_for(d.clone(), Intent::Sidecar, 4 * 1024 * 1024);
        let e = build_script(&p, &d, "", &sample_files()).unwrap_err();
        assert!(matches!(e, WriteError::Unsupported(_)), "{e:?}");
    }

    #[test]
    fn sidecar_builds_copy_and_boot_entry() {
        let d = sysdisk();
        let p = plan_for(d.clone(), Intent::Sidecar, 4 * 1024 * 1024);
        let s = build_script(&p, &d, "C:\\", &sample_files()).expect("phai dung duoc");
        let joined: Vec<String> = s.post_commands.iter().map(|c| c.join(" ")).collect();
        assert!(joined.iter().any(|c| c.starts_with("copy ")), "{joined:?}");
        assert!(
            joined.iter().any(|c| c.starts_with("bcdedit ")),
            "phai co buoc boot entry: {joined:?}"
        );
    }

    // ---------------- Bất biến WholeDevice ----------------

    #[test]
    fn whole_device_has_partition_step_only() {
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let s = build_script(&p, &d, "E:\\", &sample_files()).expect("phai dung duoc");
        let joined: Vec<String> = s.pre_commands.iter().map(|c| c.join(" ")).collect();
        assert!(
            joined.iter().any(|c| c.starts_with("diskpart ")),
            "{joined:?}"
        );
        // KHONG con buoc ghi anh toan dia (OD-117 loai bo).
        assert!(
            !joined.iter().any(|c| c.contains("write-image")),
            "khong duoc ghi anh toan dia: {joined:?}"
        );
        assert_eq!(s.pre_commands.len(), 1, "{joined:?}");
    }

    /// Lenh `diskpart` phai mang DUNG duong dan thiet bi da xac minh — so dia
    /// sai nghia la `clean` xoa nham dia.
    #[test]
    fn diskpart_command_carries_the_verified_device_path() {
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let s = build_script(&p, &d, "E:\\", &sample_files()).expect("phai dung duoc");
        let dp = s
            .pre_commands
            .iter()
            .find(|c| c[0] == "diskpart")
            .expect("phai co diskpart");
        assert!(dp.iter().any(|a| a.contains(&d.path)), "{dp:?}");
    }

    #[test]
    fn empty_payload_is_refused() {
        // Khong co file nao de ghi ⇒ khong co gi de lam.
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let e = build_script(&p, &d, "E:\\", &[]).unwrap_err();
        assert!(matches!(e, WriteError::Unsupported(_)), "{e:?}");
    }

    /// Ke hoach kem buoc (khong co `CreatePartitionFat16`) ⇒ dung, khong doan.
    ///
    /// Thuc te no dung o buoc **so sanh ke hoach** (ke hoach dung lai tu thiet
    /// bi co buoc tao phan vung, con ke hoach ban dau thi khong ⇒ lech). Diem
    /// quan trong la no **dung**, khong di tiep — nen test nhan ca hai loi.
    #[test]
    fn plan_without_partition_step_is_refused() {
        let d = usb();
        let mut p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        p.steps.clear();
        let e = build_script(&p, &d, "E:\\", &sample_files()).unwrap_err();
        assert!(
            matches!(
                e,
                WriteError::UnsupportedStep(_) | WriteError::IdentityChanged(_)
            ),
            "phai dung lai: {e:?}"
        );
    }

    // ---------------- Thông điệp ----------------

    #[test]
    fn unsupported_step_message_says_stop_not_skip() {
        let e = WriteError::UnsupportedStep(Step::AddBootEntry).to_string();
        assert!(e.contains("khong bo qua"), "{e}");
    }

    // ---------------- Script diskpart ----------------

    #[test]
    fn physical_drive_number_parses_and_rejects_other_paths() {
        assert_eq!(physical_drive_number(r"\\.\PhysicalDrive2"), Some(2));
        assert_eq!(physical_drive_number(r"\\.\PhysicalDrive0"), Some(0));
        // Duong dan Linux hoac rac ⇒ None (khong doan).
        assert_eq!(physical_drive_number("/dev/sdb"), None);
        assert_eq!(physical_drive_number(r"\\.\PhysicalDriveX"), None);
        assert_eq!(physical_drive_number(""), None);
    }

    #[test]
    fn diskpart_script_selects_the_right_disk() {
        let s = render_diskpart_script(r"\\.\PhysicalDrive2").expect("phai dung duoc");
        assert!(s.contains("select disk 2"), "{s}");
        assert!(s.contains("clean"), "{s}");
        assert!(s.contains("format fs=fat16"), "{s}");
    }

    #[test]
    fn diskpart_script_refuses_non_windows_path() {
        assert!(render_diskpart_script("/dev/sdb").is_err());
    }

    /// `select disk` lấy số từ ĐƯỜNG DẪN ĐÃ XÁC MINH. Nếu số này sai, `clean`
    /// xoá nhầm đĩa — nên test phải ghim rằng số đúng theo đường dẫn.
    #[test]
    fn diskpart_number_follows_the_verified_path() {
        for n in [0u32, 1, 7] {
            let p = format!(r"\\.\PhysicalDrive{n}");
            let s = render_diskpart_script(&p).unwrap();
            assert!(
                s.contains(&format!("select disk {n}")),
                "duong dan {p} phai chon disk {n}: {s}"
            );
        }
    }
}
