//! Kho child token trên máy này (`CH-1245`, mở rộng `CH-1249`).
//!
//! Creator lưu secret của từng token vào một file mã hoá theo máy (cùng cơ
//! chế [`crate::session`] dùng cho phiên 30 ngày): copy sang máy khác thì
//! không giải mã được, đúng như phiên lưu. `CH-1249`: secret có hai nguồn —
//! token creator tự tạo (`job/start`) và secret khôi phục được SaaS trả kèm
//! lúc listing (bản lưu SecretVault phía server, chỉ token cấp từ `CH-1249`
//! trở đi) — cả hai đều nạp vào kho này để ghi đĩa dùng lại được.
//!
//! Format file `child-tokens.json` cạnh file phiên: envelope
//! `{v, machine, blob}` trong đó `blob` là base64 của JSON mảng
//! `[{id, label, token}]` đã mã hoá. Token chỉ nằm trong blob đã mã hoá.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::session::{duong_dan, KhoaMay, LoiPhien};

/// Một child token creator đã tự tạo và lưu secret trên máy này.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredChild {
    /// Định danh công khai (`<id>` trước dấu `.`).
    pub id: String,
    /// Nhãn lúc tạo (hiển thị trên trang duyệt/quản trị).
    pub label: String,
    /// Token đầy đủ `<id>.<secret>` — chỉ tồn tại trong bộ nhớ/blob mã hoá.
    pub token: String,
    /// Đĩa đích token được cấp cho (`Device.id` ổn định của job ghi đĩa) —
    /// `None` khi chưa gắn với đĩa nào (media portable/listing từ SaaS).
    /// Dùng để **dùng lại** token của đúng đĩa đó thay vì xin SaaS cấp mới
    /// mỗi lần ghi (U3/U4).
    pub target: Option<String>,
    /// Mốc bind phía SaaS (ISO-8601) nếu token đã được dùng trên một bo
    /// mạch nào đó; rỗng = chưa bind. Cập nhật từ listing SaaS.
    pub bound_at: String,
    /// Trạng thái phía SaaS (`active`/`revoked`/...) nếu đã biết; rỗng =
    /// chưa rõ. Cập nhật từ listing SaaS.
    pub status: String,
}

/// Giới hạn số token lưu — thừa thì bỏ token cũ nhất (tránh file phình vô hạn).
const MAX_TOKENS: usize = 50;

fn duong_dan_file() -> Option<PathBuf> {
    duong_dan().map(|d| d.join("child-tokens.json"))
}

fn b64_encode(b: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for chunk in b.chunks(3) {
        let n = chunk.len();
        let v = ((chunk[0] as u32) << 16)
            | ((*chunk.get(1).unwrap_or(&0) as u32) << 8)
            | (*chunk.get(2).unwrap_or(&0) as u32);
        out.push(ALPHABET[(v >> 18) as usize & 63] as char);
        out.push(ALPHABET[(v >> 12) as usize & 63] as char);
        out.push(if n > 1 { ALPHABET[(v >> 6) as usize & 63] as char } else { '=' });
        out.push(if n > 2 { ALPHABET[v as usize & 63] as char } else { '=' });
    }
    out
}

/// Đọc toàn bộ kho. Thiếu file ⇒ rỗng; sai máy/hỏng ⇒ `Err` (caller coi như
/// không có token nào trên máy này — fail-closed, không đoán).
pub fn doc_all(khoa: &dyn KhoaMay) -> Result<Vec<StoredChild>, LoiPhien> {
    match duong_dan_file() {
        Some(p) => doc_all_at(&p, khoa),
        None => Ok(Vec::new()),
    }
}

fn doc_all_at(path: &std::path::Path, khoa: &dyn KhoaMay) -> Result<Vec<StoredChild>, LoiPhien> {
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(LoiPhien::GiaiMa(format!("doc kho token: {e}"))),
    };
    let env: Value = serde_json::from_str(&raw)
        .map_err(|e| LoiPhien::GiaiMa(format!("token store is not JSON: {e}")))?;
    let machine = khoa.fingerprint()?;
    if env.get("machine").and_then(Value::as_str) != Some(machine.as_str()) {
        return Err(LoiPhien::GiaiMa("token store from a different machine".into()));
    }
    let blob = env
        .get("blob")
        .and_then(Value::as_str)
        .ok_or_else(|| LoiPhien::GiaiMa("token store is missing the blob".into()))?;
    let cipher = crate::logo::decode_base64(blob);
    let plain = khoa.giai_ma(&cipher, machine.as_bytes())?;
    let text = String::from_utf8(plain)
        .map_err(|e| LoiPhien::GiaiMa(format!("token store is not utf8: {e}")))?;
    let arr: Value = serde_json::from_str(&text)
        .map_err(|e| LoiPhien::GiaiMa(format!("token store is structurally broken: {e}")))?;
    let mut out = Vec::new();
    if let Some(items) = arr.as_array() {
        for it in items {
            let (Some(id), Some(token)) = (
                it.get("id").and_then(Value::as_str),
                it.get("token").and_then(Value::as_str),
            ) else {
                continue;
            };
            if id.trim().is_empty() || token.trim().is_empty() {
                continue;
            }
            out.push(StoredChild {
                id: id.to_string(),
                label: it
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                token: token.to_string(),
                target: it
                    .get("target")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|s| !s.trim().is_empty()),
                bound_at: it
                    .get("bound_at")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                status: it
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    Ok(out)
}

fn ghi_all(khoa: &dyn KhoaMay, items: &[StoredChild]) -> Result<(), LoiPhien> {
    let path = duong_dan_file().ok_or(LoiPhien::KhongCoThuMuc)?;
    ghi_all_at(&path, khoa, items)
}

fn ghi_all_at(path: &std::path::Path, khoa: &dyn KhoaMay, items: &[StoredChild]) -> Result<(), LoiPhien> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| LoiPhien::GiaiMa(format!("creating the token store directory: {e}")))?;
    }
    let machine = khoa.fingerprint()?;
    let plain = serde_json::to_vec(
        &items
            .iter()
            .map(|t| {
                let mut o = json!({"id": t.id, "label": t.label, "token": t.token});
                if let Some(target) = &t.target {
                    o["target"] = json!(target);
                }
                if !t.bound_at.is_empty() {
                    o["bound_at"] = json!(t.bound_at);
                }
                if !t.status.is_empty() {
                    o["status"] = json!(t.status);
                }
                o
            })
            .collect::<Vec<_>>(),
    )
    .map_err(|e| LoiPhien::GiaiMa(format!("writing the token store: {e}")))?;
    let cipher = khoa.ma_hoa(&plain, machine.as_bytes())?;
    let text = serde_json::to_string(&json!({
        "v": 1,
        "machine": machine,
        "blob": b64_encode(&cipher),
    }))
    .map_err(|e| LoiPhien::GiaiMa(format!("writing the token store: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &text)
        .map_err(|e| LoiPhien::GiaiMa(format!("writing the token store: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &path)
        .map_err(|e| LoiPhien::GiaiMa(format!("writing the token store: {e}")))?;
    Ok(())
}

/// Gộp entry mới vào entry cũ cùng `id` khi lưu: `target` chỉ được ghi đè
/// khi entry mới có gắn đĩa (listing từ SaaS không biết đĩa đích ⇒ giữ
/// mapping cũ); `bound_at`/`status` chỉ được ghi đè khi entry mới có giá
/// trị (giữ thông tin đã biết thay vì xoá bằng rỗng).
fn hop_nhat(old: &StoredChild, new: StoredChild) -> StoredChild {
    StoredChild {
        target: new.target.clone().or_else(|| old.target.clone()),
        bound_at: if new.bound_at.is_empty() {
            old.bound_at.clone()
        } else {
            new.bound_at.clone()
        },
        status: if new.status.is_empty() {
            old.status.clone()
        } else {
            new.status.clone()
        },
        ..new
    }
}

/// Lưu/cập nhật một token (theo `id`). Lỗi đọc kho cũ ⇒ ghi kho mới từ đầu
/// (token vừa tạo vẫn được giữ — mất kho cũ còn hơn mất token vừa cấp).
pub fn luu_token(khoa: &dyn KhoaMay, entry: StoredChild) -> Result<(), LoiPhien> {
    let mut items = doc_all(khoa).unwrap_or_default();
    if let Some(old) = items.iter_mut().find(|t| t.id == entry.id) {
        *old = hop_nhat(old, entry);
    } else {
        items.push(entry);
        if items.len() > MAX_TOKENS {
            let excess = items.len() - MAX_TOKENS;
            items.drain(..excess);
        }
    }
    ghi_all(khoa, &items)
}

/// Secret đầy đủ của token theo `id` nếu có trên máy này.
pub fn tim(khoa: &dyn KhoaMay, id: &str) -> Option<String> {
    tim_entry(khoa, id).map(|t| t.token)
}

/// Toàn bộ entry của token theo `id` nếu có trên máy này (kèm `target`/
/// `bound_at`/`status` đã biết).
pub fn tim_entry(khoa: &dyn KhoaMay, id: &str) -> Option<StoredChild> {
    doc_all(khoa)
        .ok()?
        .into_iter()
        .find(|t| t.id == id)
}

/// Entry token đã gắn với đĩa đích `target` (job ghi đĩa trước đây đã cấp
/// token đó cho đúng đĩa này) nếu có.
pub fn tim_theo_dich(khoa: &dyn KhoaMay, target: &str) -> Option<StoredChild> {
    doc_all(khoa)
        .ok()?
        .into_iter()
        .find(|t| t.target.as_deref() == Some(target))
}

/// Danh sách `id` có secret trên máy này (rỗng nếu kho hỏng/sai máy).
pub fn danh_sach_id(khoa: &dyn KhoaMay) -> Vec<String> {
    doc_all(khoa)
        .map(|v| v.into_iter().map(|t| t.id).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::LoiPhien;

    struct FakeKhoa {
        may: &'static str,
    }

    impl KhoaMay for FakeKhoa {
        fn ma_hoa(&self, plain: &[u8], _bind: &[u8]) -> Result<Vec<u8>, LoiPhien> {
            Ok(plain.iter().map(|b| b ^ 0xA5).collect())
        }
        fn giai_ma(&self, blob: &[u8], _bind: &[u8]) -> Result<Vec<u8>, LoiPhien> {
            Ok(blob.iter().map(|b| b ^ 0xA5).collect())
        }
        fn fingerprint(&self) -> Result<String, LoiPhien> {
            Ok(self.may.to_string())
        }
    }

    #[test]
    fn b64_roundtrip_matches_logo_decoder() {
        for s in ["", "a", "ab", "abc", "hello sezoy"] {
            let enc = b64_encode(s.as_bytes());
            assert_eq!(crate::logo::decode_base64(&enc), s.as_bytes());
        }
    }

    #[test]
    fn token_store_roundtrip_on_temp_file() {
        // Ghi/đọc thật trên file tạm qua *_at (không chạm thư mục cấu hình
        // thật của người dùng): secret chỉ nằm trong blob đã mã hoá, sai máy
        // thì đọc lỗi (fail-closed).
        let k = FakeKhoa { may: "may-test" };
        let path = std::env::temp_dir().join(format!(
            "sezoy-childtokens-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let items = vec![StoredChild {
            id: "cid1".into(),
            label: "USB khach A".into(),
            token: "cid1.csecret".into(),
            ..Default::default()
        }];
        ghi_all_at(&path, &k, &items).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("csecret"), "secret khong duoc lo ra file kho");
        assert_eq!(doc_all_at(&path, &k).unwrap(), items);
        let other = FakeKhoa { may: "may-khac" };
        assert!(doc_all_at(&path, &other).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn token_store_roundtrip_keeps_target_bound_status() {
        // U3/U4: mapping dia dich + thong tin bind/trang thai phai song
        // qua vong ghi/doc (blob ma hoa).
        let k = FakeKhoa { may: "may-test" };
        let path = std::env::temp_dir().join(format!(
            "sezoy-childtokens-target-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let items = vec![StoredChild {
            id: "cid1".into(),
            label: "USB khach A".into(),
            token: "cid1.csecret".into(),
            target: Some("USB-SERIAL-001".into()),
            bound_at: "2026-12-01T00:00:00Z".into(),
            status: "active".into(),
        }];
        ghi_all_at(&path, &k, &items).unwrap();
        assert_eq!(doc_all_at(&path, &k).unwrap(), items);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hop_nhat_giu_target_cu_khi_listing_khong_biet_dia() {
        // Listing SaaS khong gan dia dich: cap nhat tu listing khong duoc
        // xoa mapping dia da ghi tu job truoc.
        let old = StoredChild {
            id: "cid1".into(),
            token: "cid1.csecret".into(),
            target: Some("USB-SERIAL-001".into()),
            bound_at: "2026-12-01T00:00:00Z".into(),
            status: "active".into(),
            ..Default::default()
        };
        let listing = StoredChild {
            id: "cid1".into(),
            token: "cid1.csecret-moi".into(),
            bound_at: "2026-12-05T00:00:00Z".into(),
            ..Default::default()
        };
        let merged = hop_nhat(&old, listing);
        assert_eq!(merged.target.as_deref(), Some("USB-SERIAL-001"));
        assert_eq!(merged.bound_at, "2026-12-05T00:00:00Z");
        assert_eq!(merged.status, "active");
        assert_eq!(merged.token, "cid1.csecret-moi");
    }
}
