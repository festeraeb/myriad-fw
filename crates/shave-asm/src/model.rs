//! A model of the few instructions we encode, to check programs before they meet a chip. It checks our programs
//! against our own reading of the instructions; it cannot prove that the MA2450 reads them the same way.

use crate::{Insn, Insn::*, I};

pub trait Mem {
    fn load(&mut self, addr: u32) -> u32;
    fn store(&mut self, addr: u32, val: u32);
}

/// Cycles from a load until its register may be read.
pub const LOAD_CYCLES: u64 = 7;
pub const DELAY_CYCLES: u64 = 6;

#[derive(Debug, PartialEq, Eq)]
pub struct Stop {
    pub reason: u8,
    /// Address of the stop instruction.
    pub pc: u32,
    pub cycles: u64,
}

/// Run from `pc` until a SWIH. Errors name what a real SHAVE would have done wrong with this program.
pub fn run(mem: &mut impl Mem, regs: &mut [u32; 32], mut pc: u32, max: u64) -> Result<Stop, String> {
    let mut ready = [0u64; 32];
    let mut now = 0u64;
    let mut jump: Option<(u32, u64)> = None;
    while now < max {
        if let Some((to, at)) = jump {
            if now == at {
                pc = to;
                jump = None;
            } else if now > at {
                return Err(format!("{pc:08x}: delay slots overrun"));
            }
        }
        let mut raw = [0u8; 8];
        for (i, r) in raw.iter_mut().enumerate() {
            let a = pc + i as u32;
            *r = (mem.load(a & !3) >> (8 * (a & 3))) as u8;
        }
        let (insn, len) = Insn::decode(&raw).ok_or(format!("{pc:08x}: unknown code {raw:02x?}"))?;
        let get = |r: I| {
            let k = r.0 as usize;
            if ready[k] > now {
                Err(format!("{pc:08x}: {insn:?} reads i{k} {} cycles too early", ready[k] - now))
            } else {
                Ok(regs[k])
            }
        };
        let mut set = None;
        let mut took = 1;
        match insn {
            Nop(n) => took = n as u64,
            Swih(reason) => return Ok(Stop { reason, pc, cycles: now }),
            Jmp(r, _) if jump.is_none() => jump = Some((get(r)?, now + 1 + DELAY_CYCLES)),
            Jmp(..) => return Err(format!("{pc:08x}: jump in a delay slot")),
            Add(d, a, b) => set = Some((d, get(a)?.wrapping_add(get(b)?), 1)),
            AddImm(d, a, v) => set = Some((d, get(a)?.wrapping_add(v as u32), 1)),
            Ldo32(_, d, b, _) | Ld32(_, d, b) => {
                let o = if let Ldo32(.., o) = insn { o as u32 } else { 0 };
                set = Some((d, mem.load(get(b)?.wrapping_add(o)), LOAD_CYCLES));
            }
            Sto32(_, s, b, _) | St32(_, s, b) => {
                let o = if let Sto32(.., o) = insn { o as u32 } else { 0 };
                let (v, at) = (get(s)?, get(b)?.wrapping_add(o));
                mem.store(at, v);
            }
        }
        if let Some((d, v, wait)) = set {
            regs[d.0 as usize] = v;
            ready[d.0 as usize] = now + wait;
        }
        now += took;
        pc += len as u32;
    }
    Err(format!("{pc:08x}: still running after {max} cycles"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{programs::*, Code, Lsu::L0};
    use std::collections::HashMap;

    #[derive(Default)]
    struct Ram(HashMap<u32, u32>);
    impl Mem for Ram {
        fn load(&mut self, a: u32) -> u32 {
            *self.0.get(&a).unwrap_or(&0)
        }
        fn store(&mut self, a: u32, v: u32) {
            self.0.insert(a, v);
        }
    }
    impl Ram {
        fn put(&mut self, at: u32, w: &[u32]) {
            for (i, &v) in w.iter().enumerate() {
                self.store(at + 4 * i as u32, v);
            }
        }
    }

    #[test]
    fn a_value_read_too_early_is_an_error() {
        let mut m = Ram::default();
        let mut c = Code::new();
        c.all(&[Ldo32(L0, I(1), I(2), 0), Nop(5), Add(I(3), I(1), I(1)), Swih(31), Nop(6)]);
        m.put(0x100, &c.words());
        assert!(run(&mut m, &mut [0x200; 32], 0x100, 1000).unwrap_err().contains("too early"));
    }

    #[test]
    fn sled_stops_at_its_end() {
        let mut m = Ram::default();
        let (code, at) = sled();
        m.put(CODE, &code);
        let s = run(&mut m, &mut [0; 32], CODE, 10_000).unwrap();
        assert_eq!((s.reason, s.pc), (31, CODE + at));
    }

    #[test]
    fn add_blocks_adds() {
        let mut m = Ram::default();
        let p = add_blocks();
        m.put(STUB, &stub());
        m.put(CODE, &p.code);
        let (a, b, out, list, n) = (0x8000, 0x9000, 0xA000, 0xB000, 64u32);
        for i in 0..n {
            m.store(a + 4 * i, i.wrapping_mul(0x9E37_79B9));
            m.store(b + 4 * i, !i);
        }
        for t in 0..n / TURN {
            m.store(list + 4 * t, CODE + if t + 1 < n / TURN { p.turn } else { p.finish });
        }
        m.put(0x7000, &[a, b, out, list, 0x7100, 0xD07E]);
        let mut regs = [0; 32];
        (regs[18], regs[30]) = (0x7000, STUB);
        let s = run(&mut m, &mut regs, CODE, 100_000).unwrap();
        assert_eq!((s.reason, s.pc, m.load(0x7100)), (31, STUB, 0xD07E));
        assert!((0..n).all(|i| m.load(out + 4 * i) == i.wrapping_mul(0x9E37_79B9).wrapping_add(!i)));
        assert_eq!(m.load(out + 4 * n), 0, "nothing after the block");
        println!("{} cycles per word in the model", s.cycles as f64 / n as f64);
    }
}
