#!/bin/bash
# echotest.sh <mvcmd> : on the machine with the stick. Boot the monitor, show lsusb -v, run bulkecho.py, wait for the stick to return to the ROM.
B=~/movidius-rust/target/release/movidius-rust
sudo systemctl stop movidius-daemon 2>/dev/null
P=/sys/bus/usb/devices/usb1/1-0:1.0/usb1-port4/disable; echo 1 | sudo tee $P >/dev/null; sleep 2; echo 0 | sudo tee $P >/dev/null; sleep 12
lsusb -d 03e7:2150 >/dev/null || { echo NOT-IN-ROM; exit 2; }
timeout 20 $B boot -f "$1" >/dev/null 2>&1
for i in $(seq 1 60); do lsusb -d 1209:0001 >/dev/null 2>&1 && break; sleep 0.25; done
sleep 1.5
lsusb -d 1209:0001
sudo lsusb -v -d 1209:0001 2>&1 | grep -E "idVendor|idProduct|bcdUSB|iManufacturer|iProduct|bNumConfigurations|bMaxPower|bEndpointAddress|wMaxPacketSize|bInterfaceClass|bmAttributes|Configuration Desc" | head -20
sudo python3 /tmp/probe/shaveprobe.py "${@:2}"
for i in $(seq 1 60); do lsusb -d 03e7:2150 >/dev/null 2>&1 && break; sleep 0.5; done
lsusb | grep -E "03e7|1209"
