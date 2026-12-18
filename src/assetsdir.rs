//! `assetsdir.rs` — **thư mục asset** + cây module GRUB cho tầng trên (CLI/HTTP).
//!
//! # Vì sao module này tồn tại (`CH-1066`)
//!
//! [`crate::media`] lắp media từ `asset_of(AssetKind) -> Option<Vec<u8>>` nhưng
//! **không có** chỗ nào đọc asset từ đĩa theo cùng một quy ước. Hai example
//! (`build-usb-content`, `fetch-assets`) mỗi cái tự đặt đường dẫn tuyệt đối
//! riêng, nên đường sản xuất không dùng lại được.
//!
//! Module này chốt **một** quy ước:
//!
//! ```text
//! <assets-dir>/<file_name ghim>       # phẳng, đúng tên trong assets::PINNED
//! ```
//!
//! Đây **chính là** bố cục mà [`crate::fetch::ensure`] ghi ra
//! ([`crate::assets::PinnedAsset::file_name`]), nên `fetch-assets` lấy về rồi
//! truyền thẳng `--assets-dir` là dùng được — không có bước đổi tên.
//!
//! # Ba tính chất bắt buộc
//!
//! 1. **Fail closed:** chỉ asset `Presence::Good` (đúng size + sha256 ghim) mới
//!    được dùng; thiếu/sai hash đều chặn **trước khi** ghi ra đĩa.
//!    `Presence::NotPinned` (bảng ghim cố ý để trống — GRUB2 theo distro) cũng
//!    chặn; tầng gọi chỉ được dùng khi người dùng đã nói rõ (`--allow-unpinned`)
//!    và **in cảnh báo** — module không tự nới.
//! 2. **Không tự đoán:** loại asset lấy từ [`crate::assets::required_for`] theo
//!    [`BootPlan`]; module này không tự thêm/bớt.
//! 3. **Không path traversal:** đích trong ảnh FAT luôn bắt đầu `/` và không
//!    chứa `..`/`\`; tên thư mục module nằm trong allowlist của GRUB2.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::assets::{self, AssetKind, Presence};
use crate::bootplan::{BootPlan, Firmware, SecureBoot, Target};
use crate::mkmedia::MediaFile;
use crate::TargetArch;

/// Tên thư mục module GRUB2 hợp lệ (`$prefix/<tên>/`).
///
/// Danh sách lấy từ chính `bootplan` (`GrubFlavor`); giữ ở đây để kiểm tham số
/// CLI trước khi chạm đĩa.
pub const GRUB_MODULE_DIRS: &[&str] = &["i386-pc", "i386-efi", "x86_64-efi", "arm64-efi"];

/// Mọi tổ hợp `arch × firmware × Secure Boot` mà `bootplan` chấp nhận.
///
/// Dùng cho GUI/HTTP (`/api/media/targets`) và test "không bỏ sót tổ hợp":
/// danh sách này phải khớp **chính xác** kết quả `bootplan::plan`, không tự thêm
/// tổ hợp mà `plan` từ chối (`D1`: i386+UEFI+SB; BIOS+SB; arm64+BIOS).
pub const TARGETS: &[&str] = &[
    "x86_64-bios",
    "x86_64-uefi-sb",
    "x86_64-uefi-nosb",
    "i386-bios",
    "i386-uefi-nosb",
    "aarch64-uefi-sb",
    "aarch64-uefi-nosb",
];

/// Phân giải `--target` của CLI thành [`Target`].
///
/// Dạng nhận: `<arch>-<bios|uefi>` với UEFI **bắt buộc** nêu rõ Secure Boot:
///
/// * `x86_64-bios`, `i386-bios` (BIOS không có SB)
/// * `x86_64-uefi-sb`, `x86_64-uefi-nosb`
/// * `i386-uefi-nosb` (i386 + UEFI + SB bị `bootplan` từ chối)
/// * `aarch64-uefi-sb`, `aarch64-uefi-nosb` (arm64 không có BIOS)
///
/// Alias arch: `amd64`/`x64` -> `x86_64`, `arm64`/`aa64` -> `aarch64`.
/// UEFI thiếu `-sb`/`-nosb` bị từ chối thay vì đoán — chọn sai làm media không
/// boot được trên máy bật Secure Boot.
pub fn parse_target(s: &str) -> Result<Target, String> {
    let parts: Vec<String> = s
        .trim()
        .to_ascii_lowercase()
        .split('-')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 2 {
        return Err(format!(
            "target `{s}` is malformed — use <arch>-<bios|uefi>[-sb|-nosb]"
        ));
    }
    let arch = match parts[0].as_str() {
        "x86_64" | "amd64" | "x64" => TargetArch::X86_64,
        "i386" | "i686" | "x86" => TargetArch::I386,
        "aarch64" | "arm64" | "aa64" => TargetArch::Aarch64,
        other => return Err(format!("arch `{other}` is not supported (x86_64|i386|aarch64)")),
    };
    match parts[1].as_str() {
        "bios" => {
            if parts.len() != 2 {
                return Err(format!("`{s}`: BIOS has no Secure Boot, dropping the trailing part"));
            }
            Ok(Target::new(arch, Firmware::Bios, SecureBoot::NotApplicable))
        }
        "uefi" => {
            let sb = match parts.get(2).map(|p| p.as_str()) {
                Some("sb") => SecureBoot::On,
                Some("nosb") => SecureBoot::Off,
                _ => {
                    return Err(format!(
                        "`{s}`: UEFI must state Secure Boot — add `-sb` or `-nosb`"
                    ))
                }
            };
            if parts.len() != 3 {
                return Err(format!("`{s}`: too many parts, use <arch>-uefi-sb|nosb"));
            }
            Ok(Target::new(arch, Firmware::Uefi, sb))
        }
        other => Err(format!("firmware `{other}` is not supported (bios|uefi)")),
    }
}

/// Trạng thái một asset bắt buộc trong thư mục người dùng chỉ định.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetStatus {
    pub kind: AssetKind,
    /// Tên file phải có trong `--assets-dir` (rỗng nếu chưa ghim).
    pub file_name: &'static str,
    pub presence: Presence,
}

impl AssetStatus {
    /// Chỉ `Good` mới dùng được: `Corrupt`/`Missing`/`NotPinned` đều chặn.
    pub fn usable(&self) -> bool {
        self.presence == Presence::Good
    }

    /// File có mặt trên đĩa, **kể cả** khi chưa ghim hash.
    ///
    /// Dùng cho nhánh opt-in của CLI (`--allow-unpinned`): tầng gọi phải nói
    /// rõ là chấp nhận file không kiểm được hash, không được tự đoán.
    pub fn file_present(&self, dir: &Path) -> bool {
        !self.file_name.is_empty() && dir.join(self.file_name).is_file()
    }
}

/// Thư mục asset phẳng theo [`assets::PinnedAsset::file_name`].
#[derive(Debug, Clone)]
pub struct AssetDir {
    dir: PathBuf,
}

impl AssetDir {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        AssetDir { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Trạng thái **từng** asset bắt buộc cho `plan`, giữ đúng thứ tự
    /// [`assets::required_for`] (để thông báo CLI ổn định).
    ///
    /// Đọc + kiểm size/sha256 thật ([`crate::fetch::present`]), không chỉ `exists()`.
    pub fn status(&self, plan: &BootPlan, arch: TargetArch) -> Vec<AssetStatus> {
        assets::required_for(plan, arch)
            .into_iter()
            .map(|kind| AssetStatus {
                kind,
                file_name: assets::pinned(kind).map(|p| p.file_name).unwrap_or(""),
                presence: crate::fetch::present(kind, &self.dir),
            })
            .collect()
    }

    /// Đọc nội dung một asset theo tên ghim. `None` khi thiếu file/chưa ghim.
    ///
    /// **Không** kiểm hash ở đây: [`crate::media::layout`] kiểm lần nữa khi
    /// `strict_hash` (mặc định `true`), và `status()` đã chặn trước đó.
    pub fn read(&self, kind: AssetKind) -> Option<Vec<u8>> {
        let pin = assets::pinned(kind)?;
        std::fs::read(self.dir.join(pin.file_name)).ok()
    }

    /// Closure để truyền thẳng cho [`crate::media::layout`].
    pub fn reader(&self) -> impl Fn(AssetKind) -> Option<Vec<u8>> + '_ {
        move |kind| self.read(kind)
    }
}

/// Đọc **cây module GRUB2** và đặt dưới `/boot/grub/<subdir>/`.
///
/// `subdir` phải nằm trong [`GRUB_MODULE_DIRS`] — chặn `..`/đường dẫn tuyệt đối
/// từ tham số CLI. Kết quả sắp xếp theo đường dẫn đích để lần dựng sau giống
/// hệt lần trước (so sánh/ghim được).
pub fn read_grub_modules(subdir: &str, dir: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    if !GRUB_MODULE_DIRS.contains(&subdir) {
        return Err(format!(
            "module directory `{subdir}` is invalid (only {})",
            GRUB_MODULE_DIRS.join("|")
        ));
    }
    if !dir.is_dir() {
        return Err(format!("not a directory: {}", dir.display()));
    }

    let mut rel: Vec<PathBuf> = Vec::new();
    walk(dir, dir, &mut rel)?;
    rel.sort();

    let mut out = Vec::with_capacity(rel.len());
    for r in rel {
        let data = std::fs::read(dir.join(&r))
            .map_err(|e| format!("doc {}: {e}", dir.join(&r).display()))?;
        let name = r
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        out.push((format!("/boot/grub/{subdir}/{name}"), data));
    }
    Ok(out)
}

/// `CH-1253`: bộ công cụ GRUB2 (`grub-mkimage` + cây module) đã sẵn sàng chưa.
///
/// Bộ công cụ phải có `grub-mkimage(.exe)` **và** `i386-pc/boot.img` — đúng hai
/// thứ đường Legacy cần để sinh `core.img` và ghi 440 byte mã boot vào MBR.
pub fn toolkit_ready(dir: &Path) -> bool {
    (dir.join("grub-mkimage.exe").is_file() || dir.join("grub-mkimage").is_file())
        && dir.join("i386-pc").join("boot.img").is_file()
}

/// `CH-1253`: giải nén `grub-2.16-for-windows.zip` trong `assets` thành
/// `<assets>/grub-toolkit/` để `grub-mkimage` dùng được.
///
/// Vì sao cần: media GUI trước đây không truyền `--grub-toolkit` ⇒ không có
/// `core.img`/`boot.img` ⇒ MBR trống 440 byte ⇒ firmware BIOS không thấy mã
/// boot. Hàm này tự bóc gói đã ghim hash (`AssetKind::GrubWindowsZip`) nên
/// người dùng không phải cài 7-Zip hay giải nén tay.
///
/// Trả `Some(dir)` khi sẵn sàng; `None` khi chưa có zip (chưa tải) — không lỗi,
/// media vẫn dựng được nhưng chỉ có nhánh UEFI.
pub fn ensure_grub_toolkit(assets: &Path) -> Result<Option<PathBuf>, String> {
    let dir = assets.join("grub-toolkit");
    if toolkit_ready(&dir) {
        return Ok(Some(dir));
    }
    let zip_path = assets.join("grub-2.16-for-windows.zip");
    if !zip_path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&zip_path).map_err(|e| format!("doc {}: {e}", zip_path.display()))?;
    extract_zip_to(&bytes, &dir)?;
    if toolkit_ready(&dir) {
        Ok(Some(dir))
    } else {
        Err(format!(
            "{} is missing grub-mkimage/i386-pc after extraction",
            dir.display()
        ))
    }
}

/// Giải nén toàn bộ `.zip` vào `dest`, bỏ **một** thành phần gốc chung
/// (`grub-2.16-for-windows/`). Từ chối đường dẫn tuyệt đối/`..` (chống thoát
/// thư mục).
fn extract_zip_to(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("zip hong: {e}"))?;
    std::fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    for i in 0..zip.len() {
        let mut f = zip
            .by_index(i)
            .map_err(|e| format!("zip entry {i}: {e}"))?;
        let raw = f.name().replace('\\', "/");
        // Chan truoc khi bo thanh phan goc: `/evil` se bi `split_once('/')`
        // bien thanh `evil` (mat dau tuyet doi), va `C:/evil` lam `Path::join`
        // bo qua thu muc dich.
        if raw.starts_with('/') || raw.contains(':') {
            return Err(format!("unsafe zip entry: {raw}"));
        }
        // Zip ghim co thu muc goc `grub-2.16-for-windows/` => bo thanh phan dau.
        let mut rel = raw.split_once('/').map(|(_, r)| r).unwrap_or("").to_string();
        // Directory entry ket thuc bang `/` (`grub-2.16-for-windows/themes/`).
        // Neu giu dau `/` thi `split('/')` sinh segment rong cuoi va bi tu choi
        // nhu duong dan thoat thu muc — do la ly do `unsafe zip entry` tren zip
        // that (`CH-1293`). Bo dau phan cach cuoi truoc khi kiem.
        while rel.ends_with('/') {
            rel.pop();
        }
        if rel.is_empty() {
            continue;
        }
        // Chan `..`, segment rong, duong dan tuyet doi va tien to o dia Windows
        // (`C:/...`) — `Path::join` se bo `dest` neu gap duong dan tuyet doi.
        if rel.starts_with('/')
            || rel.split('/').any(|p| p.is_empty() || p == "." || p == "..")
            || rel.contains(':')
        {
            return Err(format!("unsafe zip entry: {raw}"));
        }
        // Windows nhan `/` lam dau phan cach nen `join` la du.
        let out = dest.join(&rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("create {}: {e}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let mut data = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut data)
            .map_err(|e| format!("doc entry {raw}: {e}"))?;
        std::fs::write(&out, data).map_err(|e| format!("write {}: {e}", out.display()))?;
    }
    Ok(())
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("doc {}: {e}", dir.display()))?;
    for e in rd {
        let e = e.map_err(|e| format!("doc {}: {e}", dir.display()))?;
        let p = e.path();
        let ty = e
            .file_type()
            .map_err(|e| format!("stat {}: {e}", p.display()))?;
        if ty.is_dir() {
            walk(root, &p, out)?;
        } else if ty.is_file() {
            let r = p
                .strip_prefix(root)
                .map_err(|_| format!("{} is outside {}", p.display(), root.display()))?;
            out.push(r.to_path_buf());
        }
    }
    Ok(())
}

/// Tổng số byte nội dung sẽ nằm trên phân vùng boot.
pub fn total_bytes(files: &[MediaFile]) -> u64 {
    files.iter().map(|f| f.data.len() as u64).sum()
}

/// Ghi nội dung media ra **thư mục** (đường `Sidecar`/`OD-133`, không phải ảnh).
///
/// Từ chối thư mục đích **không rỗng** để không trộn file của lần dựng trước
/// (media cũ + mới = cây sai, khó phát hiện). Ghi qua
/// [`crate::fetch::write_atomic`] (`.part` + rename).
pub fn write_tree(files: &[MediaFile], out_dir: &Path) -> Result<usize, String> {
    write_tree_theo_doi(files, out_dir, |_, _| false)
}

/// Như [`write_tree`] nhưng **báo tiến độ** và **huỷ được** (job GUI nền).
///
/// `tien_do(da_ghi, tong_file)` được gọi một lần với `(0, tong)` trước khi ghi
/// và sau **mỗi** file ghi xong. Trả `true` ⇒ dừng ngay và trả `Err("cancelled")`;
/// người gọi phân biệt huỷ với lỗi bằng cờ huỷ của chính mình. Chữ ký này giữ
/// [`write_tree`] cũ nguyên hành vi (`|_, _| false`).
pub fn write_tree_theo_doi<F>(
    files: &[MediaFile],
    out_dir: &Path,
    mut tien_do: F,
) -> Result<usize, String>
where
    F: FnMut(usize, usize) -> bool,
{
    if out_dir.exists() {
        if !out_dir.is_dir() {
            return Err(format!("{} is not a directory", out_dir.display()));
        }
        let mut rd =
            std::fs::read_dir(out_dir).map_err(|e| format!("doc {}: {e}", out_dir.display()))?;
        if rd.next().is_some() {
            return Err(format!(
                "target directory is not empty: {} — delete it before use",
                out_dir.display()
            ));
        }
    }
    let total = files.len();
    if tien_do(0, total) {
        return Err("cancelled".to_string());
    }
    let mut n = 0usize;
    for f in files {
        let rel = f
            .path
            .strip_prefix('/')
            .ok_or_else(|| format!("path inside the image must start with `/`: {}", f.path))?;
        if rel
            .split('/')
            .any(|c| c == ".." || c == "." || c.is_empty())
        {
            return Err(format!("path inside the image is invalid: {}", f.path));
        }
        if rel.contains('\\') {
            return Err(format!("path inside the image must use `/`: {}", f.path));
        }
        let dst = out_dir.join(rel);
        crate::fetch::write_atomic(&dst, &f.data)
            .map_err(|e| format!("write {}: {e}", dst.display()))?;
        n += 1;
        if tien_do(n, total) {
            return Err("cancelled".to_string());
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootplan::plan;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sezoy-assetsdir-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn targets_const_matches_every_combination_plan_accepts() {
        fn arch_name(a: TargetArch) -> &'static str {
            match a {
                TargetArch::X86_64 => "x86_64",
                TargetArch::I386 => "i386",
                TargetArch::Aarch64 => "aarch64",
            }
        }
        // Moi ten trong TARGETS phai parse + plan duoc.
        for t in TARGETS {
            let target = parse_target(t).unwrap();
            assert!(plan(&target).is_ok(), "TARGETS co cap plan tu choi: {t}");
        }
        // Chieu nguoc: moi to hop `plan` chap nhan ma CLI dien ta duoc
        // (`bios` hoac `uefi-sb|nosb`) phai co trong TARGETS. To hop
        // `Uefi + NotApplicable` co y KHONG dien ta duoc — `parse_target` tu
        // choi thay vi doan Secure Boot.
        let mut accepted = Vec::new();
        for arch in [TargetArch::X86_64, TargetArch::I386, TargetArch::Aarch64] {
            for fw in [Firmware::Bios, Firmware::Uefi] {
                for sb in [SecureBoot::NotApplicable, SecureBoot::Off, SecureBoot::On] {
                    if plan(&Target::new(arch, fw, sb)).is_err() {
                        continue;
                    }
                    let id = match (fw, sb) {
                        (Firmware::Bios, SecureBoot::NotApplicable) => {
                            format!("{}-bios", arch_name(arch))
                        }
                        (Firmware::Uefi, SecureBoot::On) => {
                            format!("{}-uefi-sb", arch_name(arch))
                        }
                        (Firmware::Uefi, SecureBoot::Off) => {
                            format!("{}-uefi-nosb", arch_name(arch))
                        }
                        (Firmware::Uefi, SecureBoot::NotApplicable) => {
                            let ambiguous = format!("{}-uefi", arch_name(arch));
                            assert!(
                                parse_target(&ambiguous).is_err(),
                                "phai tu choi `{ambiguous}`"
                            );
                            continue;
                        }
                        (Firmware::Bios, _) => panic!("plan nhan BIOS co Secure Boot"),
                    };
                    assert!(TARGETS.contains(&id.as_str()), "thieu to hop {id}");
                    accepted.push(id);
                }
            }
        }
        assert_eq!(
            accepted.len(),
            TARGETS.len(),
            "so to hop lech: {accepted:?}"
        );
    }

    #[test]
    fn parse_target_accepts_documented_forms() {
        let t = parse_target("x86_64-uefi-sb").unwrap();
        assert_eq!(t.arch, TargetArch::X86_64);
        assert_eq!(t.firmware, Firmware::Uefi);
        assert_eq!(t.secure_boot, SecureBoot::On);

        let t = parse_target("AMD64-BIOS").unwrap();
        assert_eq!(t.arch, TargetArch::X86_64);
        assert_eq!(t.firmware, Firmware::Bios);
        assert_eq!(t.secure_boot, SecureBoot::NotApplicable);

        let t = parse_target("arm64-uefi-nosb").unwrap();
        assert_eq!(t.arch, TargetArch::Aarch64);
        assert_eq!(t.secure_boot, SecureBoot::Off);

        let t = parse_target("i386-uefi-nosb").unwrap();
        assert_eq!(t.arch, TargetArch::I386);
        assert_eq!(t.secure_boot, SecureBoot::Off);
    }

    #[test]
    fn parse_target_rejects_ambiguous_or_unknown() {
        for bad in [
            "x86_64-uefi",    // thieu lua chon SB
            "x86_64",         // thieu firmware
            "mips-bios",      // arch la
            "x86_64-bios-sb", // BIOS khong co SB
            "x86_64-uefi-sb-on",
            "x86_64-efi", // firmware la
        ] {
            assert!(parse_target(bad).is_err(), "phai tu choi `{bad}`");
        }
    }

    #[test]
    fn parse_target_combines_with_plan_guards() {
        // i386 + UEFI + SB: parse duoc, nhung `plan` phai tu choi (D1).
        let t = parse_target("i386-uefi-sb").unwrap();
        assert!(plan(&t).is_err());
        let t = parse_target("aarch64-bios").unwrap();
        assert!(plan(&t).is_err());
    }

    #[test]
    fn status_reports_missing_and_corrupt_without_trusting_names() {
        let d = tmp("status");
        // File dung TEN nhung noi dung sai => Corrupt, khong phai Good.
        std::fs::write(d.join("ipxe.efi"), b"khong phai ipxe").unwrap();
        let t = parse_target("x86_64-uefi-sb").unwrap();
        let p = plan(&t).unwrap();
        let st = AssetDir::new(&d).status(&p, t.arch);

        let ipxe = st.iter().find(|s| s.kind == AssetKind::IpxeBinary).unwrap();
        assert!(matches!(ipxe.presence, Presence::Corrupt { .. }));
        assert!(!ipxe.usable());

        let shim = st.iter().find(|s| s.kind == AssetKind::IpxeShim).unwrap();
        assert_eq!(shim.presence, Presence::Missing);
        assert!(!st.iter().any(|s| s.usable()));

        // `OD-191`: GRUB2 shim DA ghim hash (nguon distro amd64) => thieu file
        // la `Missing`; `file_present` van phan anh dung file tren dia. Viet sai
        // noi dung => KHONG duoc coi la `Good` (hash kiem that).
        let grub_shim = st.iter().find(|s| s.kind == AssetKind::GrubShim).unwrap();
        assert_eq!(grub_shim.presence, Presence::Missing);
        assert!(!grub_shim.file_present(&d));
        std::fs::write(d.join("shimx64.efi"), b"shim distro").unwrap();
        assert!(grub_shim.file_present(&d));

        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn reader_uses_pinned_file_name_and_refuses_unknown() {
        let d = tmp("reader");
        std::fs::write(d.join("ipxe.efi"), b"noi dung").unwrap();
        let ad = AssetDir::new(&d);
        assert_eq!(
            ad.read(AssetKind::IpxeBinary).as_deref(),
            Some(&b"noi dung"[..])
        );
        assert!(ad.read(AssetKind::GrubShim).is_none());

        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn grub_modules_map_under_prefix_and_are_sorted() {
        let d = tmp("modules");
        std::fs::create_dir_all(d.join("nested")).unwrap();
        std::fs::write(d.join("z.mod"), b"z").unwrap();
        std::fs::write(d.join("nested/a.mod"), b"a").unwrap();

        let files = read_grub_modules("x86_64-efi", &d).unwrap();
        let names: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "/boot/grub/x86_64-efi/nested/a.mod",
                "/boot/grub/x86_64-efi/z.mod"
            ]
        );

        assert!(read_grub_modules("../etc", &d).is_err());
        assert!(read_grub_modules("/abs", &d).is_err());
        assert!(read_grub_modules("x86_64-efi", &d.join("khong-co")).is_err());

        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn write_tree_refuses_non_empty_target_and_rejects_bad_paths() {
        let d = tmp("tree");
        let files = vec![
            MediaFile::new("/EFI/BOOT/BOOTX64.EFI", b"x".to_vec()),
            MediaFile::new("/autoexec.ipxe", b"y".to_vec()),
        ];
        assert_eq!(write_tree(&files, &d).unwrap(), 2);
        assert!(d.join("EFI/BOOT/BOOTX64.EFI").is_file());
        assert!(write_tree(&files, &d).is_err(), "lan 2 phai tu choi");

        let d2 = tmp("tree-bad");
        for bad in ["/../x", "/a//b", "/a\\b", "khong-slash"] {
            let f = vec![MediaFile::new(bad, Vec::new())];
            assert!(write_tree(&f, &d2).is_err(), "phai tu choi `{bad}`");
        }
        let clean = vec![MediaFile::new("/ok/SHORT.TXT", b"ok".to_vec())];
        assert_eq!(write_tree(&clean, &d2).unwrap(), 1);

        std::fs::remove_dir_all(&d).unwrap();
        std::fs::remove_dir_all(&d2).unwrap();
    }

    #[test]
    fn write_tree_theo_doi_bao_tien_do_va_huy_duoc() {
        let files = vec![
            MediaFile::new("/a.txt", b"a".to_vec()),
            MediaFile::new("/b.txt", b"b".to_vec()),
            MediaFile::new("/c.txt", b"c".to_vec()),
        ];

        // Ghi đủ: callback nhận (0,3) rồi (1,3),(2,3),(3,3) theo thứ tự tăng.
        let d = tmp("tree-td");
        let mut moc: Vec<(usize, usize)> = Vec::new();
        let n = write_tree_theo_doi(&files, &d, |da, tong| {
            moc.push((da, tong));
            false
        })
        .unwrap();
        assert_eq!(n, 3);
        assert_eq!(moc, vec![(0, 3), (1, 3), (2, 3), (3, 3)]);
        std::fs::remove_dir_all(&d).unwrap();

        // Huỷ ở file thứ 2: dừng ngay, trả lỗi, file thứ 3 không được ghi.
        let d2 = tmp("tree-huy");
        let mut dem = 0usize;
        let e = write_tree_theo_doi(&files, &d2, |_da, _tong| {
            dem += 1;
            // dem=1 la moc (0,3) -> tiep; dem=2 la sau file 1 -> huy.
            dem >= 2
        })
        .unwrap_err();
        assert_eq!(e, "cancelled");
        assert!(d2.join("a.txt").is_file());
        assert!(
            !d2.join("b.txt").exists(),
            "file sau diem huy khong duoc ghi"
        );
        std::fs::remove_dir_all(&d2).unwrap();
    }

    #[test]
    fn total_bytes_sums_content_not_paths() {
        let files = vec![
            MediaFile::new("/a", vec![1, 2, 3]),
            MediaFile::new("/b", vec![4, 5]),
        ];
        assert_eq!(total_bytes(&files), 5);
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                if let Some(d) = name.strip_suffix('/') {
                    w.add_directory(d, opts).unwrap();
                } else {
                    w.start_file(*name, opts).unwrap();
                    w.write_all(data).unwrap();
                }
            }
            w.finish().unwrap();
        }
        buf
    }

    /// `CH-1253`: bóc `grub-2.16-for-windows.zip` bỏ thư mục gốc, để
    /// `grub-mkimage` + `i386-pc/boot.img` nằm đúng chỗ.
    #[test]
    fn ensure_grub_toolkit_extracts_and_strips_root() {
        let dir = std::env::temp_dir().join(format!("tk1253-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip = make_zip(&[
            ("grub-2.16-for-windows/grub-mkimage.exe", b"MK"),
            ("grub-2.16-for-windows/i386-pc/boot.img", b"BOOTIMG"),
        ]);
        std::fs::write(dir.join("grub-2.16-for-windows.zip"), &zip).unwrap();
        let got = ensure_grub_toolkit(&dir).unwrap().expect("co toolkit");
        assert!(got.join("grub-mkimage.exe").is_file());
        assert!(got.join("i386-pc").join("boot.img").is_file());
        // Lần 2 dùng lại thư mục đã bóc, không lỗi.
        assert_eq!(ensure_grub_toolkit(&dir).unwrap(), Some(got.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_grub_toolkit_none_without_zip() {
        let dir = std::env::temp_dir().join(format!("tk1253-none-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(ensure_grub_toolkit(&dir).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `CH-1293`: zip GRUB that su co entry thu muc ket thuc `/`. Truoc day
    /// `split('/')` sinh segment rong cuoi ⇒ `ensure_grub_toolkit` luon loi
    /// `unsafe zip entry: grub-2.16-for-windows/themes/` va MBR mat nhanh BIOS.
    #[test]
    fn ensure_grub_toolkit_accepts_directory_entries() {
        let dir = std::env::temp_dir().join(format!("tk1293-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip = make_zip(&[
            ("grub-2.16-for-windows/", b""),
            ("grub-2.16-for-windows/themes/", b""),
            ("grub-2.16-for-windows/themes/starfield/", b""),
            ("grub-2.16-for-windows/i386-pc/", b""),
            ("grub-2.16-for-windows/grub-mkimage.exe", b"MK"),
            ("grub-2.16-for-windows/i386-pc/boot.img", b"BOOTIMG"),
        ]);
        std::fs::write(dir.join("grub-2.16-for-windows.zip"), &zip).unwrap();
        let got = ensure_grub_toolkit(&dir).unwrap().expect("co toolkit");
        assert!(got.join("grub-mkimage.exe").is_file());
        assert!(got.join("i386-pc").join("boot.img").is_file());
        assert!(got.join("themes").join("starfield").is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `CH-1293`: van tu choi `..`, segment rong, duong dan tuyet doi va o dia
    /// Windows — chi noi long dau `/` cua entry thu muc, khong noi long chot an toan.
    #[test]
    fn extract_zip_rejects_unsafe_entries() {
        for (i, bad) in [
            "grub-2.16-for-windows/../evil.txt",
            "grub-2.16-for-windows/./evil.txt",
            "grub-2.16-for-windows//evil.txt",
            "/evil.txt",
            "grub-2.16-for-windows/C:/evil.txt",
        ]
        .iter()
        .enumerate()
        {
            let dest = std::env::temp_dir().join(format!(
                "zip1293-bad-{}-{i}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dest);
            let zip = make_zip(&[(bad, b"x")]);
            let got = extract_zip_to(&zip, &dest);
            assert!(got.is_err(), "phai tu choi entry {bad}: {got:?}");
            assert!(
                !dest.join("evil.txt").exists(),
                "khong duoc ghi file ngoai {dest:?}"
            );
            let _ = std::fs::remove_dir_all(&dest);
        }
    }
}
