	.text
	.global _start
_start:
	set 0x10000000, %g1
1:	subcc %g1, 1, %g1
	bne 1b
	nop
	set 0x10F00020, %g2
	st %g0, [%g2]
2:	ba 2b
	nop
