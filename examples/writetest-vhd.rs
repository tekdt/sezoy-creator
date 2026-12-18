//! `writetest-vhd` — CHẠY THẬT tầng thực thi trên **VHD ẢO**, không đụng đĩa thật.
//!
//! ## Vì sao VHD
//!
//! Luật owner (`AGENTS.md` mục 19 + yêu cầu trực tiếp): **tuyệt đối không dùng
//! máy DEV để tương tác phân vùng**. Nhưng tầng thực thi phải được chứng minh
//! chạy thật, không chỉ compile. VHD là đĩa **ảo nằm trong một file**: mọi thao
//! tác `diskpart clean`/`create`/`format` chỉ chạm file đó. Nếu sai, thiệt hại
//! là một file trong thư mục lab — không phải máy đang chạy.
//!
//! ## Bốn chốt an toàn cứng, kiểm TRƯỚC khi ghi
//!
//! 1. Đĩa đích phải **không** `IsSystem`/`IsBoot`.
//! 2. Đĩa đích phải là **loại ảo** (`BusType` = `File Backed Virtual`).
//! 3. Đĩa đích phải **không** nằm trong danh sách đĩa có sẵn lúc bắt đầu — ta
//!    chỉ ghi lên đĩa **do chính bài kiểm này tạo ra**.
//! 4. VHD phải nằm trong thư mục lab, không phải đường dẫn tuỳ ý.
//!
//! Không chốt nào bỏ qua được: sai một cái là `exit 2` **trước** khi chạy
//! `diskpart`.
//!
//! Chạy: `cargo run --example writetest-vhd` (CẦN Admin).

use sezoy_creator::device::{plan_write, Device, Intent, Request};
use sezoy_creator::executor::{self, Report};
use std::process::Command;

const VHD_PATH: &str = r"D:\sezoy-lab\writetest\sezoy-writetest.vhd";
/// Dung luong VHD. PHAI nam trong dai ma `fs=fat` cho ra FAT16 (OD-130):
/// 256 MB .. 4 GB. 1024 MB la giua dai.
const VHD_MB: u32 = 1024;
/// File mẫu chép lên phân vùng sau khi format.
const PAYLOAD_NAME: &str = "marker.txt";
const PAYLOAD_BODY: &str = "SEZOY writetest: phan vung nay do creator tao\n";

fn die(msg: &str) -> ! {
    eprintln!("STOP: {msg}");
    std::process::exit(2);
}

/// Chạy `diskpart /s <file>`; trả stdout. Ghi script ra file tạm.
fn diskpart(script: &str) -> String {
    let p = std::env::temp_dir().join("sezoy-writetest.dp.txt");
    std::fs::write(&p, script.as_bytes()).expect("ghi script diskpart");
    let out = Command::new("diskpart")
        .arg("/s")
        .arg(&p)
        .output()
        .expect("chay diskpart");
    let mut s = String::from_utf8_lossy(&out.stdout).to_string();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    s
}

/// Đọc danh sách đĩa qua PowerShell (chỉ đọc).
fn disks() -> Vec<DiskInfo> {
    let script = concat!(
        "Get-Disk | ForEach-Object { $d = $_; ",
        "$p = Get-Partition -DiskNumber $d.Number -ErrorAction SilentlyContinue; ",
        "$letters = ($p | Where-Object { $_.DriveLetter } | ",
        "ForEach-Object { $_.DriveLetter }) -join ','; ",
        "[pscustomobject]@{ n=$d.Number; bus=[string]$d.BusType; ",
        "sys=[bool]$d.IsSystem; boot=[bool]$d.IsBoot; size=$d.Size; ",
        "letters=$letters } } | ConvertTo-Json -Compress"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .expect("chay powershell");
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    parse_disks(&raw)
}

#[derive(Debug, Clone)]
struct DiskInfo {
    number: u32,
    bus: String,
    is_system: bool,
    is_boot: bool,
    size: u64,
    letters: Vec<char>,
}

fn f_num(o: &str, k: &str) -> u64 {
    let pat = format!("\"{k}\":");
    let Some(i) = o.find(&pat) else { return 0 };
    o[i + pat.len()..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

fn f_str(o: &str, k: &str) -> String {
    let pat = format!("\"{k}\":");
    let Some(i) = o.find(&pat) else {
        return String::new();
    };
    let r = o[i + pat.len()..].trim_start();
    r.strip_prefix('"')
        .map(|x| x.split('"').next().unwrap_or("").to_string())
        .unwrap_or_default()
}

fn f_bool(o: &str, k: &str) -> bool {
    let pat = format!("\"{k}\":");
    o.find(&pat)
        .map(|i| o[i + pat.len()..].trim_start().starts_with("true"))
        .unwrap_or(false)
}

/// Bóc JSON (object trần hoặc mảng) thành danh sách `DiskInfo`.
fn parse_disks(raw: &str) -> Vec<DiskInfo> {
    let objs: Vec<String> = if raw.trim_start().starts_with('[') {
        let mut v = Vec::new();
        let (mut depth, mut cur) = (0i32, String::new());
        for ch in raw.chars() {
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
                _ if depth >= 1 => cur.push(ch),
                _ => {}
            }
        }
        v
    } else {
        vec![raw.to_string()]
    };
    objs.iter()
        .map(|o| DiskInfo {
            number: f_num(o, "n") as u32,
            bus: f_str(o, "bus"),
            is_system: f_bool(o, "sys"),
            is_boot: f_bool(o, "boot"),
            size: f_num(o, "size"),
            letters: f_str(o, "letters")
                .split(',')
                .filter_map(|s| s.trim().chars().next())
                .collect(),
        })
        .collect()
}

fn main() {
    // ---- 0. VHD phai nam trong thu muc lab ---------------------------------
    if !VHD_PATH.starts_with(r"D:\sezoy-lab\") {
        die("VHD must five inside D:\\sezoy-lab\\ — not write ra for_ differ");
    }

    let before = disks();
    println!("# OD-130 — REAL RUN OF THE EXECUTION LAYER ON A VIRTUAL VHD");
    println!();
    println!("## Disks present BEFORE creating the VHD (baseline snapshot)");
    for d in &before {
        println!(
            "* disk {} `{}` {} B system={} boot={} letters={:?}",
            d.number, d.bus, d.size, d.is_system, d.is_boot, d.letters
        );
    }
    println!();

    // ---- 1. Tao + attach VHD ---------------------------------------------
    let _ = std::fs::create_dir_all(r"D:\sezoy-lab\writetest");
    if std::path::Path::new(VHD_PATH).exists() {
        let _ = std::fs::remove_file(VHD_PATH);
    }
    println!("## Tao VHD {VHD_MB} MB: `{VHD_PATH}`");
    let s = diskpart(&format!(
        "create vdisk file=\"{VHD_PATH}\" maximum={VHD_MB} type=fixed\n\
         select vdisk file=\"{VHD_PATH}\"\n\
         attach vdisk\n"
    ));
    if !s.contains("100 percent")
        && !s.contains("successfully")
        && !s.contains("DiskPart succeeded")
    {
        // Khong phai loi chac chan (thong bao tuy ban), nhung phai thay.
        println!("   (thong bao diskpart: {})", s.trim().replace('\n', " | "));
    }

    // ---- 2. Tim dia MOI (khong nam trong danh sach `before`) -------------
    let after = disks();
    let new: Vec<&DiskInfo> = after
        .iter()
        .filter(|d| !before.iter().any(|b| b.number == d.number))
        .collect();
    println!();
    println!("## NEW disk appeared after attach");
    for d in &new {
        println!("* disk {} `{}` {} B", d.number, d.bus, d.size);
    }
    if new.len() != 1 {
        die(&format!(
            "phai co DUNG MOT dia moi, thay {}. Dung lai, khong ghi.",
            new.len()
        ));
    }
    let target = new[0];

    // ---- 3. BON CHOT AN TOAN CUNG ----------------------------------------
    if target.is_system || target.is_boot {
        die("target disk is the SYSTEM disk — stop");
    }
    if !target.bus.contains("Virtual") && !target.bus.contains("File") {
        die(&format!(
            "dia dich khong phai loai AO (bus={}) — dung",
            target.bus
        ));
    }
    if target.size > VHD_MB as u64 * 1024 * 1024 * 2 {
        die("target disk larger than the expected VHD — stop");
    }
    println!();
    println!(
        "## CHOT AN TOAN: disk {} ao={} system={} boot={} => OK de ghi",
        target.number, target.bus, target.is_system, target.is_boot
    );

    // ---- 4. Chay TANG THUC THI cua creator -------------------------------
    let dev = Device { sector_size: 0, 
        id: format!("VHD-writetest-{}", target.number),
        path: format!(r"\\.\PhysicalDrive{}", target.number),
        size_bytes: target.size,
        removable: true, // VHD la thiet bi ao, thay the duoc
        system_disk: false,
        volumes: vec![],
    };
    // Ghi TOAN BO: tao phan vung + format. Day la duong nguy hiem nhat, nen
    // chay dung no moi chung minh duoc guard.
    let plan = plan_write(&Request {
        device: dev.clone(),
        intent: Intent::WholeDevice,
        is_admin: true,
        confirmations: 2,
        payload_bytes: PAYLOAD_BODY.len() as u64,
        // OD-172: vi du nay khong ghi ke len dia he thong.
        allow_system_disk_sidecar: false,
        boot_timeout_seconds: 3,
        arch: None,
        firmware: None,
    })
    .expect("plan_write phai cho qua");

    let files = vec![(PAYLOAD_NAME.to_string(), PAYLOAD_BODY.len() as u64)];

    // Duong MOI (OD-147): `build_script` khong con nhan `mount` — ghi qua offset
    // byte, khong gan ky tu o dia. Day chinh la cai duoc chung minh o day.
    let script = sezoy_creator::writer::build_script(&plan, &dev, &files)
        .expect("build_script phai dung duoc");

    println!();
    println!("## WriteScript sinh ra");
    println!("* intent = {:?}", script.intent);
    println!("* pre    = {:?}", script.pre);
    println!("* post   = {:?}", script.post);
    println!("* payload = {} B", script.payload_bytes);
    for w in &script.warnings {
        println!("* CANH BAO: {w}");
    }

    // Probe that: doc lai trang thai dia ngay truoc khi ghi.
    let tnum = target.number;
    let probe = move || {
        disks()
            .into_iter()
            .find(|d| d.number == tnum)
            .map(|d| Device { sector_size: 0, 
                id: format!("VHD-writetest-{}", d.number),
                path: format!(r"\\.\PhysicalDrive{}", d.number),
                size_bytes: d.size,
                removable: true,
                system_disk: d.is_system,
                volumes: vec![],
            })
    };

    // `run`: chay `diskpart /s` nhu executor sinh ra.
    let run = |cmd: &[String]| -> Result<String, String> {
        let out = Command::new(&cmd[0])
            .args(&cmd[1..])
            .output()
            .map_err(|e| e.to_string())?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.status.success() && !text.contains("Virtual Disk Service error") {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(text.trim().replace('\n', " | "))
        }
    };
    // Ham GHI THAT (OD-147): thuan Rust qua `ghidja`, KHONG ky tu o dia.
    let write = |path: &str, part_region_bytes: u64| -> Result<(), String> {
        let nd = vec![(PAYLOAD_NAME.to_string(), PAYLOAD_BODY.as_bytes().to_vec())];
        sezoy_creator::ghidja::write_part_region_va_chain_build(
            path,
            part_region_bytes,
            &nd,
            sezoy_creator::ghidja::DISK_GUID_MAC_DINH,
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    };

    // TRUOC HET: dry run de chung minh mac dinh khong ghi gi.
    let dry = executor::execute(&script, &probe, &run, &write, true).expect("dry run phai xong");
    println!();
    println!("## DRY RUN (writes nothing)");
    for s in &dry.steps {
        println!("* {s}");
    }

    // Chay THAT.
    println!();
    println!("## CHAY THAT");
    let rep: Report = match executor::execute(&script, &probe, &run, &write, false) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("  error: {e}");
            // Don dep roi thoat.
            cleanup();
            std::process::exit(1);
        }
    };
    for s in &rep.steps {
        println!("* {s}");
    }

    // ---- 5. Kiem ket qua --------------------------------------------------
    println!();
    println!("## KIEM KET QUA");
    let after2 = disks();
    let t2 = after2.iter().find(|d| d.number == tnum);
    match t2 {
        Some(d) => {
            println!("* disk {} letters={:?}", d.number, d.letters);
            if let Some(letter) = d.letters.first() {
                let p = format!("{letter}:\\{PAYLOAD_NAME}");
                match std::fs::read_to_string(&p) {
                    Ok(body) => {
                        println!("* doc lai `{p}`: {:?}", body.trim());
                        if body == PAYLOAD_BODY {
                            println!("PASS  partition created, formatted, AND exact contents copied");
                        } else {
                            println!("FAIL  contents differ");
                        }
                    }
                    Err(e) => println!("FAIL  cannot read {p}: {e}"),
                }
            } else {
                println!("FAIL  no drive letter was assigned");
            }
        }
        None => println!("FAIL  disk {tnum} not found after writing"),
    }

    cleanup();
    println!();
    println!("DONE. VHD detached + deleted.");
}

/// Detach + xoa VHD. Luon chay, ke ca khi loi.
fn cleanup() {
    let _ = diskpart(&format!(
        "select vdisk file=\"{VHD_PATH}\"\n\
         detach vdisk\n"
    ));
    // Thu lai lan hai neu con.
    let _ = diskpart(&format!(
        "select vdisk file=\"{VHD_PATH}\"\n\
         detach vdisk\n"
    ));
    let _ = std::fs::remove_file(VHD_PATH);
}
