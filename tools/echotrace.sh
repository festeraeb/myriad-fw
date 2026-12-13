#!/bin/bash
# echotrace.sh <mvcmd> : on the machine with the stick. Like echotest.sh but with xHCI transfer tracepoints on for the bulk exchange.
T=/sys/kernel/tracing; B=~/movidius-rust/target/release/movidius-rust
sudo systemctl stop movidius-daemon 2>/dev/null
P=/sys/bus/usb/devices/usb1/1-0:1.0/usb1-port4/disable; echo 1 | sudo tee $P >/dev/null; sleep 2; echo 0 | sudo tee $P >/dev/null; sleep 12
lsusb -d 03e7:2150 >/dev/null || { echo NOT-IN-ROM; exit 2; }
timeout 20 $B boot -f "$1" >/dev/null 2>&1
for i in $(seq 1 60); do lsusb -d 1209:0001 >/dev/null 2>&1 && break; sleep 0.25; done
sleep 1.5
sudo sh -c "echo > $T/trace; echo 1 > $T/events/xhci-hcd/xhci_handle_event/enable; echo 1 > $T/events/xhci-hcd/xhci_queue_trb/enable; echo 1 > $T/tracing_on"
sudo python3 /tmp/probe/bulkecho.py 2>&1 | tail -3
sudo sh -c "echo 0 > $T/tracing_on; echo 0 > $T/events/xhci-hcd/enable"
sudo grep -E "BULK|slot [0-9]+ ep [0-9]+ type 'Transfer" $T/trace | grep -v "slot 1[0-9] \|intr" | cut -c30-200 | head -20
sudo grep -E "Transfer Event" $T/trace | cut -c30-200 | head -12
