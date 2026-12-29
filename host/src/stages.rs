//! The five stages of the SHAVE bring-up. Each step answers yes or no; the first no ends the run.
//!
//! a  power, clock and reset of SHAVE 0, its registers hold what we write
//! b  SHAVE 0 runs code: first a row of waits, then every instruction form we use, then a store
//! c  the same on SHAVE 1 to 11, one after the other
//! d  all 12 together, each writing its own index and a sum
//! e  adding two blocks of numbers on 12 SHAVEs, checked word for word, with the time for 1 and for 12

use crate::monitor::{name, Job, Link, Monitor, Stopped};
use crate::usb::R;
use shave_asm::{programs as prog, Insn, Insn::*, Lsu::*, I};
use shave_ctl::*;
use std::time::Instant;

pub struct Options {
    pub power: bool,
    /// Last stage to run.
    pub until: char,
}

/// Registers of the probes point here, 16 bytes apart: a misread load or store still lands in this area.
const SINK: u32 = 0xA000;
const SINK_WORDS: u32 = 128;
const KNOWN_WORD: u32 = 0xC0DE_5A7E;

/// Stage e, offsets in each slice.
const A: u32 = 0x8000;
const B: u32 = 0xC000;
const OUT: u32 = 0x1_0000;
const TURNS: u32 = 0x1_4000;
const ORDERS: u32 = 0x1_5400;
const MARKS: u32 = 0x1_5800;
pub const WORDS: u32 = 4096;

fn step(ok: bool, what: &str, seen: &str) -> R<()> {
    println!("  {} {what}{}{seen}", if ok { "yes" } else { "NO " }, if seen.is_empty() { "" } else { ": " });
    if ok { Ok(()) } else { Err(format!("{what}: {seen}")) }
}

fn stop_text(s: &Stopped) -> String {
    format!("halt reason {:#x}, pc {:#010x}, i18 {:#010x}", s.reason, s.pc, s.i18)
}

pub fn run<L: Link>(m: &mut Monitor<L>, o: &Options) -> R<()> {
    type Stage<L> = fn(&mut Monitor<L>, &Options) -> R<()>;
    let list: [(char, &str, Stage<L>); 5] = [
        ('a', "SHAVE 0: power, clock, reset", stage_a),
        ('b', "SHAVE 0 runs our code and writes to CMX", stage_b),
        ('c', "the other 11, one after the other", stage_c),
        ('d', "all 12 together", stage_d),
        ('e', "add two blocks on 12 SHAVEs", stage_e),
    ];
    for (id, title, stage) in list {
        if id > o.until {
            break;
        }
        println!("STAGE {id}  {title}");
        match stage(m, o) {
            Ok(()) => println!("STAGE {id}  PASS\n"),
            Err(e) => {
                println!("STAGE {id}  FAIL  {e}\n");
                return Err(format!("stage {id} failed: {e}"));
            }
        }
    }
    Ok(())
}

fn state<L: Link>(m: &mut Monitor<L>, when: &str) -> R<()> {
    println!("  registers {when}:");
    for (block, base, offsets) in [
        ("clocks   ", CPR, &[0x00, 0x04, 0x10, 0x14, 0x34, 0x54][..]),
        ("power    ", PWR, &[0x20, 0x24, 0x28, 0x2C]),
        ("SHAVE clk", SCK, &[0x48, 0x50]),
        ("SHAVE 0  ", shave(0), &[0x1000, 0x1004, 0x100C, 0x1024, 0x6010]),
    ] {
        print!("    {block} {base:08x}:");
        for &o in offsets {
            print!("  +{o:x}={:08x}", m.peek(base + o)?);
        }
        println!();
    }
    Ok(())
}

fn start_shave<L: Link>(m: &mut Monitor<L>, n: u32, o: &Options) -> R<()> {
    let code = m.bring_up(n, o.power)?;
    if code == E_NEEDS_POWER {
        return Err(format!(
            "the power island of SHAVE {n} is off. Switching it on has not been done on our stick before; \
             run again with --power-on to allow it"
        ));
    }
    step(code == OK, &format!("SHAVE {n} is powered, clocked, out of reset and holds register values"), &name(code))
}

fn stage_a<L: Link>(m: &mut Monitor<L>, o: &Options) -> R<()> {
    state(m, "before")?;
    let on = m.peek(PWR + 0x2C)?;
    let list: Vec<String> = (0..SHAVES).filter(|&n| on & island(n) != 0).map(|n| n.to_string()).collect();
    println!("  SHAVE power islands on: {}", if list.is_empty() { "none".into() } else { list.join(" ") });
    start_shave(m, 0, o)?;
    state(m, "after")?;
    stop_stubs(m, 0)?;
    step(true, "slice 0 of the CMX holds what we write", "")
}

fn stop_stubs<L: Link>(m: &mut Monitor<L>, n: u32) -> R<()> {
    m.place(slice(n) + prog::STUB, &prog::stub())?;
    m.place(slice(n) + prog::STUB2, &prog::stub())
}

/// Only machine code known on this chip.
fn sled<L: Link>(m: &mut Monitor<L>, n: u32) -> R<Job> {
    let (code, at) = prog::sled();
    let entry = slice(n) + prog::CODE;
    m.place(entry, &code)?;
    Ok(Job { shave: n, entry, stub: entry + at, mark: None, arg: None })
}

struct Seen {
    stop: Stopped,
    in_time: bool,
    /// Register, before, after.
    regs: Vec<(usize, u32, u32)>,
    /// Address, after.
    memory: Vec<(u32, u32)>,
}

impl Seen {
    fn text(&self) -> String {
        let mut t = String::new();
        for (k, _, v) in &self.regs {
            t += &format!("i{k}={v:#010x} ");
        }
        for (a, v) in &self.memory {
            t += &format!("[{a:#010x}]={v:#010x} ");
        }
        if t.is_empty() {
            t = "nothing changed ".into();
        }
        format!("{t}({}{})", if self.in_time { "" } else { "did not stop where it should, " }, stop_text(&self.stop))
    }
}

fn sink_word(k: u32) -> u32 {
    0x5A00_0000 | (k * 0x101)
}

/// Run one piece of code with every register pointing into the sink, and see what it changed.
fn probe<L: Link>(m: &mut Monitor<L>, n: u32, code: &[u32], at: u32, special: &[(usize, u32)], stub: u32) -> R<Seen> {
    let sink = slice(n) + SINK;
    m.place(sink, &(0..SINK_WORDS).map(sink_word).collect::<Vec<_>>())?;
    m.place(slice(n) + at, code)?;
    let mut before: [u32; 32] = std::array::from_fn(|k| sink + 16 * k as u32);
    for &(k, v) in special {
        before[k] = v;
    }
    m.set_regs(n, &before)?;
    let r = m.run(&[Job { shave: n, entry: slice(n) + at, stub, mark: None, arg: None }], false)?;
    let after = m.regs(n)?;
    let now = m.dump(sink, SINK_WORDS)?;
    if r.code != OK {
        // it may be stuck in the middle of something: reset it (its island is on, so nothing touches power)
        m.bring_up(n, false)?;
    }
    Ok(Seen {
        stop: r.jobs[0],
        in_time: r.code == OK,
        regs: (0..32).filter(|&k| before[k] != after[k]).map(|k| (k, before[k], after[k])).collect(),
        memory: (0..SINK_WORDS)
            .filter(|&k| now[k as usize] != sink_word(k))
            .map(|k| (sink + 4 * k, now[k as usize]))
            .collect(),
    })
}

/// SHAVE `n` stores the known word: the test of stages b and c.
fn store<L: Link>(m: &mut Monitor<L>, n: u32) -> R<(bool, String)> {
    let (code, at) = prog::store_word();
    let home = slice(n) + prog::CODE;
    let seen = probe(m, n, &code, prog::CODE, &[(17, KNOWN_WORD)], home + at)?;
    let target = slice(n) + SINK + 16 * 18;
    Ok((seen.in_time && seen.regs.is_empty() && seen.memory == [(target, KNOWN_WORD)], seen.text()))
}

/// One instruction and all it may change.
struct Check {
    insn: Insn,
    /// Registers that do not point to their usual place in the sink.
    special: Vec<(usize, u32)>,
    regs: Vec<(usize, u32)>,
    memory: Vec<(u32, u32)>,
    jumps: bool,
}

/// What the instructions of our programs do to registers and memory: first one plain example of each kind, then every
/// register and offset field with every one of its bits.
fn groups() -> Vec<(&'static str, Vec<Check>)> {
    const REGS: [u8; 8] = [0, 1, 2, 4, 8, 16, 21, 31];
    const OFFSETS: [u16; 11] = [0, 4, 8, 16, 32, 64, 128, 256, 512, 1024, shave_asm::MAX_OFFSET];
    let reg = |k: u8| CMX + SINK + 16 * k as u32;
    let plain = |insn, regs| Check { insn, special: vec![], regs, memory: vec![], jumps: false };
    let add = |d: u8, a: u8, b: u8| plain(Add(I(d), I(a), I(b)), vec![(d as usize, reg(a).wrapping_add(reg(b)))]);
    let add_imm = |d: u8, a: u8, v: u8| plain(AddImm(I(d), I(a), v), vec![(d as usize, reg(a) + v as u32)]);
    let jump = |r: u8| Check { special: vec![(r as usize, CMX + prog::STUB2)], jumps: true, ..plain(Jmp(I(r), 1), vec![]) };
    // the base is set back by the offset, so the address is always the place of register b in the sink
    let load = |u, d: u8, b: u8, o: u16| Check {
        special: vec![(b as usize, reg(b) - o as u32)],
        ..plain(Ldo32(u, I(d), I(b), o), vec![(d as usize, sink_word(4 * b as u32))])
    };
    let store = |u, s: u8, b: u8, o: u16| Check {
        special: vec![(b as usize, reg(b) - o as u32)],
        memory: vec![(reg(b), if s == b { reg(b) - o as u32 } else { reg(s) })],
        ..plain(Sto32(u, I(s), I(b), o), vec![])
    };
    let memory = |one: &dyn Fn(u8, u8, u16) -> Check| -> Vec<Check> {
        let regs = REGS.into_iter().flat_map(|r| [(r, 6, 4), (5, r, 4)]);
        regs.chain(OFFSETS.map(|o| (5, 6, o))).map(|(v, b, o)| one(v, b, o)).collect()
    };
    let add_fields = REGS.into_iter().flat_map(|r| [add(r, 6, 7), add(5, r, 7), add(5, 6, r)]);
    let imm_fields = REGS.into_iter().flat_map(|r| [add_imm(r, 6, 100), add_imm(5, r, 100)]);
    vec![
        ("IAU.ADD i5 i6 i7", vec![add(5, 6, 7)]),
        ("IAU.ADD i5 i6 100", vec![add_imm(5, 6, 100)]),
        ("LSU0.LDO.32 i5 i6 4", vec![plain(Ldo32(L0, I(5), I(6), 4), vec![(5, sink_word(6 * 4 + 1))])]),
        ("BRU.JMP i9", vec![jump(9)]),
        ("NOP 1 to 8", (1..=8).map(|n| plain(Nop(n), vec![])).collect()),
        ("IAU.ADD, every field", add_fields.collect()),
        (
            "IAU.ADD with a number, every field",
            imm_fields.chain([1, 2, 4, 8, 16, 32, 64, 127].map(|v| add_imm(5, 6, v))).collect(),
        ),
        ("BRU.JMP, register field", REGS.map(jump).into()),
        ("LSU0.LDO.32, every field", memory(&|d, b, o| load(L0, d, b, o))),
        ("LSU1.LDO.32, every field", memory(&|d, b, o| load(L1, d, b, o))),
        ("LSU0.STO.32, every field", memory(&|s, b, o| store(L0, s, b, o))),
        ("LSU1.STO.32, every field", memory(&|s, b, o| store(L1, s, b, o))),
    ]
}

fn stage_b<L: Link>(m: &mut Monitor<L>, _: &Options) -> R<()> {
    let job = sled(m, 0)?;
    let r = m.run(&[job], false)?;
    step(r.code == OK, "it runs a row of waits and stops at their end (machine code known on this chip)", &stop_text(&r.jobs[0]))?;

    let mut wrong = Vec::new();
    for (text, checks) in groups() {
        let many = checks.len();
        let (mut right, mut shown) = (0, String::new());
        for c in checks {
            let (code, at) = prog::probe(c.insn);
            let stub = if c.jumps { prog::STUB2 } else { prog::CODE + at };
            let seen = probe(m, 0, &code, prog::CODE, &c.special, CMX + stub)?;
            let got: Vec<(usize, u32)> = seen.regs.iter().map(|&(k, _, v)| (k, v)).collect();
            let ok = seen.in_time && got == c.regs && seen.memory == c.memory;
            right += ok as usize;
            if many == 1 {
                shown = seen.text();
            } else if !ok && shown.is_empty() {
                shown = format!(", first wrong {:?} [{}]: {}", c.insn, hex(&c.insn.encode()), seen.text());
            }
        }
        if many > 1 {
            shown = format!("{right} of {many}{shown}");
        }
        if step(right == many, &format!("{text} does what we think"), &shown).is_err() {
            wrong.push(text);
        }
    }
    let (ok, seen) = store(m, 0)?;
    if step(ok, "LSU0.STO.32 writes the known word to CMX", &seen).is_err() {
        wrong.push("LSU0.STO.32 of the known word");
    }
    if wrong.is_empty() { Ok(()) } else { Err(format!("the MA2450 reads these differently: {}", wrong.join(", "))) }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

fn stage_c<L: Link>(m: &mut Monitor<L>, o: &Options) -> R<()> {
    for n in 1..SHAVES {
        start_shave(m, n, o)?;
        stop_stubs(m, n)?;
        let job = sled(m, n)?;
        let r = m.run(&[job], false)?;
        step(r.code == OK, &format!("SHAVE {n} runs and stops"), &stop_text(&r.jobs[0]))?;
        let (ok, seen) = store(m, n)?;
        step(ok, &format!("SHAVE {n} writes the known word to its CMX"), &seen)?;
    }
    Ok(())
}

fn finished(r: &crate::monitor::RunResult, jobs: &[Job]) -> R<()> {
    match r.failed {
        None => Ok(()),
        Some(k) => {
            let s = r.jobs.get(k).map(stop_text).unwrap_or_default();
            Err(format!("SHAVE {} did not finish: {s}", jobs.get(k).map_or(99, |j| j.shave)))
        }
    }
}

fn stage_d<L: Link>(m: &mut Monitor<L>, _: &Options) -> R<()> {
    let order = |n: u32| slice(n) + prog::DATA;
    let out = |n: u32| slice(n) + prog::DATA + 0x100;
    for n in 0..SHAVES {
        m.place(slice(n) + prog::CODE, &prog::index_and_sum())?;
    }
    const ROUNDS: u32 = 10;
    let mut right = [0; SHAVES as usize];
    let mut first_wrong = None;
    for round in 1..=ROUNDS {
        let addend = |n: u32| next_random(round << 8 | n);
        let mark = 0xD07E_0000 | round;
        let mut jobs = Vec::new();
        for n in 0..SHAVES {
            m.fill(out(n), 4, 0xEEEE_EEEE)?;
            m.place(order(n), &[n, addend(n), out(n), mark])?;
            jobs.push(Job {
                shave: n,
                entry: slice(n) + prog::CODE,
                stub: slice(n) + prog::STUB,
                mark: Some((out(n) + 8, mark)),
                arg: Some(order(n)),
            });
        }
        let r = m.run(&jobs, false)?;
        finished(&r, &jobs)?;
        for n in 0..SHAVES {
            let got = m.dump(out(n), 4)?;
            if got == [n, n.wrapping_add(addend(n)), mark, 0xEEEE_EEEE] {
                right[n as usize] += 1;
            } else {
                first_wrong.get_or_insert(format!("SHAVE {n}, round {round}: {got:08x?}"));
            }
        }
    }
    let text = right.iter().map(|r| r.to_string()).collect::<Vec<_>>().join(" ");
    let seen = first_wrong.clone().unwrap_or(format!("right rounds of {ROUNDS} per SHAVE: {text}"));
    step(first_wrong.is_none(), "all 12 started together write their own index and the right sum", &seen)
}

fn random_block(seed: u32) -> Vec<u32> {
    let mut v = seed;
    (0..WORDS)
        .map(|_| {
            v = next_random(v);
            v
        })
        .collect()
}

/// Compare the whole result with the sum computed here.
fn check_sums<L: Link>(m: &mut Monitor<L>, inputs: &[(Vec<u32>, Vec<u32>)], who: &str) -> R<()> {
    let (mut wrong, mut first) = (0u32, None);
    for n in 0..SHAVES {
        let got = m.dump(slice(n) + OUT, WORDS)?;
        let (a, b) = &inputs[n as usize];
        for (i, &g) in got.iter().enumerate() {
            let want = a[i].wrapping_add(b[i]);
            if g != want {
                wrong += 1;
                first.get_or_insert(format!("part {n}, word {i}: {g:#010x} instead of {want:#010x}"));
            }
        }
    }
    let total = SHAVES * WORDS;
    let seen = first.map_or(format!("{total} of {total} words"), |f| format!("{wrong} of {total} wrong, first {f}"));
    step(wrong == 0, &format!("{who}: every word equals the sum computed on the host"), &seen)
}

fn stage_e<L: Link>(m: &mut Monitor<L>, _: &Options) -> R<()> {
    let p = prog::add_blocks();
    let turns = WORDS / prog::TURN;
    let mut inputs = Vec::new();
    for n in 0..SHAVES {
        let base = slice(n);
        m.place(base + prog::CODE, &p.code)?;
        let list: Vec<u32> = (1..=turns)
            .map(|t| base + prog::CODE + if t < turns { p.turn } else { p.finish })
            .collect();
        m.place(base + TURNS, &list)?;
        let (seed_a, seed_b) = (0xA11C_E000 + n, 0xB0B0_0000 + n);
        m.generate(base + A, WORDS, seed_a)?;
        m.generate(base + B, WORDS, seed_b)?;
        let (a, b) = (random_block(seed_a), random_block(seed_b));
        if m.dump(base + A, WORDS)? != a || m.dump(base + B, WORDS)? != b {
            return Err(format!("the input numbers in slice {n} are not the ones made on the host"));
        }
        inputs.push((a, b));
    }

    // SHAVE `who` adds part `part`; its order, turn list and mark lie in its own slice
    let order = |who: u32, part: u32| slice(who) + ORDERS + 64 * part;
    let mark = |who: u32, part: u32| (slice(who) + MARKS + 4 * part, 0xADD0_0000 | part);
    let job = |who: u32, part: u32| Job {
        shave: who,
        entry: slice(who) + prog::CODE,
        stub: slice(who) + prog::STUB,
        mark: Some(mark(who, part)),
        arg: Some(order(who, part)),
    };
    let together: Vec<Job> = (0..SHAVES).map(|n| job(n, n)).collect();
    let alone: Vec<Job> = (0..SHAVES).map(|part| job(0, part)).collect();
    for (who, part) in (0..SHAVES).map(|n| (n, n)).chain((1..SHAVES).map(|part| (0, part))) {
        let (at, value) = mark(who, part);
        let s = slice(part);
        m.place(order(who, part), &[s + A, s + B, s + OUT, slice(who) + TURNS, at, value])?;
    }

    for (jobs, serial, who) in [(&together, false, "12 SHAVEs, one part each"), (&alone, true, "SHAVE 0 alone, all 12 parts")] {
        for n in 0..SHAVES {
            m.fill(slice(n) + OUT, WORDS, 0xEEEE_EEEE)?;
        }
        let r = m.run(jobs, serial)?;
        finished(&r, jobs)?;
        check_sums(m, &inputs, who)?;
    }

    if m.link.model() {
        println!("  no times: this is a model");
        return Ok(());
    }
    let mut ms = [0.0; 2];
    for (i, (jobs, serial, rounds)) in [(&alone, true, 41), (&together, false, 401)].into_iter().enumerate() {
        m.jobs(jobs, serial, 1_000_000)?;
        let mut runs: Vec<f64> = Vec::new();
        for _ in 0..5 {
            let mut took = [0.0; 2];
            for (t, r) in took.iter_mut().zip([1, rounds]) {
                let start = Instant::now();
                let code = m.start(r)?;
                *t = start.elapsed().as_secs_f64();
                if code != OK {
                    return Err(format!("timing run: {}", name(code)));
                }
            }
            runs.push((took[1] - took[0]) / (rounds - 1) as f64 * 1e3);
        }
        runs.sort_by(f64::total_cmp);
        ms[i] = runs[2];
        let (jobs, spread) = (if serial { " 1 SHAVE " } else { "12 SHAVEs" }, runs[4] - runs[0]);
        println!("  time {jobs}: {:.4} ms for {} words (median of 5, spread {spread:.4})", ms[i], SHAVES * WORDS);
    }
    println!("  12 SHAVEs are {:.2} times as fast as 1 (starting them included)", ms[0] / ms[1]);
    check_sums(m, &inputs, "after the timing runs")
}
