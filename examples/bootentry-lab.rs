//! `examples/bootentry-lab.rs` — đo đường **boot entry của `Sidecar`** (`OD-173`/`OD-174`).
//!
//! # Thiết kế đã chốt (owner)
//!
//! Creator **chạy trên Windows full** và chỉ **thêm MỘT entry** trỏ tới volume
//! đã chép file:
//!
//! 1. `bcdedit /create /d "SEZOY Bootstrap" /application bootapp` — entry mới.
//! 2. `bcdedit /set {GUID} device partition=<mount>` — trỏ volume media.
//! 3. `bcdedit /set {GUID} path \EFI\BOOT\BOOTX64.EFI` — trỏ file EFI của media.
//! 4. `bcdedit /set {bootmgr} displayorder {GUID} /addlast` — đặt **SAU** Windows.
//! 5. `bcdedit /timeout <N>` — menu hiện N giây (mặc định 3).
//!
//! **CẤM:** `bcdedit /set {bootmgr} path ...` (ghi đè Windows Boot Manager) và
//! `... displayorder ... /addfirst` (đổi entry mặc định). Entry Windows cũ
//! **còn nguyên**, vẫn là mặc định. Cú pháp đã đo thật trong VM (`OD-174`).
//!
//! # Chạy
//!
//! ```text
//! bootentry-lab --mount E:\                       # dry-run (in lệnh)
//! bootentry-lab --mount E:\ --timeout 3 --apply   # ghi thật — CHỈ trong VM
//! ```
//!
//! `--apply` cần thêm biến `SEZOY_ALLOW_BOOT_ENTRY=1` (cùng chốt với sản phẩm);
//! công cụ **không** tự bật.

use std::process::Command;

fn main() -> std::process::ExitCode {
    let mut mount = r"E:\".to_string();
    let mut timeout: u32 = 3;
    let mut apply = false;

    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < a.len() {
        match a[i].as_str() {
            "--mount" => {
                i += 1;
                match a.get(i) {
                    Some(v) => mount = v.clone(),
                    None => return usage(),
                }
            }
            "--timeout" => {
                i += 1;
                match a.get(i).and_then(|v| v.parse().ok()) {
                    Some(v) => timeout = v,
                    None => return usage(),
                }
            }
            "--apply" => apply = true,
            _ => return usage(),
        }
        i += 1;
    }
    if timeout == 0 {
        return usage();
    }
    // Chuan hoa: `bcdedit device partition=<X>` nhan ca `E:` va `E:\`.
    let mount = mount.trim_end_matches(['\\', '/']).to_string() + "\\";

    println!("## production command that will run (mount={mount}, timeout={timeout}s)");
    println!("   bcdedit /create /d \"SEZOY Bootstrap\" /application bootapp   (lay {{GUID}})");
    println!("   bcdedit /set {{GUID}} device partition={mount}");
    println!("   bcdedit /set {{GUID}} path \\EFI\\BOOT\\BOOTX64.EFI");
    println!("   bcdedit /set {{bootmgr}} displayorder {{GUID}} /addlast");
    println!("   bcdedit /timeout {timeout}");
    println!("## does NOT set `{{bootmgr}} path` and NO `/addfirst` — Windows stays default");

    if !apply {
        println!("## dry-run: not executed (add --apply; VM only)");
        return std::process::ExitCode::SUCCESS;
    }
    if std::env::var("SEZOY_ALLOW_BOOT_ENTRY").as_deref() != Ok("1") {
        eprintln!("## REFUSED: need SEZOY_ALLOW_BOOT_ENTRY=1 (same latch as production)");
        return std::process::ExitCode::from(1);
    }

    // (1) Tao entry, lay GUID.
    let out = match run(
        "bcdedit",
        &[
            "/create",
            "/d",
            "SEZOY Bootstrap",
            "/application",
            "bootapp",
        ],
    ) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("## that bai: {e}");
            return std::process::ExitCode::from(1);
        }
    };
    let Some(guid) = guid_from(&out) else {
        eprintln!(
            "## TU CHOI: khong doc duoc GUID trong output: {}",
            out.trim()
        );
        return std::process::ExitCode::from(1);
    };
    let braced = format!("{{{guid}}}");

    // (2)..(5) Cung dung bac san pham dung.
    let dev_arg = format!("partition={mount}");
    let timeout_arg = timeout.to_string();
    let steps: [&[&str]; 4] = [
        &["/set", braced.as_str(), "device", dev_arg.as_str()],
        &["/set", braced.as_str(), "path", r"\EFI\BOOT\BOOTX64.EFI"],
        &[
            "/set",
            "{bootmgr}",
            "displayorder",
            braced.as_str(),
            "/addlast",
        ],
        &["/timeout", timeout_arg.as_str()],
    ];
    for args in steps {
        if let Err(e) = run("bcdedit", args) {
            eprintln!("## that bai: {e}");
            return std::process::ExitCode::from(1);
        }
    }
    println!("## PASS — da them entry {braced}; kiem: `bcdedit /enum {{bootmgr}}`");
    std::process::ExitCode::SUCCESS
}

fn usage() -> std::process::ExitCode {
    eprintln!("usage: bootentry-lab [--mount E:\\] [--timeout 3] [--apply]");
    std::process::ExitCode::from(2)
}

/// Bóc GUID `{...}` đầu tiên. Sai khuôn ⇒ `None` (không đoán).
fn guid_from(out: &str) -> Option<String> {
    let start = out.find('{')? + 1;
    let end = out[start..].find('}')? + start;
    let g = out[start..end].trim();
    let ok = g.len() == 36
        && g.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    ok.then(|| g.to_string())
}

/// Chạy `bcdedit` **qua `cmd /c`** — đúng như `executor.rs` làm.
///
/// Lý do (bẫy đã đo, `OD-173`): gọi `bcdedit` thẳng qua `CreateProcess` với
/// tham số bắt đầu bằng `/` bị chính nó từ chối; đi qua `cmd /c` thì chạy.
/// Công cụ lab phải khớp đường sản phẩm, nếu không đo được thứ khác.
fn run(prog: &str, args: &[&str]) -> Result<String, String> {
    let mut full: Vec<&str> = vec!["/c", prog];
    full.extend_from_slice(args);
    let out = Command::new("cmd")
        .args(&full)
        .output()
        .map_err(|e| format!("chay cmd /c {prog}: {e}"))?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!("{prog} loi: {}", s.trim()));
    }
    Ok(s)
}
