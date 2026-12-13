! rd: read one 32-bit register in the state the boot ROM leaves it (caches on, boot ROM clock), report one
! nibble through the time until the stick comes back: (nibble + 1) * 2^25 loop passes (~0.46 s per step).
! Build with --defsym ADDR=<register> --defsym NIB=<0..7>. Read-only: nothing is written but the chip reset.
	.text
	.global _start
_start:
	set 0x1000F, %g1
	sta %g1, [%g0] 2
	set ADDR, %g2
	ld [%g2], %g1
	srl %g1, NIB * 4, %g1
	and %g1, 0xf, %g1
	add %g1, 1, %g1
	sll %g1, 25, %g1
1:	subcc %g1, 1, %g1
	bne 1b
	nop
	set 0x10F00020, %g2
	st %g0, [%g2]
2:	ba 2b
	nop
