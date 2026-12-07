# Thiết kế: màn hình xác thực GUI + lưu phiên 30 ngày (Creator)

> Phạm vi: `D:\Github\sezoy-creator`. Tài liệu chốt kiến trúc **trước khi code**, theo
> đúng cách `docs/WORKFLOW_DESIGN.md` đã làm. Owner chốt ngày 2026-12-07.

## 1. Bối cảnh & yêu cầu (owner)

Creator chạy trên **máy khách/kỹ thuật viên** (program tối thiểu: tạo phân vùng/ổ đĩa +
mã xác thực để boot trực tiếp tới SEZOY binary ở VPS). Người dùng cuối **không** biết
`--iso`, `--client-config`, biến môi trường — nên đường GUI phải **một mạch** và tự lo.

Owner nêu (2026-12-07):

1. **GUI một đường dẫn duy nhất**: mở Creator → xác thực → chọn bước tạo phân vùng/ổ đĩa.
2. **Màn hình đăng nhập/xác thực hiện TRƯỚC** màn hình chọn bước.
3. Hai cách xác thực (khớp `OD-037`): **tài khoản** (`client_account`+`client_password`)
   hoặc **parent_token**. Ô nhập parent_token **bắt buộc `type=password`** — kỹ thuật viên
   đăng nhập trên máy người dùng cuối thì người dùng cuối **không đọc được** token.
4. **Toggle "lưu xác thực" — mặc định TẮT.** Chỉ khi kỹ thuật viên tự tick (máy của họ,
   tạo USB hàng loạt) mới lưu. Bật ⇒ hiện **cảnh báo rõ** "ghi thông tin xác thực ra đĩa".
5. **Lưu phiên 30 ngày**: mở lại trong 30 ngày ⇒ **không** cần đăng nhập; có tương tác thì
   **reset bộ đếm**; quá 30 ngày không tương tác ⇒ buộc đăng nhập lại.
6. **Không lưu credential RAW** trên máy.
7. **child_token KHÔNG lưu** trên máy Creator — nó chỉ sống trên media (`autoexec.ipxe`),
   vòng đời/hạn do SaaS quản (`OD-015`). Máy Creator không cần giữ.

## 2. Quyết định đã chốt (owner, 2026-12-07)

| Điểm | Chốt |
|---|---|
| Envelope lưu | **Mã hoá OS-native + envelope JSON có `exp`**, KHÔNG JWT, KHÔNG hash một chiều |
| Windows | **DPAPI** `CryptProtectData`/`CryptUnprotectData` (user-scope) — cùng crate `windows-sys` đã có |
| Linux | File `0600` + **AES-GCM**, khoá = HKDF(`/etc/machine-id` + uid + salt). **Cảnh báo rõ yếu hơn DPAPI** trong UI/doc |
| Vị trí lưu | `%LOCALAPPDATA%\sezoy-creator\` (Win) · `~/.local/share/sezoy-creator/` (Linux) |
| Cái được lưu | **Chỉ `parent_token`** (đã mã hoá) + `exp`/`last_seen`/`machine`. **Không** lưu `child_token` |
| i18n | en/cn/vi qua `LOCATES/*.json` sẵn có (`OD-014`) |

### 2.1. Vì sao KHÔNG JWT và KHÔNG hash một chiều (đo được, không suy đoán)

Auto-login 30 ngày đòi hỏi **khôi phục được** `parent_token` để gọi SaaS mint `child_token`
(`POST /api/v1/child-token`). Đo từ `src/saas.rs`:

* **Hash một chiều** chỉ **kiểm** được, không **tái tạo** được ⇒ mở Creator "qua form" nhưng
  **không tạo nổi media** (không có child token). Sai mục đích.
* **JWT ký bằng chính `parent_token` (HS256)**: (a) muốn verify phải có khoá ký ⇒ vẫn cần
  `parent_token` RAW ⇒ quẩn, không auto-login được; (b) nếu bỏ verify thì chữ ký vô nghĩa;
  (c) cầm JWT **không** gọi được SaaS (SaaS cần token RAW) ⇒ file lưu ra **trơ**.
* ⇒ Cách đúng để *không RAW mà vẫn khôi phục*: **mã hoá có khoá do HĐH giữ** (DPAPI/keyring),
  không phải băm.

## 3. Kiến trúc

```text
                 ┌──────────────── Creator (máy khách/kỹ thuật viên) ─────────────────┐
  mở Creator ──► │ httpview (HTML) ──► GET /api/status                              │
                 │   │ state=idle ─────────────► màn hình ĐĂNG NHẬP (2 tab)          │
                 │   │ state=configured ───────► màn hình TẠO MEDIA (bỏ qua login)   │
                 │   ▼                                                               │
                 │ POST /api/auth/login   (account+password)  ─┐                     │
                 │ POST /api/auth/child   (parent_token)      ─┼─► AuthEngine         │
                 │ POST /api/auth/device/* (RFC 8628, giữ nguyên)                 │
                 │   │                                          │                    │
                 │   │  ┌── toggle "lưu" BẬT ──► session::save(parent_token, fp)    │
                 │   │  └── toggle TẮT ────────► không ghi gì                       │
                 │   ▼                                                               │
                 │ POST /api/job/start ──► fetch-assets ──► chọn target/đĩa ──► media │
                 └───────────────────────────────────────────────────────────────────┘
                                        │ parent_token (giải mã) ──► SaaS
                                        ▼
                       SaaS: /api/v1/parent-token · /api/v1/child-token (mint child)
```

**Nguyên tắc:** một `AuthEngine` (đã có), hai view (CLI + HTML) — `OD-014`. Màn hình login
là **chặn đầu**: `state != configured` ⇒ GUI chỉ hiện form login + toggle; các bước
target/đĩa/media **ẩn**.

## 4. Module mới — `src/session.rs` (envelope mã hoá + TTL)

Đơn vị thuần về logic, chỉ chạm đĩa ở tầng mỏng; **test được không cần HĐH** bằng backend giả.

```rust
/// Trạng thái phiên lưu trên máy. KHÔNG chứa `child_token`.
pub struct PhienLuu {
    pub v: u8,               // schema = 1
    pub exp: String,         // RFC3339 — hết hạn tuyệt đối (last_seen + 30d)
    pub last_seen: String,   // RFC3339 — reset mỗi tương tác
    pub machine: String,     // fingerprint máy (bind)
    pub blob: String,        // base64 của parent_token ĐÃ MÃ HOÁ
}

/// Cổng mã hoá OS-native — tách để test bằng backend giả.
pub trait KhoaMay {
    fn ma_hoa(&self, plain: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien>;
    fn giai_ma(&self, blob: &[u8], bind: &[u8]) -> Result<Vec<u8>, LoiPhien>;
    fn fingerprint(&self) -> Result<String, LoiPhien>;
}

/// Windows: DPAPI (`windows-sys`, feature `Win32_Security_Cryptography`).
pub struct Dpapi;          // CryptProtectData / CryptUnprotectData, user-scope
/// Linux: AES-GCM, khoá = HKDF(machine-id + uid + salt cố định).
pub struct AesMayLinux;
```

Hàm thuần (test được, không chạm HĐH):

```rust
pub fn con_han(p: &PhienLuu, now: &str, ttl_days: u32) -> bool;   // now < exp
pub fn can_reset(p: &mut PhienLuu, now: &str);                     // set last_seen, exp=now+ttl
pub fn duong_dan() -> PathBuf;                                     // %LOCALAPPDATA% / XDG
```

**Bất biến:**
1. Ghi file: tạo thư mục nếu thiếu, ghi atomic (`fetch::write_atomic`), quyền `0600` (Unix).
2. `exp` tính từ `last_seen + 30 ngày` (trượt). Mỗi lần mở Creator hoặc `job/start` gọi
   `can_reset` ⇒ đẩy `last_seen`/`exp`.
3. Giải mã hỏng (sai máy / file sửa) ⇒ **xoá file + về `idle`**, không panic.
4. Toggle TẮT ⇒ không ghi file nào; nếu file cũ tồn tại ⇒ **xoá** (fail-safe).

## 5. Nối vào `httpview.rs`

### 5.1. Route mới

| Route | Method | Ý nghĩa |
|---|---|---|
| `/api/session` | GET | Trạng thái phiên lưu: `{saved: bool, exp, last_seen, machine_ok}` (không lộ blob) |
| `/api/session/save` | POST `{save: bool}` | Bật/tắt lưu; `true` ⇒ `session::save` với `parent_token` hiện có |
| `/api/auth/login` | POST (đã có) | Nhận **thêm** trường `save: bool` để lưu ngay sau khi mint parent token |

Giữ CSRF (`x-sezoy-request`) + Host/Origin loopback cho mọi `/api/*` như hiện tại.

### 5.2. Khởi động `serve`

`cmd_serve` (`main.rs:579`) hiện resume `sezoy-client.json`. Bổ sung: đọc `session::load()`;
nếu `con_han` và giải mã được ⇒ nạp `parent_token` vào `AuthEngine` ⇒ `state=configured`
⇒ GUI **bỏ qua** login. Hỏng/hết hạn ⇒ xoá + `idle`.

### 5.3. HTML/JS (`webui/`)

Thêm **hai khối**, ẩn/hiện theo `state`:

* **Khối ĐĂNG NHẬP** (hiện khi `state ∈ {idle, have_parent_token}`):
  * 2 tab: **Tài khoản** (account + password, cả hai `type=password`) | **Parent token**
    (`type=password`).
  * **Toggle "Lưu đăng nhập (30 ngày)"** — mặc định **OFF**.
  * Khi tick: hộp cảnh báo `data-i18n="save_warn"` hiện rõ:
    *"Thông tin xác thực sẽ được ghi ra đĩa máy này (đã mã hoá). Chỉ dùng trên máy của
    kỹ thuật viên."*
  * Nút "Đăng nhập" → `POST /api/auth/login` (hoặc `/api/auth/child` cho token).
* **Khối TẠO MEDIA** (chỉ hiện khi `state=configured`): các bước hiện có (chọn target →
  chọn đĩa → xác nhận → job) + đường `fetch-assets` tự động trước khi dựng.

Chuỗi **chỉ** qua `LOCATES/{en,cn,vi}.json` + `data-i18n` (đúng `OD-014`; **không** sửa
`i18n.rs`, **không** tạo module i18n mới).

## 6. Bỏ tàn dư `--iso` / `SEZOY_ISO`

`iPXE .iso` là **asset ghim sẵn** (`assets.rs` — `IpxeIsoX64Sb`/`Aa64Sb`, có sha256 + URL
nguồn chính thức). Đường `mediabuild` đã dùng `ipxe.lkrn`/`shim_ipxe.efi` trực tiếp, KHÔNG
`loopback .iso`. ⇒

1. `serve`/`start_cay`: **bỏ** yêu cầu `--iso`; trước khi dựng, gọi `fetch::ensure_all`
   cho asset thiếu (tự tải + kiểm hash) vào assets dir mặc định.
2. `run.sh`/`run.bat`: **bỏ** `SEZOY_ISO` (tôi đã thêm nhầm ở `OD-189`).
3. `--iso` CLI (nếu còn) chỉ giữ cho đường lab cũ; không dùng ở GUI.

## 7. Bất biến an ninh

1. **Không lưu RAW**: `parent_token` luôn nằm trong blob đã mã hoá OS-native.
2. **Không log/echo** token/password (đã có test `login_never_echoes_password_or_token`).
3. **Bind máy**: fingerprint trong entropy/AAD ⇒ copy file sang máy khác giải mã hỏng.
4. **Fail-closed**: giải mã lỗi / hết hạn / sai máy ⇒ xoá + buộc login lại; **không** đoán.
5. **Toggle mặc định OFF**: chạy trên máy người dùng cuối không ghi gì.
6. **child_token không lên đĩa Creator**.

## 8. Chia đơn vị (mỗi đơn vị: 1 `CH-*` + 1 `REV-*` + 1 dòng ledger)

| Đơn vị | Nội dung | Test | Rollback |
|---|---|---|---|
| **V1 — `session.rs`** | Envelope + `KhoaMay` (DPAPI/AES-May) + hàm thuần `con_han`/`can_reset`/`duong_dan`; chưa nối HTTP | test hàm thuần (hết hạn, reset, sai máy) bằng backend giả; DPAPI test gated `cfg(windows)` | `git revert` |
| **V2 — route phiên** | `GET /api/session`, `POST /api/session/save`; `auth/login` nhận `save`; CSRF/Host giữ | snapshot đúng schema, 403 thiếu CSRF, save off ⇒ không ghi file, on ⇒ giải mã lại được | `git revert` |
| **V3 — GUI login** | Khối đăng nhập (2 tab, password, toggle OFF + cảnh báo) + ẩn/hiện theo `state`; i18n en/cn/vi | `index_html` có `data-i18n` cho mọi chuỗi mới; toggle default off | `git revert` |
| **V4 — resume + một mạch** | `serve` resume phiên; bỏ `--iso`/`SEZOY_ISO`; tự `fetch-assets` trước khi dựng | mở lại trong 30d ⇒ `configured`, bỏ login; quá hạn ⇒ `idle` | `git revert` |

Thứ tự: V1 → V2 → V3 → V4. Mỗi đơn vị xanh `cargo test`, `clippy` (không tăng warning),
và (khi chạm HTTP/i18n) test route + `data-i18n` mới.

## 9. Không làm trong loạt này

- Keyring/secret-service cho Linux (làm sau; hiện dùng file 0600 + AES-GCM, ghi rõ yếu hơn).
- Refactor i18n (`i18n.rs`, `LOCATES/*`) — giữ nguyên (`OD-014`).
- Machine-binding như bảo đảm chống chia sẻ (`OD-038` điểm 4: UUID spoof được — chỉ tăng chi phí).
- Đổi cơ chế `child_token`/`autoexec.ipxe` (giữ nguyên).

## 10. Tham chiếu

- `prompt/SEZOY_CONNECTOR_TESTBED_REVISED_v2.2.md` `OD-014` (Creator: CLI+HTTP, một state
  hai view, i18n en/cn/vi), `OD-037` (2 tab đăng nhập), `OD-015` (USB không hạn;
  child_token do SaaS quản), `OD-038`, `OQ-12` (UI/UX Creator — chưa chốt, tài liệu này
  bắt đầu chốt phần xác thực).
- `docs/WORKFLOW_DESIGN.md` — mẫu thiết kế trước khi code.
- `src/auth.rs:110,217,235,330,365,378,397` — `AuthState`, `saas_auth[_with_base]`,
  `login_with_password`, `write_config`, `resume_config`, `client_config`.
- `src/saas.rs:67,824,981,1001` — `CONFIG_FILE_NAME`, `ClientConfig`, `write_client_config`,
  `read_client_config`.
- `src/httpview.rs:289,322,347,359,367,1030` — `snapshot`, `begin_device`, `login`, `child`,
  `write_config`, `index_html`.
- `src/main.rs:560-605` — `cmd_serve` resume.
- `src/assets.rs:72-85,186` — asset iPXE `.iso` ghim sẵn; `src/fetch.rs` — tải + kiểm hash.
- `Cargo.toml:26-38` — `windows-sys` (cần thêm feature `Win32_Security_Cryptography`).
