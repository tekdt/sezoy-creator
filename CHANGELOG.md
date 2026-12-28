# Changelog

## v0.1.1 — 2026-12-28

### Sửa lỗi

- USB tạo bằng Creator giờ ghi được vào phân vùng `SEZOY_DATA` trong Windows.
  Trước đây Windows mở phân vùng này ở chế độ chỉ đọc, nên không chép thêm dữ liệu vào được.
- Sửa trường `PartitionOffset` trong phân vùng dữ liệu. Trường này trước đây ghi 0 thay vì vị trí thật của phân vùng trên đĩa.

### Remote

- Thêm thẻ Remote: liệt kê các máy đã triển khai, bấm Connect để mở màn hình máy đó. Creator hỏi SEZOY binary mở phiên, người dùng không phải tự xin ticket.
- Danh sách máy tự cập nhật trạng thái online mỗi 30–45 giây.
- Khi `parent_token` bị đổi ở phía server, Creator tự đăng xuất phiên cũ thay vì treo ở trạng thái đã đăng nhập.

## v0.1.0

Phát hành đầu tiên.

- Windows `.exe` cho amd64, i386, arm64. Chạy được cả trong WinPE.
- Linux binary musl cho amd64, i386, arm64.
- Gói `.deb` cho amd64, i386, arm64, không khai báo thư viện phụ thuộc.
