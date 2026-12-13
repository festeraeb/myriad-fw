#!/bin/bash
# timeit.sh <mvcmd> : runs on the machine with the stick. Boots the stream; prints seconds between the stick leaving the bus (our code starts)
# and returning as 03e7:2150 (chip reset + boot ROM enumerated).
B=~/movidius-rust/target/release/movidius-rust
sudo systemctl stop movidius-daemon 2>/dev/null
lsusb -d 03e7:2150 >/dev/null || { echo "NOT-IN-ROM"; exit 2; }
L=/tmp/probe/_watch.log; : > $L
( end=$((SECONDS+90)); last=1; while [ $SECONDS -lt $end ]; do
    if lsusb -d 03e7:2150 >/dev/null 2>&1; then cur=1; else cur=0; fi
    [ $cur != $last ] && { echo "$(date +%s.%N) $cur" >> $L; last=$cur; [ $cur = 1 ] && exit 0; }
    sleep 0.02; done ) &
W=$!
timeout 20 $B boot -f "$1" >/dev/null 2>&1
wait $W
python3 - <<'P'
r=[l.split() for l in open('/tmp/probe/_watch.log')]
g=[float(t) for t,s in r if s=='0']; b=[float(t) for t,s in r if s=='1']
print("%.3f"%(b[-1]-g[0]) if g and b else "TIMEOUT")
P
