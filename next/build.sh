#!/bin/sh
# Build one half on upstream RMK: ./build.sh right|left
# COREX_PRODUCT_NAME="CoreX Black" ./build.sh right gives that keyboard its own name
# (16 bytes at most).
# Needs Rust stable (1.100) with thumbv7em-none-eabihf and llvm-tools, flip-link,
# libclang and arm-none-eabi-gcc.
set -eu
case "${1:-}" in right) TARGET=raytac-right-26000; NAME=CoreX-Next-Right-rev1.1 ;; left) TARGET=left; NAME=CoreX-Next-StockLeft ;; *) echo "Usage: $0 right|left" >&2; exit 2 ;; esac
cd "$(dirname "$0")"; ROOT=$PWD; SIDE=$1
COREX_REAL_GIT=$(command -v git); export COREX_REAL_GIT PATH="$ROOT/tools:$PATH"
export RUSTUP_TOOLCHAIN=stable LZMA_API_STATIC=1 CARGO_TARGET_DIR="$ROOT/target/$SIDE" KEYBOARD_TOML_PATH="$ROOT/$SIDE/keyboard.toml" COREX_RAYTAC_APP_BASE=0x26000
# Panic locations must not carry the builder's own paths into the image.
CARGO_ENCODED_RUSTFLAGS=$(printf '%s\037%s\037%s\037%s' "-Clinker=flip-link" "--remap-path-prefix=$HOME=/build-home" "--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo" "--remap-path-prefix=$ROOT=corex-next")
export CARGO_ENCODED_RUSTFLAGS
if [ -n "${COREX_PRODUCT_NAME:-}" ]; then
    # A second keyboard: same firmware, another Bluetooth and USB name.
    [ "$SIDE" = right ] && [ "${#COREX_PRODUCT_NAME}" -le 16 ] || { echo "COREX_PRODUCT_NAME: right half only, 16 bytes at most" >&2; exit 2; }
    SLUG=$(printf %s "$COREX_PRODUCT_NAME" | tr -c 'A-Za-z0-9' '-')
    NAME=$NAME-$SLUG CARGO_TARGET_DIR="$ROOT/target/$SIDE-$SLUG" KEYBOARD_TOML_PATH="$ROOT/target/keyboard-$SLUG.toml"
    sed "s/^product_name = .*/product_name = \"$COREX_PRODUCT_NAME\"/" "$SIDE/keyboard.toml" > "$KEYBOARD_TOML_PATH"
fi
(cd "$SIDE" && cargo build --release --locked --target thumbv7em-none-eabihf)
ELF=$CARGO_TARGET_DIR/thumbv7em-none-eabihf/release/corex-next-$SIDE
OUT=$ROOT/target/firmware; mkdir -p "$OUT"
"$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy" -O binary "$ELF" "$OUT/$NAME.bin"
python3 ../tools/make_uf2.py "$TARGET" "$OUT/$NAME.bin" "$OUT/$NAME.uf2" --elf "$ELF"
