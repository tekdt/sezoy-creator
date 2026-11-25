//! Dung media THAT bang media::assemble tu asset that — de kiem cheo boot.
use sezoy_creator::assets::AssetKind;
use sezoy_creator::bootplan::{Firmware, SecureBoot, Target};
use sezoy_creator::media::{assemble, sanity_check, MediaSpec};
use sezoy_creator::{bootplan, grubcfg, TargetArch};
use std::path::Path;

fn read(p: &str) -> Option<Vec<u8>> {
    std::fs::read(p).ok()
}

fn main() {
    let sb = std::env::args().nth(1).map(|s| s == "on").unwrap_or(false);
    let t = Target::new(
        TargetArch::X86_64,
        Firmware::Uefi,
        if sb { SecureBoot::On } else { SecureBoot::Off },
    );
    let iso_disk = r"D:\sezoy-lab\mb\ipxe-x86_64-sb.iso";
    let iso_path = "/ipxe-x86_64-sb.iso";
    let iso = read(iso_disk).expect("thieu iso");
    let mut spec = MediaSpec::new(t, vec![(iso_path.to_string(), iso)]);

    // asset that tu Tools/Bootloaders cua SEZOY
    let root = Path::new(r"D:\Github\SEZOY\Tools\Bootloaders");
    let asset = move |k: AssetKind| -> Option<Vec<u8>> {
        let p = match k {
            AssetKind::IpxeShim => root.join("ipxe_x86_64-sb/ipxe-shim.efi"),
            AssetKind::IpxeBinary => root.join("ipxe_x86_64-sb/ipxe.efi"),
            AssetKind::GrubShim => {
                std::path::PathBuf::from(r"D:\sezoy-lab\mb\esp\EFI\BOOT\BOOTX64.EFI")
            }
            AssetKind::GrubCore => {
                std::path::PathBuf::from(r"D:\sezoy-lab\mb\esp\EFI\BOOT\grubx64.efi")
            }
            _ => return None,
        };
        std::fs::read(p).ok()
    };

    // Cay module GRUB2 + shim/core GRUB2: nap tu thu muc chuan bi san
    let esp = Path::new(r"D:\sezoy-lab\mb\esp");
    for e in walkdir(esp) {
        let rel = e
            .strip_prefix(esp)
            .unwrap()
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if rel.starts_with("EFI/BOOT/") {
            continue;
        } // da cap qua asset
        spec.extra
            .push((format!("/{rel}"), std::fs::read(&e).unwrap()));
    }

    spec.auth = Some(sezoy_creator::ipxeauth::SaasAuth::new(
        "http://10.0.2.2:18201",
        "CHILDTOKEN123",
    ));
    let m = assemble(&spec, asset).expect("lap media that bai");
    let plan = bootplan::plan(&t).unwrap();
    println!("file: {}", m.files.len());
    for w in sanity_check(&plan, &m.files) {
        println!("CANH BAO: {w}");
    }
    std::fs::write(r"D:\sezoy-lab\mb\media.img", &m.image).unwrap();
    println!("media.img {} B sha256={}", m.image.len(), m.sha256);
    let _ = grubcfg::render(&plan, &[iso_path]);
}

fn walkdir(d: &Path) -> Vec<std::path::PathBuf> {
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
