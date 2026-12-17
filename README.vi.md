# SEZOY Bootstrap Creator

[English](README.md) · **Tiếng Việt**

SEZOY Bootstrap Creator tạo USB hoặc ổ cứng có khả năng khởi động vào môi trường cài đặt SEZOY qua mạng. Chương trình đăng nhập SaaS bằng parent token hoặc tài khoản/mật khẩu, xin một child token cho thiết bị sắp tạo, rồi ghi cây file khởi động (iPXE + GRUB2, UEFI/Secure Boot và BIOS) lên đĩa đã chọn. File `sezoy-client.json` chứa bootstrap token được ghi ở thư mục đầu ra của mỗi lần tạo.

Công cụ có hai cách dùng: giao diện web chạy trên loopback (mặc định `http://127.0.0.1:8765`) và CLI với các lệnh `serve`, `auth-device`, `auth-login`, `build-media`, `fetch-assets`, `mok-gen`, `mok-check`.

## Yêu cầu trước khi chạy

- Rust qua `rustup` để chạy từ mã nguồn. Lệnh `cargo` phải có trong `PATH`.
- `curl` trong `PATH`. Creator dùng curl để gọi API SaaS và tải asset. Windows 10 trở lên đã có sẵn `curl.exe`.
- Quyền Administrator (Windows) hoặc `sudo` (Linux) khi ghi đĩa thật. Quyền này chỉ cần cho tiến trình mở thiết bị để ghi.
- Kết nối tới máy chủ SaaS (`https://tekdt.org`) khi đăng nhập và khi tạo child token.
- Thư mục asset chứa các file khởi động đã ghim hash: GRUB2 shim/core, module GRUB2 và iPXE. Chạy `fetch-assets` để tải những file có nguồn chính thức. Hai file `ipxe-shim.efi` và `ipxe.efi` của bản Secure Boot không có nguồn tải, phải có sẵn trong thư mục asset.

## Chạy từ mã nguồn

Windows:

```bat
run.bat                  REM mở giao diện web ở http://127.0.0.1:8765
run.bat help             REM danh sách lệnh CLI
run.bat test             REM cargo test toàn bộ
run.bat check            REM fmt --check + clippy -D warnings + test
run.bat examples         REM liệt kê example test
run.bat ex <ten> [...]   REM chạy một example
```

Linux hoặc WSL thay `run.bat` bằng `run.sh`, ví dụ `bash run.sh gui`.

`run.bat` lấy các giá trị mặc định từ biến môi trường, ghi đè được khi cần:

| Biến | Mặc định |
|---|---|
| `SEZOY_BASE_URL` | `https://tekdt.org` |
| `SEZOY_LABEL` | `local` |
| `SEZOY_OUT` | `<repo>\.run-out` |
| `SEZOY_RES` | `local-resource` |
| `SEZOY_BIND` | `127.0.0.1:8765` |
| `SEZOY_ASSETS` | `<repo>\assets` |

Nếu máy có repo SEZOY đặt cạnh (`..\SEZOY`), `run.bat` tự chép `ipxe-shim.efi`/`ipxe.efi` vào thư mục asset khi còn thiếu. Mã hash ghim vẫn được kiểm trước khi dùng.

## Dùng giao diện web

Mở địa chỉ loopback mà `serve` in ra, ví dụ `http://127.0.0.1:8765`.

1. **Đăng nhập.** Chưa đăng nhập thì trang chỉ hiện màn hình đăng nhập, không hiện wizard. Chọn một trong hai tab:
   - Tab **Parent token**: dán parent token đầy đủ dạng `<id>.<secret>`. Chỉ dán phần `<id>` sẽ báo lỗi sai định dạng.
   - Tab **Account**: nhập tài khoản và mật khẩu. Ô mã tenant chỉ cần khi tên tài khoản tồn tại ở nhiều tenant.
   
   Ô **Remember sign-in for 30 days** tick được trước khi đăng nhập. Sau khi xác thực thành công, creator mới ghi phiên đã mã hoá xuống đĩa máy này. Chỉ bật trên máy của kỹ thuật viên, không bật trên máy khách.

2. **Bước 1, chọn đĩa.** Danh sách đĩa kèm kết luận đánh giá của từng đĩa. Đĩa hệ thống có volume còn trống chọn được ở chế độ ghi ké (sidecar, chỉ chép file và thêm boot entry, không format). Đĩa không ghi được bị chặn ngay.

3. **Bước 2, cấu hình media.** Chọn bảng phân vùng (MBR hoặc GPT), filesystem cho phân vùng dữ liệu (exFAT, FAT32, NTFS, ext4), kiến trúc (x86_64 hoặc aarch64) và nhãn đĩa. Creator tự kiểm asset ngay khi vào bước này và tự tải asset còn thiếu có nguồn chính thức. Nút **Next** chỉ sáng khi mọi asset bắt buộc đã sẵn sàng.

4. **Bước 3, xác nhận.** Phải tick đủ hai ô xác nhận thì **Next** mới sáng. Chọn lại đĩa khác hoặc đổi bất kỳ tùy chọn nào ở bước 2 sẽ bỏ tick cả hai ô. Trường thời gian chờ menu boot chỉ hiện khi đĩa đích là ổ cứng; USB tự khởi động nên không có trường này.

5. **Bước 4, tạo đĩa.** Dropdown child token nằm ngay trên nút tạo. Mặc định là **Create a new child token**. Chọn một token cũ trong danh sách sẽ dùng lại token đó; token đã bind với máy khác hiện thêm chữ `(bound)`. Bấm **Create boot media** để bắt đầu. Job tự tạo child token (hoặc dùng token đã chọn), tự ghi `sezoy-client.json` vào thư mục đầu ra, rồi mới ghi đĩa. Nút **Cancel** chỉ sáng trong lúc job đang chạy.

Menu **Account** (nút hamburger trên topbar) hiện số thiết bị còn tạo được theo quota tenant đã cấp và nút **Sign out**. Khi đăng xuất, nếu máy đang lưu phiên 30 ngày còn hạn, creator hỏi kỹ thuật viên có xoá luôn phiên đã lưu không. Đồng ý thì lần mở creator sau phải đăng nhập lại từ đầu. Không đồng ý thì chỉ thoát phiên hiện tại, phiên đã lưu giữ nguyên. Không có phiên đã lưu thì đăng xuất thẳng ra màn hình đăng nhập.

Mọi child token của parent token đều hiện trong danh sách và chọn được. Khi SaaS trả bản khôi phục được của token (đã niêm trong SecretVault lúc cấp, với token cấp từ CH-1249 trở đi), creator lưu secret vào kho mã hoá cục bộ của máy này nên token tạo ở máy khác vẫn dùng lại được ở đây. Token cấp trước CH-1249 chỉ còn hash phía SaaS và không khôi phục lại được; chọn token như vậy sẽ dừng job ngay lúc bắt đầu với lỗi rõ ràng, hãy chọn **Tạo child token mới** cho các token đó.

## Dùng CLI

Đăng nhập bằng tài khoản để lấy parent token rồi đổi sang child token, ghi `sezoy-client.json` vào `--out-dir`:

```bat
auth-login --base-url https://tekdt.org --account <acc> --label <ten-may> ^
           --out-dir <thu-muc-ra> --resource-id <id> --password-stdin
```

Luồng duyệt thiết bị (RFC 8628) thay đăng nhập mật khẩu bằng lệnh `auth-device` cùng bộ tham số trừ `--account`/`--password-*`. Lệnh này xin mã thiết bị, chờ người dùng duyệt trên trình duyệt, rồi ghi cùng một file cấu hình.

Chạy giao diện web trực tiếp, không qua `run.bat`:

```bat
serve --base-url https://tekdt.org --label <ten-may> --out-dir <thu-muc-ra> ^
      --resource-id <id> --assets-dir <thu-muc-asset> [--bind 127.0.0.1:8765]
```

`serve` tự nạp lại `sezoy-client.json` đã có trong `--out-dir` nếu file thuộc đúng SaaS. Giao diện chỉ bind loopback. Tuỳ chọn `--devices-json <snapshots.json>` thay enumerator đĩa thật bằng file JSON, dùng cho lab.

Dựng cây file khởi động vào thư mục đầu ra, không ghi đĩa:

```bat
build-media --target x86_64-uefi-sb --assets-dir <thu-muc-asset> ^
            --iso <file-ipxe.iso> --out-dir <thu-muc-ra> ^
            --base-url https://tekdt.org --client-config <sezoy-client.json>
```

Target nhận dạng `<arch>-<bios|uefi[-sb|-nosb]>`: `x86_64-bios`, `x86_64-uefi-sb`, `x86_64-uefi-nosb`, `i386-bios`, `i386-uefi-nosb`, `aarch64-uefi-sb`, `aarch64-uefi-nosb`. Giao diện web luôn dựng media đa năng theo kiến trúc đã chọn (UEFI kèm Secure Boot, GRUB tự rẽ nhánh BIOS/UEFI lúc chạy); target tường minh ở CLI dành cho trường hợp cần một firmware cố định. `--auth-base-url` đặt base nhúng vào `autoexec.ipxe`, mặc định `http://child.tekdt.org`. `--allow-unpinned` cho dùng các file GRUB2 do distro ký mà bảng ghim chưa có hash. `--fetch` tải asset thiếu từ nguồn chính thức trước khi dựng.

Tải asset đã ghim vào thư mục asset:

```bat
fetch-assets --assets-dir <thu-muc-asset> [--target x86_64-uefi-sb]
```

Không truyền `--target` thì tải mọi asset đã ghim. Chỉ host trong allowlist cứng mới được tải, file tải về được kiểm sha256, file đã có sẵn được bỏ qua.

Sinh khoá MOK để ký ISO không hỗ trợ Secure Boot:

```bat
mok-gen --out-dir <thu-muc-ra>    REM tạo private.pem, mok.cer, mok.esl
mok-check <file.cer>              REM in fingerprint của một chứng chỉ .cer
```

Chạy `sezoy-creator help` để xem toàn bộ tham số của từng lệnh.

## Build bản phát hành

Build 9 sản phẩm (Windows `.exe` CRT tĩnh và Linux musl tĩnh cho amd64/i386/arm64, kèm gói `.deb`) nằm trong `dist/`:

```bat
build.bat
```

```sh
bash build.sh
```

Script tự kiểm và tự cài toolchain còn thiếu. Binary Linux là bản musl tĩnh hoàn toàn (không interpreter, không thư viện động) nên gói `.deb` không khai báo `Depends` và chạy trên mọi bản phát hành họ Debian bất kể phiên bản glibc. Chi tiết các tuỳ chọn, lý do chọn zig và musl, cách đóng gói `.deb` nằm ở [BUILD.md](BUILD.md).

Muốn build ngay trên repo, dùng worker **Build worker** của GitHub Actions (`.github/workflows/build-worker.yml`): mở tab **Actions**, chọn **Build worker**, bấm **Run workflow**. Để trống ô `release_tag` thì worker build đủ 9 sản phẩm và giữ thành artifact để tải về, không phát hành release. Đẩy tag `vX.Y.Z`, hoặc bấm **Run workflow** và điền `release_tag` đúng bằng `vX.Y.Z`, thì worker phát hành thêm GitHub Release gồm 9 file và `SHA256SUMS.txt`, tên release trùng khít tag.

## Giới hạn cần biết

- Giao diện web chỉ nghe trên loopback. Muốn người khác truy cập phải đặt sau cơ chế khác, creator không tự mở ra mạng.
- Ghi toàn bộ đĩa đích xoá mọi dữ liệu trên đĩa đó. Đĩa hệ thống chỉ ghi ké, không format trong bất kỳ trường hợp nào.
- Phiên lưu 30 ngày mã hoá theo máy (DPAPI trên Windows). Copy thư mục cấu hình sang máy khác không giải mã được.
- Đăng nhập là điều kiện của mọi lần tạo đĩa: media mang child token của tenant đã đăng nhập, thiếu token thì job dừng với lỗi thay vì ghi media không dùng được.
- Một số asset, gồm `ipxe-shim.efi` và `ipxe.efi` bản Secure Boot, phải đóng gói sẵn trong thư mục asset. Creator báo rõ khi thiếu thay vì âm thầm bỏ qua.

## Giấy phép

MIT, xem [LICENSE](LICENSE).
