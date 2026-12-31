# USB bring-up spec for the Myriad 2 (MA2450) device controller

Written 2026-10-31 in our own words. Sources: the Synopsys DWC_usb3 programming model as implemented in the
public Linux driver (drivers/usb/dwc3: core.c, core.h, gadget.c, ep0.c), the USB 2.0 specification, and our own
measurements on the stick. Every value is listed with what it does and where we measured it. The sections are in the
order the work went, dead ends included: sections 5 to 13 chase a transmit fault that section 14 shows was a bug in
our own endpoint code.

## 1. What is on the chip

* A Synopsys DWC_usb3 controller at 0x1200C000 (the core registers start at +0, so GCTL is 0x1200C110, DCFG 0x1200C700).
  Only the USB 2.0 PHY is wired on this part, so the device runs at high speed (480 Mb/s) at best.
* A small PHY wrapper at 0x20E20000 around the on-chip USB 2.0 PHY: reset/enable control, PLL and bias settings,
  and a "control port" at 0x20E20040 for fine PHY settings (see section 6, deliberately not used by us yet).
* The USB PHY needs a 20 MHz clock. The chip's clock block (CPR, 0x10F00000) provides it as aux clock 15 (config word
  at 0x10F00070 + 4n, enable bit n in 0x10F000F0), derived from PLL0.

## 2. Order of bring-up (and why)

1. Clocks: system clock stable (PLL0), device clock enables set, aux clock 15 running at exactly 20 MHz. Reason: the
   core's suspend clock and the PHY reference both derive from it; a wrong rate gives a PHY that locks to nothing.
2. PHY wrapper: hold in reset, program PLL/bias words, release reset, set enable. Reason: the wrapper is the power and
   reset gate of the PHY; without release, no UTMI clock reaches the core and endpoint commands never finish.
3. Core soft reset (DCTL.CSFTRST, bit 30 of DCTL 0x704, self clearing). Reason: put every core register and the
   endpoint state machines in the documented state before configuring.
4. GUSB2PHYCFG (0x200): clear SUSPENDUSB20 (bit 6) and ENBLSLPM (bit 8)... plus PHYIF/USBTRDTIM to match the UTMI width;
   GUSB3PIPECTL (0x2C0): clear suspend. Reason: the core soft reset re-asserts PHY suspend, and a suspended PHY neither
   receives nor transmits.
5. GCTL (0x110): PRTCAPDIR (bits 13:12) = 2 (device). GSBUSCFG0 (0x100): INCR burst types for AHB/AXI master.
6. Event buffer: GEVNTADRLO/HI, GEVNTSIZ (bit 31 = interrupt mask), GEVNTCOUNT cleared.
7. DCFG (0x700): speed field and device address 0; DEVTEN (0x708): disconnect, reset, connect-done events.
8. Endpoint configuration through the DEPCMD registers (DEPCMD at 0x1200C000 + 0x800 + 0x10 * physical endpoint,
   fields: PARAM1 +0, PARAM0 +4... see core.h): DEPSTARTCFG, DEPCFG for each endpoint, DEPXFERCFG.
9. DALEPENA (0x720) enables the endpoints; queue a SETUP TRB on ep0 OUT; DCTL.RUN_STOP (bit 31) last.


## 3. Register meanings used (public: Linux dwc3 core.h; our reading in brackets)

| Register | Field | Meaning | Our setting |
|---|---|---|---|
| GCTL 0x110 | PRTCAPDIR 13:12 | 1 host, 2 device | 2 |
| GCTL | PWRDNSCALE 31:19 | divides the suspend clock to a ~16 kHz power-down timebase; wrong value makes suspend/resume timers wrong | see findings |
| GCTL | U2EXIT_LFPS bit 2, U2RSTECN bit 16 | USB 3 only / reset-on-connect handling | left at reset value |
| GUCTL 0x12C | REFCLKPER 31:22 | period of the core reference clock in ns; the core derives frame and inter-packet timers from it | see findings |
| GUSB2PHYCFG 0x200 | PHYSOFTRST bit 31 | held during core reset, released afterwards | cleared |
| | SUSPENDUSB20 bit 6 | lets the core suspend the PHY; the core reset sets it, it has to be cleared | cleared |
| | PHYIF bit 3 | 0 = 8-bit UTMI, 1 = 16-bit | follows the wrapper |
| | USBTRDTIM 13:10 | UTMI turnaround time in PHY clocks (9 for 8-bit at 60 MHz, 5 for 16-bit at 30 MHz): how long the core waits after a received packet before it starts to answer; too short and the answer is lost | match PHYIF |
| GTXFIFOSIZn 0x300+4n | | per-IN-FIFO RAM start/depth, set at reset to the synthesis defaults | read, see findings |
| DCFG 0x700 | DEVSPD 2:0, DEVADDR 9:3, NUMP 21:17 | speed, device address, receive packet buffers | 0 / 0 / left |
| DCTL 0x704 | CSFTRST 30, RUN_STOP 31 | soft reset, connect to the bus | as in section 2 |

## 4. Measurements on the stick (method: tools/rdreg.py and tools/rdinit.py)

Reading a register without any way to transmit: the firmware loads the register, takes one nibble, and delays its
own chip reset by (nibble + 1) units; the host measures the time from the stick leaving the bus until it is back as
03e7:2150. Eight runs per register. Calibrated against a known word in CMX (0x70180000). Raw logs:
logs/ (kept outside this repository): rom_state_regs.txt (values as the boot ROM leaves them when our code gets control)
and after_init_regs.txt (values after our init, before run).

Boot ROM state at entry to our code (the PHY has already been dropped off the bus at this point, the host sees a
disconnect when the stream starts to execute):

| Register | Value | Reading |
|---|---|---|
| 0x20E20000 | 0x80000140 | PHY wrapper enable word: bit 31 set, bit 8 and bit 6 set |
| 0x20E20004 | 0x80040000 | wrapper control: reset-hold pattern (bit 18) |
| 0x20E20008 | 0x00002008 | |
| 0x20E2000C | 0x0c56edc0 | PHY settings word 1 (same value our init writes) |
| 0x20E20018 | 0x00000001 | |
| GTXFIFOSIZ0..2 | 0x00000022, 0x00220100, 0x01680146 | FIFO RAM layout (fields are start/depth halves) |
| GRXFIFOSIZ0 | 0x00000144 | |
| GCTL | 0x13892004 | PRTCAPDIR=2, PWRDNSCALE=0x271, bits 2 and 16 set |
| GUCTL | 0x02008010 | REFCLKPER = 8 |
| GUSB2PHYCFG | 0x40102400 | PHYIF 0 (8-bit), USBTRDTIM 9, SUSPENDUSB20 clear |
| GUSB3PIPECTL | 0x010c0002 | |
| DCFG | 0x00040080 | speed field 0 (high speed), NUMP 2 |
| GTXFIFOSIZ0..2, GRXFIFOSIZ0, GCTL, GUCTL, GUSB2PHYCFG after our own init | identical to the values above | the core soft reset returns them to the synthesis defaults, which equal what the ROM state shows. So none of these registers is something the ROM or the stock firmware tunes; nothing to add there. |

## 5. Experiments on the transmit failure (all on the stick, 2026-10-31)

Baseline (usb/usbmon.s as committed): the host logs `new high-speed USB device`, then `Device not responding to setup
address` twice, then `device not accepting address N, error -71`, repeated. The device answers the bus reset (the
chirp is driven, so the PHY's line-state control works), the core receives and decodes the SETUP packet, but no
handshake or data ever reaches the host.

| Variant | Result |
|---|---|
| 100 ms settle after the core reset (Linux does this around PHY soft reset), -DPHY_SETTLE | same failure |
| boot-ROM clocks untouched (no PLL0 change, no aux clocks), -DNO_CLK | same failure |
| UTMI width 8 / 16 with matching USBTRDTIM (earlier) | same failure |

Everything the core registers and the endpoint machinery need is accounted for: FIFOs, GCTL, GUCTL, PHYCFG are at their
synthesis defaults. What is left is on the PHY side of the wrapper: the data transmit path of the PHY looked
silent although its receive path and its line-state (chirp) drive work. The wrapper has a control port at
0x20E20040 for per-PHY analog settings (transmit drive and termination are the kind of thing such ports hold). We did
not write to it. A way forward: public documentation of the PHY (vendor and revision unknown so far; the register at
0x20E20024 and the port at 0x20E20040 suggest a serial test-interface), or a measurement of the PHY's own power-on
defaults through reads of the port.

## 6. Public description of a Synopsys PHY CR (control register) port

Source: Linux drivers/phy/qualcomm/phy-qcom-ipq806x-usb.c (mainline, fetched 2026-10-31; line numbers of that copy).
That driver reaches the registers inside a Synopsys USB 3 SS PHY through a "CR protocol" block with one 32-bit
register per step (lines 40-45, 110-113):

| Offset | Name | Role |
|---|---|---|
| 0x0c | DATA_IN | value to present: the register address first, then the data |
| 0x10 | DATA_OUT | value read back |
| 0x14 | CAP_ADDR | write 1: latch DATA_IN as the CR address; hardware clears the bit when done |
| 0x18 | CAP_DATA | write 1: latch DATA_IN as the data |
| 0x1c | READ | write 1: perform the read; clears when done |
| 0x20 | WRITE | write 1: perform the write; clears when done |

Write (usb_ss_write_phycreg, lines 171-199): DATA_IN=address; CAP_ADDR=1; poll CAP_ADDR until 0 (wait_for_latch,
lines 162-167, 40 us step, 100 us timeout); DATA_IN=value; CAP_DATA=1; poll; WRITE=1; poll.
Read (usb_ss_read_phycreg, lines 210-247): DATA_IN=address; CAP_ADDR=1; poll; READ=1; poll; throwaway read of
DATA_OUT (documented hardware bug: the first read can be wrong); READ=1; poll; value = DATA_OUT.
So the ack is "request bit self-clears". The write acknowledgement is the same handshake, no separate status.

Caveat for us: this is the SS PHY's CR in a different SoC, as separate registers. The Myriad wrapper has its own
layout: 0x0c/0x10/0x14 hold settings words (0x0c56edc0 etc., the values our init writes), so the Qualcomm map
cannot be laid over it. Whether 0x20E20040 is a one-register serial/CR style port is a hypothesis to be tested by
reading it (idle value, whether any bit changes). A web search for a public description of the Myriad 2 wrapper found
nothing (2026-10-31). Reads: logs/ (kept outside this repository): cr_and_params_regs.txt.

## 7. Round 2 measurements (2026-10-31, reads only plus core-side variants)

* 0x20E20040 reads 0x031e0000 as the boot ROM leaves it, 0x031c0000 after our PHY init, and a nibble-4 value of 1 (bit 16 set,
  bit 17 clear) when the wrapper init is skipped. Bit 16 is clear (idle) in both normal states. Bit 17 is set only in the
  untouched/reset state and cleared by releasing the wrapper reset, so it looks like a "PHY in reset / not ready" status, and it
  is clear in our state: our init does bring the PHY out of reset. 0x20E20024 reads 0 in both states. The port shows no
  sign of being stuck busy. The Qualcomm CR layout (section 6) does not map onto it; its register offsets are different.
  (Logs: logs/ (kept outside this repository): cr_and_params_regs.txt.) No CR register contents were read or written.
* DSTS at connect-done = 0 (high speed, core and host agree), so the core is not in a full-speed mode mismatch.
  (Reads taken at event time need the event offset subtracted; calibrated against a CMX constant, step 0.667 s.)
* No second SETUP packet arrives after the unanswered first one (test build SECOND_SETUP; the run ends at the idle timeout).
* Writing the wrapper control word 0x20E20000 as the ROM state shows it (0x80000140 instead of 0x80000040): same failure.
* GHWPARAMS reads were not completed (the batch was stopped to run the above).
* Step 3 (CR writes) not attempted: nothing in the public sources describes this wrapper's port, so there is no
  write we can explain. Candidates remain public datasheet for the PHY.

## 8. Round 3: hardware parameters and USB 2.0 test modes (2026-10-31)

Hardware parameter registers (read after our init; GHWPARAMS5-7 and GFLADJ not read, batch stopped to free the stick;
log logs/ (kept outside this repository): ghwparams.txt): GHWPARAMS0 = 0x20808002 (mode field 2 = dual-role), GHWPARAMS1 = 0x01e0c93b,
GHWPARAMS2 = 0x12345678 (the databook's placeholder value), GHWPARAMS3 = 0x04108085 (HSPHY_IFC bits 3:2 = 1: UTMI+ only, no ULPI;
8 endpoints, 4 IN), GHWPARAMS4 = 0x43a22004. So the hardware has a UTMI+ high-speed PHY interface, which agrees with
GUSB2PHYCFG (ULPI/UTMI select bit 4 = 0, PHYIF 0 = 8-bit, USBTRDTIM 9). No inconsistency there.

Test modes (USB 2.0 section 7.1.20; Linux dwc3_gadget_set_test_mode writes DCTL.TSTCTL, bits 4:1, keeping RUN_STOP):
firmware sets the mode at connect-done (build -DTEST_MODE=n) and holds it; host side: dmesg and the xHCI port status
(host debugfs /sys/kernel/debug/usb/xhci/0000:00:14.0/ports/port04/portsc, sampled every 0.1 s).

| Mode | Host log |
|---|---|
| none (normal) | `new high-speed USB device`, then `Device not responding to setup address` x2, `device not accepting address, error -71` |
| 1 Test_J, 2 Test_K, 4 Test_Packet | `new high-speed USB device` and then silence for the whole window (no error lines) |
| 3 Test_SE0_NAK | `device descriptor read/64, error -110` then `error -71`: a different failure, reproduced twice |

Reading: the xHCI port status only showed connect, reset, enabled (Speed=3 high, U0) in all runs; line state is not visible.
The mode-3 result is the interesting one: in SE0_NAK the core answers every IN token with NAK, and the host's behaviour
changes from "no answer to the address command" to "timeouts on descriptor read", i.e. the host did get handshakes.
That is evidence that the transmit path can drive the bus when the core makes its response itself, so a missing analog
transmit setting is a less likely cause than first thought. Open: why the normal-mode ACK to a received SETUP is not
seen by the host although the SETUP data is received and written into memory (possibilities that can be tested on core
side: SETUP buffer/TRB handling that makes the core NYET/not ACK, receive FIFO allocation, GSBUSCFG settings).

## 9. Round 4: core-side comparison with Linux ep0.c/gadget.c, event log

Checked against Linux (drivers/usb/dwc3 core.h, ep0.c, gadget.c) and found matching: DEPCMD register order (PAR2 +0, PAR1 +4,
PAR0 +8, CMD +12); command numbers (DEPCFG 1, DEPXFERCFG 2, SETSTALL 4, CLEARSTALL 5, STARTXFER 6, STARTCFG 9); DEPCFG for ep0 (type
control, max packet 64 << 3, XferComplete + XferNotReady enables (wrong for the IN side, see section 14, bug 2), endpoint number in bits
31:25 of param1, modify action at connect-done); TRB layout and control words (HWO 0, LST 1, ISP_IMI 10, IOC 11, TRBCTL 9:4: setup 2, status2 3, status3 4, data 5);
setup TRB length 8; data stage started immediately after SETUP (Linux relies on "a data transfer already in the controller's
cache" and ignores the first XferNotReady(data)); status type 2 for no-data requests, 3 after a data stage; device event decode
(type in bits 11:8: 0 disconnect, 1 reset, 2 connect-done) and endpoint event decode (endpoint bits 5:1, type 9:6, status 15:12,
type 3 = XferNotReady, 1 = XferComplete). Run/stop is written last, after the endpoints are configured and the first SETUP TRB
is started, as in Linux.

Core registers read after our init: GSBUSCFG0 = 0xe (what we write), GSBUSCFG1 = 0x300 (default), GTXTHRCFG = 0x24080000 and
GRXTHRCFG = 0x24400000 (defaults: packet-count thresholds enabled, 4 packets), GFLADJ = 0. GHWPARAMS5-7 still unread.

One change per test, all with the same failure signature in the host log (`Device not responding to setup address` x2, `error -71`):
GSBUSCFG0 = 0, GSBUSCFG0 = 1 (undefined-length INCR), DCTL written read-modify-write instead of whole (keeps the HIRD/NYET
fields), GTXTHRCFG = 0, GRXTHRCFG = 0.

Event log after the first SETUP (read back through the timing channel from inside the event handler, with a calibration
constant in the image; resolution is about +-1 level, readings tend to come out 1 low): event 1 is an XferNotReady on ep0
(OUT) with status 0 or the control-data status, event 2 an XferNotReady on ep0 with the control-data status, and there is
no event 3 until the idle timeout. There is never an XferComplete for the IN data TRB; the TRB still reads back with HWO set
and its original size at the time of event 2 (readings imprecise). So the core never consumed our data-stage TRB. The first
SETUP is a GET_DESCRIPTOR for a device descriptor with wLength 64.

What this says: the setup is received (so receive and the event path work), but the IN transfer started right afterwards never
moves, even with FIFOs, thresholds, bus configuration and ep0 configuration all matching Linux. Untested candidates: the
transmit data DMA read from CMX (the receive side writes CMX fine; a read through a different CMX alias or from another RAM
would show it), the start-transfer command's resource index handling (Linux reads it back and uses UPDATETRANSFER),
and a missing TX-FIFO "flush" (GDBGFIFOSPACE / DCTL initial TX FIFO flush through DEPCMD / GCTL), and an unread
GHWPARAMS5-7 detail. Caveat on method: after the stick has been through an enumeration attempt, the host takes ~10 s to
re-detect the reset ROM device, so only reports fired early in the run (inside the first second) are timing-reliable.

## 10. Round 5: TX buffer and command tests

* Item 1 was already the case: usbmon copies the descriptor with the LEON into D+0x200 (0x701C0200, 64-byte aligned, the same CMX
  region where the SETUP buffer at D+0x100 and the TRBs live), and the IN TRB points there, not at the code image. D-cache is off:
  cache control 0x10003 sets only the I-cache (bits 1:0) and instruction burst fetch; D-cache bits 3:2 are clear.
* One change per test, each with the same host failure (`Device not responding to setup address` x2, `error -71`):
  IN buffers through the 0x78xxxxxx alias (-DALIAS_BUF); read back the StartTransfer resource index and issue UPDATETRANSFER
  (-DUPDX); DGCMD all-FIFO flush after the core reset (-DFIFO_FLUSH); all three together.
* GHWPARAMS5 = 0x02142088, GHWPARAMS6 = 0x05a3c020, GHWPARAMS7 = 0x024403f4 (RAM1 depth 0x3f4 words, which holds the FIFO layout of section 4).

## 11. Round 6: bisect of the PHY wrapper words against the boot ROM's values (2026-10-31)

Wrapper words are now build parameters (W04_MID, W04_END, W10, W14, SKIP_W10, SKIP_W14, WRAP0, NO_CSFTRST, NO_PHY_INIT).
Results (host log per variant; "normal" = `Device not responding to setup address` x2, `error -71`):

| Variant | Host result |
|---|---|
| 0x20E20004 end value 0x80040000 (ROM value) or 0x00040000 | no device appears at all: with that word the PHY stays in reset (the 0x..cc7d.. fields are needed to bring it up) |
| skip the 0x20E20010 write | normal |
| skip the 0x20E20014 write | normal |
| 0x20E20000 = 0x80000140 with 0x00040000 | no device appears (same as above) |
| 16-bit UTMI (PHYIF=1, USBTRDTIM=5), our words | normal |
| 16-bit UTMI with 0x20E20000 = 0x80000140 | normal |
| 16-bit UTMI with ROM word 0x80040000 | no device appears |
| no CSFTRST, no wrapper init (take over the ROM's controller) | no device appears |
| no CSFTRST, wrapper init kept | normal |
| low 6 bits of the 0x20E20004 word (0x31 in our init) set to 0x00, 0x10, 0x20, 0x3f | the host failure moves from `setup address` to `device descriptor read/64, error -71` (0x3f once enumerated as full-speed); the same appeared with 0x02, 0x04, 0x08, 0x0c, 0x18, 0x30, 0x32, 0x33, 0x35. Whether this is real or host-side state could not be separated: see below |

Incident: the 0x04 run kept the host in an endless enumeration loop (events never stopped, so the idle timeout, which only counts quiet
polls, never fired) and the firmware ran for minutes. It was recovered without a power cycle by disabling the host port
(`echo 1 > /sys/bus/usb/devices/usb1/1-0:1.0/usb1-port4/disable`, then 0), after which the firmware idled out and reset the chip.
Afterwards the same binaries that had enumerated no longer produced any device, and the boot ROM stopped accepting the
boot stream: `movidius-rust boot` fails with `Bulk transfer failed at offset 0: Timeout` while the stick still enumerates as
03e7:2150 (host reset via authorized toggle and port disable/enable did not help). That is the wedged state in the notes; recovery needs a power cycle of the
host, which was not done. usbmon.s has an optional absolute run-time cap
(-DABS_CAP) and tools/usbtest.sh now disables the host port after 35 s to let a firmware idle out; use both from now on.

## 12. Round 7: clean-state sweep of the 0x20E20004 word (2026-10-31, stick replugged)

Recovery: the stick was running the vendor firmware (03e7:f63b); the `reset` subcommand of movidius-rust (it opens the v1 link and
sends the reset command) put it back to 03e7:2150 on Bus 001 without a replug.
Method: every run starts with a host port-4 disable/enable, 12 s settle, ROM device confirmed, then boot of the test firmware (absolute
run-time cap now on by default, NO_ABS_CAP turns it off; usbtest.sh still disables the port after 35 s as a fallback). Raw logs:
logs/ (kept outside this repository): sweep_low6.txt and sweep_bits.txt.

Host result per low-6-bits value of the word (MID 0x80cc7d.., END 0x00cc7d..): no value gave a descriptor, none enumerated.

| low 6 bits | host log |
|---|---|
| 0x31 (our init; run twice) | connect, then `Timeout while waiting for setup device command` after ~10 s, `Device not responding to setup address`, `error -71`; 2 attempts |
| 0x00, 0x02, 0x08, 0x10, 0x18, 0x20, 0x30, 0x32 | fast `device descriptor read/64, error -71` (about 0.1 s after connect), then `setup address` failures; 5 attempts |
| 0x04, 0x0c, 0x33, 0x34, 0x35 | the same, 19 attempts |
| 0x3f | the same plus a fall back to full-speed |

Other fields (full word, low 6 bits as shown): 0xc47d31, 0xec7d31, 0xe47d31, 0xc47d00 (bit 19 cleared or bit 21 set): connect, then the host
hangs silently for the whole window (like 0x31). 0xcc7d11: like 0x31 with `setup address` errors.

Reading: values other than 0x31 let the host's Address Device command finish, and the failure moves to the first control transfer, which
the host reports as `-71` within ~0.1 s (the xHC's "transaction error after retries", i.e. no valid handshake). So the low bits change
something the host notices, but no value yields a valid data packet; no descriptor byte ever arrived. The 0x31 value, the one our init
uses, is the one where even that command hangs. This sweep does not show a working TX setting inside this word.

## 13. Controller settings tried one at a time (2026-10-31)

The control port at 0x20E20040 and the register at 0x20E20024 read idle (0) in every state we sampled, and we never
wrote to them. The PHY wrapper init in usbmon stayed as it was: hold the wrapper in reset, program the settings words,
release, enable, then GSBUSCFG0 = 0xe, GUSB2PHYCFG and GUSB3PIPECTL "no suspend", with the USB 20 MHz aux clock
(aux clock 15) at 20000 kHz.

Device-controller settings, each tested on the stick as the only change:

| Setting | Meaning | Build switch | Host result |
|---|---|---|---|
| GCTL bit 0 set (DSBLCLKGTNG) | no dynamic clock gating of the core | -DCLKGT_OFF | unchanged failure |
| DCFG.NUMP = 16 (default 2) | more receive packet buffers | -DNUMP16 | unchanged |
| DCFG.DEVSPD = 4 | capability field: SuperSpeed | -DDEVSPD4 | **the device presents on the SuperSpeed port (usb 2-4: `new SuperSpeed USB device`, tried twice) and then goes silent**; unchanged on the USB 2 port |
| DEVTEN = 0x2f (we use 7) | more device events | -DDEVTEN2F | unchanged |
| GUSB2PHYCFG USBTRDTIM=9 / PHYIF=0 | 8-bit UTMI | already our value | - |
| GCTL PWRDNSCALE=0x271, device mode | the reset default plus PRTCAPDIR | already ours | - |
| GUSB2PHYCFG SUSPHY / GUSB3PIPECTL SUSPHY set after init | allow PHY suspend when idle | not tested | - |
| DCTL HIRD/NYET thresholds 0x1f/4 on run | LPM thresholds | not tested | - |

New fact: with DEVSPD=4 the host sees a SuperSpeed link attempt, so this chip has a USB 3 PHY wired as well and the link trains at the
physical level. The boot ROM runs on the USB 2 pair. This is outside what we can use without SS PHY bring-up, but it shows the controller
and the SS PHY are alive.

**Where this left the transmit problem.** None of these settings fixed it. The candidates left were the power-island state
(registers 0x20EF0020/24/28 and the clock/reset words; the ROM leaves the USB island on, but our own boot may not leave the same
state), the system clock (our 600 MHz PLL setting), or the endpoint-level flow. Next experiments: hold the PLL at the ROM's clock
(aux 15 then needs another source), read the island registers in the ROM state and after our init, and compare the order of events
after the first SETUP with Linux ep0.c (the first SETUP is a SET_ADDRESS, not GET_DESCRIPTOR, which would explain the NotReady
events seen in section 9: a no-data request has only a status stage).

## 14. RESULT: the device enumerates and the bulk monitor works (2026-10-31)

**Everything in sections 5 to 13 about a missing PHY transmit setting was wrong.** The PHY transmits data packets fine. There were two
bugs in usbmon.s's endpoint-0 state machine, found by switching from the timing channel to the host's own view:

1. **Host-side truth.** The kernel's xHCI tracepoints (tools/xhcitrace.sh; /sys/kernel/tracing/events/xhci-hcd on the host) show every transfer
   with its completion code. The very first GET_DESCRIPTOR(device, 64) had in fact succeeded in its data stage: `Data Stage ... Short
   Packet len 46` = the host received our 18-byte descriptor in about 90 microseconds. Only the status stage hung, so the host retried
   and finally reset the port. All the earlier "-71, no handshake" readings of the dmesg lines were misleading; the timing-channel
   decodes of the first SETUP were also noisy (reading nibbles from a channel with +-1 level of error).
2. **Bug 1 (assembler local label).** The branch taken when the data stage ends was `be 1f` and the next `1:` below it belonged to the
   unrelated "status stage finished" code, so the end of every data stage was handled as the end of a status stage: the firmware armed a
   new SETUP receive and never started the OUT status stage. Fixed with a named label (`data_sent`).
3. **Bug 2 (completion events).** No XferComplete arrives for IN transfers (control IN, status IN, bulk IN) and for our
   bulk OUT transfers, although the TRBs are executed (the TRB's HWO bit clears, the size field updates and the data moves). XferComplete
   for the control OUT endpoint, XferNotReady, bus reset and connect-done events do arrive. The way round it that is in the file:
   the status request is accepted while the data stage has not been reported complete (NRDY_ANY), IN completion is detected by polling
   the TRB's HWO bit (POLL_DONE for the control status, BULK_POLL for the bulk reply), and the bulk OUT TRB is polled in the main loop.
   Switch off with -DNO_FIXES.
   **The reason, found 2026-12-30 by reading the assembled code: we never switched these events on.** The constant with the enable bit
   stood in the delay slot of the call (`call depcmd` / `set 0x2000500, %o3`), and `set` with a number like that is two instructions: the
   first ran before the call, the second, with the low 10 bits, after it. Only endpoint 0 OUT has a constant of one instruction, and only
   there the event came. The experiments with other event bits changed nothing for the same reason. The file now says plainly what the chip
   has been running with (EP_0IN, EP_1OUT, EP_1IN: no XferComplete). Whether the events come once they are switched on has not been tried;
   the polling has to go in the same step, or every transfer is handled twice.
4. **Debug aids added:** vendor control request 0xC0/0x50 reads a 32-bit word at an address (wValue = low half, wIndex = high half), used
   by tools/peekctl.py and tools/bulkdiag.py to read TRBs, event ring and registers from the host while the firmware runs.
   Note that reading generates control transfers and therefore events.

**Evidence** (log: logs/ (kept outside this repository): echo_evidence.txt, run by tools/echotest.sh on the host; reproduced twice):

```
Bus 001 Device 077: ID 1209:0001 Generic pid.codes Test PID
  bcdUSB 2.00, idVendor 0x1209, idProduct 0x0001, iManufacturer 1 CESARops, iProduct 2 myriad-fw, bNumConfigurations 1
  bInterfaceClass 255 Vendor Specific; bEndpointAddress 0x81 EP 1 IN and 0x01 EP 1 OUT, both bulk, wMaxPacketSize 0x0200 (512)
echo   : b'hello myriad-fw'
echo512: True                                  (a 512-byte pattern comes back byte for byte)
peek GSNPSID 0x1200C120 = 0x5533290a           (the DWC_usb3 core id, read by us over USB)
peek PLL0 status 0x10F00054 = 0x0000000b
poke scratch CMX 0x701F0000 <- 0xC0FFEE; readback = 0xc0ffee
Bus 001 Device 078: ID 03e7:2150 ...           (after the 'R' command the stick is back in the boot ROM)
```
dmesg during enumeration: `usb 1-4: New USB device found, idVendor=1209, idProduct=0001`, `Product: myriad-fw`, `Manufacturer: CESARops`.

Lesson for the notes: the PHY init in usbmon (trim 0x31) was right from the start; the control port is not needed;
trust the host's xHCI trace before inferring anything about the PHY from error codes.

## 15. Running our own code: LEON call (done) and SHAVE first look (2026-10-31)

**LEON call, verified on the stick.** usbmon's monitor has two new bulk commands: `L` (load: address in bytes 4..7, code or data from byte 16, up to
496 bytes per packet) and `C` (call: address in 4..7, two arguments in 8..11 and 12..15; the monitor calls the address as a function with the arguments in
%o0/%o1 and replies with the returned %o0). Both only accept 4-aligned addresses inside the CMX scratch window 0x701E0000..0x701F0000; anything else
is refused with the word 0xBAD0BAD0. The instruction cache is flushed before every call so a reloaded blob is fetched fresh. Safety net: the firmware
now installs a SPARC trap table in CMX (0x701C3000, 256 entries, every one branches to a handler that writes the chip reset register) and turns traps on with
interrupts masked, so a crashing payload, a bus error or a misaligned access resets the chip into the boot ROM instead of halting it; ABS_CAP stays on.
Evidence (tools/calltest.sh on the host; payloads in payload/*.s, assembled with llvm-mc):
```
loaded add: 8 bytes
add(0x2,0x3) = 0x00000005 OK
add(0x12345678,0x11111111) = 0x23456789 OK
add(0xffffffff,0x1) = 0x00000000 OK
loaded sumloop: 28 bytes
sum(1..1000) = 500500 OK
re-call add after loading a second blob: 15 OK
bad address (outside window):  0xbad0bad0 (refused);  misaligned: 0xbad0bad0
crash payload (an all-zero instruction word, illegal instruction): the call ended with a broken pipe and the stick was back as 03e7:2150 within seconds
```

**SHAVE first look: what we measured.**
* There are 12 SHAVEs. Each has a register block at 0x20F00000 + 0x10000*n (n = 0..11); the vector-core control registers sit at +0x1000 in that block.
* Each SHAVE has its own 128 KiB CMX slice (slice n at 0x70000000 + 0x20000*n). Power islands are in a controller at 0x20EF0000:
  registers +0x20, +0x24, +0x28 (request/sequence words) and +0x2C (status). Island bits 3..14 are the 12 SHAVEs.
* Measured on our running monitor: 0x20EF0020 = 0x00007ff8, 0x20EF0024 = 0x000f8007, 0x20EF0028 = 0x000f8007, 0x20EF002C = 0xff6f8007. Bits 3..14 of the status word are clear: all
  12 SHAVE islands are powered off after the boot ROM plus our init. The SHAVE0 block (0x20F01000..) reads as zero and writes do not stick (poked 0x804 into the control register, read back 0),
  consistent with an unpowered island. Nothing was written to the power controller; this first look was reads, plus those poke attempts into the (unpowered) SHAVE registers.
* Still needed before a SHAVE can run our code: (1) an island turn-on sequence for the SHAVE bits, worked out and tested one SHAVE at a time; (2) the code/data window
  registers; (3) a way to produce SHAVE machine code: the SHAVE is a VLIW core and we have no assembler here, so either an own tiny assembler from the
  public SHAVE instruction documentation or a hand-encoded NOP/store program; (4) a result path (SHAVE stores into its CMX slice, LEON reads it with the existing peek).

## 16. The 12 SHAVEs: what ZeroMips/aiy-myriad knows (2026-12-29)

Source: Dirk Eibach, https://github.com/ZeroMips/aiy-myriad, MIT, commit 1e8efaf. He runs the same chip (MA2450) on a Google Vision Bonnet, over
SPI, with Google's start-up code for DDR. Only facts are used here; no line of his code is in this repo. The last column of the table is from
before our first run; **since 2026-12-29 all 12 SHAVEs of our stick run with these facts** (16.3, 17.1). Files below are his; "ours" is section 15 or HISTORY.md.

### 16.1 Facts

| Fact | His file:line | Our own measurement |
|---|---|---|
| SHAVE n registers at 0x20F00000 + 0x10000*n, slice n at 0x70000000 + 0x20000*n | docs/lab-notes.md:8, kit/shaves.py:30,35 | agrees (15) |
| +0x1000: 0x804 halt, 0x800 run; +0x1024 program counter; +0x1010 all ones clears the status | lab-notes.md:8-9, kit/shaves.py:88-95 | agrees (15); effect never seen by us, islands were off |
| +0x100C halt reason, 0x3F000 after `BRU.SWIH 0x1f`; mask with 0x3F000, other bits can be set | lab-notes.md:8, 64 | new |
| Right after a start +0x100C still shows the last stop, so a job needs a done mark | lab-notes.md:64 | new |
| +0x1180 + 4*i = register i; i18 argument and result, i19 stack, i30 return address | lab-notes.md:9, kit/shaves.py:89-91 | new |
| Group clocks 0x20FC0048 state, 54 set, 58 clear; resets 0x20FC0050, 1 = released; bit n = SHAVE n | lab-notes.md:7, 83, leon/shave1.c:93-121 | new; mkmvcmd.py already writes 0x20FC0028/30 in the same block |
| Bit 15 of the clocks at 0x10F00000 (set +8, clear +0x28) and resets at +0x10 belongs to the SHAVE group | lab-notes.md:6, 81-83, kit/shaves.py:48 | new |
| Island bits: 0 CSS, 1 retention, 2 USB, 3..14 SHAVE 0..11, 15 PMB, 16..19 MSS and DSS | lab-notes.md:85-86 | agrees for 3..14 (15); other names new |
| Order for an island: clock off, bit 15 off, +0x28 request, wait, +0x24 request, wait for +0x2C, bit 15 on, resets, clocks, +0x20 isolation off | leon/shave1.c:93-123 | new: section 15 had left this open |
| **All islands are on after the boot ROM (0x20EF002C = 0x7FFFF)** | lab-notes.md:6, 86 | **differs**: 0xFF6F8007, all 12 SHAVE islands off, isolation 0x7FF8. See 16.3 |
| Core reset: +0 = 0xFFFFFFEA, +0x1058 = 0x2AA, +0 = 0xFFFFFFD7; wait for +0x6010 bit 0 first | leon/shave1.c:128-133, kit/shaves.py:58-60 | new |
| Caches bypassed, windows unused: +0x24 = +0x20 = +0x7000 = 0; +0x6000 = 0x20 after loading code | kit/shaves.py:61-63, 71 | new; section 15 thought the windows had to be set |
| Return address = stop stub at the start of the slice; after a stop pc & ~15 is the stub | kit/shaves.py:90, 104 | new |
| SHAVE 0 runs from its own slice, not from 0x701C0000 | lab-notes.md:10 | new; our programs run from the own slice |
| SHAVE 0 goes wrong while DMA and computing overlap, 1 to 11 do not | lab-notes.md:67 | new; we use no DMA |
| 12 SHAVEs bit-exact at 222 to 600 MHz, without any voltage change | lab-notes.md:40, kit/t_clock.py:19 | our monitor runs PLL0 at 600 MHz, SHAVEs never tried |
| PLL word: crystal 12 MHz, bits 11-17, 6-10, 4-5; 0x18810 = 600 MHz; status 0xB = locked | lab-notes.md:39 | agrees (HISTORY.md, section 14: status 0xB) |
| The boot ROM leaves 222 MHz | lab-notes.md:39 | not compared: HISTORY.md only estimated about 25 MHz from an uncached loop, so that estimate is probably wrong |
| A loaded register may be used 7 cycles later | host/mkmacloop.py:27 | new |
| DMA at 0x78802000, start needs one 64-bit store | lab-notes.md:47, kit/cdma.py:10 | new, not used |

### 16.2 Writes we leave out

* The reset pulse of bit 15 at 0x10F00010 (leon/shave1.c:107). It resets the whole domain and we do not know if our USB survives; we only release it if it is held.
* 0x10F00008 = 0xA005004E and 0x10F0000C = 0xC0 (shave1.c:88-89): our monitor has these clocks on already.
* Zero writes to 0x10F0000C and 0x10F0002C and writing 0x10F00014 back (shave1.c:96, 105, 109): they change nothing.
* Anything to voltage, PLL1, DDR or the DMA.

His waits are loop counts with the caches off (delay(64), delay(400): about 10 and 63 us at our measured 6.3 M loops/s). Ours are 20 and 130 us, in time.

### 16.3 Switching an island on (done 2026-12-29)

By his notes the SHAVE islands were on already, so on his chip these requests changed nothing. (The start values in his emulators, host/emu.py:32 and
leon/sim.c:78-80, are exactly the ones we measured; his notes do not say where they come from.) The order is Google's power_on as he read it (shave1.c:13). So ours was
the first real switch-on, and it works: SHAVE 0 alone took +0x24, +0x28 and +0x2C of 0x20EF0000 from 000f8007 to 000f800f and +0x20 from 7ff8 to 7ff0, and the
registers of SHAVE 0, zero before, then held what we wrote. The other 11 follow in stage c, one by one. It stays behind `--power-on`; without it the firmware
only reads, writes nothing, and stage a says "island is off".

## 17. SHAVE machine code without a vendor tool

`crates/shave-asm` encodes ten forms, one instruction per packet. Sources: **M** = ZeroMips/aiy-myriad, run on an MA2450 (host/shv.py:27, shave/src/halt.s).
**N** = github.com/take-cheeze/nfcxx, MIT, tools/npu-isa, for the newer NPU 5000; its author found the bits by feeding Intel's assembler and looking at the output.
**P** = Movidius patent US 11,579,872 (header form, body of BRU.JMP). **K** = github.com/lallolapalooza/npunlock-work, MIT, for the NPU 3720; partly from decompiled Intel tools.
**F** = stock firmware images for this stick, read only to see how compiled code of this chip stores a return address. No table, tool or firmware was copied; Intel's
tools were not downloaded or run by us.

Runs = how many cases of stage b did exactly what we expect on our stick: that register or memory word changed to that value and nothing else, for every bit of
every field (registers 0 1 2 4 8 16 21 31, offsets 0, 4 to 1024 in powers of two and 2044, numbers 1 to 64 and 127).

| Instruction | Example | Layout after the unit byte | Source | Runs |
|---|---|---|---|---|
| BRU.SWIH 0x1f | 47 fd 00 | reason bits 11-15 | M, N | ends every run |
| NOP n | 50 = NOP 6 | n - 1 in bits 4-7 | N, NOP 6 also M | 8 of 8 change nothing; the length in cycles is not measured |
| BRU.JMP i30 | 47 f1 01 | register 11-15 | N, K, P | 8 of 8 |
| IAU.ADD i1 i2 i3 | c6 40 84 01 | a 13-17, result 18-22, b 23-27 | N, layout also K | 24 of 24 |
| IAU.ADD i19 i19 16 | c6 60 4e 88 | a 13-17, result 18-22, number 23-29, bit 31 set | N | 24 of 24 |
| LSU0.LDO.32 i5 i18 0 | c2 52 64 01 00 | op 2 in 8-11, value 12-16, base 17-21, bits 22 and 24 set, byte offset from 25 | K, F | 27 of 27 |
| LSU1.LDO.32 i30 i19 12 | c9 e2 67 19 00 | the same, c9 for unit 1 | F | 27 of 27 |
| LSU0.STO.32, LSU1.STO.32 i30 i19 12 | c2 / c9 e6 67 19 00 | the same with op 6 | F | 27 of 27 each |

**How load and store were found.** The NPU 5000 form (value from bit 13, base from 18, offset / 4 from 23) changed nothing on this chip. The NPU 3720 sample
c2 52 64 01 00 put 0x5a004848 into i5. That is word 72 of the test area, byte 288 = 16 * 18, where i18 pointed: a correct load of [i18]. It gave the two register
fields, one bit lower than on the NPU 5000. Offset and store came from F: a function that makes a 16-byte frame (i19) keeps its return address (i30) with
c9 e6 67 19 00 and loads it back with c2 e2 67 19 00; read as above the offset is 12, the last word of the frame. In two stock images for this chip all 398 such loads and all
68 such stores (and all 262 and 72 in one for the Myriad X) have an offset of 4 more than a multiple of 8, as the last word of an 8-aligned frame must. Then stage b tried every field on the chip.

Did not work on this chip, so not in our encoder: LD.32 and ST.32 of the NPU 5000 (42 bd 98 03, 42 b9 98 03, 49 b9 98 03) and LD.32 of the NPU 3720 (82 5d 24 01).
They changed nothing and left bit 5 (unit 0) or 6 (unit 1) set in the halt reason, probably an error mark of the load/store unit.

Timing we keep: 8 cycles from a load to its use, 6 delay cycles after a jump (only NOP 6), 8 cycles from the last store to the stop, jump targets on 16 bytes.

### 17.1 The test

`tools/shave12.sh`, then `tools/shave12.sh --power-on`. It stops at the first no and resets the chip.

| Stage | Yes means |
|---|---|
| a | SHAVE 0: island on, clocked, out of reset, i18 holds two patterns |
| b | SHAVE 0 runs 64 NOPs and stops at their end; every instruction form we use does what we think, field by field, and nothing else; it writes 0xC0DE5A7E to CMX |
| c | the same on SHAVE 1 to 11, one after the other |
| d | all 12 together write their own index and index + a random number, 10 rounds |
| e | 4096 additions on 1 and on 12 SHAVEs, every word compared with the CPU, time for both |

Checked without a stick: `cargo test`; `shave12 model`; `tools/check_leon.py` (our built monitor and LEON code in his SPARC emulator host/lemu.py, a SHAVE decoded from
N's own table, load and store by a second reading of the layout above, and every register write compared with leon/shave1.c and kit/shaves.py: the only differences are those in 16.2, plus +0x6000 written at every start).
These show that our parts fit together and match his order. They cannot show that the chip agrees.

**Result on our stick, 2026-12-29, two runs (19:26 UTC), 53 yes and no NO in each:**
```
STAGE a  PASS
STAGE b  PASS
STAGE c  PASS
  yes all 12 started together write their own index and the right sum: right rounds of 10 per SHAVE: 10 10 10 10 10 10 10 10 10 10 10 10
STAGE d  PASS
  yes 12 SHAVEs, one part each: every word equals the sum computed on the host: 49152 of 49152 words
  yes SHAVE 0 alone, all 12 parts: every word equals the sum computed on the host: 49152 of 49152 words
  time  1 SHAVE : 0.8763 ms for 49152 words (median of 5, spread 0.0011)
  time 12 SHAVEs: 0.0895 ms for 49152 words (median of 5, spread 0.0002)
  12 SHAVEs are 9.79 times as fast as 1 (starting them included)
STAGE e  PASS
```
If the SHAVEs run at the 600 MHz of PLL0, 0.8763 ms are 10.7 cycles per word; our model counts 10.5 in the loop (42 cycles for 4 words). That fits, but it is no
measurement of the clock.

## 18. Vector instructions, and several instructions in one packet

The table of all forms our programs use is `isa/ma2450.txt`; the assembler (`crates/shave-asm/src/asm.rs`), the model of the chip (`sim.rs`) and the Blood tools read it.

Sources, besides those of section 17: **T** = `shave-isa_encodings_m2.json` of npunlock-work (MIT), a list of instruction forms for this chip whose author read them out
of the vendor's assembler; **M** = aiy-myriad (MIT), whose programs ran on an MA2450; **P** = US 11,579,872 B2. All were taken as leads. **S** marks what our own stick has shown.
We ran no vendor tool and read no vendor code for this.

### 18.1 One instruction

8 header bits and a body, low byte first in memory. Header: bits 0-3 say which unit, bits 4-5 the size of the body, bits 6-7 the size of a second one (below). [S]

| Unit | Body bits for size 1, 2, 3 | What it does |
|---|---|---|
| VAU | 16, 20, 24 | arithmetic on 8 numbers of 16 bits (or 4 of 32) |
| CMU | 16, 20, 28 | compare, limit, copy, change the number format |
| LSU0, LSU1 | 20, 24, 32 | load and store |
| SAU, IAU, BRU | 16, 20, 24 | one number; integers; branches |
| PEU | 4, 8, 12 | conditions |

The whole is rounded up to bytes. `NOP n` is one byte, (n - 1) << 4. In **T**, fields of constant bits that stand next to each other are listed in reversed order; read as
printed, half of the forms are wrong. [S: 44 of 44 forms do what their name says after this correction, lab t4]

* VAU with three operands: operation in the low 13 bits, first operand at 13, result at 18, second operand at 23, number format at 28 (i32 0, f32 2, i16 4, f16 6, i8 8). [S]
* CMU with three: operation 12 bits, first operand 12, result 17, second 22, format 27, bit 31 for vector registers. [S]
* An added result is usable 3 cycles later, a loaded one 7 cycles later. [S: lab t6; M says 7 for loads too]

### 18.2 Multiply and add

`VAU.MACPZ` starts a sum, `VAU.MACP` adds a product, `VAU.MACPW` adds the last one and writes the result. **M** found how it counts, and our model does the same: every product and every
sum is rounded to a 16-bit float (below 2^-14: zero); the products go round three sums that run side by side, product i to sum i mod 3; the result is (sum c+1 + sum c+2) + sum c, where c is the
sum the last product went to. So a sum starts with three MACPZ in a row, has no pause inside, and the next one begins 7 cycles after MACPW.
`LSU0.SWZV8` in the same packet says which lane of the **first** operand every lane gets: with eight times the same number, one input value is multiplied with eight weights. [M]

### 18.3 Packets

Two instructions that start together may share one header: codes 1 = VAU + CMU, 2 = VAU + LSU0, 4 = CMU + LSU0, 6 = CMU + IAU, first the body of the first one. [S: lab t7]
Any others need the long header of 24 bits: the byte 0x0F, then two bits for each of VAU, CMU, LSU0, LSU1, SAU, IAU, BRU, PEU (0 = not in this packet, else its size) at the bits 8, 10, .. 22, then the bodies in this
order. **[M]** The patent shows 4 bits and the sizes, 20 in all; the chip has 4 more bits behind the first 4.
Code 7 was another matter: with random bodies some packets acted as branches and one run hung the stick (2026-12-30). Never put random bits into BRU or PEU.

### 18.4 What the chip has shown since

All of this was measured on our stick on 2026-12-30, with small programs that ran on the chip and in the model (`shave12 trial`, `shave12 fuzz`). The model (`crates/shave-asm/src/sim.rs`) refuses what is
called wrong here, and the scheduler keeps clear of it.

* **Conditions are a mask**: 1 equal, 2 greater, 4 less. So eq 1, gt 2, gte 3, lt 4, lte 5, neq 6; 0 is never true.
* **Results that meet.** Two results that arrive by one way in the same cycle spoil each other. The IAU has one way (MUL after 2 cycles, the others after 1). The VAU has one (XOR after 1, whole-number ADD and SUB after 2,
  others after 3; MACPW takes it after 5 and 10) and two adders, one for 16-bit floats and one for everything else, that MACPW uses too. The CMU has one for vectors and one for integers (copies after 2, others after 3), and LSU1
  steps its base registers through the second one. The table is `uses` in `sim.rs`.
* **Shared read ports.** The first integer a CMU instruction reads comes through the port that LSU1 uses for the distance of LDX, the second one through that of LSU1's base. CLAMPAB reads its third vector where LSU0 reads
  the 64 bits it stores. Such pairs must not start together.
* **A stepped base register** (LDI, STI) is seen by the same load/store unit as an address in the next cycle, by everything else, also as the number a store writes, one cycle later.
* **One register written twice**: with fewer than two cycles between the two results the wrong one can stay.
* **Two stores to one place** by LSU0 and LSU1, in one packet or one after the other: the wrong one can win.
* **An open sum** (MACPZ to MACPW) allows no pause and no other VAU instruction inside.
* **Numbers.** Limits: `v < lo` gives lo, else `v > hi` gives hi, else v. Maximum and minimum: the first one if both are the same; numbers below 2^-14 count as zero. A sum of exactly zero is +0, one that is rounded to zero keeps its sign.
  CPVV.F16.U8FS writes only the lower 8 bytes. The number in IAU.MULI has a sign, those in ADDI and SUBI have none.
* **The lowest SHAVE wins** when several want the same memory, always. Six SHAVEs that asked for a counter in every cycle kept the other six from ever finishing, so a SHAVE that waits asks about every 30 cycles.

With these rules the 576 programs of `trial` end the same on the chip and in the model, and so do four rounds of 200 random programs (seeds 7 to 10, 21,000 packets). The networks give the same
bytes as the model, all of them in every layer. The counter at 0x10F200E8 stands still on our stick; the LEON counts the turns of its waiting loop instead, 38 cycles each (`shave12 speed`). By that measure networks need two to three times the cycles of the model, which knows no waiting for memory (docs/NETWORKS.md).

`trial` runs its programs in groups that build on each other. A difference stops the groups behind it, and nothing more is run once a program went somewhere else: a core that runs wild can take the stick down.
So run it before `fuzz`, `speed` and `net` when the assembler has changed.

About starts and stops (19.4) three things are not known, and the programs are written so that they do not matter: whether the program counter register of a running SHAVE runs ahead of the work
(so `stop` is the first thing in every copy, where only jumps lead; no code runs into it); whether the halt reason of the stop before is still there after a start (so the program counter
decides); whether a SHAVE that stopped by itself starts again without having been halted (so the LEON writes 0x804 before every 0x800, as in all runs that have been on the chip).
One run of 2026-12-30 says a little about the first two: SHAVE 0 stopped as it should, and the program after that hung in the 8-byte packet it was in. The halt reason was 0 then, not that of the
stop before, and the program counter stood right behind this packet. A hung core is not a running one, though, and how soon after a start the old reason goes was not seen.

### 18.5 Quiet before the reset

The next network should find the chip as after its boot, so the host ends every run with operation 11 of the LEON program while the monitor still listens, and only then
sends `R`. The operation looks at the power islands, the isolation, the clocks and the resets, and touches only SHAVEs that have all four: a register block without a clock might not answer the bus.

* It writes 0x804 to each of them and waits until its instruction cache is idle. Both are part of the bring-up that runs on our stick.
* Then each of them goes through the bring-up backwards: clock off (+0x58), isolation on (0x20EF0020), reset held (0x20FC0050), requests off (0x20EF0024, then 0x20EF0028, 130 us after each), wait until
  0x20EF002C says so. **M**: this order is ours; no source has one. It ran on our stick after
  every kind of run, and the next program always started (2026-12-30). `--stay-powered` leaves it out.

A stick that hangs already hears neither of them.

## 19. Neural networks: how the work lies in memory

`crates/shave-nn` turns an ONNX file into one image (`.shvn`): programs, weights, tables, and a list of records. The LEON starts the 12 SHAVEs once per picture and looks again when they stop.
No DDR, no DMA: everything is in the 2 MB of CMX.

### 19.1 Memory

* **Programs.** Every SHAVE runs its own copy from its own slice. **M**: a SHAVE stalls when it runs code from far away. The copy lies at the end of the even slices and at the start of the odd ones, so that two
  copies are neighbours and the free pieces between them are 240 KB long. A copy holds only the programs the network needs, about 6 KB.
* **Weights** come next, from the lowest slice up, the blocks of one layer spread over the slices they fill, because every 32 KB of CMX has one port of 8 bytes per cycle (Barry et al., IEEE Micro 2015).
* **Tensors** use the rest. A pixel holds all its channels together, 8 of them in one vector, 2 bytes per value (or 1 byte, 0 to 255 for 0 to 1). Around a tensor that a 3x3 window reads lies a border of zeros.
  A layer's output may take the place of tensors nobody needs any more. When a layer does not fit, the first layers are computed in strips of rows, and a tensor that only a convolution reads may get 1 byte per value.
* **Two layouts.** In the ordinary one the monitor and the LEON program occupy 0x70180000 to 0x701F0000. In the layout `top` the monitor moves itself to 0x701F4000 after booting and everything below is free: SqueezeNet needs that.

### 19.2 Records

A list of records, 16-byte steps. Word 0: distance from the first byte of the copy to the program, word 1: size of the record in bytes. All SHAVEs walk through the same list. At byte 80 of a work record every SHAVE has two words of its own:
where it starts (block << 16 | piece) and how much it does (first unit << 16 | number of units). A unit is one pass of the inner loop. The programs and the words they read:

| Program | Computes | Cycles in the inner loop |
|---|---|---|
| `conv_hh`, `_hb`, `_bh`, `_bb` | convolution, any window; input and weights in 16 or 8 bits (h or b; input first) | 92 for 4 pixels x 8 outputs x 16 inputs |
| `conv_h4`, `_h2`, `_h1`, `_b4`, `_b2`, `_b1` | the same with weights of 4, 2 or 1 bits (19.6); input in 16 or 8 bits | 92, and once per block of 8 outputs the unpacking |
| `dw9` | 3x3, every channel by itself | 17 per pixel of 8 channels |
| `max9`, `max9b` | largest of up to 3x3, output in 16 or 8 bits | 14 per pixel of 8 channels |
| `mean` | average of a whole picture | |
| `fill` | zeros, for borders | |
| `wait` | until all 12 have come here | |
| `halt` | stop; the LEON starts them again behind it | |

The words of each record are described in the comments of `crates/shave-nn/src/plan.rs`. The programs are text (`kernels/*.shv`), written by `kernels.rs`, which puts the instructions into a grid of cycles and units.

### 19.3 Numbers

Stored value = true value x factor, a power of two up to 16 for each tensor, chosen from the largest value seen with sample pictures, so that no sum reaches 16000 (the largest 16-bit float is 65504).
Weights of ordinary convolutions are 8-bit whole numbers with one scale per output channel, weights of `dw9` 16-bit floats. `unit` in `plan.rs` keeps the bias in range when a channel's weights are tiny.

### 19.4 The LEON's part

Operation 10 of the LEON program: clear the 12 counters, halt and start all SHAVEs at `start` (or at `next`, behind a stop), wait until every program counter is in the 16 bytes of `stop`, the first ones of every copy, note the time, go on. With one stop at the end this is one start per picture; with a
stop after every layer it is a profile. The host sends the picture and fetches the answer with the two stream commands of the monitor (`S`, `G`), one USB transfer each.

### 19.5 Checks without a stick

`shave12 net model - FOLDER 1 exact` runs a network in the model of the chip and compares every tensor bit by bit; `shave12 net model out FOLDER` does the same with our monitor and LEON program as built, run instruction by instruction.
Against ONNX Runtime on a processor: digits 20 of 20 pictures the same class, person 12 of 12, SqueezeNet 1.1 38 of 38. The model does not know how long the memory lets the cores wait. That and 18.4 only the stick can tell.

### 19.6 Weights of 4, 2 and 1 bits

A network trained for few values per weight needs no mark in its file. The compiler takes the fewest bits with which every weight of a layer can be written without a change: 1 bit for +a and -a,
2 bits for -a, 0 and a, 4 bits for -8 to 7 steps; the step belongs to the output channel. A layer that has places without an input (the fourth value of a picture with three colours) needs a zero, so at
least 2 bits. If a step would leave the range of 16-bit floats, the layer keeps weights of 1 byte.

The loop of the convolution is the one for weights of 1 byte. Every SHAVE has a room for the weights of one block of 8 outputs, spread over the slices like weights, and unpacks a block once before it works on it.
Four weights lie 8 bits apart in a word, so shift, and, or make four bytes at once. The weight becomes the upper bits of its byte: 4 bits stand for -8..7 times 16, 2 bits for -1, 0, 1 times 64, 1 bit for
64 or -64; the scale of the channel takes the factor back. The rooms cost 12 times 128 bytes for every 16 inputs of the widest packed layer. A small network does
not earn that back: then the compiler keeps 1 byte per weight.

On the stick (2026-12-31) the kernels and whole networks give the same bytes as the model: SqueezeNet with weights rounded to 4, 2 and 1 bits, all 5.9 MB of all its layers.

### 19.7 Weights in the memory outside the slices

512 MB at 0x80000000. Facts from ZeroMips/aiy-myriad (docs/lab-notes.md, host/withddr.py, kit/cdma.py; the same chip, 512 MB written and checked there without a wrong word):

- The boot ROM can call a program while it loads (record 0xBA, address). The vendor's boot streams begin with one that starts this memory. What stands in front of the vendor's main program, then our stream
  without its first 4 bytes, is one valid boot stream (`shave12 withmemory`; the data of every load command stays at an address that is a multiple of 8). The file of the NCS kit has the same form as that of
  Google's kit: call at byte 22048, next program at 32296.
- The clocks at 0x30F1003C and 0x30F10040 have to be on for the way from the slices' copying unit to that memory. The monitor sets all of them.
- 12 cores reading: about 1000 MB/s. Writing: 57 MB/s. We only read with the cores.

We ran the start-up program in an emulator to see what it touches: clocks (PLL 0 is changed and put back, PLL 1 is started), the memory controller at 0x20E80000, its PHY at 0x20EE0000, a timer. It sets no
voltage. That is a start for a program of our own.

What we built on it, on the stick since 2026-12-31 (`trial .. far`: 24 programs, none different):

- A monitor with `FAR=1` takes stream addresses up to 0xA0000000, at most 0xFFFE00 bytes at a time. Other monitors refuse them, and the host asks first (8 bytes from 0x80000000: a refusal has 4).
- A kernel `conv_..f` copies the block of weights it starts on to the end of its core's room, 8 bytes at a time, and unpacks it from there if it has fewer than 8 bits. Its loop is the same as before. The
  one-channel (depthwise) layers read their few weights straight from outside.
- The model lets a core stand still for 57 cycles per load from there. It knows nothing of 12 cores waiting for one another.
- **The cache.** The SHAVEs read this memory through a cache (256 KB). It does not see what USB or the LEON writes, and it keeps what it has through a reset of the chip: in the first tests every program that read new numbers
  where another one had read before got the old ones, also after a restart. The address 0xC0000000 is a second view of the same memory, cached too. To empty it, with the SHAVEs at rest: 1 to 0x20FD008C (hold), wait until bit
  0 of 0x20FD0084 is 0, 2 to 0x20FD0024 (bits 3 and up: which part of the cache, ours is 0), wait until bit 1 of 0x20FD0084 is 0, 0 to 0x20FD008C. While it is on hold a load waits for ever. Of the operations 1, 2 and 4, 1 and 2
  make the SHAVEs see the new numbers, 4 does not. The registers and their order are those the vendor's firmware uses. The host does this after every write there; the model refuses to start a SHAVE without it.
- Cycles for a load of 8 bytes, each core its own 512 KB: 11 with 1 core, 24 with 4, 50 with 12 (1150 MB/s). With both load units in turn 31 (1880 MB/s). All 12 the same 512 KB: 20 (2920 MB/s).

For another stick, in this order: `trial .. weights kernels` with the firmware `top`, then `trial .. far` and `speed` with the firmware `far`. A wrong step here can hang the stick; then only unplugging
helps.

