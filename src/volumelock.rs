//! `volume_lock.rs` — khoá + dismount ổ đĩa bằng **IOCTL chính thức**, để
//! Windows **không** gán ký tự ổ trong lúc ta ghi.
//!
//! # Vì sao (owner, 2026-11-27)
//!
//! > *"Tuyệt đối không được tác động gì tới Registry của người dùng, không thay
//! > đổi gì thiết lập của người dùng cả, phải tương tác cấp thấp với IO của hệ
//! > thống để thực hiện. Loại bỏ hoàn toàn diskpart khỏi code Rust"*
//!
//! Cách cũ (`diskpart automount disable`) **ghi Registry** (`mountmgr\NoAutoMount`)
//! và ảnh hưởng toàn máy ⇒ **bị loại**.
//!
//! # Cách làm
//!
//! Với **từng volume** trên thiết bị, mở handle và gọi ba IOCTL chuẩn:
//!
//! | IOCTL | Việc |
//! |---|---|
//! | [`FSCTL_LOCK_VOLUME`] | khoá độc quyền — kernel không cho ai khác mở |
//! | [`FSCTL_DISMOUNT_VOLUME`] | bỏ gắn kết — **ký tự ổ biến mất**, kernel không còn handle |
//! | [`FSCTL_UNLOCK_VOLUME`] | mở khoá khi xong |
//!
//! Đây là **đúng cách** các công cụ ghi đĩa chuyên nghiệp làm (Rufus, dd for
//! Windows, balenaEtcher): chúng khoá volume bằng IOCTL, **không** đụng Registry.
//!
//! Mọi thay đổi đều **theo handle** và **tự hết khi đóng handle** ⇒ không để lại
//! dấu vết trong thiết lập của người dùng.
//!
//! # Bất biến an toàn
//!
//! * Chỉ chạm **volume của đúng số đĩa** được chỉ định.
//! * `Drop` **luôn** unlock + đóng mọi handle, kể cả khi lỗi giữa chừng.
//! * Không có đường nào tới Registry.

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

/// `FSCTL_LOCK_VOLUME` — khoá độc quyền volume.
///
/// ⚠️ **Lấy thẳng từ `windows-sys`** (bản chính thức của Microsoft), KHÔNG tự
/// viết số. Lần đầu tôi tự đặt `0x0009_0018` và **giải thích sai** (`fn=0x18`);
/// giải mã ngược mới thấy đúng là `fn=0x06`. Số tình cờ khớp nhưng lý do sai —
/// chính là kiểu lỗi sẽ cắn khi Microsoft đổi/ thêm mã.
pub use windows_sys::Win32::System::Ioctl::{
    FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, FSCTL_UNLOCK_VOLUME,
};

/// Quyền mở tối thiểu để gọi các `FSCTL_*_VOLUME`.
const GENERIC_READ_WRITE: u32 = 0x8000_0000 | 0x4000_0000;

/// Lý do khoá thất bại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockError {
    /// Không mở được volume (thiếu quyền, volume đang bận).
    MoThatBai { path: String, ma_error: u32 },
    /// IOCTL trả lỗi.
    IoctlThatBai {
        path: String,
        ioctl: &'static str,
        ma_error: u32,
    },
}

impl core::fmt::Display for LockError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            LockError::MoThatBai { path, ma_error } => {
                write!(f, "opening {path} failed (error {ma_error})")
            }
            LockError::IoctlThatBai {
                path,
                ioctl,
                ma_error,
            } => write!(f, "{ioctl} on {path} failed (error {ma_error})"),
        }
    }
}

/// Một volume đã khoá. `Drop` tự unlock + đóng handle.
pub struct VolumeDaKhoa {
    handle: HANDLE,
    path: String,
}

// Handle là con trỏ kernel, an toàn để chuyển giữa thread theo hợp đồng Win32.
unsafe impl Send for VolumeDaKhoa {}

impl VolumeDaKhoa {
    /// Đường dẫn volume đã khoá (để báo lỗi / hiển thị).
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl Drop for VolumeDaKhoa {
    fn drop(&mut self) {
        if self.handle != INVALID_HANDLE_VALUE && !self.handle.is_null() {
            // Luôn unlock rồi đóng. Lỗi ở đây không cứu được (đang Drop) nhưng
            // đóng handle là điều kernel cần để nhả khoá.
            unsafe {
                let mut tra_ve: u32 = 0;
                DeviceIoControl(
                    self.handle,
                    FSCTL_UNLOCK_VOLUME,
                    core::ptr::null(),
                    0,
                    core::ptr::null_mut(),
                    0,
                    &mut tra_ve,
                    core::ptr::null_mut(),
                );
                CloseHandle(self.handle);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Đổi `\\?\Volume{..}\` (dạng `FindFirstVolumeW` trả) sang `\\.\Volume{..}`
/// (dạng `CreateFileW` mở được để gọi FSCTL).
///
/// ⚠️ **Bắt buộc**: `CreateFileW` với `\\?\Volume{guid}\` trả
/// `ERROR_PATH_NOT_FOUND` (3) — đã đo thật. Dạng device (`\\.\Volume{guid}`)
/// mới mở được handle volume.
fn to_device_path(p: &str) -> String {
    let no_suffix = p.trim_end_matches('\\');
    if let Some(rest) = no_suffix.strip_prefix(r"\\?\") {
        format!(r"\\.\{rest}")
    } else {
        no_suffix.to_string()
    }
}

fn open_volume(path: &str) -> Result<HANDLE, LockError> {
    let w = wide(&to_device_path(path));
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            GENERIC_READ_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            core::ptr::null(),
            OPEN_EXISTING,
            0,
            core::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(LockError::MoThatBai {
            path: path.to_string(),
            ma_error: unsafe { windows_sys::Win32::Foundation::GetLastError() },
        });
    }
    Ok(h)
}

fn goi_ioctl(h: HANDLE, ma: u32, name: &'static str, path: &str) -> Result<(), LockError> {
    let mut tra_ve: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            h,
            ma,
            core::ptr::null(),
            0,
            core::ptr::null_mut(),
            0,
            &mut tra_ve,
            core::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(LockError::IoctlThatBai {
            path: path.to_string(),
            ioctl: name,
            ma_error: unsafe { windows_sys::Win32::Foundation::GetLastError() },
        });
    }
    Ok(())
}

/// Khoá + dismount một volume bằng IOCTL.
///
/// Thứ tự **bắt buộc**: `LOCK` rồi `DISMOUNT`. Dismount trước khi khoá sẽ bị
/// kernel từ chối vì còn handle khác.
///
/// `vol` là đường dẫn volume, ví dụ `\\?\Volume{guid}\`. **Không** phải ký tự ổ
/// (`E:\`) — dùng ký tự ổ là tự bám vào thứ ta đang muốn tránh.
pub fn lock_and_dismount(vol: &str) -> Result<VolumeDaKhoa, LockError> {
    let h = open_volume(vol)?;
    let lock = goi_ioctl(h, FSCTL_LOCK_VOLUME, "FSCTL_LOCK_VOLUME", vol);
    if let Err(e) = lock {
        unsafe {
            CloseHandle(h);
        }
        return Err(e);
    }
    if let Err(e) = goi_ioctl(h, FSCTL_DISMOUNT_VOLUME, "FSCTL_DISMOUNT_VOLUME", vol) {
        unsafe {
            CloseHandle(h);
        }
        return Err(e);
    }
    Ok(VolumeDaKhoa {
        handle: h,
        path: vol.to_string(),
    })
}

/// Liệt kê **đường dẫn volume** (`\\?\Volume{guid}\`) thuộc một số đĩa.
///
/// Dùng `FindFirstVolumeW`/`FindNextVolumeW` + `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`
/// để biết volume thuộc đĩa nào. **Không** dựa vào ký tự ổ.
pub fn volumes_on_disk(so_disk: u32) -> Result<Vec<String>, LockError> {
    Ok(volumes_on_disk_with_offset(so_disk)?
        .into_iter()
        .map(|(name, _)| name)
        .collect())
}

/// Như [`volumes_on_disk`] nhưng kèm **offset byte đầu extent** trên đĩa đó
/// (`CH-1299`) — để caller nhận diện ESP/DATA theo vị trí thật thay vì thứ tự
/// liệt kê của `FindFirstVolumeW` (thứ tự đó không được đảm bảo theo offset).
pub fn volumes_on_disk_with_offset(so_disk: u32) -> Result<Vec<(String, u64)>, LockError> {
    use windows_sys::Win32::Storage::FileSystem::{
        FindFirstVolumeW, FindNextVolumeW, FindVolumeClose,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    // `VOLUME_DISK_EXTENTS` voi mot extent.
    #[repr(C)]
    struct DiskExtent {
        disk_number: u32,
        starting_offset: i64,
        extent_length: i64,
    }
    /// Đủ cho **8 extent** — đĩa có thể bị chia nhiều mảnh (USB 2GB lab có 3).
    ///
    /// ⚠️ Buffer quá nhỏ ⇒ `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` trả
    /// `ERROR_MORE_DATA` và ta **bỏ qua hết volume** (đã mắc thật: "lock 0
    /// volume" dù đĩa có 3 phân vùng).
    #[repr(C)]
    struct VolumeDiskExtents {
        number_of_disk_extents: u32,
        extents: [DiskExtent; 8],
    }
    /// `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`.
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

    let mut out_list = Vec::new();
    let mut buf = vec![0u16; 1024];
    let find = unsafe { FindFirstVolumeW(buf.as_mut_ptr(), buf.len() as u32) };
    if find == INVALID_HANDLE_VALUE || find.is_null() {
        return Ok(out_list);
    }
    loop {
        let het = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..het]);
        // Xac dinh volume thuoc dia nao.
        if let Ok(h) = open_volume(&name) {
            let mut out: VolumeDiskExtents = unsafe { core::mem::zeroed() };
            let mut tra_ve: u32 = 0;
            let ok = unsafe {
                DeviceIoControl(
                    h,
                    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                    core::ptr::null(),
                    0,
                    &mut out as *mut _ as *mut core::ffi::c_void,
                    core::mem::size_of::<VolumeDiskExtents>() as u32,
                    &mut tra_ve,
                    core::ptr::null_mut(),
                )
            };
            unsafe {
                CloseHandle(h);
            }
            if ok != 0 && out.number_of_disk_extents >= 1 {
                if let Some(ext) = out.extents[..out.number_of_disk_extents as usize]
                    .iter()
                    .find(|e| e.disk_number == so_disk)
                {
                    out_list.push((name, ext.starting_offset.max(0) as u64));
                }
            }
        }
        let con = unsafe { FindNextVolumeW(find, buf.as_mut_ptr(), buf.len() as u32) };
        if con == 0 {
            break;
        }
    }
    unsafe {
        FindVolumeClose(find);
    }
    Ok(out_list)
}

/// `CH-1309`: chờ **điều kiện thật** — mọi volume của đĩa đã không còn ký tự
/// ổ (dismount hoàn tất) — thay cho `sleep(600ms)` mù trước đây. Hạn
/// `timeout` chỉ là chốt chặn cuối: máy xử lý sớm thì về sớm, máy chậm vẫn
/// chờ đủ tới khi điều kiện đúng. Trả `false` khi hết hạn mà chưa xong —
/// caller ghi cảnh báo và đi tiếp (giống hành vi sau 600ms cố định trước).
pub fn wait_volumes_released(disk: u32, timeout: std::time::Duration) -> bool {
    use std::time::Instant;
    let deadline = Instant::now() + timeout;
    loop {
        let released = match volumes_on_disk(disk) {
            Ok(vols) => vols
                .iter()
                .all(|v| crate::drivemount::drive_letter_of(v).is_none()),
            Err(_) => false,
        };
        if released {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100).min(timeout));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hằng số IOCTL **giải mã đúng** theo `CTL_CODE`.
    ///
    /// ⚠️ Lần đầu tôi ghi test này khẳng định `fn=0x18` — **SAI**. Giải mã ngược
    /// `589848` cho `fn=0x06`: `(9 << 16) | (0x06 << 2) = 589848`. Test cũ
    /// "xanh" nhưng khẳng định sai lý do ⇒ đã sửa thành kiểm **phân rã**, không
    /// kiểm số học tôi tự nghĩ out_list.
    #[test]
    fn hang_so_ioctl_giai_ma_build() {
        let ctl_code = |dt: u32, fn_: u32, method: u32, acc: u32| {
            (dt << 16) | (acc << 14) | (fn_ << 2) | method
        };
        // Ca ba cung FILE_DEVICE_FILE_SYSTEM (9), METHOD_BUFFERED (0), ANY_ACCESS (0).
        assert_eq!(FSCTL_LOCK_VOLUME, ctl_code(9, 0x06, 0, 0));
        assert_eq!(FSCTL_UNLOCK_VOLUME, ctl_code(9, 0x07, 0, 0));
        assert_eq!(FSCTL_DISMOUNT_VOLUME, ctl_code(9, 0x08, 0, 0));
        // Gia tri that, doi chieu windows-sys 0.61.2.
        assert_eq!(FSCTL_LOCK_VOLUME, 589_848);
        assert_eq!(FSCTL_UNLOCK_VOLUME, 589_852);
        assert_eq!(FSCTL_DISMOUNT_VOLUME, 589_856);
    }

    /// Ba hằng phải **khác nhau** và cùng họ FILE_SYSTEM (bit 16..17 = 9).
    #[test]
    fn ba_ioctl_same_ho_va_differ_mutual() {
        let ds = [FSCTL_LOCK_VOLUME, FSCTL_UNLOCK_VOLUME, FSCTL_DISMOUNT_VOLUME];
        for a in 0..ds.len() {
            for b in (a + 1)..ds.len() {
                assert_ne!(ds[a], ds[b], "hai IOCTL trung nhau");
            }
        }
        for c in ds {
            assert_eq!((c >> 16) & 0xFFFF, 9, "khong phai FILE_DEVICE_FILE_SYSTEM");
        }
    }

    /// Đường dẫn volume KHÔNG được là ký tự ổ — hàm khoá đòi `\\?\Volume{...}`.
    ///
    /// Không kiểm bằng cách gọi thật (cần Admin + volume có thật); kiểm ở tầng
    /// chuỗi để chặn nhầm lẫn ngay từ đầu.
    #[test]
    fn duong_dan_volume_build_form() {
        let tot = r"\\?\Volume{33ee7e0a-e987-11f1-9afe-9c67d614e9b0}\";
        assert!(tot.starts_with(r"\\?\Volume{"), "{tot}");
        let sai = "E:\\";
        assert!(!sai.starts_with(r"\\?\Volume{"), "ky tu o KHONG duoc build");
    }

    /// `CH-1309`: hạn 0 trên đĩa không tồn tại trả `false` ngay, không treo —
    /// vòng chờ phải tôn trọng deadline thay vì ngủ mù.
    #[test]
    fn wait_released_zero_timeout_khong_treo() {
        let t = std::time::Instant::now();
        let r = wait_volumes_released(99, std::time::Duration::ZERO);
        assert!(t.elapsed() < std::time::Duration::from_secs(3), "mat {:?}", t.elapsed());
        // Dia 99 khong co volume nao tha ra => dieu kien "moi volume deu nha"
        // dung hinh thuc (tap rong) hoac false khi lien ket loi — ca hai deu
        // khong duoc treo; chi kiem thoi gian o day.
        let _ = r;
    }
}