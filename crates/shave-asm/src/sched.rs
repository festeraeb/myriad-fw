//! Two small schedulers for writing kernels. [`Grid`] fills the packets of a loop: every instruction is given the cycles
//! in which it may stand, and takes the first free slot of its unit there. [`pack`] turns a plain list of instructions
//! into packets and waits, in the given order. Both write the text form of [`crate::asm`]; [`crate::sim`] checks it.

use crate::asm::BRANCH_DELAY;
use crate::isa::{isa, Unit, LONG_HEADER};
use crate::sim::{clash, ports_clash, registers, uses, Uses};
use std::collections::HashMap;

struct Placed {
    at: i64,
    unit: Unit,
    text: String,
    copies: u8,
}

/// The packets of one pass of a loop that starts a new item every `period` cycles. A loop may need several copies of
/// its pass that differ in a few instructions; `copies` says with one bit per copy which ones have an instruction.
pub struct Grid {
    pub period: i64,
    /// Cycle at which a pass begins; an instruction at `at` runs in pass `(at - start) / period` of its item.
    pub start: i64,
    /// The load/store unit that is taken if both are free.
    pub prefer: Unit,
    placed: Vec<Placed>,
    /// Packets that hold nothing but what is already there (a branch and its condition).
    closed: Vec<i64>,
}

/// Bits of a packet the core fetches in one cycle.
const FETCH_BITS: u32 = 128;

pub fn unit_of(text: &str) -> Unit {
    let name = text.split_whitespace().next().unwrap_or("");
    let name = if let Some(rest) = name.strip_prefix("lsu.") { format!("lsu0.{rest}") } else { name.to_string() };
    isa().find(&name).unwrap_or_else(|| panic!("unknown instruction in {text}")).1
}

fn uses_of(text: &str, unit: Unit) -> Uses {
    let name = text.split_whitespace().next().unwrap_or("").replacen("lsu.", "lsu0.", 1);
    let form = isa().find(&name).unwrap_or_else(|| panic!("unknown instruction in {text}")).0;
    let f = &isa().forms[form];
    uses(&f.name, unit, f.latency as u8)
}

/// Do two instructions of one packet read through the same port?
fn ports_meet(a: (Unit, &str), b: (Unit, &str)) -> bool {
    let form = |t: &str| {
        let name = t.split_whitespace().next().unwrap_or("").replacen("lsu.", "lsu0.", 1);
        &isa().forms[isa().find(&name).unwrap_or_else(|| panic!("unknown instruction in {t}")).0]
    };
    ports_clash((a.0, form(a.1)), (b.0, form(b.1)))
}

fn body_bits(text: &str) -> u32 {
    let name = text.split_whitespace().next().unwrap_or("").replacen("lsu.", "lsu0.", 1);
    let (form, unit) = isa().find(&name).unwrap_or_else(|| panic!("unknown instruction in {text}"));
    unit.bits(isa().forms[form].size)
}

impl Grid {
    pub fn new(period: i64, start: i64) -> Self {
        Grid { period, start, prefer: Unit::Lsu1, placed: vec![], closed: vec![] }
    }

    fn row(&self, at: i64) -> i64 {
        (at - self.start).rem_euclid(self.period)
    }

    /// Results that would meet, also with those of the pass before and the next one, whichever copy it is; in one cycle
    /// only those of the same copy count.
    fn meets(&self, row: i64, unit: Unit, text: &str, copies: u8) -> bool {
        let mine = uses_of(text, unit);
        self.placed.iter().any(|p| {
            let (other, k) = (uses_of(&p.text, p.unit), (row - self.row(p.at)).rem_euclid(self.period));
            (0..16).step_by(self.period as usize).any(|n| (k + n > 0 || p.copies & copies != 0) && clash(&other, &mine, k + n) || clash(&mine, &other, self.period - k + n))
        })
    }

    fn free(&self, row: i64, unit: Unit, text: &str, bits: u32, copies: u8) -> bool {
        let here: Vec<&Placed> = self.placed.iter().filter(|p| self.row(p.at) == row).collect();
        // the longest of the copies must still fit into one fetch, with the header that names every unit
        let fits = |c: u8| {
            let mine = here.iter().filter(|p| p.copies >> c & 1 != 0);
            LONG_HEADER + bits + mine.map(|p| body_bits(&p.text)).sum::<u32>() <= FETCH_BITS
        };
        here.iter().all(|p| p.copies & copies == 0 || p.unit != unit && !ports_meet((p.unit, &p.text), (unit, text))) && (0..8).filter(|c| copies >> c & 1 != 0).all(fits)
    }

    /// As `put`, for an instruction with the base register that the one at `step` has stepped: the same unit may use it in the
    /// next cycle, everything else one later.
    pub fn follow(&mut self, text: &str, step: i64, from: i64, to: i64, copies: u8) -> i64 {
        let base = text.split_whitespace().nth(2).unwrap_or("");
        let before = self.placed.iter().find(|p| p.at == step && matches!(p.unit, Unit::Lsu0 | Unit::Lsu1) && p.text.split_whitespace().nth(2) == Some(base));
        let unit = before.unwrap_or_else(|| panic!("nothing steps {base} at {step}")).unit;
        let bits = body_bits(text);
        let row = self.row(step + 1);
        if from <= step + 1 && step < to && !self.closed.contains(&row) && self.free(row, unit, text, bits, copies) && !self.meets(row, unit, text, copies) {
            let text = text.replacen("lsu.", if unit == Unit::Lsu0 { "lsu0." } else { "lsu1." }, 1);
            self.placed.push(Placed { at: step + 1, unit, text, copies });
            return step + 1;
        }
        self.put(text, from.max(step + 2), to, copies)
    }

    /// Place in the first free slot of cycles `from..=to`; `lsu.` stands for either load/store unit.
    pub fn put(&mut self, text: &str, from: i64, to: i64, copies: u8) -> i64 {
        let any = text.starts_with("lsu.");
        let units = if any && self.prefer == Unit::Lsu0 { vec![Unit::Lsu0, Unit::Lsu1] } else if any { vec![Unit::Lsu1, Unit::Lsu0] } else { vec![unit_of(text)] };
        let bits = body_bits(text);
        for at in from..=to {
            let row = self.row(at);
            if self.closed.contains(&row) {
                continue;
            }
            if let Some(&unit) = units.iter().find(|u| self.free(row, **u, text, bits, copies) && !self.meets(row, **u, text, copies)) {
                let text = if any { text.replacen("lsu.", if unit == Unit::Lsu0 { "lsu0." } else { "lsu1." }, 1) } else { text.into() };
                self.placed.push(Placed { at, unit, text, copies });
                return at;
            }
        }
        panic!("no free slot for {text} in cycles {from}..={to}:\n{}", self.picture());
    }

    /// Nothing else goes into this packet.
    pub fn close(&mut self, at: i64) {
        self.closed.push(self.row(at));
    }

    /// First and last pass an item takes part in.
    pub fn passes(&self) -> (i64, i64) {
        let all = || self.placed.iter().map(|p| (p.at - self.start).div_euclid(self.period));
        (all().min().unwrap_or(0), all().max().unwrap_or(0))
    }

    fn picture(&self) -> String {
        (0..self.period).map(|r| {
            let mut l: Vec<&str> = self.placed.iter().filter(|p| self.row(p.at) == r).map(|p| &p.text[..]).collect();
            l.sort();
            format!("{:4} {}\n", r + self.start, l.join(" | "))
        }).collect()
    }

    /// Lines of one pass of copy `copy`, of the items whose pass number is accepted by `pass`.
    pub fn lines(&self, copy: u8, pass: impl Fn(i64) -> bool) -> Vec<String> {
        (0..self.period).map(|r| {
            let here = self.placed.iter().filter(|p| self.row(p.at) == r && p.copies >> copy & 1 != 0);
            let mut l: Vec<&Placed> = here.filter(|p| pass((p.at - self.start).div_euclid(self.period))).collect();
            l.sort_by_key(|p| p.unit);
            l.iter().map(|p| &p.text[..]).collect::<Vec<_>>().join(" | ")
        }).collect()
    }
}

/// Text of packets, waits written together. Leading and trailing waits stay.
pub fn join_waits(lines: &[String]) -> String {
    let (mut out, mut wait) = (String::new(), 0);
    for l in lines.iter().map(String::as_str).chain(["end"]) {
        if l.is_empty() {
            wait += 1;
            continue;
        }
        if wait > 0 {
            out += &format!("    nop {wait}\n");
            wait = 0;
        }
        if l != "end" {
            out += &format!("    {l}\n");
        }
    }
    out
}

/// Straight code: one instruction per line in the order in which it is meant; labels and branches stay where they are.
/// Every instruction goes into the earliest cycle, not before the one above it, in which its inputs are ready and its
/// unit is free. At a label and at a branch everything started before is finished.
pub fn pack(source: &str) -> String {
    let mut out = String::new();
    let mut rows: Vec<Vec<(Unit, String)>> = vec![];
    let (mut written, mut read): (HashMap<usize, i64>, HashMap<usize, i64>) = (HashMap::new(), HashMap::new());
    let mut stepped: HashMap<usize, (i64, Unit)> = HashMap::new();
    let mut last = 0i64;
    let flush = |rows: &mut Vec<Vec<(Unit, String)>>, stepped: &mut HashMap<usize, (i64, Unit)>, written: &mut HashMap<usize, i64>, read: &mut HashMap<usize, i64>, out: &mut String| {
        let end = written.values().copied().chain(stepped.values().map(|s| s.0 + 2)).max().unwrap_or(0).max(rows.len() as i64);
        rows.resize(end as usize, vec![]);
        let lines: Vec<String> = rows.iter_mut().map(|r| {
            r.sort();
            r.iter().map(|x| x.1.as_str()).collect::<Vec<_>>().join(" | ")
        }).collect();
        *out += &join_waits(&lines);
        rows.clear();
        written.clear();
        stepped.clear();
        read.clear();
    };
    for line in source.lines() {
        let t = line.split(';').next().unwrap_or("").trim();
        if t.is_empty() {
            continue;
        }
        if t.ends_with(':') || t.starts_with('.') {
            flush(&mut rows, &mut stepped, &mut written, &mut read, &mut out);
            last = 0;
            out += &format!("{t}\n");
            continue;
        }
        if t.contains("bru.") || t.starts_with("nop") {
            // the packet of a branch stands alone; a comparison may come right before it
            flush(&mut rows, &mut stepped, &mut written, &mut read, &mut out);
            last = 0;
            out += &format!("    {t}\n");
            if t.contains("bru.") {
                out += &format!("    nop {BRANCH_DELAY}\n");
            }
            continue;
        }
        let any = t.starts_with("lsu.");
        let probe = if any { t.replacen("lsu.", "lsu0.", 1) } else { t.to_string() };
        // labels in operands do not matter here
        let words: Vec<String> = probe.split_whitespace().map(|w| if w.starts_with("lo:") || w.starts_with("hi:") { "0".into() } else { w.to_string() }).collect();
        let p = crate::asm::assemble(&words.join(" "), 0).unwrap_or_else(|e| panic!("{t}: {e}"));
        let (crate::isa::Packet::Ops(ops), _) = crate::isa::decode(&p.bytes).unwrap_or_else(|e| panic!("{t}: {e}")) else { panic!("{t}") };
        let (w, r) = registers(&ops[0]);
        let latency = ops[0].form().latency as i64;
        let ready = |x: &usize| written.get(x).copied().unwrap_or(0);
        let mut at = r.iter().chain(&w).map(ready).max().unwrap_or(0).max(last);
        // a stepped register: only the unit that did it may use it in the very next cycle
        let fresh = |at: i64, unit: Unit| r.iter().chain(&w).any(|x| stepped.get(x).is_some_and(|s: &(i64, Unit)| s.1 != unit && at < s.0 + 2));
        // an old value is still read by an instruction that stands later
        at = w.iter().map(|x| read.get(x).copied().unwrap_or(0)).max().unwrap_or(0).max(at);
        let units = if any { vec![Unit::Lsu0, Unit::Lsu1] } else { vec![ops[0].unit] };
        let unit = loop {
            while rows.len() <= at as usize {
                rows.push(vec![]);
            }
            let meets = |u: Unit| (1..16.min(at + 1)).any(|k| rows[(at - k) as usize].iter().any(|x| clash(&uses_of(&x.1, x.0), &uses_of(t, u), k)))
                || rows[at as usize].iter().any(|x| clash(&uses_of(&x.1, x.0), &uses_of(t, u), 0));
            match units.iter().find(|u| rows[at as usize].iter().all(|x| x.0 != **u && !ports_meet((x.0, &x.1), (**u, t))) && !fresh(at, **u) && !meets(**u)) {
                Some(u) => break *u,
                None => at += 1,
            }
        };
        let text = if any { t.replacen("lsu.", if unit == Unit::Lsu0 { "lsu0." } else { "lsu1." }, 1) } else { t.to_string() };
        rows[at as usize].push((unit, text));
        last = at;
        for x in r {
            read.insert(x, read.get(&x).copied().unwrap_or(0).max(at));
        }
        for x in w {
            // a base register that is stepped is ready in the next cycle, whatever the load itself takes
            let steps = x < 32 && ops[0].form().fields.iter().enumerate().any(|(k, f)| f.kind == crate::isa::Kind::IntBoth && ops[0].arg(k) as usize == x);
            written.insert(x, at + if steps { 1 } else { latency });
            if steps {
                stepped.insert(x, (at, unit));
            } else {
                stepped.remove(&x);
            }
        }
    }
    flush(&mut rows, &mut stepped, &mut written, &mut read, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_code_waits_only_where_needed() {
        let t = pack("lsu.ldi.32 i1 i2\nlsu.ldi.32 i3 i4\niau.add i5 i1 i3\niau.add i6 i5 i5\nx:\ncmu.cmz.i32 i6\npeu.pc1c neq | bru.bra x");
        assert_eq!(
            t,
            "    lsu0.ldi.32 i1 i2 | lsu1.ldi.32 i3 i4\n    nop 6\n    iau.add i5 i1 i3\n    iau.add i6 i5 i5\nx:\n    \
             cmu.cmz.i32 i6\n    peu.pc1c neq | bru.bra x\n    nop 6\n"
        );
    }

    #[test]
    fn a_grid_wraps_around() {
        let mut g = Grid::new(4, 0);
        assert_eq!(g.put("iau.addi i1 i1 1", 1, 1, 3), 1);
        assert_eq!(g.put("iau.addi i2 i2 1", 5, 7, 2), 6, "cycle 5 is the same slot as 1");
        assert_eq!(g.put("iau.addi i3 i3 1", 6, 7, 1), 6, "the other copy still has this slot");
        assert_eq!(g.lines(0, |_| true), ["", "iau.addi i1 i1 1", "iau.addi i3 i3 1", ""]);
        assert_eq!(g.lines(1, |p| p == 1), ["", "", "iau.addi i2 i2 1", ""]);
    }

    #[test]
    fn a_packet_stays_within_one_fetch() {
        let mut g = Grid::new(4, 0);
        for t in ["vau.macp.f16 v1 v2", "lsu0.swzv8 00000000", "iau.addi i1 i1 1"] {
            g.put(t, 0, 0, 1);
        }
        assert_eq!(g.put("lsu.ldo.32 i2 i3 4", 0, 3, 1), 1, "24 + 32 + 24 + 32 bits and the header are too long");
        assert_eq!(g.put("lsu.ldx.32 i2 i3 i4", 0, 3, 1), 0);
    }
}
