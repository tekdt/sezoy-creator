# SEZOY Bootstrap Creator

[English](README.md) · **Tiếng Việt**

SEZOY Bootstrap Creator ghi một USB hoặc một ổ đĩa khởi động được vào môi trường cài đặt SEZOY qua mạng (iPXE + GRUB2, cho UEFI và BIOS). Chương trình đăng nhập SaaS tại `https://tekdt.org`, xin một child token cho máy sắp tạo, ghi `sezoy-client.json` chứa token đó vào thư mục đầu ra, rồi mới ghi file khởi động lên đĩa đã chọn.

Có hai cách dùng: giao diện web chỉ nghe trên loopback (mặc định `http://127.0.0.1:8765`), và CLI (`serve`, `auth-device`, `auth-login`, `build-media`, `fetch-assets`, `mok-gen`, `mok-check`). Đĩa hệ thống không bao giờ bị format. Creator chỉ chép file vào đĩa đó (chế độ ghi ké, sidecar) và thêm một boot entry.

## Lấy parent token trước

Bạn đăng nhập Creator bằng parent token, hoặc bằng tài khoản và mật khẩu. Parent token đến từ tài khoản kỹ thuật viên của bạn tại TekDT.

1. Mở [https://tekdt.org](https://tekdt.org) rồi vào cổng SaaS tại `https://tekdt.org/saas`.
2. Trong khu **Kỹ thuật viên**, mở tab **Đăng ký**. Bạn cần mã của nhà cung cấp (công ty hoặc đội ngũ bán dịch vụ cho bạn). Mã là phần cuối của đường dẫn nhà cung cấp gửi cho bạn, ví dụ `https://tekdt.org/saas/<mã-nhà-cung-cấp>` sẽ điền sẵn mã này cho bạn.
3. Điền mã nhà cung cấp, tên tài khoản (3 đến 64 ký tự: chữ, số, `.`, `_`, `-`), họ tên và email (không bắt buộc), và mật khẩu dài ít nhất 10 ký tự, nhập hai lần. Giải CAPTCHA rồi gửi. Nếu cổng hiện nút Google hoặc GitHub, bạn có thể đăng ký bằng một trong hai cách đó.
4. Tài khoản dùng được ngay. Cổng chỉ hiện parent token một lần, dạng `<id>.<secret>`. Hãy chép token vào trình quản lý mật khẩu ngay lúc đó. Dán toàn bộ token vào Creator, đủ cả hai phần. Chỉ dán phần `<id>` sẽ báo lỗi sai định dạng.
5. Nếu sau này làm mất token, hãy đăng nhập Creator bằng tab tài khoản: tài khoản, mật khẩu, và mã nhà cung cấp khi tên tài khoản tồn tại ở nhiều nhà cung cấp.

Menu tài khoản trong Creator hiện số thiết bị còn tạo được theo quota nhà cung cấp đã cấp.

## Tự vận hành một điểm boot

Nếu bạn muốn bán dịch vụ khởi động thay vì mua dịch vụ, hãy chuẩn bị một VPS riêng rồi đăng ký làm nhà cung cấp (tenant) với TekDT:

1. Thuê một VPS bạn tự quản lý. VPS đó sẽ phục vụ khách hàng của bạn như một điểm boot trong hệ thống SEZOY.
2. Tại `https://tekdt.org/saas`, dùng khu **Nhà cung cấp** và tab **Đăng ký** của khu này. Nhập tên nhà cung cấp, chọn một mã (6 đến 64 ký tự thường, chữ số, hoặc dấu gạch ngang), email, số điện thoại (không bắt buộc), tên tài khoản quản trị, và mật khẩu dài ít nhất 10 ký tự.
3. Mã của bạn thành địa chỉ của bạn: kỹ thuật viên đăng ký qua `https://tekdt.org/saas/<mã-của-bạn>`, và tài khoản, token, media của họ tính vào nhà cung cấp của bạn.
4. TekDT duyệt từng yêu cầu nhà cung cấp bằng tay. Bạn nhận email khi yêu cầu được duyệt, và chỉ khi đó tài khoản quản trị mới đăng nhập được. Hãy liên hệ TekDT về VPS của bạn ngay lúc đăng ký, để việc duyệt và việc dựng điểm boot diễn ra cùng nhau.

## Yêu cầu trước khi chạy

- Rust qua `rustup` để chạy từ mã nguồn. Lệnh `cargo` phải có trong `PATH`.
- `curl` trong `PATH`. Creator dùng curl để gọi API SaaS và tải asset. Windows 10 trở lên đã có sẵn `curl.exe`.
- Quyền Administrator trên Windows, hoặc `sudo` trên Linux, cho tiến trình ghi đĩa thật.
- Kết nối tới `https://tekdt.org` khi đăng nhập và khi xin child token.
- Thư mục asset chứa các file khởi động đã ghim hash (GRUB2 shim/core và module, iPXE). `fetch-assets` tải những file có nguồn chính thức. Hai file `ipxe-shim.efi` và `ipxe.efi` của bản Secure Boot không có nguồn tải, phải có sẵn trong thư mục asset.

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

Trên Windows, `run.bat` chạy server ngay trong terminal đang mở (không mở cửa sổ mới); log của server hiện tại đó và nhấn `Ctrl+C` trong cùng terminal để dừng.

`run.bat` lấy giá trị mặc định từ biến môi trường, ghi đè được khi cần:

| Biến | Mặc định |
|---|---|
| `SEZOY_BASE_URL` | `https://tekdt.org` |
| `SEZOY_LABEL` | `local` |
| `SEZOY_OUT` | `<repo>\.run-out` |
| `SEZOY_RES` | `local-resource` |
| `SEZOY_BIND` | `127.0.0.1:8765` |
| `SEZOY_ASSETS` | `<repo>\assets` |

Nếu máy có repo SEZOY đặt cạnh (`..\SEZOY`), `run.bat` tự chép `ipxe-shim.efi` và `ipxe.efi` vào thư mục asset khi còn thiếu. Creator vẫn kiểm tra hash đã ghim trước khi dùng.

## Dùng giao diện web

Mở địa chỉ loopback mà `serve` in ra, ví dụ `http://127.0.0.1:8765`.

1. **Đăng nhập.** Chưa đăng nhập thì trang chỉ hiện màn hình đăng nhập. Hai tab:
   - **Parent token**: dán toàn bộ token, `<id>.<secret>`.
   - **Account**: tài khoản và mật khẩu. Ô mã nhà cung cấp chỉ cần khi tên tài khoản tồn tại ở nhiều nhà cung cấp.

   Tick **Remember sign-in for 30 days** trước khi đăng nhập để lưu một phiên đã mã hoá trên máy này. Chỉ dùng trên máy kỹ thuật viên, không dùng trên máy khách. Khi đăng xuất, Creator hỏi có xoá luôn phiên đã lưu không.

2. **Bước 1, chọn đĩa.** Mỗi đĩa kèm kết luận đánh giá của creator. Đĩa hệ thống còn volume trống chọn được ở chế độ ghi ké: creator chép file và thêm boot entry, không format. Đĩa không ghi được bị chặn ngay.

3. **Bước 2, cấu hình media.** Chọn filesystem cho phân vùng dữ liệu (exFAT, FAT32, NTFS, ext4), kiến trúc (x86_64 hoặc aarch64) và nhãn đĩa. Bảng phân vùng tuỳ thuộc vào đĩa: với đĩa hệ thống ghi ké, creator tự nhận diện MBR hoặc GPT từ chính đĩa và khoá lựa chọn ở đúng giá trị đó; với USB hoặc ổ gắn ngoài bị format toàn bộ, bạn tự chọn MBR hoặc GPT. Creator kiểm tra asset ngay khi vào bước này và tự tải asset còn thiếu có nguồn chính thức. Nút **Next** chỉ sáng khi mọi asset bắt buộc đã sẵn sàng.

4. **Bước 3, xác nhận.** Tick đủ hai ô xác nhận thì **Next** mới sáng. Chọn lại đĩa khác hoặc đổi bất kỳ tuỳ chọn nào ở bước 2 sẽ bỏ tick cả hai ô. Trường thời gian chờ menu boot chỉ hiện với ổ cứng gắn trong. USB tự khởi động nên không có trường này.

5. **Bước 4, tạo đĩa.** Dropdown child token nằm ngay trên nút tạo. Mặc định là **Create a new child token**. Chọn một token cũ trong danh sách sẽ dùng lại token đó; token đã bind với máy khác hiện thêm chữ `(bound)`. Bấm **Create boot media** để bắt đầu. Job tự tạo child token (hoặc dùng token đã chọn), tự ghi `sezoy-client.json` vào thư mục đầu ra, rồi mới ghi đĩa. Nút **Cancel** chỉ sáng trong lúc job đang chạy.

Mọi child token của parent token đều hiện trong danh sách và chọn được. Khi SaaS trả bản khôi phục được của token (đã niêm trong SecretVault lúc cấp, với token cấp từ CH-1249 trở đi), creator lưu secret vào kho mã hoá cục bộ của máy này nên token tạo ở máy khác vẫn dùng lại được ở đây. Token cấp trước CH-1249 chỉ còn hash phía SaaS và không khôi phục lại được; chọn token như vậy sẽ dừng job ngay lúc bắt đầu với lỗi rõ ràng, hãy chọn **Create a new child token** cho các token đó.

## Dùng CLI

Đăng nhập bằng tài khoản để lấy parent token rồi đổi sang child token, ghi `sezoy-client.json` vào `--out-dir`:

```bat
auth-login --base-url https://tekdt.org --account <acc> --label <ten-may> ^
           --out-dir <thu-muc-ra> --resource-id <id> --password-stdin
```

Luồng duyệt thiết bị (RFC 8628) thay đăng nhập mật khẩu bằng lệnh `auth-device` cùng bộ tham số trừ `--account` và `--password-*`. Lệnh này xin mã thiết bị, chờ người dùng duyệt trên trình duyệt, rồi ghi cùng một file cấu hình.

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

Ghi ké lên đĩa hệ thống không nhận tham số bảng phân vùng, cả ở CLI: `--table` bị từ chối ở nhánh này, vì creator tự nhận diện bảng phân vùng từ đĩa. `--table` chỉ áp dụng khi format toàn bộ USB hoặc ổ gắn ngoài.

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

Có chín sản phẩm: Windows `.exe` cho amd64, i386, arm64 (CRT tĩnh, chạy được trong WinPE khi không có VC++ redistributable), binary Linux musl cho ba kiến trúc trên (tĩnh hoàn toàn, không glibc), và gói `.deb` cho amd64, i386, arm64. Cả chín nằm trong `dist/`. Bạn thường chỉ cần một sản phẩm. Script build và worker GitHub Actions đều cho phép chọn.

Trên máy của bạn, một lệnh build đủ chín sản phẩm:

```bat
build.bat
```

```sh
bash build.sh
```

Build một sản phẩm trên máy của bạn:

```bat
build.bat --windows-only --win-arch amd64
```

```sh
bash build.sh --targets "x86_64"            REM binary Linux + .deb của nó
bash build.sh --no-deb --targets "x86_64"   REM chỉ binary Linux
```

Trên repo, dùng workflow **Build worker** (`.github/workflows/build-worker.yml`). Mở tab **Actions**, chọn **Build worker**, bấm **Run workflow**, rồi chọn sản phẩm trong dropdown **product**:

| Lựa chọn | Sản phẩm được build |
|---|---|
| `all` (mặc định) | Đủ 9 sản phẩm |
| `windows-amd64` / `windows-i386` / `windows-arm64` | Đúng một file `.exe` |
| `linux-amd64` / `linux-i386` / `linux-arm64` | Đúng một binary Linux |
| `deb-amd64` / `deb-i386` / `deb-arm64` | Đúng một gói `.deb` |

Một sản phẩm lẻ nằm trong artifact để tải về (giữ 30 ngày), và không build gì thêm: chọn một sản phẩm Windows thì job Linux bị bỏ qua, chỉ khi chọn bản `.exe` arm64 mới cài LLVM và toolset MSVC ARM64. Script tự cài toolchain còn thiếu. Gói `.deb` không khai báo `Depends`, nên cài được trên mọi bản phát hành họ Debian. [BUILD.md](BUILD.md) gồm các tuỳ chọn, lý do chọn zig và musl, và cách đóng gói `.deb`.

Workflow này chỉ build file để bạn tải về. Nó không bao giờ tạo tag và không phát hành GitHub Release. Bản phát hành chính thức do owner của repo thực hiện: owner tự build đủ chín sản phẩm trên máy của mình bằng `build.bat` hoặc `build.sh`, kiểm tra file, rồi đăng release bằng tay trên trang Releases của repo. Nếu bạn cần một file trước bản phát hành chính thức kế tiếp, hãy tự build bằng workflow ở trên.

## Giới hạn cần biết

- Giao diện web chỉ nghe trên loopback. Muốn người khác truy cập phải đặt sau cơ chế khác, creator không tự mở ra mạng.
- Ghi toàn bộ đĩa đích xoá mọi dữ liệu trên đĩa đó. Đĩa hệ thống chỉ ghi ké, không format trong bất kỳ trường hợp nào.
- Phiên lưu 30 ngày mã hoá theo máy (DPAPI trên Windows). Copy thư mục cấu hình sang máy khác không giải mã được.
- Đăng nhập là điều kiện của mọi lần tạo đĩa: media mang child token của nhà cung cấp đã đăng nhập, thiếu token thì job dừng với lỗi thay vì ghi media không dùng được.
- Một số asset, gồm `ipxe-shim.efi` và `ipxe.efi` bản Secure Boot, phải đóng gói sẵn trong thư mục asset. Creator báo rõ khi thiếu thay vì âm thầm bỏ qua.

## Giấy phép

MIT, xem [LICENSE](LICENSE).
