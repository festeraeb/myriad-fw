#!/bin/bash
# build.sh : monitor, LEON program and host tool -> out/ (usbmon.mvcmd, leon.bin, shave12). Needs llvm-mc and cargo +nightly.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p out
MC=$(command -v llvm-mc || command -v llvm-mc-18)
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
CARGO_TARGET_DIR=$PWD/out/target cargo build -q --release -p shave12
cp out/target/release/shave12 out/shave12
# run-time cap of the monitor about 60 s instead of 20 (0x03000000 polls), so a whole run fits; 0x5A000000 is 10 minutes
"$MC" --triple=sparcel -filetype=obj --defsym ABS_POLLS="${ABS_POLLS:-0x09000000}" usb/usbmon.s -o out/usbmon.o
out/shave12 link out/usbmon.o 0x70180000 .text out/usbmon.bin
out/shave12 stream out/usbmon.bin 0x70180000 out/usbmon.mvcmd
rm -rf out/target-leon/sparcel-myriad/release/build/myriad-fw
(cd fw && CARGO_TARGET_DIR=../out/target-leon cargo +nightly rustc -q --release -- --emit=obj)
mapfile -t OBJ < <(find out/target-leon/sparcel-myriad -name 'myriad_fw-*.o')
[ "${#OBJ[@]}" = 1 ] || { echo "expected one LEON object, found ${#OBJ[@]}"; exit 1; }
cp "${OBJ[0]}" out/leon.o
out/shave12 link out/leon.o 0x701E0000 .text.entry out/leon.bin
