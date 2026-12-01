#!/usr/bin/env bash
# run.sh — CHAY TRUC TIEP tu ma nguon (khong build san pham).
#
# Muc dich: bat loi TRUOC khi chay build.bat/build.sh (build 9 san pham mat
# vai phut va can toolchain cross). Script nay chi can `cargo`.
#
#   bash run.sh                 -> chay `sezoy-creator` (in usage)
#   bash run.sh help            -> nhu tren
#   bash run.sh <lenh> [...]    -> cargo run --release -- <lenh> [...]
#   bash run.sh test            -> cargo test (toan bo, bat hoi quy)
#   bash run.sh check           -> cargo fmt --check + clippy -D warnings + test
#   bash run.sh examples        -> liet ke example
#   bash run.sh ex <ten> [...]  -> cargo run --release --example <ten> -- [...]
#   bash run.sh --debug ...     -> dung profile debug (build nhanh hon)
#
# Vi du test duong ghi (khong can USB that):
#   bash run.sh ex mediapipe-test /tmp/x.img 128 --gpt --fs exfat
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$REPO" || { echo "[run:loi] khong vao duoc $REPO" >&2; exit 1; }

log() { printf '\033[1;36m[run]\033[0m %s\n' "$*"; }
err() { printf '\033[1;31m[run:loi]\033[0m %s\n' "$*" >&2; }

# --- Toolchain: nap ~/.cargo/env neu co, roi kiem `cargo` ---
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
if ! command -v cargo >/dev/null 2>&1; then
  err "khong thay cargo. Cai rustup: https://rustup.rs (hoac apt install cargo)."
  exit 1
fi
log "cargo $(cargo --version | awk '{print $2}')"

PROFILE="--release"
CMD="${1:-help}"; shift || true

case "$CMD" in
  --debug)
    PROFILE=""
    CMD="${1:-help}"; shift || true
    ;;
esac

case "$CMD" in
  test)
    log "cargo test (toan bo)"
    exec cargo test
    ;;
  check)
    log "1/3 cargo fmt --check"
    cargo fmt --check || { err "fmt: can chay 'cargo fmt'"; exit 1; }
    log "2/3 cargo clippy -D warnings"
    cargo clippy --all-targets -- -D warnings || { err "clippy co canh bao"; exit 1; }
    log "3/3 cargo test"
    exec cargo test
    ;;
  examples)
    log "cac example:"
    ls examples/*.rs 2>/dev/null | sed 's#examples/##; s#\.rs$##' | sed 's/^/  /'
    exit 0
    ;;
  ex|example)
    NAME="${1:-}"; shift || true
    [ -n "$NAME" ] || { err "thieu ten example. Xem: bash run.sh examples"; exit 2; }
    log "cargo run $PROFILE --example $NAME -- $*"
    exec cargo run $PROFILE --example "$NAME" -- "$@"
    ;;
  help|"")
    log "sezoy-creator tu ma nguon ($PROFILE)"
    exec cargo run $PROFILE -- help
    ;;
  *)
    log "cargo run $PROFILE -- $CMD $*"
    exec cargo run $PROFILE -- "$CMD" "$@"
    ;;
esac