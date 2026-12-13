#!/bin/bash
# modetest.sh <mvcmd> : on the machine with the stick. Boot, then sample xHCI port status + kernel log for ~14 s while the firmware holds its state.
B=~/movidius-rust/target/release/movidius-rust
sudo systemctl stop movidius-daemon 2>/dev/null
lsusb -d 03e7:2150 >/dev/null || { echo NOT-IN-ROM; exit 2; }
sudo dmesg -C; P=/sys/kernel/debug/usb/xhci/0000:00:14.0/ports/port04/portsc
timeout 20 $B boot -f "$1" >/dev/null 2>&1
for i in $(seq 1 150); do for p in $P; do v=$(sudo cat $p 2>/dev/null); echo "$i $(basename $(dirname $p)) $v"; done; sleep 0.1; done | awk '{k=$3" "$4" "$5" "$6" "$7" "$8" "$9" "$10; if(k!=l){print;l=k}}'
sudo dmesg | grep -E "usb 1-4|xhci|usb usb" | grep -v -E "Product|Manufact|Serial" | cut -c1-130
