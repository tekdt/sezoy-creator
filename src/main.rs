//! `sezoy-creator` — Bootstrap Creator CLI.
//!
//! Giai doan hien tai: **module core** (`OD-107`/`OD-108`). GUI va SaaS se lam sau
//! theo thu tu owner chot.
//!
//! Lenh:
//!   `mok-gen`    sinh cap khoa + `.cer` cho MOK (CSPRNG that)
//!   `mok-check`  kiem `.cer` (DER hoac EFI_SIGNATURE_LIST) + in fingerprint
//!
//! **Khong bao gio** ghi private key ra stdout/log; chi ghi theo duong nguoi
//! dung chi dinh.

use std::process::ExitCode;

fn usage() {
    eprintln!("sezoy-creator <lenh>");
    eprintln!();
    eprintln!("  mok-gen --out-dir <dir>    sinh private.pem + mok.cer + mok.esl");
    eprintln!("  mok-check <file.cer>       kiem `.cer` va in fingerprint");
    eprintln!();
    eprintln!("Dung xuyen suot du an cho ISO khong ho tro Secure Boot (OD-110).");
}

fn main() -> ExitCode {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 2 {
        usage();
        return ExitCode::from(2);
    }
    match a[1].as_str() {
        "mok-gen" => cmd_mok_gen(&a[2..]),
        "mok-check" => cmd_mok_check(&a[2..]),
        "help" | "--help" | "-h" => {
            usage();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("lenh la: {other}");
            usage();
            ExitCode::from(2)
        }
    }
}

/// `mok-gen --out-dir <dir>` — sinh cap khoa MOK bang CSPRNG that.
///
/// Ghi: `private_key.pem` (PKCS#8, **nguoi dung giu**), `mok.cer` (DER tran,
/// dung cho MokManager UI), `mok.esl` (EFI_SIGNATURE_LIST, cho duong ghi bien
/// UEFI). KHONG in private key ra man hinh.
fn cmd_mok_gen(args: &[String]) -> ExitCode {
    let mut out_dir = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" if i + 1 < args.len() => {
                out_dir = Some(args[i + 1].clone());
                i += 2;
            }
            other => {
                eprintln!("tham so la: {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(dir) = out_dir else {
        eprintln!("thieu --out-dir");
        return ExitCode::from(2);
    };
    // Giai doan CORE: sinh that se bat trong don vi ke tiep (can `rcgen` + CSPRNG).
    // Ghi ro de KHONG bit nguoi dung rang da sinh duoc.
    eprintln!("[mok-gen] chua bat: dang o giai doan thiet ke kien truc (OD-110).");
    eprintln!("          out_dir={dir}");
    eprintln!("          private key se KHONG BAO GIO duoc in ra hay commit.");
    ExitCode::from(3)
}

/// `mok-check <file>` — doc `.cer` (DER tran hoac ESL) va in fingerprint.
fn cmd_mok_check(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("thieu duong dan file");
        return ExitCode::from(2);
    };
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("khong doc duoc {path}: {e}");
            return ExitCode::from(2);
        }
    };
    // Thu doc dang EFI_SIGNATURE_LIST truoc (co header 28 byte + GUID X509);
    // neu khong duoc thi coi la DER tran.
    match sezoy_creator::mok::parse_efi_signature_list(&raw) {
        Ok(certs) => {
            println!("dang: EFI_SIGNATURE_LIST, {} cert", certs.len());
            for (n, c) in certs.iter().enumerate() {
                println!("  [{n}] {} byte  sha256={}", c.len(), sezoy_creator::mok::fingerprint(c));
            }
        }
        Err(_) => {
            println!("dang: DER X.509 tran (khong phai ESL)");
            println!("  {} byte  sha256={}", raw.len(), sezoy_creator::mok::fingerprint(&raw));
            println!();
            println!("=> Doi chieu fingerprint nay voi kenh chinh thuc cua owner TRUOC khi enroll.");
        }
    }
    ExitCode::SUCCESS
}
