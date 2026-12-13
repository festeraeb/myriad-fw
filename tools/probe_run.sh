#!/bin/bash
# probe_run.sh <mvcmd> : boot a probe and log when the stick's USB id changes (ms since upload end)
cd ~/movidius-rust; B=./target/release/movidius-rust; M=models
sudo systemctl stop movidius-daemon
st=$(lsusb | grep -oE "(03e7|1209):[0-9a-f]+" | head -1); echo "start state: ${st:-none}"
if [ "$st" = "03e7:f63b" ]; then $B run -g $M/squeezenet11.graph -i $M/dog.jpg --reset >/dev/null 2>&1; sleep 2; fi
lsusb | grep -oE "(03e7|1209):[0-9a-f]+" | head -1
( last=""; end=$((SECONDS+150)); while [ $SECONDS -lt $end ]; do cur=$(lsusb | grep -oE "(03e7|1209):[0-9a-f]+" | head -1); [ -z "$cur" ] && cur=none; if [ "$cur" != "$last" ]; then echo "$(date +%s.%N | cut -c1-14) $cur"; last=$cur; fi; sleep 0.05; done ) > /tmp/probe/watch.log 2>&1 &
W=$!; sleep 0.3
date +%s.%N | cut -c1-14 > /tmp/probe/t_start
timeout 20 $B boot -f "$1" 2>&1 | sed -E "s/\x1b\[[0-9;]*m//g" | grep -E "completed|enumerat|rror|Timeout|timed" | cut -c1-150
date +%s.%N | cut -c1-14 > /tmp/probe/t_bootcmd_end
wait $W
python3 - <<'P'
t0=None
import re
lines=open('/tmp/probe/watch.log').read().split('\n')
ts=float(open('/tmp/probe/t_start').read())
for l in lines:
    if l.strip(): t,s=l.split(); print("%+8.3f s  %s"%(float(t)-ts,s))
P
