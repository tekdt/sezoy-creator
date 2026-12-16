//! `thiet-bi-dem` — bọc **thiết bị vật lý** bằng lớp nệm **theo kích thước sector
//! của chính thiết bị đó**.
//!
//! # Vì sao bắt buộc
//!
//! Windows chỉ cho phép `WriteFile` trên `\\.\PhysicalDriveN` khi:
//!
//! * vị trí ghi **căn theo sector** của thiết bị, VÀ
//! * **độ dài** ghi là **bội số của sector đó**.
//!
//! ⚠️ Sector **không cố định 512**: thiết bị 4Kn dùng 4096 (owner, 2026-11-27;
//! ảnh `ventoy_4k.disk.img` khai `bytes_per_sector = 0x1000`). Vì vậy lớp nệm
//! nhận [`SectorSize`] từ **tham số**, không dùng hằng số.
//!
//! Vi phạm ⇒ `ERROR_INVALID_PARAMETER` (`os error 87`). Đã đo thật: `fatfs` ghi
//! từng bảng FAT, từng cụm 2048 B — đa số căn được, nhưng khi ghi **boot
//! sector** hay **entry thư mục** thì không, và `write_all` của `std` chia nhỏ
//! buffer tuỳ ý.
//!
//! # Cách xử lý
//!
//! Giữ một **bộ đệm 512 byte** đại diện cho sector đang sửa. Mọi lệnh `write`
//! nhỏ đều vá vào bộ đệm; chỉ khi **rời sector** (hoặc `flush`) mới đẩy **nguyên
//! một sector** xuống thiết bị. `read` cũng đọc nguyên sector rồi cắt.
//!
//! Nhờ vậy tầng trên (`fatfs`) thấy một thiết bị byte-oriented bình thường, còn
//! thiết bị thật chỉ nhận IO **đúng sector**.

use std::io::{self, Read, Seek, SeekFrom, Write};

/// Kích thước sector của thiết bị đích.
/// Lớp nệm mặc định dùng 512 khi người gọi không nói rõ — **chỉ để tương
/// thích**; đường sản xuất phải truyền sector đọc từ thiết bị.
pub const SECTOR_MAC_DINH: u64 = 512;

pub struct ThietBiDem<D> {
    dev: D,
    /// Vị trí (byte) **tuyệt đối** mà lần đọc/ghi kế tiếp sẽ chạm.
    pos: u64,
    /// **Kích thước sector của chính thiết bị** (512 hoặc 4096).
    ///
    /// Không dùng hằng số: thiết bị 4Kn cần gom khối 4096, và ghi khối 512 lên
    /// nó sẽ bị `ERROR_INVALID_PARAMETER`.
    ss: crate::sector::SectorSize,
    /// Nội dung sector chứa `pos`, đã đọc từ thiết bị.
    buf: Vec<u8>,
    /// Sector trong `buf` đang ứng với vị trí tuyệt đối nào.
    buf_lba: u64,
    /// `buf` có bẩn (cần đẩy xuống) không.
    buf_ban: bool,
    /// `buf` có dữ liệu hợp lệ chưa (đã đọc từ đĩa).
    buf_hop_le: bool,
    /// Tổng số byte của thiết bị (để chặn ghi ngoài phạm vi).
    len: u64,
}

impl<D: Read + Write + Seek> ThietBiDem<D> {
    /// Boc thiet bi voi **sector lay tu thiet bi**.
    ///
    /// `ss` bat buoc: 512 va 4096 deu co that, va gom sai khoi se lam moi lenh
    /// ghi bi tu choi.
    pub fn moi(dev: D, len: u64, ss: crate::sector::SectorSize) -> Self {
        ThietBiDem {
            dev,
            pos: 0,
            ss,
            buf: vec![0u8; ss.bytes() as usize],
            buf_lba: u64::MAX,
            buf_ban: false,
            buf_hop_le: false,
            len,
        }
    }

    /// Tương thích: mặc định 512. **Đường sản xuất dùng [`Self::moi`]**.
    pub fn new(dev: D, len: u64) -> Self {
        Self::moi(dev, len, crate::sector::SectorSize::S512)
    }

    /// Kích thước sector đang dùng.
    pub fn sector(&self) -> crate::sector::SectorSize {
        self.ss
    }

    fn ss_bytes(&self) -> u64 {
        self.ss.bytes_u64()
    }

    /// Nạp sector chứa `pos` vào bộ đệm (đọc từ thiết bị nếu chưa có).
    ///
    /// Chỉ dùng khi cần **giữ** nội dung cũ của sector (ghi một phần). Đường
    /// ghi đè toàn sector dùng [`Self::nap_sector_ghi_de`] để khỏi tốn lượt đọc
    /// (`OD-177`).
    fn load_sector(&mut self) -> io::Result<()> {
        let ssb = self.ss_bytes();
        let lba = self.pos / ssb;
        if self.buf_hop_le && self.buf_lba == lba {
            return Ok(());
        }
        self.push_sector()?;
        self.dev.seek(SeekFrom::Start(lba * ssb))?;
        let mut tmp = vec![0u8; ssb as usize];
        let mut da = 0usize;
        while da < tmp.len() {
            match self.dev.read(&mut tmp[da..]) {
                Ok(0) => break,
                Ok(n) => da += n,
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        self.buf = tmp;
        self.buf_lba = lba;
        self.buf_hop_le = true;
        self.buf_ban = false;
        Ok(())
    }

    /// Nạp sector **không đọc** vì mọi byte sẽ được ghi đè ngay.
    ///
    /// `OD-177` — tối ưu hiệu năng cho USB: ảnh ESP 64 MiB ghi đè toàn bộ từng
    /// sector; bản cũ đọc lại cả 131 072 sector (read+write 512 B mỗi lần) ⇒
    /// trên USB 2.0 mất >600 s (đo được: tiến trình treo). Vẫn giữ bất biến
    /// "mỗi lần ghi xuống thiết bị đúng 1 sector căn".
    fn nap_sector_ghi_de(&mut self) -> io::Result<()> {
        let ssb = self.ss_bytes();
        let lba = self.pos / ssb;
        if self.buf_hop_le && self.buf_lba == lba {
            return Ok(());
        }
        self.push_sector()?;
        self.buf.clear();
        self.buf.resize(ssb as usize, 0);
        self.buf_lba = lba;
        self.buf_hop_le = true;
        self.buf_ban = false;
        Ok(())
    }

    /// Đẩy sector bẩn xuống — **một lần ghi đúng `sector` byte**.
    fn push_sector(&mut self) -> io::Result<()> {
        if !self.buf_ban || !self.buf_hop_le {
            return Ok(());
        }
        let ssb = self.ss_bytes();
        self.dev.seek(SeekFrom::Start(self.buf_lba * ssb))?;
        let mut write = 0usize;
        while write < self.buf.len() {
            let n = self.dev.write(&self.buf[write..])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "device wrote 0 bytes",
                ));
            }
            write += n;
        }
        self.buf_ban = false;
        Ok(())
    }
}

impl<D: Read + Write + Seek> Read for ThietBiDem<D> {
    fn read(&mut self, ra: &mut [u8]) -> io::Result<usize> {
        if ra.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let ssb = self.ss_bytes();
        let need = ra.len().min((self.len - self.pos) as usize);
        let mut da = 0usize;
        while da < need {
            self.load_sector()?;
            let inside = (self.pos % ssb) as usize;
            let get = (ssb as usize - inside).min(need - da);
            ra[da..da + get].copy_from_slice(&self.buf[inside..inside + get]);
            da += get;
            self.pos += get as u64;
        }
        Ok(da)
    }
}

impl<D: Read + Write + Seek> Write for ThietBiDem<D> {
    fn write(&mut self, tu: &[u8]) -> io::Result<usize> {
        if tu.is_empty() {
            return Ok(0);
        }
        if self.pos >= self.len {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "write past the end of the device",
            ));
        }
        let ssb = self.ss_bytes();
        let need = tu.len().min((self.len - self.pos) as usize);
        let mut da = 0usize;
        // `OD-177`: vùng căn sector ghi THẲNG xuống thiết bị theo khối lớn.
        //
        // Bản cũ bắt mọi lần ghi đi qua đệm rồi đẩy **512 B một syscall**; ảnh
        // ESP 64 MiB ⇒ 131 072 lần ghi, đo trên USB 2.0 >10 phút (treo). Bất
        // biến `OD-151` chỉ đòi *vị trí căn sector* + *độ dài bội sector* —
        // khối lớn vẫn thoả. Đo: 1 lần 64 MiB nhanh hơn nhiều bậc.
        if da < need && self.pos.is_multiple_of(ssb) {
            // Đẩy bất kỳ sector bẩn đang giữ TRƯỚC (giữ đúng thứ tự byte).
            self.push_sector()?;
            let max_len = (need - da) as u64 / ssb * ssb;
            if max_len > 0 {
                self.dev.seek(SeekFrom::Start(self.pos))?;
                self.dev.write_all(&tu[da..da + max_len as usize])?;
                da += max_len as usize;
                self.pos += max_len;
                self.buf_hop_le = false;
                self.buf_ban = false;
            }
        }
        while da < need {
            let inside = (self.pos % ssb) as usize;
            let set = (ssb as usize - inside).min(need - da);
            // `OD-177`: nếu lần ghi này phủ TRỌN sector (bắt đầu ở đầu sector và
            // đủ `ssb` byte) thì đệm zero là đủ — không cần đọc nội dung cũ.
            if inside == 0 && set == ssb as usize {
                self.nap_sector_ghi_de()?;
            } else {
                self.load_sector()?;
            }
            self.buf[inside..inside + set].copy_from_slice(&tu[da..da + set]);
            self.buf_ban = true;
            da += set;
            self.pos += set as u64;
            if self.pos.is_multiple_of(ssb) {
                self.push_sector()?;
            }
        }
        Ok(da)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.push_sector()?;
        self.dev.flush()
    }
}

impl<D: Read + Write + Seek> Seek for ThietBiDem<D> {
    fn seek(&mut self, vi: SeekFrom) -> io::Result<u64> {
        let moi = match vi {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(n) => self.len as i64 + n,
            SeekFrom::Current(n) => self.pos as i64 + n,
        };
        if moi < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek am"));
        }
        self.pos = moi as u64;
        Ok(self.pos)
    }
}

impl<D> ThietBiDem<D> {
    pub fn into_inside(self) -> D {
        self.dev
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Ghi các đoạn NHỎ KHÔNG căn sector vẫn phải cho ra byte đúng.
    ///
    /// Đây là bất biến trung tâm: `fatfs` ghi kiểu này. Trên thiết bị vật lý
    /// không nệm sẽ là `os error 87`.
    #[test]
    fn small_unaligned_writes_land_correctly() {
        let goc = Cursor::new(vec![0u8; 4096]);
        let mut t = ThietBiDem::new(goc, 4096);
        t.seek(SeekFrom::Start(100)).unwrap();
        t.write_all(b"ABC").unwrap(); // 100..103, khong can sector
        t.seek(SeekFrom::Start(511)).unwrap();
        t.write_all(b"X").unwrap(); // vuot ranh gioi sector
        t.seek(SeekFrom::Start(512)).unwrap();
        t.write_all(b"Y").unwrap();
        t.flush().unwrap();

        let b = t.into_inside().into_inner();
        assert_eq!(&b[100..103], b"ABC");
        assert_eq!(b[511], b'X');
        assert_eq!(b[512], b'Y');
    }

    /// Doc lai phai thay dung du lieu da ghi, ke ca khi ghi tung byte.
    #[test]
    fn reads_back_after_byte_writes() {
        let goc = Cursor::new(vec![0u8; 2048]);
        let mut t = ThietBiDem::new(goc, 2048);
        for i in 0..700u64 {
            t.seek(SeekFrom::Start(i)).unwrap();
            t.write_all(&[i as u8]).unwrap();
        }
        t.flush().unwrap();
        for i in 0..700u64 {
            t.seek(SeekFrom::Start(i)).unwrap();
            let mut b = [0u8; 1];
            t.read_exact(&mut b).unwrap();
            assert_eq!(b[0], i as u8, "byte thu {i}");
        }
    }

    /// **Bất biến với thiết bị**: mọi lần `WriteFile` xuống thiết bị thật phải
    /// là **đúng 512 byte** và **căn sector**.
    ///
    /// Dùng một thiết bị giả GHI LẠI các lời gọi để kiểm — đây là cách chứng
    /// minh mà không cần USB.
    #[test]
    fn every_device_write_is_one_aligned_sector() {
        struct GhiLai {
            inner: Cursor<Vec<u8>>,
            vi_tri: Vec<u64>,
            length: Vec<usize>,
        }
        impl Read for GhiLai {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                self.inner.read(b)
            }
        }
        impl Seek for GhiLai {
            fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
                self.inner.seek(p)
            }
        }
        impl Write for GhiLai {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.vi_tri.push(self.inner.position());
                self.length.push(b.len());
                self.inner.write(b)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.inner.flush()
            }
        }

        let g = GhiLai {
            inner: Cursor::new(vec![0u8; 8192]),
            vi_tri: Vec::new(),
            length: Vec::new(),
        };
        let mut t = ThietBiDem::new(g, 8192);
        // Ghi kieu fatfs: nhieu doan nho, lech nhau.
        for (vi, n) in [(0u64, 3usize), (10, 90), (200, 500), (700, 7), (1000, 1500)] {
            t.seek(SeekFrom::Start(vi)).unwrap();
            t.write_all(&vec![0xAAu8; n]).unwrap();
        }
        t.flush().unwrap();

        let g = t.into_inside();
        assert!(!g.vi_tri.is_empty(), "phai co it nhat mot lan ghi xuong thiet bi");
        for (i, (&vt, &dd)) in g.vi_tri.iter().zip(g.length.iter()).enumerate() {
            // Bất biến `OD-151` (đúng điều Windows đòi): vị trí CĂN sector và
            // độ dài là BỘI SỐ sector. `OD-177` cho phép khối lớn (nhiều
            // sector) thay vì đúng 1 sector — nếu không, 64 MiB thành 131 072
            // syscall và treo trên USB.
            assert!(vt.is_multiple_of(SECTOR_MAC_DINH), "lan ghi {i} tai {vt} KHONG can sector");
            assert!(
                dd as u64 % SECTOR_MAC_DINH == 0 && dd > 0,
                "lan ghi {i} dai {dd} byte, phai la boi so cua {SECTOR_MAC_DINH}"
            );
        }
    }

    /// `OD-177`: ghi đè TRỌN sector KHÔNG được đọc nội dung cũ (tối ưu USB).
    ///
    /// Đo trên USB 2 GB: bản cũ đọc+rồi ghi từng sector cho ảnh ESP 64 MiB ⇒
    /// >600 s (treo). Test này đếm số lần `read` xuống thiết bị: ghi đè toàn
    /// sector ⇒ 0 lần read; ghi một phần ⇒ phải có read (giữ dữ liệu cũ).
    #[test]
    fn full_sector_overwrite_does_not_read_back() {
        struct Dem {
            inner: Cursor<Vec<u8>>,
            doc: usize,
        }
        impl Read for Dem {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                self.doc += 1;
                self.inner.read(b)
            }
        }
        impl Seek for Dem {
            fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
                self.inner.seek(p)
            }
        }
        impl Write for Dem {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.inner.write(b)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.inner.flush()
            }
        }

        // Ghi 2048 byte căn sector ⇒ 4 sector, KHONG duoc read lan nao.
        let mut t = ThietBiDem::new(
            Dem { inner: Cursor::new(vec![0u8; 2048]), doc: 0 },
            2048,
        );
        t.write_all(&vec![0x5Au8; 2048]).unwrap();
        t.flush().unwrap();
        assert_eq!(t.into_inside().doc, 0, "ghi de toan sector khong duoc read");

        // Ghi 3 byte lech ⇒ phai doc lai phan con lai cua sector.
        let mut t2 = ThietBiDem::new(
            Dem { inner: Cursor::new(vec![0u8; 2048]), doc: 0 },
            2048,
        );
        t2.seek(SeekFrom::Start(100)).unwrap();
        t2.write_all(b"xyz").unwrap();
        t2.flush().unwrap();
        assert!(t2.into_inside().doc > 0, "ghi mot phan phai doc de giu du lieu cu");
    }

    /// Seek am bi tu choi.
    #[test]
    fn negative_seek_is_refused() {
        let goc = Cursor::new(vec![0u8; 1024]);
        let mut t = ThietBiDem::new(goc, 1024);
        assert!(t.seek(SeekFrom::Current(-1)).is_err());
        t.seek(SeekFrom::Start(0)).unwrap();
        t.seek(SeekFrom::Current(-1)).unwrap_or(0);
        assert!(t.seek(SeekFrom::Start(0)).is_ok());
    }

    /// Khong doc/ghi vuot `len`.
    #[test]
    fn never_reads_or_writes_past_len() {
        let goc = Cursor::new(vec![0u8; 4096]);
        let mut t = ThietBiDem::new(goc, 1024);
        t.seek(SeekFrom::Start(1020)).unwrap();
        let mut b = [0u8; 100];
        let n = t.read(&mut b).unwrap();
        assert_eq!(n, 4, "chi doc duoc 4 byte con lai");
    }

    /// **Bất biến 4Kn**: trên thiết bị sector 4096, mọi lần ghi xuống thiết bị
    /// phải là **đúng 4096 và căn 4096** — KHÔNG phải 512.
    ///
    /// Đây là lý do owner nêu: *"mỗi thiết bị có một kiểu sector khác nhau"*.
    /// Nếu lớp nệm vẫn gom 512, thiết bị 4Kn trả `ERROR_INVALID_PARAMETER`.
    #[test]
    fn on_device_bi_4kn_write_build_4096_va_need_4096() {
        struct GhiLai {
            inner: Cursor<Vec<u8>>,
            vi_tri: Vec<u64>,
            length: Vec<usize>,
        }
        impl Read for GhiLai {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                self.inner.read(b)
            }
        }
        impl Seek for GhiLai {
            fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
                self.inner.seek(p)
            }
        }
        impl Write for GhiLai {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.vi_tri.push(self.inner.position());
                self.length.push(b.len());
                self.inner.write(b)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.inner.flush()
            }
        }

        let g = GhiLai {
            inner: Cursor::new(vec![0u8; 64 * 1024]),
            vi_tri: Vec::new(),
            length: Vec::new(),
        };
        let mut t = ThietBiDem::moi(g, 64 * 1024, crate::sector::SectorSize::S4096);
        for (vi, n) in [(0u64, 3usize), (100, 90), (4000, 1000), (9000, 5000)] {
            t.seek(SeekFrom::Start(vi)).unwrap();
            t.write_all(&vec![0xBBu8; n]).unwrap();
        }
        t.flush().unwrap();

        let g = t.into_inside();
        assert!(!g.vi_tri.is_empty(), "phai co ghi xuong thiet bi");
        for (i, (&vt, &dd)) in g.vi_tri.iter().zip(g.length.iter()).enumerate() {
            assert!(vt.is_multiple_of(4096), "lan ghi {i} tai {vt} KHONG can 4096");
            assert_eq!(dd, 4096, "lan ghi {i} dai {dd} byte, phai dung 4096");
        }
    }
}
