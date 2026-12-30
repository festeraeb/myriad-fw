#!/bin/bash
# on_stick.sh LOGS IMAGE.. : all five stages on the stick with each LEON program, in turn, three times (ROUNDS=3), with the
# times of stage e. The logs go to the folder LOGS. It stops at the first run that fails: the stick may hang then.
#
# MYRIAD_FW=tree of myriad-fw, built (default: the one this folder lies in); OUT=out/top for images of the last 48 KB
# (default: out, for the others). STICK=command to put in front, the lock of a shared stick. ../local.env is read first.
set -euo pipefail
[ $# -ge 2 ] || { echo "usage: on_stick.sh LOGS IMAGE.." >&2; exit 64; }
LOGS=$1
shift
HERE=$(cd "$(dirname "$0")/.." && pwd)
[ ! -f "$HERE/local.env" ] || . "$HERE/local.env"
FW=${MYRIAD_FW:-$HERE/../..}/${OUT:-out}
STICK=${STICK-}
mkdir -p "$LOGS"
for round in $(seq "${ROUNDS:-3}"); do
    k=0
    for image in "$@"; do
        k=$((k + 1))
        log=$LOGS/round$round-image$k.log
        { date -u; sha256sum "$FW/shave12" "$FW/usbmon.mvcmd" "$image"; } > "$log"
        code=0
        ${STICK:+"$STICK"} "$FW/shave12" run "$FW/usbmon.mvcmd" "$image" --power-on >> "$log" 2>&1 || code=$?
        passed=$(grep -c '^STAGE .*PASS' "$log" || true)
        echo "round $round  $image ($(stat -c %s "$image") bytes): $passed of 5 stages pass, exit $code"
        grep -E '^  time |times as fast' "$log" || true
        [ "$code" = 0 ] && [ "$passed" = 5 ] || { tail -n 5 "$log"; exit 1; }
    done
done
