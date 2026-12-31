//! The instruction table `isa/ma2450.txt` and the form of a packet (spec section 18).

use std::collections::HashMap;
use std::sync::OnceLock;

/// In the order the packet header names them and their bodies follow.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Unit {
    Vau,
    Cmu,
    Lsu0,
    Lsu1,
    Sau,
    Iau,
    Bru,
    Peu,
}
use Unit::*;

/// Bits of the header that names every unit.
pub const LONG_HEADER: u32 = 24;

pub const UNITS: [Unit; 8] = [Vau, Cmu, Lsu0, Lsu1, Sau, Iau, Bru, Peu];

impl Unit {
    /// Bits of a body of size 1, 2, 3.
    pub fn bits(self, size: u8) -> u32 {
        let all = match self {
            Vau | Sau | Iau | Bru => [16, 20, 24],
            Cmu => [16, 20, 28],
            Lsu0 | Lsu1 => [20, 24, 32],
            Peu => [4, 8, 12],
        };
        all[size as usize - 1]
    }
}

/// What a field holds. The letters are those of the table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    VecWrite,
    VecRead,
    VecBoth,
    IntWrite,
    IntRead,
    IntBoth,
    IntPart,
    Unsigned,
    Signed,
    Lanes,
    Cond,
    Label,
    Delay,
}
use Kind::*;

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub kind: Kind,
    /// Lowest bit in the word of the instruction alone.
    pub at: u32,
    pub width: u32,
}

impl Field {
    pub fn mask(&self) -> u64 {
        ((1 << self.width) - 1) << self.at
    }
    pub fn get(&self, word: u64) -> i64 {
        let v = (word >> self.at & ((1 << self.width) - 1)) as i64;
        let signed = matches!(self.kind, Signed | Label) && v >> (self.width - 1) != 0;
        if signed { v - (1 << self.width) } else { v }
    }
}

#[derive(Debug)]
pub struct Form {
    pub name: String,
    /// `Lsu0` stands for either load/store unit.
    pub unit: Unit,
    pub size: u8,
    pub latency: u64,
    pub word: u64,
    pub fields: Vec<Field>,
    /// Bits that are not fields.
    pub fixed: u64,
}

pub struct Isa {
    pub forms: Vec<Form>,
    names: HashMap<String, usize>,
    pub pairs: Vec<(u8, Unit, Unit)>,
}

fn unit(name: &str) -> Option<Unit> {
    ["vau", "cmu", "lsu0", "lsu1", "sau", "iau", "bru", "peu"].iter().position(|u| *u == name).map(|k| UNITS[k])
}

impl Isa {
    pub fn parse(text: &str) -> Result<Isa, String> {
        let mut isa = Isa { forms: vec![], names: HashMap::new(), pairs: vec![] };
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("");
            let w: Vec<&str> = line.split_whitespace().collect();
            let bad = |what: &str| format!("instruction table, line {}: {what}", n + 1);
            match w[..] {
                [] => {}
                ["pair", code, a, b] => {
                    let code = code.parse().map_err(|_| bad("pair code"))?;
                    isa.pairs.push((code, unit(a).ok_or(bad(a))?, unit(b).ok_or(bad(b))?));
                }
                [name, u, size, latency, word, ref fields @ ..] => {
                    let unit = if u == "lsu" { Lsu0 } else { unit(u).ok_or(bad(u))? };
                    let fields = fields.iter().map(|f| field(f).ok_or(bad(f))).collect::<Result<Vec<_>, _>>()?;
                    let size: u8 = size.parse().ok().filter(|s| (1..=3).contains(s)).ok_or(bad("size"))?;
                    let word = u64::from_str_radix(word.trim_start_matches("0x"), 16).map_err(|_| bad("word"))?;
                    let all = (1 << (8 + unit.bits(size))) - 1;
                    let taken = fields.iter().fold(0, |m, f| m | f.mask());
                    if word & !all != 0 || word & taken != 0 || taken & !all != 0 {
                        return Err(bad("bits do not fit"));
                    }
                    let latency = latency.parse().map_err(|_| bad("latency"))?;
                    isa.names.insert(name.into(), isa.forms.len());
                    isa.forms.push(Form { name: name.into(), unit, size, latency, word, fields, fixed: all & !taken });
                }
                _ => return Err(bad("not a table line")),
            }
        }
        Ok(isa)
    }

    /// Form and unit of a name as written in a program: `lsu1.ldi.32` is the form `lsu.ldi.32` on the second unit.
    pub fn find(&self, name: &str) -> Option<(usize, Unit)> {
        let (table, unit) = match name.split_once('.') {
            Some(("lsu0", rest)) => (format!("lsu.{rest}"), Some(Lsu0)),
            Some(("lsu1", rest)) => (format!("lsu.{rest}"), Some(Lsu1)),
            Some(("lsu", _)) => return None,
            _ => (name.to_string(), None),
        };
        let k = *self.names.get(&table)?;
        Some((k, unit.unwrap_or(self.forms[k].unit)))
    }
}

fn field(text: &str) -> Option<Field> {
    let (kind, place) = text.split_once('@')?;
    let (at, width) = place.split_once('+')?;
    let kind = match kind {
        "vd" => VecWrite,
        "vs" => VecRead,
        "vx" => VecBoth,
        "id" => IntWrite,
        "is" => IntRead,
        "ix" => IntBoth,
        "iy" => IntPart,
        "u" => Unsigned,
        "s" => Signed,
        "z" => Lanes,
        "c" => Cond,
        "l" => Label,
        "n" => Delay,
        _ => return None,
    };
    Some(Field { kind, at: at.parse().ok()?, width: width.parse().ok()? })
}

pub fn isa() -> &'static Isa {
    static ISA: OnceLock<Isa> = OnceLock::new();
    ISA.get_or_init(|| Isa::parse(include_str!("../../../isa/ma2450.txt")).expect("isa/ma2450.txt"))
}

/// One instruction of a packet: form, unit and its word with the fields filled in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op {
    pub form: usize,
    pub unit: Unit,
    pub word: u64,
}

impl Op {
    pub fn form(&self) -> &'static Form {
        &isa().forms[self.form]
    }
    /// Value of field `k`.
    pub fn arg(&self, k: usize) -> i64 {
        self.form().fields[k].get(self.word)
    }
}

/// Bytes of a packet, however long it gets. `ops` must be sorted by unit, each unit at most once.
pub fn encode(ops: &[Op]) -> Vec<u8> {
    let size = |o: &Op| o.form().size as u64;
    let (head, mut at): (u64, u32) = match ops {
        [one] => {
            // the table's low byte is the header of the instruction alone; the second load/store unit has its own code
            let head = one.word & 0xFF;
            (if one.unit == Lsu1 { head & 0xF0 | 9 } else { head }, 8)
        }
        [a, b] if isa().pairs.iter().any(|p| (p.1, p.2) == (a.unit, b.unit)) => {
            let code = isa().pairs.iter().find(|p| (p.1, p.2) == (a.unit, b.unit)).map_or(0, |p| p.0);
            (code as u64 | size(a) << 4 | size(b) << 6, 8)
        }
        // a whole byte 0x0F, then two bits for every unit (measured on the stick)
        _ => (ops.iter().fold(0xF, |h, o| h | size(o) << (8 + 2 * o.unit as u32)), LONG_HEADER),
    };
    let mut out = vec![];
    let mut put = |value: u64, at: u32, bits: u32| {
        out.resize((at + bits).div_ceil(8) as usize, 0u8);
        (0..bits).for_each(|b| out[((at + b) / 8) as usize] |= ((value >> b & 1) as u8) << ((at + b) % 8));
    };
    put(head, 0, at);
    for o in ops {
        let bits = o.unit.bits(o.form().size);
        put(o.word >> 8, at, bits);
        at += bits;
    }
    out
}

/// A packet read back from bytes, or a wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    Nop(u64),
    Ops(Vec<Op>),
}

/// Read one packet and its length. Anything the table does not know is an error, never a guess.
pub fn decode(code: &[u8]) -> Result<(Packet, usize), String> {
    let mut raw = [0u8; 16];
    let have = code.len().min(16);
    raw[..have].copy_from_slice(&code[..have]);
    let w = u128::from_le_bytes(raw);
    let h = (w & 0xFF) as u8;
    let (s1, s2) = (h >> 4 & 3, h >> 6);
    let known = |a: Unit, b: Unit| vec![(a, s1), (b, s2)];
    let (list, mut at) = match h & 15 {
        0 if h >> 4 < 8 => return Ok((Packet::Nop((h >> 4) as u64 + 1), 1)),
        15 if h == 15 => (UNITS.iter().map(|&u| (u, (w >> (8 + 2 * u as u32) & 3) as u8)).collect(), LONG_HEADER),
        code => match isa().pairs.iter().find(|p| p.0 == code) {
            Some(p) => (known(p.1, p.2), 8),
            // codes met only with one unit so far
            None if s1 == 0 || s2 == 0 => match code {
                3 if s2 == 0 => (vec![(Vau, s1)], 8),
                5 if s1 == 0 => (vec![(Peu, s2)], 8),
                7 if s1 == 0 => (vec![(Bru, s2)], 8),
                9 if s1 == 0 => (vec![(Lsu1, s2)], 8),
                12 if s2 == 0 => (vec![(Sau, s1)], 8),
                _ => return Err(format!("unknown packet header {h:#04x}")),
            },
            None => return Err(format!("unknown packet header {h:#04x}")),
        },
    };
    let mut ops = vec![];
    for (u, size) in list.into_iter().filter(|&(_, s)| s != 0) {
        let bits = u.bits(size);
        let body = (w.checked_shr(at).unwrap_or(0) & ((1 << bits) - 1)) as u64;
        at += bits;
        let table = if u == Lsu1 { Lsu0 } else { u };
        let fits = |f: &Form| f.unit == table && f.size == size && (body << 8) & f.fixed == f.word & f.fixed & !0xFF;
        let k = isa().forms.iter().position(fits).ok_or(format!("unknown {u:?} instruction, body {body:#x}"))?;
        ops.push(Op { form: k, unit: u, word: body << 8 | isa().forms[k].word & 0xFF });
    }
    let len = at.div_ceil(8) as usize;
    if ops.is_empty() || len > code.len() {
        return Err("no whole packet".into());
    }
    Ok((Packet::Ops(ops), len))
}
