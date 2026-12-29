#!/bin/bash
# shave12.sh : bring up the 12 SHAVEs of the Movidius stick on this machine, stage by stage, and stop at the first no.
#
#   tools/shave12.sh               reads the state; does all that needs no switching of power
#   tools/shave12.sh --power-on    may switch on the power islands of the SHAVEs (docs/USB_BRINGUP_SPEC.md section 16.3)
#   ... --until a..e               stop after that stage
#
# Builds what is missing, stops movidius-daemon for the test and starts it again, resets the chip at the end.
# Exit: 0 all stages passed, 1 a stage failed, 2 no stick or it did not come back, 64 wrong arguments.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

args=("$@")
while [ $# -gt 0 ]; do
    case "$1 ${2-}" in
        --power-on\ *) shift ;;
        --until\ [a-e]) shift 2 ;;
        *) sed -n '2,10s/^# \{0,1\}//p' tools/shave12.sh; exit 64 ;;
    esac
done

ids() { grep -lxE "$1" /sys/bus/usb/devices/*/idVendor 2>/dev/null | while read -r f; do echo "$(<"$f"):$(<"${f%Vendor}Product")"; done; }
stick() { { ids 03e7; ids 1209 | grep -x 1209:0001; } | head -1; }
say() { # a line on a message board, where BOARD_URL names one
    [ -n "${BOARD_URL:-}" ] || return 0
    curl -s -m 5 -o /dev/null -H 'Content-Type: application/json' "$BOARD_URL" \
        -d "{\"channel\":\"ops\",\"sender\":\"${BUZZ_NAME:-shave12}\",\"body\":\"$1\"}" || true
}

[ -n "$(stick)" ] || { echo "No Movidius stick on $(hostname). Nothing was started or stopped."; exit 2; }
if [ ! -x out/shave12 ] || [ ! -f out/leon.bin ] ||
    [ -n "$(find crates host fw/src usb tools/build.sh -newer out/leon.bin -type f -print -quit)" ]; then
    echo "building"
    tools/build.sh || exit 1
fi

daemon=no
if systemctl is-active -q movidius-daemon; then
    daemon=yes
    say "Movidius stick on $(hostname): SHAVE test starts, movidius-daemon stops for about a minute."
    trap 'sudo -n systemctl start movidius-daemon && say "Movidius stick on $(hostname): test over, movidius-daemon started again." || echo "COULD NOT START movidius-daemon AGAIN: sudo systemctl start movidius-daemon"' EXIT
    trap 'exit 1' INT TERM HUP
    sudo -n systemctl stop movidius-daemon || { echo "cannot stop movidius-daemon"; exit 1; }
    sleep 2
fi

log=out/run-$(date +%Y%m%d-%H%M%S).log
out/shave12 run out/usbmon.mvcmd out/leon.bin "${args[@]}" 2>&1 | tee "$log"
rc=${PIPESTATUS[0]}
echo "log: $PWD/$log"
if [ "$(stick)" != 03e7:2150 ]; then
    echo "The stick is not back in its boot ROM (now: $(stick)). Unplug it and plug it in again."
    [ "$rc" = 64 ] || rc=2
fi
exit "$rc"
