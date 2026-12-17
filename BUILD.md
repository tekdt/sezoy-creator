# Build — SEZOY Bootstrap Creator

Repo công khai, **không** cần bảo vệ mã nguồn. Mục tiêu của build: một lệnh tạo
ra đủ 9 sản phẩm cho **3 kiến trúc** (`amd64`, `i386`, `arm64`) × **3 dạng**:

| Dạng | Tên file | Ghi chú |
|---|---|---|
| Windows EXE | `sezoy-creator-windows-{amd64,i386,arm64}.exe` | MSVC, **CRT tĩnh** (`+crt-static`) → chạy được cả trong WinPE (không có VC++ Redistributable) |
| Linux musl | `sezoy-creator-linux-{amd64,i386,arm64}` | ELF **tĩnh, không glibc** → chạy trong initramfs/OS tối giản |
| Debian `.deb` | `sezoy-creator_<version>_{amd64,i386,arm64}.deb` | cài trên **mọi** distro họ Debian (Debian/Ubuntu/Mint/Pop!/Kali…); `Depends` rỗng vì binary tĩnh |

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

Windows: `run.bat` cùng cú pháp. Ví dụ test đường ghi **không cần USB thật**:

```sh
bash run.sh ex mediapipe-test /tmp/x.img 128 --gpt --fs exfat
```

## 1. Windows — `build.bat`

```bat
build.bat [--backend zig|wsl|auto] [--windows-only] [--linux-only]
          [--no-deb] [--dist <thư-mục>]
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
sudo dpkg -i sezoy-creator_0.1.0_amd64.deb
sezoy-creator help            # hoặc: sezoy-creator serve --base-url ... --label ... --out-dir ... --resource-id ...
dpkg -c sezoy-creator_0.1.0_amd64.deb   # xem nội dung
```

Với binary musl thô (không cài), chỉ cần `chmod +x` rồi chạy.

## 6. Đích `i686`

`i686` (Windows `.exe`) và `i386` (`.deb`) là **cùng một kiến trúc 32-bit x86**,
chỉ khác quy ước tên gọi của Windows và Debian.

## 7. Worker build tự động (GitHub Actions)

File `.github/workflows/build-worker.yml` build đủ 9 sản phẩm ngay trên repo, không
cần máy cá nhân:

- **Job `windows`** (`windows-latest`): tự cài LLVM/clang và toolset MSVC ARM64
  nếu thiếu, rồi chạy `build.bat --windows-only` ra 3 file `.exe`.
- **Job `linux`** (`ubuntu-latest`): chạy `build.sh` ra 3 binary Linux musl tĩnh
  cộng 3 gói `.deb`; `verify_static` trong script chặn binary link nhầm glibc.
- Mỗi job đẩy bộ sản phẩm của mình lên tab **Actions** của repo (artifact
  `creator-windows`, `creator-linux`, giữ 30 ngày).

Có hai cách chạy:

1. **Chạy tay (không phát hành release):** vào tab **Actions**, chọn **Build
   worker**, bấm **Run workflow**, để trống ô `release_tag`. Kết quả là artifact
   để tải về kiểm thử. Đây là cách dùng khi chưa muốn phát hành.
2. **Phát hành release:** đẩy tag `vX.Y.Z` (ví dụ `git tag v0.1.0 && git push
   origin v0.1.0`) hoặc bấm **Run workflow** và điền `release_tag` đúng bằng
   `vX.Y.Z`. Job `release` kiểm đủ 9 sản phẩm, tạo `SHA256SUMS.txt`, rồi tạo
   (hoặc cập nhật) GitHub Release với tên trùng khít tag.

Lưu ý:

- Tag/release phải là `vX.Y.Z` và khớp `version` trong `Cargo.toml`; workflow
  không tự sửa số phiên bản.
- Release chỉ dùng `secrets.GITHUB_TOKEN` có sẵn của Actions, không cần thêm
  secret nào trong repo.
- Mỗi lần chạy một nhóm `build-worker-<ref>`, không huỷ lần đang chạy dở.
