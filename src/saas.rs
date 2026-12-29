//! `saas.rs` — **Device Authorization Grant (RFC 8628)** + writer `sezoy-client.json`.
//!
//! ## Vì sao module này tồn tại (`OD-134`/`OD-146`, kế hoạch §8.2)
//!
//! `sezoy-creator` là **PUBLIC CLIENT**: mã nguồn mở, không giữ `client_secret`,
//! không có callback. Nhúng mật khẩu/token vào app là sai. RFC 8628 cho phép một
//! thiết bị xin quyền bằng một mã ngắn để **người dùng duyệt trên trình duyệt**
//! (`SEZOY_CONNECTOR_TESTBED_REVISED_v2.2.md` §6.1; phía SaaS đã có
//! `DeviceService.php:104`):
//!
//! ```text
//! 1. POST {base}/api/v1/device/authorize   {client_label}
//!      -> device_code (bi mat), user_code, verification_uri, interval, expires_in
//! 2. POST {base}/api/v1/device/token       {device_code}   (lap moi `interval`)
//!      -> authorization_pending | slow_down | access_denied | expired_token
//! 3. khi duyet -> {parent_token}  (tra DUNG MOT LAN)
//! 4. POST {base}/api/v1/child-token        {parent_token, label}
//!      -> child_token = `bootstrap_token` dai han cho USB (OD-015: USB song 10 nam)
//! ```
//!
//! Sau đó [`write_client_config`] ghi `sezoy-client.json` (§6.1) để Client
//! Connector / SEZOY-OSD đọc lúc boot.
//!
//! ## Bất biến an ninh (không được nới, `OD-031`/rule 7)
//!
//! 1. **KHÔNG log/in private key/token.** [`Secret`] che giá trị trong `Debug`;
//!    struct mang token chỉ dùng [`Secret`] nên `{{:?}}`/log không rò rỉ.
//! 2. **Chỉ gửi token tới đúng `base_url`** cấu hình; từ chối `http://` trần
//!    (chỉ cho loopback lab) trước khi gửi.
//! 3. **Fail closed**: file `sezoy-client.json` ghi ra phải hợp lệ (§6.1) —
//!    [`ClientConfig::validate`] chạy TRƯỚC khi ghi; cấu hình hỏng ⇒ lỗi, không
//!    ghi file nửa vời.
//! 4. **Creator KHÔNG tạo `.sezoy-ready`.** Marker đó do **connector** ghi SAU khi
//!    bind listener (§6.2); tạo trước sẽ phá hợp đồng fail-closed của OSD. Ở đây
//!    [`ready_marker_path`] chỉ TÍNH đường dẫn (để GUI hiển thị), không ghi.
//!
//! ## Verify chữ ký envelope (`OD-008`/`OD-009`)
//!
//! Mọi response của SaaS là **envelope có ký** `{payload, signature}` (§1.1,
//! `ApiResponse.php:29`). [`verify_body`] — dùng bởi [`device_authorize`],
//! [`poll_device_token`] và [`issue_child_token`] — verify **MỌI** response kể cả
//! 4xx/5xx TRƯỚC khi parse (fail closed):
//!
//! * canonical = `serde_json::to_vec(payload)`; `serde_json::Value` dùng
//!   `BTreeMap` (không bật `preserve_order`) nên khoá được sắp **mọi cấp** —
//!   khớp `TicketIssuer::ksortRecursive` — và không escape Unicode/`/` (khớp
//!   `JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES`).
//! * RSA-2048 PKCS#1 v1.5 + SHA-256 (`TicketIssuer.php:104-125`); public key r1
//!   nhúng **XOR-at-rest** trong [`crate::obf`], giải mã vào RAM chỉ lúc verify.
//! * `kid` lạ ⇒ **REJECT**, không fallback thử khoá khác (`OD-020` luật 3).
//!
//! `parse_*` chỉ giữ hình dạng (unit test dùng envelope giả); đường production
//! luôn đi qua [`verify_body`].

use std::fmt;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use ring::signature::{UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use sha2::{Digest, Sha256};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::obf;

/// Tên file cấu hình connector (§6.1) — cạnh `sezoy-connector.exe` trên boot media.
pub const CONFIG_FILE_NAME: &str = "sezoy-client.json";

/// Marker connector ghi **sau khi bind** (§6.2). Creator KHÔNG tạo file này.
pub const READY_MARKER_FILE: &str = ".sezoy-ready";

/// `schema_version` của `sezoy-client.json` (§6.1).
pub const SCHEMA_VERSION: u32 = 1;

/// Mode cho WinPE/Windows (§6.1: artifact khoá mode theo platform).
pub const WINDOWS_MODE: &str = "iscsi";

/// Mode cho Linux Stage 1 (§6.1).
pub const LINUX_MODE: &str = "nbd";

/// Cổng loopback **cố định** cho connector (`CH-1079`) — khớp
/// `sezoy-core::client_boot::LOCAL_BIND_PORT`. OSD/WinPE và Linux Stage 1 chỉ
/// kết nối `127.0.0.1:13260`; `13260 ≠ 3260` (cổng iSCSI chuẩn) nên không đụng
/// target/initiator thật.
pub const LOCAL_BIND_PORT: u16 = 13260;

/// `local_bind` cố định — creator **luôn** ghi đúng giá trị này, không nhận
/// cổng khác (`CH-1079`).
pub const LOCAL_BIND: &str = "127.0.0.1:13260";

/// `interval` mặc định khi server không trả (RFC 8628 khuyến nghị 5 s).
pub const DEFAULT_INTERVAL_SEC: u64 = 5;

/// `expires_in` mặc định khi server không trả.
pub const DEFAULT_EXPIRES_SEC: u64 = 600;

// ───────────────────────────── Secret ─────────────────────────────

/// Chuỗi bí mật (token). `Debug` **che giá trị** để không rò rỉ qua log/`{{:?}}`.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Bọc một chuỗi bí mật có sẵn.
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// Giá trị thật — **chỉ** gọi ở nơi bắt buộc (tạo request, ghi config).
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// `true` ⇔ rỗng (chưa có token).
    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    /// Phần **công khai** của `child_token` dạng `<id>.<secret>` — `<id>`.
    ///
    /// Chỉ `<id>` được nhúng vào URL iPXE pha 1 (`OD-014`/`OD-124`); phần
    /// `<secret>` **không bao giờ** rời khỏi `sezoy-client.json`.
    pub fn public_id(&self) -> Option<&str> {
        let (id, secret) = self.0.split_once('.')?;
        if id.is_empty() || secret.is_empty() {
            None
        } else {
            Some(id)
        }
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Không in giá trị, chỉ in độ dài — đủ để chẩn đoán "có token hay không".
        write!(f, "Secret(<{} chars, redacted>)", self.0.chars().count())
    }
}

/// Hạn mức do SaaS cấp trong response `/child-token` (`OD-014`/`OD-038`).
///
/// Creator **chỉ hiển thị** (`used`/`limit`/`remaining`); mọi quyết định nâng
/// hay thu hồi nằm ở SaaS. Đây là dữ liệu công khai của tài khoản, không phải
/// secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    pub used: u64,
    pub limit: u64,
    pub remaining: u64,
}

/// Kết quả `/child-token`: token `<id>.<secret>` + hạn mức kèm theo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildToken {
    pub token: Secret,
    pub quota: Option<Quota>,
}

impl ChildToken {
    /// `child_token_id` — phần **công khai** trước dấu `.` (định danh dùng
    /// trong URL iPXE pha 1). `None` nếu token không đúng dạng `<id>.<secret>`.
    pub fn public_id(&self) -> Option<&str> {
        self.token.public_id()
    }
}

/// Thông tin một child token đã cấp. `CH-1249`: kèm secret đầy đủ
/// `<id>.<secret>` **khi SaaS có bản lưu khôi phục được** trong SecretVault
/// (AES-256-GCM bằng khoá suy từ pepper, ghi lúc cấp token) — chỉ trả cho
/// caller đã xác thực bằng chính parent token qua envelope đã ký. Token cấp
/// trước `CH-1249` chỉ còn hash phía SaaS ⇒ `token` là `None` (không khôi
/// phục được, không đoán).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildTokenInfo {
    /// Định danh công khai của token.
    pub id: String,
    /// Nhãn lúc tạo (có thể rỗng).
    pub label: String,
    /// `active` / `revoked` / trạng thái khác từ SaaS.
    pub status: String,
    /// Đã bind với một máy (đã có lần boot đầu ghi bo mạch) hay chưa.
    pub bound: bool,
    /// Mốc bind (ISO-8601) nếu đã bind, rỗng nếu chưa.
    pub bound_at: String,
    /// Mốc tạo token.
    pub created_at: String,
    /// Mốc dùng gần nhất, rỗng nếu chưa dùng.
    pub last_seen_at: String,
    /// Secret đầy đủ `<id>.<secret>` nếu SaaS trả bản lưu khôi phục được
    /// (`CH-1249`); `<id>` trong secret phải khớp `id` nếu không bị bỏ.
    pub token: Option<Secret>,
}

/// Connector của tenant (discovery, `CH-1382`): client nối viewer qua
/// `host:port` này. `id` là `connector_id` công khai của SaaS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorInfo {
    pub id: String,
    pub host: String,
    pub port: u16,
}

/// Kết quả `/child-tokens`: danh sách token của client + quota hiện tại,
/// kèm connector của tenant khi SaaS có cấp (`CH-1382`; SaaS cũ ⇒ `None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildTokenList {
    pub tokens: Vec<ChildTokenInfo>,
    pub quota: Option<Quota>,
    pub connector: Option<ConnectorInfo>,
}

// ───────────────────────────── Transport ─────────────────────────────

/// Một response HTTP thô.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

/// Kênh HTTP tới SaaS. Tách trait để test luồng poll **không cần mạng**.
pub trait Transport {
    /// `POST` JSON tới `url`; trả `(status, body)`.
    fn post_json(&mut self, url: &str, body: &str) -> Result<Response, SaasError>;
    /// Bật/tắt bỏ qua xác thực chứng chỉ cho **request kế tiếp**. Mặc định
    /// no-op (transport giả trong test không cần); `CurlTransport` ghi cờ.
    /// Chỉ dùng cho kênh binary của tenant (`binary_heartbeat`) — xem
    /// [`CurlTransport::insecure`]. Caller phải tắt lại ngay sau khi dùng.
    fn set_insecure(&mut self, _insecure: bool) {}
}

/// Transport thật: gọi `curl`. Body đi qua **stdin** (`--data-binary @-`) nên
/// token KHÔNG lộ trong argv (không hiện ở danh sách tiến trình của máy).
pub struct CurlTransport {
    /// Đường dẫn binary `curl`.
    pub curl: String,
    /// Timeout mỗi request (giây).
    pub max_time_sec: u64,
    /// Bỏ qua xác thực chứng chỉ TLS (`-k`). CHỈ bật cho kênh tới **binary của
    /// tenant** (`binary_heartbeat`, `CH-1394`): binary tự ký chứng chỉ cho IP
    /// (`connector-ca`) nên curl xác thực nghiêm ngặt sẽ chết ở bước TLS
    /// (`SEC_E_UNTRUSTED_ROOT`) và presence luôn rỗng. Mọi kênh SaaS chính thức
    /// giữ cờ này = false — không nới lỏng xác thực cho `tekdt.org`.
    pub insecure: bool,
}

impl Default for CurlTransport {
    fn default() -> Self {
        let curl = if cfg!(windows) { "curl.exe" } else { "curl" }.to_string();
        CurlTransport {
            curl,
            max_time_sec: 30,
            insecure: false,
        }
    }
}

impl Transport for CurlTransport {
    fn post_json(&mut self, url: &str, body: &str) -> Result<Response, SaasError> {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let mut curl_args: Vec<String> = vec![
            "-sS".to_string(),
            "-o".to_string(),
            "-".to_string(),
            "-w".to_string(),
            "\n%{http_code}".to_string(),
            "--max-time".to_string(),
            self.max_time_sec.to_string(),
            "-H".to_string(),
            "Content-Type: application/json".to_string(),
        ];
        if self.insecure {
            curl_args.push("-k".to_string());
        }
        curl_args.extend(["--data-binary".to_string(), "@-".to_string(), url.to_string()]);

        let mut child = Command::new(&self.curl)
            .args(&curl_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| SaasError::Transport(format!("cannot run curl: {e}")))?;

        child
            .stdin
            .take()
            .ok_or_else(|| SaasError::Transport("curl: cannot open stdin".into()))?
            .write_all(body.as_bytes())
            .map_err(|e| SaasError::Transport(format!("curl: writing stdin failed: {e}")))?;

        let out = child
            .wait_with_output()
            .map_err(|e| SaasError::Transport(format!("curl: waiting for output failed: {e}")))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.lines().next().unwrap_or("").trim();
            return Err(SaasError::Transport(format!(
                "curl exit {}: {line}",
                out.status.code().unwrap_or(-1)
            )));
        }

        let text = String::from_utf8_lossy(&out.stdout);
        let (body, status) = split_trailing_status(&text)
            .ok_or_else(|| SaasError::Transport("curl: missing HTTP code".into()))?;
        Ok(Response { status, body })
    }

    fn set_insecure(&mut self, insecure: bool) {
        self.insecure = insecure;
    }
}

/// Tách mã HTTP ở dòng cuối (`-w "\n%{http_code}"`) khỏi body.
fn split_trailing_status(text: &str) -> Option<(String, u16)> {
    let idx = text.rfind('\n')?;
    let code: u16 = text[idx + 1..].trim().parse().ok()?;
    Some((text[..idx].to_string(), code))
}

// ───────────────────────────── Lỗi ─────────────────────────────

/// Lỗi verify envelope — mọi biến thể đều **fail closed** (`OD-008`/`OD-009`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    /// Envelope không phải JSON object.
    NotObject,
    /// Thiếu/rỗng `signature`.
    MissingSignature,
    /// Thiếu `payload` hoặc không phải object.
    MissingPayload,
    /// Thiếu/rỗng `payload.kid`.
    MissingKid,
    /// `kid` không thuộc keyring (`OD-020` luật 3).
    UnknownKid,
    /// `signature` không phải base64 hợp lệ.
    BadSignatureB64,
    /// Chữ ký không khớp canonical.
    BadSignature,
    /// Body không phải JSON.
    BadJson,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::NotObject => write!(f, "response is not an object"),
            VerifyError::MissingSignature => write!(f, "missing signature"),
            VerifyError::MissingPayload => write!(f, "missing payload"),
            VerifyError::MissingKid => write!(f, "missing kid"),
            VerifyError::UnknownKid => write!(f, "kid is foreign (not in keyring r1)"),
            VerifyError::BadSignatureB64 => write!(f, "signature is not base64"),
            VerifyError::BadSignature => write!(f, "bad signature"),
            VerifyError::BadJson => write!(f, "body is not JSON"),
        }
    }
}

impl std::error::Error for VerifyError {}

/// Lỗi khi nói chuyện với SaaS. Mã ngắn, **không** chứa token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaasError {
    /// Không gọi được mạng / curl hỏng.
    Transport(String),
    /// HTTP lỗi bất ngờ (giữ `code` do server trả, KHÔNG phải nội bộ).
    Http { status: u16, code: String },
    /// Response sai hình dạng (thiếu envelope/field).
    Malformed(&'static str),
    /// Envelope không verify được (`OD-008`) — fail closed.
    Verify(VerifyError),
    /// Người dùng bấm từ chối (`access_denied`).
    AccessDenied,
    /// Lượt uỷ quyền hết hạn (`expired_token`) trước khi được duyệt.
    Expired,
    /// Mã thiết bị không hợp lệ / đã dùng (`invalid_grant`).
    InvalidGrant,
    /// `base_url` không phải `https://` (hay loopback lab) — chặn trước khi gửi.
    InsecureUrl,
    /// Gọi sai thứ tự trong máy trạng thái xác thực (`auth.rs`).
    WrongState(&'static str),
    /// Cấu hình `sezoy-client.json` không hợp lệ ([`ConfigError`]).
    Config(ConfigError),
}

impl fmt::Display for SaasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaasError::Transport(m) => write!(f, "transport: {m}"),
            SaasError::Http { status, code } => {
                write!(
                    f,
                    "http {status} (code={})",
                    if code.is_empty() { "-" } else { code }
                )
            }
            SaasError::Malformed(m) => write!(f, "malformed response: {m}"),
            SaasError::Verify(e) => write!(f, "verify envelope: {e}"),
            SaasError::AccessDenied => write!(f, "the user denied (access_denied)"),
            SaasError::Expired => write!(f, "the authorization grant expired (expired_token)"),
            SaasError::InvalidGrant => write!(f, "invalid device code (invalid_grant)"),
            SaasError::InsecureUrl => write!(f, "base_url is not https (or a loopback lab)"),
            SaasError::WrongState(s) => write!(f, "wrong auth state order: {s}"),
            SaasError::Config(e) => write!(f, "invalid client configuration: {}", e.code()),
        }
    }
}

impl std::error::Error for SaasError {}

// ───────────────────────────── Kiểu dữ liệu ─────────────────────────────

/// Kết quả `POST /api/v1/device/authorize`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceAuthorization {
    /// Bí mật dùng để poll (KHÔNG hiển thị cho người dùng).
    pub device_code: Secret,
    /// Mã ngắn người dùng gõ trên trình duyệt (`XXXX-XXXX`).
    pub user_code: String,
    /// URL duyệt (`/saas/device`).
    pub verification_uri: String,
    /// URL duyệt kèm mã sẵn (`?code=...`).
    pub verification_uri_complete: String,
    /// Thời gian sống (giây).
    pub expires_in: u64,
    /// Khoảng poll ban đầu (giây).
    pub interval: u64,
}

/// Kết quả một lần `POST /api/v1/device/token`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollOutcome {
    /// Chưa duyệt — poll lại sau `interval` giây.
    Pending { interval: u64 },
    /// Poll quá nhanh — tăng khoảng chờ (RFC 8628).
    SlowDown { interval: u64 },
    /// Đã duyệt — có `parent_token` (trả đúng một lần).
    Authorized { parent_token: Secret },
    /// Người dùng từ chối.
    Denied,
    /// Hết hạn.
    Expired,
    /// Mã không tồn tại/đã tiêu thụ.
    InvalidGrant,
}

// ───────────────────────────── Verify envelope ─────────────────────────────

/// Chuỗi canonical để verify — PHẢI khớp `TicketIssuer::canonical()` (PHP).
///
/// `serde_json::Value` (không bật `preserve_order`) dùng `BTreeMap`, nên
/// `to_vec` sắp khoá **mọi cấp** đúng như `ksortRecursive`; và nó không escape
/// Unicode/`/` — khớp `JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES`.
pub fn canonical(payload: &Value) -> Vec<u8> {
    serde_json::to_vec(payload).expect("serde_json::Value always serializes")
}

/// Verify envelope `{payload, signature}` bằng public key DER (PKCS#1).
///
/// Trả `payload` khi hợp lệ; mọi trường hợp khác là `Err` (fail closed).
pub fn verify_envelope(envelope: &Value, pubkey_der: &[u8]) -> Result<Value, VerifyError> {
    let obj = envelope.as_object().ok_or(VerifyError::NotObject)?;

    let sig_b64 = obj
        .get("signature")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(VerifyError::MissingSignature)?;

    let payload = obj
        .get("payload")
        .and_then(Value::as_object)
        .ok_or(VerifyError::MissingPayload)?;

    // `kid` bắt buộc có, nhưng KHÔNG ghim hằng số: khoá đã do caller chọn.
    payload
        .get("kid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(VerifyError::MissingKid)?;

    let sig = B64
        .decode(sig_b64)
        .map_err(|_| VerifyError::BadSignatureB64)?;

    let payload_val = Value::Object(payload.clone());
    let msg = canonical(&payload_val);

    let key = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pubkey_der);
    key.verify(&msg, &sig)
        .map_err(|_| VerifyError::BadSignature)?;
    Ok(payload_val)
}

/// Chọn public key theo `kid` TRONG payload rồi verify (`OD-020` luật 3).
///
/// `kid` được đọc từ `payload` (phần nằm trong chữ ký); `kid` không thuộc
/// keyring ⇒ `UnknownKid` ngay, KHÔNG fallback thử mọi khoá.
pub fn verify_envelope_for_kid(envelope: &Value) -> Result<Value, VerifyError> {
    let kid = envelope
        .as_object()
        .ok_or(VerifyError::NotObject)?
        .get("payload")
        .and_then(Value::as_object)
        .ok_or(VerifyError::MissingPayload)?
        .get("kid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(VerifyError::MissingKid)?;

    let der = obf::public_key_der_for_kid(kid).ok_or(VerifyError::UnknownKid)?;
    verify_envelope(envelope, der.as_slice())
}

/// Parse body thô → verify envelope → trả `payload` (fail closed, `OD-008`).
///
/// Đây là cửa duy nhất của đường production; mọi endpoint gọi nó TRƯỚC khi
/// đọc field.
pub fn verify_body(raw: &str) -> Result<Value, VerifyError> {
    let v: Value = serde_json::from_str(raw).map_err(|_| VerifyError::BadJson)?;
    verify_envelope_for_kid(&v)
}

/// Bóc `payload` khỏi envelope **KHÔNG verify** — chỉ dùng cho unit test
/// `parse_*` và giữ hình dạng lỗi cũ. Đường production dùng [`verify_body`].
fn payload_of(raw: &str) -> Result<Value, SaasError> {
    let v: Value = serde_json::from_str(raw).map_err(|_| SaasError::Malformed("json"))?;
    match v.get("payload") {
        Some(p) if p.is_object() => Ok(p.clone()),
        _ => Err(SaasError::Malformed("envelope")),
    }
}

/// [`payload_of`] + verify (`OD-008`). Dùng ở các hàm endpoint production.
fn payload_of_verified(raw: &str) -> Result<Value, SaasError> {
    verify_body(raw).map_err(SaasError::Verify)
}

fn get_str<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str)
}

fn get_u64(p: &Value, key: &str) -> Option<u64> {
    p.get(key).and_then(Value::as_u64)
}

fn error_code(p: &Value) -> String {
    get_str(p, "code").unwrap_or_default().to_string()
}

/// Parse response của `device/authorize` (§6.1) — **không verify** (unit test).
pub fn parse_authorize(status: u16, raw: &str) -> Result<DeviceAuthorization, SaasError> {
    parse_authorize_payload(status, &payload_of(raw)?)
}

fn parse_authorize_payload(status: u16, p: &Value) -> Result<DeviceAuthorization, SaasError> {
    if status != 200 || get_str(p, "status") != Some("ok") {
        return Err(SaasError::Http {
            status,
            code: error_code(p),
        });
    }
    let device_code = get_str(p, "device_code")
        .filter(|s| !s.trim().is_empty())
        .ok_or(SaasError::Malformed("device_code"))?;
    Ok(DeviceAuthorization {
        device_code: Secret::new(device_code),
        user_code: get_str(p, "user_code").unwrap_or_default().to_string(),
        verification_uri: get_str(p, "verification_uri")
            .unwrap_or_default()
            .to_string(),
        verification_uri_complete: get_str(p, "verification_uri_complete")
            .unwrap_or_default()
            .to_string(),
        expires_in: get_u64(p, "expires_in").unwrap_or(DEFAULT_EXPIRES_SEC),
        interval: get_u64(p, "interval").unwrap_or(DEFAULT_INTERVAL_SEC),
    })
}

/// Parse response của `device/token` (RFC 8628 §3.5) — **không verify** (unit test).
pub fn parse_poll(status: u16, raw: &str) -> Result<PollOutcome, SaasError> {
    parse_poll_payload(status, &payload_of(raw)?)
}

fn parse_poll_payload(status: u16, p: &Value) -> Result<PollOutcome, SaasError> {
    // `OD-177`: PHP `DeviceService::poll` trang thai duyet tra
    // `{parent_token, client_account, rotated}` (`ClientService::rotateParentTokenForClient`)
    // — **KHÔNG** có `status:"ok"`. Nhan dien theo `parent_token` khong rong.
    // `OD-009`: `status:"error"` tren 2xx van la loi.
    let approved = get_str(p, "parent_token").is_some_and(|s| !s.trim().is_empty())
        && get_str(p, "status") != Some("error");
    if approved {
        let token = get_str(p, "parent_token")
            .filter(|s| !s.trim().is_empty())
            .ok_or(SaasError::Malformed("parent_token"))?;
        return Ok(PollOutcome::Authorized {
            parent_token: Secret::new(token),
        });
    }
    let interval = get_u64(p, "interval").unwrap_or(DEFAULT_INTERVAL_SEC);
    match error_code(p).as_str() {
        "authorization_pending" => Ok(PollOutcome::Pending { interval }),
        "slow_down" => Ok(PollOutcome::SlowDown { interval }),
        "access_denied" => Ok(PollOutcome::Denied),
        "expired_token" => Ok(PollOutcome::Expired),
        "invalid_grant" => Ok(PollOutcome::InvalidGrant),
        other => Err(SaasError::Http {
            status,
            code: other.to_string(),
        }),
    }
}

/// Parse response của `child-token` — trả `child_token` = `bootstrap_token`
/// (`<id>.<secret>`) + `quota` (**không verify**, unit test).
pub fn parse_child_token(status: u16, raw: &str) -> Result<ChildToken, SaasError> {
    parse_child_token_payload(status, &payload_of(raw)?)
}

fn parse_child_token_payload(status: u16, p: &Value) -> Result<ChildToken, SaasError> {
    // `OD-177`: PHP `ClientService::issueForRow` trả
    // `{child_token, quota}` — **KHÔNG** có `status:"ok"`. Cùng hợp đồng như
    // `parent-token`: 200 + `child_token` không rỗng; `status:"error"` vẫn lỗi.
    let is_error = get_str(p, "status") == Some("error");
    if status == 200 && !is_error {
        let token = get_str(p, "child_token")
            .filter(|s| !s.trim().is_empty())
            .ok_or(SaasError::Malformed("child_token"))?;
        let quota = p.get("quota").and_then(quota_from_value);
        return Ok(ChildToken {
            token: Secret::new(token),
            quota,
        });
    }
    Err(SaasError::Http {
        status,
        code: error_code(p),
    })
}

/// Parse response của `child-tokens` — danh sách token + quota (**không
/// verify**, unit test). Thiếu cột nào thì mặc định rỗng/false, trừ mảng
/// `child_tokens` bắt buộc ở 200 (thiếu ⇒ sai hình dạng).
pub fn parse_child_token_list(status: u16, raw: &str) -> Result<ChildTokenList, SaasError> {
    parse_child_token_list_payload(status, &payload_of(raw)?)
}

fn parse_child_token_list_payload(status: u16, p: &Value) -> Result<ChildTokenList, SaasError> {
    let is_error = get_str(p, "status") == Some("error");
    if status == 200 && !is_error {
        let arr = p
            .get("child_tokens")
            .and_then(Value::as_array)
            .ok_or(SaasError::Malformed("child_tokens"))?;
        let tokens = arr
            .iter()
            .filter_map(|t| {
                let id = get_str(t, "child_token_id")?.trim().to_string();
                if id.is_empty() {
                    return None;
                }
                // `CH-1249`: secret khôi phục được (nếu SaaS còn bản lưu
                // trong SecretVault). Chỉ nhận khi phần `<id>` trước dấu
                // `.` khớp đúng `child_token_id` — lệch nhau là dữ liệu
                // hỏng/tráo, coi như không có secret.
                let token = get_str(t, "child_token").and_then(|s| {
                    let s = s.trim();
                    let (tid, secret) = s.split_once('.')?;
                    if tid == id && !secret.is_empty() {
                        Some(Secret::new(s.to_string()))
                    } else {
                        None
                    }
                });
                Some(ChildTokenInfo {
                    id,
                    label: get_str(t, "label").unwrap_or("").to_string(),
                    status: get_str(t, "status").unwrap_or("active").to_string(),
                    bound: t.get("bound").and_then(Value::as_bool).unwrap_or(false),
                    bound_at: get_str(t, "bound_at").unwrap_or("").to_string(),
                    created_at: get_str(t, "created_at").unwrap_or("").to_string(),
                    last_seen_at: get_str(t, "last_seen_at").unwrap_or("").to_string(),
                    token,
                })
            })
            .collect();
        let quota = p.get("quota").and_then(quota_from_value);
        let connector = p.get("connector").and_then(connector_from_value);
        return Ok(ChildTokenList {
            tokens,
            quota,
            connector,
        });
    }
    Err(SaasError::Http {
        status,
        code: error_code(p),
    })
}

/// Bóc `quota` (`{used,limit,remaining}`) từ payload `/child-token`.
///
/// `remaining` có thể thiếu (bản SaaS cũ) ⇒ tính `limit - used`. Thiếu
/// `used`/`limit` ⇒ coi như **không có** quota để hiển thị (không đoán).
/// Bóc `connector` (`{connector_id,host,port}`) từ payload `child-tokens`
/// (`CH-1382`). Thiếu/sai hình dạng ⇒ `None` (SaaS cũ không có field này) —
/// discovery là tuỳ chọn, không được làm hỏng danh sách token.
fn connector_from_value(v: &Value) -> Option<ConnectorInfo> {
    let host = get_str(v, "host")?.trim();
    if host.is_empty() {
        return None;
    }
    let port = v.get("port").and_then(Value::as_u64).unwrap_or(443);
    if port > 65535 {
        return None;
    }
    Some(ConnectorInfo {
        id: get_str(v, "connector_id").unwrap_or("").to_string(),
        host: host.to_string(),
        port: port as u16,
    })
}

fn quota_from_value(v: &Value) -> Option<Quota> {
    let used = v.get("used").and_then(Value::as_u64)?;
    let limit = v.get("limit").and_then(Value::as_u64)?;
    let remaining = v
        .get("remaining")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| limit.saturating_sub(used));
    Some(Quota {
        used,
        limit,
        remaining,
    })
}

/// Parse response của `parent-token` (đăng nhập account/password, `OD-135`) —
/// **không verify** (unit test). Token cũ đã bị xoay phía SaaS.
pub fn parse_parent_token(status: u16, raw: &str) -> Result<Secret, SaasError> {
    parse_parent_token_payload(status, &payload_of(raw)?)
}

fn parse_parent_token_payload(status: u16, p: &Value) -> Result<Secret, SaasError> {
    // `OD-177`: PHP `ClientService::issueParentToken` trả
    // `{parent_token, client_account, rotated}` — **KHÔNG** có `status:"ok"`.
    // Đòi `status` khiến mọi lần đăng nhập đúng đều bị coi là lỗi
    // (`http 200 (code=-)` rồi dừng). Hợp đồng thật: 200 + `parent_token`
    // không rỗng; `status:"error"` trên 2xx (`OD-009`) vẫn phải là lỗi.
    let is_error = get_str(p, "status") == Some("error");
    if status == 200 && !is_error {
        let token = get_str(p, "parent_token")
            .filter(|s| !s.trim().is_empty())
            .ok_or(SaasError::Malformed("parent_token"))?;
        return Ok(Secret::new(token));
    }
    Err(SaasError::Http {
        status,
        code: error_code(p),
    })
}

// ───────────────────────────── Gọi endpoint ─────────────────────────────

/// Ghép `base_url` với một path API (bỏ `/` thừa).
pub fn endpoint(base_url: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// Chặn `http://` trần (trừ loopback lab) TRƯỚC khi gửi token ra mạng.
fn ensure_secure_base(base_url: &str) -> Result<(), SaasError> {
    if is_secure_url(base_url) {
        Ok(())
    } else {
        Err(SaasError::InsecureUrl)
    }
}

/// `POST /api/v1/device/authorize`.
pub fn device_authorize<T: Transport>(
    transport: &mut T,
    base_url: &str,
    client_label: &str,
) -> Result<DeviceAuthorization, SaasError> {
    ensure_secure_base(base_url)?;
    let body = serde_json::json!({ "client_label": client_label }).to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/device/authorize"), &body)?;
    let p = payload_of_verified(&r.body)?;
    parse_authorize_payload(r.status, &p)
}

/// `POST /api/v1/device/token` — một lần poll.
pub fn poll_device_token<T: Transport>(
    transport: &mut T,
    base_url: &str,
    device_code: &Secret,
) -> Result<PollOutcome, SaasError> {
    ensure_secure_base(base_url)?;
    let body = serde_json::json!({ "device_code": device_code.expose() }).to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/device/token"), &body)?;
    let p = payload_of_verified(&r.body)?;
    parse_poll_payload(r.status, &p)
}

/// `POST /api/v1/child-token` — đổi `parent_token` lấy `child_token` dài hạn.
pub fn issue_child_token<T: Transport>(
    transport: &mut T,
    base_url: &str,
    parent_token: &Secret,
    label: &str,
) -> Result<ChildToken, SaasError> {
    ensure_secure_base(base_url)?;
    let body =
        serde_json::json!({ "parent_token": parent_token.expose(), "label": label }).to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/child-token"), &body)?;
    let p = payload_of_verified(&r.body)?;
    parse_child_token_payload(r.status, &p)
}

/// `POST /api/v1/child-tokens` — liệt kê child token của chính chủ
/// `parent_token` (kèm trạng thái bind + quota; secret đầy đủ chỉ khi SaaS
/// có bản lưu khôi phục được trong SecretVault, `CH-1249`).
/// Response **vẫn verify envelope** trước parse (`OD-008`).
pub fn list_child_tokens<T: Transport>(
    transport: &mut T,
    base_url: &str,
    parent_token: &Secret,
) -> Result<ChildTokenList, SaasError> {
    ensure_secure_base(base_url)?;
    let body = serde_json::json!({ "parent_token": parent_token.expose() }).to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/child-tokens"), &body)?;
    let p = payload_of_verified(&r.body)?;
    parse_child_token_list_payload(r.status, &p)
}

/// Kết quả `POST /api/v1/client/vnc-ticket` (`CH-1382`): ticket VNC một lần
/// đã verify envelope + connector để nối viewer. `ticket` là secret — Debug
/// tự redacted qua [`Secret`].
#[derive(Clone, PartialEq, Eq)]
pub struct VncTicketGrant {
    pub ticket: Secret,
    pub connector_host: String,
    pub connector_port: u16,
    pub expires_in: u64,
    pub child_token_id: String,
    pub install_id: String,
}

impl fmt::Debug for VncTicketGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VncTicketGrant")
            .field("ticket", &self.ticket)
            .field("connector_host", &self.connector_host)
            .field("connector_port", &self.connector_port)
            .field("expires_in", &self.expires_in)
            .field("child_token_id", &self.child_token_id)
            .field("install_id", &self.install_id)
            .finish()
    }
}

/// `install_id` hợp lệ với SaaS (`VncTicketService`): 1–64 ký tự thuộc
/// `[A-Za-z0-9_.:-]`.
pub fn install_id_hop_le(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

/// Chuẩn hoá fingerprint máy thành `install_id` (`CH-1382`): giữ nguyên khi
/// đã hợp lệ với SaaS; ngược lại băm SHA-256 → hex (64 ký tự, luôn hợp lệ,
/// ổn định theo máy, khó trùng giữa hai máy khác nhau).
pub fn install_id_chuan_hoa(fingerprint: &str) -> String {
    let fp = fingerprint.trim();
    if install_id_hop_le(fp) {
        return fp.to_string();
    }
    let digest = Sha256::digest(fp.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parse payload `client/vnc-ticket` — **không verify** (unit test). Echo
/// `child_token_id`/`install_id` phải khớp yêu cầu; `mode` (khi có) phải là
/// `vnc` — lệch bất kỳ điều nào ⇒ sai hình dạng (fail closed).
pub fn parse_vnc_ticket_client(
    status: u16,
    raw: &str,
    child_token_id: &str,
    install_id: &str,
) -> Result<VncTicketGrant, SaasError> {
    parse_vnc_ticket_client_payload(status, &payload_of(raw)?, child_token_id, install_id)
}

fn parse_vnc_ticket_client_payload(
    status: u16,
    p: &Value,
    child_token_id: &str,
    install_id: &str,
) -> Result<VncTicketGrant, SaasError> {
    let is_error = get_str(p, "status") == Some("error");
    if status != 200 || is_error {
        return Err(SaasError::Http {
            status,
            code: error_code(p),
        });
    }
    let ticket = get_str(p, "ticket")
        .filter(|s| !s.trim().is_empty())
        .ok_or(SaasError::Malformed("ticket"))?;
    if get_str(p, "mode").is_some_and(|m| m != "vnc") {
        return Err(SaasError::Malformed("mode"));
    }
    if get_str(p, "child_token_id") != Some(child_token_id)
        || get_str(p, "install_id") != Some(install_id)
    {
        return Err(SaasError::Malformed("vnc_ticket_echo"));
    }
    let conn = p.get("connector").ok_or(SaasError::Malformed("connector"))?;
    let info = connector_from_value(conn).ok_or(SaasError::Malformed("connector"))?;
    Ok(VncTicketGrant {
        ticket: Secret::new(ticket.to_string()),
        connector_host: info.host,
        connector_port: info.port,
        expires_in: get_u64(p, "expires_in").unwrap_or(60),
        child_token_id: child_token_id.to_string(),
        install_id: install_id.to_string(),
    })
}

/// `POST /api/v1/client/vnc-ticket` (`CH-1382`) — đổi `parent_token` + cặp
/// (`child_token_id`, `install_id`) lấy ticket VNC một lần. Response **vẫn
/// verify envelope** trước parse (`OD-008`); `install_id` sai định dạng bị
/// chặn ngay tại client (không tốn một lượt mạng).
pub fn issue_vnc_ticket_client<T: Transport>(
    transport: &mut T,
    base_url: &str,
    parent_token: &Secret,
    child_token_id: &str,
    install_id: &str,
) -> Result<VncTicketGrant, SaasError> {
    ensure_secure_base(base_url)?;
    if !install_id_hop_le(install_id) {
        return Err(SaasError::Malformed("install_id"));
    }
    let body = serde_json::json!({
        "parent_token": parent_token.expose(),
        "child_token_id": child_token_id,
        "install_id": install_id,
    })
    .to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/client/vnc-ticket"), &body)?;
    let p = payload_of_verified(&r.body)?;
    parse_vnc_ticket_client_payload(r.status, &p, child_token_id, install_id)
}

/// Trạng thái online của một child token theo binary của tenant (`CH-1384`):
/// binary tự đo từ hoạt động thật (authorize/bind/Poller) — không phải
/// `last_seen_at` phía SaaS (vốn không nơi nào cập nhật).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPresence {
    pub child_token_id: String,
    pub online: bool,
    pub remote_ready: bool,
    pub last_seen_at: String,
}

/// Parse response **thường** (không envelope) của `POST /api/creator/heartbeat`
/// trên binary (`CH-1383`). Binary là server của tenant, kết nối qua TLS và
/// tự xác thực token với SaaS — chữ ký envelope chỉ áp cho kênh SaaS.
pub fn parse_binary_heartbeat(status: u16, raw: &str) -> Result<Vec<ChildPresence>, SaasError> {
    let v: Value = serde_json::from_str(raw).map_err(|_| SaasError::Malformed("json"))?;
    if status != 200 || get_str(&v, "status") != Some("ok") {
        return Err(SaasError::Http {
            status,
            code: error_code(&v),
        });
    }
    let arr = v
        .get("child_tokens")
        .and_then(Value::as_array)
        .ok_or(SaasError::Malformed("child_tokens"))?;
    Ok(arr
        .iter()
        .filter_map(|r| {
            let id = get_str(r, "child_token_id")?.trim();
            if id.is_empty() {
                return None;
            }
            Some(ChildPresence {
                child_token_id: id.to_string(),
                online: r.get("online").and_then(Value::as_bool).unwrap_or(false),
                remote_ready: r
                    .get("remote_ready")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                last_seen_at: get_str(r, "last_seen_at").unwrap_or("").to_string(),
            })
        })
        .collect())
}

/// `POST /api/creator/heartbeat` trên binary của tenant (`CH-1383`): gửi
/// `parent_token`, nhận trạng thái online của mọi child token thuộc client.
/// `base_url` là `https://<connector host>[:port]` từ discovery (`CH-1382`).
pub fn binary_heartbeat<T: Transport>(
    transport: &mut T,
    base_url: &str,
    parent_token: &Secret,
) -> Result<Vec<ChildPresence>, SaasError> {
    ensure_secure_base(base_url)?;
    let body = serde_json::json!({ "parent_token": parent_token.expose() }).to_string();
    // `CH-1394`: binary của tenant tự ký chứng chỉ (`connector-ca`) nên curl
    // xác thực nghiêm ngặt chết ở TLS (`SEC_E_UNTRUSTED_ROOT`) — đo thật
    // 2026-12-26: không `-k` lỗi 60, có `-k` nhận 401 đúng hợp đồng. Bật `-k`
    // CHỈ cho request này rồi tắt ngay; `parent_token` vẫn chỉ đi trong body.
    transport.set_insecure(true);
    let r = transport.post_json(&endpoint(base_url, "/api/creator/heartbeat"), &body);
    transport.set_insecure(false);
    let r = r?;
    parse_binary_heartbeat(r.status, &r.body)
}

/// Kết quả `POST /api/creator/vnc-open` trên binary (`CH-1400`): binary đã
/// verify `parent_token` qua SaaS, tra neo `child_token_id` nội bộ và
/// consent của máy khách đã `allow` ⇒ cấp viewer-token hẹp một máy.
/// `viewer_url` là đường tương đối `/viewer/<token>` trên cùng origin
/// binary; `viewer_token` là secret ngắn hạn — Debug tự redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct BinaryVncOpen {
    pub status: String,
    pub viewer_url: String,
    pub viewer_token: Secret,
    pub expires_in: u64,
    pub child_token_id: String,
}

impl fmt::Debug for BinaryVncOpen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BinaryVncOpen")
            .field("status", &self.status)
            .field("viewer_url", &self.viewer_url)
            .field("viewer_token", &self.viewer_token)
            .field("expires_in", &self.expires_in)
            .field("child_token_id", &self.child_token_id)
            .finish()
    }
}

/// Parse response **thường** (không envelope) của
/// `POST /api/creator/vnc-open` (`CH-1400`). Hai trạng thái 200:
/// `allowed` (kèm `viewer_url`/`viewer_token`) và `consent_pending`
/// (chưa có token — caller hiển thị chờ, không mở viewer).
pub fn parse_binary_vnc_open(status: u16, raw: &str) -> Result<BinaryVncOpen, SaasError> {
    let v: Value = serde_json::from_str(raw).map_err(|_| SaasError::Malformed("json"))?;
    let st = get_str(&v, "status").unwrap_or("").trim().to_string();
    if status != 200 {
        return Err(SaasError::Http {
            status,
            code: error_code(&v),
        });
    }
    if st != "allowed" && st != "consent_pending" {
        return Err(SaasError::Malformed("status"));
    }
    Ok(BinaryVncOpen {
        status: st,
        viewer_url: get_str(&v, "viewer_url").unwrap_or("").trim().to_string(),
        viewer_token: match get_str(&v, "viewer_token") {
            Some(s) if !s.trim().is_empty() => Secret::new(s.trim()),
            _ => Secret::new(""),
        },
        expires_in: v
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        child_token_id: get_str(&v, "child_token_id").unwrap_or("").trim().to_string(),
    })
}

/// `POST /api/creator/vnc-open` trên binary của tenant (`CH-1400`): gửi
/// `parent_token` + `child_token_id`; binary verify qua SaaS rồi mới
/// khởi phát consent và (khi allow) cấp viewer-token hẹp một máy.
/// `base_url` là `https://<connector host>[:port]` từ discovery (`CH-1382`).
/// Creator **không** còn tự xin ticket theo `install_id` máy này
/// (`CH-1382`) — binary tự xin **một** ticket duy nhất bằng tenant token
/// cho cả bridge lẫn viewer; MAC không bao giờ ra khỏi binary.
pub fn binary_vnc_open<T: Transport>(
    transport: &mut T,
    base_url: &str,
    parent_token: &Secret,
    child_token_id: &str,
) -> Result<BinaryVncOpen, SaasError> {
    ensure_secure_base(base_url)?;
    let body = serde_json::json!({
        "parent_token": parent_token.expose(),
        "child_token_id": child_token_id,
    })
    .to_string();
    // `CH-1394`: binary của tenant tự ký chứng chỉ (`connector-ca`) nên
    // bật `-k` CHỈ cho request này rồi tắt ngay; `parent_token` vẫn chỉ
    // đi trong body. Chờ consent trong request tối đa ~20s < curl 30s.
    transport.set_insecure(true);
    let r = transport.post_json(&endpoint(base_url, "/api/creator/vnc-open"), &body);
    transport.set_insecure(false);
    let r = r?;
    parse_binary_vnc_open(r.status, &r.body)
}

/// `POST /api/v1/parent-token` — đăng nhập `client_account`/`client_password`
/// rồi CẤP LẠI `parent_token` (`OD-135`). Token cũ bị SaaS xoay.
///
/// Mật khẩu chỉ đi trong body (không lên URL/argv); `CurlTransport` đẩy body
/// qua stdin. Response **vẫn verify envelope** trước parse (`OD-008`).
pub fn login_parent_token<T: Transport>(
    transport: &mut T,
    base_url: &str,
    saas_url: &str,
    account: &str,
    password: &Secret,
) -> Result<Secret, SaasError> {
    ensure_secure_base(base_url)?;
    // `CH-1236`: SaaS định danh tenant bằng SLUG trong `saas_url`. GUI có thể
    // gửi slug tường minh (ô Mã nhà cung cấp); để trống thì gửi base URL như
    // trước — SaaS chuẩn hoá và chỉ tra theo account khi account duy nhất.
    let presented = if saas_url.trim().is_empty() {
        base_url
    } else {
        saas_url
    };
    let body = serde_json::json!({
        // Tenant suy từ `saas_url` phía SaaS; KHÔNG nhận `tenant_id` từ body.
        "saas_url": presented.trim().trim_end_matches('/'),
        "client_account": account,
        "client_password": password.expose(),
    })
    .to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/parent-token"), &body)?;
    let p = payload_of_verified(&r.body)?;
    parse_parent_token_payload(r.status, &p)
}

// ───────────────────────────── Luồng grant ─────────────────────────────

/// Tham số chạy luồng đăng ký thiết bị.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantOptions {
    /// Gốc SaaS (`https://tekdt.org`).
    pub base_url: String,
    /// Nhãn hiển thị trên trang duyệt (tên máy kỹ thuật).
    pub client_label: String,
    /// Trần thời gian chờ (giây) — chặn `expires_in` quá lớn treo vô hạn.
    pub max_wait_sec: u64,
}

/// Chạy trọn luồng: authorize → poll tới khi duyệt → `parent_token`.
///
/// `on_user_code` được gọi **một lần** sau khi authorize, để lớp UI hiển thị
/// `user_code` + `verification_uri` cho người dùng. `sleep` được tiêm vào để test
/// không phải chờ thật (`|_sec| {}`). Nhịp: chờ `interval`, poll; `slow_down`
/// cập nhật `interval`; `authorization_pending` tiếp tục; hết `expires_in` (hoặc
/// `max_wait_sec`) ⇒ [`SaasError::Expired`].
pub fn run_device_grant<T, S, U>(
    transport: &mut T,
    opts: &GrantOptions,
    mut sleep: S,
    on_user_code: U,
) -> Result<Secret, SaasError>
where
    T: Transport,
    S: FnMut(u64),
    U: FnOnce(&DeviceAuthorization),
{
    let auth = device_authorize(transport, &opts.base_url, &opts.client_label)?;
    on_user_code(&auth);

    let mut interval = auth.interval.max(1);
    let deadline = auth.expires_in.min(opts.max_wait_sec).max(1);
    let mut waited = 0u64;

    loop {
        if waited + interval > deadline {
            return Err(SaasError::Expired);
        }
        sleep(interval);
        waited += interval;
        match poll_device_token(transport, &opts.base_url, &auth.device_code)? {
            PollOutcome::Pending { interval: iv } => interval = iv.max(1),
            PollOutcome::SlowDown { interval: iv } => interval = iv.max(1),
            PollOutcome::Authorized { parent_token } => return Ok(parent_token),
            PollOutcome::Denied => return Err(SaasError::AccessDenied),
            PollOutcome::Expired => return Err(SaasError::Expired),
            PollOutcome::InvalidGrant => return Err(SaasError::InvalidGrant),
        }
    }
}

// ───────────────────────────── sezoy-client.json ─────────────────────────────

/// Lỗi của [`ClientConfig::validate`]. Mã ổn định, không chứa dữ liệu người dùng.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// `saas_url` không phải `https://` (hoặc loopback lab).
    InsecureUrl,
    /// `bootstrap_token` rỗng.
    MissingToken,
    /// `bootstrap_token` không đúng dạng `<id>.<secret>` (`OD-124`).
    BadToken,
    /// `mode` không phải `iscsi`/`nbd`.
    UnknownMode,
    /// `local_bind` không có dạng `host:port`.
    BadLocalBind,
    /// `local_bind` không trỏ `127.0.0.1`.
    NonLoopbackBind,
    /// Cổng `0`.
    ZeroPort,
    /// `local_bind` khác cổng cố định `13260` (`CH-1079`).
    NonFixedPort,
    /// `resource_id` rỗng.
    MissingResourceId,
    /// `sezoy-client.json` không phải JSON đúng hình dạng (§6.1).
    MalformedJson,
    /// `schema_version` khác bản creator hỗ trợ.
    UnsupportedSchema,
    /// `sezoy-client.json` thuộc `base_url` khác phiên đang chạy.
    UrlMismatch,
}

impl ConfigError {
    /// Mã ngắn để ghi log.
    pub fn code(self) -> &'static str {
        match self {
            ConfigError::InsecureUrl => "config_saas_url",
            ConfigError::MissingToken => "config_token",
            ConfigError::BadToken => "config_token_shape",
            ConfigError::UnknownMode => "config_mode",
            ConfigError::BadLocalBind => "config_local_bind",
            ConfigError::NonLoopbackBind => "config_not_loopback",
            ConfigError::ZeroPort => "config_port_zero",
            ConfigError::NonFixedPort => "config_port_fixed",
            ConfigError::MissingResourceId => "config_resource_id",
            ConfigError::MalformedJson => "config_json",
            ConfigError::UnsupportedSchema => "config_schema",
            ConfigError::UrlMismatch => "config_url_base",
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code())
    }
}

impl std::error::Error for ConfigError {}

/// Cấu hình ghi ra `sezoy-client.json` (§6.1). Chỉ chứa thứ OSD/connector cần.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    /// Endpoint ticket của SaaS (`https://.../api/v1/auth/ticket`).
    pub saas_url: String,
    /// Bearer token dài hạn (`child_token`).
    pub bootstrap_token: Secret,
    /// Gợi ý connector (`host:port`) — server thật lấy từ ticket.
    pub default_connector: String,
    /// `iscsi` (WinPE) hoặc `nbd` (Linux Stage 1).
    pub mode: String,
    /// ID tài nguyên opaque do SaaS cấp quyền.
    pub resource_id: String,
    /// `127.0.0.1:13260` cố định — connector bind (`CH-1079`).
    pub local_bind: String,
    /// Timeout kết nối (giây).
    pub connect_timeout_sec: u64,
    /// Phiên bản TLS tối thiểu.
    pub tls_min_version: String,
    /// Mức log.
    pub log_level: String,
    /// Nơi connector ghi `.sezoy-ready`; rỗng = cạnh file config.
    pub ready_dir: String,
}

impl ClientConfig {
    /// Kiểm cấu trúc trước khi ghi — **fail closed** (§6.1).
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !is_secure_url(&self.saas_url) {
            return Err(ConfigError::InsecureUrl);
        }
        if self.bootstrap_token.is_empty() {
            return Err(ConfigError::MissingToken);
        }
        // `OD-124`: `child_token` phải là `<id>.<secret>` — `<id>` mới được lên
        // URL iPXE pha 1; token sai dạng thì không thể dựng media an toàn.
        if self.bootstrap_token.public_id().is_none() {
            return Err(ConfigError::BadToken);
        }
        parse_mode(&self.mode).ok_or(ConfigError::UnknownMode)?;
        if self.resource_id.trim().is_empty() {
            return Err(ConfigError::MissingResourceId);
        }
        parse_local_bind(&self.local_bind)?;
        Ok(())
    }

    /// JSON theo §6.1 (đủ khoá; bỏ `ready_dir` khi rỗng).
    pub fn to_json(&self) -> String {
        #[derive(Serialize)]
        struct Wire<'a> {
            schema_version: u32,
            saas_url: &'a str,
            bootstrap_token: &'a str,
            default_connector: &'a str,
            mode: &'a str,
            resource_id: &'a str,
            local_bind: &'a str,
            connect_timeout_sec: u64,
            tls_min_version: &'a str,
            log_level: &'a str,
            #[serde(skip_serializing_if = "is_empty_str")]
            ready_dir: &'a str,
        }
        let wire = Wire {
            schema_version: SCHEMA_VERSION,
            saas_url: &self.saas_url,
            bootstrap_token: self.bootstrap_token.expose(),
            default_connector: &self.default_connector,
            mode: &self.mode,
            resource_id: &self.resource_id,
            local_bind: &self.local_bind,
            connect_timeout_sec: self.connect_timeout_sec,
            tls_min_version: &self.tls_min_version,
            log_level: &self.log_level,
            ready_dir: &self.ready_dir,
        };
        // `to_string_pretty` không lỗi với struct toàn field đơn giản.
        let mut s = serde_json::to_string_pretty(&wire).unwrap_or_else(|_| "{}".to_string());
        s.push('\n');
        s
    }

    /// Đọc lại `sezoy-client.json` (§6.1) — **fail closed**.
    ///
    /// `serve` dùng để resume trạng thái `Configured` sau khi CLI đã ghi
    /// (`OD-014`: một state chung, hai view). Chỉ nhận đúng
    /// [`SCHEMA_VERSION`]; khoá lạ bị bỏ qua, khoá thiếu/sai kiểu ⇒ lỗi.
    pub fn from_json(raw: &str) -> Result<ClientConfig, ConfigError> {
        #[derive(Deserialize)]
        struct Wire {
            schema_version: u32,
            saas_url: String,
            bootstrap_token: String,
            default_connector: String,
            mode: String,
            resource_id: String,
            local_bind: String,
            connect_timeout_sec: u64,
            tls_min_version: String,
            log_level: String,
            #[serde(default)]
            ready_dir: String,
        }
        let w: Wire = serde_json::from_str(raw).map_err(|_| ConfigError::MalformedJson)?;
        if w.schema_version != SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedSchema);
        }
        let cfg = ClientConfig {
            saas_url: w.saas_url,
            bootstrap_token: Secret::new(w.bootstrap_token),
            default_connector: w.default_connector,
            mode: w.mode,
            resource_id: w.resource_id,
            local_bind: w.local_bind,
            connect_timeout_sec: w.connect_timeout_sec,
            tls_min_version: w.tls_min_version,
            log_level: w.log_level,
            ready_dir: w.ready_dir,
        };
        cfg.validate()?;
        Ok(cfg)
    }
}

fn is_empty_str(s: &&str) -> bool {
    s.is_empty()
}

/// Lỗi khi ghi file cấu hình.
#[derive(Debug)]
pub enum WriteError {
    /// Cấu hình không hợp lệ (không ghi gì).
    Invalid(ConfigError),
    /// Lỗi I/O.
    Io(std::io::Error),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Invalid(e) => write!(f, "invalid configuration: {e}"),
            WriteError::Io(e) => write!(f, "file write error: {e}"),
        }
    }
}

impl std::error::Error for WriteError {}

impl From<ConfigError> for WriteError {
    fn from(e: ConfigError) -> Self {
        WriteError::Invalid(e)
    }
}

/// Ghi `sezoy-client.json` vào `dir` (ghi nguyên tử: `.part` + `rename`).
///
/// Validate TRƯỚC; hợp lệ rồi mới ghi. Trên Unix đặt quyền `0600` sau khi ghi
/// (§6.1: nơi filesystem hỗ trợ). Trả đường dẫn file đã ghi.
pub fn write_client_config(dir: &Path, cfg: &ClientConfig) -> Result<PathBuf, WriteError> {
    cfg.validate()?;
    std::fs::create_dir_all(dir).map_err(WriteError::Io)?;
    let dst = dir.join(CONFIG_FILE_NAME);
    let data = cfg.to_json();
    crate::fetch::write_atomic(&dst, data.as_bytes()).map_err(WriteError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Không làm hỏng việc ghi nếu FS không hỗ trợ quyền (FAT/exFAT).
        let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o600));
    }
    Ok(dst)
}

/// Đọc `sezoy-client.json` từ `dir` — dùng cho `serve` resume (`OD-014`).
///
/// `Err(WriteError::Io(e))` giữ nguyên `ErrorKind` để caller phân biệt "chưa
/// có file" (`NotFound`) với lỗi thật; nội dung hỏng/sai schema ⇒
/// [`WriteError::Invalid`] (fail closed).
pub fn read_client_config(dir: &Path) -> Result<(PathBuf, ClientConfig), WriteError> {
    let path = dir.join(CONFIG_FILE_NAME);
    let raw = std::fs::read_to_string(&path).map_err(WriteError::Io)?;
    let cfg = ClientConfig::from_json(&raw)?;
    Ok((path, cfg))
}

/// Đường dẫn `.sezoy-ready` connector sẽ ghi (§6.2) — dùng để GUI hiển thị.
///
/// Rỗng hoặc `.` ⇒ cạnh file config; đường dẫn tuyệt đối giữ nguyên; tương đối
/// tính từ thư mục chứa config. **Không** tạo file.
pub fn ready_marker_path(config_path: &Path, ready_dir: &str) -> PathBuf {
    let base = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let ready_dir = ready_dir.trim();
    let dir = if ready_dir.is_empty() || ready_dir == "." {
        base
    } else {
        let p = Path::new(ready_dir);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            base.join(p)
        }
    };
    dir.join(READY_MARKER_FILE)
}

// ───────────────────────────── Kiểm giá trị ─────────────────────────────

/// `https://` bất kỳ, hoặc `http://` chỉ tới loopback (lab).
pub(crate) fn is_secure_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("https://") {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("http://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = host.rsplit('@').next().unwrap_or(host);
        let host = host.split(':').next().unwrap_or(host);
        return host == "127.0.0.1" || host == "localhost" || host == "[::1]";
    }
    false
}

/// Mode đã chuẩn hoá.
fn parse_mode(mode: &str) -> Option<&'static str> {
    if mode.trim().eq_ignore_ascii_case(WINDOWS_MODE) {
        Some(WINDOWS_MODE)
    } else if mode.trim().eq_ignore_ascii_case(LINUX_MODE) {
        Some(LINUX_MODE)
    } else {
        None
    }
}

/// `127.0.0.1:13260` **đúng** cổng cố định (`CH-1079`); chặn host lạ/cổng `0`/cổng khác.
fn parse_local_bind(bind: &str) -> Result<u16, ConfigError> {
    let bind = bind.trim();
    let (host, port) = bind.rsplit_once(':').ok_or(ConfigError::BadLocalBind)?;
    if !host.trim().eq_ignore_ascii_case("127.0.0.1") {
        return Err(ConfigError::NonLoopbackBind);
    }
    let port: u16 = port.trim().parse().map_err(|_| ConfigError::BadLocalBind)?;
    if port == 0 {
        return Err(ConfigError::ZeroPort);
    }
    if port != LOCAL_BIND_PORT {
        return Err(ConfigError::NonFixedPort);
    }
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    // ── Vector vàng do PHP ký THẬT bằng `private_key_r1.pem`, `kid=saas-dev-r1`
    //    (PKCS#1 v1.5 + SHA-256). Rust chỉ verify; `signature` không chứa secret.
    //    Payload cố ý đặt khoá lệch alphabet (và lồng `quota`/`tier`) để bắt lỗi
    //    canonical không đệ quy (`CH-1042`).
    const G_AUTH600: &str = r#"{"payload":{"interval":5,"status":"ok","device_code":"DC_test_43","kid":"saas-dev-r1","user_code":"ABCD-EFGH","expires_in":600,"verification_uri_complete":"https://tekdt.org/saas/device?code=ABCD-EFGH","verification_uri":"https://tekdt.org/saas/device"},"signature":"ATtmazQnmAjMF0VI9983pWT0N2Otex/zS6fhdbpSH+0rYP8Ov3t2Jjc2nFN6ZKBA6aBeYYV4vufGB0lGCGkcXqLNZgrI4gu+zgL1Lfhf2UOQrNVOVgamVYRDnUBnPzl1h6EoKhFiJRmSesiWTCIVn5BMYvpVbV0SoRP5U5Yty1VHJN6vqPFG7hTqhVn4huJTA2cC4Xz3nNH9AWNeM3lMmpUZrJA/ZWjwjUhJAmuAS9XtILRQX4WEp5sTGFYH94zQHKlLF4+hgQv5PctadjVgvupMLEO240IOVi32bWl11RoB5WHtMKTHODIOuSwOdqd24G3E+TrgzMrTp23JUV2kRg=="}"#;
    const G_AUTH10: &str = r#"{"payload":{"interval":5,"status":"ok","device_code":"DC_test_10","kid":"saas-dev-r1","user_code":"WXYZ-1234","expires_in":10,"verification_uri_complete":"https://tekdt.org/saas/device?code=WXYZ-1234","verification_uri":"https://tekdt.org/saas/device"},"signature":"AHFsYrTss93oJOOxF+rUBZ4mwiu9eS3hBws+c5UCrjjU2hliP2atnaYOrzwqdmuA17IKZWupfISIgUMOs+w258LfCiKM3XYTEmlcMhl1rgnXD8AS7SislnIyPUENwo9vsn+1wDF0bNd9cPD0enU/VjTKTQfolZavr7ZPpd07ytZ8veDdjAI8M9EuCxDXhwBMa8jBRplP9J3zvPxaiAorFOyQZf37uQJlubXXYhTljzx6xXP1RPZ+I1EtUigogLPPkmGzSAwQCzpyzHyd86gV8AQ4OHFT7TaXkYEQjC9CtvGB3yfo1GdTeygemzp6zm9b/tL6AGG67EFvaqpfTwAHUA=="}"#;
    const G_PENDING5: &str = r#"{"payload":{"interval":5,"code":"authorization_pending","kid":"saas-dev-r1","status":"error"},"signature":"yUHdDpWhqmRq6ZS5/E1KaemJapZvb+56t8x1yNInV721glDngQ8fN2zF1lbkNe5rrZhSX/18sYN8RyQIcU4mhS3bHiW6MMVd0me+yyNSPCRYINckxuo2CG9qToHn1k3JmExoj2sLak5Yk2WnuiuXIAItT3qsbylijzQ4L5p+ck96TMVMufTywZK/5J8jZolHyZSOmAKFXKp5QiiS+KUwHNFC6QLr35Nw6ZjKaB6ynV7A+XjKSSPHEKu9ECkKvMqpxNiz51FyDV6jcPZ/bcRzo35IUpzN629GdjdSCawHHAA3S/vesSxc31ezBFgcH6Q+u8Aua3C7Kd5CKopVuj/+KQ=="}"#;
    const G_SLOW10: &str = r#"{"payload":{"interval":10,"code":"slow_down","kid":"saas-dev-r1","status":"error"},"signature":"6tKeQR5x0V8CJci8HkQtq72NcUJhw175qrcG+9lI3+pvhKVCWIYSqa1BE+jMeDxMUDY/M1+di5SHRA2VPk1kRVOhFQV8aB/gcJSuGDEkdKbEH4Chwcv1QnKx+4IRVXRi4AGqOiG2PDRnwzqjzUgwkw/0w8I+G+Pir0dxL5hwQqu5OSg1p3X/6nLYUYTPaE+i9g5srrWWUA2/vgFdPbCYstEalfYi6RabqmLSeGVJ33Bh9g4dN20uKOYGMz/FlhVLR76GLIU42+EBgixCLFS226yfB3QpcCLd37IBA0LLwugTI14eKV/1/vgbd+2dXejV/pR/WX+gHBogyCSFujSeHw=="}"#;
    const G_APPROVED: &str = r#"{"payload":{"parent_token":"ptid.ptsecret","kid":"saas-dev-r1","status":"ok","rotated":true},"signature":"EOo7fqHNlPoZkPiurJ918aidNF10Wfgt+zNE0oAy4+TfXiTtUFmafFsZmNeulUa+nTC70SugNgYauCDlOaz0YUGW0l0fk9itOTnfG/GEq9pY6zyEVBHpH+mrCS02zGq8tKSixCt5qaJcTrX3+SloyhwqW2NM54RPi/jJN1yJPlMDcuQ07LI/y1gKHNwygaM3JABIBUYB+evqmI2U1q19zcZ/U8VQWcjZvwJOtMXdfbu6vZP5IReP/h7n/daj0HXdQZ+Rp4na2i8a0YQR2fooGQgFACZqfUz6CkmmJPO8l2t9TyZ3XYXOg20z8Uv8CJJAgrisqG6CiC2KhDjAeQguXQ=="}"#;
    const G_DENIED: &str = r#"{"payload":{"code":"access_denied","kid":"saas-dev-r1","status":"error"},"signature":"2rZloPSet01DpzrpQIFf/ILiIBA0xvu/0l9h6SuitIGzY+gwt7zPiOBp1Mgb6gZvBL9mQHzAjuh5+0cXyT2oELdcH+DJuNwP7sCiqfc1cEkqzmgmDHc9u1t+UE8rArko3kcZ0SsxK9s+PqmlbOYeGRnDl9LzdNRHeA7sxPe8GdxvQ5tltb6NrZSIpmlFJRSPNUVTqYWOeXadG2h7s4TfC5Gi7My8d3ZYYFS7bY3HM2wn+Amf5JH1YzifH6qL6ca60oV8bJVAsKtHABhCSyaUgejlR7xEV4Qc6UTrmDWiTg/b1MTHDceYT9LYgGYKGgAYjIdjochcqsXOf7aLR29Mdw=="}"#;
    const G_CHILD_NESTED: &str = r#"{"payload":{"child_token":"cid.csecret","kid":"saas-dev-r1","status":"ok","quota":{"used":1,"limit":10,"tier":{"rank":2,"name":"pro"}}},"signature":"f04bD+LZDN2TNBacobXLa0yJ7zrB6lCBljufX/ThObnVGi/RRQ3wzOOHXaHr7hdZgKMvTdXbmNum0EOAaJSwUsobHfjRNPJNHWnQ9MkRR2tFyyvSa+kzsX+xh4pGS5ZST9A/6GAQcncLANPDANCmkUXg6Wz551gT4QD852V+kgZRzNaBB08CWn/TadF18uuAOIzLeJ9zbJnhV+mCGHBoi0y0ZOK8iTgwVtkRLWJrtiZJ50FrAXmwJJfqZzx4uOey19wCF5FtHK77R+Ggx6n9YI+4JrvquJnyP0tE9+6bv5kPB10uNLwfL5xPTvfCRGLjmPpr1nAO2JTS0FjmUZM2pg=="}"#;
    const G_CHILD_ERROR: &str = r#"{"payload":{"code":"revoked","kid":"saas-dev-r1","status":"error"},"signature":"KoM//jakY9FXwscoyPWuwv/dZ9EvbVEebqrDXg7YZ5MqV2af5kRlsGfrBC4m3GUZ+z2mvuLlhRTQGPgo6aRtb3BgjVaJlsPqITR3gyIVVun63NbtzgGDlRQ3KQHfIUjC2/gJaXV2JShxbibOarTwf1SNri2V38QLt4RY6b/KwfrUnX3SrdPGSWCuJUNWNzIseEiih4Y3vxV4oCFGMjaA5LhY91cnwPlGAQ1AH+k0Xhz2D9r7vPAQwvv8F3ss4qkpvkqwXawVEM2choSO6IDgWPcxO8m57gLSUQ3L8m89dORPV63+yaR5vEshqivoTLqPjaa2c0cLDNBcZJ4m9+vQBw=="}"#;
    /// Vector **PHP ký thật** (`private_key_r1.pem`, `kid=saas-dev-r1`) cho
    /// `POST /api/v1/parent-token` (`OD-135`): đăng nhập account/password rồi
    /// cấp lại `parent_token` (token cũ đã xoay). Ký bằng cùng khoá r1.
    const G_PARENT_LOGIN: &str = r#"{"payload":{"parent_token":"ptid.ptsecret","client_account":"creator-lab","rotated":true,"status":"ok","kid":"saas-dev-r1"},"signature":"eeJhOWqQbn+v1Sqf1Vml4tNUPsgQjhsoomgMkNbZWy0JJreGPdmD+UvxQgLp1bFCOHrPNwHU05ncEEAsxTJh0CX7ammQkt0/uZoDyjEr48mrIRPBVYdpKsnoeRvyrIsxk+pwE8SPlAbFHHKt6jbJLDy8BRd4gICkDFmjJ0Obqo+UeJDiAxnke93oyKYhMu1vka2UnuQrJiTt0yLNJEFcBQWiXSRsIrLrBKGHS3drRBJ2VARFihxQj2ePSWi3/UcNnD4SfRGDeJjBGHAvYCUDEZwYoxwmgUP0R0kQRYG/EICwa9pN7jGDbGZfIfa8eGknZj8lD+yfq04Ji+C6WSJZeg=="}"#;

    /// Canonical do **PHP** in ra cho payload của `G_CHILD_NESTED` (đã sắp đệ quy).
    const G_CHILD_NESTED_CANON: &str = r#"{"child_token":"cid.csecret","kid":"saas-dev-r1","quota":{"limit":10,"tier":{"name":"pro","rank":2},"used":1},"status":"ok"}"#;
    /// Vector **PHP ký thật** (`private_key_r1.pem`, `kid=saas-dev-r1`) — dùng
    /// chung với `sezoy-connector` và `SEZOY/tests/test_saas_binary.py`. Chứng
    /// minh canonical Rust khớp PHP byte-for-byte (không chỉ khớp Python).
    const G_PHP_R1: &str = r#"{"payload":{"kid":"saas-dev-r1","url":"https://tekdt.org/a/b","ten":"Nguyễn Văn A","tenant_id":"t1","exp":1800000000,"n":42,"ok":true},"signature":"YTsPFIy/4AlysK/vnFAwl02cYVIz7AXk/QNt5bMhaEDY4z7IuqNg0EIB3MgQhmDNZGScAzNMvlrhc+fuiqUEhHATskG0sGmCwdERvDxjYaEYBU0CujW1tsM3w9m43rNRn9vdsETC9yFSCPC2qDclZ6GH+CDbvwG68dCS0j/QuZC6BaJqX5Rs1QHtyQxZRKutZGrmub8yHdAkRd+9kQygtlTMJuufVMMnul3NXPYTWvwNZZvRQPurluwMkMTBG7DlVY379OQcERqzAvrlI46/n1rO08dWC0PwN2qsL9SN6TB4gOkf1xyHJrspvOwGha+VHxWwkrFp+uwR7z6FJmjy1Q=="}"#;

    // ---------------- verify envelope (OD-008) ----------------

    #[test]
    fn golden_r1_envelope_verifies() {
        let p = verify_body(G_AUTH600).expect("vector vàng r1 phải verify");
        assert_eq!(p["kid"], "saas-dev-r1");
        assert_eq!(p["device_code"], "DC_test_43");
    }

    #[test]
    fn php_signed_r1_golden_verifies() {
        let p = verify_body(G_PHP_R1).expect("vector PHP r1 phải verify");
        assert_eq!(p["kid"], "saas-dev-r1");
        assert_eq!(p["ten"], "Nguyễn Văn A");
        assert_eq!(p["url"], "https://tekdt.org/a/b");
    }

    #[test]
    fn canonical_sorts_nested_recursively() {
        let p = verify_body(G_CHILD_NESTED).expect("vector vàng phải verify");
        let got = String::from_utf8(canonical(&p)).unwrap();
        assert_eq!(
            got, G_CHILD_NESTED_CANON,
            "canonical lệch byte: object lồng phải sắp đệ quy (khớp PHP)"
        );
    }

    #[test]
    fn unknown_kid_fails_closed() {
        let mut v: Value = serde_json::from_str(G_AUTH600).unwrap();
        v["payload"]["kid"] = serde_json::json!("saas-evil-r9");
        assert_eq!(verify_envelope_for_kid(&v), Err(VerifyError::UnknownKid));
    }

    #[test]
    fn tampered_payload_fails_closed() {
        let mut v: Value = serde_json::from_str(G_AUTH600).unwrap();
        v["payload"]["user_code"] = serde_json::json!("EVIL");
        assert_eq!(verify_envelope_for_kid(&v), Err(VerifyError::BadSignature));
    }

    #[test]
    fn missing_signature_fails_closed() {
        let v: Value = serde_json::from_str(r#"{"payload":{"kid":"saas-dev-r1"}}"#).unwrap();
        assert_eq!(
            verify_body(&v.to_string()),
            Err(VerifyError::MissingSignature)
        );
    }

    #[test]
    fn non_object_and_bad_json_fail_closed() {
        assert_eq!(verify_body("[]"), Err(VerifyError::NotObject));
        assert_eq!(verify_body("not json"), Err(VerifyError::BadJson));
    }

    #[test]
    fn device_authorize_verifies_golden_end_to_end() {
        let mut t = Fake::new(vec![(200, G_AUTH600.to_string())]);
        let a = device_authorize(&mut t, "https://tekdt.org", "may-ky-thuat-01")
            .expect("phải verify + parse được");
        assert_eq!(a.device_code.expose(), "DC_test_43");
        assert_eq!(a.user_code, "ABCD-EFGH");
        assert_eq!(a.expires_in, 600);
    }

    #[test]
    fn parent_token_login_verifies_golden_end_to_end() {
        let mut t = Fake::new(vec![(200, G_PARENT_LOGIN.to_string())]);
        let token = login_parent_token(
            &mut t,
            "https://tekdt.org",
            "acme-corp",
            "creator-lab",
            &Secret::new("lab-password"),
        )
        .expect("vector PHP r1 của parent-token phải verify");
        assert_eq!(token.expose(), "ptid.ptsecret");
        let calls = t.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].starts_with("https://tekdt.org/api/v1/parent-token :: "));
        assert!(calls[0].contains("\"client_account\":\"creator-lab\""));
        assert!(calls[0].contains("\"saas_url\":\"acme-corp\""));
    }

    #[test]
    fn parse_parent_token_reads_ok_payload() {
        let raw = r#"{"payload":{"parent_token":"ptid.secret","client_account":"a","rotated":true,"status":"ok","kid":"saas-dev-r1"},"signature":"x"}"#;
        let tok = parse_parent_token(200, raw).expect("hình dạng đúng");
        assert_eq!(tok.expose(), "ptid.secret");
    }

    /// `OD-177`: hợp đồng THẬT của PHP không có `status:"ok"` — đo trên
    /// production: `{"parent_token":..,"client_account":..,"rotated":true}`.
    /// Rust cu đòi `status:"ok"` ⇒ login ĐÚNG vẫn bị coi là lỗi.
    #[test]
    fn parse_parent_token_reads_real_php_shape_without_status() {
        let raw = r#"{"payload":{"parent_token":"REALID.REALSECRET","client_account":"lab-user","rotated":true,"kid":"saas-dev-r1"},"signature":"x"}"#;
        let tok = parse_parent_token(200, raw).expect("khop hop dong PHP that");
        assert_eq!(tok.expose(), "REALID.REALSECRET");
    }

    /// `OD-177`: `child-token` cũng không có `status:"ok"`.
    #[test]
    fn parse_child_token_reads_real_php_shape_without_status() {
        let raw = r#"{"payload":{"child_token":"CID.CSECRET","quota":{"used":2,"limit":20,"remaining":18},"kid":"saas-dev-r1"},"signature":"x"}"#;
        let ct = parse_child_token(200, raw).expect("khop hop dong PHP that");
        assert_eq!(ct.token.expose(), "CID.CSECRET");
    }

    /// `CH-1245`: danh sách child token kèm bind + quota (parse, không verify).
    #[test]
    fn parse_child_token_list_reads_bound_and_quota() {
        let raw = r#"{"payload":{"child_tokens":[{"child_token_id":"cid1","label":"USB khach A","status":"active","bound":true,"bound_at":"2026-12-01T00:00:00Z","created_at":"2026-11-01T00:00:00Z","last_seen_at":"2026-12-10T00:00:00Z","child_token":"cid1.csecret1"},{"child_token_id":"cid2","label":"","status":"active","bound":false,"created_at":"2026-12-01T00:00:00Z","child_token":"lid.khopp"}],"quota":{"used":2,"limit":20,"remaining":18},"kid":"saas-dev-r1"},"signature":"x"}"#;
        let list = parse_child_token_list(200, raw).expect("hinh dang dung");
        assert_eq!(list.tokens.len(), 2);
        assert_eq!(list.tokens[0].id, "cid1");
        assert!(list.tokens[0].bound);
        assert_eq!(list.tokens[0].bound_at, "2026-12-01T00:00:00Z");
        assert!(!list.tokens[1].bound);
        assert_eq!(list.tokens[1].bound_at, "");
        // `CH-1249`: secret khôi phục được chỉ nhận khi `<id>` khớp; token
        // lệch id (cid2 mang secret của id khác) bị coi như không có secret.
        assert_eq!(
            list.tokens[0].token.as_ref().map(|t| t.expose()),
            Some("cid1.csecret1")
        );
        assert!(list.tokens[1].token.is_none());
        assert_eq!(
            list.quota,
            Some(Quota {
                used: 2,
                limit: 20,
                remaining: 18
            })
        );
        let raw401 = r#"{"payload":{"status":"error","code":"invalid_token","kid":"saas-dev-r1"},"signature":"x"}"#;
        assert_eq!(
            parse_child_token_list(401, raw401),
            Err(SaasError::Http {
                status: 401,
                code: "invalid_token".to_string()
            })
        );
    }

    /// `OD-177`: device-poll (đã duyệt) cũng trả `parent_token` trần.
    #[test]
    fn parse_poll_reads_real_php_shape_without_status() {
        let raw = r#"{"payload":{"parent_token":"PID.PSECRET","client_account":"lab-user","rotated":true,"kid":"saas-dev-r1"},"signature":"x"}"#;
        match parse_poll(200, raw).expect("khop hop dong PHP that") {
            PollOutcome::Authorized { parent_token } => {
                assert_eq!(parent_token.expose(), "PID.PSECRET")
            }
            other => panic!("phai la Authorized, nhan {other:?}"),
        }
    }

    #[test]
    fn parse_parent_token_rejects_invalid_credentials() {
        let raw = r#"{"payload":{"status":"error","code":"invalid_credentials","kid":"saas-dev-r1"},"signature":"x"}"#;
        assert_eq!(
            parse_parent_token(401, raw),
            Err(SaasError::Http {
                status: 401,
                code: "invalid_credentials".to_string()
            })
        );
    }

    #[test]
    fn insecure_base_is_rejected_before_any_request() {
        // Queue rỗng: nếu hàm kịp gọi `post_json`, Fake sẽ panic.
        let mut t = Fake::new(vec![]);
        assert_eq!(
            login_parent_token(
                &mut t,
                "http://example.com",
                "acme-corp",
                "creator-lab",
                &Secret::new("pw")
            ),
            Err(SaasError::InsecureUrl)
        );
        assert!(t.calls.borrow().is_empty(), "không được gửi token ra http");
    }

    #[test]
    fn device_authorize_rejects_fake_signature() {
        // Envelope hình dạng đúng nhưng `signature` giả ⇒ fail closed TRƯỚC parse.
        let mut t = Fake::new(vec![(
            200,
            env(r#"{"status":"ok","device_code":"DC","user_code":"U","kid":"saas-dev-r1"}"#),
        )]);
        let e = device_authorize(&mut t, "https://tekdt.org", "x").unwrap_err();
        assert_eq!(e, SaasError::Verify(VerifyError::BadSignature));
    }

    #[test]
    fn child_token_golden_nested_verifies() {
        let mut t = Fake::new(vec![(200, G_CHILD_NESTED.to_string())]);
        let tok = issue_child_token(
            &mut t,
            "https://tekdt.org",
            &Secret::new("ptid.ptsecret"),
            "usb-01",
        )
        .expect("phải verify + parse được");
        assert_eq!(tok.token.expose(), "cid.csecret");
        // `cid.csecret` ⇒ `child_token_id` công khai là `cid` (dùng cho URL
        // iPXE pha 1; phần secret KHÔNG lên media).
        assert_eq!(tok.public_id(), Some("cid"));
        // Golden chỉ có `used`/`limit` (không `remaining`) ⇒ tự tính 10-1=9.
        assert_eq!(
            tok.quota,
            Some(Quota {
                used: 1,
                limit: 10,
                remaining: 9
            })
        );

        let mut t2 = Fake::new(vec![(403, G_CHILD_ERROR.to_string())]);
        assert_eq!(
            issue_child_token(
                &mut t2,
                "https://tekdt.org",
                &Secret::new("ptid.ptsecret"),
                "usb-01",
            ),
            Err(SaasError::Http {
                status: 403,
                code: "revoked".to_string()
            })
        );
    }

    // ---------------- CH-1382: client vnc-ticket ----------------

    #[test]
    fn install_id_chuan_hoa_giu_nguyen_fingerprint_hop_le() {
        assert_eq!(install_id_chuan_hoa("win:MAY-KT-01"), "win:MAY-KT-01");
        assert_eq!(
            install_id_chuan_hoa("0123456789abcdef0123456789abcdef"),
            "0123456789abcdef0123456789abcdef"
        );
        assert!(install_id_hop_le("win:MAY-KT-01"));
        assert!(!install_id_hop_le(""));
        assert!(!install_id_hop_le(&"a".repeat(65)));
        assert!(!install_id_hop_le("may co dau cach"));
    }

    #[test]
    fn install_id_chuan_hoa_bam_sha256_khi_xau() {
        let dai = "win:".to_string() + &"A".repeat(100);
        let a = install_id_chuan_hoa(&dai);
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(a, install_id_chuan_hoa(&dai), "on dinh theo cung may");
        assert_ne!(a, install_id_chuan_hoa("win:Khac-01"));
        assert_eq!(install_id_chuan_hoa("may + dau la").len(), 64);
    }

    #[test]
    fn parse_vnc_ticket_client_dung_hinh_dang() {
        let raw = env(r#"{"ticket":"t.kt.vnc","mode":"vnc","child_token_id":"child-1","install_id":"win:TESTPC-01","connector":{"host":"203.0.113.10","port":443},"expires_in":60,"kid":"saas-dev-r1"}"#);
        let g = parse_vnc_ticket_client(200, &raw, "child-1", "win:TESTPC-01").expect("hop le");
        assert_eq!(g.ticket.expose(), "t.kt.vnc");
        assert_eq!(g.connector_host, "203.0.113.10");
        assert_eq!(g.connector_port, 443);
        assert_eq!(g.expires_in, 60);
    }

    #[test]
    fn parse_vnc_ticket_client_echo_lech_bi_tu_choi() {
        let raw = env(r#"{"ticket":"t.kt.vnc","mode":"vnc","child_token_id":"child-1","install_id":"win:MAY-KHAC","connector":{"host":"h","port":443},"kid":"saas-dev-r1"}"#);
        assert!(parse_vnc_ticket_client(200, &raw, "child-1", "win:TESTPC-01").is_err());
    }

    #[test]
    fn parse_vnc_ticket_client_thieu_ticket_va_sai_mode_bi_tu_choi() {
        let khong_ticket = env(r#"{"mode":"vnc","child_token_id":"child-1","install_id":"win:TESTPC-01","connector":{"host":"h","port":443},"kid":"saas-dev-r1"}"#);
        assert!(parse_vnc_ticket_client(200, &khong_ticket, "child-1", "win:TESTPC-01").is_err());
        let sai_mode = env(r#"{"ticket":"t","mode":"iscsi","child_token_id":"child-1","install_id":"win:TESTPC-01","connector":{"host":"h","port":443},"kid":"saas-dev-r1"}"#);
        assert!(parse_vnc_ticket_client(200, &sai_mode, "child-1", "win:TESTPC-01").is_err());
        assert!(parse_vnc_ticket_client(403, &sai_mode, "child-1", "win:TESTPC-01").is_err());
    }

    #[test]
    fn parse_child_token_list_doc_connector_khi_co() {
        let raw = env(r#"{"child_tokens":[],"connector":{"connector_id":"conn-1","host":"203.0.113.10","port":8443},"quota":{"used":0,"limit":5,"remaining":5},"kid":"saas-dev-r1"}"#);
        let l = parse_child_token_list(200, &raw).expect("hop le");
        let c = l.connector.expect("co connector");
        assert_eq!(c.id, "conn-1");
        assert_eq!(c.host, "203.0.113.10");
        assert_eq!(c.port, 8443);
        // SaaS cu khong co field connector -> None, khong loi.
        let cu = env(r#"{"child_tokens":[],"kid":"saas-dev-r1"}"#);
        assert!(parse_child_token_list(200, &cu).expect("hop le").connector.is_none());
    }

    /// Golden ký thật bằng private_key_r1 (canonical JSON sorted-keys) cho
    /// payload `client/vnc-ticket` hợp lệ.
    const G_VNC_CLIENT: &str = r#"{"payload":{"child_token_id":"child-1","connector":{"host":"203.0.113.10","port":443},"expires_in":60,"install_id":"win:TESTPC-01","kid":"saas-dev-r1","mode":"vnc","resource_id":"vnc","status":"ok","ticket":"fake.ticket.vnc"},"signature":"WiSG3GH16LcjsW+cmu+uYd+9zBzPCil2pQHvbiQjX6URGsbqo2M6z3dSemJ8eSjc+teIDtoZKW2+vZS9RSKjS/6aUfpzT0lcBR0D9arAf7YAblVZZQGK4dSoVEggmoCjPK/s5hH8xnnK6eHQU1xroCntnDdr6N5zAuKtuCJac09ceVVuG/rBVwe8kkulL0L9XbqetdholrupmzVwZT96h8dgXCLfRkWv3srpJORdx6ShP9K44V/YmjkPzm3jLYzD7JUWPKiOHbP6JEu2HDZpcn1Db0UHxIxbwY5wkM5P505ykuXdCJ7fV4bInfC8ozBS0IihYvdP2NEhb9Ur0t3Nyw=="}"#;

    #[test]
    fn vnc_ticket_client_golden_xac_thuc_duoc() {
        let mut fake = Fake::new(vec![(200, G_VNC_CLIENT.to_string())]);
        let g = issue_vnc_ticket_client(
            &mut fake,
            "https://tekdt.org",
            &Secret::new("ptid.ptsecret"),
            "child-1",
            "win:TESTPC-01",
        )
        .expect("golden phai verify");
        assert_eq!(g.ticket.expose(), "fake.ticket.vnc");
        assert_eq!(g.connector_host, "203.0.113.10");
        let call = fake.calls.borrow()[0].clone();
        assert!(call.contains("/api/v1/client/vnc-ticket"), "call={call}");
        assert!(call.contains("win:TESTPC-01"), "call={call}");
    }

    #[test]
    fn vnc_ticket_client_install_id_xau_khong_goi_mang() {
        let mut fake = Fake::new(vec![]);
        let r = issue_vnc_ticket_client(
            &mut fake,
            "https://tekdt.org",
            &Secret::new("ptid.ptsecret"),
            "child-1",
            "install id co dau cach",
        );
        assert!(matches!(r, Err(SaasError::Malformed("install_id"))));
        assert!(fake.calls.borrow().is_empty(), "khong duoc goi mang");
    }

    // ---------------- CH-1384: binary heartbeat ----------------

    #[test]
    fn binary_heartbeat_goi_dung_endpoint_va_parse() {
        let mut fake = Fake::new(vec![(
            200,
            r#"{"status":"ok","server_time":"2027-01-18T10:00:00Z","child_tokens":[{"child_token_id":"c1","online":true,"remote_ready":true,"last_seen_at":"2027-01-18T09:59:00Z"},{"child_token_id":"c2","online":false,"last_seen_at":""}]}"#
                .to_string(),
        )]);
        let rows = binary_heartbeat(
            &mut fake,
            "https://203.0.113.10",
            &Secret::new("pid.secret"),
        )
        .expect("parse ok");
        assert_eq!(rows.len(), 2);
        assert!(rows[0].online && rows[0].last_seen_at == "2027-01-18T09:59:00Z");
        // `CH-1431`: remote_ready parse rieng; binary cu thieu field -> false.
        assert!(rows[0].remote_ready);
        assert!(!rows[1].online && !rows[1].remote_ready && rows[1].last_seen_at.is_empty());
        assert!(fake.calls.borrow()[0].contains("/api/creator/heartbeat"));
    }

    #[test]
    fn parse_binary_heartbeat_loi_co_code_va_rubbish_bi_tu_choi() {
        let e = parse_binary_heartbeat(401, r#"{"status":"error","code":"invalid_token"}"#)
            .unwrap_err();
        assert!(matches!(e, SaasError::Http { status: 401, .. }));
        let e429 = parse_binary_heartbeat(429, r#"{"status":"error","code":"banned"}"#)
            .unwrap_err();
        assert!(matches!(e429, SaasError::Http { status: 429, .. }));
        assert!(parse_binary_heartbeat(200, "khong phai json").is_err());
        assert!(parse_binary_heartbeat(200, r#"{"status":"ok"}"#).is_err());
    }

    // ---------------- helpers ----------------

    /// Bọc `payload` thành envelope có ký giả (`signature` không được verify).
    fn env(payload: &str) -> String {
        format!(r#"{{"payload":{payload},"signature":"Z2lh"}}"#)
    }

    fn valid_config() -> ClientConfig {
        ClientConfig {
            saas_url: "https://tekdt.org/api/v1/auth/ticket".to_string(),
            bootstrap_token: Secret::new("child-id.child-secret"),
            default_connector: "connector-01.tekdt.org:443".to_string(),
            mode: WINDOWS_MODE.to_string(),
            resource_id: "res_opaque_123".to_string(),
            local_bind: "127.0.0.1:13260".to_string(),
            connect_timeout_sec: 10,
            tls_min_version: "1.2".to_string(),
            log_level: "info".to_string(),
            ready_dir: String::new(),
        }
    }

    /// Transport giả: trả lần lượt các response đã xếp sẵn.
    struct Fake {
        queue: RefCell<std::collections::VecDeque<(u16, String)>>,
        calls: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(items: Vec<(u16, String)>) -> Self {
            Fake {
                queue: RefCell::new(items.into()),
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl Transport for Fake {
        fn post_json(&mut self, url: &str, body: &str) -> Result<Response, SaasError> {
            self.calls.borrow_mut().push(format!("{url} :: {body}"));
            let (status, body) = self
                .queue
                .borrow_mut()
                .pop_front()
                .expect("Fake het response");
            Ok(Response { status, body })
        }
    }

    // ---------------- Secret ----------------

    #[test]
    fn secret_debug_never_leaks_value() {
        let s = Secret::new("SUPER-SECRET-TOKEN");
        let dbg = format!("{s:?}");
        assert!(
            !dbg.contains("SUPER-SECRET-TOKEN"),
            "Debug ro ri token: {dbg}"
        );
        assert!(dbg.contains("redacted"));
    }

    // ---------------- authorize ----------------

    #[test]
    fn authorize_parses_all_fields() {
        let raw = env(
            r#"{"status":"ok","device_code":"DC43","user_code":"ABCD-EFGH",
                "verification_uri":"https://tekdt.org/saas/device",
                "verification_uri_complete":"https://tekdt.org/saas/device?code=ABCD-EFGH",
                "expires_in":600,"interval":5,"kid":"saas-dev-r1"}"#,
        );
        let a = parse_authorize(200, &raw).expect("phai parse duoc");
        assert_eq!(a.device_code.expose(), "DC43");
        assert_eq!(a.user_code, "ABCD-EFGH");
        assert_eq!(a.expires_in, 600);
        assert_eq!(a.interval, 5);
    }

    #[test]
    fn authorize_rejects_missing_envelope() {
        let bare = r#"{"status":"ok","device_code":"x"}"#;
        assert_eq!(
            parse_authorize(200, bare),
            Err(SaasError::Malformed("envelope"))
        );
    }

    #[test]
    fn authorize_rejects_error_response_with_code() {
        let raw = env(r#"{"status":"error","code":"rate_limited"}"#);
        assert_eq!(
            parse_authorize(429, &raw),
            Err(SaasError::Http {
                status: 429,
                code: "rate_limited".to_string()
            })
        );
    }

    // ---------------- poll ----------------

    #[test]
    fn poll_maps_each_rfc_code() {
        let cases = [
            (
                r#"{"status":"error","code":"authorization_pending","interval":5}"#,
                PollOutcome::Pending { interval: 5 },
            ),
            (
                r#"{"status":"error","code":"slow_down","interval":10}"#,
                PollOutcome::SlowDown { interval: 10 },
            ),
            (
                r#"{"status":"error","code":"access_denied"}"#,
                PollOutcome::Denied,
            ),
            (
                r#"{"status":"error","code":"expired_token"}"#,
                PollOutcome::Expired,
            ),
            (
                r#"{"status":"error","code":"invalid_grant"}"#,
                PollOutcome::InvalidGrant,
            ),
        ];
        for (payload, want) in cases {
            let got = parse_poll(400, &env(payload)).expect("phai parse duoc");
            assert_eq!(got, want);
        }
    }

    #[test]
    fn poll_authorized_returns_secret_token() {
        let raw = env(r#"{"status":"ok","parent_token":"ptid.ptsecret","rotated":true}"#);
        match parse_poll(200, &raw).expect("phai parse duoc") {
            PollOutcome::Authorized { parent_token } => {
                assert_eq!(parent_token.expose(), "ptid.ptsecret")
            }
            other => panic!("khong phai Authorized: {other:?}"),
        }
    }

    #[test]
    fn poll_unknown_code_is_http_error() {
        let raw = env(r#"{"status":"error","code":"weird"}"#);
        assert_eq!(
            parse_poll(500, &raw),
            Err(SaasError::Http {
                status: 500,
                code: "weird".to_string()
            })
        );
    }

    // ---------------- child token ----------------

    #[test]
    fn child_token_parses_and_rejects_error() {
        // Thiếu `limit` ⇒ không coi là quota (không đoán số).
        let ok = env(r#"{"status":"ok","child_token":"cid.csecret","quota":{"used":1}}"#);
        let ct = parse_child_token(200, &ok).unwrap();
        assert_eq!(ct.token.expose(), "cid.csecret");
        assert_eq!(ct.quota, None);

        // Đủ ba trường ⇒ đọc nguyên.
        let full = env(
            r#"{"status":"ok","child_token":"cid.csecret","quota":{"used":5,"limit":10,"remaining":4}}"#,
        );
        assert_eq!(
            parse_child_token(200, &full).unwrap().quota,
            Some(Quota {
                used: 5,
                limit: 10,
                remaining: 4
            })
        );

        let bad = env(r#"{"status":"error","code":"revoked"}"#);
        assert_eq!(
            parse_child_token(403, &bad),
            Err(SaasError::Http {
                status: 403,
                code: "revoked".to_string()
            })
        );
    }

    // ---------------- luồng grant ----------------

    #[test]
    fn grant_loop_polls_until_approved_and_records_intervals() {
        let auth = G_AUTH600.to_string();
        let pending = G_PENDING5.to_string();
        let slow = G_SLOW10.to_string();
        let approved = G_APPROVED.to_string();
        let mut t = Fake::new(vec![
            (200, auth),
            (400, pending),
            (400, slow),
            (200, approved),
        ]);
        let opts = GrantOptions {
            base_url: "https://tekdt.org".to_string(),
            client_label: "may-ky-thuat-01".to_string(),
            max_wait_sec: 600,
        };
        let mut slept: Vec<u64> = Vec::new();
        let mut shown: Option<String> = None;
        let token = run_device_grant(
            &mut t,
            &opts,
            |sec| slept.push(sec),
            |a| shown = Some(a.user_code.clone()),
        )
        .expect("phai lay duoc token");
        assert_eq!(token.expose(), "ptid.ptsecret");
        assert_eq!(shown.as_deref(), Some("ABCD-EFGH"));
        // Cho 5 -> pending -> cho 5 -> slow_down (interval 10) -> cho 10 -> approved.
        assert_eq!(slept, vec![5, 5, 10]);
        let calls = t.calls.borrow();
        assert!(calls[1].contains("/api/v1/device/token"));
        // device_code KHONG duoc lo trong URL (chi trong body).
        assert!(!calls[1].split("::").next().unwrap().contains("DC"));
    }

    #[test]
    fn grant_loop_gives_up_when_expired() {
        // expires_in = 10, interval = 5: poll thứ 3 (waited 15 > 10) => Expired.
        let auth = G_AUTH10.to_string();
        let pending = G_PENDING5.to_string();
        let mut t = Fake::new(vec![(200, auth), (400, pending.clone()), (400, pending)]);
        let opts = GrantOptions {
            base_url: "https://tekdt.org".to_string(),
            client_label: "lab".to_string(),
            max_wait_sec: 600,
        };
        let err = run_device_grant(&mut t, &opts, |_| {}, |_| {}).unwrap_err();
        assert_eq!(err, SaasError::Expired);
    }

    #[test]
    fn grant_loop_maps_denied() {
        let auth = G_AUTH600.to_string();
        let denied = G_DENIED.to_string();
        let mut t = Fake::new(vec![(200, auth), (400, denied)]);
        let opts = GrantOptions {
            base_url: "https://tekdt.org".to_string(),
            client_label: "lab".to_string(),
            max_wait_sec: 600,
        };
        let err = run_device_grant(&mut t, &opts, |_| {}, |_| {}).unwrap_err();
        assert_eq!(err, SaasError::AccessDenied);
    }

    // ---------------- config ----------------

    #[test]
    fn config_json_has_section_6_1_fields() {
        let json = valid_config().to_json();
        let v: Value = serde_json::from_str(&json).expect("phai la JSON");
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["mode"], "iscsi");
        assert_eq!(v["local_bind"], "127.0.0.1:13260");
        assert_eq!(v["bootstrap_token"], "child-id.child-secret");
        // ready_dir rong => khong ghi ra.
        assert!(v.get("ready_dir").is_none());
    }

    #[test]
    fn config_debug_does_not_leak_token() {
        let cfg = valid_config();
        let dbg = format!("{cfg:?}");
        assert!(
            !dbg.contains("child-id.child-secret"),
            "Debug ro ri token: {dbg}"
        );
    }

    #[test]
    fn validate_accepts_good_and_rejects_bad() {
        assert!(valid_config().validate().is_ok());

        let mut c = valid_config();
        c.saas_url = "http://tekdt.org/api".to_string();
        assert_eq!(c.validate(), Err(ConfigError::InsecureUrl));

        let mut c = valid_config();
        c.bootstrap_token = Secret::new("   ");
        assert_eq!(c.validate(), Err(ConfigError::MissingToken));

        // Mode `nbd` cung dung chung cong co dinh `13260` (`CH-1079`).
        let mut c = valid_config();
        c.mode = "nbd".to_string();
        assert!(c.validate().is_ok());
        c.mode = "udp".to_string();
        assert_eq!(c.validate(), Err(ConfigError::UnknownMode));

        let mut c = valid_config();
        c.local_bind = "0.0.0.0:13260".to_string();
        assert_eq!(c.validate(), Err(ConfigError::NonLoopbackBind));

        let mut c = valid_config();
        c.local_bind = "127.0.0.1:0".to_string();
        assert_eq!(c.validate(), Err(ConfigError::ZeroPort));

        // Moi cong khac `13260` bi tu choi — ke ca `3260` va `10809` (`CH-1079`).
        let mut c = valid_config();
        c.local_bind = "127.0.0.1:3260".to_string();
        assert_eq!(c.validate(), Err(ConfigError::NonFixedPort));
        c.local_bind = "127.0.0.1:10809".to_string();
        assert_eq!(c.validate(), Err(ConfigError::NonFixedPort));
        c.mode = "nbd".to_string();
        assert_eq!(c.validate(), Err(ConfigError::NonFixedPort));

        let mut c = valid_config();
        c.resource_id = "".to_string();
        assert_eq!(c.validate(), Err(ConfigError::MissingResourceId));
    }

    #[test]
    fn validate_rejects_token_without_public_id() {
        // `OD-124`: token phải `<id>.<secret>`; thiếu dấu `.` là không dựng
        // được URL iPXE pha 1 ⇒ fail closed, không ghi file.
        let mut c = valid_config();
        c.bootstrap_token = Secret::new("khong-co-dau-cham");
        assert_eq!(c.validate(), Err(ConfigError::BadToken));
        c.bootstrap_token = Secret::new(".chi-co-secret");
        assert_eq!(c.validate(), Err(ConfigError::BadToken));
        c.bootstrap_token = Secret::new("chi-co-id.");
        assert_eq!(c.validate(), Err(ConfigError::BadToken));
    }

    #[test]
    fn client_config_json_roundtrips_and_rejects_bad_schema() {
        let cfg = valid_config();
        let raw = cfg.to_json();
        assert_eq!(ClientConfig::from_json(&raw).unwrap(), cfg);

        let shifted = raw.replace("\"schema_version\": 1", "\"schema_version\": 2");
        assert_eq!(
            ClientConfig::from_json(&shifted),
            Err(ConfigError::UnsupportedSchema)
        );
        assert_eq!(
            ClientConfig::from_json("khong-phai-json"),
            Err(ConfigError::MalformedJson)
        );
        assert_eq!(
            ClientConfig::from_json("{}"),
            Err(ConfigError::MalformedJson)
        );

        // Hình dạng đúng nhưng `saas_url` không an toàn ⇒ vẫn fail closed.
        let insecure = raw.replace(
            "https://tekdt.org/api/v1/auth/ticket",
            "http://example.com/api",
        );
        assert_eq!(
            ClientConfig::from_json(&insecure),
            Err(ConfigError::InsecureUrl)
        );
    }

    #[test]
    fn read_client_config_reports_not_found_then_reads_written_file() {
        let dir = std::env::temp_dir().join(format!("sezoy-cfg-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        match read_client_config(&dir) {
            Err(WriteError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
            other => panic!("phai NotFound, gap: {other:?}"),
        }

        let cfg = valid_config();
        let path = write_client_config(&dir, &cfg).unwrap();
        let (read_path, back) = read_client_config(&dir).unwrap();
        assert_eq!(read_path, path);
        assert_eq!(back, cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_http_url_allowed_for_lab_only() {
        let mut c = valid_config();
        c.saas_url = "http://127.0.0.1:13360/api/v1/auth/ticket".to_string();
        assert!(c.validate().is_ok());
        c.saas_url = "http://localhost/api".to_string();
        assert!(c.validate().is_ok());
        c.saas_url = "http://example.com/api".to_string();
        assert_eq!(c.validate(), Err(ConfigError::InsecureUrl));
    }

    #[test]
    fn write_client_config_writes_valid_file() {
        let dir = std::env::temp_dir().join(format!("sezoy-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = write_client_config(&dir, &valid_config()).expect("phai ghi duoc");
        assert_eq!(path.file_name().unwrap(), CONFIG_FILE_NAME);
        let text = std::fs::read_to_string(&path).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["bootstrap_token"], "child-id.child-secret");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_client_config_refuses_invalid_without_writing() {
        let dir = std::env::temp_dir().join(format!("sezoy-cfg-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = valid_config();
        c.local_bind = "127.0.0.1:3260".to_string();
        let err = write_client_config(&dir, &c).unwrap_err();
        assert!(matches!(
            err,
            WriteError::Invalid(ConfigError::NonFixedPort)
        ));
        assert!(!dir.join(CONFIG_FILE_NAME).exists());
    }

    #[test]
    fn ready_marker_path_mirrors_core() {
        let cfg = Path::new(r"X:\Tools\sezoy-client.json");
        assert_eq!(
            ready_marker_path(cfg, ""),
            PathBuf::from(r"X:\Tools\.sezoy-ready")
        );
        assert_eq!(
            ready_marker_path(cfg, "."),
            PathBuf::from(r"X:\Tools\.sezoy-ready")
        );
        assert_eq!(
            ready_marker_path(cfg, r"X:\Temp"),
            PathBuf::from(r"X:\Temp\.sezoy-ready")
        );
        assert_eq!(
            ready_marker_path(cfg, "run"),
            PathBuf::from(r"X:\Tools\run\.sezoy-ready")
        );
    }

    #[test]
    fn split_status_reads_trailing_code() {
        assert_eq!(
            split_trailing_status("{\"a\":1}\n200"),
            Some(("{\"a\":1}".to_string(), 200))
        );
        assert_eq!(split_trailing_status("khong-co-ma"), None);
    }
}
