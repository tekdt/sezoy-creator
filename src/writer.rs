//! `writer.rs` — biến [`WritePlan`] đã được cho qua thành **lệnh ghi cụ thể**.
//!
//! ## Phạm vi: phần THUẦN
//!
//! Module này **không** chạy lệnh nào. Nó chỉ *dựng* lệnh và *kiểm lại* lần
//! cuối. Việc thực thi nằm ở tầng trên (cần Admin, và phải test trên VM — xem
//! `AGENTS.md` mục 19: **tuyệt đối không dùng máy DEV để tương tác phân vùng**).
//!
//! Nhờ tách như vậy, toàn bộ phần dễ sai (thứ tự bước, kiểm đĩa hệ thống, xác
//! minh định danh) **test được không cần quyền, không cần cắm USB**.
//!
//! ## Vì sao phải kiểm LẠI ở đây, khi `device::plan_write` đã kiểm rồi
//!
//! `plan_write` chạy lúc người dùng **chọn** thiết bị. `build_script` chạy lúc
//! **sắp ghi**. Giữa hai thời điểm đó, trên Windows, `\\.\PhysicalDriveN` có
//! thể **đánh số lại** vì ai đó cắm/rút thiết bị. Nghĩa là cái đã được cho qua
//! và cái sắp bị ghi có thể là **hai thiết bị khác nhau**.
//!
//! Vì vậy cửa vào của module này bắt buộc có [`Device`] **đọc lại tại thời điểm
//! ghi**, và gọi [`device::verify_identity`] trước khi dựng lệnh. Ngoài ra nó
//! kiểm lại `intent` + `system_disk` một lần nữa — **kiểm lại không bao giờ là
//! thừa với thao tác phá huỷ**, và đây là chốt chặn cuối cùng trước đĩa.
//!
//! ## Ba đường code khác nhau (plan §OD-107 PHẦN E)
//!
//! | Nền | Công cụ | Ghi chú |
//! |---|---|---|
//! | Phân vùng + nội dung | **`gptman` + `fatfs` (thuần Rust)** | ghi qua offset, **KHÔNG gán ký tự ổ đĩa** |
//! | Boot entry UEFI (Linux) | `efibootmgr` | ghi biến NVRAM qua `efivarfs` |
//! | Boot entry UEFI (Windows) | `bcdedit` | **chưa chạy đúng** — xem `OD-104` §7 |
//! | BIOS legacy | `grub-install` | **cấm** trên máy DEV (`OD-118`) |
//!
//! ⚠️ **Bản cũ dùng `diskpart` + `assign letter=X`** — đã bỏ (2026-11-27,
//! `OD-147`). Yêu cầu owner là **bắt buộc**: không gán ký tự ổ đĩa lên phân vùng
//! mới. Xem `WriteAction::TaoPhanVungRoiGhi` để biết vì sao.
//!
//! Phần **tạo phân vùng + ghi nội dung** giờ **không phụ thuộc nền** (thuần
//! Rust). Chỉ **boot entry** mới cần nhánh nền, và nhánh đó nằm ở `executor`.

use crate::device::{self, Device, Intent, Refusal, Step, WritePlan};

/// Một bước ghi **có kiểu**, không phải chuỗi lệnh.
///
/// Vì sao có kiểu chứ không phải `Vec<String>`: tầng thực thi phải *diễn giải*
/// bước (tạo bảng phân vùng, chép byte, thêm boot entry). Nếu để dạng chuỗi thì
/// tầng thực thi phải **phân tích cú pháp chuỗi do chính mình vừa sinh** — vừa
/// thừa vừa dễ sai. Kiểu dữ liệu cũng khiến "bước không hợp lệ ở chế độ này"
/// thành lỗi **biên dịch**, không phải lỗi lúc chạy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteAction {
    /// Tạo bảng phân vùng GPT + **một** phân vùng, rồi ghi nội dung vào phân
    /// vùng đó — **thuần Rust**, KHÔNG gọi công cụ ngoài.
    ///
    /// ## Vì sao thay `Diskpart` (2026-11-27, `OD-147`/`OD-149`)
    ///
    /// Bản cũ dựng script `diskpart` rồi gán **ký tự ổ** để chép file vào. Owner
    /// chốt yêu cầu **bắt buộc**: *"không set ký tự ổ đĩa mà vẫn xử lý được mới
    /// là chuyên nghiệp"*. Ba lý do kỹ thuật, không chỉ thẩm mỹ:
    ///
    /// 1. **Chiếm chữ cái ổ của máy người dùng.** Không gian tên `A:`..`Z:` là
    ///    tài nguyên chung; người dùng có thể đã dùng hết ⇒ phải đi dò chữ cái
    ///    trống, và mỗi lần dò là một lần đua với tiến trình khác.
    /// 2. **Khoảng đua thật.** `assign` trả về **trước khi** volume sẵn sàng
    ///    ghi ⇒ phải chờ/đoán. Đường mới ghi **thẳng qua offset byte** của phân
    ///    vùng, không có trạng thái trung gian nào để đua.
    /// 3. **Không kiểm soát được byte.** `diskpart` nhận lệnh dạng văn bản, ta
    ///    chỉ thấy kết quả cuối. Đường mới ghi từng sector bằng thư viện đã đo
    ///    (`gptman` 3.1.1 + `fatfs` 0.3.6), và **kiểm lại được** bằng so sha256.
    ///
    /// ⚠️ Bước này **chứa cả việc chép nội dung** (không tách `CopyFile` riêng)
    /// vì ghi qua offset **không cần điểm gắn kết** — đó chính là điểm mạnh.
    /// Nội dung do tầng trên đưa vào lúc `execute`, không nằm trong `WritePlan`
    /// (giữ `WritePlan` thuần mô tả thao tác trên **đĩa**).
    TaoPhanVungRoiGhi { partition_bytes: u64 },
    /// Thêm một entry boot UEFI trỏ tới GRUB2.
    ///
    /// Kênh ghi **phụ thuộc nền** (xem `boot_entry` trong `executor`):
    /// * **Linux** → `efibootmgr` (ghi thẳng biến NVRAM qua `efivarfs`).
    /// * **Windows** → chưa có `bcdedit` chạy đúng (`OD-104` §7).
    ///
    /// Và **chỉ cần cho ổ hệ thống**: trên USB, firmware tự dò
    /// `\EFI\BOOT\BOOTX64.EFI` (`OD-148` đo trên OVMF x86_64: tự nạp, NVRAM mới,
    /// không boot entry). Ghi ké lên ổ hệ thống thì **bắt buộc** có entry, nếu
    /// không máy vẫn khởi động vào OS cũ.
    BootEntry {
        disk_number: u32,
        path: String,
        /// Số giây menu boot chờ (`bcdedit /timeout`). Mặc định 3 — đủ để chọn
        /// entry Creator khi Windows hỏng, không bắt chờ lâu (`OD-174`).
        timeout_seconds: u32,
        /// Đường dẫn EFI mà entry trỏ tới, đã chọn theo **kiến trúc đích**
        /// (`OD-176`): `\EFI\BOOT\BOOTX64.EFI` cho x86_64, `BOOTIA32.EFI` cho
        /// i386, `BOOTAA64.EFI` cho arm64. Rỗng ⇒ executor rơi về x86_64
        /// (tương thích với `WriteAction` cũ dựng tay trong test).
        efi_path: String,
        /// Firmware của máy đích (`OD-176` Legacy). `Uefi` ⇒ entry firmware
        /// `{fwbootmgr}` như `OD-174`/`OD-175`. `Bios` ⇒ entry **Real-mode Boot
        /// Sector** trên `{bootmgr}` (`bcdedit /create /application bootsector`),
        /// trỏ **file boot sector** trên phân vùng active thay cho file EFI.
        /// Đo thật trong VM Win10 x32: `bootmgr` BIOS chainload raw 512 byte,
        /// `DL=0x80`, INT 13h ext có (`LEGACY_DESIGN.md`).
        firmware: crate::bootplan::Firmware,
        /// Đường dẫn **file boot sector** trên volume đích — chỉ dùng khi
        /// `firmware == Bios`. Kèm theo `efi_path` (đường file EFI của GRUB)
        /// như dữ liệu để build ghi ra file boot sector.
        bootsector_path: String,
        /// Số thứ tự (1-based) của phân vùng ESP trên đĩa — chỉ kênh Linux
        /// (`efibootmgr -p`, `CH-1301`). Trước đây hardcode `1`, sai khi ESP
        /// không đứng đầu bảng (MSR/recovery/BIOS Boot ở trước). `0` ⇒ Windows.
        partition: u32,
    },
    /// **Ghi ké** nội dung media vào một volume **đã gắn** (`OD-171`, owner
    /// chốt hướng A).
    ///
    /// Khác `TaoPhanVungRoiGhi` ở đúng chỗ quan trọng: **không đụng bảng phân
    /// vùng**, không format, không ghi sector 0. Chỉ tạo cây thư mục dưới điểm
    /// gắn rồi chép file vào — nên đây là thao tác duy nhất được phép trên đĩa
    /// hệ thống (`device::Intent::Sidecar`).
    ///
    /// `mount` là điểm gắn (`C:\`, `/boot/efi`) do `plan_write` chọn từ volume
    /// đã đánh giá — tầng này **không** tự chọn volume.
    GhiKe { mount: String },
}

/// Lệnh ghi đã dựng xong, chưa chạy.
///
/// `pre` / `post` tách nhau để tầng thực thi log rõ ranh giới: `post` (chép
/// file + boot entry) chỉ chạy **sau khi** `pre` (tạo phân vùng/format) thành
/// công.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteScript {
    /// Định danh thiết bị **đã xác minh** tại thời điểm dựng lệnh.
    pub device_id: String,
    /// Đường dẫn thô sẽ ghi.
    pub device_path: String,
    pub intent: Intent,
    /// Bước trên **đĩa**: tạo phân vùng. Rỗng với `Sidecar`.
    pub pre: Vec<WriteAction>,
    /// Bước **chép dữ liệu** + boot entry. Rỗng về mặt logic nếu không có file.
    pub post: Vec<WriteAction>,
    /// Tổng byte sẽ chép — để tầng thực thi báo tiến độ và kiểm dung lượng.
    pub payload_bytes: u64,
    /// Cảnh báo phải hiện cho người dùng trước khi chạy.
    pub warnings: Vec<String>,
}

/// Suy số đĩa vật lý từ `\\.\PhysicalDriveN`. `None` khi không khớp dạng.
pub fn physical_drive_number(path: &str) -> Option<u32> {
    let tail = path.strip_prefix(r"\\.\PhysicalDrive")?;
    tail.parse::<u32>().ok()
}

/// Lý do **không dựng được** lệnh ghi. Gồm cả lý do tới từ `device`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// `device::plan_write` từ chối (quyền, đĩa hệ thống, dung lượng...).
    Refused(Refusal),
    /// Định danh thiết bị đã đổi giữa lúc chọn và lúc ghi.
    IdentityChanged(String),
    /// Kế hoạch có bước mà tầng này chưa hỗ trợ — dừng thay vì bỏ qua im lặng.
    UnsupportedStep(Step),
    /// Nền/kịch bản chưa có đường code (ví dụ ghi trên Linux).
    Unsupported(&'static str),
}

impl core::fmt::Display for WriteError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            WriteError::Refused(r) => write!(f, "{r}"),
            WriteError::IdentityChanged(m) => write!(f, "{m}"),
            WriteError::UnsupportedStep(s) => {
                write!(f, "step not supported: {s:?} — stopping, not skipping")
            }
            WriteError::Unsupported(m) => write!(f, "unsupported: {m}"),
        }
    }
}

/// Dựng lệnh ghi từ kế hoạch đã cho qua.
///
/// `plan` là kết quả của [`device::plan_write`] **lúc người dùng chọn**.
/// `now` là [`Device`] **đọc lại ngay trước khi ghi** — dùng để xác minh định
/// danh. Truyền `now` là **bắt buộc**, không có biến thể "bỏ qua kiểm".
///
/// `files` là danh sách `(tên, số byte)` sẽ ghi lên phân vùng đích. Phải truyền
/// vào vì bản thân [`WritePlan`] chỉ mô tả thao tác trên **đĩa** (tạo phân vùng,
/// thêm entry) — nó không biết nội dung media. Tổng `files` được dùng để **kiểm
/// dung lượng lại lần hai**.
///
/// ## Không còn tham số `mount` (2026-11-27)
///
/// Bản cũ nhận `mount` (`E:\`) để `diskpart assign` và chép file vào. Đường mới
/// ghi **qua offset byte** của phân vùng nên **không cần** điểm gắn kết — đó
/// chính là yêu cầu owner. Bỏ tham số này khiến "quên gán chữ cái" trở thành
/// **lỗi biên dịch**, không phải lỗi lúc chạy.
pub fn build_script(
    plan: &WritePlan,
    now: &Device,
    files: &[(String, u64)],
) -> Result<WriteScript, WriteError> {
    if files.is_empty() {
        return Err(WriteError::Unsupported("no file to write"));
    }
    let payload_bytes: u64 = files.iter().map(|(_, b)| *b).sum();

    // --- 1. Xác minh thiết bị CHƯA ĐỔI ---------------------------------
    device::verify_identity(&plan.device_id, now).map_err(WriteError::IdentityChanged)?;

    // --- 2. Kiểm LẠI chốt chặn cuối trước khi chạm đĩa -----------------
    // Không tin `plan` chỉ vì nó đã qua một lần. `plan_write` gọi lại ở đây
    // với `now` — nếu `now` là đĩa hệ thống mà ý định là ghi toàn bộ, hàm này
    // từ chối, đúng như lần đầu.
    let rep = crate::device::plan_write(&crate::device::Request {
        device: now.clone(),
        intent: plan.intent,
        // Quyền đã được xác nhận ở tầng gọi (`plan_write` gốc); ở đây ta chỉ
        // cần nó đúng lại một lần nữa trên cùng dữ liệu thiết bị.
        is_admin: true,
        confirmations: crate::device::MIN_CONFIRMATIONS_WHOLE_DEVICE,
        payload_bytes,
        // OD-172: dung lai DUNG quyet dinh goc. Khong dat `now.system_disk`
        // (se tu bat chot va vo hieu hoa no).
        allow_system_disk_sidecar: plan.allow_system_disk_sidecar,
        boot_timeout_seconds: plan.boot_timeout_seconds,
        arch: plan.arch,
        firmware: plan.firmware,
    })
    .map_err(WriteError::Refused)?;

    // Kế hoạch dựng lại phải khớp kế hoạch ban đầu — nếu không, có gì đó đã
    // đổi giữa hai lần (thiết bị khác) và ta dừng.
    if rep.steps != plan.steps {
        return Err(WriteError::IdentityChanged(
            "stop plan differs from the original plan — the device changed".into(),
        ));
    }

    let mut pre: Vec<WriteAction> = Vec::new();
    let mut boot_entry: Option<WriteAction> = None;
    // `Sidecar`: đích là volume ĐÃ GẮN, lấy từ chính `now` (đọc lại tại thời
    // điểm ghi) chứ không từ `plan` — nếu volume đã biến mất thì dừng.
    let mut ghi_ke: Option<String> = None;

    for s in &plan.steps {
        match s {
            // ==================== TAO PHAN VUNG + GHI NOI DUNG ====================
            Step::CreatePartitionFat16 { size_bytes } => {
                // Day la buoc DUY NHAT o `pre`: tao bang phan vung + mot phan
                // vung, roi ghi noi dung qua offset. KHONG ghi anh toan dia
                // (kien truc chot: tao phan vung roi COPY).
                pre.push(WriteAction::TaoPhanVungRoiGhi {
                    partition_bytes: *size_bytes,
                });
            }
            Step::AddBootEntry => {
                // UEFI: entry tro GRUB2. So dia chi co nghia voi kenh Windows
                // (`bcdedit`); kenh Linux (`efibootmgr`) dung `-d`/`-p` tu
                // duong dan thiet bi, nen truong nay de trong la hop le.
                let n = physical_drive_number(&plan.device_path).unwrap_or(0);
                // `OD-176`: ten file EFI theo kien truc dich (BOOTX64/IA32/AA64).
                // Khong co arch (duong cu) => rong => executor roi ve x86_64.
                let efi_path = plan
                    .arch
                    .map(crate::executor::boot_entry_efi_path)
                    .unwrap_or_default();
                boot_entry = Some(WriteAction::BootEntry {
                    disk_number: n,
                    path: String::new(), // caller dien qua `files`
                    // `OD-174`: GUI chon so giay; mac dinh 3.
                    timeout_seconds: plan.boot_timeout_seconds,
                    efi_path,
                    // `OD-176`: UEFI (mac dinh) hay Legacy BIOS — quyet dinh
                    // nhanh executor. `None` (duong cu) => UEFI de khong doi
                    // hanh vi da do.
                    firmware: plan.firmware.unwrap_or(crate::bootplan::Firmware::Uefi),
                    // Chi co nghia khi BIOS: file 512 byte `bootmgr` nap.
                    bootsector_path: crate::executor::LEGACY_BOOTSECTOR_PATH.to_string(),
                    // Dien o duoi khi Sidecar; WholeDevice khong can (Linux
                    // sidecar can so ESP that, khong mac dinh 1).
                    partition: 0,
                });
                // Ghi ke thi noi dung phai nam trong volume DA GAN — dung
                // selector duy nhat `device::pick_sidecar_volume` (CH-1301),
                // cung quy tac `plan_write`/`assess` da dung o tren.
                if plan.intent == Intent::Sidecar {
                    let fw = plan
                        .firmware
                        .unwrap_or(crate::bootplan::Firmware::Uefi);
                    let Some(v) = crate::device::pick_sidecar_volume(&now.volumes, fw)
                    else {
                        return Err(WriteError::Refused(Refusal::NoMountedVolume));
                    };
                    ghi_ke = Some(v.mount.clone());
                    // So phan vung ESP (1-based) cho `efibootmgr -p` (Linux);
                    // `u32::MAX` = chua do duoc => 0 de executor tu choi.
                    let part = if v.index == u32::MAX { 0 } else { v.index + 1 };
                    if let Some(b) = boot_entry.as_mut() {
                        if let WriteAction::BootEntry { partition, .. } = b {
                            *partition = part;
                        }
                    }
                }
            }
        }
    }

    // --- 4. Boot entry chay SAU khi noi dung da nam tren dia -------------
    let mut post: Vec<WriteAction> = Vec::new();
    // `Sidecar`: chep file VAO volume da gan — khong phai tren bang phan vung.
    // Dat o `pre` de thu tu dung: chep xong moi ghi entry, vi entry tro toi
    // file vua chep.
    if let Some(mount) = ghi_ke {
        pre.push(WriteAction::GhiKe { mount });
    }
    if let Some(b) = boot_entry {
        post.push(b);
    }

    // Bất biến: `Sidecar` KHÔNG được sinh bước tạo phân vùng. Kiểm lại ở đây
    // (không chỉ tin `device`), vì đây là chốt cuối.
    if plan.intent == Intent::Sidecar
        && pre
            .iter()
            .any(|a| matches!(a, WriteAction::TaoPhanVungRoiGhi { .. }))
    {
        return Err(WriteError::UnsupportedStep(Step::CreatePartitionFat16 {
            size_bytes: 0,
        }));
    }
    // `Sidecar` phải có đúng một bước chép vào volume đã gắn — nếu không thì
    // "ghi ké" chỉ là thêm boot entry trỏ tới file không tồn tại.
    if plan.intent == Intent::Sidecar && !pre.iter().any(|a| matches!(a, WriteAction::GhiKe { .. }))
    {
        return Err(WriteError::Refused(Refusal::NoMountedVolume));
    }
    // Bất biến ngược lại: `WholeDevice` phải có bước tạo phân vùng.
    if plan.intent == Intent::WholeDevice
        && !pre
            .iter()
            .any(|a| matches!(a, WriteAction::TaoPhanVungRoiGhi { .. }))
    {
        return Err(WriteError::UnsupportedStep(Step::CreatePartitionFat16 {
            size_bytes: 0,
        }));
    }

    Ok(WriteScript {
        device_id: plan.device_id.clone(),
        device_path: plan.device_path.clone(),
        intent: plan.intent,
        pre,
        post,
        payload_bytes,
        warnings: plan.warnings.clone(),
    })
}

/// Cổng an toàn **cuối cùng**, gọi ngay trước khi thực thi bất kỳ lệnh nào.
///
/// Trả `Err` nếu có bất kỳ điều kiện nào không còn đúng. Tầng thực thi **phải**
/// gọi hàm này; nếu không, việc kiểm ở `build_script` là vô nghĩa (thời gian
/// giữa dựng lệnh và chạy lệnh vẫn có thể làm thiết bị đổi).
pub fn final_gate(script: &WriteScript, now: &Device) -> Result<(), WriteError> {
    device::verify_identity(&script.device_id, now).map_err(WriteError::IdentityChanged)?;
    if script.intent == Intent::WholeDevice && now.system_disk {
        return Err(WriteError::Refused(Refusal::SystemDisk));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{plan_write, Device, Request, Volume};

    fn usb() -> Device {
        Device { sector_size: 0, 
            id: "USB-AAAA".into(),
            path: r"\\.\PhysicalDrive2".into(),
            size_bytes: 32 * 1024 * 1024 * 1024,
            removable: true,
            system_disk: false,
            // `CH-1307`: sidecar UEFI ghi len ESP (FAT).
            volumes: vec![Volume { free_bytes: 0, offset: 0, kind: crate::assess::PartKind::Esp, active: true, index: 0,
                mount: "E:\\".into(),
                size_bytes: 30 * 1024 * 1024 * 1024,
            }],
        }
    }

    fn sysdisk() -> Device {
        Device { sector_size: 0,
            id: "SYS-0001".into(),
            path: r"\\.\PhysicalDrive0".into(),
            size_bytes: 512 * 1024 * 1024 * 1024,
            removable: false,
            system_disk: true,
            volumes: vec![Volume { free_bytes: 0, offset: 0, kind: crate::assess::PartKind::Esp, active: true, index: 0,
                mount: "S:\\".into(),
                size_bytes: 400 * 1024 * 1024 * 1024,
            }],
        }
    }

    /// Danh sach file gia de test (ten, byte).
    fn sample_files() -> Vec<(String, u64)> {
        vec![
            ("ipxe-x86_64-sb.iso".to_string(), 4 * 1024 * 1024),
            ("autoexec.ipxe".to_string(), 512),
        ]
    }

    fn plan_for(d: Device, intent: Intent, bytes: u64) -> WritePlan {
        // Helper test mo phong nguoi van hanh DA bat co OD-172 cho dia he
        // thong (dung trong may ao/lab). Test rieng kiem mac dinh TU CHOI.
        let cho = d.system_disk && intent == Intent::Sidecar;
        plan_write(&Request {
            device: d,
            intent,
            allow_system_disk_sidecar: cho,
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
            is_admin: true,
            confirmations: crate::device::MIN_CONFIRMATIONS_WHOLE_DEVICE,
            payload_bytes: bytes,
        })
        .expect("phai cho qua")
    }

    // ---------------- Xác minh định danh ----------------

    #[test]
    fn identity_mismatch_blocks_building_script() {
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let mut now = usb();
        now.id = "USB-DIFFERENT".into();
        let e = build_script(&p, &now, &sample_files()).unwrap_err();
        assert!(matches!(e, WriteError::IdentityChanged(_)), "{e:?}");
    }

    // ---------------- Chốt chặn cuối ----------------

    /// Bất biến trung tâm: kể cả khi kế hoạch đã được cho qua cho một USB,
    /// nếu lúc ghi thiết bị **đã thành đĩa hệ thống** thì phải dừng.
    ///
    /// Cách dựng ca này: kế hoạch cho `SYS-0001` với `Sidecar` (hợp lệ trên đĩa
    /// hệ thống), rồi lần ghi lại hỏi `WholeDevice` trên cùng định danh ⇒
    /// `plan_write` từ chối `SystemDisk`.
    #[test]
    fn whole_device_on_system_disk_is_refused_at_write_time() {
        let d = sysdisk();
        // Kế hoạch hợp lệ cho Sidecar trên đĩa hệ thống.
        let sidecar = plan_for(d, Intent::Sidecar, 1024 * 1024);
        // Giả lập kế hoạch WholeDevice (dựng tay) trên đĩa hệ thống.
        let forged = WritePlan {
            device_id: sidecar.device_id.clone(),
            device_path: sidecar.device_path.clone(),
            intent: Intent::WholeDevice,
            steps: sidecar.steps.clone(),
            warnings: vec![],
            allow_system_disk_sidecar: false,
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
        };
        let e = build_script(&forged, &sysdisk(), &sample_files()).unwrap_err();
        assert!(
            matches!(e, WriteError::Refused(Refusal::SystemDisk)),
            "phai tu choi SystemDisk: {e:?}"
        );
    }

    #[test]
    fn final_gate_blocks_system_disk_whole_device() {
        let usb_dev = usb();
        let p = plan_for(usb_dev.clone(), Intent::WholeDevice, 1024 * 1024);
        let s = build_script(&p, &usb_dev, &sample_files()).expect("phai dung duoc");
        // Lúc chạy, thiết bị đã thành đĩa hệ thống cùng định danh.
        let mut now = sysdisk();
        now.id = s.device_id.clone();
        assert!(matches!(
            final_gate(&s, &now),
            Err(WriteError::Refused(Refusal::SystemDisk))
        ));
    }

    // ---------------- Bất biến Sidecar ----------------

    #[test]
    fn sidecar_copies_into_mounted_volume_and_never_creates_a_partition() {
        // `OD-171`: `Sidecar` PHAI co buoc chep vao volume da gan, va TUYET
        // DOI khong co buoc tao phan vung (lam vay la xoa du lieu nguoi dung).
        let d = sysdisk();
        let p = plan_for(d.clone(), Intent::Sidecar, 4 * 1024 * 1024);
        let s = build_script(&p, &d, &sample_files()).expect("phai dung duoc");
        assert!(
            s.pre.iter().any(|a| matches!(a, WriteAction::GhiKe { .. })),
            "Sidecar phai chep vao volume da gan: {:?}",
            s.pre
        );
        assert!(
            !s.pre
                .iter()
                .any(|a| matches!(a, WriteAction::TaoPhanVungRoiGhi { .. })),
            "Sidecar KHONG duoc tao phan vung: {:?}",
            s.pre
        );
        assert!(!s.post.is_empty(), "phai co buoc boot entry");
    }

    #[test]
    fn sidecar_without_mounted_volume_is_refused_at_build_time() {
        // Dia he thong khong co volume nao => `plan_write` tu choi (tang quyet
        // dinh), va neu vien duoc thi `build_script` cung chan.
        let mut d = sysdisk();
        d.volumes.clear();
        let e = plan_write(&Request {
            device: d.clone(),
            intent: Intent::Sidecar,
            is_admin: true,
            confirmations: crate::device::MIN_CONFIRMATIONS_WHOLE_DEVICE,
            payload_bytes: 4 * 1024 * 1024,
            allow_system_disk_sidecar: true,
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
        })
        .unwrap_err();
        assert_eq!(e, Refusal::NoMountedVolume);
    }

    /// `OD-172` — CHOT CUNG: mac dinh KHONG duoc ghi ke len dia he thong dang
    /// chay, du co volume va du cho. Khong ai duoc cham boot cua may Creator.
    #[test]
    fn sidecar_on_system_disk_is_refused_without_the_explicit_flag() {
        let d = sysdisk(); // co volume C:\ du cho
        let e = plan_write(&Request {
            device: d,
            intent: Intent::Sidecar,
            is_admin: true,
            confirmations: crate::device::MIN_CONFIRMATIONS_WHOLE_DEVICE,
            payload_bytes: 4 * 1024 * 1024,
            allow_system_disk_sidecar: false,
            boot_timeout_seconds: 3,
            arch: None,
            firmware: None,
        })
        .unwrap_err();
        assert_eq!(e, Refusal::SystemDiskSidecarNotAllowed);
        // Va duong GUI (khong co co) phai la KHONG: `Request` that tai day luon
        // dat `false`, nen khong co cach nao bat qua HTTP.
        assert_eq!(
            Refusal::SystemDiskSidecarNotAllowed.kind(),
            "system_disk_sidecar_not_allowed"
        );
    }

    /// Sidecar la ghi KE len phan vung co san: phai co boot entry, va KHONG
    /// duoc co buoc tao phan vung (lam vay la xoa du lieu nguoi dung).
    #[test]
    fn sidecar_builds_boot_entry_and_no_partition_step() {
        let d = sysdisk();
        let p = plan_for(d.clone(), Intent::Sidecar, 4 * 1024 * 1024);
        let s = build_script(&p, &d, &sample_files()).expect("phai dung duoc");
        assert!(
            s.post
                .iter()
                .any(|a| matches!(a, WriteAction::BootEntry { .. })),
            "phai co buoc boot entry: {:?}",
            s.post
        );
        assert!(
            !s.post
                .iter()
                .any(|a| matches!(a, WriteAction::TaoPhanVungRoiGhi { .. })),
            "Sidecar KHONG duoc tao phan vung: {:?}",
            s.post
        );
    }

    // ---------------- Bất biến WholeDevice ----------------

    #[test]
    fn whole_device_has_partition_action_only() {
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let s = build_script(&p, &d, &sample_files()).expect("phai dung duoc");
        assert_eq!(s.pre.len(), 1, "{:?}", s.pre);
        assert!(
            matches!(s.pre[0], WriteAction::TaoPhanVungRoiGhi { .. }),
            "{:?}",
            s.pre
        );
        assert_eq!(
            s.payload_bytes,
            4 * 1024 * 1024 + 512,
            "tong byte phai dung"
        );
    }

    /// **Bất biến trung tâm của đơn vị này**: đường ghi toàn thiết bị **KHÔNG**
    /// được sinh ra bất kỳ hành động nào gán ký tự ổ đĩa.
    ///
    /// Đây là yêu cầu owner (`OD-147`), và là thứ dễ tái phát nhất khi ai đó
    /// thêm lại `diskpart`/`assign`. Kiểm ở tầng **dữ liệu** (kiểu `WriteAction`)
    /// nên không thể lách bằng cách đổi chuỗi lệnh.
    #[test]
    fn whole_device_never_assigns_a_drive_letter() {
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let s = build_script(&p, &d, &sample_files()).expect("phai dung duoc");
        let all_formats: Vec<String> = s
            .pre
            .iter()
            .chain(s.post.iter())
            .map(|a| format!("{a:?}"))
            .collect();
        for t in &all_formats {
            assert!(
                !t.contains("Diskpart") && !t.contains("assign") && !t.contains("CopyFile"),
                "duong moi KHONG duoc dung diskpart/assign/CopyFile: {t}"
            );
        }
    }

    /// So byte phan vung phai di nguyen tu ke hoach — day la kich thuoc se ghi.
    #[test]
    fn partition_action_carries_planned_size() {
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let s = build_script(&p, &d, &sample_files()).expect("phai dung duoc");
        match &s.pre[0] {
            WriteAction::TaoPhanVungRoiGhi { partition_bytes } => {
                // Ke hoach dung kich thuoc >= payload; khong duoc nho hon.
                assert!(
                    *partition_bytes >= 1024 * 1024,
                    "phan vung {partition_bytes} nho hon payload"
                );
            }
            other => panic!("phai la TaoPhanVungRoiGhi: {other:?}"),
        }
    }

    #[test]
    fn empty_payload_is_refused() {
        // Khong co file nao de ghi ⇒ khong co gi de lam.
        let d = usb();
        let p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        let e = build_script(&p, &d, &[]).unwrap_err();
        assert!(matches!(e, WriteError::Unsupported(_)), "{e:?}");
    }

    /// Ke hoach kem buoc (khong co `CreatePartitionFat16`) ⇒ dung, khong doan.
    ///
    /// Thuc te no dung o buoc **so sanh ke hoach** (ke hoach dung lai tu thiet
    /// bi co buoc tao phan vung, con ke hoach ban dau thi khong ⇒ lech). Diem
    /// quan trong la no **dung**, khong di tiep — nen test nhan ca hai loi.
    #[test]
    fn plan_without_partition_step_is_refused() {
        let d = usb();
        let mut p = plan_for(d.clone(), Intent::WholeDevice, 1024 * 1024);
        p.steps.clear();
        let e = build_script(&p, &d, &sample_files()).unwrap_err();
        assert!(
            matches!(
                e,
                WriteError::UnsupportedStep(_) | WriteError::IdentityChanged(_)
            ),
            "phai dung lai: {e:?}"
        );
    }

    // ---------------- Thông điệp ----------------

    #[test]
    fn unsupported_step_message_says_stop_not_skip() {
        let e = WriteError::UnsupportedStep(Step::AddBootEntry).to_string();
        assert!(e.contains("not skipping"), "{e}");
    }

    // ---------------- Suy so dia vat ly (kenh Windows) ----------------

    #[test]
    fn physical_drive_number_parses_and_rejects_other_paths() {
        assert_eq!(physical_drive_number(r"\\.\PhysicalDrive2"), Some(2));
        assert_eq!(physical_drive_number(r"\\.\PhysicalDrive0"), Some(0));
        // Duong dan Linux hoac rac ⇒ None (khong doan).
        assert_eq!(physical_drive_number("/dev/sdb"), None);
        assert_eq!(physical_drive_number(r"\\.\PhysicalDriveX"), None);
        assert_eq!(physical_drive_number(""), None);
    }
}
