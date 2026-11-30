//! Nền **chưa có** enumerator đĩa — trả lỗi rõ ràng thay vì danh sách rỗng.
//!
//! Creator hiện chỉ hỗ trợ Windows + Linux (hai nền đích của `OD-014`). Trên
//! nền khác, `GET /api/devices` trả `500` kèm lý do thật, không lặng lẽ hiện
//! "chưa phát hiện thiết bị" (dễ bị hiểu nhầm là máy không có đĩa).

use super::RawDisk;

/// Luôn lỗi: chưa có đường đã đo cho nền này.
pub fn enumerate() -> Result<Vec<RawDisk>, String> {
    Err("enumerator dia chua co cho nen nay (chi Windows/Linux)".to_string())
}
