//! `drivemount.rs` — gán ký tự ổ cho **phân vùng DATA**, chờ kernel trước.
//!
//! # Nguyên tắc (owner, 2026-11-27)
//!
//! > *"theo hành vi thì khi vừa nhả out_buf, kernel windows sẽ tự gán ký tự. Nên tôi
//! > nghĩ, có logic kiểm tra xem khi nhả handle out_buf thì windows có gán hay không,
//! > nếu đã gán thì không cần gán nữa, chỉ khi chờ quá lâu mới gán thôi"*
//!
//! Đây mới là hành vi đúng. Bản trước gán **vô điều kiện** ngay sau khi nhả ⇒
//! hai vấn đề:
//!
//! 1. Có thể **đè** ký tự kernel vừa gán cho một volume khác (đua).
//! 2. Đòi quyền/khoá Mount Manager khi không cần.
//!
//! # Luồng
//!
//! ```text
//! nha handle ghi
//!   |
//!   +-- cho toi 4 giay, moi 400 ms kiem: volume da co ky tu chua?
//!   |     neu co  -> XONG, khong lam gi them
//!   |
//!   +-- het gio -> TU GAN  (IOCTL_MOUNTMGR_CREATE_POINT)
//! ```
//!
//! # Xuyên nền tảng
//!
//! Khái niệm "ký tự ổ đĩa" là **đặc thù Windows**. Trên Linux/macOS, kernel tự
//! gắn theo `/etc/fstab`, `udisks`, hay `automount` — **không có API tương đương
//! và không cần**. Vì vậy toàn bộ logic này nằm sau `#[cfg(windows)]`, và tầng
//! workflow chỉ gọi qua [`dam_bao_ky_tu`] — trên nền khác hàm đó là **no-op**.

#![cfg(windows)]

use core::ffi::c_void;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetLogicalDrives, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

/// `IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH` — `CTL_CODE(0x6D, 0x0, 0, 0)`.
pub const IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH: u32 = 0x006D_0000;
/// `IOCTL_MOUNTMGR_CREATE_POINT` — `FUNCTION 0x2`.
pub const IOCTL_MOUNTMGR_CREATE_POINT: u32 = 0x006D_0008;
/// `IOCTL_MOUNTMGR_DELETE_POINTS` — `FUNCTION 0x4`.
pub const IOCTL_MOUNTMGR_DELETE_POINTS: u32 = 0x006D_0010;

const MOUNTMGR_DEVICE: &str = r"\\.\MountPointManager";

/// Bao lau thi tu gan (kernel khong tu gan).
///
/// 4 giay la du cho Windows 11 quet lai bang phan vung va mount — do duoc:
/// sau khi nha handle, volume thuong xuat hien trong 1..2 giay. Qua 4 giay ma
/// chua co thi gan tay.
pub const CHO_TOI_DA: Duration = Duration::from_secs(4);
/// Nhip kiem.
pub const NHIP_KIEM: Duration = Duration::from_millis(400);

/// Kết quả của việc bảo đảm ký tự ổ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KyTuKetQua {
    /// Kernel đã tự gán — ta không làm gì.
    KernelTuGan(char),
    /// Kernel không gán trong hạn, ta đã gán.
    TaDaGan(char),
    /// Không có ký tự trống.
    HetKyTu,
    /// Không gán được (lỗi Mount Manager).
    Loi(String),
    /// Không cần (không phải Windows, hoặc định dạng RAW).
    KhongCan,
}

impl core::fmt::Display for KyTuKetQua {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            KyTuKetQua::KernelTuGan(c) => write!(f, "kernel tu gan {c}:"),
            KyTuKetQua::TaDaGan(c) => write!(f, "mounted {c}: (kernel does not auto-mount)"),
            KyTuKetQua::HetKyTu => write!(f, "out of drive letters"),
            KyTuKetQua::Loi(m) => write!(f, "error: {m}"),
            KyTuKetQua::KhongCan => write!(f, "no need to mount"),
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// Ký tự ổ đã bị chiếm, dạng bitmask (`GetLogicalDrives`).
pub fn used_drive_letters() -> u32 {
    unsafe { GetLogicalDrives() }
}

/// Chọn ký tự trống đầu tiên từ `E:` — **không bao giờ `A`/`B`/`C`**.
///
/// `A:`/`B:` là đĩa mềm truyền thống; `C:` gần như luôn là ổ hệ thống. Gan nham
/// `C:` là thao tác phá hoại.
pub fn pick_drive_letter(da_build: u32) -> Result<char, KyTuKetQua> {
    for c in b'E'..=b'Z' {
        let bit = (c - b'A') as u32;
        if da_build & (1 << bit) == 0 {
            return Ok(c as char);
        }
    }
    Err(KyTuKetQua::HetKyTu)
}

struct MountManager(HANDLE);

impl MountManager {
    fn open() -> Result<Self, u32> {
        let w = wide(MOUNTMGR_DEVICE);
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                core::ptr::null(),
                OPEN_EXISTING,
                0,
                core::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(unsafe { windows_sys::Win32::Foundation::GetLastError() });
        }
        Ok(MountManager(h))
    }

    fn ioctl(&self, ma: u32, into: &[u8], out_buf: &mut [u8]) -> Result<u32, u32> {
        let mut tra_ve: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                ma,
                if into.is_empty() {
                    core::ptr::null()
                } else {
                    into.as_ptr() as *const c_void
                },
                into.len() as u32,
                if out_buf.is_empty() {
                    core::ptr::null_mut()
                } else {
                    out_buf.as_mut_ptr() as *mut c_void
                },
                out_buf.len() as u32,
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

/// Đổi `\\?\Volume{..}\` sang `\??\Volume{..}` (dạng Mount Manager).
fn form_mount_manager(volume: &str) -> String {
    let v = volume.trim_end_matches('\\');
    if let Some(rest) = v.strip_prefix(r"\\?\") {
        format!(r"\??\{rest}")
    } else {
        v.to_string()
    }
}

/// Ký tự ổ **hiện tại** của một volume, nếu có.
///
/// Hỏi Mount Manager: `IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH` trả danh sách điểm
/// gắn; điểm dạng `\??\X:` nghĩa là volume đang có ký tự `X:`.
pub fn drive_letter_of(volume: &str) -> Option<char> {
    let mm = MountManager::open().ok()?;
    let dev = form_mount_manager(volume);
    let b: Vec<u16> = dev.encode_utf16().collect();

    let push_u16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    let mut q = Vec::with_capacity(8 + b.len() * 2);
    push_u16(&mut q, 8);
    push_u16(&mut q, (b.len() * 2) as u16);
    push_u16(&mut q, 0);
    push_u16(&mut q, 0);
    for x in &b {
        push_u16(&mut q, *x);
    }

    let mut out_buf = vec![0u8; 8 * 1024];
    let n = mm.ioctl(IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH, &q, &mut out_buf).ok()?;
    if (n as usize) < 8 {
        return None;
    }
    let msz = u16::from_le_bytes([out_buf[0], out_buf[1]]) as usize;
    if msz == 0 || 8 + msz > n as usize {
        return None;
    }
    // MultiSz: chuoi wide, ket thuc bang `\0`; quet tim `\??\X:`.
    let region: Vec<u16> = out_buf[8..8 + msz]
        .as_chunks::<2>().0.iter()
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    let s = String::from_utf16_lossy(&region);
    for part in s.split('\0') {
        let p = part.trim_end_matches(':');
        if p.starts_with(r"\??\") && p.len() == 7 {
            let c = p.chars().last()?;
            if c.is_ascii_alphabetic() {
                return Some(c.to_ascii_uppercase());
            }
        }
    }
    None
}

/// Gán ký tự ổ cho một volume (`IOCTL_MOUNTMGR_CREATE_POINT`).
///
/// `MOUNTMGR_CREATE_POINT_INPUT` (offset tính theo **byte**):
/// ```c
/// USHORT SymbolicLinkNameOffset;  // = 12 vi header 12 byte
/// USHORT SymbolicLinkNameLength;  // byte
/// USHORT Reserved1;
/// USHORT DeviceNameOffset;
/// USHORT DeviceNameLength;
/// USHORT Reserved2;
/// WCHAR  SymbolicLinkNameAndDeviceName[];
/// ```
pub fn assign_drive_letter(volume: &str, drive_letter: char) -> Result<(), String> {
    let mm = MountManager::open().map_err(|e| format!("MountPointManager error {e}"))?;
    let diem = format!("\\??\\{}:", drive_letter.to_ascii_uppercase());
    let dev = form_mount_manager(volume);

    let a: Vec<u16> = diem.encode_utf16().collect();
    let b: Vec<u16> = dev.encode_utf16().collect();

    let push_u16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    let mut into = Vec::with_capacity(12 + (a.len() + b.len()) * 2);
    push_u16(&mut into, 12);
    push_u16(&mut into, (a.len() * 2) as u16);
    push_u16(&mut into, 0);
    push_u16(&mut into, (12 + a.len() * 2) as u16);
    push_u16(&mut into, (b.len() * 2) as u16);
    push_u16(&mut into, 0);
    for x in &a {
        push_u16(&mut into, *x);
    }
    for x in &b {
        push_u16(&mut into, *x);
    }

    mm.ioctl(IOCTL_MOUNTMGR_CREATE_POINT, &into, &mut [])
        .map_err(|e| format!("CREATE_POINT error {e}"))?;
    Ok(())
}

/// **Gỡ mọi ký tự ổ** đang trỏ tới một volume.
///
/// Cần cho **ESP**: Windows tự gán ký tự cho mọi phân vùng FAT hợp lệ, nhưng
/// phân vùng boot **không được** hiện trong Explorer (owner).
///
/// ## Cách làm (đã đo)
///
/// Hỏi Mount Manager danh sách điểm gắn, **lọc out_buf điểm trỏ volume này** (so theo
/// đuôi `Volume{guid}`), rồi gửi `IOCTL_MOUNTMGR_DELETE_POINTS` với **chỉ các
/// điểm đó**.
///
/// ⚠️ Không gửi lại toàn bộ buffer query (bản đầu tôi làm vậy): buffer chứa
/// **mọi** điểm gắn của cả máy, gửi lại sẽ **xoá ký tự của ổ khác** — thao tác
/// phá hoại.
pub fn remove_drive_letter(volume: &str) -> Result<usize, String> {
    let mm = MountManager::open().map_err(|e| format!("MountPointManager error {e}"))?;
    let dev = form_mount_manager(volume);
    // Chi lay phan `Volume{guid}` de so khop.
    let lock = dev
        .rsplit_once("Volume")
        .map(|(_, g)| format!("Volume{g}"))
        .ok_or_else(|| format!("volume not co form Volume{{..}}: {dev}"))?;

    // B1: lay TOAN BO diem gan cua may.
    // `MOUNTMGR_MOUNT_POINT` rong = "tat ca".
    let mut out_buf = vec![0u8; 64 * 1024];
    let n = mm
        .ioctl(IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH, &[], &mut out_buf)
        .map_err(|e| format!("QUERY tat ca error {e}"))?;
    if (n as usize) < 8 {
        return Ok(0);
    }

    // `MOUNTMGR_MOUNT_POINTS`:
    //   u32 NumberOfMountPoints;
    //   MOUNTMGR_MOUNT_POINT MountPoints[];
    // MOUNTMGR_MOUNT_POINT = 5 x u16 (Offset/Length cua 3 ten + Reserved) = 20 B.
    // Moi ten nam trong phan du lieu, offset TU DAU buffer.
    let so_diem = u32::from_le_bytes([out_buf[0], out_buf[1], out_buf[2], out_buf[3]]) as usize;
    if so_diem == 0 {
        return Ok(0);
    }
    // ⚠️ Chan truoc: firmware tra `so_diem` lon hon buffer that (hoac buffer bi
    // cat) ⇒ vong lap doc ngoai mang. Da bao bang `get()` ben duoi, nhung chan
    // som cho ro rang va tranh cap phat vo ich.
    let so_diem_that = so_diem.min(((n as usize).saturating_sub(4)) / 20);
    if so_diem_that == 0 {
        return Ok(0);
    }
    let so_diem = so_diem_that;
    let read_name = |buf: &[u8], off: usize, len: usize| -> String {
        if off + len > buf.len() || len == 0 {
            return String::new();
        }
        let w: Vec<u16> = buf[off..off + len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_le_bytes(*p))
            .collect();
        String::from_utf16_lossy(&w)
    };

    // Gom cac diem thuoc volume nay.
    let mut choose: Vec<Vec<u8>> = Vec::new();
    for i in 0..so_diem {
        let o = 4 + i * 20;
        if o + 20 > n as usize {
            break;
        }
        let sl_name_off = u16::from_le_bytes([out_buf[o], out_buf[o + 1]]) as usize;
        let sl_name_len = u16::from_le_bytes([out_buf[o + 2], out_buf[o + 3]]) as usize;
        let dev_name_off = u16::from_le_bytes([out_buf[o + 4], out_buf[o + 5]]) as usize;
        let dev_name_len = u16::from_le_bytes([out_buf[o + 6], out_buf[o + 7]]) as usize;
        let dev = read_name(&out_buf[..n as usize], dev_name_off, dev_name_len);
        if !dev.contains(&lock) {
            continue;
        }
        let diem = read_name(&out_buf[..n as usize], sl_name_off, sl_name_len);
        // Chi quan tam diem dang `\??\X:`.
        let is_letter = diem.starts_with(r"\??\") && diem.ends_with(':');
        if is_letter {
            // Dung lai chinh 20 byte nay (offset da tro dung vao buffer goc).
            choose.push(out_buf[o..o + 20].to_vec());
        }
    }
    if choose.is_empty() {
        return Ok(0);
    }

    // B2: gui DELETE_POINTS chi voi cac diem da chon.
    // Phai DUNG LAI buffer: offset trong MOUNTMGR_MOUNT_POINT tinh tu DAU buffer.
    let mut lai = Vec::with_capacity(choose.len() * 64);
    lai.extend_from_slice(&(choose.len() as u32).to_le_bytes());
    // Ghi lai buffer tu dau: header 4 byte + N x 20 + du lieu ten.
    let mut name_region: Vec<u8> = Vec::new();
    let base = 4 + choose.len() * 20;
    let mut start = Vec::with_capacity(choose.len() * 20);
    for d in &choose {
        // `d` la 20 byte header cu; lay lai ten tu buffer goc theo offset cu.
        let sl_off = u16::from_le_bytes([d[0], d[1]]) as usize;
        let sl_len = u16::from_le_bytes([d[2], d[3]]) as usize;
        let de_off = u16::from_le_bytes([d[4], d[5]]) as usize;
        let de_len = u16::from_le_bytes([d[6], d[7]]) as usize;
        let sl = out_buf
            .get(sl_off..sl_off + sl_len)
            .ok_or_else(|| format!("offset name assign point {sl_off}+{sl_len} outside buffer"))?;
        let de = out_buf
            .get(de_off..de_off + de_len)
            .ok_or_else(|| format!("offset name device at {de_off}+{de_len} outside buffer"))?;
        let mut h = [0u8; 20];
        let sl_new = base + name_region.len();
        h[0..2].copy_from_slice(&(sl_new as u16).to_le_bytes());
        h[2..4].copy_from_slice(&(sl_len as u16).to_le_bytes());
        // h[4..6] = Reserved1, h[10..12] = Reserved2, h[16..18] = Reserved3.
        // `MOUNTMGR_MOUNT_POINT` co 3 cap (Offset,Length) + 2 u16 Reserved;
        // ta chi dung cap 1 (diem gan) va cap 2 (thiet bi) — cap 3 de 0.
        name_region.extend_from_slice(sl);
        let de_new = base + name_region.len();
        h[4..6].copy_from_slice(&(de_new as u16).to_le_bytes());
        h[6..8].copy_from_slice(&(de_len as u16).to_le_bytes());
        name_region.extend_from_slice(de);
        start.extend_from_slice(&h);
    }
    lai.extend_from_slice(&start);
    lai.extend_from_slice(&name_region);

    mm.ioctl(IOCTL_MOUNTMGR_DELETE_POINTS, &lai, &mut [])
        .map_err(|e| format!("DELETE_POINTS error {e}"))?;
    Ok(choose.len())
}

/// **Bảo đảm** phân vùng DATA có ký tự ổ — chờ kernel trước, chỉ gán khi quá hạn.
///
/// `cho_toi_da` cho phép test dùng hạn ngắn (ví dụ 0) để không phải chờ 4 giây.
pub fn ensure_drive_letter(volume: &str, for_toi_da: Duration) -> KyTuKetQua {
    let start = Instant::now();
    loop {
        // Kernel đã gán chưa?
        if let Some(c) = drive_letter_of(volume) {
            return KyTuKetQua::KernelTuGan(c);
        }
        if start.elapsed() >= for_toi_da {
            break;
        }
        std::thread::sleep(NHIP_KIEM.min(for_toi_da));
    }

    // Hết hạn — tự gán.
    let kt = match pick_drive_letter(used_drive_letters()) {
        Ok(c) => c,
        Err(e) => return e,
    };
    match assign_drive_letter(volume, kt) {
        Ok(()) => KyTuKetQua::TaDaGan(kt),
        Err(m) => KyTuKetQua::Loi(m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hằng số IOCTL giải mã đúng theo `CTL_CODE(0x6D, fn, 0, 0)`.
    #[test]
    fn hang_so_ioctl_giai_ma_build() {
        let ctl = |dt: u32, fn_: u32| (dt << 16) | (fn_ << 2);
        assert_eq!(IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH, ctl(0x6D, 0x0));
        assert_eq!(IOCTL_MOUNTMGR_CREATE_POINT, ctl(0x6D, 0x2));
        assert_eq!(IOCTL_MOUNTMGR_DELETE_POINTS, ctl(0x6D, 0x4));
        assert_eq!(IOCTL_MOUNTMGR_CREATE_POINT, 0x006D_0008);
    }

    /// **Bất biến an toàn**: không bao giờ chọn `A:`, `B:`, `C:`.
    #[test]
    fn not_report_hour_choose_a_b_c() {
        let c = pick_drive_letter(0).unwrap();
        assert!(c >= 'E', "must tu E: point di, duoc {c}");
        // Dù A..D trống nhưng E..Z đã dùng ⇒ báo hết, KHÔNG rơi về A/B/C.
        let mut m = 0u32;
        for c in b'E'..=b'Z' {
            m |= 1 << (c - b'A') as u32;
        }
        assert_eq!(pick_drive_letter(m), Err(KyTuKetQua::HetKyTu));
    }

    /// Bỏ qua ký tự đã dùng.
    #[test]
    fn remove_qua_ky_tu_da_build() {
        let mut m = 0u32;
        m |= 1 << (b'E' - b'A') as u32;
        m |= 1 << (b'F' - b'A') as u32;
        assert_eq!(pick_drive_letter(m).unwrap(), 'G');
    }

    /// `dang_mount_manager` đổi đúng dạng, và **không** sinh `X:\`.
    #[test]
    fn rename_form_mount_manager() {
        assert_eq!(
            form_mount_manager(r"\\?\Volume{abc}\"),
            r"\??\Volume{abc}"
        );
        assert!(!form_mount_manager(r"\\?\Volume{abc}\").contains(":\\"));
    }

    /// **Hạn 0 ⇒ gán ngay** (không chờ) — kiểm nhánh "quá hạn".
    ///
    /// Dùng một volume **không tồn tại** để không phải chạm USB thật: hàm phải
    /// trả `Loi`/`HetKyTu` chứ không treo.
    #[test]
    fn han_0_not_hang() {
        let t = Instant::now();
        let r = ensure_drive_letter(r"\\?\Volume{00000000-0000-0000-0000-000000000000}\", Duration::ZERO);
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "must tra ve nhanh, da mat {:?}",
            t.elapsed()
        );
        // Khong the la KernelTuGan vi volume khong ton tai.
        assert!(!matches!(r, KyTuKetQua::KernelTuGan(_)), "{r:?}");
    }

    /// Hằng thời gian phải hợp lý: chờ kernel ít nhất 2 giây (Windows cần
    /// 1..2 giây để mount), nhưng không quá 10 giây (GUI không được treo lâu).
    #[test]
    fn han_for_hop_reason() {
        assert!(CHO_TOI_DA >= Duration::from_secs(2), "{CHO_TOI_DA:?}");
        assert!(CHO_TOI_DA <= Duration::from_secs(10), "{CHO_TOI_DA:?}");
        assert!(NHIP_KIEM < CHO_TOI_DA);
    }
}

