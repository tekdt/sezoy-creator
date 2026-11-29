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

use crate::auth::{AuthBackend, AuthEngine, AuthState, ClientSpec};
use crate::saas::{self, SaasError, Secret, WriteError};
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

    fn html(status: u16, s: &'static str) -> Self {
        HttpResponse {
            status,
            content_type: "text/html; charset=utf-8",
            body: s.as_bytes().to_vec(),
        }
    }
}

/// Lớp view: bọc [`AuthEngine`] + tham số cấu hình đích.
pub struct HttpView<B: AuthBackend> {
    engine: AuthEngine<B>,
    spec: ClientSpec,
    out_dir: PathBuf,
}

impl<B: AuthBackend> HttpView<B> {
    pub fn new(engine: AuthEngine<B>, spec: ClientSpec, out_dir: PathBuf) -> Self {
        HttpView {
            engine,
            spec,
            out_dir,
        }
    }

    pub fn engine(&self) -> &AuthEngine<B> {
        &self.engine
    }

    /// Xử lý một request — thuần với socket để test không cần mạng.
    pub fn handle(&mut self, req: &HttpRequest) -> HttpResponse {
        if req.body_too_large {
            return err_json(413, "body_too_large", "request body qua lon");
        }
        // Chống DNS-rebinding: Host phải là loopback.
        match req.header("host") {
            Some(h) if host_is_loopback(h) => {}
            Some(_) => return err_json(403, "bad_host", "host khong phai loopback"),
            None => return err_json(400, "no_host", "thieu header Host"),
        }
        let path = req.path.split('?').next().unwrap_or("/");

        // Mọi `/api/*` phải có header tuỳ biến (chống CSRF) và Origin hợp lệ.
        if path.starts_with("/api/") {
            if req.header(REQ_HEADER) != Some("1") {
                return err_json(403, "csrf", "thieu header chong CSRF");
            }
            if let Some(o) = req.header("origin") {
                if !origin_is_loopback(o) {
                    return err_json(403, "bad_origin", "origin khong phai loopback");
                }
            }
        }

        let known = matches!(
            path,
            "/" | "/api/status"
                | "/api/auth/device/begin"
                | "/api/auth/device/poll"
                | "/api/auth/login"
                | "/api/auth/child"
                | "/api/auth/config"
        );
        match (req.method.as_str(), path) {
            ("GET", "/") => HttpResponse::html(200, INDEX_HTML),
            ("GET", "/api/status") => HttpResponse::json(200, &self.snapshot()),
            ("POST", "/api/auth/device/begin") => self.begin_device(),
            ("POST", "/api/auth/device/poll") => self.poll_device(),
            ("POST", "/api/auth/login") => self.login(&req.body),
            ("POST", "/api/auth/child") => self.child(&req.body),
            ("POST", "/api/auth/config") => self.write_config(),
            _ if known => err_json(405, "method_not_allowed", "sai method"),
            _ => err_json(404, "not_found", "khong co route"),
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
        v
    }

    fn begin_device(&mut self) -> HttpResponse {
        match self.engine.begin_device_grant() {
            Ok(_) => HttpResponse::json(200, &self.snapshot()),
            Err(e) => err_json_saas(&e),
        }
    }

    fn poll_device(&mut self) -> HttpResponse {
        match self.engine.poll_once() {
            Ok(_) => HttpResponse::json(200, &self.snapshot()),
            Err(e) => err_json_saas(&e),
        }
    }

    fn login(&mut self, body: &[u8]) -> HttpResponse {
        let (account, password) = match parse_login(body) {
            Ok(x) => x,
            Err(m) => return err_json(400, "malformed", m),
        };
        let pw = Secret::new(password);
        match self.engine.login_with_password(&account, &pw) {
            Ok(_) => HttpResponse::json(200, &self.snapshot()),
            Err(e) => err_json_saas(&e),
        }
    }

    fn child(&mut self, body: &[u8]) -> HttpResponse {
        let label = parse_label(body).unwrap_or_else(|| self.engine.client_label().to_string());
        match self.engine.exchange_child_token(&label) {
            Ok(_) => HttpResponse::json(200, &self.snapshot()),
            Err(e) => err_json_saas(&e),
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
                WriteError::Invalid(ce) => err_json(400, ce.code(), "cau hinh khong hop le"),
                WriteError::Io(_) => err_json(500, "io", "ghi file loi"),
            },
        }
    }
}

fn parse_login(body: &[u8]) -> Result<(String, String), &'static str> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "body khong phai JSON")?;
    let account = v
        .get("account")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("thieu account")?;
    let password = v
        .get("password")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("thieu password")?;
    Ok((account.to_string(), password.to_string()))
}

fn parse_label(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    v.get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn err_json(status: u16, code: &str, message: &str) -> HttpResponse {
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
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bind khong hop le"))?;
    if !addr.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "chi bind 127.0.0.1",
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

const INDEX_HTML: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>SEZOY Bootstrap Creator</title>
<style>body{font-family:system-ui,sans-serif;max-width:36rem;margin:3rem auto;padding:0 1rem}
label{display:block;margin:.6rem 0 .2rem}input{width:100%;padding:.4rem}
button{margin:.5rem .4rem 0 0;padding:.5rem 1rem}pre{background:#f4f4f4;padding:1rem;overflow:auto}
#err{color:#b00}#state{font-weight:700}</style></head>
<body>
<h1>SEZOY Bootstrap Creator</h1>
<p>Status: <span id="state">...</span> <span id="code"></span></p>
<p id="link"></p>
<button id="dev">Sign in with device code</button>
<button id="child">Exchange child token</button>
<button id="cfg">Write sezoy-client.json</button>
<form id="login"><label>Account<input id="acc" autocomplete="username"></label>
<label>Password<input id="pw" type="password" autocomplete="current-password"></label>
<button type="submit">Sign in with password</button></form>
<p id="err"></p>
<pre id="out"></pre>
<script>
const H={'X-SEZOY-Request':'1'};
const out=document.getElementById('out'),er=document.getElementById('err');
let timer=null;
async function j(method,path,body){
  const h=Object.assign({},H); if(body) h['Content-Type']='application/json';
  const r=await fetch(path,{method:method,headers:h,cache:'no-store',
    body:body?JSON.stringify(body):undefined});
  let v={}; try{v=await r.json();}catch(e){}
  return [r.status,v];
}
function show(s,v){
  document.getElementById('state').textContent=v.state||'?';
  document.getElementById('code').textContent=v.user_code?('code '+v.user_code):'';
  const l=document.getElementById('link');
  if(v.verification_uri){l.innerHTML='Open: <a target="_blank" rel="noopener" href="'+v.verification_uri+'"></a>';
    l.querySelector('a').textContent=v.verification_uri;}
  else l.textContent='';
  if(v.config_path){out.textContent='config: '+v.config_path+(v.ready_marker?'\nready: '+v.ready_marker:'');}
  er.textContent=s>=400?('error '+s+' '+(v.error||'')):'';
}
async function refresh(){const [s,v]=await j('GET','/api/status');show(s,v);return v;}
function stopPoll(){if(timer){clearInterval(timer);timer=null;}}
function startPoll(){
  stopPoll();
  timer=setInterval(async()=>{
    const [s,v]=await j('POST','/api/auth/device/poll');
    show(s,v);
    if(v.state!=='awaiting_approval'){stopPoll();}
  },3000);
}
document.getElementById('dev').onclick=async()=>{
  const [s,v]=await j('POST','/api/auth/device/begin'); show(s,v);
  if(s<400 && v.state==='awaiting_approval') startPoll();
};
document.getElementById('child').onclick=async()=>{
  const [s,v]=await j('POST','/api/auth/child',{}); show(s,v);
};
document.getElementById('cfg').onclick=async()=>{
  const [s,v]=await j('POST','/api/auth/config'); show(s,v);
};
document.getElementById('login').onsubmit=async(ev)=>{ev.preventDefault();
  const [s,v]=await j('POST','/api/auth/login',{account:acc.value,password:pw.value});
  pw.value=''; show(s,v);};
refresh().then(v=>{if(v&&v.state==='awaiting_approval') startPoll();});
</script></body></html>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saas::{DeviceAuthorization, PollOutcome};
    use std::collections::VecDeque;

    struct Fake {
        authorize: Option<DeviceAuthorization>,
        polls: VecDeque<PollOutcome>,
        login: Option<Result<Secret, SaasError>>,
        child: Option<Result<Secret, SaasError>>,
        seen_password: Option<String>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Fake {
                authorize: None,
                polls: VecDeque::new(),
                login: None,
                child: None,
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
        fn login(&mut self, _b: &str, _a: &str, p: &Secret) -> Result<Secret, SaasError> {
            self.seen_password = Some(p.expose().to_string());
            self.login
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }
        fn child_token(&mut self, _b: &str, _p: &Secret, _l: &str) -> Result<Secret, SaasError> {
            self.child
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
    fn unknown_path_is_404_and_wrong_method_405() {
        let mut v = view(Fake::default());
        assert_eq!(v.handle(&req("GET", "/etc/passwd", "")).status, 404);
        assert_eq!(v.handle(&req("GET", "/../../x", "")).status, 404);
        assert_eq!(v.handle(&req("DELETE", "/api/status", "")).status, 405);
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
            child: Some(Ok(Secret::new("cid.csecret"))),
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
        let r = v.handle(&req("POST", "/api/auth/config", ""));
        assert_eq!(r.status, 200);
        let j = body_json(&r);
        assert_eq!(j["state"], "configured");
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

    #[test]
    fn index_html_ships_csrf_header_and_full_flow_buttons() {
        let mut v = view(Fake::default());
        let r = v.handle(&req_h("GET", "/", "", &[("host", "localhost:18766")]));
        assert_eq!(r.status, 200);
        assert!(r.body.windows(15).any(|w| w == b"X-SEZOY-Request"));
        assert!(r.body.windows(11).any(|w| w == b"device/poll"));
        assert!(r.body.windows(8).any(|w| w == b"api/auth"));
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
}
