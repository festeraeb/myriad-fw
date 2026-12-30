; The few things the LEON program needs and an application cannot say in Blood 0.0.26: the entry, real bus accesses, a
; counted wait, and what happens on a trap. Own code; the entry and the wait are those of myriad-fw fw/src/lib.rs,
; instruction for instruction. build-leon-blood.sh puts the address of the stack in the place of @STACK_TOP@.
target datalayout = "e-m:e-p:32:32-i64:64-f128:64-n32-S64"
target triple = "sparcel-unknown-none-elf"

; Entry. The monitor keeps its state in %g4..%g7, %l and %i and has neither a stack nor a window handler (every trap
; resets the chip). So: keep those globals, allow all windows (%wim = 0; we nest far fewer than the 8 the LEON has), use
; our own stack, and put everything back.
module asm ".section .text.entry,\22ax\22"
module asm ".global shave_entry"
module asm "shave_entry:"
module asm "sethi %hi(@STACK_TOP@), %g1"
module asm "or %g1, %lo(@STACK_TOP@), %g1"
module asm "st %g4, [%g1 + 0]"
module asm "st %g5, [%g1 + 4]"
module asm "st %g6, [%g1 + 8]"
module asm "st %g7, [%g1 + 12]"
module asm "st %o6, [%g1 + 16]"
module asm "st %o7, [%g1 + 20]"
module asm "rd %wim, %g2"
module asm "st %g2, [%g1 + 24]"
module asm "wr %g0, %g0, %wim"
module asm "nop"
module asm "nop"
module asm "nop"
module asm "call leon_main"
module asm "sub %g1, 96, %sp"
module asm "sethi %hi(@STACK_TOP@), %g1"
module asm "or %g1, %lo(@STACK_TOP@), %g1"
module asm "ld [%g1 + 24], %g2"
module asm "wr %g2, %g0, %wim"
module asm "nop"
module asm "nop"
module asm "nop"
module asm "ld [%g1 + 0], %g4"
module asm "ld [%g1 + 4], %g5"
module asm "ld [%g1 + 8], %g6"
module asm "ld [%g1 + 12], %g7"
module asm "ld [%g1 + 16], %o6"
module asm "ld [%g1 + 20], %o7"
module asm "retl"
module asm "nop"
module asm ".text"

; One bus access each: exactly once, and in order with the others. That is what "volatile" says.
define i32 @hw_rd32(i32 %at) alwaysinline nounwind {
  %p = inttoptr i32 %at to ptr
  %v = load volatile i32, ptr %p, align 4
  ret i32 %v
}

define void @hw_wr32(i32 %at, i32 %v) alwaysinline nounwind {
  %p = inttoptr i32 %at to ptr
  store volatile i32 %v, ptr %p, align 4
  ret void
}

; The loop of probe D: 206 million turns per second at 600 MHz with the instruction cache on (docs/HISTORY.md of myriad-fw),
; so 256 turns are a little more than a microsecond.
define void @hw_wait_us(i32 %us) noinline nounwind {
  %n = shl i32 %us, 8
  %gone = call i32 asm sideeffect "1: subcc $0, 1, $0\0Abne 1b\0Anop", "=r,0,~{icc}"(i32 %n)
  ret void
}

; Blood checks its arithmetic and each `requires` while it runs, and calls one of these when a check fails. The two numbers
; say where; nobody can read them here, so do what every trap of the monitor does: reset the chip, back to the boot ROM.
define internal void @leon_reset() cold noinline noreturn nounwind {
  br label %again
again:
  store volatile i32 0, ptr inttoptr (i32 u0x10F00020 to ptr), align 4
  br label %again
}

define void @__blood_trap_integer_overflow_id(i32, i32) cold noreturn nounwind {
  call void @leon_reset()
  unreachable
}

define void @__blood_trap_shift_out_of_bounds_id(i32, i32) cold noreturn nounwind {
  call void @leon_reset()
  unreachable
}

define void @__blood_trap_requires_violation_id(i32, i32) cold noreturn nounwind {
  call void @leon_reset()
  unreachable
}

; Blood asks for "add and tell me if it did not fit". LLVM 18 makes nine SPARC instructions of that; the same said with
; a plain compare is three or four. build-leon-blood.sh puts these two in the place of llvm.uadd and llvm.usub.
define { i32, i1 } @leon_uadd(i32 %a, i32 %b) alwaysinline nounwind {
  %sum = add i32 %a, %b
  %most = xor i32 %b, -1
  %over = icmp ugt i32 %a, %most
  %r = insertvalue { i32, i1 } poison, i32 %sum, 0
  %q = insertvalue { i32, i1 } %r, i1 %over, 1
  ret { i32, i1 } %q
}

define { i32, i1 } @leon_usub(i32 %a, i32 %b) alwaysinline nounwind {
  %diff = sub i32 %a, %b
  %under = icmp ult i32 %a, %b
  %r = insertvalue { i32, i1 } poison, i32 %diff, 0
  %q = insertvalue { i32, i1 } %r, i1 %under, 1
  ret { i32, i1 } %q
}
