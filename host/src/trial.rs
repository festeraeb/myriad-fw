//! `shave12 trial` and `shave12 fuzz`: short programs on one SHAVE of the stick and in the model (`shave_asm::sim`), from the
//! same registers and memory. Whatever ends differently is printed; that is how the instruction table and the model are
//! checked against the chip.
//!
//!   shave12 trial STREAM PAYLOAD FILE [NAME..] [--power-on]
//!   shave12 fuzz STREAM PAYLOAD [seed=N] [rounds=N] [packets=N] [loose] [plain] [wild] [without=PART] [--power-on]
//!
//! With `model -` instead of STREAM PAYLOAD both sides are the model. FILE: programs for the assembler, each after a line
//! `== NAME`; `-` stands for the ones in here: long transfers, packets of many units, branches, conditions, loops. NAME: only the programs
//! with this text in their names. `loose` leaves 16 cycles after every packet (then latencies do not matter), `plain` uses
//! no running sums, `without` leaves out instructions whose names contain the text.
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
/// 15 words of one-byte waits, then `bru.swih 31` and `nop 6`: ends wherever it is entered, but for three bytes in 64.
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
            1 => sign | self.below(0x800) as u16,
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
        for k in (0..WORDS).filter(|&k| self.mem[k] != want.mem[k]) {
            out.push(format!("memory +{:x} is {:08x}, model {:08x}", 4 * k, self.mem[k], want.mem[k]));
        }
        out
    }
}

/// The program with a stop behind it and harmless memory behind that.
fn finished(source: &str) -> R<Vec<u8>> {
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

/// `Err`: the program breaks a rule of the chip as we know it.
fn in_model(source: &str, s: &State) -> R<End> {
    let code = finished(source)?;
    let mut m = Machine::new(1);
    m.cores[0].home = None;
    m.put(CODE, &code);
    m.put(DATA, &bytes(&s.mem));
    m.cores[0].i = s.i;
    let all = bytes(&s.v);
    for k in 0..32 {
        m.cores[0].v[k].copy_from_slice(&all[16 * k..16 * k + 16]);
    }
    m.start(0, CODE);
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
    Ok(End { state: State { i: m.cores[0].i, v, mem: words(m.bytes(DATA, 4 * WORDS)) }, stop: m.cores[0].pc & !15, tame })
}

struct Bench<'a, L: Link> {
    m: &'a mut Monitor<L>,
    power: bool,
}

impl<L: Link> Bench<'_, L> {
    fn up(&mut self) -> R<()> {
        match self.m.bring_up(N, self.power)? {
            OK => self.m.place(slice(N), &HARMLESS.repeat(SLICE as usize / 64)),
            code => Err(format!("SHAVE {N}: {}", name(code))),
        }
    }

    /// What the chip does differently; nothing if both agree.
    fn compare(&mut self, source: &str, s: &State) -> R<Vec<String>> {
        let want = in_model(source, s)?;
        self.m.place(CODE, &words(&finished(source)?))?;
        self.m.place(DATA, &s.mem)?;
        self.m.set_block(N, sreg::V0, &s.v)?;
        self.m.set_regs(N, &s.i)?;
        let r = self.m.run(&[Job { shave: N, entry: CODE, stub: want.stop, mark: None, arg: None }], false)?;
        let i = self.m.regs(N)?.try_into().map_err(|_| "registers")?;
        let got = State { i, v: self.m.block(N, sreg::V0, 128)?, mem: self.m.dump(DATA, WORDS as u32)? };
        let mut out = got.differences(&want.state);
        if r.code != OK {
            let j = r.jobs[0];
            out.insert(0, format!("no stop at {:#x}: halt reason {:#x}, pc {:#x}", want.stop, j.reason, j.pc));
            self.up()?;
        }
        Ok(out)
    }
}

/// Programs that try what the kernels build on, the harmless things first.
fn built_in() -> String {
    let mut t = String::new();
    let mut add = |title: String, lines: &[&str]| t += &format!("\n== {title}\n{}\n", lines.join("\n"));

    let long = ["vau.add.f16 v1 v2 v3", "cmu.max.f16 v4 v5 v6", "lsu0.ldo.64.l v7 i16 8", "lsu1.ldo.64.h v8 i17 24", "iau.addi i1 i2 77"];
    let short = ["vau.xor v1 v2 v3", "cmu.cpvv v4 v5", "lsu0.ld.64.l v7 i16", "lsu1.ld.64.h v8 i17", "iau.or i1 i2 i3"];
    for set in (1..32u32).filter(|s| s.count_ones() > 1) {
        for (what, units) in [("long", long), ("short", short)] {
            let ops: Vec<&str> = (0..5).filter(|k| set >> k & 1 == 1).map(|k| units[k]).collect();
            let names: Vec<&str> = ops.iter().filter_map(|o| o.split('.').next()).collect();
            // not every set of long ones fits into the 16 bytes a packet may have
            if assemble(&ops.join(" | "), CODE).is_ok() {
                add(format!("units {}, {what}", names.join("+")), &[&ops.join(" | ")]);
            }
        }
    }

    // where a branch lands: seven instructions of 4 bytes, each with its own result; their other bytes are waits, so
    // entering one in the middle is harmless
    let sled = vec!["nop 1"; 40].join("\n");
    let landing = |at: usize| (0..7).map(|k| format!("{}iau.and i{} i1 i0", if k == at { "there: " } else { "" }, 4 * k + 4)).collect::<Vec<_>>().join("\n");
    let not_reached = "iau.or i2 i1 i1";
    let ones = vec!["nop 1"; 6].join("\n");
    let counts = vec!["iau.addi i5 i5 1"; 6].join("\n");
    for (what, delay) in [("a wait of 6", "nop 6"), ("6 waits", &ones), ("6 instructions", &counts), ("both", "nop 3\niau.addi i5 i5 1\nnop 1\niau.addi i5 i5 1")] {
        for at in [3, 0, 1, 6] {
            add(format!("bra forward to {at}, {what}"), &["bru.bra there", delay, not_reached, &sled, &landing(at), &sled]);
        }
    }
    let back = |at: usize, jump: &str| {
        format!("bru.bra entry\nnop 6\n{sled}\n{}\n{sled}\n.align 16\nbru.swih 31\nnop 6\n{sled}\nentry: {jump}\nnop 6\n{not_reached}", landing(at))
    };
    for at in [3, 0, 6] {
        add(format!("bra backward to {at}"), &[&back(at, "bru.bra there")]);
        add(format!("jmp forward to {at}"), &["lsu0.ldil i3 lo:there", "lsu1.ldih i3 hi:there", "nop 4", "bru.jmp i3", "nop 6", not_reached, &sled, &landing(at), &sled]);
        add(format!("jmp backward to {at}"), &[&back(at, "lsu0.ldil i3 lo:there\nlsu1.ldih i3 hi:there\nbru.jmp i3")]);
    }

    // conditions: i2 is left alone when the branch is taken
    for c in shave_asm::asm::CONDITIONS {
        for value in [0u32, 5, 9] {
            // 5 less than nothing, equal, more
            let number = [format!("lsu0.ldil i1 {value}"), "nop 2".into(), "iau.subi i1 i1 5".into(), "nop 2".into()].join("\n");
            let end = format!("nop 6\n{not_reached}\n{sled}\nthere: iau.or i5 i3 i3");
            let sign = value as i32 - 5;
            for (gap, wait) in [("", "nop 2"), (" at once", "")] {
                add(format!("if {sign} {c} 0{gap}, cmz"), &[&number, "cmu.cmz.i32 i1", wait, &format!("peu.pc1c {c} | bru.bra there"), &end]);
                add(format!("if {value} {c} 5{gap}, cmii"), &[&number, "iau.addi i1 i1 5", "lsu0.ldil i3 5", "nop 2", "cmu.cmii.i32 i1 i3", wait, &format!("peu.pc1c {c} | bru.bra there"), &end]);
                add(format!("if {sign} {c} 0{gap}, iau"), &[&number, "iau.addi i1 i1 0", wait, &format!("peu.pc1i {c} | bru.bra there"), &end]);
            }
        }
    }
    let count = ["lsu0.ldil i1 5", "loop: iau.addi i2 i2 1", "iau.subi i1 i1 1"];
    add("loop of 5, cmz".into(), &[&count[..], &["cmu.cmz.i32 i1", "peu.pc1c neq | bru.bra loop", "nop 6"]].concat());
    add("loop of 5, iau".into(), &[&count[..], &["peu.pc1i gt | bru.bra loop", "iau.addi i4 i4 1", "nop 5"]].concat());
    t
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
    println!("{:40} same", "streams of 4 bytes to 128 KB");
    Ok(())
}

pub fn trial<L: Link>(m: &mut Monitor<L>, power: bool, file: &str, names: &[&str]) -> R<()> {
    let text = if file == "-" { built_in() } else { "\n".to_string() + &std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))? };
    let mut bench = Bench { m, power };
    if file == "-" && (names.is_empty() || names.contains(&"streams")) {
        streams(bench.m)?;
    }
    bench.up()?;
    let (mut good, mut bad) = (0, vec![]);
    for part in text.split("\n== ").skip(1) {
        let (title, source) = part.split_once('\n').unwrap_or((part, ""));
        if !names.is_empty() && !names.iter().any(|n| title.contains(n)) {
            continue;
        }
        let s = State::random(&mut Random(1 + good + bad.len() as u64), false, false);
        let d = bench.compare(source, &s).map_err(|e| format!("{title}: {e}"))?;
        println!("{:40} {}", title, if d.is_empty() { "same".into() } else { format!("DIFFERENT: {}", d[..d.len().min(4)].join("; ")) });
        if d.is_empty() { good += 1 } else { bad.push(title.to_string()) }
    }
    println!("{good} the same, {} different", bad.len());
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

    pub fn run<L: Link>(&self, m: &mut Monitor<L>, power: bool) -> R<()> {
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
            println!("\nround {round}: {}", d[..d.len().min(3)].join("; "));
            // the shortest program that still ends differently
            let mut k = 0;
            while k < lines.len() {
                let mut less = lines.clone();
                less.remove(k);
                let t = less.join("\n");
                if in_model(&t, &s).is_ok_and(|e| e.tame) && !bench.compare(&t, &s)?.is_empty() { lines = less } else { k += 1 }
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
                    if in_model(&t, &s).is_ok_and(|e| e.tame) && !bench.compare(&t, &s)?.is_empty() { lines = less } else { o += 1 }
                }
            }
            let d = bench.compare(&lines.join("\n"), &s)?;
            println!("shortest program that differs:\n    {}\n  {}", lines.join("\n    "), d[..d.len().min(4)].join("\n  "));
            if bad >= 5 {
                println!("enough of them, stopping here");
                break;
            }
        }
        println!("\n{} programs, {packets} packets, {} kinds of instructions; {bad} programs ended differently", self.rounds, seen.len());
        println!("{}", seen.iter().map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>().join(", "));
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

    #[test]
    fn random_floats_are_numbers() {
        let mut r = Random(5);
        assert!((0..10_000).all(|_| f16::to_f64(r.half()).abs() < 8.0));
    }
}
