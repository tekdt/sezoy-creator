//! `media.rs` — lắp media boot hoàn chỉnh từ các mảnh đã có.
//!
//! ## Vai trò
//!
//! Ghép bốn module thành **một luồng**:
//!
//! ```text
//! Target ──bootplan::plan──▶ BootPlan
//!                                 │
//!                                 ├─assets::required_for─▶ [AssetKind]  ──▶ asset_of() ─▶ bytes
//!                                 ├─grubcfg::render─────────────────────▶ grub.cfg
//!                                 └─grubcfg::render_prefix_entry────────▶ $prefix/grub.cfg
//!                                              │
//!                                    mkmedia::build_fat16 + wrap_in_mbr
//!                                              ▼
//!                                        Ảnh media (bytes)
//! ```
//!
//! Hàm **thuần**: asset lấy qua closure `asset_of`, không đọc đĩa, không gọi
//! mạng. Nhờ vậy lắp được media trong test mà không cần cắm USB.
//!
//! ## Bố cục chuẩn (đã đo ở `OD-111`/`OD-119`/`OD-121`)
//!
//! ```text
//! /EFI/BOOT/BOOT<ARCH>.EFI   <- shim GRUB2 (Microsoft ký) — firmware nạp file này
//! /EFI/BOOT/grub<...>.efi    <- GRUB2 core đã ký
//! /EFI/BOOT/<shim iPXE>      <- shim iPXE (Microsoft ký)
//! /EFI/BOOT/IPXE.EFI         <- iPXE (iPXE CA ký)
//! /EFI/<prefix>/grub.cfg     <- điểm vào binary GRUB2 tìm ($prefix)
//! /boot/grub/grub.cfg        <- config thật (loopback + chain)
//! /boot/grub/<arch>-efi/*.mod<- cây module GRUB2
//! /<ten>.iso                 <- .iso iPXE GIỮ NGUYÊN (loopback)
//! ```

use crate::assets::{self, AssetKind};
use crate::bootplan::{self, BootPlan, GrubFlavor, ShimNeed, Target};
use crate::grubcfg;
use crate::mkmedia::{self, MediaFile};
use crate::TargetArch;

/// Mô tả một media cần lắp.
pub struct MediaSpec {
    pub target: Target,
    /// Kích thước ảnh FAT (byte). Mặc định [`mkmedia::DEFAULT_ESP_BYTES`].
    pub fat_bytes: u64,
    /// LBA bắt đầu phân vùng. Mặc định [`mkmedia::DEFAULT_PART_START_LBA`].
    pub part_start_lba: u32,
    /// Các `.iso` iPXE đưa lên media: `(đường dẫn trên media, nội dung)`.
    /// **Giữ nguyên byte** — Creator không giải nén (`OD-117`).
    pub isos: Vec<(String, Vec<u8>)>,
    /// File phụ cần thiết (cây module GRUB2 `<arch>-efi/*.mod`, shim phụ...).
    /// `(đường dẫn trên media, nội dung)`.
    pub extra: Vec<(String, Vec<u8>)>,
    /// Đối chiếu sha256 với bảng ghim trước khi dùng asset.
    ///
    /// Bật ở **đường sản xuất** (`true`). Tắt chỉ dùng cho **test** — không thể
    /// tạo nội dung khớp sha256 thật, mà vẫn cần kiểm bố cục. Ghi rõ ở đây để
    /// người đọc không nhầm là mặc định lỏng.
    pub strict_hash: bool,
    /// Nếu `Some`, nhúng **script iPXE pha 1** (`ipxeauth::render_phase1`) vào
    /// media dưới tên `ipxe-script.ipxe`. Đây là script chạy khi máy khởi động:
    /// xác thực với dịch vụ xác thực, rồi nhận kết nối trực tiếp tới SEZOY
    /// binary (`OD-124`).
    ///
    /// `None` ⇒ không nhúng (media cho test/lab).
    pub auth: Option<crate::ipxeauth::SaasAuth>,
}

impl MediaSpec {
    pub fn new(target: Target, isos: Vec<(String, Vec<u8>)>) -> Self {
        MediaSpec {
            target,
            fat_bytes: mkmedia::DEFAULT_ESP_BYTES,
            part_start_lba: mkmedia::DEFAULT_PART_START_LBA,
            isos,
            extra: Vec::new(),
            strict_hash: true,
            auth: None,
        }
    }

    /// Gắn tham số xác thực SaaS từ [`AuthEngine`](crate::auth::AuthEngine)
    /// (`OD-014`): `None` khi chưa có `child_token`, ngược lại là
    /// [`SaasAuth`](crate::ipxeauth::SaasAuth) chỉ mang `child_token_id`
    /// **công khai** — phần secret không bao giờ lên media.
    pub fn with_saas_auth<B: crate::auth::AuthBackend>(
        mut self,
        engine: &crate::auth::AuthEngine<B>,
    ) -> Self {
        self.auth = engine.saas_auth();
        self
    }
}

/// Lý do không lắp được media.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaError {
    /// Phương án boot không hợp lệ (`D1` i386+UEFI+SB, BIOS+SB, ...).
    Plan(bootplan::PlanError),
    /// Thiếu asset bắt buộc — kèm tên để người dùng biết cần bổ sung gì.
    MissingAsset(AssetKind, &'static str),
    /// Lỗi từ tầng FAT/MBR.
    Media(String),
    /// Không có `.iso` nào (không có gì để loopback).
    NoIso,
}

impl core::fmt::Display for MediaError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            MediaError::Plan(e) => write!(f, "invalid boot layout: {e}"),
            MediaError::MissingAsset(k, name) => write!(
                f,
                "missing asset {k:?} ({name}) — not bundled and not in the media"
            ),
            MediaError::Media(m) => write!(f, "media build error: {m}"),
            MediaError::NoIso => write!(f, "no iPXE .iso for loopback"),
        }
    }
}

/// Media đã lắp: ảnh byte + danh mục file để đối chiếu.
#[derive(Debug)]
pub struct BuiltMedia {
    /// Ảnh hoàn chỉnh (MBR + phân vùng FAT).
    pub image: Vec<u8>,
    /// Danh mục đường dẫn trong phân vùng FAT (để kiểm và hiển thị).
    pub files: Vec<String>,
    /// sha256 của cả ảnh — để ghim/đối chiếu sau này.
    pub sha256: String,
}

/// Tên file script iPXE pha 1 trên media (đặt cạnh `.iso`).
/// Tên file script iPXE pha 1 trên media.
///
/// ĐẶT ĐÚNG TÊN NÀY: iPXE 2.0.0 tự dò  (đo được: chuỗi
/// `autoexec.ipxe` + `/autoexec.ipxe` + `file:autoexec.ipxe` nằm trong
/// `esp.img` và `ipxe.iso`). Tên khác iPXE sẽ KHÔNG chạy.
pub const IPXE_SCRIPT_NAME: &str = "autoexec.ipxe";

/// Đường dẫn shim GRUB2 mà **firmware** nạp (`EFI/BOOT/BOOT<ARCH>.EFI`).
fn grub_shim_dest(arch: TargetArch) -> String {
    format!("/EFI/BOOT/{}", arch.efi_boot_name())
}

/// Đường dẫn GRUB2 core đã ký (dùng tên chung mà shim tìm cạnh nó).
///
/// `shim` nạp stage-2 cùng thư mục với tên mặc định của nền (`grubx64.efi`,
/// `grubaa64.efi`, ...). Ta dùng đúng tên đó để shim tìm thấy.
fn grub_core_dest(flavor: GrubFlavor) -> Option<&'static str> {
    match flavor {
        GrubFlavor::I386Pc => None, // BIOS: core.img, không phải file EFI
        GrubFlavor::X86_64Efi => Some("/EFI/BOOT/grubx64.efi"),
        GrubFlavor::I386Efi => Some("/EFI/BOOT/grubia32.efi"),
        GrubFlavor::Arm64Efi => Some("/EFI/BOOT/grubaa64.efi"),
    }
}

/// Đường dẫn shim iPXE trên media (tên riêng, không đè `BOOT<ARCH>.EFI`).
fn ipxe_shim_dest(arch: TargetArch) -> String {
    match arch {
        TargetArch::Aarch64 => "/EFI/BOOT/shimaa64_ipxe.efi".to_string(),
        _ => "/EFI/BOOT/shim_ipxe.efi".to_string(),
    }
}

/// **Nội dung** media: các file sẽ nằm trên phân vùng, giữ nguyên byte.
///
/// Tách khỏi [`assemble`] vì có **hai đường ghi khác nhau** cần cùng nội dung:
///
/// * `Sidecar` (ghi ké ESP có sẵn) — cần **file rời** để chép từng cái.
/// * `WholeDevice` (tạo phân vùng mới) — cần file rời để chép **hoặc** đóng gói
///   thành ảnh FAT ([`BuiltMedia::image`]).
///
/// Trước khi tách, `assemble` chỉ trả **ảnh đã đóng gói** ⇒ tầng thực thi
/// `diskpart` + copy **không dùng lại được** nội dung, phải dựng lại từ đầu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaLayout {
    /// File theo **đường dẫn trong phân vùng** (`/EFI/BOOT/BOOTX64.EFI`...).
    pub files: Vec<MediaFile>,
    /// Phương án boot đã giải cho `spec.target`.
    pub plan: BootPlan,
}

impl MediaLayout {
    /// Danh mục đường dẫn (đã sắp xếp) — để kiểm và hiển thị.
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.files.iter().map(|f| f.path.clone()).collect();
        v.sort();
        v
    }

    /// Đóng gói thành ảnh FAT16 + MBR (đường `WholeDevice` kiểu cũ / kiểm chéo).
    pub fn pack(&self, fat_bytes: u64, part_start_lba: u32) -> Result<BuiltMedia, MediaError> {
        self.pack_with_table(fat_bytes, part_start_lba, crate::table::TableKind::Mbr)
    }

    /// `OD-188`: như [`pack`](Self::pack) nhưng theo **bảng phân vùng** đã chọn.
    /// `--image` trước đây bỏ qua `--table gpt` (luôn dựng MBR) ⇒ ảnh không
    /// boot được trên firmware UEFI thật.
    pub fn pack_with_table(
        &self,
        fat_bytes: u64,
        part_start_lba: u32,
        table: crate::table::TableKind,
    ) -> Result<BuiltMedia, MediaError> {
        self.pack_full(fat_bytes, part_start_lba, table, None, None)
    }

    /// `OD-188`: như [`pack_with_table`](Self::pack_with_table) nhưng nhúng
    /// thêm mã boot **Legacy BIOS**: `boot_img_440` vào MBR gap (byte 0..440)
    /// và `core_img` ngay sau MBR (byte 512..). Thiếu hai thứ này thì firmware
    /// BIOS không nạp được gì (`Operating System not found`) — đo với VM
    /// `win10x86` (BIOS) boot ảnh `--image` cũ. Đường `--disk` (create_media)
    /// đã nhúng sẵn; `--image` trước đây thì không.
    pub fn pack_full(
        &self,
        fat_bytes: u64,
        part_start_lba: u32,
        table: crate::table::TableKind,
        boot_img_440: Option<&[u8]>,
        core_img: Option<&[u8]>,
    ) -> Result<BuiltMedia, MediaError> {
        let fat = mkmedia::build_fat16(fat_bytes, &self.files).map_err(MediaError::Media)?;
        // `OD-191`: GPT + BIOS cần **bố cục riêng** (phân vùng BIOS Boot 0xEF02
        // chứa core.img). Đường cũ ghi core.img vào byte 512 = LBA1 = **GPT
        // header** ⇒ xoá bảng phân vùng ⇒ `grub>` shell (đo thật VM win10x86,
        // ảnh O4). Nhánh GPT ở đây đòi `boot_img_440` là **512 byte gốc** (caller
        // GPT truyền bản 512; caller MBR truyền 440 như cũ).
        if table == crate::table::TableKind::Gpt {
            if let (Some(core), Some(boot)) = (core_img, boot_img_440) {
                let image =
                    mkmedia::wrap_in_gpt_legacy(&fat, core, boot).map_err(MediaError::Media)?;
                let sha256 = mkmedia::sha256_hex(&image);
                return Ok(BuiltMedia {
                    image,
                    files: self.names(),
                    sha256,
                });
            }
        }
        let mut image = match table {
            crate::table::TableKind::Gpt => mkmedia::wrap_in_gpt(&fat, part_start_lba),
            crate::table::TableKind::Mbr => mkmedia::wrap_in_mbr(&fat, part_start_lba),
        }
        .map_err(MediaError::Media)?;
        // BIOS boot code: boot.img 440 byte đầu + core.img vào gap (sau sector MBR,
        // trước phân vùng @2048). GPT cũng cần (BIOS Boot partition thay gap, nhưng
        // ở tầng ảnh lab ta nhét core vào ngay sau protective MBR).
        if let Some(boot) = boot_img_440 {
            if boot.len() != 440 {
                return Err(MediaError::Media(format!(
                    "boot.img must be 440 bytes, got {}",
                    boot.len()
                )));
            }
            image[0..440].copy_from_slice(boot);
        }
        if let Some(core) = core_img {
            let gap_end = part_start_lba as usize * 512;
            let start = 512usize;
            if start + core.len() > gap_end {
                return Err(MediaError::Media(format!(
                    "core.img {} B vuot gap {start}..{gap_end}",
                    core.len()
                )));
            }
            image[start..start + core.len()].copy_from_slice(core);
        }
        let sha256 = mkmedia::sha256_hex(&image);
        Ok(BuiltMedia {
            image,
            files: self.names(),
            sha256,
        })
    }
}

/// Dựng **nội dung** media (danh sách file), chưa đóng gói.
///
/// `asset_of` trả nội dung asset đã đóng gói (hoặc tải sẵn) theo [`AssetKind`];
/// trả `None` nghĩa là thiếu.
pub fn layout<F>(spec: &MediaSpec, asset_of: F) -> Result<MediaLayout, MediaError>
where
    F: Fn(AssetKind) -> Option<Vec<u8>>,
{
    if spec.isos.is_empty() {
        return Err(MediaError::NoIso);
    }
    let plan = bootplan::plan(&spec.target).map_err(MediaError::Plan)?;

    let mut files: Vec<MediaFile> = Vec::new();
    let mut names: Vec<String> = Vec::new();

    // Ghi mot file vao danh muc. Ham thuong (khong closure) de khong giu
    // borrow mutable tren `files` xuyen suot vong lap.
    fn put(files: &mut Vec<MediaFile>, names: &mut Vec<String>, path: String, data: Vec<u8>) {
        names.push(path.clone());
        files.push(MediaFile::new(path, data));
    }

    // --- 1. Asset bắt buộc cho phương án ---
    for kind in assets::required_for(&plan, spec.target.arch) {
        let pin = assets::pinned(kind);
        let name = pin.map(|p| p.file_name).unwrap_or("?");
        let bytes = asset_of(kind).ok_or(MediaError::MissingAsset(kind, name))?;
        // Đối chiếu hash nếu đã ghim — không tin nguồn (OD-107 PHẦN 4).
        if let Some(p) = pin {
            if spec.strict_hash && !p.sha256.is_empty() {
                assets::verify_download(kind, &bytes)
                    .map_err(|e| MediaError::Media(format!("asset {kind:?} wrong hash: {e}")))?;
            }
        }
        let dest = match kind {
            AssetKind::GrubShim => grub_shim_dest(spec.target.arch),
            // SB TAT: khong co shim, nen EFI/BOOT/BOOT<ARCH>.EFI phai CHINH LA
            // GRUB2 core — firmware LUON nap ten file do (OD-118: "loading
            // Boot0001" theo ten BOOT<ARCH>.EFI). Ghi core o CA HAI cho: ten
            // firmware nap, VA ten shim tim canh no.
            AssetKind::GrubCore => {
                let core = grub_core_dest(plan.grub).ok_or_else(|| {
                    MediaError::Media("BIOS does not use the GrubCore EFI file".to_string())
                })?;
                if plan.shim_for_grub == ShimNeed::NotNeeded {
                    let boot = grub_shim_dest(spec.target.arch);
                    names.push(core.to_string());
                    files.push(MediaFile::new(core.to_string(), bytes.clone()));
                    boot
                } else {
                    core.to_string()
                }
            }
            AssetKind::IpxeShim | AssetKind::IpxeShimAa64 => ipxe_shim_dest(spec.target.arch),
            AssetKind::IpxeBinary | AssetKind::IpxeBinaryAa64 => "/EFI/BOOT/IPXE.EFI".to_string(),
            // `CH-1253`: nhanh BIOS nap `ipxe.lkrn` (`linux16`).
            AssetKind::IpxeLkrn => "/boot/ipxe.lkrn".to_string(),
            // Bo CONG CU GRUB2 (OD-132): day la nguon de SINH `core.img`/
            // `grubx64.efi`, KHONG phai file dat len media. Noi nao sinh thi
            // goi truc tiep `fetch::ensure` + `grub-mkimage`, khong qua
            // `media::layout` (asset o day la asset **dat len media**).
            // Bo CONG CU / goi distro: nguon de SINH hoac de LAY file tu trong
            // do, KHONG phai file dat len media. Noi dung that (`grubaa64.efi.signed`,
            // cay module) duoc giai nen roi moi dat — o tang goi `fetch` + caller.
            AssetKind::GrubWindowsZip
            | AssetKind::GrubLinuxTarXz
            | AssetKind::GrubArm64SignedEfi
            | AssetKind::GrubArm64Modules
            | AssetKind::IpxeIsoX64Sb
            | AssetKind::IpxeIsoAa64Sb => {
                return Err(MediaError::Media(format!(
                    "{kind:?} is a toolkit package, not a media file - fetch and unpack it first"
                )))
            }
        };
        put(&mut files, &mut names, dest, bytes);
    }

    // --- 2. grub.cfg thật (loopback + chain) ---
    let iso_paths: Vec<&str> = spec.isos.iter().map(|(p, _)| p.as_str()).collect();
    let cfg = grubcfg::render(&plan, &iso_paths)
        .map_err(|e| MediaError::Media(format!("generating grub.cfg failed: {e}")))?;
    put(
        &mut files,
        &mut names,
        grubcfg::LOOPBACK_CFG.to_string(),
        cfg.into_bytes(),
    );

    // --- 3. grub.cfg điểm vào tại $prefix ---
    // LỖI THẬT (OD-179, bắt bằng boot VMware UEFI-nosb): khi KHÔNG có shim
    // (SB tắt, target `uefi-nosb`), firmware nạp thẳng GRUB2 core dưới tên
    // `EFI/BOOT/BOOT<ARCH>.EFI`. Lúc này KHÔNG có shim đặt `prefix` — GRUB2 tự
    // dùng prefix **nhúng sẵn** trong binary Canonical, đo được là `/EFI/BOOT`
    // (chuỗi `/EFI/BOOT` nằm trong `grubx64.efi`). Chỉ đặt cfg ở
    // `/EFI/ubuntu/grub.cfg` ⇒ GRUB tìm `/EFI/BOOT/grub.cfg` KHÔNG thấy ⇒ rơi
    // vào prompt `grub>`. Ghi thêm điểm vào ở `/EFI/BOOT/grub.cfg` cho nhánh
    // KHÔNG shim. Nhánh CÓ shim (`uefi-sb`) giữ nguyên `/EFI/ubuntu`: shim nạp
    // GRUB2 với `prefix=/EFI/ubuntu` (bootplan.rs:226).
    let entry = grubcfg::render_prefix_entry(grubcfg::LOOPBACK_CFG);
    if let Some(prefix) = plan.grub_prefix {
        put(
            &mut files,
            &mut names,
            format!("{prefix}/grub.cfg"),
            entry.clone().into_bytes(),
        );
        if plan.shim_for_grub == ShimNeed::NotNeeded && prefix != "/EFI/BOOT" {
            put(
                &mut files,
                &mut names,
                "/EFI/BOOT/grub.cfg".to_string(),
                entry.into_bytes(),
            );
        }
    }

    // --- 3b. Script iPXE pha 1 (xac thuc) ---
    if let Some(auth) = &spec.auth {
        let phase1 = crate::ipxeauth::render_phase1(auth);
        put(
            &mut files,
            &mut names,
            format!("/{}", IPXE_SCRIPT_NAME),
            phase1.into_bytes(),
        );
    }

    // --- 4. Cây module GRUB2 (nếu caller cung cấp qua `extra`) ---
    for (path, data) in &spec.extra {
        put(&mut files, &mut names, path.clone(), data.clone());
    }

    // --- 5. .iso giữ nguyên ---
    for (path, data) in &spec.isos {
        put(&mut files, &mut names, path.clone(), data.clone());
    }

    Ok(MediaLayout { files, plan })
}

/// Lắp media thành **ảnh đóng gói** (đường cũ, và để kiểm chéo bằng boot).
///
/// Nay là `layout(..)?.pack(..)` — giữ nguyên chữ ký để không phá caller cũ.
pub fn assemble<F>(spec: &MediaSpec, asset_of: F) -> Result<BuiltMedia, MediaError>
where
    F: Fn(AssetKind) -> Option<Vec<u8>>,
{
    let l = layout(spec, asset_of)?;
    l.pack(spec.fat_bytes, spec.part_start_lba)
}

/// Kiểm tra media đã lắp có đủ mảnh để boot không (dùng cho báo cáo).
///
/// Trả danh sách **cảnh báo** — rỗng nghĩa là không thấy vấn đề.
pub fn sanity_check(plan: &BootPlan, files: &[String]) -> Vec<String> {
    let mut warn = Vec::new();
    let has = |p: &str| files.iter().any(|f| f == p);

    if !has(grubcfg::LOOPBACK_CFG) {
        warn.push("missing /boot/grub/grub.cfg".to_string());
    }
    if plan.shim_for_ipxe == ShimNeed::Required && !has(&ipxe_shim_dest(TargetArch::X86_64)) {
        // chi canh bao; arch cu the da duoc kiem trong `assemble`
        warn.push("iPXE shim swap layout but no shim found".to_string());
    }
    if plan.grub_module_dir.is_some() && !files.iter().any(|f| f.contains("-efi/")) {
        warn.push("UEFI layout without the GRUB2 module tree".to_string());
    }
    if !files.iter().any(|f| f.ends_with(".iso")) {
        warn.push("no .iso".to_string());
    }
    warn
}

/// Kiem media co script pha 1 khi spec yeu cau xac thuc.
pub fn auth_sanity(files: &[String], has_auth: bool) -> Vec<String> {
    let mut w = Vec::new();
    let has = files.iter().any(|f| f == &format!("/{IPXE_SCRIPT_NAME}"));
    if has_auth && !has {
        w.push(format!("missing /{IPXE_SCRIPT_NAME} (spec has auth)"));
    }
    if !has_auth && has {
        w.push(format!("has /{IPXE_SCRIPT_NAME} but the spec does not enable auth"));
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootplan::{Firmware, SecureBoot};

    fn iso(name: &str) -> (String, Vec<u8>) {
        (format!("/{name}"), vec![0xAB; 1024])
    }

    /// Cấp asset giả theo ĐÚNG kích thước ghim (nếu đã ghim) — để vượt qua
    /// bước kiểm kích thước; hash vẫn không khớp nên hàm này chỉ dùng cho test
    /// KHÔNG đi qua verify (hoặc dùng kèm bỏ ghim). Xem .
    fn provider(k: AssetKind) -> Option<Vec<u8>> {
        let n = crate::assets::pinned(k)
            .map(|p| p.size as usize)
            .filter(|n| *n > 0)
            .unwrap_or(2048);
        Some(vec![k as u8; n])
    }

    /// Spec cho TEST: tat doi chieu hash (khong the tao asset khop sha256 that).
    fn spec_loose(target: Target, isos: Vec<(String, Vec<u8>)>) -> MediaSpec {
        let mut m = MediaSpec::new(target, isos);
        m.strict_hash = false;
        m
    }

    fn t(a: TargetArch, f: Firmware, s: SecureBoot) -> Target {
        Target::new(a, f, s)
    }

    #[test]
    fn uefi_sb_on_places_all_pieces() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On),
            vec![iso("ipxe-x86_64-sb.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        for want in [
            "/EFI/BOOT/BOOTX64.EFI", // shim GRUB2 (firmware nap)
            "/EFI/BOOT/grubx64.efi", // GRUB2 core
            "/EFI/BOOT/shim_ipxe.efi",
            "/EFI/BOOT/IPXE.EFI",
            "/boot/grub/grub.cfg",
            "/EFI/ubuntu/grub.cfg",
            "/ipxe-x86_64-sb.iso",
        ] {
            assert!(
                m.files.iter().any(|f| f == want),
                "thieu {want}: {:?}",
                m.files
            );
        }
    }

    /// LOI THAT da mac (bat bang boot QEMU): khi SB TAT, `required_for` khong
    /// yeu cau `GrubShim`, nen media thieu `EFI/BOOT/BOOT<ARCH>.EFI` — ma
    /// firmware LUON nap dung ten do (OD-118) => "Failed to load ... Not Found".
    /// Phai ghi GRUB2 core vao ten do khi khong co shim.
    #[test]
    fn sb_off_puts_grub_core_at_firmware_boot_name() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        assert!(
            m.files.iter().any(|f| f == "/EFI/BOOT/BOOTX64.EFI"),
            "SB TAT van phai co BOOTX64.EFI cho firmware: {:?}",
            m.files
        );
        // Va van co ten shim tim canh no.
        assert!(
            m.files.iter().any(|f| f == "/EFI/BOOT/grubx64.efi"),
            "{:?}",
            m.files
        );
    }

    /// LỖI THẬT đã mắc (OD-179, boot VMware UEFI-nosb): không shim ⇒ firmware
    /// nạp `BOOTX64.EFI` = GRUB2 core Canonical, prefix nhúng `/EFI/BOOT`. Media
    /// chỉ có `/EFI/ubuntu/grub.cfg` + `/boot/grub/grub.cfg` ⇒ GRUB tìm
    /// `/EFI/BOOT/grub.cfg` không thấy ⇒ prompt `grub>`. Phải ghi điểm vào ở
    /// `/EFI/BOOT/grub.cfg` cho nhánh KHÔNG shim.
    #[test]
    fn sb_off_puts_entry_cfg_at_grub_embedded_prefix() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        assert!(
            m.files.iter().any(|f| f == "/EFI/BOOT/grub.cfg"),
            "UEFI-nosb phai co diem vao /EFI/BOOT/grub.cfg (prefix nhung cua grubx64): {:?}",
            m.files
        );
    }

    /// Nhánh CÓ shim không được thêm `/EFI/BOOT/grub.cfg`: shim nạp GRUB2 với
    /// `prefix=/EFI/ubuntu`, điểm vào nằm ở đó. Thêm chỗ khác là dấu hiệu sửa lạc.
    #[test]
    fn sb_on_does_not_put_extra_entry_cfg() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On),
            vec![iso("ipxe-x86_64-sb.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        assert!(
            !m.files.iter().any(|f| f == "/EFI/BOOT/grub.cfg"),
            "uefi-sb khong duoc co /EFI/BOOT/grub.cfg: {:?}",
            m.files
        );
        assert!(m.files.iter().any(|f| f == "/EFI/ubuntu/grub.cfg"), "{:?}", m.files);
    }

    #[test]
    fn sb_on_keeps_shim_and_core_separate() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On),
            vec![iso("a.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        assert!(m.files.iter().any(|f| f == "/EFI/BOOT/BOOTX64.EFI"));
        assert!(m.files.iter().any(|f| f == "/EFI/BOOT/grubx64.efi"));
        assert!(m.files.iter().any(|f| f == "/EFI/BOOT/shim_ipxe.efi"));
    }

    #[test]
    fn bios_has_no_efi_grub_core() {
        let spec = spec_loose(
            t(
                TargetArch::X86_64,
                Firmware::Bios,
                SecureBoot::NotApplicable,
            ),
            vec![iso("ipxe.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        assert!(
            !m.files.iter().any(|f| f.contains("grubx64")),
            "BIOS khong dung grubx64.efi: {:?}",
            m.files
        );
        assert!(m.files.iter().any(|f| f == "/ipxe.iso"));
    }

    #[test]
    fn sb_on_requires_shim_assets() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On),
            vec![iso("a.iso")],
        );
        // Provider KHONG co GrubShim => phai bao thieu dung ten.
        let m = assemble(&spec, |k| {
            if k == AssetKind::GrubShim {
                None
            } else {
                Some(vec![1u8; 10])
            }
        });
        match m {
            Err(MediaError::MissingAsset(AssetKind::GrubShim, name)) => {
                assert!(!name.is_empty(), "phai neu ten file")
            }
            other => panic!("phai bao thieu GrubShim, nhan duoc {other:?}"),
        }
    }

    #[test]
    fn sb_off_needs_no_shim() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        // Khong cap shim nao cung duoc.
        let m = assemble(&spec, |k| match k {
            AssetKind::GrubShim | AssetKind::IpxeShim => None,
            _ => Some(vec![2u8; 10]),
        })
        .unwrap();
        assert!(!m.files.iter().any(|f| f.contains("shim")));
    }

    #[test]
    fn arm64_uses_aa64_names() {
        let spec = spec_loose(
            t(TargetArch::Aarch64, Firmware::Uefi, SecureBoot::On),
            vec![iso("ipxe-arm64-sb.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        assert!(
            m.files.iter().any(|f| f == "/EFI/BOOT/BOOTAA64.EFI"),
            "{:?}",
            m.files
        );
        assert!(
            m.files.iter().any(|f| f == "/EFI/BOOT/grubaa64.efi"),
            "{:?}",
            m.files
        );
        assert!(m.files.iter().any(|f| f == "/EFI/BOOT/shimaa64_ipxe.efi"));
    }

    #[test]
    fn auth_spec_embeds_phase1_script() {
        let mut spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        spec.auth = Some(crate::ipxeauth::SaasAuth::new(
            "http://child.tekdt.org",
            "PUBTOK",
        ));
        let m = assemble(&spec, provider).unwrap();
        assert!(
            m.files.iter().any(|f| f == "/autoexec.ipxe"),
            "phai nhung script pha 1: {:?}",
            m.files
        );
        assert!(auth_sanity(&m.files, true).is_empty());
    }

    #[test]
    fn no_auth_spec_has_no_phase1_script() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        assert!(!m.files.iter().any(|f| f == "/autoexec.ipxe"));
        assert!(auth_sanity(&m.files, false).is_empty());
        // Va bat duoc khi lech.
        assert!(!auth_sanity(&m.files, true).is_empty());
    }

    #[test]
    fn phase1_script_content_targets_saas() {
        let mut spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        spec.auth = Some(crate::ipxeauth::SaasAuth::new("https://saas.x", "TOK"));
        let m = assemble(&spec, provider).unwrap();
        // Doc lai noi dung script tu anh FAT la qua nang; thay bang kiem ham sinh.
        let want = crate::ipxeauth::render_phase1(spec.auth.as_ref().unwrap());
        assert!(want.contains("chain https://saas.x/auth/TOK?"));
        assert!(m.files.iter().any(|f| f.ends_with(".iso")));
    }

    #[test]
    fn empty_iso_list_is_error() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::On),
            vec![],
        );
        assert_eq!(assemble(&spec, provider).unwrap_err(), MediaError::NoIso);
    }

    #[test]
    fn unsupported_target_propagates_plan_error() {
        // D1: i386 + UEFI + SB BAT.
        let spec = spec_loose(
            t(TargetArch::I386, Firmware::Uefi, SecureBoot::On),
            vec![iso("a.iso")],
        );
        match assemble(&spec, provider) {
            Err(MediaError::Plan(bootplan::PlanError::I386UefiSecureBootUnsupported)) => {}
            other => panic!("phai la PlanError D1, nhan duoc {other:?}"),
        }
    }

    #[test]
    fn image_size_is_part_start_plus_fat() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        let want = spec.part_start_lba as usize * 512 + spec.fat_bytes as usize;
        assert_eq!(m.image.len(), want);
        // MBR hop le
        assert_eq!(&m.image[510..512], &[0x55, 0xAA]);
        assert_eq!(m.image[446 + 4], mkmedia::PART_TYPE_FAT16_LBA);
    }

    /// `layout` phải cho ra **cùng** danh mục file mà ảnh đóng gói chứa — nếu
    /// lệch thì đường `Sidecar` (chép file rời) và đường đóng gói sẽ khác nhau.
    /// Đây là bất biến của việc tách `layout` khỏi `assemble`.
    #[test]
    fn layout_files_match_packed_image_names() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        let l = layout(&spec, provider).expect("layout phai dung duoc");
        let packed = l.pack(spec.fat_bytes, spec.part_start_lba).expect("pack");
        assert_eq!(l.names(), packed.files, "danh muc phai khop");
        assert!(l.names().iter().any(|f| f == "/a.iso"), "{:?}", l.names());
    }

    #[test]
    fn extra_files_are_placed() {
        let mut spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        spec.extra.push((
            "/boot/grub/x86_64-efi/loopback.mod".to_string(),
            vec![9u8; 100],
        ));
        let m = assemble(&spec, provider).unwrap();
        assert!(m
            .files
            .iter()
            .any(|f| f == "/boot/grub/x86_64-efi/loopback.mod"));
    }

    #[test]
    fn sha256_is_of_whole_image() {
        let spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        let m = assemble(&spec, provider).unwrap();
        assert_eq!(m.sha256, mkmedia::sha256_hex(&m.image));
        // Tất định: lắp hai lần ra cùng ảnh.
        let m2 = assemble(&spec, provider).unwrap();
        assert_eq!(m.sha256, m2.sha256);
    }

    #[test]
    fn sanity_check_flags_missing_config() {
        let mut spec = spec_loose(
            t(TargetArch::X86_64, Firmware::Uefi, SecureBoot::Off),
            vec![iso("a.iso")],
        );
        // Thuc te: tang lap media luon kem cay module (OD-111 bat buoc cho UEFI).
        spec.extra.push((
            "/boot/grub/x86_64-efi/loopback.mod".to_string(),
            vec![7u8; 64],
        ));
        let p = bootplan::plan(&spec.target).unwrap();
        let m = assemble(&spec, provider).unwrap();
        assert!(
            sanity_check(&p, &m.files).is_empty(),
            "{:?}",
            sanity_check(&p, &m.files)
        );
        // Thieu config => canh bao.
        let w = sanity_check(&p, &[]);
        assert!(w.iter().any(|s| s.contains("grub.cfg")), "{w:?}");
    }
}

#[cfg(test)]
mod od191_tests {
    use super::*;
    use crate::bootplan::{Firmware, SecureBoot};
    use crate::table::TableKind;

    fn layout_gpt_bios() -> MediaLayout {
        // Du 1 file bat ky; khong can du bo asset cho bai kiem bo cuc.
        let files = vec![crate::mkmedia::MediaFile::new(
            "/boot/grub/grub.cfg".to_string(),
            b"# cfg".to_vec(),
        )];
        MediaLayout {
            files,
            plan: crate::bootplan::plan(&crate::bootplan::Target::new(
                crate::TargetArch::X86_64,
                Firmware::Bios,
                SecureBoot::NotApplicable,
            ))
            .expect("plan bios"),
        }
    }

    /// `OD-191` LOI THAT: `pack_full` GPT+BIOS truoc day ghi core.img vao byte
    /// 512 = LBA1 = GPT header => xoa bang phan vung => `grub>` shell (do that
    /// VM win10x86 boot anh O4). Bat bien moi: header + bang GPT CON NGUYEN sau
    /// khi nhung boot code, va core.img nam trong phan vung BIOS Boot.
    #[test]
    fn gpt_bios_keeps_gpt_header_and_writes_boot_img() {
        let layout = layout_gpt_bios();
        // boot.img 512 byte gia (mang 440 byte ma khac 0).
        let mut boot = vec![0u8; 512];
        for b in boot[..440].iter_mut() {
            *b = 0x90; // NOP
        }
        let core = vec![0xCCu8; 4096]; // 8 sector
        let built = layout
            .pack_full(32 * 1024 * 1024, 3072, TableKind::Gpt, Some(&boot), Some(&core))
            .expect("pack gpt+bios");
        let img = &built.image;

        // (a) GPT header @LBA1 VAN LA "EFI PART" (khong bi core de).
        assert_eq!(&img[512..520], b"EFI PART", "GPT header @LBA1 phai con nguyen");

        // (b) Bang entry @LBA2: P1 type = BIOS Boot (0xEF02...), P2 = ESP.
        let t = 2 * 512;
        let p1 = &img[t..t + 16];
        // BIOS_BOOT_TYPE GUID little-endian: 16 28 ... (0x21686148-6449-6e6f-...)
        assert_eq!(
            p1.to_vec(),
            crate::table::gpt::BIOS_BOOT_TYPE.to_vec(),
            "P1 phai la BIOS Boot (0xEF02)"
        );
        let esp = &img[t + 128..t + 128 + 16];
        assert_eq!(
            esp.to_vec(),
            crate::table::gpt::ESP_TYPE.to_vec(),
            "P2 phai la ESP"
        );

        // (c) core.img byte dau nam @BIOS Boot (LBA 2048), da them padding 0.
        let b = 2048 * 512;
        assert_eq!(img[b], 0xCC, "core.img @BIOS Boot LBA 2048");

        // (d) boot.img ma da vao LBA0; `patch_boot_img` CO TINH ghi de
        //     kernel_sector @0x5C..0x60 = lba_bios, drive @0x64 = 0xFF — do la
        //     hanh vi DUNG (tro toi core.img). Kiểm mã ngoài vùng patch.
        assert_eq!(&img[0..0x5C], &[0x90u8; 0x5C][..], "boot.img ma @LBA0");
        assert_eq!(&img[0x65..440], &[0x90u8; 440 - 0x65][..], "boot.img ma sau 0x64");
        let ks = u32::from_le_bytes(img[0x5C..0x60].try_into().unwrap());
        assert_eq!(ks, 2048, "boot.img kernel_sector -> BIOS Boot LBA 2048");
        assert_eq!(img[0x64], 0xFF, "boot.img drive = firmware 0xFF");
        assert_eq!(&img[510..512], &[0x55, 0xAA], "MBR signature");
    }

    /// Blocklist cua core phai tro `lba_bios + 1` (proc tiep theo `core`), KHONG
    /// phai LBA2 (dung cho MBR). Thieu patch => diskboot doc LBA2 = bang GPT.
    #[test]
    fn gpt_bios_patches_core_blocklist_to_bios_partition() {
        let layout = layout_gpt_bios();
        let mut boot = vec![0u8; 512];
        boot[..440].fill(0x90);
        let core = vec![0u8; 4096];
        let built = layout
            .pack_full(32 * 1024 * 1024, 3072, TableKind::Gpt, Some(&boot), Some(&core))
            .expect("pack");
        let b = 2048 * 512;
        let start = u32::from_le_bytes(built.image[b + 0x1F4..b + 0x1F8].try_into().unwrap());
        assert_eq!(start, 2048 + 1, "blocklist start = lba_bios + 1");
    }
}
