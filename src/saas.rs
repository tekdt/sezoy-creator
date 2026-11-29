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
//! ## Chưa làm (ghi rõ để không tưởng đã xong)
//!
//! Mọi response của SaaS là **envelope có ký** `{payload, signature}` (§1.1,
//! `ApiResponse.php:29`). Module này **đọc `payload`** nhưng **CHƯA verify chữ
//! ký** (canonical hoá PHP + RSA-2048 PKCS#1 v1.5 SHA-256 + keyring r1) — đó là
//! một đơn vị riêng (`OD-008`/`OD-009`). Vì vậy hiện tại kênh TLS là lớp tin cậy
//! duy nhất; **đừng** coi module này là đã đủ theo `OD-008`.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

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

/// Cổng iSCSI mặc định — SaaS **từ chối** `local_bind` bằng cổng này (`CH-993`).
pub const ISCSI_DEFAULT_PORT: u16 = 3260;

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
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Không in giá trị, chỉ in độ dài — đủ để chẩn đoán "có token hay không".
        write!(f, "Secret(<{} ky tu, da che>)", self.0.chars().count())
    }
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
}

/// Transport thật: gọi `curl`. Body đi qua **stdin** (`--data-binary @-`) nên
/// token KHÔNG lộ trong argv (không hiện ở danh sách tiến trình của máy).
pub struct CurlTransport {
    /// Đường dẫn binary `curl`.
    pub curl: String,
    /// Timeout mỗi request (giây).
    pub max_time_sec: u64,
}

impl Default for CurlTransport {
    fn default() -> Self {
        let curl = if cfg!(windows) { "curl.exe" } else { "curl" }.to_string();
        CurlTransport {
            curl,
            max_time_sec: 30,
        }
    }
}

impl Transport for CurlTransport {
    fn post_json(&mut self, url: &str, body: &str) -> Result<Response, SaasError> {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let mut child = Command::new(&self.curl)
            .args([
                "-sS",
                "-o",
                "-",
                "-w",
                "\n%{http_code}",
                "--max-time",
                &self.max_time_sec.to_string(),
                "-H",
                "Content-Type: application/json",
                "--data-binary",
                "@-",
                url,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| SaasError::Transport(format!("khong chay duoc curl: {e}")))?;

        child
            .stdin
            .take()
            .ok_or_else(|| SaasError::Transport("curl: khong mo duoc stdin".into()))?
            .write_all(body.as_bytes())
            .map_err(|e| SaasError::Transport(format!("curl: ghi stdin loi: {e}")))?;

        let out = child
            .wait_with_output()
            .map_err(|e| SaasError::Transport(format!("curl: cho ket qua loi: {e}")))?;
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
            .ok_or_else(|| SaasError::Transport("curl: thieu ma HTTP".into()))?;
        Ok(Response { status, body })
    }
}

/// Tách mã HTTP ở dòng cuối (`-w "\n%{http_code}"`) khỏi body.
fn split_trailing_status(text: &str) -> Option<(String, u16)> {
    let idx = text.rfind('\n')?;
    let code: u16 = text[idx + 1..].trim().parse().ok()?;
    Some((text[..idx].to_string(), code))
}

// ───────────────────────────── Lỗi ─────────────────────────────

/// Lỗi khi nói chuyện với SaaS. Mã ngắn, **không** chứa token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaasError {
    /// Không gọi được mạng / curl hỏng.
    Transport(String),
    /// HTTP lỗi bất ngờ (giữ `code` do server trả, KHÔNG phải nội bộ).
    Http { status: u16, code: String },
    /// Response sai hình dạng (thiếu envelope/field).
    Malformed(&'static str),
    /// Người dùng bấm từ chối (`access_denied`).
    AccessDenied,
    /// Lượt uỷ quyền hết hạn (`expired_token`) trước khi được duyệt.
    Expired,
    /// Mã thiết bị không hợp lệ / đã dùng (`invalid_grant`).
    InvalidGrant,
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
            SaasError::Malformed(m) => write!(f, "response sai hinh dang: {m}"),
            SaasError::AccessDenied => write!(f, "nguoi dung da tu choi (access_denied)"),
            SaasError::Expired => write!(f, "luot uy quyen het han (expired_token)"),
            SaasError::InvalidGrant => write!(f, "ma thiet bi khong hop le (invalid_grant)"),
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

// ───────────────────────────── Parse envelope ─────────────────────────────

/// Bóc `payload` khỏi envelope đã ký `{payload, signature}` (§1.1).
///
/// **Fail closed**: thiếu `payload` ⇒ lỗi. (Chưa verify chữ ký — xem đầu module.)
fn payload_of(raw: &str) -> Result<Value, SaasError> {
    let v: Value = serde_json::from_str(raw).map_err(|_| SaasError::Malformed("json"))?;
    match v.get("payload") {
        Some(p) if p.is_object() => Ok(p.clone()),
        _ => Err(SaasError::Malformed("envelope")),
    }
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

/// Parse response của `device/authorize` (§6.1).
pub fn parse_authorize(status: u16, raw: &str) -> Result<DeviceAuthorization, SaasError> {
    let p = payload_of(raw)?;
    if status != 200 || get_str(&p, "status") != Some("ok") {
        return Err(SaasError::Http {
            status,
            code: error_code(&p),
        });
    }
    let device_code = get_str(&p, "device_code")
        .filter(|s| !s.trim().is_empty())
        .ok_or(SaasError::Malformed("device_code"))?;
    Ok(DeviceAuthorization {
        device_code: Secret::new(device_code),
        user_code: get_str(&p, "user_code").unwrap_or_default().to_string(),
        verification_uri: get_str(&p, "verification_uri")
            .unwrap_or_default()
            .to_string(),
        verification_uri_complete: get_str(&p, "verification_uri_complete")
            .unwrap_or_default()
            .to_string(),
        expires_in: get_u64(&p, "expires_in").unwrap_or(DEFAULT_EXPIRES_SEC),
        interval: get_u64(&p, "interval").unwrap_or(DEFAULT_INTERVAL_SEC),
    })
}

/// Parse response của `device/token` (RFC 8628 §3.5).
pub fn parse_poll(status: u16, raw: &str) -> Result<PollOutcome, SaasError> {
    let p = payload_of(raw)?;
    // 200 + status:"ok" ⇒ đã duyệt. `OD-009`: `status:"error"` trên 2xx vẫn là lỗi.
    if get_str(&p, "status") == Some("ok") {
        let token = get_str(&p, "parent_token")
            .filter(|s| !s.trim().is_empty())
            .ok_or(SaasError::Malformed("parent_token"))?;
        return Ok(PollOutcome::Authorized {
            parent_token: Secret::new(token),
        });
    }
    let interval = get_u64(&p, "interval").unwrap_or(DEFAULT_INTERVAL_SEC);
    match error_code(&p).as_str() {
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

/// Parse response của `child-token` — trả `child_token` = `bootstrap_token`.
pub fn parse_child_token(status: u16, raw: &str) -> Result<Secret, SaasError> {
    let p = payload_of(raw)?;
    if status == 200 && get_str(&p, "status") == Some("ok") {
        let token = get_str(&p, "child_token")
            .filter(|s| !s.trim().is_empty())
            .ok_or(SaasError::Malformed("child_token"))?;
        return Ok(Secret::new(token));
    }
    Err(SaasError::Http {
        status,
        code: error_code(&p),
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

/// `POST /api/v1/device/authorize`.
pub fn device_authorize<T: Transport>(
    transport: &mut T,
    base_url: &str,
    client_label: &str,
) -> Result<DeviceAuthorization, SaasError> {
    let body = serde_json::json!({ "client_label": client_label }).to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/device/authorize"), &body)?;
    parse_authorize(r.status, &r.body)
}

/// `POST /api/v1/device/token` — một lần poll.
pub fn poll_device_token<T: Transport>(
    transport: &mut T,
    base_url: &str,
    device_code: &Secret,
) -> Result<PollOutcome, SaasError> {
    let body = serde_json::json!({ "device_code": device_code.expose() }).to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/device/token"), &body)?;
    parse_poll(r.status, &r.body)
}

/// `POST /api/v1/child-token` — đổi `parent_token` lấy `child_token` dài hạn.
pub fn issue_child_token<T: Transport>(
    transport: &mut T,
    base_url: &str,
    parent_token: &Secret,
    label: &str,
) -> Result<Secret, SaasError> {
    let body =
        serde_json::json!({ "parent_token": parent_token.expose(), "label": label }).to_string();
    let r = transport.post_json(&endpoint(base_url, "/api/v1/child-token"), &body)?;
    parse_child_token(r.status, &r.body)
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
    /// `mode` không phải `iscsi`/`nbd`.
    UnknownMode,
    /// `local_bind` không có dạng `host:port`.
    BadLocalBind,
    /// `local_bind` không trỏ `127.0.0.1`.
    NonLoopbackBind,
    /// Cổng `0`.
    ZeroPort,
    /// Mode iSCSI mà `local_bind` dùng cổng mặc định `3260` (`CH-993`).
    DefaultPortIscsi,
    /// `resource_id` rỗng.
    MissingResourceId,
}

impl ConfigError {
    /// Mã ngắn để ghi log.
    pub fn code(self) -> &'static str {
        match self {
            ConfigError::InsecureUrl => "config_saas_url",
            ConfigError::MissingToken => "config_token",
            ConfigError::UnknownMode => "config_mode",
            ConfigError::BadLocalBind => "config_local_bind",
            ConfigError::NonLoopbackBind => "config_not_loopback",
            ConfigError::ZeroPort => "config_port_zero",
            ConfigError::DefaultPortIscsi => "config_port_default",
            ConfigError::MissingResourceId => "config_resource_id",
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
    /// `127.0.0.1:<port>` connector bind — nguồn DUY NHẤT cho cổng.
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
        let mode = parse_mode(&self.mode).ok_or(ConfigError::UnknownMode)?;
        if self.resource_id.trim().is_empty() {
            return Err(ConfigError::MissingResourceId);
        }
        parse_local_bind(&self.local_bind, mode)?;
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
            WriteError::Invalid(e) => write!(f, "cau hinh khong hop le: {e}"),
            WriteError::Io(e) => write!(f, "loi ghi file: {e}"),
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
fn is_secure_url(url: &str) -> bool {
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

/// `localhost:port` → cổng; chặn host lạ/cổng `0`/cổng mặc định iSCSI.
fn parse_local_bind(bind: &str, mode: &'static str) -> Result<u16, ConfigError> {
    let bind = bind.trim();
    let (host, port) = bind.rsplit_once(':').ok_or(ConfigError::BadLocalBind)?;
    if !host.trim().eq_ignore_ascii_case("127.0.0.1") {
        return Err(ConfigError::NonLoopbackBind);
    }
    let port: u16 = port.trim().parse().map_err(|_| ConfigError::BadLocalBind)?;
    if port == 0 {
        return Err(ConfigError::ZeroPort);
    }
    if mode == WINDOWS_MODE && port == ISCSI_DEFAULT_PORT {
        return Err(ConfigError::DefaultPortIscsi);
    }
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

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
        assert!(dbg.contains("da che"));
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
        let ok = env(r#"{"status":"ok","child_token":"cid.csecret","quota":{"used":1}}"#);
        assert_eq!(parse_child_token(200, &ok).unwrap().expose(), "cid.csecret");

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
        let auth = env(
            r#"{"status":"ok","device_code":"DC","user_code":"AAAA-BBBB",
                "verification_uri":"u","verification_uri_complete":"u?code=1",
                "expires_in":600,"interval":5}"#,
        );
        let pending = env(r#"{"status":"error","code":"authorization_pending","interval":5}"#);
        let slow = env(r#"{"status":"error","code":"slow_down","interval":10}"#);
        let approved = env(r#"{"status":"ok","parent_token":"ptid.ptsecret"}"#);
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
        assert_eq!(shown.as_deref(), Some("AAAA-BBBB"));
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
        let auth = env(r#"{"status":"ok","device_code":"DC","user_code":"U",
                "verification_uri":"u","verification_uri_complete":"u","expires_in":10,"interval":5}"#);
        let pending = env(r#"{"status":"error","code":"authorization_pending","interval":5}"#);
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
        let auth = env(
            r#"{"status":"ok","device_code":"DC","user_code":"U","verification_uri":"u",
                "verification_uri_complete":"u","expires_in":600,"interval":5}"#,
        );
        let denied = env(r#"{"status":"error","code":"access_denied"}"#);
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

        let mut c = valid_config();
        c.mode = "nbd".to_string();
        c.local_bind = "127.0.0.1:10809".to_string();
        assert!(c.validate().is_ok());
        c.mode = "udp".to_string();
        assert_eq!(c.validate(), Err(ConfigError::UnknownMode));

        let mut c = valid_config();
        c.local_bind = "0.0.0.0:13260".to_string();
        assert_eq!(c.validate(), Err(ConfigError::NonLoopbackBind));

        let mut c = valid_config();
        c.local_bind = "127.0.0.1:0".to_string();
        assert_eq!(c.validate(), Err(ConfigError::ZeroPort));

        // iSCSI + 3260 bi tu choi (CH-993); NBD + 3260 thi khong bi chan.
        let mut c = valid_config();
        c.local_bind = "127.0.0.1:3260".to_string();
        assert_eq!(c.validate(), Err(ConfigError::DefaultPortIscsi));
        c.mode = "nbd".to_string();
        assert!(c.validate().is_ok());

        let mut c = valid_config();
        c.resource_id = "".to_string();
        assert_eq!(c.validate(), Err(ConfigError::MissingResourceId));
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
            WriteError::Invalid(ConfigError::DefaultPortIscsi)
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
