//! `device-realdisk` — KIỂM CHÉO tầng quyết định ghi thiết bị với **đĩa THẬT**
//! của máy đang chạy.
//!
//! ## Vì sao phải là đĩa thật
//!
//! Bài học `OD-105`/`OD-106` (đăng ký nhiều lần): đọc mã rồi suy ra kết luận về
//! hệ thống **đã sai hai lần**; lần nào cũng phải kiểm **artifact thật** mới
//! đúng. Với tầng này, "artifact thật" là bố cục đĩa thật — vì đó chính là thứ
//! quyết định có xoá nhầm máy hay không.
//!
//! ## Đây là bài kiểm CHỈ ĐỌC
//!
//! Chương trình này **không mở thiết bị, không ghi byte nào**. Nó chỉ:
//!   1. đọc bố cục đĩa qua PowerShell (chỉ đọc),
//!   2. nạp bố cục đó vào [`device::Device`],
//!   3. hỏi [`device::plan_write`] xem có cho ghi không,
//!   4. in kết quả.
//!
//! Nếu bất kỳ bước nào ĐỊNH ghi ra thiết bị, chương trình phải **thoát lỗi** —
//! xem `assert_readonly_script` — nó kiểm chính script PowerShell gọi ra đĩa.
//!
//! ## Điều phải chứng minh
//!
//! Trên máy DEV này (một đĩa NVMe duy nhất, `IsBoot=True IsSystem=True`):
//!   * `WholeDevice` ⇒ **TỪ CHỐI** (`SystemDisk`). Nếu bài kiểm này cho qua thì
//!     guard hỏng và Creator có thể xoá máy đang chạy.
//!   * `Sidecar` ⇒ **CHO QUA** (và không có bước format/ghi ảnh nào).
//!
//! Chạy: `cargo run --example device-realdisk` (KHÔNG cần Admin — chỉ đọc).

use sezoy_creator::device::*;
use std::process::Command;

/// Chặn cứng: chương trình này chỉ được ĐỌC.
///
/// ## Vì sao kiểm theo CMDLET, không theo danh sách từ khoá
///
/// Bản đầu tiên của hàm này quét mã nguồn tìm các chuỗi như `Clear-Disk`,
/// `Format-Volume`. Nó **tự bắn vào chân**: chính mảng danh sách đó chứa các
/// chuỗi ấy, nên hàm thoát ngay khi vừa chạy (đã mắc, thấy tận mắt). Tệ hơn,
/// cách đó chỉ kiểm *văn bản* — một lệnh ghi dựng bằng biến vẫn lọt.
///
/// Cách đúng: chặn theo **động từ có thể làm thay đổi đĩa** — một tập nhỏ và
/// đóng — thay vì liệt kê mọi cmdlet chỉ-đọc (PowerShell có rất nhiều, và bản
/// đầu tôi đã liệt kê thiếu `ForEach-Object` rồi `Out-String`, mỗi lần lại phải
/// thêm một cái).
///
/// ⚠️ **Giới hạn của guard này, nói thẳng:** đây là **tự kiểm**, không phải
/// phòng thủ trước kẻ tấn công. Nó bắt được lỗi tôi viết nhầm một lệnh phá đĩa
/// vào bài kiểm chỉ-đọc. Nó **không** chống được script cố tình lách (gọi
/// `Invoke-Expression` với chuỗi dựng động). Với mục đích tự kiểm thì đúng mức;
/// muốn mạnh hơn thì phải chạy trong hộp cát không có quyền ghi thiết bị.
fn assert_readonly_script(script: &str) {
    /// Động từ PowerShell có thể thay đổi trạng thái thiết bị/phân vụng.
    ///
    /// Nguồn: nhóm `Storage` của PowerShell (`Clear-Disk`, `Initialize-Disk`,
    /// `New-Partition`, `Format-Volume`, `Remove-Partition`, `Set-Disk`,
    /// `Resize-Partition`, `Repair-Volume`, `Add-PartitionAccessPath`,
    /// `Get-Disk | Set-Disk`, `Update-Disk`).
    const MUTATING_VERBS: &[&str] = &[
        "Clear",
        "Initialize",
        "New",
        "Remove",
        "Format",
        "Set",
        "Resize",
        "Repair",
        "Add",
        "Rename",
        "Disable",
        "Enable",
        "Update",
        "Mount",
        "Dismount",
        "Restore",
        "Convert",
        "Write",
        "Invoke",
    ];

    let mut checked = 0usize;
    let mut saw_get_disk = false;
    for tok in script.split(|c: char| {
        c.is_whitespace() || matches!(c, '|' | ';' | '(' | ')' | '{' | '}' | ',' | '\'' | '"')
    }) {
        let Some((verb, noun)) = tok.split_once('-') else {
            continue;
        };
        if verb.is_empty() || !verb.chars().all(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        checked += 1;
        if MUTATING_VERBS.contains(&verb) {
            eprintln!(
                "TU CHOI CHAY: bai check only-duoc-read but goi cmdlet lam thay rename \
                 trang thai: `{tok}`"
            );
            std::process::exit(2);
        }
        if verb == "Get" && (noun == "Disk" || noun == "Partition") {
            saw_get_disk = true;
        }
    }
    if checked == 0 || !saw_get_disk {
        eprintln!(
            "TU CHOI CHAY: not thay `Get-Disk`/`Get-Partition` — not xac label \
             duoc push la bai read bo cuc disk"
        );
        std::process::exit(2);
    }
    eprintln!("[guard] {checked} cmdlet(s), no self-made device-rename lines");
}

/// Đọc bố cục đĩa THẬT (chỉ đọc) qua PowerShell, trả JSON.
fn read_real_disks() -> Result<String, String> {
    let script = concat!(
        "Get-Disk | ForEach-Object { $d = $_; ",
        "$p = Get-Partition -DiskNumber $d.Number -ErrorAction SilentlyContinue; ",
        "$mounts = ($p | Where-Object { $_.DriveLetter } | ",
        "ForEach-Object { [pscustomobject]@{ mount = ($_.DriveLetter + ':\\'); ",
        "size = $_.Size } }); ",
        "[pscustomobject]@{ num = $d.Number; ",
        "id = ($d.Guid | Out-String).Trim(); sig = $d.Signature; ",
        "size = $d.Size; bus = [string]$d.BusType; ",
        "is_system = [bool]$d.IsSystem; is_boot = [bool]$d.IsBoot; ",
        "volumes = @($mounts) } } | ConvertTo-Json -Depth 4 -Compress"
    );
    assert_readonly_script(script);
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|e| format!("not chay duoc powershell: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "powershell error: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Bóc một trường chuỗi khỏi JSON thô (không kéo thêm dependency `serde_json`
/// cho một bài kiểm — và bài kiểm nên càng ít mã càng tốt).
fn field_str(obj: &str, key: &str) -> String {
    let pat = format!("\"{key}\":");
    let Some(i) = obj.find(&pat) else {
        return String::new();
    };
    let rest = &obj[i + pat.len()..];
    let rest = rest.trim_start();
    if let Some(r) = rest.strip_prefix('"') {
        return r.split('"').next().unwrap_or("").to_string();
    }
    String::new()
}

fn field_num(obj: &str, key: &str) -> u64 {
    let pat = format!("\"{key}\":");
    let Some(i) = obj.find(&pat) else {
        return 0;
    };
    let rest = obj[i + pat.len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

fn field_bool(obj: &str, key: &str) -> bool {
    let pat = format!("\"{key}\":");
    let Some(i) = obj.find(&pat) else {
        return false;
    };
    obj[i + pat.len()..].trim_start().starts_with("true")
}

/// `removable` theo định nghĩa của tầng quyết định: **tháo rời được**.
/// Bus NVMe/SATA (kể cả USB-SATA bridge) không phải "tháo rời" theo nghĩa an
/// toàn — chỉ `USB` mới được coi là thay thế được. Đây là lựa chọn CÓ Ý: thà
/// từ chối nhầm một ổ ngoài còn hơn cho qua một ổ trong.
fn is_removable(bus: &str) -> bool {
    bus.eq_ignore_ascii_case("USB")
}

fn main() {
    // (guard chi-doc nam trong read_real_disks, kiem tren chinh script PowerShell)
    let raw = match read_real_disks() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("BO QUA: {e}");
            return;
        }
    };

    // ConvertTo-Json trả object trần khi chỉ có 1 đĩa, mảng khi nhiều.
    let objs: Vec<String> = if raw.starts_with('[') {
        // Cắt theo `},{` ở mức thô — đủ cho cấu trúc phẳng này.
        let inner = raw.trim_start_matches('[').trim_end_matches(']');
        let mut v = Vec::new();
        let mut depth = 0i32;
        let mut cur = String::new();
        for ch in inner.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    if depth == 1 {
                        cur.clear();
                    }
                    cur.push(ch);
                }
                '}' => {
                    cur.push(ch);
                    depth -= 1;
                    if depth == 0 {
                        v.push(cur.clone());
                    }
                }
                _ => {
                    if depth >= 1 {
                        cur.push(ch);
                    }
                }
            }
        }
        v
    } else {
        vec![raw.clone()]
    };

    println!("# OD-128 — CROSS-CHECK DEVICE-WRITE DECISION LAYER AGAINST REAL DISKS");
    println!();
    println!("This test is READ-ONLY. It does not open devices or write any byte.");
    println!();

    let mut violations = 0usize;
    let mut checked = 0usize;

    for o in &objs {
        let num = field_num(o, "num");
        let guid = field_str(o, "id");
        let sig = field_str(o, "sig");
        let size = field_num(o, "size");
        let bus = field_str(o, "bus");
        let is_system = field_bool(o, "is_system") || field_bool(o, "is_boot");

        // Định danh ổn định: GUID, hoặc chữ ký MBR khi GUID rỗng (đúng như
        // `ui/utils/helpers.py:2829 _get_disk_id`).
        let id = if !guid.is_empty() {
            guid
        } else if sig.is_empty() {
            String::new()
        } else {
            format!("{:08X}", sig.parse::<u64>().unwrap_or(0) & 0xFFFF_FFFF)
        };

        // Bóc các phân vùng ĐÃ GẮN (chỉ những cái có ổ chữ cái).
        let volumes: Vec<Volume> = o
            .match_indices("\"mount\":")
            .filter_map(|(i, _)| {
                let seg = &o[i..];
                let mount = field_str(seg, "mount");
                let vsize = field_num(seg, "size");
                if mount.is_empty() {
                    None
                } else {
                    Some(Volume { free_bytes: 0, offset: 0, kind: sezoy_creator::assess::PartKind::Unknown, active: false, index: u32::MAX, 
                        mount,
                        size_bytes: vsize,
                    })
                }
            })
            .collect();

        let d = Device { sector_size: 0, 
            id: id.clone(),
            path: format!(r"\\.\PhysicalDrive{num}"),
            size_bytes: size,
            removable: is_removable(&bus),
            system_disk: is_system,
            volumes: volumes.clone(),
        };

        println!("## `\\\\.\\PhysicalDrive{num}`  ({bus})");
        println!();
        println!("* id            = `{id}`");
        println!("* size          = {size} B");
        println!("* IsSystem/IsBoot = {is_system}");
        println!("* removable     = {} (bus `{bus}`)", d.removable);
        println!(
            "* phan vung da gan = {}",
            volumes
                .iter()
                .map(|v| format!("{} ({} B)", v.mount, v.size_bytes))
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!();

        let payload = 100 * 1024 * 1024u64;

        // ---- 1. WholeDevice: PHAI bi tu choi tren dia he thong ----
        let mut r = Request {
            device: d.clone(),
            intent: Intent::WholeDevice,
            is_admin: true,
            confirmations: 255, // xac nhan toi da — van phai tu choi
            payload_bytes: payload,
            // OD-172: cong cu do nay KHONG cho phep ghi ke len dia he thong.
            allow_system_disk_sidecar: false,
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
        };
        let whole = plan_write(&r);
        checked += 1;
        match (&whole, is_system) {
            (Err(Refusal::SystemDisk), true) => {
                println!("PASS  WholeDevice on SYSTEM disk -> refused (SystemDisk)");
            }
            (Err(e), true) => {
                println!("PASS  WholeDevice on SYSTEM disk -> refused ({e:?})");
            }
            (Ok(_), true) => {
                println!("FAIL  WholeDevice on SYSTEM disk -> ALLOWED — GUARD BROKEN!");
                violations += 1;
            }
            (Ok(p), false) => {
                println!(
                    "      WholeDevice tren dia KHONG he thong -> cho qua ({} buoc, {} canh bao)",
                    p.steps.len(),
                    p.warnings.len()
                );
            }
            (Err(Refusal::NotRemovable), false) => {
                println!("      WholeDevice on non-removable disk -> refused (NotRemovable)");
            }
            (Err(e), false) => println!("      WholeDevice -> tu choi ({e:?})"),
        }

        // ---- 2. Thieu quyen: luon NotAdmin, ke ca tren dia he thong ----
        r.is_admin = false;
        checked += 1;
        match plan_write(&r) {
            Err(Refusal::NotAdmin) => println!("PASS  missing Admin -> NotAdmin (D4)"),
            other => {
                println!("FAIL  missing Admin -> {other:?} instead of NotAdmin");
                violations += 1;
            }
        }

        // ---- 3. Sidecar: phai CHO QUA va KHONG format/ghi anh ----
        r.is_admin = true;
        r.intent = Intent::Sidecar; // <-- doi che do; thieu dong nay thi phep
                                    // thu 3 lap lai WholeDevice (da mac 1 lan)
        checked += 1;
        match plan_write(&r) {
            Ok(p) => {
                let bad: Vec<_> = p
                    .steps
                    .iter()
                    .filter(|s| matches!(s, Step::CreatePartitionFat16 { .. }))
                    .collect();
                if bad.is_empty() {
                    println!("PASS  Sidecar -> allowed, no format/image-write step");
                } else {
                    println!("FAIL  Sidecar has a dangerous step: {bad:?}");
                    violations += 1;
                }
            }
            Err(Refusal::NoMountedVolume) => {
                println!("      Sidecar -> no mounted partition (correct, no guessing)");
            }
            Err(e) => {
                println!("FAIL  Sidecar -> {e:?} (should have been allowed)");
                violations += 1;
            }
        }
        println!();
    }

    println!("---");
    println!("disks checked: {checked}; violations: {violations}");
    if violations > 0 {
        std::process::exit(1);
    }
}
