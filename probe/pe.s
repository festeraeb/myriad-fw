! Probe E: LEON caches on, clock left as the boot ROM set it, 2^29 loop, then chip reset.
	.text
	.global _start
_start:
	set 0x10F00000, %g4
	set 0x1000F, %g1		! LEON cache control (ASI 2): I and D caches on, instruction burst fetch
	sta %g1, [%g0] 2
	set 0x20000000, %g1
4:	subcc %g1, 1, %g1
	bne 4b
	nop
	st %g0, [%g4 + 0x20]
5:	ba 5b
	nop
