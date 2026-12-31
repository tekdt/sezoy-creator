# Build — SEZOY Bootstrap Creator

Repo công khai, **không** cần bảo vệ mã nguồn. Mục tiêu của build: một lệnh tạo
ra đủ 9 sản phẩm cho **3 kiến trúc** (`amd64`, `i386`, `arm64`) × **3 dạng**:

| Dạng | Tên file | Ghi chú |
|---|---|---|
| Windows EXE | `sezoy-creator-windows-{amd64,i386,arm64}.exe` | MSVC, **CRT tĩnh** (`+crt-static`) → chạy được cả trong WinPE (không có VC++ Redistributable) |
| Linux musl | `sezoy-creator-linux-{amd64,i386,arm64}` | ELF **tĩnh, không glibc** → chạy trong initramfs/OS tối giản |
| Debian `.deb` | `sezoy-creator_{amd64,i386,arm64}.deb` | cài trên **mọi** distro họ Debian (Debian/Ubuntu/Mint/Pop!/Kali…); `Depends` rỗng vì binary tĩnh |

Tất cả nằm trong `dist/` và tái lập được (reproducible: `mtime` cố định, không
nhúng đường dẫn/ngày build).

## 0. Chạy thử từ mã nguồn — `run.sh` / `run.bat` (TRƯỚC khi build)

Build 9 sản phẩm cần toolchain cross và mất vài phút. Để bắt lỗi trước, chạy
thẳng từ mã nguồn — chỉ cần `cargo`:

```sh
bash run.sh                # sezoy-creator help
bash run.sh gui            # mo GUI (serve) o http://127.0.0.1:8765
bash run.sh test           # cargo test (toàn bộ, bắt hồi quy)
bash run.sh check          # fmt --check + clippy -D warnings + test
bash run.sh examples       # liệt kê example
bash run.sh ex <ten> [...] # chạy một example
bash run.sh --debug ...    # profile debug (build nhanh hơn)
```

Windows: `run.bat` cùng cú pháp và giữ server chạy trong terminal đang mở; nhấn `Ctrl+C` ngay trong terminal đó để dừng. Ví dụ test đường ghi **không cần USB thật**:

```sh
bash run.sh ex mediapipe-test /tmp/x.img 128 --gpt --fs exfat
```

## 1. Windows — `build.bat`

```bat
build.bat [--backend zig|wsl|auto] [--windows-only] [--linux-only]
          [--win-arch amd64|i386|arm64] [--no-deb] [--dist <thư-mục>]
```

Script **tự kiểm và tự cài** mọi thứ còn thiếu: `rustup`/`cargo`, các rust
target, `zig` + `cargo-zigbuild` (tải từ ziglang.org, **không cần Python**),
toolset MSVC ARM64 (qua VS Installer) và LLVM/`clang` (qua `winget`).

- `--backend zig` (mặc định): build 3 đích musl **ngay trên Windows** bằng zig.
- `--backend wsl`: build 3 đích musl (và `.deb`) trong **WSL Debian**; nếu chưa
  có Debian, script cài rồi dừng để hoàn tất khởi tạo, chạy lại sau. Host WSL
  chỉ là vỏ chứa — binary đích là musl tĩnh nên sản phẩm không phụ thuộc
  glibc của host nào.
- `--windows-only` / `--linux-only`: chỉ build một nửa.
- `--win-arch amd64|i386|arm64`: chỉ build **một** `.exe` theo kiến trúc đó
  (toolset MSVC ARM64 và clang chỉ được kiểm/cài khi đích arm64 nằm trong
  danh sách). Không truyền thì build đủ 3 `.exe` như cũ.
- `--no-deb`: bỏ bước đóng gói `.deb`.

## 2. Linux / WSL — `build.sh`

```sh
bash build.sh [--dist dist] [--cross zig|native]
              [--no-deb] [--targets "i686 x86_64 aarch64"] [-h]
```

Cũng tự kiểm và tự cài (`rustup`, rust target musl, `zig` tải từ ziglang.org +
`cargo-zigbuild`), không cần `apt`/`sudo`/Python. `--cross native` dùng
`cargo build` thường (khi máy đã có `musl-gcc` cho đích đó).

Trong WSL Debian:

```sh
cd "/mnt/d/.../sezoy-creator" && bash build.sh
```

## 3. Vì sao `zig`, vì sao `musl`

- `ring` (verify envelope SaaS, `OD-008`) cần một **C compiler** cho đích musl.
  Zig đóng gói sẵn libc + linker cho **mọi** triple — kể cả
  `i686-unknown-linux-musl` mà Ubuntu không có `gcc` 32-bit — nên
  `cargo zigbuild` dựng được cả 3 đích mà **không cần** cài cross-toolchain
  hay `apt`.
- Binary musl **tĩnh** ⇒ gói `.deb` không có `Depends`, cài và chạy trên mọi
  distro Debian bất kể phiên bản glibc. Không có sàn glibc nào cả: binary
  không có `PT_INTERP`/`PT_DYNAMIC` nên chạy cả trong initramfs không glibc.
  `build.sh` chốt điều này bằng kiểm tra `verify_static` sau mỗi đích —
  toolchain nào link nhầm glibc động sẽ làm build lỗi ngay tại đó, thay vì
  âm thầm ra bản `.deb` chỉ chạy trên đúng distro của máy build.

## 4. Đóng gói `.deb` — crate Rust `pack-deb`

Công cụ viết bằng **Rust** (`packaging/pack-deb/`, một crate riêng trong
workspace), **không** cần `dpkg-deb`/`ar`/Python: chạy được trên Windows lẫn
Linux. Gọi trực tiếp nếu muốn:

```sh
cargo build --release -p pack-deb
target/release/pack-deb --bin dist/sezoy-creator-linux-amd64 \
    --arch amd64 --cargo-toml Cargo.toml --out-dir dist
```

Gói gồm `debian-binary` + `control.tar.gz` (`./control`, `./md5sums`) +
`data.tar.gz` (`usr/bin/sezoy-creator`), `mtime` cố định nên tái lập được.

## 5. Cài và kiểm tra

```sh
sudo dpkg -i sezoy-creator_amd64.deb
sezoy-creator help            # hoặc: sezoy-creator serve --base-url ... --label ... --out-dir ... --resource-id ...
dpkg -c sezoy-creator_amd64.deb   # xem nội dung
```

Với binary musl thô (không cài), chỉ cần `chmod +x` rồi chạy.

## 6. Đích `i686`

`i686` (Windows `.exe`) và `i386` (`.deb`) là **cùng một kiến trúc 32-bit x86**,
chỉ khác quy ước tên gọi của Windows và Debian.

## 7. Worker build tự động (GitHub Actions)

File `.github/workflows/build-worker.yml` build ngay trên repo, không cần máy
cá nhân. Lượt chạy tay có dropdown **product** để chọn đúng sản phẩm cần lấy:

| `product` | Build |
|---|---|
| `all` (mặc định) | Đủ 9 sản phẩm như cũ |
| `windows-amd64` / `windows-i386` / `windows-arm64` | Một `.exe` qua `build.bat --windows-only --win-arch <arch>` |
| `linux-amd64` / `linux-i386` / `linux-arm64` | Một binary musl qua `build.sh --no-deb --targets "<arch>"` |
| `deb-amd64` / `deb-i386` / `deb-arm64` | Một `.deb` qua `build.sh --targets "<arch>"` (binary đi kèm dùng để đóng gói, nhưng chỉ `.deb` được tải lên artifact) |

Job không cần thiết bị bỏ qua hẳn: chọn một sản phẩm Windows thì job `linux`
không chạy và ngược lại. Bước cài LLVM/clang và toolset MSVC ARM64 chỉ chạy
khi đích arm64 (`.exe`) nằm trong lượt build. Sản phẩm lẻ nằm trong artifact
`creator-windows` / `creator-linux` / `creator-deb` (giữ 30 ngày) để tải về
kiểm thử.

Cách chạy: vào tab **Actions**, chọn **Build worker**, bấm **Run workflow**,
chọn **product**. Workflow chỉ chạy tay (`workflow_dispatch`), không có
trigger theo tag, và **tuyệt đối không** tạo tag hay phát hành GitHub Release.
Mục đích của worker là để người dùng tự build lấy một sản phẩm rồi tải
artifact về.

Phát hành chính thức là việc của owner repo: owner tự build đủ 9 sản phẩm
bằng `build.bat` / `build.sh` trên máy của mình, kiểm tra file trong `dist/`
(kèm `SHA256SUMS.txt` tự sinh từ các file đó), rồi đăng GitHub Release bằng
tay. Tag của release phải là `vX.Y.Z` và khớp `version` trong `Cargo.toml`;
không có bước tự động nào sửa số phiên bản hay tạo release thay owner.

Lưu ý:

- Quyền của workflow giữ ở mức `contents: read`; nó không có cách nào ghi
  vào repo hay tạo release.
- Mỗi lần chạy một nhóm `build-worker-<ref>`, không huỷ lần đang chạy dở.
