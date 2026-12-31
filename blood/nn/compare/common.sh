# Read by the other scripts in this folder: where everything is, and how the programs of the comparison are made.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
mkdir -p tmp out
export TMPDIR=$PWD/tmp LC_ALL=C BLOOD_JOBS="${BLOOD_JOBS:-6}"
# the Rust source, its programs, the test networks, and larger ones with random weights
TREE=compare/rust/$(sed -n 's/^shave-nn = .*"\(.*\)\/crates\/shave-nn".*/\1/p' compare/rust/Cargo.toml)
export RUST=${RUST:-tmp/ref/bin} NETS=${NETS:?a folder with the networks digits, person and squeezenet11} LARGE=${LARGE:-$NETS/random}
[ -x "$RUST/model" ] || compare/reference.sh
HELP=tmp/target/release
# most processes at once
JOBS=${JOBS:-6}
# helpers NAME... : builds the Rust side of the comparison (compare/rust) and compare/NAME.blood -> out/NAME. compare.sh does
# this once for all parts and sets READY.
helpers() {
    [ -z "${READY:-}" ] || return 0
    [ -x out/shave-nn ] || { echo "run build.sh first"; exit 1; }
    # on our machines Rust builds go where there is room
    local where name; where=$(command -v balance > /dev/null && echo "balance run --" || true)
    CARGO_TARGET_DIR=$PWD/tmp/target nice -n 10 $where cargo build --release --offline -j 6 --manifest-path compare/rust/Cargo.toml > tmp/cargo.txt 2>&1 || { cat tmp/cargo.txt; exit 1; }
    # a program that has just been written may be busy for a second (exit code 126)
    for name in facts assembler compiler asm; do
        for _ in 1 2 3 4 5; do local code=0; "$HELP/$name" > /dev/null 2>&1 || code=$?; [ $code = 126 ] || break; sleep 1; done
    done
    for name in "$@"; do nice -n 10 blood build "$name.main" --release -o "out/$name" > tmp/build.txt 2>&1 || { cat tmp/build.txt; exit 1; }; done
}
