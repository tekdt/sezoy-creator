//! Logo SEZOY nhung cho web UI (`CH-1237`).
//!
//! Nguon: `logo-256.png` 256x256 trong repo SEZOY, ma hoa base64 hardcode
//! tai day (khong doc file luc chay). Dung o hai noi: thay chu `S` trong
//! brand-mark cua topbar va favicon cua trang (data URI + route
//! `/favicon.ico`). Doi logo = thay lai chuoi nay bang base64 cua PNG moi.

/// PNG logo SEZOY (256x256) dang base64, cat thanh cac dong 100 ky tu.
pub const SEZOY_LOGO_PNG_B64: &str = concat!(
    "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"
);

/// Placeholder trong `webui/index.html`, duoc thay bang
/// [`SEZOY_LOGO_PNG_B64`] khi dung HTML (`httpview::index_html`).
pub const LOGO_PLACEHOLDER: &str = "__SEZOY_LOGO_B64__";

pub(crate) fn decode_base64(s: &str) -> Vec<u8> {
    fn val(b: u8) -> u32 {
        match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => 0, // '=' padding
        }
    }
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for quad in bytes.chunks(4) {
        if quad.len() < 4 {
            break;
        }
        let n = (val(quad[0]) << 18) | (val(quad[1]) << 12) | (val(quad[2]) << 6) | val(quad[3]);
        out.push((n >> 16) as u8);
        if quad[2] != b'=' {
            out.push((n >> 8) as u8);
        }
        if quad[3] != b'=' {
            out.push(n as u8);
        }
    }
    out
}

/// Byte PNG da giai ma (cache mot lan cho ca qua trinh).
pub fn png_bytes() -> &'static [u8] {
    static CACHE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| decode_base64(SEZOY_LOGO_PNG_B64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_logo_decodes_to_png() {
        let png = png_bytes();
        // PNG 256x256 goc 16850 byte; mo dau phai la chu ky PNG.
        assert_eq!(png.len(), 16850);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
    }

    #[test]
    fn base64_is_well_formed() {
        assert_eq!(SEZOY_LOGO_PNG_B64.len() % 4, 0);
        assert!(SEZOY_LOGO_PNG_B64.starts_with("iVBORw0KGgo"));
    }
}
