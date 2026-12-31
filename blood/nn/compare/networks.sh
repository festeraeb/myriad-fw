#!/usr/bin/env bash
# Runs the Rust and the Blood program over every NAME.onnx in a folder made by networks.py and says how often they agree:
#   layers   net FILE              the description
#   answer   net FILE INPUT        what the CPU computes
#   facts    checksums of weights, bias, bounds, tensors, softmax, and of the network changed for the bytes of a picture
# same: the same text. refused: both refuse with the same words. The others are listed: reworded: both refuse, with other
# words. panic: the Rust program stops with a panic where the Blood program refuses. stricter: only the Blood program refuses.
# DIFFERENT or TRAP: a fault of the Blood program, and the exit code is 1.
. "$(dirname "$0")/common.sh"
set +e
dir=${1:?which folder?}
t=$(mktemp -d "$PWD/tmp/compare.XXXXXX")
trap 'rm -f "$t"/{rust,blood}{,.err}; rmdir "$t"' EXIT
declare -A count
note() { count[$1]=$((${count[$1]:-0} + 1)); }
# a message without the quotes and escapes that Rust puts around it, and without control characters
words() { tr -d '\000-\037\177' < "$1" | sed -E 's/^Error: "(.*)"$/Error: \1/; s/\\u\{[0-9a-f]+\}|\\[nrt0]//g; s/\\(["\\])/\1/g'; }
one() { # what name exit code of Rust, of Blood
    local kind=${2%%[0-9-]*}
    if [ "$4" -gt 1 ]; then echo "$1 $2: THE BLOOD PROGRAM STOPS: $4 $(words "$t/blood.err")"; note "$1 $kind TRAP"
    elif [ "$3$4" = 00 ] && cmp -s "$t/rust" "$t/blood"; then note "$1 $kind same"
    elif [ "$3$4" = 11 ] && [ "$(words "$t/rust.err")" = "$(words "$t/blood.err")" ]; then note "$1 $kind refused"
    elif [ "$3$4" = 11 ]; then note "$1 $kind reworded"; echo "$1 $2: Rust: $(words "$t/rust.err") | Blood: $(words "$t/blood.err")"
    elif [ "$3$4" = 1011 ]; then note "$1 $kind panic"; echo "$1 $2: the Rust program panics, the Blood program says $(words "$t/blood.err")"
    elif [ "$3$4" = 01 ]; then note "$1 $kind stricter"; echo "$1 $2: only the Blood program refuses: $(words "$t/blood.err")"
    else echo "$1 $2: DIFFERENT: rust $3 $(words "$t/rust.err") | blood $4 $(words "$t/blood.err")"; note "$1 $kind DIFFERENT"; fi
}
both() { # what name, program of Rust, of Blood, arguments
    local what=$1 name=$2 rust=$3 blood=$4 a b; shift 4
    $rust "$@" > "$t/rust" 2> "$t/rust.err"; a=$?
    $blood "$@" > "$t/blood" 2> "$t/blood.err"; b=$?
    one "$what" "$name" $a $b
}
for f in "$dir"/*.onnx; do
    n=$(basename "$f" .onnx)
    both layers "$n" "$RUST/net" "out/shave-nn net" "$f"
    both answer "$n" "$RUST/net" "out/shave-nn net" "$f" "$dir/$n.f32"
    # shellcheck disable=SC2046
    both facts "$n" "$HELP/facts net" "out/facts net" "$f" "$dir/$n.f32" $(cat "$dir/$n.args")
done
for k in "${!count[@]}"; do echo "$k ${count[$k]}"; done | sort -k2,2 -k1,1 -k3 | awk '{printf "%-6s %-5s %-10s %d\n", $1, $2, $3, $4; if ($3 ~ /TRAP|DIFFERENT/) bad = 1} END {exit bad}'
