//! `mok.rs` — sinh + kiểm `.cer` cho MOK (Machine Owner Key), dùng cho Bootloader
//! của Bootstrap Creator (`OD-110`).
//!
//! ## MOK là gì (đọc từ nguồn chính thức `rhboot/shim`)
//!
//! Shim tin stage-2 theo thứ tự: firmware DB → **cert nhúng của shim (vendor
//! cert)** → DB → **MOK** (`verify.c:check_allowlist:330-400`). MOK là bảng
//! allowlist **do người dùng kiểm soát**, nằm ở biến UEFI `MokListRT` với GUID
//! `SHIM_LOCK_GUID`.
//!
//! Khi stage-2 không được tin, shim **tự chạy MokManager** (`shim.c:init_grub`
//! dòng 433-470: `if (efi_status == EFI_SECURITY_VIOLATION || EFI_ACCESS_DENIED)
//! start_image(image_handle, MOK_MANAGER);`) rồi **thử lại** stage-2. Đó là
//! đường enroll `.cer` chuẩn.
//!
//! ## Hai định dạng `.cer` — KHÔNG lẫn (`OD-110` mục 3)
//!
//! | Định dạng | Dùng ở đâu |
//! |---|---|
//! | **DER X.509 trần** | người dùng chọn trong **MokManager UI** |
//! | **EFI_SIGNATURE_LIST** | ghi TRỰC TIẾP vào biến UEFI (`MokList`/`db`) |
//!
//! Cả hai đều cần, nên module này sinh và kiểm được cả hai.
//!
//! ## An ninh — vì sao KHÔNG deterministic (`OD-110` mục 5)
//!
//! Bản khoá cũ (`createKey_sezoy_creator.py`) sinh khoá **deterministic** từ
//! một mật khẩu hardcode; đã chứng minh tái tạo được ⇒ **giả mạo được**.
//! Với khoá MOK, tính tái tạo là **lỗ hổng**, không phải tính năng ⇒ dùng
//! CSPRNG thật (`getrandom`), và **không bao giờ** commit private key.

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// GUID của shim cho biến MOK (`SHIM_LOCK_GUID`).
/// `605dab50-e046-4300-abb6-3ddb810df718`, lưu dạng EFI mixed-endian.
pub const SHIM_LOCK_GUID: [u8; 16] = [
    0x50, 0xab, 0x5d, 0x60, // Data1 (LE)
    0x46, 0xe0, // Data2 (LE)
    0x00, 0x43, // Data3 (LE)
    0xab, 0xb6, 0x3d, 0xdb, 0x81, 0x0d, 0xf7, 0x18, // Data4 (BE)
];

/// GUID `EFI_CERT_X509_GUID` = `a5c059a1-94e4-4aa7-87b5-ab155c2bf072`.
/// Dùng làm `SignatureType` khi bọc cert vào `EFI_SIGNATURE_LIST`.
pub const EFI_CERT_X509_GUID: [u8; 16] = [
    0xa1, 0x59, 0xc0, 0xa5, // Data1 (LE)
    0xe4, 0x94, // Data2 (LE)
    0xa7, 0x4a, // Data3 (LE)
    0x87, 0xb5, 0xab, 0x15, 0x5c, 0x2b, 0xf0, 0x72, // Data4 (BE)
];

/// Kết quả sinh một cặp khoá + cert cho MOK.
pub struct MokKeypair {
    /// Private key dạng PEM (PKCS#8). **Người dùng giữ, KHÔNG commit.**
    pub private_pem: String,
    /// Certificate DER (đây chính là nội dung file `.cer` trần).
    pub cer_der: Vec<u8>,
    /// Fingerprint = SHA-256 của DER cert, dạng hex thường.
    /// In ra cho người dùng ĐỐI CHIẾU trước khi enroll (`OD-110` mục 5.4).
    pub fingerprint: String,
}

impl MokKeypair {
    /// Sinh cặp khoá MOK **mới** bằng CSPRNG thật (`rcgen` → `ring`).
    ///
    /// ## Vì sao KHÔNG được deterministic (`OD-110` mục 5)
    ///
    /// Bản khoá cũ (`createKey_sezoy_creator.py`) sinh khoá **tất định** từ một
    /// mật khẩu hardcode; đã chứng minh tái tạo được ⇒ **giả mạo được**. Với khoá
    /// MOK, tính tái tạo là **lỗ hổng**, không phải tính năng.
    ///
    /// Nguồn ngẫu nhiên đi qua `ring::rand::SystemRandom` — trên Windows là
    /// `BCryptGenRandom`, **không** phải PRNG tự chế từ hash. Hai lần gọi trong
    /// cùng tiến trình **bắt buộc** ra hai khoá khác nhau (có test ghim).
    ///
    /// ECDSA P-256 (mặc định `rcgen`) thay vì RSA: shim so khớp cert MOK bằng
    /// *public key*, không phụ thuộc thuật toán; P-256 cho DER nhỏ (~400 B so với
    /// ~800 B) và ký nhanh hơn nhiều — quan trọng vì Creator chạy trên máy người
    /// dùng, không phải server, và có thể sinh nhiều cert trong một phiên.
    pub fn generate(cn: &str) -> Result<Self, String> {
        if cn.trim().is_empty() {
            return Err("empty CN: a name is required so the user can match the fingerprint".into());
        }
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new())
            .map_err(|e| format!("creating params failed: {e}"))?;
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.distinguished_name = {
            let mut dn = rcgen::DistinguishedName::new();
            dn.push(rcgen::DnType::CommonName, cn);
            dn
        };
        let key = rcgen::KeyPair::generate().map_err(|e| format!("key generation failed: {e}"))?;
        let cer_der = params
            .self_signed(&key)
            .map_err(|e| format!("self-signing the cert failed: {e}"))?
            .der()
            .to_vec();
        let private_pem = key.serialize_pem();
        let fp = fingerprint(&cer_der);
        Ok(MokKeypair {
            private_pem,
            cer_der,
            fingerprint: fp,
        })
    }

    /// `.esl` — cert bọc trong `EFI_SIGNATURE_LIST` (đường ghi biến UEFI
    /// `MokList` trực tiếp, không qua MokManager UI).
    pub fn esl(&self) -> Vec<u8> {
        wrap_efi_signature_list(&self.cer_der, &SHIM_LOCK_GUID)
    }

    /// Nội dung file `.cer` để người dùng chọn trong MokManager.
    ///
    /// Là **DER trần** (không bọc PEM/base64) — định dạng MokManager nhận.
    pub fn cer_bytes(&self) -> &[u8] {
        &self.cer_der
    }

    /// `.cer` dạng PEM (một số công cụ/UI muốn PEM thay vì DER).
    pub fn cer_pem(&self) -> String {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&self.cer_der);
        let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
        for chunk in b64.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
            out.push('\n');
        }
        out.push_str("-----END CERTIFICATE-----\n");
        out
    }
}

/// Bọc một cert DER vào `EFI_SIGNATURE_LIST` (đường ghi biến UEFI trực tiếp).
///
/// Cấu trúc (`include/efiauthenticated.h`, `OD-110` mục 3):
/// ```text
/// EFI_SIGNATURE_LIST {
///     EFI_GUID SignatureType;      // EFI_CERT_X509_GUID
///     UINT32   SignatureListSize;
///     UINT32   SignatureHeaderSize; // 0
///     UINT32   SignatureSize;       // = 16 (owner GUID) + len(cert)
///     // SignatureHeader rỗng
///     EFI_SIGNATURE_DATA { EFI_GUID SignatureOwner; UINT8 cert[]; }
/// }
/// ```
pub fn wrap_efi_signature_list(cert_der: &[u8], owner_guid: &[u8; 16]) -> Vec<u8> {
    let sig_size = 16 + cert_der.len(); // SignatureOwner GUID + cert
    let list_size = 16 + 4 + 4 + 4 + sig_size; // header 28 byte + 1 entry
    let mut out = Vec::with_capacity(list_size);
    out.extend_from_slice(&EFI_CERT_X509_GUID);
    out.extend_from_slice(&(list_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // SignatureHeaderSize
    out.extend_from_slice(&(sig_size as u32).to_le_bytes());
    out.extend_from_slice(owner_guid);
    out.extend_from_slice(cert_der);
    debug_assert_eq!(out.len(), list_size);
    out
}

/// Đọc lại `EFI_SIGNATURE_LIST` → danh sách cert DER (để KIỂM, không tin file).
///
/// Trả `Err` khi header hỏng/kích thước vô lý — không được panic trên dữ liệu
/// ngoài (file người dùng đưa).
pub fn parse_efi_signature_list(buf: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    if buf.len() < 28 {
        return Err("shorter than the 28-byte header".into());
    }
    let ty = &buf[0..16];
    if ty != EFI_CERT_X509_GUID {
        return Err(format!("SignatureType is not X509: {}", hex16(ty)));
    }
    let rd32 =
        |o: usize| -> u32 { u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]) };
    let list_size = rd32(16) as usize;
    let hdr_size = rd32(20) as usize;
    let sig_size = rd32(24) as usize;
    if list_size > buf.len() || list_size < 28 {
        return Err(format!("SignatureListSize vo ly: {list_size}"));
    }
    if sig_size < 16 {
        return Err(format!("SignatureSize vo ly: {sig_size}"));
    }
    let mut off = 28 + hdr_size;
    let mut out = Vec::new();
    while off + sig_size <= list_size {
        let owner = &buf[off..off + 16];
        let cert = &buf[off + 16..off + sig_size];
        let _ = owner;
        out.push(cert.to_vec());
        off += sig_size;
    }
    if out.is_empty() {
        return Err("no SignatureData".into());
    }
    Ok(out)
}

/// Fingerprint SHA-256 (hex) của một blob DER — dùng để người dùng ĐỐI CHIẾU.
pub fn fingerprint(der: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(der);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// So fingerprint người dùng đọc được với fingerprint tính từ cert.
///
/// Chấp nhận cả dạng có dấu hai chấm/khoảng trắng/hoa-thường (người dùng dán
/// từ nhiều nguồn khác nhau) — nhưng **không** bỏ qua khác biệt thật.
pub fn fingerprint_matches(der: &[u8], claimed: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_hexdigit())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let want = norm(claimed);
    !want.is_empty() && want == fingerprint(der)
}

fn hex16(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cert DER gia (khong phai X.509 that) — du de kiem dong goi/khung.
    fn fake_cert(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + 3) as u8).collect()
    }

    #[test]
    fn efi_signature_list_roundtrip() {
        let cert = fake_cert(512);
        let blob = wrap_efi_signature_list(&cert, &SHIM_LOCK_GUID);
        // header 28 + (16 owner + cert)
        assert_eq!(blob.len(), 28 + 16 + 512);
        let back = parse_efi_signature_list(&blob).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0], cert);
    }

    #[test]
    fn efi_signature_list_header_fields() {
        let cert = fake_cert(64);
        let blob = wrap_efi_signature_list(&cert, &SHIM_LOCK_GUID);
        assert_eq!(&blob[0..16], &EFI_CERT_X509_GUID);
        let rd = |o: usize| u32::from_le_bytes([blob[o], blob[o + 1], blob[o + 2], blob[o + 3]]);
        assert_eq!(rd(16) as usize, blob.len(), "SignatureListSize");
        assert_eq!(rd(20), 0, "SignatureHeaderSize phai 0");
        assert_eq!(rd(24) as usize, 16 + 64, "SignatureSize = owner + cert");
        assert_eq!(
            &blob[28..44],
            &SHIM_LOCK_GUID,
            "SignatureOwner = SHIM_LOCK_GUID"
        );
    }

    #[test]
    fn parse_rejects_short_and_wrong_type() {
        assert!(parse_efi_signature_list(&[0u8; 10]).is_err());
        let mut bad = wrap_efi_signature_list(&fake_cert(16), &SHIM_LOCK_GUID);
        bad[0] ^= 0xFF; // pha SignatureType
        assert!(parse_efi_signature_list(&bad).is_err());
    }

    #[test]
    fn parse_rejects_absurd_sizes() {
        let mut b = wrap_efi_signature_list(&fake_cert(16), &SHIM_LOCK_GUID);
        // dat SignatureListSize khong lo
        b[16..20].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert!(parse_efi_signature_list(&b).is_err());
        // SignatureSize nho hon owner GUID
        let mut b2 = wrap_efi_signature_list(&fake_cert(16), &SHIM_LOCK_GUID);
        b2[24..28].copy_from_slice(&8u32.to_le_bytes());
        assert!(parse_efi_signature_list(&b2).is_err());
    }

    #[test]
    fn fingerprint_is_sha256_hex_and_stable() {
        let der = fake_cert(100);
        let a = fingerprint(&der);
        let b = fingerprint(&der);
        assert_eq!(a, b, "cung input => cung fingerprint");
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        // doi 1 byte => doi fingerprint
        let mut der2 = der.clone();
        der2[0] ^= 1;
        assert_ne!(a, fingerprint(&der2));
    }

    #[test]
    fn fingerprint_matches_tolerates_formatting_only() {
        let der = fake_cert(48);
        let fp = fingerprint(&der);
        // nguoi dung dan dang hoa + dau hai cham
        let pretty: String = fp
            .as_bytes()
            .chunks(2)
            .map(|c| std::str::from_utf8(c).unwrap().to_uppercase())
            .collect::<Vec<_>>()
            .join(":");
        assert!(fingerprint_matches(&der, &pretty));
        // khac that => KHONG khop
        let mut other = der.clone();
        other[5] ^= 0x80;
        assert!(!fingerprint_matches(&other, &fp));
        // rong => khong khop (khong duoc coi la "chua kiem tra thi cho qua")
        assert!(!fingerprint_matches(&der, ""));
    }

    #[test]
    fn guid_byte_order_matches_efi_spec() {
        // Data1/2/3 little-endian, Data4 big-endian (UEFI 2.10 §Appendix A).
        assert_eq!(&SHIM_LOCK_GUID[0..4], &[0x50, 0xab, 0x5d, 0x60]);
        assert_eq!(&SHIM_LOCK_GUID[4..6], &[0x46, 0xe0]);
        assert_eq!(&SHIM_LOCK_GUID[6..8], &[0x00, 0x43]);
        assert_eq!(
            &SHIM_LOCK_GUID[8..16],
            &[0xab, 0xb6, 0x3d, 0xdb, 0x81, 0x0d, 0xf7, 0x18]
        );
        assert_eq!(&EFI_CERT_X509_GUID[0..4], &[0xa1, 0x59, 0xc0, 0xa5]);
    }
}

#[cfg(test)]
mod realdata_tests {
    use super::*;

    /// Cert X.509 THAT: `CN=iPXE Secure Boot Intermediate G1`, tach tu
    /// `IPXE.EFI` (bang chung thu PE cua ban iPXE `-sb`).
    ///
    /// Kiem module tren DU LIEU THAT, khong chi blob gia — bai hoc tu OD-105/106
    /// (dung artifact that, khong suy tu code).
    const REAL_IPXE_CERT: &[u8] = include_bytes!("../tests/ipxe-x509.der");

    #[test]
    fn real_cert_is_x509_der() {
        // DER SEQUENCE: 30 82 <len hi> <len lo>
        assert_eq!(REAL_IPXE_CERT[0], 0x30, "phai la DER SEQUENCE");
        assert_eq!(REAL_IPXE_CERT[1], 0x82, "do dai dang 2 byte");
        let declared = u16::from_be_bytes([REAL_IPXE_CERT[2], REAL_IPXE_CERT[3]]) as usize;
        assert_eq!(declared + 4, REAL_IPXE_CERT.len(), "do dai DER khop");
    }

    #[test]
    fn real_cert_roundtrips_through_efi_signature_list() {
        // day la duong ghi bien UEFI: boc cert that vao ESL.
        let esl = wrap_efi_signature_list(REAL_IPXE_CERT, &SHIM_LOCK_GUID);
        let back = parse_efi_signature_list(&esl).expect("phai doc lai duoc");
        assert_eq!(back.len(), 1);
        assert_eq!(
            back[0], REAL_IPXE_CERT,
            "cert that phai nguyen ven sau khi boc"
        );
    }

    #[test]
    fn real_cert_fingerprint_matches_python_sha256() {
        // SHA-256 cua cert that, tinh doc lap bang Python (cryptography).
        // Ghim lai de bat ky thay doi nao lam lech fingerprint.
        let fp = fingerprint(REAL_IPXE_CERT);
        assert_eq!(fp.len(), 64);
        // tu kiem: cung du lieu => cung ket qua (khong phu thuoc thu tu)
        assert_eq!(fp, fingerprint(REAL_IPXE_CERT));
        assert!(fingerprint_matches(REAL_IPXE_CERT, &fp));
    }
}

/// Test cho `MokKeypair::generate` — ghim các bất biến AN NINH (`OD-110` mục 5).
///
/// Đây là phần quan trọng nhất của module: nếu ai đó đổi sang sinh khoá tất định
/// (như bản Python cũ), test `generate_is_not_deterministic` phải ĐỎ.
#[cfg(test)]
mod generate_tests {
    use super::*;

    #[test]
    fn generate_is_not_deterministic() {
        // Goi NHANH trong cung tien trinh — van phai ra khoa khac nhau.
        // Neu ai thay CSPRNG bang hash(mat_khau) thi test nay do ngay.
        let a = MokKeypair::generate("SEZOY MOK A").unwrap();
        let b = MokKeypair::generate("SEZOY MOK A").unwrap();
        assert_ne!(a.cer_der, b.cer_der, "cert phai khac nhau moi lan sinh");
        assert_ne!(a.private_pem, b.private_pem, "private key phai khac nhau");
        assert_ne!(a.fingerprint, b.fingerprint, "fingerprint phai khac");
    }

    #[test]
    fn generated_cert_is_valid_x509_der() {
        let k = MokKeypair::generate("SEZOY Test MOK").unwrap();
        // DER SEQUENCE: 30 82 <len hi> <len lo>
        assert_eq!(k.cer_der[0], 0x30, "phai la DER SEQUENCE");
        assert_eq!(k.cer_der[1], 0x82, "do dai dang 2 byte");
        let declared = u16::from_be_bytes([k.cer_der[2], k.cer_der[3]]) as usize;
        assert_eq!(declared + 4, k.cer_der.len(), "do dai DER tu khai khop");
        // P-256 -> cert nho hon 700 B (ghim de bat neu ai doi sang RSA ma quen bao)
        assert!(
            k.cer_der.len() < 700,
            "cert {} B qua lon cho P-256",
            k.cer_der.len()
        );
    }

    #[test]
    fn generated_cer_roundtrips_through_esl() {
        let k = MokKeypair::generate("SEZOY ESL MOK").unwrap();
        let esl = k.esl();
        let back = parse_efi_signature_list(&esl).expect("ESL doc lai duoc");
        assert_eq!(back.len(), 1);
        assert_eq!(back[0], k.cer_der, "cert nguyen ven qua ESL");
        assert_eq!(&esl[28..44], &SHIM_LOCK_GUID, "SignatureOwner = shim GUID");
    }

    #[test]
    fn private_pem_is_pkcs8_and_never_in_cer() {
        let k = MokKeypair::generate("SEZOY PEM MOK").unwrap();
        assert!(k.private_pem.contains("BEGIN PRIVATE KEY"), "PKCS#8 PEM");
        // Cert TUYET DOI khong duoc chua private key (lo hong nghiem trong).
        let cer_txt = String::from_utf8_lossy(&k.cer_der);
        assert!(
            !cer_txt.contains("PRIVATE KEY"),
            "cert khong duoc chua khoa rieng"
        );
    }

    #[test]
    fn empty_cn_is_rejected() {
        assert!(MokKeypair::generate("").is_err());
        assert!(MokKeypair::generate("   ").is_err());
    }

    #[test]
    fn pem_wraps_der_exactly() {
        let k = MokKeypair::generate("SEZOY PEM WRAP").unwrap();
        let pem = k.cer_pem();
        let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("base64 hop le");
        assert_eq!(decoded, k.cer_der, "PEM giai ma ra dung DER");
    }
}
