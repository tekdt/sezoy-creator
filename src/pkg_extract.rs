//! `pkg_extract.rs` — bóc file đích từ **gói nguồn chính thức** (`OD-191`).
//!
//! # Vì sao cần
//!
//! Một số asset ghim sẵn **không phải file rời**, mà nằm trong gói:
//! * `.deb` (Ubuntu `shim-signed`/`grub-efi-amd64-signed`) — **2 lớp**:
//!   `ar` → `data.tar.{xz,zst,gz}` → tar → member.
//! * `.zip` (GRUB2 Windows) — 1 lớp.
//! * `.tar.xz` — 1 lớp.
//!
//! # Bất biến an ninh (không nới)
//!
//! 1. **Kiểm hash GÓI trước khi bóc** (`fetch::ensure` đã làm) — nguồn chính thức.
//! 2. **Kiểm hash FILE ĐÍCH sau khi bóc** — hàm `extract_member` trả bytes;
//!    caller (`fetch::ensure`) đối chiếu `sha256` ghim của file đích.
//! 3. Không ghi file trung gian ra đĩa: bóc trong RAM (gói ≤ vài MB).
//!
//! # Vì sao không hash từng file con rồi tải lại (owner chốt)
//!
//! Hash gói đã chốt nguồn; file trích ra là **hàm xác định** của gói. Bóc ra kiểm
//! hash file đích **một lần lúc trích** (gói đã trong tay) rồi ghi vào manifest
//! (`assets.lock.json`) — các lần sau kiểm manifest, **không tải lại gói**.

use crate::assets::PkgFormat;
use std::io::{Cursor, Read};

/// Lỗi bóc gói.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    /// Định dạng nén của `data.tar.*` không nhận ra.
    UnknownDataTar(String),
    /// Member không có trong gói.
    MemberMissing(String),
    /// Member là thư mục (không bóc ra file).
    MemberIsDir(String),
    /// Lỗi I/O / giải nén.
    Io(String),
    /// Gói rỗng/hỏng.
    Malformed(String),
}

impl core::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ExtractError::UnknownDataTar(s) => write!(f, "data.tar.* not recognized: {s}"),
            ExtractError::MemberMissing(m) => write!(f, "missing member: {m}"),
            ExtractError::MemberIsDir(m) => write!(f, "member is a directory: {m}"),
            ExtractError::Io(m) => write!(f, "io: {m}"),
            ExtractError::Malformed(m) => write!(f, "broken package: {m}"),
        }
    }
}

impl std::error::Error for ExtractError {}

/// Bóc một member từ gói theo `format`.
///
/// Trả **bytes** của member (không ghi đĩa). `member` dùng `/`; khớp **đuôi**
/// đường dẫn (tar/zip lưu đường dẫn đầy đủ, vd
/// `usr/lib/shim/shimx64.efi.signed.latest`).
pub fn extract_member(
    format: PkgFormat,
    pkg: &[u8],
    member: &str,
) -> Result<Vec<u8>, ExtractError> {
    match format {
        PkgFormat::Deb => extract_from_deb(pkg, member),
        PkgFormat::Zip => extract_from_zip(pkg, member),
        PkgFormat::TarXz => extract_from_tar_xz(pkg, member),
    }
}

fn norm(p: &str) -> String {
    p.trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

/// `.deb` = `ar` chứa `debian-binary`, `control.tar.*`, `data.tar.{xz,zst,gz}`.
fn extract_from_deb(pkg: &[u8], member: &str) -> Result<Vec<u8>, ExtractError> {
    let want = norm(member);
    let mut ar = ar::Archive::new(Cursor::new(pkg));
    while let Some(entry) = ar.next_entry() {
        let mut entry = entry.map_err(|e| ExtractError::Malformed(e.to_string()))?;
        let ident = String::from_utf8_lossy(entry.header().identifier())
            .trim()
            .trim_end_matches('/')
            .to_string();
        if ident.starts_with("data.tar") {
            let mut data = Vec::new();
            entry
                .read_to_end(&mut data)
                .map_err(|e| ExtractError::Io(e.to_string()))?;
            return extract_data_tar(&ident, &data, &want);
        }
    }
    Err(ExtractError::MemberMissing(format!(
        "data.tar.* in deb: {want}"
    )))
}

/// Bóc **một** member từ `data.tar.<nén>` (đã có bytes của data.tar nén).
fn extract_data_tar(ident: &str, compressed: &[u8], want: &str) -> Result<Vec<u8>, ExtractError> {
    // Bóc lớp nén -> tar thuần.
    let tar_bytes: Vec<u8> = if ident.ends_with(".xz") {
        let mut out = Vec::new();
        lzma_rs::xz_decompress(&mut Cursor::new(compressed), &mut out)
            .map_err(|e| ExtractError::Io(format!("xz: {e}")))?;
        out
    } else if ident.ends_with(".zst") {
        let mut out = Vec::new();
        let mut dec = ruzstd::decoding::StreamingDecoder::new(Cursor::new(compressed))
            .map_err(|e| ExtractError::Io(format!("zstd init: {e}")))?;
        dec.read_to_end(&mut out)
            .map_err(|e| ExtractError::Io(format!("zstd: {e}")))?;
        out
    } else if ident.ends_with(".gz") || ident.ends_with(".tar") {
        // `.tar` trần hoặc `.gz`: dùng flate2 cho gz.
        if ident.ends_with(".tar") {
            compressed.to_vec()
        } else {
            let mut out = Vec::new();
            let mut dec = flate2::read::GzDecoder::new(Cursor::new(compressed));
            dec.read_to_end(&mut out)
                .map_err(|e| ExtractError::Io(format!("gz: {e}")))?;
            out
        }
    } else {
        return Err(ExtractError::UnknownDataTar(ident.to_string()));
    };
    tar_find_member(&tar_bytes, want)
}

/// Quét tar (không nén) tìm **file** khớp `want` (theo đuôi đường dẫn).
fn tar_find_member(tar_bytes: &[u8], want: &str) -> Result<Vec<u8>, ExtractError> {
    let mut archive = tar::Archive::new(Cursor::new(tar_bytes));
    let entries = archive
        .entries()
        .map_err(|e| ExtractError::Malformed(e.to_string()))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| ExtractError::Malformed(e.to_string()))?;
        let path = entry
            .path()
            .map_err(|e| ExtractError::Malformed(e.to_string()))?;
        let p = norm(&path.to_string_lossy());
        if p == want || p.ends_with(&format!("/{want}")) {
            if entry.header().entry_type().is_dir() {
                return Err(ExtractError::MemberIsDir(want.to_string()));
            }
            let mut out = Vec::new();
            entry
                .read_to_end(&mut out)
                .map_err(|e| ExtractError::Io(e.to_string()))?;
            return Ok(out);
        }
    }
    Err(ExtractError::MemberMissing(want.to_string()))
}

/// `.zip` — 1 lớp.
fn extract_from_zip(pkg: &[u8], member: &str) -> Result<Vec<u8>, ExtractError> {
    let want = norm(member);
    let mut zip = zip::ZipArchive::new(Cursor::new(pkg))
        .map_err(|e| ExtractError::Malformed(e.to_string()))?;
    // Khớp đuôi (zip lưu đường dẫn đầy đủ).
    for i in 0..zip.len() {
        let mut f = zip
            .by_index(i)
            .map_err(|e| ExtractError::Malformed(e.to_string()))?;
        let name = norm(f.name());
        if (name == want || name.ends_with(&format!("/{want}"))) && !f.is_dir() {
            let mut out = Vec::new();
            f.read_to_end(&mut out)
                .map_err(|e| ExtractError::Io(e.to_string()))?;
            return Ok(out);
        }
    }
    Err(ExtractError::MemberMissing(want))
}

/// `.tar.xz` — 1 lớp.
fn extract_from_tar_xz(pkg: &[u8], member: &str) -> Result<Vec<u8>, ExtractError> {
    let want = norm(member);
    let mut tar_bytes = Vec::new();
    lzma_rs::xz_decompress(&mut Cursor::new(pkg), &mut tar_bytes)
        .map_err(|e| ExtractError::Io(format!("xz: {e}")))?;
    tar_find_member(&tar_bytes, &want)
}

/// Liệt kê **tên mọi member file** trong gói (không bóc nội dung). Dùng cho
/// chẩn đoán + test ("gói có chứa member ta cần không").
pub fn list_members(format: PkgFormat, pkg: &[u8]) -> Result<Vec<String>, ExtractError> {
    match format {
        PkgFormat::Deb => {
            // Chỉ liệt kê data.tar.* (tar bên trong).
            let mut ar = ar::Archive::new(Cursor::new(pkg));
            while let Some(entry) = ar.next_entry() {
                let mut entry = entry.map_err(|e| ExtractError::Malformed(e.to_string()))?;
                let ident = String::from_utf8_lossy(entry.header().identifier())
                    .trim()
                    .trim_end_matches('/')
                    .to_string();
                if ident.starts_with("data.tar") {
                    let mut data = Vec::new();
                    entry
                        .read_to_end(&mut data)
                        .map_err(|e| ExtractError::Io(e.to_string()))?;
                    let tar_bytes = decompress_data_tar(&ident, &data)?;
                    return tar_list(&tar_bytes);
                }
            }
            Err(ExtractError::MemberMissing("data.tar.*".into()))
        }
        PkgFormat::Zip => {
            let mut zip = zip::ZipArchive::new(Cursor::new(pkg))
                .map_err(|e| ExtractError::Malformed(e.to_string()))?;
            let mut out = Vec::new();
            for i in 0..zip.len() {
                let f = zip
                    .by_index(i)
                    .map_err(|e| ExtractError::Malformed(e.to_string()))?;
                if !f.is_dir() {
                    out.push(norm(f.name()));
                }
            }
            Ok(out)
        }
        PkgFormat::TarXz => {
            let mut tar_bytes = Vec::new();
            lzma_rs::xz_decompress(&mut Cursor::new(pkg), &mut tar_bytes)
                .map_err(|e| ExtractError::Io(format!("xz: {e}")))?;
            tar_list(&tar_bytes)
        }
    }
}

fn decompress_data_tar(ident: &str, compressed: &[u8]) -> Result<Vec<u8>, ExtractError> {
    if ident.ends_with(".xz") {
        let mut out = Vec::new();
        lzma_rs::xz_decompress(&mut Cursor::new(compressed), &mut out)
            .map_err(|e| ExtractError::Io(format!("xz: {e}")))?;
        Ok(out)
    } else if ident.ends_with(".zst") {
        let mut out = Vec::new();
        let mut dec = ruzstd::decoding::StreamingDecoder::new(Cursor::new(compressed))
            .map_err(|e| ExtractError::Io(format!("zstd init: {e}")))?;
        dec.read_to_end(&mut out)
            .map_err(|e| ExtractError::Io(format!("zstd: {e}")))?;
        Ok(out)
    } else if ident.ends_with(".tar") {
        Ok(compressed.to_vec())
    } else if ident.ends_with(".gz") {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(Cursor::new(compressed))
            .read_to_end(&mut out)
            .map_err(|e| ExtractError::Io(format!("gz: {e}")))?;
        Ok(out)
    } else {
        Err(ExtractError::UnknownDataTar(ident.to_string()))
    }
}

fn tar_list(tar_bytes: &[u8]) -> Result<Vec<String>, ExtractError> {
    let mut archive = tar::Archive::new(Cursor::new(tar_bytes));
    let mut out = Vec::new();
    for entry in archive
        .entries()
        .map_err(|e| ExtractError::Malformed(e.to_string()))?
    {
        let entry = entry.map_err(|e| ExtractError::Malformed(e.to_string()))?;
        if entry.header().entry_type().is_dir() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| ExtractError::Malformed(e.to_string()))?;
        out.push(norm(&path.to_string_lossy()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dựng một `.deb` tối thiểu trong RAM: `ar` gồm `debian-binary` + `data.tar.xz`
    /// (data.tar chứa một member). Test trọn 2 lớp **không cần mạng, không đĩa**.
    fn make_deb(member_path: &str, content: &[u8]) -> Vec<u8> {
        // 1) tar chứa member.
        let mut tar_bytes = Vec::new();
        {
            let mut b = tar::Builder::new(&mut tar_bytes);
            let mut h = tar::Header::new_gnu();
            h.set_size(content.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, member_path, content).unwrap();
            b.finish().unwrap();
        }
        // 2) nén tar -> xz.
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut Cursor::new(&tar_bytes), &mut xz).unwrap();
        // 3) ar: debian-binary + data.tar.xz
        let mut ar_bytes = Vec::new();
        {
            let mut b = ar::Builder::new(&mut ar_bytes);
            let hdr = ar::Header::new(b"debian-binary".to_vec(), 4);
            b.append(&hdr, Cursor::new(b"2.0\n")).unwrap();
            let hdr2 = ar::Header::new(b"data.tar.xz".to_vec(), xz.len() as u64);
            b.append(&hdr2, Cursor::new(&xz)).unwrap();
        }
        ar_bytes
    }

    #[test]
    fn deb_two_layers_member_found() {
        let deb = make_deb("usr/lib/shim/shimx64.efi.signed.latest", b"SHIM-BYTES");
        let got = extract_member(
            PkgFormat::Deb,
            &deb,
            "usr/lib/shim/shimx64.efi.signed.latest",
        )
        .expect("boc duoc");
        assert_eq!(got, b"SHIM-BYTES");
    }

    #[test]
    fn deb_member_matched_by_suffix() {
        let deb = make_deb(
            "./usr/lib/grub/x86_64-efi-signed/grubx64.efi.signed",
            b"GRUB",
        );
        // `./` va duong dan day du deu khop.
        let got = extract_member(
            PkgFormat::Deb,
            &deb,
            "usr/lib/grub/x86_64-efi-signed/grubx64.efi.signed",
        )
        .unwrap();
        assert_eq!(got, b"GRUB");
    }

    #[test]
    fn deb_missing_member_is_error() {
        let deb = make_deb("a/b.efi", b"X");
        let e = extract_member(PkgFormat::Deb, &deb, "khong/co.efi").unwrap_err();
        assert!(matches!(e, ExtractError::MemberMissing(_)), "{e:?}");
    }

    #[test]
    fn list_members_deb() {
        let deb = make_deb("usr/lib/shim/x.efi", b"X");
        let ms = list_members(PkgFormat::Deb, &deb).unwrap();
        assert_eq!(ms, vec!["usr/lib/shim/x.efi".to_string()]);
    }

    #[test]
    fn tar_xz_one_layer() {
        let mut tar_bytes = Vec::new();
        {
            let mut b = tar::Builder::new(&mut tar_bytes);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "grub-2.16/README", &b"abc"[..])
                .unwrap();
            b.finish().unwrap();
        }
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut Cursor::new(&tar_bytes), &mut xz).unwrap();
        let got = extract_member(PkgFormat::TarXz, &xz, "grub-2.16/README").unwrap();
        assert_eq!(got, b"abc");
    }
}
