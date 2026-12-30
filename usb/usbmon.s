! usbmon: our own USB device firmware for the Myriad 2 LEON (milestone B).
!
! Sets the clock to 600 MHz, starts the USB clocks and PHY, then brings up the Synopsys DWC3 controller at 0x12000000 in USB 2 high-speed device mode (the boot ROM leaves
! the PHY running), enumerates as 1209:0001 (pid.codes test id) with one vendor interface and bulk
! endpoints 0x01 OUT / 0x81 IN, then serves a tiny monitor on the bulk pipe:
!   'P' at byte 0, address at bytes 4..7          -> replies with the 32-bit word at that address
!   'W' at byte 0, address 4..7, value 8..11      -> stores the word, replies with the value
!   'L' load, 'C' call, 'D' dump, 'S' stream in, 'G' stream out: see the handlers below
!   'R' at byte 0                                 -> resets the chip (back to the boot ROM)
!   anything else                                 -> echoed back
! Peeking or poking an unmapped or misaligned address traps, and every trap resets the chip.
!
! One flat assembly file: every address is the load address plus a label difference, so no linker is needed.
! No register windows are used (no save/restore). Routines keep their
! return address in their own register: queue_setup %l0, config_bulk %l1, arm_out %l4, trb_start %l7;
! depcmd, copy and fail are leaves.
!
! Fault codes: fail(n) waits n * 2^27 loop passes (~0.65 s per code at 600 MHz) then resets the chip, so the time
! until the stick returns as 03e7:2150 says where it stopped. 0 = 'R' command, 1 = core soft reset stuck,
! 2 = endpoint command stuck, 5 = transfer start stuck, 3 = endpoint command error, 4 = controller would not leave halt,
! 6 = no data after an 'S', 7 = PLL0 would not lock, 14 = run-time cap ABS_POLLS, 8 + step = idle (no request and no USB
! event for IDLE_POLLS polls; also the safety net that hands the stick back), where step is the furthest point reached:
! 1 bus reset, 2 connected, 3 setup packet received, 4 status stage started, 5 status stage done.
! Once a host has configured the device, idle and a bus reset are 0 too: while fail waits nothing is heard, and the open
! transfers would have to be ended before the device could be configured again.
!
! With --defsym TOP=1 everything lies in the last 48 KB of the memory, so that networks can use the rest.
! With --defsym FAR=1 'S' and 'G' also take addresses in the 512 MB at 0x80000000. Only for a boot stream that starts that
! memory first (shave12 withmemory): without it the USB controller waits for ever for an answer. NOT TRIED ON THE CHIP.
!
! Data (D = 0x701C0000, CMX, outside the image; D-cache off so DMA needs no flushing):
!   +0x000 TRB ep0 OUT, +0x010 TRB ep0 IN, +0x020 TRB ep1 OUT, +0x030 TRB ep1 IN
!   +0x100 setup packet, +0x200 ep0 data, +0x400 bulk rx (512), +0x600 bulk tx (512), +0x1000 event buffer (4 KiB)
!
! Registers held throughout: %g4 DWC3 base + 0xC000, %g5 D, %g6 event offset, %g7 ep0 state, %l2 event buffer,
! %l3 current configuration, %l5 idle polls, %l6 current event.

	.equ LOADED, 0x70180000		! where the boot ROM puts this image and starts it
	.ifdef TOP			! the same numbers are in crates/shave-ctl
	.equ BASE, 0x701F4000
	.equ DATA, 0x701F6000
	.equ TRAPS, 0x701F8000		! trap table, 4 KiB
	.equ SCR_LO, 0x701F9000		! scratch window for loaded code and data
	.equ SCR_HI, 0x70200000
	.else
	.equ BASE, LOADED
	.equ DATA, 0x701C0000
	.equ TRAPS, DATA + 0x3000
	.equ SCR_LO, 0x701E0000
	.equ SCR_HI, 0x701F0000
	.endif
	! Only endpoint 0 OUT reports the end of its transfers (XferComplete); for the others that event is not switched on, see EP_*
	! below. Their end is seen by polling the TRB's HWO bit, and the status request is accepted without the data-complete event.
	! NO_FIXES = without the polling.
	.ifndef NO_FIXES
	.equ NRDY_ANY, 1
	.equ POLL_DONE, 1
	.equ BULK_POLL, 1
	.endif
	.ifndef IDLE_POLLS
	! 0x03000000 polls and the 9.4 s of code 14 were 12 s on the stick (2026-10-31): so about 50 ns a poll, and this is about
	! 14 s. Not measured by itself.
	.equ IDLE_POLLS, 0x10000000
	.endif
	.ifndef STOP_STEP
	.equ STOP_STEP, 0		! test builds pass --defsym STOP_STEP=n to reset as soon as step n is reached
	.endif

	! The chip's own watchdog, for builds with --defsym WATCHDOG=address (0x10F2009C is the guess): resets the chip when the main
	! loop stands still, whatever the reason. NOT TRIED ON THE CHIP. The registers are those of a later chip of the maker (Linux,
	! drivers/watchdog/keembay_wdt.c): +0 count, +8 on, +12 key, to be written before every other write.
	.equ WD_KEY, 0xF1D0DEAD
	.ifndef WD_COUNT
	! 6.7 s if it counts at 600 MHz: longer than the 5 s a host waits for an answer, because a call or a stream does not feed it
	.equ WD_COUNT, 0xF0000000
	.endif

	! DWC3 registers, offsets from 0x1200C000
	.equ GSBUSCFG0, 0x100
	.equ GCTL, 0x110
	.equ GUSB2PHYCFG, 0x200
	.equ GUSB3PIPECTL, 0x2C0
	.equ GEVNTADRLO, 0x400
	.equ GEVNTADRHI, 0x404
	.equ GEVNTSIZ, 0x408
	.equ GEVNTCOUNT, 0x40C
	.equ DCFG, 0x700
	.equ DCTL, 0x704
	.equ DEVTEN, 0x708
	.equ DSTS, 0x70C
	.equ DALEPENA, 0x720

	! Second parameter of an endpoint's configuration: number << 25, and the events it reports: 0x100 XferComplete, 0x400
	! XferNotReady. The ones without XferComplete are what the chip has been proven with. To switch it on, take the polling out in
	! the same step (else a transfer is handled twice), and keep a constant of two instructions out of a delay slot.
	.equ EP_0OUT, 0x500
	.equ EP_0IN, 0x2000400
	.equ EP_1OUT, 0x4000000
	.equ EP_1IN, 0x6000000

	! ep0 states
	.equ S_SETUP, 0
	.equ S_DATA_IN, 1
	.equ S_WAIT_STATUS_IN, 2
	.equ S_WAIT_STATUS_OUT, 3
	.equ S_STATUS, 4

	! TRB control words: HWO | LST | ISP_IMI | IOC | TRBCTL << 4
	.equ T_SETUP, 0xC23
	.equ T_STATUS2, 0xC33
	.equ T_STATUS3, 0xC43
	.equ T_DATA, 0xC53
	.equ T_NORMAL, 0xC13

	.text
	.ifdef TOP
loader:
	rd %psr, %g1			! no interrupts while the end of the memory is overwritten: the boot ROM's own data may be there
	or %g1, 0xf00, %g1
	wr %g1, %g0, %psr
	nop
	nop
	nop
	set 0x1200C704, %g1		! DCTL: stop the controller first, the boot ROM's buffers may be where we are going
	st %g0, [%g1]
	set 0x400000, %g4
	set 0x100000, %g3
1:	ld [%g1 - 0x2F8], %g2		! GEVNTCOUNT: it halts only when its events are acknowledged
	st %g2, [%g1 - 0x2F8]
	ld [%g1 + 8], %g2		! DSTS: DEVCTRLHLT
	andcc %g2, %g4, %g0
	bne 2f
	nop
	subcc %g3, 1, %g3
	bne 1b
	nop
2:	set LOADED + (_start - loader), %o1
	set BASE, %o0
	set image_end - _start, %o2
3:	ld [%o1], %g1
	st %g1, [%o0]
	add %o1, 4, %o1
	subcc %o2, 4, %o2
	bg 3b
	add %o0, 4, %o0
	set 0x210003, %g1		! flush the instruction cache
	sta %g1, [%g0] 2
	nop
	nop
	nop
	set BASE, %g1
	jmpl %g1, %g0
	nop
	.endif
	.global _start
_start:
	set 0x10003, %g1		! I-cache and burst fetch on, D-cache off
	sta %g1, [%g0] 2

	.ifndef NO_TRAPS		! every trap resets the chip into the boot ROM (a crashing payload hands the stick back instead of halting it)
	set TRAPS, %g1		! trap table, 4 KiB aligned, 256 entries of 4 words: "ba,a trap_handler" then padding
	set BASE + (trap_handler - _start), %g2
	set 256, %g3
	set 0x3fffff, %g4
	set 0x30800000, %g5
7:	sub %g2, %g1, %o0
	sra %o0, 2, %o0
	and %o0, %g4, %o0
	or %o0, %g5, %o0
	st %o0, [%g1]
	st %g0, [%g1 + 4]
	st %g0, [%g1 + 8]
	st %g0, [%g1 + 12]
	subcc %g3, 1, %g3
	bne 7b
	add %g1, 16, %g1
	set TRAPS, %g1
	wr %g1, %g0, %tbr
	nop
	nop
	nop
	rd %psr, %g1
	or %g1, 0xf20, %g1		! traps enabled (ET), interrupt level 15 (only NMI gets through)
	wr %g1, %g0, %psr
	nop
	nop
	nop
	.endif

	.ifndef NO_CLK
	! System clock to 600 MHz on PLL0 (see probe/pd.s); the USB suspend clock below is derived from it.
	set 0x10F00000, %l1		! CPR
	.ifdef FAR			! the start-up of the memory has just set this PLL and put it back: do not wait for ever
	set 0x100000, %g3
1:	ld [%l1 + 0x54], %g1
	andcc %g1, 2, %g0
	bne 2f
	nop
	subcc %g3, 1, %g3
	bne 1b
	nop
	ba fail
	mov 7, %o0
2:
	.else
1:	ld [%l1 + 0x54], %g1
	andcc %g1, 2, %g0
	be 1b
	nop
	.endif
	set 0x18810, %g1
	st %g1, [%l1 + 0x50]
	set 0x100000, %g3
2:	ld [%l1 + 0x54], %g1
	andcc %g1, 1, %g0
	bne 3f
	nop
	subcc %g3, 1, %g3
	bne 2b
	nop
	ba fail
	mov 7, %o0
3:	set 0x00010001, %g1
	st %g1, [%l1 + 0x30]
	ld [%l1 + 0x34], %g1
	andn %g1, 1, %g1
	st %g1, [%l1 + 0x34]
	.ifdef WATCHDOG
	set WATCHDOG, %g1
	set WD_KEY, %g2
	set WD_COUNT, %g3
	st %g2, [%g1 + 12]
	st %g3, [%g1]
	mov 1, %g3
	st %g2, [%g1 + 12]
	st %g3, [%g1 + 8]
	.endif

	! Device clock enables.
	ld [%l1 + 0x00], %g1
	set 0xe0450bff, %g2
	or %g1, %g2, %g1
	st %g1, [%l1 + 0x00]
	ld [%l1 + 0x04], %g1
	or %g1, 0xc4, %g1
	st %g1, [%l1 + 0x04]

	.ifdef FAR
	! Clocks on the way to the memory at 0x80000000, all on. ZeroMips/aiy-myriad, kit/cdma.py: without them the chip's own
	! copying unit hangs when it reads there and loses what it writes.
	set 0x30F1003C, %g2
	mov -1, %g1
	st %g1, [%g2]
	st %g1, [%g2 + 4]
	.endif

	! Aux clocks: config word (source << 28 | numerator << 16 | denominator) at 0x10F00070 + 4n,
	! enable bit n in 0x10F000F0. Aux 15 = 600 MHz * 1/30 = 20 MHz USB suspend clock; aux 29 = source 2 * 1/10.
	set 0x8000, %o0
	set 0x1001E, %o1
	call aux_clock
	mov 0xAC, %o2
	set 0x20000000, %o0
	set 0x2001000A, %o1
	call aux_clock
	mov 0xE4, %o2

	.endif
	! USB PHY wrapper (0x20E20000): hold the PHY in reset, load its settings, release, enable.
	.ifndef NO_PHY_INIT
	set 0x20E20000, %l1
	set 0x2008, %g1
	st %g1, [%l1 + 0x08]
	mov 1, %g1
	st %g1, [%l1 + 0x18]
	set 0x80040000, %g1
	st %g1, [%l1 + 0x04]
	call pause
	nop
	.ifndef W04_MID
	.equ W04_MID, 0x80cc7d31
	.endif
	set W04_MID, %g1
	st %g1, [%l1 + 0x04]
	set 0x0c56edc0, %g1
	st %g1, [%l1 + 0x0C]
	.ifndef W10
	.equ W10, 0x2058c84d
	.endif
	.ifndef W14
	.equ W14, 0x307a
	.endif
	.ifndef SKIP_W10
	set W10, %g1
	st %g1, [%l1 + 0x10]
	.endif
	.ifndef SKIP_W14
	set W14, %g1
	st %g1, [%l1 + 0x14]
	.endif
	call pause
	nop
	.ifndef W04_END
	.equ W04_END, 0x00cc7d31
	.endif
	set W04_END, %g1		! release PHY reset
	st %g1, [%l1 + 0x04]
	call pause
	nop
	.ifdef WRAP0
	set WRAP0, %g1
	.else
	set 0x80000040, %g1
	.endif
	st %g1, [%l1 + 0x00]
	call pause
	nop
	.endif
	set 0x1200C000, %g4
	set DATA, %g5
	set DATA + 0x1000, %l2
	mov 0, %g6
	mov S_SETUP, %g7
	mov 0, %l3
	mov 0, %l5
	mov 0, %i2
	mov 0, %i4
	mov 0, %i5
	mov 0, %i3
	mov 0, %i0			! furthest step reached (reported by the idle reset)
	set STOP_STEP, %i1

	mov %g5, %g1			! zero the data area (8 KiB)
	set 0x2000, %g2
1:	st %g0, [%g1]
	subcc %g2, 4, %g2
	bne 1b
	add %g1, 4, %g1

	.ifdef NO_CSFTRST
	st %g0, [%g4 + DCTL]		! takeover: just stop the controller
	ba 3f
	nop
	.endif
	set 0x40000000, %g1		! core soft reset
	st %g1, [%g4 + DCTL]
	set 0x100000, %g3
2:	ld [%g4 + DCTL], %g1
	set 0x40000000, %g2
	andcc %g1, %g2, %g0
	be 3f
	nop
	subcc %g3, 1, %g3
	bne 2b
	nop
	mov 1, %o0
	ba fail
	nop

3:	.ifdef FIFO_FLUSH			! test: DGCMD all-FIFO flush (command 10) after the reset
	mov 0xa, %g1
	or %g1, 0x400, %g1
	st %g1, [%g4 + 0x714]
	set 0x100000, %g3
5:	ld [%g4 + 0x714], %g1
	andcc %g1, 0x400, %g0
	be 6f
	nop
	subcc %g3, 1, %g3
	bne 5b
	nop
	mov 9, %o0
	ba fail
	nop
6:
	.endif
	ld [%g4 + GUSB2PHYCFG], %g1	! after the core reset (it restores PHY suspend): USB 2 PHY awake
	set 0x7fff7fbf, %g2
	and %g1, %g2, %g1
	.ifdef UTMI_WIDTH
	set 0x3c08, %g2			! PHYIF (bit 3) and USBTRDTIM (bits 10..13) must match the UTMI width
	andn %g1, %g2, %g1
	.if UTMI_WIDTH == 16
	set (5 << 10) | 8, %g2
	.else
	set (9 << 10), %g2
	.endif
	or %g1, %g2, %g1
	.endif
	st %g1, [%g4 + GUSB2PHYCFG]
	.ifdef PHY_SETTLE
	call pause100
	nop
	.endif
	ld [%g4 + GUSB3PIPECTL], %g1	! USB 3 PIPE: no suspend
	set 0x7ffc7fff, %g2
	and %g1, %g2, %g1
	set 0x10000, %g2
	or %g1, %g2, %g1
	st %g1, [%g4 + GUSB3PIPECTL]

	ld [%g4 + GCTL], %g1		! port capability: device
	set 0x3000, %g2
	andn %g1, %g2, %g1
	set 0x2000, %g2
	or %g1, %g2, %g1
	.ifdef CLKGT_OFF			! GCTL.DSBLCLKGTNG: keep the core clocks running (no dynamic clock gating)
	or %g1, 1, %g1
	.endif
	st %g1, [%g4 + GCTL]
	.ifdef TXTHR0			! test: disable the TX packet-count threshold (reset value 0x24080000 has it enabled)
	st %g0, [%g4 + 0x108]
	.endif
	.ifdef RXTHR0
	st %g0, [%g4 + 0x10C]
	.endif
	.ifndef BUSCFG
	.equ BUSCFG, 0xe
	.endif
	mov BUSCFG, %g1			! bus bursts
	st %g1, [%g4 + GSBUSCFG0]

	st %l2, [%g4 + GEVNTADRLO]	! event buffer, interrupt masked (we poll)
	st %g0, [%g4 + GEVNTADRHI]
	set 0x80001000, %g1
	st %g1, [%g4 + GEVNTSIZ]
	st %g0, [%g4 + GEVNTCOUNT]

	ld [%g4 + DCFG], %g1		! high speed, address 0
	andn %g1, 0x3ff, %g1
	.ifdef DEVSPD4			! DCFG.DEVSPD = 4 (the core's maximum-speed capability field: SuperSpeed)
	or %g1, 4, %g1
	.endif
	.ifdef NUMP16			! DCFG.NUMP (bits 21:17) = 16 receive packet buffers instead of the default 2
	set 0x3e0000, %g2
	andn %g1, %g2, %g1
	set 0x200000, %g2
	or %g1, %g2, %g1
	.endif
	st %g1, [%g4 + DCFG]
	.ifdef DEVTEN2F
	mov 0x2f, %g1
	.else
	mov 7, %g1			! events: disconnect, reset, connect done
	.endif
	st %g1, [%g4 + DEVTEN]

	mov 0, %o0			! start endpoint configuration, resource index 0
	mov 9, %o1
	mov 0, %o2
	call depcmd
	mov 0, %o3
	mov 0, %o0			! ep0 OUT: control, 64 bytes, XferComplete + XferNotReady
	mov 1, %o1
	set 0x200, %o2
	call depcmd
	set EP_0OUT, %o3
	mov 1, %o0			! ep0 IN
	mov 1, %o1
	set 0x200, %o2
	call depcmd
	set EP_0IN, %o3
	mov 0, %o0			! one transfer resource each
	mov 2, %o1
	mov 1, %o2
	call depcmd
	mov 0, %o3
	mov 1, %o0
	mov 2, %o1
	mov 1, %o2
	call depcmd
	mov 0, %o3
	mov 3, %g1
	st %g1, [%g4 + DALEPENA]

	.ifdef READ_ADDR			! test build: report one nibble of a register after the init, through the fault-code timing
	set READ_ADDR, %g2
	ld [%g2], %g1
	srl %g1, READ_NIB * 4, %g1
	and %g1, 0xf, %o0
	ba fail
	add %o0, 1, %o0
	.endif
	call queue_setup
	nop

	.ifdef DCTL_RMW
	ld [%g4 + DCTL], %g1
	set 0x80000000, %g2
	or %g1, %g2, %g1
	.else
	set 0x80000000, %g1		! run
	.endif
	st %g1, [%g4 + DCTL]
	set 0x100000, %g3
4:	ld [%g4 + DSTS], %g1
	set 0x400000, %g2		! DEVCTRLHLT
	andcc %g1, %g2, %g0
	be main_loop
	nop
	subcc %g3, 1, %g3
	bne 4b
	nop
	mov 4, %o0
	ba fail
	nop

! ---- event loop ----
main_loop:
	.ifdef WATCHDOG
	set WATCHDOG, %g1
	set WD_KEY, %g2
	st %g2, [%g1 + 12]
	set WD_COUNT, %g2
	st %g2, [%g1]
	.endif
	.ifndef NO_ABS_CAP
	add %i4, 1, %i4			! absolute run-time cap: hand the stick back even if the host keeps the bus busy
	.ifndef ABS_POLLS
	.equ ABS_POLLS, 0x03000000	! about 3 s of waiting for requests, see IDLE_POLLS
	.endif
	set ABS_POLLS, %g2
	cmp %i4, %g2
	blu 9f
	nop
	ba fail
	mov 14, %o0
9:
	.endif
	.ifdef IDLE_ADDR		! test build: fixed-time report (not reset by events) so the timing channel is steady
	add %i4, 1, %i4
	set 0x1400000, %g2
	cmp %i4, %g2
	blu 9f
	nop
	ba idle_report
	nop
9:
	.endif
	.ifdef BULK_POLL		! has a request come? The OUT TRB's HWO bit says so
	cmp %i5, 0
	be 8f
	nop
	ld [%g5 + 0x2C], %g1
	andcc %g1, 1, %g0
	bne 8f
	nop
	mov 0, %l5			! a request is a sign of life too
	mov 0, %i5
	ba bulk_out_ev
	mov 1, %g2
8:
	.endif
	ld [%g4 + GEVNTCOUNT], %g1
	sll %g1, 16, %g1
	cmp %g1, 0
	bne have_event
	nop
	add %l5, 1, %l5
	set IDLE_POLLS, %g2
	cmp %l5, %g2
	blu main_loop
	nop
	.ifdef IDLE_ADDR		! test build: at idle report nibble IDLE_NIB of the word at IDLE_ADDR
	set IDLE_ADDR, %g2
	ld [%g2], %g1
	srl %g1, IDLE_NIB * 4, %g1
	and %g1, 0xf, %o0
	.ifndef IDLE_MUL
	.equ IDLE_MUL, 1
	.endif
	add %o0, 1, %o0			! delay = (nibble + 1) * IDLE_MUL units
	mov %o0, %g1
	.rept IDLE_MUL - 1
	add %o0, %g1, %o0
	.endr
	ba fail
	nop
	.endif
	cmp %l3, 0
	bne fail			! idle with a host that had configured it
	mov 0, %o0
	ba fail
	add %i0, 8, %o0			! idle: code 8 + furthest step

have_event:
	mov 0, %l5
	ld [%l2 + %g6], %l6
	.ifdef EVREP			! test build: report nibble EVNIB of the EVREP-th event after the first SETUP (EVCAL: of a constant instead, to calibrate)
	cmp %i3, 0
	be 7f
	nop
	cmp %i3, EVREP
	bne 6f
	nop
	.ifdef EVCAL
	set BASE + (calword - _start), %g1
	ld [%g1], %g1
	.else
	.ifdef EVADDR
	set EVADDR, %g1
	ld [%g1], %g1
	.else
	mov %l6, %g1
	.endif
	.endif
	srl %g1, EVNIB * 4, %g1
	and %g1, 0xf, %o0
	add %o0, 1, %o0
	ba fail
	nop
6:	add %i3, 1, %i3
7:
	.endif
	add %g6, 4, %g6
	and %g6, 0xfff, %g6
	mov 4, %g1
	st %g1, [%g4 + GEVNTCOUNT]
	andcc %l6, 1, %g0
	bne dev_event
	nop
	srl %l6, 1, %o5			! endpoint event: %o5 physical endpoint, %g2 type
	and %o5, 0x1f, %o5
	srl %l6, 6, %g2
	and %g2, 0xf, %g2
	.ifdef EV_TRAP			! test: EV_TRAP=ep*16+type -> reset with code 6 when an event with that endpoint and type arrives
	sll %o5, 4, %g1
	add %g1, %g2, %g1
	cmp %g1, EV_TRAP
	bne 7f
	nop
	ba fail
	.ifdef EV_CODE
	mov EV_CODE, %o0
	.else
	mov 6, %o0
	.endif
7:
	.endif
	cmp %o5, 2
	be bulk_out_ev
	nop
	cmp %o5, 3
	be bulk_in_ev
	nop
	cmp %o5, 1
	bgu main_loop
	nop
	cmp %g2, 1
	be ep0_complete
	nop
	cmp %g2, 3
	be ep0_notready
	nop
	ba main_loop
	nop

dev_event:
	srl %l6, 8, %g2
	and %g2, 0xf, %g2
	cmp %g2, 1
	be usb_reset
	nop
	cmp %g2, 2
	be conn_done
	nop
	ba main_loop
	nop

usb_reset:
	cmp %l3, 0
	bne fail
	mov 0, %o0
	mov 1, %g1
	cmp %i0, %g1
	bl,a 1f
	mov %g1, %i0
1:	cmp %i0, %i1			! test builds: reset on reaching STOP_STEP
	be,a fail
	mov %i0, %o0
	ld [%g4 + DCFG], %g1		! address back to 0
	andn %g1, 0x3f8, %g1
	st %g1, [%g4 + DCFG]
	ba main_loop
	mov 0, %l3

conn_done:				! re-state
	.ifdef CONN_REPORT		! test build: report nibble CONN_NIB of CONN_ADDR on connect-done
	set CONN_ADDR, %g2
	ld [%g2], %g1
	srl %g1, CONN_NIB * 4, %g1
	and %g1, 0xf, %o0
	ba fail
	add %o0, 1, %o0
	.endif
	.ifdef TEST_MODE		! test build: USB 2.0 test mode (1 J, 2 K, 3 SE0_NAK, 4 Test_Packet) via DCTL.TSTCTL, kept running
	set 0x80000000 | (TEST_MODE << 1), %g1
	st %g1, [%g4 + DCTL]
	.endif
	! re-state ep0 at 64 bytes (modify action)
	mov 2, %g1
	cmp %i0, %g1
	bl,a 1f
	mov %g1, %i0
1:	cmp %i0, %i1			! test builds: reset on reaching STOP_STEP
	be,a fail
	mov %i0, %o0
	mov 0, %o0
	mov 1, %o1
	set 0x80000200, %o2
	call depcmd
	set EP_0OUT, %o3
	mov 1, %o0
	mov 1, %o1
	set 0x80000200, %o2
	call depcmd
	set EP_0IN, %o3
	ba main_loop
	nop

! ---- control endpoint ----
ep0_complete:
	cmp %g7, S_SETUP
	be setup_rcvd
	nop
	cmp %g7, S_DATA_IN
	be data_sent
	nop
	cmp %g7, S_STATUS
	bne main_loop
	nop
	mov 5, %g1
	cmp %i0, %g1
	bl,a 1f
	mov %g1, %i0
1:	cmp %i0, %i1			! test builds: reset on reaching STOP_STEP
	be,a fail
	mov %i0, %o0
	call queue_setup		! status done: wait for the next setup packet
	nop
	ba main_loop
	mov S_SETUP, %g7
data_sent:			! data sent: the host answers with an OUT status stage; as Linux does, start it right away
	mov 4, %g1			! step 4: the data stage completed
	cmp %i0, %g1
	bl,a data_sent_m
	mov %g1, %i0
data_sent_m:
	cmp %i0, %i1			! test builds: reset on reaching STOP_STEP
	be,a fail
	mov %i0, %o0
	.ifdef STATUS_AT_ONCE
	mov 0, %o0
	mov %g5, %o1
	add %g5, 0x200, %o2
	mov 0, %o3
	call trb_start
	set T_STATUS3, %o4
	ba main_loop
	mov S_STATUS, %g7
	.endif
	ba main_loop
	mov S_WAIT_STATUS_OUT, %g7

ep0_notready:
	.ifdef DATA_ON_NRDY		! test: start the IN data stage in answer to the XferNotReady(data) the core raises for the host's IN token
	cmp %g7, 5			! S_DATA_WAIT
	bne 3f
	nop
	srl %l6, 12, %g1
	and %g1, 3, %g1
	cmp %g1, 1
	bne main_loop
	nop
	cmp %o5, 1
	bne main_loop
	nop
	mov 1, %o0
	add %g5, 0x10, %o1
	add %g5, 0x200, %o2
	mov %i5, %o3
	call trb_start
	set T_DATA, %o4
	ba main_loop
	mov S_DATA_IN, %g7
3:
	.endif
	srl %l6, 12, %g1		! only status-phase requests matter
	and %g1, 3, %g1
	cmp %g1, 2
	bne main_loop
	nop
	cmp %g7, S_WAIT_STATUS_IN
	bne 1f
	nop
	cmp %o5, 1
	bne main_loop
	nop
	mov 1, %o0
	add %g5, 0x10, %o1
	add %g5, 0x200, %o2
	mov 0, %o3
	mov 4, %g1
	cmp %i0, %g1
	bl,a 2f
	mov %g1, %i0
2:	cmp %i0, %i1			! test builds: reset on reaching STOP_STEP
	be,a fail
	mov %i0, %o0
	call trb_start
	set T_STATUS2, %o4
	.ifdef POLL_DONE		! test: the core never reports completion of IN transfers, so wait for the TRB's HWO bit to clear, then re-arm SETUP
	set 0x400000, %g3
5:	ld [%g5 + 0x1C], %g1
	andcc %g1, 1, %g0
	be 6f
	nop
	subcc %g3, 1, %g3
	bne 5b
	nop
6:	call queue_setup
	nop
	ba main_loop
	mov S_SETUP, %g7
	.endif
	ba main_loop
	mov S_STATUS, %g7
1:	cmp %g7, S_WAIT_STATUS_OUT
	.ifdef NRDY_ANY			! test: also accept the status request while the data stage has not been reported complete
	be 4f
	nop
	cmp %g7, S_DATA_IN
	.endif
	bne main_loop
	nop
4:	cmp %o5, 0
	bne main_loop
	nop
	mov 0, %o0
	mov %g5, %o1
	add %g5, 0x200, %o2
	mov 0, %o3
	call trb_start
	set T_STATUS3, %o4
	ba main_loop
	mov S_STATUS, %g7

setup_rcvd:
	.ifdef EVREP
	cmp %i3, 0
	bne 5f
	nop
	mov 1, %i3
5:
	.endif
	.ifdef SETUP_REPORT		! test build: on the SETUP_N-th SETUP packet (default 1) report nibble SETUP_NIB of SETUP_ADDR (SETUP_CAL: of a constant, to calibrate)
	.ifndef SETUP_N
	.equ SETUP_N, 1
	.endif
	add %i2, 1, %i2
	cmp %i2, SETUP_N
	bne 8f
	nop
	.ifdef SETUP_CAL
	set BASE + (calword - _start), %g2
	.else
	set SETUP_ADDR, %g2
	.endif
	ld [%g2], %g1
	srl %g1, SETUP_NIB * 4, %g1
	and %g1, 0xf, %o0
	ba fail
	add %o0, 1, %o0
8:
	.endif
	mov 3, %g1
	cmp %i0, %g1
	bl,a 1f
	mov %g1, %i0
1:	cmp %i0, %i1			! test builds: reset on reaching STOP_STEP
	be,a fail
	mov %i0, %o0
	add %g5, 0x100, %g3
	ldub [%g3], %g1			! bmRequestType
	cmp %g1, 0xC0			! vendor request, device to host: bRequest 0x50 = read the 32-bit word at the address in wValue (low) / wIndex (high)
	bne 1f
	nop
	ldub [%g3 + 1], %g2
	cmp %g2, 0x50
	bne stall
	nop
	ldub [%g3 + 2], %g1
	ldub [%g3 + 3], %g2
	sll %g2, 8, %g2
	or %g1, %g2, %g1
	ldub [%g3 + 4], %g2
	sll %g2, 16, %g2
	or %g1, %g2, %g1
	ldub [%g3 + 5], %g2
	sll %g2, 24, %g2
	or %g1, %g2, %g1
	ld [%g1], %g1
	add %g5, 0x200, %g2
	st %g1, [%g2]
	ba send_ep0
	mov 4, %o3
1:	andcc %g1, 0x60, %g0		! otherwise standard requests only
	bne stall
	nop
	ldub [%g3 + 1], %g2		! bRequest
	.ifdef REPORT_REQ
	ba fail				! test build: report bRequest + 1 as the fault code
	add %g2, 1, %o0
	.endif
	cmp %g2, 6
	be get_desc
	nop
	cmp %g2, 5
	be set_addr
	nop
	cmp %g2, 9
	be set_cfg
	nop
	cmp %g2, 0
	be get_status
	nop
	cmp %g2, 8
	be get_cfg
	nop
	cmp %g2, 1			! CLEAR_FEATURE
	be ack
	nop
	cmp %g2, 3			! SET_FEATURE
	be ack
	nop
	cmp %g2, 11			! SET_INTERFACE
	be ack
	nop
	ba stall
	nop

ack:					! no data stage: status comes as IN
	ba main_loop
	mov S_WAIT_STATUS_IN, %g7

set_addr:
	ldub [%g3 + 2], %g1
	and %g1, 0x7f, %g1
	sll %g1, 3, %g1
	ld [%g4 + DCFG], %g2
	andn %g2, 0x3f8, %g2
	or %g2, %g1, %g2
	ba ack
	st %g2, [%g4 + DCFG]

set_cfg:
	ldub [%g3 + 2], %g1
	cmp %g1, 0
	be ack
	nop
	cmp %l3, 0
	bne ack
	nop
	call config_bulk
	mov %g1, %l3
	ba ack
	nop

get_status:
	add %g5, 0x200, %g1
	sth %g0, [%g1]
	ba send_ep0
	mov 2, %o3

get_cfg:
	add %g5, 0x200, %g1
	stb %l3, [%g1]
	ba send_ep0
	mov 1, %o3

get_desc:
	ldub [%g3 + 3], %g1		! descriptor type
	ldub [%g3 + 2], %g2		! index
	cmp %g1, 1
	bne 1f
	nop
	set BASE + (dev_desc - _start), %o1
	ba copy_send
	mov 18, %o3
1:	cmp %g1, 2
	bne 2f
	nop
	set BASE + (cfg_desc - _start), %o1
	ba copy_send
	mov 32, %o3
2:	cmp %g1, 6
	bne 3f
	nop
	set BASE + (qual_desc - _start), %o1
	ba copy_send
	mov 10, %o3
3:	cmp %g1, 3
	bne stall
	nop
	cmp %g2, 0
	bne 4f
	nop
	set BASE + (str0 - _start), %o1
	ba str_send
	nop
4:	cmp %g2, 1
	bne 5f
	nop
	set BASE + (str1 - _start), %o1
	ba str_send
	nop
5:	cmp %g2, 2
	bne stall
	nop
	set BASE + (str2 - _start), %o1
str_send:
	ldub [%o1], %o3			! bLength
copy_send:
	add %g5, 0x200, %o0
	call copy
	mov %o3, %o2
send_ep0:				! %o3 = length; trim to wLength and send as the data stage
	add %g5, 0x100, %g3
	ldub [%g3 + 6], %g1
	ldub [%g3 + 7], %g2
	sll %g2, 8, %g2
	or %g1, %g2, %g1
	cmp %o3, %g1
	bleu 1f
	nop
	mov %g1, %o3
1:
	.ifdef DATA_ON_NRDY
	mov %o3, %i5
	ba main_loop
	mov 5, %g7
	.endif
	mov 1, %o0
	add %g5, 0x10, %o1
	add %g5, 0x200, %o2
	call trb_start
	set T_DATA, %o4
	ba main_loop
	mov S_DATA_IN, %g7

stall:					! stall ep0, then wait for a fresh setup packet
	mov 0, %o0
	mov 4, %o1
	mov 0, %o2
	call depcmd
	mov 0, %o3
	call queue_setup
	nop
	ba main_loop
	mov S_SETUP, %g7

! ---- bulk monitor ----
bulk_out_ev:
	cmp %g2, 1
	bne main_loop
	nop
	ld [%g5 + 0x28], %g1		! bytes received = 512 - remaining
	set 0xffffff, %g2
	and %g1, %g2, %g1
	set 512, %g2
	subcc %g2, %g1, %o3
	be next_request			! an empty packet: the buffer still holds the request before
	nop
	add %g5, 0x400, %g3
	ldub [%g3], %g1
	cmp %g1, 0x50			! 'P' peek
	bne 1f
	nop
	ld [%g3 + 4], %g2
	ld [%g2], %g2
	st %g2, [%g5 + 0x600]
	ba bulk_send
	mov 4, %o3
1:	cmp %g1, 0x4C			! 'L' load: 'L', addr at 4..7, code/data from byte 16 (up to 496 bytes) into the CMX scratch window
	bne 4f
	nop
	ld [%g3 + 4], %o0
	set SCR_LO, %g1
	cmp %o0, %g1
	blu cmd_bad
	set SCR_HI - 512, %g1
	cmp %o0, %g1
	bgu cmd_bad
	andcc %o0, 3, %g0
	bne cmd_bad
	sub %o3, 16, %o2
	cmp %o2, 0
	ble cmd_bad
	add %g3, 16, %o1
	mov %o2, %o4
	call copy
	nop
	st %o4, [%g5 + 0x600]
	ba bulk_send
	mov 4, %o3
4:	cmp %g1, 0x44			! 'D' dump: address 4..7, bytes 8..11 (4..512, both word aligned); replies with that memory
	bne not_dump
	nop
	ld [%g3 + 4], %g2
	ld [%g3 + 8], %o3
	or %g2, %o3, %g1
	andcc %g1, 3, %g0
	bne cmd_bad
	cmp %o3, 0
	be cmd_bad
	cmp %o3, 512
	bgu cmd_bad
	add %g5, 0x600, %o0
	mov %o3, %o2
dump_word:
	ld [%g2], %g1
	st %g1, [%o0]
	add %g2, 4, %g2
	subcc %o2, 4, %o2
	bne dump_word
	add %o0, 4, %o0
	ba bulk_send
	nop
not_dump:
	cmp %g1, 0x53			! 'S' stream in: address 4..7, bytes 8..11; the next transfer from the host goes there. Replies with its length
	bne not_in
	nop
	ld [%g3 + 4], %o2
	ld [%g3 + 8], %o3
	.ifdef FAR
	set 0x80000000, %g1
	cmp %o2, %g1
	bgeu far_in
	nop
	.endif
	set 0x70000000, %g1
	cmp %o2, %g1
	blu cmd_bad
	nop
	set BASE, %g1			! up to the monitor
	cmp %o2, %g1
	bgeu cmd_bad
	nop
in_below:				! ends at %g1
	sub %g1, %o2, %g1
	add %o3, 511, %o3		! the core wants whole packets of room
	andn %o3, 511, %o3
	cmp %o3, %g1
	bgu cmd_bad
	nop
	cmp %o3, 0
	be cmd_bad
	nop
	mov %o3, %i2
	mov 2, %o0
	add %g5, 0x20, %o1
	call trb_start
	set T_NORMAL, %o4
	set 0x8000000, %g3		! no data for some seconds: reset
5:	ld [%g5 + 0x2C], %g1
	andcc %g1, 1, %g0
	be 6f
	nop
	subcc %g3, 1, %g3
	bne 5b
	nop
	ba fail
	mov 6, %o0
6:	ld [%g5 + 0x28], %g1		! what did not come
	set 0xffffff, %g2
	and %g1, %g2, %g1
	sub %i2, %g1, %g1
	st %g1, [%g5 + 0x600]
	ba bulk_send
	mov 4, %o3
not_in:
	cmp %g1, 0x47			! 'G' stream out: address 4..7, bytes 8..11 as one transfer
	bne not_out
	nop
	ld [%g3 + 4], %o2
	ld [%g3 + 8], %o3
	cmp %o3, 0
	be cmd_bad
	nop
	.ifdef FAR
	set 0x80000000, %g1
	cmp %o2, %g1
	bgeu far_out
	nop
	.endif
	set 0x70000000, %g1
	cmp %o2, %g1
	blu cmd_bad
	nop
	set 0x70200000, %g1		! up to the end of the memory
	cmp %o2, %g1
	bgeu cmd_bad
	nop
out_below:				! ends at %g1
	sub %g1, %o2, %g1
	cmp %o3, %g1
	bgu cmd_bad
	nop
	ba send_from
	nop
not_out:
	cmp %g1, 0x43			! 'C' call: 'C', addr 4..7, arg0 8..11, arg1 12..15; calls addr(arg0, arg1), replies with the returned %o0
	bne 1f
	nop
	ld [%g3 + 4], %g1
	set SCR_LO, %g2
	cmp %g1, %g2
	blu cmd_bad
	set SCR_HI, %g2
	cmp %g1, %g2
	bgeu cmd_bad
	andcc %g1, 3, %g0
	bne cmd_bad
	ld [%g3 + 8], %o0
	ld [%g3 + 12], %o1
	set 0x10003 | 0x200000, %g2	! flush the instruction cache so freshly loaded code is fetched
	sta %g2, [%g0] 2
	nop
	nop
	call %g1
	nop
	st %o0, [%g5 + 0x600]
	ba bulk_send
	mov 4, %o3
cmd_bad:
	set 0xBAD0BAD0, %g1
	st %g1, [%g5 + 0x600]
	ba bulk_send
	mov 4, %o3
	.ifdef FAR
far_in:					! %o3 bytes at %o2 in the memory outside the slices: 512 MB, 24 bits of length
	set 0xFFFE00, %g1
	cmp %o3, %g1
	bgu cmd_bad
	nop
	set 0xA0000000, %g1
	cmp %o2, %g1
	bgeu cmd_bad
	nop
	ba in_below
	nop
far_out:
	set 0xFFFE00, %g1
	cmp %o3, %g1
	bgu cmd_bad
	nop
	set 0xA0000000, %g1
	cmp %o2, %g1
	bgeu cmd_bad
	nop
	ba out_below
	nop
	.endif
1:	cmp %g1, 0x57			! 'W' poke
	bne 2f
	nop
	ld [%g3 + 4], %g2
	ld [%g3 + 8], %g1
	st %g1, [%g2]
	st %g1, [%g5 + 0x600]
	ba bulk_send
	mov 4, %o3
2:	cmp %g1, 0x52			! 'R' reset
	bne 3f
	nop
	ba fail
	mov 0, %o0
3:	add %g5, 0x600, %o0		! echo
	mov %g3, %o1
	call copy
	mov %o3, %o2
bulk_send:
	add %g5, 0x600, %o2
send_from:				! %o3 bytes from %o2
	mov 3, %o0
	add %g5, 0x30, %o1
	call trb_start
	set T_NORMAL, %o4
	.ifdef BULK_POLL
	set 0x400000, %g3
5:	ld [%g5 + 0x3C], %g1
	andcc %g1, 1, %g0
	be 6f
	nop
	subcc %g3, 1, %g3
	bne 5b
	nop
6:
	.ifdef POLL_REPORT		! test: code 2 if the IN TRB was never consumed, code 6 if the core cleared HWO
	cmp %g3, 0
	be pr_fail
	mov 2, %o0
	ba fail
	mov 6, %o0
pr_fail:
	ba fail
	mov 2, %o0
	.endif
	ba next_request
	nop
	.endif
	ba main_loop
	nop

bulk_in_ev:
	cmp %g2, 1
	bne main_loop
	nop
next_request:
	call arm_out
	nop
	ba main_loop
	nop

! ---- routines ----

! config_bulk: configure ep1 OUT (physical 2) and ep1 IN (physical 3) as 512-byte bulk, enable, arm OUT.
config_bulk:
	mov %o7, %l1
	mov 0, %o0			! start configuration, resource index 2
	set 0x20009, %o1
	mov 0, %o2
	call depcmd
	mov 0, %o3
	mov 2, %o0
	mov 1, %o1
	set 0x1004, %o2			! bulk, 512
	call depcmd
	set EP_1OUT, %o3
	mov 3, %o0
	mov 1, %o1
	.ifdef BULK_FIFO0
	set 0x1004, %o2		! test: bulk IN on TX FIFO 0
	.else
	set 0x21004, %o2		! bulk, 512, TX FIFO 1
	.endif
	call depcmd
	set EP_1IN, %o3
	mov 2, %o0
	mov 2, %o1
	mov 1, %o2
	call depcmd
	mov 0, %o3
	mov 3, %o0
	mov 2, %o1
	mov 1, %o2
	call depcmd
	mov 0, %o3
	ld [%g4 + DALEPENA], %g1
	or %g1, 0xc, %g1
	st %g1, [%g4 + DALEPENA]
	call arm_out
	nop
	jmpl %l1 + 8, %g0
	nop

! arm_out: queue a 512-byte receive on ep1 OUT.
arm_out:
	mov %o7, %l4
	mov 1, %i5
	mov 2, %o0
	add %g5, 0x20, %o1
	add %g5, 0x400, %o2
	set 512, %o3
	call trb_start
	set T_NORMAL, %o4
	jmpl %l4 + 8, %g0
	nop

! queue_setup: queue an 8-byte setup receive on ep0 OUT.
queue_setup:
	mov %o7, %l0
	mov 0, %o0
	mov %g5, %o1
	add %g5, 0x100, %o2
	mov 8, %o3
	call trb_start
	set T_SETUP, %o4
	jmpl %l0 + 8, %g0
	nop

! trb_start(%o0 physical ep, %o1 TRB, %o2 buffer, %o3 length, %o4 control): fill one TRB and start it.
trb_start:
	mov %o7, %l7
	.ifdef ALIAS_BUF			! test: IN buffers addressed through the 0x78xxxxxx alias
	andcc %o0, 1, %g0
	be 1f
	nop
	set 0x08000000, %g1
	add %o2, %g1, %o2
1:
	.endif
	st %o2, [%o1]
	st %g0, [%o1 + 4]
	st %o3, [%o1 + 8]
	st %o4, [%o1 + 12]
	mov %o1, %o3
	mov 0, %o2
	call depcmd
	mov 6, %o1
	.ifdef UPDX				! test: read back the resource index of the start and issue UPDATETRANSFER with it
	sll %o0, 4, %g1
	add %g1, 0x800, %g1
	add %g1, %g4, %g1
	ld [%g1 + 12], %g2
	srl %g2, 16, %g2
	and %g2, 0x7f, %g2
	sll %g2, 16, %o1
	or %o1, 7, %o1
	mov 0, %o2
	call depcmd
	mov 0, %o3
	.endif
	jmpl %l7 + 8, %g0
	nop

! depcmd(%o0 physical ep, %o1 command | param << 16, %o2 par0, %o3 par1): issue and wait. Leaf.
depcmd:
	sll %o0, 4, %g1
	add %g1, 0x800, %g1
	add %g1, %g4, %g1
	st %g0, [%g1]
	st %o3, [%g1 + 4]
	st %o2, [%g1 + 8]
	or %o1, 0x400, %g2		! CMDACT
	st %g2, [%g1 + 12]
	set 0x100000, %g3
1:	ld [%g1 + 12], %g2
	andcc %g2, 0x400, %g0
	be 2f
	nop
	subcc %g3, 1, %g3
	bne 1b
	nop
	and %o1, 0xf, %g2		! stuck: code 5 for a transfer start, 2 for anything else
	cmp %g2, 6
	be fail
	mov 5, %o0
	ba fail
	mov 2, %o0
2:	srl %g2, 12, %g2
	andcc %g2, 0xf, %g0
	bne fail
	mov 3, %o0
	retl
	nop

! aux_clock(%o0 enable bit, %o1 config word, %o2 register offset from 0x10F00000): stop, set, start. Leaf.
aux_clock:
	set 0x10F00000, %g2
	ld [%g2 + 0xF0], %g1
	andn %g1, %o0, %g1
	st %g1, [%g2 + 0xF0]
	add %g2, %o2, %g3
	st %o1, [%g3]
	or %g1, %o0, %g1
	retl
	st %g1, [%g2 + 0xF0]

! pause: about 1 ms at 600 MHz. Leaf.
pause:
	set 0x40000, %g1
1:	subcc %g1, 1, %g1
	bne 1b
	nop
	retl
	nop

! pause100: about 100 ms at 600 MHz. Leaf.
pause100:
	set 0x2000000, %g1
1:	subcc %g1, 1, %g1
	bne 1b
	nop
	retl
	nop

! copy(%o0 dst, %o1 src, %o2 bytes): byte copy. Leaf; leaves %o3 alone.
copy:
	cmp %o2, 0
	be 2f
	nop
1:	ldub [%o1], %g1
	stb %g1, [%o0]
	add %o1, 1, %o1
	subcc %o2, 1, %o2
	bne 1b
	add %o0, 1, %o0
2:	retl
	nop

! fail(%o0 units): wait, then reset the chip into the boot ROM.
fail:
	sll %o0, 27, %g1		! about 0.65 s per unit at 600 MHz
	cmp %g1, 0
	be 2f
	nop
1:	subcc %g1, 1, %g1
	bne 1b
	nop
2:	set 0x10F00020, %g2
	st %g0, [%g2]
3:	ba 3b
	nop

	.ifdef IDLE_ADDR
idle_report:
	set IDLE_ADDR, %g2
	ld [%g2], %g1
	srl %g1, IDLE_NIB * 4, %g1
	and %g1, 0xf, %o0
	add %o0, 1, %o0
	ba fail
	nop
	.endif

calword:
	.word 0x00c3a5f2

trap_handler:
	set 0x10F00020, %g2		! any trap: reset the chip into the boot ROM
	st %g0, [%g2]
	ba trap_handler
	nop

! ---- descriptors (each padded to a word; llvm-mc 18 cannot .balign in text here) ----
dev_desc:	! USB 2.0, vendor class, ep0 64, 1209:0001, bcdDevice 0.1, strings 1 and 2, one configuration
	.byte 18, 1, 0x00, 0x02, 0xff, 0, 0, 64, 0x09, 0x12, 0x01, 0x00, 0x01, 0x00, 1, 2, 0, 1
	.byte 0, 0			! pad to a word
cfg_desc:	! one interface, two 512-byte bulk endpoints, bus powered 100 mA
	.byte 9, 2, 32, 0, 1, 1, 0, 0x80, 50
	.byte 9, 4, 0, 0, 2, 0xff, 0, 0, 0
	.byte 7, 5, 0x81, 2, 0x00, 0x02, 0
	.byte 7, 5, 0x01, 2, 0x00, 0x02, 0
qual_desc:
	.byte 10, 6, 0x00, 0x02, 0xff, 0, 0, 64, 1, 0
	.byte 0, 0
str0:	.byte 4, 3, 0x09, 0x04
str1:	.byte 18, 3, 'C', 0, 'E', 0, 'S', 0, 'A', 0, 'R', 0, 'o', 0, 'p', 0, 's', 0
	.byte 0, 0
str2:	.byte 20, 3, 'm', 0, 'y', 0, 'r', 0, 'i', 0, 'a', 0, 'd', 0, '-', 0, 'f', 0, 'w', 0
image_end:
