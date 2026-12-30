# look.sh : the part of compare.sh for the commands `look` and `raw`. Networks run in the exact model of the SHAVEs, behind the same USB
# calls as everything else (STANDIN_NETS). Not one of them ran on the chip here.

# Its parts alone: 200 sizes of pictures scaled in three ways, 1000 answers read, 3000 networks with odd facts, 5000 streams of
# pictures with faults, corners of 2000 pictures, 3000 times some looks put together, 500 damaged files of networks, and files with every word before the programs replaced.
for part in scale found facts ppm corners join; do
    "$rust_nets" $part > rust/$part
    "$here/tmp/blood-nets" $part > blood/$part
    verdict "look, its part \"$part\"" rust/$part blood/$part
done
mkdir -p damaged
"$rust_nets" damage "$bin/digits.shvn" damaged 500
"$rust_nets" files "$bin"/*.shvn damaged/* > rust/files
"$here/tmp/blood-nets" files "$bin"/*.shvn damaged/* > blood/files
verdict "look, what is in the files of networks, 500 of them damaged" rust/files blood/files
for net in digits person; do
    "$rust_nets" words "$bin/$net.shvn" > rust/words
    "$here/tmp/blood-nets" words "$bin/$net.shvn" > blood/words
    verdict "look, $(wc -l < rust/words) files of $net with one other word" rust/words blood/words
done

# pictures of many sizes and kinds, a film, and what is no picture
mkdir -p pictures
mapfile -t from < <(ls "$PICTURES"/*.png)
sizes=(1x1.png 3x500.png 96x96.png 97x95.bmp 224x224.png 320x240.tiff 333x500.jpg 640x480.jpg 1024x768.png 1500x9.png 1920x1080.jpg 2000x1500.jpg)
for k in "${!sizes[@]}"; do ffmpeg -v error -y -i "${from[k]}" -s "${sizes[k]%.*}" "pictures/${sizes[k]}"; done
for s in 20000x1 1x20000; do ffmpeg -v error -y -i "${from[0]}" -s $s pictures/$s.png; done
ffmpeg -v error -y -i "${from[0]}" -pix_fmt gray -s 200x100 'pictures/a "grey" one, ü.png'
ffmpeg -v error -y -framerate 10 -pattern_type glob -i "$PICTURES/*.png" -frames:v 20 -s 320x240 -c:v mjpeg pictures/film.avi
ppm() { ffmpeg -v error -i "$1" -f image2pipe -c:v ppm -; }
for s in "${sizes[@]}"; do ppm "pictures/$s"; done > pictures/all.ppm
for s in "${sizes[@]:6}"; do ppm "pictures/$s"; done > pictures/second.ppm
ppm pictures/96x96.png > pictures/one.ppm
echo "no picture" > pictures/text.txt
mkdir -p pictures/folder pictures/no
cp pictures/text.txt pictures/no/ffmpeg
rm -f pictures/closed.png && cp pictures/96x96.png pictures/closed.png && chmod 000 pictures/closed.png

"$rust_nets" odd "$bin/digits.shvn" .
# 40 random pictures for `raw`, of the size that digits wants, and a broken one
"$rust_nets" noise 40 784 > pictures/raw
{ head -c 1568 pictures/raw; echo "too short"; } > pictures/raw-short
# in the place of ffmpeg: two pictures and then an end of its own
for end in "exit 0" "exit 3" "kill -9 \$\$" "exec >&-; sleep 1; exit 1" "printf 'P6 8 8 255 '; exit 4"; do
    d=pictures/${end//[^a-z0-9]/}
    mkdir -p "$d"
    printf '#!/bin/bash\nfor k in 1 2; do printf "P6 8 8 255\\n"; head -c 192 /dev/zero; done\n%s\n' "$end" > "$d/ffmpeg"
    chmod +x "$d/ffmpeg"
    ends+=("$d")
done
nets=(STANDIN_NETS=1)
all=("${sizes[@]/#/$work/pictures/}")
person=$bin/person.shvn digits=$bin/digits.shvn
play "look, person, 12 files" "${nets[@]}" -- look $files "$person" "${all[@]}" --power-on
input=$work/pictures/all.ppm
play "look, person, the same from standard input" "${nets[@]}" -- look $files "$person" --power-on
input=/dev/null
play "look, digits, a grey picture with an odd name" "${nets[@]}" -- look $files "$digits" "$work/pictures/a \"grey\" one, ü.png" --power-on
play "look, digits, the longest and the highest picture" "${nets[@]}" -- look $files "$digits" "$work"/pictures/{20000x1,1x20000}.png --power-on
play "look, digits, film" "${nets[@]}" -- look $files "$digits" "$work/pictures/film.avi" --power-on
play "look, digits, film with fps=2.5" "${nets[@]}" -- look $files "$digits" fps=2.5 "$work/pictures/film.avi" --power-on
# ffmpeg gives nothing of a single picture then
play "look, digits, a picture with fps=1" "${nets[@]}" -- look $files "$digits" "${all[2]}" fps=1 --power-on
# 16 bits for a colour: read from a file, refused in a stream
ffmpeg -v error -y -i "${from[0]}" -pix_fmt rgb48be -s 120x90 pictures/deep.png
ffmpeg -v error -y -i "${from[1]}" -pix_fmt rgb48le -s 120x90 pictures/deep.tiff
ffmpeg -v error -y -i "${from[2]}" -pix_fmt rgb48be -s 120x90 pictures/deep.ppm
ffmpeg -v error -y -i "${from[3]}" -pix_fmt gray16be -s 120x90 pictures/deep.pgm
ffmpeg -v error -y -i "${from[4]}" -pix_fmt monob -s 120x90 pictures/one-bit.pbm
ffmpeg -v error -y -i "${from[5]}" -pix_fmt rgba -s 120x90 pictures/glass.png
play "look, person, other depths of colour" "${nets[@]}" -- look $files "$person" "$work"/pictures/{deep.png,deep.tiff,deep.ppm,deep.pgm,one-bit.pbm,glass.png} --power-on
input=$work/pictures/deep.ppm
play "look, person, 16 bits from standard input" "${nets[@]}" -- look $files "$person" --power-on
input=/dev/null
play "look, a high strip in a very wide network" "${nets[@]}" -- look $files "$work/wide.shvn" "$work/pictures/1x20000.png" --power-on
play "look, person, --stay-powered" "${nets[@]}" -- look $files "$person" "${all[2]}" --power-on --stay-powered
play "look, person, save=" "${nets[@]}" -- look $files "$person" save=saved "${all[@]:1:5}" --power-on

# networks that look at the corners too: the small one of the tests, with other shares, and below those with many boxes
"$rust_nets" tiny .
for share in 0.6 0.35 9e-1 0.1; do "$rust_nets" note tiny.shvn parts$share.shvn parts $share; done
things=(1x1 2x1 1x2 3x3 97x1 1x97 9x14 41x23 32x24 333x251 640x480 1921x1081)
for s in "${things[@]}"; do "$rust_nets" things ${s/x/ } > pictures/things$s.ppm; done
seen=("${things[@]/#/$work/pictures/things}") seen=("${seen[@]/%/.ppm}")
cat "${seen[@]}" look.ppm > pictures/things.ppm
play "look, corners, share 0.6, 12 files with things" "${nets[@]}" -- look $files "$work/parts0.6.shvn" "${seen[@]}" --power-on
play "look, corners, share 0.6, 12 files" "${nets[@]}" -- look $files "$work/parts0.6.shvn" "${all[@]}" --power-on
play "look, corners, save=" "${nets[@]}" -- look $files "$work/parts0.6.shvn" save=saved "${seen[@]:6:5}" --power-on
play "look, corners, film" "${nets[@]}" -- look $files "$work/parts0.6.shvn" "$work/pictures/film.avi" --power-on
input=$work/pictures/things.ppm
for net in tiny parts0.6 parts0.35 parts9e-1 parts0.1; do play "look, corners, $net, 15 from standard input" "${nets[@]}" -- look $files "$work/$net.shvn" --power-on; done
input=$work/look.ppm
# somewhere in the first picture and its corners
for n in 74 77 80 85 90; do play "look, corners, no answer after $n requests" "${nets[@]}" STANDIN_SILENT=$n -- look $files "$work/parts0.6.shvn" --power-on; done
for n in 170:71 185:32 199:110; do play "look, corners, transfer and error $n" "${nets[@]}" STANDIN_ERROR=$n -- look $files "$work/parts0.6.shvn" --power-on; done
# a share that is none, and a network without boxes; `raw` does not care
for text in 1 0.05 "" "0.6 " half nan; do
    "$rust_nets" note tiny.shvn "wrong $text.shvn" parts "$text"
    play "look, corners, a share \"$text\"" "${nets[@]}" -- look $files "$work/wrong $text.shvn" --power-on
done
"$rust_nets" note "$digits" digits-parts.shvn parts 0.6
play "look, corners without boxes" "${nets[@]}" -- look $files "$work/digits-parts.shvn" --power-on
"$rust_nets" noise 3 2304 > pictures/raw-tiny
input=$work/pictures/raw-tiny
play "raw, corners" "${nets[@]}" -- raw $files "$work/parts0.6.shvn" --power-on
play "raw, corners, a share \"half\"" "${nets[@]}" -- raw $files "$work/wrong half.shvn" --power-on
input=$work/pictures/raw
play "raw, corners without boxes" "${nets[@]}" -- raw $files "$work/digits-parts.shvn" --power-on
input=/dev/null

top
"$rust_nets" boxes boxes.shvn 0.6 bars 114
"$rust_nets" boxes crop.shvn 0.6 crop 0.875
for net in boxes crop; do "$rust_nets" note $net.shvn $net-parts.shvn parts 0.6; done
play "top: look, corners, boxes, 12 files" "${nets[@]}" -- look $files "$work/boxes-parts.shvn" "${all[@]}" --power-on
play "top: look, corners, boxes in the middle of the picture, 12 files with things" "${nets[@]}" -- look $files "$work/crop-parts.shvn" "${seen[@]}" --power-on
play "top: look, squeezenet, --stay-powered" "${nets[@]}" -- look $files "$bin/squeezenet.shvn" "${all[2]}" --power-on --stay-powered
play "top: look, squeezenet, 6 files" "${nets[@]}" -- look $files "$bin/squeezenet.shvn" "${all[@]:0:6}" --power-on
input=$work/pictures/second.ppm
play "top: look, squeezenet, 6 others from standard input" "${nets[@]}" -- look $files "$bin/squeezenet.shvn" --power-on
input=/dev/null
play "top: look, boxes, save=" "${nets[@]}" -- look $files "$work/boxes.shvn" save=saved/ "${all[7]}" "${all[9]}" "${all[0]}" --power-on
play "top: look, boxes, 12 files" "${nets[@]}" -- look $files "$work/boxes.shvn" "${all[@]}" --power-on
play "top: look, boxes in the middle of the picture, 12 files" "${nets[@]}" -- look $files "$work/crop.shvn" "${all[@]}" --power-on
play "top: look, boxes, save=, a film with fps=1" "${nets[@]}" -- look $files "$work/boxes.shvn" save=saved/deep "$work/pictures/film.avi" fps=1 --power-on
low

# numbers that are none, one number alone, and what no picture has
for net in no-answer one-number two-colours rows-in-one-place; do
    play "look, $net" "${nets[@]}" -- look $files "$work/$net.shvn" "${all[4]}" "${all[9]}" --power-on
done
play "raw, no-answer" "${nets[@]}" -- raw $files "$work/no-answer.shvn" --power-on

# pictures as plain numbers
input=$work/pictures/raw
play "raw, digits, 40 pictures" "${nets[@]}" -- raw $files "$digits" --power-on
input=$work/pictures/raw-short
play "raw, digits, the last picture is cut off" "${nets[@]}" -- raw $files "$digits" --power-on
for n in $(seq 70 2 90); do play "raw, no answer after $n requests" "${nets[@]}" STANDIN_SILENT=$n -- raw $files "$digits" --power-on; done
play "raw, digits, --stay-powered" "${nets[@]}" -- raw $files "$digits" --power-on --stay-powered
play "raw, input does not wait" "${nets[@]}" STANDIN_NONBLOCK=1 -- raw $files "$digits" --power-on
# the program at the other end wants its answer, 40 bytes, before it sends the next picture
asks() {
    local n k
    for n in 1 2 3; do
        tail -c +$((784 * n + 1)) "$work/pictures/raw" | head -c 784
        for k in $(seq 600); do [ "$(stat -c %s out.txt)" -ge $((40 * n)) ] && break; sleep 0.1; done
        [ "$k" != 600 ] || echo "no answer to picture $n" >> faults
    done
}
raw_late() { head -c 784 "$work/pictures/raw"; sleep 5; tail -c +785 "$work/pictures/raw" | head -c 500; sleep 3; tail -c +1285 "$work/pictures/raw" | head -c 284; }
for feed in asks raw_late; do play "raw, feed $feed" "${nets[@]}" -- raw $files "$digits" --power-on; done
feed=""
for input in closed writing "$work"; do
    play "raw, input is $input" "${nets[@]}" -- raw $files "$digits" --power-on
    play "look, input is $input" "${nets[@]}" -- look $files "$digits" --power-on
done
feed=raw_late
play "raw, feed $feed, input does not wait" "${nets[@]}" STANDIN_NONBLOCK=1 -- raw $files "$digits" --power-on
for n in $(seq 71 2 87); do play "raw, feed $feed, no answer after $n requests" "${nets[@]}" STANDIN_SILENT=$n -- raw $files "$digits" --power-on; done
feed=""
input=/dev/null
play "raw, no picture" "${nets[@]}" -- raw $files "$digits" --power-on
play "raw, network is missing" "${nets[@]}" -- raw $files missing.shvn --power-on
play "raw, no network" "${nets[@]}" -- raw $files

# pictures that come late: the stick hears an echo every 2 seconds
late() { cat "$work/pictures/one.ppm"; sleep 5; cat "$work/pictures/one.ppm"; sleep 3; }
drops() { head -c 9000 "$work/pictures/one.ppm"; sleep 1.2; tail -c +9001 "$work/pictures/one.ppm" | head -c 9000; sleep 1.8; tail -c +18001 "$work/pictures/one.ppm"; }
never() { sleep 7; }
for feed in late drops never; do play "look, digits, pictures come $feed" "${nets[@]}" -- look $files "$digits" --power-on; done
feed=late
play "look, digits, pictures come late, input does not wait" "${nets[@]}" STANDIN_NONBLOCK=1 -- look $files "$digits" --power-on
feed=never
for n in $(seq 66 80); do play "look, pictures never come, no answer after $n requests" "${nets[@]}" STANDIN_SILENT=$n -- look $files "$digits" --power-on; done
feed=""

# what may be wrong with the files and the words
for d in "${ends[@]}"; do
    play "look, ffmpeg ends with ${d##*/}" "${nets[@]}" PATH="$work/$d:$PATH" -- look $files "$digits" first second --power-on
done
play "look, a file name that is no text" "${nets[@]}" -- look $files "$digits" $'caf\xe9.jpg' --power-on
play "look, firmware swapped" "${nets[@]}" -- look "$leon" "$monitor" "$digits" --power-on
for f in missing.png text.txt folder closed.png film.avi/x; do
    play "look, a picture, then $f" "${nets[@]}" -- look $files "$digits" "${all[2]}" "$work/pictures/$f" --power-on
done
# files that are too long or have no end
truncate -s 629145601 pictures/long
for f in "$work/pictures/long" /dev/zero; do
    play "look, the network is ${f##*/}" "${nets[@]}" -- look $files "$f" --power-on
    play "look, the boot stream is ${f##*/}" "${nets[@]}" -- look "$f" "$leon" "$digits" --power-on
    play "look, the LEON program is ${f##*/}" "${nets[@]}" -- look "$monitor" "$f" "$digits" --power-on
    play "stream, the image is ${f##*/}" -- stream "$f" 70180000 out.bin
done
# as long as it may be
truncate -s 629145600 pictures/longest
play "look, the network is as long as it may be" "${nets[@]}" -- look $files "$work/pictures/longest" --power-on
play "stream, the image is as long as it may be" -- stream "$work/pictures/longest" 70180000 out.bin
# files that are pipes, as the shell makes them for <(..): here standard input has a name. Opening it again waits for a writer,
# so the writer has to stay for a while
feed=network
network() { cat "$digits"; sleep 2; }
play "look, the network comes through a pipe" "${nets[@]}" -- look $files /dev/stdin "$work/pictures/one.ppm" --power-on
feed=object
object() { cat "$bin/images/leon.o"; sleep 2; }
play "link, the object comes through a pipe" -- link /dev/stdin 701E0000 .text.entry out.bin
feed=""
play "look, the network is nothing" "${nets[@]}" -- look $files /dev/stdin --power-on
play "link, the object is long" -- link "$work/pictures/long" 70180000 .text out.bin
for net in /dev/null "$work/pictures" "$work/pictures/closed.png"; do play "look, network is ${net##*/}" "${nets[@]}" -- look $files "$net" --power-on; done
play "look, the object in place of the LEON program" "${nets[@]}" -- look "$monitor" "$bin/images/leon.o" "$digits" --power-on
play "look, fps=0 is a file" "${nets[@]}" -- look $files "$digits" fps=0 --power-on
for n in inf NaN 1e1 +2 .5 2. 0x10 -1 30/1 "" "2 "; do play "look, fps=$n" "${nets[@]}" -- look $files "$digits" "fps=$n" "$work/pictures/film.avi" --power-on; done
play "look, two times fps= and save=" "${nets[@]}" -- look $files "$digits" fps=1 save=first fps=2 save=saved "$work/pictures/film.avi" --power-on
play "look, no network" "${nets[@]}" -- look $files
play "look, network is missing" "${nets[@]}" -- look $files missing.shvn --power-on
play "look, network is a picture" "${nets[@]}" -- look $files "${all[2]}" --power-on
play "look, network for the other layout" "${nets[@]}" -- look $files "$bin/squeezenet.shvn" --power-on
play "look, firmware is missing" "${nets[@]}" -- look missing.mvcmd missing.bin "$digits" --power-on
play "look, nothing on standard input" "${nets[@]}" -- look $files "$digits" --power-on
play "look, ffmpeg is missing" "${nets[@]}" PATH=/nowhere -- look $files "$digits" "${all[2]}" --power-on
play "look, ffmpeg is no program" "${nets[@]}" PATH="$work/pictures/no" -- look $files "$digits" "${all[2]}" --power-on
play "look, save= in a file" "${nets[@]}" -- look $files "$digits" "save=$work/pictures/text.txt/x" --power-on
play "look, save= is a file" "${nets[@]}" -- look $files "$digits" "save=$work/pictures/text.txt" --power-on
play "look, save= cannot be made" "${nets[@]}" -- look $files "$digits" save=/proc/none/x --power-on
play "look, save= cannot be written" "${nets[@]}" -- look $files "$digits" save=/proc "${all[2]}" --power-on
input=$work/pictures/all.ppm
for reader in true "head -n 2"; do play "look, digits, who reads is $reader" "${nets[@]}" -- look $files "$digits" --power-on; done
reader=cat
input=$work/pictures/one.ppm
play "look, the file is -" "${nets[@]}" -- look $files "$digits" - --power-on
play "look, save= without ffmpeg" "${nets[@]}" PATH=/nowhere -- look $files "$digits" save=saved --power-on
# streams that end or go wrong behind a good picture; the last one says 1.2 GB and has 5 bytes
number=0
for behind in 'P6\n96 96\n255\nabc' 'P5\n1 1\n255\na' 'P6\n1 1\n65535\nabcdef' 'P6\n20001 1\n255\n' 'P6\n0 1\n255\n' 'P6\n1' 'GIF89a and so on' 'P6 # 1 2' 'P6\n1 x\n255\n' \
    'P6\n20000 20000\n255\nabcde'; do
    number=$((number + 1))
    { cat pictures/one.ppm; printf "$behind"; } > pictures/bad$number.ppm
    input=$work/pictures/bad$number.ppm
    play "look, a picture, then ${behind//\\n/ }" "${nets[@]}" -- look $files "$digits" --power-on
done
input=$work/pictures/one.ppm

# what may be wrong with the stick. The islands of the SHAVEs are off in the other model only.
play "look, islands are off" -- look $files "$digits"
play "look, one island stays off" STANDIN_DEFECT=dead-island:3 -- look $files "$digits" --power-on
# Requests: 1 echo, 2 to 18 the LEON program, 43 to 61 the network, 62 to 80 the network read back, 81 the picture, 83 the run,
# 85 the answer. Transfers: 85 to 87 the first stream with its data and answer, 143 a part read back, 181 the picture.
for n in 0 17 30 50 70 80 82 84; do play "look, no answer after $n requests" "${nets[@]}" STANDIN_SILENT=$n -- look $files "$digits" --power-on; done
for e in 5:110 40:32 85:71 86:110 87:108 143:75 180:19 181:110 186:62 190:84; do
    play "look, transfer and error $e" "${nets[@]}" STANDIN_ERROR=$e -- look $files "$digits" --power-on
done
for n in $(seq 1 24); do
    play "look, one reply in 50 spoiled, seed $n" "${nets[@]}" STANDIN_SPOIL=50:$n -- look $files "$digits" --power-on
done
input=/dev/null

# Both whole tools with the 500 damaged networks. Standard input is empty, so a network that is accepted gets loaded, and then
# there is no picture.
damaged_run() { # NUMBER rust|blood TOOL
    mkdir -p "$work/damaged-runs/$2/$1" && cd "$work/damaged-runs/$2/$1" || exit
    : > log
    ulimit -v 8000000
    LD_PRELOAD=$stand_in nice env STANDIN="$PWD" STANDIN_NETS=1 /usr/bin/time -f %M -o memory "$3" look $files "$work/damaged/$1" --power-on \
        < /dev/null > text 2>&1
    echo "exit $?" >> text
}
damaged_verdict() {
    local n b d=damaged-runs loaded=0 early=0 late=0 different=0
    for n in $(ls damaged); do
        b=$d/blood/$n
        if ! cmp -s $d/rust/$n/log $b/log || ! cmp -s <(plain < $d/rust/$n/text) <(plain < $b/text); then
            echo "DIFFERENT  look, damaged network $work/$d/*/$n"
            different=$((different + 1))
        elif [ ! -s $b/log ] && grep -q '^exit 1$' $b/text; then
            early=$((early + 1))
        elif grep -q '^shave12: no picture$' $b/text; then
            loaded=$((loaded + 1))
        # parts that lie on each other, or a network for the other layout: seen when the firmware runs already
        elif grep -qE '^shave12: (memory at .* reads|this network needs the memory)' $b/text && grep -q '^chip reset' $b/text; then
            late=$((late + 1))
        else
            echo "WRONG      look, damaged network $work/$b: $(grep ^shave12 $b/text)"
            different=$((different + 1))
        fi
    done
    bad=$((bad + different))
    [ $different != 0 ] || echo "same       look, 500 damaged networks: $early refused with nothing sent, $late refused on the stick, $loaded loaded"
    echo "           largest memory of one of these runs: $(most rust) KB in Rust, $(most blood) KB in Blood"
}
most() { tail -qn 1 damaged-runs/"$1"/*/memory | sort -n | tail -1; }
wait
rm -rf damaged-runs
export work stand_in files
export -f damaged_run
for n in $(ls damaged); do printf '%s\n' "$n rust $rust" "$n blood $blood"; done | xargs -P "${JOBS:-6}" -L 1 bash -c 'damaged_run "$@"' _
damaged_verdict
