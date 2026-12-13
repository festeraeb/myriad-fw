#!/bin/bash
# xhcitrace.sh <mvcmd> : on the machine with the stick. Boot a test firmware with xHCI tracepoints on and print the host's view (command/transfer events, completion codes).
T=/sys/kernel/tracing
B=~/movidius-rust/target/release/movidius-rust
sudo systemctl stop movidius-daemon 2>/dev/null
P=/sys/bus/usb/devices/usb1/1-0:1.0/usb1-port4/disable; echo 1 | sudo tee $P >/dev/null; sleep 2; echo 0 | sudo tee $P >/dev/null; sleep 12
lsusb -d 03e7:2150 >/dev/null || { echo NOT-IN-ROM; exit 2; }
sudo sh -c "echo 0 > $T/tracing_on; echo > $T/trace; echo 1 > $T/events/xhci-hcd/xhci_handle_cmd_addr_dev/enable; echo 1 > $T/events/xhci-hcd/xhci_handle_event/enable; echo 1 > $T/events/xhci-hcd/xhci_queue_trb/enable; echo 1 > $T/events/xhci-hcd/xhci_handle_transfer/enable 2>/dev/null; echo 1 > $T/events/xhci-hcd/xhci_urb_giveback/enable; echo 1 > $T/tracing_on"
timeout 20 $B boot -f "$1" >/dev/null 2>&1
sleep ${2:-14}
sudo sh -c "echo 0 > $T/tracing_on"
sudo cat $T/trace | grep -v "^#" | cut -c1-230 | head -${3:-80}
sudo sh -c "echo 0 > $T/events/xhci-hcd/enable"
