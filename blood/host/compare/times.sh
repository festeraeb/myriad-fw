# times.sh : the parts of compare.sh that measure: `speed` without a stick, `stick` with one.

# Milliseconds per picture that a tool spends between the USB calls, from the times the stand-in wrote for a run with
# pictures and for the same run with none (that one ends where the first picture would come).
outside() { # TIMES TIMES_OF_NONE PICTURES
    awk -v first="$(($(wc -l < "$2") - 1))" -v last="$(($(wc -l < "$1") - 1))" -v n="$3" \
        'NR > first && NR <= last { sum += $1 - end } { end = $2 } END { printf "%.2f\n", sum / n / 1e6 }' "$1"
}

speed() { # [ROUNDS]
    local n=20 k t round out
    make_stand_ins
    mapfile -t from < <(ls "$PICTURES"/*.png)
    for k in $(seq 0 $((n - 1))); do ffmpeg -v error -i "${from[k]}" -s 1920x1080 -f image2pipe -c:v ppm -; done > full.ppm
    run_tool() { # TOOL INPUT KNOB=VALUE..
        env LD_PRELOAD="$work/stand-in.so" STANDIN="$work/$1" "${@:3}" \
            "${!1}" look $files "$bin/person.shvn" --power-on < "$2" > $1/out.txt 2> $1/err.txt
    }
    # the answers of the stick, once from the model and then from its log: what is left is the work of the tool
    run_tool rust full.ppm STANDIN_NETS=1 && cp rust/log answers.log
    run_tool rust /dev/null STANDIN_NETS=1 STANDIN_TIMES="$work/none.txt"
    echo "$n pictures of 1920 x 1080 from standard input, network person; milliseconds per picture outside the USB calls"
    for round in $(seq "${1:-5}"); do
        out="round $round:"
        for t in rust blood; do
            run_tool $t full.ppm STANDIN_REPLAY="$work/answers.log" STANDIN_TIMES="$work/$t/times.txt" || bad=$((bad + 1))
            [ "$(grep -c '"picture"' $t/out.txt)" = $n ] || bad=$((bad + 1))
            out="$out  $t $(outside $t/times.txt none.txt $n)"
        done
        echo "$out"
    done
    plain < rust/out.txt > rust/text
    plain < blood/out.txt > blood/text
    verdict "what they printed" rust/text blood/text
    exit $bad
}

stick() { # [ROUNDS]
    local round t code job pictures
    STICK=${STICK-}
    mapfile -t pictures < <(ls "$PICTURES"/*.png | head -3)
    gcc -shared -fPIC -O2 "$here/compare/usblog.c" -o usblog.so || exit 1
    # the transfers to the stick; what comes back holds counters and differs from run to run
    sent='import sys
d = open(sys.argv[1], "rb").read(); at = 0
while at < len(d):
    end = at + 5 + int.from_bytes(d[at + 1:at + 5], "little")
    if d[at:at + 1] == b"S": sys.stdout.buffer.write(d[at:end])
    at = end'
    run_stick() { # TOOL ARGUMENTS
        : > $1/log
        $STICK /usr/bin/time -f %e -o $1/time env LD_PRELOAD="$work/usblog.so${PRELOAD:+ $PRELOAD}" USBLOG="$work/$1/log" \
            "${!1}" "${@:2}" --power-on < /dev/null > $1/all.txt 2>&1
        code=$?
        echo "round $round, $1, $2: exit $code, $(tail -1 $1/time) s"
        [ $code = 0 ] || { tail -2 $1/all.txt; bad=$((bad + 1)); }
        python3 -I -c "$sent" $1/log > $1/sent
        plain < $1/all.txt > $1/text
        cp $1/all.txt $1/$2$round.txt
    }
    for round in $(seq "${1:-3}"); do
        for job in "run $files" "look $files $bin/person.shvn ${pictures[*]}"; do
            for t in rust blood; do run_stick $t $job; done
            verdict "round $round, ${job%% *}, what is sent" rust/sent blood/sent
            verdict "round $round, ${job%% *}, text" rust/text blood/text
        done
    done
    [ $bad = 0 ] && echo "all the same, every run ended well" || echo "$bad runs or comparisons failed"
    exit $bad
}
