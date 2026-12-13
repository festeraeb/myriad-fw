! Probe D: probe C plus LEON caches on. Probe C: move the system clock from the 12 MHz reference onto PLL0 at 600 MHz, then time a loop.
! PLL0 word (0x10F00050): bits 11+ = multiplier/2 - 1, bits 6..10 = input divider - 1, bit 2 = VCO range,
! bits 4..5 = log2 output divider. 12 MHz * 100 / (1 * 2) = 600 MHz -> 49<<11 | 1<<4 = 0x18810.
! If the PLL never locks we reset at once, so a fast return means "no lock".
	.text
	.global _start
_start:
	set 0x10F00000, %g4		! CPR base
1:	ld [%g4 + 0x54], %g1		! wait until PLL0 accepts a new setting
	andcc %g1, 2, %g0
	be 1b
	nop
	set 0x18810, %g1
	st %g1, [%g4 + 0x50]
	set 0x100000, %g3		! lock timeout
2:	ld [%g4 + 0x54], %g1
	andcc %g1, 1, %g0		! locked?
	bne 3f
	nop
	subcc %g3, 1, %g3
	bne 2b
	nop
	ba 9f				! no lock: reset now
	nop
3:
	set 0x1000F, %g1		! LEON cache control (ASI 2): I and D caches on, instruction burst fetch
	sta %g1, [%g0] 2
	set 0x00010001, %g1		! system clock divider 1/1
	st %g1, [%g4 + 0x30]
	ld [%g4 + 0x34], %g1		! clear bypass: run from PLL0
	andn %g1, 1, %g1
	st %g1, [%g4 + 0x34]
	set 0x20000000, %g1		! 2^29 loop
4:	subcc %g1, 1, %g1
	bne 4b
	nop
9:	st %g0, [%g4 + 0x20]		! chip reset
5:	ba 5b
	nop
