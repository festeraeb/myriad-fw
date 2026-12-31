//! The Rust side of the comparison: does with the crates of the compiler what `compare/assembler.blood` does with the port,
//! and writes the same text. assembler.sh runs both and compares. `cases` makes the inputs both read.
use shave_asm::asm::assemble;
use shave_asm::isa::{decode, isa, Isa, Kind, Packet, Unit};
use shave_asm::{f16, isa::Form};
use std::collections::BTreeSet;
use std::fmt::Write;

type R<T> = Result<T, String>;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn read(path: &str) -> R<String> {
    std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

/// Cases of a file: separated by the character 1E, the first word of each is the address.
fn text_cases(path: &str) -> R<String> {
    let mut out = String::new();
    for case in read(path)?.split('\u{1e}').filter(|c| !c.is_empty()) {
        let (address, source) = case.split_once('\n').ok_or("no address")?;
        let base = u32::from_str_radix(address, 16).map_err(|e| e.to_string())?;
        match assemble(source, base) {
            Ok(p) => {
                let mut labels: Vec<_> = p.labels.iter().map(|(n, a)| format!(" {n}={a:x}")).collect();
                labels.sort();
                writeln!(out, "{:x} {} {}{}", p.base, p.bytes.len(), hex(&p.bytes), labels.concat())
            }
            Err(e) => writeln!(out, "{}", plain(&e)),
        }
        .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// The port puts plain spaces for the rarer kinds of white space before it reads a text, so its messages have them too.
fn plain(message: &str) -> String {
    message.replace(|c: char| c == '\u{b}' || !c.is_ascii() && c.is_whitespace(), " ")
}

/// compare/wrong.txt again, with what this assembler says about each line.
fn wrong(path: &str) -> R<String> {
    Ok(read(path)?.lines().map(|line| match line.split_once(" => ") {
        Some((source, _)) if !line.starts_with('#') => {
            let says = assemble(&source.replace("\\n", "\n"), 0).map_or_else(|e| e, |_| "no mistake".into());
            format!("{source} => {says}\n")
        }
        _ => format!("{line}\n"),
    }).collect())
}

/// Packets as bytes, one per line in hex, read back.
fn packets(path: &str) -> R<String> {
    let mut out = String::new();
    for line in read(path)?.lines() {
        let code: Vec<u8> = (0..line.len() / 2).map(|k| u8::from_str_radix(&line[2 * k..2 * k + 2], 16).unwrap_or(0)).collect();
        match decode(&code) {
            Ok((Packet::Nop(n), len)) => writeln!(out, "{len}: nop {n}"),
            Ok((Packet::Ops(ops), len)) => {
                let all: Vec<_> = ops.iter().map(|o| {
                    let args: Vec<_> = (0..o.form().fields.len()).map(|k| o.arg(k).to_string()).collect();
                    format!(" {} {:x} {}", o.form().name, o.word, args.join(" "))
                }).collect();
                writeln!(out, "{len}:{}", all.join(" |"))
            }
            Err(e) => writeln!(out, "{}", e.to_lowercase()),
        }
        .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Instruction tables, separated by the character 1E.
fn tables(path: &str) -> R<String> {
    Ok(read(path)?.split('\u{1e}').map(|t| match Isa::parse(t) {
        Ok(i) => format!("{} forms, {} pairs\n", i.forms.len(), i.pairs.len()),
        Err(e) => format!("{e}\n"),
    }).collect())
}

/// Selections of kernels, one per line: all that the compiler asks of them.
fn selections(path: &str) -> R<String> {
    let mut out = String::new();
    let programs = shave_nn::kernels::Programs::default();
    let sources = shave_nn::kernels::all();
    for line in read(path)?.lines() {
        let names: BTreeSet<String> = line.split_whitespace().map(|n| n.to_string()).collect();
        let c = programs.code(&names)?;
        writeln!(out, "{line}: {} bytes, free {:x?}", c.size, c.free()).map_err(|e| e.to_string())?;
        for name in ["start", "next", "stop", "halt", "wait", "wait_more", "nowhere"].into_iter().chain(sources.iter().map(|s| s.0)) {
            writeln!(out, "  {name}: {}", c.label(name).map_or_else(|e| e, |a| a.to_string())).map_err(|e| e.to_string())?;
        }
        for (n, (at, bytes)) in c.copies()?.into_iter().enumerate() {
            writeln!(out, "  {n} {at:x} {:x} {}", c.base(n), hex(&bytes)).map_err(|e| e.to_string())?;
        }
    }
    Ok(out)
}

fn mix(sum: u64, x: u64) -> u64 {
    (sum ^ x).wrapping_mul(0x100_0000_01B3)
}

/// Every 32-bit float to 16 bits and back, products and sums; a checksum per block.
fn floats() -> String {
    let mut out = String::new();
    for block in 0..256u32 {
        let sum = (0..1u32 << 24).fold(0, |s, k| mix(s, f16::from_f32(f32::from_bits(block << 24 | k)) as u64));
        out += &format!("from_f32 {block:02x}: {sum:016x}\n");
    }
    let sum = (0..=0xFFFFu16).fold(0, |s, h| mix(mix(s, f16::to_f32(h).to_bits() as u64), f16::from_f64(f16::to_f64(h) * 1.0001) as u64));
    out += &format!("to_f32: {sum:016x}\n");
    let (mut x, mut sum) = (1u64, 0);
    for _ in 0..50_000_000 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let (a, b) = ((x >> 48) as u16, (x >> 32) as u16);
        sum = mix(mix(sum, f16::add(a, b) as u64), f16::mul(a, b) as u64);
        sum = mix(sum, f16::from_f64(f64::from_bits(x)) as u64);
    }
    out + &format!("add, mul, from_f64: {sum:016x}\n")
}

/// Random numbers, the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
    fn of<'a, T: ?Sized>(&mut self, list: &[&'a T]) -> &'a T {
        list[self.below(list.len() as u64) as usize]
    }
}

/// An operand for a field: mostly one that fits, `wild` ones may not.
fn operand(d: &mut Dice, kind: Kind, width: u32, wild: bool) -> String {
    let odd = ["32", "-1", "+3", "0x1F", "0x", "", "x", "v3", "i3", "v32", "i-1", "neq", "0123456", "01234568", "9223372036854775808",
        "-9223372036854775808", "--5", "0x-5", "1_0", "lo:here", "hi:there", "here", "there", "lo:", "3.0", "v+4", "i0x1f", "gte", "\u{fc}"];
    if wild && d.below(3) == 0 {
        return d.of(&odd).to_string();
    }
    let v = d.below(1 << width) as i64;
    match kind {
        Kind::VecWrite | Kind::VecRead | Kind::VecBoth => format!("v{v}"),
        Kind::IntWrite | Kind::IntRead | Kind::IntBoth | Kind::IntPart => format!("i{v}"),
        Kind::Signed => (v - (1 << (width - 1))).to_string(),
        Kind::Unsigned if width == 16 && d.below(4) == 0 => d.of(&["lo:here", "hi:here"]).to_string(),
        Kind::Unsigned if d.below(2) == 0 => format!("{v:#x}"),
        Kind::Unsigned => v.to_string(),
        Kind::Lanes => (0..8).map(|_| char::from(b'0' + d.below(8) as u8)).collect(),
        Kind::Cond => d.of(&["eq", "neq", "lt", "lte", "gt", "gte"]).to_string(),
        Kind::Label => if d.below(3) == 0 { "0".into() } else { "here".into() },
        Kind::Delay => String::new(),
    }
}

fn instruction(d: &mut Dice, f: &Form, wild: bool) -> String {
    let mut t = if f.unit == Unit::Lsu0 { f.name.replacen("lsu", d.of(&["lsu0", "lsu1"]), 1) } else { f.name.clone() };
    for x in f.fields.iter().filter(|x| x.kind != Kind::Delay) {
        t += " ";
        t += &operand(d, x.kind, x.width, wild);
    }
    t
}

/// Texts to assemble: good packets, packets with mistakes, whole kernels with one character or line changed.
fn cases(folder: &str) -> R<()> {
    let forms = &isa().forms;
    let kernels = shave_nn::kernels::all();
    let mut d = Dice(20261230);
    let addresses = ["70000000", "70020010", "7017E000", "70000003", "0", "FFFFFF00", "701F4008"];
    let (mut good, mut bad) = (String::new(), String::new());
    for round in 0..40 {
        for f in forms {
            good += &format!("\u{1e}{}\n nop {}\nhere: {}\nnop 6\n", d.of(&addresses), d.below(512) + 1, instruction(&mut d, f, false));
            bad += &format!("\u{1e}{}\nhere: {}{}\n", d.of(&addresses), instruction(&mut d, f, true), d.of(&["", "\nnop 6", "\n nop 5", " | nop"]));
        }
        for _ in 0..200 {
            let n = 2 + d.below(if round % 2 == 0 { 3 } else { 6 });
            let some: Vec<String> = (0..n).map(|_| { let k = d.below(forms.len() as u64) as usize; instruction(&mut d, &forms[k], false) }).collect();
            good += &format!("\u{1e}{}\nhere: {}\nnop 9\n", d.of(&addresses), some.join(" | "));
        }
    }
    // words any line may be made of
    let words = ["here:", "here", "there:", ":", "|", "nop", "nop 6", "nop 513", "nop 0", "nopx", ".align 16", ".align 0", ".align", ".align 3", ".aligned", ";", "; x",
        "iau.add i1 i2 i3", "bru.bra here", "bru.bra there", "bru.jmp i30", "peu.pc1c neq", "vau.xor v0 v0 v0", "lsu0.ldil i2 lo:here", "lsu1.ldih i2 hi:here",
        "lsu0.ldil i2 lo:there", "\n", "\n", "\n", "\r\n", "\t", " ", "\u{a0}", "\u{b}", "\u{c}", "\u{85}", "\u{2003}nop", "nop\u{3000}2",
        "iau.add\u{a0}i1\u{b}i2\u{2028}i3", "\u{200b}", "\u{feff}", "1here:", "_1:", "h\u{e9}re:", "bru.bra 16384", "bru.bra -8192", "bru.bra 8191", "bru.bra 8192"];
    for _ in 0..20000 {
        bad += &format!("\u{1e}{}\n", d.of(&addresses));
        for _ in 0..1 + d.below(8) {
            bad += d.of(&words);
            bad += d.of(&[" ", " ", "\n", ""]);
        }
    }
    let letters: Vec<char> = "0123456789abcdefgilnopstuvx.:;|-+_ \n\tXZ#".chars().collect();
    for round in 0..600 {
        let (name, text) = &kernels[d.below(kernels.len() as u64) as usize];
        let mut t: Vec<char> = (if *name == "driver" { String::new() } else { kernels[0].1.clone() } + text).chars().collect();
        let at = d.below(t.len() as u64) as usize;
        let c = letters[d.below(letters.len() as u64) as usize];
        match round % 4 {
            0 => t[at] = c,
            1 => t.insert(at, c),
            2 => drop(t.remove(at)),
            _ => {
                // a line twice, or gone
                let from = t[..at].iter().rposition(|c| *c == '\n').map_or(0, |k| k + 1);
                let to = t[at..].iter().position(|c| *c == '\n').map_or(t.len(), |k| at + k + 1);
                let line = t[from..to].to_vec();
                if d.below(2) == 0 { drop(t.splice(from..from, line)) } else { drop(t.drain(from..to)) }
            }
        }
        bad += &format!("\u{1e}{}\n{}", d.of(&addresses), t.iter().collect::<String>());
    }

    // random bytes and spoiled packets to read back
    let mut code = String::new();
    for _ in 0..20000 {
        let n = d.below(17);
        let b: Vec<u8> = (0..n).map(|_| d.below(256) as u8).collect();
        code += &(hex(&b) + "\n");
    }
    for (_, text) in &kernels {
        let whole = if text == &kernels[0].1 { text.clone() } else { kernels[0].1.clone() + text };
        let p = assemble(&whole, 0x7000_0000)?.bytes;
        for at in 0..p.len() {
            let mut b = p[at..p.len().min(at + 16)].to_vec();
            code += &(hex(&b) + "\n");
            let k = d.below(b.len() as u64) as usize;
            b[k] ^= 1 << d.below(8);
            code += &(hex(&b) + "\n");
        }
    }

    // the table with one character changed
    let table = include_str!("../../../../../isa/ma2450.txt");
    let mut wrong = String::from(table);
    let marks: Vec<char> = "0123456789abcdefuvxz@+#. \n".chars().collect();
    for _ in 0..3000 {
        let mut t: Vec<char> = table.chars().collect();
        let at = d.below(t.len() as u64) as usize;
        t[at] = marks[d.below(marks.len() as u64) as usize];
        wrong.push('\u{1e}');
        wrong.extend(t);
    }
    let some: String = (0..1024u32).step_by(7).chain([0, 1023]).map(|set| {
        let names: Vec<&str> = kernels.iter().skip(1).enumerate().filter(|(k, _)| set >> k & 1 != 0).map(|(_, n)| n.0).collect();
        names.join(" ") + if set % 3 == 0 { " wait halt" } else { "" } + "\n"
    }).collect();
    for (name, text) in [("good", good), ("bad", bad), ("packets", code), ("tables", wrong), ("selections", some)] {
        std::fs::write(format!("{folder}/{name}.txt"), text).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn main() -> R<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let text = match args.iter().map(|a| a.as_str()).collect::<Vec<_>>()[..] {
        ["cases", folder] => return cases(folder),
        ["text", file] => text_cases(file)?,
        ["wrong", file] => wrong(file)?,
        ["bytes", file, address, out] => {
            let base = u32::from_str_radix(address, 16).map_err(|e| e.to_string())?;
            return std::fs::write(out, assemble(&read(file)?, base)?.bytes).map_err(|e| e.to_string());
        }
        ["packets", file] => packets(file)?,
        ["tables", file] => tables(file)?,
        ["selections", file] => selections(file)?,
        ["floats"] => floats(),
        _ => return Err("cases FOLDER | bytes FILE ADDRESS OUT | wrong FILE | text FILE | packets FILE | tables FILE | selections FILE | floats".into()),
    };
    print!("{text}");
    Ok(())
}
