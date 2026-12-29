//! The test programs. SHAVE n runs from its own CMX slice; every address is passed in, nothing is position dependent.
//!
//! Slice: +0 stop stub, +0x40 second stop stub, +0x100 code, +0x8000 data.
//! Timing rules used (spec section 17): a loaded value is used 8 or more cycles after the last load, a jump has 6
//! delay cycles which hold nothing but NOP 6, and stores get 8 cycles before the SHAVE stops.

use crate::{Code, Insn, Insn::*, Lsu::*, I};

pub const STUB: u32 = 0;
pub const STUB2: u32 = 0x40;
pub const CODE: u32 = 0x100;
pub const DATA: u32 = 0x8000;

const DONE: Insn = Nop(8);
/// i18: argument. i30: address of the stop stub. Both set by the LEON.
const ARG: I = I(18);
const RET: I = I(30);

/// The stop stub, padded to a fetch line.
pub fn stub() -> Vec<u32> {
    let mut c = Code::new();
    c.all(&[Swih(0x1F), Nop(6)]);
    c.align();
    c.words()
}

/// Only instructions known on the MA2450: a row of NOP 6, then the stop. Proves that a SHAVE fetches and runs.
/// Returns the code and the offset of the stop in it.
pub fn sled() -> (Vec<u32>, u32) {
    let mut c = Code::new();
    for _ in 0..64 {
        c.put(Nop(6));
    }
    let at = c.align();
    c.all(&[Swih(0x1F), Nop(6)]);
    (c.words(), at)
}

/// One instruction, a long wait, then the stop in the same code. Offset of the stop as in [`sled`].
pub fn probe(insn: Insn) -> (Vec<u32>, u32) {
    probe_bytes(&insn.encode())
}

/// [`probe`] for machine code this crate has no name for.
pub fn probe_bytes(insn: &[u8]) -> (Vec<u32>, u32) {
    let mut c = Code { bytes: insn.to_vec() };
    // only the NOP known on the MA2450
    while c.bytes.len() < 32 {
        c.put(Nop(6));
    }
    c.all(&[Swih(0x1F), Nop(6)]);
    (c.words(), 32)
}

/// Stage b and c: store the word in i17 at [i18], stop.
pub fn store_word() -> (Vec<u32>, u32) {
    probe(Sto32(L0, I(17), ARG, 0))
}

/// Stage d. i18 -> { index, addend, out address, done mark }. Writes index and index + addend, then the mark.
pub fn index_and_sum() -> Vec<u32> {
    let mut c = Code::new();
    c.all(&[
        Ldo32(L0, I(1), ARG, 0),
        Ldo32(L0, I(2), ARG, 4),
        Ldo32(L0, I(3), ARG, 8),
        Ldo32(L0, I(4), ARG, 12),
        DONE,
        Add(I(5), I(1), I(2)),
        Nop(2),
        Sto32(L0, I(1), I(3), 0),
        Sto32(L0, I(5), I(3), 4),
        DONE,
        Sto32(L0, I(4), I(3), 8),
        DONE,
        Jmp(RET, 1),
        Nop(6),
    ]);
    c.words()
}

/// Words one turn of [`add_blocks`] adds.
pub const TURN: u32 = 4;

/// Offsets in the code of [`add_blocks`].
pub struct AddBlocks {
    pub code: Vec<u32>,
    pub turn: u32,
    pub finish: u32,
}

/// Stage e. out[i] = a[i] + b[i] on 32-bit words.
/// i18 -> { a, b, out, address of the turn list, mark address, mark }.
/// The turn list holds the address to jump to after each turn: `turn` for one more, `finish` at the end. That way the
/// loop needs no compare and no conditional branch, two instruction kinds less to guess.
pub fn add_blocks() -> AddBlocks {
    let (a, b, out, list, mark_at, mark, next) = (I(1), I(2), I(3), I(4), I(5), I(6), I(7));
    let mut c = Code::new();
    for (k, r) in [a, b, out, list, mark_at, mark].into_iter().enumerate() {
        c.put(Ldo32(L0, r, ARG, 4 * k as u16));
    }
    c.put(DONE);
    let turn = c.align();
    for k in 0..TURN as u8 {
        c.put(Ldo32(L0, I(8 + k), a, 4 * k as u16));
        c.put(Ldo32(L0, I(12 + k), b, 4 * k as u16));
    }
    c.put(Ldo32(L0, next, list, 0));
    c.put(DONE);
    for k in 0..TURN as u8 {
        c.put(Add(I(20 + k), I(8 + k), I(12 + k)));
    }
    c.put(AddImm(a, a, 16));
    c.put(AddImm(b, b, 16));
    c.put(AddImm(list, list, 4));
    c.put(Nop(2));
    for k in 0..TURN as u8 {
        c.put(Sto32(L0, I(20 + k), out, 4 * k as u16));
    }
    c.put(Nop(2));
    c.put(AddImm(out, out, 16));
    c.put(Nop(2));
    c.all(&[Jmp(next, 1), Nop(6)]);
    let finish = c.align();
    c.all(&[DONE, Sto32(L0, mark, mark_at, 0), DONE, Jmp(RET, 1), Nop(6)]);
    AddBlocks { code: c.words(), turn, finish }
}
