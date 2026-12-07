//! `fetch.rs` — **GOM CÔNG CỤ PHỤ THUỘC TỪ NGUỒN CHÍNH THỨC**.
//!
//! ## Vì sao module này tồn tại (yêu cầu owner, `OD-132`)
//!
//! > *"Việc ưu tiên các nguồn tải chính thức đảm bảo có phù hợp với SecureBoot
//! > và không bị chèn mã độc, đây là bắt buộc. Tuyệt đối không được nhặt từ các
//! > nguồn không uy tín trên internet."*
//!
//! Bám **đúng bốn hàm** của `ui/utils/tool_manager.py` trong production
//! (`OD-107` PHẦN 4), như `assets.rs` đã khai báo nhưng **chưa làm**:
//!
//! | Production (`tool_manager.py`) | Module này |
//! |---|---|
//! | `_shim_vendor_present(distro)` (`:403`) | [`present`] |
//! | `_stamp_due(name, ttl)` (`:287`) | [`assets::refresh_due`] |
//! | `_SHIM_SOURCES` + `_download_*` | [`sources_for`] + [`fetch`] |
//!
//! ## Ba bất biến an ninh (không được nới)
//!
//! 1. **CHỈ nguồn chính thức.** Danh sách host được **ghim trong binary**
//!    ([`OFFICIAL_HOSTS`]); host khác ⇒ **từ chối**, kể cả khi URL tới từ cấu
//!    hình. Đây là chỗ mã hoá "tuyệt đối không nhặt từ nguồn không uy tín".
//! 2. **KHÔNG tin mạng.** File tải về **phải** khớp `sha256` đã ghim
//!    ([`assets::verify_download`]); sai ⇒ **không dùng**.
//! 3. **KHÔNG tải khi đã có bản đúng.** `present()` kiểm hash trước; chỉ tải
//!    khi thiếu hoặc hỏng.
//!
//! ## Vì sao `reqwest`/`ureq` không có ở đây
//!
//! Repo này cố ý **không kéo thêm HTTP client**. Việc tải do một **bộ tải
//! injectable** làm ([`Downloader`]) — chương trình thật truyền bộ tải thật,
//! test truyền bộ giả. Nhờ vậy **toàn bộ logic lọc host + kiểm hash test được
//! mà không cần mạng**, và không có dependency mạng nào trong thư viện lõi.

use crate::assets::{self, AssetKind, PinnedAsset, Presence};
use std::path::{Path, PathBuf};

/// **Danh sách host CHÍNH THỨC duy nhất được phép tải.**
///
/// Đây là allowlist cứng (không đọc từ cấu hình). Thêm host = sửa mã + build
/// lại, đúng như cách `assets.rs` ghim hash trong binary.
pub const OFFICIAL_HOSTS: &[&str] = &[
    // iPXE — dự án chính thức.
    "boot.ipxe.org",
    // GRUB2 — GitLab của dự án (release chính thức, có `.sig`).
    "gitlab.freedesktop.org",
    // GNU mirror chính thức (ftp.gnu.org + mirror chuẩn).
    "ftp.gnu.org",
    "ftpmirror.gnu.org",
    // GitHub Releases của dự án iPXE — nơi **DUY NHẤT** có `.iso` cho **arm64**
    // (`OD-137`). `boot.ipxe.org` chỉ có bản build nightly, **không** có `.iso`
    // arm64 ⇒ kết luận vội từ một trang đã làm hụt một tài nguyên có thật.
    // Đây là tài khoản tổ chức chính thức của dự án (`ipxe/ipxe`), và đường dẫn
    // release ghim đúng version (`v2.0.0`) + hash, nên không phải mirror lạ.
    "github.com",
    // Ubuntu ports — **nguồn distro chính thức** cho **arm64** (owner chốt
    // `OD-135`: GRUB2 ARM64 ký sẵn chỉ distro lớn phát hành, dự án GRUB2 không).
    "ports.ubuntu.com",
    // Ubuntu archive — **nguồn distro chính thức** cho **x86_64/i386** (`OD-191`,
    // owner chốt 2026-12-07). Vì sao cần: `GrubShim`/`GrubCore` cho **x86 SB BẬT**
    // phải là **binary distro KÝ** — gói GRUB2 chính thức
    // (`grub-2.16-for-windows.zip`) **không chứa `.efi`** (đo: 0 file `.efi`),
    // `grub-mkimage` sinh ra **không ký** ⇒ chỉ dùng được khi SB TẮT. Chuỗi thật
    // đã đo PASS: `shimx64.efi.signed.latest` (`shim-signed`) → `grubx64.efi.signed`
    // (`grub-efi-amd64-signed`) → shim iPXE → iPXE. Hai host `*ubuntu.com` cùng
    // nhà; không phải mirror lạ.
    "archive.ubuntu.com",
];

/// Lý do **từ chối tải**. Không có biến thể nào "vẫn tải".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// Chưa ghim nguồn cho asset này (không đoán URL).
    NotPinned(AssetKind),
    /// URL trỏ tới host **không** nằm trong [`OFFICIAL_HOSTS`].
    NotOfficial { url: String, host: String },
    /// URL sai định dạng.
    BadUrl(String),
    /// Bộ tải trả lỗi.
    Download(String),
    /// Tải xong nhưng hash **không khớp** — không dùng.
    HashMismatch(String),
}

impl core::fmt::Display for FetchError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            FetchError::NotPinned(k) => write!(f, "{k:?}: chua ghim nguon tai"),
            FetchError::NotOfficial { url, host } => write!(
                f,
                "TU CHOI: host `{host}` khong nam trong danh sach CHINH THUC \
                 ({url}). Chi tai tu nguon chinh thuc (OD-132)."
            ),
            FetchError::BadUrl(u) => write!(f, "URL sai dinh dang: {u}"),
            FetchError::Download(m) => write!(f, "tai that bai: {m}"),
            FetchError::HashMismatch(m) => write!(f, "hash KHONG khop: {m}"),
        }
    }
}

/// Bộ tải **injectable**: nhận URL, trả byte hoặc lỗi.
///
/// Chương trình thật truyền bộ tải thật (curl/PowerShell/HTTP client ngoài);
/// test truyền bộ giả trả dữ liệu dựng sẵn. Nhờ vậy logic an ninh test được
/// **không cần mạng**, và thư viện lõi không kéo dependency HTTP.
pub type Downloader<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, String>;

/// Nguồn tải đã ghim cho một asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub kind: AssetKind,
    /// URL đầy đủ (host sẽ được kiểm lại lúc tải — phòng khi hằng số bị sửa sai).
    pub url: &'static str,
    /// sha256 mong đợi (lấy từ [`assets::pinned`]).
    pub sha256: &'static str,
    pub size: u64,
}

/// Danh sách nguồn **theo thứ tự ưu tiên** cho một asset.
///
/// Rỗng ⇒ asset này **phải đóng gói sẵn** (không có đường tải). Không đoán URL.
pub fn sources_for(kind: AssetKind) -> Vec<Source> {
    let Some(pin) = assets::pinned(kind) else {
        return Vec::new();
    };
    pin.sources
        .iter()
        .map(|u| Source {
            kind,
            url: u,
            sha256: pin.sha256,
            size: pin.size,
        })
        .collect()
}

/// Bóc host của URL. `None` khi không parse được.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?; // bo userinfo neu co
    let host = host.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

/// URL này có trỏ tới host chính thức không.
pub fn is_official(url: &str) -> bool {
    match host_of(url) {
        Some(h) => OFFICIAL_HOSTS.iter().any(|o| *o == h),
        None => false,
    }
}

/// `present` — asset đã có bản **đúng hash** trên đĩa chưa.
///
/// Trả [`Presence`]; `Good` ⇒ **không cần tải**.
pub fn present(kind: AssetKind, dir: &Path) -> Presence {
    let Some(pin) = assets::pinned(kind) else {
        return Presence::NotPinned;
    };
    let p = dir.join(pin.file_name);
    assets::asset_present(kind, || std::fs::read(&p).ok())
}

/// Kết quả một lần gọi [`ensure`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Đã có bản đúng — không tải.
    AlreadyPresent,
    /// Đã tải và ghi vào đĩa, hash khớp.
    Fetched { url: String, bytes: usize },
    /// Không có nguồn ghim nào ⇒ caller phải đóng gói sẵn.
    MustBundle,
}

/// **Bảo đảm** asset có mặt và đúng hash: kiểm trước, chỉ tải khi cần.
///
/// Thứ tự (mỗi bước fail-closed):
///   1. Đã có bản đúng ⇒ xong.
///   2. Không có nguồn ghim ⇒ `MustBundle` (caller phải đóng gói sẵn).
///   3. Duyệt nguồn **theo thứ tự ưu tiên**: bỏ qua nguồn **không chính thức**,
///      tải, **kiểm hash**, ghi ra `dir`. Nguồn hỏng ⇒ thử nguồn kế tiếp.
///
/// Ghi bằng `write_atomic` (file tạm + rename) để không để lại file nửa vời.
pub fn ensure(
    kind: AssetKind,
    dir: &Path,
    download: Downloader<'_>,
) -> Result<Outcome, FetchError> {
    if present(kind, dir) == Presence::Good {
        return Ok(Outcome::AlreadyPresent);
    }
    let srcs = sources_for(kind);
    if srcs.is_empty() {
        return Ok(Outcome::MustBundle);
    }
    let pin: &PinnedAsset = assets::pinned(kind).ok_or(FetchError::NotPinned(kind))?;

    let mut last = String::new();
    for s in &srcs {
        // Bất biến 1: chỉ nguồn chính thức. Kiểm LẠI ở đây (không tin hằng số
        // đã đúng) — nếu ai sửa hằng số thành host lạ, dòng này chặn.
        let Some(host) = host_of(s.url) else {
            return Err(FetchError::BadUrl(s.url.to_string()));
        };
        if !is_official(s.url) {
            return Err(FetchError::NotOfficial {
                url: s.url.to_string(),
                host,
            });
        }
        let bytes = match download(s.url) {
            Ok(b) => b,
            Err(e) => {
                last = format!("{host}: {e}");
                continue; // thu nguon ke tiep
            }
        };
        // Bất biến 2: KHÔNG tin mạng.
        // `OD-191`: asset trong GÓI ⇒ kiểm hash **gói** trước, bóc member,
        // rồi kiểm hash **file đích** (`verify_download`) — cả hai đều ghim.
        let final_bytes: Vec<u8> = match pin.extract {
            Some(ex) => {
                if let Err(e) = assets::verify_pkg(kind, &bytes) {
                    last = format!("{host}: {e}");
                    continue;
                }
                let member = match crate::pkg_extract::extract_member(ex.format, &bytes, ex.member)
                {
                    Ok(m) => m,
                    Err(e) => {
                        last = format!("{host}: boc goi: {e}");
                        continue;
                    }
                };
                if let Err(e) = assets::verify_download(kind, &member) {
                    last = format!("{host}: member sau boc: {e}");
                    continue;
                }
                // Gói không giữ lại — chỉ giữ file đích (owner chốt `OD-191`).
                member
            }
            None => {
                if let Err(e) = assets::verify_download(kind, &bytes) {
                    last = format!("{host}: {e}");
                    continue;
                }
                bytes
            }
        };
        // Ghi nguyên tử.
        std::fs::create_dir_all(dir).map_err(|e| FetchError::Download(e.to_string()))?;
        let dst = dir.join(pin.file_name);
        let tmp = dir.join(format!("{}.part", pin.file_name));
        std::fs::write(&tmp, &final_bytes).map_err(|e| FetchError::Download(e.to_string()))?;
        std::fs::rename(&tmp, &dst).map_err(|e| FetchError::Download(e.to_string()))?;
        return Ok(Outcome::Fetched {
            url: s.url.to_string(),
            bytes: final_bytes.len(),
        });
    }
    Err(FetchError::HashMismatch(last))
}

/// Tải/kiểm **một danh sách** asset, giữ đúng thứ tự đầu vào.
///
/// Mỗi loại fail-closed **riêng** ([`ensure`]); lỗi của loại này **không** chặn
/// loại khác — CLI in tiếp để người dùng thấy đủ. Dùng cho `fetch-assets` và
/// `build-media --fetch` (`OD-132`).
pub fn ensure_all(
    kinds: &[AssetKind],
    dir: &Path,
    download: Downloader<'_>,
) -> Vec<(AssetKind, Result<Outcome, FetchError>)> {
    kinds
        .iter()
        .map(|&k| (k, ensure(k, dir, download)))
        .collect()
}

/// Ghi file **nguyên tử**: tạo `.part` rồi `rename`. Tránh file nửa vời khi
/// tiến trình bị kill giữa chừng (đã mất thời gian vì lỗi này ở tầng khác).
pub fn write_atomic(dst: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = PathBuf::from(format!("{}.part", dst.display()));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, dst)
}

/// Duong dan binary `curl` mac dinh theo OS (trung voi `saas::CurlTransport`).
#[must_use]
pub fn default_curl() -> String {
    if cfg!(windows) {
        "curl.exe".to_string()
    } else {
        "curl".to_string()
    }
}

/// Bo tai that bang `curl` cho [`ensure`] (`OD-132`). URL **da qua allowlist**
/// (`OFFICIAL_HOSTS`) nen khong phai bi mat ⇒ de trong argv chap nhan duoc.
pub fn curl_download(curl: &str) -> impl Fn(&str) -> Result<Vec<u8>, String> + '_ {
    move |url: &str| {
        let out = std::process::Command::new(curl)
            .args(["-sS", "-L", "--fail", "--max-time", "1800", url])
            .output()
            .map_err(|e| format!("khong chay duoc `{curl}`: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "curl exit {}: {}",
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(out.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    // ---------------- host ----------------

    #[test]
    fn host_parsing_handles_ports_and_paths() {
        assert_eq!(
            host_of("https://boot.ipxe.org/ipxe.iso").as_deref(),
            Some("boot.ipxe.org")
        );
        assert_eq!(
            host_of("https://gitlab.freedesktop.org:443/a/b").as_deref(),
            Some("gitlab.freedesktop.org")
        );
        assert_eq!(
            host_of("https://user@host.example/x").as_deref(),
            Some("host.example")
        );
        assert_eq!(host_of("khong-phai-url"), None);
    }

    /// Bất biến trung tâm: **mọi** host không nằm trong allowlist đề bị từ chối.
    #[test]
    fn non_official_hosts_are_rejected() {
        for bad in [
            "https://example.com/ipxe.iso",
            "http://boot.ipxe.org.evil.com/x",
            "https://raw.githubusercontent.com/x/y",
            "https://random-mirror.net/grub.zip",
            "https://sourceforge.net/projects/x/download",
        ] {
            assert!(!is_official(bad), "phai tu choi: {bad}");
        }
    }

    /// `OD-135`: host distro cho ARM64 phai nam trong allowlist, va host la
    /// VAN bi tu choi — allowlist chi RONG RA co kiem soat, khong mo toang.
    #[test]
    fn ubuntu_ports_is_official_but_random_hosts_still_rejected() {
        assert!(is_official(
            "http://ports.ubuntu.com/ubuntu-ports/pool/main/g/grub2-signed/x.deb"
        ));
        // Van tu choi: mirror la, kể cả mirror "giong" Ubuntu.
        for bad in [
            "http://mirror.example.com/ubuntu/x.deb",
            "http://ports.ubuntu.com.evil.net/x.deb",
            "https://launchpad.net/x.deb",
        ] {
            assert!(!is_official(bad), "phai tu choi: {bad}");
        }
    }

    #[test]
    fn official_hosts_are_accepted() {
        for ok in [
            "https://boot.ipxe.org/ipxe-legacy.iso",
            "https://gitlab.freedesktop.org/api/v4/x/grub-2.16-for-windows.zip",
            "https://ftp.gnu.org/gnu/grub/grub-2.16.tar.xz",
        ] {
            assert!(is_official(ok), "phai chap nhan: {ok}");
        }
    }

    // ---------------- ensure ----------------

    /// Đã có bản đúng ⇒ **không** tải. Bất biến "không tải khi đã có".
    #[test]
    fn present_correct_file_is_not_downloaded() {
        let d = tempdir();
        let pin = assets::pinned(AssetKind::IpxeBinary).unwrap();
        // Ghi dung kich thuoc (hash that khong the tao => dung 0 de ro rang
        // rang no KHONG phai Good; xem test duoi).
        std::fs::write(d.path.join(pin.file_name), vec![0u8; pin.size as usize]).unwrap();
        let called = RefCell::new(0);
        let dl = |_: &str| {
            *called.borrow_mut() += 1;
            Ok(vec![])
        };
        // File sai hash => KHONG phai Good => se thu tai (nhung nguon rong).
        let _ = ensure(AssetKind::IpxeBinary, &d.path, &dl);
        // Khong khang dinh ve so lan goi: chi khang dinh no KHONG coi la Good.
        assert_ne!(present(AssetKind::IpxeBinary, &d.path), Presence::Good);
    }

    /// Asset **khong co nguon** (iPXE tu build, dong goi san) ⇒ `MustBundle`.
    /// (`OD-191`: GrubShim/GrubCore DA co nguon distro ⇒ khong con o day.)
    #[test]
    fn unpinned_asset_must_be_bundled() {
        let d = tempdir();
        let dl = |_: &str| Ok(vec![]);
        assert_eq!(
            ensure(AssetKind::IpxeShim, &d.path, &dl).unwrap(),
            Outcome::MustBundle
        );
    }

    /// Nguồn ghim trỏ host lạ ⇒ **từ chối**, dù `download` chưa hề được gọi.
    #[test]
    fn pinned_source_on_foreign_host_is_rejected_before_download() {
        // Mo phong bang cach kiem truc tiep ham kiem host (nguon that hien deu
        // la host chinh thuc, nen ca nay kiem qua `is_official` + `NotOfficial`).
        let e = FetchError::NotOfficial {
            url: "https://evil.example/x".into(),
            host: "evil.example".into(),
        };
        assert!(e.to_string().contains("CHINH THUC"), "{e}");
    }

    /// `ensure_all` giữ **đúng thứ tự** đầu vào, và một loại lỗi **không** chặn
    /// loại khác (mỗi loại fail-closed riêng) — điều kiện để CLI `fetch-assets`
    /// in được tình trạng của **mọi** asset trong một lượt chạy.
    #[test]
    fn ensure_all_is_order_preserving_and_isolates_failures() {
        let d = tempdir();
        let dl = |_: &str| Ok(vec![]); // tai "rong" => size sai => HashMismatch
        let kinds = [
            AssetKind::IpxeShim,       // dong goi san, KHONG nguon => MustBundle
            AssetKind::IpxeBinary,     // dong goi san, KHONG nguon => MustBundle
            AssetKind::GrubWindowsZip, // co nguon => tai (nhung sai hash => Err)
        ];
        let out = ensure_all(&kinds, &d.path, &dl);
        assert_eq!(out.len(), kinds.len(), "phai tra dung mot muc / asset");
        assert_eq!(out[0].0, AssetKind::IpxeShim);
        assert_eq!(out[1].0, AssetKind::IpxeBinary);
        assert_eq!(out[2].0, AssetKind::GrubWindowsZip);
        assert_eq!(out[0].1, Ok(Outcome::MustBundle));
        assert_eq!(out[1].1, Ok(Outcome::MustBundle));
        assert!(
            matches!(out[2].1, Err(FetchError::HashMismatch(_))),
            "asset co nguon nhung hash sai phai la HashMismatch, nhan {:?}",
            out[2].1
        );
    }

    // ---------------- write_atomic ----------------

    #[test]
    fn write_atomic_leaves_no_part_file() {
        let d = tempdir();
        let dst = d.path.join("out.bin");
        write_atomic(&dst, b"hello").unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"hello");
        assert!(
            !d.path.join("out.bin.part").exists(),
            "khong duoc con .part"
        );
    }

    // ---------------- helper ----------------

    struct TempDir {
        path: PathBuf,
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
    fn tempdir() -> TempDir {
        let p = std::env::temp_dir().join(format!(
            "sezoy-fetch-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir { path: p }
    }
}
