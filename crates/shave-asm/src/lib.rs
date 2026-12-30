//! A very small SHAVE encoder: only the instructions our test programs need, one instruction per packet.
//!
//! Every form here was run on our MA2450 with each bit of its register and number fields (stage b of `tools/shave12.sh`,
//! spec section 17, which also says where each form was first published). Stop, wait, jump and add are read as on the
//! newer NPU 5000. **Load and store are not**: they have the layout of the NPU 3720, register fields one bit lower.
//!
//! Form of a one-unit packet, little endian: low 4 bits say which pair of units, then two 2-bit sizes, then the body.
#![forbid(unsafe_code)]

pub mod asm;
pub mod f16;
pub mod isa;
pub mod model;
pub mod programs;
pub mod sched;
pub mod sim;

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
}
use Insn::*;

/// Largest load/store offset we use; stage b tries every bit of it. The field goes on above.
pub const MAX_OFFSET: u16 = 2044;

fn reg(r: I) -> u64 {
    assert!(r.0 < 32, "no register i{}", r.0);
    r.0 as u64
}

/// Load (op 2) and store (op 6). The register fields sit one bit lower than on the NPU 5000 and the offset counts bytes.
fn mem(op: u64, u: Lsu, data: I, base: I, offset: u16) -> u64 {
    assert!(offset.is_multiple_of(4) && offset <= MAX_OFFSET, "offset {offset}");
    let unit = if u == Lsu::L0 { 0xC2 } else { 0xC9 };
    unit | op << 8 | reg(data) << 12 | reg(base) << 17 | 5 << 22 | (offset as u64) << 25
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
            Ldo32(u, d, b, o) => (mem(2, u, d, b, o), 5),
            Sto32(u, s, b, o) => (mem(6, u, s, b, o), 5),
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
        let off = (w >> 25 & 0x7FFF) as u16;
        // every candidate must encode back to the same bytes, so a field we do not know cannot slip through
        let guess = match w & 0xFF {
            b if b & 15 == 0 => Nop((b >> 4) as u8 + 1),
            0x47 if w >> 8 & 7 == 5 => Swih((w >> 11 & 31) as u8),
            0x47 => Jmp(r(11), (w >> 16) as u8),
            0xC6 if w >> 31 & 1 == 1 => AddImm(r(18), r(13), (w >> 23 & 0x7F) as u8),
            0xC6 => Add(r(18), r(13), r(23)),
            0xC2 | 0xC9 if off > MAX_OFFSET || !off.is_multiple_of(4) => return None,
            0xC2 | 0xC9 if w >> 8 & 15 == 2 => Ldo32(u, r(12), r(17), off),
            0xC2 | 0xC9 => Sto32(u, r(12), r(17), off),
            _ => return None,
        };
        if matches!(guess, Nop(n) if n > 8) {
            return None;
        }
        let bytes = guess.encode();
        (bytes.len() <= code.len() && code[..bytes.len()] == bytes[..]).then_some((guess, bytes.len()))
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
    }

    /// Single values from the published table and notes of one newer chip (nfcxx, NPU 5000).
    #[test]
    fn agrees_with_the_published_samples() {
        for (insn, want) in [
            (Jmp(I(30), 0), "47 f1 00"),
            (Jmp(I(30), 1), "47 f1 01"),
            (Add(I(1), I(2), I(3)), "c6 40 84 01"),
            (AddImm(I(19), I(19), 16), "c6 60 4e 88"),
        ] {
            assert_eq!(hex(insn), want, "{insn:?}");
        }
    }

    /// Load and store as MA2450 code has them: a return address (i30) kept 4 below the top of a 16-byte frame (i19).
    /// The first line is the form published for the NPU 3720 (npunlock-work, MIT), which loaded [i18] on our stick.
    #[test]
    fn loads_and_stores_are_the_ma2450_ones() {
        for (insn, want) in [
            (Ldo32(L0, I(5), I(18), 0), "c2 52 64 01 00"),
            (Ldo32(L0, I(30), I(19), 12), "c2 e2 67 19 00"),
            (Sto32(L1, I(30), I(19), 12), "c9 e6 67 19 00"),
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
