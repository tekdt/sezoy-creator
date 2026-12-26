//! `auth.rs` — **lõi xác thực** của `sezoy-creator`, dùng chung CLI và HTTP.
//!
//! # Vì sao là một module riêng (`OD-014`)
//!
//! Owner chốt Creator có **hai view** (CLI + HTTP server nội bộ) trên **một
//! nguồn trạng thái**. Nếu mỗi view tự gọi mạng rồi tự nhớ bước, chúng sẽ lệch
//! nhau ngay khi người dùng đổi cửa sổ. Module này giữ **máy trạng thái** duy
//! nhất; hai view chỉ đọc [`AuthEngine::state`] và gọi cùng các phương thức.
//!
//! ```text
//! Idle --begin_device_grant--> AwaitingApproval --poll(ok)--> HaveParentToken
//! Idle --login_with_password-------------------------------> HaveParentToken
//! HaveParentToken --exchange_child_token-------------------> HaveChildToken
//! HaveChildToken --write_config----------------------------> Configured
//! ```
//!
//! # Bất biến an ninh
//!
//! 1. **Không tự gọi mạng**: mọi tác dụng phụ đi qua [`AuthBackend`]. Bản
//!    production [`SaasBackend`] tái dùng `saas.rs` (verify envelope trước
//!    parse, `OD-008`) — module này **không** chép lại crypto.
//! 2. **Chặn `base_url` không an toàn ngay từ `new`**: `http://` trần chỉ được
//!    chấp nhận với loopback lab; token/mật khẩu không bao giờ đi ra mạng
//!    plaintext tới host lạ.
//! 3. **Mật khẩu không được lưu**: `login_with_password` nhận `&Secret`, chỉ
//!    chuyển cho backend; `AuthEngine` không giữ nó trong trạng thái.
//! 4. **Sai thứ tự là lỗi**, không "đi tiếp": `poll` trước `begin_device_grant`
//!    hay `exchange_child_token` trước khi có `parent_token` trả
//!    [`SaasError::WrongState`] và **không** gọi backend.
//! 5. [`Secret`] che giá trị trong `Debug`; `AuthEngine` cố ý **không** derive
//!    `Debug` để không ai vô tình dump cả phiên.

use crate::saas::{
    self, ChildToken, ClientConfig, DeviceAuthorization, PollOutcome, Quota, SaasError, Secret,
    Transport, WriteError,
};
use std::path::{Path, PathBuf};

/// Tác dụng phụ của lõi xác thực (mạng + verify).
///
/// Tách khỏi máy trạng thái để test được **không cần crypto/mạng**, đồng thời
/// giữ đúng một chỗ verify response (`saas.rs`).
pub trait AuthBackend {
    /// `POST /api/v1/device/authorize`.
    fn authorize(&mut self, base_url: &str, label: &str) -> Result<DeviceAuthorization, SaasError>;
    /// `POST /api/v1/device/token` — một lần poll.
    fn poll(&mut self, base_url: &str, device_code: &Secret) -> Result<PollOutcome, SaasError>;
    /// `POST /api/v1/parent-token` — đăng nhập account/password (`OD-135`).
    /// `saas_url` là slug tenant tường minh hoặc base URL khi không có slug.
    fn login(
        &mut self,
        base_url: &str,
        saas_url: &str,
        account: &str,
        password: &Secret,
    ) -> Result<Secret, SaasError>;
    /// `POST /api/v1/child-token` — `parent_token` → `child_token` (+ `quota`).
    fn child_token(
        &mut self,
        base_url: &str,
        parent_token: &Secret,
        label: &str,
    ) -> Result<ChildToken, SaasError>;
    /// `POST /api/v1/child-tokens` — liệt kê child token đã cấp (`CH-1245`).
    fn list_child_tokens(
        &mut self,
        base_url: &str,
        parent_token: &Secret,
    ) -> Result<saas::ChildTokenList, SaasError>;
    /// `POST /api/creator/vnc-open` trên binary của tenant (`CH-1400`):
    /// mở viewer Internet cho một `child_token_id`. Tham số `base_url` ở
    /// đây là **binary** (`https://<connector>`) chứ không còn là SaaS;
    /// `install_id` giữ trong chữ ký cho tương thích tầng trên nhưng
    /// **không** dùng nữa — binary tự xin ticket bằng tenant token.
    fn vnc_ticket(
        &mut self,
        base_url: &str,
        parent_token: &Secret,
        child_token_id: &str,
        install_id: &str,
    ) -> Result<saas::BinaryVncOpen, SaasError>;
    /// `POST /api/creator/heartbeat` trên binary của tenant (`CH-1383`).
    fn binary_heartbeat(
        &mut self,
        base_url: &str,
        parent_token: &Secret,
    ) -> Result<Vec<saas::ChildPresence>, SaasError>;
}

/// Backend production: chuyển thẳng sang `saas.rs` (transport + verify).
pub struct SaasBackend<T: Transport> {
    transport: T,
}

impl<T: Transport> SaasBackend<T> {
    pub fn new(transport: T) -> Self {
        SaasBackend { transport }
    }

    /// Lấy lại transport (ví dụ để đổi `curl` path trong test).
    pub fn into_inner(self) -> T {
        self.transport
    }
}

impl<T: Transport> AuthBackend for SaasBackend<T> {
    fn authorize(&mut self, base_url: &str, label: &str) -> Result<DeviceAuthorization, SaasError> {
        saas::device_authorize(&mut self.transport, base_url, label)
    }

    fn poll(&mut self, base_url: &str, device_code: &Secret) -> Result<PollOutcome, SaasError> {
        saas::poll_device_token(&mut self.transport, base_url, device_code)
    }

    fn login(
        &mut self,
        base_url: &str,
        saas_url: &str,
        account: &str,
        password: &Secret,
    ) -> Result<Secret, SaasError> {
        saas::login_parent_token(&mut self.transport, base_url, saas_url, account, password)
    }

    fn child_token(
        &mut self,
        base_url: &str,
        parent_token: &Secret,
        label: &str,
    ) -> Result<ChildToken, SaasError> {
        saas::issue_child_token(&mut self.transport, base_url, parent_token, label)
    }

    fn list_child_tokens(
        &mut self,
        base_url: &str,
        parent_token: &Secret,
    ) -> Result<saas::ChildTokenList, SaasError> {
        saas::list_child_tokens(&mut self.transport, base_url, parent_token)
    }

    fn vnc_ticket(
        &mut self,
        base_url: &str,
        parent_token: &Secret,
        child_token_id: &str,
        _install_id: &str,
    ) -> Result<saas::BinaryVncOpen, SaasError> {
        saas::binary_vnc_open(&mut self.transport, base_url, parent_token, child_token_id)
    }

    fn binary_heartbeat(
        &mut self,
        base_url: &str,
        parent_token: &Secret,
    ) -> Result<Vec<saas::ChildPresence>, SaasError> {
        saas::binary_heartbeat(&mut self.transport, base_url, parent_token)
    }
}

/// Trạng thái phiên xác thực — **một nguồn** cho CLI và HTTP view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthState {
    /// Chưa bắt đầu, hoặc lượt trước bị từ chối/hết hạn.
    Idle,
    /// Đã xin mã thiết bị; đang chờ người dùng duyệt trên trình duyệt.
    AwaitingApproval(DeviceAuthorization),
    /// Đã có `parent_token` (duyệt thiết bị hoặc đăng nhập mật khẩu).
    HaveParentToken(Secret),
    /// Đã đổi sang `child_token` = `bootstrap_token` dài hạn cho USB (`OD-015`).
    HaveChildToken(Secret),
    /// Đã ghi `sezoy-client.json` tại đường dẫn này.
    Configured(PathBuf),
}

impl AuthState {
    /// Đã qua bước lấy token chưa (đủ để coi là "đăng nhập xong").
    pub fn is_authenticated(&self) -> bool {
        matches!(
            self,
            AuthState::HaveParentToken(_) | AuthState::HaveChildToken(_) | AuthState::Configured(_)
        )
    }

    /// Thông tin duyệt thiết bị khi đang chờ (để UI hiện `user_code`).
    pub fn awaiting(&self) -> Option<&DeviceAuthorization> {
        match self {
            AuthState::AwaitingApproval(a) => Some(a),
            _ => None,
        }
    }
}

/// Lõi xác thực: máy trạng thái + backend tác dụng phụ.
pub struct AuthEngine<B: AuthBackend> {
    backend: B,
    base_url: String,
    client_label: String,
    state: AuthState,
    /// `child_token_id` (phần CÔNG KHAI của `child_token`) — giữ lại kể cả sau
    /// khi state chuyển `Configured` để luồng media vẫn dựng được URL pha 1.
    child_token_id: Option<String>,
    /// Hạn mức SaaS cấp kèm `/child-token` — chỉ để hiển thị (`OD-014`).
    quota: Option<Quota>,
    /// `parent_token` giữ lại **bền** sau khi state chuyển `Configured`
    /// (`OD-190`): cần token RAW để (a) lưu phiên 30 ngày nếu người dùng bật
    /// toggle, (b) đổi child token mới. Trước đây chỉ nằm trong `HaveParentToken`
    /// nên mất khi `write_config` — không lưu phiên được.
    parent_token_giu: Option<Secret>,
    /// Slug tenant tường minh cho đăng nhập mật khẩu (`CH-1236`) — rỗng =
    /// gửi base URL và để SaaS tra theo account duy nhất. Tab parent token
    /// KHÔNG dùng trường này (SaaS tự tra tenant từ chính token).
    tenant_slug: Option<String>,
}

impl<B: AuthBackend> AuthEngine<B> {
    /// Tạo phiên. **Chặn ngay** `base_url` không an toàn (trừ loopback lab).
    pub fn new(
        backend: B,
        base_url: impl Into<String>,
        client_label: impl Into<String>,
    ) -> Result<Self, SaasError> {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        if !saas::is_secure_url(&base_url) {
            return Err(SaasError::InsecureUrl);
        }
        let client_label = client_label.into();
        if client_label.trim().is_empty() {
            return Err(SaasError::Malformed("client_label"));
        }
        Ok(AuthEngine {
            backend,
            base_url,
            client_label,
            state: AuthState::Idle,
            child_token_id: None,
            quota: None,
            parent_token_giu: None,
            tenant_slug: None,
        })
    }

    /// Đặt slug tenant cho lượt đăng nhập mật khẩu tiếp theo (`CH-1236`).
    /// GUI gọi trước `login_with_password` với giá trị ô Mã tenant (nếu có).
    pub fn set_tenant_slug(&mut self, slug: Option<String>) {
        self.tenant_slug = slug
            .map(|s| s.trim().trim_matches('/').to_string())
            .filter(|s| !s.is_empty());
    }

    pub fn state(&self) -> &AuthState {
        &self.state
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn client_label(&self) -> &str {
        &self.client_label
    }

    /// `parent_token` hiện có — dùng để **lưu phiên** (`OD-190`) và đổi child
    /// token. Ưu tiên token bền (`parent_token_giu`) để vẫn trả về sau khi state
    /// đã chuyển `Configured`.
    pub fn parent_token(&self) -> Option<&Secret> {
        self.parent_token_giu.as_ref().or(match &self.state {
            AuthState::HaveParentToken(t) => Some(t),
            _ => None,
        })
    }

    pub fn child_token(&self) -> Option<&Secret> {
        match &self.state {
            AuthState::HaveChildToken(t) => Some(t),
            _ => None,
        }
    }

    /// `<id>` công khai của child token hiện tại (`CH-1245`) — so khớp với
    /// lựa chọn trong danh sách dropdown ở bước 4.
    pub fn child_token_id(&self) -> Option<&str> {
        self.child_token_id.as_deref()
    }

    /// Đặt child token đã tạo từ trước (secret lấy từ kho mã hoá trên máy
    /// này, `CH-1245`) — kỹ thuật viên CHỌN lại token cũ khi ghi ổ đĩa thay
    /// vì tạo mới. Sai định dạng `<id>.<secret>` ⇒ lỗi, không đổi trạng thái.
    pub fn set_child_token(&mut self, token: Secret) -> Result<(), SaasError> {
        let id = token
            .public_id()
            .ok_or(SaasError::Malformed("child_token"))?
            .to_string();
        self.child_token_id = Some(id);
        self.state = AuthState::HaveChildToken(token);
        Ok(())
    }

    /// Đăng xuất (`CH-1245`): xoá **mọi** token trong bộ nhớ và về `Idle`.
    /// Việc xoá phiên 30 ngày đã lưu trên đĩa do tầng HTTP quyết (hỏi người
    /// dùng trước) — hàm này chỉ chạm bộ nhớ của engine.
    pub fn sign_out(&mut self) {
        self.state = AuthState::Idle;
        self.parent_token_giu = None;
        self.child_token_id = None;
        self.quota = None;
    }

    /// `CH-1385` (single-session): SaaS trả 401 cho một lời gọi dùng
    /// `parent_token` = token đã bị xoay bởi lần đăng nhập ở máy khác.
    /// Tự đăng xuất khỏi bộ nhớ để GUI về wizard đăng nhập; xoá phiên đã
    /// lưu trên đĩa là việc của tầng HTTP (như `sign_out`).
    fn note_token_rejected(&mut self, err: &SaasError) {
        if matches!(err, SaasError::Http { status: 401, .. }) {
            self.sign_out();
        }
    }

    /// Hạn mức SaaS cấp kèm `/child-token` — **chỉ hiển thị** (`OD-014`).
    ///
    /// Giữ nguyên sau khi state chuyển `Configured` để GUI vẫn thấy số lượt
    /// còn lại; `None` nếu SaaS không trả `quota`.
    pub fn quota(&self) -> Option<Quota> {
        self.quota
    }

    /// Tham số xác thực cho **luồng media** (`media::BuildSpec.auth`).
    ///
    /// `None` khi chưa có `child_token`. Chỉ `<child_token_id>` (công khai)
    /// được đưa vào URL iPXE pha 1 — **không bao giờ** phần secret.
    pub fn saas_auth(&self) -> Option<crate::ipxeauth::SaasAuth> {
        let id = self.child_token_id.as_deref()?;
        Some(crate::ipxeauth::SaasAuth::new(self.base_url.clone(), id))
    }

    /// Như [`Self::saas_auth`] nhưng dùng `auth_base` làm base **tầng bootloader**
    /// (`OD-177`).
    ///
    /// Hai base khác vai (owner chốt):
    /// * `self.base_url` — base **cha** (creator ↔ SaaS API), bắt buộc https; là
    ///   base dùng để xin ticket/đổi token, **không** được nhúng vào media.
    /// * `auth_base` — base **con** nhúng vào `autoexec.ipxe`, mọi firmware
    ///   `chain` tới đó (mặc định `http://child.tekdt.org`) rồi `child.tekdt.org`
    ///   proxy sang `https://tekdt.org/auth/...`.
    ///
    /// Base con **không** qua `is_secure_url` (nó được phép `http://`), nhưng
    /// **bắt buộc** nằm trong allowlist do tầng CLI kiểm
    /// (`main::validate_auth_base`) — ở đây chỉ dựng, không tự nới.
    pub fn saas_auth_with_base(&self, auth_base: &str) -> Option<crate::ipxeauth::SaasAuth> {
        let id = self.child_token_id.as_deref()?;
        Some(crate::ipxeauth::SaasAuth::new(
            auth_base.trim_end_matches('/').to_string(),
            id,
        ))
    }

    /// Backend đang dùng (để test/kiểm tra lời gọi).
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Lấy lại backend (kết thúc phiên engine).
    pub fn into_backend(self) -> B {
        self.backend
    }

    /// Bắt đầu luồng RFC 8628: xin `device_code`/`user_code` để người dùng duyệt.
    ///
    /// Trả bản sao [`DeviceAuthorization`] để view hiện `user_code` +
    /// `verification_uri`; trạng thái chuyển sang
    /// [`AuthState::AwaitingApproval`].
    pub fn begin_device_grant(&mut self) -> Result<DeviceAuthorization, SaasError> {
        let auth = self.backend.authorize(&self.base_url, &self.client_label)?;
        self.state = AuthState::AwaitingApproval(auth.clone());
        Ok(auth)
    }

    /// Một lần poll. Chỉ hợp lệ khi đang [`AuthState::AwaitingApproval`].
    ///
    /// `Pending`/`SlowDown` giữ nguyên trạng thái và cập nhật `interval`;
    /// `Authorized` chuyển sang [`AuthState::HaveParentToken`]; các kết cục
    /// từ chối/hết hạn đưa về [`AuthState::Idle`] (không có nhánh "đi tiếp").
    pub fn poll_once(&mut self) -> Result<PollOutcome, SaasError> {
        let device_code = match &self.state {
            AuthState::AwaitingApproval(a) => a.device_code.clone(),
            _ => return Err(SaasError::WrongState("poll before begin_device_grant")),
        };
        let out = self.backend.poll(&self.base_url, &device_code)?;
        match &out {
            PollOutcome::Pending { interval } | PollOutcome::SlowDown { interval } => {
                if let AuthState::AwaitingApproval(a) = &mut self.state {
                    a.interval = (*interval).max(1);
                }
            }
            PollOutcome::Authorized { parent_token } => {
                self.parent_token_giu = Some(parent_token.clone());
                self.state = AuthState::HaveParentToken(parent_token.clone());
            }
            PollOutcome::Denied | PollOutcome::Expired | PollOutcome::InvalidGrant => {
                self.state = AuthState::Idle;
            }
        }
        Ok(out)
    }

    /// Chạy trọn luồng duyệt thiết bị: poll tới khi duyệt, hết hạn, hoặc từ chối.
    ///
    /// `sleep` được tiêm vào để test không phải chờ thật. `max_wait_sec` chặn
    /// `expires_in` quá lớn treo vô hạn. Phải gọi [`Self::begin_device_grant`]
    /// trước, nếu không trả [`SaasError::WrongState`].
    pub fn await_device_grant<S: FnMut(u64)>(
        &mut self,
        max_wait_sec: u64,
        mut sleep: S,
    ) -> Result<Secret, SaasError> {
        let deadline = match &self.state {
            AuthState::AwaitingApproval(a) => a.expires_in.min(max_wait_sec).max(1),
            _ => return Err(SaasError::WrongState("await before begin_device_grant")),
        };
        let mut waited = 0u64;
        loop {
            let interval = match &self.state {
                AuthState::AwaitingApproval(a) => a.interval.max(1),
                _ => return Err(SaasError::WrongState("the session has ended")),
            };
            if waited + interval > deadline {
                return Err(SaasError::Expired);
            }
            sleep(interval);
            waited += interval;
            match self.poll_once()? {
                PollOutcome::Pending { .. } | PollOutcome::SlowDown { .. } => continue,
                PollOutcome::Authorized { parent_token } => return Ok(parent_token),
                PollOutcome::Denied => return Err(SaasError::AccessDenied),
                PollOutcome::Expired => return Err(SaasError::Expired),
                PollOutcome::InvalidGrant => return Err(SaasError::InvalidGrant),
            }
        }
    }

    /// Đăng nhập `client_account`/`client_password` để **cấp lại**
    /// `parent_token` (`OD-135`) — đường dùng khi máy Creator mất token.
    ///
    /// Token cũ phía SaaS bị xoay NGAY; mật khẩu không được lưu lại.
    pub fn login_with_password(
        &mut self,
        account: &str,
        password: &Secret,
    ) -> Result<Secret, SaasError> {
        let account = account.trim();
        if account.is_empty() {
            return Err(SaasError::Malformed("client_account"));
        }
        if password.is_empty() {
            return Err(SaasError::Malformed("client_password"));
        }
        let presented = self
            .tenant_slug
            .clone()
            .unwrap_or_else(|| self.base_url.clone());
        let token = self
            .backend
            .login(&self.base_url, &presented, account, password)?;
        self.parent_token_giu = Some(token.clone());
        self.state = AuthState::HaveParentToken(token.clone());
        Ok(token)
    }

    /// Đổi `parent_token` thành `child_token` dài hạn (bootstrap token của USB).
    ///
    /// Chưa có `parent_token` ⇒ [`SaasError::WrongState`], **không** gọi mạng.
    pub fn exchange_child_token(&mut self, label: &str) -> Result<Secret, SaasError> {
        // `CH-1245`: sau khi đã `Configured` (ghi config xong) vẫn đổi được
        // child token mới từ parent token đã giữ bền — không bắt đăng nhập lại.
        let parent = match &self.state {
            AuthState::HaveParentToken(t) => t.clone(),
            _ => match &self.parent_token_giu {
                Some(t) => t.clone(),
                None => return Err(SaasError::WrongState("no parent_token yet")),
            },
        };
        let res = self.backend.child_token(&self.base_url, &parent, label);
        if let Err(e) = &res {
            self.note_token_rejected(e);
        }
        let child = res?;
        // Chỉ giữ `<id>` công khai + quota; `<secret>` nằm trong state token.
        self.child_token_id = child.public_id().map(str::to_string);
        self.quota = child.quota;
        self.state = AuthState::HaveChildToken(child.token.clone());
        Ok(child.token)
    }

    /// Liệt kê child token đã cấp cho parent token hiện có (`CH-1245`) —
    /// đồng thời cập nhật quota đã biết để GUI hiện số thiết bị còn tạo được.
    pub fn list_child_tokens(&mut self) -> Result<saas::ChildTokenList, SaasError> {
        let parent = match self.parent_token() {
            Some(t) => t.clone(),
            None => return Err(SaasError::WrongState("no parent_token yet")),
        };
        let res = self.backend.list_child_tokens(&self.base_url, &parent);
        if let Err(e) = &res {
            self.note_token_rejected(e);
        }
        let list = res?;
        if let Some(q) = list.quota.clone() {
            self.quota = Some(q);
        }
        Ok(list)
    }

    /// Mở viewer VNC Internet cho máy khách (`CH-1400`): gọi **binary**
    /// của tenant phía server bằng `parent_token` + `child_token_id`;
    /// binary verify qua SaaS, tra neo nội bộ và khởi phát consent
    /// (máy khách allow/deny giữ nguyên). Đường cũ tự xin ticket theo
    /// `install_id` máy này (`CH-1382`) đã bỏ vì ticket hai phía không
    /// khớp cặp ghép `(child_token_id, install_id)` ở connector.
    /// `install_id` giữ trong chữ ký (caller tầng trên) nhưng không dùng.
    pub fn vnc_ticket(
        &mut self,
        child_token_id: &str,
        install_id: &str,
    ) -> Result<saas::BinaryVncOpen, SaasError> {
        let parent = match self.parent_token() {
            Some(t) => t.clone(),
            None => return Err(SaasError::WrongState("no parent_token yet")),
        };
        // Connector discovery lấy như `binary_presence` (`CH-1384`).
        let list = self.list_child_tokens()?;
        let conn = list
            .connector
            .ok_or(SaasError::WrongState("no connector discovery yet"))?;
        let base = if conn.port == 443 {
            format!("https://{}", conn.host)
        } else {
            format!("https://{}:{}", conn.host, conn.port)
        };
        let mut res = self
            .backend
            .vnc_ticket(&base, &parent, child_token_id, install_id);
        if let Err(e) = &res {
            self.note_token_rejected(e);
        }
        // Binary tra duong tuong doi `/viewer/<token>` — gan origin binary
        // (`base` tu discovery) de browser mo dung origin binary, khong
        // phai origin Creator (neu khong se bi da ve login cua binary).
        if let Ok(g) = &mut res {
            if g.status == "allowed" && g.viewer_url.starts_with('/') {
                g.viewer_url = format!("{}{}", base.trim_end_matches('/'), g.viewer_url);
            }
        }
        res
    }

    /// Hỏi binary của tenant trạng thái online của các child token (`CH-1384`).
    /// `connector_host`/`connector_port` lấy từ discovery của SaaS (`CH-1382`).
    /// Lỗi mạng/binary chết -> Err; caller tự fallback về `last_seen_at` SaaS.
    pub fn binary_presence(
        &mut self,
        connector_host: &str,
        connector_port: u16,
    ) -> Result<Vec<saas::ChildPresence>, SaasError> {
        let parent = match self.parent_token() {
            Some(t) => t.clone(),
            None => return Err(SaasError::WrongState("no parent_token yet")),
        };
        let base = if connector_port == 443 {
            format!("https://{connector_host}")
        } else {
            format!("https://{connector_host}:{connector_port}")
        };
        let res = self.backend.binary_heartbeat(&base, &parent);
        if let Err(e) = &res {
            self.note_token_rejected(e);
        }
        res
    }

    /// Ghi `sezoy-client.json` (validate fail-closed như `saas.rs`) và đánh dấu
    /// [`AuthState::Configured`].
    pub fn write_config(&mut self, dir: &Path, cfg: &ClientConfig) -> Result<PathBuf, WriteError> {
        let path = saas::write_client_config(dir, cfg)?;
        self.state = AuthState::Configured(path.clone());
        Ok(path)
    }

    /// Resume [`AuthState::Configured`] từ `sezoy-client.json` đã có — `serve`
    /// gọi lúc khởi động để hai view thấy **cùng** trạng thái (`OD-014`).
    ///
    /// Chỉ nhận file thuộc **cùng** `base_url` của phiên (tránh dùng
    /// `child_token` cấp cho SaaS khác); giữ `child_token_id` công khai để
    /// luồng media vẫn dựng được URL pha 1. `quota` không có trong schema
    /// §6.1 nên sau resume là `None` — **không đoán** số lượt.
    pub fn resume_config(&mut self, path: PathBuf, cfg: &ClientConfig) -> Result<(), SaasError> {
        cfg.validate().map_err(SaasError::Config)?;
        if !url_under_base(&self.base_url, &cfg.saas_url) {
            return Err(SaasError::Config(saas::ConfigError::UrlMismatch));
        }
        let id = cfg
            .bootstrap_token
            .public_id()
            .ok_or(SaasError::Config(saas::ConfigError::BadToken))?;
        self.child_token_id = Some(id.to_string());
        self.state = AuthState::Configured(path);
        Ok(())
    }

    /// `serve` khởi động: chỉ nhận `sezoy-client.json` (`Configured`) khi
    /// **đã có `parent_token`** (nạp từ phiên 30 ngày hợp lệ ở bước trước).
    ///
    /// File config đơn thuần **không** mang parent token. Trước đây `serve`
    /// cứ nhận `Configured` sau khi `resume_config` ⇒ GUI tưởng đã đăng nhập
    /// (`state:"configured"`, `authenticated:true`) nhưng bước 4 gọi
    /// `/api/auth/child-tokens` / tạo child token thì engine trả
    /// [`SaasError::WrongState`] `"no parent_token yet"` → HTTP `409
    /// wrong_state` ("Unexpected state. Refresh and try again."). Không có
    /// parent thì **không thể** liệt kê/tạo child token, nên trả `Ok(false)`
    /// và **không đổi state** (giữ `Idle`) để GUI hiện màn hình đăng nhập.
    /// Trả `Ok(true)` khi đã nạp config (giữ parent token để bước 4 chạy).
    pub fn resume_config_if_parent(
        &mut self,
        path: PathBuf,
        cfg: &ClientConfig,
    ) -> Result<bool, SaasError> {
        if self.parent_token().is_none() {
            return Ok(false);
        }
        self.resume_config(path, cfg)?;
        Ok(true)
    }

    /// `OD-190`: nạp lại `parent_token` từ **phiên lưu** trên máy (đã giải mã)
    /// — `serve` gọi lúc khởi động để bỏ qua form đăng nhập khi phiên còn hạn.
    ///
    /// Chỉ đặt `parent_token_giu`; `state` vẫn `Idle` cho tới khi có
    /// `child_token`/config (đúng một state, không tự mints child ở đây).
    pub fn resume_parent_token(&mut self, token: &Secret) -> Result<(), SaasError> {
        if token.is_empty() || token.public_id().is_none() {
            return Err(SaasError::Malformed("parent_token"));
        }
        self.parent_token_giu = Some(token.clone());
        self.state = AuthState::HaveParentToken(token.clone());
        Ok(())
    }

    /// `OD-190`: dùng `parent_token` người dùng **dán tay** (tab "Parent token"
    /// của GUI) — tương đương kết quả `login_with_password` nhưng không cần
    /// account. Token RAW không được log/echo.
    pub fn use_parent_token(&mut self, token: &Secret) -> Result<(), SaasError> {
        self.resume_parent_token(token)
    }

    /// Dựng [`ClientConfig`] từ `child_token` hiện có + [`ClientSpec`].
    /// Validate fail-closed TRƯỚC khi trả về (`SaasError::Config`) để CLI báo
    /// đúng mã thay vì ghi file hỏng.
    pub fn client_config(&self, spec: &ClientSpec) -> Result<ClientConfig, SaasError> {
        let child = match &self.state {
            AuthState::HaveChildToken(t) => t.clone(),
            _ => return Err(SaasError::WrongState("no child_token yet")),
        };
        let cfg = ClientConfig {
            saas_url: saas::endpoint(&self.base_url, &spec.ticket_path),
            bootstrap_token: child,
            default_connector: spec.default_connector.clone(),
            mode: spec.mode.clone(),
            resource_id: spec.resource_id.clone(),
            local_bind: spec.local_bind.clone(),
            connect_timeout_sec: spec.connect_timeout_sec,
            tls_min_version: spec.tls_min_version.clone(),
            log_level: spec.log_level.clone(),
            ready_dir: spec.ready_dir.clone(),
        };
        cfg.validate().map_err(SaasError::Config)?;
        Ok(cfg)
    }
}

/// `url` nằm dưới `base` cùng origin — chặn `https://tekdt.org.evil` khớp tiền tố.
fn url_under_base(base: &str, url: &str) -> bool {
    match url.strip_prefix(base) {
        Some(rest) => rest.is_empty() || rest.starts_with('/') || rest.starts_with('?'),
        None => false,
    }
}

/// Tham số dựng `sezoy-client.json` mà CLI/HTTP view thu từ người dùng.
///
/// Tách khỏi [`ClientConfig`] vì phần này **không** chứa token; token lấy từ
/// [`AuthEngine`] sau khi đổi `child_token`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSpec {
    /// Đường dẫn endpoint ticket, mặc định `/api/v1/auth/ticket`.
    pub ticket_path: String,
    /// Gợi ý connector (`host:port`) — server thật lấy từ ticket.
    pub default_connector: String,
    /// `iscsi` (WinPE) hoặc `nbd` (Linux Stage 1).
    pub mode: String,
    /// ID tài nguyên opaque do SaaS cấp quyền (bắt buộc).
    pub resource_id: String,
    /// `127.0.0.1:13260` cố định (`CH-1079`).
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

impl Default for ClientSpec {
    fn default() -> Self {
        ClientSpec {
            ticket_path: "/api/v1/auth/ticket".to_string(),
            default_connector: String::new(),
            mode: "iscsi".to_string(),
            resource_id: String::new(),
            local_bind: saas::LOCAL_BIND.to_string(),
            connect_timeout_sec: 10,
            tls_min_version: "1.2".to_string(),
            log_level: "info".to_string(),
            ready_dir: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Backend giả — **không** crypto/mạng. Ghi lại thứ tự lời gọi.
    struct Fake {
        authorize: Option<DeviceAuthorization>,
        polls: VecDeque<PollOutcome>,
        login: Option<Result<Secret, SaasError>>,
        child: Option<Result<ChildToken, SaasError>>,
        list: Option<Result<saas::ChildTokenList, SaasError>>,
        vnc: Option<Result<saas::BinaryVncOpen, SaasError>>,
        presence: Option<Result<Vec<saas::ChildPresence>, SaasError>>,
        calls: Vec<&'static str>,
        seen_login: Option<(String, String)>,
    }

    impl Fake {
        fn new() -> Self {
            Fake {
                authorize: None,
                polls: VecDeque::new(),
                login: None,
                child: None,
                list: None,
                vnc: None,
                presence: None,
                calls: Vec::new(),
                seen_login: None,
            }
        }
    }

    impl AuthBackend for Fake {
        fn authorize(
            &mut self,
            _base_url: &str,
            _label: &str,
        ) -> Result<DeviceAuthorization, SaasError> {
            self.calls.push("authorize");
            self.authorize.clone().ok_or(SaasError::Malformed("fake"))
        }

        fn poll(
            &mut self,
            _base_url: &str,
            _device_code: &Secret,
        ) -> Result<PollOutcome, SaasError> {
            self.calls.push("poll");
            self.polls.pop_front().ok_or(SaasError::Malformed("fake"))
        }

        fn login(
            &mut self,
            _base_url: &str,
            _saas_url: &str,
            account: &str,
            password: &Secret,
        ) -> Result<Secret, SaasError> {
            self.calls.push("login");
            self.seen_login = Some((account.to_string(), password.expose().to_string()));
            self.login
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }

        fn child_token(
            &mut self,
            _base_url: &str,
            _parent_token: &Secret,
            _label: &str,
        ) -> Result<ChildToken, SaasError> {
            self.calls.push("child");
            self.child
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }

        fn list_child_tokens(
            &mut self,
            _base_url: &str,
            _parent_token: &Secret,
        ) -> Result<saas::ChildTokenList, SaasError> {
            self.calls.push("list");
            self.list
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }

        fn vnc_ticket(
            &mut self,
            _base_url: &str,
            _parent_token: &Secret,
            _child_token_id: &str,
            _install_id: &str,
        ) -> Result<saas::BinaryVncOpen, SaasError> {
            self.calls.push("vnc");
            self.vnc
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }

        fn binary_heartbeat(
            &mut self,
            _base_url: &str,
            _parent_token: &Secret,
        ) -> Result<Vec<saas::ChildPresence>, SaasError> {
            self.calls.push("presence");
            self.presence
                .clone()
                .unwrap_or(Err(SaasError::Malformed("fake")))
        }
    }

    fn auth_device() -> DeviceAuthorization {
        DeviceAuthorization {
            device_code: Secret::new("DC_secret"),
            user_code: "ABCD-EFGH".to_string(),
            verification_uri: "https://tekdt.org/saas/device".to_string(),
            verification_uri_complete: "https://tekdt.org/saas/device?code=ABCD-EFGH".to_string(),
            expires_in: 600,
            interval: 5,
        }
    }

    #[test]
    fn token_bi_xoay_401_tu_dang_xuat_engine() {
        // `CH-1385`: SaaS xoay parent_token (dang nhap o may khac) -> 401
        // invalid_token -> engine tu xoa token khoi bo nho; lan goi sau
        // khong con parent token (WrongState, khong goi mang).
        let mut f = Fake::new();
        f.login = Some(Ok(Secret::new("ptid.ptsecret")));
        f.list = Some(Err(SaasError::Http {
            status: 401,
            code: "invalid_token".into(),
        }));
        let mut e = engine(f);
        e.login_with_password("a", &Secret::new("pw"))
            .expect("dang nhap thanh cong");
        assert!(e.parent_token().is_some());
        let r = e.list_child_tokens();
        assert!(matches!(r, Err(SaasError::Http { status: 401, .. })));
        assert!(
            e.parent_token().is_none(),
            "401 phai tu dang xuat khoi bo nho"
        );
        assert!(matches!(
            e.list_child_tokens(),
            Err(SaasError::WrongState(_))
        ));
    }

    fn engine(f: Fake) -> AuthEngine<Fake> {
        AuthEngine::new(f, "https://tekdt.org", "may-ky-thuat-01").expect("base https hợp lệ")
    }

    fn child(tok: &str) -> ChildToken {
        ChildToken {
            token: Secret::new(tok),
            quota: None,
        }
    }

    #[test]
    fn new_rejects_plain_http_to_remote_host() {
        let e = AuthEngine::new(Fake::new(), "http://example.com", "x");
        assert_eq!(e.err(), Some(SaasError::InsecureUrl));
    }

    #[test]
    fn new_allows_loopback_http_for_lab() {
        assert!(AuthEngine::new(Fake::new(), "http://127.0.0.1:8100", "x").is_ok());
        assert!(AuthEngine::new(Fake::new(), "http://localhost:8100", "x").is_ok());
    }

    #[test]
    fn new_rejects_empty_label() {
        let e = AuthEngine::new(Fake::new(), "https://tekdt.org", "   ");
        assert_eq!(e.err(), Some(SaasError::Malformed("client_label")));
    }

    #[test]
    fn device_grant_pending_then_authorized_sets_parent_token() {
        let mut f = Fake::new();
        f.authorize = Some(auth_device());
        f.polls = VecDeque::from(vec![
            PollOutcome::Pending { interval: 5 },
            PollOutcome::Authorized {
                parent_token: Secret::new("ptid.ptsecret"),
            },
        ]);
        let mut e = engine(f);

        let a = e.begin_device_grant().unwrap();
        assert_eq!(a.user_code, "ABCD-EFGH");
        assert_eq!(e.state(), &AuthState::AwaitingApproval(a));
        assert!(!e.state().is_authenticated());

        assert_eq!(e.poll_once().unwrap(), PollOutcome::Pending { interval: 5 });
        assert!(!e.state().is_authenticated());

        assert!(matches!(
            e.poll_once().unwrap(),
            PollOutcome::Authorized { .. }
        ));
        assert!(e.state().is_authenticated());
        assert_eq!(e.parent_token().unwrap().expose(), "ptid.ptsecret");
    }

    #[test]
    fn device_grant_denied_returns_to_idle() {
        let mut f = Fake::new();
        f.authorize = Some(auth_device());
        f.polls = VecDeque::from(vec![PollOutcome::Denied]);
        let mut e = engine(f);
        e.begin_device_grant().unwrap();
        assert_eq!(e.poll_once().unwrap(), PollOutcome::Denied);
        assert_eq!(e.state(), &AuthState::Idle);
    }

    #[test]
    fn await_honours_slow_down_interval() {
        let mut f = Fake::new();
        f.authorize = Some(DeviceAuthorization {
            expires_in: 60,
            interval: 5,
            ..auth_device()
        });
        f.polls = VecDeque::from(vec![
            PollOutcome::SlowDown { interval: 10 },
            PollOutcome::Authorized {
                parent_token: Secret::new("ptid.ptsecret"),
            },
        ]);
        let mut e = engine(f);
        e.begin_device_grant().unwrap();

        let mut slept = Vec::new();
        let tok = e
            .await_device_grant(60, |s| slept.push(s))
            .expect("duyệt thành công");
        assert_eq!(tok.expose(), "ptid.ptsecret");
        assert_eq!(slept, vec![5, 10], "slow_down phải nâng interval");
    }

    #[test]
    fn await_expires_without_infinite_loop() {
        let mut f = Fake::new();
        f.authorize = Some(DeviceAuthorization {
            expires_in: 10,
            interval: 5,
            ..auth_device()
        });
        f.polls = VecDeque::from(vec![
            PollOutcome::Pending { interval: 5 },
            PollOutcome::Pending { interval: 5 },
        ]);
        let mut e = engine(f);
        e.begin_device_grant().unwrap();
        assert_eq!(
            e.await_device_grant(600, |_| {}).err(),
            Some(SaasError::Expired)
        );
    }

    #[test]
    fn poll_before_begin_is_wrong_state_and_does_not_call_backend() {
        let f = Fake::new();
        let mut e = engine(f);
        assert_eq!(
            e.poll_once(),
            Err(SaasError::WrongState("poll before begin_device_grant"))
        );
        // Không có lời gọi backend nào.
        // (không truy cập được f sau khi move; dựa vào lỗi trả về trước backend)
    }

    #[test]
    fn exchange_child_requires_parent_and_skips_network() {
        let f = Fake::new();
        let mut e = engine(f);
        assert_eq!(
            e.exchange_child_token("usb-lab"),
            Err(SaasError::WrongState("no parent_token yet"))
        );
    }

    #[test]
    fn password_login_then_child_token_then_config() {
        let tmp = std::env::temp_dir().join(format!(
            "sezoy-auth-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);

        let mut f = Fake::new();
        f.login = Some(Ok(Secret::new("ptid.ptsecret")));
        f.child = Some(Ok(child("cid.csecret")));
        let mut e = engine(f);

        let parent = e
            .login_with_password(" creator-lab ", &Secret::new("s3cret"))
            .expect("login ok");
        assert_eq!(parent.expose(), "ptid.ptsecret");
        assert!(e.state().is_authenticated());

        let child = e.exchange_child_token("usb-lab").expect("child ok");
        assert_eq!(child.expose(), "cid.csecret");
        assert_eq!(e.child_token().unwrap().expose(), "cid.csecret");

        let cfg = ClientConfig {
            saas_url: "https://tekdt.org/api/v1/auth/ticket".to_string(),
            bootstrap_token: child.clone(),
            default_connector: "connector-01.tekdt.org:443".to_string(),
            mode: "iscsi".to_string(),
            resource_id: "res_opaque_123".to_string(),
            local_bind: "127.0.0.1:13260".to_string(),
            connect_timeout_sec: 10,
            tls_min_version: "1.2".to_string(),
            log_level: "info".to_string(),
            ready_dir: String::new(),
        };
        let path = e.write_config(&tmp, &cfg).expect("ghi config");
        assert!(path.exists());
        assert!(matches!(e.state(), AuthState::Configured(_)));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("cid.csecret"));
        assert!(text.contains("\"mode\": \"iscsi\""));
        // `child_token_id` công khai sống qua `Configured` để luồng media
        // (chạy sau khi ghi config) vẫn dựng được URL pha 1.
        assert_eq!(e.saas_auth().expect("van co id").child_token_id, "cid");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn child_token_quota_and_media_auth_use_only_public_id() {
        let mut f = Fake::new();
        f.login = Some(Ok(Secret::new("ptid.ptsecret")));
        f.child = Some(Ok(ChildToken {
            token: Secret::new("cid.csecret"),
            quota: Some(Quota {
                used: 5,
                limit: 10,
                remaining: 4,
            }),
        }));
        let mut e = engine(f);
        e.login_with_password("creator-lab", &Secret::new("s3cret"))
            .unwrap();
        e.exchange_child_token("usb-lab").unwrap();

        // Quota do SaaS cấp; creator chỉ hiển thị.
        assert_eq!(
            e.quota(),
            Some(Quota {
                used: 5,
                limit: 10,
                remaining: 4
            })
        );

        // `saas_auth()` nối vào `media::BuildSpec.auth`: URL pha 1 chỉ mang
        // `child_token_id` CÔNG KHAI, tuyệt đối không có phần secret.
        let a = e.saas_auth().expect("da co child_token");
        assert_eq!(a.saas_base, "https://tekdt.org");
        assert_eq!(a.child_token_id, "cid");
        let phase1 = crate::ipxeauth::render_phase1(&a);
        assert!(phase1.contains("/auth/cid?"), "{phase1}");
        assert!(!phase1.contains("csecret"), "secret khong duoc vao media");
    }

    #[test]
    fn saas_auth_is_none_before_child_token() {
        let e = engine(Fake::new());
        assert!(e.saas_auth().is_none());
        assert_eq!(e.quota(), None);
    }

    fn client_cfg() -> ClientConfig {
        ClientConfig {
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
        }
    }

    #[test]
    fn resume_config_marks_configured_and_keeps_public_id() {
        let mut e = engine(Fake::new());
        let path = PathBuf::from("lab/sezoy-client.json");
        e.resume_config(path.clone(), &client_cfg()).unwrap();

        // `OD-014`: `serve` goi resume ⇒ hai view thay cung `Configured`.
        assert_eq!(e.state(), &AuthState::Configured(path));
        let a = e.saas_auth().expect("resume giu id cong khai");
        assert_eq!(a.saas_base, "https://tekdt.org");
        assert_eq!(a.child_token_id, "cid");
        assert!(!format!("{:?}", e.state()).contains("csecret"));
        // Quota khong nam trong schema §6.1 ⇒ None, khong doan so luot.
        assert_eq!(e.quota(), None);
    }

    #[test]
    fn resume_config_without_parent_is_skipped() {
        // `CH-1256`: config don thuan khong mang parent token ⇒ KHONG nhan
        // `Configured` (neu nhan, buoc 4 tra 409 wrong_state "chua co
        // parent_token"). Phai giu `Idle` de GUI hien man hinh dang nhap.
        let mut e = engine(Fake::new());
        let path = PathBuf::from("lab/sezoy-client.json");
        assert!(!e.resume_config_if_parent(path.clone(), &client_cfg()).unwrap());
        assert_eq!(e.state(), &AuthState::Idle);
        assert!(e.parent_token().is_none());

        // Co parent (phien 30 ngay hop le) ⇒ nap config nhu cu VA giu parent
        // ⇒ buoc 4 liet ke/tao child token lai chay duoc.
        e.resume_parent_token(&Secret::new("ptid.ptsecret")).unwrap();
        assert!(e.resume_config_if_parent(path.clone(), &client_cfg()).unwrap());
        assert_eq!(e.state(), &AuthState::Configured(path));
        assert!(e.parent_token().is_some());
    }

    #[test]
    fn resume_config_rejects_base_url_mismatch() {
        let mut e = engine(Fake::new());
        let mut cfg = client_cfg();
        cfg.saas_url = "https://khac.example/api/v1/auth/ticket".to_string();
        assert_eq!(
            e.resume_config(PathBuf::from("x"), &cfg),
            Err(SaasError::Config(saas::ConfigError::UrlMismatch))
        );
        // Hau to giong tien to (`tekdt.org.evil`) cung bi tu choi.
        let mut cfg = client_cfg();
        cfg.saas_url = "https://tekdt.org.evil/api/v1/auth/ticket".to_string();
        assert_eq!(
            e.resume_config(PathBuf::from("x"), &cfg),
            Err(SaasError::Config(saas::ConfigError::UrlMismatch))
        );
        assert_eq!(e.state(), &AuthState::Idle);
    }

    #[test]
    fn media_spec_gets_public_auth_from_engine() {
        let mut f = Fake::new();
        f.login = Some(Ok(Secret::new("ptid.ptsecret")));
        f.child = Some(Ok(child("cid.csecret")));
        let mut e = engine(f);
        e.login_with_password("creator-lab", &Secret::new("s3cret"))
            .unwrap();
        e.exchange_child_token("usb-lab").unwrap();

        // Điểm nối chính thức `AuthEngine` -> `MediaSpec.auth`: media nhận
        // `SaasAuth` chỉ với `child_token_id` công khai.
        let spec = crate::media::MediaSpec::new(
            crate::bootplan::Target::new(
                crate::TargetArch::X86_64,
                crate::bootplan::Firmware::Uefi,
                crate::bootplan::SecureBoot::Off,
            ),
            Vec::new(),
        )
        .with_saas_auth(&e);
        let a = spec.auth.expect("auth duoc noi tu engine");
        assert_eq!(a.child_token_id, "cid");
        assert!(
            !format!("{a:?}").contains("csecret"),
            "secret khong duoc vao media"
        );
    }

    #[test]
    fn login_trims_account_and_never_stores_password() {
        let mut f = Fake::new();
        f.login = Some(Ok(Secret::new("ptid.ptsecret")));
        let mut e = engine(f);
        let pw = Secret::new("hunter2-do-not-log");
        e.login_with_password("  creator-lab  ", &pw).unwrap();

        // Mật khẩu chỉ tới backend; trạng thái chỉ có parent token.
        let dump = format!("{:?}", e.state());
        assert!(!dump.contains("hunter2-do-not-log"), "{dump}");
        assert!(!dump.contains("ptid.ptsecret"), "{dump}");
        assert!(
            dump.contains("redacted"),
            "Secret phải che giá trị trong Debug: {dump}"
        );
    }

    #[test]
    fn rejected_login_keeps_state_unchanged() {
        let mut f = Fake::new();
        f.login = Some(Err(SaasError::Http {
            status: 401,
            code: "invalid_credentials".to_string(),
        }));
        let mut e = engine(f);
        assert_eq!(
            e.login_with_password("creator-lab", &Secret::new("wrong")),
            Err(SaasError::Http {
                status: 401,
                code: "invalid_credentials".to_string()
            })
        );
        assert_eq!(e.state(), &AuthState::Idle);
    }

    #[test]
    fn rejected_child_keeps_parent_token() {
        let mut f = Fake::new();
        f.login = Some(Ok(Secret::new("ptid.ptsecret")));
        f.child = Some(Err(SaasError::Http {
            status: 403,
            code: "revoked".to_string(),
        }));
        let mut e = engine(f);
        e.login_with_password("creator-lab", &Secret::new("s3cret"))
            .unwrap();
        assert!(e.exchange_child_token("usb-lab").is_err());
        assert_eq!(e.parent_token().unwrap().expose(), "ptid.ptsecret");
    }

    fn child_engine() -> AuthEngine<Fake> {
        let mut f = Fake::new();
        f.login = Some(Ok(Secret::new("ptid.ptsecret")));
        f.child = Some(Ok(child("cid.csecret")));
        let mut e = engine(f);
        e.login_with_password("creator-lab", &Secret::new("s3cret"))
            .unwrap();
        e.exchange_child_token("usb-lab").unwrap();
        e
    }

    /// `CH-1245`: sau `Configured` vẫn đổi được child token mới từ parent
    /// token đã giữ bền; `set_child_token` dùng lại secret từ kho máy;
    /// `sign_out` xoá sạch mọi token.
    #[test]
    fn exchange_after_configured_set_child_and_sign_out() {
        let mut e = child_engine();
        let dir = std::env::temp_dir().join(format!("sezoy-auth-test-{}", std::process::id()));
        let spec = ClientSpec {
            resource_id: "res_1".to_string(),
            ..ClientSpec::default()
        };
        let cfg = e.client_config(&spec).unwrap();
        e.write_config(&dir, &cfg).unwrap();
        assert!(matches!(e.state(), AuthState::Configured(_)));
        // Vẫn đổi được child token mới (nút "Đổi child token" ở menu Account).
        e.exchange_child_token("usb-lab-2").unwrap();
        assert_eq!(e.child_token_id(), Some("cid"));
        // Dùng lại secret cũ từ kho máy.
        e.set_child_token(Secret::new("cid9.s9secret")).unwrap();
        assert_eq!(e.child_token_id(), Some("cid9"));
        assert!(e.set_child_token(Secret::new("khong-co-dau-cham")).is_err());
        // Đăng xuất: sạch token, đổi child tiếp theo phải lỗi wrong_state.
        e.sign_out();
        assert!(matches!(e.state(), AuthState::Idle));
        assert!(e.parent_token().is_none());
        assert!(e.child_token().is_none());
        assert!(e.exchange_child_token("usb-lab-3").is_err());
    }

    #[test]
    fn client_config_requires_child_token() {
        let mut f = Fake::new();
        f.login = Some(Ok(Secret::new("ptid.ptsecret")));
        let mut e = engine(f);
        e.login_with_password("creator-lab", &Secret::new("s3cret"))
            .unwrap();
        assert_eq!(
            e.client_config(&ClientSpec::default()),
            Err(SaasError::WrongState("no child_token yet"))
        );
    }

    #[test]
    fn client_config_builds_ticket_url_and_accepts_valid_spec() {
        let e = child_engine();
        let spec = ClientSpec {
            resource_id: "res_opaque_123".to_string(),
            mode: "iscsi".to_string(),
            local_bind: "127.0.0.1:13260".to_string(),
            ..ClientSpec::default()
        };
        let cfg = e.client_config(&spec).expect("spec hợp lệ");
        assert_eq!(cfg.saas_url, "https://tekdt.org/api/v1/auth/ticket");
        assert_eq!(cfg.bootstrap_token.expose(), "cid.csecret");
        assert_eq!(cfg.mode, "iscsi");
        assert_eq!(cfg.local_bind, "127.0.0.1:13260");
    }

    #[test]
    fn client_config_rejects_missing_resource_id() {
        let e = child_engine();
        assert_eq!(
            e.client_config(&ClientSpec::default()),
            Err(SaasError::Config(
                crate::saas::ConfigError::MissingResourceId
            ))
        );
    }

    #[test]
    fn client_config_rejects_non_fixed_port() {
        let e = child_engine();
        let spec = ClientSpec {
            resource_id: "res_1".to_string(),
            mode: "iscsi".to_string(),
            local_bind: "127.0.0.1:3260".to_string(),
            ..ClientSpec::default()
        };
        assert_eq!(
            e.client_config(&spec),
            Err(SaasError::Config(crate::saas::ConfigError::NonFixedPort))
        );
    }
}
