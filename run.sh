#!/usr/bin/env bash
# run.sh — CHAY TRUC TIEP tu ma nguon (khong build san pham).
#
# Muc dich: bat loi TRUOC khi chay build.bat/build.sh (build 9 san pham mat
# vai phut va can toolchain cross). Script nay chi can `cargo`.
#
#   bash run.sh                 -> chay `sezoy-creator` (in usage)
#   bash run.sh help            -> nhu tren
#   bash run.sh <lenh> [...]    -> cargo run --release -- <lenh> [...]
#   bash run.sh gui             -> mo GUI (serve) o http://127.0.0.1:8765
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
  gui)
    # Mo GUI (serve) voi gia tri mac dinh de xem giao dien. Doi qua bien moi truong:
    #   SEZOY_BASE_URL, SEZOY_LABEL, SEZOY_OUT, SEZOY_RES, SEZOY_BIND, SEZOY_ASSETS
    #
    # `SEZOY_ASSETS` mac dinh la <repo>/assets: thieu no thi buoc 2 cua wizard
    # khong bao gio "ready" (khong co asset de kiem) => nguoi dung bi ket o buoc 2.
    # Lan dau: `bash run.sh fetch-assets --assets-dir assets --target x86_64-uefi-sb`.
    BASE="${SEZOY_BASE_URL:-https://saas.tekdt.org}"
    LABEL="${SEZOY_LABEL:-local}"
    OUT="${SEZOY_OUT:-$PWD/.run-out}"
    RES="${SEZOY_RES:-local-resource}"
    BIND="${SEZOY_BIND:-127.0.0.1:8765}"
    ASSETS="${SEZOY_ASSETS:-$REPO/assets}"
    mkdir -p "$OUT" "$ASSETS"
    # `OD-189`: GUI tao media can `.iso` iPXE (--iso). Nhan danh sach qua
    # `SEZOY_ISO` (nhieu file cach nhau bang ';'). Thieu thi nut "tao media"
    # bao `no_iso` — nguoi dung khong biet vi sao.
    ISO_ARGS=()
    if [ -n "${SEZOY_ISO:-}" ]; then
      IFS=';' read -r -a _isos <<<"$SEZOY_ISO"
      for i in "${_isos[@]}"; do
        i="$(echo "$i" | xargs)"
        [ -n "$i" ] && ISO_ARGS+=(--iso "$i")
      done
    fi
    log "GUI: http://$BIND  (Ctrl+C de dung)"
    log "  base=$BASE label=$LABEL out=$OUT res=$RES"
    log "  assets=$ASSETS"
    if [ -z "$(ls -A "$ASSETS" 2>/dev/null)" ]; then
      log "  CANH BAO: $ASSETS rong — buoc 2 se bao thieu asset."
      log "  Chay: bash run.sh fetch-assets --assets-dir \"$ASSETS\" --target x86_64-uefi-sb"
    fi
    if [ ${#ISO_ARGS[@]} -eq 0 ]; then
      log "  CANH BAO: chua co SEZOY_ISO — nut tao media se bao 'no_iso'."
      log "  Dat: SEZOY_ISO=/duong/dan/ipxe-x86_64-sb.iso bash run.sh gui"
    fi
    exec cargo run $PROFILE -- serve --base-url "$BASE" --label "$LABEL" \
      --out-dir "$OUT" --resource-id "$RES" --bind "$BIND" --assets-dir "$ASSETS" \
      "${ISO_ARGS[@]}"
    ;;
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