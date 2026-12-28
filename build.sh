#!/usr/bin/env bash
# build.sh — build 3 dich Linux musl (amd64/i386/arm64) + 3 goi .deb cho
#            SEZOY Bootstrap Creator.
#
# Chay duoc tren Linux that hoac trong WSL Debian. Script TU KIEM va TU CAI moi
# thu con thieu (rustup, rust target musl, zig tai tu ziglang.org +
# cargo-zigbuild) de may moi chi can ma nguon la build duoc — khong can
# apt/sudo/python.
#
#   bash build.sh [--dist dist] [--cross zig|native]
#                 [--no-deb] [--targets "i686 x86_64 aarch64"] [-h]
#
# Vi sao zig: `ring` can mot C compiler cho dich musl. Zig dong goi san libc +
# linker cho MOI triple (ke ca i686-musl ma Ubuntu khong co gcc 32-bit), nen
# `cargo zigbuild` dung duoc ca 3 dich ma khong can goi y khoa hoc.
#
# San pham trong <dist>:
#   sezoy-creator-linux-{amd64,i386,arm64}      binary musl tinh (chay trong
#                                               initramfs/OS toi gian, khong glibc)
#   sezoy-creator_{amd64,i386,arm64}.deb  (fixed name, no version in file name)
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$SCRIPT_DIR"
DIST="dist"
CROSS="zig"
DO_DEB=1
BIN_NAME="sezoy-creator"

ARCHS=(i686 x86_64 aarch64)

log() { printf '\033[1;36m[build]\033[0m %s\n' "$*"; }
err() { printf '\033[1;31m[build:loi]\033[0m %s\n' "$*" >&2; }

usage() { sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'; }

while [ $# -gt 0 ]; do
  case "$1" in
    --dist) DIST="$2"; shift 2 ;;
    --cross) CROSS="$2"; shift 2 ;;
    --no-deb) DO_DEB=0; shift ;;
    --targets) read -r -a ARCHS <<<"$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) err "tham so la: $1"; usage; exit 2 ;;
  esac
done

have() { command -v "$1" >/dev/null 2>&1; }

[ "$(uname -s)" = "Linux" ] || { err "build.sh chi chay tren Linux/WSL"; exit 1; }

# Chuan hoa duong dan tuong doi theo REPO (script co the goi tu bat ky dau).
case "$DIST" in /*) ;; *) DIST="$REPO/$DIST" ;; esac

# ── 1. Cong cu tai ───────────────────────────────────────────────────────────
if have curl; then DL="curl -fsSL -o"; elif have wget; then DL="wget -qO"; else
  err "can curl hoac wget"; exit 1
fi

# ── 2. Rust ──────────────────────────────────────────────────────────────────
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
if ! have cargo; then
  log "chua co cargo -> cai rustup (profile minimal)"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
    sh -s -- -y --profile minimal --default-toolchain stable
  [ -f "$CARGO_HOME/env" ] && . "$CARGO_HOME/env"
fi
have cargo || { err "cai cargo that bai"; exit 1; }
log "cargo: $(cargo --version)"

for a in "${ARCHS[@]}"; do
  rustup target add "${a}-unknown-linux-musl" >/dev/null 2>&1 || true
done

# ── 3. Zig + cargo-zigbuild ──────────────────────────────────────────────────
ZIG_VERSION="${ZIG_VERSION:-0.17.1}"
ZIG_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/sezoy-creator-tools"
find_zig() {
  if have zig; then command -v zig; return; fi
  local z
  z="$(ls -d "$ZIG_CACHE"/zig-*/zig 2>/dev/null | head -n1)"
  if [ -n "$z" ] && [ -x "$z" ]; then echo "$z"; return; fi
  return 1
}
host_zig_arch() {
  case "$(uname -m)" in
    x86_64 | amd64) echo x86_64 ;;
    aarch64 | arm64) echo aarch64 ;;
    *) err "host arch khong duoc ho tro cho zig"; exit 1 ;;
  esac
}
if [ "$CROSS" = "zig" ]; then
  ZIG="$(find_zig || true)"
  if [ -z "${ZIG:-}" ]; then
    za="$(host_zig_arch)"
    log "chua co zig -> tai zig $ZIG_VERSION ($za-linux)"
    mkdir -p "$ZIG_CACHE"
    url="https://ziglang.org/download/$ZIG_VERSION/zig-$za-linux-$ZIG_VERSION.tar.xz"
    $DL "$ZIG_CACHE/zig-$ZIG_VERSION.tar.xz" "$url" ||
      { err "tai zig that bai: $url"; exit 1; }
    tar -xJf "$ZIG_CACHE/zig-$ZIG_VERSION.tar.xz" -C "$ZIG_CACHE" ||
      { err "giai nen zig that bai"; exit 1; }
    rm -f "$ZIG_CACHE/zig-$ZIG_VERSION.tar.xz"
    ZIG="$(find_zig || true)"
  fi
  [ -n "${ZIG:-}" ] || { err "khong tim thay zig"; exit 1; }
  export PATH="$(dirname "$ZIG"):$PATH"
  log "zig: $("$ZIG" version)"
  if ! have cargo-zigbuild; then
    log "chua co cargo-zigbuild -> cargo install"
    cargo install cargo-zigbuild --locked ||
      { err "cai cargo-zigbuild that bai"; exit 1; }
  fi
fi

# ── 4. Cong cu dong goi .deb (crate Rust `pack-deb`, khong can Python) ───────
PACK_DEB="$REPO/target/release/pack-deb"
if [ "$DO_DEB" = "1" ]; then
  log "build pack-deb (host)"
  cargo build --release -p pack-deb || { err "build pack-deb that bai"; exit 1; }
  [ -x "$PACK_DEB" ] || { err "khong thay $PACK_DEB"; exit 1; }
fi

mkdir -p "$DIST"

# ── 5a. Chot kiem tra binary TINH ────────────────────────────────────────────
# San pham phai chay tren MOI distro (ke ca initramfs, khong glibc): binary
# musl khong duoc co PT_INTERP/PT_DYNAMIC. Neu toolchain nao do link nham
# glibc dong (vd cc cua host) thi build FAIL o day thay vi am tham ra san
# pham chi chay tren dung ban distro cua may build.
verify_static() {
  local f="$1"
  if command -v readelf >/dev/null 2>&1; then
    if readelf -l "$f" 2>/dev/null | grep -q "INTERP"; then
      err "  LOI: $f la binary dong (co PT_INTERP), phai la musl tinh"
      return 1
    fi
    log "  static OK: $f (khong INTERP)"
  elif command -v file >/dev/null 2>&1; then
    if ! file "$f" | grep -q "statically linked"; then
      err "  LOI: $f khong phai binary tinh (file khong bao statically linked)"
      return 1
    fi
    log "  static OK: $f"
  else
    log "  bo qua kiem tra tinh (thieu readelf/file): $f"
  fi
}

# ── 5. Build + thu gom binary musl ───────────────────────────────────────────
declare -A DEBARCH=( [i686]=i386 [x86_64]=amd64 [aarch64]=arm64 )
rc=0
for a in "${ARCHS[@]}"; do
  t="${a}-unknown-linux-musl"
  da="${DEBARCH[$a]}"
  log "build $t"
  if [ "$CROSS" = "zig" ]; then
    cargo zigbuild --release --target "$t" --bin "$BIN_NAME" || rc=1
  else
    cargo build --release --target "$t" --bin "$BIN_NAME" || rc=1
  fi
  src="target/$t/release/$BIN_NAME"
  if [ -f "$src" ]; then
    cp -f "$src" "$DIST/${BIN_NAME}-linux-${da}"
    log "  -> $DIST/${BIN_NAME}-linux-${da}"
    verify_static "$DIST/${BIN_NAME}-linux-${da}" || rc=1
  else
    err "  thieu binary $src"; rc=1
  fi
done

# ── 6. Dong goi .deb ─────────────────────────────────────────────────────────
if [ "$DO_DEB" = "1" ]; then
  for a in "${ARCHS[@]}"; do
    da="${DEBARCH[$a]}"
    bin="$DIST/${BIN_NAME}-linux-${da}"
    [ -f "$bin" ] || { err "bo qua deb $da (thieu binary)"; rc=1; continue; }
    log "dong goi .deb $da"
    "$PACK_DEB" \
      --bin "$bin" --arch "$da" --cargo-toml "$REPO/Cargo.toml" \
      --out-dir "$DIST" || rc=1
  done
fi

if [ "$rc" = "0" ]; then
  log "XONG. San pham trong $DIST:"
  ls -l "$DIST"
else
  err "co dich build that bai (xem log phia tren)."
fi
exit $rc
