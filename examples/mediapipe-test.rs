//! `mediapipe-test` — chay `tao_media` out_path FILE ANH de kiem bang cong cu ngoai.
use std::io::{Seek, SeekFrom};

struct Tep {
    f: std::fs::File,
    len: u64,
    pos: u64,
}
impl std::io::Read for Tep {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        use std::io::{Read, Seek};
        self.f.seek(SeekFrom::Start(self.pos))?;
        let n = self.f.read(b)?;
        self.pos += n as u64;
        Ok(n)
    }
}
impl std::io::Write for Tep {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        use std::io::{Seek, Write};
        self.f.seek(SeekFrom::Start(self.pos))?;
        let n = self.f.write(b)?;
        self.pos += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.f.flush()
    }
}
impl Seek for Tep {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        let n = match p {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(n) => self.len as i64 + n,
            SeekFrom::Current(n) => self.pos as i64 + n,
        };
        if n < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "neg"));
        }
        self.pos = n as u64;
        Ok(self.pos)
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let out_path = a
        .get(1)
        .cloned()
        .unwrap_or("D:/sezoy-lab/partres/out/pipe.img".into());
    let mb: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(256);
    let gpt = a.iter().any(|x| x == "--gpt");
    let fs = a
        .iter()
        .position(|x| x == "--fs")
        .and_then(|i| a.get(i + 1))
        .cloned()
        .unwrap_or("ntfs".into());
    let format = sezoy_creator::datafs::DataFs::tu_string(&fs).expect("fs");
    // --legacy <toolkit-dir>: sin h core.img/boot.img va nhung (MBR gap / GPT BIOS Boot).
    let legacy = a.iter().position(|x| x == "--legacy").and_then(|i| a.get(i+1)).cloned();
    let mut core_blob: Option<Vec<u8>> = None;
    let mut boot_blob: Option<Vec<u8>> = None;
    let tbl = if gpt { sezoy_creator::table::TableKind::Gpt } else { sezoy_creator::table::TableKind::Mbr };
    if let Some(dir) = &legacy {
        if let Some((c,b)) = sezoy_creator::mediabuild::sinh_legacy(std::path::Path::new(dir), tbl) {
            println!("legacy core={} boot={}", c.len(), b.len());
            core_blob = Some(c); boot_blob = Some(b);
        }
    }

    let bytes = mb * 1024 * 1024;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&out_path)
        .unwrap();
    f.set_len(bytes).unwrap();
    let mut t = Tep {
        f,
        len: bytes,
        pos: 0,
    };

    // --cfg <file>: dùng grub.cfg thật (hai nhánh). --add <tên>=<file>: thêm
    // file vào ESP (vd `boot/ipxe.lkrn=..`, `esp.img=..`).
    let cfg_bytes = a
        .iter()
        .position(|x| x == "--cfg")
        .and_then(|i| a.get(i + 1))
        .map(|f| std::fs::read(f).expect("doc cfg"))
        .unwrap_or_else(|| b"set default=0\n".to_vec());
    let mut file = vec![("boot/grub/grub.cfg".to_string(), cfg_bytes)];
    let mut ai = 0;
    while ai < a.len() {
        if a[ai] == "--add" {
            if let Some(spec) = a.get(ai + 1) {
                if let Some((name, path)) = spec.split_once('=') {
                    file.push((name.to_string(), std::fs::read(path).expect("doc add")));
                }
            }
        }
        ai += 1;
    }
    let y = sezoy_creator::mediapipe::YeuCauMedia { sector_size: 512, 
        device: &out_path,
        total_byte: bytes,
        table: if gpt {
            sezoy_creator::table::TableKind::Gpt
        } else {
            sezoy_creator::table::TableKind::Mbr
        },
        determine_form_data: format,
        label_data: "SEZOY_DATA",
        file_boot: &file,
        need_ky_tu: false,
        device_bi_de_assign_ky_tu: None,
        core_img: core_blob.as_deref(),
        boot_img_440: boot_blob.as_deref(),
    };
    let mut td = sezoy_creator::workflow::KhongTheoDoi;
    match sezoy_creator::mediapipe::create_media(&mut t, &y, &mut td) {
        Ok(kq) => {
            println!(
                "PASS {} ({mb} MB, {:?}, {})",
                out_path, kq.table, kq.determine_form_data
            );
            println!(
                "   ESP  @ {:>10} .. {:>10}  ({} B)",
                kq.esp_offset,
                kq.esp_offset + kq.esp_bytes,
                kq.esp_bytes
            );
            println!(
                "   DATA @ {:>10} .. {:>10}  ({} B)",
                kq.data_offset,
                kq.data_offset + kq.data_bytes,
                kq.data_bytes
            );
            println!("   {} file / {} byte vao ESP", kq.so_file, kq.byte_boot);
        }
        Err(e) => {
            println!("FAIL: {e:?}");
            std::process::exit(1);
        }
    }
}
