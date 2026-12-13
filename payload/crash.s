! LEON payload that traps (illegal instruction): the trap handler must reset the chip into the boot ROM
	.text
	.global _start
_start:
	.word 0
	retl
	nop
