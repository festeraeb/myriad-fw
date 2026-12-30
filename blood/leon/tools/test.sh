#!/bin/bash
# test.sh [options of `blood test`] : the unit tests, for both places in memory. Each time in a copy with the other value
# of TOP, as build-leon-blood.sh makes it.
set -euo pipefail
cd "$(dirname "$0")/.."
export TMPDIR=${TMPDIR:-$PWD/out/tmp}
mkdir -p out "$TMPDIR"
WORK=$(mktemp -d "$PWD/out/test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
for top in false true; do
    cp -r package.blood src "$WORK/"
    sed -i "s/^pub const TOP: bool = false$/pub const TOP: bool = $top/" "$WORK/src/ctl.blood"
    grep -q "^pub const TOP: bool = $top$" "$WORK/src/ctl.blood"
    echo "== TOP = $top"
    (cd "$WORK" && blood test "$@")
done
