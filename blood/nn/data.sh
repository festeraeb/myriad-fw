#!/usr/bin/env bash
# Writes src/data.blood: the instruction table and the kernels as constants, so that the program is one file.
# ../../isa/ma2450.txt and ../../kernels/*.shv stay the source; build.sh runs this first, and a test fails when data.blood is old.
set -euo pipefail
cd "$(dirname "$0")"
if grep '"#' ../../isa/ma2450.txt ../../kernels/*.shv; then echo '"# would end the text too early' >&2; exit 1; fi
text() { printf 'r#"'; cat "$1"; printf '"#'; }
{
    echo '/// Made by data.sh from isa/ma2450.txt and kernels/*.shv. Change those files, not this one.'
    printf 'namespace data\n\npub const ISA: str = '
    text ../../isa/ma2450.txt
    printf '\n\n/// Name and text of every kernel, in the order in which they lie in memory.\n'
    printf 'pub const KERNELS: [(str, str); %d] = [\n' "$(ls ../../kernels/*.shv | wc -l)"
    for f in ../../kernels/*.shv; do
        name=$(basename "$f" .shv)
        printf '("%s", ' "${name#*-}"
        text "$f"
        printf '),\n'
    done
    echo ']'
} > src/data.blood
