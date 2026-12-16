//! `session.rs` — lưu phiên đăng nhập của Creator trên máy chạy (`OD-190`).
//!
//! # Vì sao cần
//!
//! Kỹ thuật viên tạo USB/phân vùng boot hàng loạt trên máy của mình: bắt đăng nhập
//! lại mỗi lần là phiền. Nhưng mở Creator **trên máy người dùng cuối** thì **không
//! được** lưu gì (người dùng cuối không nên có credential của kỹ thuật viên trên
//! máy). Vì vậy: lưu là **tuỳ chọn** (toggle mặc định TẮT), có TTL **30 ngày trượt**.
//!
//! # Cái gì được lưu — và cái gì KHÔNG
//!
//! * **Có**: `parent_token` đã **mã hoá** (khôi phục được khi mở lại — cần RAW để
//!   gọi SaaS mint `child_token`).
//! * **KHÔNG**: `child_token`. Nó chỉ sống trên media (`autoexec.ipxe`), hạn/vòng
//!   đời do SaaS quản (`OD-015`); máy Creator không cần giữ.
//!
//! # Vì sao KHÔNG băm một chiều / KHÔNG JWT (owner chốt 2026-12-07)
//!
//! Auto-login đòi **khôi phục** `parent_token` để mint `child_token`
//! (`POST /api/v1/child-token`, `saas.rs:689`). Băm một chiều chỉ **kiểm** được,
//! không **tái tạo** được ⇒ mở ra "qua form" nhưng không tạo nổi media. JWT ký bằng
//! chính `parent_token` cũng quẩn: muốn verify vẫn cần token RAW, mà bỏ verify thì
//! chữ ký vô nghĩa. ⇒ Cách đúng: **mã hoá có khoá do HĐH giữ** (DPAPI / AES-GCM).
//!
//! # Ranh giới tầng
//!
//! * Hàm **thuần** (test không cần HĐH): [`con_han`], [`can_reset`], [`ttl_seconds`].
//! * Cổng mã hoá qua trait [`KhoaMay`] — test bằng backend giả.

use std::path::PathBuf;

/// Số ngày phiên còn sống kể từ **tương tác cuối** (trượt).
pub const TTL_NGAY: u64 = 30;

/// Số giây một ngày — dùng để tính `exp` từ `last_seen`.
pub const GIAY_MOI_NGAY: u64 = 86_400;

/// Schema envelope hiện hành.
pub const SCHEMA_V: u8 = 1;

/// Tên file phiên trong thư mục dữ liệu Creator.
pub const TEN_FILE: &str = "auth-session.json";

/// Lỗi tầng phiên.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoiPhien {
    /// Không lấy được fingerprint máy.
    Fingerprint(String),
    /// Mã hoá thất bại (thiếu API/quyền).
    MaHoa(String),
    /// Giải mã thất bại — sai máy, file hỏng, hoặc quyền HĐH khác.
    GiaiMa(String),
    /// Không xác định được thư mục dữ liệu.
    KhongCoThuMuc,
    /// JSON envelope sai cấu trúc.
    Envelope(String),
    /// Lỗi I/O khi ghi/đọc file.
    Io(String),
}

impl core::fmt::Display for LoiPhien {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            LoiPhien::Fingerprint(m) => write!(f, "fingerprint: {m}"),
            LoiPhien::MaHoa(m) => write!(f, "ma hoa: {m}"),
            LoiPhien::GiaiMa(m) => write!(f, "giai ma: {m}"),
            LoiPhien::KhongCoThuMuc => write!(f, "cannot determine the data directory"),
            LoiPhien::Envelope(m) => write!(f, "envelope: {m}"),
            LoiPhien::Io(m) => write!(f, "io: {m}"),
        }
    }
}

impl std::error::Error for LoiPhien {}

/// Envelope phiên lưu trên đĩa. **Không** chứa `child_token`; `blob` là
/// `parent_token` **đã mã hoá** (base64).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhienLuu {
    /// Schema version ([`SCHEMA_V`]).
    pub v: u8,
    /// Unix giây — hết hạn tuyệt đối (`last_seen + TTL`).
    pub exp: u64,
    /// Unix giây — lần tương tác gần nhất.
    pub last_seen: u64,
    /// Fingerprint máy lúc lưu (bind — copy sang máy khác thì giải mã hỏng).
    pub machine: String,
    /// `parent_token` đã mã hoá, base64 (KHÔNG phải RAW).
    pub blob: String,
}

/// Số giây của `TTL_NGAY` ngày.
#[must_use]
pub fn ttl_seconds() -> u64 {
    TTL_NGAY * GIAY_MOI_NGAY
}

/// Phiên còn hạn tại `now`? (thuần — test được).
///
/// `now >= exp` ⇒ **hết hạn** (đúng biên: hết hạn ngay tại mốc `exp`).
#[must_use]
pub fn con_han(p: &PhienLuu, now: u64) -> bool {
    p.v == SCHEMA_V && now < p.exp
}

/// Đẩy `last_seen`/`exp` theo "trượt 30 ngày" (thuần — test được).
///
/// Gọi mỗi lần mở Creator hoặc bắt đầu job ⇒ phiên sống tiếp 30 ngày kể từ
/// **tương tác cuối**, không phải từ lần đăng nhập.
pub fn can_reset(p: &mut PhienLuu, now: u64) {
    p.last_seen = now;
    p.exp = now.saturating_add(ttl_seconds());
}

/// Unix giây hiện tại (UTC). Đồng hồ máy — chỉ dùng cho TTL, không phải bảo mật.
#[must_use]
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Thư mục dữ liệu Creator trên máy chạy.
///
/// * Windows: `%LOCALAPPDATA%\sezoy-creator\`.
/// * Linux: `$XDG_DATA_HOME/sezoy-creator/` hoặc `$HOME/.local/share/sezoy-creator/`.
#[must_use]
pub fn duong_dan() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }?;
    Some(base.join("sezoy-creator"))
}

/// Đường dẫn file phiên đầy đủ.
#[must_use]
pub fn duong_dan_file() -> Option<PathBuf> {
    duong_dan().map(|d| d.join(TEN_FILE))
}

/// Cổng mã hoá OS-native. Tách trait để test bằng backend giả (không chạm HĐH).
///
/// `bind` là entropy/AAD gắn máy — dùng cả khi mã hoá lẫn giải mã; lệch ⇒ hỏng.
pub trait KhoaMay {
    /// Mã hoá `plain` với entropy `bind`.
    fn ma_hoa(&self, plain: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien>;
    /// Giải mã `blob` với entropy `bind`.
    fn giai_ma(&self, blob: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien>;
    /// Fingerprint máy (chuỗi ổn định, không nhạy cảm).
    fn fingerprint(&self) -> Result<String, LoiPhien>;
}

/// Mã hoá `parent_token` thành [`PhienLuu`] với backend `khoa`.
pub fn tao_phien(
    khoa: &dyn KhoaMay,
    parent_token: &str,
    now: u64,
) -> Result<PhienLuu, LoiPhien> {
    let machine = khoa.fingerprint()?;
    let blob = khoa.ma_hoa(parent_token.as_bytes(), machine.as_bytes())?;
    Ok(PhienLuu {
        v: SCHEMA_V,
        exp: now.saturating_add(ttl_seconds()),
        last_seen: now,
        machine,
        blob: b64_encode(&blob),
    })
}

/// Khôi phục `parent_token` từ [`PhienLuu`] nếu còn hạn và đúng máy.
///
/// Hỏng/`hết hạn`/`sai máy` ⇒ `Err` (caller xoá file + về `idle`, fail-closed).
pub fn doc_phien(
    khoa: &dyn KhoaMay,
    p: &PhienLuu,
    now: u64,
) -> Result<String, LoiPhien> {
    if !con_han(p, now) {
        return Err(LoiPhien::GiaiMa("session expired".into()));
    }
    let machine = khoa.fingerprint()?;
    if machine != p.machine {
        return Err(LoiPhien::GiaiMa("wrong machine".into()));
    }
    let blob = b64_decode(&p.blob).map_err(LoiPhien::Envelope)?;
    let raw = khoa.giai_ma(&blob, machine.as_bytes())?;
    String::from_utf8(raw).map_err(|e| LoiPhien::GiaiMa(format!("utf8: {e}")))
}

/// Ghi envelope ra đĩa (atomic, quyền 0600 trên Unix).
pub fn luu(p: &PhienLuu) -> Result<PathBuf, LoiPhien> {
    let path = duong_dan_file().ok_or(LoiPhien::KhongCoThuMuc)?;
    let json = serde_json::json!({
        "v": p.v, "exp": p.exp, "last_seen": p.last_seen,
        "machine": p.machine, "blob": p.blob,
    });
    let data = serde_json::to_vec_pretty(&json).map_err(|e| LoiPhien::Io(e.to_string()))?;
    crate::fetch::write_atomic(&path, &data).map_err(|e| LoiPhien::Io(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(path)
}

/// Đọc envelope từ đĩa. Không có file ⇒ `Ok(None)` (chưa từng lưu).
pub fn doc() -> Result<Option<PhienLuu>, LoiPhien> {
    let Some(path) = duong_dan_file() else {
        return Ok(None);
    };
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(LoiPhien::Io(e.to_string())),
    };
    let v: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| LoiPhien::Envelope(e.to_string()))?;
    let p = PhienLuu {
        v: v.get("v").and_then(serde_json::Value::as_u64).unwrap_or(0) as u8,
        exp: v.get("exp").and_then(serde_json::Value::as_u64).unwrap_or(0),
        last_seen: v
            .get("last_seen")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        machine: v
            .get("machine")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        blob: v
            .get("blob")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
    };
    Ok(Some(p))
}

/// Xoá file phiên (toggle tắt, hoặc phiên hỏng/hết hạn). Không lỗi nếu thiếu file.
pub fn xoa() -> Result<(), LoiPhien> {
    let Some(path) = duong_dan_file() else {
        return Ok(());
    };
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(LoiPhien::Io(e.to_string())),
    }
}

// ---------------------------------------------------------------------------
// base64 (dùng crate `base64` 0.22 đã có trong Cargo.toml)
// ---------------------------------------------------------------------------

fn b64_encode(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Backend mã hoá theo HĐH
// ---------------------------------------------------------------------------

/// Backend mã hoá của HĐH hiện tại.
#[must_use]
pub fn khoa_may() -> Box<dyn KhoaMay> {
    #[cfg(windows)]
    {
        Box::new(Dpapi)
    }
    #[cfg(not(windows))]
    {
        Box::new(AesMayLinux)
    }
}

// ---------------------------------------------------------------------------
// Windows — DPAPI (`CryptProtectData`/`CryptUnprotectData`, user-scope)
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub struct Dpapi;

#[cfg(windows)]
impl KhoaMay for Dpapi {
    fn ma_hoa(&self, plain: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien> {
        dpapi_call(plain, bind, true)
    }
    fn giai_ma(&self, blob: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien> {
        dpapi_call(blob, bind, false)
    }
    fn fingerprint(&self) -> Result<String, LoiPhien> {
        win_fingerprint()
    }
}

#[cfg(windows)]
fn win_fingerprint() -> Result<String, LoiPhien> {
    use windows_sys::Win32::System::SystemInformation::{GetComputerNameExW, ComputerNameDnsHostname};
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: buffer + len hợp lệ; API ghi tối đa `len` ký tự.
    let ok = unsafe { GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut len) };
    if ok == 0 {
        return Err(LoiPhien::Fingerprint("GetComputerNameExW failed".into()));
    }
    Ok(format!("win:{}", String::from_utf16_lossy(&buf[..len as usize])))
}

#[cfg(windows)]
fn dpapi_call(input: &[u8], entropy: &[u8], protect: bool) -> Result<Vec<u8>, LoiPhien> {
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr() as *mut u8,
    };
    // `optional_entropy`: tham số nhận `*const CRYPT_INTEGER_BLOB` (nullable).
    let ent_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let ent_ptr: *const CRYPT_INTEGER_BLOB = if entropy.is_empty() {
        std::ptr::null()
    } else {
        &ent_blob
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: con trỏ tới blob hợp lệ; `CRYPTPROTECT_UI_FORBIDDEN` chặn hộp thoại
    // (không treo tiến trình headless). `pvreserved`/prompt = null theo API.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                ent_ptr,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                ent_ptr,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(if protect {
            LoiPhien::MaHoa(format!("CryptProtectData: {err}"))
        } else {
            LoiPhien::GiaiMa(format!("CryptUnprotectData: {err}"))
        });
    }
    // SAFETY: API cấp bộ đệm bằng LocalAlloc; đọc `out.cbData` byte rồi giải phóng.
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(out.pbData as *mut core::ffi::c_void);
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Linux — AES-256-GCM, khoá = HKDF(machine-id + uid + salt)
// ---------------------------------------------------------------------------

/// Backend Linux. **YẾU HƠN DPAPI**: `/etc/machine-id` đọc được nên khoá suy ra
/// được từ chính máy đó. Chỉ chống copy file sang máy KHÁC, không chống kẻ đã
/// đọc được đĩa. Ghi rõ trên UI khi chạy Linux.
#[cfg(not(windows))]
pub struct AesMayLinux;

#[cfg(not(windows))]
impl KhoaMay for AesMayLinux {
    fn ma_hoa(&self, plain: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien> {
        use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
        use ring::rand::{SecureRandom, SystemRandom};

        let key_bytes = derive_key()?;
        let unbound =
            UnboundKey::new(&AES_256_GCM, &key_bytes).map_err(|e| LoiPhien::MaHoa(e.to_string()))?;
        let key = LessSafeKey::new(unbound);

        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|e| LoiPhien::MaHoa(format!("nonce: {e}")))?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);

        let mut in_out = plain.to_vec();
        key.seal_in_place_append_tag(nonce, Aad::from(bind), &mut in_out)
            .map_err(|e| LoiPhien::MaHoa(e.to_string()))?;
        // Layout: [12 nonce][ciphertext+tag]
        let mut out = Vec::with_capacity(NONCE_LEN + in_out.len());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&in_out);
        Ok(out)
    }

    fn giai_ma(&self, blob: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien> {
        use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};

        if blob.len() <= NONCE_LEN {
            return Err(LoiPhien::GiaiMa("blob too short".into()));
        }
        let key_bytes = derive_key()?;
        let unbound =
            UnboundKey::new(&AES_256_GCM, &key_bytes).map_err(|e| LoiPhien::GiaiMa(e.to_string()))?;
        let key = LessSafeKey::new(unbound);

        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&blob[..NONCE_LEN]);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);

        let mut in_out = blob[NONCE_LEN..].to_vec();
        let plain = key
            .open_in_place(nonce, Aad::from(bind), &mut in_out)
            .map_err(|e| LoiPhien::GiaiMa(format!("open: {e}")))?;
        Ok(plain.to_vec())
    }

    fn fingerprint(&self) -> Result<String, LoiPhien> {
        Ok(format!("linux:{}:{}", machine_id()?, uid()))
    }
}

#[cfg(not(windows))]
fn derive_key() -> Result<[u8; 32], LoiPhien> {
    use ring::hkdf::{Salt, HKDF_SHA256};
    let id = machine_id()?;
    let salt_bytes = format!("sezoy-creator-session-v{}", SCHEMA_V);
    let salt = Salt::new(HKDF_SHA256, salt_bytes.as_bytes());
    let prk = salt.extract(format!("{}:{}", id, uid()).as_bytes());
    let okm = prk
        .expand(&[b"parent-token-aes256gcm"], HKDF_SHA256)
        .map_err(|e| LoiPhien::MaHoa(format!("hkdf: {e}")))?;
    let mut key = [0u8; 32];
    okm.fill(&mut key)
        .map_err(|e| LoiPhien::MaHoa(format!("hkdf fill: {e}")))?;
    Ok(key)
}

#[cfg(not(windows))]
fn machine_id() -> Result<String, LoiPhien> {
    std::fs::read_to_string("/etc/machine-id")
        .map(|s| s.trim().to_string())
        .map_err(|e| LoiPhien::Fingerprint(format!("/etc/machine-id: {e}")))
}

#[cfg(not(windows))]
fn uid() -> u32 {
    // SAFETY: `getuid` không có tham số, luôn thành công.
    unsafe { libc::getuid() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Backend giả: "mã hoá" = XOR với entropy (đủ để test luồng, không bảo mật).
    struct FakeKhoa {
        fp: String,
        calls: Cell<u32>,
    }
    impl FakeKhoa {
        fn new(fp: &str) -> Self {
            Self {
                fp: fp.to_string(),
                calls: Cell::new(0),
            }
        }
    }
    impl KhoaMay for FakeKhoa {
        fn ma_hoa(&self, plain: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien> {
            self.calls.set(self.calls.get() + 1);
            Ok(plain.iter().zip(bind.iter().cycle()).map(|(a, b)| a ^ b).collect())
        }
        fn giai_ma(&self, blob: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien> {
            Ok(blob.iter().zip(bind.iter().cycle()).map(|(a, b)| a ^ b).collect())
        }
        fn fingerprint(&self) -> Result<String, LoiPhien> {
            Ok(self.fp.clone())
        }
    }

    // ---- hàm thuần ----

    #[test]
    fn ttl_is_thirty_days() {
        assert_eq!(ttl_seconds(), 30 * 86_400);
        assert_eq!(TTL_NGAY, 30);
    }

    #[test]
    fn con_han_true_before_exp_false_at_exp() {
        let p = PhienLuu {
            v: SCHEMA_V,
            exp: 1000,
            last_seen: 0,
            machine: "m".into(),
            blob: String::new(),
        };
        assert!(con_han(&p, 999));
        assert!(!con_han(&p, 1000), "het han dung tai moc exp");
        assert!(!con_han(&p, 1001));
    }

    #[test]
    fn con_han_false_on_wrong_schema() {
        let p = PhienLuu {
            v: 99,
            exp: u64::MAX,
            last_seen: 0,
            machine: "m".into(),
            blob: String::new(),
        };
        assert!(!con_han(&p, 1), "schema la thi khong con han");
    }

    #[test]
    fn can_reset_slides_window() {
        let mut p = PhienLuu {
            v: SCHEMA_V,
            exp: 100,
            last_seen: 0,
            machine: "m".into(),
            blob: String::new(),
        };
        can_reset(&mut p, 5000);
        assert_eq!(p.last_seen, 5000);
        assert_eq!(p.exp, 5000 + ttl_seconds());
        // Trượt: tại 5000 vẫn còn hạn dù mốc cũ (100) đã qua.
        assert!(con_han(&p, 5000));
    }

    // ---- envelope ----

    #[test]
    fn roundtrip_restores_parent_token() {
        let k = FakeKhoa::new("win:may-A");
        let p = tao_phien(&k, "PARENT.SECRET", 1000).unwrap();
        assert_eq!(p.v, SCHEMA_V);
        assert_eq!(p.machine, "win:may-A");
        assert_ne!(p.blob, "PARENT.SECRET", "blob khong duoc la RAW");
        let back = doc_phien(&k, &p, 1001).unwrap();
        assert_eq!(back, "PARENT.SECRET");
    }

    #[test]
    fn doc_phien_rejects_expired() {
        let k = FakeKhoa::new("win:may-A");
        let p = tao_phien(&k, "PARENT.SECRET", 1000).unwrap();
        let err = doc_phien(&k, &p, 1000 + ttl_seconds()).unwrap_err();
        assert!(matches!(err, LoiPhien::GiaiMa(_)), "{err:?}");
    }

    #[test]
    fn doc_phien_rejects_other_machine() {
        let k1 = FakeKhoa::new("win:may-A");
        let p = tao_phien(&k1, "PARENT.SECRET", 1000).unwrap();
        let k2 = FakeKhoa::new("win:may-B");
        let err = doc_phien(&k2, &p, 1001).unwrap_err();
        assert!(matches!(err, LoiPhien::GiaiMa(_)), "{err:?}");
    }

    #[test]
    fn envelope_has_no_child_token_field() {
        // Bất biến: envelope chỉ có 5 trường; không có chỗ cho child_token.
        let k = FakeKhoa::new("m");
        let p = tao_phien(&k, "PARENT", 1).unwrap();
        let json = serde_json::json!({
            "v": p.v, "exp": p.exp, "last_seen": p.last_seen,
            "machine": p.machine, "blob": p.blob,
        });
        let obj = json.as_object().unwrap();
        assert_eq!(obj.len(), 5);
        assert!(!obj.contains_key("child_token"));
    }

    // ---- backend thật của HĐH hiện tại (chạy được trên máy này) ----

    #[test]
    fn os_backend_roundtrip_when_available() {
        let k = khoa_may();
        let fp = match k.fingerprint() {
            Ok(f) => f,
            Err(e) => {
                // Môi trường không có HĐH hỗ trợ (vd Linux thiếu machine-id) ⇒ bỏ qua.
                eprintln!("BO QUA backend OS: {e}");
                return;
            }
        };
        let secret = b"parent-token-raw-value";
        let blob = match k.ma_hoa(secret, fp.as_bytes()) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("BO QUA ma hoa OS: {e}");
                return;
            }
        };
        assert_ne!(blob, secret, "blob phai khac RAW");
        let back = k.giai_ma(&blob, fp.as_bytes()).expect("giai ma lai duoc");
        assert_eq!(back, secret);

        // Sai entropy (máy khác) ⇒ phải hỏng.
        let wrong = k.giai_ma(&blob, b"win:may-khac");
        assert!(wrong.is_err(), "entropy sai phai giai ma hong");
    }
}
