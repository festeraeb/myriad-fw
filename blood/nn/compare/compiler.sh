#!/usr/bin/env bash
# compiler.sh [NETWORKS] : does the port of the compiler (plan, strips, compile, image) write the same files as the Rust
# program, byte for byte, and say the same where it cannot? Run build.sh first.
#   folders    the three test networks and the five with random weights, with many options, through both commands
#   options    words nobody can read, or that make no sense
#   random     NETWORKS networks nobody thought of (240), each with 10 sets of options: little memory, strips, 1-byte tensors
#   damaged    a file with every word of its head replaced, and cut off: refused with the same words, or read as the same
#   the chip   files made by the Blood program run in the Rust model of the chip: 40 random networks against the answers of
#              32-bit floats, and `shave12 look` at a picture
# same: the same bytes, or the same refusal. stricter: Blood refuses where Rust takes no notice of an option, panics, or
# writes a file nobody can read. clearer: both refuse, Rust without a reason. It writes tests/networks.txt anew: what Rust makes of four networks, for `blood test`.
if [ "${1:-}" = one ]; then # NUMBER FOLDER OPTIONS, called below for one line of the list
    n=$2 folder=$3; shift 3
    a=0 b=0
    "$RUST/model" "$folder" 0 "$@" save="tmp/compiler/$n.a.shvn" > "tmp/compiler/$n.a" 2>&1 || a=$?
    out/shave-nn compile "$folder" "tmp/compiler/$n.b.shvn" "$@" > "tmp/compiler/$n.b" 2>&1 || b=$?
    # the message without the quotes Rust prints around it, and without the number of the operating system
    said() { grep '^Error: ' "$1" | sed -E 's/^Error: "(.*)"$/Error: \1/; s/\\"/"/g; s/ \(os error [0-9]+\)$//'; }
    what="$(basename "$folder") $*"
    if [ $a$b = 00 ] && cmp -s tmp/compiler/$n.{a,b}.shvn; then echo "same       $what | $(stat -c %s "tmp/compiler/$n.b.shvn") bytes $(sha256sum < "tmp/compiler/$n.b.shvn" | cut -c 1-12)"
    elif [ $a$b = 11 ] && [ "$(said "tmp/compiler/$n.a")" = "$(said "tmp/compiler/$n.b")" ]; then echo "same       $what | $(said "tmp/compiler/$n.b")"
    elif [ $a$b = 1011 ]; then echo "stricter   $what | Rust: panics | Blood: $(said "tmp/compiler/$n.b")"
    elif [ $a$b = 01 ]; then echo "stricter   $what | Rust: writes a file | Blood: $(said "tmp/compiler/$n.b")"
    else echo "DIFFERENT  $what | rust $a $(tail -1 "tmp/compiler/$n.a" | cut -c 1-200) | blood $b $(tail -1 "tmp/compiler/$n.b" | cut -c 1-200)"; fi
    rm -f tmp/compiler/$n.{a,b,a.shvn,b.shvn}
    exit
fi
. "$(dirname "$0")/common.sh"
helpers compiler
t=tmp/compiler
mkdir -p $t/chip
rm -f $t/{rust,blood}.* $t/chip/*
jobs="nice -n 10 xargs -P $JOBS"
more=more=70180000,701f4000
{
    for f in "$NETS"/{digits,person,squeezenet11} "$LARGE"/*; do
        for o in "" $more timing "timing $more" "half $more" "calibrate=2 $more"; do echo "$f $o"; done
    done
    echo "$NETS/digits weights=3
        $NETS/digits strips=conv1,pool2,3 timing
        $NETS/digits strips=conv1,pool1,+4 bytes=pool2 half timing
        $NETS/digits bytes=pool2
        $NETS/digits bytes=pool1 bytes=pool2
        $NETS/digits more=70180000,70190000 more=701a0000,701b0000 weights=13
        $NETS/person weights=5 timing
        $NETS/person strips=conv1,conv3,5 strips=dw3,conv4,2
        $NETS/person strips=conv1,conv4,12 half weights=6 $more
        $NETS/person bytes=conv1
        $NETS/squeezenet11 strips=conv1,fire2_squeeze,10 strips=fire2_expand1x1,fire3_squeeze,3 strips=fire3_expand1x1,fire4_squeeze,3 bytes=pool3 bytes=pool5 $more
        $LARGE/mb050x5 strips=l01_conv3_16,l04_dw3_32,6 strips=l05_conv1_64,l07_conv1_64,4 weights=5
        $LARGE/mb050x5 strips=l01_conv3_16,l07_conv1_64,17
        $LARGE/mb100x2 strips=l01_conv3_32,l08_dw3_128,24 strips=l09_conv1_256,l12_dw3_256,4 timing $more"
    for o in half=1 weights weights= weights=+5 weights=x weights=-1 more=70180000 more=0x70180000,701f4000 more=70180000,701f4000,1 \
        more=170180000,701f4000 more=701f4000,70180000 more=70180001,701f4000 strips=conv1,pool1 strips=conv1,pool1,-1 strips=nobody,logits,2 \
        strips=conv1,nobody,2 strips=conv1,pool1,0 strips=pool1,conv1,2 strips=pool2,conv1,2 strips=conv1,pool1,99 bytes=nobody bytes=logits \
        bytes= calibrate= calibrate=x calibrate=0 calibrate=99999 other=3; do echo "$NETS/digits $o"; done
} | sed 's/^ *//; s/ *$//' | nl -w 3 -n rz | $jobs -L 1 "$0" one > $t/folders
sort -k2 $t/folders

count=${1:-240}
for who in rust blood; do
    program=out/compiler; [ $who = blood ] || program=$HELP/compiler
    # where the Rust program never ends its other answers are missing
    seq 0 $((count - 1)) | $jobs -I{} sh -c "timeout 20 $program networks {} \$(({} + 1)) > $t/$who.{} 2> /dev/null || true"
    seq 0 $((count - 1)) | sed "s|^|$t/$who.|" | xargs cat > $t/$who
done
# four with all kinds of layers that notice every mistake we tried in the costs and in the search for strips
[ "$count" -lt 109 ] || cat $t/rust.{9,14,26,108} > tests/networks.txt
# line by line. A panic of the Rust program is no answer: whatever Blood says there is counted as stricter, or as its own file
awk '
    /^network / { network = $2; line = 0 }
    { key = network " " ++line }
    NR == FNR { rust[key] = $0; next }
    { seen++ }
    !(key in rust) || rust[key] ~ /: PANIC$/ { if (/read back the same$/) own++; else stricter++; next }
    rust[key] == $0 { if (/^[0-9]+ [0-9]+: /) { if (/ bytes [0-9a-f]+, read back the same$/) files++; else refused++ } next }
    rust[key] ~ / read back / && rust[key] !~ /the same$/ && !/ read back / { unreadable++; next }
    # Rust ends this message without the reason (faults.py): the same words, and more behind them
    rust[key] ~ /: no strips help, $/ && index($0, rust[key]) == 1 && !/ read back / { clearer++; next }
    { print "DIFFERENT  " rust[key] "\n    Blood:  " $0 }
    END {
        printf "same       random networks: %d files, %d refused with the same words\n", files, refused
        printf "stricter   random networks: where the Rust program panics or never ends, Blood refuses %d times and writes %d files; %d files of Rust that nobody can read\n", stricter, own, unreadable
        printf "clearer    random networks: %d times Rust says only \"no strips help, \", Blood adds the reason\n", clearer
        if (seen < length(rust)) print "DIFFERENT  the Blood program stops: " length(rust) - seen " lines are missing"
    }' $t/rust $t/blood > $t/random
cat $t/random

out/shave-nn compile "$NETS/digits" $t/digits.shvn > /dev/null
$HELP/compiler damage $t/digits.shvn | sed -E 's/(invalid|incomplete) utf-8.*/the text of the network is not UTF-8/' > $t/rust.damage
out/compiler damage $t/digits.shvn > $t/blood.damage
if cmp -s $t/{rust,blood}.damage; then echo "same       $(wc -l < $t/blood.damage) damaged files: $(grep -c 'cut off\|damaged\|not ' $t/blood.damage) refused, the others read as the same"
else echo "DIFFERENT  damaged files: diff $t/{rust,blood}.damage"; fi | tee $t/damaged

# the last seven are networks for which the Rust compiler panics with some options
{ seq 0 32; echo 99 109 169 189 253 261 263; } | tr ' ' '\n' | $jobs -I{} sh -c "out/compiler files $t/chip {} \$(({} + 1)) && timeout 60 $HELP/compiler right $t/chip {} \$(({} + 1)) || echo 'WRONG network {}: a program stops'" > $t/right
grep WRONG $t/right || true
awk '!/WRONG/ { files += $1; own += $3; x = $(NF - 6) + 0; if (x > far) far = x } END { if (!files) print "WRONG: no files"; printf "the chip   %d files of random networks give the right answers in the model of the chip, %d of them where the Rust compiler panics; at most %s from the answers of 32-bit floats\n", files, own, far }' $t/right
look() { # PROGRAM NETWORK PICTURE OPTIONS
    out/shave-nn compile "$NETS/$2" "$t/$2.shvn" $4 > /dev/null
    echo "the chip   $2 $4: $(nice -n 10 "$RUST/$1" look model - "$t/$2.shvn" "$3" 2>&1 | tr '\n' ' ' | tr -s ' ' | cut -c 1-300)"
}
look shave12 person "$NETS/dl/dog.jpg" "" &
look shave12-top squeezenet11 "$NETS/dl/dog.jpg" $more &
wait
if grep -q 'DIFFERENT\|WRONG' $t/folders $t/random $t/damaged $t/right; then echo "the compiler: something differs"; exit 1; fi
echo "the compiler: nothing differs"
