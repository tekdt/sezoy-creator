//! `devicesrc.rs` — **nguồn liệt kê thiết bị** cho hai view (`OD-014`/`OD-133`).
//!
//! `assess.rs` chỉ *quyết định* trên một [`DeviceSnapshot`] đã có; nó **không**
//! đọc hệ điều hành. Module này là chỗ cắm **nguồn dữ liệu** để GUI/CLI lấy
//! danh sách thiết bị, tách hẳn khỏi logic đánh giá:
//!
//! * [`DeviceSource`] — hợp đồng: trả danh sách snapshot hoặc lỗi đọc.
//! * [`EmptySource`] — nguồn rỗng (mặc định khi chưa có enumerator HĐH). GUI vẫn
//!   chạy, chỉ báo "chưa phát hiện thiết bị".
//! * [`JsonFileSource`] — đọc `Vec<DeviceSnapshot>` từ một file JSON. Dùng cho
//!   lab/CI và để chạy thử GUI **không cần chạm đĩa thật**.
//! * [`StaticSource`] — danh sách dựng sẵn trong bộ nhớ (test).
//!
//! ## Nguồn HĐH thật ở đâu
//!
//! `EmptySource` chỉ là **mặc định rỗng** của [`crate::httpview::HttpView`] (để
//! test/khởi tạo thư viện không chạm đĩa). Enumerator HĐH thật nằm ở
//! [`crate::diskprobe::OsSource`] — `serve` cắm nó khi **không** có
//! `--devices-json` (`CH-1085`). Trait tách nguồn dữ liệu ra khỏi logic đánh giá
//! nghĩa là view HTTP/CLI **không phải** sửa khi thêm enumerator.

use crate::assess::DeviceSnapshot;
use std::path::PathBuf;

/// Hợp đồng nguồn thiết bị. Trả `Err` (chuỗi) khi **không đọc được** nguồn, để
/// view trả `500` kèm lý do thật thay vì lặng lẽ hiện danh sách rỗng.
pub trait DeviceSource {
    fn list(&self) -> Result<Vec<DeviceSnapshot>, String>;
}

/// Nguồn rỗng — mặc định. Không lỗi, chỉ không có thiết bị nào.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmptySource;

impl DeviceSource for EmptySource {
    fn list(&self) -> Result<Vec<DeviceSnapshot>, String> {
        Ok(Vec::new())
    }
}

/// Nguồn đọc từ file JSON (`Vec<DeviceSnapshot>`).
///
/// Đây là đường **chạy thử / lab**: tạo file snapshot bằng tay hoặc từ công cụ
/// đo, rồi cho GUI đọc — không cần quyền Admin, không đụng đĩa thật.
#[derive(Debug, Clone)]
pub struct JsonFileSource {
    pub path: PathBuf,
}

impl DeviceSource for JsonFileSource {
    fn list(&self) -> Result<Vec<DeviceSnapshot>, String> {
        let raw = std::fs::read(&self.path)
            .map_err(|e| format!("reading {} failed: {e}", self.path.display()))?;
        serde_json::from_slice::<Vec<DeviceSnapshot>>(&raw)
            .map_err(|e| format!("JSON snapshot failed ({}): {e}", self.path.display()))
    }
}

/// Danh sách dựng sẵn trong bộ nhớ (test).
#[derive(Debug, Clone)]
pub struct StaticSource(pub Vec<DeviceSnapshot>);

impl DeviceSource for StaticSource {
    fn list(&self) -> Result<Vec<DeviceSnapshot>, String> {
        Ok(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assess::TableKind;
    use std::io::Write;

    fn snap(id: &str) -> DeviceSnapshot {
        DeviceSnapshot { sector_size: 0, 
            id: id.into(),
            path: format!("\\\\.\\PhysicalDrive{id}"),
            size: 32 * 1024 * 1024 * 1024,
            vendor: String::new(),
            model: String::new(),
            serial: String::new(),
            removable: true,
            system_disk: false,
            table: TableKind::Gpt { entries: 128 },
            partitions: Vec::new(),
            shrink_blocked: false,
            free_in_largest: 0,
            mounted: Vec::new(),
        }
    }

    #[test]
    fn empty_source_returns_no_devices() {
        assert_eq!(EmptySource.list().unwrap(), Vec::new());
    }

    #[test]
    fn static_source_returns_its_list() {
        let s = StaticSource(vec![snap("2"), snap("3")]);
        let got = s.list().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].id, "3");
    }

    #[test]
    fn json_source_round_trips_a_snapshot() {
        let tmp = std::env::temp_dir().join(format!(
            "sezoy-devs-{}-{:?}.json",
            std::process::id(),
            std::thread::current().id()
        ));
        let v = vec![snap("5")];
        let mut f = std::fs::File::create(&tmp).unwrap();
        f.write_all(&serde_json::to_vec(&v).unwrap()).unwrap();
        drop(f);
        let got = JsonFileSource { path: tmp.clone() }.list().unwrap();
        assert_eq!(got, v);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn json_source_reports_missing_file() {
        let p = std::env::temp_dir().join("sezoy-devs-does-not-exist-xyz.json");
        let _ = std::fs::remove_file(&p);
        let err = JsonFileSource { path: p }.list().unwrap_err();
        assert!(err.contains("reading "), "{err}");
    }

    #[test]
    fn json_source_reports_bad_json() {
        let tmp = std::env::temp_dir().join(format!(
            "sezoy-devs-bad-{}-{:?}.json",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&tmp, b"not json").unwrap();
        let err = JsonFileSource { path: tmp.clone() }.list().unwrap_err();
        assert!(err.contains("JSON snapshot failed"), "{err}");
        let _ = std::fs::remove_file(&tmp);
    }
}
