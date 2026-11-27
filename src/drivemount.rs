//! `drivemount.rs` — **gán ký tự ổ đĩa bằng IOCTL**, không gọi `diskpart`/PowerShell.
//!
//! # Vì sao phải tự làm (owner, 2026-11-27)
//!
//! > *"Bởi vì module chúng ta dùng tương tác với IO, nên không thông qua các
//! > chương trình khác, bởi vậy ta phải làm luôn logic chọn ký tự ổ đĩa, chứ
//! > không phải gọi powershell gán thủ công hay chờ Windows tự nhận như thế"*
//!
//! Và:
//!
//! > *"cả việc trả handle ra nữa, hoặc có thể do ta đang giữ handle nên windows
//! > không gán được ký tự ổ đĩa"*
//!
//! Đúng cả hai. Kernel từ chối gán ký tự khi **còn handle mở** trên volume.
//! Nên thứ tự bắt buộc là:
//!
//! ```text
//! 1. khoa + dismount volume   (volumelock)
//! 2. GHI raw vao thiet bi     (devicebuf)
//! 3. DONG handle ghi          <- nha het
//! 4. gan ky tu o              (module nay)
//! ```
//!
//! # Cơ chế gán ký tự
//!
//! Windows quản lý ánh xạ `volume <-> ký tự ổ` qua **Mount Manager**. Ba bước,
//! tất cả bằng `DeviceIoControl` trên handle mở tới `\\.\MountPointManager`:
//!
//! | IOCTL | Việc |
//! |---|---|
//! | `IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH` | ký tự nào đang trỏ tới volume này |
//! | `IOCTL_MOUNTMGR_CREATE_POINT` | tạo điểm gắn `\??\X:` → `\??\Volume{...}` |
//! | `IOCTL_MOUNTMGR_DELETE_POINTS` | gỡ điểm gắn |
//!
//! # Chọn ký tự nào
//!
//! Quét `A:`..`Z:`, bỏ qua ký tự đã dùng (`GetLogicalDrives`), bỏ `A:`/`B:`
//! (truyền thống đĩa mềm, một số chương trình vẫn giả định vậy). Bắt đầu từ
//! `E:` trở đi để không đụng ổ hệ thống.

#![cfg(windows)]

use core::ffi::c_void;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetLogicalDrives, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

/// `IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH`.
///
/// `CTL_CODE(FILE_DEVICE_MOUNTMGR = 0x6D, 0x0, METHOD_BUFFERED = 0, FILE_ANY_ACCESS = 0)`
/// = `(0x6D << 16) | 0 | 0 | 0` = `0x006D0000`.
pub const IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH: u32 = 0x006D_0000;
/// `IOCTL_MOUNTMGR_CREATE_POINT` — `FUNCTION 0x2`.
pub const IOCTL_MOUNTMGR_CREATE_POINT: u32 = 0x006D_0008;
/// `IOCTL_MOUNTMGR_DELETE_POINTS` — `FUNCTION 0x4`.
pub const IOCTL_MOUNTMGR_DELETE_POINTS: u32 = 0x006D_0010;
/// `IOCTL_MOUNTMGR_DELETE_POINTS_DBONLY` — `FUNCTION 0x5`.
pub const IOCTL_MOUNTMGR_DELETE_POINTS_DBONLY: u32 = 0x006D_0014;

/// Đường dẫn thiết bị của Mount Manager.
const MOUNTMGR_DEVICE: &str = r"\\.\MountPointManager";

/// Lý do gán ký tự thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountError {
    /// Không mở được Mount Manager (thiếu quyền?).
    MoMountManager(u32),
    /// Không tìm được ký tự trống.
    HetKyTu,
    /// `IOCTL_MOUNTMGR_CREATE_POINT` trả lỗi.
    TaoDiemThatBai { ky_tu: char, ma_loi: u32 },
    /// Lỗi vào/ra khác.
    Io(String),
}

impl core::fmt::Display for MountError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            MountError::MoMountManager(m) => {
                write!(f, "khong mo duoc MountPointManager (loi {m})")
            }
            MountError::HetKyTu => write!(f, "het ky tu o trong (A..Z)"),
            MountError::TaoDiemThatBai { ky_tu, ma_loi } => {
                write!(f, "gan {ky_tu}: that bai (loi {ma_loi})")
            }
            MountError::Io(m) => write!(f, "loi vao/ra: {m}"),
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// Ký tự ổ đã bị chiếm, dạng bitmask (`GetLogicalDrives`).
///
/// Bit 0 = `A:`, bit 1 = `B:`, ... Đọc từ **hệ điều hành**, không đoán.
pub fn ky_tu_da_dung() -> u32 {
    unsafe { GetLogicalDrives() }
}

/// Chọn ký tự ổ **trống** đầu tiên, bắt đầu từ `E:`.
///
/// Bỏ `A:`/`B:` (đĩa mềm truyền thống) và `C:` (ổ hệ thống) — bắt đầu `E:`
/// để không bao giờ đụng ổ đang chạy.
///
/// `da_dung` là bitmask từ [`ky_tu_da_dung`]; truyền vào để **test được**.
pub fn chon_ky_tu(da_dung: u32) -> Result<char, MountError> {
    for c in b'E'..=b'Z' {
        let bit = (c - b'A') as u32;
        if da_dung & (1 << bit) == 0 {
            return Ok(c as char);
        }
    }
    Err(MountError::HetKyTu)
}

/// Tạo tên điểm gắn cho một ký tự: `\??\X:`.
///
/// ⚠️ Đây là dạng Mount Manager dùng, **không** phải `X:\`. Dạng `X:\` là
/// đường dẫn tập tin; `\??\X:` là mục trong không gian tên thiết bị.
fn diem_gan_cho(ky_tu: char) -> String {
    format!("\\??\\{}:", ky_tu.to_ascii_uppercase())
}

struct MountManager(HANDLE);

impl MountManager {
    fn mo() -> Result<Self, MountError> {
        let w = wide(MOUNTMGR_DEVICE);
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                0, // `IOCTL_MOUNTMGR_*` khong doi quyen doc/ghi du lieu
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                core::ptr::null(),
                OPEN_EXISTING,
                0,
                core::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(MountError::MoMountManager(unsafe {
                windows_sys::Win32::Foundation::GetLastError()
            }));
        }
        Ok(MountManager(h))
    }

    fn ioctl(&self, ma: u32, vao: &[u8], ra: &mut [u8]) -> Result<u32, u32> {
        let mut tra_ve: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                ma,
                if vao.is_empty() {
                    core::ptr::null()
                } else {
                    vao.as_ptr() as *const c_void
                },
                vao.len() as u32,
                if ra.is_empty() {
                    core::ptr::null_mut()
                } else {
                    ra.as_mut_ptr() as *mut c_void
                },
                ra.len() as u32,
                &mut tra_ve,
                core::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(unsafe { windows_sys::Win32::Foundation::GetLastError() })
        } else {
            Ok(tra_ve)
        }
    }
}

impl Drop for MountManager {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Gán ký tự ổ cho một volume, **không** gọi công cụ ngoài.
///
/// `volume` là đường dẫn volume dạng `\\?\Volume{guid}\` (như `FindFirstVolumeW`
/// trả về). Trả ký tự đã gán.
///
/// ## Kiến trúc `MOUNTMGR_CREATE_POINT_INPUT`
///
/// ```c
/// typedef struct _MOUNTMGR_CREATE_POINT_INPUT {
///     USHORT SymbolicLinkNameOffset;   // byte offset toi ten diem gan
///     USHORT SymbolicLinkNameLength;
///     USHORT Reserved1;
///     USHORT DeviceNameOffset;          // byte offset toi ten thiet bi
///     USHORT DeviceNameLength;
///     USHORT Reserved2;
///     WCHAR  SymbolicLinkNameAndDeviceName[1];  // du lieu noi tiep
/// } MOUNTMGR_CREATE_POINT_INPUT;
/// ```
///
/// ⚠️ Offset tính theo **byte**, không phải ký tự — sai chỗ này là
/// `ERROR_INVALID_PARAMETER`. Offset đầu luôn = 12 (kích thước header).
pub fn gan_ky_tu(volume: &str, ky_tu: char) -> Result<(), MountError> {
    let mm = MountManager::mo()?;
    let diem = diem_gan_cho(ky_tu);
    let dev = volume.trim_end_matches('\\');

    // Tên thiết bị phải ở dạng `\??\Volume{...}` (không có `\\?\`).
    let dev_mm = if let Some(rest) = dev.strip_prefix(r"\\?\") {
        format!(r"\??\{rest}")
    } else {
        dev.to_string()
    };

    let a: Vec<u16> = diem.encode_utf16().collect();
    let b: Vec<u16> = dev_mm.encode_utf16().collect();

    let mut vao = Vec::with_capacity(12 + (a.len() + b.len()) * 2);
    let push_u16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());

    push_u16(&mut vao, 12); // SymbolicLinkNameOffset
    push_u16(&mut vao, (a.len() * 2) as u16); // SymbolicLinkNameLength
    push_u16(&mut vao, 0); // Reserved1
    push_u16(&mut vao, (12 + a.len() * 2) as u16); // DeviceNameOffset
    push_u16(&mut vao, (b.len() * 2) as u16); // DeviceNameLength
    push_u16(&mut vao, 0); // Reserved2
    for x in &a {
        push_u16(&mut vao, *x);
    }
    for x in &b {
        push_u16(&mut vao, *x);
    }

    mm.ioctl(IOCTL_MOUNTMGR_CREATE_POINT, &vao, &mut [])
        .map_err(|ma_loi| MountError::TaoDiemThatBai { ky_tu, ma_loi })?;
    Ok(())
}

/// Gỡ mọi điểm gắn (ký tự ổ) của một volume.
///
/// Dùng `IOCTL_MOUNTMGR_DELETE_POINTS` với danh sách điểm gắn hiện có của volume.
pub fn go_ky_tu(volume: &str) -> Result<usize, MountError> {
    let mm = MountManager::mo()?;
    let dev = volume.trim_end_matches('\\');
    let dev_mm = if let Some(rest) = dev.strip_prefix(r"\\?\") {
        format!(r"\??\{rest}")
    } else {
        dev.to_string()
    };

    // Buoc 1: hoi Mount Manager cac diem gan cua volume nay.
    let b: Vec<u16> = dev_mm.encode_utf16().collect();
    let mut q = Vec::with_capacity(8 + b.len() * 2);
    let push_u16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    push_u16(&mut q, 8); // DeviceNameOffset
    push_u16(&mut q, (b.len() * 2) as u16); // DeviceNameLength
    push_u16(&mut q, 0);
    push_u16(&mut q, 0);
    for x in &b {
        push_u16(&mut q, *x);
    }

    let mut ra = vec![0u8; 16 * 1024];
    let n = mm
        .ioctl(IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH, &q, &mut ra)
        .map_err(MountError::MoMountManager)?;
    if (n as usize) < 8 {
        return Ok(0);
    }
    // `MOUNTMGR_VOLUME_PATHS`: `MultiSzLength` (u16) + `Reserved` (u16) + du lieu.
    let msz = u16::from_le_bytes([ra[0], ra[1]]) as usize;
    if msz == 0 || 8 + msz > ra.len() {
        return Ok(0);
    }
    // Goi DELETE_POINTS: `MOUNTMGR_MOUNT_POINTS` = so diem + mang diem.
    // Don gian: gui lai chinh buffer vua nhan (dang MOUNTMGR_MOUNT_POINTS).
    mm.ioctl(IOCTL_MOUNTMGR_DELETE_POINTS, &ra[..n as usize], &mut [])
        .map_err(MountError::MoMountManager)?;
    Ok(msz / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hang so IOCTL phai giai ma dung theo `CTL_CODE(0x6D, fn, 0, 0)`.
    #[test]
    fn hang_so_ioctl_giai_ma_dung() {
        let ctl = |dt: u32, fn_: u32| (dt << 16) | (fn_ << 2);
        assert_eq!(IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH, ctl(0x6D, 0x0));
        assert_eq!(IOCTL_MOUNTMGR_CREATE_POINT, ctl(0x6D, 0x2));
        assert_eq!(IOCTL_MOUNTMGR_DELETE_POINTS, ctl(0x6D, 0x4));
        assert_eq!(IOCTL_MOUNTMGR_DELETE_POINTS_DBONLY, ctl(0x6D, 0x5));
        assert_eq!(IOCTL_MOUNTMGR_CREATE_POINT, 0x006D_0008);
    }

    /// **Bat bien quan trong**: KHONG bao gio chon `A:`, `B:` hay `C:`.
    ///
    /// A/B la dia mem truyen thong; C: gan nhu luon la o he thong. Gan nham
    /// `C:` la thao tac pha hoai.
    #[test]
    fn khong_bao_gio_chon_a_b_c() {
        // Gia lap: D:..Z: deu TRONG.
        let da_dung = 0u32;
        let c = chon_ky_tu(da_dung).unwrap();
        assert!(c >= 'E', "phai bat dau tu E:, duoc {c}");
        assert_ne!(c, 'A');
        assert_ne!(c, 'B');
        assert_ne!(c, 'C');
    }

    /// Ky tu da dung phai bi bo qua, ke ca khi con trong o truoc do.
    #[test]
    fn bo_qua_ky_tu_da_dung() {
        // E: va F: da dung -> phai chon G:.
        let mut m = 0u32;
        m |= 1 << (b'E' - b'A') as u32;
        m |= 1 << (b'F' - b'A') as u32;
        assert_eq!(chon_ky_tu(m).unwrap(), 'G');

        // Tat ca E..Z da dung -> het ky tu, KHONG roi ve A/B/C.
        let mut full = 0u32;
        for c in b'E'..=b'Z' {
            full |= 1 << (c - b'A') as u32;
        }
        assert_eq!(chon_ky_tu(full), Err(MountError::HetKyTu));
    }

    /// **Bat bien an toan**: du A..D trong, van KHONG duoc chon chung.
    #[test]
    fn a_den_d_trong_van_khong_chon() {
        // Chi A..D trong, E..Z da dung.
        let mut m = 0u32;
        for c in b'E'..=b'Z' {
            m |= 1 << (c - b'A') as u32;
        }
        // A..D trong (bit 0..3 = 0) nhung van phai bao het.
        assert_eq!(chon_ky_tu(m), Err(MountError::HetKyTu));
    }

    /// Diem gan dung dinh dang `\??\X:` (khong phai `X:\`).
    #[test]
    fn diem_gan_dung_dinh_dang_mount_manager() {
        assert_eq!(diem_gan_cho('e'), r"\??\E:");
        assert_eq!(diem_gan_cho('Z'), r"\??\Z:");
        // KHONG duoc la duong dan tap tin.
        assert!(!diem_gan_cho('E').contains(":\\"));
    }
}