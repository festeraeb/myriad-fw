//! The stick as the host sees it: our monitor's commands and the LEON program as they are, with the exact model of the
//! SHAVEs (`shave_asm::sim`) behind them. For trying the whole way of a network without a stick; a pass says that our
//! programs fit together, and its cycles know nothing of waiting for memory.

use crate::monitor::{to_words, Link};
use crate::net::TIMER;
use crate::usb::R;
use shave_asm::sim::{Machine, CMX_BYTES};
use shave_ctl::*;
use std::collections::HashMap;

pub struct Board {
    pub machine: Machine,
    regs: HashMap<u32, u32>,
    /// What a real chip would have done wrong with our programs.
    pub faults: Vec<String>,
    /// The memory outside the slices was written, and the cache in front of it still holds what was there.
    stale: bool,
}

impl Board {
    pub fn new() -> Board {
        Board { machine: Machine::new(SHAVES as usize), regs: HashMap::from([(PWR + 0x24, 0xF_FFFF), (PWR + 0x28, 0xF_FFFF), (CPR, CPR_UPA), (CPR + 0x10, CPR_UPA), (SCK + 0x48, 0xFFF), (SCK + 0x50, 0xFFFF_FFFF)]), faults: vec![], stale: false }
    }

    fn in_memory(&mut self, a: u32, n: usize) -> bool {
        if a & 3 == 0 && a >= FAR && (a - FAR) as usize + n <= FAR_BYTES as usize {
            self.touch(a, n);
            return true;
        }
        let good = a & 3 == 0 && a >= CMX && (a - CMX) as usize + n <= CMX_BYTES;
        if !good {
            self.faults.push(format!("{n} bytes at {a:#010x}"));
        }
        good
    }

    /// The model keeps the memory outside the slices only as far as it was used.
    pub fn touch(&mut self, a: u32, n: usize) {
        let end = (a - FAR) as usize + n;
        if self.machine.far.len() < end {
            self.machine.far.resize(end, 0);
        }
    }

    /// Bytes from the host.
    pub fn arrive(&mut self, a: u32, data: &[u8]) {
        self.stale |= a >= FAR;
        self.machine.put(a, data);
    }

    /// The LEON looks after the SHAVEs: they have had all the time they needed.
    pub fn finish(&mut self) {
        if self.machine.cores.iter().all(|c| c.stopped.is_some()) {
            return;
        }
        let mine = |m: &Machine| m.bytes(LEON, (CMX + CMX_BYTES as u32 - LEON) as usize).to_vec();
        let before = mine(&self.machine);
        if let Err(e) = self.machine.run(300_000_000) {
            self.faults.push(e);
            self.machine.cores.iter_mut().for_each(|c| c.stopped = c.stopped.or(Some(0)));
        }
        if let Some(k) = mine(&self.machine).iter().zip(&before).position(|(a, b)| a != b) {
            self.faults.push(format!("a SHAVE wrote into the monitor or the program of the LEON, at {:#010x}", LEON + k as u32));
        }
    }
}

fn shave_of(a: u32) -> Option<(usize, u32)> {
    (shave(0)..shave(SHAVES)).contains(&a).then(|| (((a - shave(0)) >> 16) as usize, a & 0xFFFF))
}

impl Bus for Board {
    fn rd(&mut self, a: u32) -> u32 {
        if a >= CMX {
            // a program may wait for a word in memory
            if a < SLICES_END {
                self.finish();
            }
            return if self.in_memory(a, 4) { to_words(self.machine.bytes(a, 4))[0] } else { 0 };
        }
        match shave_of(a) {
            Some((n, sreg::PC)) => {
                self.finish();
                self.machine.cores[n].pc
            }
            Some((n, sreg::HALT_REASON)) => self.machine.cores[n].stopped.map_or(0, |r| 0x1000 | r << 13),
            Some((n, o)) if (sreg::I0..sreg::I0 + 128).contains(&o) => self.machine.cores[n].i[(o - sreg::I0) as usize / 4],
            Some((n, o)) if (sreg::V0..sreg::V0 + 512).contains(&o) => {
                let o = (o - sreg::V0) as usize;
                to_words(&self.machine.cores[n].v[o / 16][o % 16..][..4])[0]
            }
            _ if a == TIMER => self.machine.now as u32,
            _ if a == PWR + 0x2C => self.rd(PWR + 0x24) & self.rd(PWR + 0x28),
            _ => self.regs.get(&a).copied().unwrap_or(0),
        }
    }

    fn wr(&mut self, a: u32, v: u32) {
        if a >= CMX {
            if self.in_memory(a, 4) {
                self.machine.put(a, &v.to_le_bytes());
            }
            return;
        }
        match shave_of(a) {
            Some((n, sreg::PC)) => self.machine.cores[n].pc = v,
            Some((n, sreg::CTRL)) if v == CTRL_RUN => {
                if self.stale || self.regs.get(&CACHE_HOLD).is_some_and(|v| *v != 0) {
                    self.faults.push("a SHAVE starts, but the cache in front of the memory outside the slices holds old numbers or is on hold".into());
                }
                let pc = self.machine.cores[n].pc;
                self.machine.start(n, pc);
            }
            Some((n, sreg::CTRL)) => {
                let c = &mut self.machine.cores[n];
                c.stopped = c.stopped.or(Some(0));
            }
            Some((n, o)) if (sreg::I0..sreg::I0 + 128).contains(&o) => self.machine.cores[n].i[(o - sreg::I0) as usize / 4] = v,
            Some((n, o)) if (sreg::V0..sreg::V0 + 512).contains(&o) => {
                let o = (o - sreg::V0) as usize;
                self.machine.cores[n].v[o / 16][o % 16..][..4].copy_from_slice(&v.to_le_bytes());
            }
            _ => {
                if a == CACHE_DO && v == CACHE_FORGET && self.regs.get(&CACHE_HOLD) == Some(&1) {
                    self.stale = false;
                }
                self.regs.insert(a, v);
            }
        }
    }

    fn delay_us(&mut self, _: u32) {}
}

impl Link for Board {
    fn ask(&mut self, q: &[u8]) -> R<Vec<u8>> {
        let w = to_words(q);
        let reply = match q[0] {
            b'P' => self.rd(w[1]),
            b'W' => {
                self.wr(w[1], w[2]);
                w[2]
            }
            b'L' if w[1] >= SCRATCH.0 && w[1] <= SCRATCH.1 - 512 => {
                for (i, &v) in w[4..].iter().enumerate() {
                    self.wr(w[1] + 4 * i as u32, v);
                }
                4 * (w.len() - 4) as u32
            }
            b'C' if w[1] == PAYLOAD => dispatch(self, w[2], w[3]),
            b'G' if w[1] == FAR && w[2] == 8 => {
                self.touch(FAR, 8);
                return Ok(self.machine.bytes(FAR, 8).to_vec());
            }
            b'D' if w[2] % 4 == 0 && (4..=512).contains(&w[2]) && self.in_memory(w[1], w[2] as usize) => {
                return Ok(self.machine.bytes(w[1], w[2] as usize).to_vec());
            }
            _ => 0xBAD0_BAD0,
        };
        Ok(reply.to_le_bytes().to_vec())
    }
    fn ask_with(&mut self, q: &[u8], data: &[u8]) -> R<Vec<u8>> {
        let w = to_words(q);
        let room = data.len().next_multiple_of(512);
        let near = w[1] >= CMX && w[1] as usize + room <= LEON as usize;
        let far = w[1] >= FAR && (w[1] - FAR) as usize + room <= FAR_BYTES as usize && w[2] <= FAR_STREAM;
        let good = q[0] == b'S' && w[2] as usize == data.len() && (near || far);
        if good {
            self.arrive(w[1], data);
        }
        Ok((if good { w[2] } else { 0xBAD0_BAD0 }).to_le_bytes().to_vec())
    }
    fn ask_for(&mut self, q: &[u8], n: usize) -> R<Vec<u8>> {
        let w = to_words(q);
        if q[0] == b'G' && w[2] as usize == n && self.in_memory(w[1] & !3, n + (w[1] % 4) as usize) {
            return Ok(self.machine.bytes(w[1], n).to_vec());
        }
        Err("refused by the model".into())
    }
    fn model(&self) -> bool {
        true
    }
    fn faults(&self) -> &[String] {
        &self.faults
    }
}
