//! LEON side of the SHAVE bring-up: a position-fixed program the USB monitor calls as `f(op, arg)`.
//! All logic is in `crates/shave-ctl`, where it is also tested on the host; here are only the real loads and stores.
#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

use core::arch::{asm, global_asm};
use shave_ctl::{dispatch, Bus, STACK_TOP};

// Entry. The monitor keeps its state in %g4..%g7, %l and %i and has neither a stack nor a window handler (every trap
// resets the chip). So: keep those globals, allow all windows (%wim = 0; we nest far fewer than the 8 the LEON has),
// use our own stack, and put everything back.
global_asm!(
    ".section .text.entry,\"ax\"",
    ".global shave_entry",
    "shave_entry:",
    "sethi %hi({top}), %g1",
    "or %g1, %lo({top}), %g1",
    "st %g4, [%g1 + 0]",
    "st %g5, [%g1 + 4]",
    "st %g6, [%g1 + 8]",
    "st %g7, [%g1 + 12]",
    "st %o6, [%g1 + 16]",
    "st %o7, [%g1 + 20]",
    "rd %wim, %g2",
    "st %g2, [%g1 + 24]",
    "wr %g0, %g0, %wim",
    "nop",
    "nop",
    "nop",
    "call {main}",
    "sub %g1, 96, %sp",
    "sethi %hi({top}), %g1",
    "or %g1, %lo({top}), %g1",
    "ld [%g1 + 24], %g2",
    "wr %g2, %g0, %wim",
    "nop",
    "nop",
    "nop",
    "ld [%g1 + 0], %g4",
    "ld [%g1 + 4], %g5",
    "ld [%g1 + 8], %g6",
    "ld [%g1 + 12], %g7",
    "ld [%g1 + 16], %o6",
    "ld [%g1 + 20], %o7",
    "retl",
    "nop",
    ".text",
    top = const STACK_TOP,
    main = sym leon_main,
);

struct Chip;

impl Bus for Chip {
    #[inline(always)]
    fn rd(&mut self, addr: u32) -> u32 {
        unsafe { (addr as *const u32).read_volatile() }
    }
    #[inline(always)]
    fn wr(&mut self, addr: u32, val: u32) {
        unsafe { (addr as *mut u32).write_volatile(val) }
    }
    /// The loop of probe D: 206 million turns per second at 600 MHz with the instruction cache on (docs/HISTORY.md).
    #[inline(never)]
    fn delay_us(&mut self, us: u32) {
        unsafe {
            asm!("1: subcc {n}, 1, {n}", "bne 1b", "nop", n = inout(reg) (us << 8) => _, options(nostack));
        }
    }
}

#[no_mangle]
extern "C" fn leon_main(op: u32, arg: u32) -> u32 {
    dispatch(&mut Chip, op, arg)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // as every trap of the monitor: back to the boot ROM
    loop {
        Chip.wr(0x10F0_0020, 0);
    }
}
