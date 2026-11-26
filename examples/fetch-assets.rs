//! `fetch-assets` — CHỨNG MINH đường **nguồn chính thức** chạy thật.
//!
//! Bộ tải thật dùng `curl.exe` (có sẵn trên Windows 11). In ra host, URL, và
//! kết quả kiểm hash — để thấy rõ bất biến "chỉ nguồn chính thức" + "không tin
//! mạng" cùng hoạt động.
//!
//! Chạy: `cargo run --example fetch-assets [ten-asset]`

use sezoy_creator::assets::AssetKind;
use sezoy_creator::fetch::{self, Outcome};
use std::path::Path;

const DIR: &str = r"D:\sezoy-lab\official";

fn curl(url: &str) -> Result<Vec<u8>, String> {
    let out = std::process::Command::new("curl.exe")
        .args(["-sS", "-L", "--fail", url])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "curl exit {}: {}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

fn main() {
    let which = std::env::args().nth(1).unwrap_or_else(|| "grub-win".into());
    let kind = match which.as_str() {
        "grub-win" => AssetKind::GrubWindowsZip,
        "grub-linux" => AssetKind::GrubLinuxTarXz,
        "ipxe-sb" => AssetKind::IpxeBinary,
        "grub-arm64-signed" => AssetKind::GrubArm64SignedEfi,
        "grub-arm64-modules" => AssetKind::GrubArm64Modules,
        "ipxe-iso-x64" => AssetKind::IpxeIsoX64Sb,
        "ipxe-iso-arm64" => AssetKind::IpxeIsoAa64Sb,
        other => {
            eprintln!("khong biet asset `{other}`");
            std::process::exit(2);
        }
    };
    let dir = Path::new(DIR);

    println!("# OD-132 — GOM CONG CU TU NGUON CHINH THUC");
    println!();
    println!("## Danh sach host CHINH THUC duoc phep");
    for h in fetch::OFFICIAL_HOSTS {
        println!("* `{h}`");
    }

    // Kiem allowlist truoc (khong can mang).
    println!();
    println!("## Kiem allowlist host");
    for u in [
        "https://gitlab.freedesktop.org/api/v4/x/grub-2.16-for-windows.zip",
        "https://boot.ipxe.org/x86_64-efi-sb/ipxe.efi",
        "https://raw.githubusercontent.com/ai-do/x.zip",
        "https://random-mirror.net/grub.zip",
    ] {
        println!(
            "* {} `{u}`",
            if fetch::is_official(u) {
                "CHAP NHAN"
            } else {
                "TU CHOI  "
            }
        );
    }

    // Nguon ghim cho asset nay.
    println!();
    println!("## Nguon ghim cho {kind:?}");
    let srcs = fetch::sources_for(kind);
    if srcs.is_empty() {
        println!("* (khong co nguon tai — phai dong goi san)");
    }
    for s in &srcs {
        println!(
            "* `{}`  host=`{}`  sha256={}…  {} B",
            s.url,
            fetch::host_of(s.url).unwrap_or_default(),
            &s.sha256[..16],
            s.size
        );
    }

    // Tai that + kiem hash.
    println!();
    println!("## Tai THAT bang curl tu nguon chinh thuc");
    match fetch::ensure(kind, dir, &curl) {
        Ok(Outcome::AlreadyPresent) => println!("* da co ban dung — KHONG tai (bat bien 3)"),
        Ok(Outcome::MustBundle) => println!("* khong co nguon — phai dong goi san"),
        Ok(Outcome::Fetched { url, bytes }) => {
            println!("* PASS tai `{url}` ({bytes} B) — hash KHOP");
            println!("* file: `{DIR}\\<ten>`");
        }
        Err(e) => {
            println!("* FAIL {e}");
            std::process::exit(1);
        }
    }

    // Kiem lai tren dia.
    println!();
    println!("## Kiem lai tren dia");
    println!("* present() = {:?}", fetch::present(kind, dir));
}
