#!/bin/bash
# build-leon-blood.sh [top] [OUT] : the LEON program from its Blood source to the flat image OUT/leon.bin.
# Default for OUT (counted from this folder): out/, with `top` out/top/. `top`: the program for the last 48 KB of the memory,
# as in tools/build.sh of myriad-fw.
#
#   Blood -> LLVM IR for wasm32 (32-bit pointers, little-endian, like our LEON) -> the same IR for SPARC -> object -> image
#
# Needs blood 0.0.26, LLVM 18 (llvm-link, opt, llc, llvm-nm) and shave12, the host tool of myriad-fw, for its small linker:
# out/shave12 of the tree this folder lies in, or of the tree in MYRIAD_FW; or SHAVE12=path. The file local.env, if there is
# one, is read first: paths of one machine, not in git. The result does not depend on the folder or the time.
# OLEVEL=Os (default), Oz, O2: what opt aims at. KEEP_IR=1: also keep the program as LLVM bitcode, OUT/leon.bc.
set -euo pipefail
cd "$(dirname "$0")"
# Where it is loaded, its stack (it grows down; the entry code keeps the monitor's registers in the 28 bytes above), and how
# long it may be: PAYLOAD and STACK_TOP of crates/shave-ctl; up to the parameters, or with 4 KB left for the stack.
BASE=0x701E0000 STACK=0x701EF000 LIMIT=$((0x8000)) DEFAULT=out TOP=false
if [ "${1:-}" = top ]; then
    BASE=0x701FA000 STACK=0x701FFF80 LIMIT=$((0x4F80)) DEFAULT=out/top TOP=true
    shift
fi
OUT=${1:-$DEFAULT}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
[ ! -f local.env ] || . ./local.env
SHAVE12=${SHAVE12:-${MYRIAD_FW:-../..}/out/shave12}
command -v "$SHAVE12" >/dev/null || { echo "no host tool of myriad-fw at $SHAVE12: set MYRIAD_FW or SHAVE12" >&2; exit 1; }
tool() { command -v "$1-18" || command -v "$1" || { echo "no $1" >&2; exit 1; }; }
LINK=$(tool llvm-link)
OPT=$(tool opt)
LLC=$(tool llc)
NM=$(tool llvm-nm)
# Temporary files stay here. Blood's cache (300 MB) cannot: it wants a folder outside the source tree, see BLOOD_CACHE_DIR
export TMPDIR=${TMPDIR:-$PWD/out/tmp}
mkdir -p "$TMPDIR"

# 1. Blood, from a copy: its cache has to be outside the package, and it has no build-time settings, so `top` is one
#    changed line. It writes one file per part of the program; a fresh folder each time, so nothing old is linked in.
WORK=$(mktemp -d "$OUT/ir.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
mkdir "$WORK/package"
cp -r package.blood src "$WORK/package/"
sed -i "s/^pub const TOP: bool = false$/pub const TOP: bool = $TOP/" "$WORK/package/src/ctl.blood"
grep -q "^pub const TOP: bool = $TOP$" "$WORK/package/src/ctl.blood" || { echo "no line for TOP in src/ctl.blood"; exit 1; }
(cd "$WORK/package" && blood build --target wasm32-unknown-unknown --emit ir -o "$WORK/wasm" >/dev/null)

# 2. The same IR for SPARC: other triple and data layout, and none of the CPU settings. Without Blood's runtime and its
#    main: what the program needs of them is in rt/leon_rt.ll. Function starts are not moved to 64 bytes (CMX is small).
LAYOUT='e-m:e-p:32:32-i64:64-f128:64-n32-S64'
mkdir "$WORK/sparc"
for f in "$WORK"/wasm/*shard_*.ll; do
    sed -E -e "s/^target datalayout = .*/target datalayout = \"$LAYOUT\"/" \
        -e 's/^target triple = .*/target triple = "sparcel-unknown-none-elf"/' \
        -e 's/ "(target-cpu|target-features|frame-pointer|wasm-export-name)"="[^"]*"//g' \
        -e 's/@llvm\.(uadd|usub)\.with\.overflow\.i32\(/@leon_\1(/' \
        -e '/^define /s/ align 64 / /' "$f" > "$WORK/sparc/${f##*/}"
done
sed "s/@STACK_TOP@/$STACK/g" rt/leon_rt.ll > "$WORK/sparc/leon_rt.ll"

# 3. One module, only what leon_main reaches, small code. Not unrolled: the loops over 12 SHAVEs would make it a tenth longer.
"$LINK" "$WORK"/sparc/*.ll -o "$WORK/all.bc"
"$OPT" -disable-loop-unrolling -passes="internalize,globaldce,default<${OLEVEL:-Os}>,globaldce" -internalize-public-api-list=leon_main \
    "$WORK/all.bc" -o "$WORK/leon.bc"
"$LLC" -O2 -mtriple=sparcel -mcpu=leon3 -relocation-model=static -filetype=obj "$WORK/leon.bc" -o "$WORK/leon.o"
LEFT=$("$NM" --undefined-only --format=just-symbols "$WORK/leon.o")
[ -z "$LEFT" ] || { echo "the program needs these, and rt/leon_rt.ll does not have them:" $LEFT; exit 1; }

# 4. The image.
"$SHAVE12" link "$WORK/leon.o" $BASE .text.entry "$WORK/leon.bin" >/dev/null
SIZE=$(stat -c %s "$WORK/leon.bin")
[ "$SIZE" -lt "$LIMIT" ] || { echo "leon.bin has $SIZE bytes, there is room for $LIMIT"; exit 1; }
mv "$WORK/leon.o" "$WORK/leon.bin" "$OUT/"
[ -z "${KEEP_IR:-}" ] || cp "$WORK/leon.bc" "$OUT/"
echo "$OUT/leon.bin: $SIZE bytes, sha256 $(sha256sum "$OUT/leon.bin" | cut -c1-16)"
