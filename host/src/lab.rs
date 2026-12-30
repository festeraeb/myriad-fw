//! `shave12 lab`: run any piece of machine code on SHAVE 0 with chosen registers and memory, and print all it changed.
//! Lines on standard input, one answer line per `x` on standard output:
//!
//!   i K HEX        integer register K for the runs that follow
//!   v K HEX        vector register K, 16 bytes in memory order
//!   m OFF HEX      bytes (a multiple of 4) at an offset of slice 0
//!   w OFF WORDS    memory to compare after each run (default: the sink at 0xA000, 128 words)
//!   s N            SHAVE to use from here on (it is brought up first, the registers point into its own slice)
//!   c OFF          where in the slice the code goes (default 0x100)
//!   f OFF WORDS HEX fill memory of the slice with one word (4 bytes in memory order); 47fd0050 is a stop, so wild jumps end there
//!   o ADDR HEX     write one word anywhere (number, not bytes)
//!   x NAME HEX     run this code; a stop follows it by itself
//!   p ADDR WORDS   print words of the address space
//!   r OFF WORDS    print words of the register block of the SHAVE
//!
//! What a run changed stays in memory; registers are set again before each run.

use crate::input::{line, Ahead, Stdin};
use crate::monitor::{name, Job, Link, Monitor};
use crate::usb::R;
use shave_asm::{Code, Insn::*};
use shave_ctl::*;
use std::io::{BufReader, Write};

/// Offset in the slice of the memory the registers point to at the start.
const SINK: u32 = 0xA000;

fn hex_bytes(t: &str) -> R<Vec<u8>> {
    if !t.is_ascii() || t.len() % 2 != 0 {
        return Err(format!("not hex bytes: {t}"));
    }
    (0..t.len() / 2).map(|i| u8::from_str_radix(&t[2 * i..2 * i + 2], 16).map_err(|e| format!("{t}: {e}"))).collect()
}

fn hex_words(t: &str) -> R<Vec<u32>> {
    let b = hex_bytes(t)?;
    if b.len() % 4 != 0 {
        return Err("not whole words".into());
    }
    Ok(crate::monitor::to_words(&b))
}

fn number(t: &str) -> R<u32> {
    u32::from_str_radix(t.trim_start_matches("0x"), 16).map_err(|e| format!("{t}: {e}"))
}

fn decimal(t: &str) -> R<u32> {
    t.parse().map_err(|e| format!("{t}: {e}"))
}

fn text(words: &[u32]) -> String {
    words.iter().flat_map(|w| w.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

struct Lab<'a, L: Link> {
    m: &'a mut Monitor<L>,
    n: u32,
    power: bool,
    code: u32,
    i: [u32; 32],
    v: Vec<u32>,
    watch: Vec<(u32, u32)>,
}

/// A number of words, no more than the 2 MB of the chip hold.
fn amount(t: &str) -> R<u32> {
    let n = decimal(t)?;
    if n > 0x20_0000 / 4 { Err(format!("{n} words are more than the memory of the chip")) } else { Ok(n) }
}

impl<L: Link> Lab<'_, L> {
    fn up(&mut self) -> R<()> {
        match self.m.bring_up(self.n, self.power)? {
            OK => Ok(()),
            code => Err(format!("SHAVE {}: {}", self.n, name(code))),
        }
    }

    fn run(&mut self, code: &[u8]) -> R<String> {
        let base = slice(self.n);
        let mut c = Code { bytes: code.to_vec() };
        c.all(&[Nop(8), Nop(8)]);
        let stop = c.align();
        c.all(&[Swih(0x1F), Nop(6)]);
        let entry = base + self.code;
        self.m.place(entry, &c.words())?;
        let mut before = Vec::new();
        for &(at, words) in &self.watch {
            before.push(self.m.dump(base + at, words)?);
        }
        self.m.set_block(self.n, sreg::V0, &self.v)?;
        self.m.set_regs(self.n, &self.i)?;
        let r = self.m.run(&[Job { shave: self.n, entry, stub: entry + stop, mark: None, arg: None }], false)?;
        let i = self.m.regs(self.n)?;
        let v = self.m.block(self.n, sreg::V0, 128)?;
        let mut out = String::from(if r.code == OK { "ok" } else { "NOSTOP" });
        if r.code != OK {
            out += &format!(" reason={:#x} pc={:#x}", r.jobs[0].reason, r.jobs[0].pc);
        }
        for k in (0..32).filter(|&k| i[k] != self.i[k]) {
            out += &format!(" i{k}={:08x}", i[k]);
        }
        for k in (0..32).filter(|&k| v[4 * k..4 * k + 4] != self.v[4 * k..4 * k + 4]) {
            out += &format!(" v{k}={}", text(&v[4 * k..4 * k + 4]));
        }
        for (&(at, words), old) in self.watch.iter().zip(&before) {
            let new = self.m.dump(base + at, words)?;
            for k in (0..words as usize).filter(|&k| new[k] != old[k]) {
                out += &format!(" m{:x}={}", at + 4 * k as u32, text(&new[k..k + 1]));
            }
        }
        if r.code != OK {
            self.up()?;
        }
        Ok(out)
    }

    fn line(&mut self, line: &str) -> R<Option<String>> {
        let f: Vec<&str> = line.split_whitespace().collect();
        match f[..] {
            [] => {}
            [c, ..] if c.starts_with('#') => {}
            ["i", k, v] => *self.i.get_mut(decimal(k)? as usize).ok_or("no such register")? = number(v)?,
            ["v", k, v] => {
                let (k, w) = (decimal(k)? as usize, hex_words(v)?);
                if k > 31 || w.len() != 4 {
                    return Err(format!("bad vector register line: {line}"));
                }
                self.v[4 * k..4 * k + 4].copy_from_slice(&w);
            }
            ["m", at, v] => self.m.place(slice(self.n) + number(at)?, &hex_words(v)?)?,
            ["w", at, words] => self.watch = vec![(number(at)?, amount(words)?)],
            ["s", n] => {
                self.n = decimal(n)?;
                self.i = pointers(self.n);
                self.up()?;
            }
            ["c", at] => self.code = number(at)?,
            ["f", at, words, v] => self.m.fill(slice(self.n) + number(at)?, amount(words)?, hex_words(v)?[0])?,
            ["o", at, v] => self.m.poke(number(at)?, number(v)?)?,
            ["x", id, code] => return Ok(Some(format!("{id} {}", self.run(&hex_bytes(code)?)?))),
            ["p", at, words] => return Ok(Some(format!("p {at} {}", text(&self.m.dump(number(at)?, amount(words)?)?)))),
            ["r", at, words] => {
                let w = self.m.block(self.n, number(at)?, amount(words)?)?;
                return Ok(Some(format!("r {at} {}", text(&w))));
            }
            _ => return Err(format!("cannot read this line: {line}")),
        }
        Ok(None)
    }
}

/// Every integer register points to its own 16 bytes of the sink.
fn pointers(n: u32) -> [u32; 32] {
    std::array::from_fn(|k| slice(n) + SINK + 16 * k as u32)
}

pub fn run<L: Link>(m: &mut Monitor<L>, power: bool) -> R<()> {
    let mut lab = Lab {
        m,
        n: 0,
        power,
        code: 0x100,
        i: pointers(0),
        // every 16-bit lane different, and all of them ordinary small numbers when read as f16
        v: (0..128).map(|w| { let l = 0x3000 + 16 * (w / 4) + 2 * (w % 4); (l + 1) << 16 | l }).collect(),
        watch: vec![(SINK, 128)],
    };
    lab.up()?;
    let mut out = std::io::stdout().lock();
    let mut from = BufReader::new(Stdin);
    let lines = Ahead::new(move || line(&mut from));
    while let Some(line) = lines.next(lab.m)?? {
        if let Some(answer) = lab.line(&line)? {
            writeln!(out, "{answer}").and_then(|()| out.flush()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
