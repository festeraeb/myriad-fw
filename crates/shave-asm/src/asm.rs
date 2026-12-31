//! Assembler for the kernels in `kernels/*.shv`. One packet per line, the instructions of a packet separated by `|`:
//!
//!   loop:  vau.macp.f16 v16 v3 | lsu0.swzv8 33333333 | lsu1.ldi.64.l v2 i9   ; comment
//!          cmu.cmz.i32 i10
//!          peu.pc1c neq | bru.bra loop
//!          nop 6
//!
//! Operands in the order of the table: registers `v0`..`v31`, `i0`..`i31`, numbers, conditions, eight lane digits (the
//! first is for lane 0), labels; `lo:label` and `hi:label` are the halves of its address. `.align N` fills with waits.
//! The assembler checks the packet, not the timing: that is what the model ([`crate::sim`]) is for.

use crate::isa::{encode, isa, Kind, Op, Unit};
use std::collections::HashMap;

/// Conditions by number.
/// By their number: 1 for equal, 2 for greater, 4 for less, added up (measured on the stick). Number 0 is never true.
pub const CONDITIONS: [&str; 7] = ["never", "eq", "gt", "gte", "lt", "lte", "neq"];
/// Cycles that are still executed after a branch.
pub const BRANCH_DELAY: u64 = 6;
/// The core fetches 16 bytes per cycle: a longer packet would stall.
const LONGEST: usize = 16;

pub struct Program {
    pub base: u32,
    pub bytes: Vec<u8>,
    pub labels: HashMap<String, u32>,
}

impl Program {
    pub fn label(&self, name: &str) -> Result<u32, String> {
        self.labels.get(name).copied().ok_or(format!("no label {name}"))
    }
}

enum Line<'a> {
    Wait(u64),
    /// Instructions and the fields that wait for a label: (instruction, field, name).
    Packet(Vec<Op>, Vec<(usize, usize, &'a str)>),
}

fn number(t: &str) -> Option<i64> {
    let (minus, digits) = t.strip_prefix('-').map_or((false, t), |d| (true, d));
    let v = match digits.strip_prefix("0x") {
        Some(h) => i64::from_str_radix(h, 16).ok()?,
        None => digits.parse().ok()?,
    };
    Some(if minus { -v } else { v })
}

fn is_name(t: &str) -> bool {
    t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// One instruction: the operation and, per field, a name that is still to be resolved.
fn op(text: &str) -> Result<(Op, Vec<(usize, &str)>), String> {
    let mut w = text.split_whitespace();
    let name = w.next().ok_or("empty instruction")?;
    let (form, unit) = isa().find(name).ok_or(format!("unknown instruction {name}"))?;
    let f = &isa().forms[form];
    let (mut word, mut open) = (f.word, vec![]);
    for (k, field) in f.fields.iter().enumerate() {
        if field.kind == Kind::Delay {
            continue;
        }
        let t = w.next().ok_or(format!("{name}: operand {} is missing", k + 1))?;
        let bad = || format!("{name}: operand {t} does not fit");
        let register = |c: char| t.strip_prefix(c).and_then(number).filter(|v| (0..32).contains(v)).ok_or_else(bad);
        let value = match field.kind {
            Kind::VecWrite | Kind::VecRead | Kind::VecBoth => register('v')?,
            Kind::IntWrite | Kind::IntRead | Kind::IntBoth | Kind::IntPart => register('i')?,
            Kind::Cond => CONDITIONS.iter().position(|c| *c == t).ok_or_else(bad)? as i64,
            Kind::Lanes if t.len() == 8 && t.bytes().all(|b| (b'0'..b'8').contains(&b)) => {
                t.bytes().rev().fold(0, |v, b| v << 3 | (b - b'0') as i64)
            }
            Kind::Lanes => return Err(bad()),
            Kind::Label if is_name(t) => {
                open.push((k, t));
                0
            }
            Kind::Unsigned if t.starts_with("lo:") || t.starts_with("hi:") => {
                open.push((k, t));
                0
            }
            _ => number(t).ok_or_else(bad)?,
        };
        let low = if field.kind == Kind::Signed { -(1 << (field.width - 1)) } else { 0 };
        if value < low || value >= low + (1 << field.width) {
            return Err(bad());
        }
        word |= (value as u64) << field.at & field.mask();
    }
    if let Some(t) = w.next() {
        return Err(format!("{name}: {t} is one operand too many"));
    }
    Ok((Op { form, unit, word }, open))
}

fn packet(text: &str) -> Result<Line<'_>, String> {
    if let Some(n) = text.strip_prefix("nop") {
        let n = if n.trim().is_empty() { Some(1) } else { number(n.trim()) };
        return n.filter(|n| (1..=512).contains(n)).map(|n| Line::Wait(n as u64)).ok_or(format!("{text}: not a wait"));
    }
    let mut parts = text.split('|').map(op).collect::<Result<Vec<_>, _>>()?;
    parts.sort_by_key(|p| p.0.unit);
    if parts.windows(2).any(|p| p[0].0.unit == p[1].0.unit) {
        return Err(format!("{text}: a unit is used twice"));
    }
    let open = parts.iter().enumerate().flat_map(|(i, p)| p.1.iter().map(move |&(k, t)| (i, k, t))).collect();
    Ok(Line::Packet(parts.iter().map(|p| p.0).collect(), open))
}

fn waits(mut n: u64, out: &mut Vec<u8>) {
    while n > 0 {
        let k = n.min(8);
        out.push(((k - 1) << 4) as u8);
        n -= k;
    }
}

/// Bytes of the code executed after a branch at line `k`: as many lines as fill the delay.
fn delay_bytes(sizes: &[(u64, usize)], k: usize) -> Result<u64, String> {
    let (mut cycles, mut bytes) = (0, 0);
    for &(c, b) in &sizes[k + 1..] {
        if cycles >= BRANCH_DELAY {
            break;
        }
        cycles += c;
        bytes += b as u64;
    }
    if cycles < BRANCH_DELAY { Err("code ends inside the delay of a branch".into()) } else { Ok(bytes) }
}

pub fn assemble(source: &str, base: u32) -> Result<Program, String> {
    // first the sizes, then the labels, then the bytes: the length of a packet does not depend on where a label is
    let mut lines: Vec<(usize, Line)> = vec![];
    let mut labels: HashMap<String, u32> = HashMap::new();
    let mut sizes: Vec<(u64, usize)> = vec![];
    let mut at = 0usize;
    for (n, line) in source.lines().enumerate() {
        let fail = |e: String| format!("line {}: {e}", n + 1);
        let mut t = line.split(';').next().unwrap_or("").trim();
        while let Some((name, rest)) = t.split_once(':').filter(|(name, _)| is_name(name)) {
            if labels.insert(name.into(), base + at as u32).is_some() {
                return Err(fail(format!("label {name} is there twice")));
            }
            t = rest.trim();
        }
        let parsed = if let Some(to) = t.strip_prefix(".align") {
            let to = number(to.trim()).filter(|&a| a > 0).ok_or(fail(format!("{t}: not a size")))? as usize;
            // single waits, so every fill byte is an instruction of its own
            for _ in 0..(to - (base as usize + at) % to) % to {
                lines.push((n, Line::Wait(1)));
                sizes.push((1, 1));
                at += 1;
            }
            continue;
        } else if t.is_empty() {
            continue;
        } else {
            packet(t).map_err(fail)?
        };
        let size = match &parsed {
            Line::Wait(c) => (*c, c.div_ceil(8) as usize),
            Line::Packet(ops, _) => (1, encode(ops).len()),
        };
        if size.1 > LONGEST && matches!(parsed, Line::Packet(..)) {
            return Err(fail(format!("{t}: {} bytes, more than one fetch", size.1)));
        }
        at += size.1;
        sizes.push(size);
        lines.push((n, parsed));
    }
    let mut out = vec![];
    for (k, (n, line)) in lines.iter().enumerate() {
        let fail = |e: String| format!("line {}: {e}", n + 1);
        let (ops, open) = match line {
            Line::Wait(c) => {
                waits(*c, &mut out);
                continue;
            }
            Line::Packet(ops, open) => (ops, open),
        };
        let here = base + out.len() as u32;
        let mut ops = ops.clone();
        for &(i, f, name) in open {
            let half = name.get(..3).filter(|h| *h == "lo:" || *h == "hi:");
            let target = *labels.get(half.map_or(name, |_| &name[3..])).ok_or_else(|| fail(format!("no label {name}")))?;
            let field = ops[i].form().fields[f];
            let v = match half {
                Some("lo:") => (target & 0xFFFF) as i64,
                Some(_) => (target >> 16) as i64,
                None => target as i64 - here as i64,
            };
            if half.is_none() && !(-(1 << (field.width - 1))..1 << (field.width - 1)).contains(&v) {
                return Err(fail(format!("{name} is too far away")));
            }
            ops[i].word |= (v as u64) << field.at & field.mask();
        }
        for o in ops.iter_mut().filter(|o| o.unit == Unit::Bru) {
            if let Some(f) = o.form().fields.iter().find(|f| f.kind == Kind::Delay) {
                let b = delay_bytes(&sizes, k).map_err(fail)?;
                o.word |= b << f.at & f.mask();
            }
        }
        out.extend(encode(&ops));
    }
    Ok(Program { base, bytes: out, labels })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{decode, Packet};

    fn hex(source: &str) -> String {
        assemble(source, 0).map(|p| p.bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")).unwrap_or_else(|e| e)
    }

    /// The small encoder of the bring-up programs is proven on the chip bit by bit; this assembler must agree with it.
    #[test]
    fn agrees_with_the_proven_encoder() {
        use crate::{Insn::*, Lsu::*, I};
        for (text, insn) in [
            ("bru.jmp i30\nnop 6", Jmp(I(30), 1)),
            ("iau.add i1 i2 i3", Add(I(1), I(2), I(3))),
            ("iau.addi i19 i19 16", AddImm(I(19), I(19), 16)),
            ("lsu0.ldo.32 i30 i19 12", Ldo32(L0, I(30), I(19), 12)),
            ("lsu1.sto.32 i30 i19 12", Sto32(L1, I(30), I(19), 12)),
        ] {
            let p = assemble(text, 0).unwrap();
            let want = insn.encode();
            assert_eq!(p.bytes[..want.len()], want, "{text}");
        }
        assert_eq!(hex("bru.swih 31\nnop 6"), "47 fd 00 50");
    }

    #[test]
    fn every_form_reads_back() {
        for (k, f) in isa().forms.iter().enumerate() {
            let units = if f.unit == Unit::Lsu0 { vec![Unit::Lsu0, Unit::Lsu1] } else { vec![f.unit] };
            for unit in units {
                for bits in [0u64, !0, 0x5A5A_5A5A_5A5A_5A5A] {
                    let taken = f.fields.iter().fold(0, |m, x| m | x.mask());
                    let o = Op { form: k, unit, word: f.word | bits & taken };
                    let code = encode(&[o]);
                    assert_eq!(decode(&code), Ok((Packet::Ops(vec![o]), code.len())), "{}", f.name);
                }
            }
        }
    }

    #[test]
    fn wide_packets_read_back() {
        let p = assemble("vau.macp.f16 v16 v3 | lsu0.swzv8 01234567 | lsu1.ldx.64.l v2 i9 i10 | iau.add i1 i2 i3", 0).unwrap();
        let (Packet::Ops(ops), len) = decode(&p.bytes).unwrap() else { panic!() };
        assert_eq!((ops.len(), len, p.bytes.len()), (4, 16, 16));
        assert_eq!((ops[0].arg(0), ops[0].arg(1), ops[2].arg(2), ops[3].arg(0)), (16, 3, 10, 1));
        // the digit for lane 0 is in the lowest bits
        assert_eq!(ops[1].arg(0) & 0o77, 0o10);
    }

    #[test]
    fn labels_and_delay_sizes() {
        let p = assemble("a: nop 3\nb: bru.bra a\n iau.add i1 i1 i2\n nop 5\n.align 16\nc: lsu0.ldil i4 lo:c", 0x7000_0100).unwrap();
        assert_eq!((p.labels["a"], p.labels["b"], p.labels["c"] % 16), (0x7000_0100, 0x7000_0101, 0));
        let (Packet::Ops(ops), _) = decode(&p.bytes[1..]).unwrap() else { panic!() };
        assert_eq!((ops[0].arg(0), ops[0].arg(1)), (-1, 5), "one byte back; 4 + 1 bytes run after the branch");
    }

    #[test]
    fn mistakes_are_named() {
        for (text, want) in [
            ("vau.add.f16 v1 v2", "operand 3 is missing"),
            ("vau.add.f16 v1 v2 v32", "does not fit"),
            ("vau.add.f16 v1 v2 v3 | vau.sub.f16 v1 v2 v3", "used twice"),
            ("lsu.ld.32 i1 i2", "unknown instruction"),
            ("iau.addi i1 i2 256", "does not fit"),
            ("bru.bra nowhere\nnop 6", "no label nowhere"),
            ("bru.jmp i1\nnop 5", "inside the delay"),
            ("x: nop\nx: nop", "twice"),
        ] {
            assert!(hex(text).contains(want), "{text}: {}", hex(text));
        }
    }
}
