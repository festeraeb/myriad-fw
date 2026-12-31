//! `shave12 trial` and `shave12 fuzz`: short programs on one SHAVE of the stick and in the model (`shave_asm::sim`), from the
//! same registers and memory. Whatever ends differently is printed; that is how the instruction table and the model are
//! checked against the chip.
//!
//!   shave12 trial STREAM PAYLOAD FILE [NAME..] [--power-on]
//!   shave12 fuzz STREAM PAYLOAD [seed=N] [rounds=N] [packets=N] [loose] [plain] [wild] [without=PART] [--power-on]
//!
//! With `model -` instead of STREAM PAYLOAD both sides are the model. FILE: programs for the assembler, each after a line
//! `== NAME`; `-` stands for the ones in here, in groups: numbers, addresses, packets without cmu, packets with cmu, jumps,
//! branches, conditions, loops, weights, kernels, far, edges, and at last long transfers (streams). `far` is the memory outside
//! the slices, for a firmware that was started with it. NAME: only this group, or the programs
//! with this text in their names. A group builds on those before it: after a difference the later ones are not run (edges
//! may differ), and nothing more is run once a program went somewhere else. `loose` leaves 16 cycles after every packet
//! (then latencies do not matter), `plain` uses no running sums, `without` leaves out instructions whose names contain the
//! text. `fuzz` runs the first four groups before its random programs.
//!
//! A core that runs wild can take the whole stick down. So the code lies in the middle of the core's slice, the rest of
//! the slice is waits with a stop in every line of 64 bytes, and the registers hold addresses in it: whatever a wrong
//! word is taken for, it most likely jumps, loads and stores there. `wild` allows all values in the registers.

use crate::monitor::{name, Job, Link, Monitor};
use crate::usb::R;
use shave_asm::asm::assemble;
use shave_asm::isa::{isa, Kind, Unit};
use shave_asm::sim::Machine;
use shave_ctl::*;

/// The SHAVE that is used, and places in its slice.
const N: u32 = 1;
const CODE: u32 = slice(N) + 0x1_0000;
/// Two pages of memory: programs load from the first one and store into the second.
const DATA: u32 = slice(N) + 0xA000;
const PAGE: u32 = 0x400;
const WORDS: usize = 2 * PAGE as usize / 4;
/// Room for a program; what it does not fill is stops.
const ROOM: usize = 1024;
/// 15 words of one-byte waits, then `bru.swih 31` and `nop 6`: ends wherever it is entered, but for one byte in 64, 0xFD, which
/// read as a header is the unknown pair 13.
const HARMLESS: [u32; 16] = {
    let mut line = [0; 16];
    line[15] = 0x5000_FD47;
    line
};

#[derive(Clone, PartialEq)]
pub struct State {
    i: [u32; 32],
    v: Vec<u32>,
    mem: Vec<u32>,
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
    /// An ordinary 16-bit float, now and then zero or a very small one.
    fn half(&mut self) -> u16 {
        let sign = (self.next() as u16 & 1) << 15;
        match self.below(40) {
            0 => sign,
            1 => sign | 0x400 + self.below(0x400) as u16,
            // 2^-6 to 2^2
            _ => sign | (9 + self.below(8) as u16) << 10 | self.below(1024) as u16,
        }
    }
}

/// Registers with fixed duties in the random programs: distances for `ldx`, addresses to load and to store, for 8 and for
/// 4 bytes. The programs never write them (but for the step of `ldi` and `sti`).
const STEPS: [usize; 4] = [8, 9, 10, 11];
const FROM: [usize; 6] = [16, 17, 18, 19, 20, 21];
const FROM_WORD: [usize; 2] = [22, 23];
const TO: [usize; 4] = [24, 25, 26, 27];
const TO_WORD: [usize; 2] = [28, 29];
const NUMBERS: [usize; 14] = [0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 30, 31];
/// Vectors of floats, and of integers (their bits must not be read as floats: not every pattern is a number).
const FLOATS: std::ops::Range<usize> = 0..24;
const INTEGERS: std::ops::Range<usize> = 24..32;

impl State {
    /// `steps`: small numbers in the registers for them.
    fn random(r: &mut Random, steps: bool, wild: bool) -> State {
        let mut i = std::array::from_fn(|_| match r.below(3) {
            _ if !wild => slice(N) + 0x1_2000 + r.below(0xC000) as u32,
            0 => r.below(300) as u32,
            _ => r.next() as u32,
        });
        if steps {
            STEPS.iter().for_each(|&k| i[k] = 8 * r.below(16) as u32);
        }
        // far enough from both ends for every step the programs can make
        let mut place = |list: &[usize], page: u32| list.iter().for_each(|&k| i[k] = DATA + page * PAGE + 0x100 + 16 * r.below(16) as u32);
        place(&FROM, 0);
        place(&FROM_WORD, 0);
        place(&TO, 1);
        place(&TO_WORD, 1);
        let mut pair = || r.half() as u32 | (r.half() as u32) << 16;
        let v = (0..128).map(|_| pair()).collect();
        State { i, v, mem: (0..WORDS).map(|_| pair()).collect() }
    }

    /// Without numbers below 2^-14: what the chip does with them is a question of its own.
    fn normal(mut self) -> State {
        let one = |h: u32| if h & 0x7C00 == 0 && h & 0x3FF != 0 { h | 0x3C00 } else { h };
        self.v.iter_mut().chain(&mut self.mem).for_each(|w| *w = one(*w & 0xFFFF) | one(*w >> 16) << 16);
        self
    }

    /// What is different, in a few words.
    fn differences(&self, want: &State) -> Vec<String> {
        let mut out = vec![];
        for k in (0..32).filter(|&k| self.i[k] != want.i[k]) {
            out.push(format!("i{k} is {:08x}, model {:08x}", self.i[k], want.i[k]));
        }
        let text = |w: &[u32]| w.iter().flat_map(|w| [*w as u16, (*w >> 16) as u16]).map(|h| format!("{h:04x}")).collect::<Vec<_>>().join(" ");
        for k in (0..32).filter(|&k| self.v[4 * k..4 * k + 4] != want.v[4 * k..4 * k + 4]) {
            out.push(format!("v{k} is {}, model {}", text(&self.v[4 * k..4 * k + 4]), text(&want.v[4 * k..4 * k + 4])));
        }
        for k in (0..self.mem.len()).filter(|&k| self.mem[k] != want.mem[k]) {
            out.push(format!("memory +{:x} is {:08x}, model {:08x}", 4 * k, self.mem[k], want.mem[k]));
        }
        out
    }
}

/// The program with a stop behind it and harmless memory behind that.
pub fn finished(source: &str) -> R<Vec<u8>> {
    let mut b = assemble(&format!("{source}\nnop 16\n.align 16\nbru.swih 31\nnop 6\n"), CODE)?.bytes;
    if b.len() > ROOM {
        return Err(format!("a program of {} bytes", b.len()));
    }
    b.resize(b.len().next_multiple_of(64), 0);
    while b.len() < ROOM {
        b.extend(bytes(&HARMLESS));
    }
    Ok(b)
}

fn words(b: &[u8]) -> Vec<u32> {
    crate::monitor::to_words(b)
}

fn bytes(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// How a program ends in the model.
struct End {
    state: State,
    /// The 16 bytes with its stop.
    stop: u32,
    /// No infinite or undefined number came up on the way.
    tame: bool,
}

/// Machine code, where it lies and begins, and where the memory of its [`State`] is.
pub struct Program {
    pub at: u32,
    pub bytes: Vec<u8>,
    pub entry: u32,
    pub data: u32,
    /// What it reads in the memory outside the slices.
    pub far: Vec<(u32, Vec<u8>)>,
}

impl Program {
    fn text(source: &str) -> R<Program> {
        Ok(Program { at: CODE, bytes: finished(source)?, entry: CODE, data: DATA, far: vec![] })
    }
}

fn in_model(source: &str, s: &State) -> R<End> {
    run_model(&Program::text(source)?, s)
}

/// `Err`: the program breaks a rule of the chip as we know it.
fn run_model(p: &Program, s: &State) -> R<End> {
    let mut m = Machine::new(1);
    m.cores[0].home = None;
    m.put(p.at, &p.bytes);
    m.put(p.data, &bytes(&s.mem));
    p.far.iter().for_each(|(at, b)| m.put(*at, b));
    m.cores[0].i = s.i;
    let all = bytes(&s.v);
    for k in 0..32 {
        m.cores[0].v[k].copy_from_slice(&all[16 * k..16 * k + 16]);
    }
    m.start(0, p.entry);
    let mut tame = true;
    for cycle in 0.. {
        match m.run(1) {
            Ok(()) => break,
            Err(e) if !e.starts_with("still running") => return Err(e),
            Err(_) if cycle > 100_000 => return Err("does not stop".into()),
            Err(_) => {}
        }
        tame &= m.cores[0].v[FLOATS].iter().flat_map(|v| v.chunks(2)).all(|h| h[1] & 0x7C != 0x7C);
    }
    let v = m.cores[0].v.iter().flat_map(|v| words(v)).collect();
    Ok(End { state: State { i: m.cores[0].i, v, mem: words(m.bytes(p.data, 4 * s.mem.len())) }, stop: m.cores[0].pc & !15, tame })
}

struct Bench<'a, L: Link> {
    m: &'a mut Monitor<L>,
    power: bool,
}

impl<L: Link> Bench<'_, L> {
    fn up(&mut self) -> R<()> {
        match self.m.bring_up(N, self.power)? {
            // a branch that is not what we think may land in any slice
            OK => (0..SHAVES).try_for_each(|n| self.m.place(slice(n), &HARMLESS.repeat(SLICE as usize / 64))),
            code => Err(format!("SHAVE {N}: {}", name(code))),
        }
    }

    /// What the chip does differently; nothing if both agree.
    fn compare(&mut self, source: &str, s: &State) -> R<Vec<String>> {
        self.check(&Program::text(source)?, s)
    }

    fn check(&mut self, p: &Program, s: &State) -> R<Vec<String>> {
        let want = run_model(p, s)?;
        self.m.place(p.at, &words(&p.bytes))?;
        self.m.place(p.data, &s.mem)?;
        p.far.iter().try_for_each(|(at, b)| self.m.stream_in(*at, b))?;
        self.m.set_block(N, sreg::V0, &s.v)?;
        self.m.set_regs(N, &s.i)?;
        let r = self.m.run(&[Job { shave: N, entry: p.entry, stub: want.stop, mark: None, arg: None }], false)?;
        let i = self.m.regs(N)?.try_into().map_err(|_| "registers")?;
        let got = State { i, v: self.m.block(N, sreg::V0, 128)?, mem: self.m.dump(p.data, s.mem.len() as u32)? };
        let mut out = got.differences(&want.state);
        if r.code != OK {
            let j = r.jobs[0];
            out.insert(0, format!("no stop at {:#x}: halt reason {:#x}, pc {:#x}", want.stop, j.reason, j.pc));
            self.up()?;
        }
        Ok(out)
    }
}

/// The tests in groups, each with the ones that cannot leave their place first.
#[derive(Default)]
struct Tests {
    groups: Vec<(&'static str, String)>,
}

impl Tests {
    fn group(&mut self, name: &'static str) {
        self.groups.push((name, String::new()));
    }
    fn add(&mut self, title: impl std::fmt::Display, lines: &[&str]) {
        let t = &mut self.groups.last_mut().expect("a group").1;
        *t += &format!("\n== {title}\n{}\n", lines.join("\n"));
    }
}

/// A number in an integer register, two cycles and more before it is used.
fn number(i: usize, n: u32) -> String {
    if n < 0x1_0000 { format!("lsu0.ldil i{i} {n}") } else { format!("lsu0.ldil i{i} {}\nlsu1.ldih i{i} {}", n & 0xFFFF, n >> 16) }
}

/// The same 16-bit float (its bits) in all lanes of a vector; needs i0.
fn all_lanes(v: usize, h: u32) -> String {
    format!("lsu0.ldil i0 {h}\nnop 2\ncmu.cpivr.x16 v{v} i0\nnop 3")
}

/// A running sum of `terms` products as the convolutions have them, total into v`to`.
fn sum(terms: usize, to: usize) -> String {
    (0..terms).map(|k| {
        let op = match k {
            _ if k + 1 == terms => format!("vau.macpw.f16 v{to}"),
            0..=2 => "vau.macpz.f16".to_string(),
            _ => "vau.macp.f16".to_string(),
        };
        format!("{op} v{} v{} | lsu0.swzv8 {}", k / 8 % 3, 3 + k % 16, (k % 8).to_string().repeat(8))
    }).collect::<Vec<_>>().join("\n")
}

/// Every kind of packet the kernels have (which units do what together), once, with addresses in our memory: a title and the
/// lines. Packets with a branch are left to the groups about branches.
fn packets() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for (_, text) in shave_nn::kernels::all() {
        for line in text.lines() {
            let line = line.split(';').next().unwrap_or("").trim();
            if line.is_empty() || line.ends_with(':') || line.starts_with('.') || line.starts_with("nop") || line.contains("bru.") {
                continue;
            }
            let (mut names, mut ops) = (vec![], vec![]);
            for (at, op) in line.split('|').enumerate() {
                let w: Vec<&str> = op.split_whitespace().collect();
                let (name, unit) = (w[0], usize::from(w[0].starts_with("lsu1")));
                let word = name.ends_with(".32");
                let what = name.split_once('.').map_or("", |n| n.1);
                let args: Vec<String> = w[1..].iter().enumerate().map(|(k, a)| match (what, k) {
                    _ if a.starts_with("lo:") || a.starts_with("hi:") => "4660".into(),
                    (_, 0) if name.starts_with("lsu") && a.starts_with('i') && !what.starts_with("st") => format!("i{}", 2 + unit),
                    (_, 0) if what.starts_with("ld") => format!("v{}", 14 + unit),
                    (_, 0) if name.starts_with("cmu") && a.starts_with('v') => "v16".into(),
                    // ones: whether it rounds is not the question here
                    ("cpvv.f16.u8fs", _) => "v13".into(),
                    (_, 0) if name.starts_with("iau") => format!("i{}", 4 + at),
                    (_, 1) if what.starts_with("st") => format!("i{}", if word { 28 } else { 24 } + unit),
                    (_, 1) if what.starts_with("ld") && !what.starts_with("ldi.") && !what.starts_with("ld.") && !what.starts_with("ldo") && !what.starts_with("ldx") => a.to_string(),
                    (_, 1) if what.starts_with("ld") => format!("i{}", if word { 22 } else { 16 } + unit),
                    (_, 2) if what.starts_with("ldx") => format!("i{}", 8 + unit),
                    _ => a.to_string(),
                }).collect();
                names.push(name);
                ops.push(format!("{name} {}", args.join(" ")));
            }
            let title = format!("packet {}", names.join(" + "));
            if names.len() < 2 || out.iter().any(|o| o.0 == title) {
                continue;
            }
            // a sum needs its beginning and its end
            let (z, p) = ("vau.macpz.f16 v0 v1\n", ops.join(" | "));
            let whole = match names.iter().find(|n| n.starts_with("vau.mac")) {
                Some(n) if n.contains("macpz") => format!("{p}\n{z}{z}vau.macpw.f16 v2 v0 v1"),
                Some(n) if n.contains("macpw") => format!("{z}{z}{z}{p}"),
                Some(_) => format!("{z}{z}{z}{p}\nvau.macpw.f16 v2 v0 v1"),
                None => p,
            };
            out.push((title, format!("{}\n{}\n{}\n{whole}", number(8, 24), number(9, 48), all_lanes(13, 0x3C00))));
        }
    }
    out
}

/// Programs that try what the kernels build on. A group uses only what the ones before it have shown, so the first ones have
/// no branch, no address the program has made and no packet with the long header. When something in a group is different,
/// the ones behind it are not run.
pub fn built_in() -> Vec<(&'static str, String)> {
    let mut t = Tests::default();
    let waits = |n: usize| if n == 0 { String::new() } else { format!("nop {n}") };
    let limits = all_lanes(30, 0xC000) + "\n" + &all_lanes(31, 0x4000);

    // ---- one instruction, or two with a short header the stick has shown; every address stands in a register from the start
    t.group("numbers");
    let (one, zero) = (all_lanes(5, 0x3C00), "vau.xor v3 v3 v3");
    for lanes in (0..8).map(|k| k.to_string().repeat(8)).chain(["01234567", "76543210", "10325476", "45670123"].map(String::from)) {
        let first = format!("vau.macpz.f16 v2 v5 | lsu0.swzv8 {lanes}");
        let second = format!("vau.macpz.f16 v5 v2 | lsu0.swzv8 {lanes}");
        let rest = "vau.macpz.f16 v3 v5\nvau.macpz.f16 v3 v5";
        // v1: lanes of the first number, v4: the second one as it is
        t.add(format!("swzv8 {lanes}"), &[&one, zero, "nop 3", &first, rest, "vau.macpw.f16 v1 v3 v5", "nop 9", &second, rest, "vau.macpw.f16 v4 v3 v5"]);
    }
    for n in [4, 5, 6, 7, 8, 9, 10, 16, 20] {
        t.add(format!("sum of {n}, used after 12"), &[&sum(n, 20), "nop 11", "cmu.cpvv v21 v20"]);
    }
    t.add("sum of 16, 7 waits, sum of 10", &[&sum(16, 20), "nop 7", &sum(10, 21), "nop 11", "cmu.cpvv v22 v21"]);
    let plain: Vec<String> = sum(10, 20).lines().enumerate().map(|(k, l)| {
        let l = l.split(" | ").next().unwrap_or("");
        match k {
            4 => format!("{l} | cmu.clampab.f16 v20 v30 v31"),
            7 => format!("{l} | cmu.cpvv v21 v20"),
            _ => l.to_string(),
        }
    }).collect();
    t.add("two sums into one register, limits after 12", &[&limits, &sum(10, 20), "nop 7", &plain.join("\n")]);
    for k in 1..=7 {
        // in the other cycles the total is still being made in the same places of the unit
        if [3, 5, 6].contains(&k) {
            t.add(format!("add {k} behind a sum"), &[&sum(16, 20), &waits(k - 1), "vau.add.f16 v21 v22 v23"]);
        }
        if ![2, 7].contains(&k) {
            t.add(format!("mul {k} behind a sum"), &[&sum(16, 20), &waits(k - 1), "vau.mul.f16 v21 v22 v23"]);
        }
        t.add(format!("limits {k} behind a sum"), &[&limits, &sum(16, 20), &waits(k - 1), "cmu.clampab.f16 v23 v30 v31"]);
    }
    let end = ["vau.mul.f16 v22 v22 v29", "nop 1", "vau.add.f16 v23 v23 v27", "cmu.clampab.f16 v22 v30 v31", "nop 1", "vau.mul.f16 v23 v23 v29", "nop 1"];
    t.add("sum, the end of two pixels, sum", &[&[&limits[..], &sum(16, 20)], &end[..], &[&sum(16, 21)]].concat());
    t.add("add, mul, limits, store, each at once", &[&limits, "vau.add.f16 v1 v2 v3", "nop 2", "vau.mul.f16 v1 v1 v4", "nop 2", "cmu.clampab.f16 v1 v30 v31", "nop 2", "lsu0.sti.64.l v1 i24", "lsu0.st.64.h v1 i24"]);
    t.add("max of a max of a max, store at once", &["cmu.max.f16 v1 v2 v3", "nop 2", "cmu.max.f16 v1 v1 v4", "nop 2", "cmu.max.f16 v1 v1 v5", "nop 2", "lsu0.st.64.l v1 i24"]);
    t.add("weights of 1 byte, each step at once", &["lsu0.ldi.128.i8.i16 v1 i16", "nop 6", "cmu.cpvv.i16.f16 v1 v1", "nop 2", "vau.mul.f16 v1 v1 v2"]);
    t.add("a copy into the register that is being stored", &["cmu.cpvv v1 v2 | lsu0.st.64.h v1 i24", "nop 6", "cmu.cpvv v3 v4 | lsu0.st.64.l v3 i25"]);
    t.add("iau.mul used after 2", &[&number(1, 1234), &number(2, 567), "nop 2", "iau.mul i3 i1 i2", "nop 1", "iau.add i4 i3 i1", "iau.muli i5 i1 100", "nop 1", "iau.add i6 i5 i3"]);
    t.add("iau.mul after iau.mul, iau.add 2 after it", &["iau.mul i3 i1 i2", "iau.mul i4 i1 i1", "nop 1", "iau.add i5 i3 i4", "iau.muli i6 i5 24", "nop 1", "iau.addi i7 i5 21", "iau.add i8 i6 i7"]);
    t.add("iau.mul of large numbers", &["iau.mul i3 i1 i2", "nop 1", "iau.mul i4 i3 i3", "nop 1", "iau.mul i5 i4 i4"]);
    for n in [0, 1, 2, 3, 4, 8, 15, 16, 31] {
        t.add(format!("shift by {n}"), &[&format!("iau.shli i3 i1 {n}"), &format!("iau.shri.u32 i4 i1 {n}"), &format!("iau.shri.u32 i5 i3 {n}")]);
    }
    for (low, high) in [("lsu0", "lsu0"), ("lsu0", "lsu1"), ("lsu1", "lsu0"), ("lsu1", "lsu1")] {
        t.add(format!("halves of a number by {low} and {high}"), &[&format!("{low}.ldil i3 4660"), &format!("{high}.ldih i3 22136"), "iau.addi i4 i3 1"]);
    }
    // a loaded number after exactly 7 cycles: the driver makes its first jump out of such a number
    for load in ["lsu0.ldo.32 i1 i16 4", "lsu1.ldo.32 i1 i16 8", "lsu0.ld.32 i1 i16", "lsu1.ldi.32 i1 i16"] {
        for (what, op) in [("add", "iau.add i3 i1 i2"), ("mul", "iau.mul i3 i1 i2"), ("mini", "iau.mini i3 i1 i1"), ("copy", "cmu.cpivr.x32 v1 i1"), ("store", "lsu0.sto.32 i1 i28 4")] {
            t.add(format!("{} used after 7, {what}", load.split(' ').next().unwrap_or("")), &[load, "nop 6", op]);
        }
    }
    for load in ["lsu0.ldo.64.l v1 i16 8", "lsu1.ldo.64.h v1 i16 24", "lsu0.ld.128.i8.i16 v1 i16", "lsu1.ld.128.i8.i16 v1 i16"] {
        for (what, op) in [("add", "vau.add.i16 v3 v1 v2"), ("mul", "vau.mul.i16 v3 v1 v2"), ("xor", "vau.xor v3 v1 v2"), ("copy", "cmu.cpvv v3 v1"), ("store low", "lsu0.sto.64.l v1 i24 8"), ("store high", "lsu0.sto.64.h v1 i24 8")] {
            t.add(format!("{} used after 7, {what}", load.split(' ').next().unwrap_or("")), &[load, "nop 6", op]);
        }
    }
    for (what, op) in [("max", "cmu.max.f16 v3 v1 v2"), ("add", "vau.add.f16 v3 v1 v2"), ("mul", "vau.mul.f16 v3 v1 v2"), ("limits", "cmu.clampab.f16 v1 v30 v31"), ("a sum", "vau.macpz.f16 v1 v2\nvau.macpz.f16 v3 v4\nvau.macpz.f16 v5 v6\nvau.macpw.f16 v7 v8 v9")] {
        for load in ["lsu0.ldo.64.l v1 i16 8", "lsu1.ldo.64.h v1 i16 24"] {
            t.add(format!("floats from {} used after 7, {what}", &load[..4]), &[&limits, load, "nop 6", op]);
        }
    }
    // ones: whether it rounds is not the question here
    t.add("bytes stored after 3", &[&all_lanes(13, 0x3C00), "cmu.cpvv.f16.u8fs v1 v13", "nop 2", "lsu0.st.64.l v1 i24"]);
    t.add("sub, mini, maxi", &[&number(1, 7), &number(2, 5), "nop 2", "iau.sub i3 i2 i1", "iau.sub i4 i1 i2", "iau.mini i5 i3 i1", "iau.maxi i6 i3 i1", "iau.mini i7 i1 i2", "iau.maxi i8 i1 i2"]);

    // ---- addresses the program makes. What it would be if the new number came too late lies in the same memory, and for ldx
    // all other registers are small, so that no pair of them points out of it
    t.group("addresses");
    for op in ["lsu0.ldo.32 i1 i16 4", "lsu1.ld.32 i1 i16", "lsu0.ldi.32 i1 i16", "lsu0.ld.64.l v1 i16", "lsu1.ldo.64.h v1 i16 8", "lsu0.ldi.64.h v1 i16", "lsu0.ld.128.i8.i16 v1 i16"] {
        t.add(format!("sum as address at once, {op}"), &["iau.addi i16 i16 16", op]);
    }
    for op in ["lsu0.st.32 i1 i24", "lsu1.sto.32 i1 i24 4", "lsu0.sti.64.l v1 i24", "lsu0.st.64.h v1 i24"] {
        t.add(format!("sum as address at once, {op}"), &["iau.addi i24 i24 16", op]);
    }
    for (a, b) in [("lsu0.ldi.32 i", ""), ("lsu1.ldi.32 i", ""), ("lsu0.ldi.64.l v", ""), ("lsu1.ldi.64.h v", ""), ("lsu0.ldi.128.i8.i16 v", ""), ("lsu0.ldi.64.l v", "lsu1.ldi.64.l v"), ("lsu1.ldi.32 i", "lsu0.ldi.32 i")] {
        let lines: Vec<String> = (0..10).map(|k| format!("{}{k} i17", if k % 2 == 1 && !b.is_empty() { b } else { a })).collect();
        // another unit sees the step one cycle later
        t.add(format!("ten steps of one address, {a} {b}"), &[&lines.join(if b.is_empty() { "\n" } else { "\nnop 1\n" })]);
    }
    t.add("steps of one address while storing", &["lsu0.sti.64.l v1 i24", "lsu0.sti.64.h v1 i24", "nop 1", "lsu1.sti.64.l v2 i24", "nop 1", "lsu0.st.64.h v2 i24", "lsu0.sti.32 i1 i28", "nop 1", "lsu1.sti.32 i2 i28", "nop 1", "lsu0.st.32 i3 i28"]);
    for (load, use_it) in [("lsu0.ld.32 i3 i28", "lsu0.ld.64.l v1 i3"), ("lsu0.ldo.32 i3 i28 0", "lsu1.ldo.64.l v1 i3 8"), ("lsu1.ldi.32 i3 i28", "lsu0.ldi.32 i5 i3"), ("lsu1.ldo.32 i3 i28 0", "lsu1.ld.128.i8.i16 v1 i3")] {
        // what stands in i3 before is another address in our memory
        t.add(format!("a loaded address at once, {}, {}", load.split(' ').next().unwrap_or(""), use_it.split(' ').next().unwrap_or("")), &["lsu0.st.32 i17 i28", "iau.addi i3 i17 64", "nop 8", load, "nop 6", use_it]);
    }
    // the base is a register that no index can be taken for by one bit
    let small: String = "iau.addi i19 i16 0\nnop 1\n".to_string() + &(0..32).filter(|k| *k != 19).map(|k| number(k, 8 * k as u32) + "\n").collect::<String>();
    for op in ["64.l v", "64.h v", "128.i8.i16 v", "128.u8f.f16 v", "128.u8.f16 v", "32 i"] {
        for unit in ["lsu0", "lsu1"] {
            let lines: Vec<String> = [1, 2, 4, 8, 15, 31].iter().enumerate().map(|(k, i)| format!("{unit}.ldx.{op}{} i19 i{i}", 20 + k)).collect();
            t.add(format!("{unit}.ldx.{} by six registers", op.split(' ').next().unwrap_or("")), &[&small, "nop 1", &lines.join("\n")]);
        }
    }
    t.add("ldx, distance made at once, other base", &[&small, "iau.addi i5 i19 8", "iau.addi i9 i8 24", "lsu0.ldx.64.l v1 i5 i9", "lsu0.ldil i9 16", "lsu0.ldx.64.h v1 i5 i9", "iau.addi i5 i5 16", "lsu1.ldx.64.l v2 i5 i9"]);

    // ---- packets with the header that names every unit. If its order were the other way round, the compare unit would be
    // taken for the branch unit: the packets without it come first
    let long = ["vau.add.f16 v1 v2 v3", "cmu.max.f16 v4 v5 v6", "lsu0.ldo.64.l v7 i16 8", "lsu1.ldo.64.h v8 i17 24", "iau.addi i1 i2 77"];
    let short = ["vau.xor v1 v2 v3", "cmu.cpvv v4 v5", "lsu0.ld.64.l v7 i16", "lsu1.ld.64.h v8 i17", "iau.or i1 i2 i3"];
    let mut sets: Vec<u32> = (1..32u32).filter(|s| s.count_ones() > 1).collect();
    sets.sort_by_key(|s| (s & 2, s & 1, *s));
    for cmu in [0, 2] {
        t.group(if cmu == 0 { "packets without cmu" } else { "packets with cmu" });
        for set in sets.iter().filter(|s| *s & 2 == cmu) {
            for (what, units) in [("short", short), ("long", long)] {
                let ops: Vec<&str> = (0..5).filter(|k| set >> k & 1 == 1).map(|k| units[k]).collect();
                let names: Vec<&str> = ops.iter().filter_map(|o| o.split('.').next()).collect();
                // not every set of long ones fits into the 16 bytes a packet may have
                if assemble(&ops.join(" | "), CODE).is_ok() {
                    t.add(format!("units {}, {what}", names.join("+")), &[&ops.join(" | ")]);
                }
            }
        }
        for (title, lines) in packets().iter().filter(|p| p.0.contains("cmu.") == (cmu == 2)) {
            t.add(title, &[lines]);
        }
        if cmu == 0 {
            t.add("a base the packet itself overwrites", &["lsu0.ldo.64.l v1 i16 0 | lsu1.ldo.64.h v1 i16 8 | iau.addi i16 i16 16", "lsu0.ldi.64.l v2 i17 | iau.addi i18 i17 8", "lsu0.st.32 i1 i28 | iau.addi i1 i1 5"]);
            t.add("three integers arrive together", &["lsu1.ldi.32 i8 i22", "nop 5", "lsu1.ldi.32 i10 i22 | iau.addi i14 i13 0", "nop 7", "lsu0.ldi.32 i9 i22 | lsu1.ldi.32 i11 i23", "nop 5", "lsu0.ldi.32 i3 i22 | lsu1.ldi.32 i4 i23 | iau.add i5 i6 i7"]);
            t.add("six integer registers read", &[&small, "iau.addi i5 i19 8", "iau.addi i6 i19 16", "vau.add.f16 v23 v23 v27 | lsu0.ldx.64.h v17 i5 i11 | lsu1.ldx.64.l v17 i6 i10 | iau.add i7 i21 i7"]);
            t.add("both halves by both units, two addresses", &[&(0..8).map(|k| format!("lsu0.ldi.64.l v{} i16 | lsu1.ldi.64.h v{k} i17", k + 1)).collect::<Vec<_>>().join("\n")]);
            let inside: Vec<String> = sum(16, 20).lines().enumerate().map(|(k, l)| format!("{l} | lsu1.ldi.32 i{} i22{}", 1 + k % 8, if k % 2 == 0 { " | iau.addi i12 i13 7" } else { "" })).collect();
            t.add("a sum with loads and integers in its packets", &[&inside.join("\n"), "nop 2", "vau.add.f16 v21 v22 v23 | lsu0.ldi.64.l v24 i16 | lsu1.ldi.64.h v24 i17", "nop 8", "cmu.cpvv v25 v20"]);
        } else {
            t.add("two loads and a max arrive together", &["lsu0.ld.64.l v1 i16 | lsu1.ld.64.h v2 i17", "nop 3", "cmu.max.f16 v3 v4 v5 | lsu0.ld.64.h v1 i18", "nop 2", "vau.add.f16 v6 v7 v8 | cmu.cpvv v9 v10"]);
            t.add("five vector registers read", &[&limits, &sum(6, 20), "nop 7", "vau.macpz.f16 v0 v9", "vau.macpz.f16 v1 v10", "vau.macpz.f16 v2 v11", "vau.macp.f16 v6 v14", "vau.macp.f16 v3 v12 | cmu.clampab.f16 v20 v30 v31 | lsu1.ldi.64.h v4 i17 | iau.add i10 i8 i13", "vau.macpw.f16 v21 v7 v13 | cmu.cmz.i32 i10 | lsu0.ldi.64.h v5 i16 | lsu1.ldi.64.l v5 i18"]);
            t.add("a store, a copy into its register, a sum", &[&sum(3, 20).replace("macpw.f16 v20", "macpz.f16"), "vau.macp.f16 v1 v3 | cmu.cpvv v22 v28 | lsu0.swzv8 33333333 | lsu1.sti.64.l v22 i24", "vau.macp.f16 v1 v4 | cmu.cpvv v23 v28 | lsu0.swzv8 44444444 | lsu1.st.64.h v23 i24", "vau.macpw.f16 v20 v1 v5 | cmu.cmz.i32 i1 | lsu0.swzv8 77777777"]);
            t.add("compare, two loads, a sum of the base", &["cmu.cmz.i32 i1 | lsu0.ldo.64.l v1 i16 0 | lsu1.ldo.64.h v1 i16 8 | iau.add i16 i17 i3"]);
            t.add("limits, two loads, an integer", &[&limits, "cmu.clampab.f16 v1 v30 v31 | lsu0.ldi.64.l v2 i16 | lsu1.ldi.64.h v3 i17 | iau.addi i1 i2 3"]);
        }
    }

    // ---- where a jump lands: seven instructions of 4 bytes, each with its own result; their other bytes are waits, so entering one
    // in the middle is harmless
    let sled = vec!["nop 1"; 40].join("\n");
    let landing = |at: usize| (0..7).map(|k| format!("{}iau.and i{} i1 i0", if k == at { "there: " } else { "" }, 4 * k + 4)).collect::<Vec<_>>().join("\n");
    let not_reached = "iau.or i2 i1 i1";
    let ones = vec!["nop 1"; 6].join("\n");
    let counts = vec!["iau.addi i5 i5 1"; 6].join("\n");
    let back = |at: usize, jump: &str| {
        format!("bru.bra entry\nnop 6\n{sled}\n{}\n{sled}\n.align 16\nbru.swih 31\nnop 6\n{sled}\nentry: {jump}\nnop 6\n{not_reached}", landing(at))
    };
    t.group("jumps");
    for at in [3, 0, 6] {
        t.add(format!("jmp forward to {at}"), &["lsu0.ldil i3 lo:there", "lsu1.ldih i3 hi:there", "nop 4", "bru.jmp i3", "nop 6", not_reached, &sled, &landing(at), &sled]);
    }
    // a jump that does not see the new number yet lands on stops: in this slice 0x10000 lower, or at `there` instead of `other`
    let two = landing(1).replace(&format!("iau.and i{} i1 i0", 4 * 5 + 4), &format!("other: iau.and i{} i1 i0", 4 * 5 + 4));
    let lower = format!("lsu1.ldih i3 {}", (CODE >> 16) - 1);
    for high in ["lsu1", "lsu0"] {
        t.add(format!("jmp right after the upper half by {high}"), &["lsu0.ldil i3 lo:there", &lower, "nop 4", &format!("{high}.ldih i3 hi:there"), "bru.jmp i3", "nop 6", not_reached, &sled, &landing(3), &sled]);
    }
    // the lower half clears the upper one: only now that the upper one is known to be in time
    for (low, high) in [("lsu0", "lsu0"), ("lsu1", "lsu0")] {
        t.add(format!("jmp right after the halves by {low} and {high}"), &[&format!("{low}.ldil i3 lo:there"), &format!("{high}.ldih i3 hi:there"), "bru.jmp i3", "nop 6", not_reached, &sled, &landing(3), &sled]);
    }
    let both = ["lsu0.ldil i3 lo:there", "lsu1.ldih i3 hi:there", "lsu0.ldil i6 lo:other", "lsu1.ldih i6 hi:other", "nop 2", "iau.sub i7 i6 i3", "nop 4"];
    let after = ["nop 6", not_reached, &sled, &two, &sled];
    t.add("jmp right after a sum", &[&both[..], &["iau.add i3 i3 i7", "bru.jmp i3"], &after].concat());
    t.add("jmp 2 after a sum", &[&both[..], &["iau.add i3 i3 i7", "nop 1", "bru.jmp i3"], &after].concat());
    for (n, behind) in [(4, "iau.addi i5 i5 1\nnop 5"), (5, "vau.add.f16 v1 v2 v3\nnop 5"), (24, &counts)] {
        t.add(format!("jmp with about {n} bytes behind it"), &["lsu0.ldil i3 lo:there", "lsu1.ldih i3 hi:there", "nop 4", "bru.jmp i3", behind, not_reached, &sled, &landing(3), &sled]);
    }

    // ---- branches: the ones with a single byte behind them first (that number is the field nobody has explained)
    t.group("branches");
    for (what, delay) in [("a wait of 6", "nop 6"), ("6 waits", &ones[..]), ("both", "nop 3\niau.addi i5 i5 1\nnop 1\niau.addi i5 i5 1"), ("6 instructions", &counts)] {
        for at in [3, 0, 1, 6] {
            t.add(format!("bra forward to {at}, {what}"), &["bru.bra there", delay, not_reached, &sled, &landing(at), &sled]);
        }
        if what == "a wait of 6" {
            for at in [3, 0, 6] {
                t.add(format!("bra backward to {at}"), &[&back(at, "bru.bra there")]);
            }
        }
    }
    for at in [3, 0, 6] {
        t.add(format!("jmp backward to {at}"), &[&back(at, "lsu0.ldil i3 lo:there\nlsu1.ldih i3 hi:there\nbru.jmp i3")]);
    }
    // behind a branch as many bytes as the kernels have: packets of 11 bytes, the rest waits
    for n in 1..=6 {
        let wide: Vec<String> = (0..n).map(|k| format!("lsu0.ldo.64.l v{k} i16 {} | lsu1.ldo.64.h v{k} i17 {}", 8 * k, 16 * k)).chain((n..6).map(|_| "nop 1".to_string())).collect();
        t.add(format!("bra with {n} packets of 11 bytes behind it"), &["bru.bra there", &wide.join("\n"), not_reached, &sled, &landing(3), &sled]);
    }
    // the first packet of a loop lies anywhere, also over the edge between two fetches
    let wide = "vau.add.f16 v1 v2 v3 | lsu0.ldo.64.l v7 i16 8 | lsu1.ldo.64.h v7 i17 16";
    for k in 0..16 {
        t.add(format!("bra to a packet of 14 bytes at {k} of 16"), &["bru.bra there", "nop 6", not_reached, &sled, ".align 16", &vec!["nop 1"; k].join("\n"), &format!("there: {wide}"), "iau.addi i1 i1 1"]);
    }

    // ---- conditions: i2 is left alone when the branch is taken. The flags outlive a program, so each test first makes them say
    // the opposite in another way: a comparison that does nothing is noticed
    t.group("conditions");
    let says = |c: &str, sign: i32| match c { "eq" => sign == 0, "neq" => sign != 0, "lt" => sign < 0, "lte" => sign <= 0, "gt" => sign > 0, "gte" => sign >= 0, _ => false };
    for c in shave_asm::asm::CONDITIONS {
        for value in [0u32, 5, 9] {
            // 5 less than nothing, equal, more
            let number = [format!("lsu0.ldil i1 {value}"), "nop 2".into(), "iau.subi i1 i1 5".into(), "nop 2".into()].join("\n");
            let end = format!("nop 6\n{not_reached}\n{sled}\nthere: iau.or i5 i3 i3");
            let sign = value as i32 - 5;
            let opposite = [1, 0, -1].into_iter().find(|o| says(c, *o) != says(c, sign)).unwrap_or(1);
            let number = [&number[..], &format!("lsu0.ldil i6 {}", opposite + 1), "lsu0.ldil i7 0", "nop 2", "iau.subi i6 i6 1", "nop 2"].join("\n");
            for (gap, wait) in [("", "nop 2"), (" at once", "")] {
                t.add(format!("if {sign} {c} 0{gap}, cmz"), &[&number, "cmu.cmii.i32 i6 i7", "nop 2", "cmu.cmz.i32 i1", wait, &format!("peu.pc1c {c} | bru.bra there"), &end]);
                t.add(format!("if {value} {c} 5{gap}, cmii"), &[&number, "iau.addi i1 i1 5", "lsu0.ldil i3 5", "nop 2", "cmu.cmz.i32 i6", "nop 2", "cmu.cmii.i32 i1 i3", wait, &format!("peu.pc1c {c} | bru.bra there"), &end]);
                t.add(format!("if {sign} {c} 0{gap}, iau"), &[&number, "iau.addi i6 i6 0", "nop 2", "iau.addi i1 i1 0", wait, &format!("peu.pc1i {c} | bru.bra there"), &end]);
            }
        }
    }
    // whether anything but a comparison changes what it said: instructions of the compare unit that end before and after it
    for value in [0, 3] {
        let end = format!("peu.pc1c neq | bru.bra there\nnop 6\n{not_reached}\n{sled}\nthere: iau.or i5 i3 i3");
        for (what, before, behind) in [
            ("copies before it", "cmu.cpvv v1 v2\ncmu.cpvv v3 v4\ncmu.cpvv v5 v6\ncmu.cpvv v7 v8", "nop 2"),
            ("a max before it", "cmu.max.f16 v1 v2 v3", ""),
            ("two maxima before it", "cmu.max.f16 v1 v2 v3\ncmu.max.f16 v4 v5 v6", ""),
            ("limits before it", "cmu.clampab.f16 v1 v2 v3\nnop 1", "nop 1"),
            ("copies behind it", "nop 1", "cmu.cpvv v1 v2\ncmu.cpvv v3 v4\nnop 3"),
            ("integers behind it", "nop 1", "iau.subi i6 i6 1\niau.add i7 i6 i6"),
        ] {
            t.add(format!("cmz of {value}, {what}"), &[&number(1, value), "nop 2", before, "cmu.cmz.i32 i1", behind, &end]);
        }
        t.add(format!("cmz of {value} right after the sum"), &[&number(1, 3 - value + 5), &number(3, 5 - value), &number(6, value), "nop 2", "cmu.cmz.i32 i6", "nop 2", "iau.sub i1 i1 i1", &format!("iau.addi i1 i1 {}", 3 - value), "cmu.cmz.i32 i1", "nop 2", &format!("peu.pc1c {} | bru.bra there\nnop 6\n{not_reached}\n{sled}\nthere: iau.or i5 i3 i3", if value == 0 { "neq" } else { "eq" })]);
        t.add(format!("cmii of {value} right after mini"), &[&number(1, 7), &number(3, value), &number(4, 3), &number(6, 0), "nop 2", "cmu.cmii.i32 i6 i4", "nop 2", "iau.mini i1 i1 i3", "cmu.cmii.i32 i1 i4", &format!("peu.pc1c {} | bru.bra there\nnop 6\n{not_reached}\n{sled}\nthere: iau.or i5 i3 i3", if value == 0 { "gte" } else { "lt" })]);
        for (what, behind) in [("a wait", "nop 6"), ("5 bytes", "vau.add.f16 v1 v2 v3\nnop 5")] {
            t.add(format!("cmz of {value}, jmp if neq, {what} behind it"), &[
                "lsu0.ldil i3 lo:there", "lsu1.ldih i3 hi:there", &number(1, value), "nop 2", "cmu.cmz.i32 i1", "peu.pc1c neq | bru.jmp i3", behind, not_reached, &sled, &landing(3), &sled,
            ]);
        }
    }

    t.group("loops");
    let count = ["lsu0.ldil i1 5", "loop: iau.addi i2 i2 1", "iau.subi i1 i1 1"];
    t.add("loop of 5, cmz", &[&count[..], &["cmu.cmz.i32 i1", "peu.pc1c neq | bru.bra loop", "nop 6"]].concat());
    t.add("loop of 5, iau", &[&count[..], &["peu.pc1i gt | bru.bra loop", "iau.addi i4 i4 1", "nop 5"]].concat());
    t.add("loop of 5, stores behind the branch", &["lsu0.ldil i3 5", "fill_loop: iau.subi i3 i3 1", "cmu.cmz.i32 i3", "peu.pc1c neq | bru.bra fill_loop", "lsu0.sti.64.l v0 i24", "lsu0.sti.64.l v1 i24", "nop 4"]);
    t.add("loop of 4, loads behind the branch, the test first", &["lsu0.ldil i23 4", "vau.xor v1 v1 v1", "nop 6",
        "loop: cmu.cmz.i32 i23 | lsu0.ldo.64.l v0 i16 0 | lsu1.ldo.64.h v0 i16 8 | iau.addi i16 i16 16", "peu.pc1c neq | bru.bra loop", "iau.subi i23 i23 1", "nop 4", "vau.add.f16 v1 v1 v0"]);
    let body = sum(10, 20).lines().enumerate().map(|(k, l)| match k {
        0 => format!("loop: {l} | iau.subi i23 i23 1"),
        4 => format!("{l} | cmu.max.f16 v21 v21 v20"),
        9 => format!("{l} | cmu.cmz.i32 i23"),
        _ => format!("{l} | lsu1.ldi.32 i{k} i22"),
    }).collect::<Vec<_>>().join("\n");
    t.add("loop of 3, a sum in each turn", &["lsu0.ldil i23 3", "nop 3", &body, "bru.bra loop | peu.pc1c neq", "lsu0.ldi.64.l v24 i16 | lsu1.ldi.64.h v24 i17", "vau.add.f16 v22 v22 v23", "nop 4"]);

    // ---- what the kernels for packed weights use besides: parts of numbers side by side in one word
    t.group("weights");
    for (what, op) in [("and", "iau.and"), ("or", "iau.or")] {
        t.add(format!("{what} of two numbers"), &[&format!("{op} i3 i1 i2"), &format!("{op} i4 i2 i12"), &format!("{op} i5 i3 i4")]);
    }
    for bits in [4u32, 2, 1] {
        let (keep, add) = shave_nn::kernels::unpacked(bits);
        let four = |b: u8| u32::from_le_bytes([b; 4]);
        let last = 8 - bits;
        t.add(format!("weights of {bits} bits out of a word, stored at once"), &[&number(4, four(keep)), &number(5, four(add)), "nop 2", "lsu0.ldi.32 i8 i22", "nop 1", "lsu1.ldi.32 i9 i22", "nop 6",
            "iau.and i1 i8 i4", "iau.or i1 i1 i5", "lsu0.sti.32 i1 i28", &format!("iau.shli i2 i8 {bits}"), "iau.and i2 i2 i4", "iau.or i2 i2 i5", "lsu0.sti.32 i2 i28",
            &format!("iau.shli i3 i9 {last}"), "iau.and i3 i3 i4", "lsu1.sti.32 i3 i28"]);
    }
    t.add("8 bytes each: four loads in a row, four stores in a row", &[
        &(0..4).map(|k| format!("lsu0.ldi.64.l v{k} i16")).collect::<Vec<_>>().join("\n"), "nop 6", &(0..4).map(|k| format!("lsu0.sti.64.l v{k} i24")).collect::<Vec<_>>().join("\n")]);

    t.groups
}

/// Numbers in the memory outside the slices, near its first, a middle and its last byte, and what a program does with them
/// while they take their time to come. One program per way to load.
fn far_loads() -> R<Vec<(String, Program, State)>> {
    let mut out = vec![];
    let mut r = Random(4242);
    let places = [FAR, FAR + 0x0123_4560, FAR + FAR_BYTES / 2 - 32, FAR + FAR_BYTES - 1024];
    let far: Vec<(u32, Vec<u8>)> = places.iter().map(|at| (*at, (0..512).map(|_| r.next() as u8).collect())).collect();
    // so that the vectors are numbers when a program calculates with them
    let ones: Vec<u8> = (0..256).flat_map(|_| r.half().to_le_bytes()).collect();
    let set = (0..4).map(|k| number(1 + k, places[k])).collect::<Vec<_>>().join("\n") + "\nnop 2";
    for (what, lines) in [
        ("words, used after 7", "lsu0.ldo.32 i5 i1 0\nnop 6\niau.add i6 i5 i7\nlsu1.ldo.32 i12 i4 508\nnop 6\niau.add i13 i12 i5"),
        ("a word, stored at once", "lsu0.ldi.32 i5 i2\nnop 6\nlsu1.st.32 i5 i28\nlsu0.ldi.32 i5 i2\nnop 6\nlsu0.sto.32 i5 i28 4"),
        ("8 bytes, into both halves", "lsu0.ldo.64.l v1 i3 0\nlsu0.ldo.64.h v1 i3 8\nlsu0.ldo.64.l v2 i3 40\nlsu0.ldo.64.h v2 i3 48\nnop 6\nlsu0.sti.64.l v1 i24\nlsu0.sti.64.h v1 i24\nlsu0.sti.64.l v2 i24\nlsu0.sti.64.h v2 i24"),
        ("8 bytes by both units at once", "lsu0.ldo.64.l v1 i1 0 | lsu1.ldo.64.h v1 i4 8\nnop 6\nlsu0.sti.64.l v1 i24\nlsu0.sti.64.h v1 i24"),
        ("while the slices are read and written", "lsu0.ldo.64.l v1 i1 16 | lsu1.ldo.64.l v2 i16 0\nlsu0.ldo.64.h v1 i2 16 | lsu1.st.64.l v3 i24\nlsu0.ldo.32 i5 i16 4\nnop 6\nlsu0.sto.64.l v1 i24 16\nlsu0.sto.64.h v1 i24 24\nlsu0.sto.64.l v2 i24 32"),
    ] {
        let p = Program { far: far.clone(), ..Program::text(&format!("{set}\n{lines}"))? };
        out.push((format!("far, {what}"), p, State::random(&mut r, false, false).normal()));
    }
    let many: Vec<String> = (0..8).map(|k| format!("lsu0.ldi.64.l v{k} i3")).chain((0..8).map(|k| format!("lsu0.sti.64.l v{k} i24"))).collect();
    for (what, wait) in [("used after 7", 0), ("used much later", 200)] {
        let wait = (0..wait / 10).map(|_| "nop 10\n").collect::<String>();
        let p = Program { far: far.clone(), ..Program::text(&format!("{set}\n{}\n{wait}", many.join("\n")))? };
        out.push((format!("far, 8 loads in a row, {what}"), p, State::random(&mut r, false, false).normal()));
    }
    let p = Program { far: vec![(places[1], ones)], ..Program::text(&format!("{set}\nlsu0.ldo.64.l v1 i2 0\nlsu0.ldo.64.h v1 i2 8\nnop 6\nvau.mul.f16 v2 v1 v1\nnop 2\nvau.add.f16 v3 v2 v1"))? };
    out.push(("far, floats into the arithmetic".into(), p, State::random(&mut r, false, false).normal()));
    Ok(out)
}

/// Every address line of the memory outside the slices, then long transfers at its start, middle and end.
fn far_streams<L: Link>(m: &mut Monitor<L>) -> R<()> {
    let places = || std::iter::once(0).chain((2..29).map(|k| 1u32 << k)).filter(|a| a + 4 <= FAR_BYTES);
    let mark = |a: u32| (a ^ 0x5A3C_96E1).wrapping_mul(0x9E37_79B1);
    // written from the last one down: a line that does not work brings the wrong mark to the lower address
    for a in places().collect::<Vec<_>>().into_iter().rev() {
        m.stream_in(FAR + a, &mark(a).to_le_bytes())?;
    }
    for a in places() {
        let got = m.stream_out(FAR + a, 4)?;
        if got != mark(a).to_le_bytes() {
            return Err(format!("the word at {:#010x} reads {got:02x?}, written {:02x?}", FAR + a, mark(a).to_le_bytes()));
        }
    }
    let mut r = Random(78);
    for (from, n) in [(0, 9_000_004), (FAR_BYTES as usize / 2 - 1_000_000, 2_000_000), (FAR_BYTES as usize - 3_000_320, 3_000_320)] {
        let data: Vec<u8> = (0..n / 4 + 1).flat_map(|_| (r.next() as u32).to_le_bytes()).take(n).collect();
        let at = FAR + from as u32;
        m.stream_in(at, &data)?;
        let back = m.stream_out(at, n)?;
        if let Some(k) = (0..n).find(|&k| back[k] != data[k]) {
            return Err(format!("the byte at {:#010x} reads {:#04x}, written {:#04x}", at + k as u32, back[k], data[k]));
        }
    }
    say!("{:40} same", "streams to the memory outside the slices");
    Ok(())
}

/// Numbers at the edges of what the kernels compute: no answer of a network hangs on them, but a comparison to the last bit does.
pub fn edges() -> Vec<(&'static str, String)> {
    let mut t = Tests::default();
    t.group("edges");
    let two = |a: u32, b: u32| all_lanes(1, a) + "\n" + &all_lanes(2, b);
    let (one, zero) = (all_lanes(5, 0x3C00), "vau.xor v3 v3 v3\nnop 2");
    let sum = "vau.macpz.f16 v1 v2\nvau.macpz.f16 v3 v5\nvau.macpz.f16 v3 v5\nvau.macpw.f16 v7 v3 v5";
    for (what, a, b) in [
        ("just below 2^-14, would round up to it", 0x21A8, 0x1DA8), ("below 2^-14", 0x2000, 0x1C00), ("2^-14", 0x2000, 0x2000), ("minus, below 2^-14", 0xA000, 0x1C00),
        ("with 2^-15", 0x0200, 0x4400), ("a tie to even, down", 0x3C01, 0x3E00), ("a tie to even, up", 0x3C03, 0x3E00), ("over the largest number", 0x7800, 0x4400), ("with minus zero", 0x8000, 0x3C00),
    ] {
        t.add(format!("product {what}"), &[&one, zero, &two(a, b), "vau.mul.f16 v6 v1 v2", "nop 2", sum]);
    }
    for (what, a, b) in [
        ("below 2^-14", 0x0600, 0x8400), ("of 2^-15 and 2^-14", 0x0200, 0x0400), ("of 2^-15 and 2^-15", 0x0200, 0x0200), ("a tie to even, down", 0x3C00, 0x1000), ("a tie to even, up", 0x3C01, 0x1000),
        ("a little over a tie", 0x3C00, 0x1001), ("x - x", 0x3C00, 0xBC00), ("of two minus zeros", 0x8000, 0x8000), ("over the largest number", 0x7BFF, 0x7000),
    ] {
        t.add(format!("sum {what}"), &[&two(a, b), "vau.add.f16 v6 v1 v2"]);
    }
    for (what, a, b) in [("0 and -0", 0, 0x8000), ("-0 and 0", 0x8000, 0), ("2^-15 and 0", 0x0200, 0), ("0 and 2^-15", 0, 0x0200), ("-2^-15 and 0", 0x8200, 0)] {
        t.add(format!("larger and smaller of {what}"), &[&two(a, b), &all_lanes(4, 0x4000), "cmu.max.f16 v6 v1 v2", "cmu.min.f16 v7 v1 v2", "nop 2", "cmu.clampab.f16 v1 v2 v4"]);
    }
    // every number a byte can be: 64 words, 32 vectors
    let bytes = |load: &str| {
        let store: String = (0..64).map(|_| "lsu0.sti.32 i1 i24 | iau.add i1 i1 i2\n").collect();
        let load: String = (0..32).map(|k| format!("lsu0.ldi.128.{load} v{k} i3\n")).collect();
        [number(1, 0x0302_0100), number(2, 0x0404_0404), "iau.addi i3 i24 0\nnop 2".into(), store + "nop 9", load + "nop 7"].join("\n")
    };
    t.add("all bytes as u8f", &[&bytes("u8f.f16")]);
    t.add("all bytes as i8", &[&bytes("i8.i16")]);
    t.add("all bytes as i8, then floats", &[&bytes("i8.i16"), &(0..32).map(|k| format!("cmu.cpvv.i16.f16 v{k} v{k}\n")).collect::<String>()]);
    let back: String = (0..32).map(|k| format!("cmu.cpvv.f16.u8fs v{k} v{k}\n")).collect();
    t.add("all bytes as u8f and back", &[&bytes("u8f.f16"), &back]);
    // half a step more: between two bytes, a little above or below the middle
    let more: String = (1..32).map(|k| format!("vau.add.f16 v{k} v{k} v0\n")).collect();
    t.add("all bytes as u8f, half a step more, and back", &[&bytes("u8f.f16"), &all_lanes(0, 0x1404), &more, "nop 3", &back]);
    t.add("floats to integers", &["cmu.cpvv.f16.i16s v1 v0", "cmu.cpvv.f16.i16s v2 v6", "cmu.cpvv.f16.i16s v3 v7", "cmu.cpvv.f16.i16s v4 v8"]);
    t.groups
}

/// The kernels as they are, each with a small job of its own that lies in the slice of this SHAVE, and all units of it for this
/// SHAVE.
fn kernels() -> R<Vec<(String, Program, State)>> {
    use shave_nn::plan::{ROOMS, join, Room, View, Weights, Windows, Writer};
    let programs = shave_nn::kernels::Programs::default();
    let mut out = vec![];
    // inputs of a convolution: 1, 2, 3 blocks of 16
    let packed = ["conv_h4", "conv_h2", "conv_h1", "conv_b4", "conv_b2", "conv_b1", "conv_h8f", "conv_h4f", "conv_h2f", "conv_h1f", "conv_b8f", "conv_b4f", "conv_b2f", "conv_b1f"];
    let jobs = [("conv_hh", 16), ("conv_hh", 32), ("conv_hh", 48), ("conv_hb", 16), ("conv_hb", 48), ("conv_bh", 16), ("conv_bh", 48), ("conv_bb", 16), ("conv_bb", 48), ("dw9", 0), ("max9", 0), ("max9b", 0), ("mean", 0), ("fill", 0), ("wait", 0)];
    for (name, ins) in jobs.into_iter().chain(packed.into_iter().flat_map(|k| [(k, 16), (k, 48)])) {
        // bits of a weight, in the memory outside the slices or not
        let bits = name.as_bytes().get(6).filter(|b| b.is_ascii_digit()).map(|b| (b - b'0') as u32);
        let outside = name.ends_with('f') && bits.is_some();
        let code = programs.code(&[name.to_string()].into())?;
        let mut r = Random(1000 + out.len() as u64);
        (0..5).for_each(|_| { r.next(); });
        let mut s = State::random(&mut r, false, false);
        // 8 KB: input from the start, output, weights, then tables and records
        let place = |at: u32| DATA + at;
        let mut mem: Vec<u8> = (0..0x2000).map(|_| 0).collect();
        let bytes_in = name.starts_with("conv_b");
        let (channels, edge) = if ins > 0 { (ins, 0) } else { (16, 1) };
        let pixel = (channels * if bytes_in { 1 } else { 2 }) as u32;
        let (h, w) = (3, 3);
        let row = pixel * (w + 2 * edge) as u32;
        for k in 0..((h + 2 * edge) as u32 * row / 2) as usize {
            let x = if name == "max9b" { 0 } else { r.half() };
            let x = if x & 0x7C00 == 0 { 0x1000 + r.below(0x2C00) as u16 } else { x };
            mem[2 * k..2 * k + 2].copy_from_slice(&if bytes_in { r.next() as u16 } else { x }.to_le_bytes());
        }
        let src = View { at: place(edge as u32 * (row + pixel)), pixel, row, bytes: bytes_in };
        let bytes_out = name == "max9b";
        let dst = View { at: place(0x800), pixel: 48, row: 48 * w as u32 + 32, bytes: bytes_out };
        let win = if ins > 0 { Windows { kh: 1, kw: 1, sh: 1, sw: 1, top: 0, left: 0 } } else { Windows { kh: 3, kw: 3, sh: 1, sw: 1, top: -1, left: -1 } };
        let outs = 16;
        let mut numbers: Vec<f32> = (0..outs * ins.max(9) + outs).map(|_| 0.3 * shave_asm::f16::to_f32(r.half())).collect();
        if let Some(b) = bits.filter(|b| *b < 8) {
            let few = |x: usize| match b { 4 => x as f32 - 8.0, 2 => (x % 3) as f32 - 1.0, _ => (x % 2) as f32 * 2.0 - 1.0 };
            (0..outs * ins).for_each(|k| numbers[k] = (1 + k / ins) as f32 * 0.02 * few(r.below(16)));
        }
        let at = |o: usize, i: usize, y: usize, x: usize| numbers[if ins > 0 { o * ins + i } else { 9 * o + 3 * y + x }];
        let weights = Weights { ins: ins.max(1), outs, at: &at, bias: &numbers[numbers.len() - outs..], scale: (1.0, 0.5), lo: -1.5, hi: 1.0 };
        let small = matches!(name, "conv_hb" | "conv_bb") || bits.is_some();
        let pack = bits.is_some_and(|b| b < 8);
        let tables = Room { from: place(0x1400), to: place(0x2000) };
        // all the work for this SHAVE: the others have more than enough already
        let load = std::array::from_fn(|n| if n == N as usize { 0 } else { u64::MAX / 2 });
        let mut wr = Writer::new(None, tables);
        wr.load = load;
        if ins > 0 {
            wr.conv(0, &src, &dst, h, w, &win, &weights, small, pack, outside)?;
            // the only room for unpacked weights that anyone uses is that of this SHAVE
            wr.sizes.remove(&ROOMS);
            wr.place_weights(vec![(place(0xC00), place(0x1200))])?;
            wr.placed.insert(ROOMS, vec![place(0x1200); SHAVES as usize]);
        }
        let placed = wr.placed;
        wr = Writer::new(Some(&code), tables);
        (wr.placed, wr.load) = (placed, load);
        match name {
            "dw9" => wr.depthwise(&src, &dst, h, w, &win, &weights, false)?,
            "max9" | "max9b" => wr.largest(&src, &dst, channels, h, w, &win)?,
            "mean" => wr.mean(&src, &dst, channels, h, w, 0.5)?,
            "fill" => wr.fill(place(0x40), 0x50, 0x20, 5)?,
            // the counters of all others say that they are here
            "wait" => {
                (0..SHAVES as usize).filter(|n| *n != N as usize).for_each(|n| mem[0xC00 + 4 * n] = 1);
                mem[0xC00 + 4 * N as usize..][..4].fill(0);
                wr.wait(place(0xC00))?
            }
            _ => wr.conv(0, &src, &dst, h, w, &win, &weights, small, pack, outside)?,
        }
        wr.halt()?;
        let records = wr.tables.take(wr.records.len(), 16, "records")?;
        if ins > 0 && !wr.programs.contains(name) {
            return Err(format!("{name} is not what the planner takes: {:?}", wr.programs));
        }
        let (far, near): (Vec<_>, Vec<_>) = join(wr.parts)?.into_iter().partition(|p| p.0 >= FAR);
        for (at, b) in near.into_iter().chain([(records, wr.records)]) {
            mem[(at - DATA) as usize..][..b.len()].copy_from_slice(&b);
        }
        let (base, code_bytes) = code.copies()?.swap_remove(N as usize);
        (s.i[18], s.i[17], s.i[30]) = (records, 8 * N, base + code.label("stop")?);
        s.mem = words(&mem);
        let title = if ins > 0 { format!("kernel {name}, {ins} inputs") } else { format!("kernel {name}") };
        let mut b = code_bytes;
        b.resize(b.len().next_multiple_of(4), 0);
        out.push((title, Program { at: base, bytes: b, entry: base + code.label("start")?, data: DATA, far }, s));
    }
    Ok(out)
}

/// Long transfers in both directions, of whole packets and not, checked against the short way.
fn streams<L: Link>(m: &mut Monitor<L>) -> R<()> {
    let mut r = Random(77);
    for n in [512, 4, 516, 1024, 4092, 100_000, 0x2_0000] {
        let data: Vec<u8> = (0..n).map(|_| r.next() as u8).collect();
        let at = slice(2) + 16 * r.below(100) as u32;
        m.stream_in(at, &data)?;
        let short = bytes(&m.dump(at, n.min(1024) as u32 / 4)?);
        let end = bytes(&m.dump(at + n as u32 - 4, 1)?);
        if short != data[..short.len()] || end != data[n - 4..] {
            return Err(format!("a stream of {n} bytes to {at:#x} does not read back"));
        }
        if m.stream_out(at, n)? != data {
            return Err(format!("a stream of {n} bytes from {at:#x} is not what is there"));
        }
    }
    say!("{:40} same", "streams of 4 bytes to 128 KB");
    Ok(())
}

/// A program did not come to its stop: it is somewhere else, and nobody knows what it did there.
fn ran_away(differences: &[String]) -> bool {
    differences.first().is_some_and(|d| d.starts_with("no stop"))
}

pub fn trial<L: Link>(m: &mut Monitor<L>, power: bool, file: &str, names: &[&str]) -> R<()> {
    let own = file == "-";
    let bench_far = own && m.far()?;
    let mut groups = if own { built_in() } else { vec![("programs", "\n".to_string() + &std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?)] };
    if own {
        groups.push(("kernels", String::new()));
        if bench_far {
            groups.push(("far", String::new()));
        }
        groups.extend(edges());
    }
    // whole groups are run in their order, each one only when nothing was different in those before it
    let in_order = own && names.iter().all(|n| groups.iter().any(|g| g.0 == *n));
    let mut bench = Bench { m, power };
    bench.up()?;
    let (mut good, mut bad) = (0, vec![]);
    'groups: for (group, text) in &groups {
        let before = bad.len();
        let mut tests: Vec<(String, Program, Option<State>)> = vec![];
        for part in text.split("\n== ").skip(1) {
            let (title, source) = part.split_once('\n').unwrap_or((part, ""));
            tests.push((title.into(), Program::text(source).map_err(|e| format!("{title}: {e}"))?, None));
        }
        if *group == "kernels" {
            tests = kernels()?.into_iter().filter(|t| t.1.far.is_empty()).map(|(t, p, s)| (t, p, Some(s))).collect();
        }
        if *group == "far" {
            // the memory itself first, then loads by hand, then the kernels that use it
            if names.is_empty() || names.contains(group) {
                far_streams(bench.m)?;
            }
            tests = far_loads()?.into_iter().chain(kernels()?.into_iter().filter(|t| !t.1.far.is_empty())).map(|(t, p, s)| (t, p, Some(s))).collect();
        }
        for (title, program, state) in tests {
            if !names.is_empty() && !names.iter().any(|n| title.contains(n) || group == n) {
                continue;
            }
            let s = state.unwrap_or_else(|| {
                let s = State::random(&mut Random(1 + good + bad.len() as u64), false, false);
                if own { s.normal() } else { s }
            });
            let d = bench.check(&program, &s).map_err(|e| format!("{title}: {e}"))?;
            say!("{:40} {}", title, if d.is_empty() { "same".into() } else { format!("DIFFERENT: {}", d[..d.len().min(4)].join("; ")) });
            let away = ran_away(&d);
            if d.is_empty() { good += 1 } else { bad.push(title) }
            if away {
                say!("this one ran somewhere else: no more of them without knowing why");
                break 'groups;
            }
        }
        if in_order && bad.len() > before && *group != "edges" {
            say!("the tests behind the group \"{group}\" build on it: not run");
            break;
        }
    }
    if own && (names.is_empty() || names.contains(&"streams")) && bad.is_empty() {
        streams(bench.m)?;
    }
    say!("{good} the same, {} different", bad.len());
    if bad.is_empty() { Ok(()) } else { Err(format!("different: {}", bad.join(", "))) }
}

pub struct Fuzz {
    seed: u64,
    rounds: usize,
    packets: usize,
    loose: bool,
    plain: bool,
    wild: bool,
    without: Vec<String>,
}

impl Fuzz {
    pub fn new(args: &[&str]) -> R<Fuzz> {
        let mut f = Fuzz { seed: 1, rounds: 200, packets: 24, loose: false, plain: false, wild: false, without: vec![] };
        for a in args.iter().filter(|a| !a.starts_with("--")) {
            let number = |t: &str| t.parse::<u64>().map_err(|_| format!("cannot read {a}"));
            match a.split_once('=').unwrap_or((a, "")) {
                ("seed", n) => f.seed = number(n)?.max(1),
                ("rounds", n) => f.rounds = number(n)? as usize,
                ("packets", n) => f.packets = number(n)? as usize,
                ("loose", "") => f.loose = true,
                ("plain", "") => f.plain = true,
                ("wild", "") => f.wild = true,
                ("without", t) => f.without.push(t.into()),
                _ => return Err(format!("cannot read {a}")),
            }
        }
        Ok(f)
    }

    /// A program that keeps all rules the model knows, one packet per line.
    fn program(&self, r: &mut Random, s: &State) -> Vec<String> {
        let mut lines: Vec<String> = vec![];
        // packets left of a running sum, and waiting cycles after it
        let (mut sum, mut gap) = (0usize, 0usize);
        let mut tries = 0;
        while lines.len() < self.packets && tries < 4000 {
            tries += 1;
            let start = sum == 0 && gap == 0 && !self.plain && !self.loose && r.below(4) == 0;
            let length = if start { 4 + r.below(14) } else { sum };
            let (mut ops, mut wrote) = (vec![], vec![]);
            if length > 0 {
                let place = if start { 0 } else { Self::terms(&lines) };
                let v = |r: &mut Random| r.below(FLOATS.end);
                ops.push(match place {
                    0..=2 => format!("vau.macpz.f16 v{} v{}", v(r), v(r)),
                    _ if length == 1 => {
                        let d = v(r);
                        wrote.push(32 + d);
                        format!("vau.macpw.f16 v{d} v{} v{}", v(r), v(r))
                    }
                    _ => format!("vau.macp.f16 v{} v{}", v(r), v(r)),
                });
                if r.below(2) == 0 {
                    let lanes: String = if r.below(2) == 0 { r.below(8).to_string().repeat(8) } else { (0..8).map(|_| r.below(8).to_string()).collect() };
                    ops.push(format!("lsu0.swzv8 {lanes}"));
                }
            }
            for unit in ["vau", "cmu", "lsu0", "lsu1", "iau"] {
                let taken = ops.iter().any(|o| o.starts_with(unit)) || (unit == "vau" && (sum > 0 || start));
                if !taken && r.below(2) == 0 {
                    if let Some(o) = self.op(r, unit, &mut wrote) {
                        ops.push(o);
                    }
                }
            }
            let line = if ops.is_empty() { format!("nop {}", 1 + r.below(3)) } else { ops.join(" | ") };
            if ops.is_empty() && length > 0 {
                continue;
            }
            lines.push(line);
            if self.loose {
                lines.push("nop 16".into());
            }
            // the model decides whether it is allowed, and whether the numbers stay numbers; a sum has to come to its end
            let left = length.saturating_sub(1);
            let mut test = lines.clone();
            (0..left).rev().for_each(|k| test.push(Self::term(&test, k)));
            match in_model(&test.join("\n"), s) {
                Ok(End { tame: true, .. }) => {
                    gap = if length == 1 { 7 } else { gap.saturating_sub(1) };
                    sum = left;
                }
                _ => {
                    lines.pop();
                    if self.loose {
                        lines.pop();
                    }
                    // waiting is allowed outside a sum only
                    if length == 0 && r.below(3) == 0 {
                        lines.push("nop 1".into());
                        gap = gap.saturating_sub(1);
                    }
                }
            }
        }
        (0..sum).rev().for_each(|k| lines.push(Self::term(&lines, k)));
        lines
    }

    /// Terms the running sum at the end of `lines` has so far.
    fn terms(lines: &[String]) -> usize {
        lines.iter().rev().take_while(|l| l.contains("vau.macp.") || l.contains("vau.macpz.")).count()
    }

    /// A plain next term of that sum, with `left` more to come.
    fn term(lines: &[String], left: usize) -> String {
        match (left, Self::terms(lines)) {
            (0, _) => "vau.macpw.f16 v0 v0 v1",
            (_, 0..=2) => "vau.macpz.f16 v0 v1",
            _ => "vau.macp.f16 v0 v1",
        }.into()
    }

    /// One random instruction for a unit; `wrote`: registers this packet writes already (vectors as 32 + number).
    fn op(&self, r: &mut Random, unit: &str, wrote: &mut Vec<usize>) -> Option<String> {
        let table = if unit.starts_with("lsu") { Unit::Lsu0 } else { [Unit::Vau, Unit::Cmu, Unit::Iau][["vau", "cmu", "iau"].iter().position(|u| *u == unit)?] };
        let forms: Vec<_> = isa().forms.iter().filter(|f| {
            f.unit == table && !f.name.contains("f32") && !f.name.contains(".mac") && !f.name.contains("swzv8") && !self.without.iter().any(|w| f.name.contains(w.as_str()))
        }).collect();
        let f = forms[r.below(forms.len())];
        let name = &f.name;
        let short = name.split_once('.')?.1;
        // whether the vectors it writes and reads hold integers
        let (made, read) = match short {
            "xor" | "cpivr.x16" | "cpivr.x32" => (true, true),
            "cpvv.i16.f16" => (false, true),
            "cpvv.f16.i16s" | "cpvv.f16.u8fs" => (true, false),
            "cpvv" => (true, r.below(2) == 0),
            _ => {
                let i = short.contains("i16") || short.contains("i32");
                (i, i)
            }
        };
        let word = short.ends_with(".32") && unit.starts_with("lsu");
        let store = short.starts_with("st");
        let mut t = if unit.starts_with("lsu") { format!("{unit}.{short}") } else { name.clone() };
        let mut new = vec![];
        for (k, field) in f.fields.iter().enumerate() {
            let vector = |r: &mut Random, integer: bool| if integer { INTEGERS.start + r.below(INTEGERS.len()) } else { r.below(FLOATS.end) };
            let address = |r: &mut Random| match (store, word) {
                (false, false) => r.one(&FROM),
                (false, true) => r.one(&FROM_WORD),
                (true, false) => r.one(&TO),
                (true, true) => r.one(&TO_WORD),
            };
            let memory = unit.starts_with("lsu") && !short.starts_with("ldi") && !short.starts_with("ldih") || short.starts_with("ldi.");
            let n = match field.kind {
                Kind::VecWrite | Kind::VecBoth => {
                    let v = vector(r, made);
                    new.push(32 + v);
                    format!("v{v}")
                }
                // a store may write any vector
                Kind::VecRead => format!("v{}", if store { r.below(32) } else { vector(r, read) }),
                Kind::IntWrite | Kind::IntPart => {
                    let i = r.one(&NUMBERS);
                    new.push(i);
                    format!("i{i}")
                }
                Kind::IntRead | Kind::IntBoth if memory && k == 1 => {
                    let i = address(r);
                    if field.kind == Kind::IntBoth {
                        new.push(i);
                    }
                    format!("i{i}")
                }
                Kind::IntRead if memory && k == 2 => format!("i{}", r.one(&STEPS)),
                Kind::IntRead => format!("i{}", r.below(32)),
                Kind::IntBoth => {
                    let i = r.one(&NUMBERS);
                    new.push(i);
                    format!("i{i}")
                }
                Kind::Unsigned if memory => format!("{}", if word { 4 * r.below(48) } else { 8 * r.below(24) }),
                Kind::Unsigned => format!("{}", r.below(1 << field.width)),
                Kind::Signed => format!("{}", r.below(1 << field.width) as i64 - (1 << (field.width - 1))),
                _ => return None,
            };
            t += " ";
            t += &n;
        }
        // ldx of a word wants a multiple of 4, which the distances are
        if new.iter().any(|n| wrote.contains(n)) {
            return None;
        }
        wrote.extend(new);
        Some(t)
    }

    /// The programs of all rounds, for the checker of rules and coverage.
    pub fn programs(&self) -> Vec<String> {
        (0..self.rounds).map(|round| {
            let mut r = Random((self.seed << 20) + round as u64 + 1);
            (0..10).for_each(|_| { r.next(); });
            let s = State::random(&mut r, !self.without.iter().any(|w| "lsu.ldx".contains(w.as_str())), self.wild);
            self.program(&mut r, &s).join("\n")
        }).collect()
    }

    pub fn run<L: Link>(&self, m: &mut Monitor<L>, power: bool) -> R<()> {
        // a wrong order of the units in a packet would put random bits into the branch unit: first the packets one by one
        trial(m, power, "-", &["numbers", "addresses", "packets without cmu", "packets with cmu"])?;
        let mut bench = Bench { m, power };
        bench.up()?;
        let (mut packets, mut seen, mut bad) = (0, std::collections::BTreeMap::<String, usize>::new(), 0);
        for round in 0..self.rounds {
            let mut r = Random((self.seed << 20) + round as u64 + 1);
            (0..10).for_each(|_| { r.next(); });
            let s = State::random(&mut r, !self.without.iter().any(|w| "lsu.ldx".contains(w.as_str())), self.wild);
            let mut lines = self.program(&mut r, &s);
            let d = bench.compare(&lines.join("\n"), &s)?;
            packets += lines.len();
            for l in &lines {
                l.split('|').filter_map(|o| o.split_whitespace().next()).for_each(|o| *seen.entry(o.replace("lsu0", "lsu").replace("lsu1", "lsu")).or_default() += 1);
            }
            if d.is_empty() {
                continue;
            }
            bad += 1;
            say!("\nround {round}: {}", d[..d.len().min(3)].join("; "));
            // the search below runs a program up to a hundred times more: not one that runs somewhere else
            let stays = |t: &str, d: &[String]| if ran_away(d) { Err(format!("a program ran somewhere else, no more of them:\n{t}")) } else { Ok(()) };
            stays(&lines.join("\n"), &d)?;
            let differs = |bench: &mut Bench<L>, t: &str| -> R<bool> {
                if !in_model(t, &s).is_ok_and(|e| e.tame) {
                    return Ok(false);
                }
                let d = bench.compare(t, &s)?;
                stays(t, &d)?;
                Ok(!d.is_empty())
            };
            // the shortest program that still ends differently
            let mut k = 0;
            while k < lines.len() {
                let mut less = lines.clone();
                less.remove(k);
                let t = less.join("\n");
                if differs(&mut bench, &t)? { lines = less } else { k += 1 }
            }
            // and single instructions of its packets
            for k in 0..lines.len() {
                let mut o = 0;
                loop {
                    let ops: Vec<&str> = lines[k].split(" | ").collect();
                    if o >= ops.len() || ops.len() < 2 {
                        break;
                    }
                    let rest: Vec<&str> = ops.iter().enumerate().filter(|x| x.0 != o).map(|x| *x.1).collect();
                    let mut less = lines.clone();
                    less[k] = rest.join(" | ");
                    let t = less.join("\n");
                    if differs(&mut bench, &t)? { lines = less } else { o += 1 }
                }
            }
            let d = bench.compare(&lines.join("\n"), &s)?;
            say!("shortest program that differs:\n    {}\n  {}", lines.join("\n    "), d[..d.len().min(4)].join("\n  "));
            if bad >= 5 {
                say!("enough of them, stopping here");
                break;
            }
        }
        say!("\n{} programs, {packets} packets, {} kinds of instructions; {bad} programs ended differently", self.rounds, seen.len());
        say!("{}", seen.iter().map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>().join(", "));
        if bad == 0 { Ok(()) } else { Err("the chip and the model do not agree".into()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::Board;
    use shave_asm::f16;

    #[test]
    fn random_programs_agree_with_themselves() {
        for args in [&["rounds=30"][..], &["rounds=20", "loose"], &["rounds=20", "plain", "seed=9", "wild"]] {
            let mut m = Monitor { link: Board::new() };
            Fuzz::new(args).unwrap().run(&mut m, false).unwrap();
            assert_eq!(m.link.faults, [""; 0]);
        }
    }

    #[test]
    fn built_in_programs_run() {
        let mut m = Monitor { link: Board::new() };
        trial(&mut m, false, "-", &[]).unwrap();
        assert_eq!(m.link.faults, [""; 0]);
    }

    /// Every small job writes all of its output: 9 pixels of 16 channels, one of the mean, 5 runs of zeros, one counter.
    #[test]
    fn kernels_do_their_work() {
        let all = kernels().unwrap();
        assert_eq!(all.len(), 15 + 28);
        for (title, p, s) in all {
            let end = run_model(&p, &s).unwrap();
            let changed = |from: usize, to: usize| (from / 4..to / 4).filter(|&k| s.mem[k] != end.state.mem[k]).count();
            let output = if title.contains("wait") { changed(0xC00, 0xC30) } else if title.contains("fill") { changed(0x40, 0x40 + 5 * 0x50) } else { changed(0x800, 0xC00) };
            let want = [("wait", 1), ("fill", 40), ("mean", 8), ("max9b", 36)].iter().find(|w| title.contains(w.0)).map_or(72, |w| w.1);
            println!("{title}: {} bytes of code, {output} words of output", p.bytes.len());
            // now and then a result is zero, or two of them are
            assert!(output <= want && output + 12 >= want, "{title}: {output} words, {want} expected");
        }
    }

    #[test]
    fn random_floats_are_numbers() {
        let mut r = Random(5);
        assert!((0..10_000).all(|_| f16::to_f64(r.half()).abs() < 8.0));
    }
}
