//! Host side of our USB monitor (`usb/usbmon.s`) and of the LEON program it calls (`fw/`).

use crate::usb::{Usb, R};
use shave_ctl::*;
use std::time::Duration;

/// One request and its reply.
pub trait Link {
    fn ask(&mut self, request: &[u8]) -> R<Vec<u8>>;
    /// A request with one long transfer behind it.
    fn ask_with(&mut self, _request: &[u8], _data: &[u8]) -> R<Vec<u8>> {
        Err("this link has no streams".into())
    }
    /// A request whose reply is one long transfer of `n` bytes.
    fn ask_for(&mut self, _request: &[u8], _n: usize) -> R<Vec<u8>> {
        Err("this link has no streams".into())
    }
    /// True for the model chip: nothing it says is a measurement.
    fn model(&self) -> bool {
        false
    }
    /// What a model saw that a real chip would have done wrong with our programs.
    fn faults(&self) -> &[String] {
        &[]
    }
    /// The last request: the chip goes back to its boot ROM.
    fn reset(&mut self) {}
}

/// The stick or a model, whichever it is.
pub type AnyLink = Box<dyn Link + Send>;

impl Link for AnyLink {
    fn ask(&mut self, request: &[u8]) -> R<Vec<u8>> {
        (**self).ask(request)
    }
    fn ask_with(&mut self, request: &[u8], data: &[u8]) -> R<Vec<u8>> {
        (**self).ask_with(request, data)
    }
    fn ask_for(&mut self, request: &[u8], n: usize) -> R<Vec<u8>> {
        (**self).ask_for(request, n)
    }
    fn model(&self) -> bool {
        (**self).model()
    }
    fn faults(&self) -> &[String] {
        (**self).faults()
    }
    fn reset(&mut self) {
        (**self).reset()
    }
}

impl Link for Usb {
    fn ask(&mut self, request: &[u8]) -> R<Vec<u8>> {
        self.send(request)?;
        self.receive(Duration::from_secs(5))
    }
    fn ask_with(&mut self, request: &[u8], data: &[u8]) -> R<Vec<u8>> {
        self.send(request)?;
        self.send(data)?;
        self.receive(Duration::from_secs(5))
    }
    fn ask_for(&mut self, request: &[u8], n: usize) -> R<Vec<u8>> {
        self.send(request)?;
        self.receive_long(n, Duration::from_secs(5))
    }
    fn reset(&mut self) {
        let _ = self.send(b"R");
    }
}

/// Bytes of code or data in one load command.
const LOAD: usize = 496;
const DUMP: u32 = 512;
/// Words one copy from the staging area may move.
const STAGE_WORDS: usize = STAGING_WORDS as usize;
/// The monitor receives streams in whole packets of this size.
const PACKET: usize = 512;
/// Bytes of one stream to or from the memory outside the slices: 0.1 s at the 40 MB/s USB 2 can do, so that no wait of the
/// monitor or of this program comes near its end.
const FAR_PIECE: usize = 0x40_0000;
const _: () = assert!(FAR_PIECE <= FAR_STREAM as usize && FAR_PIECE % PACKET == 0);
const NO_FAR: &str = "that memory is there only for a firmware built with `far` and started with its memory (docs/NETWORKS.md, 7)";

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

/// The programs of all SHAVEs, for [`Monitor::net`].
pub struct Programs {
    /// Where those of each SHAVE begin.
    pub code: [u32; SHAVES as usize],
    /// Distances of `start`, `next` and `stop` from there.
    pub labels: [u32; 3],
    /// 12 words, cleared before the start.
    pub flags: u32,
}

pub struct Monitor<L> {
    pub link: L,
}

pub(crate) fn request(op: u8, words: &[u32]) -> Vec<u8> {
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

    /// 512 bytes there and back. The monitor resets the chip when it hears nothing for a while: about 14 seconds, which was not
    /// measured. Whoever wants the stick to stay as it is between two pieces of work calls this every 5 seconds.
    pub fn echo(&mut self) -> R<()> {
        if self.link.model() {
            return Ok(());
        }
        // no request begins with a byte from 0x80 on
        let hello: Vec<u8> = (0..512).map(|i| (i * 7) as u8 | 0x80).collect();
        if self.link.ask(&hello)? == hello { Ok(()) } else { Err("the monitor does not echo what we send".into()) }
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

    /// Halt the SHAVEs, with `power` also switch them off: which of them were running or ready to, one bit each. The chip is as
    /// quiet then as after its boot, and can be reset for another network.
    pub fn shut_down(&mut self, power: bool) -> R<u32> {
        self.call_with(&[if power { POWER_KEY } else { 0 }], OP_SHUT_DOWN, 0)?;
        Ok(self.dump(RESULT, 1)?[0])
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

    /// Any number of bytes to an address below the LEON's memory, in one transfer.
    pub fn stream_in(&mut self, at: u32, data: &[u8]) -> R<()> {
        // the monitor refuses other addresses, but would then take the data for its next requests
        if at >= FAR {
            if (at - FAR) as usize + data.len().next_multiple_of(PACKET) > FAR_BYTES as usize || !self.far()? {
                return Err(format!("{} bytes to {at:#010x}: {NO_FAR}", data.len()));
            }
            for (k, piece) in data.chunks(FAR_PIECE).enumerate() {
                self.stream(at + (k * FAR_PIECE) as u32, piece)?;
            }
            return self.forget_cache();
        }
        if at < CMX || at as usize + data.len() > LEON as usize {
            return Err(format!("{} bytes at {at:#010x} are not in the memory for networks", data.len()));
        }
        // the monitor wants room for whole packets; what would reach into its own memory goes the slow way
        let mut n = data.len();
        if at as usize + n.next_multiple_of(PACKET) > LEON as usize {
            n -= n % PACKET;
        }
        if n > 0 {
            self.stream(at, &data[..n])?;
        }
        match &data[n..] {
            [] => Ok(()),
            rest if rest.len() % 4 == 0 => self.place(at + n as u32, &to_words(rest)),
            _ => Err("the end of the memory can only be written in words".into()),
        }
    }

    fn stream(&mut self, at: u32, data: &[u8]) -> R<()> {
        let n = data.len();
        let got = self.link.ask_with(&request(b'S', &[at, n as u32]), data)?;
        match to_words(&got)[..] {
            [m] if m as usize == n => Ok(()),
            [m] => Err(format!("stream of {n} bytes to {at:#010x}: {}", if m == 0xBAD0_BAD0 { name(m) } else { format!("{m} arrived") })),
            _ => Err(format!("stream: reply of {} bytes", got.len())),
        }
    }

    /// The SHAVEs would go on reading what they read there before, even before the last reset. They must be at rest, their clocks on.
    fn forget_cache(&mut self) -> R<()> {
        self.poke(CACHE_HOLD, 1)?;
        self.cache_ready(1)?;
        self.poke(CACHE_DO, CACHE_FORGET)?;
        self.cache_ready(2)?;
        self.poke(CACHE_HOLD, 0)
    }

    fn cache_ready(&mut self, bit: u32) -> R<()> {
        for _ in 0..1000 {
            if self.peek(CACHE_BUSY)? & bit == 0 {
                return Ok(());
            }
        }
        Err("the cache in front of the memory outside the slices does not get ready".into())
    }

    /// Does this monitor stream to and from the memory outside the slices? One that does not refuses with 4 bytes instead of
    /// 8. (One that does, in a boot stream without that memory's start-up, hangs here, and resets itself.)
    pub fn far(&mut self) -> R<bool> {
        Ok(self.link.ask(&request(b'G', &[FAR, 8]))?.len() == 8)
    }

    pub fn stream_out(&mut self, at: u32, n: usize) -> R<Vec<u8>> {
        if at >= FAR {
            if n == 0 || (at - FAR) as usize + n > FAR_BYTES as usize || !self.far()? {
                return Err(format!("{n} bytes from {at:#010x}: {NO_FAR}"));
            }
            let mut all = Vec::with_capacity(n);
            while all.len() < n {
                let (from, m) = (at + all.len() as u32, (n - all.len()).min(FAR_PIECE));
                let b = self.link.ask_for(&request(b'G', &[from, m as u32]), m)?;
                if b.len() != m {
                    return Err(format!("stream from {from:#010x}: {} bytes instead of {m}", b.len()));
                }
                all.extend(b);
            }
            return Ok(all);
        }
        if n == 0 || at < CMX || at as usize + n > (CMX + CMX_BYTES) as usize {
            return Err(format!("{n} bytes from {at:#010x} are not in the memory"));
        }
        let b = self.link.ask_for(&request(b'G', &[at, n as u32]), n)?;
        if b.len() == n { Ok(b) } else { Err(format!("stream from {at:#010x}: {} bytes instead of {n}", b.len())) }
    }

    /// Run a list of records from its start (`list` is not 0), or on from its last stop, through `stops` stops: the count at
    /// each of them.
    pub fn net(&mut self, list: u32, p: &Programs, stops: u32, limit: u32, timer: u32) -> R<Vec<u32>> {
        let [start, next, stop] = p.labels;
        let mut w = vec![list, start, next, stop, p.flags, limit, timer];
        w.extend(p.code);
        self.load(PARAM, &w)?;
        let code = self.call(OP_NET, stops)?;
        if code == E_TIMEOUT {
            let r = self.dump(RESULT, NET_HEAD)?;
            let open: Vec<String> = (0..SHAVES).filter(|n| r[1] >> n & 1 != 0).map(|n| n.to_string()).collect();
            let mut places = String::new();
            for n in 0..SHAVES {
                let (pc, reason, i) = (self.peek(shave(n) + sreg::PC)?, self.peek(shave(n) + sreg::HALT_REASON)?, self.regs(n)?);
                let i: Vec<String> = i.iter().map(|v| format!("{v:x}")).collect();
                places += &format!("\n  SHAVE {n}: {:#x} behind its first program, reason {reason:#x}, i0 to i31: {}", pc.wrapping_sub(p.code[n as usize]), i.join(" "));
            }
            return Err(format!("the network did not stop in time after stop {}; still running: SHAVE {}{places}", r[0], open.join(", ")));
        }
        if code != OK {
            return Err(format!("running the network: {}", name(code)));
        }
        Ok(self.dump(RESULT, NET_HEAD + stops)?.split_off(NET_HEAD as usize))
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
        E_STILL_ON => "the power island still reports on after it was switched off",
        0xBAD0_BAD0 => "refused by the monitor",
        _ => return format!("unknown answer {code:#010x}"),
    };
    text.into()
}
