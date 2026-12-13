! LEON payload: returns 1 + 2 + ... + arg0
	.text
	.global _start
_start:
	mov 0, %o2
1:	add %o2, %o0, %o2
	subcc %o0, 1, %o0
	bne 1b
	nop
	retl
	mov %o2, %o0
