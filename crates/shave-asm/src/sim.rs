//! A model of the SHAVEs that runs the machine code of our kernels: exact results, cycle counts without waiting for
//! memory, and an error for everything a real core would silently do wrong (a result used too early, a pause inside a
//! running sum, a sum started too soon after the last one, an instruction the table does not know).
//!
//! It checks the kernels against our own reading of the instructions. What the chip does is only known from the chip.

use crate::f16;
use crate::isa::{decode, isa, Form, Kind, Op, Packet, Unit};
use std::collections::HashMap;

pub const CMX: u32 = 0x7000_0000;
pub const CMX_BYTES: usize = 2 << 20;
const SLICE: usize = 128 << 10;
/// Cycles after a branch that are still executed.
const DELAY: u64 = crate::asm::BRANCH_DELAY;
/// Waiting cycles needed between `macpw` and the next `macpz` (measured, spec section 18).
const SUM_GAP: u64 = 7;

/// What an instruction occupies, one bit per cycle from its own on: the ways for results into the registers and two adders,
/// see the places below. Two instructions that want the same thing in the same cycle spoil both results. Measured with pairs
/// of instructions and with random programs (spec section 18).
pub type Uses = [u16; 8];
/// Results of the integer unit; vectors out of the vector unit; its adder for 16-bit floats, and the one for everything else.
const IAU: usize = 0;
const VAU: usize = 1;
const FLOAT_ADDER: usize = 2;
const OTHER_ADDER: usize = 3;
/// Vectors out of the compare unit, and integers; the second load/store unit steps its base registers through the latter.
const CMU_VECTOR: usize = 4;
const CMU_INTEGER: usize = 5;
/// Integers out of the first load/store unit; those out of the second one follow.
const LSU_INTEGER: usize = 6;

pub fn uses(name: &str, unit: Unit, latency: u8) -> Uses {
    let op = name.split('.').nth(1).unwrap_or("");
    let mut u = [0; 8];
    match (unit, op) {
        (Unit::Iau, _) => u[IAU] = 1 << latency,
        (Unit::Vau, "macp" | "macpz") => {}
        (Unit::Vau, "macpw") => {
            u[VAU] = 1 << 5 | 1 << 10;
            u[FLOAT_ADDER] = 1 << 1 | 1 << 4;
            u[OTHER_ADDER] = 1 << 1 | 1 << 2 | 1 << 4 | 1 << 6 | 1 << 7;
        }
        // these are on the way one or two cycles earlier than the table lets the next instruction use them
        (Unit::Vau, "xor") => u[VAU] = 1 << 1,
        (Unit::Vau, "add" | "sub") if name.ends_with(".i16") || name.ends_with(".i32") => (u[VAU], u[OTHER_ADDER]) = (1 << 2, 1),
        (Unit::Vau, "add" | "sub") => (u[VAU], u[if name.ends_with(".f16") { FLOAT_ADDER } else { OTHER_ADDER }]) = (1 << 3, 1),
        (Unit::Vau, _) => u[VAU] = 1 << 3,
        (Unit::Cmu, "cmz" | "cmii") => {}
        (Unit::Cmu, "cpii") => u[CMU_INTEGER] = 1 << 2,
        (Unit::Cmu, "max" | "min") if name.ends_with(".i32") => u[CMU_INTEGER] = 1 << 3,
        (Unit::Cmu, "cpivr") => u[CMU_VECTOR] = 1 << 2,
        (Unit::Cmu, _) => u[CMU_VECTOR] = if name == "cmu.cpvv" { 1 << 2 } else { 1 << 3 },
        (Unit::Lsu0 | Unit::Lsu1, _) => {
            let load = op.starts_with("ld") && name.ends_with(".32");
            if load || matches!(op, "ldil" | "ldih") {
                u[LSU_INTEGER + usize::from(unit == Unit::Lsu1)] = 1 << latency;
            }
            if unit == Unit::Lsu1 && matches!(op, "ldi" | "sti") {
                u[CMU_INTEGER] = 1 << 3;
            }
        }
        _ => {}
    }
    u
}

/// A register whose last result is ready at `ready` gets another one at `done`. The table says when a result can be used; the
/// cycle in which it is written may be the next one, for bytes widened to 16 bits even the one after, so
/// two results on their way need two cycles between them.
fn too_close(ready: u64, now: u64, done: u64) -> bool {
    ready >= done || ready > now && ready + 2 >= done
}

/// Do two instructions spoil each other if the second runs `k` cycles after the first?
pub fn clash(first: &Uses, second: &Uses, k: i64) -> bool {
    (0..16).contains(&k) && first.iter().zip(second).any(|(a, b)| a >> k & b != 0)
}

/// The compare unit reads integer registers through the ports of the second load/store unit: its first one where that unit
/// reads the distance of an `ldx`, its second one where it reads the base. `clampab` reads its third vector where the first
/// load/store unit reads the 64 bits it stores (both measured, spec section 18).
pub fn ports_clash(a: (Unit, &Form), b: (Unit, &Form)) -> bool {
    let integers = |f: &Form| f.fields.iter().filter(|x| matches!(x.kind, Kind::IntRead | Kind::IntBoth)).count();
    let one = |a: (Unit, &Form), b: (Unit, &Form)| {
        a.0 == Unit::Cmu && b.0 == Unit::Lsu1 && (integers(a.1) > 1 && integers(b.1) > 0 || integers(a.1) > 0 && b.1.name.starts_with("lsu.ldx"))
    };
    let third = |a: (Unit, &Form), b: (Unit, &Form)| {
        a.1.name.starts_with("cmu.clampab") && b.0 == Unit::Lsu0 && b.1.name.starts_with("lsu.st") && b.1.name.contains(".64")
    };
    one(a, b) || one(b, a) || third(a, b) || third(b, a)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ty {
    F16,
    F32,
    I16,
    I32,
}

/// Memory form of a load: bytes read and what becomes of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mem {
    Low,
    High,
    Signed8,
    Fraction8,
    Unsigned8,
    Word,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Do {
    Vau(char, Ty),
    VecXor,
    Sum { fresh: bool },
    SumOut,
    Max,
    Min,
    Clamp0,
    ClampAb,
    IntMax,
    IntMin,
    Copy,
    IntToHalf,
    HalfToInt,
    HalfToByte,
    Splat16,
    Splat32,
    IntCopy,
    TestZero,
    Compare,
    /// memory form, then what is added to the base: 0 nothing, 1 step afterwards, 2 number, 3 register
    Load(Mem, u8),
    Store(Mem, u8),
    LoadLow,
    LoadHigh,
    Swizzle,
    Int(u8),
    IntImm(u8),
    Bra,
    Jmp,
    Stop,
    If { compare_unit: bool },
}

fn meaning(name: &str) -> Option<Do> {
    let mem = |t: &str| {
        Some(match t {
            "64.l" => Mem::Low,
            "64.h" => Mem::High,
            "128.i8.i16" => Mem::Signed8,
            "128.u8f.f16" => Mem::Fraction8,
            "128.u8.f16" => Mem::Unsigned8,
            "32" => Mem::Word,
            _ => return None,
        })
    };
    let ty = |t: &str| Some(match t { "f16" => Ty::F16, "f32" => Ty::F32, "i16" => Ty::I16, "i32" => Ty::I32, _ => return None });
    if let Some(rest) = name.strip_prefix("lsu.") {
        let (op, t) = rest.split_once('.').unwrap_or((rest, ""));
        return Some(match op {
            "ld" => Do::Load(mem(t)?, 0),
            "ldi" => Do::Load(mem(t)?, 1),
            "ldo" => Do::Load(mem(t)?, 2),
            "ldx" => Do::Load(mem(t)?, 3),
            "st" => Do::Store(mem(t)?, 0),
            "sti" => Do::Store(mem(t)?, 1),
            "sto" => Do::Store(mem(t)?, 2),
            "ldil" => Do::LoadLow,
            "ldih" => Do::LoadHigh,
            "swzv8" => Do::Swizzle,
            _ => return None,
        });
    }
    let int = |t: &str| ["add", "sub", "mul", "mini", "maxi", "and", "or", "xor", "shl", "shr.u32"].iter().position(|x| *x == t).map(|k| k as u8);
    if let Some(op) = name.strip_prefix("iau.") {
        return Some(match op {
            "incs" => Do::IntImm(0),
            "addi" => Do::IntImm(0),
            "subi" => Do::IntImm(1),
            "muli" => Do::IntImm(2),
            "shli" => Do::IntImm(8),
            "shri.u32" => Do::IntImm(9),
            _ => Do::Int(int(op)?),
        });
    }
    Some(match name {
        "vau.xor" => Do::VecXor,
        "vau.macp.f16" => Do::Sum { fresh: false },
        "vau.macpz.f16" => Do::Sum { fresh: true },
        "vau.macpw.f16" => Do::SumOut,
        "cmu.max.f16" => Do::Max,
        "cmu.min.f16" => Do::Min,
        "cmu.clamp0.f16" => Do::Clamp0,
        "cmu.clampab.f16" => Do::ClampAb,
        "cmu.max.i32" => Do::IntMax,
        "cmu.min.i32" => Do::IntMin,
        "cmu.cpvv" => Do::Copy,
        "cmu.cpvv.i16.f16" => Do::IntToHalf,
        "cmu.cpvv.f16.i16s" => Do::HalfToInt,
        "cmu.cpvv.f16.u8fs" => Do::HalfToByte,
        "cmu.cpivr.x16" => Do::Splat16,
        "cmu.cpivr.x32" => Do::Splat32,
        "cmu.cpii" => Do::IntCopy,
        "cmu.cmz.i32" => Do::TestZero,
        "cmu.cmii.i32" => Do::Compare,
        "bru.bra" => Do::Bra,
        "bru.jmp" => Do::Jmp,
        "bru.swih" => Do::Stop,
        "peu.pc1c" => Do::If { compare_unit: true },
        "peu.pc1i" => Do::If { compare_unit: false },
        _ => {
            let (op, t) = name.strip_prefix("vau.")?.split_once('.')?;
            Do::Vau(match op { "add" => '+', "sub" => '-', "mul" => '*', _ => return None }, ty(t)?)
        }
    })
}

pub type Vector = [u8; 16];

pub fn halves(v: &Vector) -> [u16; 8] {
    std::array::from_fn(|k| u16::from_le_bytes([v[2 * k], v[2 * k + 1]]))
}

pub fn vector(h: [u16; 8]) -> Vector {
    std::array::from_fn(|k| h[k / 2].to_le_bytes()[k % 2])
}

fn words(v: &Vector) -> [u32; 4] {
    std::array::from_fn(|k| u32::from_le_bytes([v[4 * k], v[4 * k + 1], v[4 * k + 2], v[4 * k + 3]]))
}

fn from_words(w: [u32; 4]) -> Vector {
    std::array::from_fn(|k| w[k / 4].to_le_bytes()[k % 4])
}

fn vau(op: char, ty: Ty, a: &Vector, b: &Vector) -> Vector {
    match ty {
        Ty::F16 | Ty::I16 => {
            let (x, y) = (halves(a), halves(b));
            vector(std::array::from_fn(|k| match (ty, op) {
                (Ty::F16, '+') => f16::add(x[k], y[k]),
                (Ty::F16, '-') => f16::add(x[k], y[k] ^ 0x8000),
                (Ty::F16, _) => f16::mul(x[k], y[k]),
                (_, '+') => x[k].wrapping_add(y[k]),
                (_, '-') => x[k].wrapping_sub(y[k]),
                _ => x[k].wrapping_mul(y[k]),
            }))
        }
        Ty::F32 | Ty::I32 => {
            let (x, y) = (words(a), words(b));
            let f = |k: usize, op: fn(f32, f32) -> f32| op(f32::from_bits(x[k]), f32::from_bits(y[k])).to_bits();
            from_words(std::array::from_fn(|k| match (ty, op) {
                (Ty::F32, '+') => f(k, |a, b| a + b),
                (Ty::F32, '-') => f(k, |a, b| a - b),
                (Ty::F32, _) => f(k, |a, b| a * b),
                (_, '+') => x[k].wrapping_add(y[k]),
                (_, '-') => x[k].wrapping_sub(y[k]),
                _ => x[k].wrapping_mul(y[k]),
            }))
        }
    }
}

/// Larger or smaller of two halves, lane by lane: the first one if they are equal; numbers below 2^-14 count as zero and
/// come out as zero.
fn pick(a: &Vector, b: &Vector, larger: bool) -> Vector {
    let (x, y) = (halves(a).map(f16::operand), halves(b).map(f16::operand));
    vector(std::array::from_fn(|k| f16::from_f32(if (larger && y[k] > x[k]) || (!larger && y[k] < x[k]) { y[k] } else { x[k] })))
}

fn int(op: u8, a: u32, b: u32) -> u32 {
    match op {
        0 => a.wrapping_add(b),
        1 => a.wrapping_sub(b),
        2 => a.wrapping_mul(b),
        3 => (a as i32).min(b as i32) as u32,
        4 => (a as i32).max(b as i32) as u32,
        5 => a & b,
        6 => a | b,
        7 => a ^ b,
        8 => a << (b & 31),
        _ => a >> (b & 31),
    }
}

pub struct Core {
    pub v: [Vector; 32],
    pub i: [u32; 32],
    pub pc: u32,
    /// Reason of the stop, or running.
    pub stopped: Option<u32>,
    /// The slice its code must lie in; `None`: anywhere. Nobody has seen a SHAVE run code from another slice yet.
    pub home: Option<usize>,
    /// Cycles from the start to the stop.
    pub cycles: u64,
    /// Instructions of the vector unit issued.
    pub vector_ops: u64,
    /// Its own time: cycles in which it did not wait for the memory. All times below are in it.
    clock: u64,
    /// Time of the machine at which it goes on.
    resume: u64,
    free_at: u64,
    v_ready: [[u64; 2]; 32],
    i_ready: [u64; 32],
    /// The unit that stepped a base register last, and when the other units see it.
    stepped: [(u8, u64); 32],
    /// What is occupied from the cycle `used_at` on.
    used: Uses,
    used_at: u64,
    /// The last store of each load/store unit: place, bytes, unit, cycle.
    stored: [(u32, usize, u8, u64); 2],
    jump: Option<(u32, u64)>,
    sums: [[u16; 8]; 3],
    /// Cycle of the last term of a running sum, and of the last total.
    last_term: Option<u64>,
    last_total: Option<u64>,
    /// -1, 0, 1: the last comparison of the compare unit and the sign of the last integer result.
    flags: [i32; 2],
}

impl Core {
    fn new(home: Option<usize>) -> Self {
        // registers hold rubbish after power-up; a value no program may rely on
        Core {
            v: [[0xEE; 16]; 32],
            i: [0xEEEE_EEEE; 32],
            pc: 0,
            stopped: Some(0),
            home,
            cycles: 0,
            vector_ops: 0,
            clock: 0,
            resume: 0,
            free_at: 0,
            v_ready: [[0; 2]; 32],
            i_ready: [0; 32],
            stepped: [(0, 0); 32],
            used: [0; 8],
            used_at: 0,
            stored: [(0, 0, 0, 0); 2],
            jump: None,
            sums: [[0x7E00; 8]; 3],
            last_term: None,
            last_total: None,
            flags: [0; 2],
        }
    }

    /// Time of the machine at which it runs its next packet, seen from the time `now`.
    fn next(&self, now: u64) -> u64 {
        if self.stopped.is_some() { u64::MAX } else { now.max(self.resume) + self.free_at - self.clock }
    }
}

/// How the memory makes cores wait that want the same part of it. Without this the model knows no waiting.
#[derive(Clone, Copy, Debug)]
pub struct Wait {
    /// Bytes that share one port.
    pub part: usize,
    /// Cycles a port needs for an access of up to 8 bytes.
    pub access: f64,
    /// Cycles an access may be late before its core has to wait.
    pub patience: f64,
}

/// Where the memory outside the slices begins.
pub const FAR: u32 = 0x8000_0000;
/// Cycles a core stands still for one load from there: 12 cores that read 8 bytes at a time got about 1000 MB/s at 600 MHz
/// (ZeroMips/aiy-myriad, docs/lab-notes.md); not measured on our stick.
const FAR_WAIT: u64 = 57;

pub struct Machine {
    pub mem: Vec<u8>,
    /// The memory outside the slices, as far as something was put there. Cores only read it.
    pub far: Vec<u8>,
    pub cores: Vec<Core>,
    pub now: u64,
    /// Bytes loaded and stored per 128 KiB slice.
    pub traffic: [u64; 16],
    pub wait: Option<Wait>,
    /// When the port of each part of the memory is free again.
    ports: Vec<f64>,
    /// Number of the decoded packet that begins at a byte; 0: not decoded yet.
    code: Vec<u32>,
    decoded: Vec<Decoded>,
    /// The numbers by the bytes of the packets: the copies of a program share them.
    known: HashMap<Vec<u8>, u32>,
    effects: Effects,
}

/// A packet as it is kept for the next time.
#[derive(Clone, Default)]
struct Decoded {
    bytes: u32,
    /// Cycles of a wait; then there are no instructions.
    wait: u64,
    acts: Vec<Act>,
    /// Order of the lanes of the first vector operand.
    lanes: Option<[usize; 8]>,
    /// Condition number and flag of the packet.
    when: Option<(i32, usize)>,
    vector_ops: u64,
    uses: Uses,
}

/// An instruction, small: the packets of a loop should fit into the cache of the processor that runs this.
#[derive(Clone, Copy)]
struct Act {
    what: Do,
    /// Its number in the table.
    form: u16,
    unit: u8,
    latency: u32,
    args: [i32; 3],
}

/// A packet acts on this until it is complete, so all its instructions see the registers as they were before it.
#[derive(Default)]
struct Effects {
    v: Vec<(usize, usize, usize, Vector, u64)>,
    i: Vec<(usize, u32, u64)>,
    stores: Vec<(u32, [u8; 8], usize, u8)>,
    /// Base registers that are stepped, and by which unit.
    steps: Vec<(usize, u8)>,
    jump: Option<u32>,
}

/// The rest of the machine, as a packet of one core sees it.
struct Around<'a> {
    mem: &'a mut [u8],
    far: &'a [u8],
    now: u64,
    traffic: &'a mut [u64; 16],
    wait: Option<Wait>,
    ports: &'a mut [f64],
    code: &'a [u32],
    decoded: &'a [Decoded],
}

impl Machine {
    pub fn new(cores: usize) -> Self {
        Machine {
            mem: vec![0; CMX_BYTES],
            far: vec![],
            cores: (0..cores).map(|n| Core::new(Some(n))).collect(),
            now: 0,
            traffic: [0; 16],
            wait: None,
            ports: vec![],
            code: vec![0; CMX_BYTES],
            decoded: vec![Decoded::default()],
            known: HashMap::new(),
            effects: Effects::default(),
        }
    }

    /// As new, but the memory keeps what is in it.
    pub fn reset(&mut self) {
        self.cores.iter_mut().for_each(|c| *c = Core::new(c.home));
        (self.now, self.traffic) = (0, [0; 16]);
        self.ports.fill(0.0);
        self.decoded.truncate(1);
        self.known.clear();
        self.code.fill(0);
    }

    pub fn put(&mut self, at: u32, bytes: &[u8]) {
        if at >= FAR {
            let a = (at - FAR) as usize;
            self.far.resize(self.far.len().max(a + bytes.len()), 0);
            self.far[a..a + bytes.len()].copy_from_slice(bytes);
            return;
        }
        let a = (at - CMX) as usize;
        self.mem[a..a + bytes.len()].copy_from_slice(bytes);
        self.code[a.saturating_sub(16)..a + bytes.len()].fill(0);
    }

    pub fn bytes(&self, at: u32, n: usize) -> &[u8] {
        if at >= FAR {
            return &self.far[(at - FAR) as usize..][..n];
        }
        &self.mem[(at - CMX) as usize..][..n]
    }

    /// Let core `n` run from `pc`. Its registers stay as they are.
    pub fn start(&mut self, n: usize, pc: u32) {
        let c = &mut self.cores[n];
        (c.pc, c.stopped, c.free_at, c.resume, c.jump, c.last_term, c.cycles) = (pc, None, c.clock, 0, None, None, 0);
    }

    /// All started cores until they stop.
    pub fn run(&mut self, max: u64) -> Result<(), String> {
        let end = self.now + max;
        let began = self.now;
        if let Some(w) = self.wait {
            self.ports.resize(CMX_BYTES / w.part, 0.0);
        }
        // from packet to packet, not from cycle to cycle
        let mut next: Vec<u64> = self.cores.iter().map(|c| c.next(began)).collect();
        while let Some(&now) = next.iter().min().filter(|t| **t < u64::MAX) {
            if now >= end {
                for (c, t) in self.cores.iter_mut().zip(&next).filter(|c| c.0.stopped.is_none()) {
                    c.clock = c.free_at + end.max(c.resume) - t;
                }
                self.now = end;
                let at: Vec<String> = self.cores.iter().enumerate().filter(|c| c.1.stopped.is_none()).map(|(n, c)| format!("{n} at {:#x}", c.pc)).collect();
                return Err(format!("still running after {max} cycles: {}", at.join(", ")));
            }
            self.now = now;
            for n in 0..next.len() {
                if next[n] != now {
                    continue;
                }
                let c = &mut self.cores[n];
                c.clock = c.free_at + 1;
                let pc = c.pc;
                self.step(n).map_err(|e| format!("SHAVE {n}, cycle {}, {pc:#010x}: {e}", now - began))?;
                let c = &mut self.cores[n];
                if c.stopped.is_some() {
                    c.cycles = now - began;
                }
                next[n] = c.next(now + 1);
            }
            self.now = now + 1;
        }
        Ok(())
    }

    fn step(&mut self, n: usize) -> Result<(), String> {
        let now = self.cores[n].clock - 1;
        if let Some((to, at)) = self.cores[n].jump {
            if now == at {
                self.cores[n].pc = to;
                self.cores[n].jump = None;
            } else if now > at {
                return Err("a wait runs over the end of a branch delay".into());
            }
        }
        let pc = self.cores[n].pc;
        let slot = pc.checked_sub(CMX).map(|a| a as usize).filter(|a| *a < CMX_BYTES).ok_or("code outside the memory")?;
        if self.cores[n].home.is_some_and(|h| h != slot / SLICE) {
            return Err("code outside its own slice".into());
        }
        if self.code[slot] == 0 {
            let bytes = &self.mem[slot..CMX_BYTES.min(slot + 16)];
            let (packet, size) = decode(bytes)?;
            self.code[slot] = match self.known.get(&bytes[..size]) {
                Some(&k) => k,
                None => {
                    self.decoded.push(prepare(packet, size)?);
                    let k = self.decoded.len() as u32 - 1;
                    self.known.insert(bytes[..size].to_vec(), k);
                    k
                }
            };
        }
        let k = self.code[slot] as usize;
        let c = &mut self.cores[n];
        c.pc += self.decoded[k].bytes;
        if self.decoded[k].wait > 0 {
            c.free_at = now + self.decoded[k].wait;
            return Ok(());
        }
        c.free_at = now + 1;
        let Machine { mem, far, now, traffic, wait, ports, code, decoded, effects, .. } = self;
        run_packet(c, &decoded[k], effects, &mut Around { mem, far, now: *now, traffic, wait: *wait, ports, code, decoded })
    }
}

/// One packet of core `c`; `e` is room to work in.
fn run_packet(c: &mut Core, packet: &Decoded, e: &mut Effects, all: &mut Around) -> Result<(), String> {
    (e.v.clear(), e.i.clear(), e.stores.clear(), e.steps.clear());
    e.jump = None;
    let now = c.clock - 1;
    let lanes = &packet.lanes;
    let taken = match packet.when {
        None => true,
        Some((number, flag)) => {
            let f = c.flags[flag];
            number & match f { 0 => 1, 1.. => 2, _ => 4 } != 0
        }
    };
    if packet.uses != [0; 8] {
        let past = now - c.used_at;
        for (old, new) in c.used.iter_mut().zip(&packet.uses) {
            *old = if past < 16 { *old >> past } else { 0 };
            if *old & new != 0 {
                return Err("two results meet".into());
            }
            *old |= new;
        }
        c.used_at = now;
    }
    for a in &packet.acts {
        let name = || &isa().forms[a.form as usize].name;
        let late = |what: String, ready: u64| format!("{} uses {what} {} cycles too early", name(), ready - now);
        let int_at = |c: &Core, k: usize| {
            let r = a.args[k] as usize;
            let (unit, seen) = c.stepped[r];
            if seen > now && unit != a.unit {
                return Err(format!("{} uses i{r} right after another unit has stepped it", name()));
            }
            if c.i_ready[r] > now { Err(late(format!("i{r}"), c.i_ready[r])) } else { Ok(c.i[r]) }
        };
        let vec_at = |c: &Core, k: usize, from: usize, to: usize| {
            let r = a.args[k] as usize;
            let ready = c.v_ready[r][from..to].iter().copied().max().unwrap_or(0);
            if ready > now { Err(late(format!("v{r}"), ready)) } else { Ok(c.v[r]) }
        };
        let whole = |c: &Core, k: usize| vec_at(c, k, 0, 2);
        // the first operand of the vector unit may arrive with its lanes in another order
        let first = |c: &Core, k: usize| {
            whole(c, k).map(|v| match lanes {
                None => v,
                Some(z) => {
                    let h = halves(&v);
                    vector(std::array::from_fn(|l| h[z[l]]))
                }
            })
        };
        let done = now + a.latency as u64;
        let mut set = |k: usize, v: Vector| e.v.push((a.args[k] as usize, 0, 2, v, done));
        match a.what {
            Do::Vau(..) | Do::VecXor if c.last_term.is_some() => return Err("another vector instruction inside a running sum".into()),
            Do::Vau(op, ty) => set(0, vau(op, ty, &first(c, 1)?, &whole(c, 2)?)),
            Do::VecXor => {
                let (a, b) = (first(c, 1)?, whole(c, 2)?);
                set(0, std::array::from_fn(|k| a[k] ^ b[k]));
            }
            Do::Sum { .. } | Do::SumOut => {
                let at = usize::from(a.what == Do::SumOut);
                let (x, y) = (halves(&first(c, at)?), halves(&whole(c, at + 1)?));
                // a term is added to the sum of three cycles before
                let k = (now % 3) as usize;
                let fresh = a.what == Do::Sum { fresh: true };
                if fresh && c.last_total.is_some_and(|t| now - t <= SUM_GAP) {
                    return Err(format!("a sum starts {} cycles after the last total", now - c.last_total.unwrap_or(0)));
                }
                if (!fresh || c.last_term.is_some()) && c.last_term != Some(now.wrapping_sub(1)) {
                    return Err("a pause inside a running sum".into());
                }
                c.sums[k] = f16::term((!fresh).then_some(&c.sums[k]), &x, &y);
                c.last_term = Some(now);
                if a.what == Do::SumOut {
                    let s = &c.sums;
                    // a total of exactly nothing has no sign, one that is only rounded to nothing keeps it (seen on the stick)
                    let last = |a: u16, b: u16| match f16::operand(a) + f16::operand(b) {
                        0.0 => 0,
                        t => f16::from_f32(t),
                    };
                    set(0, vector(std::array::from_fn(|l| last(f16::add(s[(k + 1) % 3][l], s[(k + 2) % 3][l]), s[k][l]))));
                    (c.last_term, c.last_total) = (None, Some(now));
                }
            }
            Do::Max | Do::Min => set(0, pick(&whole(c, 1)?, &whole(c, 2)?, a.what == Do::Max)),
            Do::Clamp0 => {
                let (v, high) = (halves(&whole(c, 1)?).map(f16::operand), halves(&whole(c, 2)?).map(f16::operand));
                set(0, vector(std::array::from_fn(|k| f16::from_f32(if v[k] < 0.0 { 0.0 } else if v[k] > high[k] { high[k] } else { v[k] }))));
            }
            Do::ClampAb => {
                let [v, low, high] = [0, 1, 2].map(|k| whole(c, k).map(|v| halves(&v).map(f16::operand)));
                let (v, low, high) = (v?, low?, high?);
                // in this order also when the limits are the wrong way round
                set(0, vector(std::array::from_fn(|k| f16::from_f32(if v[k] < low[k] { low[k] } else if v[k] > high[k] { high[k] } else { v[k] }))));
            }
            Do::Copy => set(0, whole(c, 1)?),
            Do::IntToHalf => set(0, vector(halves(&whole(c, 1)?).map(|h| f16::from_f32(h as i16 as f32)))),
            Do::HalfToInt => set(0, vector(halves(&whole(c, 1)?).map(|h| f16::to_f32(h).trunc() as i16 as u16))),
            Do::HalfToByte => {
                let h = halves(&whole(c, 1)?);
                let mut v = [0; 16];
                (0..8).for_each(|k| v[k] = (f16::to_f64(h[k]) * 255.0).round_ties_even() as u8);
                e.v.push((a.args[0] as usize, 0, 1, v, done));
            }
            Do::Splat16 => set(0, vector([int_at(c, 1)? as u16; 8])),
            Do::Splat32 => set(0, from_words([int_at(c, 1)?; 4])),
            Do::IntMax | Do::IntMin | Do::Int(_) => {
                let op = match a.what { Do::IntMin => 3, Do::IntMax => 4, Do::Int(op) => op, _ => 0 };
                let r = int(op, int_at(c, 1)?, int_at(c, 2)?);
                e.i.push((a.args[0] as usize, r, done));
                if let Do::Int(_) = a.what {
                    c.flags[1] = (r as i32).signum();
                }
            }
            Do::IntImm(op) => {
                let r = int(op, int_at(c, 1)?, a.args[2] as u32);
                e.i.push((a.args[0] as usize, r, done));
                c.flags[1] = (r as i32).signum();
            }
            Do::IntCopy => e.i.push((a.args[0] as usize, int_at(c, 1)?, done)),
            Do::TestZero => c.flags[0] = (int_at(c, 0)? as i32).signum(),
            Do::Compare => c.flags[0] = (int_at(c, 0)? as i32).cmp(&(int_at(c, 1)? as i32)) as i32,
            Do::LoadLow => e.i.push((a.args[0] as usize, a.args[1] as u32, done)),
            Do::LoadHigh => e.i.push((a.args[0] as usize, int_at(c, 0)? & 0xFFFF | (a.args[1] as u32) << 16, done)),
            Do::Load(m, how) | Do::Store(m, how) => {
                let base = int_at(c, 1)?;
                let at = base.wrapping_add(match how { 2 => a.args[2] as u32, 3 => int_at(c, 2)?, _ => 0 });
                let size = if m == Mem::Word { 4 } else { 8 };
                let load = matches!(a.what, Do::Load(..));
                let far = at.checked_sub(FAR).map(|a| a as usize).filter(|a| load && a + size <= all.far.len());
                let p = if far.is_some() { far } else { at.checked_sub(CMX).map(|a| a as usize).filter(|a| a + size <= CMX_BYTES) }.ok_or_else(|| format!("{}: address {at:#010x}", name()))?;
                if p % size != 0 {
                    return Err(format!("{}: address {at:#010x} is not a multiple of {size}", name()));
                }
                if far.is_some() {
                    c.resume = c.resume.max(all.now + 1) + FAR_WAIT;
                } else {
                    all.traffic[p >> 17] += size as u64;
                }
                if let Some(w) = all.wait.filter(|_| far.is_none()) {
                    let (port, asked) = (&mut all.ports[p / w.part], all.now as f64);
                    let served = port.max(asked);
                    *port = served + w.access;
                    // it stands still after this packet, for whole cycles
                    c.resume = c.resume.max(all.now + 1 + (served - asked - w.patience).max(0.0) as u64);
                }
                if how == 1 {
                    e.i.push((a.args[1] as usize, base.wrapping_add(size as u32), now + 1));
                    e.steps.push((a.args[1] as usize, a.unit));
                }
                let r = a.args[0] as usize;
                if let Do::Store(..) = a.what {
                    let mut raw = [0; 8];
                    match m {
                        Mem::Low => raw.copy_from_slice(&vec_at(c, 0, 0, 1)?[..8]),
                        Mem::High => raw.copy_from_slice(&vec_at(c, 0, 1, 2)?[8..]),
                        _ if c.stepped[r].1 > now => return Err(format!("{} stores i{r} right after it was stepped", name())),
                        _ => raw[..4].copy_from_slice(&int_at(c, 0)?.to_le_bytes()),
                    }
                    e.stores.push((p as u32, raw, size, a.unit));
                    continue;
                }
                let raw = if far.is_some() { &all.far[p..p + size] } else { &all.mem[p..p + size] };
                let mut v = [0u8; 16];
                let wide = |f: &dyn Fn(u8) -> u16| vector(std::array::from_fn(|k| f(raw[k])));
                match m {
                    Mem::Word => e.i.push((r, u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]), done)),
                    Mem::Low => {
                        v[..8].copy_from_slice(raw);
                        e.v.push((r, 0, 1, v, done));
                    }
                    Mem::High => {
                        v[8..].copy_from_slice(raw);
                        e.v.push((r, 1, 2, v, done));
                    }
                    Mem::Signed8 => e.v.push((r, 0, 2, wide(&|b| b as i8 as i16 as u16), done)),
                    Mem::Unsigned8 => e.v.push((r, 0, 2, wide(&|b| f16::from_f32(b as f32)), done)),
                    Mem::Fraction8 => e.v.push((r, 0, 2, wide(&|b| f16::from_f64(b as f64 / 255.0)), done)),
                }
            }
            Do::Bra if taken => e.jump = Some((c.pc - packet.bytes).wrapping_add(a.args[0] as u32)),
            Do::Jmp if taken => e.jump = Some(int_at(c, 0)?),
            Do::Bra | Do::Jmp | Do::Swizzle | Do::If { .. } => {}
            Do::Stop => c.stopped = Some(a.args[0] as u32),
        }
    }
    c.vector_ops += packet.vector_ops;
    for &(r, v, done) in &e.i {
        if too_close(c.i_ready[r], now, done) {
            return Err(format!("i{r} is written by two instructions, the later one is not finished clearly later"));
        }
        if c.stepped[r].1 > now && !e.steps.contains(&(r, c.stepped[r].0)) {
            return Err(format!("i{r} is written right after another unit has stepped it"));
        }
        (c.i[r], c.i_ready[r]) = (v, done);
    }
    for &(r, unit) in &e.steps {
        c.stepped[r] = (unit, now + 2);
    }
    for &(r, from, to, v, done) in &e.v {
        if c.v_ready[r][from..to].iter().any(|t| too_close(*t, now, done)) {
            return Err(format!("v{r} is written by two instructions, the later one is not finished clearly later"));
        }
        c.v[r][8 * from..8 * to].copy_from_slice(&v[8 * from..8 * to]);
        c.v_ready[r][from..to].fill(done);
    }
    // of two stores to one place by two units the wrong one may win, in one packet and in the next one too
    for (k, &(a, _, size, unit)) in e.stores.iter().enumerate() {
        let meets = |&(b, n, u, at): &(u32, usize, u8, u64)| u != unit && at + 2 > now && a < b + n as u32 && b < a + size as u32;
        if c.stored.iter().any(meets) || e.stores[..k].iter().any(|&(b, _, n, u)| meets(&(b, n, u, now))) {
            return Err(format!("two units store to {:#x} at almost the same time", CMX + a));
        }
    }
    for &(a, _, size, unit) in &e.stores {
        c.stored[usize::from(unit == Unit::Lsu1 as u8)] = (a, size, unit, now);
    }
    for &(a, raw, size, _) in &e.stores {
        let a = a as usize;
        all.mem[a..a + size].copy_from_slice(&raw[..size]);
        let from = a.saturating_sub(16);
        if all.code[from..a + size].iter().enumerate().any(|(k, c)| *c != 0 && from + k + all.decoded[*c as usize].bytes as usize > a) {
            return Err(format!("a store into code at {:#x}", CMX as usize + a));
        }
    }
    if let Some(to) = e.jump {
        if c.jump.is_some() {
            return Err("a branch inside the delay of another one".into());
        }
        c.jump = Some((to, now + 1 + DELAY));
    }
    Ok(())
}

/// Decode a packet and check what does not depend on the moment it runs.
fn prepare(packet: Packet, bytes: usize) -> Result<Decoded, String> {
    let mut d = Decoded { bytes: bytes as u32, ..Default::default() };
    let ops = match packet {
        Packet::Nop(c) => {
            d.wait = c;
            return Ok(d);
        }
        Packet::Ops(ops) => ops,
    };
    for o in &ops {
        let f = o.form();
        if ops.iter().any(|p| ports_clash((o.unit, f), (p.unit, p.form()))) {
            return Err("the compare unit and the second load/store unit read integers through the same port".into());
        }
        let what = meaning(&f.name).ok_or(format!("the model does not know {}", f.name))?;
        let mut args = [0; 3];
        for k in 0..f.fields.len().min(3) {
            args[k] = i32::try_from(o.arg(k)).map_err(|_| format!("{}: a number of more than 32 bits", f.name))?;
        }
        if let (Do::IntImm(_), 2) = (what, f.fields.len()) {
            // register and number: the register is read and written
            args = [args[0], args[0], args[1]];
        }
        match what {
            Do::Swizzle if d.lanes.is_some() || !ops.iter().any(|o| o.unit == Unit::Vau) => return Err("lane order without a vector instruction".into()),
            Do::Swizzle => d.lanes = Some(std::array::from_fn(|l| (args[0] >> (3 * l) & 7) as usize)),
            Do::If { compare_unit } => {
                if ops.iter().any(|o| !matches!(o.unit, Unit::Bru | Unit::Peu)) {
                    return Err("a condition is only modelled for branches".into());
                }
                d.when = Some((args[0], usize::from(!compare_unit)));
            }
            _ => {}
        }
        d.vector_ops += u64::from(o.unit == Unit::Vau);
        let mine = uses(&f.name, o.unit, f.latency as u8);
        d.uses.iter_mut().zip(mine).for_each(|(all, one)| *all |= one);
        d.acts.push(Act { what, form: o.form as u16, unit: o.unit as u8, latency: f.latency as u32, args });
    }
    Ok(d)
}

/// Names of registers an instruction reads and writes, for the schedulers: (written, read), vectors as 32..64.
pub fn registers(o: &Op) -> (Vec<usize>, Vec<usize>) {
    let (mut w, mut r) = (vec![], vec![]);
    for (k, f) in o.form().fields.iter().enumerate() {
        let n = o.arg(k) as usize;
        match f.kind {
            Kind::VecWrite => w.push(32 + n),
            Kind::VecRead => r.push(32 + n),
            Kind::VecBoth => (w.push(32 + n), r.push(32 + n)).1,
            Kind::IntWrite => w.push(n),
            Kind::IntRead => r.push(n),
            Kind::IntBoth | Kind::IntPart => (w.push(n), r.push(n)).1,
            _ => {}
        }
    }
    (w, r)
}

/// Every form of the table has a meaning here.
pub fn knows_all() -> Result<(), String> {
    isa().forms.iter().find(|f| meaning(&f.name).is_none()).map_or(Ok(()), |f| Err(f.name.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asm::assemble;

    const AT: u32 = CMX + 0x100;
    const DATA: u32 = CMX + 0x8000;

    fn machine(source: &str) -> Machine {
        let p = assemble(&format!("{source}\nbru.swih 31\nnop 6"), AT).unwrap();
        let mut m = Machine::new(1);
        m.put(AT, &p.bytes);
        for k in 0..32 {
            m.cores[0].i[k] = DATA + 16 * k as u32;
            m.cores[0].v[k] = vector(std::array::from_fn(|l| f16::from_f64((8 * k + l) as f64)));
        }
        m.start(0, AT);
        m
    }

    fn after(source: &str) -> Machine {
        let mut m = machine(source);
        m.run(1000).unwrap();
        m
    }

    fn error(source: &str) -> String {
        machine(source).run(1000).unwrap_err()
    }

    fn nums(v: &Vector) -> [f64; 8] {
        halves(v).map(f16::to_f64)
    }

    #[test]
    fn the_whole_table_is_modelled() {
        knows_all().unwrap();
    }

    #[test]
    fn early_use_is_an_error() {
        assert!(error("lsu0.ld.32 i1 i2\nnop 5\niau.add i3 i1 i1").contains("i1 1 cycles too early"));
        after("lsu0.ld.32 i1 i2\nnop 6\niau.add i3 i1 i1");
        assert!(error("vau.add.f16 v1 v2 v3\nnop 1\nvau.add.f16 v4 v1 v1").contains("v1 1 cycles too early"));
        // each half of a register arrives with its own load
        after("lsu0.ld.64.l v1 i2\nnop 6\nlsu0.st.64.l v1 i3 | lsu1.ld.64.h v1 i2");
        assert!(error("lsu0.ld.64.l v1 i2\nlsu0.ld.64.h v1 i2\nnop 5\nvau.add.f16 v4 v1 v1").contains("too early"));
    }

    #[test]
    fn a_sum_with_lanes_spread() {
        // 3 fresh terms, one more, total: lane 2 of v1 (10) times v2..v5
        let m = after(
            "vau.macpz.f16 v1 v2 | lsu0.swzv8 22222222\nvau.macpz.f16 v1 v3 | lsu0.swzv8 22222222\n\
             vau.macpz.f16 v1 v4 | lsu0.swzv8 22222222\nvau.macpw.f16 v9 v1 v5 | lsu0.swzv8 22222222",
        );
        assert_eq!(nums(&m.cores[0].v[9]), std::array::from_fn(|l| 10.0 * (16 + 24 + 32 + 40 + 4 * l) as f64));
        assert!(error("vau.macpz.f16 v1 v2\nnop 1\nvau.macp.f16 v1 v2").contains("pause"));
        let two = |gap: &str| format!("vau.macpz.f16 v1 v2\nvau.macpw.f16 v9 v1 v2\n{gap}\nvau.macpz.f16 v1 v2");
        assert!(error(&two("nop 6")).contains("after the last total"));
        after(&two("nop 7"));
    }

    #[test]
    fn results_that_meet() {
        // measured on the stick: cycles behind a total in which an instruction spoils it
        for (op, bad) in [("add.f16", &[1u32, 2, 4, 7][..]), ("mul.f16", &[2, 7]), ("xor", &[4, 9]), ("add.i16", &[1, 2, 3, 4, 6, 7, 8]), ("mul.i16", &[2, 7])] {
            for k in 1..15 {
                let wait = if k > 1 { format!("nop {}", k - 1) } else { String::new() };
                let r = machine(&format!("vau.macpz.f16 v1 v2\nvau.macpw.f16 v9 v1 v2\n{wait}\nvau.{op} v10 v3 v4\nnop 14")).run(1000);
                assert_eq!(r.is_err(), bad.contains(&k), "{op} at {k}: {r:?}");
            }
        }
        assert!(error("vau.add.f16 v5 v1 v2\nnop 1\nvau.xor v6 v1 v2").contains("meet"));
        after("vau.xor v6 v1 v2\nvau.add.f16 v5 v1 v2\nvau.xor v6 v1 v2");
        assert!(error("iau.mul i5 i1 i2\niau.add i6 i1 i2").contains("meet"));
        assert!(error("cmu.max.f16 v5 v1 v2\ncmu.cpvv v6 v1").contains("meet"));
        after("cmu.cpvv v6 v1\ncmu.max.f16 v5 v1 v2\ncmu.cpii i6 i1\ncmu.cpvv v7 v1");
        after("iau.mul i5 i1 i2\niau.mul i7 i1 i2\nnop 1\niau.add i6 i1 i2");
    }

    #[test]
    fn units_that_share_ports() {
        for bad in ["cmu.cmz.i32 i1 | lsu1.ldx.64.l v1 i2 i3", "cmu.cmii.i32 i1 i2 | lsu1.ld.64.l v1 i2", "cmu.max.i32 i5 i1 i2 | lsu1.ldi.32 i6 i2"] {
            assert!(error(bad).contains("same port"), "{bad}");
        }
        for good in ["cmu.cmz.i32 i1 | lsu1.ld.64.l v1 i2", "cmu.cmii.i32 i1 i2 | lsu1.ldil i6 5", "cmu.max.f16 v5 v1 v2 | lsu1.ldi.32 i6 i2", "cmu.max.i32 i5 i1 i2 | lsu0.ldi.32 i6 i2"] {
            after(good);
        }
    }

    #[test]
    fn a_step_is_seen_late_by_other_units() {
        for second in ["lsu1.ld.32 i2 i1", "lsu1.ldi.32 i2 i1", "iau.addi i2 i1 0", "iau.addi i1 i2 0"] {
            assert!(error(&format!("lsu0.ldi.32 i3 i1\n{second}")).contains("right after another unit"), "{second}");
            after(&format!("lsu0.ldi.32 i3 i1\nnop 1\n{second}"));
        }
        after("lsu0.ldi.32 i3 i1\nlsu0.ldi.32 i4 i1\nlsu0.ld.32 i5 i1");
    }

    #[test]
    fn a_counted_loop() {
        let m = after("iau.sub i1 i1 i1\nlsu0.ldil i2 5\nl: iau.addi i1 i1 3\niau.subi i2 i2 1\ncmu.cmz.i32 i2\npeu.pc1c neq | bru.bra l\nnop 6");
        assert_eq!((m.cores[0].i[1], m.cores[0].i[2]), (15, 0));
        assert_eq!(m.cores[0].cycles, 2 + 5 * 10);
    }

    #[test]
    fn delay_code_runs_and_the_rest_does_not() {
        let m = after("bru.bra over\niau.addi i1 i1 1\nnop 4\niau.addi i1 i1 1\niau.addi i1 i1 100\nover: nop");
        assert_eq!(m.cores[0].i[1], DATA + 16 + 2);
        assert!(error("bru.bra over\nnop 5\nnop 2\nover: nop").contains("runs over the end"));
    }

    #[test]
    fn loads_convert_and_step() {
        let mut m = machine("lsu0.ldi.128.i8.i16 v1 i2 | lsu1.ldi.128.u8f.f16 v2 i3\nnop 6\ncmu.cpvv.i16.f16 v1 v1");
        m.put(DATA + 32, &[1, 0xFF, 127, 0x81, 0, 5, 6, 7]);
        m.put(DATA + 48, &[0, 255, 51, 0, 0, 0, 0, 102]);
        m.run(100).unwrap();
        assert_eq!(nums(&m.cores[0].v[1]), [1.0, -1.0, 127.0, -127.0, 0.0, 5.0, 6.0, 7.0]);
        assert_eq!(halves(&m.cores[0].v[2]), [0.0, 1.0, 0.2, 0.0, 0.0, 0.0, 0.0, 0.4].map(f16::from_f64));
        assert_eq!((m.cores[0].i[2], m.cores[0].i[3]), (DATA + 40, DATA + 56));
    }

    #[test]
    fn code_belongs_into_the_own_slice() {
        let mut m = machine("lsu0.ldil i1 0\nlsu0.ldih i1 0x7002\nbru.jmp i1\nnop 6");
        assert!(m.run(1000).unwrap_err().contains("outside its own slice"));
        m.cores[0].home = None;
        m.start(0, AT);
        m.put(CMX + 0x2_0000, &assemble("bru.swih 31\nnop 6", CMX).unwrap().bytes);
        m.run(1000).unwrap();
    }

    #[test]
    fn unknown_code_and_wild_addresses_stop_the_model() {
        assert!(error("bru.jmp i1\nnop 6").contains("still running"), "memory of zeros is a row of waits");
        assert!(error("iau.sub i1 i1 i1\nlsu0.ld.32 i2 i1").contains("address"));
        assert!(error("lsu0.sto.32 i2 i1 2").contains("not a multiple"));
    }
}
