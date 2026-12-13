! LEON payload: returns arg0 + arg1 (called as a function: %o0, %o1 in, %o0 out)
	.text
	.global _start
_start:
	retl
	add %o0, %o1, %o0
