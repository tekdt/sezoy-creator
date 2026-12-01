//! `examples/bootentry-lab.rs` — đo đường **boot entry của `Sidecar`** (`OD-173`).
//!
//! # Vì sao công cụ này từ chối chạy trên Windows cài đặt
//!
//! `bcdboot` và `bcdedit /set {fwbootmgr}` sửa **NVRAM của firmware** và boot
//! của máy đang chạy. Trỏ chúng vào máy host là chạm boot của chính máy đó —
//! luật owner (`OD-172`) cấm tuyệt đối. Vì vậy công cụ:
//!
//! 1. Mặc định **dry-run**: chỉ in ra đúng lệnh sản phẩm sẽ chạy.
//! 2. `--apply` **vẫn từ chối** nếu `{bootmgr}` của máy hiện tại tồn tại (tức
//!    là đang ở Windows cài đặt, không phải WinPE).
//! 3. Chỉ dùng cách của sản phẩm (`WinPE/Modules/_WORKFLOW.au3:687-707`):
//!    `bcdboot <Windows> /s <ESP> /f UEFI` rồi
//!    `bcdedit /set {fwbootmgr} displayorder {bootmgr} /addfirst`.
//!    **Không** đặt `{bootmgr} path` — đó là ghi đè Windows Boot Manager.
//!
//! # Chạy (trong WinPE, ESP đã gắn ví dụ `Z:`)
//!
//! ```text
//! bootentry-lab --windows C:\Windows --esp Z:\            # dry-run
//! bootentry-lab --windows C:\Windows --esp Z:\ --apply    # ghi thật (WinPE)
//! ```

use std::process::Command;

fn main() -> std::process::ExitCode {
    let mut windows = r"C:\Windows".to_string();
    let mut esp = r"Z:\".to_string();
    let mut apply = false;

    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < a.len() {
        match a[i].as_str() {
            "--windows" => {
                i += 1;
                match a.get(i) {
                    Some(v) => windows = v.clone(),
                    None => return usage(),
                }
            }
            "--esp" => {
                i += 1;
                match a.get(i) {
                    Some(v) => esp = v.clone(),
                    None => return usage(),
                }
            }
            "--apply" => apply = true,
            _ => return usage(),
        }
        i += 1;
    }

    // (1) Lenh se chay — dung dung cach cua san pham.
    let bcdboot = vec![
        "bcdboot".to_string(),
        windows.clone(),
        "/s".to_string(),
        esp.clone(),
        "/f".to_string(),
        "UEFI".to_string(),
    ];
    let order = vec![
        "bcdedit".to_string(),
        "/set".to_string(),
        "{fwbootmgr}".to_string(),
        "displayorder".to_string(),
        "{bootmgr}".to_string(),
        "/addfirst".to_string(),
    ];
    println!("## lenh san pham se chay");
    println!("   1) {}", bcdboot.join(" "));
    println!("   2) {}", order.join(" "));
    println!("## KHONG dat `{{bootmgr}} path` — do la ghi de boot cua MAY (OD-172)");

    if !apply {
        println!("## dry-run: chua chay (them --apply khi dang o WinPE)");
        return std::process::ExitCode::SUCCESS;
    }

    // (2) Chot: chi chay khi KHONG phai Windows cai dat.
    if run("bcdedit", &["/enum".to_string(), "{bootmgr}".to_string()]).is_ok() {
        eprintln!(
            "## TU CHOI: {{bootmgr}} ton tai => dang o Windows cai dat, khong phai WinPE (OD-172/OD-173)"
        );
        return std::process::ExitCode::from(1);
    }

    // (3) Chay that.
    for cmd in [&bcdboot, &order] {
        if let Err(e) = run(&cmd[0], &cmd[1..]) {
            eprintln!("## that bai: {e}");
            return std::process::ExitCode::from(1);
        }
    }
    println!("## PASS — da tao boot entry (kiem lai bang `bcdedit /enum firmware`)");
    std::process::ExitCode::SUCCESS
}

fn usage() -> std::process::ExitCode {
    eprintln!("dung: bootentry-lab [--windows <dir>] [--esp <mount>] [--apply]");
    std::process::ExitCode::from(2)
}

fn run(prog: &str, args: &[String]) -> Result<String, String> {
    let out = Command::new(prog)
        .args(args)
        .output()
        .map_err(|e| format!("chay {prog}: {e}"))?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!("{prog} loi: {}", s.trim()));
    }
    Ok(s)
}
