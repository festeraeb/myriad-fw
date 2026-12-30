#!/bin/bash
# reference.sh : makes what compare.sh compares with, from the Rust tree FW (default: the one this folder lies in),
# which stays as it is, in tmp/bin: the Rust tool for both layouts of the memory, the firmware as tools/build.sh makes it, and
# networks from the folders in NETS (digits, person, squeezenet11; they are not in the repository). It needs cargo (CARGO: how to call it) with a nightly toolchain, llvm-mc.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd -P)
FW=$(cd "${FW:-$here/../..}" && pwd)
NETS=$(cd "${NETS:?a folder with the networks digits, person and squeezenet11}" && pwd)
read -ra CARGO <<< "${CARGO:-cargo}"
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6} TMPDIR=$here/tmp
out=$here/tmp/bin
MC=$(command -v llvm-mc || command -v llvm-mc-18)
mkdir -p "$out"
build() { CARGO_TARGET_DIR=$here/tmp/$1 "${CARGO[@]}" "${@:2}"; } # FOLDER_FOR_ITS_FILES ARGUMENTS
cd "$FW"
build ref build --release --locked --offline --quiet -p shave12
build ref build --release --locked --offline --quiet -p shave-nn --example model
build ref-top build --release --locked --offline --quiet -p shave12 --features top
cp "$here/tmp/ref/release/shave12" "$here/tmp/ref/release/examples/model" "$out/"
cp "$here/tmp/ref-top/release/shave12" "$out/shave12-top"

images() { # FOLDER TARGET ADDRESS_OF_LEON DEFINITION..
    local to=$out/$1 object
    mkdir -p "$to"
    "$MC" --triple=sparcel -filetype=obj --defsym ABS_POLLS=0xF0000000 "${@:4}" "$FW/usb/usbmon.s" -o "$to/usbmon.o"
    object=$(find "$here/tmp/$2/sparcel-myriad" -name 'myriad_fw-*.o')
    cp "$object" "$to/leon.o"
    "$out/shave12" link "$to/usbmon.o" 0x70180000 .text "$to/usbmon.bin" > /dev/null
    "$out/shave12" stream "$to/usbmon.bin" 0x70180000 "$to/usbmon.mvcmd" > /dev/null
    "$out/shave12" link "$to/leon.o" "$3" .text.entry "$to/leon.bin" > /dev/null
}
rm -rf "$here/tmp/ref-leon/sparcel-myriad/release/build/myriad-fw" "$here/tmp/ref-leon-top/sparcel-myriad/release/build/myriad-fw"
cd "$FW/fw"
build ref-leon +nightly rustc -q --release -- --emit=obj
build ref-leon-top +nightly rustc -q --release --features top -- --emit=obj
images images ref-leon 0x701E0000
images images/top ref-leon-top 0x701FA000 --defsym TOP=1

for net in digits person; do "$out/model" "$NETS/$net" 0 "save=$out/$net.shvn" > /dev/null; done
"$out/model" "$NETS/squeezenet11" 0 "save=$out/squeezenet.shvn" more=70180000,701f4000 > /dev/null
echo "$(git -C "$FW" log --oneline -1)" > "$out/of"
ls -l "$out"
# what the tree has built itself, if it is there: the firmware has to be the same
BUILT=${BUILT:-$FW/out}
if [ -s "$BUILT/leon.bin" ]; then
    for f in usbmon.mvcmd leon.bin top/usbmon.mvcmd top/leon.bin; do
        cmp "$BUILT/$f" "$out/images/$f" && echo "the same as in $BUILT: $f"
    done
fi
