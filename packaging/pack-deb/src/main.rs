//! `pack-deb` — dong goi mot file thuc thi thanh goi `.deb` cua Debian.
//!
//! Thuan Rust, **khong** can `dpkg-deb`/`ar`: chay duoc tren ca Windows, Linux
//! va macOS. Goi `.deb` la mot `ar` archive gom dung ba thanh vien theo thu tu:
//!
//!   1. `debian-binary`  noi dung `"2.0\n"`
//!   2. `control.tar.gz` `./control` (+ `./md5sums`)
//!   3. `data.tar.gz`    `./usr/bin/<ten>`
//!
//! Creator phat hanh binary **tinh (musl)** nen goi khong co `Depends` nao: cai
//! tren moi distro thuoc ho Debian (Debian/Ubuntu/Mint/Pop!/Kali/...) deu chay.
//!
//! Vi du:
//!
//! ```text
//! pack-deb --bin dist/sezoy-creator-linux-amd64 --arch amd64 \
//!          --cargo-toml Cargo.toml --out-dir dist
//! ```

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use flate2::write::GzEncoder;
use flate2::Compression;
use md5::{Digest, Md5};
use tar::{Builder, EntryType, Header};

const AR_MAGIC: &[u8] = b"!<arch>\n";
const DEBIAN_BINARY: &[u8] = b"2.0\n";
/// Moc thoi gian co dinh -> goi **tai lap duoc** (reproducible).
const FIXED_MTIME: u64 = 0;
const MODE_FILE: u32 = 0o644;
const MODE_EXEC: u32 = 0o755;

const ARCHS: [&str; 3] = ["amd64", "i386", "arm64"];

fn usage() -> String {
    "\
pack-deb - dong goi binary thanh goi .deb (thuan Rust)

  pack-deb --bin <file> --arch <amd64|i386|arm64> [--version <v>]
           [--cargo-toml Cargo.toml] (--out <file.deb> | --out-dir <dir>)
           [--name sezoy-creator] [--installed-name <ten>]
           [--maintainer <email>] [--section utils] [--priority optional]
           [--description <mo ta>]
"
    .to_string()
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[pack-deb:loi] {e}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{}", usage());
        return Ok(());
    }

    let mut bin: Option<String> = None;
    let mut arch: Option<String> = None;
    let mut version: Option<String> = None;
    let mut cargo_toml = String::from("Cargo.toml");
    let mut out: Option<String> = None;
    let mut out_dir: Option<String> = None;
    let mut name = String::from("sezoy-creator");
    let mut installed_name: Option<String> = None;
    let mut maintainer = String::from("SEZOY <noreply@tekdt.org>");
    let mut section = String::from("utils");
    let mut priority = String::from("optional");
    let mut description = String::from("SEZOY Bootstrap Creator");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bin" => bin = Some(next(&args, &mut i)?),
            "--arch" => arch = Some(next(&args, &mut i)?),
            "--version" => version = Some(next(&args, &mut i)?),
            "--cargo-toml" => cargo_toml = next(&args, &mut i)?,
            "--out" => out = Some(next(&args, &mut i)?),
            "--out-dir" => out_dir = Some(next(&args, &mut i)?),
            "--name" => name = next(&args, &mut i)?,
            "--installed-name" => installed_name = Some(next(&args, &mut i)?),
            "--maintainer" => maintainer = next(&args, &mut i)?,
            "--section" => section = next(&args, &mut i)?,
            "--priority" => priority = next(&args, &mut i)?,
            "--description" => description = next(&args, &mut i)?,
            other => return Err(format!("tham so la: {other}\n{}", usage())),
        }
        i += 1;
    }

    let bin = bin.ok_or("thieu --bin")?;
    let arch = arch.ok_or("thieu --arch")?;
    if !ARCHS.contains(&arch.as_str()) {
        return Err(format!("--arch phai la mot trong {ARCHS:?}"));
    }
    let version = match version {
        Some(v) => v,
        None => read_version(&cargo_toml)?,
    };
    let installed_name = installed_name.unwrap_or_else(|| name.clone());

    let out_path: PathBuf = match (out, out_dir) {
        (Some(o), _) => PathBuf::from(o),
        // Fixed file name with no version (CH-1419): the hosting download
        // page requires stable names; the version still goes into the
        // package control file passed to build_deb below.
        (None, Some(d)) => Path::new(&d).join(format!("{name}_{arch}.deb")),
        (None, None) => return Err("can --out hoac --out-dir".to_string()),
    };

    build_deb(
        &bin,
        &arch,
        &version,
        &out_path,
        &installed_name,
        &maintainer,
        &section,
        &priority,
        &description,
    )?;
    let size = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
    println!("[pack-deb] {arch} {size} byte -> {}", out_path.display());
    Ok(())
}

fn next(args: &[String], i: &mut usize) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| "thieu gia tri cho tham so".to_string())
}

/// Doc `version` cua package tu `Cargo.toml` (dong cap cao, khong thut le).
fn read_version(path: &str) -> Result<String, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("khong doc duoc {path}: {e}"))?;
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("version") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim();
        let Some(rest) = rest.strip_prefix('"') else {
            continue;
        };
        if let Some(end) = rest.find('"') {
            return Ok(rest[..end].to_string());
        }
    }
    Err(format!("khong tim thay `version` trong {path}"))
}

#[allow(clippy::too_many_arguments)]
fn build_deb(
    bin: &str,
    arch: &str,
    version: &str,
    out_path: &Path,
    installed_name: &str,
    maintainer: &str,
    section: &str,
    priority: &str,
    description: &str,
) -> Result<(), String> {
    let data = fs::read(bin).map_err(|e| format!("khong doc duoc {bin}: {e}"))?;
    if data.is_empty() {
        return Err(format!("binary rong: {bin}"));
    }
    let installed_kib = ((data.len() as u64 + 1023) / 1024).max(1);

    let control = control_text(
        installed_name,
        version,
        arch,
        maintainer,
        section,
        priority,
        description,
        installed_kib,
    );
    let mut md5 = Md5::new();
    md5.update(&data);
    let mut hex = String::with_capacity(32);
    for b in md5.finalize() {
        hex.push_str(&format!("{b:02x}"));
    }
    let md5sums = format!("{hex}  usr/bin/{installed_name}\n");

    let control_tar = tar_gz(&[
        ("./control".to_string(), control.into_bytes(), MODE_FILE),
        ("./md5sums".to_string(), md5sums.into_bytes(), MODE_FILE),
    ])?;
    let data_tar = tar_gz(&[(format!("./usr/bin/{installed_name}"), data, MODE_EXEC)])?;

    let mut blob = Vec::new();
    blob.extend_from_slice(AR_MAGIC);
    blob.extend_from_slice(&ar_member("debian-binary", DEBIAN_BINARY, MODE_FILE));
    blob.extend_from_slice(&ar_member("control.tar.gz", &control_tar, MODE_FILE));
    blob.extend_from_slice(&ar_member("data.tar.gz", &data_tar, MODE_FILE));

    if let Some(dir) = out_path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)
                .map_err(|e| format!("khong tao duoc {}: {e}", dir.display()))?;
        }
    }
    fs::write(out_path, &blob)
        .map_err(|e| format!("khong ghi duoc {}: {e}", out_path.display()))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn control_text(
    name: &str,
    version: &str,
    arch: &str,
    maintainer: &str,
    section: &str,
    priority: &str,
    description: &str,
    installed_kib: u64,
) -> String {
    let mut s = String::new();
    for line in [
        format!("Package: {name}"),
        format!("Version: {version}"),
        format!("Architecture: {arch}"),
        format!("Maintainer: {maintainer}"),
        format!("Installed-Size: {installed_kib}"),
        format!("Section: {section}"),
        format!("Priority: {priority}"),
        format!("Description: {description}"),
        format!(" {description}"),
    ] {
        s.push_str(&line);
        s.push('\n');
    }
    s
}

/// Dong goi danh sach `(arcname, data, mode)` thanh `tar` + `gzip` chuan.
///
/// uid/gid = 0, mtime co dinh -> tai lap duoc. Dung dinh dang GNU de moi
/// `dpkg` doc duoc.
fn tar_gz(entries: &[(String, Vec<u8>, u32)]) -> Result<Vec<u8>, String> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = Builder::new(&mut gz);
        for (arcname, data, mode) in entries {
            let mut header = Header::new_gnu();
            header
                .set_path(arcname)
                .map_err(|e| format!("tar path {arcname}: {e}"))?;
            header.set_size(data.len() as u64);
            header.set_mode(*mode);
            header.set_mtime(FIXED_MTIME);
            header.set_uid(0);
            header.set_gid(0);
            header
                .set_username("root")
                .map_err(|e| format!("tar username: {e}"))?;
            header
                .set_groupname("root")
                .map_err(|e| format!("tar groupname: {e}"))?;
            header.set_entry_type(EntryType::Regular);
            header.set_cksum();
            builder
                .append(&header, data.as_slice())
                .map_err(|e| format!("tar {arcname}: {e}"))?;
        }
        builder.finish().map_err(|e| format!("tar finish: {e}"))?;
    }
    gz.finish().map_err(|e| format!("gzip: {e}"))
}

/// Mot thanh vien `ar` (header 60 byte + du lieu, dem chan bang `\n`).
fn ar_member(name: &str, data: &[u8], mode: u32) -> Vec<u8> {
    assert!(name.len() <= 15, "ten thanh vien ar qua dai: {name}");
    let mut out = Vec::with_capacity(60 + data.len() + 1);
    out.extend_from_slice(&padded(name, 16));
    out.extend_from_slice(&padded("0", 12)); // mtime
    out.extend_from_slice(&padded("0", 6)); // uid
    out.extend_from_slice(&padded("0", 6)); // gid
    out.extend_from_slice(&padded(&format!("{mode:o}"), 8));
    out.extend_from_slice(&padded(&data.len().to_string(), 10));
    out.extend_from_slice(b"`\n");
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(b'\n');
    }
    out
}

/// Trai `s` sang trai, dem phai bang dau cach cho du `width` byte.
fn padded(s: &str, width: usize) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    while v.len() < width {
        v.push(b' ');
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ar_header_is_60_bytes_and_even_padded() {
        let m = ar_member("debian-binary", b"2.0\n", MODE_FILE);
        assert_eq!(&m[..16], b"debian-binary   ");
        assert_eq!(&m[58..60], b"`\n");
        assert_eq!(m.len(), 60 + 4);
    }

    #[test]
    fn ar_odd_member_is_newline_padded() {
        let m = ar_member("x", b"abc", MODE_FILE);
        assert_eq!(m.len(), 60 + 4);
        assert_eq!(*m.last().unwrap(), b'\n');
    }

    #[test]
    fn tar_gz_contains_member_name() {
        let gz =
            tar_gz(&[("./usr/bin/tool".to_string(), b"abc".to_vec(), MODE_EXEC)]).expect("tar ok");
        // Giai nen roi tim ten thanh vien trong header tar.
        let mut dec = flate2::read::GzDecoder::new(gz.as_slice());
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut dec, &mut raw).expect("gunzip ok");
        assert!(
            raw.windows(b"usr/bin/tool".len())
                .any(|w| w == b"usr/bin/tool"),
            "thieu ten thanh vien trong tar"
        );
    }

    #[test]
    fn read_version_from_root_manifest() {
        let v = read_version("../../Cargo.toml").expect("co version");
        assert!(!v.is_empty());
        assert!(v.chars().next().unwrap().is_ascii_digit());
    }

    #[test]
    fn control_text_has_all_fields() {
        let c = control_text(
            "sezoy-creator",
            "0.1.1",
            "amd64",
            "SEZOY <noreply@tekdt.io>",
            "utils",
            "optional",
            "SEZOY Bootstrap Creator",
            1022,
        );
        assert!(c.contains("Package: sezoy-creator\n"));
        assert!(c.contains("Architecture: amd64\n"));
        assert!(c.contains("Installed-Size: 1022\n"));
        assert!(c.contains("Description: SEZOY Bootstrap Creator\n"));
    }
}
