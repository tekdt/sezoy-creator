//! `pinned-vs-real` — đối chiếu bảng hash ghim trong `src/assets.rs` với
//! **file THẬT** trong repo SEZOY.
//!
//! ## Vì sao phải có test này
//!
//! Bài học `OD-105`/`OD-106`: đọc code rồi suy ra kết luận về hệ thống đã sai
//! hai lần; lần nào cũng phải **kiểm artifact thật** mới đúng. Hash ghim mà
//! không đối chiếu file thật thì chỉ là con số chép tay — có thể lệch một ký tự
//! và không ai biết cho tới lúc người dùng tải về bị từ chối.
//!
//! ## Cách chạy
//!
//! Test tự **bỏ qua** (không đỏ) khi không thấy repo SEZOY — máy CI của
//! `sezoy-creator` không có repo đó. Đường dẫn lấy từ biến môi trường
//! `SEZOY_REPO`, mặc định `D:\Github\SEZOY`.
//!
//! ```
//! SEZOY_REPO=/path/to/SEZOY cargo test --test pinned-vs-real -- --nocapture
//! ```

use std::path::PathBuf;

use sezoy_creator::assets::{asset_present, AssetKind, Presence, PINNED};

fn sezoy_repo() -> PathBuf {
    std::env::var("SEZOY_REPO")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(r"D:\Github\SEZOY"))
}

/// Đường dẫn file thật cho một loại asset, trong repo SEZOY.
fn real_path(kind: AssetKind) -> Option<PathBuf> {
    let base = sezoy_repo().join("Tools/Bootloaders");
    let rel = match kind {
        AssetKind::IpxeShim => "ipxe_x86_64-sb/ipxe-shim.efi",
        AssetKind::IpxeBinary => "ipxe_x86_64-sb/ipxe.efi",
        AssetKind::IpxeShimAa64 => "ipxe_arm64-sb/shimaa64.efi",
        AssetKind::IpxeBinaryAa64 => "ipxe_arm64-sb/ipxe.efi",
        // GRUB2 lay tu goi distro / goi phat hanh chinh thuc, khong nam trong
        // Tools/Bootloaders (OD-132: tai tu gitlab.freedesktop.org).
        AssetKind::GrubShim
        | AssetKind::GrubCore
        | AssetKind::GrubWindowsZip
        | AssetKind::GrubLinuxTarXz
        | AssetKind::GrubArm64SignedEfi
        | AssetKind::GrubArm64Modules
        | AssetKind::IpxeIsoX64Sb
        | AssetKind::IpxeIsoAa64Sb
        // `CH-1253`: `ipxe.lkrn` lay tu `boot.ipxe.org` (khong co trong
        // Tools/Bootloaders) — bo qua doi chieu file that.
        | AssetKind::IpxeLkrn => return None,
    };
    Some(base.join(rel))
}

#[test]
fn every_pinned_hash_matches_the_real_file() {
    let repo = sezoy_repo();
    if !repo.exists() {
        eprintln!("SKIP: SEZOY repo not found at {repo:?} (set SEZOY_REPO to point to it)");
        return;
    }
    let mut checked = 0;
    for p in PINNED {
        if p.sha256.is_empty() {
            continue; // chua ghim => da co test khac bao NotPinned
        }
        let Some(path) = real_path(p.kind) else {
            continue;
        };
        let presence = asset_present(p.kind, || std::fs::read(&path).ok());
        assert_eq!(
            presence,
            Presence::Good,
            "{:?}: file that {path:?} KHONG khop hash ghim trong assets.rs\n\
             (hash ghim: {})\n=> sua bang: sha256sum \"{}\"",
            p.kind,
            p.sha256,
            path.display()
        );
        checked += 1;
    }
    assert!(
        checked >= 4,
        "phai doi chieu it nhat 4 asset, chi duoc {checked}"
    );
    eprintln!("CROSS-CHECKED {checked} asset(s) against real files in {repo:?}");
}

#[test]
fn pinned_sizes_match_real_file_sizes() {
    let repo = sezoy_repo();
    if !repo.exists() {
        return;
    }
    for p in PINNED {
        if p.size == 0 {
            continue;
        }
        let Some(path) = real_path(p.kind) else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        assert_eq!(
            meta.len(),
            p.size,
            "{:?}: kich thuoc that {} != {} ghim",
            p.kind,
            meta.len(),
            p.size
        );
    }
}
