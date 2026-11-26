//! Sinh mau grub.cfg + ipxe script ra file de kiem cheo bang QEMU.
use sezoy_creator::bootplan::{plan, Firmware, SecureBoot, Target};
use sezoy_creator::grubcfg;
use sezoy_creator::TargetArch;

fn main() {
    let cases = [
        (
            "uefi-sb-on",
            TargetArch::X86_64,
            Firmware::Uefi,
            SecureBoot::On,
        ),
        (
            "uefi-sb-off",
            TargetArch::X86_64,
            Firmware::Uefi,
            SecureBoot::Off,
        ),
        (
            "bios",
            TargetArch::X86_64,
            Firmware::Bios,
            SecureBoot::NotApplicable,
        ),
    ];
    for (name, a, f, s) in cases {
        let t = Target::new(a, f, s);
        let p = plan(&t).unwrap();
        let isos: &[&str] = if p.ipxe == sezoy_creator::bootplan::IpxeFlavor::Lkrn {
            &["/ipxe.iso"]
        } else {
            &["/ipxe-x86_64-sb.iso"]
        };
        let cfg = grubcfg::render(&p, isos).unwrap();
        std::fs::write(format!("D:/sezoy-lab/gc-{name}.cfg"), &cfg).unwrap();
        println!("== {name} ==\n{cfg}");
    }
    std::fs::write(
        "D:/sezoy-lab/gc-ipxe.ipxe",
        grubcfg::render_ipxe_script("https://sezoy.example", "TOKEN123"),
    )
    .unwrap();
}
