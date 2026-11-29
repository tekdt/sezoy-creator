//! `obf` — giữ khoá công khai SaaS **dạng XOR-split at rest**, giải mã CHỈ khi
//! dùng trong RAM (`zeroize::Zeroizing`), không để plaintext thường trú.
//!
//! Cùng cơ chế với Client Connector (`sezoy-connector/src/obf.rs`) và SEZOY
//! binary (`config_original.py:217-238`, `ui/utils/saas_client.py:89-100`):
//! keystream `S` (64 byte, lặp lại) tách thành `STREAM_A` + `STREAM_B =
//! STREAM_A xor S`; dữ liệu là `DATA = der xor S`. Không hằng số đơn lẻ nào là
//! khoá, và không có PEM/DER nguyên văn trong source để `strings`/grep nhặt.
//!
//! ⚠️ `OD-032` hệ quả 3: obfuscation **KHÔNG** phải lớp bảo vệ chính. Ở đây chỉ
//! giữ **public key** (`OD-005`), nên dù dịch ngược cũng không ký được ticket.
//! Mục tiêu chỉ là tránh lộ PEM trần trong artifact.
//!
//! `kid=saas-dev-r1` là kênh ĐANG hoạt động trên production (`signing.active_kid`).

use zeroize::Zeroizing;

// ── Hằng số sinh tự động từ `public_key_r1.pem` (PKCS#1 DER, 270 byte) ──────
// Sinh bằng `tools/gen_obf_consts.py` (repo `sezoy-connector`); KHÔNG sửa tay.
mod consts_r1 {
    include!("obf_consts_r1.rs");
}

/// Giải mã một bộ `(DATA, STREAM_A, STREAM_B)` về DER, cấp phát `Zeroizing`
/// để bộ đệm plaintext bị xoá khi drop.
fn decode(data: &[u8], stream_a: &[u8], stream_b: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    let len = stream_a.len();
    for i in 0..data.len() {
        // keystream = STREAM_A xor STREAM_B, lặp theo chu kỳ 64 byte.
        let key = stream_a[i % len] ^ stream_b[i % len];
        out.push(data[i] ^ key);
    }
    Zeroizing::new(out)
}

/// Giải mã public key r1 (PKCS#1 DER) — kênh ĐANG dùng trên production.
///
/// Gọi **ngay trước** khi verify rồi để nó rơi khỏi scope: plaintext chỉ sống
/// trong thời gian verify, không lưu trong struct toàn cục.
pub fn r1_public_key_der() -> Zeroizing<Vec<u8>> {
    decode(&consts_r1::DATA, &consts_r1::STREAM_A, &consts_r1::STREAM_B)
}

/// `kid` kênh r1 (đang hoạt động) — `OD-020`.
pub const KID_R1: &str = "saas-dev-r1";

/// Chọn public key theo `kid`. `kid` lạ ⇒ `None` (KHÔNG fallback thử mọi khoá).
///
/// `kid` phải đọc từ **payload đã nằm trong phần ký**; đổi `kid` ⇒ chữ ký
/// không khớp khoá mới ⇒ `BadSignature`, nên đây không phải đường tấn công.
pub fn public_key_der_for_kid(kid: &str) -> Option<Zeroizing<Vec<u8>>> {
    match kid {
        KID_R1 => Some(r1_public_key_der()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_to_pkcs1_rsa2048_header() {
        let der = r1_public_key_der();
        // PKCS#1 RSAPublicKey DER cho RSA-2048:
        //   30 82 01 0A            SEQUENCE (len 266)
        //   02 82 01 01 00 ..      INTEGER modulus (257 byte, có 0x00 đệm)
        assert_eq!(der.len(), 270, "RSA-2048 PKCS#1 DER phải dài 270 byte");
        assert_eq!(
            &der[..8],
            &[0x30, 0x82, 0x01, 0x0A, 0x02, 0x82, 0x01, 0x01],
            "header không phải RSAPublicKey DER"
        );
    }

    #[test]
    fn public_key_der_for_kid_maps_known_and_rejects_unknown() {
        assert_eq!(
            public_key_der_for_kid(KID_R1).unwrap().as_slice(),
            r1_public_key_der().as_slice()
        );
        assert!(public_key_der_for_kid("saas-evil-r9").is_none());
    }

    #[test]
    fn no_plaintext_pem_in_source() {
        // Nếu ai dán PEM trần vào file, test này bắt được. Ghép chuỗi để chính
        // test này không chứa nguyên văn marker (nếu không, test tự báo sai).
        let src = include_str!("obf_consts_r1.rs");
        let a = concat!("BEGIN", " ", "PUBLIC KEY");
        let b = concat!("BEGIN RSA", " ", "PUBLIC KEY");
        assert!(!src.contains(a), "có PEM trần trong obf_consts_r1.rs");
        assert!(!src.contains(b), "có PEM trần trong obf_consts_r1.rs");
    }

    #[test]
    fn xor_split_is_not_a_single_constant() {
        assert_ne!(consts_r1::STREAM_A, consts_r1::STREAM_B);
    }
}