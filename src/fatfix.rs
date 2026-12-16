//! `fatfix.rs` — **sửa hai sai lệch của `fatfs` 0.3.6** ở tầng byte.
//!
//! Cả hai đều **đối chiếu đặc tả Microsoft chính thức** (*Microsoft Extensible
//! Firmware Initiative FAT32 File System Specification*, v1.03, 2000-12-06),
//! không suy đoán:
//!
//! | Vấn đề | Đặc tả nói | `fatfs` 0.3.6 làm |
//! |---|---|---|
//! | `.`/`..` | hai mục **32 byte ĐẦU TIÊN**; gốc **không** có; LFN chỉ gắn với **một** mục tên ngắn | sinh thêm mục LFN rác trước `.`/`..` (`dir.rs:446` luôn gọi `LfnEntriesGenerator`) |
//! | `FSInfo` | `FSI_Free_Count` = số cluster trống, hoặc `0xFFFFFFFF` = chưa biết | không bao giờ cập nhật sau `format_volume` (`fs.rs:204/211` chỉ cộng dồn khi đã có giá trị) |
//!
//! Module này **không** vá thư viện (nâng cấp `fatfs` sẽ mất bản vá): nó ghi lại
//! đúng byte sau khi thư viện ghi xong.
//!
//! Dùng cho **cả** [`crate::mediapipe`] và [`crate::ghidja`].

use std::io::{Read, Seek, SeekFrom, Write};

/// Tham số đã kiểm của một volume **FAT32**.
///
/// Chỉ dựng được khi volume **thật sự là FAT32** theo đặc tả v1.03
/// §"FAT Type Determination": `CountofClusters >= 65525`. `fatfs` chọn FAT12
/// cho volume nhỏ (**đo được**: 2 MiB ⇒ FAT12) — và trên FAT12 thì offset 36
/// (`BPB_FATSz32`) và 44 (`BPB_RootClus`) là **rác**, nên mọi phép tính từ đó
/// đều vô nghĩa.
struct Bpb {
    bps: u64,
    spc: u64,
    res: u64,
    fatsz: u64,
    /// Byte bắt đầu vùng dữ liệu (cluster 2).
    data_start: u64,
    /// Tổng số cluster dữ liệu.
    so_cluster: u64,
    /// Sector chứa FSInfo.
    fsinfo_sec: u64,
    /// Cluster gốc.
    root_clus: u64,
}

/// Đọc và **kiểm** BPB; trả `None` nếu volume không phải FAT32.
fn read_bpb<D: Read + Seek>(v: &mut D) -> Result<Option<Bpb>, String> {
    let mut bs = [0u8; 512];
    v.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    v.read_exact(&mut bs).map_err(|e| e.to_string())?;
    let u16at = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as u64;
    let u32at = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as u64;

    let bps = u16at(&bs, 11);
    let spc = bs[13] as u64;
    let res = u16at(&bs, 14);
    let nfat = bs[16] as u64;
    if bps == 0 || spc == 0 || res == 0 || nfat == 0 {
        return Ok(None);
    }
    // `BPB_TotSec16` != 0 thì đó là tổng sector; ngược lại dùng `BPB_TotSec32`
    // (đặc tả §"BPB"). Đọc sai một trong hai cho ra số cluster rác.
    let tot16 = u16at(&bs, 19);
    let total_sec = if tot16 != 0 { tot16 } else { u32at(&bs, 32) };
    // FAT12 dùng `BPB_FATSz16`; FAT32 dùng `BPB_FATSz32` và **bắt buộc**
    // `BPB_FATSz16 == 0` (đặc tả: *"For FAT32, this field must be 0"*).
    let fatsz16 = u16at(&bs, 22);
    let fatsz32 = u32at(&bs, 36);
    if total_sec == 0 || fatsz32 == 0 || fatsz16 != 0 {
        return Ok(None);
    }
    let data_sec = total_sec.saturating_sub(res + nfat * fatsz32);
    let so_cluster = data_sec / spc;
    // Ngưỡng cứng của đặc tả: < 65525 cluster ⇒ KHÔNG phải FAT32.
    if so_cluster < 65525 {
        return Ok(None);
    }
    let root_clus = u32at(&bs, 44);
    if root_clus < 2 || root_clus >= so_cluster + 2 {
        return Ok(None);
    }
    Ok(Some(Bpb {
        bps,
        spc,
        res,
        fatsz: fatsz32,
        data_start: (res + nfat * fatsz32) * bps,
        so_cluster,
        fsinfo_sec: u16at(&bs, 48),
        root_clus,
    }))
}

/// **Dựng lại cluster đầu của mỗi thư mục con** cho `.`/`..` đúng đặc tả.
///
/// Đặc tả Microsoft FAT32 v1.03 §"FAT Directory Structure": hai mục đặc biệt
/// nằm ở **hai slot 32 byte ĐẦU TIÊN**; thư mục gốc **không** có chúng; mục LFN
/// chỉ gắn với **một** mục tên ngắn nên **không** áp dụng cho `.`/`..`.
///
/// Trả số thư mục đã sửa (`0` nếu volume không phải FAT32 — bỏ qua, không lỗi).
pub fn fix_dot_entries<D: Read + Write + Seek>(v: &mut D) -> Result<usize, String> {
    let Some(bp) = read_bpb(v)? else {
        return Ok(0);
    };
    let cs = bp.bps * bp.spc;
    let limit = {
        let cur_pos = v.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        v.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        cur_pos
    };

    // --- Kiểm biên bắt buộc: trả lỗi rõ thay vì `failed to fill whole buffer` ---
    let pham_vi = |c: u64| -> Result<u64, String> {
        if c < 2 {
            return Err(format!("cluster {c} lies in the reserved region"));
        }
        let off = bp.data_start + (c - 2) * cs;
        if off + cs > limit {
            return Err(format!(
                "cluster {c} exceeds the device (offset {off} + {cs} > {limit})"
            ));
        }
        Ok(off)
    };
    let read_clus = |v: &mut D, c: u64| -> Result<Vec<u8>, String> {
        let off = pham_vi(c)?;
        let mut b = vec![0u8; cs as usize];
        v.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        v.read_exact(&mut b).map_err(|e| e.to_string())?;
        Ok(b)
    };
    let write_clus = |v: &mut D, c: u64, b: &[u8]| -> Result<(), String> {
        let off = pham_vi(c)?;
        v.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        v.write_all(b).map_err(|e| e.to_string())
    };
    let fat_next = |v: &mut D, c: u64| -> Result<u64, String> {
        let off = bp.res * bp.bps + c * 4;
        if off + 4 > bp.data_start {
            return Err(format!("FAT entry {c} vuot bang FAT"));
        }
        let mut b = [0u8; 4];
        v.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        v.read_exact(&mut b).map_err(|e| e.to_string())?;
        Ok(u32::from_le_bytes(b) as u64)
    };

    // --- Duyệt cây thư mục, gom `(cluster_con, cluster_cha)` ---
    let mut need_fix: Vec<(u64, u64)> = Vec::new();
    let mut hang: Vec<u64> = vec![bp.root_clus];
    let mut da_consider = 0usize;
    while let Some(dir) = hang.pop() {
        da_consider += 1;
        if da_consider > 4096 {
            return Err("directory tree too deep (possible loop)".into());
        }
        let mut c = dir;
        loop {
            let b = read_clus(v, c)?;
            let mut i = 0usize;
            while i * 32 + 32 <= b.len() {
                let e = &b[i * 32..i * 32 + 32];
                if e[0] == 0x00 {
                    break;
                }
                if e[0] == 0xE5 || e[11] == 0x0F {
                    i += 1;
                    continue;
                }
                let nm = &e[..11];
                if e[11] & 0x10 != 0 && nm != b".          " && nm != b"..         " {
                    let con = (e[26] as u64)
                        | ((e[27] as u64) << 8)
                        | ((e[20] as u64) << 16)
                        | ((e[21] as u64) << 24);
                    if con >= 2 {
                        need_fix.push((con, dir));
                        hang.push(con);
                    }
                }
                i += 1;
            }
            let nx = fat_next(v, c)?;
            if nx >= 0x0FFF_FFF8 || nx < 2 {
                break;
            }
            c = nx;
        }
    }

    // --- Dựng lại cluster đầu của từng thư mục con ---
    for (minh, cha) in &need_fix {
        let b = read_clus(v, *minh)?;
        let mut keep: Vec<u8> = Vec::new();
        let mut lfn_eight: Vec<u8> = Vec::new();
        let mut i = 0usize;
        while i * 32 + 32 <= b.len() {
            let e = &b[i * 32..i * 32 + 32];
            if e[0] == 0x00 {
                break;
            }
            if e[0] == 0xE5 {
                i += 1;
                continue;
            }
            if e[11] == 0x0F {
                lfn_eight.extend_from_slice(e);
                i += 1;
                continue;
            }
            let nm = &e[..11];
            if nm == b".          " || nm == b"..         " {
                lfn_eight.clear(); // bo ca muc LFN di kem
                i += 1;
                continue;
            }
            keep.extend_from_slice(&lfn_eight);
            lfn_eight.clear();
            keep.extend_from_slice(e);
            i += 1;
        }

        let mut moi = vec![0u8; cs as usize];
        let mut dot = [0u8; 32];
        dot[..11].copy_from_slice(b".          ");
        dot[11] = 0x10;
        dot[26..28].copy_from_slice(&(*minh as u16).to_le_bytes());
        // Cha là gốc ⇒ `..` ghi **0** (đặc tả nói rõ).
        let cha_clus: u16 = if *cha == bp.root_clus { 0 } else { *cha as u16 };
        let mut dotdot = [0u8; 32];
        dotdot[..11].copy_from_slice(b"..         ");
        dotdot[11] = 0x10;
        dotdot[26..28].copy_from_slice(&cha_clus.to_le_bytes());

        moi[..32].copy_from_slice(&dot);
        moi[32..64].copy_from_slice(&dotdot);
        if 64 + keep.len() > moi.len() {
            return Err(format!(
                "cluster directory {minh} has {} bytes of entries — exceeds 1 cluster",
                keep.len()
            ));
        }
        moi[64..64 + keep.len()].copy_from_slice(&keep);
        write_clus(v, *minh, &moi)?;
    }
    Ok(need_fix.len())
}

/// Ghi **FSInfo sector** với số cluster trống **đếm thật từ bảng FAT**.
///
/// ## Vì sao phải tự ghi
///
/// Đặc tả FAT32 v1.03 §"FSInfo Sector Structure": `FSI_Free_Count` là *"the
/// last known free cluster count"*; `0xFFFFFFFF` = **chưa biết**. `fsck.fat 4.2`
/// chấp nhận giá trị đó nhưng **cảnh báo** `Free cluster summary
/// uninitialized`.
///
/// `fatfs` 0.3.6 **không bao giờ** ghi giá trị thật: `free_cluster_count` là
/// `None` sau `format_volume`, và `add_free_clusters` (`fs.rs:203`) chỉ cộng
/// dồn **khi đã có giá trị**.
///
/// Trả `Ok(())` và **không làm gì** nếu volume không phải FAT32.
pub fn write_fsinfo<D: Read + Write + Seek>(v: &mut D) -> Result<(), String> {
    let Some(bp) = read_bpb(v)? else {
        return Ok(());
    };
    if bp.fsinfo_sec == 0 || bp.fsinfo_sec >= bp.res {
        return Ok(()); // FSInfo phai nam trong vung reserved
    }

    let mut fat_buf = vec![0u8; (bp.fatsz * bp.bps) as usize];
    v.seek(SeekFrom::Start(bp.res * bp.bps))
        .map_err(|e| e.to_string())?;
    let read = ((bp.so_cluster + 2) as usize * 4).min(fat_buf.len());
    v.read_exact(&mut fat_buf[..read]).map_err(|e| e.to_string())?;

    let mut inside = 0u32;
    for c in 2..(bp.so_cluster + 2) {
        let o = c as usize * 4;
        if o + 4 > fat_buf.len() {
            break;
        }
        if fat_buf[o..o + 4] == [0, 0, 0, 0] {
            inside += 1;
        }
    }

    let mut fi = vec![0u8; bp.bps as usize];
    v.seek(SeekFrom::Start(bp.fsinfo_sec * bp.bps))
        .map_err(|e| e.to_string())?;
    v.read_exact(&mut fi).map_err(|e| e.to_string())?;
    fi[0x1E8..0x1EC].copy_from_slice(&inside.to_le_bytes());
    fi[0x1EC..0x1F0].copy_from_slice(&(bp.root_clus as u32).to_le_bytes());
    v.seek(SeekFrom::Start(bp.fsinfo_sec * bp.bps))
        .map_err(|e| e.to_string())?;
    v.write_all(&fi).map_err(|e| e.to_string())?;
    Ok(())
}
