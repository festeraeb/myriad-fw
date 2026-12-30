#!/usr/bin/env bash
# reference.sh : builds the programs of the Rust tree that compare/rust/Cargo.toml names -> tmp/ref/bin (net, model, shave12,
# shave12-top for the large memory). Nothing is written into the tree. The other scripts call it when the folder is missing.
set -euo pipefail
cd "$(dirname "$0")/.."
TREE=$(cd "compare/rust/$(sed -n 's/^shave-nn = .*"\(.*\)\/crates\/shave-nn".*/\1/p' compare/rust/Cargo.toml)" && pwd)
ref=$PWD/tmp/ref
mkdir -p "$ref/bin.new"
where=$(command -v balance > /dev/null && echo "balance run --" || true)
make() { # folder for the results, arguments of cargo
    local to=$1; shift
    # shellcheck disable=SC2086
    $where env CARGO_TARGET_DIR="$ref/$to" nice -n 10 cargo build --release --offline -j 6 --manifest-path "$TREE/Cargo.toml" "$@" > "$ref/$to.txt" 2>&1 || { cat "$ref/$to.txt"; exit 1; }
}
make target -p shave-nn --examples
make target -p shave12
make top -p shave12 --features top
cp "$ref"/target/release/examples/{net,model} "$ref/target/release/shave12" "$ref/bin.new/"
cp "$ref/top/release/shave12" "$ref/bin.new/shave12-top"
rm -rf "$ref/bin"; mv "$ref/bin.new" "$ref/bin"
echo "$TREE" > "$ref/bin/tree"
