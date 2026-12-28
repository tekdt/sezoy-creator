//! `webflow.rs` — **luồng tiến trình cho GUI** (`OD-014`), Module B.
//!
//! Module A ([`crate::job`]) chạy một job ở nền và giữ trạng thái **thô**. Module
//! này gom trạng thái đó thành **một tiến trình duy nhất** mà GUI vẽ:
//!
//! ```text
//! SaasAuth ─▶ Fetch ─▶ BuildMedia ─▶ WriteDisk ─▶ Xong
//! ```
//!
//! # Bất biến
//!
//! 1. Dải % các chặng **liền mạch** (chặng trước hết đúng bằng chặng sau bắt
//!    đầu) và **tăng đơn điệu** trong một tiến trình.
//! 2. Chặng **bị bỏ qua** (không có trong danh sách `active`) **không** chiếm
//!    dải ⇒ tiến độ không giật lùi khi người dùng tắt một chặng (ví dụ không
//!    fetch asset).
//! 3. `WebFlow` **không** giữ token/secret; chỉ giữ [`JobStore`] + nhãn chặng.
//!
//! HTTP view ([`crate::httpview`]) giữ **một** `WebFlow`: route `POST
//! /api/job/start` tạo job, `GET /api/job` đọc snapshot, `POST /api/job/cancel`
//! đặt cờ huỷ. Vòng lặp HTTP vẫn đơn luồng — chỉ job chạy trên luồng nền.

use serde_json::{json, Value};
use std::path::PathBuf;

use crate::job::{CheDo, JobStore, TrangThaiJob, YeuCauOwned};
use crate::mkmedia::MediaFile;

/// Dashed line separating creation runs in the session log.
pub const LOG_SEPARATOR: &str =
    "------------------------------------------------------------";

/// Các chặng của một tiến trình GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Xác thực SaaS (device grant / login / child token / config).
    SaasAuth,
    /// Tải asset còn thiếu từ nguồn chính thức (`OD-132`).
    Fetch,
    /// Dựng cây media (`OD-133`).
    BuildMedia,
    /// Ghi đĩa thật (`create_media`, phá huỷ).
    WriteDisk,
    /// Đã xong toàn tiến trình.
    Xong,
}

impl Stage {
    /// Mã ổn định để đưa vào JSON (`GET /api/job`) và khoá i18n
    /// (`job_stage_<ma>`).
    pub fn ma(&self) -> &'static str {
        match self {
            Stage::SaasAuth => "SaasAuth",
            Stage::Fetch => "Fetch",
            Stage::BuildMedia => "BuildMedia",
            Stage::WriteDisk => "WriteDisk",
            Stage::Xong => "Xong",
        }
    }

    /// Trọng số % của chặng trong **chuỗi đầy đủ** (tổng = 100).
    ///
    /// Khớp bảng `docs/WORKFLOW_DESIGN.md` §5.2: `0–10 / 10–25 / 25–40 /
    /// 40–100`.
    pub fn trong_so(&self) -> f32 {
        match self {
            Stage::SaasAuth => 10.0,
            Stage::Fetch => 15.0,
            Stage::BuildMedia => 15.0,
            Stage::WriteDisk => 60.0,
            Stage::Xong => 0.0,
        }
    }
}

/// Dải `(đầu, cuối)` % của `stage` khi chỉ các chặng `active` chạy.
///
/// Chuẩn hoá theo tổng trọng số của `active` ⇒ tổng dải vẫn là `0..=100` và
/// liền mạch dù bỏ chặng. `stage` không có trong `active` ⇒ `(100, 100)`.
pub fn dai(stage: Stage, active: &[Stage]) -> (f32, f32) {
    let tong: f32 = active.iter().map(|s| s.trong_so()).sum();
    if tong <= 0.0 {
        return (0.0, 100.0);
    }
    let mut truoc = 0.0f32;
    for s in active {
        let w = s.trong_so();
        if *s == stage {
            return (truoc / tong * 100.0, (truoc + w) / tong * 100.0);
        }
        truoc += w;
    }
    (100.0, 100.0)
}

/// Ánh xạ tiến độ con `con` (`0..=100`, trong chặng) sang % **toàn tiến trình**.
pub fn part_tram_toan(stage: Stage, con: f32, active: &[Stage]) -> f32 {
    let (a, b) = dai(stage, active);
    let con = con.clamp(0.0, 100.0);
    (a + (b - a) * con / 100.0).clamp(0.0, 100.0)
}

/// Ảnh chụp tiến trình cho GUI (không chứa secret).
#[derive(Debug, Clone)]
pub struct TienTrinh {
    pub id: u64,
    pub stage: Stage,
    pub trang_thai: TrangThaiJob,
    /// `0.0..=100.0` — % toàn tiến trình.
    pub part_tram: f32,
    pub byte: Option<(u64, u64)>,
    /// Nhãn bước thô của luồng ghi đĩa (`GiaiDoan::label`).
    pub phase: String,
    /// Dòng mô tả ngắn (dòng log mới nhất).
    pub chi_tiet: String,
    /// Số file đã ghi (chế độ cây file).
    pub so_file: Option<usize>,
    pub log: Vec<String>,
    pub loi: Option<String>,
    /// Thư mục cây file đã ghi (chế độ cây file).
    pub dau_ra: String,
}

impl TienTrinh {
    /// JSON cho `GET /api/job`. Không có token/secret.
    pub fn json(&self) -> Value {
        json!({
            "id": self.id,
            "stage": self.stage.ma(),
            "state": self.trang_thai.ma(),
            "progress": self.part_tram,
            "phase": self.phase,
            "bytes": self.byte.map(|(a, b)| json!([a, b])),
            "detail": self.chi_tiet,
            "files": self.so_file,
            "log": self.log,
            "output": self.dau_ra,
            "result": Value::Null,
            "error": self.loi,
        })
    }
}

/// Bộ điều khiển tiến trình cho GUI: giữ job hiện tại + dải chặng đang chạy.
///
/// Mỗi lúc chỉ **một** job: [`Self::bat_dau_cay`] từ chối khi job trước còn
/// chạy.
pub struct WebFlow {
    store: Option<JobStore>,
    /// Các chặng **đang chạy** (quyết định dải %). Ví dụ chế độ cây file chỉ
    /// có `BuildMedia` ⇒ dải `0..=100` cho chặng đó.
    active: Vec<Stage>,
    /// Chặng hiện tại GUI hiển thị (suy ra từ chế độ).
    stage: Stage,
    /// Thư mục đích của job cây file.
    dau_ra: PathBuf,
    /// Đếm job để tạo thư mục đích mới (không tái dùng thư mục đã có file).
    dem: u64,
    /// Finished runs' logs kept in process memory for the whole Creator session.
    lich_su: Vec<Vec<String>>,
}

impl Default for WebFlow {
    fn default() -> Self {
        Self::moi()
    }
}

impl WebFlow {
    /// Chưa có job nào.
    pub fn moi() -> Self {
        WebFlow {
            store: None,
            active: Vec::new(),
            stage: Stage::Xong,
            dau_ra: PathBuf::new(),
            dem: 0,
            lich_su: Vec::new(),
        }
    }

    /// Move the current finished job log into session history.
    fn luu_job_cu(&mut self) {
        if let Some(store) = self.store.take() {
            let log = store.snapshot().log;
            if !log.is_empty() {
                self.lich_su.push(log);
            }
        }
    }

    /// Session log: older runs plus the current job, separated by a dashed line.
    pub fn log_phien(&self) -> Vec<String> {
        let mut out = Vec::new();
        for run in &self.lich_su {
            if run.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push(LOG_SEPARATOR.to_string());
            }
            out.extend(run.iter().cloned());
        }
        if let Some(store) = &self.store {
            let run = store.snapshot().log;
            if !run.is_empty() {
                if !out.is_empty() {
                    out.push(LOG_SEPARATOR.to_string());
                }
                out.extend(run);
            }
        }
        out
    }

    /// Job hiện tại còn chạy.
    pub fn dang_chay(&self) -> bool {
        self.store
            .as_ref()
            .map(JobStore::dang_chay)
            .unwrap_or(false)
    }

    /// Bắt đầu job **dựng cây file** (`OD-133`).
    ///
    /// `nguon` dựng danh sách file media **trên luồng nền** (đọc ISO, đối chiếu
    /// hash asset) — vòng lặp HTTP không bị chặn. Thư mục đích là
    /// `goc/media-<n>` (mới mỗi lần chạy) để không gặp "thư mục đích không
    /// rỗng".
    ///
    /// Trả `id` job, hoặc `Err` khi một job đang chạy.
    pub fn bat_dau_cay<F>(&mut self, nguon: F, goc: PathBuf) -> Result<u64, String>
    where
        F: FnOnce() -> Result<Vec<MediaFile>, String> + Send + 'static,
    {
        if self.dang_chay() {
            return Err("job already running".to_string());
        }
        self.luu_job_cu();
        self.dem += 1;
        let thu_muc = goc.join(format!("media-{}", self.dem));
        let store = JobStore::moi(CheDo::CayFile);
        let id = store.id();
        self.active = vec![Stage::BuildMedia];
        self.stage = Stage::BuildMedia;
        self.dau_ra = thu_muc.clone();
        self.store = Some(store.clone());
        let _ = crate::job::start_tree_job_tu_nguon(store, nguon, thu_muc);
        Ok(id)
    }

    /// Bắt đầu job **ghi đĩa thật** (`create_media`, phá huỷ) trên luồng nền.
    ///
    /// Cổng an toàn (`device::plan_write` + `writer::build_script`/`final_gate`
    /// và xác nhận người dùng) **phải** đã đạt ở tầng gọi (view HTTP) trước khi
    /// gọi hàm này — hàm không tự kiểm lại, khớp
    /// [`crate::job::start_write_job`].
    ///
    /// Ghi đĩa: [`crate::mediapipe::create_media`] tự báo tiến độ toàn bộ qua
    /// `GiaiDoan` ⇒ chặng [`Stage::WriteDisk`] chiếm trọn dải `0..=100`.
    pub fn bat_dau_ghi_dia(&mut self, yc: YeuCauOwned) -> Result<u64, String> {
        if self.dang_chay() {
            return Err("job already running".to_string());
        }
        self.luu_job_cu();
        self.dem += 1;
        let store = JobStore::moi(CheDo::GhiDia);
        let id = store.id();
        self.active = vec![Stage::WriteDisk];
        self.stage = Stage::WriteDisk;
        self.dau_ra = PathBuf::from(&yc.device);
        self.store = Some(store.clone());
        let _ = crate::job::start_write_job(store, yc);
        Ok(id)
    }

    /// Yêu cầu huỷ job hiện tại (hợp tác). Idempotent.
    pub fn huy(&self) {
        if let Some(s) = &self.store {
            s.huy();
        }
    }

    /// `CH-1426`: xoá snapshot job đã kết thúc để GUI quay lại bước 1 (giữ
    /// nguyên `dem` — thư mục `media-<n>` không bị tái dùng). Từ chối khi job
    /// còn đang chạy.
    pub fn xoa_ket_qua(&mut self) {
        if self.dang_chay() {
            return;
        }
        self.luu_job_cu();
        self.active.clear();
        self.stage = Stage::Xong;
    }

    /// Snapshot tiến trình, hoặc `None` khi chưa từng có job.
    pub fn snapshot(&self) -> Option<TienTrinh> {
        let store = self.store.as_ref()?;
        let j = store.snapshot();
        let (stage, part) = if j.trang_thai == TrangThaiJob::HoanTat {
            (Stage::Xong, 100.0)
        } else {
            (
                self.stage,
                part_tram_toan(self.stage, j.part_tram, &self.active),
            )
        };
        Some(TienTrinh {
            id: j.id,
            stage,
            trang_thai: j.trang_thai,
            part_tram: part,
            byte: j.byte,
            phase: j.giai_doan.label().to_string(),
            chi_tiet: j.log.last().cloned().unwrap_or_default(),
            so_file: j.so_file,
            log: j.log,
            loi: j.loi,
            dau_ra: self.dau_ra.display().to_string(),
        })
    }

    /// JSON cho `GET /api/job`: `{ "job": <snapshot|null> }`.
    pub fn json(&self) -> Value {
        let log = self.log_phien();
        match self.snapshot() {
            Some(t) => json!({ "job": t.json(), "log": log }),
            None => json!({ "job": Value::Null, "log": log }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::TrangThaiJob;
    use std::time::{Duration, Instant};

    const DAY_DU: [Stage; 4] = [
        Stage::SaasAuth,
        Stage::Fetch,
        Stage::BuildMedia,
        Stage::WriteDisk,
    ];

    #[test]
    fn dai_day_du_khop_bang_thiet_ke() {
        // docs/WORKFLOW_DESIGN.md §5.2
        assert_eq!(dai(Stage::SaasAuth, &DAY_DU), (0.0, 10.0));
        assert_eq!(dai(Stage::Fetch, &DAY_DU), (10.0, 25.0));
        assert_eq!(dai(Stage::BuildMedia, &DAY_DU), (25.0, 40.0));
        assert_eq!(dai(Stage::WriteDisk, &DAY_DU), (40.0, 100.0));
    }

    #[test]
    fn dai_lien_mach_khong_ho() {
        for w in DAY_DU.windows(2) {
            let (_, cuoi) = dai(w[0], &DAY_DU);
            let (dau, _) = dai(w[1], &DAY_DU);
            assert!((cuoi - dau).abs() < f32::EPSILON, "{:?}->{:?}", w[0], w[1]);
        }
    }

    #[test]
    fn bo_chang_thi_chuan_hoa_lai_khong_giat_lui() {
        // Không fetch: SaasAuth + BuildMedia + WriteDisk.
        let active = [Stage::SaasAuth, Stage::BuildMedia, Stage::WriteDisk];
        let (a0, b0) = dai(Stage::SaasAuth, &active);
        let (a1, b1) = dai(Stage::BuildMedia, &active);
        let (a2, b2) = dai(Stage::WriteDisk, &active);
        assert!((a0 - 0.0).abs() < f32::EPSILON);
        assert!((b0 - a1).abs() < f32::EPSILON);
        assert!((b1 - a2).abs() < f32::EPSILON);
        assert!((b2 - 100.0).abs() < f32::EPSILON);
    }

    #[test]
    fn chi_mot_chang_thi_chiem_tron_dai() {
        assert_eq!(dai(Stage::BuildMedia, &[Stage::BuildMedia]), (0.0, 100.0));
        assert_eq!(
            part_tram_toan(Stage::BuildMedia, 42.0, &[Stage::BuildMedia]),
            42.0
        );
    }

    #[test]
    fn part_tram_toan_tang_don_dieu() {
        let mut truoc = -1.0;
        for con in [0.0, 10.0, 50.0, 99.9, 100.0] {
            let p = part_tram_toan(Stage::WriteDisk, con, &DAY_DU);
            assert!(p >= truoc, "lui: {p} < {truoc}");
            truoc = p;
        }
    }

    #[test]
    fn con_bi_clamp_trong_0_100() {
        assert_eq!(part_tram_toan(Stage::Fetch, -5.0, &DAY_DU), 10.0);
        assert_eq!(part_tram_toan(Stage::Fetch, 250.0, &DAY_DU), 25.0);
    }

    #[test]
    fn moi_chua_co_job() {
        let f = WebFlow::moi();
        assert!(!f.dang_chay());
        assert!(f.snapshot().is_none());
        assert_eq!(f.json(), json!({ "job": Value::Null, "log": [] }));
    }

    #[test]
    fn bat_dau_cay_roi_xong() {
        let goc = std::env::temp_dir().join(format!("sezoy-webflow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&goc);
        let mut f = WebFlow::moi();
        let id = f
            .bat_dau_cay(
                || {
                    Ok(vec![
                        MediaFile::new("/EFI/BOOT/BOOTX64.EFI", b"x".to_vec()),
                        MediaFile::new("/boot/grub/grub.cfg", b"y".to_vec()),
                    ])
                },
                goc.clone(),
            )
            .unwrap();
        assert!(id >= 1);
        // Chờ luồng nền xong (tối đa 5 s) — chờ tới trạng thái cuối, không chỉ
        // `dang_chay()` (job vừa spawn còn `ChoChay`).
        let bat = Instant::now();
        while !f
            .snapshot()
            .map(|t| t.trang_thai.ket_thuc())
            .unwrap_or(false)
            && bat.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let t = f.snapshot().unwrap();
        assert_eq!(t.id, id);
        assert_eq!(t.trang_thai, TrangThaiJob::HoanTat);
        assert_eq!(t.stage, Stage::Xong);
        assert!((t.part_tram - 100.0).abs() < f32::EPSILON);
        assert_eq!(t.so_file, Some(2));
        assert!(std::path::Path::new(&t.dau_ra)
            .join("EFI/BOOT/BOOTX64.EFI")
            .is_file());
        // JSON có schema ổn định.
        let j = f.json();
        assert_eq!(j["job"]["stage"], "Xong");
        assert_eq!(j["job"]["state"], "done");
        let _ = std::fs::remove_dir_all(&goc);
    }

    #[test]
    fn bat_dau_khi_dang_chay_bi_tu_choi() {
        let goc = std::env::temp_dir().join(format!("sezoy-webflow-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&goc);
        let mut f = WebFlow::moi();
        // Nguồn chặn tới khi test cho qua: giữ job ở trạng thái chạy.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        f.bat_dau_cay(
            move || {
                let _ = rx.recv();
                Ok(vec![MediaFile::new("/a.txt", b"z".to_vec())])
            },
            goc.clone(),
        )
        .unwrap();
        // Job vừa spawn: hoặc đã DangChay, hoặc còn ChoChay; cả hai đều phải
        // làm lần `bat_dau` thứ hai bị từ chối. Chờ tới khi `dang_chay`.
        let bat = Instant::now();
        while !f.dang_chay() && bat.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(f.dang_chay());
        assert!(f.bat_dau_cay(|| Ok(vec![]), goc.clone()).is_err());
        let _ = tx.send(());
        let bat = Instant::now();
        while f.dang_chay() && bat.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(&goc);
    }

    #[test]
    fn huy_truoc_khi_chay_dat_huy_bo() {
        let goc = std::env::temp_dir().join(format!("sezoy-webflow-huy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&goc);
        let mut f = WebFlow::moi();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        f.bat_dau_cay(
            move || {
                let _ = rx.recv();
                Ok(vec![MediaFile::new("/a.txt", b"z".to_vec())])
            },
            goc.clone(),
        )
        .unwrap();
        f.huy();
        let _ = tx.send(());
        let bat = Instant::now();
        while !f
            .snapshot()
            .map(|t| t.trang_thai.ket_thuc())
            .unwrap_or(false)
            && bat.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let t = f.snapshot().unwrap();
        assert_eq!(t.trang_thai, TrangThaiJob::HuyBo);
        let _ = std::fs::remove_dir_all(&goc);
    }

    fn temp_image(name: &str, bytes: u64) -> std::path::PathBuf {
        let p =
            std::env::temp_dir().join(format!("sezoy-webflow-img-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(bytes).unwrap();
        p
    }

    #[test]
    fn bat_dau_ghi_dia_ghi_vao_file_anh() {
        // Ghi thật vào **file ảnh** (Read+Write+Seek) — không cần USB.
        let bytes = 256u64 * 1024 * 1024;
        let img = temp_image("ok", bytes);
        let yc = crate::job::YeuCauOwned { sector_size: 512, sidecar_partition: 0, 
            expected_id: None,
            device: img.display().to_string(),
            total_byte: bytes,
            table: crate::table::TableKind::Mbr,
            determine_form_data: crate::datafs::DataFs::Fat32,
            label_data: "SEZOY_DATA".to_string(),
            core_img: None,
            boot_img_440: None,
            file_boot: vec![(
                "boot/grub/grub.cfg".to_string(),
                b"set default=0\n".to_vec(),
            )],
            need_ky_tu: false,
            device_bi_de_assign_ky_tu: None,
            intent: crate::device::Intent::WholeDevice,
            mount: None,
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
        };
        let mut f = WebFlow::moi();
        let id = f.bat_dau_ghi_dia(yc).unwrap();
        let bat = Instant::now();
        while !f
            .snapshot()
            .map(|t| t.trang_thai.ket_thuc())
            .unwrap_or(false)
            && bat.elapsed() < Duration::from_secs(60)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let t = f.snapshot().unwrap();
        assert_eq!(t.id, id);
        assert_eq!(t.trang_thai, TrangThaiJob::HoanTat, "{:?}", t.loi);
        assert_eq!(t.stage, Stage::Xong);
        assert!((t.part_tram - 100.0).abs() < f32::EPSILON);
        // Chữ ký MBR trên file ảnh chứng minh `create_media` chạy thật.
        use std::io::Read as _;
        let mut fh = std::fs::File::open(&img).unwrap();
        let mut mbr = [0u8; 512];
        fh.read_exact(&mut mbr).unwrap();
        assert_eq!([mbr[510], mbr[511]], [0x55, 0xAA]);
        let _ = std::fs::remove_file(&img);
    }

    #[test]
    fn xoa_ket_qua_bo_snapshot_job_da_xong_nhung_giu_dem() {
        let goc = std::env::temp_dir().join(format!("sezoy-webflow-reset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&goc);
        let mut f = WebFlow::moi();
        f.bat_dau_cay(
            || Ok(vec![MediaFile::new("/a.txt", b"z".to_vec())]),
            goc.clone(),
        )
        .unwrap();
        let bat = Instant::now();
        while !f
            .snapshot()
            .map(|t| t.trang_thai.ket_thuc())
            .unwrap_or(false)
            && bat.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(f.snapshot().is_some());
        f.xoa_ket_qua();
        assert!(f.snapshot().is_none());
        assert_eq!(f.dem, 1);
        // Job moi van bat dau duoc va khong tai dung `media-1`.
        f.bat_dau_cay(
            || Ok(vec![MediaFile::new("/b.txt", b"z".to_vec())]),
            goc.clone(),
        )
        .unwrap();
        let bat = Instant::now();
        while !f
            .snapshot()
            .map(|t| t.trang_thai.ket_thuc())
            .unwrap_or(false)
            && bat.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(f.dem, 2);
        let _ = std::fs::remove_dir_all(&goc);
    }

    #[test]
    fn xoa_ket_qua_khong_xoa_khi_job_dang_chay() {
        let goc = std::env::temp_dir().join(format!("sezoy-webflow-busy2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&goc);
        let mut f = WebFlow::moi();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        f.bat_dau_cay(
            move || {
                let _ = rx.recv();
                Ok(vec![MediaFile::new("/a.txt", b"z".to_vec())])
            },
            goc.clone(),
        )
        .unwrap();
        let bat = Instant::now();
        while !f.dang_chay() && bat.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        f.xoa_ket_qua();
        assert!(f.snapshot().is_some(), "khong duoc xoa job dang chay");
        let _ = tx.send(());
        let bat = Instant::now();
        while f.dang_chay() && bat.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(&goc);
    }

    #[test]
    fn log_phien_giu_lich_su_va_chen_gach_ngang() {
        let goc = std::env::temp_dir().join(format!("sezoy-webflow-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&goc);
        let mut f = WebFlow::moi();
        assert!(f.log_phien().is_empty());
        assert_eq!(f.json()["log"], json!([]));

        f.bat_dau_cay(
            || Ok(vec![MediaFile::new("/one.txt", b"1".to_vec())]),
            goc.clone(),
        )
        .unwrap();
        let bat = Instant::now();
        while !f
            .snapshot()
            .map(|t| t.trang_thai.ket_thuc())
            .unwrap_or(false)
            && bat.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let log1 = f.snapshot().unwrap().log;
        assert!(!log1.is_empty());
        f.xoa_ket_qua();
        assert!(f.snapshot().is_none());
        assert_eq!(f.log_phien(), log1);
        assert_eq!(f.json()["job"], Value::Null);
        assert_eq!(f.json()["log"], json!(log1));

        f.bat_dau_cay(
            || {
                Ok(vec![
                    MediaFile::new("/two.txt", b"2".to_vec()),
                    MediaFile::new("/three.txt", b"3".to_vec()),
                ])
            },
            goc.clone(),
        )
        .unwrap();
        let bat = Instant::now();
        while !f
            .snapshot()
            .map(|t| t.trang_thai.ket_thuc())
            .unwrap_or(false)
            && bat.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let log2 = f.snapshot().unwrap().log;
        let mut expected = log1.clone();
        expected.push(LOG_SEPARATOR.to_string());
        expected.extend(log2);
        assert_eq!(f.log_phien(), expected);
        f.xoa_ket_qua();
        assert_eq!(f.log_phien(), expected);
        assert_eq!(f.json()["job"], Value::Null);
        assert_eq!(f.json()["log"], json!(expected));

        // A new Creator process starts with an empty session log.
        assert!(WebFlow::moi().log_phien().is_empty());
        let _ = std::fs::remove_dir_all(&goc);
    }

    #[test]
    fn ma_stage_on_dinh() {
        assert_eq!(Stage::SaasAuth.ma(), "SaasAuth");
        assert_eq!(Stage::Fetch.ma(), "Fetch");
        assert_eq!(Stage::BuildMedia.ma(), "BuildMedia");
        assert_eq!(Stage::WriteDisk.ma(), "WriteDisk");
        assert_eq!(Stage::Xong.ma(), "Xong");
    }
}
