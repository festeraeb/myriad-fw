//! A model of the stick: our monitor's commands, the registers the SHAVE bring-up touches, and SHAVEs that run the
//! few instructions of `shave-asm`. For checking our programs only. It behaves as we believe the chip does (spec
//! section 16); a pass here says nothing about the real one.

use crate::monitor::{to_words, Link};
use crate::usb::R;
use shave_asm::model::{self, Mem};
use shave_ctl::*;
use std::collections::HashMap;

/// Things that can be wrong with a chip, to see the stages notice.
#[derive(Clone, Copy, PartialEq, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum Defect {
    None,
    /// The island of this SHAVE never reports on.
    DeadIsland(u32),
    /// Stores are another instruction on this chip.
    OtherStore,
    /// This SHAVE gets one word of its block wrong, by one bit.
    BadWord(u32),
    /// This SHAVE does not start the program of stage d.
    Hangs(u32),
}

pub struct Chip {
    cmx: Vec<u32>,
    regs: HashMap<u32, u32>,
    pub defect: Defect,
    /// Every register write, in order.
    pub log: Vec<(u32, u32)>,
    /// What a real SHAVE would have done wrong with our programs.
    pub faults: Vec<String>,
}

impl Chip {
    /// `islands_on`: as the AIY kit reports after its boot ROM; false: as our stick does (spec section 15).
    pub fn new(islands_on: bool, defect: Defect) -> Chip {
        let regs = HashMap::from([
            (CPR, 0xE045_0BFF),
            (CPR + 4, 0xC4),
            (PWR + 0x20, if islands_on { 0 } else { 0x7FF8 }),
            (PWR + 0x24, if islands_on { 0xF_FFFF } else { 0xF_8007 }),
            (PWR + 0x28, if islands_on { 0xF_FFFF } else { 0xF_8007 }),
            (SCK + 0x50, 0x1_0000),
        ]);
        Chip { cmx: vec![0; CMX_BYTES as usize / 4], regs, defect, log: vec![], faults: vec![] }
    }

    fn reg(&self, a: u32) -> u32 {
        self.regs.get(&a).copied().unwrap_or(0)
    }

    fn powered(&self) -> u32 {
        let dead = if let Defect::DeadIsland(n) = self.defect { island(n) } else { 0 };
        self.reg(PWR + 0x24) & self.reg(PWR + 0x28) & !dead
    }

    /// The register block of SHAVE `n` answers.
    fn alive(&self, n: u32) -> bool {
        self.powered() & island(n) != 0
            && self.reg(PWR + 0x20) & island(n) == 0
            && self.reg(SCK + 0x48) & 1 << n != 0
            && self.reg(SCK + 0x50) & 1 << n != 0
            && self.reg(CPR) & CPR_UPA != 0
            && self.reg(CPR + 0x10) & CPR_UPA != 0
    }

    fn shave_of(a: u32) -> Option<u32> {
        (shave(0)..shave(SHAVES)).contains(&a).then(|| (a - shave(0)) >> 16)
    }

    fn cell(&mut self, a: u32, who: &str) -> Option<&mut u32> {
        if a & 3 != 0 || !(CMX..CMX + CMX_BYTES).contains(&a) {
            self.faults.push(format!("{who} reaches {a:#010x}"));
            return None;
        }
        self.cmx.get_mut((a - CMX) as usize / 4)
    }

    fn start(&mut self, n: u32) {
        let s = shave(n);
        if self.defect == Defect::Hangs(n) && self.reg(s + sreg::I0 + 4 * 18) == slice(n) + shave_asm::programs::DATA {
            return;
        }
        let at = |k: usize| s + sreg::I0 + 4 * k as u32;
        let mut regs: [u32; 32] = std::array::from_fn(|k| self.reg(at(k)));
        let pc = self.reg(s + sreg::PC);
        let result = model::run(&mut Core { chip: self, n }, &mut regs, pc, 10_000_000);
        for (k, v) in regs.into_iter().enumerate() {
            self.regs.insert(at(k), v);
        }
        match result {
            Ok(stop) => {
                self.regs.insert(s + sreg::HALT_REASON, 0x1000 | (stop.reason as u32) << 13);
                self.regs.insert(s + sreg::PC, stop.pc);
            }
            Err(e) => self.faults.push(format!("SHAVE {n}: {e}")),
        }
    }
}

struct Core<'a> {
    chip: &'a mut Chip,
    n: u32,
}

impl Mem for Core<'_> {
    fn load(&mut self, a: u32) -> u32 {
        self.chip.cell(a, "a SHAVE").map_or(0, |c| *c)
    }
    fn store(&mut self, a: u32, mut v: u32) {
        match self.chip.defect {
            Defect::OtherStore => return,
            Defect::BadWord(n) if n == self.n && a == slice(n) + 0x1_2340 => v ^= 1,
            _ => {}
        }
        if let Some(c) = self.chip.cell(a, "a SHAVE") {
            *c = v;
        }
    }
}

impl Bus for Chip {
    fn rd(&mut self, a: u32) -> u32 {
        if a >= CMX {
            return self.cell(a, "the LEON").map_or(0, |c| *c);
        }
        match Self::shave_of(a) {
            Some(n) if !self.alive(n) => 0,
            _ if a == PWR + 0x2C => 0xFF60_0000 | self.powered(),
            _ => self.reg(a),
        }
    }

    fn wr(&mut self, a: u32, v: u32) {
        if a >= CMX {
            if let Some(c) = self.cell(a, "the LEON") {
                *c = v;
            }
            return;
        }
        self.log.push((a, v));
        // set and clear registers
        for (set, clear, at) in [(CPR + 0x08, CPR + 0x28, CPR), (SCK + 0x54, SCK + 0x58, SCK + 0x48)] {
            if a == set || a == clear {
                let old = self.reg(at);
                self.regs.insert(at, if a == set { old | v } else { old & !v });
                return;
            }
        }
        if let Some(n) = Self::shave_of(a) {
            if self.alive(n) {
                self.regs.insert(a, v);
                if a == shave(n) + sreg::CTRL && v == CTRL_RUN {
                    self.start(n);
                }
            }
            return;
        }
        self.regs.insert(a, v);
    }

    fn delay_us(&mut self, _: u32) {}
}

impl Link for Chip {
    fn ask(&mut self, q: &[u8]) -> R<Vec<u8>> {
        let w = to_words(q);
        let bad = 0xBAD0_BAD0u32;
        let reply = match q[0] {
            b'P' => self.rd(w[1]),
            b'L' if w[1] >= SCRATCH.0 && w[1] <= SCRATCH.1 - 512 => {
                for (i, &v) in w[4..].iter().enumerate() {
                    self.wr(w[1] + 4 * i as u32, v);
                }
                4 * (w.len() - 4) as u32
            }
            b'C' if w[1] == PAYLOAD => dispatch(self, w[2], w[3]),
            b'D' if w[2].is_multiple_of(4) && (4..=512).contains(&w[2]) => {
                return Ok((0..w[2] / 4).flat_map(|i| self.rd(w[1] + 4 * i).to_le_bytes()).collect());
            }
            _ => bad,
        };
        Ok(reply.to_le_bytes().to_vec())
    }
    fn model(&self) -> bool {
        true
    }
}

/// The chip as another program plays it (`tools/check_leon.py`): requests and replies with a 2-byte length.
pub struct Remote(pub std::os::unix::net::UnixStream);

impl Link for Remote {
    fn ask(&mut self, q: &[u8]) -> R<Vec<u8>> {
        use std::io::{Read, Write};
        let mut talk = || -> std::io::Result<Vec<u8>> {
            self.0.write_all(&(q.len() as u16).to_le_bytes())?;
            self.0.write_all(q)?;
            let mut n = [0; 2];
            self.0.read_exact(&mut n)?;
            let mut reply = vec![0; u16::from_le_bytes(n) as usize];
            self.0.read_exact(&mut reply)?;
            Ok(reply)
        };
        talk().map_err(|e| format!("emulator: {e}"))
    }
    fn model(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Monitor;
    use crate::stages::{self, Options};

    fn try_chip(islands_on: bool, power: bool, defect: Defect) -> (R<()>, Chip) {
        let mut m = Monitor { link: Chip::new(islands_on, defect) };
        m.install(&[0x0100_0000; 8]).unwrap();
        let r = stages::run(&mut m, &Options { power, until: 'e' });
        (r, m.link)
    }
    fn power_writes(c: &Chip) -> usize {
        c.log.iter().filter(|w| w.0 & !0xFFFF == PWR & !0xFFFF).count()
    }

    #[test]
    fn all_stages_pass_with_islands_off() {
        let (r, c) = try_chip(false, true, Defect::None);
        assert_eq!((r, c.faults.clone()), (Ok(()), vec![]));
        assert_eq!(power_writes(&c), 36, "three writes for each of 12 islands");
    }

    #[test]
    fn all_stages_pass_with_islands_on_and_no_power_writes() {
        let (r, c) = try_chip(true, false, Defect::None);
        assert_eq!((r, c.faults.clone(), power_writes(&c)), (Ok(()), vec![], 0));
    }

    /// The plain command must not touch power, nor anything else, on a stick with its islands off.
    #[test]
    fn without_permission_nothing_is_written() {
        let (r, c) = try_chip(false, false, Defect::None);
        assert!(r.unwrap_err().contains("--power-on"));
        assert_eq!(c.log, []);
    }

    #[test]
    fn defects_end_the_run_at_the_right_stage() {
        for (defect, want) in [
            (Defect::DeadIsland(0), "stage a"),
            (Defect::OtherStore, "stage b"),
            (Defect::DeadIsland(7), "stage c"),
            (Defect::Hangs(9), "stage d"),
            (Defect::BadWord(5), "stage e"),
        ] {
            let e = try_chip(false, true, defect).0.unwrap_err();
            assert!(e.starts_with(want), "{defect:?}: {e}");
        }
        assert!(try_chip(false, true, Defect::BadWord(5)).0.unwrap_err().contains("1 of 49152 wrong, first part 5, word 2256"));
        assert!(try_chip(false, true, Defect::OtherStore).0.unwrap_err().contains("LSU0.STO.32"));
    }

    /// Only registers named in the bring-up are ever written, and never the PLL, dividers or anything else.
    #[test]
    fn writes_stay_on_the_known_registers() {
        let c = try_chip(false, true, Defect::None).1;
        for &(a, v) in &c.log {
            let known = match Chip::shave_of(a) {
                Some(_) => {
                    let o = a & 0xFFFF;
                    [0, 0x20, 0x24, 0x1000, 0x1010, 0x1024, 0x1058, 0x6000, 0x7000].contains(&o)
                        || (0x1180..0x1200).contains(&o)
                }
                None => [CPR + 8, CPR + 0x28, CPR + 0x10, SCK + 0x50, SCK + 0x54, SCK + 0x58, PWR + 0x20, PWR + 0x24, PWR + 0x28]
                    .contains(&a),
            };
            assert!(known, "{a:#010x} <- {v:#010x}");
        }
        for (a, v) in c.log.iter().filter(|w| w.0 == CPR + 8 || w.0 == CPR + 0x28) {
            assert_eq!(*v, CPR_UPA, "{a:#010x}");
        }
    }

    /// Only SHAVEs that can answer are touched, the power only with the key, and all of them come up again afterwards.
    #[test]
    fn shut_down_and_up_again() {
        let mut m = Monitor { link: Chip::new(false, Defect::None) };
        m.install(&[0x0100_0000; 8]).unwrap();
        assert_eq!(m.shut_down(true), Ok(0));
        assert_eq!(m.link.log, [], "nothing was up, nothing is written");
        for n in [0, 3, 11] {
            assert_eq!(m.bring_up(n, true), Ok(OK));
        }
        m.link.log.clear();
        assert_eq!(m.shut_down(false), Ok(0x809));
        assert_eq!(m.link.log, [0, 3, 11].map(|n| (shave(n) + sreg::CTRL, CTRL_HALT)));
        assert_eq!(m.shut_down(true), Ok(0x809));
        let state = |c: &Chip| [PWR + 0x20, PWR + 0x24, PWR + 0x28].map(|a| c.reg(a));
        assert_eq!((state(&m.link), m.link.powered() & 0x7FF8), (state(&Chip::new(false, Defect::None)), 0));
        assert_eq!(m.shut_down(true), Ok(0));
        assert_eq!(stages::run(&mut m, &Options { power: true, until: 'e' }), Ok(()));
        assert_eq!((m.shut_down(true), m.link.powered() & 0x7FF8), (Ok(0xFFF), 0));
        assert_eq!(m.link.faults, [""; 0]);
    }
}
