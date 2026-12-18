//! `assess-devices` — CHẠY THẬT module đánh giá trên thiết bị THẬT (chỉ đọc).
//!
//! Không ghi byte nào. Đọc bảng phân vùng qua PowerShell rồi đưa vào
//! `assess::assess` để thấy kết luận mà giao diện sẽ hiển thị dưới combobox.
//!
//! Chạy: `cargo run --example assess-devices`

use sezoy_creator::assess::{self, DeviceSnapshot, ExistingPartition, TableKind, Verdict};
use std::process::Command;

fn ps(script: &str) -> String {
    let o = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .expect("powershell");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn num(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

fn main() {
    println!("# OD-133 — NON-DESTRUCTIVE ASSESSMENT ON REAL DEVICES (read-only)");
    println!();

    let disks = ps("Get-Disk | ForEach-Object { $_.Number } | ConvertTo-Json -Compress")
        .replace(['[', ']'], "");
    let mut snaps = Vec::new();

    for tok in disks.split(',') {
        let n: u32 = match tok.trim().parse() {
            Ok(v) => v,
            Err(_) => continue,
        };
        let style = ps(&format!("[string](Get-Disk -Number {n}).PartitionStyle"));
        let size = num(&ps(&format!("[string](Get-Disk -Number {n}).Size")));
        let bus = ps(&format!("[string](Get-Disk -Number {n}).BusType"));
        let sys = ps(&format!("[bool](Get-Disk -Number {n}).IsSystem"));
        let path = format!(r"\\.\PhysicalDrive{n}");
        let id = ps(&format!(
            "$d=Get-Disk -Number {n}; if ($d.Guid) {{ [string]$d.Guid }} else {{ [string]$d.Signature }}"
        ));

        // Phân vùng: offset, size.
        let raw = ps(&format!(
            "Get-Partition -DiskNumber {n} | ForEach-Object {{ \"$($_.Offset),$($_.Size),$($_.PartitionNumber)\" }}"
        ));
        let mut parts = Vec::new();
        for line in raw.lines() {
            let f: Vec<&str> = line.split(',').collect();
            if f.len() == 3 {
                parts.push(ExistingPartition { kind: crate::assess::PartKind::Unknown, active: false, 
                    offset: num(f[0]),
                    size: num(f[1]),
                    index: num(f[2]) as u32,
                });
            }
        }

        // GPT entries từ header (chỉ đọc).
        let table = match style.as_str() {
            "GPT" => {
                let e = num(&ps(&format!(
                    "$fs=[IO.File]::Open('\\\\.\\PhysicalDrive{n}','Open','Read','ReadWrite');\
                     $b=New-Object byte[] 512;$fs.Seek(512,'Begin')|Out-Null;$null=$fs.Read($b,0,512);\
                     $fs.Close();[string][BitConverter]::ToUInt32($b,0x50)"
                )));
                TableKind::Gpt {
                    entries: if e > 0 { e as u32 } else { 128 },
                }
            }
            "MBR" => TableKind::Mbr,
            _ => TableKind::None,
        };

        // Có thu nhỏ được không (truy vấn, không đổi gì).
        let shrink_blocked = if parts.len() == 1 && style != "RAW" {
            let smin = num(&ps(&format!(
                "(Get-PartitionSupportedSize -DiskNumber {n} -PartitionNumber 1).SizeMin"
            )));
            let cur = parts[0].size;
            smin >= cur.saturating_sub(1024 * 1024)
        } else {
            true
        };

        // Dung lượng trống của phân vùng lớn nhất (nếu Windows đọc được).
        let mut free_in_largest = 0u64;
        let vols = ps(&format!(
            "Get-Partition -DiskNumber {n} | Where-Object {{$_.DriveLetter}} | ForEach-Object {{ \"$($_.DriveLetter),$($_.Size)\" }}"
        ));
        for line in vols.lines() {
            let f: Vec<&str> = line.split(',').collect();
            if f.len() == 2 {
                let letter = f[0].trim();
                let free = num(&ps(&format!(
                    "$v=Get-Volume -DriveLetter {letter} -EA SilentlyContinue; if ($v) {{[string]$v.SizeRemaining}}"
                )));
                free_in_largest = free_in_largest.max(free);
            }
        }

        snaps.push(DeviceSnapshot { sector_size: 0, 
            id,
            path,
            size,
            // Cong cu do nay chi doc bang phan vung qua PowerShell, KHONG doc
            // `STORAGE_DEVICE_DESCRIPTOR`; vendor/model/serial do enumerator
            // that (`diskprobe::win`) dien nen o day de rong.
            vendor: String::new(),
            model: String::new(),
            serial: String::new(),
            removable: bus.eq_ignore_ascii_case("USB"),
            system_disk: sys.eq_ignore_ascii_case("true"),
            table,
            partitions: parts,
            shrink_blocked,
            free_in_largest,
            // Cong cu do nay chi doc bang phan vung; volume da gan duoc liet ke
            // boi enumerator trong `diskprobe` (`OD-171`).
            mounted: Vec::new(),
        });
    }

    for s in &snaps {
        println!("## `{}`", s.path);
        println!();
        println!("* id = `{}`", s.id);
        println!(
            "* {} GB, USB={}, đĩa hệ thống={}",
            s.size / 1024 / 1024 / 1024,
            s.removable,
            s.system_disk
        );
        let a = assess::assess(s);
        println!();
        println!(
            "### KẾT LUẬN: {}",
            match &a.verdict {
                Verdict::NonDestructive => "KHÔNG PHÁ HUỶ",
                Verdict::Destructive => "PHÁ HUỶ",
                Verdict::Impossible(_) => "KHÔNG THỂ",
            }
        );
        println!();
        println!("**{}**", a.headline);
        println!();
        for d in &a.detail {
            println!("* {d}");
        }
        println!();
        println!("Options: {:?}", a.options);
        println!();
    }
}
