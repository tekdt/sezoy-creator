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
            ExecError::Gate(e) => write!(f, "safety gate blocked: {e}"),
            ExecError::WriteFailed { device, reason } => {
                write!(f, "writing {device} failed: {reason}")
            }
            ExecError::CommandFailed { command, status } => {
                write!(f, "command failed ({status}): {command}")
            }
            ExecError::Unsupported(m) => write!(f, "unsupported: {m}"),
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

/// `OD-176`: nhánh **Legacy BIOS** — thêm MỘT entry `bootsector` vào BCD.
///
/// Đây là bản port của phần đo thật trong `D:\sezoy-lab\od176\LEGACY_DESIGN.md`
/// (VM Win10 x32, BIOS + MBR). Ba điều khác UEFI:
///
/// 1. **Không có `{fwbootmgr}`** — BIOS không có menu firmware ⇒ entry nằm
///    trong `{bootmgr} displayorder`; `default` **không đụng**.
/// 2. **`/application bootsector`**, không phải `copy {bootmgr}`: `bootmgr`
///    BIOS chainload **raw 512 byte** của file (đã đo: `DL=0x80`, INT 13h ext
///    có, đọc LBA 0 OK) ⇒ không cần PE/EFI/ký số.
/// 3. **`device partition=<volume>` + `path <file boot sector>`** — file nằm
///    trên volume đã chép, không phải ESP.
///
/// Bất biến owner (`OD-176`): không `default`, không `/addfirst`, không
/// `{bootmgr} path`, **không** `bootsequence` (one-shot sẽ đổi lần boot kế của
/// máy người dùng; chỉ timeout được phép đổi).
#[cfg(not(target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
fn boot_entry_legacy_bios(
    timeout_seconds: u32,
    bootsector_path: &str,
    efi_path: &str,
    script: &WriteScript,
    run: &dyn Fn(&[String]) -> Result<String, String>,
    dry_run: bool,
    rep: &mut Report,
) -> Result<(), ExecError> {
    let Some(mount) = boot_entry_mount(&script.device_path) else {
        return Err(ExecError::Unsupported(
            "cannot determine the media mount point — refusing a blind write".to_string(),
        ));
    };
    // Rỗng ⇒ diem mac dinh. Giu duong dung tay (test/duong cu) khong phai sua.
    let path = if bootsector_path.trim().is_empty() {
        LEGACY_BOOTSECTOR_PATH
    } else {
        bootsector_path.trim()
    };
    let timeout = timeout_seconds.max(1);
    rep.steps.push(format!(
        "add Legacy BIOS entry (bootsector) pointing to {mount}{}; timeout {timeout}s",
        path.trim_start_matches('\\')
    ));
    if dry_run {
        return Ok(());
    }
    if std::env::var("SEZOY_ALLOW_BOOT_ENTRY").as_deref() != Ok("1") {
        return Err(ExecError::Unsupported(
            "writing a Windows boot entry requires SEZOY_ALLOW_BOOT_ENTRY=1".to_string(),
        ));
    }
    // (0) File boot sector PHAI co that. Entry tro file khong ton tai = menu
    // boot co muc chon hong — dung loop. Kiem qua `cmd` de duong that kiem
    // that, con test chi thay mot lenh nua trong spy.
    let full = format!("{mount}{}", path.trim_start_matches('\\'));
    let check = vec![
        "cmd".to_string(),
        "/c".to_string(),
        "if".to_string(),
        "not".to_string(),
        "exist".to_string(),
        full.clone(),
        "exit".to_string(),
        "1".to_string(),
    ];
    if run(&check).is_err() {
        return Err(ExecError::Unsupported(format!(
            "missing boot-sector file {full} on the target volume — not creating a broken entry"
        )));
    }
    // (1) Tao entry `bootsector` (khong phai bootapp: BIOS nap raw sector).
    let create = vec![
        "cmd".to_string(),
        "/c".to_string(),
        "bcdedit".to_string(),
        "/create".to_string(),
        "/application".to_string(),
        "bootsector".to_string(),
        "/d".to_string(),
        BOOT_ENTRY_DESCRIPTION.to_string(),
    ];
    let out = run(&create).map_err(|s| ExecError::CommandFailed {
        command: create.join(" "),
        status: s,
    })?;
    let guid = boot_entry_guid(&out).ok_or_else(|| ExecError::CommandFailed {
        command: create.join(" "),
        status: format!("cannot read GUID from output: {}", out.trim()),
    })?;
    let braced = format!("{{{guid}}}");
    // (2) Tro entry toi volume da chep + file boot sector cua media.
    for args in [
        [
            "/set".to_string(),
            braced.clone(),
            "device".to_string(),
            format!("partition={mount}"),
        ],
        [
            "/set".to_string(),
            braced.clone(),
            "path".to_string(),
            path.to_string(),
        ],
    ] {
        let mut cmd = vec!["cmd".to_string(), "/c".to_string(), "bcdedit".to_string()];
        cmd.extend(args);
        run(&cmd).map_err(|s| ExecError::CommandFailed {
            command: cmd.join(" "),
            status: s,
        })?;
    }
    // (3) Dat SAU `{bootmgr}` ⇒ Windows van mac dinh. Entry `bootsector` khong
    // thua ke `resumeobject`/`default` nhu entry copy ⇒ khong phai xoa gi.
    let order = vec![
        "cmd".to_string(),
        "/c".to_string(),
        "bcdedit".to_string(),
        "/set".to_string(),
        "{bootmgr}".to_string(),
        "displayorder".to_string(),
        braced,
        "/addlast".to_string(),
    ];
    run(&order).map_err(|s| ExecError::CommandFailed {
        command: order.join(" "),
        status: s,
    })?;
    // (4) Menu Legacy hien N giay (`{bootmgr} timeout`). `{fwbootmgr}` khong ton
    // tai tren BIOS ⇒ KHONG goi.
    let t = vec![
        "cmd".to_string(),
        "/c".to_string(),
        "bcdedit".to_string(),
        "/timeout".to_string(),
        timeout.to_string(),
    ];
    run(&t).map_err(|s| ExecError::CommandFailed {
        command: t.join(" "),
        status: s,
    })?;
    // `efi_path` chi co nghia voi UEFI; giu tham so de chu ky ham giong nhanh
    // UEFI va de sau nay ghi log phuong an.
    let _ = efi_path;
    Ok(())
}

/// Chạy một `WriteScript`.
///
/// Ba tham số hàm được truyền vào để tách **quyết định** khỏi **thực thi**:
/// test đưa bản giả và kiểm được thứ tự/điều kiện gọi lệnh mà **không chạm
/// đĩa nào**.
///
/// * `probe` — đọc lại thiết bị tại chỗ. `None` ⇒ **dừng ngay** (không đọc
///   được trạng thái thì không được phép ghi).
/// * `run` — chạy một lệnh ngoài, trả **stdout** (cần cho `bcdedit /create`,
///   lệnh in ra GUID của entry vừa tạo); `Err` kèm mô tả khi mã thoát khác 0.
/// * `ghi` — **ghi bảng phân vùng + nội dung qua offset byte** (thuần Rust,
///   không gán ký tự ổ đĩa). Nhận `(đường dẫn thiết bị, số byte phân vùng)`.
///   Nội dung cụ thể do tầng trên đóng lại trong closure — tầng này không cần
///   biết media gồm file gì.
/// * `dry_run` — `true` ⇒ chỉ ghi nhật ký, không chạy gì.
pub fn execute(
    script: &WriteScript,
    probe: &dyn Fn() -> Option<Device>,
    run: &dyn Fn(&[String]) -> Result<String, String>,
    write: &dyn Fn(&str, u64) -> Result<(), String>,
    dry_run: bool,
) -> Result<Report, ExecError> {
    let mut rep = Report {
        steps: Vec::new(),
        dry_run,
    };

    // --- 0. Cổng đầu: xác minh trước khi làm bất cứ gì ------------------
    let before = probe().ok_or(ExecError::Unsupported(
        "cannot read device state — stopping, not writing".to_string(),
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
            "lost device state before the destructive step — stopping".to_string(),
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
    run: &dyn Fn(&[String]) -> Result<String, String>,
    write: &dyn Fn(&str, u64) -> Result<(), String>,
    dry_run: bool,
    rep: &mut Report,
) -> Result<(), ExecError> {
    match a {
        WriteAction::TaoPhanVungRoiGhi { partition_bytes } => {
            rep.steps.push(format!(
                "create GPT + {} byte partition + write content VIA OFFSET (no on-disk signature)",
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
                .push(format!("sidecar write to volume {mount} (no format)"));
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
        WriteAction::BootEntry {
            disk_number,
            timeout_seconds,
            efi_path,
            firmware,
            bootsector_path,
            partition,
            path: _,
        } => {
            // `OD-176`: duong dan EFI theo kien truc dich (BOOTX64/IA32/AA64).
            // Rong (WriteAction dung tay / duong cu) => x86_64 de tuong thich.
            let efi = if efi_path.is_empty() {
                BOOT_ENTRY_EFI_PATH.to_string()
            } else {
                efi_path.clone()
            };
            // `OD-176`: Legacy BIOS di duong KHAC HAN (BCD khong co `{fwbootmgr}`
            // — do that tren VM Win10 x32). Tach o day de nhanh UEFI (OD-174/175)
            // giu nguyen tung byte da do.
            #[cfg(not(target_os = "linux"))]
            if *firmware == crate::bootplan::Firmware::Bios {
                return boot_entry_legacy_bios(
                    *timeout_seconds,
                    bootsector_path,
                    &efi,
                    script,
                    run,
                    dry_run,
                    rep,
                );
            }
            #[cfg(target_os = "linux")]
            if *firmware == crate::bootplan::Firmware::Bios {
                // Legacy BIOS tren Linux = `grub-install` vao MBR dia; Creator
                // chua lam (va khong duoc phep mo handle tho dia he thong tu
                // day) ⇒ tu choi tuong minh, khong im lang lam nhanh UEFI.
                return Err(ExecError::Unsupported(
                    "a legacy BIOS boot entry is not supported on Linux yet".to_string(),
                ));
            }
            let _ = (bootsector_path, firmware);
            // Kenh ghi boot entry PHU THUOC NEN. Tren USB thi KHONG can entry
            // (firmware tu do `\EFI\BOOT\BOOTX64.EFI` — do o OD-148); chi ghi
            // ke len o he thong moi bat buoc.
            #[cfg(target_os = "linux")]
            {
                // `CH-1301`: ESP khong mac dinh o phan vung 1 (MSR/recovery/
                // BIOS Boot co the dung truoc). Khong biet so that => tu choi,
                // khong doan.
                if *partition == 0 {
                    return Err(ExecError::Unsupported(
                        "cannot determine the ESP partition number (efibootmgr -p) — refusing a blind boot entry"
                            .to_string(),
                    ));
                }
                rep.steps.push(format!(
                    "UEFI boot entry via efibootmgr on disk {disk_number} partition {partition} (new entry last, OS stays default)"
                ));
                if dry_run {
                    return Ok(());
                }
                // `CH-1307`: `efibootmgr -c` **prepend** entry mới vào
                // BootOrder ⇒ firmware uu tien Creator hon OS. Windows dat
                // entry `/addlast`; Linux phai tuong duong: doc BootOrder, tao
                // entry, roi `efibootmgr -o <cu>,<moi>`.
                //
                // `efibootmgr` co the exit 0 du khong co `efivarfs` ⇒ phai
                // kiem `/sys/firmware/efi/efivars` TRUOC va doi chieu entry
                // moi co thuc su xuat hien sau khi tao.
                if !std::path::Path::new("/sys/firmware/efi/efivars").exists() {
                    return Err(ExecError::Unsupported(
                        "efivarfs is not mounted — cannot write a UEFI boot entry".to_string(),
                    ));
                }
                let query = vec!["efibootmgr".to_string()];
                let before = run(&query).map_err(|s| ExecError::CommandFailed {
                    command: query.join(" "),
                    status: s,
                })?;
                let cmd = vec![
                    "efibootmgr".to_string(),
                    "-c".to_string(),
                    "-d".to_string(),
                    script.device_path.clone(),
                    "-p".to_string(),
                    partition.to_string(),
                    "-L".to_string(),
                    "SEZOY".to_string(),
                    "-l".to_string(),
                    efi.clone(),
                ];
                run(&cmd).map_err(|s| ExecError::CommandFailed {
                    command: cmd.join(" "),
                    status: s,
                })?;
                let after = run(&query).map_err(|s| ExecError::CommandFailed {
                    command: query.join(" "),
                    status: s,
                })?;
                // `efibootmgr -c` prepend entry mới. Nếu firmware không tự
                // thêm nó vào BootOrder thì phải thêm — nhưng luôn ở CUỐI.
                if let Some(order) = plan_boot_order_update(&before, &after, "SEZOY")
                    .map_err(|status| ExecError::CommandFailed {
                        command: cmd.join(" "),
                        status,
                    })?
                {
                    let set_order = vec![
                        "efibootmgr".to_string(),
                        "-o".to_string(),
                        order,
                    ];
                    run(&set_order).map_err(|s| ExecError::CommandFailed {
                        command: set_order.join(" "),
                        status: s,
                    })?;
                }
                return Ok(());
            }
            #[cfg(not(target_os = "linux"))]
            {
                // Windows: Creator chay tren **Windows full** (`OD-174`) — owner
                // chot pham vi: *"Nó chỉ hoạt động trên Windows full để ghi ổ
                // đĩa/phân vùng thôi"* — va chi **THEM MOT entry** tro volume da
                // ghi ke, dat SAU entry Windows.
                //
                // Bat bien (owner chot):
                //  1. KHONG dat `{bootmgr} path`, KHONG dua entry nao len truoc
                //     ⇒ entry mac dinh VAN la Windows.
                //  2. Chi doi `timeout` = N giay (mac dinh 3) de menu hien ra,
                //     nguoi dung chon duoc entry Creator khi Windows hong.
                //  3. Entry Creator dat SAU (`displayorder ... /addlast`).
                //  4. Can xac nhan tuong minh: `SEZOY_ALLOW_BOOT_ENTRY=1` (cham
                //     BCD cua may). Duong san pham dat bien nay vi nguoi dung da
                //     bam xac nhan tren GUI.
                //
                // Entry la `bootapp` tro THANG file EFI tren volume da chep —
                // KHONG `bcdboot` (bcdboot sinh them bootloader + entry rieng,
                // qua muc so voi yeu cau "them mot entry").
                let _ = (disk_number, partition);
                let Some(mount) = boot_entry_mount(&script.device_path) else {
                    return Err(ExecError::Unsupported(
                        "cannot determine the media mount point — refusing a blind write".to_string(),
                    ));
                };
                let timeout = (*timeout_seconds).max(1);
                rep.steps.push(format!(
                    "add Creator entry pointing to {mount}{efi} (after Windows), timeout {timeout}s"
                ));
                if dry_run {
                    return Ok(());
                }
                if std::env::var("SEZOY_ALLOW_BOOT_ENTRY").as_deref() != Ok("1") {
                    return Err(ExecError::Unsupported(
                        "writing a Windows boot entry requires SEZOY_ALLOW_BOOT_ENTRY=1".to_string(),
                    ));
                }
                // (1) Entry **firmware**: `copy {bootmgr}`.
                //
                // Windows Boot Manager CO Y khong boot image ngoai (Microsoft
                // kiem chu ky rat chat), nen entry kieu `bootapp` nam trong
                // `{bootmgr}` displayorder KHONG hien khong chay — da tra tai
                // lieu + do that trong VM. Entry firmware thi firmware hien va
                // nap duoc.
                //
                // `copy` thay vi `create`: `bcdedit /create` KHONG co loai
                // "firmware application" (`/application` chi nhan
                // bootapp/bootsector/osloader/resume/startup); `copy {bootmgr}`
                // sinh thang mot entry firmware de ta sua device/path.
                //
                // Moi lenh `bcdedit` qua `cmd /c` (bay da do o `OD-173`).
                let copy = vec![
                    "cmd".to_string(),
                    "/c".to_string(),
                    "bcdedit".to_string(),
                    "/copy".to_string(),
                    "{bootmgr}".to_string(),
                    "/d".to_string(),
                    BOOT_ENTRY_DESCRIPTION.to_string(),
                ];
                let out = run(&copy).map_err(|s| ExecError::CommandFailed {
                    command: copy.join(" "),
                    status: s,
                })?;
                let guid = boot_entry_guid(&out).ok_or_else(|| ExecError::CommandFailed {
                    command: copy.join(" "),
                    status: format!("cannot read GUID from output: {}", out.trim()),
                })?;
                // (2) Tro entry toi volume da chep + file EFI cua media. Hai lenh
                // RIENG (khong gop) de thong bao loi chi dung tham so hong.
                // `bcdedit /set` chi nhan GUID co ngoac nhon (`{...}`) — do
                // that trong VM: thieu ngoac => "The specified entry is not
                // valid". `boot_entry_guid` tra GUID tran nen boc lai o day.
                let braced = format!("{{{guid}}}");
                for args in [
                    [
                        "/set".to_string(),
                        braced.clone(),
                        "device".to_string(),
                        format!("partition={mount}"),
                    ],
                    [
                        "/set".to_string(),
                        braced.clone(),
                        "path".to_string(),
                        efi.clone(),
                    ],
                ] {
                    let mut cmd = vec!["cmd".to_string(), "/c".to_string(), "bcdedit".to_string()];
                    cmd.extend(args);
                    run(&cmd).map_err(|s| ExecError::CommandFailed {
                        command: cmd.join(" "),
                        status: s,
                    })?;
                }
                // (2b) Entry copy thua ke `resumeobject`/`default`/`displayorder`
                // cua bootmgr — de lai thi entry moi van tro Windows. Xoa, bo
                // qua loi (entry moi co the khong co truong do).
                for field in ["resumeobject", "default", "displayorder"] {
                    let cmd = vec![
                        "cmd".to_string(),
                        "/c".to_string(),
                        "bcdedit".to_string(),
                        "/deletevalue".to_string(),
                        braced.clone(),
                        field.to_string(),
                    ];
                    let _ = run(&cmd);
                }
                // (3) Firmware duyet entry, dat SAU `{bootmgr}` ⇒ Windows van
                // mac dinh. `bcdedit /set {fwbootmgr} displayorder <GUID>
                // /addlast` (khong `/addfirst`).
                let order = vec![
                    "cmd".to_string(),
                    "/c".to_string(),
                    "bcdedit".to_string(),
                    "/set".to_string(),
                    "{fwbootmgr}".to_string(),
                    "displayorder".to_string(),
                    braced.clone(),
                    "/addlast".to_string(),
                ];
                run(&order).map_err(|s| ExecError::CommandFailed {
                    command: order.join(" "),
                    status: s,
                })?;
                // (4) Menu hien N giay.
                //
                // `{fwbootmgr} timeout` dat duoc nhung firmware MOT SO (VMware,
                // do that `OD-174`) KHONG hien menu — may that co the khac.
                // `{bootmgr} timeout` (menu Windows) la cho thoi gian cho that
                // su tac dung; dat ca hai, KHONG doi entry mac dinh (`default`
                // van `{current}`).
                for args in [
                    vec![
                        "/set".to_string(),
                        "{fwbootmgr}".to_string(),
                        "timeout".to_string(),
                        timeout.to_string(),
                    ],
                    vec!["/timeout".to_string(), timeout.to_string()],
                ] {
                    let mut cmd = vec!["cmd".to_string(), "/c".to_string(), "bcdedit".to_string()];
                    cmd.extend(args);
                    run(&cmd).map_err(|s| ExecError::CommandFailed {
                        command: cmd.join(" "),
                        status: s,
                    })?;
                }
                Ok(())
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

/// Đường dẫn EFI **theo kiến trúc đích** (`OD-176`).
///
/// `OD-175` hardcode `BOOTX64.EFI` cho mọi đích — đúng với x86_64, **sai cho
/// i386** (firmware UEFI 32-bit nạp `\EFI\BOOT\BOOTIA32.EFI`) và arm64
/// (`BOOTAA64.EFI`). Tên lấy từ [`crate::TargetArch::efi_boot_name`] để **một
/// nguồn**: media ghi ra `BOOT<arch>.EFI` thì entry phải trỏ đúng file đó.
///
/// Vẫn là **hằng số kiểu UEFI device path** (dấu `\`), không phải đường dẫn OS.
pub fn boot_entry_efi_path(arch: crate::TargetArch) -> String {
    format!(r"\EFI\BOOT\{}", arch.efi_boot_name())
}

/// Thư mục EFI **riêng** cho sidecar trên host Linux (`CH-1308`).
///
/// Ghi đè `\EFI\BOOT\BOOT<arch>.EFI` trên ESP của Linux đang chạy là phá
/// boot fallback của distro (owner chốt: "phía Linux mà ghi đè là mất boot
/// linux"). Entry `efibootmgr` vì vậy trỏ thẳng vào thư mục riêng này — đo
/// VM Alpine: GRUB core nạp từ đây tự tìm `grub.cfg` cùng thư mục.
pub const SIDECAR_EFI_DIR: &str = r"\EFI\SEZOY";

/// Đường dẫn EFI của entry **sidecar Linux** theo kiến trúc đích (`CH-1308`).
pub fn boot_entry_efi_path_sidecar(arch: crate::TargetArch) -> String {
    format!(r"{SIDECAR_EFI_DIR}\{}", arch.efi_boot_name())
}

/// Tên hiển thị của entry Creator trong menu boot Windows (`OD-174`).
pub const BOOT_ENTRY_DESCRIPTION: &str = "SEZOY Bootstrap";

/// Đọc dòng `BootOrder:` do `efibootmgr` in ra (`0005,0000,0004`).
///
/// `CH-1307`: cần thứ tự **hiện có** trước khi tạo entry để đặt entry mới ở
/// cuối, giữ nguyên entry mặc định của hệ điều hành (Windows `/addlast`).
/// `None` khi output không có dòng này — caller phải coi là lỗi, không đoán.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_boot_order(output: &str) -> Option<Vec<String>> {
    let line = output
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("BootOrder:"))?;
    let rest = line.trim_start_matches("BootOrder:").trim();
    if rest.is_empty() {
        return Some(Vec::new());
    }
    Some(
        rest.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase())
            .collect(),
    )
}

/// Mã `Boot####` ở đầu một dòng của `efibootmgr` (`Boot0005* SEZOY ...`).
///
/// Bỏ qua `BootOrder:`/`BootCurrent:` vì ký tự sau `Boot` không phải hex.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_boot_id(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("Boot")?;
    let id: String = rest
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    (id.len() == 4).then(|| id.to_ascii_uppercase())
}

/// Mọi mã `Boot####` xuất hiện trong output (cả dòng entry lẫn BootOrder).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_all_boot_ids(output: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if let Some(id) = parse_boot_id(line) {
            ids.push(id);
            continue;
        }
        if let Some(order) = parse_boot_order(line) {
            ids.extend(order);
        }
    }
    ids
}

/// Các entry có nhãn `label` (`Boot0005* SEZOY ...`) do `efibootmgr` liệt kê.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn boot_ids_for_label(output: &str, label: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let id = parse_boot_id(line)?;
            line.contains(label).then_some(id)
        })
        .collect()
}

/// Chuyển `id` xuống **cuối** thứ tự, giữ nguyên thứ tự các entry còn lại.
///
/// Trả `None` khi `id` không có trong `order` — caller phải dừng, không tự thêm
/// một mã lạ vào BootOrder (firmware có thể đánh số khác).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn move_boot_entry_last(order: &[String], id: &str) -> Option<Vec<String>> {
    let want = id.to_ascii_uppercase();
    if !order.iter().any(|x| x.eq_ignore_ascii_case(&want)) {
        return None;
    }
    let mut out: Vec<String> = order
        .iter()
        .filter(|x| !x.eq_ignore_ascii_case(&want))
        .cloned()
        .collect();
    out.push(want);
    Some(out)
}

/// Quyết định thao tác BootOrder sau khi `efibootmgr -c` tạo entry mới.
///
/// Trả `Ok(Some("0000,0004,0005"))` khi phải gọi `efibootmgr -o <order>`,
/// `Ok(None)` khi entry mới đã ở cuối sẵn, `Err` khi không xác định được entry
/// mới hoặc không có dòng `BootOrder:` (không đoán, không tự bịa mã).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn plan_boot_order_update(before: &str, after: &str, label: &str) -> Result<Option<String>, String> {
    let old_ids = parse_all_boot_ids(before);
    let new_id = boot_ids_for_label(after, label)
        .into_iter()
        .find(|id| !old_ids.iter().any(|old| old.eq_ignore_ascii_case(id)))
        .ok_or_else(|| {
            format!("efibootmgr did not add a new {label} entry (efivarfs not writable?)")
        })?;
    let after_order = parse_boot_order(after).ok_or_else(|| {
        "efibootmgr printed no BootOrder line".to_string()
    })?;
    let mut with_new = after_order.clone();
    if !with_new.iter().any(|x| x.eq_ignore_ascii_case(&new_id)) {
        with_new.push(new_id.clone());
    }
    let reordered = move_boot_entry_last(&with_new, &new_id)
        .ok_or_else(|| format!("cannot move Boot{new_id} to the end of BootOrder"))?;
    Ok((reordered != after_order).then(|| reordered.join(",")))
}

/// `OD-176`: đường dẫn **file boot sector** trên volume active cho máy Legacy
/// BIOS (MBR, Win10 x32...).
///
/// Vì sao **không** dùng `\bootmgr`: file này là của Windows, ghi đè nó là
/// chạm boot của máy (owner cấm tuyệt đối). Một file riêng 512 byte:
///
/// * `bootmgr` nạp **raw 512 byte** của file, không đòi PE/EFI, không ký số
///   (đo thật `D:\sezoy-lab\od176\LEGACY_DESIGN.md`, màn hình in `SEZOY-BS DL=80
///   EXT RD-OK-SIG-OK`);
/// * rollback = `bcdedit /delete {GUID}` + `del` đúng một file — không mò.
///
/// Tên phải **đặc trưng** để `del`/kiểm tra không nhầm với file hệ thống.
pub const LEGACY_BOOTSECTOR_PATH: &str = r"\sezoy_legacy.bin";

/// `OD-176`: tên file `core.img` trên volume sidecar (Legacy BIOS).
///
/// `bootmgr` nạp `LEGACY_BOOTSECTOR_PATH` (512 B); mã boot trong đó nạp sector
/// đầu của **file này**, rồi `diskboot.S` đọc các sector còn lại theo
/// blocklist — blocklist trỏ LBA thật của file, đo bằng
/// `diskprobe::file_clusters`.
///
/// KHÔNG đặt ở `\bootmgr`/`\grldr`: đó là file của Windows/GRUB và ghi đè là
/// chạm boot của máy (owner cấm tuyệt đối).
pub const LEGACY_CORE_IMG_NAME: &str = "sezoy_grub_core.img";

/// Bóc GUID mà `bcdedit /create` in ra.
///
/// Dạng đo được: `The entry {12345678-1234-1234-1234-123456789abc} was
/// successfully created.` — GUID **luôn** nằm trong `{...}` **đầu tiên** của
/// dòng đầu; dòng sau (`The operation completed successfully.`) không chứa GUID.
/// Trả `None` khi không thấy ⇒ caller **dừng**, không đoán.
#[cfg(not(target_os = "linux"))]
pub fn boot_entry_guid(output: &str) -> Option<String> {
    let start = output.find('{')? + 1;
    let end = output[start..].find('}')? + start;
    let guid = output[start..end].trim();
    // GUID chuẩn 36 ký tự (`8-4-4-4-12`). Sai khuôn ⇒ coi như không đọc được.
    let ok = guid.len() == 36
        && guid.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    ok.then(|| guid.to_string())
}

/// Điểm gắn của **volume đích** cho boot entry (`OD-173`/`OD-174`).
///
/// Chỉ chấp nhận **ký tự ổ** (`C:`, `C:\`) — đúng dạng
/// `bcdedit /set ... device partition=X:` nhận. Mọi thứ khác trả `None`:
///
/// * đường dẫn thiết bị thô (`\\.\PhysicalDriveN`, `/dev/sdX`) — không có điểm
///   gắn;
/// * **đường dẫn sâu** (`C:\Users\...\sub`) — không phải volume, và nếu
///   `bcdedit` chạy trên đó thì là ghi BCD của máy đang chạy. Chặn ở đây là
///   chốt cuối cho đúng luật owner "không chạm boot của máy này": test chạy job
///   với volume giả (thư mục temp) phải **không** bao giờ chạm `bcdedit`.
///
/// Caller phải **từ chối** khi `None`, không đoán bừa.
#[cfg(not(target_os = "linux"))]
pub fn boot_entry_mount(device_path: &str) -> Option<String> {
    let mount = device_path.trim();
    if mount.starts_with(r"\\") || mount.starts_with("/dev/") {
        return None;
    }
    let base = mount.trim_end_matches(['\\', '/']);
    let bytes = base.as_bytes();
    // `X:` hoặc `X:\...` ĐÚNG MỘT mức — sau dấu `:` phải hết chuỗi.
    if bytes.len() != 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let sep = std::path::MAIN_SEPARATOR;
    let base = mount.trim_end_matches(['\\', '/']);
    if base.is_empty() {
        return None;
    }
    Some(format!("{base}{sep}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{plan_write, Intent, Request, Volume};
    use std::cell::RefCell;

    fn usb() -> Device {
        Device { sector_size: 0, 
            id: "USB-AAAA".into(),
            path: r"\\.\PhysicalDrive2".into(),
            size_bytes: 32 * 1024 * 1024 * 1024,
            removable: true,
            system_disk: false,
            // `CH-1307`: sidecar UEFI ghi len ESP; active de nhanh BIOS van
            // chon duoc volume nay.
            volumes: vec![Volume { free_bytes: 0, offset: 0, kind: crate::assess::PartKind::Esp, active: true, index: 0,
                mount: "E:\\".into(),
                size_bytes: 30 * 1024 * 1024 * 1024,
            }],
        }
    }

    fn sysdisk() -> Device {
        Device { sector_size: 0,
            id: "SYS-0001".into(),
            path: r"\\.\PhysicalDrive0".into(),
            size_bytes: 512 * 1024 * 1024 * 1024,
            removable: false,
            system_disk: true,
            // `CH-1301`: fixture mang type that de selector BIOS (active) chon
            // dung. `CH-1307`: sidecar UEFI chi chon ESP.
            volumes: vec![Volume { free_bytes: 0, offset: 0, kind: crate::assess::PartKind::Esp, active: true, index: 0,
                mount: "S:\\".into(),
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
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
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

    fn run_spy(spy: &Spy) -> impl Fn(&[String]) -> Result<String, String> + '_ {
        move |c: &[String]| {
            spy.cmds.borrow_mut().push(c.join(" "));
            // Tra GUID gia cho `bcdedit /create` de duong tao entry test duoc.
            Ok(
                "The entry {11111111-2222-3333-4444-555555555555} was successfully created."
                    .to_string(),
            )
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
        let noop = |_c: &[String]| Ok(String::new());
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
    /// `OD-174`: điểm gắn suy được từ đường dẫn; thiết bị thô thì **không**.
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
        // Đường dẫn SÂU không được coi là volume: sau `X:` phải hết.
        // Đây là chốt chặn test/job với volume giả chạm `bcdedit` của máy.
        assert!(
            boot_entry_mount(r"C:\Users\x\vol").is_none(),
            "duong dan sau khong phai volume — phai tu choi"
        );
        assert!(boot_entry_mount("/tmp/vol").is_none());
        assert!(boot_entry_mount(r"E:\sub").is_none());
    }

    /// `OD-173`: mặc định PHẢI từ chối — không có biến môi trường thì không ghi.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn boot_entry_is_refused_without_the_explicit_env() {
        let _guard = EnvGuard::unset("SEZOY_ALLOW_BOOT_ENTRY");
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
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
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

    #[cfg(not(target_os = "linux"))]
    #[test]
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

    /// `OD-176`: duong dan EFI theo kien truc — firmware UEFI 32-bit nap
    /// `BOOTIA32.EFI`, khong phai `BOOTX64.EFI`. Dung chung
    /// `TargetArch::efi_boot_name` nen media va entry khong the lech ten.
    #[test]
    fn boot_entry_efi_path_follows_arch() {
        use crate::TargetArch;
        assert_eq!(
            boot_entry_efi_path(TargetArch::X86_64),
            r"\EFI\BOOT\BOOTX64.EFI"
        );
        assert_eq!(
            boot_entry_efi_path(TargetArch::I386),
            r"\EFI\BOOT\BOOTIA32.EFI"
        );
        assert_eq!(
            boot_entry_efi_path(TargetArch::Aarch64),
            r"\EFI\BOOT\BOOTAA64.EFI"
        );
        // Bat bien cu giu nguyen: chi dung '\', khong '/'.
        for a in [TargetArch::X86_64, TargetArch::I386, TargetArch::Aarch64] {
            assert!(!boot_entry_efi_path(a).contains('/'));
        }
    }

    /// `CH-1308`: entry sidecar Linux trỏ thư mục riêng `/EFI/SEZOY` theo
    /// kiến trúc — không bao giờ vào fallback `/EFI/BOOT` của distro.
    #[test]
    fn boot_entry_efi_path_sidecar_uses_private_dir() {
        use crate::TargetArch;
        assert_eq!(
            boot_entry_efi_path_sidecar(TargetArch::X86_64),
            r"\EFI\SEZOY\BOOTX64.EFI"
        );
        assert_eq!(
            boot_entry_efi_path_sidecar(TargetArch::I386),
            r"\EFI\SEZOY\BOOTIA32.EFI"
        );
        assert_eq!(
            boot_entry_efi_path_sidecar(TargetArch::Aarch64),
            r"\EFI\SEZOY\BOOTAA64.EFI"
        );
        for a in [TargetArch::X86_64, TargetArch::I386, TargetArch::Aarch64] {
            assert!(!boot_entry_efi_path_sidecar(a).contains('/'));
            assert!(!boot_entry_efi_path_sidecar(a).contains("BOOT\\"));
        }
    }

    // ---------------- `OD-174`: them MOT entry, Windows van mac dinh ----------

    fn script_sidecar_mount(mount: &str, timeout: u32) -> WriteScript {
        let mut d = usb();
        d.path = mount.to_string();
        let p = plan_write(&Request {
            device: d.clone(),
            intent: Intent::Sidecar,
            allow_system_disk_sidecar: true,
            is_admin: true,
            confirmations: 0,
            payload_bytes: 4 * 1024 * 1024,
            boot_timeout_seconds: timeout,
            arch: None,
            firmware: None,
        })
        .expect("Sidecar tren volume cho qua");
        crate::writer::build_script(&p, &d, &files()).expect("phai dung duoc")
    }

    /// **Bất biến owner chốt (`OD-174`).** Bốn điều kiện, ghim từng lệnh:
    ///
    /// 1. Có `bcdedit /create ... /application bootapp` (một entry mới).
    /// 2. Có `device partition=E:\` và `path \EFI\BOOT\BOOTX64.EFI` — trỏ vào
    ///    **volume media**, không trỏ Windows.
    /// 3. Có `{bootmgr} displayorder {GUID} /addlast` — đặt SAU Windows.
    /// 4. Có `/timeout <N>` lấy từ GUI.
    ///
    /// Và **cấm tuyệt đối** hai thứ sẽ đụng boot Windows: `{bootmgr} path ...`
    /// và `/addfirst`.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn boot_entry_adds_one_trailing_entry_and_never_touches_windows() {
        let _guard = EnvGuard::set("SEZOY_ALLOW_BOOT_ENTRY", "1");
        let spy = Spy::default();
        let s = script_sidecar_mount("E:\\", 7);
        let probe = || {
            let mut d = usb();
            d.path = "E:\\".into();
            Some(d)
        };
        // `bcdedit /create` in GUID ra stdout — runner gia phai tra dung dang.
        let run = |c: &[String]| -> Result<String, String> {
            spy.cmds.borrow_mut().push(c.join(" "));
            Ok(
                "The entry {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} was successfully created."
                    .to_string(),
            )
        };
        let write = |_d: &str, _n: u64| Ok(());
        execute(&s, &probe, &run, &write, false).expect("phai xong");

        let cmds = spy.cmds.borrow();
        let joined = cmds.join("\n");
        // Entry FIRMWARE (`copy {bootmgr}`), khong phai `bootapp` trong
        // `{bootmgr}` — Windows Boot Manager khong boot image ngoai.
        assert!(
            joined.contains("bcdedit /copy {bootmgr} /d SEZOY Bootstrap"),
            "phai copy {{bootmgr}} thanh mot entry firmware:\n{joined}"
        );
        assert!(
            joined.contains("/set {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} device partition=E:\\"),
            "entry phai tro volume media, khong tro Windows:\n{joined}"
        );
        assert!(
            joined.contains(
                "/set {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} path \\EFI\\BOOT\\BOOTX64.EFI"
            ),
            "entry phai tro file EFI cua media:\n{joined}"
        );
        assert!(
            joined.contains(
                "/set {fwbootmgr} displayorder {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} /addlast"
            ),
            "entry phai dat SAU {{bootmgr}} trong firmware (/addlast):\n{joined}"
        );
        // `{fwbootmgr} timeout` cho menu firmware + `/timeout` cho menu Windows.
        assert!(
            joined.contains("/set {fwbootmgr} timeout 7"),
            "phai dat timeout firmware:\n{joined}"
        );
        assert!(
            joined.contains("bcdedit /timeout 7"),
            "phai dat timeout menu Windows:\n{joined}"
        );

        // Cấm: hai lệnh này sẽ đổi boot mặc định / ghi đè Windows Boot Manager.
        assert!(
            !joined.contains("/addfirst"),
            "KHONG duoc dua entry len truoc:\n{joined}"
        );
        assert!(
            !joined.contains("{bootmgr} path"),
            "KHONG duoc dat {{{{bootmgr}}}} path (ghi de Windows Boot Manager):\n{joined}"
        );
        // Entry copy thua ke `resumeobject` van tro Windows — phai bi xoa.
        assert!(
            joined.contains("/deletevalue {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} resumeobject"),
            "phai xoa resumeobject thua ke:\n{joined}"
        );
    }

    /// Không có GUID ⇒ **dừng**, không được coi "tạo xong" rồi đi tiếp ghi bừa.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn boot_entry_aborts_when_create_prints_no_guid() {
        let _guard = EnvGuard::set("SEZOY_ALLOW_BOOT_ENTRY", "1");
        let spy = Spy::default();
        let s = script_sidecar_mount("E:\\", 3);
        let probe = || {
            let mut d = usb();
            d.path = "E:\\".into();
            Some(d)
        };
        let run = |c: &[String]| -> Result<String, String> {
            spy.cmds.borrow_mut().push(c.join(" "));
            Ok("The operation completed successfully.".to_string())
        };
        let write = |_d: &str, _n: u64| Ok(());
        let e = execute(&s, &probe, &run, &write, false).unwrap_err();
        assert!(e.to_string().contains("GUID"), "{e}");
        // Không được chạy bước `displayorder`/`timeout` khi chưa có GUID.
        let joined = spy.cmds.borrow().join("\n");
        assert!(!joined.contains("displayorder"), "{joined}");
        assert!(!joined.contains("/timeout"), "{joined}");
    }

    /// `boot_entry_guid` chấp nhận dạng `bcdedit` in ra và **từ chối** chuỗi
    /// rác — sai khuôn GUID thì trả `None` (không đoán).
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn boot_entry_guid_parses_only_a_real_guid() {
        let ok = "The entry {03d45432-ee49-11f1-bdc7-000c298c5586} was successfully created.";
        assert_eq!(
            boot_entry_guid(ok).as_deref(),
            Some("03d45432-ee49-11f1-bdc7-000c298c5586")
        );
        assert!(boot_entry_guid("The operation completed successfully.").is_none());
        assert!(boot_entry_guid("The entry {not-a-guid} was created.").is_none());
        assert!(boot_entry_guid("").is_none());
    }

    /// Biến môi trường là **toàn tiến trình** còn `cargo test` chạy test
    /// song song ⇒ mọi test chạm `SEZOY_ALLOW_BOOT_ENTRY` phải đi qua khoá này,
    /// nếu không test này bật cờ trong lúc test kia đang kiểm "thiếu cờ thì
    /// từ chối" (hồi quy đã gặp).
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Giữ khoá + đặt biến, **trả lại như cũ** kể cả khi panic.
    struct EnvGuard {
        key: &'static str,
        old: Option<String>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl EnvGuard {
        fn set(key: &'static str, val: &str) -> Self {
            let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let old = std::env::var(key).ok();
            std::env::set_var(key, val);
            Self {
                key,
                old,
                _lock: lock,
            }
        }

        fn unset(key: &'static str) -> Self {
            let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let old = std::env::var(key).ok();
            std::env::remove_var(key);
            Self {
                key,
                old,
                _lock: lock,
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.old {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    // --------------- `OD-176`: entry Legacy BIOS (bootsector) ------------------

    fn script_sidecar_bios(mount: &str, timeout: u32) -> WriteScript {
        let mut d = usb();
        d.path = mount.to_string();
        let p = plan_write(&Request {
            device: d.clone(),
            intent: Intent::Sidecar,
            allow_system_disk_sidecar: true,
            is_admin: true,
            confirmations: 0,
            payload_bytes: 4 * 1024 * 1024,
            boot_timeout_seconds: timeout,
            arch: Some(crate::TargetArch::I386),
            firmware: Some(crate::bootplan::Firmware::Bios),
        })
        .expect("Sidecar tren volume cho qua");
        crate::writer::build_script(&p, &d, &files()).expect("phai dung duoc")
    }

    /// **Bất biến owner (`OD-176`) trên máy Legacy BIOS/MBR.**
    ///
    /// 1. Có `bcdedit /create /application bootsector` (đo thật VM Win10 x32).
    /// 2. `device partition=E:\` + `path \sezoy_legacy.bin` — volume media,
    ///    **không** `\bootmgr` (không chạm file boot của Windows).
    /// 3. `{bootmgr} displayorder {GUID} /addlast` — SAU Windows.
    /// 4. `/timeout <N>`.
    ///
    /// Cấm: `{fwbootmgr}` (BIOS không có), `/addfirst`, `{bootmgr} path`,
    /// `bootsequence` (one-shot đổi lần boot kế của máy người dùng), `default`.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn boot_entry_legacy_bios_uses_bootsector_and_leaves_windows_default() {
        let _guard = EnvGuard::set("SEZOY_ALLOW_BOOT_ENTRY", "1");
        let spy = Spy::default();
        let s = script_sidecar_bios("E:\\", 5);
        let probe = || {
            let mut d = usb();
            d.path = "E:\\".into();
            Some(d)
        };
        let run = |c: &[String]| -> Result<String, String> {
            spy.cmds.borrow_mut().push(c.join(" "));
            Ok(
                "The entry {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} was successfully created."
                    .to_string(),
            )
        };
        let write = |_d: &str, _n: u64| Ok(());
        execute(&s, &probe, &run, &write, false).expect("phai xong");

        let joined = spy.cmds.borrow().join("\n");
        assert!(
            joined.contains("bcdedit /create /application bootsector /d SEZOY Bootstrap"),
            "Legacy phai tao entry bootsector:\n{joined}"
        );
        assert!(
            joined.contains("/set {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} device partition=E:\\"),
            "entry tro volume media:\n{joined}"
        );
        assert!(
            joined.contains("/set {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} path \\sezoy_legacy.bin"),
            "entry tro file boot sector rieng (KHONG \\bootmgr):\n{joined}"
        );
        assert!(
            joined.contains(
                "/set {bootmgr} displayorder {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} /addlast"
            ),
            "entry dat SAU Windows trong {{bootmgr}}:\n{joined}"
        );
        assert!(
            joined.contains("bcdedit /timeout 5"),
            "phai dat timeout menu:\n{joined}"
        );
        // Cấm — BIOS không có menu firmware; các lệnh này đổi boot người dùng.
        for xau in [
            "{fwbootmgr}",
            "/addfirst",
            "{bootmgr} path",
            "bootsequence",
            "/set {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} default",
        ] {
            assert!(!joined.contains(xau), "KHONG duoc chua `{xau}`:\n{joined}");
        }
        // UEFI path không được lọt sang nhánh Legacy.
        assert!(!joined.contains("BOOTIA32.EFI"), "{joined}");
        assert!(!joined.contains("copy {bootmgr}"), "{joined}");
    }

    /// Thiếu file boot sector ⇒ **dừng trước khi** tạo entry: một mục menu trỏ
    /// file không tồn tại là boot hỏng, không phải "gần đúng".
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn boot_entry_legacy_bios_refuses_when_bootsector_file_missing() {
        let _guard = EnvGuard::set("SEZOY_ALLOW_BOOT_ENTRY", "1");
        let spy = Spy::default();
        let s = script_sidecar_bios("E:\\", 3);
        let probe = || {
            let mut d = usb();
            d.path = "E:\\".into();
            Some(d)
        };
        let run = |c: &[String]| -> Result<String, String> {
            spy.cmds.borrow_mut().push(c.join(" "));
            if c.first().map(String::as_str) == Some("cmd") && c.iter().any(|a| a == "exist") {
                return Err("file khong ton tai".to_string());
            }
            Ok(
                "The entry {AAAABBBB-CCCC-DDDD-EEEE-FFFF00001111} was successfully created."
                    .to_string(),
            )
        };
        let write = |_d: &str, _n: u64| Ok(());
        let e = execute(&s, &probe, &run, &write, false).unwrap_err();
        assert!(e.to_string().contains("boot-sector"), "{e}");
        let joined = spy.cmds.borrow().join("\n");
        assert!(
            !joined.contains("/create"),
            "khong duoc tao entry:\n{joined}"
        );
    }

    /// Hằng số đường dẫn: dấu `\` đầu, không `/`, **không** là `\bootmgr`.
    #[test]
    fn legacy_bootsector_path_is_private_and_windows_style() {
        assert!(LEGACY_BOOTSECTOR_PATH.starts_with('\\'));
        assert!(!LEGACY_BOOTSECTOR_PATH.contains('/'));
        assert_ne!(LEGACY_BOOTSECTOR_PATH, r"\bootmgr");
        assert_ne!(LEGACY_BOOTSECTOR_PATH, r"\ntldr");
        assert!(
            LEGACY_BOOTSECTOR_PATH.ends_with(".bin"),
            "phai la file rieng de rollback bang del: {LEGACY_BOOTSECTOR_PATH}"
        );
    }

    // ---------------- CH-1307: thứ tự BootOrder của efibootmgr ----------------

    const EFIBOOTMGR_OUT: &str = "\
BootCurrent: 0000
Timeout: 1 seconds
BootOrder: 0005,0000,0004
Boot0000* Windows Boot Manager\tHD(1,GPT,aaaa,0x800,0x100000)/File(\\EFI\\Microsoft\\Boot\\bootmgfw.efi)
Boot0004* UEFI: Built-in EFI Shell\tVenMedia(bbb)
Boot0005* SEZOY\tHD(1,GPT,aaaa,0x800,0x100000)/File(\\EFI\\BOOT\\BOOTX64.EFI)
";

    #[test]
    fn parse_boot_order_reads_and_normalizes_ids() {
        let order = parse_boot_order(EFIBOOTMGR_OUT).expect("phai doc duoc BootOrder");
        assert_eq!(order, vec!["0005", "0000", "0004"]);
        assert_eq!(parse_boot_order("Timeout: 1\n"), None);
        assert_eq!(
            parse_boot_order("BootOrder: \n").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn boot_ids_for_label_ignores_bootorder_and_other_entries() {
        let ids = boot_ids_for_label(EFIBOOTMGR_OUT, "SEZOY");
        assert_eq!(ids, vec!["0005"]);
    }

    #[test]
    fn move_boot_entry_last_preserves_the_os_default() {
        let order = vec![
            "0005".to_string(),
            "0000".to_string(),
            "0004".to_string(),
        ];
        let got = move_boot_entry_last(&order, "0005").unwrap();
        assert_eq!(got, vec!["0000", "0004", "0005"]);
        assert_eq!(got.first().map(String::as_str), Some("0000"));
        assert_eq!(move_boot_entry_last(&order, "FFFF"), None);
    }

    #[test]
    fn parse_all_boot_ids_finds_entries_and_order() {
        let ids = parse_all_boot_ids(EFIBOOTMGR_OUT);
        for want in ["0000", "0004", "0005"] {
            assert!(ids.iter().any(|x| x == want), "thieu {want}: {ids:?}");
        }
    }

    const EFIBOOTMGR_BEFORE: &str = "\
BootCurrent: 0000
Timeout: 1 seconds
BootOrder: 0000,0004
Boot0000* Windows Boot Manager\tHD(1,GPT,aaaa,0x800,0x100000)/File(\\EFI\\Microsoft\\Boot\\bootmgfw.efi)
Boot0004* UEFI: Built-in EFI Shell\tVenMedia(bbb)
";

    #[test]
    fn plan_boot_order_update_moves_a_prepended_entry_to_the_end() {
        // `efibootmgr -c` prepend 0005; OS default 0000 phai con dau.
        let got = plan_boot_order_update(EFIBOOTMGR_BEFORE, EFIBOOTMGR_OUT, "SEZOY")
            .expect("phai tinh duoc order");
        assert_eq!(got.as_deref(), Some("0000,0004,0005"));
    }

    #[test]
    fn plan_boot_order_update_appends_when_firmware_omits_new_entry() {
        let after = "\
BootOrder: 0000,0004
Boot0000* Windows Boot Manager\tHD(1,GPT,aaaa,0x800,0x100000)/File(\\EFI\\Microsoft\\Boot\\bootmgfw.efi)
Boot0004* UEFI: Built-in EFI Shell\tVenMedia(bbb)
Boot0005* SEZOY\tHD(1,GPT,aaaa,0x800,0x100000)/File(\\EFI\\BOOT\\BOOTX64.EFI)
";
        let got = plan_boot_order_update(EFIBOOTMGR_BEFORE, after, "SEZOY").unwrap();
        assert_eq!(got.as_deref(), Some("0000,0004,0005"));
    }

    #[test]
    fn plan_boot_order_update_skips_reorder_when_new_entry_is_already_last() {
        let after = "\
BootOrder: 0000,0004,0005
Boot0000* Windows Boot Manager\tHD(1,GPT,aaaa,0x800,0x100000)/File(\\EFI\\Microsoft\\Boot\\bootmgfw.efi)
Boot0004* UEFI: Built-in EFI Shell\tVenMedia(bbb)
Boot0005* SEZOY\tHD(1,GPT,aaaa,0x800,0x100000)/File(\\EFI\\BOOT\\BOOTX64.EFI)
";
        let got = plan_boot_order_update(EFIBOOTMGR_BEFORE, after, "SEZOY").unwrap();
        assert_eq!(got, None);
    }

    #[test]
    fn plan_boot_order_update_rejects_missing_new_entry() {
        // `efibootmgr -c` exit 0 nhung khong ghi duoc efivarfs => khong co
        // entry moi; khong duoc im lang coi la thanh cong.
        let err = plan_boot_order_update(EFIBOOTMGR_BEFORE, EFIBOOTMGR_BEFORE, "SEZOY")
            .unwrap_err();
        assert!(err.contains("did not add a new SEZOY entry"), "{err}");
        // Co entry nhung thieu BootOrder => cung tu choi.
        let no_order = "\
Boot0005* SEZOY\tHD(1,GPT,aaaa,0x800,0x100000)/File(\\EFI\\BOOT\\BOOTX64.EFI)
";
        let err = plan_boot_order_update(EFIBOOTMGR_BEFORE, no_order, "SEZOY").unwrap_err();
        assert!(err.contains("no BootOrder line"), "{err}");
    }
}
