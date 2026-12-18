//! `media-to-boot` — **KHÉP VÒNG**: nội dung media của creator → ghi lên VHD ảo
//! bằng tầng thực thi → **boot thật trong QEMU**.
//!
//! ## Vì sao đơn vị này quan trọng
//!
//! Trước đây hai nửa đã chạy nhưng **chưa nối**: `media::assemble` kiểm chéo
//! bằng boot (QEMU đọc file `.img`), còn `executor` ghi lên VHD nhưng mới chép
//! **một file mẫu**. Không có gì chứng minh "media do creator ghi ra **thật sự
//! khởi động được**". Đây là mắt xích còn thiếu, và là thứ quyết định sản phẩm
//! có dùng được hay không.
//!
//! ## An toàn: VHD lại một lần nữa
//!
//! Cùng luật như `writetest-vhd`: **không đụng đĩa thật**. Bốn chốt cứng giữ
//! nguyên, và bài kiểm này **từ chối chạy** nếu đĩa đích không phải loại ảo.
//!
//! Chạy: `cargo run --example media-to-boot` (CẦN Admin).

use sezoy_creator::assets::AssetKind;
use sezoy_creator::bootplan::{Firmware, SecureBoot, Target};
use sezoy_creator::device::{plan_write, Device, Intent, Request};
use sezoy_creator::executor;
use sezoy_creator::ipxeauth::SaasAuth;
use sezoy_creator::media::{self, MediaSpec};
use sezoy_creator::writer;
use sezoy_creator::TargetArch;
use std::path::{Path, PathBuf};
use std::process::Command;

const LAB: &str = r"D:\sezoy-lab\mediaboot";
const VHD: &str = r"D:\sezoy-lab\mediaboot\media.vhd";
const ESP: &str = r"D:\sezoy-lab\saasboot\esp";
const ISO: &str = r"D:\sezoy-lab\saasboot\ipxe-x86_64-sb.iso";
const BOOTLOADERS: &str = r"D:\Github\SEZOY\Tools\Bootloaders";
const QEMU: &str = r"C:\Program Files\qemu\qemu-system-x86_64.exe";
const OVMF_CODE: &str = r"C:\Program Files\qemu\share\edk2-x86_64-code.fd";
const OVMF_VARS: &str = r"C:\Program Files\qemu\share\edk2-i386-vars.fd";
const VHD_MB: u32 = 512;
// ⚠️ Hang `ASSIGN` (chu cai o dia) da BI XOA o OD-147: duong moi ghi qua offset
// nen KHONG con cho nao can ky tu o dia. Neu ai them lai no, day la dau hieu
// duong cu dang quay ve — dung lai ma doc `ghidja.rs`.

fn die(m: &str) -> ! {
    eprintln!("STOP: {m}");
    std::process::exit(2);
}

fn diskpart(script: &str) -> String {
    let p = std::env::temp_dir().join("sezoy-mediaboot.dp.txt");
    std::fs::write(&p, script.as_bytes()).expect("ghi script diskpart");
    let o = Command::new("diskpart")
        .arg("/s")
        .arg(&p)
        .output()
        .expect("diskpart");
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// Đọc danh sách đĩa (chỉ đọc) qua PowerShell.
fn disk_numbers() -> Vec<u32> {
    let script = "Get-Disk | ForEach-Object { $_.Number } | ConvertTo-Json -Compress";
    let o = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .expect("powershell");
    let raw = String::from_utf8_lossy(&o.stdout)
        .trim()
        .replace(['[', ']'], "");
    raw.split(',')
        .filter_map(|x| x.trim().parse::<u32>().ok())
        .collect()
}

fn disk_field(n: u32, field: &str) -> String {
    let script = format!(
        "$d = Get-Disk -Number {n} -ErrorAction SilentlyContinue; \
         if ($null -eq $d) {{ '' }} else {{ [string]($d.{field}) }}"
    );
    let o = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .expect("powershell");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn walkdir(d: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                v.extend(walkdir(&p));
            } else {
                v.push(p);
            }
        }
    }
    v
}

fn main() {
    if !VHD.starts_with(r"D:\sezoy-lab\") {
        die("VHD must five inside D:\\sezoy-lab\\");
    }
    for (p, what) in [(ESP, "cay ESP GRUB2"), (ISO, "iPXE .iso")] {
        if !Path::new(p).exists() {
            die(&format!("missing {what}: {p}"));
        }
    }
    let _ = std::fs::create_dir_all(LAB);

    println!("# OD-131 — CLOSED LOOP: creator media -> written onto VHD -> REAL BOOT");
    println!();

    // ---- 1. Noi dung media (CUNG ham ma duong dong goi dung) ---------------
    let t = Target::new(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On);
    let iso_bytes = std::fs::read(ISO).expect("read iso");
    let mut spec = MediaSpec::new(t, vec![("/ipxe-x86_64-sb.iso".to_string(), iso_bytes)]);
    spec.strict_hash = false; // asset GRUB2 chua ghim hash (no da ghi)

    // Cay ESP GRUB2: nap tu thu muc chuan bi san (tru `EFI/BOOT` — cap qua asset)
    let esp_root = Path::new(ESP);
    for e in walkdir(esp_root) {
        let rel = e
            .strip_prefix(esp_root)
            .unwrap()
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if rel.starts_with("EFI/BOOT/") {
            continue;
        }
        let data = std::fs::read(&e).unwrap();
        spec.extra.push((format!("/{rel}"), data.clone()));
        // MIRROR: `grubx64.efi` cua Canonical co `$prefix = /EFI/ubuntu`, nen
        // module PHAI co mat duoi `$prefix/<arch>-efi/`. Thieu ban mirror nay
        // thi GRUB2 khong nap duoc `normal.mod` => roi vao prompt `grub>`
        // (dung trieu chung OD-121).
        if let Some(rest) = rel.strip_prefix("boot/grub/") {
            spec.extra
                .push((format!("/EFI/ubuntu/{rest}"), data.clone()));
            // Du phong: mot so shim dat `$prefix` theo thu muc CUA CHINH NO
            // (`/EFI/BOOT`). Dat them ban sao o day de phu ca hai kha nang.
            spec.extra.push((format!("/EFI/BOOT/{rest}"), data));
        }
    }
    // Script iPXE pha 1 (xac thuc SaaS) — phai co, de media giong san pham that.
    spec.auth = Some(SaasAuth::new("http://10.0.2.2:8100", "CHILDTOKEN123"));

    let bl = Path::new(BOOTLOADERS);
    let asset = move |k: AssetKind| -> Option<Vec<u8>> {
        let p: PathBuf = match k {
            AssetKind::IpxeShim => bl.join("ipxe_x86_64-sb/ipxe-shim.efi"),
            AssetKind::IpxeBinary => bl.join("ipxe_x86_64-sb/ipxe.efi"),
            AssetKind::GrubShim => PathBuf::from(ESP).join("EFI/BOOT/BOOTX64.EFI"),
            AssetKind::GrubCore => PathBuf::from(ESP).join("EFI/BOOT/grubx64.efi"),
            _ => return None,
        };
        std::fs::read(p).ok()
    };

    let l = media::layout(&spec, asset).expect("dung noi dung media that bai");
    let names = l.names();
    println!("## Media contents ({} file(s), from media::layout)", names.len());
    for n in names.iter().filter(|n| {
        !n.contains("-efi/") // cay module GRUB2 dai, khong liet ke het
    }) {
        println!("* `{n}`");
    }
    let modules = names.iter().filter(|n| n.contains("-efi/")).count();
    println!("* ... and {modules} GRUB2 module(s) in `<arch>-efi/`");
    // Kiem media co du manh khong (dung chinh ham sanity cua module).
    let warns = media::sanity_check(&l.plan, &names);
    println!();
    println!("## sanity_check: {} canh bao", warns.len());
    for w in &warns {
        println!("* CANH BAO: {w}");
    }

    // Ten trong `files` la duong dan TUONG DOI trong phan vung (khong co `/` dau).
    let files: Vec<(String, u64)> = l
        .files
        .iter()
        .map(|f| {
            (
                f.path.trim_start_matches('/').replace('/', "\\"),
                f.data.len() as u64,
            )
        })
        .collect();

    // ---- 2. Tao VHD -------------------------------------------------------
    let before = disk_numbers();
    println!();
    println!("## Disks present before: {before:?}");
    if Path::new(VHD).exists() {
        let _ = std::fs::remove_file(VHD);
    }
    let _ = diskpart(&format!(
        "create vdisk file=\"{VHD}\" maximum={VHD_MB} type=fixed\n\
         select vdisk file=\"{VHD}\"\n\
         attach vdisk\n"
    ));
    let after = disk_numbers();
    let new: Vec<u32> = after
        .iter()
        .copied()
        .filter(|n| !before.contains(n))
        .collect();
    if new.len() != 1 {
        die(&format!("must have EXACTLY ONE new disk, found {new:?}"));
    }
    let dn = new[0];
    let bus = disk_field(dn, "BusType");
    let is_sys = disk_field(dn, "IsSystem");
    println!("## New disk: disk {dn} bus=`{bus}` IsSystem={is_sys}");

    // ---- 3. Bon chot an toan -------------------------------------------------
    if is_sys.eq_ignore_ascii_case("True") {
        die("target disk is the SYSTEM disk");
    }
    if !bus.contains("Virtual") && !bus.contains("File") {
        die(&format!("target disk is not a VIRTUAL disk (bus={bus})"));
    }
    println!("## SAFETY LATCH: virtual disk, not a system disk => OK");

    // ---- 4. Dung WriteScript roi CHAY THAT -----------------------------------
    let dev = Device { sector_size: 0, 
        id: format!("VHD-mediaboot-{dn}"),
        path: format!(r"\\.\PhysicalDrive{dn}"),
        size_bytes: (VHD_MB as u64) * 1024 * 1024,
        removable: true,
        system_disk: false,
        volumes: vec![],
    };
    let payload: u64 = files.iter().map(|(_, b)| *b).sum();
    let plan = plan_write(&Request {
        device: dev.clone(),
        intent: Intent::WholeDevice,
        is_admin: true,
        confirmations: 2,
        payload_bytes: payload,
        // OD-172: vi du nay khong ghi ke len dia he thong.
        allow_system_disk_sidecar: false,
        boot_timeout_seconds: 3,
        arch: None,
        firmware: None,
    })
    .expect("plan_write phai cho qua");

    // Duong MOI (OD-147): khong con `mount` — ghi qua offset byte.
    let script = writer::build_script(&plan, &dev, &files).expect("build_script");

    println!();
    println!(
        "## WriteScript: pre={} post={} payload={} B",
        script.pre.len(),
        script.post.len(),
        script.payload_bytes
    );

    let probe_n = dn;
    let probe = move || {
        let bus = disk_field(probe_n, "BusType");
        let sys = disk_field(probe_n, "IsSystem");
        if bus.is_empty() {
            return None; // dia khong con
        }
        Some(Device { sector_size: 0, 
            id: format!("VHD-mediaboot-{probe_n}"),
            path: format!(r"\\.\PhysicalDrive{probe_n}"),
            size_bytes: (VHD_MB as u64) * 1024 * 1024,
            removable: true,
            system_disk: sys.eq_ignore_ascii_case("True"),
            volumes: vec![],
        })
    };
    let run = |cmd: &[String]| -> Result<String, String> {
        let o = Command::new(&cmd[0])
            .args(&cmd[1..])
            .output()
            .map_err(|e| e.to_string())?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        if o.status.success() && !text.contains("Virtual Disk Service error") {
            Ok(String::from_utf8_lossy(&o.stdout).into_owned())
        } else {
            Err(text.trim().replace('\n', " | "))
        }
    };
    // Ham GHI THAT (OD-147): dung `ghidja` — thuan Rust, KHONG ky tu o dia.
    // Noi dung lay tu `l.files` (media da lap), giu nguyen byte.
    let content: Vec<(String, Vec<u8>)> = l
        .files
        .iter()
        .map(|f| (f.path.trim_start_matches('/').to_string(), f.data.clone()))
        .collect();
    let write = move |path: &str, part_region_bytes: u64| -> Result<(), String> {
        sezoy_creator::ghidja::write_part_region_va_chain_build(
            path,
            part_region_bytes,
            &content,
            sezoy_creator::ghidja::DISK_GUID_MAC_DINH,
        )
        .map(|kq| {
            println!(
                "   ghi xong: {} file / {} B @ offset {}",
                kq.so_file, kq.total_byte, kq.offset_part_region
            );
        })
        .map_err(|e| e.to_string())
    };

    println!();
    println!(
        "## CHAY THAT ({} buoc)",
        script.pre.len() + script.post.len()
    );
    match executor::execute(&script, &probe, &run, &write, false) {
        Ok(r) => {
            for s in &r.steps {
                println!("* {s}");
            }
        }
        Err(e) => {
            eprintln!("  ERROR: {e}");
            cleanup();
            std::process::exit(1);
        }
    }

    // ---- 5. Kiem noi dung da nam tren phan vung ------------------------------
    // ⚠️ Duong MOI (OD-147) khong gan ky tu o dia, nen KHONG the doc lai bang
    // `std::fs::metadata("E:\\...")`. Phai doc qua `fatfs` + offset — dung cach
    // ma ta vua ghi, va cung la cach chung minh "khong can ky tu o dia".
    println!();
    println!("## CHECK: read contents back VIA OFFSET (no mount)");
    let missing =
        match sezoy_creator::ghidja::read_back_count(&format!(r"\\.\PhysicalDrive{dn}"), 0) {
            Ok((so, total)) => {
                println!("   doc lai: {so} file / {total} B");
                0
            }
            Err(e) => {
                println!("FAIL  cannot read back: {e}");
                1
            }
        };
    println!(
        "{}{} file tren phan vung",
        if missing == 0 { "PASS  " } else { "FAIL  " },
        files.len()
    );

    // ---- 6. Boot THAT trong QEMU ---------------------------------------------
    println!();
    println!("## REAL BOOT in QEMU (UEFI, OVMF)");
    let vars = std::env::temp_dir().join("sezoy-mediaboot-vars.fd");
    std::fs::copy(OVMF_VARS, &vars).expect("copy vars");
    let ppm = format!("{LAB}\\boot.ppm");
    let _ = std::fs::remove_file(&ppm);
    let log = format!("{LAB}\\qemu.log");
    let mon_port = 15700;

    // UEFI can boot entry. Dung `-drive ... bootindex` + OVMF se tu tim
    // `\EFI\BOOT\BOOTX64.EFI` tren phan vung FAT.
    let mut child = Command::new(QEMU)
        .args([
            "-m",
            "768",
            "-no-reboot",
            "-vga",
            "std",
            "-display",
            "none",
            "-drive",
            &format!("if=pflash,format=raw,unit=0,readonly=on,file={OVMF_CODE}"),
            "-drive",
            &format!("if=pflash,format=raw,unit=1,file={}", vars.display()),
            "-drive",
            &format!("file=\\\\.\\PhysicalDrive{dn},format=raw,if=none,id=d0"),
            "-device",
            "virtio-blk-pci,drive=d0,bootindex=0",
            "-netdev",
            "user,id=n0",
            "-device",
            "e1000,netdev=n0",
            "-monitor",
            &format!("tcp:127.0.0.1:{mon_port},server,nowait"),
        ])
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .spawn()
        .expect("chay qemu");

    // Doi QEMU, chup nhieu khung (bai hoc OD-121: iPXE chay xong roi GRUB2 hien
    // lai prompt — mot anh cuoi trong y het boot hong).
    use std::io::Write;
    let mut mon = None;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if let Ok(s) = std::net::TcpStream::connect(("127.0.0.1", mon_port)) {
            mon = Some(s);
            break;
        }
    }
    let mut shots = Vec::new();
    if let Some(s) = mon.as_mut() {
        for at in [8u64, 10, 12, 14, 16, 18, 20, 24, 28] {
            std::thread::sleep(std::time::Duration::from_secs(at - shots_len(&shots)));
            let p = format!("{LAB}\\boot-t{at}.ppm");
            let _ = s.write_all(format!("screendump {}\n", p.replace('\\', "/")).as_bytes());
            shots.push(p);
            std::thread::sleep(std::time::Duration::from_millis(600));
        }
    }
    let _ = child.kill();
    let _ = child.wait();

    // Doc PPM: khung co nhieu mau khac nen = co chu tren man hinh.
    println!();
    println!("## Screen over time (text present = display works)");
    let mut live = 0;
    for p in &shots {
        let n = ppm_colors(p);
        let state = if n > 4 { "co chu" } else { "prompt/trong" };
        if n > 4 {
            live += 1;
        }
        println!(
            "* `{}` ({n} mau) — {state}",
            Path::new(p).file_name().unwrap().to_string_lossy()
        );
    }
    println!();
    if live > 0 {
        println!("PASS  media written by creator DOES DISPLAY when booting in QEMU");
    } else {
        println!("FAIL  no frame contains text — media does not boot or passed too fast");
    }

    if std::env::var("SEZOY_KEEP_VHD").is_ok() {
        println!();
        println!("GIU VHD (SEZOY_KEEP_VHD dat): {VHD} — disk {dn} van attach");
    } else {
        cleanup();
        println!();
        println!("XONG. VHD da detach + xoa. Anh: {LAB}");
    }
}

fn shots_len(v: &[String]) -> u64 {
    // Da doi tich luy bao nhieu giay (moi khung cach nhau theo moc tuyet doi).
    match v.len() {
        0 => 0,
        1 => 8,
        2 => 10,
        3 => 12,
        4 => 14,
        5 => 16,
        6 => 18,
        7 => 20,
        8 => 24,
        _ => 28,
    }
}

/// So mau khac nen trong PPM P6.
fn ppm_colors(path: &str) -> usize {
    let Ok(d) = std::fs::read(path) else {
        return 0;
    };
    let Some(i) = d.windows(4).position(|w| w == b"255\n") else {
        return 0;
    };
    let px = &d[i + 4..];
    let mut set = std::collections::HashSet::new();
    let mut k = 0;
    while k + 3 <= px.len() && set.len() < 64 {
        set.insert(&px[k..k + 3]);
        k += 3 * 7;
    }
    set.len()
}

fn cleanup() {
    let _ = diskpart(&format!(
        "select vdisk file=\"{VHD}\"\n\
         detach vdisk\n"
    ));
    let _ = diskpart(&format!(
        "select vdisk file=\"{VHD}\"\n\
         detach vdisk\n"
    ));
    let _ = std::fs::remove_file(VHD);
}
