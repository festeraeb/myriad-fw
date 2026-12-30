//! `shave12 speed STREAM PAYLOAD [--power-on]`: how fast the SHAVEs get their data when several of them want it at once.
//! The model of the chip knows nothing of that; what is measured here decides where tensors should lie.
//!
//! Every SHAVE runs the same loop of 32 packets with two loads (or stores) of 8 bytes each, on 512 bytes at an address of
//! its own. A loop of known length without memory gives the scale of the counter first. The code lies in the last 4 KB of
//! every slice; at the end one copy is tried for several SHAVEs.

use crate::monitor::{name, to_words, Link, Monitor, Programs};
use crate::net::TIMER;
use crate::usb::R;
use shave_asm::asm::assemble;
use shave_ctl::*;

/// Places: the program in every slice, a table with an address per SHAVE, and the 12 counters the LEON clears.
const CODE: u32 = 0x1_F000;
const TABLE: u32 = slice(11) + 0x1_E000;
/// Packets of one turn of the loop, and bytes of one packet.
const PACKETS: u32 = 32;
const BYTES: u32 = 16;
const TURNS: u32 = 2000;
/// Cycles of the loop besides those packets.
const AROUND: u32 = 9;

/// `body`: the packets of one turn; the address is in i1. A SHAVE with address 0 stops at once. It runs wherever it lies.
fn program(body: &str) -> String {
    format!(
        "start:\niau.add i0 i18 i17\nlsu0.ldo.32 i1 i0 0\nlsu0.ldil i3 {TURNS}\nnop 6\ncmu.cmz.i32 i1\nnop 1\npeu.pc1c eq | bru.bra out\nnop 6\n\
         loop:\n{body}iau.subi i3 i3 1\ncmu.cmz.i32 i3\npeu.pc1c neq | bru.bra loop\nnop 6\n\
         out:\nnop 8\nbru.jmp i30\nnop 6\n.align 16\nstop:\nbru.swih 31\nnop 6\n.align 16\nnext:\nbru.jmp i30\nnop 6\n"
    )
}

struct Meter<'a, L: Link> {
    m: &'a mut Monitor<L>,
    timer: u32,
    /// Counts per cycle and counts of an empty run.
    scale: f64,
    zero: f64,
    /// The copy each SHAVE runs.
    code: [u32; SHAVES as usize],
}

impl<L: Link> Meter<'_, L> {
    /// Counts until all SHAVEs have stopped.
    fn count(&mut self, body: &str, at: &[u32]) -> R<f64> {
        let mut p = assemble(&program(body), 0)?;
        p.bytes.resize(p.bytes.len().next_multiple_of(4), 0);
        for n in 0..SHAVES {
            self.m.place(slice(n) + CODE, &to_words(&p.bytes))?;
        }
        let mut table = [0; 24];
        at.iter().enumerate().for_each(|(k, a)| table[2 * k] = *a);
        self.m.place(TABLE, &table)?;
        let labels = [p.label("start")?, p.label("next")?, p.label("stop")?];
        // the longest loop here is about 10 ms, with all of them waiting for each other less than a second
        let r = self.m.net(TABLE, &Programs { code: self.code, labels, flags: TABLE + 0x100 }, 1, 10_000_000, self.timer)?;
        Ok(r[0] as f64)
    }

    /// Cycles for one packet of `body`, with everything else taken off.
    fn cycles(&mut self, body: &str, at: &[u32]) -> R<f64> {
        let c = self.count(body, at)?;
        Ok(((c - self.zero) / self.scale / TURNS as f64 - AROUND as f64) / PACKETS as f64)
    }
}

fn up<L: Link>(m: &mut Monitor<L>, power: bool) -> R<()> {
    (0..SHAVES).try_for_each(|n| match m.bring_up(n, power)? {
        OK => Ok(()),
        code => Err(format!("SHAVE {n}: {}", name(code))),
    })
}

pub fn run<L: Link>(m: &mut Monitor<L>, power: bool) -> R<()> {
    up(m, power)?;
    let waits = "nop 1\n".repeat(PACKETS as usize);
    let twice = "nop 2\n".repeat(PACKETS as usize);
    let own: [u32; SHAVES as usize] = std::array::from_fn(|n| slice(n as u32) + CODE);
    let mut s = Meter { m, timer: TIMER, scale: 1.0, zero: 0.0, code: own };
    for (timer, what) in [(TIMER, "the counter at 0x10f200e8"), (0, "turns of the LEON's waiting loop")] {
        s.timer = timer;
        let one: Vec<f64> = (0..3).map(|_| s.count(&waits, &[slice(0)])).collect::<R<_>>()?;
        let two: Vec<f64> = (0..3).map(|_| s.count(&twice, &[slice(0)])).collect::<R<_>>()?;
        s.scale = (two[0] - one[0]) / (TURNS * PACKETS) as f64;
        s.zero = one[0] - s.scale * (TURNS * (PACKETS + AROUND)) as f64;
        println!("{what}: {one:?} and {two:?} for {} and {} cycles: {:.4} a cycle, {:.0} besides", TURNS * (PACKETS + AROUND), TURNS * (2 * PACKETS + AROUND), s.scale, s.zero);
        if s.scale > 0.001 {
            break;
        }
    }
    if s.scale <= 0.001 {
        return Err("no clock".into());
    }

    let turn = |op: &str, step: u32| -> String { (0..PACKETS).map(|k| format!("lsu0.{op}.64.l v0 i1 {0} | lsu1.{op}.64.h v0 i1 {1}\n", k * step, k * step + 8)).collect() };
    let single = |op: &str| -> String { (0..PACKETS).map(|k| format!("lsu0.{op}.64.l v0 i1 {}\n", k * 16)).collect() };
    let cases: Vec<(&str, Box<dyn Fn(u32) -> u32>)> = vec![
        ("each its own slice", Box::new(|k| slice(k) + 0x4000)),
        ("each the 32 KB with its code", Box::new(|k| slice(k) + 0x1_8000)),
        ("each the slice of its neighbour", Box::new(|k| slice((k + 1) % SHAVES) + 0x4000)),
        ("all the same 512 bytes of slice 5", Box::new(|_| slice(5) + 0x4000)),
        ("all in the same 4 KB of slice 5", Box::new(|k| slice(5) + 0x4000 + 0x100 * k)),
        ("all in the same 32 KB of slice 5", Box::new(|k| slice(5) + 0x800 + 0xA00 * k)),
        ("all in slice 5, in 4 parts of 32 KB", Box::new(|k| slice(5) + 0x800 + 0x8000 * (k % 4) + 0xA00 * (k / 4))),
        ("in slices 5 and 6", Box::new(|k| slice(5 + k % 2) + 0x4000)),
        ("in slices 4 to 7", Box::new(|k| slice(4 + k % 4) + 0x4000)),
    ];
    println!("\ncycles for a packet with two loads of 8 bytes, by number of SHAVEs (1.00: no waiting), and bytes a cycle for all together");
    println!("{:40} {}", "", [1, 2, 4, 6, 8, 12].map(|n| format!("{n:>13}")).concat());
    for (op, what) in [("ldo", "loads"), ("sto", "stores")] {
        for (title, place) in &cases {
            let mut line = format!("{:40}", format!("{what}, {title}"));
            for n in [1u32, 2, 4, 6, 8, 12] {
                let at: Vec<u32> = (0..n).map(place).collect();
                let c = s.cycles(&turn(op, BYTES), &at)?;
                line += &format!(" {c:5.2} ({:4.1})", (n * BYTES) as f64 / c);
            }
            println!("{line}");
        }
    }
    println!("\nthe same with one load of 8 bytes a packet");
    for (title, place) in &cases[..5] {
        let mut line = format!("{:40}", title);
        for n in [1u32, 2, 4, 6, 8, 12] {
            let at: Vec<u32> = (0..n).map(place).collect();
            let c = s.cycles(&single("ldo"), &at)?;
            line += &format!(" {c:5.2} ({:4.1})", (n * 8) as f64 / c);
        }
        println!("{line}");
    }
    let at: Vec<u32> = (0..SHAVES).map(|k| slice(k) + 0x4000).collect();
    let packets = |t: &str| format!("{t}\n").repeat(PACKETS as usize);
    let long = [
        ("waits of 1 byte", waits),
        ("packets of 8 bytes", packets("vau.add.f16 v1 v2 v3 | cmu.max.f16 v4 v5 v6")),
        ("packets of 16 bytes", packets("vau.add.f16 v1 v2 v3 | cmu.max.f16 v4 v5 v6 | lsu0.ldil i4 5 | iau.addi i5 i6 1")),
    ];
    println!("\ncycles for a packet without memory, 1 SHAVE and 12, each with the code in its own slice");
    for (title, body) in &long {
        let bytes = assemble(body, 0)?.bytes.len() / PACKETS as usize;
        println!("{title:40} {:5.2} {:5.2}   ({bytes} bytes)", s.cycles(body, &at[..1])?, s.cycles(body, &at)?);
    }
    if s.m.link.model() {
        println!("\nThe model knows nothing of code from another slice.");
        return Ok(());
    }
    println!("\nthe same with one copy of the code, in slice 5");
    for (title, body) in &long {
        let mut line = format!("{title:40}");
        for n in [1usize, 2, 4, 6, 8, 12] {
            s.code = std::array::from_fn(|k| if k < n { own[5] } else { own[k] });
            match s.cycles(body, &at[..n]) {
                Ok(c) => line += &format!(" {c:5.2}"),
                Err(e) => {
                    println!("{line}  {n} SHAVEs: {e}");
                    return up(s.m, power);
                }
            }
        }
        println!("{line}");
    }
    Ok(())
}
