//! `workflow.rs` — **luồng ghi hợp nhất**, báo tiến độ đồng nhất cho GUI.
//!
//! # Vì sao cần (owner, 2026-11-27)
//!
//! > *"cần tạo một module workflow chung, để gọi từng hàm dành riêng cho loại
//! > phân vùng (ví dụ tới bước tạo phân vùng DATA của exfat thì gọi hàm tạo phân
//! > vùng của module exfat, còn nếu đang làm việc với ntfs thì gọi hàm của module
//! > ntfs,...) theo luồng để có thể cung cấp trạng thái, tiến độ đồng nhất để có
//! > thể gửi lên GUI, để trên GUI có thanh tiến trình mượt mà"*
//!
//! # Nguyên tắc
//!
//! 1. **Luồng là dữ liệu**, không phải `if` rải khắp nơi: mỗi giai đoạn là một
//!    giá trị [`GiaiDoan`]; thêm định dạng mới không đổi cấu trúc luồng.
//! 2. **Tiến độ theo BYTE, không theo bước** — GUI cần thanh chạy mượt. Ghi
//!    19 MB chia 20 bước thì thanh nhảy 20 lần; theo byte thì mượt.
//! 3. **Một `callback` duy nhất** ([`TheoDoi`]) cho mọi sự kiện; tầng trên tự
//!    quyết vẽ hay ghi log.
//! 4. **Huỷ được** giữa chừng: mỗi giai đoạn kiểm [`TheoDoi::bi_huy`].
//!
//! # Thứ tự bắt buộc (đã trả giá ở `OD-151`)
//!
//! ```text
//! 1. kiem tra thiet bi        <- truoc khi cham bat cu gi
//! 2. khoa + dismount volume   <- Windows: FSCTL; nen khac: khong can
//! 3. don sach (wipe)          <- ghi 0 vung phan vung cu
//! 4. ghi bang phan vung       <- GPT hoac MBR
//! 5. dinh dang ESP (FAT)      <- luon FAT, firmware UEFI can
//! 6. ghi noi dung boot        <- grub/shim/ipxe
//! 7. nhung GRUB2 BIOS         <- GPT: phan vung 0xEF02; MBR: MBR gap
//! 8. dinh dang DATA           <- **theo lua chon nguoi dung** (dispatch)
//! 9. NHẢ HANDLE GHI           <- BAT BUOC truoc khi gan ky tu
//! 10. gan ky tu o (Windows)   <- IOCTL_MOUNTMGR_CREATE_POINT
//! ```
//!
//! Bước 9 quan trọng: **kernel không gán ký tự khi còn handle mở** trên volume.

use std::time::Instant;

/// Giai đoạn của luồng — GUI hiển thị tên này.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiaiDoan {
    KiemTraThietBi,
    KhoaVolume,
    DonSach,
    GhiBangPhanVung,
    DinhDangESP,
    GhiNoiDungBoot,
    NhungGrubBios,
    DinhDangData,
    NhaHandle,
    GanKyTu,
    /// Đã xong toàn bộ.
    HoanTat,
}

impl GiaiDoan {
    /// Nhãn hiển thị (tiếng Anh — log/GUI theo plan `OD`).
    pub fn label(&self) -> &'static str {
        match self {
            GiaiDoan::KiemTraThietBi => "Checking device",
            GiaiDoan::KhoaVolume => "Locking volumes",
            GiaiDoan::DonSach => "Wiping old partition table",
            GiaiDoan::GhiBangPhanVung => "Writing partition table",
            GiaiDoan::DinhDangESP => "Formatting boot partition",
            GiaiDoan::GhiNoiDungBoot => "Copying boot files",
            GiaiDoan::NhungGrubBios => "Installing GRUB BIOS",
            GiaiDoan::DinhDangData => "Formatting data partition",
            GiaiDoan::NhaHandle => "Releasing device",
            GiaiDoan::GanKyTu => "Assigning drive letter",
            GiaiDoan::HoanTat => "Done",
        }
    }

    /// Tỉ lệ **bắt đầu** của giai đoạn này trong toàn luồng (0..=100).
    ///
    /// Trọng số theo **thời gian thực tế đã đo**: ghi nội dung boot chiếm phần
    /// lớn nhất (19 MB), các bước còn lại nhanh.
    pub fn part_tram_bat_start(&self) -> f32 {
        match self {
            GiaiDoan::KiemTraThietBi => 0.0,
            GiaiDoan::KhoaVolume => 1.0,
            GiaiDoan::DonSach => 2.0,
            GiaiDoan::GhiBangPhanVung => 3.0,
            GiaiDoan::DinhDangESP => 5.0,
            GiaiDoan::GhiNoiDungBoot => 7.0,
            GiaiDoan::NhungGrubBios => 88.0,
            GiaiDoan::DinhDangData => 92.0,
            GiaiDoan::NhaHandle => 98.0,
            GiaiDoan::GanKyTu => 99.0,
            GiaiDoan::HoanTat => 100.0,
        }
    }

    /// Tỉ lệ **kết thúc** của giai đoạn này.
    pub fn part_tram_end_thuc(&self) -> f32 {
        match self {
            GiaiDoan::KiemTraThietBi => 1.0,
            GiaiDoan::KhoaVolume => 2.0,
            GiaiDoan::DonSach => 3.0,
            GiaiDoan::GhiBangPhanVung => 5.0,
            GiaiDoan::DinhDangESP => 7.0,
            GiaiDoan::GhiNoiDungBoot => 88.0,
            GiaiDoan::NhungGrubBios => 92.0,
            GiaiDoan::DinhDangData => 98.0,
            GiaiDoan::NhaHandle => 99.0,
            GiaiDoan::GanKyTu => 100.0,
            GiaiDoan::HoanTat => 100.0,
        }
    }
}

/// Một sự kiện tiến độ. GUI vẽ từ đây.
#[derive(Debug, Clone)]
pub struct TienDo {
    pub phase: GiaiDoan,
    /// 0.0 ..= 100.0 — **tỉ lệ toàn luồng**, không phải tỉ lệ trong giai đoạn.
    pub part_tram: f32,
    /// Tuỳ chọn: `(da_lam, tong)` theo BYTE trong giai đoạn hiện tại.
    pub byte: Option<(u64, u64)>,
    /// Thông điệp phụ (tên file đang ghi, lý do lỗi...).
    pub thong_diep: String,
}

/// Tầng trên cài đặt để nhận tiến độ.
pub trait TheoDoi {
    /// Được gọi mỗi khi tiến độ đổi. **Không** được chặn lâu (GUI sẽ đơ).
    fn report(&mut self, t: &TienDo);
    /// Tầng trên trả `true` để **huỷ** luồng. Mặc định: không huỷ.
    fn cancelled(&self) -> bool {
        false
    }
}

/// Theo dõi rỗng — dùng cho test và cho chế độ không GUI.
pub struct KhongTheoDoi;

impl TheoDoi for KhongTheoDoi {
    fn report(&mut self, _t: &TienDo) {}
}

/// Lỗi của luồng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowError {
    /// Người dùng huỷ.
    BiHuy(GiaiDoan),
    /// Một giai đoạn thất bại.
    GiaiDoanThatBai { phase: GiaiDoan, reason_do: String },
    /// Lỗi không thuộc một giai đoạn ghi đĩa (ví dụ `Sidecar` thiếu volume
    /// đích). `OD-171`.
    Loi(String),
}

impl core::fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            WorkflowError::BiHuy(g) => write!(f, "cancelled at step '{}'", g.label()),
            WorkflowError::GiaiDoanThatBai { phase, reason_do } => {
                write!(f, "step '{}' failed: {reason_do}", phase.label())
            }
            WorkflowError::Loi(m) => write!(f, "{m}"),
        }
    }
}

/// Bộ chạy luồng: giữ nhịp tiến độ và kiểm huỷ.
///
/// Tách khỏi phần ghi đĩa để **test được** toàn bộ logic tiến độ mà không cần
/// thiết bị.
pub struct Chay<'a> {
    follow_rename: &'a mut dyn TheoDoi,
    phase: GiaiDoan,
    /// Tiến độ hiện tại (0..=100) — giữ nguyên khi ghi thêm dòng log chi tiết.
    tram: f32,
    start: Instant,
}

impl<'a> Chay<'a> {
    pub fn moi(follow_rename: &'a mut dyn TheoDoi) -> Self {
        Chay {
            follow_rename,
            phase: GiaiDoan::KiemTraThietBi,
            tram: 0.0,
            start: Instant::now(),
        }
    }

    /// Bắt đầu một giai đoạn. Trả `Err` nếu người dùng đã huỷ.
    pub fn enter(&mut self, g: GiaiDoan) -> Result<(), WorkflowError> {
        if self.follow_rename.cancelled() {
            return Err(WorkflowError::BiHuy(self.phase));
        }
        self.phase = g;
        self.tram = g.part_tram_bat_start();
        let t = TienDo {
            phase: g,
            part_tram: self.tram,
            byte: None,
            thong_diep: g.label().to_string(),
        };
        self.follow_rename.report(&t);
        Ok(())
    }

    /// Ghi một dòng log chi tiết trong giai đoạn hiện tại mà không đổi tiến độ.
    ///
    /// Nếu người dùng đã huỷ thì dừng luồng bằng [`WorkflowError::BiHuy`].
    pub fn ghi_chu(&mut self, thong_diep: impl Into<String>) -> Result<(), WorkflowError> {
        if self.follow_rename.cancelled() {
            return Err(WorkflowError::BiHuy(self.phase));
        }
        let t = TienDo {
            phase: self.phase,
            part_tram: self.tram,
            byte: None,
            thong_diep: thong_diep.into(),
        };
        self.follow_rename.report(&t);
        Ok(())
    }

    /// Báo tiến độ **trong** giai đoạn hiện tại theo tỉ lệ 0.0..=1.0.
    ///
    /// Đây là hàm GUI cần để thanh chạy mượt: gọi sau mỗi file / mỗi MB.
    pub fn progress_inside(&mut self, ti_le: f32) -> Result<(), WorkflowError> {
        if self.follow_rename.cancelled() {
            return Err(WorkflowError::BiHuy(self.phase));
        }
        let ti_le = ti_le.clamp(0.0, 1.0);
        let a = self.phase.part_tram_bat_start();
        let b = self.phase.part_tram_end_thuc();
        self.tram = a + (b - a) * ti_le;
        let t = TienDo {
            phase: self.phase,
            part_tram: self.tram,
            byte: None,
            thong_diep: self.phase.label().to_string(),
        };
        self.follow_rename.report(&t);
        Ok(())
    }

    /// Báo tiến độ theo **byte** — dạng chính cho bước chép file.
    pub fn progress_bytes(&mut self, da: u64, total: u64) -> Result<(), WorkflowError> {
        if self.follow_rename.cancelled() {
            return Err(WorkflowError::BiHuy(self.phase));
        }
        let ti_le = if total == 0 {
            1.0
        } else {
            (da as f64 / total as f64) as f32
        };
        let ti_le = ti_le.clamp(0.0, 1.0);
        let a = self.phase.part_tram_bat_start();
        let b = self.phase.part_tram_end_thuc();
        self.tram = a + (b - a) * ti_le;
        let t = TienDo {
            phase: self.phase,
            part_tram: self.tram,
            byte: Some((da, total)),
            thong_diep: format!("{}: {da}/{total} bytes", self.phase.label()),
        };
        self.follow_rename.report(&t);
        Ok(())
    }

    /// Đánh dấu giai đoạn hiện tại xong (đẩy lên mốc kết thúc).
    pub fn finish_phase(&mut self) -> Result<(), WorkflowError> {
        let b = self.phase.part_tram_end_thuc();
        self.tram = b;
        let t = TienDo {
            phase: self.phase,
            part_tram: b,
            byte: None,
            thong_diep: format!("{} done", self.phase.label()),
        };
        self.follow_rename.report(&t);
        Ok(())
    }

    /// Giai đoạn hiện tại.
    pub fn phase(&self) -> GiaiDoan {
        self.phase
    }

    /// Thời gian đã trôi — GUI hiện ETA.
    pub fn da_troi(&self) -> std::time::Duration {
        self.start.elapsed()
    }

    /// Bọc một thao tác: nếu lỗi thì gắn giai đoạn hiện tại vào.
    pub fn attempt<T, E: core::fmt::Display>(
        &mut self,
        f: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, WorkflowError> {
        f().map_err(|e| WorkflowError::GiaiDoanThatBai {
            phase: self.phase,
            reason_do: e.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct GhiLai {
        ds: Vec<TienDo>,
        huy_after: Option<usize>,
    }

    impl TheoDoi for GhiLai {
        fn report(&mut self, t: &TienDo) {
            self.ds.push(t.clone());
        }
        fn cancelled(&self) -> bool {
            match self.huy_after {
                Some(n) => self.ds.len() >= n,
                None => false,
            }
        }
    }

    /// **Bất biến quan trọng nhất cho GUI**: tiến độ phải **tăng đơn điệu**.
    ///
    /// Thanh chạy mà giật lùi là lỗi thấy được. Test ghim điều đó qua **toàn
    /// bộ** các giai đoạn theo thứ tự thật.
    #[test]
    fn progress_increases_through_every_phase() {
        let mut g = GhiLai::default();
        {
            let mut c = Chay::moi(&mut g);
            for gd in [
                GiaiDoan::KiemTraThietBi,
                GiaiDoan::KhoaVolume,
                GiaiDoan::DonSach,
                GiaiDoan::GhiBangPhanVung,
                GiaiDoan::DinhDangESP,
                GiaiDoan::GhiNoiDungBoot,
                GiaiDoan::NhungGrubBios,
                GiaiDoan::DinhDangData,
                GiaiDoan::NhaHandle,
                GiaiDoan::GanKyTu,
                GiaiDoan::HoanTat,
            ] {
                c.enter(gd).unwrap();
                c.progress_inside(0.5).unwrap();
                c.finish_phase().unwrap();
            }
        }
        let mut before = -1.0f32;
        for t in &g.ds {
            assert!(
                t.part_tram >= before,
                "tien do giam: {} -> {} o {:?}",
                before,
                t.part_tram,
                t.phase
            );
            assert!((0.0..=100.0).contains(&t.part_tram), "{:?}", t.part_tram);
            before = t.part_tram;
        }
    }

    /// Mốc bắt đầu/kết thúc của các giai đoạn phải **liền mạch**: kết thúc
    /// giai đoạn trước == bắt đầu giai đoạn sau. Lệch thì thanh chạy nhảy.
    #[test]
    fn cac_marker_chain_contiguous_chain() {
        let ds = [
            GiaiDoan::KiemTraThietBi,
            GiaiDoan::KhoaVolume,
            GiaiDoan::DonSach,
            GiaiDoan::GhiBangPhanVung,
            GiaiDoan::DinhDangESP,
            GiaiDoan::GhiNoiDungBoot,
            GiaiDoan::NhungGrubBios,
            GiaiDoan::DinhDangData,
            GiaiDoan::NhaHandle,
            GiaiDoan::GanKyTu,
        ];
        for w in ds.windows(2) {
            assert_eq!(
                w[0].part_tram_end_thuc(),
                w[1].part_tram_bat_start(),
                "{:?} -> {:?} bi ho",
                w[0],
                w[1]
            );
        }
        assert_eq!(GiaiDoan::KiemTraThietBi.part_tram_bat_start(), 0.0);
        assert_eq!(GiaiDoan::GanKyTu.part_tram_end_thuc(), 100.0);
    }

    /// Tiến độ **theo byte** chia đều trong giai đoạn, không nhảy bậc.
    #[test]
    fn progress_bytes_smooth_inside_phase() {
        let mut g = GhiLai::default();
        {
            let mut c = Chay::moi(&mut g);
            c.enter(GiaiDoan::GhiNoiDungBoot).unwrap();
            for da in [0u64, 25, 50, 75, 100] {
                c.progress_bytes(da, 100).unwrap();
            }
        }
        let a = GiaiDoan::GhiNoiDungBoot.part_tram_bat_start();
        let b = GiaiDoan::GhiNoiDungBoot.part_tram_end_thuc();
        // 5 moc + 1 moc 'vao' = 6
        assert_eq!(g.ds.len(), 6, "{:?}", g.ds.iter().map(|t| t.part_tram).collect::<Vec<_>>());
        assert!((g.ds[1].part_tram - a).abs() < 0.01);
        assert!((g.ds[5].part_tram - b).abs() < 0.01);
        // Byte phai co trong su kien.
        assert_eq!(g.ds[3].byte, Some((50, 100)));
    }

    /// Huỷ phải dừng **ngay** giai đoạn kế tiếp, báo đúng giai đoạn đã dừng.
    #[test]
    fn cancel_stops_flow_and_reports_phase() {
        let mut g = GhiLai {
            huy_after: Some(2),
            ..Default::default()
        };
        let mut c = Chay::moi(&mut g);
        c.enter(GiaiDoan::KiemTraThietBi).unwrap();
        c.enter(GiaiDoan::KhoaVolume).unwrap();
        let e = c.enter(GiaiDoan::DonSach).unwrap_err();
        assert!(matches!(e, WorkflowError::BiHuy(_)), "{e:?}");
    }

    /// Lỗi trong giai đoạn được gắn **đúng tên giai đoạn** — GUI hiện được.
    #[test]
    fn error_assign_build_giai_doan() {
        let mut g = GhiLai::default();
        let mut c = Chay::moi(&mut g);
        c.enter(GiaiDoan::DinhDangData).unwrap();
        let e = c
            .attempt(|| -> Result<(), String> { Err("het cho".into()) })
            .unwrap_err();
        match e {
            WorkflowError::GiaiDoanThatBai { phase, reason_do } => {
                assert_eq!(phase, GiaiDoan::DinhDangData);
                assert!(reason_do.contains("het cho"));
            }
            other => panic!("{other:?}"),
        }
    }

    /// Tỉ lệ ngoài `[0,1]` bị kẹp, không làm tiến độ vượt 100 hay âm.
    #[test]
    fn ti_le_outside_dai_bi_clamp() {
        let mut g = GhiLai::default();
        {
            let mut c = Chay::moi(&mut g);
            c.enter(GiaiDoan::GhiNoiDungBoot).unwrap();
            c.progress_inside(-5.0).unwrap();
            c.progress_inside(99.0).unwrap();
        }
        for t in &g.ds {
            assert!((0.0..=100.0).contains(&t.part_tram), "{:?}", t.part_tram);
        }
    }

    /// Nhãn hiển thị phải là **tiếng Anh** (plan: log/GUI tiếng Anh).
    #[test]
    fn label_is_english() {
        for gd in [
            GiaiDoan::KiemTraThietBi,
            GiaiDoan::DinhDangData,
            GiaiDoan::GanKyTu,
        ] {
            let n = gd.label();
            assert!(
                n.is_ascii(),
                "nhan '{}' phai la ASCII (tieng Anh)",
                n
            );
        }
    }
}
/// **Bảo đảm phân vùng DATA có ký tự ổ** — chỉ Windows mới có khái niệm này.
///
/// Trên Linux/macOS kernel tự gắn theo `/etc/fstab`/`udisks`/`automount`; không
/// có API tương đương **và không cần**. Vì vậy hàm này là **no-op** ở đó, để
/// tầng GUI gọi vô điều kiện mà không phải viết `#[cfg]` hai lần.
///
/// Windows: chờ kernel tự gán tối đa [`CHO_TOI_DA`], chỉ gán khi quá hạn.
pub fn report_dam_ky_tu(volume: &str) -> String {
    #[cfg(windows)]
    {
        crate::drivemount::ensure_drive_letter(volume, crate::drivemount::CHO_TOI_DA).to_string()
    }
    #[cfg(not(windows))]
    {
        let _ = volume;
        "not needed on this platform".to_string()
    }
}
