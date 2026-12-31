# record.sh : the part of compare.sh that renews tests/rust: what the Rust tool sent, got back and printed, for `blood test`.
# Both tools play, so a recording is only made of what is the same in both.
out=$here/tests/rust
grep -E '^(stub|sled|probe|store|sum|add_blocks): ' rust/forms > "$out/programs.txt"
"$rust_nets" tiny rust
play "run a to d" -- run $files --power-on --until d
input=$out/lab.in
play "lab" -- lab $files --power-on
input=$work/rust/look.ppm
play "look" STANDIN_NETS=1 -- look $files "$work/rust/tiny.shvn" --power-on
"$rust_nets" note rust/tiny.shvn rust/parts.shvn parts 0.6
play "look, with the corners" STANDIN_NETS=1 -- look $files "$work/rust/parts.shvn" --power-on
finish
[ $bad = 0 ] || summary

pack() { zstd -q -19 -f "$1" -o "$out/$2.zst"; }
pack runs/001/rust/log run.log
pack runs/002/rust/log lab.log
pack runs/003/rust/log look.log
pack runs/004/rust/log parts.log
pack rust/tiny.shvn tiny.shvn
pack rust/parts.shvn parts.shvn
pack rust/look.ppm look.ppm
cat runs/001/rust/{out,err}.txt > "$out/run.txt"
cat runs/002/rust/{out,err}.txt > "$out/lab.txt"
# the clock of the tests stands still between two pictures
for t in out err; do
    for run in 3:look 4:parts; do sed -E 's/("ms":|^[0-9]+ pictures, )[0-9.]+/\10.00/' runs/00${run%:*}/rust/$t.txt > "$out/${run#*:}.$t.txt"; done
done
