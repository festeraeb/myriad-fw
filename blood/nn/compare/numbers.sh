#!/usr/bin/env bash
# All positive 32-bit floats: their text (`text.number` against Rust's `{}`) and, for whoever ports compile.rs, the functions
# exp, log2 and exp2. About 6 minutes with 8 processes. Prints how many of the 256 exponents are the same.
. "$(dirname "$0")/common.sh"
for what in texts functions; do
    for who in out $HELP; do
        seq 0 255 | nice -n 10 xargs -P 8 -n 1 "$who/facts" "$what" 2>"tmp/$what.$(basename $who).note" | sort > "tmp/$what.$(basename $who)"
    done
    echo "$what: $(comm -12 "tmp/$what.out" "tmp/$what.release" | wc -l) of 256 exponents the same, $(comm -3 "tmp/$what.out" "tmp/$what.release" | wc -l) lines different"
done
awk '{gsub(",", ""); a += $6; b += $9; c += $11; d += $16} END {printf "Blood'"'"'s own functions differ from the C library: exp %d times, log2 %d, exp2 %d, floor of log2 %d (of 2147483648 numbers)\n", a, b, c, d}' tmp/functions.out.note
