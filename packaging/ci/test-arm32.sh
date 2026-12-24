#!/usr/bin/env bash
# Tests scripts, instances and the engine (without drawing) as 32-bit ARM
# code, on an emulated processor: test-arm32.sh [cargo test arguments]
#
# Old Android phones are 32-bit, where Rust's usize and Luau's integers are
# half as wide and Luau has no JIT. Needs g++-arm-linux-gnueabihf and
# qemu-user (Debian, Ubuntu).
set -euo pipefail
target=armv7-unknown-linux-gnueabihf
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABIHF_LINKER=arm-linux-gnueabihf-g++
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABIHF_RUNNER="qemu-arm -L /usr/arm-linux-gnueabihf"
export CC_armv7_unknown_linux_gnueabihf=arm-linux-gnueabihf-gcc
export CXX_armv7_unknown_linux_gnueabihf=arm-linux-gnueabihf-g++
export AR_armv7_unknown_linux_gnueabihf=arm-linux-gnueabihf-ar
# Left out: how smoothly characters glide is timed with a real clock, which an
# emulated processor is too slow for. The other CI jobs test it.
run() {
  cargo test --locked --target "$target" --no-default-features "$@" -- \
    --skip characters_glide_when_the_host_steps_in_bursts
}
run -p playlibre-instance -p playlibre-script --lib "$@"
# The engine's own unit tests need the parts that draw, which need libraries
# for the screen and sound; these play whole games without them.
run -p playlibre-engine --test starter_scripts --test more_scripts --test net \
  --test datagrams --test terrain --test ragdolls "$@"
