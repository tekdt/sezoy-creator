//! `httpview.rs` — **view HTTP nội bộ** của `sezoy-creator` (`OD-014`).
//!
//! Owner chốt Creator có **hai view** (CLI + HTTP) trên **một** máy trạng thái.
//! Module này chỉ là lớp mỏng: mọi hành động gọi đúng [`AuthEngine`] mà CLI dùng;
//! nó **không** tự gọi mạng, không giữ secret, không chép lại crypto.
//!
//! # Bất biến an ninh
//!
//! 1. **Chỉ loopback.** [`serve`] từ chối bind địa chỉ không phải `127.0.0.1`.
//! 2. **Không serve file.** Không có route tĩnh từ đường dẫn người dùng ⇒ không
//!    có path traversal. `GET /` trả HTML nhúng cố định.
//! 3. **Không trả token.** Snapshot chỉ có trạng thái + `user_code`. Mật khẩu
//!    nhận trong body `POST /api/auth/login`, không echo, không log.
//! 4. **Giới hạn body** [`MAX_BODY_BYTES`], quá lớn ⇒ `413`.
//! 5. `Cache-Control: no-store` cho mọi response.
//! 6. **Chống DNS-rebinding**: header `Host` phải trỏ loopback, nếu không `403`.
//! 7. **Chống CSRF**: mọi `/api/*` phải kèm header tuỳ biến [`REQ_HEADER`]
//!    (trình duyệt buộc preflight cross-origin, server không trả CORS ⇒ bị
//!    chặn; biểu mẫu `<form>` không đặt được header). Nếu có `Origin` thì
//!    cũng phải loopback.
//!
//! `GET /` cố ý **không** đòi [`REQ_HEADER`] vì đó là trang cấp header đó cho
//! JavaScript; nhưng vẫn chịu kiểm `Host`.

#[cfg(test)]
use crate::assess::MountedVolume;
use crate::assess::{self, DeviceSnapshot, Verdict};
use crate::assetsdir::{self, AssetDir};
use crate::auth::{AuthBackend, AuthEngine, AuthState, ClientSpec};
use crate::bootplan;
use crate::datafs::DataFs;
use crate::device;
use crate::devicesrc::{DeviceSource, EmptySource};
use crate::i18n;
use crate::job::YeuCauOwned;
use crate::mediabuild::grub_modules_from_assets;
use crate::mkmedia::MediaFile;
use crate::saas::{self, SaasError, Secret, WriteError};
use crate::table::TableKind;
use crate::webflow::WebFlow;
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;

/// Trần body request (đủ cho form login; chặn body khổng lồ).
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// Header tuỳ biến buộc JavaScript gửi kèm mọi `/api/*` (chống CSRF).
pub const REQ_HEADER: &str = "x-sezoy-request";

/// Host có phải loopback (`127.0.0.1` / `localhost` / `[::1]`), bỏ cổng.
fn host_is_loopback(host: &str) -> bool {
    let h = host.trim();
    if let Some(rest) = h.strip_prefix('[') {
        // IPv6: `[::1]:port`
        let inner = rest.split(']').next().unwrap_or("");
        return inner == "::1";
    }
    let name = h.split(':').next().unwrap_or(h);
    name.eq_ignore_ascii_case("127.0.0.1") || name.eq_ignore_ascii_case("localhost")
}

/// `Origin` (nếu có) có phải `http://` loopback.
fn origin_is_loopback(origin: &str) -> bool {
    let o = origin.trim();
    let rest = match o.strip_prefix("http://") {
        Some(r) => r,
        None => return false,
    };
    host_is_loopback(rest)
}

/// Request đã bóc khỏi socket (hoặc dựng trực tiếp trong test).
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    /// Header đã hạ chữ thường tên, giữ nguyên giá trị (đã `trim`).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// `true` khi `Content-Length` vượt [`MAX_BODY_BYTES`] — trả `413` mà không đọc.
    pub body_too_large: bool,
}

impl HttpRequest {
    /// Giá trị header theo tên (không phân biệt hoa/thường).
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Response tối thiểu.
pub struct HttpResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn json(status: u16, v: &Value) -> Self {
        HttpResponse {
            status,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }

    fn html(status: u16, body: String) -> Self {
        HttpResponse {
            status,
            content_type: "text/html; charset=utf-8",
            body: body.into_bytes(),
        }
    }

    /// JSON đã dựng sẵn (chuỗi hợp lệ) — không parse lại.
    fn raw_json(status: u16, s: &str) -> Self {
        HttpResponse {
            status,
            content_type: "application/json; charset=utf-8",
            body: s.as_bytes().to_vec(),
        }
    }

    /// SSE **một phát** (`text/event-stream`) — xem [`HttpView::job_stream`].
    fn sse(status: u16, body: String) -> Self {
        HttpResponse {
            status,
            content_type: "text/event-stream; charset=utf-8",
            body: body.into_bytes(),
        }
    }
}

/// Lớp view: bọc [`AuthEngine`] + tham số cấu hình đích.
pub struct HttpView<B: AuthBackend> {
    engine: AuthEngine<B>,
    spec: ClientSpec,
    out_dir: PathBuf,
    /// Nguồn danh sách thiết bị (`OD-133`). Mặc định rỗng cho tới khi có
    /// enumerator HĐH; test/lab cắm [`crate::devicesrc::StaticSource`] hoặc
    /// [`crate::devicesrc::JsonFileSource`].
    devices: Box<dyn DeviceSource>,
    /// Định danh thiết bị người dùng đã chọn (chưa ghi gì ra đĩa).
    selected: Option<String>,
    /// Thư mục asset ghim hash (`CH-1067`) — `None` khi `serve` không truyền
    /// `--assets-dir`; route `/api/media/assets` trả `assets_dir_not_set`
    /// thay vì đoán thư mục.
    assets_dir: Option<PathBuf>,
    /// ISO iPXE (`serve --iso`, lặp được) cho job dựng cây media. Thiếu ⇒
    /// `POST /api/job/start` trả `no_iso` (không bịa nội dung).
    isos: Vec<PathBuf>,
    /// Bộ điều khiển job + tiến trình cho GUI (`OD-014`).
    flow: WebFlow,
    /// Thư mục bộ công cụ GRUB2 (`grub-mkimage` + `i386-pc`) để sinh Legacy
    /// MBR (`core.img`/`boot.img`). Thiếu ⇒ ghi MBR không có nhánh Legacy.
    grub_toolkit: Option<PathBuf>,
    /// `OD-190`: người dùng có bật "lưu đăng nhập 30 ngày" không. Mặc định
    /// **false** (chạy trên máy người dùng cuối thì không ghi gì).
    session_save: bool,
}

/// Quyết định dùng/xin-cấp token cho một job ghi đĩa (U3/U4).
///
/// * Kỹ thuật viên **chọn thẳng một token** ở STEP 4 (`choice` là `<id>`):
///   luôn dùng lại token đó — kể cả token đã `bound_at`. Đây là đường ghi
///   lại cho thiết bị cũ: cài lại Windows xoá phân vùng boot, USB hỏng/mất
///   ⇒ ghi lại đúng child token cũ cho máy đã bind. Creator offline không
///   kiểm được bo mạch đích nên lựa chọn tay của kỹ thuật viên là quyết
///   định cuối (dropdown đã hiển thị trạng thái đã-bind để thấy rõ).
/// * Mặc định (`choice` rỗng/`"new"`): job ghi đĩa vào `dich` ⇒ **dùng lại**
///   token đã gắn với đúng đĩa đó (còn hiệu lực) thay vì xin SaaS cấp mới
///   mỗi lần ghi; chưa có (hoặc đã thu hồi) ⇒ xin cấp mới. Đường tự động
///   không bao giờ tự lấy token của đĩa khác.
///
/// Pure function trên dữ liệu kho đã biết — không gọi mạng, không đọc đĩa —
/// để unit-test được toàn bộ luật reuse/mint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QuyetDinhToken {
    /// Xin SaaS cấp token mới (qua `parent_token`).
    XinCapMoi,
    /// Dùng lại token đã gắn với đĩa đích của job này.
    DungLaiCuaDia,
    /// Dùng lại token kỹ thuật viên đã chọn tay ở STEP 4.
    DungLaiDaChon,
}

pub(crate) fn quyet_dinh_token(
    choice: &str,
    dich: Option<&str>,
    stored_cua_dia: Option<&crate::childtokens::StoredChild>,
    stored_da_chon: Option<&crate::childtokens::StoredChild>,
) -> QuyetDinhToken {
    let choice = choice.trim();
    if !choice.is_empty() && choice != "new" {
        let _ = stored_da_chon; // chon tay o STEP 4: luon ton trong (ke ca da bind)
        return QuyetDinhToken::DungLaiDaChon;
    }
    if dich.is_some() {
        if let Some(s) = stored_cua_dia {
            if s.status != "revoked" {
                return QuyetDinhToken::DungLaiCuaDia;
            }
        }
    }
    QuyetDinhToken::XinCapMoi
}

impl<B: AuthBackend> HttpView<B> {
    pub fn new(engine: AuthEngine<B>, spec: ClientSpec, out_dir: PathBuf) -> Self {
        HttpView {
            engine,
            spec,
            out_dir,
            devices: Box::new(EmptySource),
            selected: None,
            assets_dir: None,
            isos: Vec::new(),
            flow: WebFlow::moi(),
            grub_toolkit: None,
            session_save: false,
        }
    }

    /// Gắn thư mục bộ công cụ GRUB2 (`serve --grub-toolkit`).
    pub fn with_grub_toolkit(mut self, dir: impl Into<PathBuf>) -> Self {
        self.grub_toolkit = Some(dir.into());
        self
    }

    /// `OD-190`: đánh dấu phiên đã được nạp từ file lưu (auto-login) để GUI
    /// hiện toggle "lưu" ở trạng thái bật.
    pub fn with_session_save(mut self, on: bool) -> Self {
        self.session_save = on;
        self
    }

    /// Gắn thư mục asset cho view media (`serve --assets-dir`).
    pub fn with_assets_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.assets_dir = Some(dir.into());
        self
    }

    /// Gắn danh sách ISO iPXE cho job dựng cây media (`serve --iso`).
    pub fn with_media_isos(mut self, isos: Vec<PathBuf>) -> Self {
        self.isos = isos;
        self
    }

    /// Đổi nguồn thiết bị (builder) — dùng cho `serve --devices-json` và test.
    pub fn with_device_source(mut self, src: Box<dyn DeviceSource>) -> Self {
        self.devices = src;
        self
    }

    pub fn engine(&self) -> &AuthEngine<B> {
        &self.engine
    }

    /// Xử lý một request — thuần với socket để test không cần mạng.
    pub fn handle(&mut self, req: &HttpRequest) -> HttpResponse {
        if req.body_too_large {
            return err_json(413, "body_too_large", "Request body too large");
        }
        // Chống DNS-rebinding: Host phải là loopback.
        match req.header("host") {
            Some(h) if host_is_loopback(h) => {}
            Some(_) => return err_json(403, "bad_host", "Host header is not loopback"),
            None => return err_json(400, "no_host", "Missing Host header"),
        }
        let path = req.path.split('?').next().unwrap_or("/");

        // Mọi `/api/*` phải có header tuỳ biến (chống CSRF) và Origin hợp lệ.
        if path.starts_with("/api/") {
            if req.header(REQ_HEADER) != Some("1") {
                return err_json(403, "csrf", "Missing CSRF header");
            }
            if let Some(o) = req.header("origin") {
                if !origin_is_loopback(o) {
                    return err_json(403, "bad_origin", "Origin is not loopback");
                }
            }
        }

        let known = matches!(
            path,
            "/" | "/app.css" | "/favicon.ico" | "/logo.png"
                | "/app.js"
                | "/api/status"
                | "/api/i18n"
                | "/api/auth/device/begin"
                | "/api/auth/device/poll"
                | "/api/auth/login"
                | "/api/auth/parent"
                | "/api/auth/child"
                | "/api/auth/child-tokens"
                | "/api/auth/vnc-ticket"
                | "/api/auth/signout"
                | "/api/auth/config"
                | "/api/devices"
                | "/api/device/select"
                | "/api/device/confirm"
                | "/api/device/reset"
                | "/api/media/targets"
                | "/api/media/assets"
                | "/api/job/start"
                | "/api/job"
                | "/api/job/stream"
                | "/api/job/cancel"
                | "/api/session"
                | "/api/session/save"
        );
        match (req.method.as_str(), path) {
            ("GET", "/") => HttpResponse::html(200, index_html()),
            ("GET", "/app.css") => HttpResponse {
                status: 200,
                content_type: "text/css; charset=utf-8",
                body: APP_CSS.as_bytes().to_vec(),
            },
            ("GET", "/app.js") => HttpResponse {
                status: 200,
                content_type: "application/javascript; charset=utf-8",
                body: app_js().into_bytes(),
            },
            // `CH-1237`: favicon + logo nhung (PNG giai ma tu base64 hardcode).
            ("GET", "/favicon.ico" | "/logo.png") => HttpResponse {
                status: 200,
                content_type: "image/png",
                body: crate::logo::png_bytes().to_vec(),
            },
            ("GET", "/api/status") => HttpResponse::json(200, &self.snapshot()),
            ("GET", "/api/i18n") => self.locale(&req.path),
            // `OD-190`: trang thai phien luu (khong lo blob/token).
            ("GET", "/api/session") => HttpResponse::json(200, &self.session_status()),
            ("POST", "/api/session/save") => self.session_save(&req.body),
            ("POST", "/api/auth/device/begin") => self.begin_device(),
            ("POST", "/api/auth/device/poll") => self.poll_device(),
            ("POST", "/api/auth/login") => self.login(&req.body),
            ("POST", "/api/auth/parent") => self.auth_parent(&req.body),
            ("POST", "/api/auth/child") => self.child(&req.body),
            ("GET", "/api/auth/child-tokens") => self.child_tokens(),
            ("POST", "/api/auth/vnc-ticket") => self.vnc_connect(&req.body),
            ("POST", "/api/auth/signout") => self.signout(&req.body),
            ("POST", "/api/auth/config") => self.write_config(),
            ("GET", "/api/devices") => self.list_devices(),
            ("POST", "/api/device/select") => self.select_device(&req.body),
            ("POST", "/api/device/confirm") => self.confirm_device(&req.body),
            ("POST", "/api/device/reset") => self.reset_device(),
            ("GET", "/api/media/targets") => HttpResponse::json(200, &self.media_targets()),
            ("GET", "/api/media/assets") => self.media_assets(&req.path),
            ("POST", "/api/job/start") => self.start_job(&req.body),
            ("GET", "/api/job") => HttpResponse::json(200, &self.flow.json()),
            ("GET", "/api/job/stream") => self.job_stream(),
            ("POST", "/api/job/cancel") => {
                self.flow.huy();
                HttpResponse::json(200, &self.flow.json())
            }
            _ if known => err_json(405, "method_not_allowed", "Wrong method for this route"),
            _ => err_json(404, "not_found", "No such route"),
        }
    }

    /// Snapshot công khai — **không** có token.
    fn snapshot(&self) -> Value {
        let s = self.engine.state();
        let (state, user_code, uri) = match s {
            AuthState::Idle => ("idle", None, None),
            AuthState::AwaitingApproval(a) => (
                "awaiting_approval",
                Some(a.user_code.clone()),
                Some(a.verification_uri.clone()),
            ),
            AuthState::HaveParentToken(_) => ("have_parent_token", None, None),
            AuthState::HaveChildToken(_) => ("have_child_token", None, None),
            AuthState::Configured(_) => ("configured", None, None),
        };
        let mut v = json!({
            "state": state,
            "authenticated": s.is_authenticated(),
            "user_code": user_code,
            "verification_uri": uri,
        });
        if let AuthState::Configured(p) = s {
            v["config_path"] = json!(p.display().to_string());
        }
        // `OD-014`: quota do SaaS cấp, creator CHỈ hiển thị (không tự quyết).
        if let Some(q) = self.engine.quota() {
            v["quota"] = json!({
                "used": q.used,
                "limit": q.limit,
                "remaining": q.remaining,
            });
        }
        v
    }

    fn begin_device(&mut self) -> HttpResponse {
        match self.engine.begin_device_grant() {
            Ok(_) => HttpResponse::json(200, &self.snapshot()),
            Err(e) => err_json_saas(&e),
        }
    }

    /// `GET /api/i18n?lang=<code>` — trả JSON một ngôn ngữ; mã lạ ⇒ `404`.
    ///
    /// View cũng nhúng sẵn cả bundle vào HTML, route này để client tải riêng.
    fn locale(&self, path: &str) -> HttpResponse {
        let lang = query_param(path, "lang").unwrap_or(i18n::DEFAULT_LANG);
        match i18n::locale_json(lang) {
            Some(j) => HttpResponse::raw_json(200, j),
            None => err_json(404, "unknown_lang", "Unsupported language"),
        }
    }

    fn poll_device(&mut self) -> HttpResponse {
        match self.engine.poll_once() {
            Ok(_) => HttpResponse::json(200, &self.snapshot()),
            Err(e) => err_json_saas(&e),
        }
    }

    fn login(&mut self, body: &[u8]) -> HttpResponse {
        let (account, password, slug) = match parse_login(body) {
            Ok(x) => x,
            Err(m) => return err_json(400, "malformed", m),
        };
        // `OD-190`: client gửi kèm `save` để lưu phiên ngay sau khi đăng nhập.
        self.session_save = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("save").and_then(Value::as_bool))
            .unwrap_or(false);
        let pw = Secret::new(password);
        self.engine.set_tenant_slug(slug);
        match self.engine.login_with_password(&account, &pw) {
            Ok(_) => {
                // Lưu phiên nếu người dùng đã bật toggle (lỗi lưu không chặn
                // đăng nhập — trả về kèm `session` để UI biết).
                let mut v = self.snapshot();
                if self.session_save {
                    let k = crate::session::khoa_may();
                    let now = crate::session::now_unix();
                    let secret = self.engine.parent_token().map(|s| s.expose().to_string());
                    if let Some(sec) = secret {
                        let _ = crate::session::tao_phien(k.as_ref(), &sec, now)
                            .and_then(|p| crate::session::luu(&p));
                    }
                }
                v["session"] = self.session_status();
                HttpResponse::json(200, &v)
            }
            Err(e) => err_json_saas(&e),
        }
    }

    /// `OD-190`: dán `parent_token` trực tiếp (tab "Parent token" của GUI).
    /// Tương đương kết quả `login_with_password`; **không** log/echo token.
    fn auth_parent(&mut self, body: &[u8]) -> HttpResponse {
        let parsed: Option<String> = serde_json::from_slice::<Value>(body).ok().and_then(|v| {
            v.get("token")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
        let token = match parsed {
            Some(t) => t,
            None => return err_json(400, "malformed", "Missing token"),
        };
        // `CH-1236`: token chỉ có phần ID công khai (không có `.`) là lỗi
        // phổ biến nhất khi copy từ trang quản lý — báo rõ thay cho 400 chung.
        match token.split_once('.') {
            Some((id, secret)) if !id.is_empty() && !secret.is_empty() => {}
            _ => {
                return err_json(
                    400,
                    "bad_token_format",
                    "Incomplete parent token: paste the full token in <id>.<secret> form, not only the token ID.",
                )
            }
        }
        let save = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("save").and_then(Value::as_bool))
            .unwrap_or(false);
        self.session_save = save;
        let sec = Secret::new(token);
        match self.engine.use_parent_token(&sec) {
            Ok(()) => {
                let mut v = self.snapshot();
                if save {
                    let k = crate::session::khoa_may();
                    if let Some(raw) = self.engine.parent_token().map(|s| s.expose().to_string()) {
                        let _ =
                            crate::session::tao_phien(k.as_ref(), &raw, crate::session::now_unix())
                                .and_then(|p| crate::session::luu(&p));
                    }
                }
                v["session"] = self.session_status();
                HttpResponse::json(200, &v)
            }
            Err(e) => err_json_saas(&e),
        }
    }

    fn child(&mut self, body: &[u8]) -> HttpResponse {
        let label = parse_label(body).unwrap_or_else(|| self.engine.client_label().to_string());
        match self.engine.exchange_child_token(&label) {
            Ok(_) => {
                // `CH-1245`: lưu secret trên máy này (mã hoá theo máy) để
                // kỹ thuật viên chọn lại token cũ ở bước 4 — SaaS chỉ giữ
                // hash nên không lấy lại secret từ server được.
                self.store_current_child(&label, None);
                HttpResponse::json(200, &self.snapshot())
            }
            Err(e) => err_json_saas(&e),
        }
    }

    /// Lưu child token hiện tại vào kho mã hoá trên máy (`CH-1245`); khi
    /// job ghi đĩa thì gắn thêm `dich` (đĩa đích) để lần ghi sau vào đúng
    /// đĩa đó dùng lại token này thay vì xin SaaS cấp mới (U3/U4). Lỗi lưu
    /// không chặn luồng chính — token vẫn dùng được cho lần ghi này.
    fn store_current_child(&self, label: &str, dich: Option<&str>) {
        let (Some(tok), Some(id)) = (self.engine.child_token(), self.engine.child_token_id())
        else {
            return;
        };
        let k = crate::session::khoa_may();
        let _ = crate::childtokens::luu_token(
            k.as_ref(),
            crate::childtokens::StoredChild {
                id: id.to_string(),
                label: label.to_string(),
                token: tok.expose().to_string(),
                target: dich.map(str::to_string),
                status: "active".into(),
                ..Default::default()
            },
        );
    }

    /// `GET /api/auth/child-tokens` — danh sách child token của parent token
    /// hiện tại (`CH-1245`) + quota. GUI gọi **một lần ngay sau đăng nhập**
    /// và mỗi khi vào bước 4 để đổ dropdown chọn token.
    /// `CH-1248`: không còn cờ `has_local_secret` — hiển thị đầy đủ mọi
    /// token, không vô hiệu hoá token nào.
    /// `CH-1249`: SaaS trả kèm secret khôi phục được (bản lưu SecretVault,
    /// chỉ cho token cấp từ `CH-1249` trở đi) — handler **nạp thẳng vào kho
    /// mã hoá trên máy này** để chọn token tạo ở máy khác vẫn ghi đĩa được;
    /// secret **không** đi xuống browser (response chỉ có id/nhãn/trạng thái).
    fn child_tokens(&mut self) -> HttpResponse {
        let list = match self.engine.list_child_tokens() {
            Ok(l) => l,
            Err(e) => {
                // `CH-1385`: token bị xoay ở máy khác (single-session) —
                // engine đã tự đăng xuất bộ nhớ; xoá luôn phiên đã lưu để
                // lần mở sau không khôi phục token chết.
                if matches!(e, SaasError::Http { status: 401, .. }) {
                    let _ = crate::session::xoa();
                }
                return err_json_saas(&e);
            }
        };
        // `CH-1384`: hop nhat trang thai online tu binary cua tenant qua
        // connector discovery (SaaS). Binary khong toi duoc -> giu
        // `last_seen_at` SaaS cu, khong lam hong listing.
        let mut presence_map: std::collections::HashMap<String, crate::saas::ChildPresence> =
            Default::default();
        if let Some(conn) = &list.connector {
            if let Ok(rows) = self.engine.binary_presence(&conn.host, conn.port) {
                for row in rows {
                    presence_map.insert(row.child_token_id.clone(), row);
                }
            }
        }
        // Nap secret khoi phuc duoc vao kho may (loi luu khong chan listing;
        // token do se bao loi ro rang luc job/start neu secret khong co).
        let with_secret: Vec<crate::childtokens::StoredChild> = list
            .tokens
            .iter()
            .filter_map(|t| {
                t.token.as_ref().map(|secret| crate::childtokens::StoredChild {
                    id: t.id.clone(),
                    label: t.label.clone(),
                    token: secret.expose().to_string(),
                    // `target` khong ro tu listing — giu mapping dia cu
                    // (`luu_token`/`hop_nhat`); `bound_at`/`status` cap
                    // nhat tu SaaS: duong tu dong bo qua token da thu hoi,
                    // dropdown STEP 4 hien trang thai da-bind cho ky thuat
                    // vien khi chon tay ghi lai cho thiet bi cu (U3/U4).
                    bound_at: t.bound_at.clone(),
                    status: t.status.clone(),
                    ..Default::default()
                })
            })
            .collect();
        if !with_secret.is_empty() {
            let k = crate::session::khoa_may();
            for entry in with_secret {
                let _ = crate::childtokens::luu_token(k.as_ref(), entry);
            }
        }
        // `CH-1293`: bao cho GUI biet token nao dung lai duoc tren MAY NAY.
        // Token cu (cap truoc `CH-1249`) chi con hash phia SaaS, khong co
        // secret trong kho may ⇒ khong the ghi media. Truoc day dropdown van
        // liet ke va chi bao loi sau khi bam Create; gio danh dau tu dau de
        // khong bat nguoi dung cho loi mu.
        let khoa = crate::session::khoa_may();
        let stored = crate::childtokens::doc_all(khoa.as_ref()).unwrap_or_default();
        let current_id = self.engine.child_token_id().map(str::to_string);
        let arr: Vec<Value> = list
            .tokens
            .iter()
            .map(|t| {
                let reusable = t.status != "revoked"
                    && (t.token.is_some()
                        || current_id.as_deref() == Some(t.id.as_str())
                        || stored.iter().any(|e| e.id == t.id));
                let pres = presence_map.get(&t.id);
                json!({
                    "id": t.id,
                    "label": t.label,
                    "status": t.status,
                    "bound": t.bound,
                    "bound_at": t.bound_at,
                    "created_at": t.created_at,
                    "last_seen_at": pres
                        .map(|p| p.last_seen_at.clone())
                        .unwrap_or_else(|| t.last_seen_at.clone()),
                    "online": pres.map(|p| p.online).unwrap_or(false),
                    "remote_ready": pres.map(|p| p.remote_ready).unwrap_or(false),
                    "reusable": reusable,
                })
            })
            .collect();
        let mut v = json!({ "child_tokens": arr });
        if let Some(q) = list.quota {
            v["quota"] = json!({ "used": q.used, "limit": q.limit, "remaining": q.remaining });
        }
        HttpResponse::json(200, &v)
    }

    /// `POST /api/auth/vnc-ticket {"child_token_id": "..."}` (`CH-1390`,
    /// đổi ở `CH-1400`): nút Connect trên thẻ máy khách. Gọi **binary**
    /// của tenant phía server (`parent_token` + `child_token_id`); binary
    /// tự xin một ticket duy nhất bằng tenant token cho cả bridge lẫn
    /// viewer và cấp viewer-token hẹp một máy. Creator **không** tự xin
    /// ticket theo `install_id` máy này nữa (`CH-1382`) vì ticket hai phía
    /// lệch cặp ghép tại connector. `viewer_url` là đường tương đối trên
    /// origin binary; bridge ticket, parent token và MAC tuyệt đối không
    /// đi xuống browser. Chưa có consent ⇒ `status=consent_pending`
    /// (không có `viewer_url`) để UI hiển thị chờ. Lỗi đi đúng đường
    /// `err_json_saas` như các route auth khác.
    fn vnc_connect(&mut self, body: &[u8]) -> HttpResponse {
        let v: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return err_json(400, "bad_json", "Request body is not valid JSON"),
        };
        let child = match v.get("child_token_id").and_then(Value::as_str) {
            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => return err_json(400, "bad_request", "child_token_id is required"),
        };
        match self.engine.vnc_ticket(&child, "") {
            Ok(g) => {
                if g.status == "consent_pending" {
                    return HttpResponse::json(
                        200,
                        &json!({
                            "status": "consent_pending",
                            "child_token_id": child,
                        }),
                    );
                }
                HttpResponse::json(
                    200,
                    &json!({
                        "status": "allowed",
                        "viewer_url": g.viewer_url,
                        "expires_in": g.expires_in,
                        "child_token_id": g.child_token_id,
                    }),
                )
            }
            Err(e) => {
                // `CH-1385`: cùng xử lý single-session như child_tokens.
                if matches!(e, SaasError::Http { status: 401, .. }) {
                    let _ = crate::session::xoa();
                }
                err_json_saas(&e)
            }
        }
    }

    /// `POST /api/auth/signout {"forget_save":bool}` (`CH-1245`): đăng xuất
    /// **thật** — xoá mọi token trong engine (trước đây nút Đăng xuất chỉ
    /// gọi `/api/session/save{save:false}` rồi reload, engine vẫn giữ parent
    /// token nên trạng thái không đổi mà các bước đã chọn bị reset).
    /// `forget_save=true` ⇒ xoá thêm phiên 30 ngày đã lưu trên đĩa (GUI chỉ
    /// gửi true sau khi kỹ thuật viên đồng ý ở hộp hỏi); `false` ⇒ giữ
    /// nguyên file phiên.
    fn signout(&mut self, body: &[u8]) -> HttpResponse {
        let forget = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("forget_save").and_then(Value::as_bool))
            .unwrap_or(false);
        self.engine.sign_out();
        self.session_save = false;
        if forget {
            if let Err(e) = crate::session::xoa() {
                return err_json(500, "io", &e.to_string());
            }
        }
        let mut v = self.snapshot();
        v["session"] = self.session_status();
        HttpResponse::json(200, &v)
    }

    /// Đảm bảo job ghi đĩa có child token + `sezoy-client.json` (`CH-1245`; U3/U4 `CH-1264`):
    /// * `dich = Some(drive_id)` (job ghi đĩa): mặc định **dùng lại** token đã gắn với
    ///   đúng đĩa đó; chưa có/đã thu hồi ⇒ xin SaaS cấp mới và gắn token mới với đĩa.
    /// * `dich = None` (job dựng cây portable): giữ hành vi cũ — mặc định xin cấp mới
    ///   hoặc dùng token chọn tay; không gắn token với đĩa nào.
    /// * Chọn tay token ở STEP 4 (`child_choice=<id>`) ⇒ **luôn dùng lại**
    ///   token đó, kể cả đã `bound_at` — đường ghi lại cho thiết bị cũ khi
    ///   cài lại Windows xoá phân vùng boot hoặc USB hỏng/mất (creator
    ///   offline không kiểm được bo mạch đích; dropdown đã hiện nhãn
    ///   đã-bind).
    /// * `child_choice=<id>` ⇒ secret lấy từ kho mã hoá trên máy này (được nạp lúc
    ///   listing, `CH-1249`); không có (token cũ trước `CH-1249` chỉ còn hash phía
    ///   SaaS) ⇒ `409` `child_token_unavailable` thay vì ghi media không dùng được.
    /// Sau đó **tự ghi** `sezoy-client.json` vào out-dir — kỹ thuật viên
    /// không cần nút ghi config thủ công nữa.
    fn ensure_child_for_job(
        &mut self,
        v: &Value,
        dich: Option<&str>,
    ) -> Result<(), HttpResponse> {
        let choice = v
            .get("child_choice")
            .and_then(Value::as_str)
            .unwrap_or("new")
            .trim();
        let khoa = crate::session::khoa_may();
        let stored_cua_dia =
            dich.and_then(|d| crate::childtokens::tim_theo_dich(khoa.as_ref(), d));
        let stored_da_chon = if choice.is_empty() || choice == "new" {
            None
        } else {
            crate::childtokens::tim_entry(khoa.as_ref(), choice)
        };
        match quyet_dinh_token(
            choice,
            dich,
            stored_cua_dia.as_ref(),
            stored_da_chon.as_ref(),
        ) {
            QuyetDinhToken::XinCapMoi => {
                let label = self.engine.client_label().to_string();
                self.engine
                    .exchange_child_token(&label)
                    .map_err(|e| err_json_saas(&e))?;
                self.store_current_child(&label, dich);
                self.ghi_config_cho_job()
            }
            QuyetDinhToken::DungLaiCuaDia => {
                let s = stored_cua_dia.expect("quyet_dinh_token da kiem stored_cua_dia");
                self.engine
                    .set_child_token(Secret::new(s.token.clone()))
                    .map_err(|e| err_json_saas(&e))?;
                self.ghi_config_cho_job()
            }
            QuyetDinhToken::DungLaiDaChon => {
                let already = self.engine.child_token().is_some()
                    && self.engine.child_token_id() == Some(choice);
                let secret = if already {
                    self.engine.child_token().map(|s| s.expose().to_string())
                } else {
                    match crate::childtokens::tim(khoa.as_ref(), choice) {
                        Some(secret) => {
                            self.engine
                                .set_child_token(Secret::new(secret.clone()))
                                .map_err(|e| err_json_saas(&e))?;
                            Some(secret)
                        }
                        None => {
                            return Err(err_json(
                                409,
                                "child_token_unavailable",
                                "This child token cannot be reused on this machine because the server has no stored copy of its secret. Choose another child token or create a new one.",
                            ))
                        }
                    }
                };
                // Job ghi dia dung lai token chon tay: ghi nhan gan ket voi
                // dia dich de lan ghi sau vao dung dia nay dung lai duoc.
                if let (Some(d), Some(secret)) = (dich, secret) {
                    let _ = crate::childtokens::luu_token(
                        khoa.as_ref(),
                        crate::childtokens::StoredChild {
                            id: choice.to_string(),
                            label: stored_da_chon
                                .as_ref()
                                .map(|e| e.label.clone())
                                .unwrap_or_default(),
                            token: secret,
                            target: Some(d.to_string()),
                            bound_at: stored_da_chon
                                .as_ref()
                                .map(|e| e.bound_at.clone())
                                .unwrap_or_default(),
                            status: stored_da_chon
                                .as_ref()
                                .map(|e| e.status.clone())
                                .unwrap_or_default(),
                        },
                    );
                }
                self.ghi_config_cho_job()
            }
        }
    }

    /// Ghi `sezoy-client.json` từ token hiện tại của engine vào out-dir
    /// (phần cuối của [`Self::ensure_child_for_job`]).
    fn ghi_config_cho_job(&mut self) -> Result<(), HttpResponse> {
        let cfg = self
            .engine
            .client_config(&self.spec)
            .map_err(|e| err_json_saas(&e))?;
        match self.engine.write_config(&self.out_dir, &cfg) {
            Ok(_) => Ok(()),
            Err(WriteError::Invalid(ce)) => Err(err_json(400, ce.code(), "Invalid configuration")),
            Err(WriteError::Io(_)) => Err(err_json(500, "io", "Failed to write file")),
        }
    }

    /// `OD-190`: tải asset **có nguồn chính thức** còn thiếu vào `--assets-dir`
    /// trước khi dựng media; **báo rõ** asset phải đóng gói sẵn (`MustBundle`).
    ///
    /// Sự thật đo được (`src/assets.rs`): GRUB shim/core + iPXE binary là
    /// `MustBundle` — **không có URL**, phải đi kèm binary (private-key ship).
    /// Hàm này KHÔNG tải chúng; nó trả `Err` liệt kê để UI/log báo người vận
    /// hành thay vì im lặng cho job "done" với media thiếu file.
    fn fetch_missing_assets(&self, target: crate::bootplan::Target) -> Result<(), String> {
        let Some(dir) = self.assets_dir.clone() else {
            return Ok(()); // không có assets-dir ⇒ `lap` báo `assets_dir_not_set`
        };
        let plan = crate::bootplan::plan(&target).map_err(|e| e.to_string())?;
        let mut kinds = crate::assets::required_for(&plan, target.arch);
        // `CH-1253`: media GUI la da nang (grub.cfg co ca nhanh BIOS) nen can
        // `ipxe.lkrn` (BIOS) + bo cong cu GRUB (sinh core.img/boot.img) du
        // target nguoi dung chon la UEFI.
        for k in [
            crate::assets::AssetKind::IpxeLkrn,
            crate::assets::AssetKind::GrubWindowsZip,
        ] {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
        let curl = crate::fetch::default_curl();
        let dl = crate::fetch::curl_download(&curl);
        let mut bundled = Vec::new();
        let mut errs = Vec::new();
        for (kind, res) in crate::fetch::ensure_all(&kinds, &dir, &dl) {
            match res {
                Ok(crate::fetch::Outcome::MustBundle) => bundled.push(format!("{kind:?}")),
                Ok(_) => {}
                Err(e) => errs.push(format!("{kind:?}: {e}")),
            }
        }
        if !bundled.is_empty() {
            // KHÔNG phải lỗi mạng: asset phải có sẵn trong --assets-dir (ship
            // kèm binary). Caller log; `lap` sẽ báo thiếu nếu thật sự thiếu.
            eprintln!(
                "[serve] bundled assets with no download source: {}",
                bundled.join(", ")
            );
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs.join("; "))
        }
    }

    /// `OD-190`: trạng thái phiên lưu trên máy — **không** lộ blob/token.
    fn session_status(&self) -> Value {
        let mut v = json!({ "save_enabled": self.session_save });
        match crate::session::doc() {
            Ok(Some(p)) => {
                let now = crate::session::now_unix();
                v["saved"] = json!(true);
                v["exp"] = json!(p.exp);
                v["last_seen"] = json!(p.last_seen);
                v["con_han"] = json!(crate::session::con_han(&p, now));
                // `machine_ok` cần backend HĐH — bọc để không lỗi trên môi
                // trường thiếu (vd Linux thiếu machine-id).
                let k = crate::session::khoa_may();
                v["machine_ok"] = json!(k.fingerprint().map(|m| m == p.machine).unwrap_or(false));
            }
            Ok(None) => {
                v["saved"] = json!(false);
                v["con_han"] = json!(false);
            }
            Err(e) => {
                v["saved"] = json!(false);
                v["con_han"] = json!(false);
                v["error"] = json!(e.to_string());
            }
        }
        v
    }

    /// `OD-190`: bật/tắt lưu phiên. `{save:true}` ⇒ lưu `parent_token` đang có
    /// (đã mã hoá OS-native); `{save:false}` ⇒ **xoá** file phiên.
    ///
    /// Bật mà chưa có `parent_token` ⇒ `409` (chưa đăng nhập). Không tự đoán.
    fn session_save(&mut self, body: &[u8]) -> HttpResponse {
        let save = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("save").and_then(Value::as_bool))
            .unwrap_or(false);
        self.session_save = save;
        if !save {
            // Tắt ⇒ xoá ngay (fail-safe: không để credential nằm lại).
            if let Err(e) = crate::session::xoa() {
                return err_json(500, "io", &e.to_string());
            }
            return HttpResponse::json(200, &self.session_status());
        }
        let Some(secret) = self.engine.parent_token().map(|s| s.expose().to_string()) else {
            self.session_save = false;
            return err_json(409, "not_authenticated", "Not signed in. Sign in first, then saving can be enabled.");
        };
        let k = crate::session::khoa_may();
        let now = crate::session::now_unix();
        match crate::session::tao_phien(k.as_ref(), &secret, now)
            .and_then(|p| crate::session::luu(&p))
        {
            Ok(_) => HttpResponse::json(200, &self.session_status()),
            Err(e) => {
                self.session_save = false;
                err_json(500, "session_save", &e.to_string())
            }
        }
    }

    fn write_config(&mut self) -> HttpResponse {
        let cfg = match self.engine.client_config(&self.spec) {
            Ok(c) => c,
            Err(e) => return err_json_saas(&e),
        };
        match self.engine.write_config(&self.out_dir, &cfg) {
            Ok(path) => {
                let ready = saas::ready_marker_path(&path, &cfg.ready_dir);
                let mut v = self.snapshot();
                v["config_path"] = json!(path.display().to_string());
                v["ready_marker"] = json!(ready.display().to_string());
                HttpResponse::json(200, &v)
            }
            Err(e) => match e {
                WriteError::Invalid(ce) => err_json(400, ce.code(), "Invalid configuration"),
                WriteError::Io(_) => err_json(500, "io", "Failed to write file"),
            },
        }
    }

    // ─────────────────── Chọn thiết bị (OD-014/OD-133) ───────────────────

    /// `GET /api/devices` — danh sách thiết bị + kết luận đánh giá cho mỗi cái.
    ///
    /// `assess` là hàm thuần nên chạy lại mỗi lần đọc là an toàn và luôn khớp
    /// trạng thái mới. Không trả dữ liệu nhạy cảm.
    fn list_devices(&self) -> HttpResponse {
        match self.devices.list() {
            Ok(devs) => {
                let arr: Vec<Value> = devs.iter().map(device_view).collect();
                HttpResponse::json(200, &json!({ "devices": arr, "selected": self.selected }))
            }
            Err(e) => err_json(500, "devices", &e),
        }
    }

    /// `GET /api/media/targets` — mọi tổ hợp arch/firmware/SB mà `bootplan`
    /// chấp nhận, để GUI đổ vào combobox thay vì bắt người dùng gõ tay.
    fn media_targets(&self) -> Value {
        let mut arr = Vec::new();
        for id in assetsdir::TARGETS {
            let Ok(t) = assetsdir::parse_target(id) else {
                continue; // `TARGETS` co test ghim; bo qua thay vi panic giua server
            };
            arr.push(json!({
                "id": id,
                "arch": format!("{:?}", t.arch),
                "firmware": format!("{:?}", t.firmware),
                "secure_boot": format!("{:?}", t.secure_boot),
            }));
        }
        json!({
            "targets": arr,
            "assets_dir": self.assets_dir.as_ref().map(|d| d.display().to_string()),
        })
    }

    /// `GET /api/media/assets?target=<id>` — **đọc và kiểm hash thật** từng asset
    /// bắt buộc của phương án (`CH-1067`).
    ///
    /// Chỉ đọc: không tạo/ghi file media. `ready=false` khi bất kỳ asset nào
    /// không `Good` (kể cả `not_pinned` — CLI mới là nơi được phép opt-in).
    fn media_assets(&self, path: &str) -> HttpResponse {
        let Some(dir) = &self.assets_dir else {
            return err_json(400, "assets_dir_not_set", "Media files are missing on this machine. Reinstall or update the application.");
        };
        let Some(id) = query_param(path, "target") else {
            return err_json(400, "missing_target", "Missing ?target=");
        };
        // GUI gan co nay co y: no tuong duong `--allow-unpinned` cua CLI
        // (`main.rs:902`). Chi ap cho asset o trang thai `NotPinned` — loai
        // GRUB2 shim/core do distro ky ma bang ghim chua co hash (`assets.rs`).
        // `Missing`/`Corrupt` KHONG bao gio duoc bo qua.
        let allow_unpinned = query_param(path, "allow_unpinned") == Some("1");
        let target = match assetsdir::parse_target(id) {
            Ok(t) => t,
            Err(e) => return err_json(400, "bad_target", &e),
        };
        let plan = match bootplan::plan(&target) {
            Ok(p) => p,
            Err(e) => return err_json(400, "bad_target", &e.to_string()),
        };
        // `CH-1239`: nut Check Asset o GUI gui `fetch=1` — tu tai asset GHIM
        // co nguon tai con thieu (shim/grub distro) roi moi bao trang thai,
        // thay vi chi bao "missing" trong khi job-start lai tu tai duoc.
        // Khong co `fetch=1` ⇒ giu nguyen tinh chat chi-doc truoc day.
        if query_param(path, "fetch") == Some("1") {
            if let Err(e) = self.fetch_missing_assets(target) {
                eprintln!("[serve] fetch asset: {e}");
            }
        }
        let st = AssetDir::new(dir).status(&plan, target.arch);
        let assets: Vec<Value> = st
            .iter()
            .map(|s| {
                json!({
                    "kind": format!("{:?}", s.kind),
                    "file": s.file_name,
                    "state": presence_state(&s.presence),
                })
            })
            .collect();
        let unpinned_ok = |s: &crate::assetsdir::AssetStatus| {
            allow_unpinned
                && s.presence == crate::assets::Presence::NotPinned
                && s.file_present(dir)
        };
        let missing = st.iter().filter(|s| !s.usable() && !unpinned_ok(s)).count();
        // Bao ro co bao nhieu file duoc dung du chua kiem duoc hash — khong im lang.
        let unpinned_used = st.iter().filter(|s| !s.usable() && unpinned_ok(s)).count();
        HttpResponse::json(
            200,
            &json!({
                "target": id,
                "assets_dir": dir.display().to_string(),
                "ready": missing == 0,
                "missing": missing,
                "unpinned_used": unpinned_used,
                "allow_unpinned": allow_unpinned,
                "assets": assets,
                "plan": {
                    "grub": format!("{:?}", plan.grub),
                    "ipxe": format!("{:?}", plan.ipxe),
                },
            }),
        )
    }

    /// `POST /api/device/select {"id": "..."}` — chọn thiết bị đích.
    ///
    /// Từ chối (`409`) thiết bị mà `assess` kết luận `Impossible` — không cho
    /// người dùng "chọn" thứ không ghi được.
    fn select_device(&mut self, body: &[u8]) -> HttpResponse {
        let Some(id) = parse_id(body) else {
            return err_json(400, "malformed", "Missing device id");
        };
        let devs = match self.devices.list() {
            Ok(d) => d,
            Err(e) => return err_json(500, "devices", &e),
        };
        let Some(dev) = devs.iter().find(|d| d.id == id) else {
            return err_json(404, "unknown_device", "No device with this id");
        };
        let a = assess::assess(dev);
        if matches!(&a.verdict, Verdict::Impossible(_)) {
            return err_json(409, "not_selectable", &a.headline);
        }
        // `CH-1239`: dia he thong co volume ghi ke duoc CHON o day (assess
        // NonDestructive/Sidecar); cong chan ghi ke nam o job-start — thieu
        // xac nhan tuong minh (`allow_system_disk_sidecar`) thi van tu choi.
        self.selected = Some(id);
        HttpResponse::json(200, &json!({ "selected": device_view(dev) }))
    }

    /// `POST /api/device/confirm {"confirmations": N}` — cổng xác nhận **trước**
    /// khi format. Chỉ **kiểm và trả cảnh báo**, **không ghi** gì ra đĩa.
    ///
    /// Ngưỡng: `Destructive` cần ≥ 2 lần xác nhận (khớp `device.rs`); an toàn
    /// (`NonDestructive`) không cần. Thiết bị `Impossible` ⇒ từ chối.
    fn confirm_device(&mut self, body: &[u8]) -> HttpResponse {
        let Some(id) = self.selected.clone() else {
            return err_json(409, "wrong_state", "No device selected yet");
        };
        let devs = match self.devices.list() {
            Ok(d) => d,
            Err(e) => return err_json(500, "devices", &e),
        };
        let Some(dev) = devs.iter().find(|d| d.id == id) else {
            return err_json(409, "device_gone", "The selected device is no longer available");
        };
        let a = assess::assess(dev);
        let required: u8 = match &a.verdict {
            Verdict::NonDestructive => 0,
            Verdict::Destructive => 2,
            Verdict::Impossible(_) => return err_json(409, "not_selectable", &a.headline),
        };
        let have = parse_confirmations(body);
        if have < required {
            return HttpResponse::json(
                409,
                &json!({
                    "error": "insufficient_confirmations",
                    "need": required,
                    "have": have,
                    "headline": a.headline,
                    "detail": a.detail,
                }),
            );
        }
        HttpResponse::json(
            200,
            &json!({
                "confirmed": true,
                "verdict": a.verdict.kind(),
                "headline": a.headline,
                "warnings": a.detail,
            }),
        )
    }

    /// `POST /api/device/reset` — `CH-1426`: bỏ thiết bị đã chọn và xoá snapshot
    /// job đã kết thúc để wizard quay về bước 1 sau khi tạo media xong (cả khi
    /// người dùng F5). Job còn đang chạy ⇒ `409` `job_running`, không reset.
    fn reset_device(&mut self) -> HttpResponse {
        if self.flow.dang_chay() {
            return err_json(409, "job_running", "Cannot reset while a job is running");
        }
        self.selected = None;
        self.flow.xoa_ket_qua();
        HttpResponse::json(
            200,
            &json!({ "cleared": true, "log": self.flow.log_phien() }),
        )
    }

    /// `GET /api/job/stream` — kênh tiến độ SSE **một phát** (owner chốt:
    /// one-shot, giữ CSRF).
    ///
    /// HTTP loop đơn luồng (design §3: route "không chặn loop") và native
    /// `EventSource` **không gửi được** header chống CSRF [`REQ_HEADER`]. Vì
    /// vậy mỗi kết nối phát **đúng một** sự kiện `data:` chứa snapshot hiện tại
    /// ([`WebFlow::json`]) rồi đóng; JS tự `fetch` lại sau `retry` ms. Giữ
    /// nguyên bất biến CSRF/Host/Origin của mọi `/api/*`. Muốn stream giữ mở
    /// tới khi xong/huỷ thì phải đổi kiến trúc loop (chưa làm).
    fn job_stream(&self) -> HttpResponse {
        let data = serde_json::to_string(&self.flow.json()).unwrap_or_else(|_| "{}".to_string());
        // `retry: 500` khớp nhịp polling 500 ms cũ (`WORKFLOW_DESIGN.md:237`).
        HttpResponse::sse(200, format!("retry: 500\n\ndata: {data}\n\n"))
    }

    /// Snapshot của thiết bị người dùng đã chọn (nếu vẫn còn). Lỗi đọc nguồn
    /// ⇒ `None`: thiếu thông tin thì coi như **không** có đĩa, để các cổng sau
    /// tự báo lỗi thay vì đoán.
    fn selected_snapshot(&self) -> Option<DeviceSnapshot> {
        let id = self.selected.clone()?;
        let devs = self.devices.list().ok()?;
        devs.into_iter().find(|d| d.id == id)
    }

    /// `CH-1251` — đích ghi do **máy chủ** kiểm, không tin tham số của client.
    ///
    /// Đã chọn một đĩa ghi được (`removable` hoặc đĩa hệ thống) thì job
    /// `cay-file` bị **từ chối**: `cay-file` chỉ dựng cây thư mục trong
    /// `--out-dir` và **không chạm** thiết bị. Đó đúng là lỗi owner báo — bấm
    /// "Create boot media" trên USB nhưng cây rơi vào `.run-out`, USB không đổi.
    /// Từ chối rõ ràng (`wrong_destination`) thay vì lặng lẽ ghi sai đích.
    fn refuse_tree_for_selected_drive(&self) -> Option<HttpResponse> {
        let dev = self.selected_snapshot()?;
        if !(dev.removable || dev.system_disk) {
            return None;
        }
        Some(err_json(
            409,
            "wrong_destination",
            "A drive is selected, so this job must write to that drive (mode \"ghi-dia\"). \
             \"cay-file\" only builds a directory tree and never touches the device.",
        ))
    }

    /// `POST /api/job/start {"mode":"cay-file","target":"x86_64-...","confirmations":N}`
    /// — bắt đầu một job nền (`OD-014`).
    ///
    /// * `cay-file` (mặc định): dựng **cây file** media (`OD-133`) vào
    ///   `<out-dir>/media-<n>`; phải có `--assets-dir` + `--iso`. **Từ chối**
    ///   khi đã chọn đĩa ghi được (`CH-1251`, xem
    ///   [`Self::refuse_tree_for_selected_drive`]).
    /// * `ghi-dia`: kiểm cổng an toàn (`plan_write` + `final_gate` + xác nhận)
    ///   rồi spawn `create_media` — thiếu điều kiện ⇒ `409`, không spawn.
    fn start_job(&mut self, body: &[u8]) -> HttpResponse {
        let v: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return err_json(400, "malformed", "Body is not JSON"),
        };
        if self.flow.dang_chay() {
            return err_json(409, "job_running", "A job is already running");
        }
        let mode = v.get("mode").and_then(Value::as_str).unwrap_or("cay-file");
        match mode {
            "cay-file" => match self.refuse_tree_for_selected_drive() {
                Some(r) => r,
                None => self.start_cay(&v),
            },
            "ghi-dia" => self.start_ghi_dia(&v),
            other => err_json(400, "bad_mode", &format!("Unknown mode: {other}")),
        }
    }

    /// Job dựng cây file: đóng gói việc lắp media vào **closure chạy trên luồng
    /// nền** để không chặn vòng lặp HTTP.
    fn start_cay(&mut self, v: &Value) -> HttpResponse {
        let Some(dir) = self.assets_dir.clone() else {
            return err_json(
                400,
                "assets_dir_not_set",
                "Media files are missing on this machine. Reinstall or update the application.",
            );
        };
        let Some(id_t) = v
            .get("target")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return err_json(400, "missing_target", "Missing media target");
        };
        let target = match assetsdir::parse_target(id_t) {
            Ok(t) => t,
            Err(e) => return err_json(400, "bad_target", &e),
        };
        // `CH-1245`: media phải mang child token — tự tạo (hoặc dùng lại theo
        // dropdown bước 4) + tự ghi `sezoy-client.json` trước khi lắp cây.
        if let Err(r) = self.ensure_child_for_job(v, None) {
            return r;
        }
        // `OD-190`: asset iPXE (ipxe.lkrn/shim/grub) da GHIM HASH trong
        // `assets.rs`; `serve` tu tai vao `--assets-dir` khi thieu. Nguoi dung
        // khong phai chuan bi gi. Loi tai => `lap` bao thieu asset ro rang.
        if let Err(e) = self.fetch_missing_assets(target) {
            eprintln!("[serve] fetch asset: {e}");
        }
        // `OD-189`: GUI phải tạo media **y hệt** CLI `build-media`.
        // Trước đây `start_cay` gọi `MediaSpec::new(...)` + `media::layout(...)`
        // — đường CŨ: (a) `auth: None` ⇒ **không** nhúng `autoexec.ipxe` dù
        // `serve` đã `resume_config` (engine có `child_token`) ⇒ iPXE
        // `No more network devices`; (b) `media::layout` là đường cũ (chỉ ghi
        // `/EFI/BOOT/grub.cfg` cho nhánh KHÔNG shim, `search` sai) ⇒ media SB
        // thiếu điểm vào GRUB ⇒ `grub>`.
        // Sửa: dùng `mediabuild::lap` (một đường duy nhất cho GUI + CLI) và
        // lấy auth từ `engine` đang giữ `sezoy-client.json` (resume ở `serve`).
        let auth = self.engine.saas_auth_with_base(crate::DEFAULT_AUTH_BASE);
        let isos_owned = self.isos.clone();
        let nguon = move || -> Result<Vec<MediaFile>, String> {
            let mut list: Vec<(String, Vec<u8>)> = Vec::new();
            for p in &isos_owned {
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| format!("Invalid iso: {}", p.display()))?;
                let data = std::fs::read(p).map_err(|e| format!("Cannot read iso {}: {e}", p.display()))?;
                if data.is_empty() {
                    return Err(format!("Empty iso: {}", p.display()));
                }
                list.push((format!("/{name}"), data));
            }
            let adir = AssetDir::new(&dir);
            // Cây module GRUB2 (nếu assets có `x86_64-efi/`, `i386-pc/`).
            let extra = grub_modules_from_assets(&adir);
            let yc = crate::mediabuild::YeuCauNoiDung {
                target,
                assets: &adir,
                isos: list,
                extra,
                auth,
                lkrn_path: "/boot/ipxe.lkrn".to_string(),
                esp_img_path: None,
                sidecar_linux: false,
            };
            let layout = crate::mediabuild::lap_as_layout(&yc).map_err(|e| e.to_string())?;
            Ok(layout.files)
        };
        match self.flow.bat_dau_cay(nguon, self.out_dir.clone()) {
            Ok(_) => HttpResponse::json(200, &self.flow.json()),
            Err(e) => err_json(409, "job_running", &e),
        }
    }

    /// Job ghi đĩa thật — **chỉ** sau khi cổng an toàn đã đạt (`OD-014` §5.4).
    ///
    /// Thứ tự bắt buộc: chọn thiết bị → `assess` → xác nhận ≥ 2 →
    /// `device::format_precondition` → `device::plan_write` →
    /// `writer::build_script`/`writer::final_gate` → mới
    /// [`WebFlow::bat_dau_ghi_dia`] (`create_media`). Thiếu bước nào ⇒ `409`,
    /// **không** spawn.
    fn start_ghi_dia(&mut self, v: &Value) -> HttpResponse {
        let Some(id) = self.selected.clone() else {
            return err_json(409, "wrong_state", "No device selected yet");
        };
        let devs = match self.devices.list() {
            Ok(d) => d,
            Err(e) => return err_json(500, "devices", &e),
        };
        let Some(dev) = devs.iter().find(|d| d.id == id) else {
            return err_json(409, "device_gone", "The selected device is no longer available");
        };
        let a = assess::assess(dev);
        let required: u8 = match &a.verdict {
            Verdict::NonDestructive => 0,
            Verdict::Destructive => 2,
            Verdict::Impossible(_) => return err_json(409, "not_selectable", &a.headline),
        };
        let have = v
            .get("confirmations")
            .and_then(Value::as_u64)
            .map(|n| n.min(u8::MAX as u64) as u8)
            .unwrap_or(0);
        if have < required {
            return err_json(409, "insufficient_confirmations", "Confirmations incomplete");
        }
        // `OD-174`: so giay menu boot. Mac dinh 3; chan tren de khong bat
        // nguoi dung cho vo han (toi da 300 s).
        let boot_timeout: u32 = v
            .get("boot_timeout")
            .and_then(Value::as_u64)
            .map(|n| n.min(300) as u32)
            .filter(|n| *n > 0)
            .unwrap_or(3);
        // `CH-1239` (owner chot thay OD-172 o GUI): ghi ke len dia he thong
        // dang chay chi khi nguoi dung XAC NHAN TUONG MINH qua GUI
        // (`allow_system_disk_sidecar:true` kem hai hop xac nhan). Thieu co
        // ⇒ van tu choi cung nhu truoc; WholeDevice tren dia he thong van bi
        // `plan_write` tu choi tuyet doi (`device.rs`).
        let allow_system_sidecar = dev.system_disk
            && v.get("allow_system_disk_sidecar")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        if dev.system_disk && !allow_system_sidecar {
            let r = device::Refusal::SystemDiskSidecarNotAllowed;
            return err_json(409, r.kind(), &r.to_string());
        }
        // `OD-171`: dia he thong di duong `Sidecar` — cong chan format KHONG
        // ap o day nua (no nam trong `plan_write(WholeDevice)`). Chi con
        // chot: phai co volume de ghi ke.
        let sidecar = dev.system_disk;
        if sidecar && assess::best_sidecar_volume(dev).is_none() {
            let r = device::format_precondition(dev.system_disk, dev.removable)
                .unwrap_or(device::Refusal::NoMountedVolume);
            return err_json(409, r.kind(), &r.to_string());
        }

        // --- Lắp nội dung ESP (cần target + assets + iso) -----------------
        let Some(id_t) = v
            .get("target")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return err_json(400, "missing_target", "Missing media target");
        };
        let target = match assetsdir::parse_target(id_t) {
            Ok(t) => t,
            Err(e) => return err_json(400, "bad_target", &e),
        };
        let Some(dir) = self.assets_dir.clone() else {
            return err_json(
                400,
                "assets_dir_not_set",
                "Media files are missing on this machine. Reinstall or update the application.",
            );
        };
        // `OD-190`: asset iPXE (ipxe.lkrn/shim/grub) da GHIM HASH trong
        // `assets.rs`; `serve` tu tai vao `--assets-dir` khi thieu. Nguoi dung
        // khong phai chuan bi gi. Loi tai => `lap` bao thieu asset ro rang.
        if let Err(e) = self.fetch_missing_assets(target) {
            eprintln!("[serve] fetch asset: {e}");
        }
        let mut list: Vec<(String, Vec<u8>)> = Vec::new();
        for p in &self.isos {
            let name = match p.file_name().and_then(|n| n.to_str()) {
                Some(n) => n,
                None => {
                    return err_json(
                        400,
                        "bad_iso",
                        &format!("Invalid iso: {}", p.display()),
                    )
                }
            };
            let data = match std::fs::read(p) {
                Ok(d) => d,
                Err(e) => {
                    return err_json(400, "iso_read", &format!("Cannot read iso {}: {e}", p.display()))
                }
            };
            if data.is_empty() {
                return err_json(400, "empty_iso", &format!("Empty iso: {}", p.display()));
            }
            list.push((format!("/{name}"), data));
        }
        // `CH-1245`/`CH-1264`: dùng lại token của đúng đĩa đích (hoặc xin
        // SaaS cấp mới gắn với đĩa) + ghi `sezoy-client.json` TRƯỚC khi chụp
        // `auth` cho media — sau mọi cổng an toàn ở trên, trước `lap` để
        // autoexec.ipxe mang đúng token sẽ ghi đĩa.
        if let Err(r) = self.ensure_child_for_job(v, Some(&dev.id)) {
            return r;
        }
        // Nội dung ESP do `mediabuild` lắp: grub.cfg HAI NHÁNH lúc chạy
        // ($grub_platform × $shim_lock), autoexec.ipxe ở gốc ESP, shim+grub+module.
        // `media::layout` chỉ dựng MỘT nhánh nên không đủ cho media đa năng.
        let adir = AssetDir::new(&dir);
        // `OD-189`: auth phải dùng base **tầng bootloader** (`child.tekdt.org`),
        // KHÔNG phải base cha — `saas_auth()` trả base cha nên iPXE phase-1 sẽ
        // gọi sai host. Dùng `saas_auth_with_base` như CLI `build-media`.
        let auth = self.engine.saas_auth_with_base(crate::DEFAULT_AUTH_BASE);
        // Cây module GRUB2: đọc từ assets dir (một nguồn với `start_cay`), không
        // phụ thuộc `--grub-toolkit` (GUI `serve` không có cờ đó).
        let extra = grub_modules_from_assets(&adir);
        // `CH-1308`: sidecar trên host Linux dùng thư mục EFI riêng (xem
        // `mediabuild::lap`). Intent ở dưới suy cùng điều kiện `system_disk`.
        let sidecar_linux = dev.system_disk && cfg!(target_os = "linux");
        let yc = crate::mediabuild::YeuCauNoiDung {
            // `OD-189`: dùng ĐÚNG target người dùng chọn, không khoá cứng đa năng.
            target,
            assets: &adir,
            isos: list,
            extra,
            auth,
            // `ipxe.lkrn` phải có trên ESP cho nhánh BIOS. `serve` nhận nó qua
            // `--iso`/asset dir; nếu thiếu, nhánh BIOS sẽ báo lỗi lúc chạy.
            lkrn_path: "/boot/ipxe.lkrn".to_string(),
            esp_img_path: None,
            sidecar_linux,
        };
        let noi_dung = match crate::mediabuild::lap(&yc) {
            Ok(n) => n,
            Err(e) => return err_json(400, "media", &e),
        };
        let mut file_boot: Vec<(String, Vec<u8>)> = noi_dung.files;

        // --- Cổng an toàn: plan_write + build_script + final_gate ---------
        let datafs = match v.get("datafs").and_then(Value::as_str) {
            Some(s) => match DataFs::tu_string(s) {
                Ok(d) => d,
                Err(e) => return err_json(400, "bad_datafs", &e),
            },
            None => DataFs::Fat32,
        };
        // `CH-1310`: ghi ké lên đĩa hệ thống tự nhận diện cấu trúc — trường
        // `table` gửi lên bị bỏ qua hoàn toàn (kể cả giá trị sai) để không
        // kích hoạt cổng chống ghi sai cấu trúc. USB/box (WholeDevice) vẫn
        // cho chọn GPT/MBR như cũ; các cổng an toàn bên dưới giữ nguyên.
        let table = if dev.system_disk {
            match dev.table {
                assess::TableKind::Mbr => TableKind::Mbr,
                assess::TableKind::Gpt { .. } => TableKind::Gpt,
                assess::TableKind::None => {
                    return err_json(
                        409,
                        "not_selectable",
                        "system disk has no detectable partition table",
                    );
                }
            }
        } else {
            match v
                .get("table")
                .and_then(Value::as_str)
                .unwrap_or("mbr")
                .to_ascii_lowercase()
                .as_str()
            {
                "gpt" => TableKind::Gpt,
                "mbr" => TableKind::Mbr,
                other => return err_json(400, "bad_table", &format!("Unknown table: {other}")),
            }
        };
        let label = v
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("SEZOY_DATA")
            .to_string();
        // `CH-1303`: chế độ ghi suy ra từ KẾT LUẬN assess (đĩa hệ thống ⇒
        // `Sidecar`), và phải biết TRƯỚC khi sinh core.img — sidecar dùng
        // `sinh_legacy_sidecar` (tự dò phân vùng), không dùng prefix cứng
        // `(hd0,2)` của media mới.
        let intent = if dev.system_disk {
            device::Intent::Sidecar
        } else {
            device::Intent::WholeDevice
        };
        // `CH-1253`: GUI truoc day khong co `--grub-toolkit` ⇒ MBR thieu 440
        // byte boot code + core.img ⇒ BIOS khong boot duoc. Tu tim bo cong cu:
        // duong `--grub-toolkit` (neu run.bat truyen) HOAC tu giai nen
        // `grub-2.16-for-windows.zip` trong assets.
        let toolkit = match self.grub_toolkit.clone() {
            Some(p) if crate::assetsdir::toolkit_ready(&p) => Some(p),
            _ => match crate::assetsdir::ensure_grub_toolkit(&dir) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("[serve] grub-toolkit: {e}");
                    None
                }
            },
        };
        if toolkit.is_some() {
            self.grub_toolkit = toolkit.clone();
        }
        // `CH-1303`: Sidecar ⇒ `sinh_legacy_sidecar` (core tự `search` ra
        // `grub.cfg`, không phụ thuộc số thứ tự phân vùng). Media mới ⇒
        // `sinh_legacy` với prefix theo bảng phân vùng đã đo PASS.
        let (mut legacy_core, legacy_boot) = match toolkit.as_deref() {
            Some(tk) if intent == device::Intent::Sidecar => {
                match crate::mediabuild::sinh_legacy_sidecar(tk) {
                    Some((c, b)) => (Some(c), Some(b)),
                    None => (None, None),
                }
            }
            Some(tk) => match crate::mediabuild::sinh_legacy(tk, table) {
                Some((c, b)) => (Some(c), Some(b)),
                None => (None, None),
            },
            None => (None, None),
        };
        // Sidecar Legacy: `core.img` phải là **file thật** trên volume (khác
        // media mới — nơi nó nằm trong MBR gap / BIOS Boot). Đẩy vào cây file
        // TRƯỚC khi tính `payload_bytes` để cổng dung lượng thấy đúng.
        if intent == device::Intent::Sidecar
            && target.firmware == crate::bootplan::Firmware::Bios
        {
            if let Some(c) = legacy_core.take() {
                file_boot.push((
                    format!("/{}", crate::executor::LEGACY_CORE_IMG_NAME),
                    c,
                ));
            }
        }
        let payload_bytes: u64 = file_boot.iter().map(|(_, d)| d.len() as u64).sum();
        // `OD-171`: volume da gan la duong du lieu cua `Sidecar`. Truoc day cho
        // nay bi ep `Vec::new()` nen ghi ke khong bao gio chay duoc.
        let now = device::Device {
            id: dev.id.clone(),
            path: dev.path.clone(),
            size_bytes: dev.size,
            removable: dev.removable,
            system_disk: dev.system_disk,
            volumes: dev
                .mounted
                .iter()
                .map(|v| {
                    let part = dev.partitions.iter().find(|p| p.offset == v.offset);
                    device::Volume {
                        mount: v.mount.clone(),
                        size_bytes: part.map(|p| p.size).unwrap_or(0),
                        free_bytes: v.free_bytes,
                        offset: v.offset,
                        kind: part.map(|p| p.kind).unwrap_or_default(),
                        active: part.map(|p| p.active).unwrap_or(false),
                        index: part.map(|p| p.index).unwrap_or(u32::MAX),
                    }
                })
                .collect(),
            sector_size: dev.sector_size,
        };
        // Che do ghi suy ra tu KET LUAN assess, khong tu y tham so nguoi dung:
        // `Sidecar` la cach DUY NHAT assess cho phep tren dia he thong.
        // `Reformat` (dia thuong) => `WholeDevice`, y nhu truoc.
        let plan = match device::plan_write(&device::Request {
            device: now.clone(),
            intent,
            // Creator chay Admin/sudo (D4) — nhu `executor.rs`/`examples/`.
            is_admin: true,
            confirmations: have,
            payload_bytes,
            // `CH-1239`: chi true khi nguoi dung da xac nhan tuong minh o GUI
            // (bien `allow_system_sidecar` o tren); mac dinh van false.
            allow_system_disk_sidecar: allow_system_sidecar,
            // OD-174: so giay menu boot (mac dinh 3; GUI gui len).
            boot_timeout_seconds: boot_timeout,
            // OD-176: kien truc dich quyet dinh entry tro BOOTX64/IA32/AA64.
            arch: Some(target.arch),
            firmware: Some(target.firmware),
        }) {
            Ok(p) => p,
            Err(r) => return err_json(409, r.kind(), &r.to_string()),
        };
        let sizes: Vec<(String, u64)> = file_boot
            .iter()
            .map(|(n, d)| (n.clone(), d.len() as u64))
            .collect();
        let script = match crate::writer::build_script(&plan, &now, &sizes) {
            Ok(s) => s,
            Err(e) => return err_json(409, "write_gate", &e.to_string()),
        };
        if let Err(e) = crate::writer::final_gate(&script, &now) {
            return err_json(409, "final_gate", &e.to_string());
        }
        // `CH-1303`: Legacy sidecar mà thiếu `boot.img` (không có grub toolkit)
        // thì `executor` sẽ từ chối entry **sau** khi đã chép file. Từ chối ở
        // đây — trước khi ghi byte nào.
        if intent == device::Intent::Sidecar
            && target.firmware == crate::bootplan::Firmware::Bios
            && legacy_boot.is_none()
        {
            return err_json(
                409,
                "legacy_toolkit",
                "Legacy BIOS sidecar needs the GRUB toolkit (boot.img + core.img); \
                 nothing was written",
            );
        }

        let yc = YeuCauOwned {
            device: dev.path.clone(),
            // `CH-1303`: job kiểm lại thiết bị trước khi mở handle.
            expected_id: Some(dev.id.clone()),
            total_byte: dev.size,
            table,
            determine_form_data: datafs,
            label_data: label,
            file_boot,
            need_ky_tu: cfg!(windows) && datafs != DataFs::Raw,
            // Handle còn mở trong `create_media` ⇒ **không** gán ký tự ở bước cuối
            // (`OD-151`): Windows chưa cập nhật bảng phân vùng khi handle mở.
            device_bi_de_assign_ky_tu: None,
            // Nhánh Legacy (MBR): sinh core.img + boot.img từ bộ GRUB2 nếu có
            // `--grub-toolkit`. Thiếu ⇒ chỉ UEFI (không phá gì).
            core_img: legacy_core,
            boot_img_440: legacy_boot,
            intent,
            boot_timeout_seconds: boot_timeout,
            arch: Some(target.arch),
            firmware: Some(target.firmware),
            sector_size: dev.sector_size,
            // Volume dich cua `Sidecar` do `assess` chon theo firmware dich
            // (`CH-1301`: cung selector voi `plan_write`/`writer`).
            mount: if intent == device::Intent::Sidecar {
                assess::best_sidecar_volume_fw(dev, target.firmware)
                    .map(|v| v.mount.clone())
            } else {
                None
            },
            // So ESP (1-based) cho `efibootmgr -p` tren Linux (`CH-1301`).
            sidecar_partition: if intent == device::Intent::Sidecar {
                assess::best_sidecar_volume_fw(dev, target.firmware)
                    .and_then(|v| {
                        dev.partitions
                            .iter()
                            .find(|p| p.offset == v.offset && p.kind == assess::PartKind::Esp)
                    })
                    .map(|p| p.index + 1)
                    .unwrap_or(0)
            } else {
                0
            },
        };
        // `CH-1239`: nguoi dung da xac nhan ghi ke len dia he thong ⇒ mo cong
        // boot-entry Windows cho tien trinh nay (executor doi bien nay, OD-174).
        // Chi dat o day — sau moi cong an toan — khong dat khi chua xac nhan.
        if allow_system_sidecar {
            std::env::set_var("SEZOY_ALLOW_BOOT_ENTRY", "1");
        }
        match self.flow.bat_dau_ghi_dia(yc) {
            Ok(_) => HttpResponse::json(200, &self.flow.json()),
            Err(e) => err_json(409, "job_running", &e),
        }
    }
}

/// Dựng JSON một thiết bị cho GUI: dữ liệu thô + kết luận đánh giá thuần.
/// Trạng thái asset sang chuỗi ổn định cho JSON (`CH-1067`).
fn presence_state(p: &crate::assets::Presence) -> &'static str {
    use crate::assets::Presence;
    match p {
        Presence::Good => "good",
        Presence::Missing => "missing",
        Presence::Corrupt { .. } => "corrupt",
        Presence::NotPinned => "not_pinned",
    }
}

fn device_view(d: &DeviceSnapshot) -> Value {
    let a = assess::assess(d);
    let refusal = device::format_precondition(d.system_disk, d.removable);
    json!({
        "id": d.id.as_str(),
        "path": d.path.as_str(),
        "size": d.size,
        // `CH-1255`: thong tin hien thi — GUI lay hang + dung luong lam ten
        // chinh, con serial la thong tin phu (khac `id` la khoa chong ghi nham).
        "vendor": d.vendor.as_str(),
        "model": d.model.as_str(),
        "serial": d.serial.as_str(),
        "removable": d.removable,
        "system_disk": d.system_disk,
        "verdict": a.verdict.kind(),
        "headline": a.headline,
        "detail": a.detail,
        // `CH-1239` (owner chot, thay quyet dinh OD-172 o GUI): dia he thong
        // co volume de ghi ke thi CHON DUOC o che do Sidecar — selectable theo
        // dung ket luan assess; khong co volume du cho ⇒ Impossible ⇒ false.
        // `formattable` ben duoi van la false voi dia he thong.
        "selectable": !matches!(&a.verdict, Verdict::Impossible(_)),
        // `OD-014`: có được làm đích **format** không (không phải ổ hệ thống,
        // tháo rời được). Khác `selectable` (có dùng được ở chế độ nào không).
        "formattable": refusal.is_none(),
        "refusal": refusal.as_ref().map(|r| r.kind()),
        // `OD-171`: che do ghi ma dia nay se dung — `sidecar` nghia la ghi ke
        // vao `sidecar_mount` (dia he thong), `whole_device` la format.
        "write_mode": if d.system_disk { "sidecar" } else { "whole_device" },
        // `CH-1310`: cấu trúc hiện hữu của đĩa — GUI ghi ké (đĩa hệ thống)
        // chỉ hiện đúng giá trị này, không cho chọn.
        "table_kind": match d.table {
            assess::TableKind::Mbr => "mbr",
            assess::TableKind::Gpt { .. } => "gpt",
            assess::TableKind::None => "none",
        },
        "sidecar_mount": assess::best_sidecar_volume(d).map(|v| v.mount.clone()),
    })
}

/// Bóc `id` (không rỗng) từ body JSON.
fn parse_id(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    v.get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Bóc số lần xác nhận; thiếu/sai ⇒ `0`.
fn parse_confirmations(body: &[u8]) -> u8 {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("confirmations").and_then(Value::as_u64))
        .map(|n| n.min(u8::MAX as u64) as u8)
        .unwrap_or(0)
}

fn parse_login(body: &[u8]) -> Result<(String, String, Option<String>), &'static str> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "Body is not JSON")?;
    let account = v
        .get("account")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Missing account")?;
    let password = v
        .get("password")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("Missing password")?;
    // `CH-1236`: mã tenant tuỳ chọn (ô Mã tenant) — trống thì SaaS tra theo
    // account duy nhất; chỉ cần khi account trùng tên ở tenant khác.
    let slug = v
        .get("slug")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((account.to_string(), password.to_string(), slug))
}

fn parse_label(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    v.get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Bóc `key=value` trong query string (không giải mã `%`; mã ngôn ngữ ASCII).
fn query_param<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    let (_, query) = path.split_once('?')?;
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        if k == key {
            Some(v)
        } else {
            None
        }
    })
}

/// Dựng HTML với bundle i18n nhúng sẵn tại [`I18N_PLACEHOLDER`].
fn index_html() -> String {
    let _ = I18N_PLACEHOLDER;
    // `CH-1237`: thay placeholder logo (favicon + brand-mark) bang base64.
    INDEX_HTML.replace(crate::logo::LOGO_PLACEHOLDER, crate::logo::SEZOY_LOGO_PNG_B64)
}

/// Ghép bundle i18n vào `app.js` (placeholder nằm trong JS, không trong HTML).
fn app_js() -> String {
    APP_JS.replace(
        I18N_PLACEHOLDER,
        &format!("const I18N={};", i18n::bundle_json()),
    )
}

fn err_json(status: u16, code: &str, message: &str) -> HttpResponse {
    // `CH-1293`: khong bao gio tra `message` rong. Truoc day mot so loi (vi du
    // token cu khong co secret) co the hien `""` tren GUI; ma loi la nguon
    // du phong on dinh de client dich va hien thi.
    let message = if message.trim().is_empty() {
        code
    } else {
        message
    };
    HttpResponse::json(status, &json!({ "error": code, "message": message }))
}

/// Map `SaasError` → (mã ngắn, HTTP status). `1024` = "dùng status theo lỗi".
fn err_json_saas(e: &SaasError) -> HttpResponse {
    let (status, code) = match e {
        SaasError::Transport(_) => (502, "transport"),
        SaasError::Http { status, .. } => {
            let s = if *status >= 500 {
                502
            } else {
                (*status).max(400)
            };
            (s, "http")
        }
        SaasError::Malformed(_) => (400, "malformed"),
        SaasError::Verify(_) => (502, "verify"),
        SaasError::AccessDenied => (403, "access_denied"),
        SaasError::Expired => (410, "expired"),
        SaasError::InvalidGrant => (400, "invalid_grant"),
        SaasError::InsecureUrl => (400, "insecure_url"),
        SaasError::WrongState(_) => (409, "wrong_state"),
        SaasError::Config(_) => (400, "config"),
    };
    err_json(status, code, &e.to_string())
}

/// `serve` — chạy HTTP view, **chỉ** loopback (`127.0.0.1:<port>`).
///
/// Blocking: nhận lần lượt từng kết nối, xử lý tuần tự (một máy trạng thái).
pub fn serve<B: AuthBackend>(bind: &str, view: &mut HttpView<B>) -> io::Result<()> {
    let addr: SocketAddr = bind
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid bind address"))?;
    if !addr.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "bind must be 127.0.0.1 only",
        ));
    }
    let listener = TcpListener::bind(addr)?;
    for stream in listener.incoming() {
        match stream {
            Ok(mut s) => {
                let _ = handle_conn(&mut s, view);
            }
            Err(_) => continue,
        }
    }
    Ok(())
}

fn handle_conn<B: AuthBackend>(stream: &mut TcpStream, view: &mut HttpView<B>) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();

    let mut content_len = 0usize;
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let Some((name, value)) = h.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        if name == "content-length" {
            content_len = value.parse().unwrap_or(0);
        }
        headers.push((name, value));
    }
    let too_large = content_len > MAX_BODY_BYTES;
    let mut body = Vec::new();
    if !too_large && content_len > 0 {
        body.resize(content_len, 0);
        reader.read_exact(&mut body)?;
    }
    let req = HttpRequest {
        method,
        path,
        headers,
        body,
        body_too_large: too_large,
    };
    let resp = view.handle(&req);
    write_response(stream, &resp)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        410 => "Gone",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "Error",
    }
}

fn write_response(stream: &mut TcpStream, resp: &HttpResponse) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status,
        reason(resp.status),
        resp.content_type,
        resp.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

/// Chỗ chèn bundle i18n (`const I18N=...;`) trong [`INDEX_HTML`].
const I18N_PLACEHOLDER: &str = "/*__I18N__*/";

// Web UI tach file de de sua; nhung vao binary bang include_str!.
const INDEX_HTML: &str = include_str!("webui/index.html");
const APP_CSS: &str = include_str!("webui/app.css");
const APP_JS: &str = include_str!("webui/app.js");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assess::{ExistingPartition, TableKind};
    use crate::devicesrc::StaticSource;
    use crate::saas::{
        ChildToken, ChildTokenInfo, ChildTokenList, ClientConfig, DeviceAuthorization,
        PollOutcome, Quota,
    };
    use std::collections::VecDeque;

    struct Fake {
        authorize: Option<DeviceAuthorization>,
        polls: VecDeque<PollOutcome>,
        login: Option<Result<Secret, SaasError>>,
        child: Option<Result<ChildToken, SaasError>>,
        list: Option<Result<crate::saas::ChildTokenList, SaasError>>,
        vnc: Option<Result<crate::saas::BinaryVncOpen, SaasError>>,
        presence: Option<Result<Vec<crate::saas::ChildPresence>, SaasError>>,
        seen_password: Option<String>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Fake {
                authorize: None,
                polls: VecDeque::new(),
                login: None,
                child: None,
                list: None,
                vnc: None,
                presence: None,
                seen_password: None,
            }
        }
    }

    impl AuthBackend for Fake {
        fn authorize(&mut self, _b: &str, _l: &str) -> Result<DeviceAuthorization, SaasError> {
            self.authorize.clone().ok_or(SaasError::Malformed("fake"))
        }
        fn poll(&mut self, _b: &str, _d: &Secret) -> Result<PollOutcome, SaasError> {
            self.polls.pop_front().ok_or(SaasError::Malformed("fake"))
        }
        fn login(&mut self, _b: &str, _s: &str, _a: &str, p: &Secret) -> Result<Secret, SaasError> {
            self.seen_password = Some(p.expose().to_string());
            self.login
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }
        fn child_token(
            &mut self,
            _b: &str,
            _p: &Secret,
            _l: &str,
        ) -> Result<ChildToken, SaasError> {
            self.child
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }
        fn list_child_tokens(
            &mut self,
            _b: &str,
            _p: &Secret,
        ) -> Result<crate::saas::ChildTokenList, SaasError> {
            self.list
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }
        fn vnc_ticket(
            &mut self,
            _b: &str,
            _p: &Secret,
            _c: &str,
            _i: &str,
        ) -> Result<crate::saas::BinaryVncOpen, SaasError> {
            self.vnc
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }
        fn binary_heartbeat(
            &mut self,
            _b: &str,
            _p: &Secret,
        ) -> Result<Vec<crate::saas::ChildPresence>, SaasError> {
            self.presence
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }
    }

    fn device() -> DeviceAuthorization {
        DeviceAuthorization {
            device_code: Secret::new("DC_secret"),
            user_code: "ABCD-EFGH".to_string(),
            verification_uri: "https://tekdt.org/saas/device".to_string(),
            verification_uri_complete: "https://tekdt.org/saas/device?code=ABCD-EFGH".to_string(),
            expires_in: 600,
            interval: 5,
        }
    }

    fn view(f: Fake) -> HttpView<Fake> {
        let eng = AuthEngine::new(f, "https://tekdt.org", "may-01").unwrap();
        let spec = ClientSpec {
            resource_id: "res_1".to_string(),
            ..ClientSpec::default()
        };
        HttpView::new(eng, spec, std::env::temp_dir())
    }

    fn req(method: &str, path: &str, body: &str) -> HttpRequest {
        req_h(
            method,
            path,
            body,
            &[("host", "127.0.0.1:18766"), (REQ_HEADER, "1")],
        )
    }

    fn req_h(method: &str, path: &str, body: &str, extra: &[(&str, &str)]) -> HttpRequest {
        HttpRequest {
            method: method.to_string(),
            path: path.to_string(),
            headers: extra
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: body.as_bytes().to_vec(),
            body_too_large: false,
        }
    }

    fn body_json(r: &HttpResponse) -> Value {
        serde_json::from_slice(&r.body).unwrap()
    }

    #[test]
    fn status_is_idle_and_has_no_token() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/status", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert_eq!(j["state"], "idle");
        assert_eq!(j["authenticated"], false);
        assert!(!r.body.windows(6).any(|w| w == b"ptid."));
    }

    #[test]
    fn status_reflects_resumed_config_and_never_leaks_token() {
        // `OD-014`: `serve` resume `sezoy-client.json` ⇒ view HTTP thay
        // `configured` (cung state voi CLI), van khong lo token.
        let mut eng = AuthEngine::new(Fake::default(), "https://tekdt.org", "may-01").unwrap();
        let cfg = ClientConfig {
            saas_url: "https://tekdt.org/api/v1/auth/ticket".to_string(),
            bootstrap_token: Secret::new("cid.csecret"),
            default_connector: "connector-01.tekdt.org:443".to_string(),
            mode: "iscsi".to_string(),
            resource_id: "res_1".to_string(),
            local_bind: "127.0.0.1:13260".to_string(),
            connect_timeout_sec: 10,
            tls_min_version: "1.2".to_string(),
            log_level: "info".to_string(),
            ready_dir: String::new(),
        };
        let path = std::env::temp_dir().join("sezoy-client.json");
        eng.resume_config(path.clone(), &cfg).unwrap();
        let spec = ClientSpec {
            resource_id: "res_1".to_string(),
            ..ClientSpec::default()
        };
        let mut v = HttpView::new(eng, spec, std::env::temp_dir());

        let r = v.handle(&req("GET", "/api/status", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert_eq!(j["state"], "configured");
        assert_eq!(j["authenticated"], true);
        assert_eq!(j["config_path"], path.display().to_string());
        assert!(j.get("quota").is_none(), "khong doan quota sau resume");
        assert!(!r.body.windows(7).any(|w| w == b"csecret"));
        assert!(!r.body.windows(15).any(|w| w == b"bootstrap_token"));
    }

    #[test]
    fn unknown_path_is_404_and_wrong_method_405() {
        let mut v = view(Fake::default());
        assert_eq!(v.handle(&req("GET", "/etc/passwd", "")).status, 404);
        assert_eq!(v.handle(&req("GET", "/../../x", "")).status, 404);
        assert_eq!(v.handle(&req("DELETE", "/api/status", "")).status, 405);
    }

    /// `CH-1293`: loi API khong bao gio co `message` rong — GUI cu hien `""`
    /// khi mot loi khong kem thong diep. Ma loi la fallback bat buoc.
    #[test]
    fn err_json_never_has_empty_message() {
        let r = err_json(409, "child_token_unavailable", "");
        let j = body_json(&r);
        assert_eq!(j["error"], "child_token_unavailable");
        assert_eq!(j["message"], "child_token_unavailable");
        let raw = String::from_utf8_lossy(&r.body);
        assert!(!raw.contains("\"message\":\"\""), "message rong: {raw}");
    }

    #[test]
    fn device_begin_then_poll_reaches_parent_token() {
        let f = Fake {
            authorize: Some(device()),
            polls: VecDeque::from(vec![PollOutcome::Authorized {
                parent_token: Secret::new("ptid.ptsecret"),
            }]),
            ..Fake::default()
        };
        let mut v = view(f);
        let r = v.handle(&req("POST", "/api/auth/device/begin", ""));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["state"], "awaiting_approval");
        assert_eq!(body_json(&r)["user_code"], "ABCD-EFGH");

        let r = v.handle(&req("POST", "/api/auth/device/poll", ""));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["state"], "have_parent_token");
        // Không được trả token.
        assert!(!r.body.windows(4).any(|w| w == b"ptid"));
    }

    #[test]
    fn login_never_echoes_password_or_token() {
        let f = Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            ..Fake::default()
        };
        let mut v = view(f);
        let r = v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"creator-lab","password":"hunter2"}"#,
        ));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["state"], "have_parent_token");
        assert!(!r.body.windows(7).any(|w| w == b"hunter2"));
        assert!(!r.body.windows(4).any(|w| w == b"ptid"));
    }

    #[test]
    fn login_rejects_bad_json() {
        let mut v = view(Fake::default());
        assert_eq!(
            v.handle(&req("POST", "/api/auth/login", "not json")).status,
            400
        );
        assert_eq!(
            v.handle(&req("POST", "/api/auth/login", r#"{"account":""}"#))
                .status,
            400
        );
    }

    /// `CH-1236`: dán token chỉ có phần ID công khai Sở hữu (không có `.`)
    /// phải được mã lỗi riêng, không phải 400 chung chung.
    #[test]
    fn parent_token_id_only_is_bad_token_format() {
        let mut v = view(Fake::default());
        let r = v.handle(&req(
            "POST",
            "/api/auth/parent",
            r#"{"token":"onlythepublicid1"}"#,
        ));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "bad_token_format");
    }

    #[test]
    fn config_before_child_is_conflict() {
        let f = Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            ..Fake::default()
        };
        let mut v = view(f);
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let r = v.handle(&req("POST", "/api/auth/config", ""));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "wrong_state");
    }

    #[test]
    fn oversized_body_is_413() {
        let mut v = view(Fake::default());
        let r = v.handle(&HttpRequest {
            method: "POST".to_string(),
            path: "/api/auth/login".to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            body_too_large: true,
        });
        assert_eq!(r.status, 413);
    }

    #[test]
    fn full_flow_config_written_and_no_token_in_status() {
        let tmp = std::env::temp_dir().join(format!(
            "sezoy-httpview-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let f = Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            child: Some(Ok(ChildToken {
                token: Secret::new("cid.csecret"),
                quota: Some(Quota {
                    used: 1,
                    limit: 10,
                    remaining: 9,
                }),
            })),
            ..Fake::default()
        };
        let eng = AuthEngine::new(f, "https://tekdt.org", "may-01").unwrap();
        let spec = ClientSpec {
            resource_id: "res_1".to_string(),
            ..ClientSpec::default()
        };
        let mut v = HttpView::new(eng, spec, tmp.clone());

        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        assert_eq!(v.handle(&req("POST", "/api/auth/child", "{}")).status, 200);
        // `OD-014`: quota do SaaS cấp hiện trong `/api/status` (chỉ hiển thị).
        let jq = body_json(&v.handle(&req("GET", "/api/status", "")));
        assert_eq!(jq["quota"]["used"], 1);
        assert_eq!(jq["quota"]["limit"], 10);
        assert_eq!(jq["quota"]["remaining"], 9);
        let r = v.handle(&req("POST", "/api/auth/config", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert_eq!(j["state"], "configured");
        // Quota sống qua `Configured` để GUI vẫn hiển thị số lượt còn lại.
        assert_eq!(j["quota"]["remaining"], 9);
        let cfg_path = j["config_path"].as_str().unwrap();
        assert!(std::path::Path::new(cfg_path).exists());
        // File config có token, nhưng response JSON thì không.
        assert!(!r.body.windows(4).any(|w| w == b"cid."));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_non_loopback_host() {
        let mut v = view(Fake::default());
        let r = v.handle(&req_h("GET", "/api/status", "", &[("host", "evil.com")]));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "bad_host");
    }

    #[test]
    fn rejects_missing_host() {
        let mut v = view(Fake::default());
        let r = v.handle(&req_h("GET", "/", "", &[]));
        assert_eq!(r.status, 400);
    }

    #[test]
    fn rejects_missing_csrf_header() {
        let mut v = view(Fake::default());
        let r = v.handle(&req_h(
            "POST",
            "/api/auth/login",
            "",
            &[("host", "127.0.0.1:18766")],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "csrf");
    }

    #[test]
    fn rejects_non_loopback_origin() {
        let mut v = view(Fake::default());
        let r = v.handle(&req_h(
            "POST",
            "/api/auth/login",
            "",
            &[
                ("host", "127.0.0.1:18766"),
                (REQ_HEADER, "1"),
                ("origin", "http://evil.com"),
            ],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "bad_origin");
    }

    #[test]
    fn allows_loopback_origin_and_host_variants() {
        let mut v = view(Fake::default());
        for host in ["127.0.0.1:18766", "localhost:18766", "[::1]:18766"] {
            let r = v.handle(&req_h(
                "GET",
                "/api/status",
                "",
                &[
                    (("host"), host),
                    (REQ_HEADER, "1"),
                    ("origin", "http://127.0.0.1:18766"),
                ],
            ));
            assert_eq!(r.status, 200, "host {host}");
        }
    }

    /// `CH-1237`: logo SEZOY nhung — HTML phai het placeholder, co favicon
    /// data-URI + brand-mark la <img>, va route /favicon.ico tra PNG that.
    #[test]
    fn index_html_embeds_logo_and_favicon_route_serves_png() {
        let mut v = view(Fake::default());
        let r = v.handle(&req_h("GET", "/", "", &[("host", "localhost:18766")]));
        assert_eq!(r.status, 200);
        let h = String::from_utf8_lossy(&r.body);
        assert!(!h.contains("__SEZOY_LOGO_B64__"), "con placeholder logo");
        assert!(h.contains("rel=\"icon\" type=\"image/png\""), "thieu favicon link");
        assert!(h.contains("<img class=\"brand-mark\""), "thieu brand logo img");
        assert!(h.contains("data:image/png;base64,iVBORw0KGgo"), "data URI khong phai PNG");

        let fav = v.handle(&req_h(
            "GET",
            "/favicon.ico",
            "",
            &[("host", "localhost:18766")],
        ));
        assert_eq!(fav.status, 200);
        assert_eq!(fav.content_type, "image/png");
        assert_eq!(&fav.body[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn index_html_ships_csrf_header_and_full_flow_buttons() {
        // HTML chi la khung; logic (CSRF header, goi API) nam trong app.js.
        let mut v = view(Fake::default());
        let r = v.handle(&req_h("GET", "/", "", &[("host", "localhost:18766")]));
        assert_eq!(r.status, 200);
        // Khung app: hamburger + 4 panel + nap app.css/app.js.
        let h = String::from_utf8_lossy(&r.body);
        assert!(h.contains("/app.css"), "thieu app.css");
        assert!(h.contains("/app.js"), "thieu app.js");
        for p in ["id=\"s1\"", "id=\"s2\"", "id=\"s3\"", "id=\"s4\""] {
            assert!(h.contains(p), "thieu buoc {p}");
        }
        assert!(h.contains("class=\"steps\""), "thieu thanh cac buoc");
        // JS: CSRF + full flow.
        let js = app_js();
        assert!(js.contains("X-SEZOY-Request"), "js thieu CSRF header");
        // `CH-1245`: nut dang nhap ma thiet bi da bo khoi menu Account —
        // JS khong con goi device/begin|poll; thay vao do co signout that.
        assert!(!js.contains("device/poll"), "js con goi device/poll da bo");
        assert!(js.contains("/api/auth/signout"), "js thieu signout");
        assert!(js.contains("api/auth"), "js thieu api/auth");
        // Route tinh tra dung content-type.
        let css = v.handle(&req_h(
            "GET",
            "/app.css",
            "",
            &[("host", "localhost:18766")],
        ));
        assert_eq!(css.status, 200);
        assert!(css.content_type.starts_with("text/css"));
        assert!(!css.body.is_empty());
        let jsr = v.handle(&req_h("GET", "/app.js", "", &[("host", "localhost:18766")]));
        assert_eq!(jsr.status, 200);
        assert!(jsr.content_type.contains("javascript"));
        assert!(String::from_utf8_lossy(&jsr.body).contains("X-SEZOY-Request"));
    }

    #[test]
    fn host_and_origin_helpers() {
        assert!(host_is_loopback("127.0.0.1:1"));
        assert!(host_is_loopback("localhost"));
        assert!(host_is_loopback("[::1]:8080"));
        assert!(!host_is_loopback("evil.com"));
        assert!(!host_is_loopback("[::2]:80"));
        assert!(origin_is_loopback("http://127.0.0.1:9"));
        assert!(!origin_is_loopback("https://127.0.0.1:9"));
        assert!(!origin_is_loopback("http://evil.com"));
    }

    #[test]
    fn index_html_embeds_all_locales_and_language_selector() {
        let h = index_html();
        let js = app_js();
        for code in ["en", "cn", "vi"] {
            assert!(js.contains(&format!("\"{code}\":")), "thieu bundle {code}");
        }
        assert!(h.contains("id=\"lang\""), "thieu select ngon ngu");
        assert!(h.contains("data-i18n=\"app_title\""), "thieu data-i18n");
        assert!(!js.contains(I18N_PLACEHOLDER), "placeholder chua duoc thay");
        assert!(js.contains("localStorage.getItem('sezoy-lang')"));
    }

    #[test]
    /// `CH-1310`: đĩa hệ thống (sidecar) tự nhận diện cấu trúc — HTML có chỗ
    /// hiện lựa chọn duy nhất và JS khóa radio theo `table_kind` đã nhận diện.
    #[test]
    fn index_html_locks_table_choice_for_system_disk() {
        let h = index_html();
        let js = app_js();
        assert!(h.contains("id=\"tableFieldset\""), "thieu fieldset cau truc");
        assert!(h.contains("id=\"tableDetected\""), "thieu nhan cau truc da nhan dien");
        assert!(js.contains("syncTableChoice"), "thieu logic khoa lua chon cau truc");
        assert!(js.contains("d.table_kind"), "JS phai doc table_kind tu server");
        assert!(js.contains("r.disabled = true"), "radio cau truc phai bi khoa khi sidecar");
    }

    #[test]
    fn index_html_has_quota_progress_bar() {
        let h = index_html();
        let js = app_js();
        // `OD-014`: so luot con lai + thanh tien trinh (hooks o HTML, logic o JS).
        assert!(h.contains("id=\"qtext\""), "thieu so luot con lai");
        assert!(h.contains("id=\"qbar\""), "thieu thanh tien trinh");
        assert!(js.contains("$('qbar').max"), "thieu dat qbar.max");
        assert!(js.contains("$('qbar').value"), "thieu dat qbar.value");
    }

    /// `OD-174` (owner): menu boot có ô nhập số giây, mặc định **3**, và giá
    /// trị đó phải đi lên `POST /api/job/start` dưới khoá `boot_timeout`.
    #[test]
    fn index_html_has_boot_timeout_control_defaulting_to_three() {
        let h = index_html();
        let js = app_js();
        assert!(h.contains("id=\"btimeout\""), "thieu o nhap timeout");
        assert!(
            h.contains("id=\"btimeout\" type=\"number\" min=\"1\" max=\"300\" value=\"3\""),
            "o timeout phai la number 1..300 va mac dinh 3"
        );
        assert!(
            h.contains("data-i18n=\"boot_timeout\""),
            "nhan o timeout phai qua i18n"
        );
        assert!(
            h.contains("data-i18n=\"boot_timeout_hint\""),
            "thieu dong giai thich (Windows van mac dinh)"
        );
        assert!(
            js.contains("boot_timeout: Number(($('btimeout') || {}).value) || 3"),
            "gia tri o timeout phai di len job/start"
        );
        // `CH-1245`: timeout nam trong #timeout-row (an voi USB), buoc 4 co
        // dropdown chon child token va gui `child_choice` len job/start.
        assert!(h.contains("id=\"timeout-row\""), "thieu vung timeout boot");
        assert!(
            js.contains("S.selected.removable"),
            "timeout phai an khi dia la USB (removable)"
        );
        assert!(h.contains("id=\"childsel\""), "thieu dropdown child token buoc 4");
        // `CH-1379`/`CH-1380`: tab cap cao mac dinh la tao bootable media;
        // tab Remote tu lam moi danh sach may khach va suy trang thai ket noi,
        // KHONG bat nguoi dung nhap/luu dia chi server dashboard.
        assert!(h.contains("id=\"apptab-create\""), "thieu tab tao media");
        assert!(
            h.contains("id=\"apptab-create\" class=\"tab is-active\""),
            "tab tao media phai la tab mac dinh"
        );
        assert!(h.contains("id=\"apptab-remote\""), "thieu tab Remote");
        assert!(
            h.contains("id=\"apppane-remote\" class=\"apppane apppane--remote\" role=\"tabpanel\" aria-labelledby=\"apptab-remote\" hidden"),
            "pane Remote phai an luc khoi dong"
        );
        assert!(h.contains("id=\"remote-grid\""), "thieu luoi the may khach");
        assert!(
            !h.contains("id=\"remote-list\"")
                && !h.contains("remote-online-count")
                && !h.contains("remote-total-count"),
            "khong con danh sach thu hai + bo dem o tren"
        );
        assert!(
            js.contains("remote-connect") && js.contains("/api/auth/vnc-ticket"),
            "moi the phai co nut Connect xin ticket qua route auth"
        );
        assert!(
            !h.contains("id=\"remote-server\""),
            "khong con o nhap dia chi dashboard server"
        );
        assert!(
            !js.contains("sezoy-remote-server"),
            "khong luu dia chi server tren may nay"
        );
        assert!(
            js.contains("wireRemoteTabs")
                && js.contains("startRemotePoll")
                && js.contains("remoteOnline")
                && js.contains("remotePollDelayMs"),
            "js phai tu lam moi tab Remote + suy trang thai ket noi"
        );
        // `CH-1431`: Connect chi bat khi remote_ready; online chi cho cham xanh.
        assert!(
            js.contains("function remoteReady")
                && js.contains("conn.disabled = revoked || busy || !remoteReady(tok)")
                && js.contains("t('remote_not_ready')"),
            "nut Connect phai khoa khi chua remote_ready"
        );
        assert!(
            js.contains("child_choice:"),
            "lua chon child token phai di len job/start"
        );
        // `CH-1248`: nut doi child token + khoi JSON #out da bo khoi menu
        // Account; dropdown khong vo hieu hoa token nao (khong con
        // has_local_secret); nhan xac nhan buoc 3 doi theo loai thiet bi.
        assert!(!h.contains("id=\"child\""), "nut doi child token phai da bo");
        assert!(!h.contains("id=\"out\""), "khoi #out phai da bo");
        assert!(
            !js.contains("has_local_secret"),
            "khong dung ten truong cu has_local_secret"
        );
        assert!(
            js.contains("tok.reusable !== false"),
            "dropdown danh dau token khong co secret la khong dung duoc"
        );
        assert!(
            js.contains("confirm1_usb") && js.contains("confirm2_hdd"),
            "nhan xac nhan buoc 3 phai doi theo loai thiet bi (USB/HDD)"
        );
        assert!(
            js.contains("paintAssetMsg") && js.contains("renderJob()"),
            "doi ngon ngu phai ve lai chuoi dong (asset/job)"
        );
    }

    #[test]
    fn i18n_route_returns_selected_locale() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/i18n?lang=vi", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert_eq!(j["metadata"]["code"], "vi");
        assert!(j["translations"]["btn_signout"]
            .as_str()
            .unwrap()
            .contains("Đăng xuất"));
    }

    #[test]
    fn i18n_route_defaults_to_en_and_rejects_unknown() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/i18n", ""));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["metadata"]["code"], "en");

        let r = v.handle(&req("GET", "/api/i18n?lang=fr", ""));
        assert_eq!(r.status, 404);
        assert_eq!(body_json(&r)["error"], "unknown_lang");
    }

    #[test]
    fn query_param_extracts_value() {
        assert_eq!(query_param("/api/i18n?lang=cn", "lang"), Some("cn"));
        assert_eq!(query_param("/api/i18n?x=1&lang=vi", "lang"), Some("vi"));
        assert_eq!(query_param("/api/i18n", "lang"), None);
        assert_eq!(query_param("/api/i18n?other=1", "lang"), None);
    }

    // ─────────────────── Chọn thiết bị (OD-014/OD-133) ───────────────────

    fn snap(
        id: &str,
        system: bool,
        table: TableKind,
        parts: Vec<ExistingPartition>,
    ) -> DeviceSnapshot {
        DeviceSnapshot { sector_size: 0, 
            id: id.into(),
            // `CH-1251`: KHONG dung `/dev/<id>` — tren may Linux co the trung
            // mot dia that va `job/start` se mo handle ghi vao do. Duong dan
            // duoi temp dir khong bao gio la block device tren ca Windows/Linux.
            path: std::env::temp_dir()
                .join(format!("sezoy-test-{id}.img"))
                .display()
                .to_string(),
            size: 32 * 1024 * 1024 * 1024,
            vendor: String::new(),
            model: String::new(),
            serial: String::new(),
            removable: !system,
            system_disk: system,
            table,
            partitions: parts,
            shrink_blocked: false,
            free_in_largest: if system { 8 * 1024 * 1024 } else { 0 },
            // Test dung san: khong co volume => `Sidecar` khong chay, dung
            // hanh vi cu. Test nao can `Sidecar` thi tu gan `mounted`.
            mounted: Vec::new(),
        }
    }

    fn view_with(src: StaticSource) -> HttpView<Fake> {
        // `CH-1245`: job-start tự tạo child token qua `ensure_child_for_job`
        // — Fake mặc định không có child sẽ làm các ca ghi-đĩa ở đây lỗi auth
        // thay vì chạm cổng cần kiểm. Seed sẵn một child hợp lệ.
        view(fake_with_child()).with_device_source(Box::new(src))
    }

    /// Fake có sẵn child token hợp lệ cho các ca job-start (`CH-1245`).
    fn fake_with_child() -> Fake {
        Fake {
            // `CH-1245`: job/start tự tạo child token nên engine phải có
            // parent token (đăng nhập trước) — seed cả hai.
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            child: Some(Ok(ChildToken {
                token: Secret::new("cid.csecret"),
                quota: None,
            })),
            ..Fake::default()
        }
    }

    fn mbr_full() -> Vec<ExistingPartition> {
        vec![
            ExistingPartition { kind: crate::assess::PartKind::Unknown, active: false, 
                offset: 1 << 20,
                size: 100 << 20,
                index: 0,
            },
            ExistingPartition { kind: crate::assess::PartKind::Unknown, active: false, 
                offset: 101 << 20,
                size: 100 << 20,
                index: 1,
            },
            ExistingPartition { kind: crate::assess::PartKind::Unknown, active: false, 
                offset: 201 << 20,
                size: 100 << 20,
                index: 2,
            },
            ExistingPartition { kind: crate::assess::PartKind::Unknown, active: false, 
                offset: 301 << 20,
                size: 100 << 20,
                index: 3,
            },
        ]
    }

    #[test]
    fn devices_lists_with_assessments_and_no_secret() {
        let usb = snap("sdb", false, TableKind::Gpt { entries: 128 }, vec![]);
        let sys = snap("sda", true, TableKind::Gpt { entries: 128 }, vec![]);
        let mut v = view_with(StaticSource(vec![usb, sys]));
        let r = v.handle(&req("GET", "/api/devices", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert_eq!(j["devices"].as_array().unwrap().len(), 2);
        assert_eq!(j["devices"][0]["verdict"], "non_destructive");
        assert_eq!(j["devices"][0]["selectable"], true);
        assert_eq!(j["devices"][0]["formattable"], true);
        assert_eq!(j["devices"][0]["refusal"], Value::Null);
        assert_eq!(j["devices"][1]["verdict"], "impossible");
        assert_eq!(j["devices"][1]["selectable"], false);
        assert_eq!(j["devices"][1]["formattable"], false);
        assert_eq!(j["devices"][1]["refusal"], "system_disk");
        // `CH-1310`: loai bang hien huu di kem de GUI khoa lua chon khi sidecar.
        assert_eq!(j["devices"][0]["table_kind"], "gpt");
        assert_eq!(j["devices"][1]["table_kind"], "gpt");
        assert_eq!(j["selected"], Value::Null);
        // Không lộ token.
        assert!(!r.body.windows(4).any(|w| w == b"ptid"));
    }

    #[test]
    fn devices_expose_display_fields_vendor_model_serial() {
        // `CH-1255`: GUI hien ten chinh = hang + dung luong, thong tin phu =
        // serial. JSON phai co du ba truong nay, tach khoi `id`.
        let mut d = snap("sdb", false, TableKind::None, vec![]);
        d.vendor = "Kingston".into();
        d.model = "DataTraveler 2.0".into();
        d.serial = "8F3E285".into();
        let mut v = view_with(StaticSource(vec![d]));
        let r = v.handle(&req("GET", "/api/devices", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert_eq!(j["devices"][0]["vendor"], "Kingston");
        assert_eq!(j["devices"][0]["model"], "DataTraveler 2.0");
        assert_eq!(j["devices"][0]["serial"], "8F3E285");
        assert_eq!(j["devices"][0]["size"], 32u64 * 1024 * 1024 * 1024);
    }

    #[test]
    fn select_then_confirm_requires_two_for_destructive() {
        let dev = snap("sdb", false, TableKind::Mbr, mbr_full());
        let mut v = view_with(StaticSource(vec![dev]));
        let r = v.handle(&req("GET", "/api/devices", ""));
        assert_eq!(body_json(&r)["devices"][0]["verdict"], "destructive");

        let r = v.handle(&req("POST", "/api/device/select", r#"{"id":"sdb"}"#));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["selected"]["id"], "sdb");

        let r = v.handle(&req(
            "POST",
            "/api/device/confirm",
            r#"{"confirmations":1}"#,
        ));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "insufficient_confirmations");
        assert_eq!(body_json(&r)["need"], 2);

        let r = v.handle(&req(
            "POST",
            "/api/device/confirm",
            r#"{"confirmations":2}"#,
        ));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["confirmed"], true);
    }

    #[test]
    fn select_impossible_device_is_refused_and_confirm_needs_selection() {
        let sys = snap("sda", true, TableKind::Gpt { entries: 128 }, vec![]);
        let mut v = view_with(StaticSource(vec![sys]));
        let r = v.handle(&req("POST", "/api/device/select", r#"{"id":"sda"}"#));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "not_selectable");
        // Chưa chọn được gì ⇒ confirm là `wrong_state`.
        let r = v.handle(&req(
            "POST",
            "/api/device/confirm",
            r#"{"confirmations":2}"#,
        ));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "wrong_state");
    }

    /// `CH-1239` (owner chot thay OD-172 o GUI): dia he thong CO volume de
    /// ghi ke thi chon duoc o che do Sidecar; van khong format duoc. Cong
    /// chan ghi ke nam o job-start (can co tuong minh), khong nam o luc chon.
    #[test]
    fn system_disk_with_sidecar_volume_is_selectable_from_the_gui() {
        // `CH-1307`: UEFI chi ghi ke len ESP (FAT) — fixture phai co ESP.
        let mut sys = snap(
            "sda",
            true,
            TableKind::Gpt { entries: 128 },
            vec![ExistingPartition {
                offset: 0,
                size: 200 * 1024 * 1024,
                index: 0,
                kind: crate::assess::PartKind::Esp,
                active: false,
            }],
        );
        sys.mounted = vec![MountedVolume { offset: 0,
            mount: r"S:\\".into(),
            free_bytes: 200 * 1024 * 1024,
            label: String::new(),
        }];
        let mut v = view_with(StaticSource(vec![sys]));
        let j = body_json(&v.handle(&req("GET", "/api/devices", "")));
        assert_eq!(j["devices"][0]["selectable"], true);
        assert_eq!(j["devices"][0]["formattable"], false);
        assert_eq!(j["devices"][0]["write_mode"], "sidecar");

        let r = v.handle(&req("POST", "/api/device/select", r#"{"id":"sda"}"#));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["selected"]["id"], "sda");
    }

    #[test]
    fn device_reset_clears_selection_and_finished_job() {
        let dev = snap("sdb", false, TableKind::Mbr, vec![]);
        let mut v = view_with(StaticSource(vec![dev]))
            .with_assets_dir(std::env::temp_dir())
            .with_media_isos(vec![std::env::temp_dir().join("khong-co-iso-reset.iso")]);
        v.handle(&req("POST", "/api/device/select", r#"{"id":"sdb"}"#));
        assert!(body_json(&v.handle(&req("GET", "/api/devices", "")))["selected"].is_string());
        let r = v.handle(&req("POST", "/api/device/reset", "{}"));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["cleared"], true);
        let j = body_json(&v.handle(&req("GET", "/api/devices", "")));
        assert_eq!(j["selected"], Value::Null);

        // Job da ket thuc (loi) cung bi xoa khoi snapshot => GUI ve buoc 1.
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"cay-file","target":"x86_64-uefi-sb"}"#,
        ));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let done = poll_until_done(&mut v);
        assert_eq!(done["job"]["state"], "error");
        let r = v.handle(&req("POST", "/api/device/reset", "{}"));
        assert_eq!(r.status, 200);
        let j = body_json(&v.handle(&req("GET", "/api/job", "")));
        assert_eq!(j["job"], Value::Null);
        let log = j["log"].as_array().expect("session log must survive reset");
        assert!(!log.is_empty(), "session log must keep the finished run");
    }

    #[test]
    fn device_reset_enforces_csrf() {
        let mut v = view_with(StaticSource(vec![]));
        let r = v.handle(&req_h(
            "POST",
            "/api/device/reset",
            "{}",
            &[("host", "127.0.0.1:18766")],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "csrf");
    }

    #[test]
    fn select_unknown_id_is_404() {
        let mut v = view_with(StaticSource(vec![snap(
            "sdb",
            false,
            TableKind::None,
            vec![],
        )]));
        let r = v.handle(&req("POST", "/api/device/select", r#"{"id":"zzz"}"#));
        assert_eq!(r.status, 404);
        assert_eq!(body_json(&r)["error"], "unknown_device");
    }

    #[test]
    fn device_routes_enforce_csrf_and_host() {
        let mut v = view_with(StaticSource(vec![]));
        let r = v.handle(&req_h(
            "GET",
            "/api/devices",
            "",
            &[("host", "127.0.0.1:18766")],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "csrf");
        let r = v.handle(&req_h(
            "GET",
            "/api/devices",
            "",
            &[("host", "evil.com"), (REQ_HEADER, "1")],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "bad_host");
    }

    #[test]
    fn empty_source_yields_empty_device_list() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/devices", ""));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["devices"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn index_html_has_device_selector_and_confirm() {
        let h = index_html();
        let js = app_js();
        assert!(h.contains("id=\"devlist\""), "thieu danh sach thiet bi");
        assert!(js.contains("/api/devices"), "thieu loi goi /api/devices");
        assert!(
            h.contains("id=\"cf1\"") && h.contains("id=\"cf2\""),
            "thieu xac nhan 2 buoc"
        );
    }

    #[test]
    fn media_targets_route_lists_every_plan_combination() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/media/targets", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        // Khong co `--assets-dir` thi phai la `null`, khong doan thu muc.
        assert!(
            j["assets_dir"].is_null(),
            "assets_dir phai null khi chua set"
        );
        let arr = j["targets"].as_array().unwrap();
        assert_eq!(arr.len(), crate::assetsdir::TARGETS.len());
        for t in crate::assetsdir::TARGETS {
            assert!(arr.iter().any(|x| x["id"] == *t), "thieu to hop {t}");
        }
    }

    #[test]
    fn media_assets_without_dir_is_400_not_guess() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/media/assets?target=x86_64-bios", ""));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "assets_dir_not_set");
    }

    #[test]
    fn media_assets_rejects_bad_or_missing_target() {
        let mut v = view(Fake::default()).with_assets_dir(std::env::temp_dir());
        let r = v.handle(&req("GET", "/api/media/assets", ""));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "missing_target");
        // UEFI thieu `-sb`/`-nosb` => `parse_target` tu choi (fail closed).
        let r = v.handle(&req("GET", "/api/media/assets?target=x86_64-uefi", ""));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "bad_target");
    }

    #[test]
    fn media_assets_reads_status_without_writing() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("sezoy-assets-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut v = view(Fake::default()).with_assets_dir(&d);
        let r = v.handle(&req("GET", "/api/media/assets?target=x86_64-uefi-sb", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        // Thu muc rong: 4 asset bat buoc (ipxe shim/binary + grub shim/core)
        // deu khong dung duoc, `ready` phai la false.
        assert_eq!(j["ready"], false);
        assert_eq!(j["missing"].as_u64(), Some(4));
        let assets = j["assets"].as_array().unwrap();
        assert_eq!(assets.len(), 4);
        for a in assets {
            let state = a["state"].as_str().unwrap();
            assert!(
                state == "missing" || state == "not_pinned",
                "trang thai la: {state}"
            );
        }
        // Route chi doc: khong sinh file nao trong thu muc asset.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn media_assets_all_pinned_now_blocks_on_wrong_bytes() {
        // `OD-191`: GrubShim/GrubCore DA ghim hash ⇒ KHONG con `not_pinned`, nen
        // `allow_unpinned` KHONG cuu duoc file sai. Viet bytes sai ⇒ `Corrupt`
        // ⇒ van chan (dung: media phai co file dung nguon, khong "co mat la du").
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("sezoy-unpin-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // Tao 2 file GRUB SAI noi dung (khong khop hash ghim) + 2 file iPXE thieu.
        for f in ["shimx64.efi", "grubx64.efi"] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        let mut v = view(Fake::default()).with_assets_dir(&d);

        // Khong co co => 4 asset deu khong dung (2 GRUB sai + 2 iPXE thieu).
        let j = body_json(&v.handle(&req("GET", "/api/media/assets?target=x86_64-uefi-sb", "")));
        assert_eq!(j["ready"], false);
        assert_eq!(j["allow_unpinned"], false);
        assert_eq!(j["missing"].as_u64(), Some(4));

        // `allow_unpinned=1` KHONG cuu: GrubShim/GrubCore da ghim ⇒ khong phai
        // `NotPinned` nua ⇒ khong tinh vao `unpinned_used`.
        let j = body_json(&v.handle(&req(
            "GET",
            "/api/media/assets?target=x86_64-uefi-sb&allow_unpinned=1",
            "",
        )));
        assert_eq!(j["allow_unpinned"], true);
        assert_eq!(
            j["unpinned_used"].as_u64(),
            Some(0),
            "da ghim ⇒ khong dung co"
        );
        assert_eq!(j["ready"], false, "file sai/thieu KHONG duoc bo qua");
        assert_eq!(j["missing"].as_u64(), Some(4));

        // Xoa 1 file GRUB => van `Corrupt`/`Missing`, khong co nao `NotPinned`.
        std::fs::remove_file(d.join("grubx64.efi")).unwrap();
        let j = body_json(&v.handle(&req(
            "GET",
            "/api/media/assets?target=x86_64-uefi-sb&allow_unpinned=1",
            "",
        )));
        assert_eq!(j["unpinned_used"].as_u64(), Some(0));

        std::fs::remove_dir_all(&d).unwrap();
    }

    /// `CH-1241` (owner chot thay co che tu nhay buoc truoc day): wizard
    /// KHONG tu chuyen buoc — nut Next sang khi buoc hien tai done la duong
    /// tien duy nhat; buoc 2 tu kiem asset (khong nut Check Asset); buoc 3
    /// can tick DU ca hai o; Account la menu tren topbar, khong nam o buoc 4.
    #[test]
    fn wizard_next_button_gates_forward_motion_only() {
        let js = app_js();
        let h = index_html();
        assert!(!js.contains("prevDone"), "con co che tu nhay buoc");
        assert!(!js.contains("goStep(adv)"), "con tu chuyen buoc");
        assert!(
            js.contains("nextBtn.disabled = !canNext"),
            "thieu cong Next theo dieu kien buoc"
        );
        assert!(js.contains("async function checkAssets"), "thieu tu kiem asset");
        assert!(js.contains("void checkAssets()"), "chua goi tu kiem khi vao buoc 2");
        assert!(!h.contains("id=\"mcheck\""), "con nut Check Asset thu cong");
        assert!(
            js.contains("$('cf1').checked && $('cf2').checked"),
            "buoc 3 phai can du ca hai o"
        );
        // `CH-1244`: doi dia/tuy chon phai bo tick + xoa xac nhan cu.
        assert!(js.contains("function invalidateConfirm"), "thieu vo hieu xac nhan");
        assert!(js.contains("confirmKey !== currentConfirmKey()"), "thieu khoa xac nhan theo dia+tuy chon");
        assert!(h.contains("id=\"acct-panel\""), "thieu menu Account tren topbar");
        assert!(!h.contains("<details class=\"acct\""), "con khoi Account mo rong o buoc 4");
        assert!(
            (1..=4).all(|n| h.contains(&format!("id=\"s{n}\""))),
            "thieu pane s1..s4"
        );
    }

    #[test]
    fn index_html_has_media_card() {
        // Media DA ARCH (OD-169): nguoi dung chi chon ARCH; target suy ra la
        // UEFI+SB de grub.cfg re nhanh Luc CHAY (Legacy/UEFI x SB On/Off).
        let h = index_html();
        let js = app_js();
        assert!(h.contains("id=\"march\""), "thieu chon kien truc media");
        assert!(!h.contains("id=\"mtarget\""), "khong duoc bat chon target");
        assert!(!h.contains("id=\"mcheck\""), "nut Check Asset da bo khoi HTML");
        assert!(
            h.contains("data-i18n=\"step_media\""),
            "thieu ten buoc media"
        );
        assert!(js.contains("/api/media/targets"), "thieu loi goi targets");
        assert!(
            js.contains("/api/media/assets?target="),
            "thieu loi goi assets"
        );
        assert!(js.contains("targetFor(S.arch)"), "thieu suy target tu arch");
        // Chi mot dong ket luan, khong con cau huong dan roi rac.
        assert!(!h.contains("media_hint"), "con cau hint roi rac");
    }

    // ─────────────── Tiến trình job (OD-014, Module B) ───────────────

    fn poll_until_done(v: &mut HttpView<Fake>) -> Value {
        let bat = std::time::Instant::now();
        loop {
            let r = v.handle(&req("GET", "/api/job", ""));
            assert_eq!(r.status, 200);
            let j = body_json(&r);
            let st = j["job"]["state"].as_str().unwrap_or("");
            if st != "running" && st != "queued" {
                return j;
            }
            assert!(
                bat.elapsed() < std::time::Duration::from_secs(5),
                "job khong ket thuc: {j}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn job_status_before_start_is_null_and_no_secret() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/job", ""));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["job"], Value::Null);
        assert!(!r.body.windows(4).any(|w| w == b"ptid"));
    }

    #[test]
    fn job_cancel_before_start_is_ok_null() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("POST", "/api/job/cancel", ""));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["job"], Value::Null);
    }

    #[test]
    fn job_start_cay_without_assets_dir_is_400() {
        let mut v = view(Fake::default());
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"cay-file","target":"x86_64-uefi-sb"}"#,
        ));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "assets_dir_not_set");
    }

    #[test]
    fn job_start_cay_missing_or_bad_target_is_400() {
        let mut v = view(Fake::default()).with_assets_dir(std::env::temp_dir());
        let r = v.handle(&req("POST", "/api/job/start", r#"{"mode":"cay-file"}"#));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "missing_target");
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"cay-file","target":"x86_64-uefi"}"#,
        ));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "bad_target");
    }

    /// `OD-190`: `.iso` iPXE KHÔNG còn bắt buộc ⇒ `job/start` KHÔNG trả
    /// `no_iso` nữa (đường mediabuild dùng ipxe.lkrn/shim trực tiếp). Thư mục
    /// asset tạm trống ⇒ job vẫn nhận (rồi lỗi thiếu asset khi dựng, KHÔNG phải
    /// `no_iso`). Kiểm: status != 400, error != no_iso.
    #[test]
    fn job_start_cay_no_longer_requires_iso() {
        let mut v = view(fake_with_child()).with_assets_dir(std::env::temp_dir());
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"cay-file","target":"x86_64-uefi-sb"}"#,
        ));
        assert_ne!(r.status, 400, "{}", String::from_utf8_lossy(&r.body));
        let j = body_json(&r);
        assert_ne!(j.get("error").and_then(Value::as_str), Some("no_iso"));
    }

    /// Nguồn file lỗi (ISO không tồn tại) ⇒ job `error`; route still trả 200
    /// ngay rồi GUI poll thấy lỗi. Chứng minh dây start→poll chạy thật.
    #[test]
    fn job_start_cay_bad_iso_ends_in_error_state() {
        let mut v = view(fake_with_child())
            .with_assets_dir(std::env::temp_dir())
            .with_media_isos(vec![std::env::temp_dir().join("khong-co-iso-nay.iso")]);
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"cay-file","target":"x86_64-uefi-sb"}"#,
        ));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert_eq!(j["job"]["stage"], "BuildMedia");
        let j = poll_until_done(&mut v);
        assert_eq!(j["job"]["state"], "error");
        assert!(j["job"]["error"].as_str().unwrap_or("").contains("iso"));
        assert_eq!(j["job"]["stage"], "BuildMedia");
    }

    #[test]
    fn job_start_ghi_dia_without_selection_is_409() {
        let mut v = view_with(StaticSource(vec![]));
        let r = v.handle(&req("POST", "/api/job/start", r#"{"mode":"ghi-dia"}"#));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "wrong_state");
    }

    #[test]
    fn job_start_ghi_dia_without_confirm_is_409() {
        let dev = snap("sdb", false, TableKind::Mbr, mbr_full());
        let mut v = view_with(StaticSource(vec![dev]));
        v.handle(&req("POST", "/api/device/select", r#"{"id":"sdb"}"#));
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"ghi-dia","confirmations":1}"#,
        ));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "insufficient_confirmations");
    }

    #[test]
    fn job_start_ghi_dia_system_disk_without_volume_is_409() {
        // Khong co volume da gan ⇒ `Sidecar` khong co dich ⇒ tu choi, khong spawn.
        let sys = snap("sda", true, TableKind::Mbr, mbr_full());
        let mut v = view_with(StaticSource(vec![sys]));
        v.selected = Some("sda".into());
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"ghi-dia","confirmations":0}"#,
        ));
        assert_eq!(r.status, 409);
        assert!(v.flow.snapshot().is_none(), "khong duoc spawn job");
    }

    /// `CH-1239`: ghi ke len dia he thong qua HTTP chi qua duoc khi co co
    /// xac nhan TUONG MINH; thieu co (ke ca khi `selected` bi dat tay) van
    /// bi tu choi dung nhu truoc; co co thi di tiep qua cong nay (test nay
    /// dung o cong tiep theo: thieu target ⇒ 400, khong spawn).
    #[test]
    /// `CH-1310`: ghi ké lên đĩa hệ thống tự nhận diện cấu trúc — trường
    /// `table` gửi lên (kể cả rác) bị bỏ qua, không còn `bad_table`.
    #[test]
    fn job_start_sidecar_ignores_submitted_table() {
        let mut sys = snap(
            "sda",
            true,
            TableKind::Gpt { entries: 128 },
            vec![ExistingPartition {
                offset: 0,
                size: 512 * 1024 * 1024,
                index: 0,
                kind: crate::assess::PartKind::Esp,
                active: false,
            }],
        );
        sys.mounted = vec![MountedVolume {
            offset: 0,
            mount: r"S:\\".into(),
            free_bytes: 512 * 1024 * 1024,
            label: String::new(),
        }];
        let mut v = view_with(StaticSource(vec![sys]));
        v.selected = Some("sda".into());
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"ghi-dia","confirmations":2,"allow_system_disk_sidecar":true,"table":"banana"}"#,
        ));
        // Qua duoc cong cau truc (khong phai bad_table), dung o cong target.
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "missing_target");
        assert!(v.flow.snapshot().is_none(), "khong duoc spawn job");
    }

    #[test]
    fn job_start_system_disk_needs_explicit_allow_flag() {
        // `CH-1307`: UEFI chi ghi ke len ESP (FAT) — fixture phai co ESP.
        let mut sys = snap(
            "sda",
            true,
            TableKind::Mbr,
            vec![ExistingPartition {
                offset: 0,
                size: 512 * 1024 * 1024,
                index: 0,
                kind: crate::assess::PartKind::Esp,
                active: false,
            }],
        );
        sys.mounted = vec![MountedVolume { offset: 0,
            mount: r"S:\\".into(),
            free_bytes: 512 * 1024 * 1024,
            label: String::new(),
        }];
        let mut v = view_with(StaticSource(vec![sys]));
        v.selected = Some("sda".into()); // dat tay, bo qua cong chon
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"ghi-dia","confirmations":2}"#,
        ));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "system_disk_sidecar_not_allowed");
        assert!(v.flow.snapshot().is_none(), "khong duoc spawn job");

        // Co co tuong minh ⇒ qua duoc cong nay, rot o cong target (fixture
        // khong dat --assets-dir/target) chu khong con bi chan sidecar.
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"ghi-dia","confirmations":2,"allow_system_disk_sidecar":true}"#,
        ));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "missing_target");
        assert!(v.flow.snapshot().is_none(), "khong duoc spawn job");
    }

    #[test]
    fn job_start_ghi_dia_missing_target_is_400() {
        let dev = snap("sdb", false, TableKind::Mbr, mbr_full());
        let mut v = view_with(StaticSource(vec![dev]));
        v.handle(&req("POST", "/api/device/select", r#"{"id":"sdb"}"#));
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"ghi-dia","confirmations":2}"#,
        ));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "missing_target");
    }

    #[test]
    fn job_start_ghi_dia_no_assets_dir_is_400() {
        let dev = snap("sdb", false, TableKind::Mbr, mbr_full());
        let mut v = view_with(StaticSource(vec![dev]));
        v.handle(&req("POST", "/api/device/select", r#"{"id":"sdb"}"#));
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"ghi-dia","confirmations":2,"target":"x86_64-uefi-sb"}"#,
        ));
        assert_eq!(r.status, 400);
        assert_eq!(body_json(&r)["error"], "assets_dir_not_set");
    }

    /// `CH-1251`: chọn USB (removable) thì `cay-file` phải bị TỪ CHỐI — đây là
    /// lỗi owner báo ("tạo USB boot" chỉ dựng cây trong `.run-out`, không chạm
    /// USB). Fail-closed: `cay-file` (kể cả thiếu `mode`) không được spawn job.
    #[test]
    fn job_start_cay_file_refused_when_removable_drive_selected() {
        let dev = snap("sdb", false, TableKind::Mbr, mbr_full());
        let mut v = view_with(StaticSource(vec![dev])).with_assets_dir(std::env::temp_dir());
        let r = v.handle(&req("POST", "/api/device/select", r#"{"id":"sdb"}"#));
        assert_eq!(r.status, 200);
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"cay-file","target":"x86_64-uefi-sb"}"#,
        ));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "wrong_destination");
        assert!(v.flow.snapshot().is_none(), "khong duoc spawn job");
        // Thieu `mode` cung mac dinh `cay-file` ⇒ van bi chan (fail-closed).
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"target":"x86_64-uefi-sb"}"#,
        ));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "wrong_destination");
        assert!(v.flow.snapshot().is_none(), "khong duoc spawn job");
        // Duong `ghi-dia` da co test rieng (`job_start_ghi_dia_*`): cong dich
        // chi chan `cay-file`, khong chan ghi that.
    }

    #[test]
    fn job_start_ghi_dia_no_longer_requires_iso() {
        let dev = snap("sdb", false, TableKind::Mbr, mbr_full());
        let mut v = view_with(StaticSource(vec![dev])).with_assets_dir(std::env::temp_dir());
        // `CH-1245`: dang nhap truoc de job/start tu tao duoc child token.
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        v.handle(&req("POST", "/api/device/select", r#"{"id":"sdb"}"#));
        let r = v.handle(&req(
            "POST",
            "/api/job/start",
            r#"{"mode":"ghi-dia","confirmations":2,"target":"x86_64-uefi-sb"}"#,
        ));
        // `OD-190`: `.iso` khong con bat buoc ⇒ khong con `no_iso` 400.
        assert_ne!(r.status, 400, "{}", String::from_utf8_lossy(&r.body));
        assert_ne!(
            body_json(&r).get("error").and_then(Value::as_str),
            Some("no_iso")
        );
    }

    #[test]
    fn job_routes_enforce_csrf() {
        let mut v = view(Fake::default());
        let r = v.handle(&req_h(
            "GET",
            "/api/job",
            "",
            &[("host", "127.0.0.1:18766")],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "csrf");
        let r = v.handle(&req_h(
            "POST",
            "/api/job/start",
            "{}",
            &[("host", "127.0.0.1:18766")],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "csrf");
        let r = v.handle(&req_h(
            "GET",
            "/api/job/stream",
            "",
            &[("host", "127.0.0.1:18766")],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "csrf");
    }

    #[test]
    fn job_stream_is_one_shot_sse_snapshot() {
        // U4: `GET /api/job/stream` phát MỘT sự kiện `data:` + `retry` rồi
        // đóng (owner chốt one-shot, giữ CSRF).
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/job/stream", ""));
        assert_eq!(r.status, 200);
        assert_eq!(r.content_type, "text/event-stream; charset=utf-8");
        let body = String::from_utf8(r.body).unwrap();
        assert!(body.starts_with("retry: 500\n\n"), "thieu retry: {body}");
        let data = body
            .lines()
            .find_map(|l| l.strip_prefix("data: "))
            .expect("thieu su kien data:");
        let j: Value = serde_json::from_str(data).unwrap();
        assert!(j.get("job").is_some(), "snapshot phai co khoa job");
        assert!(j.get("log").is_some(), "snapshot phai co log phien");
    }

    #[test]
    fn index_html_has_job_progress_card() {
        let h = index_html();
        let js = app_js();
        assert!(h.contains("id=\"jstart\""), "thieu nut bat dau job");
        assert!(h.contains("id=\"jcancel\""), "thieu nut huy job");
        // `CH-1244`: chua chay job thi nut Huy phai disabled san trong HTML.
        assert!(h.contains("data-i18n=\"btn_job_cancel\" disabled"), "nut Huy chua disabled mac dinh");
        // `CH-1293`: nut Cancel doi thanh Stop va enable khi job `queued`/`running`;
        // khoa moi dieu khien khac (tru Stop + doi ngon ngu).
        assert!(js.contains("function jobActive"), "thieu jobActive");
        assert!(js.contains("t('btn_job_stop')"), "thieu nhan Stop");
        assert!(js.contains("setControlsLocked"), "thieu khoa dieu khien");
        assert!(
            js.contains("job.state === 'queued' || job.state === 'running'"),
            "job queued phai duoc coi la dang chay"
        );
        assert!(h.contains("id=\"jbar\""), "thieu thanh tien trinh");
        assert!(h.contains("id=\"jtext\""), "thieu text tien trinh");
        assert!(
            h.contains("id=\"jlog\" class=\"log\" hidden"),
            "khung log phai an khi chua co log"
        );
        // `CH-1428`: khung log nam ngoai cac pane (sau stage, truoc footer) de
        // sau khi tao xong van thay o buoc 1/2/3, khong chi o buoc 4.
        let log_pos = h
            .find("id=\"jlog\" class=\"log\" hidden")
            .expect("thieu khung log");
        assert!(
            log_pos > h.find("</section>").expect("thieu dong stage"),
            "khung log phai nam ngoai stage/pane"
        );
        assert!(
            log_pos < h.find("<footer class=\"foot\">").expect("thieu footer"),
            "khung log phai nam truoc footer"
        );
        assert!(js.contains("function applyJobPayload"), "thieu applyJobPayload");
        assert!(js.contains("lastLog"), "thieu log phien o client");
        assert!(
            js.contains("logEl.hidden = lines.length === 0"),
            "khung log phai an khi rong"
        );
        assert!(
            js.contains("classList.toggle('has-log'"),
            "pane phai nhuong cho cho khung log khi hien"
        );
        assert!(js.contains("/api/job/start"), "thieu loi goi start");
        assert!(js.contains("/api/job/cancel"), "thieu loi goi cancel");
        assert!(js.contains("/api/job/stream"), "thieu loi goi stream SSE");
        assert!(
            !js.contains("setInterval(pollJob"),
            "van con polling setInterval cu"
        );
        assert!(
            h.contains("data-i18n=\"step_build\""),
            "thieu ten buoc build"
        );
        // Trang thai gon (khong lap stage/state/detail), log chi tiet, khoi phuc
        // job sau F5, va tu lam moi danh sach thiet bi dinh ky.
        assert!(js.contains("function jobStatusText"), "thieu jobStatusText");
        assert!(js.contains("function restoreJobSnapshot"), "thieu restoreJobSnapshot");
        assert!(js.contains("j('GET', '/api/job')"), "thieu loi goi /api/job");
        assert!(js.contains("function resetWizardAfterDone"), "thieu reset wizard khi job xong");
        assert!(js.contains("j('POST', '/api/device/reset'"), "thieu loi goi reset");
        assert!(js.contains("function startDevPoll"), "thieu polling thiet bi");
        assert!(js.contains("function stopDevPoll"), "thieu dung polling thiet bi");
        assert!(js.contains("visibilitychange"), "thieu visibilitychange");
        assert!(
            js.contains("await loadDevices({ silent: true })"),
            "poll thiet bi phai chay nen (silent)"
        );
        assert!(js.contains("logEl.scrollTop = logEl.scrollHeight"), "log phai cuon xuong cuoi");
    }

    #[test]
    fn index_html_has_finish_toast_bottom_right_auto_dismiss() {
        let h = index_html();
        let js = app_js();
        let css = APP_CSS;
        let stack = "id=\"toast-stack\" class=\"toast-stack\"";
        assert!(h.contains(stack), "thieu khay toast");
        assert!(
            h.find(stack).unwrap() > h.find("</main>").unwrap(),
            "khay toast phai nam ngoai #main de hien o moi man hinh"
        );
        assert!(js.contains("function showToast"), "thieu showToast");
        assert!(js.contains("const TOAST_MS = 5000"), "toast phai tu an sau 5 giay");
        assert!(
            js.contains("setTimeout(() => dismissToast(el), TOAST_MS)"),
            "thieu hen gio tu an"
        );
        assert!(js.contains("showToast('success', 'toast_media_done')"), "thieu toast thanh cong");
        assert!(js.contains("showToast('error', 'toast_media_error')"), "thieu toast loi");
        assert!(js.contains("showToast('warn', 'toast_media_warn')"), "thieu toast canh bao");
        assert!(js.contains("el.setAttribute('role', 'alert')"), "toast loi phai role=alert");
        assert!(
            js.contains("el.setAttribute('role', 'status')"),
            "toast thanh cong/canh bao phai role=status"
        );
        assert!(js.contains("toast_close"), "thieu nut dong toast");
        assert!(
            css.contains(".toast-stack { position: fixed; right: 16px; bottom: 16px;"),
            "khay toast phai neo goc phai duoi trinh duyet"
        );
        assert!(
            css.contains(".toast--success { border-left-color: var(--done); background: var(--done-soft); color: var(--done); }"),
            "thieu toast xanh"
        );
        assert!(
            css.contains(".toast--error { border-left-color: var(--danger); background: var(--danger-soft); color: var(--danger); }"),
            "thieu toast do"
        );
        assert!(
            css.contains(".toast--warn { border-left-color: var(--warn); background: var(--warn-soft); color: var(--warn); }"),
            "thieu toast vang"
        );
    }

    #[test]
    fn finish_toast_i18n_keys_present_in_all_langs() {
        for k in ["toast_media_done", "toast_media_error", "toast_media_warn", "toast_close"] {
            for lang in ["en", "cn", "vi"] {
                let v = i18n::locale_json(lang).unwrap();
                assert!(v.contains(&format!("\"{k}\"")), "{lang}:{k} thieu");
            }
        }
    }

    // ---- OD-190: man hinh dang nhap ----

    /// HTML phai co man hinh dang nhap: 2 tab, o parent token type=password,
    /// toggle luu MAC DINH khong tick, canh bao ghi dia an.
    #[test]
    fn index_html_has_login_screen_with_password_token_and_off_toggle() {
        let h = index_html();
        assert!(h.contains("id=\"auth\""), "thieu man hinh dang nhap");
        assert!(
            h.contains("id=\"tab-acc\"") && h.contains("id=\"tab-tok\""),
            "thieu 2 tab"
        );
        assert!(
            h.contains("id=\"auth-tok\" type=\"password\""),
            "parent token phai type=password"
        );
        assert!(
            h.contains("id=\"auth-pw\" type=\"password\""),
            "password phai type=password"
        );
        // toggle MAC DINH TAT: khong co 'checked' tren input#auth-save.
        assert!(h.contains("id=\"auth-save\""), "thieu toggle luu");
        assert!(
            !h.contains("id=\"auth-save\" checked"),
            "toggle luu phai MAC DINH TAT"
        );
        assert!(
            !h.contains("auth-save\" checked"),
            "toggle luu phai MAC DINH TAT"
        );
        // canh bao ghi dia (an mac dinh):
        assert!(h.contains("id=\"auth-warn\""), "thieu canh bao ghi dia");
        assert!(
            h.contains("auth-warn\" class=\"msg msg-warn\" hidden")
                || h.contains("auth-warn\" class=\"msg msg-warn\" hidden"),
            "canh bao phai an mac dinh"
        );
        // wizard an mac dinh (hien sau khi configured):
        assert!(
            h.contains("id=\"main\" class=\"wizard\" hidden"),
            "wizard phai an mac dinh"
        );
        // `CH-1428`: bam dang nhap co phan hoi (spinner + chu dang nhap) va
        // khoa nut/input trong luc cho SaaS de khong gui trung request.
        let js = app_js();
        let css = APP_CSS;
        assert!(
            js.contains("function setAuthBusy") || js.contains("const setAuthBusy"),
            "thieu trang thai ban khi dang nhap"
        );
        assert!(
            js.contains("btn_login_pending"),
            "nut dang nhap phai doi chu khi dang cho"
        );
        assert!(
            js.contains("is-loading"),
            "nut dang nhap phai co hieu ung dang xu ly"
        );
        assert!(
            js.contains("if (authBusy) return;"),
            "phai chan submit lap khi request dang chay"
        );
        assert!(css.contains(".btn.is-loading::before"), "thieu spinner CSS");
        assert!(css.contains(".btn:active:not(:disabled)"), "thieu phan hoi khi nhan nut");
    }

    /// Moi chuoi OD-190 phai co du en/cn/vi (khong ro ngon ngu).
    #[test]
    fn od190_i18n_keys_present_in_all_langs() {
        for k in [
            "auth_title",
            "auth_tab_account",
            "auth_tab_token",
            "auth_parent_token",
            "auth_save_label",
            "auth_save_hint",
            "auth_save_warn",
            "btn_signout",
            "btn_login_pending",
            // `CH-1245`: dropdown child token buoc 4 + hoi xoa phien khi dang xuat.
            "child_token_label",
            "child_token_new",
            "child_bound",
            // `CH-1248`: nhan xac nhan theo loai thiet bi (USB toan bo bi
            // dinh dang lai; o dia noi bo khong chua du lieu can).
            "confirm1_usb",
            "confirm2_usb",
            "confirm2_hdd",
            "signout_forget_confirm",
            "err_child_token_unavailable",
            // `CH-1293`: nhan Stop + thong bao token cu thieu secret + loi
            // khong bao gio rong.
            "btn_job_stop",
            "job_starting",
            "job_stopping",
            "child_token_no_secret",
            "child_token_some_unavailable",
            "err_unknown",
            "err_network",
        ] {
            for lang in ["en", "cn", "vi"] {
                let v = i18n::locale_json(lang).unwrap();
                assert!(v.contains(&format!("\"{k}\"")), "{lang}:{k} thieu");
            }
        }
    }

    /// `CH-1380`: moi chuoi cua tab Remote / 2 tab cap cao phai co du
    /// en/cn/vi (khong ro ngon ngu khi doi ngon ngu).
    #[test]
    fn ch1380_remote_i18n_keys_present_in_all_langs() {
        for k in [
            "apptab_create_hint",
            "apptab_remote_hint",
            "remote_title",
            "remote_intro",
            "remote_refresh",
            "remote_connected",
            "remote_not_ready",
            "remote_offline",
            "remote_total",
            "remote_updated",
            "remote_empty",
            "remote_empty_hint",
            "remote_last_seen",
            "remote_never_seen",
            "remote_status_revoked",
            "remote_connect",
            "remote_connecting",
            "remote_connect_no_url",
            "remote_waiting_consent",
        ] {
            for lang in ["en", "cn", "vi"] {
                let v = i18n::locale_json(lang).unwrap();
                assert!(v.contains(&format!("\"{k}\"")), "{lang}:{k} thieu");
            }
        }
    }

    // ---- OD-190: phien luu ----

    /// `OD-190`: `GET /api/session` luôn trả schema `save_enabled` (không lộ
    /// blob/token), kể cả khi chưa có phiên lưu.
    #[test]
    fn session_status_has_schema_and_no_secret() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("GET", "/api/session", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert!(j.get("save_enabled").is_some(), "{j}");
        // Không có trường nào lộ token/blob.
        let s = String::from_utf8_lossy(&r.body);
        assert!(!s.contains("blob"), "khong duoc lo blob: {s}");
        assert!(!s.contains("PARENT"), "khong duoc lo raw token: {s}");
    }

    /// `OD-190`: save=true khi CHƯA đăng nhập ⇒ `409`, và cờ `save_enabled`
    /// phải tự về false (không giả vờ đã lưu).
    #[test]
    fn session_save_without_auth_is_409_and_clears_flag() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("POST", "/api/session/save", "{\"save\":true}"));
        assert_eq!(r.status, 409, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(body_json(&r)["error"], "not_authenticated");
        let r2 = v.handle(&req("GET", "/api/session", ""));
        assert_eq!(body_json(&r2)["save_enabled"], false);
    }

    /// `CH-1245`: `GET /api/auth/child-tokens` trả danh sách (kèm bind +
    /// cờ secret cục bộ) và cập nhật quota cho `/api/status`.
    #[test]
    fn child_tokens_route_lists_with_bound_and_quota() {
        let f = Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            list: Some(Ok(ChildTokenList {
                tokens: vec![
                    ChildTokenInfo {
                        id: "cid1".into(),
                        label: "USB khach A".into(),
                        status: "active".into(),
                        bound: true,
                        bound_at: "2026-12-01T00:00:00Z".into(),
                        created_at: "2026-11-01T00:00:00Z".into(),
                        last_seen_at: String::new(),
                        // `CH-1249`: secret khoi phuc duoc tu SaaS — handler
                        // nap vao kho may nhung KHONG dua xuong browser.
                        token: Some(Secret::new("cid1.csecret1")),
                    },
                    ChildTokenInfo {
                        id: "cid2".into(),
                        label: String::new(),
                        status: "active".into(),
                        bound: false,
                        bound_at: String::new(),
                        created_at: "2026-12-01T00:00:00Z".into(),
                        last_seen_at: String::new(),
                        token: None,
                    },
                ],
                quota: Some(Quota {
                    used: 2,
                    limit: 20,
                    remaining: 18,
                }),
                connector: None,
            })),
            ..Fake::default()
        };
        let mut v = view(f);
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let r = v.handle(&req("GET", "/api/auth/child-tokens", ""));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let j = body_json(&r);
        assert_eq!(j["child_tokens"][0]["id"], "cid1");
        assert_eq!(j["child_tokens"][0]["bound"], true);
        assert_eq!(j["child_tokens"][1]["bound"], false);
        // `CH-1248`: khong con co has_local_secret; `CH-1293`: co `reusable`
        // (secret co trong kho may hoac SaaS tra kem ⇒ dung lai duoc; token cu
        // chi con hash phia SaaS bi danh dau khong dung lai duoc).
        assert!(j["child_tokens"][0].get("has_local_secret").is_none());
        assert_eq!(j["child_tokens"][0]["reusable"], true);
        assert_eq!(j["child_tokens"][1]["reusable"], false);
        assert_eq!(j["quota"]["remaining"], 18);
        // Khong lo secret nao trong response (parent token + child secret
        // `CH-1249` deu khong xuong browser).
        let raw_body = String::from_utf8_lossy(&r.body);
        assert!(!raw_body.contains("ptsecret"));
        assert!(!raw_body.contains("csecret1"), "child secret khong duoc xuong browser");
        assert!(j["child_tokens"][0].get("child_token").is_none());
        // Quota da cap nhat vao snapshot de menu Account hien so con lai.
        let st = body_json(&v.handle(&req("GET", "/api/status", "")));
        assert_eq!(st["quota"]["remaining"], 18);
    }

    /// `CH-1390`/`CH-1401`: `POST /api/auth/vnc-ticket` goi binary phia
    /// server va tra URL viewer tuyet doi tren origin binary (engine gan
    /// origin discovery vao duong `/viewer/<token>` binary cap) — ticket
    /// bridge, parent token va MAC KHONG xuong browser; thieu
    /// `child_token_id` bi chan 400 truoc khi goi engine.
    #[test]
    fn vnc_ticket_route_returns_viewer_url_without_ticket() {
        let f = Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            list: Some(Ok(ChildTokenList {
                tokens: vec![],
                quota: None,
                connector: Some(crate::saas::ConnectorInfo {
                    id: "conn-1".into(),
                    host: "165.140.240.233".into(),
                    port: 443,
                }),
            })),
            vnc: Some(Ok(crate::saas::BinaryVncOpen {
                status: "allowed".into(),
                viewer_url: "/viewer/viewer-token-abc".into(),
                viewer_token: Secret::new("viewer-token-abc"),
                expires_in: 120,
                child_token_id: "cid1".into(),
            })),
            ..Fake::default()
        };
        let mut v = view(f);
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let bad = v.handle(&req("POST", "/api/auth/vnc-ticket", "{}"));
        assert_eq!(bad.status, 400, "{}", String::from_utf8_lossy(&bad.body));
        let r = v.handle(&req(
            "POST",
            "/api/auth/vnc-ticket",
            r#"{"child_token_id":"cid1"}"#,
        ));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let raw = String::from_utf8_lossy(&r.body);
        assert!(!raw.contains("ptsecret"), "parent token khong duoc xuong browser");
        assert!(!raw.contains("ticket-mot-lan"), "bridge ticket khong duoc xuong browser");
        assert!(!raw.to_lowercase().contains("0-0c-29"), "MAC khong duoc xuong browser");
        let j = body_json(&r);
        assert_eq!(j["child_token_id"], "cid1");
        assert_eq!(j["expires_in"], 120);
        assert_eq!(j["status"], "allowed");
        let url = j["viewer_url"].as_str().expect("co viewer_url");
        assert_eq!(
            url, "https://165.140.240.233/viewer/viewer-token-abc",
            "viewer_url phai la URL tuyet doi tren origin binary (discovery): {url}"
        );
        // `CH-1400`: chua co consent thi khong co viewer_url de mo som.
        let mut v2 = view(Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            list: Some(Ok(ChildTokenList {
                tokens: vec![],
                quota: None,
                connector: Some(crate::saas::ConnectorInfo {
                    id: "conn-1".into(),
                    host: "165.140.240.233".into(),
                    port: 443,
                }),
            })),
            vnc: Some(Ok(crate::saas::BinaryVncOpen {
                status: "consent_pending".into(),
                viewer_url: String::new(),
                viewer_token: Secret::new(""),
                expires_in: 0,
                child_token_id: "cid1".into(),
            })),
            ..Fake::default()
        });
        v2.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let rp = v2.handle(&req(
            "POST",
            "/api/auth/vnc-ticket",
            r#"{"child_token_id":"cid1"}"#,
        ));
        assert_eq!(rp.status, 200, "{}", String::from_utf8_lossy(&rp.body));
        let jp = body_json(&rp);
        assert_eq!(jp["status"], "consent_pending");
        assert!(jp.get("viewer_url").is_none(), "chua consent khong duoc co viewer_url: {jp}");
        assert!(!String::from_utf8_lossy(&rp.body).contains("ptsecret"));
    }

    /// `CH-1384`: `child-tokens` hợp nhất trạng thái online từ binary
    /// (connector discovery) — `online`/`last_seen_at` của binary thắng giá
    /// trị SaaS; binary chết thì giữ nguyên listing (fallback êm).
    #[test]
    fn child_tokens_route_merges_binary_presence() {
        let f = Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            list: Some(Ok(ChildTokenList {
                tokens: vec![ChildTokenInfo {
                    id: "cid1".into(),
                    label: "May A".into(),
                    status: "active".into(),
                    bound: true,
                    bound_at: "2026-12-01T00:00:00Z".into(),
                    created_at: "2026-11-01T00:00:00Z".into(),
                    last_seen_at: String::new(),
                    token: None,
                }],
                quota: None,
                connector: Some(crate::saas::ConnectorInfo {
                    id: "conn-1".into(),
                    host: "203.0.113.10".into(),
                    port: 443,
                }),
            })),
            presence: Some(Ok(vec![crate::saas::ChildPresence {
                child_token_id: "cid1".into(),
                online: true,
                remote_ready: false,
                last_seen_at: "2027-01-18T10:00:00Z".into(),
            }])),
            ..Fake::default()
        };
        let mut v = view(f);
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let r = v.handle(&req("GET", "/api/auth/child-tokens", ""));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let j = body_json(&r);
        assert_eq!(j["child_tokens"][0]["online"], true);
        // `CH-1431`: online khong keo theo remote_ready (nut Connect khoa).
        assert_eq!(j["child_tokens"][0]["remote_ready"], false);
        assert_eq!(j["child_tokens"][0]["last_seen_at"], "2027-01-18T10:00:00Z");
    }

    /// `CH-1385`: 401 từ SaaS (token bị xoay ở máy khác) -> engine tự đăng
    /// xuất + handler xoá file phiên đã lưu; trạng thái về `idle` để GUI
    /// hiện wizard đăng nhập. `LOCALAPPDATA` trỏ vào thư mục tạm riêng của
    /// test để không chạm phiên thật trên máy chạy test.
    #[test]
    fn child_tokens_401_kicks_session_and_deletes_saved_file() {
        let dir = std::env::temp_dir().join(format!(
            "sezoy-creator-kick-test-{}",
            std::process::id()
        ));
        let sess_dir = dir.join("sezoy-creator");
        std::fs::create_dir_all(&sess_dir).unwrap();
        let sess_file = sess_dir.join(crate::session::TEN_FILE);
        std::fs::write(&sess_file, b"dummy").unwrap();
        let prev = std::env::var_os("LOCALAPPDATA");
        std::env::set_var("LOCALAPPDATA", &dir);
        let f = Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            list: Some(Err(SaasError::Http {
                status: 401,
                code: "invalid_token".into(),
            })),
            ..Fake::default()
        };
        let mut v = view(f);
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let r = v.handle(&req("GET", "/api/auth/child-tokens", ""));
        match &prev {
            Some(val) => std::env::set_var("LOCALAPPDATA", val),
            None => std::env::remove_var("LOCALAPPDATA"),
        }
        assert_eq!(r.status, 401, "{}", String::from_utf8_lossy(&r.body));
        assert!(!sess_file.exists(), "file phien phai bi xoa khi bi da");
        let st = body_json(&v.handle(&req("GET", "/api/status", "")));
        assert_eq!(st["state"], "idle");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `CH-1245`: đăng xuất xoá token trong engine — sau đó đổi child token
    /// phải bị từ chối `wrong_state` (trước đây engine vẫn giữ parent token
    /// nên "đăng xuất" không có tác dụng).
    #[test]
    fn signout_clears_engine_state() {
        let f = Fake {
            login: Some(Ok(Secret::new("ptid.ptsecret"))),
            ..Fake::default()
        };
        let mut v = view(f);
        v.handle(&req(
            "POST",
            "/api/auth/login",
            r#"{"account":"a","password":"p"}"#,
        ));
        let r = v.handle(&req(
            "POST",
            "/api/auth/signout",
            r#"{"forget_save":false}"#,
        ));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(body_json(&r)["state"], "idle");
        let r = v.handle(&req("POST", "/api/auth/child", "{}"));
        assert_eq!(r.status, 409);
        assert_eq!(body_json(&r)["error"], "wrong_state");
    }

    /// `OD-190`: save=false ⇒ xoá file phiên, luôn 200 (không lỗi nếu thiếu file).
    #[test]
    fn session_save_off_is_ok_and_zeroes_flag() {
        let mut v = view(Fake::default());
        let r = v.handle(&req("POST", "/api/session/save", "{\"save\":false}"));
        assert_eq!(r.status, 200);
        assert_eq!(body_json(&r)["save_enabled"], false);
    }

    /// `OD-190`: route phiên vẫn bắt buộc CSRF như mọi `/api/*`.
    #[test]
    fn session_routes_enforce_csrf() {
        let mut v = view(Fake::default());
        let r = v.handle(&req_h(
            "GET",
            "/api/session",
            "",
            &[("host", "127.0.0.1:18766")],
        ));
        assert_eq!(r.status, 403);
        assert_eq!(body_json(&r)["error"], "csrf");
    }

    // --- U3/U4 (`CH-1264`): quyet dinh token theo dia dich ---

    fn stored(id: &str, dich: Option<&str>, bound_at: &str, status: &str) -> crate::childtokens::StoredChild {
        crate::childtokens::StoredChild {
            id: id.into(),
            label: String::new(),
            token: format!("{id}.secret"),
            target: dich.map(str::to_string),
            bound_at: bound_at.into(),
            status: status.into(),
        }
    }

    #[test]
    fn token_cua_dia_duoc_dung_lai_mac_dinh_khong_mint_moi() {
        // Ghi dia lan 2 vao dung dia cu: dung lai token da gan, khong xin
        // SaaS cap moi (tron quota + phinh kho nhu hanh vi cu).
        let cua_dia = stored("cid1", Some("USB-001"), "", "active");
        assert_eq!(
            quyet_dinh_token("new", Some("USB-001"), Some(&cua_dia), None),
            QuyetDinhToken::DungLaiCuaDia
        );
        // Token cua dia da bind (da boot tren may dich) van dung lai cho
        // dung dia do.
        let da_bind = stored("cid1", Some("USB-001"), "2026-12-01T00:00:00Z", "active");
        assert_eq!(
            quyet_dinh_token("", Some("USB-001"), Some(&da_bind), None),
            QuyetDinhToken::DungLaiCuaDia
        );
    }

    #[test]
    fn chua_co_token_cho_dia_thi_xin_cap_moi() {
        assert_eq!(
            quyet_dinh_token("new", Some("USB-002"), None, None),
            QuyetDinhToken::XinCapMoi
        );
        // Token cua dia da bi thu hoi -> xin cap moi thay vi dung lai.
        let revoked = stored("cid1", Some("USB-001"), "", "revoked");
        assert_eq!(
            quyet_dinh_token("new", Some("USB-001"), Some(&revoked), None),
            QuyetDinhToken::XinCapMoi
        );
        // Cay portable (khong dia dich): giu hanh vi cu — xin cap moi.
        let bat_ky = stored("cid1", Some("USB-001"), "", "active");
        assert_eq!(
            quyet_dinh_token("new", None, Some(&bat_ky), None),
            QuyetDinhToken::XinCapMoi
        );
    }

    #[test]
    fn chon_tay_o_step4_luon_dung_lai_token_ke_ca_da_bind() {
        // Ghi lai cho thiet bi cu (owner): cai lai Windows xoa phan vung
        // boot, USB hong/mat — ky thuat vien chon tay dung child token cu
        // (da `bound_at`) o STEP 4 de ghi lai cho may da bind. Creator
        // offline khong kiem duoc bo mach dich nen chon tay luon duoc ton
        // trong, du dia dich khac dia token duoc cap lan dau.
        let da_bind_dia_khac = stored("cid1", Some("USB-001"), "2026-12-01T00:00:00Z", "active");
        assert_eq!(
            quyet_dinh_token("cid1", Some("USB-002"), None, Some(&da_bind_dia_khac)),
            QuyetDinhToken::DungLaiDaChon
        );
        // Chon tay token chua bind -> dung lai binh thuong.
        let chua_bind = stored("cid1", Some("USB-001"), "", "active");
        assert_eq!(
            quyet_dinh_token("cid1", Some("USB-002"), None, Some(&chua_bind)),
            QuyetDinhToken::DungLaiDaChon
        );
        // Dung dia dich da dang ky -> dung lai.
        assert_eq!(
            quyet_dinh_token("cid1", Some("USB-001"), None, Some(&da_bind_dia_khac)),
            QuyetDinhToken::DungLaiDaChon
        );
        // Cay portable (khong dia dich): chon tay van dung lai.
        assert_eq!(
            quyet_dinh_token("cid1", None, None, Some(&da_bind_dia_khac)),
            QuyetDinhToken::DungLaiDaChon
        );
    }
}
