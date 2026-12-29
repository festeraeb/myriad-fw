//! A very small SHAVE encoder: only the instructions our test programs need, one instruction per packet.
//!
//! **What is known about each encoding** (see [`Insn::evidence`] and spec section 17):
//! * `BRU.SWIH 0x1f` followed by `NOP 6` is `47 fd 00 50`: stated for the MA2450 and run on one (ZeroMips/aiy-myriad,
//!   MIT, `host/shv.py` and `shave/src/halt.s`).
//! * Everything else is published for a newer SHAVE (Intel NPU 5000; take-cheeze/nfcxx, MIT, `tools/npu-isa`). That
//!   table also gives exactly `47 fd 00` for `BRU.SWIH 0x1f`, and Movidius' patent US 11,579,872 describes the same
//!   header form for the Myriad family, so it is a good candidate. It is **unproven on the MA2450** until the probes ran.
//! * Loads and stores are the weak point: the notes on another newer chip (NPU 3720, npunlock-work) state other forms
//!   for them, while the jump agrees. So one of the two chips differs from the MA2450 here, perhaps both.
//!
//! Form of a one-unit packet, little endian: low 4 bits say which pair of units, then two 2-bit sizes, then the body.
#![forbid(unsafe_code)]

pub mod model;
pub mod programs;

/// Integer register i0..i31.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct I(pub u8);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lsu {
    L0,
    L1,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Insn {
    /// Wait 1..=8 cycles.
    Nop(u8),
    /// Stop with a reason.
    Swih(u8),
    /// Jump to the address in a register; six delay cycles follow. The byte is the size of the delay code.
    Jmp(I, u8),
    /// d = a + b
    Add(I, I, I),
    /// d = a + 0..=127
    AddImm(I, I, u8),
    /// d = [base + offset]
    Ldo32(Lsu, I, I, u16),
    /// [base + offset] = s
    Sto32(Lsu, I, I, u16),
    /// d = [base]
    Ld32(Lsu, I, I),
    /// [base] = s
    St32(Lsu, I, I),
}
use Insn::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Evidence {
    /// Stated for the MA2450 and run on one.
    Ma2450,
    /// Published for a newer SHAVE only.
    NewerChip,
}

/// Largest load/store offset we use. The published measurements cover 8..2048 for loads.
pub const MAX_OFFSET: u16 = 2044;

fn reg(r: I) -> u64 {
    assert!(r.0 < 32, "no register i{}", r.0);
    r.0 as u64
}

fn mem(op: u64, u: Lsu, data: I, base: I) -> u64 {
    let unit = if u == Lsu::L0 { 2 } else { 9 };
    op | unit | reg(data) << 13 | reg(base) << 18
}

fn offset(o: u16) -> u64 {
    assert!(o.is_multiple_of(4) && o <= MAX_OFFSET, "offset {o}");
    (o as u64 >> 2) << 23
}

impl Insn {
    pub fn encode(self) -> Vec<u8> {
        let (word, len) = match self {
            Nop(n) => {
                assert!((1..=8).contains(&n), "NOP {n}");
                ((n as u64 - 1) << 4, 1)
            }
            Swih(r) => {
                assert!(r < 32, "SWIH {r}");
                (0x547 | (r as u64) << 11, 3)
            }
            Jmp(r, delay) => (0x147 | reg(r) << 11 | (delay as u64) << 16, 3),
            Add(d, a, b) => (0xC6 | reg(a) << 13 | reg(d) << 18 | reg(b) << 23, 4),
            AddImm(d, a, v) => {
                assert!(v < 128, "immediate {v}");
                (0x8000_00C6 | reg(a) << 13 | reg(d) << 18 | (v as u64) << 23, 4)
            }
            Ldo32(u, d, b, o) => (mem(0x1C_0000_02C0, u, d, b) | offset(o), 5),
            Sto32(u, s, b, o) => (mem(0x1C_0000_06C0, u, s, b) | offset(o), 5),
            Ld32(u, d, b) => (mem(0x0380_1D40, u, d, b), 4),
            St32(u, s, b) => (mem(0x0380_1940, u, s, b), 4),
        };
        word.to_le_bytes()[..len].to_vec()
    }

    /// Read one instruction; `None` for anything this crate does not encode.
    pub fn decode(code: &[u8]) -> Option<(Insn, usize)> {
        let mut raw = [0u8; 8];
        let have = code.len().min(5);
        raw[..have].copy_from_slice(&code[..have]);
        let w = u64::from_le_bytes(raw);
        let r = |at: u32| I((w >> at & 31) as u8);
        let u = if w & 15 == 2 { Lsu::L0 } else { Lsu::L1 };
        let off = ((w >> 23 & 0x7FF) << 2) as u16;
        // every candidate must encode back to the same bytes, so a field we do not know cannot slip through
        let guess = match w & 0xFF {
            b if b & 15 == 0 => Nop((b >> 4) as u8 + 1),
            0x47 if w >> 8 & 7 == 5 => Swih((w >> 11 & 31) as u8),
            0x47 => Jmp(r(11), (w >> 16) as u8),
            0xC6 if w >> 31 & 1 == 1 => AddImm(r(18), r(13), (w >> 23 & 0x7F) as u8),
            0xC6 => Add(r(18), r(13), r(23)),
            0xC2 | 0xC9 if off > MAX_OFFSET => return None,
            0xC2 | 0xC9 if w >> 8 & 31 == 2 => Ldo32(u, r(13), r(18), off),
            0xC2 | 0xC9 => Sto32(u, r(13), r(18), off),
            0x42 | 0x49 if w >> 8 & 31 == 0x1D => Ld32(u, r(13), r(18)),
            0x42 | 0x49 => St32(u, r(13), r(18)),
            _ => return None,
        };
        if matches!(guess, Nop(n) if n > 8) {
            return None;
        }
        let bytes = guess.encode();
        (bytes.len() <= code.len() && code[..bytes.len()] == bytes[..]).then_some((guess, bytes.len()))
    }

    pub fn evidence(self) -> Evidence {
        match self {
            Swih(0x1F) | Nop(6) => Evidence::Ma2450,
            _ => Evidence::NewerChip,
        }
    }
}

/// Code for one place in memory.
#[derive(Default, Clone)]
pub struct Code {
    pub bytes: Vec<u8>,
}

impl Code {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn put(&mut self, insn: Insn) -> &mut Self {
        self.bytes.extend(insn.encode());
        self
    }
    pub fn all(&mut self, list: &[Insn]) -> &mut Self {
        for &i in list {
            self.put(i);
        }
        self
    }
    /// Fill with NOPs up to a 16-byte line and return the offset: jump targets start a fetch line.
    pub fn align(&mut self) -> u32 {
        while !self.bytes.len().is_multiple_of(16) {
            self.put(Nop(1));
        }
        self.bytes.len() as u32
    }
    /// Little-endian words, padded with zeros.
    pub fn words(&self) -> Vec<u32> {
        let word = |c: &[u8]| c.iter().rev().fold(0, |w, &b| w << 8 | b as u32);
        self.bytes.chunks(4).map(word).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Lsu::*;

    fn hex(i: Insn) -> String {
        i.encode().iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
    }

    /// The only machine code published for the MA2450 itself.
    #[test]
    fn stop_stub_is_the_ma2450_one() {
        let mut c = Code::new();
        c.all(&[Swih(0x1F), Nop(6)]);
        assert_eq!(c.bytes, [0x47, 0xFD, 0x00, 0x50]);
        assert!([Swih(0x1F), Nop(6)].iter().all(|i| i.evidence() == Evidence::Ma2450));
    }

    /// Single values from the published table and notes of one newer chip (nfcxx, NPU 5000).
    #[test]
    fn agrees_with_the_published_samples() {
        for (insn, want) in [
            (Jmp(I(30), 0), "47 f1 00"),
            (Jmp(I(30), 1), "47 f1 01"),
            (Add(I(1), I(2), I(3)), "c6 40 84 01"),
            (AddImm(I(19), I(19), 16), "c6 60 4e 88"),
            (Ldo32(L0, I(27), I(19), 4), "c2 62 cf 00 1c"),
            (Sto32(L1, I(29), I(19), 12), "c9 a6 cf 01 1c"),
        ] {
            assert_eq!(hex(insn), want, "{insn:?}");
        }
    }

    #[test]
    fn decode_undoes_encode() {
        let regs = [0, 1, 7, 8, 15, 16, 30, 31].map(I);
        let mut all: Vec<Insn> = (1..=8).map(Nop).chain((0..32).map(Swih)).collect();
        for a in regs {
            all.extend([Jmp(a, 0), Jmp(a, 1)]);
            for b in regs {
                all.extend([AddImm(a, b, 0), AddImm(a, b, 127)]);
                all.extend(regs.map(|c| Add(a, b, c)));
                for u in [L0, L1] {
                    all.extend([Ld32(u, a, b), St32(u, a, b)]);
                    for o in [0, 4, 8, 1024, MAX_OFFSET] {
                        all.extend([Ldo32(u, a, b, o), Sto32(u, a, b, o)]);
                    }
                }
            }
        }
        for i in all {
            let bytes = i.encode();
            assert_eq!(Insn::decode(&bytes), Some((i, bytes.len())), "{}", hex(i));
            assert!(i == Nop(1) || Insn::decode(&bytes[..bytes.len() - 1]).is_none_or(|(d, _)| d != i));
        }
    }

    #[test]
    fn unknown_code_is_refused() {
        for bad in [&[0x07u8][..], &[0x80], &[0x47, 0xFD, 0x01, 0x50], &[0xC2, 0x03, 0, 0, 0], &[0xFF; 5], &[]] {
            assert_eq!(Insn::decode(bad), None, "{bad:02x?}");
        }
    }
}
