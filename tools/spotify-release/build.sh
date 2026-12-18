#!/usr/bin/env bash
# Cross-build only. Expects a prepared Y2Linux ARM sysroot with target .pc files.
set -euo pipefail
cd "$(dirname "$0")/../.."
SYSROOT=$(realpath "${Y2_SYSROOT:?Set Y2_SYSROOT to the target compilation sysroot}")
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_PATH="$SYSROOT/pkgconfig" PKG_CONFIG_LIBDIR="$SYSROOT/pkgconfig"
export CC_armv7_unknown_linux_gnueabihf=arm-linux-gnueabihf-gcc
export AR_armv7_unknown_linux_gnueabihf=arm-linux-gnueabihf-ar
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABIHF_LINKER=arm-linux-gnueabihf-gcc
export CARGO_TARGET_DIR="$PWD/out/public-arm"
export RUSTFLAGS="--remap-path-prefix=$HOME=/builder -C link-arg=-Wl,--allow-shlib-undefined -C link-arg=-Wl,-rpath,/usr/lib/reborn"
for lib in usr/lib lib usr/lib/reborn; do
    RUSTFLAGS+=" -L native=$SYSROOT/$lib -C link-arg=-Wl,-rpath-link,$SYSROOT/$lib"
done
mkdir -p out/kit
make -B -C crates/reborn-audio/shim CC=arm-linux-gnueabihf-gcc OUT="$PWD/out/kit/libpulse.so.0"
cargo build -p reborn --bin reborn --release --locked --offline --target armv7-unknown-linux-gnueabihf
arm-linux-gnueabihf-strip -o out/kit/reborn "$CARGO_TARGET_DIR/armv7-unknown-linux-gnueabihf/release/reborn"
