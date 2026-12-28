//! `job.rs` — **bộ chạy nền + trạng thái job** cho GUI (`OD-014`).
//!
//! # Vì sao module này tồn tại
//!
//! [`crate::workflow`] + [`crate::mediapipe`] đã có luồng ghi media **hoàn
//! chỉnh** và báo tiến độ qua [`TheoDoi`]. Nhưng chúng chỉ được gọi từ test và
//! `examples/`: **không** có chỗ nào chạy chúng ở nền cho một GUI đang phục vụ
//! HTTP. Module này bọc luồng đó thành một **job chạy nền** có trạng thái đọc
//! được từ ngoài (view HTTP) mà **không** chặn vòng lặp `serve`.
//!
//! # Nguyên tắc
//!
//! 1. **HTTP loop vẫn đơn luồng.** Chỉ job chạy trên `std::thread`; mọi truy
//!    cập trạng thái đi qua [`JobStore`] (`Arc<Mutex<Job>>`).
//! 2. **Huỷ hợp tác.** [`JobStore::huy`] bật một cờ; [`JobTheoDoi::cancelled`]
//!    trả `true` ⇒ [`Chay`](crate::workflow::Chay) dừng ở giai đoạn kế tiếp.
//! 3. **Không rò secret.** `Job` **chỉ** chứa trạng thái/tiến độ/kết quả; không
//!    token, không đường dẫn bí mật.
//! 4. **Hai chế độ rõ ràng** ([`CheDo`]): dựng **cây file** (an toàn, `OD-133`)
//!    hoặc **ghi đĩa thật** (`create_media`). Cổng an toàn (`plan_write` +
//!    `final_gate`) nằm ở tầng gọi **trước khi** tạo job — xem
//!    `crate::mediapipe` (`create_media` không tự chọn thiết bị).

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::datafs::DataFs;
use crate::mediapipe::{self, KetQuaMedia, YeuCauMedia};
use crate::mkmedia::MediaFile;
use crate::table::TableKind;
use crate::workflow::{GiaiDoan, TheoDoi, TienDo, WorkflowError};

/// Trần số dòng log giữ trong một job (GUI không cần hơn; tránh phình bộ nhớ
/// khi job dài). Dòng cũ nhất bị bỏ.
pub const MAX_LOG: usize = 200;

/// Trạng thái vòng đời của một job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrangThaiJob {
    /// Đã tạo, chưa bắt đầu chạy.
    ChoChay,
    /// Đang chạy trên luồng nền.
    DangChay,
    /// Kết thúc **thành công**.
    HoanTat,
    /// Người dùng huỷ (hoặc luồng tự dừng vì cờ huỷ).
    HuyBo,
    /// Kết thúc vì lỗi.
    Loi,
}

impl TrangThaiJob {
    /// Mã ổn định để đưa vào JSON (`GET /api/job`).
    pub fn ma(&self) -> &'static str {
        match self {
            TrangThaiJob::ChoChay => "queued",
            TrangThaiJob::DangChay => "running",
            TrangThaiJob::HoanTat => "done",
            TrangThaiJob::HuyBo => "cancelled",
            TrangThaiJob::Loi => "error",
        }
    }

    /// Còn chạy (GUI có nên tiếp tục poll không).
    pub fn dang_chay(&self) -> bool {
        matches!(self, TrangThaiJob::DangChay)
    }

    /// Đã ở trạng thái cuối (không còn đổi nữa).
    pub fn ket_thuc(&self) -> bool {
        matches!(
            self,
            TrangThaiJob::HoanTat | TrangThaiJob::HuyBo | TrangThaiJob::Loi
        )
    }
}

/// Chế độ của job (khớp quyết định owner: cả hai chế độ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheDo {
    /// Dựng **cây file** ra thư mục (`OD-133`, không phá đĩa).
    CayFile,
    /// **Ghi đĩa vật lý** — bảng phân vùng + ESP + DATA (`create_media`).
    GhiDia,
}

impl CheDo {
    /// Mã ổn định để đưa vào JSON.
    pub fn ma(&self) -> &'static str {
        match self {
            CheDo::CayFile => "cay-file",
            CheDo::GhiDia => "ghi-dia",
        }
    }
}

/// Trạng thái đầy đủ của một job — snapshot GUI đọc.
///
/// Không chứa secret: chỉ tiến độ, log ngắn, kết quả không bí mật.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: u64,
    pub che_do: CheDo,
    pub trang_thai: TrangThaiJob,
    /// Giai đoạn gần nhất của luồng ghi đĩa (`CheDo::GhiDia`).
    pub giai_doan: GiaiDoan,
    /// Stage whose heading was already printed into the log (no repeats).
    giai_doan_da_ghi: Option<GiaiDoan>,
    /// `0.0..=100.0` — tỉ lệ toàn job.
    pub part_tram: f32,
    /// `(da_lam, tong)` theo byte **trong giai đoạn hiện tại** (nếu có).
    pub byte: Option<(u64, u64)>,
    /// Log ngắn, giới hạn [`MAX_LOG`] dòng.
    pub log: Vec<String>,
    /// Kết quả ghi đĩa (chỉ `CheDo::GhiDia`).
    pub ket_qua: Option<KetQuaMedia>,
    /// Số file đã ghi (chỉ `CheDo::CayFile`).
    pub so_file: Option<usize>,
    /// Lý do lỗi (chỉ `TrangThaiJob::Loi`).
    pub loi: Option<String>,
}

impl Job {
    /// Job mới ở trạng thái [`TrangThaiJob::ChoChay`], tiến độ 0.
    pub fn moi(id: u64, che_do: CheDo) -> Self {
        Job {
            id,
            che_do,
            trang_thai: TrangThaiJob::ChoChay,
            giai_doan: GiaiDoan::KiemTraThietBi,
            giai_doan_da_ghi: None,
            part_tram: 0.0,
            byte: None,
            log: Vec::new(),
            ket_qua: None,
            so_file: None,
            loi: None,
        }
    }

    /// Thêm một dòng log, cắt bớt dòng cũ nếu vượt [`MAX_LOG`].
    /// Print a stage heading into the log when the stage changes (no repeat).
    fn vao_giai_doan(&mut self, g: GiaiDoan) {
        if self.giai_doan_da_ghi != Some(g) {
            self.giai_doan_da_ghi = Some(g);
            self.giai_doan = g;
            self.push_log(format!("== {} ==", g.label()));
        }
    }

    fn push_log(&mut self, s: String) {
        self.log.push(s);
        if self.log.len() > MAX_LOG {
            let du = self.log.len() - MAX_LOG;
            self.log.drain(0..du);
        }
    }
}

/// Kho trạng thái chia sẻ giữa luồng chạy job và view HTTP.
///
/// `Clone` chỉ nhân bản **con trỏ** (`Arc`) — mọi bản sao thấy **cùng** một job.
#[derive(Clone)]
pub struct JobStore {
    inner: Arc<Mutex<Job>>,
    /// Cờ huỷ hợp tác; `TheoDoi::cancelled` đọc nó.
    huy: Arc<AtomicBool>,
}

impl JobStore {
    /// Tạo store cho một job mới (id tăng dần, không tái dùng).
    pub fn moi(che_do: CheDo) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        JobStore {
            inner: Arc::new(Mutex::new(Job::moi(id, che_do))),
            huy: Arc::new(AtomicBool::new(false)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Job> {
        // Không panic khi một luồng khác đã panic giữ lock: trạng thái job vẫn
        // còn nguyên giá trị cuối; GUI đọc được thay vì sập cả server.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Id của job.
    pub fn id(&self) -> u64 {
        self.lock().id
    }

    /// Ảnh chụp trạng thái hiện tại (không giữ lock sau khi trả).
    pub fn snapshot(&self) -> Job {
        self.lock().clone()
    }

    /// Trạng thái hiện tại.
    pub fn trang_thai(&self) -> TrangThaiJob {
        self.lock().trang_thai
    }

    /// Còn chạy.
    pub fn dang_chay(&self) -> bool {
        self.lock().trang_thai.dang_chay()
    }

    /// Đã có ai yêu cầu huỷ chưa.
    pub fn bi_huy(&self) -> bool {
        self.huy.load(Ordering::Relaxed)
    }

    /// Yêu cầu huỷ (hợp tác). Idempotent, an toàn gọi nhiều lần.
    pub fn huy(&self) {
        self.huy.store(true, Ordering::Relaxed);
    }

    /// Ghi thêm một dòng log vào job hiện tại (sự kiện ngoài [`TheoDoi`]).
    pub fn ghi_log(&self, s: impl Into<String>) {
        let mut j = self.lock();
        j.push_log(s.into());
    }

    /// Print a stage heading into the log when the stage changes.
    pub fn vao_giai_doan(&self, g: GiaiDoan) {
        self.lock().vao_giai_doan(g);
    }

    // ---------- cập nhật nội bộ (dùng bởi luồng chạy / bridge) ----------

    fn dat_dang_chay(&self) {
        let mut j = self.lock();
        if j.trang_thai == TrangThaiJob::ChoChay {
            j.trang_thai = TrangThaiJob::DangChay;
        }
    }

    fn cap_nhat_tien_do(&self, t: &TienDo) {
        let mut j = self.lock();
        j.part_tram = t.part_tram.clamp(0.0, 100.0);
        j.byte = t.byte;
        j.vao_giai_doan(t.phase);
        let msg = t.thong_diep.trim();
        // Drop the duplicate stage name and byte progress (the bar already shows %).
        let nhan_tien_do = t.byte.is_some()
            && msg.starts_with(t.phase.label())
            && msg.ends_with(" bytes");
        if !msg.is_empty() && msg != t.phase.label() && !nhan_tien_do {
            j.push_log(msg.to_string());
        }
    }

    fn dat_tien_do_cay(&self, da: usize, tong: usize) {
        let tram = if tong == 0 {
            100.0
        } else {
            (da as f32 / tong as f32) * 100.0
        };
        let mut j = self.lock();
        j.part_tram = tram.clamp(0.0, 100.0);
        j.byte = None;
        if da == tong {
            j.push_log(format!("tree: {da}/{tong} files"));
        }
    }

    fn dat_hoan_tat_dia(&self, kq: KetQuaMedia) {
        let kt = kq.report_ky_tu.trim();
        let ket_qua = format!(
            "result: {} table, ESP {} bytes, DATA {} bytes ({}), {} boot file(s){}",
            kq.table,
            kq.esp_bytes,
            kq.data_bytes,
            kq.determine_form_data,
            kq.so_file,
            if kt.is_empty() {
                String::new()
            } else {
                format!("; {kt}")
            }
        );
        let mut j = self.lock();
        j.vao_giai_doan(GiaiDoan::HoanTat);
        j.trang_thai = TrangThaiJob::HoanTat;
        j.part_tram = 100.0;
        j.ket_qua = Some(kq);
        j.push_log(ket_qua);
        j.push_log("done".to_string());
    }

    fn dat_hoan_tat_cay(&self, so_file: usize) {
        let mut j = self.lock();
        j.vao_giai_doan(GiaiDoan::HoanTat);
        j.trang_thai = TrangThaiJob::HoanTat;
        j.part_tram = 100.0;
        j.so_file = Some(so_file);
        j.push_log(format!("done: {so_file} files"));
    }

    fn dat_huy(&self) {
        let mut j = self.lock();
        j.trang_thai = TrangThaiJob::HuyBo;
        j.push_log("cancelled".to_string());
    }

    fn dat_loi(&self, loi: &str) {
        let mut j = self.lock();
        j.trang_thai = TrangThaiJob::Loi;
        j.loi = Some(loi.to_string());
        j.push_log(format!("error: {loi}"));
    }
}

/// Bridge [`TheoDoi`] → [`JobStore`]: tiến độ vào store, huỷ đọc từ store.
pub struct JobTheoDoi<'a> {
    store: &'a JobStore,
}

impl<'a> JobTheoDoi<'a> {
    pub fn moi(store: &'a JobStore) -> Self {
        JobTheoDoi { store }
    }
}

impl TheoDoi for JobTheoDoi<'_> {
    fn report(&mut self, t: &TienDo) {
        self.store.cap_nhat_tien_do(t);
    }

    fn cancelled(&self) -> bool {
        self.store.bi_huy()
    }
}

/// Yêu cầu ghi media ở dạng **sở hữu** (owned) để đưa sang luồng nền.
///
/// [`YeuCauMedia`] mượn `&str`/`&[...]` không qua được `thread::spawn`; đây là
/// bản owned có [`Self::as_borrowed`] dựng lại view mượn ngay trước khi gọi
/// `create_media`.
#[derive(Debug, Clone)]
pub struct YeuCauOwned {
    pub device: String,
    pub total_byte: u64,
    /// `CH-1303`: định danh ổn định của thiết bị (`Device.id`) lúc người dùng
    /// xác nhận — job kiểm lại trước khi mở handle. `None` ⇒ bỏ qua (test).
    pub expected_id: Option<String>,
    pub table: TableKind,
    pub determine_form_data: DataFs,
    pub label_data: String,
    pub file_boot: Vec<(String, Vec<u8>)>,
    pub need_ky_tu: bool,
    pub device_bi_de_assign_ky_tu: Option<String>,
    /// `core.img` cho nhánh Legacy MBR (None ⇒ chỉ UEFI).
    pub core_img: Option<Vec<u8>>,
    /// `boot.img` 440 B cho MBR sector 0.
    pub boot_img_440: Option<Vec<u8>>,
    /// Che do ghi (`OD-171`): `WholeDevice` = format + tao phan vung;
    /// `Sidecar` = chep vao volume DA GAN, khong dung bang phan vung.
    pub intent: crate::device::Intent,
    /// Volume dich khi `intent == Sidecar` (`C:\`, `/boot/efi`). Bo qua khi
    /// `WholeDevice`.
    pub mount: Option<String>,
    /// `OD-174`: so giay menu boot cho. `0` => mac dinh 3 (xem `executor`).
    pub boot_timeout_seconds: u32,
    /// `OD-176`: kien truc dich — entry tro `BOOTX64`/`BOOTIA32`/`BOOTAA64`.
    /// `None` => executor roi ve x86_64 (duong cu).
    pub arch: Option<crate::TargetArch>,
    /// `OD-176`: firmware dich. `Bios` => entry **bootsector** tren `{bootmgr}`
    /// (Legacy/MBR); `Uefi`/`None` => duong `OD-174`/`OD-175` nhu cu.
    pub firmware: Option<crate::bootplan::Firmware>,
    /// Kích thước sector của thiết bị (`CH-1301`); `0` = chưa đo (512).
    pub sector_size: u64,
    /// Số thứ tự (1-based) của phân vùng ESP khi ghi ké trên **Linux**
    /// (`CH-1301`) — `efibootmgr -p` cần đúng số này, không mặc định 1.
    /// `0` = không áp dụng (Windows/WholeDevice).
    pub sidecar_partition: u32,
}

impl YeuCauOwned {
    /// View mượn để truyền cho [`mediapipe::create_media`].
    pub fn as_borrowed(&self) -> YeuCauMedia<'_> {
        YeuCauMedia {
            device: &self.device,
            total_byte: self.total_byte,
            table: self.table,
            determine_form_data: self.determine_form_data,
            label_data: &self.label_data,
            file_boot: &self.file_boot,
            need_ky_tu: self.need_ky_tu,
            device_bi_de_assign_ky_tu: self.device_bi_de_assign_ky_tu.as_deref(),
            // Nhánh Legacy (MBR) chưa nối vào job — `None` ⇒ chỉ UEFI.
            core_img: self.core_img.as_deref(),
            boot_img_440: self.boot_img_440.as_deref(),
            sector_size: self.sector_size,
        }
    }
}

/// Bọc handle thiết bị thô bằng [`crate::devicebuf::ThietBiDem`] trước khi ghi.
///
/// `CH-1425`: đường GUI mở `\\.\PhysicalDriveN` bằng `File` rồi đưa thẳng cho
/// `create_media`; thiếu lớp bọc thì `fatfs::format_volume` (DATA FAT32) ghi
/// lẻ từng mảnh và Windows trả `os error 87` (parameter incorrect).
fn boc_thiet_bi_ghi<D: Read + Write + Seek>(
    f: D,
    yc: &YeuCauOwned,
) -> Result<crate::devicebuf::ThietBiDem<D>, String> {
    let ss = if yc.sector_size == 0 {
        crate::sector::SectorSize::S512
    } else {
        crate::sector::SectorSize::tu_u64(yc.sector_size)
            .map_err(|e| format!("invalid sector size {}: {e}", yc.sector_size))?
    };
    Ok(crate::devicebuf::ThietBiDem::moi(f, yc.total_byte, ss))
}

/// **Chạy một job ghi đĩa trên thiết bị đã mở** — gọi `create_media`, ghi mọi
/// tiến độ vào `store`, và đặt trạng thái cuối (`HoanTat`/`HuyBo`/`Loi`).
///
/// Tách khỏi việc **mở** thiết bị để test được bằng thiết bị giả trong bộ nhớ.
pub fn chay_ghi_dia<D>(
    store: &JobStore,
    device: &mut D,
    yc: &YeuCauOwned,
) -> Result<KetQuaMedia, WorkflowError>
where
    D: Read + Write + Seek,
{
    store.dat_dang_chay();
    store.vao_giai_doan(GiaiDoan::KiemTraThietBi);
    // `OD-171`: `Sidecar` KHONG dung bang phan vung, chi chep cay file vao
    // volume da gan. Re nhanh o day (khong phai trong `create_media`) de
    // `create_media` giu nguyen bat bien "luon tao bang phan vung".
    if yc.intent == crate::device::Intent::Sidecar {
        let Some(mount) = yc.mount.as_deref() else {
            let e = WorkflowError::Loi("Sidecar is missing the target volume".to_string());
            store.dat_loi(&e.to_string());
            return Err(e);
        };
        store.ghi_log(format!(
            "layout: sidecar (no partition table), {} boot file(s) -> {mount}",
            yc.file_boot.len()
        ));
        if let Err(e) = chep_vao_volume(mount, &yc.file_boot, store) {
            store.dat_loi(&e);
            return Err(WorkflowError::Loi(e));
        }
        // `CH-1303`: Legacy BIOS sidecar cần **file boot sector 512 byte** trên
        // đúng volume vừa chép — `bootmgr` chainload raw sector của file đó, và
        // file đó nạp `core.img`. CLI đã làm bước này; GUI trước đây **thiếu**
        // nên `executor` từ chối entry sau khi đã chép file (luồng hỏng). File
        // phải dựng SAU khi `core.img` có mặt (nó cần LBA thật của core).
        if yc.firmware == Some(crate::bootplan::Firmware::Bios) {
            let Some(boot_code) = yc.boot_img_440.as_deref().filter(|b| b.len() >= 440) else {
                let e = "legacy sidecar needs boot.img (grub toolkit) — \
                         refusing to create a boot entry that points at no file"
                    .to_string();
                store.dat_loi(&e);
                return Err(WorkflowError::Loi(e));
            };
            if let Err(e) = dat_bootsector_legacy(
                mount,
                &boot_code[..440],
                crate::executor::LEGACY_BOOTSECTOR_PATH,
            ) {
                store.dat_loi(&e);
                return Err(WorkflowError::Loi(e));
            }
        }
        // `OD-173`: chep xong moi tao BOOT ENTRY — entry tro toi file vua chep.
        // `bcdboot` + `{fwbootmgr} displayorder` (cach san pham, KHONG dat
        // `{bootmgr} path`). Chay qua `executor` de dung chung ba lop chot.
        // Linux: entry do nhanh efibootmgr cua executor tao (khong qua day).
        store.ghi_log("== Creating boot entry ==");
        #[cfg(not(target_os = "linux"))]
        if let Err(e) =
            tao_boot_entry_sau_khi_chep(mount, yc.boot_timeout_seconds, yc.arch, yc.firmware)
        {
            store.dat_loi(&e);
            return Err(WorkflowError::Loi(e));
        }
        // `CH-1301` (Linux): truoc day nhanh nay chep file xong thi bao xong,
        // khong tao entry nao (Windows-only) — may Linux khong boot duoc entry.
        // Gio tao that qua `executor`/efibootmgr voi so ESP da do.
        #[cfg(target_os = "linux")]
        if let Err(e) = tao_boot_entry(
            &yc.device,
            mount,
            yc.boot_timeout_seconds,
            yc.arch,
            yc.firmware,
            yc.sidecar_partition,
            store,
        ) {
            store.dat_loi(&e);
            return Err(WorkflowError::Loi(e));
        }
        store.dat_hoan_tat_cay(yc.file_boot.len());
        return Ok(KetQuaMedia::sidecar(mount, yc.file_boot.len()));
    }
    store.ghi_log(format!(
        "layout: {} table, {} DATA, label {}, {} boot file(s)",
        yc.table,
        yc.determine_form_data,
        yc.label_data,
        yc.file_boot.len()
    ));
    let mut theo_doi = JobTheoDoi::moi(store);
    let kq = mediapipe::create_media(device, &yc.as_borrowed(), &mut theo_doi);
    match &kq {
        Ok(r) => store.dat_hoan_tat_dia(r.clone()),
        Err(WorkflowError::BiHuy(_)) => store.dat_huy(),
        Err(e) => store.dat_loi(&e.to_string()),
    }
    kq
}

/// Đặt `SEZOY_ALLOW_BOOT_ENTRY=1` **chỉ khi** tới đây đã qua hết cổng an toàn
/// của đường sản phẩm (`device::plan_write` + `writer::final_gate` + xác nhận
/// người dùng + `--allow-system-disk-sidecar`/flush GUI), rồi gọi `f`.
///
/// `executor` đòi biến này để **một** chốt chặn mọi đường không đi qua sản
/// phẩm. Nếu chính đường sản phẩm không đặt nó thì boot entry **không bao giờ**
/// chạy được — lỗ hổng đã đo (job luôn kết thúc ở trạng thái lỗi dù file đã
/// chép xong). Đặt đúng ở đây, không ở `main` hay GUI: chỉ chỗ này mới biết
/// người dùng đã xác nhận.
#[cfg(not(target_os = "linux"))]
pub fn voi_cho_phep_boot_entry<T>(f: impl FnOnce() -> T) -> T {
    // `set_var` không an toàn về mặt dữ liệu khi luồng khác đọc cùng lúc; tiến
    // trình Creator chạy đơn luồng phần này (job chạy tuần tự), nhưng vẫn dùng
    // khoá để chắc chắn.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cu = std::env::var("SEZOY_ALLOW_BOOT_ENTRY").ok();
    std::env::set_var("SEZOY_ALLOW_BOOT_ENTRY", "1");
    let kq = f();
    match cu {
        Some(v) => std::env::set_var("SEZOY_ALLOW_BOOT_ENTRY", v),
        None => std::env::remove_var("SEZOY_ALLOW_BOOT_ENTRY"),
    }
    kq
}

/// Tạo **boot entry** sau khi đã chép file vào volume đã gắn (`OD-173`).
///
/// Dùng `executor` để mọi chốt an toàn đi qua **một** chỗ. Ba điều kiện đã
/// được `executor` kiểm: `SEZOY_ALLOW_BOOT_ENTRY=1`, `{bootmgr}` không tồn tại
/// (⇒ đang ở WinPE), và điểm gắn suy được. Hàm này **không** tự nới chốt nào.
///
/// Trả `Err` kèm lý do thật khi không tạo được — job phải báo lỗi, không được
/// coi "chép file xong" là đủ.
#[cfg(not(target_os = "linux"))]
fn tao_boot_entry(
    mount: &str,
    timeout_seconds: u32,
    arch: Option<crate::TargetArch>,
    firmware: Option<crate::bootplan::Firmware>,
    _partition: u32,
    store: &JobStore,
) -> Result<(), String> {
    // `device_path` o day la DIEM GAN (Sidecar), khong phai `\.\PhysicalDriveN`.
    let script = crate::writer::WriteScript {
        device_id: format!("sidecar:{mount}"),
        device_path: mount.to_string(),
        intent: crate::device::Intent::Sidecar,
        pre: Vec::new(),
        post: vec![crate::writer::WriteAction::BootEntry {
            disk_number: 0,
            path: String::new(),
            timeout_seconds,
            efi_path: arch
                .map(crate::executor::boot_entry_efi_path)
                .unwrap_or_default(),
            // `OD-176`: Legacy => entry `bootsector` tren `{bootmgr}`.
            firmware: firmware.unwrap_or(crate::bootplan::Firmware::Uefi),
            bootsector_path: crate::executor::LEGACY_BOOTSECTOR_PATH.to_string(),
            partition: 0,
        }],
        payload_bytes: 0,
        warnings: Vec::new(),
    };
    let probe = || {
        Some(crate::device::Device {
            id: format!("sidecar:{mount}"),
            path: mount.to_string(),
            size_bytes: 0,
            removable: false,
            system_disk: false,
            volumes: Vec::new(),
            sector_size: 0,
        })
    };
    let run = |c: &[String]| -> Result<String, String> {
        let (prog, args) = c.split_first().ok_or("empty command")?;
        let out = std::process::Command::new(prog)
            .args(args)
            .output()
            .map_err(|e| format!("run {prog}: {e}"))?;
        if out.status.success() {
            store.dat_tien_do_cay(1, 1);
            // `bcdedit /create` in GUID ra stdout — phai chuyen tiep, khong nuot.
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    };
    let write = |_d: &str, _n: u64| Ok(());
    crate::executor::execute(&script, &probe, &run, &write, false)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `OD-174`: tạo boot entry cho điểm gắn đã chép, mở cổng `executor` có kiểm
/// soát. Dùng chung cho CLI `build-media --disk` (Sidecar) và đường GUI; mọi
/// chốt an toàn vẫn đi qua `executor` (bọc `voi_cho_phep_boot_entry`).
///
/// Thứ tự quan trọng: `boot_entry_mount` phải từ chối **trước** khi bật cổng.
/// Bật cổng rồi mới kiểm thì test/host có volume giả (thư mục temp) sẽ bị
/// chốt "không suy được điểm gắn" thay vì bị chốt cổng — sai thông điệp và
/// che mất việc cổng chưa được mở. Ở đây kiểm mount trước, rồi mới bật cổng.
#[cfg(not(target_os = "linux"))]
pub fn tao_boot_entry_sau_khi_chep(
    mount: &str,
    timeout_seconds: u32,
    arch: Option<crate::TargetArch>,
    firmware: Option<crate::bootplan::Firmware>,
) -> Result<(), String> {
    if crate::executor::boot_entry_mount(mount).is_none() {
        return Err("unsupported: cannot determine the media mount point — refusing a blind write".to_string());
    }
    let store = JobStore::moi(CheDo::GhiDia);
    voi_cho_phep_boot_entry(|| tao_boot_entry(mount, timeout_seconds, arch, firmware, 0, &store))
}

/// Trên Linux, boot entry đi qua `efibootmgr` trong `executor` — cùng chốt.
#[cfg(target_os = "linux")]
fn tao_boot_entry(
    device: &str,
    mount: &str,
    timeout_seconds: u32,
    arch: Option<crate::TargetArch>,
    firmware: Option<crate::bootplan::Firmware>,
    partition: u32,
    store: &JobStore,
) -> Result<(), String> {
    let script = crate::writer::WriteScript {
        device_id: format!("sidecar:{mount}"),
        // Linux: `efibootmgr -d` can DUONG DAN DIA, khong phai diem gan.
        device_path: device.to_string(),
        intent: crate::device::Intent::Sidecar,
        pre: Vec::new(),
        post: vec![crate::writer::WriteAction::BootEntry {
            disk_number: 0,
            path: String::new(),
            timeout_seconds,
            // `CH-1308`: sidecar Linux trỏ vào thư mục riêng `/EFI/SEZOY` —
            // không ghi đè fallback `\EFI\BOOT\BOOT<arch>.EFI` của distro.
            efi_path: arch
                .map(|a| {
                    if firmware.unwrap_or(crate::bootplan::Firmware::Uefi)
                        == crate::bootplan::Firmware::Uefi
                    {
                        crate::executor::boot_entry_efi_path_sidecar(a)
                    } else {
                        crate::executor::boot_entry_efi_path(a)
                    }
                })
                .unwrap_or_default(),
            // `OD-176`: Legacy => entry `bootsector` tren `{bootmgr}`.
            firmware: firmware.unwrap_or(crate::bootplan::Firmware::Uefi),
            bootsector_path: crate::executor::LEGACY_BOOTSECTOR_PATH.to_string(),
            partition,
        }],
        payload_bytes: 0,
        warnings: Vec::new(),
    };
    let probe = || {
        Some(crate::device::Device {
            id: format!("sidecar:{mount}"),
            path: device.to_string(),
            size_bytes: 0,
            removable: false,
            system_disk: false,
            volumes: Vec::new(),
            sector_size: 0,
        })
    };
    let run = |c: &[String]| -> Result<String, String> {
        let (prog, args) = c.split_first().ok_or("empty command")?;
        let out = std::process::Command::new(prog)
            .args(args)
            .output()
            .map_err(|e| format!("run {prog}: {e}"))?;
        if out.status.success() {
            store.dat_tien_do_cay(1, 1);
            // `bcdedit /create` in GUID ra stdout — phai chuyen tiep, khong nuot.
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    };
    let write = |_d: &str, _n: u64| Ok(());
    crate::executor::execute(&script, &probe, &run, &write, false)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `CH-1301`: duong CLI Linux (`build-media --disk` ghi ke) tao entry qua
/// `efibootmgr` voi so phan vung ESP that; khong biet so => executor tu choi.
#[cfg(target_os = "linux")]
pub fn tao_boot_entry_linux_sau_khi_chep(
    device: &str,
    mount: &str,
    timeout_seconds: u32,
    arch: Option<crate::TargetArch>,
    firmware: Option<crate::bootplan::Firmware>,
    partition: u32,
) -> Result<(), String> {
    let store = JobStore::moi(CheDo::GhiDia);
    tao_boot_entry(device, mount, timeout_seconds, arch, firmware, partition, &store)
}

/// `OD-176`: ghi **file boot sector 512 byte** cho nhánh Legacy BIOS vào đúng
/// volume đã chép media.
///
/// Vì sao tách khỏi `chep_vao_volume`: file này **không** nằm trong cây media —
/// nó được **dựng từ `boot.img` của gói GRUB** (mã boot) + LBA thật của file
/// core.img trên volume. Chỉ Windows cần (Creator chạy Windows full, `OD-174`).
///
/// Trả `Err` thật khi không dựng được: tạo entry trỏ file không có = mục menu
/// chết, tệ hơn không tạo. `executor` cũng kiểm lại lần nữa.
#[cfg(not(target_os = "linux"))]
pub fn dat_bootsector_legacy(mount: &str, boot_code: &[u8], rel: &str) -> Result<(), String> {
    let name = rel.trim_start_matches(['\\', '/']);
    if name.is_empty() || name.split(['\\', '/']).any(|c| c == ".." || c == ".") {
        return Err(format!("invalid bootsector path: {rel}"));
    }
    let dst = std::path::Path::new(mount).join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
    // --- 1. core.img: đổi cluster -> LBA sector, gộp mảnh, vá blocklist ---
    let core_path = std::path::Path::new(mount).join(crate::executor::LEGACY_CORE_IMG_NAME);
    let mut core =
        std::fs::read(&core_path).map_err(|e| format!("doc {}: {e}", core_path.display()))?;
    let core_at = crate::diskprobe::file_clusters(&core_path)
        .ok_or_else(|| format!("cannot determine the cluster position of {}", core_path.display()))?;
    // Lấy cluster size từ FILESYSTEM, không suy từ khoảng cách hai cluster
    // (file phân mảnh cho số sai ⇒ blocklist sai).
    let cluster_bytes = crate::diskprobe::cluster_bytes_of(mount)
        .filter(|b| *b >= 512 && b % 512 == 0)
        .or_else(|| cluster_step(&core_at))
        .ok_or_else(|| "cannot read the volume cluster size".to_string())?;
    // `file_clusters` trả offset byte của TỪNG cluster ⇒ mỗi cluster phủ
    // `cluster_bytes / 512` sector. Bỏ sector 0 của file (boot.img nạp riêng).
    let sector_trong_cluster = cluster_bytes / 512;
    let mut lba_theo_sector: Vec<u64> = Vec::new();
    for &byte in &core_at {
        for s in 0..sector_trong_cluster {
            lba_theo_sector.push((byte + s * 512) / 512);
        }
    }
    // Chỉ giữ đúng số sector của file (cluster cuối có thể dư).
    lba_theo_sector.truncate((core.len() as u64).div_ceil(512) as usize);
    if lba_theo_sector.is_empty() {
        return Err(format!("{} is empty", core_path.display()));
    }
    let lba_core = lba_theo_sector.remove(0);
    let manh = crate::legacy::gop_manh(&lba_theo_sector).map_err(|e| e.to_string())?;
    crate::legacy::patch_blocklist_nhieu_manh(&mut core, &manh).map_err(|e| e.to_string())?;
    crate::legacy::kiem_blocklist(&core, &manh).map_err(|e| e.to_string())?;
    // Vá **TẠI CHỖ**. Không dùng `std::fs::write`: nó mở kèm `truncate` ⇒ NTFS
    // giải phóng rồi cấp phát LẠI cluster ⇒ file dời chỗ, còn blocklist + LBA
    // vừa tính trỏ **chỗ cũ** ⇒ GRUB đứng ở stage1 (`GRUB `). Đo được (`OD-176`,
    // VM Win10 x32): file ở LCN 0x894C nhưng bootsector ghi LBA ứng LCN 0x8924 —
    // lệch đúng 40 cluster = đúng cỡ file. Mở KHÔNG truncate, giữ nguyên kích
    // thước ⇒ cùng cluster.
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(&core_path)
            .map_err(|e| format!("open for write {}: {e}", core_path.display()))?;
        f.seek(SeekFrom::Start(0))
            .map_err(|e| format!("seek {}: {e}", core_path.display()))?;
        f.write_all(&core)
            .map_err(|e| format!("write {}: {e}", core_path.display()))?;
        f.sync_all()
            .map_err(|e| format!("sync {}: {e}", core_path.display()))?;
    }
    // Đo LẠI vị trí sau khi ghi: nếu NTFS vẫn dời file thì LBA đã vá là SAI —
    // dừng, KHÔNG tạo entry trỏ nhầm (mục menu chết).
    let sau = crate::diskprobe::file_clusters(&core_path)
        .ok_or_else(|| format!("cannot re-measure position of {}", core_path.display()))?;
    if sau.first().map(|b| b / 512) != Some(lba_core) {
        return Err(format!(
            "core.img moved after patching (LBA {lba_core} -> {:?}) — the blocklist will point to the wrong place",
            sau.first().map(|b| b / 512)
        ));
    }
    // --- 2. File bootsector: dựng với LBA thật, ghi đè bản mồi ---
    let bootsector =
        crate::legacy::bootsector_cho_core_file(boot_code, lba_core).map_err(|e| e.to_string())?;
    // `CH-1303`: ghi ké **chỉ thêm file** — không ghi đè một file trùng tên do
    // người dùng đã có. `ghi_file_moi` là `create_new` (nguyên tử); trùng đúng
    // nội dung thì coi như đã có, khác nội dung thì từ chối và giữ file cũ.
    ghi_file_moi(&dst, &bootsector).map_err(|e| format!("boot sector {name}: {e}"))?;
    Ok(())
}

/// Bước byte giữa hai cluster liên tiếp (0 nếu không suy được).
fn cluster_step(offsets: &[u64]) -> Option<u64> {
    let step = offsets.get(1)? - offsets[0];
    (step >= 512 && step % 512 == 0).then_some(step)
}

/// Linux chưa có đường đo cluster (`file_clusters` trả `None`) ⇒ từ chối
/// tường minh, không ghi bootsector nửa vời.
#[cfg(target_os = "linux")]
pub fn dat_bootsector_legacy(_mount: &str, _boot_code: &[u8], _rel: &str) -> Result<(), String> {
    Err("a legacy BIOS boot sector is not supported on Linux yet".to_string())
}

/// Ghi **một file mới** — tuyệt đối không ghi đè file đã có (`CH-1302`/`CH-1303`).
///
/// Dùng `create_new` để chốt này **nguyên tử**: kiểm `exists()` rồi mới ghi vẫn
/// còn khe đua giữa hai bước. File đã có với **đúng** nội dung (chạy lại) được
/// coi là đã có ⇒ trả `Ok(false)`; khác nội dung ⇒ từ chối, giữ nguyên file cũ.
fn ghi_file_moi(dst: &Path, data: &[u8]) -> Result<bool, String> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
    {
        Ok(mut f) => {
            f.write_all(data)
                .map_err(|e| format!("write {}: {e}", dst.display()))?;
            f.sync_all()
                .map_err(|e| format!("sync {}: {e}", dst.display()))?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let cur = std::fs::read(dst).map_err(|e| format!("read {}: {e}", dst.display()))?;
            if cur == data {
                Ok(false)
            } else {
                Err(format!(
                    "refusing to overwrite existing file {} (sidecar only adds new files; \
                     delete it manually or pick another volume)",
                    dst.display()
                ))
            }
        }
        Err(e) => Err(format!("write {}: {e}", dst.display())),
    }
}

/// Chép cây file media vào **volume đã gắn** — đường ghi của `Sidecar`.
///
/// Bốn bất biến an toàn giữ ở đây thay vì tin tầng gọi:
/// 1. **Không rỗng** — chép 0 file nghĩa là "ghi ké" không có gì để boot.
/// 2. **Đường dẫn tuyệt đối, không `..`** — không cho file trốn khỏi volume.
/// 3. **Không ghi ra ngoài** — ghép bằng `Path::join` rồi kiểm lại tiền tố.
/// 4. **Không ghi đè** — hai lượt: lượt 1 kiểm **mọi** đích trước khi ghi byte
///    đầu tiên; lượt 2 ghi bằng `create_new` (`ghi_file_moi`). Nếu một file đã
///    có khác nội dung, dừng **trước** khi thêm bất kỳ file nào (không để volume
///    ở trạng thái nửa vời).
fn chep_vao_volume(
    mount: &str,
    files: &[(String, Vec<u8>)],
    store: &JobStore,
) -> Result<(), String> {
    if files.is_empty() {
        return Err("no file to write as sidecar".to_string());
    }
    let root = std::path::Path::new(mount);
    if !root.is_dir() {
        return Err(format!("volume {mount} does not exist or is not mounted"));
    }
    // --- Lượt 1: kiểm hết trước khi chạm đĩa ---------------------------
    let mut dich: Vec<(std::path::PathBuf, &[u8], bool)> = Vec::with_capacity(files.len());
    for (path, data) in files {
        let rel = path.trim_start_matches('/');
        if rel.is_empty() || rel.split('/').any(|c| c == ".." || c == ".") {
            return Err(format!("invalid path: {path}"));
        }
        let dst = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        // Chốt chống trốn: đường dẫn đích phải nằm DƯỚI volume.
        if !dst.starts_with(root) {
            return Err(format!("path escapes the volume: {path}"));
        }
        // `CH-1302` (owner): ghi ke chi **nap them** file — khong ghi de file
        // da co tren volume dich. Trung noi dung (chay lai) thi bo qua; khac
        // noi dung thi tu choi thang, giu nguyen file cu (vi du BOOTX64.EFI
        // san co cua he thong tren ESP).
        let mut can_ghi = true;
        if dst.exists() {
            match std::fs::read(&dst) {
                Ok(cur) if cur == *data => can_ghi = false,
                Ok(_) => {
                    return Err(format!(
                        "refusing to overwrite existing file {} (sidecar only adds new files; delete it manually or pick another volume)",
                        dst.display()
                    ));
                }
                Err(e) => return Err(format!("read {}: {e}", dst.display())),
            }
        }
        dich.push((dst, data.as_slice(), can_ghi));
    }
    // --- Lượt 2: ghi (create_new ⇒ không thể ghi đè) -------------------
    let total = files.len();
    for (da, (dst, data, can_ghi)) in dich.iter().enumerate() {
        if store.bi_huy() {
            return Err("cancelled".to_string());
        }
        if *can_ghi {
            if let Some(dir) = dst.parent() {
                std::fs::create_dir_all(dir)
                    .map_err(|e| format!("create {}: {e}", dir.display()))?;
            }
            ghi_file_moi(dst, data)?;
        }
        store.dat_tien_do_cay(da + 1, total);
    }
    Ok(())
}

/// `CH-1303`: **chốt cuối** ngay trước khi mở handle/ghi — thiết bị tại đường
/// dẫn phải vẫn là **đúng** thiết bị người dùng đã chọn lúc `plan_write`.
///
/// Cửa sổ giữa "người dùng chọn" và "job mở handle" có thể có người rút/cắm ổ:
/// cùng đường dẫn `\\.\PhysicalDrive1` giờ là ổ khác ⇒ xoá nhầm dữ liệu. Đây là
/// kiểm **lần hai** (lần đầu ở `plan_write`), không thay thế lần đầu.
///
/// * `WholeDevice`: id + dung lượng + sector phải khớp, và vẫn phải **tháo rời
///   được** + **không phải đĩa hệ thống**.
/// * `Sidecar`: đĩa phải còn đó và volume đích (`yc.mount`) phải thuộc đĩa này.
fn verify_target(
    device: &str,
    expected_id: Option<&str>,
    total_byte: u64,
    sector: u64,
    intent: crate::device::Intent,
    mount: Option<&str>,
) -> Result<(), String> {
    // Không có định danh kỳ vọng ⇒ đây không phải đường sản phẩm (test ghi vào
    // file ảnh). Đường sản phẩm **luôn** truyền `Some(dev.id)`.
    let Some(id) = expected_id else {
        return Ok(());
    };
    let snaps = crate::diskprobe::list_snapshots()
        .map_err(|e| format!("cannot re-read devices before writing: {e}"))?;
    let now = snaps
        .iter()
        .find(|d| d.path == device)
        .ok_or_else(|| format!("device {device} is no longer present — refusing to write"))?;
    if now.id != id {
        return Err(format!(
            "device {device} changed identity before writing ({id} -> {}) — refusing",
            now.id
        ));
    }
    if intent == crate::device::Intent::WholeDevice {
        if now.system_disk {
            return Err(format!(
                "device {device} is now the RUNNING SYSTEM DISK — refusing to format"
            ));
        }
        if !now.removable {
            return Err(format!(
                "device {device} is not removable — refusing to format a fixed disk"
            ));
        }
        if now.size != total_byte {
            return Err(format!(
                "device {device} size changed before writing ({total_byte} -> {}) — refusing",
                now.size
            ));
        }
        if now.sector_size != 0 && sector != 0 && now.sector_size != sector {
            return Err(format!(
                "device {device} sector size changed before writing ({sector} -> {}) — refusing",
                now.sector_size
            ));
        }
    } else {
        let Some(m) = mount else {
            return Err("sidecar write has no target volume — refusing".to_string());
        };
        let norm = |s: &str| s.trim_end_matches(['\\', '/']).to_ascii_lowercase();
        if !now.mounted.iter().any(|v| norm(&v.mount) == norm(m)) {
            return Err(format!(
                "volume {m} is not mounted on {device} anymore — refusing to write files elsewhere"
            ));
        }
    }
    Ok(())
}

/// Mở thiết bị và chạy job ghi đĩa trên một luồng nền.
///
/// ⚠️ **Phá huỷ dữ liệu.** Cổng an toàn (`crate::device::plan_write` +
/// `crate::writer::final_gate` + xác nhận người dùng) **phải** đã đạt ở tầng gọi
/// trước khi hàm này được gọi — hàm không tự kiểm lại.
pub fn start_write_job(store: JobStore, yc: YeuCauOwned) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // `CH-1293`: job phai chuyen `queued -> running` NGAY khi luong bat dau.
        // Truoc day `dat_dang_chay()` chi duoc goi trong `chay_ghi_dia`, sau
        // `khoa_volume_cua_dia` (IOCTL lock/dismount + sleep 600ms) va
        // `OpenOptions::open` — neu hai buoc do cham/treo thi GUI giu
        // "Queued 0.0%" va nut Stop bi khoa. Danh dau running truoc, roi moi
        // khoa volume/mo handle.
        store.dat_dang_chay();
        store.vao_giai_doan(GiaiDoan::KiemTraThietBi);
        store.ghi_log(format!("target: {} ({} bytes)", yc.device, yc.total_byte));
        eprintln!("[job] write start: {}", yc.device);
        if store.bi_huy() {
            store.dat_huy();
            return;
        }
        // `CH-1303`: kiểm lại thiết bị NGAY trước khi mở handle (chống đổi ổ
        // giữa lúc chọn và lúc ghi). Không khớp ⇒ dừng, chưa mở/ghi gì.
        if let Err(e) = verify_target(
            &yc.device,
            yc.expected_id.as_deref(),
            yc.total_byte,
            yc.sector_size,
            yc.intent,
            yc.mount.as_deref(),
        ) {
            eprintln!("[job] {e}");
            store.dat_loi(&e);
            return;
        }
        // `CH-1302` (owner): ghi ke **tuyet doi khong cham phan vung nao** —
        // khong lock/dismount volume, khong mo raw handle cua dia. Nhanh
        // `Sidecar` cua `chay_ghi_dia` chi chep file vao diem gan + tao boot
        // entry, khong dung tham so `device`; truyen Cursor rong cho du chu ky.
        // (Truoc day buck nay khoa/dismount khoi volume cua dia he thong va mo
        // raw read-write ke ca khi ghi ke — dong vao trang thai mount cua cac
        // phan vung khac tren cung dia.)
        if yc.intent == crate::device::Intent::Sidecar {
            let mut tam = std::io::Cursor::new(Vec::<u8>::new());
            let _ = chay_ghi_dia(&store, &mut tam, &yc);
            return;
        }
        // `OD-177` ap cho ca duong job nen (GUI): Windows giu volume cua USB
        // vua cam ⇒ mo handle `\\.\PhysicalDriveN` de ghi bi `Access is denied
        // (os error 5)` (do that: USB con phan vung dang mount). Khoa + dismount
        // MOI volume cua DUNG dia do truoc khi mo handle; handle khoa duoc giu
        // toi het thread de volume khong mount lai giua luc ghi. Duong CLI
        // `build-media --disk` da lam dung tu dau — duong GUI truoc day thieu.
        #[cfg(windows)]
        let _khoa_volume = khoa_volume_cua_dia(&yc.device);
        if store.bi_huy() {
            store.dat_huy();
            return;
        }
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&yc.device)
        {
            Ok(f) => {
                // `CH-1425`: bọc handle thô bằng `ThietBiDem` như đường CLI
                // `build-media` đã làm. Windows từ chối `WriteFile` trên
                // `\\.\PhysicalDriveN` nếu vị trí/độ dài không can sector
                // (`os error 87`); `fatfs::format_volume` (DATA FAT32) ghi
                // từng mảnh lẻ nên thiếu lớp bọc này thì format FAT32 hỏng.
                let mut d = match boc_thiet_bi_ghi(f, &yc) {
                    Ok(d) => d,
                    Err(e) => {
                        store.dat_loi(&e);
                        return;
                    }
                };
                // `chay_ghi_dia` đã tự đặt trạng thái cuối.
                let _ = chay_ghi_dia(&store, &mut d, &yc);
                let _ = d.flush();
                let f = d.into_inside();
                let _ = f.sync_all();
            }
            Err(e) => {
                store.dat_dang_chay();
                store.dat_loi(&format!("mo {}: {e}", yc.device));
            }
        }
    })
}

/// Khoá + dismount **mọi volume của đúng số đĩa** trong `device`
/// (`\\.\PhysicalDriveN`). Trả danh sách handle khoá; caller phải **giữ sống**
/// tới khi ghi xong. Không nhận ra số đĩa ⇒ trả rỗng (không chạm volume nào).
#[cfg(windows)]
fn khoa_volume_cua_dia(device: &str) -> Vec<crate::volumelock::VolumeDaKhoa> {
    let Some(n) = device
        .rsplit("PhysicalDrive")
        .next()
        .and_then(|s| s.parse::<u32>().ok())
    else {
        return Vec::new();
    };
    let Ok(vols) = crate::volumelock::volumes_on_disk(n) else {
        eprintln!("[job] cannot enumerate volumes of PhysicalDrive{n}");
        return Vec::new();
    };
    let mut giu = Vec::new();
    for v in &vols {
        match crate::volumelock::lock_and_dismount(v) {
            Ok(h) => giu.push(h),
            Err(e) => eprintln!("[job] lock {v}: {e:?}"),
        }
    }
    if !giu.is_empty() {
        // `CH-1309`: chờ điều kiện thật (volume không còn ký tự ổ) thay vì
        // ngủ mù 600ms — máy nhanh về sớm, máy chậm không bị cắt giữa chừng.
        if !crate::volumelock::wait_volumes_released(n, std::time::Duration::from_secs(5)) {
            eprintln!("[job] volumes of PhysicalDrive{n} still releasing after 5s — continuing");
        }
    }
    giu
}

/// Dựng **cây file** media ra thư mục (`OD-133`) trên một luồng nền, có tiến độ
/// theo số file và huỷ được.
pub fn start_tree_job(
    store: JobStore,
    files: Vec<MediaFile>,
    out_dir: PathBuf,
) -> std::thread::JoinHandle<()> {
    start_tree_job_tu_nguon(store, move || Ok(files), out_dir)
}

/// Như [`start_tree_job`] nhưng **danh sách file** được dựng **trên luồng nền**
/// bằng `nguon` — tránh chặn vòng lặp HTTP khi lắp media (đọc ISO, đối chiếu
/// hash asset). `nguon` trả `Err` ⇒ job kết thúc ở [`TrangThaiJob::Loi`].
pub fn start_tree_job_tu_nguon<F>(
    store: JobStore,
    nguon: F,
    out_dir: PathBuf,
) -> std::thread::JoinHandle<()>
where
    F: FnOnce() -> Result<Vec<MediaFile>, String> + Send + 'static,
{
    std::thread::spawn(move || {
        store.dat_dang_chay();
        store.ghi_log("== Building media files ==");
        store.ghi_log("building media files...".to_string());
        let files = match nguon() {
            Ok(f) => f,
            Err(e) => {
                if store.bi_huy() {
                    store.dat_huy();
                } else {
                    store.dat_loi(&e);
                }
                return;
            }
        };
        store.ghi_log("== Writing media tree ==");
        store.ghi_log(format!(
            "media tree: {} file(s) -> {}",
            files.len(),
            out_dir.display()
        ));
        let kq = crate::assetsdir::write_tree_theo_doi(&files, &out_dir, |da, tong| {
            store.dat_tien_do_cay(da, tong);
            store.bi_huy()
        });
        match kq {
            Ok(n) => store.dat_hoan_tat_cay(n),
            Err(e) => {
                if store.bi_huy() {
                    store.dat_huy();
                } else {
                    store.dat_loi(&e);
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom};

    /// Đĩa giả `Read + Write + Seek` trong bộ nhớ (dùng cho test không cần USB).
    struct DiaGia {
        b: Vec<u8>,
        pos: u64,
    }

    impl DiaGia {
        fn moi(bytes: u64) -> Self {
            DiaGia {
                b: vec![0u8; bytes as usize],
                pos: 0,
            }
        }
    }

    impl Read for DiaGia {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let p = self.pos as usize;
            let n = buf.len().min(self.b.len().saturating_sub(p));
            buf[..n].copy_from_slice(&self.b[p..p + n]);
            self.pos += n as u64;
            Ok(n)
        }
    }

    impl Write for DiaGia {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let p = self.pos as usize;
            if p + buf.len() > self.b.len() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "write past fake disk",
                ));
            }
            self.b[p..p + buf.len()].copy_from_slice(buf);
            self.pos += buf.len() as u64;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Seek for DiaGia {
        fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
            let n = match from {
                SeekFrom::Start(n) => n as i64,
                SeekFrom::Current(d) => self.pos as i64 + d,
                SeekFrom::End(d) => self.b.len() as i64 + d,
            };
            if n < 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "seek truoc dau dia",
                ));
            }
            self.pos = n as u64;
            Ok(self.pos)
        }
    }

    fn yeu_cau(device: &str, total_byte: u64) -> YeuCauOwned {
        YeuCauOwned {
            device: device.to_string(),
            expected_id: None,
            total_byte,
            table: TableKind::Mbr,
            determine_form_data: DataFs::Fat32,
            label_data: "SEZOY_DATA".to_string(),
            file_boot: vec![(
                "boot/grub/grub.cfg".to_string(),
                b"set default=0\n".to_vec(),
            )],
            need_ky_tu: false,
            device_bi_de_assign_ky_tu: None,
            core_img: None,
            boot_img_440: None,
            intent: crate::device::Intent::WholeDevice,
            mount: None,
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
            sector_size: 512,
            sidecar_partition: 0,
        }
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sezoy-job-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    /// `CH-1303`: ghi ké chỉ **thêm** file — `ghi_file_moi` không bao giờ ghi
    /// đè; trùng nội dung thì bỏ qua, khác nội dung thì từ chối và giữ file cũ.
    #[test]
    fn ghi_file_moi_khong_ghi_de() {
        let dir = tmp_dir("ghi-file-moi");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.txt");
        assert!(ghi_file_moi(&p, b"x").unwrap(), "lần đầu phải ghi");
        assert_eq!(std::fs::read(&p).unwrap(), b"x");
        assert!(!ghi_file_moi(&p, b"x").unwrap(), "trùng nội dung ⇒ bỏ qua");
        let e = ghi_file_moi(&p, b"y").unwrap_err();
        assert!(e.contains("refusing to overwrite"), "{e}");
        assert_eq!(std::fs::read(&p).unwrap(), b"x", "phải giữ nguyên file cũ");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `CH-1303`: kiểm **hết** đích trước khi ghi ⇒ gặp file trùng tên ở giữa
    /// thì các file trước **chưa** bị ghi (volume không nửa vời).
    #[test]
    fn chep_vao_volume_tu_choi_truoc_khi_ghi_file_nao() {
        let dir = tmp_dir("sidecar-precheck");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.txt"), b"old").unwrap();
        let s = JobStore::moi(CheDo::GhiDia);
        let files = vec![
            ("/a.txt".to_string(), b"new-a".to_vec()),
            ("/b.txt".to_string(), b"new-b".to_vec()),
        ];
        let e = chep_vao_volume(&dir.to_string_lossy(), &files, &s).unwrap_err();
        assert!(e.contains("refusing to overwrite"), "{e}");
        assert!(
            !dir.join("a.txt").exists(),
            "a.txt không được ghi khi b.txt xung đột"
        );
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_moi_o_trang_thai_cho_chay() {
        let s = JobStore::moi(CheDo::GhiDia);
        let j = s.snapshot();
        assert!(j.id >= 1);
        assert_eq!(j.trang_thai, TrangThaiJob::ChoChay);
        assert_eq!(j.che_do, CheDo::GhiDia);
        assert_eq!(j.part_tram, 0.0);
        assert!(j.ket_qua.is_none());
        assert!(j.loi.is_none());
        assert!(!s.bi_huy());
        assert!(!s.dang_chay());
    }

    #[test]
    fn id_khong_tai_dung() {
        let a = JobStore::moi(CheDo::CayFile).id();
        let b = JobStore::moi(CheDo::CayFile).id();
        assert!(b > a, "{b} phai > {a}");
    }

    #[test]
    fn theo_doi_cap_nhat_snapshot() {
        let s = JobStore::moi(CheDo::GhiDia);
        let mut td = JobTheoDoi::moi(&s);
        td.report(&TienDo {
            phase: GiaiDoan::GhiNoiDungBoot,
            part_tram: 42.5,
            byte: Some((123, 456)),
            thong_diep: "dang ghi".to_string(),
        });
        let j = s.snapshot();
        assert_eq!(j.giai_doan, GiaiDoan::GhiNoiDungBoot);
        assert!((j.part_tram - 42.5).abs() < 0.001);
        assert_eq!(j.byte, Some((123, 456)));
        assert!(j.log.iter().any(|l| l == "dang ghi"));
        assert!(!td.cancelled());
        s.huy();
        assert!(td.cancelled());
    }

    #[test]
    fn part_tram_bi_clamp() {
        let s = JobStore::moi(CheDo::GhiDia);
        let mut td = JobTheoDoi::moi(&s);
        td.report(&TienDo {
            phase: GiaiDoan::KiemTraThietBi,
            part_tram: 250.0,
            byte: None,
            thong_diep: String::new(),
        });
        assert!((s.snapshot().part_tram - 100.0).abs() < 0.001);
    }

    #[test]
    fn log_bi_cat_o_max_log() {
        let s = JobStore::moi(CheDo::CayFile);
        let mut td = JobTheoDoi::moi(&s);
        for i in 0..(MAX_LOG + 50) {
            td.report(&TienDo {
                phase: GiaiDoan::DonSach,
                part_tram: 1.0,
                byte: None,
                thong_diep: format!("dong {i}"),
            });
        }
        let j = s.snapshot();
        assert_eq!(j.log.len(), MAX_LOG);
        // Dòng cũ nhất phải đã bị bỏ, dòng mới nhất phải còn.
        assert!(j.log.iter().any(|l| l == &format!("dong {}", MAX_LOG + 49)));
        assert!(!j.log.iter().any(|l| l == "dong 0"));
    }

    #[test]
    fn log_co_tieu_de_giai_doan_va_khong_lap_nhan() {
        let s = JobStore::moi(CheDo::GhiDia);
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let kq = chay_ghi_dia(
            &s,
            &mut disk,
            &yeu_cau("\\\\.\\PhysicalDrive9", 256 * 1024 * 1024),
        );
        assert!(kq.is_ok(), "{kq:?}");
        let j = s.snapshot();
        for h in [
            "== Checking device ==",
            "== Formatting boot partition ==",
            "== Formatting data partition ==",
            "== Done ==",
        ] {
            assert!(j.log.iter().any(|l| l == h), "thieu tieu de {h}: {:?}", j.log);
            assert_eq!(
                j.log.iter().filter(|l| l.as_str() == h).count(),
                1,
                "lap tieu de {h}: {:?}",
                j.log
            );
        }
        assert!(
            !j.log.iter().any(|l| l == "Checking device"),
            "nhan giai doan lap lai khong can thiet: {:?}",
            j.log
        );
        assert!(j.log.iter().any(|l| l.starts_with("layout:")));
        assert!(j.log.iter().any(|l| l.starts_with("result:")));
        assert_eq!(j.log.last().map(String::as_str), Some("done"));
    }

    #[test]
    fn log_cay_file_co_tieu_de_giai_doan_va_khong_lap_tree() {
        let s = JobStore::moi(CheDo::CayFile);
        let out = tmp_dir("tree-log");
        let files = vec![
            MediaFile::new("/EFI/BOOT/BOOTX64.EFI", b"A".to_vec()),
            MediaFile::new("/boot/grub/grub.cfg", b"B".to_vec()),
        ];
        let h = start_tree_job(s.clone(), files, out.clone());
        h.join().unwrap();
        let j = s.snapshot();
        assert!(
            j.log.iter().any(|l| l == "== Building media files =="),
            "{:?}",
            j.log
        );
        assert!(
            j.log.iter().any(|l| l == "== Writing media tree =="),
            "{:?}",
            j.log
        );
        assert!(j.log.iter().any(|l| l == "== Done =="), "{:?}", j.log);
        assert!(
            j.log.iter().any(|l| l == "tree: 2/2 files"),
            "{:?}",
            j.log
        );
        assert!(
            !j.log.iter().any(|l| l == "tree: 1/2 files"),
            "{:?}",
            j.log
        );
        assert_eq!(j.log.last().map(String::as_str), Some("done: 2 files"));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn huy_idempotent() {
        let s = JobStore::moi(CheDo::GhiDia);
        s.huy();
        s.huy();
        assert!(s.bi_huy());
    }

    #[test]
    fn chay_ghi_dia_thanh_cong_dat_hoan_tat() {
        let s = JobStore::moi(CheDo::GhiDia);
        let mut disk = DiaGia::moi(256 * 1024 * 1024);
        let kq = chay_ghi_dia(
            &s,
            &mut disk,
            &yeu_cau("\\\\.\\PhysicalDrive9", 256 * 1024 * 1024),
        );
        assert!(kq.is_ok(), "{kq:?}");
        let j = s.snapshot();
        assert_eq!(j.trang_thai, TrangThaiJob::HoanTat);
        assert_eq!(j.giai_doan, GiaiDoan::HoanTat);
        assert!((j.part_tram - 100.0).abs() < 0.001);
        assert_eq!(j.ket_qua.as_ref().unwrap().so_file, 1);
        assert!(j.loi.is_none());
        // Nhật ký phải có chi tiết layout/kết quả, không chỉ hai dòng trạng thái.
        assert!(
            j.log.iter().any(|l| l.starts_with("layout:")),
            "thieu dong layout: {:?}",
            j.log
        );
        assert!(
            j.log.iter().any(|l| l.starts_with("result:")),
            "thieu dong result: {:?}",
            j.log
        );
        assert_eq!(j.log.last().map(String::as_str), Some("done"));
        // MBR signature — chứng minh `create_media` thật sự chạy.
        assert_eq!([disk.b[510], disk.b[511]], [0x55, 0xAA]);
    }

    #[test]
    fn chay_ghi_dia_huy_giua_chung_dat_huy_bo() {
        let s = JobStore::moi(CheDo::GhiDia);
        s.huy();
        let mut disk = DiaGia::moi(1024 * 1024);
        let kq = chay_ghi_dia(&s, &mut disk, &yeu_cau("dev", 1024 * 1024));
        assert!(matches!(kq, Err(WorkflowError::BiHuy(_))), "{kq:?}");
        let j = s.snapshot();
        assert_eq!(j.trang_thai, TrangThaiJob::HuyBo);
        assert_eq!(&disk.b[..512], vec![0u8; 512], "khong duoc ghi byte nao");
    }

    #[test]
    fn start_write_job_mo_loi_dat_loi() {
        let s = JobStore::moi(CheDo::GhiDia);
        let duong_dan = tmp_dir("bad-device").join("khong-ton-tai");
        let yc = yeu_cau(&duong_dan.to_string_lossy(), 256 * 1024 * 1024);
        let h = start_write_job(s.clone(), yc);
        h.join().unwrap();
        let j = s.snapshot();
        assert_eq!(j.trang_thai, TrangThaiJob::Loi);
        assert!(j.loi.is_some());
    }

    #[test]
    fn start_tree_job_ghi_cay_hoan_tat() {
        let s = JobStore::moi(CheDo::CayFile);
        let out = tmp_dir("tree-ok");
        let files = vec![
            MediaFile::new("/EFI/BOOT/BOOTX64.EFI", b"A".to_vec()),
            MediaFile::new("/boot/grub/grub.cfg", b"B".to_vec()),
        ];
        let h = start_tree_job(s.clone(), files, out.clone());
        h.join().unwrap();
        let j = s.snapshot();
        assert_eq!(j.trang_thai, TrangThaiJob::HoanTat);
        assert_eq!(j.so_file, Some(2));
        assert!((j.part_tram - 100.0).abs() < 0.001);
        assert!(out.join("EFI/BOOT/BOOTX64.EFI").is_file());
        assert!(out.join("boot/grub/grub.cfg").is_file());
        assert!(
            j.log.iter().any(|l| l.starts_with("media tree:")),
            "thieu dong media tree: {:?}",
            j.log
        );
        assert_eq!(j.log.last().map(String::as_str), Some("done: 2 files"));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn start_tree_job_huy_dat_huy_bo() {
        let s = JobStore::moi(CheDo::CayFile);
        s.huy();
        let out = tmp_dir("tree-huy");
        let files = vec![MediaFile::new("/a.txt", b"x".to_vec())];
        let h = start_tree_job(s.clone(), files, out.clone());
        h.join().unwrap();
        let j = s.snapshot();
        assert_eq!(j.trang_thai, TrangThaiJob::HuyBo);
        assert_eq!(j.so_file, None);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn start_tree_job_tu_nguon_dung_file_tren_luong_nen() {
        let s = JobStore::moi(CheDo::CayFile);
        let out = tmp_dir("tree-nguon-ok");
        let h = start_tree_job_tu_nguon(
            s.clone(),
            || {
                Ok(vec![
                    MediaFile::new("/EFI/BOOT/X.EFI", b"1".to_vec()),
                    MediaFile::new("/boot/grub/grub.cfg", b"2".to_vec()),
                ])
            },
            out.clone(),
        );
        h.join().unwrap();
        let j = s.snapshot();
        assert_eq!(j.trang_thai, TrangThaiJob::HoanTat);
        assert_eq!(j.so_file, Some(2));
        assert!(out.join("EFI/BOOT/X.EFI").is_file());
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn start_tree_job_tu_nguon_loi_dat_loi() {
        let s = JobStore::moi(CheDo::CayFile);
        let out = tmp_dir("tree-nguon-loi");
        let h = start_tree_job_tu_nguon(s.clone(), || Err("thieu asset".to_string()), out);
        h.join().unwrap();
        let j = s.snapshot();
        assert_eq!(j.trang_thai, TrangThaiJob::Loi);
        assert!(j.loi.as_deref().unwrap_or("").contains("thieu asset"));
    }

    #[test]
    fn yeu_cau_owned_borrow_dung_truong() {
        let yc = yeu_cau("dev0", 4096);
        let b = yc.as_borrowed();
        assert_eq!(b.device, "dev0");
        assert_eq!(b.total_byte, 4096);
        assert_eq!(b.label_data, "SEZOY_DATA");
        assert_eq!(b.file_boot.len(), 1);
        assert_eq!(b.device_bi_de_assign_ky_tu, None);
    }

    /// `OD-171` + `OD-173`: `Sidecar` chep THAT vao thu muc (gia lap volume da
    /// gan), roi moi tao boot entry. Tren MAY HOST (`{bootmgr}` ton tai), buoc
    /// boot entry bi chot tu choi — nen o day kiem: FILE da chep xong truoc khi
    /// buoc boot entry chan job.
    ///
    /// `SEZOY_ALLOW_BOOT_ENTRY` **khong** bat trong test nay: day chinh la
    /// chung minh chot hoat dong (khong bat ⇒ tu choi).
    #[test]
    fn sidecar_job_copies_files_into_the_mounted_volume() {
        let base = tmp_dir("sidecar");
        let mount = base.join("vol");
        std::fs::create_dir_all(&mount).unwrap();

        let store = JobStore::moi(CheDo::GhiDia);
        let mut yc = yeu_cau("khong-dung-toi-thiet-bi", 4096);
        yc.intent = crate::device::Intent::Sidecar;
        yc.mount = Some(mount.display().to_string());
        yc.file_boot = vec![
            ("/EFI/BOOT/BOOTX64.EFI".to_string(), b"efi".to_vec()),
            ("/boot/grub/grub.cfg".to_string(), b"cfg".to_vec()),
        ];
        // `device` khong duoc mo trong nhanh `Sidecar`; `DiaGia` chi de thoa
        // chu ky ham.
        let mut gia = DiaGia::moi(4096);
        let kq = chay_ghi_dia(&store, &mut gia, &yc);
        // Tren may host, buoc boot entry bi chot => job ket thuc o trang thai
        // LOI. Nhung FILE phai da duoc chep xong.
        //
        // `OD-174`: chot dau tien la **diem gan phai la KY TU O** (`X:`), khong
        // phai duong dan thu muc. Test dung thu muc temp nen bi chot dung —
        // day la bat bien an toan: duong co volume gia KHONG duoc cham BCD.
        #[cfg(not(target_os = "linux"))]
        {
            let e = kq.expect_err("tren may host, boot entry phai bi tu choi");
            let msg = e.to_string();
            assert!(
                msg.contains("SEZOY_ALLOW_BOOT_ENTRY")
                    || msg.contains("{bootmgr}")
                    || msg.contains("cannot determine the media mount point"),
                "ly do tu choi phai ro: {msg}"
            );
        }
        assert_eq!(
            std::fs::read(mount.join("EFI/BOOT/BOOTX64.EFI")).unwrap(),
            b"efi"
        );
        assert_eq!(
            std::fs::read(mount.join("boot/grub/grub.cfg")).unwrap(),
            b"cfg"
        );
        assert!(store.snapshot().trang_thai.ket_thuc());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `CH-1302` (owner): ghi ke khong duoc ghi de file da co tren volume
    /// dich — chi nap them file moi. Trung noi dung (chay lai) thi chap nhan.
    #[test]
    fn sidecar_khong_ghi_de_file_da_co() {
        let base = tmp_dir("sidecar-nooverwrite");
        let mount = base.join("vol");
        let dst = mount.join("EFI/BOOT/BOOTX64.EFI");
        std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
        std::fs::write(&dst, b"bootloader-cu-cua-he-thong").unwrap();

        let store = JobStore::moi(CheDo::GhiDia);
        let mut yc = yeu_cau("x", 4096);
        yc.intent = crate::device::Intent::Sidecar;
        yc.mount = Some(mount.display().to_string());
        yc.file_boot = vec![("/EFI/BOOT/BOOTX64.EFI".to_string(), b"grub-sezoy".to_vec())];
        let mut gia = DiaGia::moi(4096);
        let e = chay_ghi_dia(&store, &mut gia, &yc).unwrap_err();
        assert!(
            e.to_string().contains("refusing to overwrite"),
            "phai tu choi ghi de ro rang: {e}"
        );
        assert_eq!(
            std::fs::read(&dst).unwrap(),
            b"bootloader-cu-cua-he-thong",
            "file cu phai nguyen ven"
        );

        // Chay lai dung noi dung thi khong loi.
        yc.file_boot = vec![(
            "/EFI/BOOT/BOOTX64.EFI".to_string(),
            b"bootloader-cu-cua-he-thong".to_vec(),
        )];
        let store2 = JobStore::moi(CheDo::GhiDia);
        let files: Vec<(String, Vec<u8>)> = yc.file_boot.clone();
        chep_vao_volume(&mount.display().to_string(), &files, &store2).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"bootloader-cu-cua-he-thong");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sidecar_job_refuses_without_a_mounted_volume() {
        let store = JobStore::moi(CheDo::GhiDia);
        let mut yc = yeu_cau("x", 4096);
        yc.intent = crate::device::Intent::Sidecar;
        yc.mount = None;
        let mut gia = DiaGia::moi(4096);
        let e = chay_ghi_dia(&store, &mut gia, &yc).unwrap_err();
        assert!(e.to_string().contains("volume"), "{e}");
        assert!(store.snapshot().trang_thai.ket_thuc());
    }

    #[test]
    fn sidecar_job_rejects_paths_escaping_the_volume() {
        let base = tmp_dir("sidecar-escape");
        let mount = base.join("vol");
        std::fs::create_dir_all(&mount).unwrap();
        let store = JobStore::moi(CheDo::GhiDia);
        let mut yc = yeu_cau("x", 4096);
        yc.intent = crate::device::Intent::Sidecar;
        yc.mount = Some(mount.display().to_string());
        yc.file_boot = vec![("/../thoat.txt".to_string(), b"x".to_vec())];
        let mut gia = DiaGia::moi(4096);
        let e = chay_ghi_dia(&store, &mut gia, &yc).unwrap_err();
        assert!(
            e.to_string().contains("invalid") || e.to_string().contains("escapes"),
            "{e}"
        );
        assert!(
            !base.join("thoat.txt").exists(),
            "khong duoc ghi ngoai volume"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ma_trang_thai_on_dinh() {
        assert_eq!(TrangThaiJob::ChoChay.ma(), "queued");
        assert_eq!(TrangThaiJob::DangChay.ma(), "running");
        assert_eq!(TrangThaiJob::HoanTat.ma(), "done");
        assert_eq!(TrangThaiJob::HuyBo.ma(), "cancelled");
        assert_eq!(TrangThaiJob::Loi.ma(), "error");
        assert!(TrangThaiJob::Loi.ket_thuc());
        assert!(!TrangThaiJob::DangChay.ket_thuc());
        assert_eq!(CheDo::GhiDia.ma(), "ghi-dia");
        assert_eq!(CheDo::CayFile.ma(), "cay-file");
    }

    /// Handle thô mô phỏng `\\.\PhysicalDriveN`: từ chối ghi lệch sector 512
    /// (`os error 87`) như Windows thật.
    struct DiaThoCanSector(DiaGia);

    impl Read for DiaThoCanSector {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for DiaThoCanSector {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0.pos % 512 != 0 || buf.len() % 512 != 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "os error 87",
                ));
            }
            self.0.write(buf)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.0.flush()
        }
    }

    impl Seek for DiaThoCanSector {
        fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
            self.0.seek(from)
        }
    }

    /// `CH-1425`: đường GUI phải bọc handle thô bằng `ThietBiDem` trước khi
    /// gọi `create_media`; thiếu lớp bọc thì DATA FAT32 hỏng ở `os error 87`.
    #[test]
    fn duong_gui_boc_thiet_bi_dem_de_format_fat32_khong_loi_87() {
        let yc = yeu_cau("\\\\.\\PhysicalDrive9", 256 * 1024 * 1024);

        // Không bọc: `fatfs::format_volume` ghi lẻ nên handle thô từ chối.
        let s0 = JobStore::moi(CheDo::GhiDia);
        let mut tho = DiaThoCanSector(DiaGia::moi(256 * 1024 * 1024));
        let e = chay_ghi_dia(&s0, &mut tho, &yc).unwrap_err();
        assert!(e.to_string().contains("87"), "phai tai hien os error 87: {e}");

        // Qua `boc_thiet_bi_ghi` (đúng đường `start_write_job` dùng): thành công.
        let s = JobStore::moi(CheDo::GhiDia);
        let mut d = boc_thiet_bi_ghi(DiaThoCanSector(DiaGia::moi(256 * 1024 * 1024)), &yc)
            .expect("boc thiet bi");
        let kq = chay_ghi_dia(&s, &mut d, &yc);
        assert!(kq.is_ok(), "{kq:?}");
        d.flush().unwrap();
        let raw = d.into_inside();
        assert_eq!(s.snapshot().trang_thai, TrangThaiJob::HoanTat);
        let img = raw.0.b;
        assert_eq!([img[510], img[511]], [0x55, 0xAA], "MBR signature");
        let data_off = kq.unwrap().data_offset as usize;
        assert_eq!(
            &img[data_off + 510..data_off + 512],
            &[0x55, 0xAA],
            "DATA FAT32 boot sector phai co chu ky 55AA"
        );
        let bytes_per_sector = u16::from_le_bytes([
            img[data_off + 11],
            img[data_off + 12],
        ]);
        assert_eq!(bytes_per_sector, 512, "BPB FAT32 phai ghi 512 B/sector");
    }
}
