//! `device.rs` — **tầng QUYẾT ĐỊNH** trước khi ghi ra thiết bị thật.
//!
//! ## Vì sao tách khỏi tầng ghi
//!
//! Ghi ra `\\.\PhysicalDriveN` (Windows) hay `/dev/sdX` (Linux) cần quyền
//! Admin/sudo (`D4`) và **không thể test bằng đơn vị** — mỗi test sẽ phải cắm
//! một USB thật, và một test sai có thể **xoá đĩa hệ thống của máy đang chạy**.
//!
//! Nguyên tắc owner chốt (`AGENTS.md` mục 19 + yêu cầu trực tiếp): **tuyệt đối
//! không dùng máy DEV để tương tác phân vùng**. Vì vậy module này **chỉ quyết
//! định** — hàm thuần, không mở thiết bị, không gọi hệ điều hành. Tầng ghi sau
//! này chỉ được phép thực thi [`WritePlan`] mà module này đã cho qua.
//!
//! ## Hai chế độ ghi (kiến trúc đã chốt trong plan §OD-116)
//!
//! > **USB** — tạo **một** phân vùng FAT (không ghi ảnh toàn đĩa), copy các
//! > `.iso` giữ nguyên, cài GRUB2 + `grub.cfg` rẽ nhánh.
//! > **Ổ hệ thống** — **không format, không ghi đè** phân vùng nào; copy `.iso`
//! > + thêm **một** entry GRUB2 (ghi ké vào ESP có sẵn).
//!
//! Từ đó, [`Intent::WholeDevice`] (= ghi ảnh toàn đĩa, **xoá bảng phân vùng**)
//! và [`Intent::Sidecar`] (= ghi ké, **không** đụng phân vùng) là hai việc khác
//! hẳn nhau về mức rủi ro, và các từ chối dưới đây phản ánh đúng khác biệt đó.
//!
//! ## Vì sao từ chối, không phải cảnh báo
//!
//! Plan cho phép `.usb`? **Không** — bản `.usb` đã bị **loại khỏi kiến trúc**
//! (`OD-117`: nó là ảnh toàn đĩa, ghi ra là mất sạch dữ liệu người dùng, và
//! chỉ mang được **một** arch / một chế độ SB). Nhưng [`Intent::WholeDevice`]
//! **vẫn** là chế độ hợp lệ cho **USB gắn ngoài mới** — owner đã nói rõ: với USB
//! thì burn được toàn bộ, *nhưng phải hiện ít nhất 2 cảnh báo*.
//!
//! Ngược lại, với **đĩa hệ thống** thì burn toàn bộ là **sai kiến trúc**, không
//! phải "rủi ro cần cảnh báo" ⇒ [`Refusal::SystemDisk`] **cứng**, không có cờ
//! nào bỏ qua được. Đây là chỗ mã hoá luật "không ghi đè toàn bộ hệ thống".

/// Số cảnh báo tối thiểu phải xác nhận trước khi ghi toàn đĩa (owner: ≥ 2).
pub const MIN_CONFIRMATIONS_WHOLE_DEVICE: u8 = 2;

/// Một phân vùng đã có trên thiết bị đích.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Điểm gắn kết (`D:\`, `/mnt/x`). Rỗng ⇒ chưa gắn.
    pub mount: String,
    pub size_bytes: u64,
    /// Chỗ trống đo được trong volume (`CH-1301`); `0` = chưa đo thì dùng
    /// `size_bytes` làm xấp xỉ khi chọn (`free` ở các đường cũ vẫn nằm đây).
    pub free_bytes: u64,
    /// Offset byte của phân vùng trên đĩa — khoá nối type/active.
    pub offset: u64,
    /// Loại phân vùng theo type thật (ESP/BIOS Boot/...).
    pub kind: crate::assess::PartKind,
    /// Entry MBR có cờ active (`0x80`).
    pub active: bool,
    /// Chỉ số phân vùng 0-based (GPT entry/MBR slot); `u32::MAX` = chưa đo.
    /// `efibootmgr -p` cần số này + 1.
    pub index: u32,
}

impl Volume {
    /// Chỗ trống hiệu dụng để so với payload: ưu tiên số đo `free` thật.
    pub fn effective_free(&self) -> u64 {
        if self.free_bytes > 0 {
            self.free_bytes
        } else {
            self.size_bytes
        }
    }
}

/// **Selector ghi ké duy nhất** (`CH-1301`) — ba tầng trước đây chọn ba volume
/// khác nhau (đầu tiên đủ lớn / tổng lớn nhất / trống nhất).
///
/// Luật theo firmware đích + nền host:
///
/// * **Legacy BIOS**: ưu tiên volume trên phân vùng **active** (`0x80`, chỉ
///   MBR). Không có active nào **đã gắn** (Windows hiện đại: active là System
///   Reserved không letter) ⇒ rơi xuống mọi volume đã gắn, trống nhất thắng —
///   entry bootsector của BCD nạp thẳng từ volume chỉ định, không cần cờ
///   active (`CH-1309`, đo trên VM Win BIOS/MBR).
/// * **UEFI (Linux và Windows)**: volume trên phân vùng **ESP** (GPT ESP GUID /
///   MBR `0xEF`). Firmware UEFI chỉ đọc được FAT, nên chép EFI loader lên NTFS
///   (`C:`) rồi trỏ entry firmware vào đó sẽ hỏng (`0xc000007b`, đo ở `CH-1306`).
///   Windows enumerate phải tự mount ESP bằng type GPT để nó có mặt trong
///   `vols` (`CH-1307`); selector không còn nhánh "trống nhất" trên Windows.
pub fn pick_sidecar_volume(
    vols: &[Volume],
    firmware: crate::bootplan::Firmware,
) -> Option<&Volume> {
    let mounted: Vec<&Volume> = vols.iter().filter(|v| !v.mount.trim().is_empty()).collect();
    let cand: Vec<&Volume> = match firmware {
        crate::bootplan::Firmware::Bios => {
            // `CH-1309`: active đã gắn thắng tuyệt đối; không có cái nào đã
            // gắn thì mọi volume đã gắn đều là ứng viên (trống nhất thắng ở
            // bước `max_by_key` bên dưới).
            let actives: Vec<&Volume> = mounted.iter().filter(|v| v.active).copied().collect();
            if actives.is_empty() { mounted } else { actives }
        }
        crate::bootplan::Firmware::Uefi => mounted
            .into_iter()
            .filter(|v| v.kind == crate::assess::PartKind::Esp)
            .collect(),
    };
    cand.into_iter().max_by_key(|v| v.effective_free())
}

/// Thông tin thiết bị đích — do tầng liệt kê của hệ điều hành cung cấp.
///
/// `id` phải **ổn định** (GUID/signature của đĩa, hoặc `serial` của USB), vì nó
/// là thứ dùng để chống ghi nhầm thiết bị giữa lúc người dùng chọn và lúc ghi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Định danh ổn định: `Get-Disk .Guid`/`.Signature` (`ui/utils/helpers.py:2829`
    /// `_get_disk_id`) hoặc tương đương trên Linux.
    pub id: String,
    /// Đường dẫn thô để ghi: `\\.\PhysicalDriveN` hay `/dev/sdX`. **Không** ghi
    /// vào trường này trong test.
    pub path: String,
    pub size_bytes: u64,
    /// Gắn ngoài / tháo rời được (`Win32_DiskDrive.InterfaceType` = USB...).
    pub removable: bool,
    /// **Đĩa đang mang hệ điều hành đang chạy** (hoặc phân vùng boot).
    ///
    /// Đây là cờ **quan trọng nhất** trong cả module: mọi đường ghi toàn đĩa
    /// lên nó đều bị từ chối cứng.
    pub system_disk: bool,
    pub volumes: Vec<Volume>,
    /// Kích thước sector đo từ HĐH (`CH-1301`); `0` = chưa đo. Ghi toàn đĩa
    /// chỉ hỗ trợ 512 (toàn bộ LBA/GPT của `mediapipe` neo ở 512).
    pub sector_size: u64,
}

/// Người dùng muốn ghi kiểu gì.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// **Ghi ảnh toàn đĩa**: xoá bảng phân vùng, tạo phân vùng FAT mới.
    /// Chỉ hợp lệ cho thiết bị **tháo rời được**.
    WholeDevice,
    /// **Ghi ké lên ESP có sẵn**: copy `.iso` + thêm **một** entry boot.
    /// **Không** format, **không** đụng phân vùng nào.
    Sidecar,
}

/// Yêu cầu ghi, gồm cả trạng thái quyền và số lần người dùng đã xác nhận.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub device: Device,
    pub intent: Intent,
    /// Đã chạy với quyền Admin/sudo chưa (`D4`).
    pub is_admin: bool,
    /// Số cảnh báo người dùng đã **thực sự** xác nhận.
    pub confirmations: u8,
    /// Số byte sẽ ghi (ảnh media hoặc tổng `.iso` + overhead).
    pub payload_bytes: u64,
    /// **Chốt cứng bảo vệ máy đang chạy** (`OD-172`).
    ///
    /// `false` (mặc định ở MỌI đường GUI/CLI/API) ⇒ `Intent::Sidecar` **từ
    /// chối** khi đích là đĩa hệ thống. Chỉ bật khi người vận hành chủ động
    /// truyền tham số rõ ràng, và chỉ dùng trong máy ảo/lab.
    ///
    /// Lý do: ghi ké chép `.iso`/`grub.cfg` vào `C:\` của máy đang chạy là
    /// chạm vào đĩa mang HĐH hiện tại. Mặc định phải là **không**.
    pub allow_system_disk_sidecar: bool,
    /// `OD-174`: số giây menu boot chờ. `0` ⇒ dùng mặc định 3.
    pub boot_timeout_seconds: u32,
    /// `OD-176`: kiến trúc đích — quyết định entry trỏ `BOOTX64`/`BOOTIA32`/
    /// `BOOTAA64`. `None` ⇒ executor rơi về x86_64 (tương thích đường cũ).
    pub arch: Option<crate::TargetArch>,
    /// `OD-176`: firmware đích. `None` ⇒ UEFI (đường cũ). `Bios` trên
    /// `Intent::Sidecar` ⇒ entry **Real-mode Boot Sector** trên `{bootmgr}`.
    pub firmware: Option<crate::bootplan::Firmware>,
}

/// Lý do **từ chối**. Không có biến thể nào "vẫn đi tiếp được".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// `D4`: thiếu quyền Admin/sudo ⇒ **không đi tiếp, báo, thoát**.
    NotAdmin,
    /// Đích là **đĩa hệ thống** mà lại đòi ghi toàn đĩa ⇒ từ chối cứng.
    SystemDisk,
    /// Ghi toàn đĩa lên đĩa **cố định** (không tháo rời) — sẽ xoá dữ liệu người
    /// dùng và không có cách hoàn tác.
    NotRemovable,
    /// Chưa xác nhận đủ số cảnh báo bắt buộc.
    InsufficientConfirmations { need: u8, have: u8 },
    /// Không đủ chỗ.
    TooSmall { need: u64, have: u64 },
    /// Chế độ `Sidecar` cần **một** phân vùng đã gắn để ghi ké; không có.
    NoMountedVolume,
    /// **Chốt cứng** (`OD-172`): ghi ké lên đĩa **hệ thống đang chạy** khi chưa
    /// được cho phép tường minh. Mặc định ở mọi đường là từ chối — không ai
    /// được chạm boot/đĩa của máy Creator đang chạy.
    SystemDiskSidecarNotAllowed,
    /// `CH-1301`: ghi ké Legacy BIOS trên host **Linux** chưa có đường tạo boot
    /// entry (`efibootmgr` chỉ cho UEFI; đo cluster/FIEMAP chưa nối) — từ chối
    /// **trước khi chép file**, thay vì chép xong mới lỗi/không entry.
    LegacySidecarUnsupported,
    /// `CH-1301`: ghi toàn đĩa lên thiết bị sector khác 512 chưa được hỗ trợ.
    UnsupportedSectorSize { size: u64 },
}

impl core::fmt::Display for Refusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Refusal::NotAdmin => write!(
                f,
                "missing Admin/sudo rights — Creator must run elevated (D4), \
                 it will not fall back to another path"
            ),
            Refusal::SystemDisk => write!(
                f,
                "REFUSED: the target is the SYSTEM DISK but a WHOLE-DISK write was requested — \
                 this would erase the running OS. Use Sidecar mode."
            ),
            Refusal::NotRemovable => write!(
                f,
                "REFUSED: whole-disk write to a FIXED disk (non-removable) — \
                 this would erase user data, irreversibly"
            ),
            Refusal::InsufficientConfirmations { need, have } => {
                write!(f, "not enough confirmations: need {need}, confirmed {have}")
            }
            Refusal::TooSmall { need, have } => {
                write!(f, "not enough space: need {need} B, device has {have} B")
            }
            Refusal::NoMountedVolume => write!(
                f,
                "Sidecar mode needs a MOUNTED partition to write to; none found"
            ),
            Refusal::SystemDiskSidecarNotAllowed => write!(
                f,
                "REFUSED: sidecar write to the RUNNING SYSTEM DISK — allowed only when the operator passes --allow-system-disk-sidecar (VM/lab use only). No one may touch the Creator machine boot."
            ),
            Refusal::LegacySidecarUnsupported => write!(
                f,
                "REFUSED: a legacy BIOS sidecar boot entry is not supported on Linux yet (no ESP/BCD path; cluster mapping not implemented) — nothing was written"
            ),
            Refusal::UnsupportedSectorSize { size } => write!(
                f,
                "REFUSED: device sector size is {size} B — whole-device writing supports 512 B sectors only (nothing was written)"
            ),
        }
    }
}

impl Refusal {
    /// Nhãn **ổn định** cho JSON/GUI (`OD-014`). View HTTP dùng nhãn này làm
    /// khoá i18n; đừng đổi chuỗi mà không sửa cả hai phía.
    pub fn kind(&self) -> &'static str {
        match self {
            Refusal::NotAdmin => "not_admin",
            Refusal::SystemDisk => "system_disk",
            Refusal::NotRemovable => "not_removable",
            Refusal::InsufficientConfirmations { .. } => "insufficient_confirmations",
            Refusal::TooSmall { .. } => "too_small",
            Refusal::NoMountedVolume => "no_mounted_volume",
            Refusal::SystemDiskSidecarNotAllowed => "system_disk_sidecar_not_allowed",
            Refusal::LegacySidecarUnsupported => "legacy_sidecar_unsupported",
            Refusal::UnsupportedSectorSize { .. } => "unsupported_sector_size",
        }
    }
}

/// **Tiền đề cứng của `Intent::WholeDevice`** (`OD-014`), tách khỏi [`Device`] để
/// tầng liệt kê chỉ cần hai cờ bool của ảnh chụp (`assess::DeviceSnapshot`).
///
/// `None` = **đủ điều kiện** ghi toàn đĩa; `Some(refusal)` = từ chối cứng, không
/// cờ xác nhận nào bỏ qua được (khớp thứ tự kiểm trong [`plan_write`]).
pub fn format_precondition(system_disk: bool, removable: bool) -> Option<Refusal> {
    if system_disk {
        Some(Refusal::SystemDisk)
    } else if !removable {
        Some(Refusal::NotRemovable)
    } else {
        None
    }
}

/// Một bước trong kế hoạch ghi. Tầng ghi thực thi **theo đúng thứ tự** này.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Tạo **một** phân vùng FAT16 active trên thiết bị (chỉ `WholeDevice`).
    ///
    /// ⚠️ Không có bước "ghi ảnh toàn đĩa" đi kèm: kiến trúc đã chốt là tạo
    /// phân vùng rồi **COPY** file vào (`OD-116`), và ảnh `.usb` toàn đĩa đã bị
    /// loại (`OD-117`). Danh sách file do caller thêm bằng `CopyIso`.
    CreatePartitionFat16 { size_bytes: u64 },
    /// Thêm **một** entry boot trỏ tới GRUB2 (chỉ `Sidecar`).
    ///
    /// Vì sao chỉ `Sidecar`: trên USB, firmware tự dò `\EFI\BOOT\BOOTX64.EFI`
    /// nên **không** cần entry. Còn ghi ké lên ổ hệ thống thì **phải** thêm
    /// entry — nếu không, máy đó vẫn khởi động vào OS cũ, không bao giờ vào GRUB2.
    AddBootEntry,
}

/// Kế hoạch đã được cho qua. **Chỉ** giá trị này mới được đưa cho tầng ghi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritePlan {
    pub device_id: String,
    pub device_path: String,
    pub intent: Intent,
    pub steps: Vec<Step>,
    /// Cảnh báo phải hiện cho người dùng (giữ nguyên cả khi đã cho qua).
    pub warnings: Vec<String>,
    /// `OD-172`: cờ cho phép ghi ké lên đĩa hệ thống **của quyết định gốc**.
    /// Mang theo để lần kiểm lại trong `build_script` không tự bật lại chốt.
    pub allow_system_disk_sidecar: bool,
    /// `OD-174`: số giây menu boot chờ trước khi vào entry mặc định (Windows).
    /// Mặc định **3**; GUI cho người dùng chỉnh.
    pub boot_timeout_seconds: u32,
    /// `OD-176`: kiến trúc đích (mang từ `Request.arch`) — entry trỏ
    /// `BOOT<arch>.EFI`. `None` ⇒ executor rơi về x86_64.
    pub arch: Option<crate::TargetArch>,
    /// `OD-176`: firmware đích (mang từ `Request.firmware`). `None` ⇒ UEFI.
    pub firmware: Option<crate::bootplan::Firmware>,
}

/// Dung lượng tối thiểu cho chế độ `Sidecar` khi không đo được phân vùng.
/// ESP thật thường ≥ 100 MiB; cần chỗ cho `.iso` + cây module GRUB2.
const SIDECAR_MIN_FREE: u64 = 64 * 1024 * 1024;

/// **Cổng quyết định duy nhất.** Mọi đường ghi ra thiết bị phải đi qua đây.
///
/// Thứ tự kiểm là **cố định** và có lý do: quyền trước (không có quyền thì mọi
/// kết luận sau là vô nghĩa), rồi tới **đĩa hệ thống** (từ chối cứng, không cờ
/// nào bỏ qua), rồi tới tính tháo rời, rồi mới tới cảnh báo và dung lượng.
pub fn plan_write(req: &Request) -> Result<WritePlan, Refusal> {
    // --- 1. Quyền (D4) -------------------------------------------------
    // D4: Creator mặc định chạy Admin/sudo; thiếu quyền thì KHÔNG đi tiếp.
    // Cố ý kiểm TRƯỚC cả `SystemDisk`: nếu chưa có quyền thì không được phép
    // kết luận gì về thiết bị, và thông báo phải nói đúng lý do thật.
    if !req.is_admin {
        return Err(Refusal::NotAdmin);
    }

    let mut steps = Vec::new();
    let mut warnings = Vec::new();

    match req.intent {
        // ================= GHI TOÀN ĐĨA =================
        Intent::WholeDevice => {
            // --- 2. ĐĨA HỆ THỐNG ⇒ TỪ CHỐI CỨNG ------------------------
            // Không có tham số nào bỏ qua được nhánh này. Đây là chỗ mã hoá
            // yêu cầu owner: ghi toàn bộ lên ổ chứa root/ESP của hệ đang chạy
            // là **không được phép**, không phải "rủi ro cần cảnh báo".
            if req.device.system_disk {
                return Err(Refusal::SystemDisk);
            }
            // --- 3. Đĩa cố định ⇒ từ chối ------------------------------
            if !req.device.removable {
                return Err(Refusal::NotRemovable);
            }
            // --- 3b. Sector khác 512 ⇒ chưa hỗ trợ (`CH-1301`) ----------
            if req.device.sector_size != 0 && req.device.sector_size != 512 {
                return Err(Refusal::UnsupportedSectorSize {
                    size: req.device.sector_size,
                });
            }
            // --- 4. Cảnh báo bắt buộc (owner: ≥ 2) ---------------------
            if req.confirmations < MIN_CONFIRMATIONS_WHOLE_DEVICE {
                return Err(Refusal::InsufficientConfirmations {
                    need: MIN_CONFIRMATIONS_WHOLE_DEVICE,
                    have: req.confirmations,
                });
            }
            // --- 5. Dung lượng ----------------------------------------
            // Cần chỗ cho **dữ liệu sẽ chép lên phân vùng mới**; dữ liệu KHÔNG
            // được tràn ra ngoài thiết bị.
            if req.device.size_bytes < req.payload_bytes {
                return Err(Refusal::TooSmall {
                    need: req.payload_bytes,
                    have: req.device.size_bytes,
                });
            }

            warnings.push(format!(
                "CREATE A NEW PARTITION on {} ({} B): the old partition table will be DELETED and \
                 all data on the device is lost forever.",
                req.device.path, req.device.size_bytes
            ));
            warnings.push(format!(
                "Confirmed {} warning(s) (minimum {}). Double-check this is the \
                 target device — id {}.",
                req.confirmations, MIN_CONFIRMATIONS_WHOLE_DEVICE, req.device.id
            ));

            // ⚠️ GHI CHU KIEN TRUC (sua o `OD-129`): nhanh nay **KHONG** ghi anh
            // toan dia. Kien truc da chot (plan §OD-116) la: USB = tao **MOT**
            // phan vung FAT roi **COPY** cac `.iso` giu nguyen vao do, GRUB2
            // loopback chung. Anh `.usb` toan dia da bi **loai khoi kien truc**
            // (`OD-117`: no la anh toan dia, ghi ra la mat sach du lieu, va chi
            // mang duoc MOT arch / MOT che do SB).
            //
            // Ban dau `plan_write` sinh `Step::WriteImage` — **sai**. Da sua:
            // chi tao phan vung, roi chep file (buoc `CopyIso` them boi caller
            // qua `Step::CopyIso` khi biet danh sach `.iso`).
            steps.push(Step::CreatePartitionFat16 {
                size_bytes: req.device.size_bytes,
            });
        }

        // ================= GHI KÉ (SIDECAR) =================
        Intent::Sidecar => {
            // Ở chế độ này, ghi lên **đĩa hệ thống là HỢP LỆ về mặt kỹ thuật**
            // (`OD-128`: copy `.iso` + thêm entry GRUB2 vào ESP có sẵn), NHƯNG
            // `OD-172` đặt chốt cứng: mặc định **từ chối** khi đích là đĩa hệ
            // thống đang chạy. Không ai được chạm boot/đĩa của máy Creator
            // đang chạy; chỉ bật bằng cờ tường minh (dùng trong máy ảo/lab).
            //
            // Mọi bước ghi đều **không** đụng bảng phân vùng: không có
            // `FormatFat16`, không có `WriteImage`.
            if req.device.system_disk && !req.allow_system_disk_sidecar {
                return Err(Refusal::SystemDiskSidecarNotAllowed);
            }

            // Legacy BIOS trên Linux: chưa có đường boot entry (`CH-1301`) —
            // từ chối TRƯỚC khi chép file, không im lặng bỏ qua entry.
            let firmware = req.firmware.unwrap_or(crate::bootplan::Firmware::Uefi);
            if cfg!(target_os = "linux") && firmware == crate::bootplan::Firmware::Bios {
                return Err(Refusal::LegacySidecarUnsupported);
            }
            // --- Cần đúng volume ghi ké theo selector duy nhất ----------
            let Some(vol) = pick_sidecar_volume(&req.device.volumes, firmware) else {
                return Err(Refusal::NoMountedVolume);
            };
            let need = req.payload_bytes.max(SIDECAR_MIN_FREE);
            if vol.effective_free() < need {
                return Err(Refusal::TooSmall {
                    need,
                    have: vol.effective_free(),
                });
            }

            warnings.push(format!(
                "SIDECAR write (no format) to {} at {}. No partition is \
                 overwritten.",
                req.device.path, vol.mount
            ));
            if req.device.system_disk {
                warnings.push(
                    "Target is the SYSTEM DISK: add ONE boot entry and copy the .iso only. \
                     No format, no partition deletion — exactly as designed."
                        .to_string(),
                );
            }

            // KHONG sinh buoc chep file o day: `Step` mo ta thao tac tren DIA
            // (tao phan vung, them entry). Noi dung media (`.iso`, cay GRUB2)
            // do caller cap qua `writer::build_script(.., files)`. Neu nhung
            // `bytes` vao `Step` thi `plan_write` goi lai luc ghi se ra buoc
            // khac (vi payload luc do la tong file that) => so sanh ke hoach
            // bao "thiet bi da doi" mot cach SAI (loi da mac).
            steps.push(Step::AddBootEntry);
        }
    }

    Ok(WritePlan {
        device_id: req.device.id.clone(),
        device_path: req.device.path.clone(),
        intent: req.intent,
        steps,
        warnings,
        allow_system_disk_sidecar: req.allow_system_disk_sidecar,
        boot_timeout_seconds: req.boot_timeout_seconds,
        arch: req.arch,
        firmware: req.firmware,
    })
}

/// Kiểm **định danh chưa đổi** giữa lúc người dùng chọn thiết bị và lúc ghi.
///
/// Vì sao cần: trên Windows, `\\.\PhysicalDriveN` **đánh số lại** khi cắm/rút
/// thiết bị. Người dùng chọn "PhysicalDrive2", rồi rút một USB khác ⇒ số 2 giờ
/// là **thiết bị khác**. Ghi thẳng theo số là ghi nhầm đĩa — đúng loại tai nạn
/// mà quy tắc owner muốn chặn.
///
/// Trả `Err` kèm định danh thực để người dùng đối chiếu.
pub fn verify_identity(expected_id: &str, now: &Device) -> Result<(), String> {
    if expected_id.is_empty() {
        return Err("expected device identity is empty — cannot confirm".into());
    }
    if now.id != expected_id {
        return Err(format!(
            "DEVICE CHANGED: expected {expected_id}, now {}. \
             Stopping — nothing written.",
            now.id
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb() -> Device {
        Device { sector_size: 0, 
            id: "USB-8C4A-11".into(),
            path: r"\\.\PhysicalDrive2".into(),
            size_bytes: 32 * 1024 * 1024 * 1024,
            removable: true,
            system_disk: false,
            // `CH-1307`: sidecar UEFI ghi len ESP (FAT), khong phai BasicData.
            volumes: vec![Volume { free_bytes: 0, offset: 0, kind: crate::assess::PartKind::Esp, active: false, index: u32::MAX,
                mount: "E:\\".into(),
                size_bytes: 30 * 1024 * 1024 * 1024,
            }],
        }
    }

    fn system_disk() -> Device {
        Device { sector_size: 0,
            id: "5E201125".into(),
            path: r"\\.\PhysicalDrive0".into(),
            size_bytes: 512 * 1024 * 1024 * 1024,
            removable: false,
            system_disk: true,
            volumes: vec![Volume { free_bytes: 0, offset: 0, kind: crate::assess::PartKind::Esp, active: false, index: u32::MAX,
                mount: "S:\\".into(),
                size_bytes: 400 * 1024 * 1024 * 1024,
            }],
        }
    }

    /// `OD-172`: de test duong Sidecar tren dia he thong phai bat co TUONG MINH
    /// (mo phong `--allow-system-disk-sidecar`, chi dung trong may ao/lab).
    fn req_sidecar_cho_phep(device: Device) -> Request {
        let mut r = req(device, Intent::Sidecar);
        r.allow_system_disk_sidecar = true;
        r
    }

    fn req(device: Device, intent: Intent) -> Request {
        Request {
            device,
            intent,
            allow_system_disk_sidecar: false,
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
            is_admin: true,
            confirmations: 2,
            payload_bytes: 100 * 1024 * 1024,
        }
    }

    // ---------- D4: quyền ----------

    #[test]
    fn no_admin_is_refused_before_anything_else() {
        let mut r = req(usb(), Intent::WholeDevice);
        r.is_admin = false;
        assert_eq!(plan_write(&r), Err(Refusal::NotAdmin));
    }

    /// Thiếu quyền phải báo ĐÚNG lý do quyền, kể cả khi thiết bị cũng xấu.
    /// Nếu không, người dùng sửa quyền xong lại gặp lỗi khác và tưởng Creator
    /// hỏng.
    #[test]
    fn no_admin_wins_over_system_disk_diagnosis() {
        let mut r = req(system_disk(), Intent::WholeDevice);
        r.is_admin = false;
        assert_eq!(plan_write(&r), Err(Refusal::NotAdmin));
    }

    // ---------- Bất biến quan trọng nhất ----------

    /// Đây là bất biến trung tâm: ghi toàn bộ lên đĩa hệ thống ⇒ TỪ CHỐI,
    /// bất kể đã xác nhận bao nhiêu lần.
    #[test]
    fn whole_device_on_system_disk_is_refused_at_any_confirmation() {
        for c in [0u8, 2, 5, 255] {
            let mut r = req(system_disk(), Intent::WholeDevice);
            r.confirmations = c;
            assert_eq!(
                plan_write(&r),
                Err(Refusal::SystemDisk),
                "xac nhan {c} lan van phai tu choi"
            );
        }
    }

    #[test]
    fn whole_device_on_fixed_non_system_disk_is_refused() {
        let mut d = usb();
        d.removable = false;
        assert_eq!(
            plan_write(&req(d, Intent::WholeDevice)),
            Err(Refusal::NotRemovable)
        );
    }

    #[test]
    fn whole_device_needs_two_confirmations() {
        for have in [0u8, 1] {
            let mut r = req(usb(), Intent::WholeDevice);
            r.confirmations = have;
            assert_eq!(
                plan_write(&r),
                Err(Refusal::InsufficientConfirmations { need: 2, have })
            );
        }
        let mut r = req(usb(), Intent::WholeDevice);
        r.confirmations = 2;
        assert!(plan_write(&r).is_ok(), "2 lan xac nhan phai du");
    }

    #[test]
    fn whole_device_happy_path_has_both_warnings_and_ordered_steps() {
        let p = plan_write(&req(usb(), Intent::WholeDevice)).expect("phai cho qua");
        // CHI mot buoc: tao phan vung. Khong con buoc ghi anh toan dia — kien
        // truc la tao phan vung roi COPY file vao (`OD-116`/`OD-117`).
        assert_eq!(p.steps.len(), 1, "steps={:?}", p.steps);
        assert!(matches!(p.steps[0], Step::CreatePartitionFat16 { .. }));
        assert!(
            !p.steps.iter().any(|s| matches!(s, Step::AddBootEntry)),
            "WholeDevice khong can boot entry (firmware tu do)"
        );
        assert!(
            p.warnings.len() >= 2,
            "owner doi >= 2 canh bao: {:?}",
            p.warnings
        );
        assert!(p.warnings.iter().any(|w| w.contains("DELETED")));
    }

    #[test]
    fn whole_device_refuses_when_payload_exceeds_device() {
        let mut r = req(usb(), Intent::WholeDevice);
        r.payload_bytes = r.device.size_bytes + 1;
        assert!(matches!(plan_write(&r), Err(Refusal::TooSmall { .. })));
    }

    // ---------- Sidecar: ghi ké, không đụng phân vùng ----------

    /// Mặt còn lại của bất biến: ổ hệ thống **được phép** ghi ké. Không có
    /// nhánh này thì tính năng "cài lên C: mà không mất hệ điều hành" vô nghĩa.
    #[test]
    fn sidecar_is_allowed_on_system_disk() {
        let p =
            plan_write(&req_sidecar_cho_phep(system_disk())).expect("phai cho qua khi da bat co");
        assert_eq!(p.intent, Intent::Sidecar);
    }

    /// Sidecar **không bao giờ** được chứa bước sinh phân vùng hay ghi ảnh —
    /// đó là toàn bộ điểm khác biệt so với `WholeDevice`.
    #[test]
    fn sidecar_never_contains_partition_steps() {
        for d in [usb(), system_disk()] {
            let r = if d.system_disk {
                req_sidecar_cho_phep(d)
            } else {
                req(d, Intent::Sidecar)
            };
            let p = plan_write(&r).expect("phai cho qua");
            for s in &p.steps {
                assert!(
                    !matches!(s, Step::CreatePartitionFat16 { .. }),
                    "Sidecar KHONG duoc tao phan vung: {s:?}"
                );
            }
            assert!(p.steps.iter().any(|s| matches!(s, Step::AddBootEntry)));
        }
    }

    #[test]
    fn sidecar_needs_a_mounted_volume() {
        let mut d = system_disk();
        d.volumes = vec![Volume { free_bytes: 0, offset: 0, kind: crate::assess::PartKind::Unknown, active: false, index: u32::MAX, 
            mount: String::new(),
            size_bytes: 999 * 1024 * 1024,
        }];
        assert_eq!(
            plan_write(&req_sidecar_cho_phep(d)),
            Err(Refusal::NoMountedVolume)
        );
    }

    #[test]
    fn sidecar_needs_admin_too() {
        let mut r = req_sidecar_cho_phep(system_disk());
        r.is_admin = false;
        assert_eq!(plan_write(&r), Err(Refusal::NotAdmin));
    }

    #[test]
    fn sidecar_refuses_when_volume_too_small() {
        let mut d = system_disk();
        d.volumes = vec![Volume { free_bytes: 0, offset: 0, kind: crate::assess::PartKind::Esp, active: false, index: u32::MAX,
            mount: "S:\\".into(),
            size_bytes: 1024 * 1024,
        }];
        // `CH-1301`: volume co gan nhung khong du cho (payload/nguong 64 MiB)
        // la `TooSmall` — phan biet ro voi "khong co volume nao khop quy tac".
        assert!(matches!(
            plan_write(&req_sidecar_cho_phep(d)),
            Err(Refusal::TooSmall { .. })
        ));
    }

    #[test]
    fn sidecar_warns_extra_when_target_is_system_disk() {
        let p =
            plan_write(&req_sidecar_cho_phep(system_disk())).expect("phai cho qua khi da bat co");
        assert!(
            p.warnings.iter().any(|w| w.contains("SYSTEM DISK")),
            "phai noi ro dich la dia he thong: {:?}",
            p.warnings
        );
    }

    // ---------- Định danh thiết bị ----------

    /// Đây là bất biến chống tai nạn thật: Windows đánh số lại
    /// `PhysicalDriveN`, nên số thứ tự **không** định danh được thiết bị.
    #[test]
    fn identity_change_is_caught_even_when_number_matches() {
        let chosen = usb();
        let mut now = usb();
        now.id = "USB-KHAC-99".into();
        // Cùng đường dẫn `PhysicalDrive2` nhưng khác thiết bị.
        assert_eq!(now.path, chosen.path);
        let e = verify_identity(&chosen.id, &now).expect_err("phai phat hien");
        assert!(e.contains("DEVICE CHANGED"), "{e}");
    }

    #[test]
    fn identity_same_is_ok() {
        assert!(verify_identity("USB-8C4A-11", &usb()).is_ok());
    }

    #[test]
    fn empty_expected_identity_is_refused() {
        // Không có định danh ⇒ không xác nhận được ⇒ dừng, không đoán.
        assert!(verify_identity("", &usb()).is_err());
    }

    // ---------- Tiền đề cứng cho WholeDevice (OD-014) ----------

    #[test]
    fn format_precondition_matches_whole_device_rules() {
        // Đĩa hệ thống luôn bị từ chối, dù tháo rời được hay không.
        assert_eq!(format_precondition(true, true), Some(Refusal::SystemDisk));
        assert_eq!(format_precondition(true, false), Some(Refusal::SystemDisk));
        // Đĩa cố định (không hệ thống) ⇒ từ chối vì không tháo rời.
        assert_eq!(
            format_precondition(false, false),
            Some(Refusal::NotRemovable)
        );
        // USB tháo rời, không phải hệ thống ⇒ đủ điều kiện.
        assert_eq!(format_precondition(false, true), None);
    }

    #[test]
    fn refusal_kinds_are_stable() {
        assert_eq!(Refusal::NotAdmin.kind(), "not_admin");
        assert_eq!(Refusal::SystemDisk.kind(), "system_disk");
        assert_eq!(Refusal::NotRemovable.kind(), "not_removable");
        assert_eq!(
            Refusal::InsufficientConfirmations { need: 2, have: 1 }.kind(),
            "insufficient_confirmations"
        );
        assert_eq!(Refusal::TooSmall { need: 1, have: 0 }.kind(), "too_small");
        assert_eq!(Refusal::NoMountedVolume.kind(), "no_mounted_volume");
    }

    // ---------- Thông điệp ----------

    #[test]
    fn system_disk_refusal_names_the_consequence() {
        let e = Refusal::SystemDisk.to_string();
        assert!(e.contains("SYSTEM DISK"), "{e}");
        assert!(e.contains("Sidecar"), "phai chi duong dung: {e}");
    }

    /// `CH-1301`: selector chon volume active cho BIOS ke ca khi volume
    /// khac TRONG hon — dung luong khong bao gio quyet dinh ghi ke.
    #[test]
    fn pick_sidecar_bios_chon_active_khong_phai_trong_nhat() {
        use crate::assess::PartKind;
        let big = Volume {
            mount: "D:\\".into(),
            size_bytes: 500_000_000,
            free_bytes: 500_000_000,
            offset: 0,
            kind: PartKind::BasicData,
            active: false,
            index: 0,
        };
        let act = Volume {
            mount: "C:\\".into(),
            size_bytes: 100_000_000,
            free_bytes: 100_000_000,
            offset: 1_048_576,
            kind: PartKind::BasicData,
            active: true,
            index: 1,
        };
        let vols = vec![big, act];
        let got = super::pick_sidecar_volume(&vols, crate::bootplan::Firmware::Bios).unwrap();
        assert_eq!(got.mount, "C:\\", "BIOS phai chon phan vung active");
    }

    /// `CH-1309`: khong co active da gan (GPT, hoac Windows hien dai voi
    /// System Reserved khong letter) => BIOS roi xuong volume da gan con
    /// trong nhat, khong con tu choi nhu `CH-1301` truoc day.
    #[test]
    fn pick_sidecar_bios_gpt_khong_co_active() {
        use crate::assess::PartKind;
        let vols = vec![Volume {
            mount: "C:\\".into(),
            size_bytes: 500_000_000,
            free_bytes: 500_000_000,
            offset: 0,
            kind: PartKind::Esp,
            active: false,
            index: 0,
        }];
        let got = super::pick_sidecar_volume(&vols, crate::bootplan::Firmware::Bios).unwrap();
        assert_eq!(got.mount, "C:\\", "khong co active da gan => chon volume da gan");
    }

    /// `CH-1307`: UEFI phai chon **ESP** trên moi nen, ke ca Windows — volume
    /// BasicData (C: NTFS) dung luong lon hon van bi bo qua vi firmware UEFI
    /// khong doc duoc NTFS.
    #[test]
    fn pick_sidecar_uefi_always_requires_esp() {
        use crate::assess::PartKind;
        let vols = vec![
            Volume {
                mount: "C:\\".into(),
                size_bytes: 900_000_000,
                free_bytes: 900_000_000,
                offset: 1_048_576,
                kind: PartKind::BasicData,
                active: false,
                index: 1,
            },
            Volume {
                mount: "S:\\".into(),
                size_bytes: 100_000_000,
                free_bytes: 80_000_000,
                offset: 2_097_152,
                kind: PartKind::Esp,
                active: false,
                index: 0,
            },
        ];
        let got =
            super::pick_sidecar_volume(&vols, crate::bootplan::Firmware::Uefi).unwrap();
        assert_eq!(got.mount, "S:\\", "UEFI phai chon ESP, khong chon NTFS lon hon");
        // `CH-1309`: BIOS khong co active da gan => fallback volume da gan
        // trong nhat (C: 900MB), khong con None nhu truoc.
        let got_bios =
            super::pick_sidecar_volume(&vols, crate::bootplan::Firmware::Bios).unwrap();
        assert_eq!(got_bios.mount, "C:\\");
    }

    /// `CH-1301`: dia sector 4K bi tu choi ghi toan dia truoc khi ghi byte nao.
    #[test]
    fn whole_device_sector_4k_bi_tu_choi() {
        let mut d = usb();
        d.sector_size = 4096;
        let r = req(d, Intent::WholeDevice);
        assert_eq!(
            plan_write(&r).unwrap_err(),
            Refusal::UnsupportedSectorSize { size: 4096 }
        );
    }

    #[test]
    fn missing_confirmation_message_counts_correctly() {
        let mut r = req(usb(), Intent::WholeDevice);
        r.confirmations = 1;
        let e = plan_write(&r).unwrap_err().to_string();
        assert!(e.contains("need 2"), "{e}");
        assert!(e.contains("confirmed 1"), "{e}");
    }
}
