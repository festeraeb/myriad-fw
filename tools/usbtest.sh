#!/bin/bash
# usbtest.sh <mvcmd> : runs on the machine with the stick. Boots a test firmware, waits for it to hand the stick back, prints the kernel's USB lines for it.
B=~/movidius-rust/target/release/movidius-rust
sudo systemctl stop movidius-daemon 2>/dev/null
lsusb -d 03e7:2150 >/dev/null || { echo "NOT-IN-ROM"; exit 2; }
PORT0=/sys/bus/usb/devices/usb1/1-0:1.0/usb1-port4/disable; echo 1 | sudo tee $PORT0 >/dev/null; sleep 2; echo 0 | sudo tee $PORT0 >/dev/null; sleep 12; lsusb -d 03e7:2150 >/dev/null || { echo NOT-IN-ROM-AFTER-TOGGLE; exit 2; }
sudo dmesg -C 2>/dev/null; t0=$(date +%s.%N)
timeout 20 $B boot -f "$1" >/dev/null 2>&1
gone=0; end=$((SECONDS+120)); PORT=/sys/bus/usb/devices/usb1/1-0:1.0/usb1-port4/disable; dis=0; st=$SECONDS
while [ $SECONDS -lt $end ]; do
  if lsusb -d 03e7:2150 >/dev/null 2>&1; then [ $gone = 1 ] && break; else gone=1; fi; [ $dis = 0 ] && [ $((SECONDS-st)) -ge 35 ] && { echo 1 | sudo tee $PORT >/dev/null; dis=1; echo 'host port disabled to let the firmware idle out'; }
  [ $dis = 1 ] && [ $((SECONDS-st)) -ge 55 ] && { echo 0 | sudo tee $PORT >/dev/null; dis=2; }
  sleep 0.1; done
echo "back after $(echo "$(date +%s.%N) - $t0" | bc -l | cut -c1-6) s (from boot start)"
sudo dmesg | grep -E "usb 1-4|xhci" | grep -v -E "Product|Manufacturer|SerialNumber" | cut -c1-140
