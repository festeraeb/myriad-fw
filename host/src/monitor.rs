//! Host side of our USB monitor (`usb/usbmon.s`) and of the LEON program it calls (`fw/`).

use crate::usb::{Usb, R};
use shave_ctl::*;
use std::time::Duration;

/// One request and its reply.
pub trait Link {
    fn ask(&mut self, request: &[u8]) -> R<Vec<u8>>;
    /// True for the model chip: nothing it says is a measurement.
    fn model(&self) -> bool {
        false
    }
}

impl Link for Usb {
    fn ask(&mut self, request: &[u8]) -> R<Vec<u8>> {
        self.send(request)?;
        self.receive(Duration::from_secs(5))
    }
}

/// Bytes of code or data in one load command.
const LOAD: usize = 496;
const DUMP: u32 = 512;
/// Words one copy from the staging area may move.
const STAGE_WORDS: usize = 2048;

pub struct Job {
    pub shave: u32,
    pub entry: u32,
    pub stub: u32,
    /// Address and value the program writes when it is done.
    pub mark: Option<(u32, u32)>,
    pub arg: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
pub struct Stopped {
    pub reason: u32,
    pub pc: u32,
    pub i18: u32,
}

pub struct RunResult {
    /// [`OK`] or an error code.
    pub code: u32,
    /// Index of the job that did not finish.
    pub failed: Option<usize>,
    pub jobs: Vec<Stopped>,
}

pub struct Monitor<L> {
    pub link: L,
}

fn request(op: u8, words: &[u32]) -> Vec<u8> {
    [op, 0, 0, 0].into_iter().chain(words.iter().flat_map(|w| w.to_le_bytes())).collect()
}

pub fn to_words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

impl<L: Link> Monitor<L> {
    fn word(&mut self, req: &[u8]) -> R<u32> {
        let reply = self.link.ask(req)?;
        to_words(&reply).first().copied().ok_or(format!("reply of {} bytes instead of a word", reply.len()))
    }

    pub fn peek(&mut self, at: u32) -> R<u32> {
        self.word(&request(b'P', &[at]))
    }

    pub fn poke(&mut self, at: u32, value: u32) -> R<()> {
        match self.word(&request(b'W', &[at, value]))? {
            v if v == value => Ok(()),
            v => Err(format!("writing {at:#010x}: the monitor answers {v:#010x}")),
        }
    }

    /// Load into the monitor's scratch window.
    pub fn load(&mut self, at: u32, words: &[u32]) -> R<()> {
        for (i, piece) in words.chunks(LOAD / 4).enumerate() {
            let mut req = request(b'L', &[at + (i * LOAD) as u32, 0, 0]);
            req.extend(piece.iter().flat_map(|w| w.to_le_bytes()));
            let n = self.word(&req)?;
            if n as usize != 4 * piece.len() {
                return Err(format!("load at {:#010x}: reply {n:#x}", at + (i * LOAD) as u32));
            }
        }
        Ok(())
    }

    pub fn dump(&mut self, at: u32, words: u32) -> R<Vec<u32>> {
        let mut out = Vec::with_capacity(words as usize);
        while (out.len() as u32) < words {
            let n = (4 * (words - out.len() as u32)).min(DUMP);
            let reply = self.link.ask(&request(b'D', &[at + 4 * out.len() as u32, n]))?;
            if reply.len() != n as usize {
                return Err(format!("dump: {} bytes instead of {n}", reply.len()));
            }
            out.extend(to_words(&reply));
        }
        Ok(out)
    }

    /// Call the LEON program.
    pub fn call(&mut self, op: u32, arg: u32) -> R<u32> {
        self.word(&request(b'C', &[PAYLOAD, op, arg]))
    }

    fn call_with(&mut self, params: &[u32], op: u32, arg: u32) -> R<()> {
        self.load(PARAM, params)?;
        match self.call(op, arg)? {
            OK => Ok(()),
            code => Err(format!("LEON operation {op}: {}", name(code))),
        }
    }

    pub fn install(&mut self, payload: &[u32]) -> R<()> {
        self.load(PAYLOAD, payload)?;
        if self.dump(PAYLOAD, payload.len() as u32)? != payload {
            return Err("the LEON program reads back differently".into());
        }
        match self.call(OP_HELLO, 0)? {
            HELLO => Ok(()),
            v => Err(format!("the LEON program answers {v:#010x}")),
        }
    }

    pub fn bring_up(&mut self, n: u32, power: bool) -> R<u32> {
        self.load(PARAM, &[if power { POWER_KEY } else { 0 }])?;
        self.call(OP_BRING_UP, n)
    }

    /// Write words into a SHAVE slice and read them back.
    pub fn place(&mut self, at: u32, words: &[u32]) -> R<()> {
        for (i, piece) in words.chunks(STAGE_WORDS).enumerate() {
            let to = at + 4 * (i * STAGE_WORDS) as u32;
            self.load(STAGING, piece)?;
            self.call_with(&[to, STAGING, piece.len() as u32], OP_COPY, 0)?;
            let back = self.dump(to, piece.len() as u32)?;
            if let Some(k) = (0..piece.len()).find(|&k| back[k] != piece[k]) {
                let (a, r, w) = (to + 4 * k as u32, back[k], piece[k]);
                return Err(format!("CMX {a:#010x} reads {r:#010x}, written {w:#010x}"));
            }
        }
        Ok(())
    }

    pub fn fill(&mut self, at: u32, words: u32, value: u32) -> R<()> {
        self.call_with(&[at, words, value], OP_FILL, 0)
    }

    pub fn generate(&mut self, at: u32, words: u32, seed: u32) -> R<()> {
        self.call_with(&[at, words, seed], OP_GEN, 0)
    }

    pub fn set_regs(&mut self, n: u32, regs: &[u32; 32]) -> R<()> {
        self.call_with(regs, OP_SET_REGS, n)
    }

    pub fn regs(&mut self, n: u32) -> R<Vec<u32>> {
        match self.call(OP_GET_REGS, n)? {
            OK => self.dump(RESULT, 32),
            code => Err(format!("reading the registers of SHAVE {n}: {}", name(code))),
        }
    }

    /// Words of the register block of SHAVE `n`.
    pub fn block(&mut self, n: u32, offset: u32, words: u32) -> R<Vec<u32>> {
        self.call_with(&[offset, words], OP_GET_BLOCK, n)?;
        self.dump(RESULT, words)
    }

    pub fn set_block(&mut self, n: u32, offset: u32, words: &[u32]) -> R<()> {
        let mut p = vec![offset, words.len() as u32];
        p.extend(words);
        self.call_with(&p, OP_SET_BLOCK, n)
    }

    /// Hand the jobs over; [`Self::start`] runs them as often as wanted.
    pub fn jobs(&mut self, jobs: &[Job], serial: bool, limit: u32) -> R<()> {
        let mut p = vec![jobs.len() as u32, limit, serial as u32];
        for j in jobs {
            let (at, value) = j.mark.unwrap_or((0, 0));
            let flags = if j.arg.is_some() { JOB_SET_REGS } else { 0 };
            p.extend([j.shave, j.entry, j.stub, at, value, j.arg.unwrap_or(0), flags]);
        }
        self.load(PARAM, &p)
    }

    pub fn start(&mut self, rounds: u32) -> R<u32> {
        self.call(OP_RUN, rounds)
    }

    pub fn run(&mut self, jobs: &[Job], serial: bool) -> R<RunResult> {
        // about 0.1 to 1 s on the chip; every program here needs far less than 10 ms
        self.jobs(jobs, serial, 1_000_000)?;
        let code = self.start(1)?;
        if code == E_ARG {
            return Err("the LEON program refuses the job list".into());
        }
        let r = self.dump(RESULT, RUN_HEAD + RUN_WORDS * jobs.len() as u32)?;
        let state = |c: &[u32]| Stopped { reason: c[0], pc: c[1], i18: c[2] };
        Ok(RunResult {
            code,
            failed: (code != OK).then_some(r[1] as usize),
            jobs: r[RUN_HEAD as usize..].chunks(RUN_WORDS as usize).map(state).collect(),
        })
    }
}

pub fn name(code: u32) -> String {
    let text = match code {
        OK => "ok",
        E_OP => "unknown operation",
        E_ARG => "refused argument",
        E_NEEDS_POWER => "power island off, and switching it on was not allowed",
        E_NO_POWER => "the power island did not report on",
        E_ICACHE => "the instruction cache stays busy",
        E_REGFILE => "the register file does not hold a written value",
        E_TIMEOUT => "did not stop in time",
        0xBAD0_BAD0 => "refused by the monitor",
        _ => return format!("unknown answer {code:#010x}"),
    };
    text.into()
}
