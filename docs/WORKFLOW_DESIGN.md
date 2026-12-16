# Thiết kế: module workflow cho Creator (job backend + webflow frontend)

> Phạm vi: `D:\Github\sezoy-creator`. Tài liệu này chốt kiến trúc **trước khi code**;
> chưa thêm gate/inventory mới. Nội dung dùng tiếng Việt, giữ thuật ngữ kỹ thuật Anh.

## 1. Bối cảnh & mục tiêu

Creator hiện đã có **workflow ghi đĩa** phía core, nhưng:

1. Nó **không có đường vào từ GUI** (chỉ test/example gọi), nên GUI chưa theo dõi được
   tiến trình trên đĩa/phân vùng.
2. Chưa có **module workflow cho frontend**: chưa điều phối được chuỗi
   `SaaS auth → chọn đĩa → kiểm asset → dựng media → ghi đĩa`, chưa có kênh tiến độ
   tới trình duyệt, chưa có nơi nhận JSON (kết quả SaaS/asset) của một tiến trình thống nhất.

Mục tiêu: thêm **một tiến trình hoàn chỉnh trên GUI**, chia hai module rõ ràng:

- **Module A (`src/job.rs`)** — bộ chạy nền + trạng thái job, nối sâu vào core
  (`mediapipe`, `media`, `assetsdir`, `device`, `writer`) và phát tiến độ.
- **Module B (`src/webflow.rs`)** — luồng tiến trình cho frontend: gom các stage,
  ánh xạ tiến độ con thành một thanh duy nhất, cung cấp dữ liệu cho HTTP view.

### Quyết định đã chốt (owner)

| Vấn đề | Chốt |
|---|---|
| Kênh tiến độ GUI | **Cả hai**: polling `GET /api/job` trước, SSE `GET /api/job/stream` sau |
| Phạm vi ghi của GUI | **Cả hai chế độ**: mặc định dựng cây file (an toàn, `OD-133`); ghi đĩa thật khi người dùng chọn rõ + xác nhận |
| Đích ghi khi **đã chọn đĩa** (`CH-1251`, thay dòng trên) | Đĩa đã chọn là **đích ghi thật**: USB (`removable`) ⇒ `ghi-dia`/`WholeDevice`; đĩa hệ thống ⇒ `ghi-dia`/`Sidecar`. Máy chủ **từ chối** `cay-file` (`409 wrong_destination`) khi có đĩa ghi được đang chọn, nên không còn cảnh "tạo USB boot" chỉ dựng cây trong `.run-out` rồi báo `done: N files` |
| Thứ tự triển khai | Design doc trước, rồi code chia đơn vị |

## 2. Hiện trạng (đo từ mã, kèm `file:line`)

**Đã có (backend đĩa):**

- `src/workflow.rs:42` — `GiaiDoan` 10 giai đoạn; `:57` nhãn; `:79`/`:96` dải % đầu/cuối;
  `:114` `TienDo { phase, part_tram, byte, thong_diep }`; `:126` trait `TheoDoi`
  (`report` + `cancelled`); `:166` `Chay` runner (`:182` `enter`, `:200` `progress_inside`,
  `:218` `progress_bytes`, `:241` `finish_phase`). Test ghim bất biến tiến độ tăng đơn điệu
  và dải % liền mạch (`:301`, `:341`).
- `src/mediapipe.rs:114` — `create_media(&mut D, &YeuCauMedia, &mut T)` sinh media thật
  (bảng phân vùng + ESP + DATA), đúng thứ tự `OD-151`; `YeuCauMedia` (`:59`), `KetQuaMedia` (`:85`).
- Cổng an toàn nằm **ngoài** `create_media`: `device::plan_write` + `writer::final_gate`
  (xem ghi chú `mediapipe.rs:108-113`).

**Chưa có (frontend + job):**

- `create_media` chỉ được gọi ở test (`mediapipe.rs:703,716,…`) và `examples/mediapipe-test.rs:95`.
- `src/main.rs:73-79` chỉ có `mok-gen, mok-check, auth-device, auth-login, serve,
  build-media, fetch-assets` — **không có** lệnh ghi đĩa.
- `build-media` (`main.rs:794`) ghi **cây file** (`:1015`), không ghi đĩa vật lý.
- `src/httpview.rs:191-222` route hiện tại: `status, i18n, auth/*, devices,
  device/select, device/confirm, media/targets, media/assets` — **không có** route job/progress.
- `httpview.rs:613` `serve` chạy **đơn luồng blocking**; toàn repo không có
  `thread::spawn`/`Arc<Mutex>`/SSE.
- HTML chỉ có thanh **quota** (`httpview.rs:730` `<progress id="qbar">`), không có thanh ghi/format.
- `src/saas.rs` + `src/auth.rs` chỉ xác thực (device grant, login, child token). Không có
  vòng nhận JSON/lệnh ngoài poll. `LOCAL_BIND_PORT = 13260` (`saas.rs:85`).

## 3. Kiến trúc tổng thể

```text
 trình duyệt (HTML/JS)
   │  POST /api/job/start | /api/job/cancel
   │  GET  /api/job         (polling)      ──► Module B (webflow) ──► snapshot JSON
   │  GET  /api/job/stream  (SSE, sau)     ──► Module B stream
   ▼
 httpview.rs (loopback, CSRF)  ──► WebFlow (Module B)  ──► JobStore (Module A)
                                                              │  std::thread::spawn
                                                              ▼
                                             create_media(...)  /  assetsdir::write_tree(...)
                                                              │  TheoDoi::report / cancelled
                                                              ▼
                                                       JobStore (Arc<Mutex<Job>>)
```

Nguyên tắc: **HTTP loop vẫn đơn luồng**; chỉ job chạy nền. `HttpView` giữ `WebFlow`
(trong đó có `JobStore`), các route chỉ đọc snapshot hoặc đặt cờ huỷ — không chặn loop.

## 4. Module A — `src/job.rs` (bộ chạy nền + trạng thái job)

### 4.1 Kiểu dữ liệu

```rust
pub enum TrangThaiJob { ChoChay, DangChay, HoanTat, HuyBo, Loi }

pub struct Job {
    pub id: u64,
    pub trang_thai: TrangThaiJob,
    pub giai_doan: GiaiDoan,          // tái dùng enum của workflow.rs
    pub part_tram: f32,               // 0..=100, toàn job
    pub byte: Option<(u64, u64)>,     // (đã làm, tổng) trong giai đoạn hiện tại
    pub log: Vec<String>,             // log ngắn, cắt trần (ví dụ 200 dòng)
    pub ket_qua: Option<KetQuaMedia>, // khi ghi đĩa thật
    pub loi: Option<String>,
}

pub struct JobStore {
    inner: Arc<Mutex<Job>>,
    cancel: Arc<AtomicBool>,
}
```

### 4.2 Cầu nối `TheoDoi`

```rust
pub struct JobTheoDoi<'a> { store: &'a JobStore }
impl TheoDoi for JobTheoDoi<'_> {
    fn report(&mut self, t: &TienDo) { /* ghi t vào Job, đẩy dòng log */ }
    fn cancelled(&self) -> bool { self.store.cancel.load(Ordering::Relaxed) }
}
```

`create_media` giữ nguyên chữ ký; chỉ cần truyền `&mut JobTheoDoi`.

### 4.3 Đơn vị yêu cầu "sở hữu" (owned)

`YeuCauMedia<'a>` mượn `&str`/`&[...]`; để đưa sang `thread::spawn` cần bản owned:

```rust
pub struct YeuCauOwned {
    pub device: String,
    pub total_byte: u64,
    pub table: TableKind,
    pub datafs: DataFs,
    pub label: String,
    pub files: Vec<(String, Vec<u8>)>,
    pub need_ky_tu: bool,
}
```

Worker tự mở thiết bị rồi gọi `create_media`:

```rust
pub fn start_write_job(store: JobStore, yc: YeuCauOwned) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // OpenOptions::new().read(true).write(true).open(&yc.device)
        // create_media(&mut f, &yc.as_borrowed(), &mut JobTheoDoi { store: &store })
    })
}
```

### 4.4 Hai chế độ (khớp quyết định owner)

- `CheDo::CayFile` → `assetsdir::write_tree` (an toàn, `OD-133`), tiến độ theo số file/byte.
- `CheDo::GhiDia` → `create_media` (destructive), **chỉ** sau `plan_write` + `final_gate` + xác nhận.

### 4.5 Tiến độ hạt mịn (mở rộng nhẹ `TienDo`)

Thêm tối thiểu, không phá chữ ký cũ:

```rust
pub struct TienDo {
    pub phase: GiaiDoan,
    pub part_tram: f32,
    pub byte: Option<(u64, u64)>,
    pub thong_diep: String,
    pub buoc_con: Option<(u16, u16)>, // (bước, tổng) trong giai đoạn, ví dụ format ESP khối 12/40
}
```

Giữ bất biến: `part_tram` tăng đơn điệu; dải % các `GiaiDoan` liền mạch (test sẵn có
`workflow.rs:301`,`:341` phải còn xanh).

## 5. Module B — `src/webflow.rs` (luồng tiến trình cho GUI)

### 5.1 Trạng thái

```rust
pub enum Stage { SaasAuth, Fetch, BuildMedia, WriteDisk, Xong }

pub struct TienTrinh {
    pub stage: Stage,
    pub trang_thai: TrangThaiJob,
    pub part_tram: f32,               // toàn tiến trình
    pub chi_tiet: String,             // JSON tóm tắt của stage hiện tại
}
```

### 5.2 Ánh xạ tiến độ (một thanh duy nhất)

| Stage | Dải % | Nguồn tiến độ con |
|---|---|---|
| `SaasAuth` | 0–10 | từng bước authorize→poll→child→config |
| `Fetch` | 10–25 | byte tải asset (nếu bật `--fetch`) |
| `BuildMedia` | 25–40 | file/byte cây media (`write_tree`) |
| `WriteDisk` | 40–100 | `TienDo.part_tram` của job (`create_media`) |
| `Xong` | 100 | — |

Dải phải **liền mạch** (test kiểu `workflow.rs:341`). Người dùng bỏ qua stage (ví dụ không
fetch) thì stage đó chuyển thẳng "bỏ qua" và dải % nối tiếp, không giật lùi.

### 5.3 API HTTP mới (giữ CSRF/loopback như `httpview.rs:9-23`)

| Route | Method | Ý nghĩa |
|---|---|---|
| `/api/job/start` | POST | `{mode, device_id, table, datafs, label, target}` → spawn job |
| `/api/job` | GET | snapshot JSON để GUI poll |
| `/api/job/cancel` | POST | đặt cờ huỷ (cooperative) |
| `/api/job/stream` | GET | SSE `text/event-stream` (bước sau) |

Snapshot `GET /api/job`:

```json
{
  "id": 7, "stage": "WriteDisk", "state": "running",
  "progress": 63.5, "phase": "Formatting data partition",
  "bytes": [12345678, 40000000],
  "detail": "DATA ext4 12/40",
  "log": ["...", "..."],
  "result": null, "error": null
}
```

Không bao giờ trả token/secret; body nhận ≤ `MAX_BODY_BYTES` (`httpview.rs:39`).

### 5.4 Thứ tự bắt buộc khi `mode = ghi_dia`

1. Thiết bị đã chọn và `format_precondition(dev)` **không** từ chối
   (`httpview.rs:431` logic sẵn có).
2. `device::plan_write` cho phép ghi.
3. `writer::final_gate` đạt.
4. Đã xác nhận ≥ 2 (`/api/device/confirm`, `httpview.rs:443`).
5. Mới `start_write_job` → `create_media`.

Thiếu bước nào ⇒ `409` kèm lý do, **không** spawn.

### 5.5 Tầng SaaS (nhận JSON)

Các bước auth (`auth.rs:82,86,95,104`) được bọc thành stage `SaasAuth` có trạng thái từng
bước; JSON trả về (quota, `child_token_id`, lỗi) đưa vào `chi_tiet`/`log` của tiến trình.
Không thêm kênh mạng mới ngoài `saas.rs`; không lưu secret trong job.

### 5.6 GUI (HTML nhúng)

- Thêm thẻ "Tiến trình": `<progress id="jbar" max="100">` + `#jtext` + `#jlog`.
- Nút "Bắt đầu" (chọn chế độ an toàn/ghi thật) + "Huỷ".
- Polling: JS gọi `GET /api/job` ~500 ms khi `state=running`; SSE thay thế sau.
- **U4 (đã chốt 2026-12-18):** `GET /api/job/stream` là SSE **một phát** — mỗi
  kết nối phát một `data:` + `retry: 500` rồi đóng, JS `fetch` lại. Lý do: HTTP
  loop đơn luồng (§3 "không chặn loop") và native `EventSource` không gửi được
  header CSRF `x-sezoy-request`; stream giữ mở phải đổi kiến trúc loop.
- Chuỗi hiển thị **chỉ** qua `LOCATES/{en,cn,vi}.json` + `data-i18n` sẵn có;
  **không** tạo module i18n mới, **không** sửa `i18n.rs` (owner đã chốt).

## 6. Bất biến an ninh & an toàn

1. **Loopback + CSRF + Host/Origin** như mọi `/api/*` (`httpview.rs:171-189`).
2. **Fail-closed**: thiếu `plan_write`/`final_gate`/xác nhận ⇒ từ chối, không ghi.
3. **Huỷ cooperative**: `TheoDoi::cancelled()` (đã có); job kiểm ở mỗi giai đoạn.
4. **Không rò secret**: job JSON chỉ chứa trạng thái/tiến độ; token nằm trong
   `sezoy-client.json` như hiện tại.
5. **Không đoán thiết bị**: dùng `DeviceSource` (`devicesrc.rs`) + `device_id` đã chọn.
6. **Một tiến trình tại một thời điểm**: `JobStore` từ chối `start` khi đang `DangChay` (`409`).

## 7. Chia đơn vị (mỗi đơn vị: 1 `CH-*` + 1 `REV-*` + 1 dòng ledger)

| Đơn vị | Nội dung | Test | Rollback |
|---|---|---|---|
| **U1 — Module A** | `job.rs` + `YeuCauOwned` + `start_write_job` + `JobTheoDoi`; chưa nối HTTP | tiến độ vào store tăng đơn điệu; cờ huỷ; map lỗi | `git revert` |
| **U2 — webflow + polling** | `webflow.rs` + `POST /api/job/start`, `GET /api/job`, `POST /api/job/cancel`; chế độ `CayFile`; thanh tiến trình GUI | snapshot đúng schema; 403 thiếu CSRF; 409 thiếu xác nhận | `git revert` |
| **U3 — ghi thật** | nối `GhiDia` qua `plan_write`+`final_gate`+confirm; tiến độ hạt mịn theo phân vùng | từ chối đĩa hệ thống; ghi vào file ảnh (test được bằng `D: Read+Write+Seek`) | `git revert` |
| **U4 — SSE** | `GET /api/job/stream` `text/event-stream` (giữ CSRF) + JS `fetch` đọc `data:`/`retry` thay `setInterval` | one-shot: mỗi kết nối một snapshot đúng schema + `retry`; CSRF vẫn 403 khi thiếu header | `git revert` |

Thứ tự làm: U1 → U2 → U3 → U4. Mỗi đơn vị phải xanh `cargo test --lib`, `clippy`, và
(khi chạm HTTP) test route mới; cập nhật sổ theo `AGENTS.md`.

## 8. Không làm trong loạt này

- `APFS` — owner chủ đích hoãn (`OD-157`).
- Refactor i18n (`i18n.rs`, `LOCATES/*`) — giữ nguyên cơ chế hiện tại.
- SMB — đã bị loại bỏ.
- Thêm gate/inventory/`doc-*` mới (đóng băng gate farm).

## 9. Tham chiếu

- `src/workflow.rs:42,114,126,166` — luồng + tiến độ + huỷ.
- `src/mediapipe.rs:59,85,114` — yêu cầu/kết quả/`create_media`.
- `src/httpview.rs:39,122,167,191-222,443,613,730` — view, route, xác nhận, serve, HTML.
- `src/main.rs:73-79,480,794,1015` — subcommand, serve, build-media, ghi cây file.
- `src/saas.rs:85,611,629,642` — port loopback, endpoint, auth/poll.
- `src/auth.rs:82,86,95,104` — các bước auth.