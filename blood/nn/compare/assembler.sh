#!/usr/bin/env bash
# assembler.sh : does the port of the assembler (asm, isa, f16, kernels) give the same bytes and say the same as the Rust
# crates? Run build.sh first.
#   kernels     every kernel file at 9 addresses through the commands: printed text and bytes. A kernel alone lacks the
#               label `next` of the driver, so it is taken with the driver in front, and alone to be refused
#   wrong       the lines of compare/wrong.txt
#   good, bad   random packets; packets with mistakes, random words, kernels with a character or a line changed
#   packets     random bytes, and the kernels from every byte on, whole and with one bit changed, read back
#   tables      the instruction table with one character changed
#   selections  kernels put together as a network needs them: size, labels, free memory, the 12 copies
#   floats      every 32-bit float to 16 bits; every 16-bit float back; 50 million sums and products
# It writes tests/kernels.sha256 anew, the checksums of the Rust bytes that `blood test` compares with.
. "$(dirname "$0")/common.sh"
helpers assembler
work=tmp/assembler rust=$HELP/assembler blood=out/assembler
mkdir -p $work/rust $work/blood
bad=0
different() { echo "DIFFERENT  $1"; bad=$((bad + 1)); }
$rust floats > $work/rust/floats & a=$!
$blood floats > $work/blood/floats & b=$!

: > $work/rust/kernels; : > $work/blood/kernels; : > $work/sums
for file in ../../kernels/*.shv; do
    name=$(basename "$file" .shv)
    if [ "$name" = 00-driver ]; then cp "$file" $work/whole.shv; else cat ../../kernels/00-driver.shv "$file" > $work/whole.shv; fi
    for address in 70000000 70020010 7017E000 70000001 7003FFF0 701F4000 0 1A2B3C48 FFFF0000; do
        echo "$name $address" | tee -a $work/rust/kernels >> $work/blood/kernels
        $HELP/asm $work/whole.shv 0x$address >> $work/rust/kernels
        $rust bytes $work/whole.shv $address $work/rust.bin
        out/shave-nn asm $work/whole.shv 0x$address $work/blood.bin >> $work/blood/kernels
        xxd -p $work/rust.bin >> $work/rust/kernels
        xxd -p $work/blood.bin >> $work/blood/kernels
        [ $address != 7017E000 ] || echo "$(sha256sum < $work/rust.bin | cut -d ' ' -f 1) ${name#*-}" >> $work/sums
        # alone: the same bytes, or the same words
        ($rust bytes "$file" $address $work/rust.bin 2>&1 && xxd -p $work/rust.bin) | sed 's/^Error: "\(.*\)"$/\1/' >> $work/rust/kernels || true
        (out/shave-nn asm "$file" $address $work/blood.bin 2>&1 > /dev/null && xxd -p $work/blood.bin) | sed 's/^Error: //' >> $work/blood/kernels || true
    done
done
cp $work/sums tests/kernels.sha256

$rust cases $work
cp compare/wrong.txt $work/wrong.txt
for what in wrong good bad packets tables selections; do
    mode=$what; case $what in good | bad) mode=text ;; esac
    $rust $mode $work/$what.txt > $work/rust/$what
    $blood $mode $work/$what.txt > $work/blood/$what
done
wait $a; wait $b
# Mistakes only the port refuses: a field outside the instruction (a Rust release build shifts by 77 as by 13), 0x twice
paste -d '\n' $work/{rust,blood}/tables | awk -v file=$work/stricter 'NR % 2 { r = $0; next } r != $0 && r ~ /forms/ && /(bits do not fit|word)$/ { n++; $0 = r } { print } END { print n + 0 > file }' > $work/tables.same
mv $work/tables.same $work/blood/tables
for what in kernels wrong good bad packets tables selections floats; do
    if cmp -s $work/{rust,blood}/$what; then echo "same       $what: $(wc -l < $work/blood/$what) lines, $(stat -c %s $work/blood/$what) bytes"
    else different "$what: diff $work/{rust,blood}/$what"; fi
done
echo "stricter   tables: $(cat $work/stricter) of $(wc -l < $work/blood/tables) are refused by the port only"
cmp -s $work/blood/wrong compare/wrong.txt || different "compare/wrong.txt says something else"
echo "refused by both: $(grep -c '^line' $work/blood/bad) of $(wc -l < $work/blood/bad) in bad, $(grep -c '^line' $work/blood/good) of $(wc -l < $work/blood/good) in good, $(grep -vc '^#' $work/blood/wrong) in wrong"
if [ $bad = 0 ]; then echo "the assembler: nothing differs"; else echo "the assembler: something differs"; exit 1; fi
