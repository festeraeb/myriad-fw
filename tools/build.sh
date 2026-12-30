#!/bin/bash
# build.sh [top] : monitor, LEON program and host tool -> out/ (usbmon.mvcmd, leon.bin, shave12). Needs llvm-mc and
# cargo +nightly. With `top` the monitor and the LEON program live in the last 48 KB of the memory -> out/top/.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=out LEON=0x701E0000 FEATURES=() DEFS=()
if [ "${1:-}" = top ]; then
    OUT=out/top LEON=0x701FA000 FEATURES=(--features top) DEFS=(--defsym TOP=1)
fi
mkdir -p "$OUT"
MC=$(command -v llvm-mc || command -v llvm-mc-18)
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
TARGET=$PWD/$OUT/target
CARGO_TARGET_DIR=$TARGET cargo build -q --release -p shave12 "${FEATURES[@]}"
cp "$TARGET/release/shave12" "$OUT/shave12"
# Run-time cap of the monitor, in polls of about 50 ns (see IDLE_POLLS in usb/usbmon.s): about 3.5 minutes of waiting for
# requests; ABS_POLLS=0 is no cap, for programs that keep the stick. It resets itself after about 14 s without a request too.
[ "${ABS_POLLS:-}" != 0 ] || DEFS+=(--defsym NO_ABS_CAP=1)
# address of the chip's watchdog, see usb/usbmon.s
[ -z "${WATCHDOG:-}" ] || DEFS+=(--defsym "WATCHDOG=$WATCHDOG")
"$MC" --triple=sparcel -filetype=obj --defsym ABS_POLLS="${ABS_POLLS:-0xF0000000}" "${DEFS[@]}" usb/usbmon.s -o "$OUT/usbmon.o"
"$OUT/shave12" link "$OUT/usbmon.o" 0x70180000 .text "$OUT/usbmon.bin"
"$OUT/shave12" stream "$OUT/usbmon.bin" 0x70180000 "$OUT/usbmon.mvcmd"
rm -rf "$TARGET-leon/sparcel-myriad/release/build/myriad-fw"
(cd fw && CARGO_TARGET_DIR=$TARGET-leon cargo +nightly rustc -q --release "${FEATURES[@]}" -- --emit=obj)
mapfile -t OBJ < <(find "$TARGET-leon/sparcel-myriad" -name 'myriad_fw-*.o')
[ "${#OBJ[@]}" = 1 ] || { echo "expected one LEON object, found ${#OBJ[@]}"; exit 1; }
cp "${OBJ[0]}" "$OUT/leon.o"
"$OUT/shave12" link "$OUT/leon.o" "$LEON" .text.entry "$OUT/leon.bin"
# both images, run instruction by instruction in a model of the chip (host/src/leon.rs)
"$OUT/shave12" trial model "$OUT" - > "$OUT/check.txt" || { grep -v " same$" "$OUT/check.txt"; exit 1; }
tail -1 "$OUT/check.txt"
"$OUT/shave12" manners "$OUT/usbmon.bin"
