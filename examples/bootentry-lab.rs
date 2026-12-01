//! `examples/bootentry-lab.rs` — đo đường **boot entry của `Sidecar`** trên một
//! BCD store **giả lập** (`OD-173`).
//!
//! # Vì sao là BCD giả lập, không phải BCD thật
//!
//! `bcdedit` sửa BCD store. Trỏ nó vào BCD của máy đang chạy là chạm vào boot
//! của chính máy đó — luật owner (`OD-172`) cấm tuyệt đối. Vì vậy công cụ này:
//!
//! 1. Nhận một file `BCD` mẫu (trích từ WIM WinRE bằng `7z e`) làm **store của
//!    media** — đúng bối cảnh Sidecar: store nằm trên media, không phải máy host.
//! 2. Chỉ gọi `bcdedit /store <file>` — **không bao giờ** gọi `bcdedit` trần.
//! 3. Đọc lại để chứng minh entry đã ghi.
//!
//! # Chạy
//!
//! ```text
//! bash run.sh ex bootentry-lab /tmp/bcdx/BCD
//! ```
//!
//! Không có `--apply` thì chỉ đo **dry-run** (in đúng lệnh sẽ chạy).

use std::process::Command;

const EFI_PATH: &str = r"\EFI\BOOT\BOOTX64.EFI";

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(store) = args.first() else {
        eprintln!("dung: bootentry-lab <BCD-store> [--apply]");
        return std::process::ExitCode::from(2);
    };
    let apply = args.iter().any(|a| a == "--apply");
    if !std::path::Path::new(store).is_file() {
        eprintln!("Khong thay BCD store: {store}");
        return std::process::ExitCode::from(2);
    }

    println!("## BCD store (cua MEDIA, khong phai cua may)");
    println!("   {store}");

    // (1) Doc truoc — chung minh store hop le.
    print!("## truoc: ");
    match bcd(store, &["/enum", "{bootmgr}"]) {
        Ok(o) => println!("{} dong", o.lines().count()),
        Err(e) => {
            eprintln!("KHONG DOC DUOC store: {e}");
            return std::process::ExitCode::from(1);
        }
    }

    // (2) Lenh se chay — LUON co `/store`.
    // KHONG dua `/store` vao day: `bcd()` tu chen `/store <store>` (xem duoi).
    let cmd = [
        "/set".to_string(),
        "{bootmgr}".to_string(),
        "path".to_string(),
        EFI_PATH.to_string(),
    ];
    println!("## lenh: bcdedit {cmd:?}");
    if !apply {
        println!("## dry-run: chua chay (them --apply de ghi vao STORE NAY)");
        return std::process::ExitCode::SUCCESS;
    }

    // (3) Ghi.
    let a: Vec<&str> = cmd.iter().map(String::as_str).collect();
    if let Err(e) = bcd(store, &a) {
        eprintln!("ghi that bai: {e}");
        return std::process::ExitCode::from(1);
    }

    // (4) Doc lai — bang chung thuc su doi.
    match bcd(store, &["/enum", "{bootmgr}"]) {
        Ok(o) if o.to_ascii_lowercase().contains("path") => {
            let line = o
                .lines()
                .find(|l| l.to_ascii_lowercase().contains("path"))
                .unwrap_or("");
            println!("## PASS — sau khi ghi: {}", line.trim());
            std::process::ExitCode::SUCCESS
        }
        Ok(o) => {
            eprintln!("KHONG thay dong `path` sau khi ghi:\n{o}");
            std::process::ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("doc lai that bai: {e}");
            std::process::ExitCode::from(1)
        }
    }
}

/// Gọi `bcdedit /store <store> ...`.
///
/// ⚠️ **Phải đi qua `cmd /c`.** Đo thật 2026-12-01: gọi `CreateProcess` với
/// `["/store", ...]` thì `bcdedit` báo `Invalid command line switch: /store`
/// (argv0-relative), còn đi qua `cmd /c` thì chạy. Đây là hành vi của chính
/// `bcdedit`, không phải lỗi tham số — ghim lại để lần sau khỏi dò.
fn bcd(store: &str, args: &[&str]) -> Result<String, String> {
    let mut line = Command::new("cmd");
    line.arg("/c").arg("bcdedit").arg("/store").arg(store);
    for a in args {
        line.arg(a);
    }
    let out = line.output().map_err(|e| format!("chay bcdedit: {e}"))?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!("bcdedit loi: {}", s.trim()));
    }
    Ok(s)
}
