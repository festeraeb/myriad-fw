! Probe F: is the USB controller a Synopsys DWC3 at 0x12000000, and is the boot ROM's device still running?
! Answer comes back as delay: units = 1 + 2*A + 4*B, one unit = 2^26 loop passes (~0.9 s, caches on).
! A = GSNPSID (0x1200C120) top half is 0x5533 ("U3"); B = DCTL (0x1200C704) run/stop bit 31 set.
	.text
	.global _start
_start:
	set 0x1000F, %g1		! caches on
	sta %g1, [%g0] 2
	mov 1, %g5			! units
	set 0x1200C000, %g4
	ld [%g4 + 0x120], %g1
	srl %g1, 16, %g1
	set 0x5533, %g2
	cmp %g1, %g2
	bne 1f
	nop
	add %g5, 2, %g5
1:	ld [%g4 + 0x704], %g1
	cmp %g1, 0
	bge 2f				! bit 31 clear
	nop
	add %g5, 4, %g5
2:	sll %g5, 26, %g1
3:	subcc %g1, 1, %g1
	bne 3b
	nop
	set 0x10F00020, %g2
	st %g0, [%g2]
4:	ba 4b
	nop
