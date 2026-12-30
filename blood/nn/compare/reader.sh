#!/usr/bin/env bash
# reader.sh [COUNT] [SEED] : does the port of the reader (onnx, net, folder) read networks as the Rust program does, and
# compute the same on the CPU? The three test networks, broken folders, COUNT random networks (60), numbers as text, networks
# once read wrong (wrong.py). numbers.sh compares all 32-bit floats as text (6 minutes). Needs python3 with numpy; run
# build.sh first.
. "$(dirname "$0")/common.sh"
helpers facts
t=tmp/reader
mkdir -p $t
same() { # FILE name, command of Rust, command of Blood: both must succeed and print the same
    local a=0 b=0; $3 > "$t/$1.a" 2>&1 || a=$?; $4 > "$t/$1.b" 2>&1 || b=$?
    if [ "$a$b" = 00 ] && cmp -s "$t/$1.a" "$t/$1.b"; then echo "same       $2 ($(wc -l < "$t/$1.b") lines)"; else echo "DIFFERENT  $2: exit $a, $b"; fi
}
folder() { # the network in a test folder
    local n=$1 f=$NETS/$1 c=$t/copy/$1 k mean scale
    same "$n" "$n: layers" "$RUST/net $f/model.onnx" "out/shave-nn net $f/model.onnx"
    for k in 000 001 002; do same "$n" "$n: answer to picture $k" "$RUST/net $f/model.onnx $f/inputs/$k.f32" "out/shave-nn net $f/model.onnx $f/inputs/$k.f32"; done
    read -r mean scale < <(python3 -c 'import json, sys; m = json.load(open(sys.argv[1])); print(*(",".join(map(str, m[k])) for k in ("mean", "scale")))' "$f/meta.json")
    same "$n" "$n: checksums of weights, all tensors, softmax, network for bytes" "$HELP/facts net $f/model.onnx $f/inputs/000.f32 $mean $scale" "out/facts net $f/model.onnx $f/inputs/000.f32 $mean $scale"
    same "$n" "$n: ranges.txt as it is kept" "cat $f/ranges.txt" "out/shave-nn ranges $f"
}
measured() { # its pictures. The Rust program writes the ranges into the folder: give it a copy (it may stop afterwards, when the memory is too small)
    local n=$1 f=$NETS/$1 c=$t/copy/$1
    mkdir -p "$c/inputs"; cp "$f"/{model.onnx,meta.json,labels.csv} "$c/"; cp "$f"/inputs/00[0-3].f32 "$c/inputs/"; rm -f "$c/ranges.txt"
    "$RUST/model" "$c" 0 calibrate=4 keep > "$t/$n.log" 2>&1 || true
    same "$n.4" "$n: ranges measured with 4 pictures" "cat $c/ranges.txt" "out/shave-nn ranges $c 4"
}
score() { same "$1.6" "$1: folder, 6 pictures, score" "$HELP/facts folder $NETS/$1 6" "out/facts folder $NETS/$1 6"; }

# which pictures: 100 of them, the first 4 when nobody says how many, all of calibration/ when there is one
which() {
    local c=$t/which k
    rm -rf $c; mkdir -p $c/inputs; cp "$NETS"/digits/{model.onnx,meta.json,labels.csv} $c/; cp "$NETS"/digits/inputs/0[0-9][0-9].f32 $c/inputs/
    rust_ranges() { rm -f $c/ranges.txt; "$RUST/model" $c 0 ${1:-} keep > $t/which.log 2>&1 || true; cp $c/ranges.txt $t/ranges.rust; rm $c/ranges.txt; }
    rust_ranges calibrate=100; same which "digits: ranges measured with 100 pictures" "cat $t/ranges.rust" "out/shave-nn ranges $c 100"
    rust_ranges; same which "digits: ranges measured without a number" "cat $t/ranges.rust" "out/shave-nn ranges $c"
    mkdir -p $c/calibration; for k in 0 1 2 3 4 5 6; do cp "$NETS/digits/inputs/05$k.f32" "$c/calibration/00$k.f32"; done
    rust_ranges; same which "digits: ranges measured with the pictures in calibration/" "cat $t/ranges.rust" "out/shave-nn ranges $c"
    rm -r $c/calibration; cp "$NETS/digits/ranges.txt" $c/
    broken "no network" "rm model.onnx"
    broken "no meta.json" "rm meta.json"
    broken "no scale" "sed -i s/scale/stale/ meta.json"
    broken "a scale that is not a number" "sed -i 's/\"scale\": \[/\"scale\": [x/' meta.json"
    broken "ranges.txt out of order" "sed -i 2d ranges.txt"
    broken "other words in ranges.txt" "sed -i s/^sum/sun/ ranges.txt"
    broken "a short picture" "rm ranges.txt; truncate -s 100 inputs/002.f32"
    broken "a picture missing" "rm ranges.txt inputs/003.f32"
    broken "two scales for one colour" "sed -i 's/\"scale\": \[/\"scale\": [1, /' meta.json"
}
broken() { # what, command that breaks a copy of the folder: both programs must refuse it
    local a=0 b=0; rm -rf $t/broken; cp -r $t/which $t/broken; (cd $t/broken; eval "$2")
    "$RUST/model" $t/broken 0 > $t/broken.a 2>&1 || a=$?; out/shave-nn ranges $t/broken > $t/broken.b 2>&1 || b=$?
    case "$a$b" in
        11) echo "refused    folder with $1 | $(tail -1 $t/broken.a) | $(tail -1 $t/broken.b)" ;;
        01) echo "stricter   folder with $1: only the Blood program refuses | $(tail -1 $t/broken.b)" ;;
        *) echo "DIFFERENT  folder with $1 | rust $a $(tail -1 $t/broken.a) | blood $b $(tail -1 $t/broken.b)" ;;
    esac
}
random() {
    rm -rf $t/nets; python3 compare/networks.py $t/nets "${1:-60}" "${2:-1}"
    same texts "numbers read from text" "$HELP/facts parse $t/nets/texts.txt" "out/facts parse $t/nets/texts.txt"
    echo "in the random networks: $(sed -n 's/^net[^:]*: //p' $t/nets/networks.txt | sed 's/, /\n/g' | grep . | sort | uniq -c | sort -rn | sed -E 's/^ *([0-9]+) (.*)/\2 \1/' | paste -sd, | sed 's/,/, /g')"
    compare/networks.sh $t/nets || true
}
wrong() {
    python3 compare/wrong.py $t/wrong | tee $t/wrong.txt
    if grep -q 'off by\|instead of' $t/wrong.txt; then echo "DIFFERENT  a network of wrong.py is computed wrong"; fi
}
# each part writes into a file of its own; the slow ones first
parts=("score squeezenet11" "folder squeezenet11" "measured squeezenet11" "random ${1:-60} ${2:-1}" which wrong "folder person" "measured person" "score person" "folder digits" "measured digits" "score digits")
running=0
for k in "${!parts[@]}"; do
    if [ $running -ge "$JOBS" ]; then wait -n || true; running=$((running - 1)); fi
    ${parts[$k]} > "$t/part.$k" 2>&1 &
    running=$((running + 1))
done
wait
for k in "${!parts[@]}"; do cat "$t/part.$k"; done | tee $t/all
if grep -q 'DIFFERENT\|TRAP\|STOPS' $t/all; then echo "the reader: something differs"; exit 1; fi
echo "the reader: nothing differs"
