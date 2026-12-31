#!/bin/bash
# compare.sh : compares this tool with the Rust one, on everything that needs no stick. It needs the Rust tree (FW, default:
# the one this folder lies in) and what reference.sh made of it (tmp/bin); cargo (CARGO: how to call it), gcc,
# zstd, ffmpeg. JOBS: programs at the same time (6). Give all of it a limit of memory: systemd-run --user --scope -p MemoryMax=12G -p
# MemorySwapMax=0 compare/compare.sh. A tool that fills the memory stops the whole machine otherwise; it happened.
#   forms    every value of every field of every instruction form, the test programs, the random numbers
#   link, stream    the two LEON programs, object to boot stream, for both layouts of the memory
#   run, lab    all that goes over USB and all that is printed, against a stand-in for the stick: good runs, chips with
#               a fault, USB errors, spoiled replies, a stick that stops answering; again with the firmware of
#               `tools/build.sh top`. This shows that the tools behave the same, not that they work.
#   look, raw   the same with networks, and its parts one by one: see look.sh
# compare.sh record : renews tests/rust, the programs and the traffic of the Rust tool that `blood test` compares with.
# compare.sh speed [N] : what both tools need for a picture of 1920 x 1080 besides waiting for the stick, N rounds.
# compare.sh stick [ROUNDS] : all five stages and a network on the real stick, both tools in turn: what they send, what they
#               print, how long they take. STICK is a command that takes the stick's lock (default: none).
#               To try this without a stick: PRELOAD=.../stand-in.so STICK="env STANDIN=FOLDER STANDIN_NETS=1", never one alone.
set -u
here=$(cd "$(dirname "$0")/.." && pwd -P)
FW=$(cd "${FW:-$here/../..}" && pwd) || exit 1
PICTURES=$here/tmp/patterns
. "$here/compare/pictures.sh"
read -ra CARGO <<< "${CARGO:-cargo}"
export TMPDIR=$here/tmp CARGO_TARGET_DIR=$here/tmp/target CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}
bin=$here/tmp/bin
rust=$bin/shave12 blood=${BLOOD:-$here/out/shave12} work=$here/tmp/compare
mkdir -p "$work/rust" "$work/blood"
# the crates in this folder find the Rust tree by this name; Blood would not load a package with a link it can see
# cargo looks at the dates of the files only, and takes what it built from another tree for up to date
[ "$(readlink "$here/tmp/.fw")" = "$FW" ] || rm -rf "$here/tmp/target"
ln -sfn "$FW" "$here/tmp/.fw"
cd "$work" || exit 1
[ "$(cat "$bin/of" 2> /dev/null)" = "$(git -C "$FW" log --oneline -1)" ] || { echo "first: compare/reference.sh"; exit 1; }
bad=0
verdict() { # NAME FILE FILE
    if cmp -s "$2" "$3"; then echo "same       $1 ($(stat -c %s "$2") bytes)"; else echo "DIFFERENT  $1: $work/$2 $work/$3"; bad=$((bad + 1)); fi
}
summary() {
    [ $bad = 0 ] && echo "all the same" || echo "$bad comparisons differ"
    exit $bad
}

# Times are the only thing in the printed text that may differ, the addresses in the messages of ffmpeg, and two wordings the
# README names.
plain() {
    sed -E -e 's/^(  time .*): [0-9.-]+ ms (.*spread) [0-9.-]+/\1: # ms \2 #/' -e 's/^(  12 SHAVEs are) [0-9.infNa-]+/\1 #/' \
        -e 's#/dev/bus/usb/[0-9]*/[0-9]*#/dev/bus/usb/N/N#' -e 's/after [0-9.]+ s: /after # s: /' \
        -e 's/first wrong [^[]*\[/first wrong [/' \
        -e 's/"ms":[0-9.]+/"ms":#/' -e 's/^([0-9]+ pictures, )[0-9.]+ ms each/\1# ms each/' -e 's/^([0-9]+ pictures in )[0-9.]+ s$/\1# s/' -e 's/ @ 0x[0-9a-f]+\]/ @ #]/g' \
        -e '/^usage: shave12/,/^exit/{/^usage|^exit/!d; s/^usage.*/usage/}'
}
files="$bin/images/usbmon.mvcmd $bin/images/leon.bin"
make_pictures

make_rust() { (cd "$here/compare/$1" && nice "${CARGO[@]}" build --release --offline --quiet "${@:2}") || exit 1; }
make_blood() { (cd "$here" && nice blood build "$1" --release -o "$2") || exit 1; }
make_stand_ins() {
    # without the stand-in the tools would go for the real stick, so nothing goes on without it
    make_rust stand-in --features top
    cp "$CARGO_TARGET_DIR/release/libstand_in.so" stand-in-top.so || exit 1
    make_rust stand-in
    cp "$CARGO_TARGET_DIR/release/libstand_in.so" stand-in.so || exit 1
}

# A play: both tools do the same, each with its own stand-in for the stick, in the folders runs/N/rust and runs/N/blood.
# They read the file $input (`closed`: nothing is open there, `writing`: open for writing only), or what the function $feed writes; $reader gets what they print. Several plays go on at once;
# `finish` waits for them and compares.
stand_in=$work/stand-in.so only_blood=() input=/dev/null feed="" reader=cat plays=0
play() { # NAME [KNOB=VALUE..] -- ARGUMENTS
    local name=$1 knobs=() more t d
    shift
    while [ "$1" != -- ]; do knobs+=("$1"); shift; done
    shift
    plays=$((plays + 1))
    for t in rust blood; do
        d=$(printf '%s/runs/%03d/%s' "$work" $plays $t)
        mkdir -p "$d"
        echo "$name" > "$d/../name"
        : > "$d/log"
        more=()
        [ $t = blood ] && more=("${only_blood[@]}")
        while [ "$(jobs -rp | wc -l)" -ge "${JOBS:-6}" ]; do wait -n; done
        (
            cd "$d" || exit
            # KB: a tool that asks for more ends, not the machine
            ulimit -v 8000000
            [ -z "$feed" ] || { input=$d/fifo; mkfifo fifo; "$feed" > fifo 2> /dev/null & }
            case $input in closed) exec 0<&- ;; writing) exec 0> /dev/null ;; *) exec 0< "$input" ;; esac
            { LD_PRELOAD=$stand_in nice env STANDIN="$d" PATH="$work/path:$PATH" "${knobs[@]}" "${!t}" "$@" "${more[@]}" 2> err.txt
              echo "exit $?" >> err.txt; } | $reader > out.txt
        ) &
    done
}
# What a tool did: its standard output and error, how it called ffmpeg, what a real chip would have done wrong, and the
# pictures it kept.
told() { # FOLDER
    (cd "$1" && case $(cat ../name) in *raw,*) cksum < out.txt ;; *) cat out.txt ;; esac && cat err.txt && cat ffmpeg.txt faults 2> /dev/null; find saved -type f -exec cksum {} + 2> /dev/null | sort -k 3) | plain
}
# Is the last thing the stick heard the request to reset itself? Or did it hear nothing at all?
left_reset() { [ ! -s "$1" ] || [ "$(tail -c 6 "$1" | xxd -p)" = 530100000052 ]; } # LOG
finish() {
    local d name t open=0
    wait
    for d in runs/*; do
        name=$(cat "$d/name")
        for t in rust blood; do
            told "$d/$t" > "$d/$t/text"
            left_reset "$d/$t/log" || { echo "NO RESET   $name: $work/$d/$t/log"; open=$((open + 1)); }
        done
        verdict "$name, traffic" "$d/rust/log" "$d/blood/log"
        verdict "$name, text" "$d/rust/text" "$d/blood/text"
    done
    bad=$((bad + open))
    [ $open != 0 ] || echo "           the reset was the last request in all $plays plays, or nothing was sent"
}
# only what an earlier run of this script made
rm -rf "$work/runs"
mkdir -p "$work/path"
printf '#!/bin/bash\nprintf "%%s\\n" ffmpeg "$@" >> ffmpeg.txt\nexec %q "$@"\n' "$(command -v ffmpeg)" > "$work/path/ffmpeg"
chmod +x "$work/path/ffmpeg"

case "${1:-}" in
    speed | stick)
        # shellcheck source=times.sh
        . "$here/compare/times.sh"
        "$@"
        ;;
esac

make_stand_ins
make_rust rust-forms
make_rust rust-nets
make_blood shave12.compare.main tmp/blood-forms
make_blood shave12.compare_nets.main tmp/blood-nets
rust_nets=$CARGO_TARGET_DIR/release/rust-nets

"$CARGO_TARGET_DIR/release/rust-forms" > rust/forms
if [ "${1:-}" = record ]; then
    . "$here/compare/record.sh"
    summary
fi
"$here/tmp/blood-forms" > blood/forms
echo "           $(wc -l < rust/forms) lines of instructions, programs and random numbers"
verdict forms rust/forms blood/forms

# the objects of the monitor and of the LEON program, for both layouts
for f in "images/usbmon 70180000 .text" "images/leon 701E0000 .text.entry" "images/top/usbmon 70180000 .text" "images/top/leon 701FA000 .text.entry"; do
    read -r name address first <<< "$f"
    for t in rust blood; do
        "${!t}" link "$bin/$name.o" $address $first $t/object.bin > /dev/null
        "${!t}" stream $t/object.bin $address $t/object.mvcmd > /dev/null
    done
    for f in bin mvcmd; do verdict "$name.$f" rust/object.$f blood/object.$f; done
done
# images that go out in several transfers, and one that is too large for the length field of the old Rust tool
for n in 40000 70000; do
    head -c $n "$rust" > long.bin
    for t in rust blood; do "${!t}" stream long.bin 70180000 $t/long$n.mvcmd > /dev/null; done
    verdict "boot stream for $n bytes" rust/long$n.mvcmd blood/long$n.mvcmd
done
# a section larger than the chip: its size, and what its address has to be a multiple of
number=0
for bss in "4294967280 4" "4 2147483648" "2097153 1" "2090000 4"; do
    number=$((number + 1))
    # shellcheck disable=SC2086
    "$rust_nets" zeros "$bin/images/leon.o" zeros$number.o $bss
done
for t in rust blood; do "${!t}" run > /dev/null 2>&1; echo "exit $?" > $t/text; done
verdict "wrong arguments, exit code" rust/text blood/text

for n in $(seq $number); do play "link, zeros ${n}" -- link "$work/zeros$n.o" 701E0000 .text.entry out.bin; done
for n in 0 1 5 7 262140 262141 262144; do
    head -c $n "$rust" > image$n.bin
    play "stream, an image of $n bytes" -- stream "$work/image$n.bin" 70180000 out.bin
done
play "run" -- run $files --power-on
play "run --stay-powered" -- run $files --power-on --stay-powered
play "run --stay-powered without --power-on" -- run $files --stay-powered
play "run --stay-powered, a SHAVE hangs" STANDIN_DEFECT=hangs:9 -- run $files --power-on --stay-powered
play "run, long boot stream" -- run "$work/rust/long40000.mvcmd" "$bin/images/leon.bin" --power-on --until a
play "run without --power-on" -- run $files
play "run, stick runs our firmware" STANDIN_START=ours -- run $files --power-on --until a
play "run, stick runs the stock firmware" STANDIN_START=stock -- run $files --power-on --until a
for d in dead-island:0 other-store dead-island:7 hangs:9 bad-word:5; do
    play "run, $d" STANDIN_DEFECT=$d -- run $files --power-on
done
play "run, no answer after 100 requests" STANDIN_SILENT=100 -- run $files --power-on
play "run, no answer to the first request" STANDIN_SILENT=0 -- run $files --power-on
play "run, stick stays away after the reset" STANDIN_DEAD=1 -- run $files --power-on --until a
for n in 1 3; do
    play "run, $n requests for a reset get lost at the end" STANDIN_DEAF=$n -- run $files --power-on --until a
    play "run, stick runs our firmware, $n requests for a reset get lost" STANDIN_START=ours STANDIN_DEAF=$n -- run $files --power-on --until a
done
play "run, stick runs our firmware and never listens" STANDIN_START=ours STANDIN_DEAF=99 -- run $files --power-on
# what may be wrong with the two files of the firmware
read -r monitor leon <<< "$files"
head -c 20484 /dev/zero > long.bin
head -c 20480 long.bin > longest.bin
head -c 3773 "$leon" > odd.bin
play "run, the two files swapped" -- run "$leon" "$monitor"
play "run, the boot stream twice" -- run "$monitor" "$monitor"
for f in /dev/null long.bin longest.bin odd.bin; do play "run, LEON program is $f" -- run "$monitor" "$(realpath $f)" --until a; done
play "run, a name that is no text" -- run "$monitor" $'caf\xe9 "1"\t\\ü.bin'
reader=true
play "run, nobody reads" -- run $files --power-on --until b
reader=cat
# transfer 0 is the boot stream, 1 and 2 the echo; 40 falls into the register list of stage a
for e in 0:110 1:32 2:71 40:108 1000:19 5001:75; do
    play "run, transfer and error $e" STANDIN_ERROR=$e -- run $files --power-on
done
# these hit the answer to a copy, a word of a slice, the LEON program, a register dump, and stage d twice
for n in 100:3 200:5 400:9 400:10 1000:7 1500:14; do
    play "run, one reply in N spoiled $n" STANDIN_SPOIL=$n -- run $files --power-on
done
input=$here/tests/rust/lab.in
play "lab" -- lab $files --power-on
play "lab --stay-powered" -- lab $files --power-on --stay-powered
reader=true
play "lab, nobody reads" -- lab $files --power-on
reader=cat
for n in 20:4 20:5 20:11; do play "lab, one reply in N spoiled $n" STANDIN_SPOIL=$n -- lab $files --power-on; done
# the end of a session, 1 echo, then the LEON program, one SHAVE and nothing else: the last requests are an echo, a parameter, the
# halt and its answer. Nothing comes back from one of them, or it is spoiled, or the USB system fails.
input=/dev/null
play "lab, no line" -- lab $files --power-on
for n in 18 19 20 21 22 23 24; do play "lab, no line, no answer after $n requests" STANDIN_SILENT=$n -- lab $files --power-on; done
for n in $(seq 36 48); do play "lab, no line, transfer and error $n:71" STANDIN_ERROR=$n:71 -- lab $files --power-on; done
for n in 1 2 3 4 5 6 7 8; do play "lab, no line, one reply in 10 spoiled, seed $n" STANDIN_SPOIL=10:$n -- lab $files --power-on; done
# lines that come late: the stick hears an echo every 2 seconds
lines_late() { echo "p 70000000 1"; sleep 5; echo "p 70000000 2"; sleep 3; printf 'p 700'; sleep 2.5; printf '00000 3\n'; }
lines_never() { sleep 7; }
for feed in lines_late lines_never; do
    play "lab, $feed" -- lab $files --power-on
    play "lab, $feed, input does not wait" STANDIN_NONBLOCK=1 -- lab $files --power-on
done
feed=lines_never
for n in 20 21 22; do play "lab, $feed, no answer after $n requests" STANDIN_SILENT=$n -- lab $files --power-on; done
feed=""
# lines of 8 MB, with their end; the last one has none
long_line() { printf '#'; head -c $(($1 - 1)) /dev/zero | tr '\0' a; printf '%b' "$2"; }
line_1() { long_line 8388607 '\n'; echo "p 70000000 1"; }
line_2() { long_line 8388608 '\n'; echo "p 70000000 1"; }
line_3() { long_line 8388606 '\r\n'; echo "p 70000000 1"; }
line_4() { echo "p 70000000 1"; long_line 8388608 ''; }
line_5() { echo "p 70000000 1"; long_line 8388609 ''; }
for feed in line_1 line_2 line_3 line_4 line_5; do play "lab, long $feed" -- lab $files --power-on; done
feed=""
input=/dev/zero
play "lab, a line without an end" -- lab $files --power-on
input=$work
play "lab, input is a folder" -- lab $files --power-on
for input in closed writing; do play "lab, input is $input" -- lab $files --power-on; done

# one session for each: numbers and lines as nobody should write them
mkdir -p lines
number=0
while IFS= read -r line; do
    number=$((number + 1))
    printf "$line" > lines/$number
    input=$work/lines/$number
    play "lab, $line" -- lab $files --power-on
done << 'END'
s 4294967295\n
s 12\n
s +11\nx a 00\n
i 3 +ff\ni 3 FFFFFFFF\ni 3 0x0xff\ni 3 0x\n
i 3 1_0\n
i 3 0XFF\n
i 3 fffffffff\n
i 3 +\n
i 32 0\n
i 99999999999999999999 1\n
i -1 1\n
p 70000000 0\np fffffffc 1\np ffffff00 200\n
p 701fff00 4294967295\n
r 0 4294967295\n
r fffffffc 1\n
f fffffff0 4294967295 00000000\n
f 0 4 0011223344\n
f 0 4 \n
m fffffff0 00112233445566778899aabbccddeeff00112233\n
m 1 00112233\n
m 0 0011223\n
m 0 zz112233\n
m 0 +1112233\nm 0 AABBCCDD\np 70000000 1\nm 0 001122\n
m 0 é1122\n
w ffffffff 9\nx a 00\n
w 0 0\nx a 00\n
c fffffff0\nx a 00000000\n
c 3\nx a 00000000\n
x a \n
x a 0\n
o 70000000 12345678\np 70000000 2\no 80000000 1\n
v 31 000102030405060708090a0b0c0d0e0f\nv 32 00\n
v 32 000102030405060708090a0b0c0d0e0f\n
w 0 524289\n
# comment\n\n   \n#\n
\xc2\xa0p\xc2\xa070000000\xe3\x80\x801\n
p\x0b70000000\x0c1\np\x1c70000000\x1c1\n
p 70000000 1\r\np 70000000 1\r
p 70000000 1\n\xff\xfe\n
p 70000000 1\np \xe2\x82\n
p 70000000 1\nabc \xf0\x9f\x90 d\n
\xc3
#\n\n\r\n\rp 70000000 1\r\r\n
\xef\xbb\xbfp 70000000 1\n
p 70000000 1\x00\n
END
input=$here/tests/rust/lab.in
low=("$rust" "$files")
top() {
    rust=$bin/shave12-top stand_in=$work/stand-in-top.so only_blood=(--top)
    files="$bin/images/top/usbmon.mvcmd $bin/images/top/leon.bin"
}
low() { rust=${low[0]} files=${low[1]} stand_in=$work/stand-in.so only_blood=(); }
top
play "top: lab" -- lab $files --power-on
input=/dev/null
play "top: run" -- run $files --power-on
play "top: run, other-store" STANDIN_DEFECT=other-store -- run $files --power-on
low
. "$here/compare/look.sh"
finish
summary
