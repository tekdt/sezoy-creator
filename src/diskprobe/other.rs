//! Nền **chưa có** enumerator đĩa — trả lỗi rõ ràng thay vì danh sách rỗng.
//!
//! Creator hiện chỉ hỗ trợ Windows + Linux (hai nền đích của `OD-014`). Trên
//! nền khác, `GET /api/devices` trả `500` kèm lý do thật, không lặng lẽ hiện
//! "chưa phát hiện thiết bị" (dễ bị hiểu nhầm là máy không có đĩa).

use super::RawDisk;

/// Luôn lỗi: chưa có đường đã đo cho nền này.
pub fn enumerate() -> Result<Vec<RawDisk>, String> {
    Err("disk enumerator is not available on this platform (Windows/Linux only)".to_string())
}

/// Nền khác: chưa có đường đo vị trí volume.
pub fn volume_location(_mount: &str) -> Option<(u32, u64)> {
    None
}

/// Nền khác: chưa có đường đo cluster của file.
pub fn file_clusters(_path: &std::path::Path) -> Option<Vec<u64>> {
    None
}

/// Bytes mỗi cluster của volume — Linux chưa nối (`FIEMAP`), trả `None`.
pub fn cluster_bytes_of(_mount: &str) -> Option<u64> {
    None
}
