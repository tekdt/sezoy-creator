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
    pub fn nhan(&self) -> &'static str {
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
    pub fn phan_tram_bat_dau(&self) -> f32 {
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
    pub fn phan_tram_ket_thuc(&self) -> f32 {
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
    pub giai_doan: GiaiDoan,
    /// 0.0 ..= 100.0 — **tỉ lệ toàn luồng**, không phải tỉ lệ trong giai đoạn.
    pub phan_tram: f32,
    /// Tuỳ chọn: `(da_lam, tong)` theo BYTE trong giai đoạn hiện tại.
    pub byte: Option<(u64, u64)>,
    /// Thông điệp phụ (tên file đang ghi, lý do lỗi...).
    pub thong_diep: String,
}

/// Tầng trên cài đặt để nhận tiến độ.
pub trait TheoDoi {
    /// Được gọi mỗi khi tiến độ đổi. **Không** được chặn lâu (GUI sẽ đơ).
    fn bao(&mut self, t: &TienDo);
    /// Tầng trên trả `true` để **huỷ** luồng. Mặc định: không huỷ.
    fn bi_huy(&self) -> bool {
        false
    }
}

/// Theo dõi rỗng — dùng cho test và cho chế độ không GUI.
pub struct KhongTheoDoi;

impl TheoDoi for KhongTheoDoi {
    fn bao(&mut self, _t: &TienDo) {}
}

/// Lỗi của luồng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowError {
    /// Người dùng huỷ.
    BiHuy(GiaiDoan),
    /// Một giai đoạn thất bại.
    GiaiDoanThatBai { giai_doan: GiaiDoan, ly_do: String },
}

impl core::fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            WorkflowError::BiHuy(g) => write!(f, "da huy o buoc '{}'", g.nhan()),
            WorkflowError::GiaiDoanThatBai { giai_doan, ly_do } => {
                write!(f, "buoc '{}' that bai: {ly_do}", giai_doan.nhan())
            }
        }
    }
}

/// Bộ chạy luồng: giữ nhịp tiến độ và kiểm huỷ.
///
/// Tách khỏi phần ghi đĩa để **test được** toàn bộ logic tiến độ mà không cần
/// thiết bị.
pub struct Chay<'a> {
    theo_doi: &'a mut dyn TheoDoi,
    giai_doan: GiaiDoan,
    bat_dau: Instant,
}

impl<'a> Chay<'a> {
    pub fn moi(theo_doi: &'a mut dyn TheoDoi) -> Self {
        Chay {
            theo_doi,
            giai_doan: GiaiDoan::KiemTraThietBi,
            bat_dau: Instant::now(),
        }
    }

    /// Bắt đầu một giai đoạn. Trả `Err` nếu người dùng đã huỷ.
    pub fn vao(&mut self, g: GiaiDoan) -> Result<(), WorkflowError> {
        if self.theo_doi.bi_huy() {
            return Err(WorkflowError::BiHuy(self.giai_doan));
        }
        self.giai_doan = g;
        let t = TienDo {
            giai_doan: g,
            phan_tram: g.phan_tram_bat_dau(),
            byte: None,
            thong_diep: g.nhan().to_string(),
        };
        self.theo_doi.bao(&t);
        Ok(())
    }

    /// Báo tiến độ **trong** giai đoạn hiện tại theo tỉ lệ 0.0..=1.0.
    ///
    /// Đây là hàm GUI cần để thanh chạy mượt: gọi sau mỗi file / mỗi MB.
    pub fn tien_do_trong(&mut self, ti_le: f32) -> Result<(), WorkflowError> {
        if self.theo_doi.bi_huy() {
            return Err(WorkflowError::BiHuy(self.giai_doan));
        }
        let ti_le = ti_le.clamp(0.0, 1.0);
        let a = self.giai_doan.phan_tram_bat_dau();
        let b = self.giai_doan.phan_tram_ket_thuc();
        let t = TienDo {
            giai_doan: self.giai_doan,
            phan_tram: a + (b - a) * ti_le,
            byte: None,
            thong_diep: self.giai_doan.nhan().to_string(),
        };
        self.theo_doi.bao(&t);
        Ok(())
    }

    /// Báo tiến độ theo **byte** — dạng chính cho bước chép file.
    pub fn tien_do_byte(&mut self, da: u64, tong: u64) -> Result<(), WorkflowError> {
        if self.theo_doi.bi_huy() {
            return Err(WorkflowError::BiHuy(self.giai_doan));
        }
        let ti_le = if tong == 0 {
            1.0
        } else {
            (da as f64 / tong as f64) as f32
        };
        let ti_le = ti_le.clamp(0.0, 1.0);
        let a = self.giai_doan.phan_tram_bat_dau();
        let b = self.giai_doan.phan_tram_ket_thuc();
        let t = TienDo {
            giai_doan: self.giai_doan,
            phan_tram: a + (b - a) * ti_le,
            byte: Some((da, tong)),
            thong_diep: format!("{}: {da}/{tong} bytes", self.giai_doan.nhan()),
        };
        self.theo_doi.bao(&t);
        Ok(())
    }

    /// Đánh dấu giai đoạn hiện tại xong (đẩy lên mốc kết thúc).
    pub fn xong_giai_doan(&mut self) -> Result<(), WorkflowError> {
        let b = self.giai_doan.phan_tram_ket_thuc();
        let t = TienDo {
            giai_doan: self.giai_doan,
            phan_tram: b,
            byte: None,
            thong_diep: format!("{} done", self.giai_doan.nhan()),
        };
        self.theo_doi.bao(&t);
        Ok(())
    }

    /// Giai đoạn hiện tại.
    pub fn giai_doan(&self) -> GiaiDoan {
        self.giai_doan
    }

    /// Thời gian đã trôi — GUI hiện ETA.
    pub fn da_troi(&self) -> std::time::Duration {
        self.bat_dau.elapsed()
    }

    /// Bọc một thao tác: nếu lỗi thì gắn giai đoạn hiện tại vào.
    pub fn thu<T, E: core::fmt::Display>(
        &mut self,
        f: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, WorkflowError> {
        f().map_err(|e| WorkflowError::GiaiDoanThatBai {
            giai_doan: self.giai_doan,
            ly_do: e.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct GhiLai {
        ds: Vec<TienDo>,
        huy_sau: Option<usize>,
    }

    impl TheoDoi for GhiLai {
        fn bao(&mut self, t: &TienDo) {
            self.ds.push(t.clone());
        }
        fn bi_huy(&self) -> bool {
            match self.huy_sau {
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
    fn tien_do_tang_don_dieu_qua_moi_giai_doan() {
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
                c.vao(gd).unwrap();
                c.tien_do_trong(0.5).unwrap();
                c.xong_giai_doan().unwrap();
            }
        }
        let mut truoc = -1.0f32;
        for t in &g.ds {
            assert!(
                t.phan_tram >= truoc,
                "tien do giam: {} -> {} o {:?}",
                truoc,
                t.phan_tram,
                t.giai_doan
            );
            assert!((0.0..=100.0).contains(&t.phan_tram), "{:?}", t.phan_tram);
            truoc = t.phan_tram;
        }
    }

    /// Mốc bắt đầu/kết thúc của các giai đoạn phải **liền mạch**: kết thúc
    /// giai đoạn trước == bắt đầu giai đoạn sau. Lệch thì thanh chạy nhảy.
    #[test]
    fn cac_moc_noi_lien_mach() {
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
                w[0].phan_tram_ket_thuc(),
                w[1].phan_tram_bat_dau(),
                "{:?} -> {:?} bi ho",
                w[0],
                w[1]
            );
        }
        assert_eq!(GiaiDoan::KiemTraThietBi.phan_tram_bat_dau(), 0.0);
        assert_eq!(GiaiDoan::GanKyTu.phan_tram_ket_thuc(), 100.0);
    }

    /// Tiến độ **theo byte** chia đều trong giai đoạn, không nhảy bậc.
    #[test]
    fn tien_do_byte_muot_trong_giai_doan() {
        let mut g = GhiLai::default();
        {
            let mut c = Chay::moi(&mut g);
            c.vao(GiaiDoan::GhiNoiDungBoot).unwrap();
            for da in [0u64, 25, 50, 75, 100] {
                c.tien_do_byte(da, 100).unwrap();
            }
        }
        let a = GiaiDoan::GhiNoiDungBoot.phan_tram_bat_dau();
        let b = GiaiDoan::GhiNoiDungBoot.phan_tram_ket_thuc();
        // 5 moc + 1 moc 'vao' = 6
        assert_eq!(g.ds.len(), 6, "{:?}", g.ds.iter().map(|t| t.phan_tram).collect::<Vec<_>>());
        assert!((g.ds[1].phan_tram - a).abs() < 0.01);
        assert!((g.ds[5].phan_tram - b).abs() < 0.01);
        // Byte phai co trong su kien.
        assert_eq!(g.ds[3].byte, Some((50, 100)));
    }

    /// Huỷ phải dừng **ngay** giai đoạn kế tiếp, báo đúng giai đoạn đã dừng.
    #[test]
    fn huy_dung_luong_va_bao_dung_giai_doan() {
        let mut g = GhiLai {
            huy_sau: Some(2),
            ..Default::default()
        };
        let mut c = Chay::moi(&mut g);
        c.vao(GiaiDoan::KiemTraThietBi).unwrap();
        c.vao(GiaiDoan::KhoaVolume).unwrap();
        let e = c.vao(GiaiDoan::DonSach).unwrap_err();
        assert!(matches!(e, WorkflowError::BiHuy(_)), "{e:?}");
    }

    /// Lỗi trong giai đoạn được gắn **đúng tên giai đoạn** — GUI hiện được.
    #[test]
    fn loi_gan_dung_giai_doan() {
        let mut g = GhiLai::default();
        let mut c = Chay::moi(&mut g);
        c.vao(GiaiDoan::DinhDangData).unwrap();
        let e = c
            .thu(|| -> Result<(), String> { Err("het cho".into()) })
            .unwrap_err();
        match e {
            WorkflowError::GiaiDoanThatBai { giai_doan, ly_do } => {
                assert_eq!(giai_doan, GiaiDoan::DinhDangData);
                assert!(ly_do.contains("het cho"));
            }
            other => panic!("{other:?}"),
        }
    }

    /// Tỉ lệ ngoài `[0,1]` bị kẹp, không làm tiến độ vượt 100 hay âm.
    #[test]
    fn ti_le_ngoai_dai_bi_kep() {
        let mut g = GhiLai::default();
        {
            let mut c = Chay::moi(&mut g);
            c.vao(GiaiDoan::GhiNoiDungBoot).unwrap();
            c.tien_do_trong(-5.0).unwrap();
            c.tien_do_trong(99.0).unwrap();
        }
        for t in &g.ds {
            assert!((0.0..=100.0).contains(&t.phan_tram), "{:?}", t.phan_tram);
        }
    }

    /// Nhãn hiển thị phải là **tiếng Anh** (plan: log/GUI tiếng Anh).
    #[test]
    fn nhan_hien_thi_la_tieng_anh() {
        for gd in [
            GiaiDoan::KiemTraThietBi,
            GiaiDoan::DinhDangData,
            GiaiDoan::GanKyTu,
        ] {
            let n = gd.nhan();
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
pub fn bao_dam_ky_tu(volume: &str) -> String {
    #[cfg(windows)]
    {
        crate::drivemount::dam_bao_ky_tu(volume, crate::drivemount::CHO_TOI_DA).to_string()
    }
    #[cfg(not(windows))]
    {
        let _ = volume;
        "not needed on this platform".to_string()
    }
}
