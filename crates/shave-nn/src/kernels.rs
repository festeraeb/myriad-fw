//! Writes the SHAVE programs in `kernels/`. They are text ([`shave_asm::asm`]) and the same for the Rust and the Blood
//! tools; this generator only has to run again when a kernel or a measured latency changes (`cargo run --example kernels`).
//!
//! How the work is laid out in memory is described in spec section 19. In short: pixels hold all their channels, 8 per
//! vector; a *record* describes one piece of a layer for all SHAVEs, with a part for each saying where it starts and
//! how many units it does; the *driver* walks through the records. Every SHAVE runs its own copy of the programs, see
//! [`Code`].

use crate::plan::{CMX, R, SHAVES, SLICE};
use shave_asm::asm::assemble;
use shave_asm::isa::{isa, Unit};
use shave_asm::sched::{join_waits, pack, Grid};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

/// Registers all programs keep: record in hand, 8 * number of this SHAVE, address of the stop code.
const RECORD: &str = "i16";
const MINE: &str = "i17";
const STOP: &str = "i30";
/// Byte offset of the own parts in a record, one after another for all SHAVEs. Each has two words with two numbers of
/// 16 bits: block and piece, unit in the piece and number of units (the first of each pair in the upper half).
pub const OWN: u32 = 80;
/// Bytes of a record that describes work.
pub const RECORD_BYTES: u32 = OWN + 8 * 12;

fn latency(name: &str) -> i64 {
    isa().forms[isa().find(name).unwrap_or_else(|| panic!("{name}")).0].latency as i64
}

/// Load an address into an integer register.
fn address(register: &str, label: &str) -> String {
    format!("lsu.ldil {register} lo:{label}\nlsu.ldih {register} hi:{label}\n")
}

fn leave() -> String {
    address("i0", "next") + "nop 2\nbru.jmp i0\n"
}

/// Start of a kernel: own part of the record; a SHAVE without work leaves at once.
fn enter(name: &str) -> String {
    let halves = |upper: &str, lower: &str| {
        format!("iau.shri.u32 {upper} {lower} 16\niau.shli {lower} {lower} 16\niau.shri.u32 {lower} {lower} 16\n")
    };
    format!(
        "{name}:\niau.add i0 {RECORD} {MINE}\nnop 1\nlsu.ldo.32 i18 i0 {}\nlsu.ldo.32 i19 i0 {OWN}\n{}{}\
         cmu.cmz.i32 i18\npeu.pc1c eq | bru.bra {name}_done\n{name}_piece:\n",
        OWN + 4,
        halves("i31", "i19"),
        halves("i1", "i18"),
    )
}

/// End of a piece: next piece, or first piece of the next block, until all units are done. `pieces`: word of the record.
fn next_piece(name: &str, pieces: u32) -> String {
    format!(
        "lsu.ldo.32 i2 {RECORD} {}\nlsu.ldil i1 0\niau.addi i19 i19 1\niau.sub i0 i19 i2\ncmu.cmz.i32 i0\npeu.pc1c neq | bru.bra {name}_same\n\
         lsu.ldil i19 0\niau.addi i31 i31 1\n{name}_same:\ncmu.cmz.i32 i18\npeu.pc1c neq | bru.bra {name}_piece\n{name}_done:\n",
        4 * pieces
    ) + &leave()
}

/// Loads of words of the record, given as (register, word).
fn words(list: &[(&str, u32)]) -> String {
    list.iter().map(|(r, w)| format!("lsu.ldo.32 {r} {RECORD} {}\n", 4 * w)).collect()
}

/// The driver: `start` with the first record in i18, then record after record; `stop` halts and `next` goes on. It is the
/// first program of a copy, `stop` its first byte: nothing runs into it, only jumps lead there.
fn driver() -> String {
    let go = format!("lsu.ldo.32 i0 {RECORD} 0\n{}iau.add i0 i0 i2\nnop 2\nbru.jmp i0\n", address("i2", "stop"));
    let mut t = String::from("; where a SHAVE stops; the address is in i30. The LEON knows a stop by the 16 bytes the program counter is in\n");
    t += &(pack("stop:\nbru.swih 31\n") + ".align 16\n");
    t += "; walks through the records: word 0 is the distance from `stop` to the program of a record, word 1 its size in bytes\n";
    t += &(pack(&format!("start:\niau.addi {RECORD} i18 0\nnop 1\n{go}next:\nlsu.ldo.32 i1 {RECORD} 4\niau.add {RECORD} {RECORD} i1\nnop 1\n{go}")) + ".align 16\n");
    t += "; record that halts; the LEON starts the SHAVE again at `next`\n";
    t += &pack(&format!("halt:\nbru.jmp {STOP}\n"));
    t += "; record that waits until all SHAVEs have come here: words 2 and 3 are the address of 12 counters and the number of this wait\n";
    let load: String = (0..12).map(|k| format!("lsu.ldo.32 i{} i2 {}\n", 4 + k, 4 * k)).collect();
    let least: String = (1..12).map(|k| format!("iau.mini i4 i4 i{}\n", 4 + k)).collect();
    let own = format!("iau.shri.u32 i0 {MINE} 1\niau.add i0 i0 i2\nnop 1\nlsu.sto.32 i3 i0 0\n");
    // One look at all of them. A SHAVE that has to wait then asks for one counter after another, and not often: when two want
    // the same piece of memory the lower number wins, always, and six of them that asked without a pause kept the other
    // six from ever finishing their work (seen on the stick).
    t += &pack(&format!(
        "wait:\n{}{own}{load}{least}cmu.cmii.i32 i4 i3\npeu.pc1c gte | bru.bra wait_over\niau.addi i5 i2 48\nwait_next:\nlsu.ldo.32 i4 i2 0\n\
         cmu.cmii.i32 i4 i3\npeu.pc1c gte | bru.bra wait_here\nnop 16\nbru.bra wait_next\nwait_here:\niau.addi i2 i2 4\niau.sub i4 i5 i2\n\
         cmu.cmz.i32 i4\npeu.pc1c neq | bru.bra wait_next\nwait_over:\n{}",
        words(&[("i2", 2), ("i3", 3)]), leave()
    ));
    t
}

/// One of a row of accesses that step the same register; `last` is where the one before stands.
fn step(g: &mut Grid, text: &str, last: Option<i64>, from: i64, to: i64, copies: u8) -> i64 {
    match last {
        Some(at) => g.follow(text, at, from, to, copies),
        None => g.put(text, from, to, copies),
    }
}

/// Convolution: 8 output channels of 4 pixels at a time. 16 weight vectors stay in v0..v15; every input value is spread
/// over a vector and multiplied with one of them, 16 products per running sum. The sums of the 4 pixels take turns,
/// 16 products and 7 waiting cycles each: 92 cycles for 512 products. The loads for the next 16 inputs run in between.
/// `bytes`: input of 1 byte per value (0..255 stands for 0..1). `small`: weights of 1 byte, one scale per output channel.
/// `packed`: weights of 8, 4, 2 or 1 bits that every SHAVE first brings into its own room, see [`fetch`] and [`unpack`]; the
/// loop is the one for weights of 1 byte. `far`: they come from the memory outside the slices.
fn conv(name: &str, bytes: bool, small: bool, packed: Option<u32>, far: bool) -> String {
    // copies of the loop body: N, L for the last 16 inputs of a group of pixels, P before the first group
    const N: u8 = 1;
    const L: u8 = 2;
    const P: u8 = 4;
    // instructions for the block in hand, and for the next one (these also run before the first)
    const OLD: u8 = N | L;
    const NEW: u8 = N | L | P;
    let (t0, end) = (46, 46 + 91);
    let mut g = Grid::new(92, t0);
    let x = [[16, 17], [18, 19], [16, 17], [20, 21]];
    let (sum, total) = ([22, 23, 24, 25], [26, 27]);
    let (load, add, mul, cmp) = (latency("lsu0.ld.32"), latency("vau.add.f16"), latency("vau.mul.f16"), latency("cmu.clampab.f16"));

    for (p, base, copies) in [(2, 46, OLD), (3, 69, OLD), (0, 92, NEW), (1, 115, NEW)] {
        for k in 0..16 {
            let op = match k {
                0..=2 => "vau.macpz.f16".to_string(),
                15 => format!("vau.macpw.f16 v{}", total[p % 2]),
                _ => "vau.macp.f16".to_string(),
            };
            g.put(&format!("{op} v{} v{k}", x[p][k / 8]), base + k as i64, base + k as i64, copies);
            g.put(&format!("lsu0.swzv8 {}", (k % 8).to_string().repeat(8)), base + k as i64, base + k as i64, copies);
        }
    }
    // which body comes next; the packet of the branch holds nothing else
    let branch = end - 6;
    g.put("peu.pc1c neq", branch, branch, N | L);
    g.put(&format!("bru.bra {name}_n"), branch, branch, N);
    g.put("bru.jmp i24", branch, branch, L | P);
    g.close(branch);
    g.put("cmu.cmz.i32 i22", branch - 1, branch - 1, N);
    g.put("cmu.cmz.i32 i23", branch - 1, branch - 1, L);
    // totals of the running sums are added up in the waiting cycles
    let out = latency("vau.macpw.f16");
    let gather = |g: &mut Grid, p: usize, from: i64, to: i64, copies: u8, made: i64| {
        g.put(&format!("vau.add.f16 v{0} v{0} v{1}", sum[p], total[p % 2]), from.max(made + out), to, copies)
    };
    let done0 = gather(&mut g, 0, branch + 1, end, NEW, 107) - 92 + add;
    let done = [done0, gather(&mut g, 1, 62, 68, OLD, 38) + add, gather(&mut g, 2, 85, 91, OLD, 61) + add, gather(&mut g, 3, 108, 114, OLD, 84) + add];

    // where the next inputs are: two offsets per block, new pixels after the last block of a group
    let a = g.put("lsu.ldi.32 i8 i14", t0, end, NEW);
    let b = g.follow("lsu.ldi.32 i10 i14", a, a + 1, end, NEW);
    g.put("iau.addi i14 i27 0", b + 2, end, L | P);
    let mut last = None;
    let mut pixel = [0; 4];
    for p in 0..4 {
        let at = step(&mut g, &format!("lsu.ldi.32 i{p} i15"), last, t0, end, L | P);
        pixel[p] = g.put(&format!("iau.add i{p} i20 i{p}"), at + load, end, L | P) + 1;
        last = Some(at);
    }
    let mut offset = [a + load, b + load];
    if !bytes {
        offset = [a, b].map(|t| t + load);
        g.put("iau.addi i9 i8 8", offset[0], end, NEW);
        offset[1] = g.put("iau.addi i11 i10 8", offset[1], end, NEW) + 1;
        offset[0] += 1;
    }
    let mut place = [0; 4];
    last = None;
    for (p, ready) in place.iter_mut().enumerate() {
        let i = 4 + p;
        let at = step(&mut g, &format!("lsu.ldi.32 i{i} i29"), last, t0, end, L);
        *ready = g.put(&format!("iau.add i{i} i21 i{i}"), at + load, end, L) + 1;
        last = Some(at);
    }
    g.put("iau.addi i22 i28 0", t0, branch - 2, L | P);
    g.put("iau.subi i22 i22 1", t0, branch - 2, N);
    g.put("iau.subi i23 i23 1", t0, branch - 2, L);

    // weights for the next block: each register is free after its last product and needed again 23 cycles later
    g.put("iau.addi i12 i25 0", t0, 69, L | P);
    if small {
        let mut last = None;
        for k in 0..16 {
            let t = step(&mut g, &format!("lsu.ldi.128.i8.i16 v{k} i12"), last, 70 + k, 92 + k - load - latency("cmu.cpvv.i16.f16"), NEW);
            g.put(&format!("cmu.cpvv.i16.f16 v{k} v{k}"), t + load, 92 + k - latency("cmu.cpvv.i16.f16"), NEW);
            last = Some(t);
        }
    } else {
        // the lower halves of all vectors lie together, then the upper ones: each of the two pointers steps by itself
        g.put("iau.addi i13 i26 0", t0, 69, L | P);
        let mut last = [None; 2];
        for k in 0..16 {
            for (h, half) in ["l", "h"].iter().enumerate() {
                // a unit for each pointer: only so both can step in every cycle
                g.prefer = [Unit::Lsu1, Unit::Lsu0][h];
                last[h] = Some(step(&mut g, &format!("lsu.ldi.64.{half} v{k} i{}", 12 + h), last[h], 70 + k, 92 + k - load, NEW));
            }
        }
        g.prefer = Unit::Lsu1;
    }
    // inputs for the next block: from the last use of the register until 7 cycles before the first
    for (p, j, from, use_at) in [(0, 0, 54, 92), (0, 1, 62, 100), (1, 0, t0, 115), (1, 1, t0, 123), (2, 0, 100, 138), (2, 1, 108, 146), (3, 0, 77, 161), (3, 1, 85, 169)] {
        let (from, to) = (from.max(pixel[p]).max(offset[j]), (use_at - load).min(end));
        let v = x[p][j];
        if bytes {
            g.put(&format!("lsu.ldx.128.u8f.f16 v{v} i{p} i{}", 8 + 2 * j), from, to, NEW);
        } else {
            g.put(&format!("lsu.ldx.64.l v{v} i{p} i{}", 8 + 2 * j), from, to, NEW);
            g.put(&format!("lsu.ldx.64.h v{v} i{p} i{}", 9 + 2 * j), from, to, NEW);
        }
    }
    // the finished pixels: scale, limits, store; then the sum starts again with the bias
    for p in 0..4 {
        let (v, d) = (sum[p], 4 + p);
        let m = g.put(&format!("vau.mul.f16 v{v} v{v} v29"), done[p].max(t0), end, L);
        let c = g.put(&format!("cmu.clampab.f16 v{v} v30 v31"), m + mul, end, L);
        let s = g.put(&format!("lsu.sti.64.l v{v} i{d}"), (c + cmp).max(place[p]), end, L);
        let s = g.follow(&format!("lsu.st.64.h v{v} i{d}"), s, s + 1, end, L);
        g.put(&format!("cmu.cpvv v{v} v28"), s, if p == 0 { branch + 1 - latency("cmu.cpvv") } else { end }, L);
    }

    let mut t = enter(name);
    if let Some(bits) = packed {
        // a new block of outputs is unpacked once, whatever the number of its pieces
        t = t.replace(&format!("{name}_piece:\n"), &format!("{name}_fresh:\n")) + &unpack(name, bits, far) + &format!("{name}_piece:\n");
    }
    // i1: first unit in this piece, i19: piece, i31: block of 8 output channels, i18: units left
    t += &words(&[("i2", 6), ("i15", 4), ("i29", 5), ("i4", 2), ("i5", 3), ("i6", 7), ("i7", 8), ("i8", 10), ("i14", 13), ("i28", 14), ("i10", 15), ("i11", 16), ("i12", 17), ("i13", 18)]);
    if !small {
        t += &words(&[("i26", 12)]);
    }
    t += "iau.sub i23 i2 i1\niau.mini i23 i23 i18\niau.sub i18 i18 i23\n\
";
    t += &if packed.is_some() { own_room("i25") } else { "iau.shli i9 i31 2\niau.add i8 i8 i9\nnop 1\nlsu.ldo.32 i25 i8 0\n".into() };
    t += "iau.mul i6 i6 i19\niau.mul i7 i7 i19\niau.mul i11 i11 i31\niau.mul i12 i12 i31\n\
          iau.shli i0 i1 4\niau.add i15 i15 i0\niau.add i29 i29 i0\niau.add i20 i4 i6\niau.add i21 i5 i7\niau.add i21 i21 i12\n\
          iau.add i10 i10 i11\niau.addi i27 i14 8\niau.subi i28 i28 1\n";
    if !small {
        t += "iau.add i26 i26 i25\n";
    }
    for (v, base, at) in [(28, "i10", 0), (29, "i10", 16), (30, "i13", 0), (31, "i13", 16)] {
        t += &format!("lsu.ldo.64.l v{v} {base} {at}\nlsu.ldo.64.h v{v} {base} {}\n", at + 8);
    }
    t += &sum.map(|v| format!("cmu.cpvv v{v} v28\n")).concat();
    t += &address("i24", &format!("{name}_n"));
    t += &format!("nop 1\ncmu.cmz.i32 i28\npeu.pc1c neq | bru.bra {name}_more\n{}{name}_more:\n", address("i24", &format!("{name}_l")));
    let body = |copy: u8| join_waits(&g.lines(copy, |_| true));
    format!(
        "; convolution, {} input, {} weights: 92 cycles for 4 pixels x 8 outputs x 16 inputs\n{}{}{name}_n:\n{}{name}_l:\n{}{}",
        if bytes { "1-byte" } else { "16-bit" },
        match packed { Some(8) => "1-byte", Some(4) => "4-bit", Some(2) => "2-bit", Some(_) => "1-bit", None if small => "1-byte", None => "16-bit" },
        pack(&t),
        body(2),
        body(0),
        body(1),
        pack(&if packed.is_some() { next_unpacked(name, 9) } else { next_piece(name, 9) }),
    )
}

/// Address of the room this SHAVE unpacks weights into, from the list in word 19 of the record. Uses i8 and i9.
fn own_room(register: &str) -> String {
    format!("lsu.ldo.32 i8 {RECORD} {}\niau.shri.u32 i9 {MINE} 1\niau.add i8 i8 i9\nnop 1\nlsu.ldo.32 {register} i8 0\n", 4 * ROOM_WORD)
}

/// Word of a record with the address of 12 addresses: where every SHAVE unpacks weights.
pub const ROOM_WORD: u32 = 19;

/// Bits that stay of a byte and bits that are added, for weights of 4, 2 and 1 bits. The weight becomes the upper bits of a
/// byte: 4 bits stand for -8..7 times 16, 2 bits for -1, 0, 1 times 64, and 1 bit for +64 or -64.
pub fn unpacked(bits: u32) -> (u8, u8) {
    match bits { 4 => (0xF0, 0), 2 => (0xC0, 0), _ => (0x80, 0x40) }
}

/// Write the weights of one block of 8 outputs (i31) as bytes into the room of this SHAVE. A word holds 32 / `bits` weights;
/// four of them, 8 bits apart, become the four bytes of a word at once: shift, and, or.
/// `far`: the block is copied to the end of the room first, 8 bytes at a time, and unpacked from there: what is written never
/// gets ahead of what is read, because 64 weights are read before they are written.
fn unpack(name: &str, bits: u32, far: bool) -> String {
    let (keep, add) = unpacked(bits);
    let whole = |r: &str, b: u8| format!("lsu.ldil {r} {0}\nlsu.ldih {r} {0}\n", b as u32 * 0x101);
    let mut t = own_room("i3")
        + &words(&[("i2", 10), ("i7", 14)])
        + "iau.shli i0 i31 2\niau.add i2 i2 i0\nnop 1\nlsu.ldo.32 i2 i2 0\n";
    if far {
        // bytes of 16 inputs: 128 in the room, 16 * bits where they come from
        let vectors = 2 * bits;
        t += &format!("iau.muli i0 i7 {}\niau.add i5 i3 i0\niau.addi i6 i5 0\niau.addi i4 i7 0\nnop 1\n{name}_fetch:\n", 128 - 16 * bits);
        t += &(0..vectors).map(|k| format!("lsu.ldi.64.l v{k} i2\n")).collect::<String>();
        t += "iau.subi i4 i4 1\n";
        t += &(0..vectors).map(|k| format!("lsu.sti.64.l v{k} i5\n")).collect::<String>();
        t += &format!("cmu.cmz.i32 i4\npeu.pc1c neq | bru.bra {name}_fetch\niau.addi i2 i6 0\nnop 1\n");
    }
    if bits == 8 {
        return t;
    }
    t += &format!("iau.add i7 i7 i7\n{}{}{name}_unpack:\n", whole("i4", keep), whole("i5", add));
    // 64 weights a turn, half a block of 16 inputs
    let n = 2 * bits;
    t += &(0..n).map(|k| format!("lsu.ldi.32 i{} i2\n", 8 + k)).collect::<String>();
    t += "iau.subi i7 i7 1\n";
    let mut to = 0;
    for k in 0..n {
        for j in 0..8 / bits {
            let r = format!("i{}", 20 + to % 6);
            to += 1;
            let from = if j == 0 { format!("i{}", 8 + k) } else { r.clone() };
            if j > 0 {
                t += &format!("iau.shli {r} i{} {}\n", 8 + k, bits * j);
            }
            t += &format!("iau.and {r} {from} i4\n");
            if add != 0 {
                t += &format!("iau.or {r} {r} i5\n");
            }
            t += &format!("lsu.sti.32 {r} i3\n");
        }
    }
    t + &format!("cmu.cmz.i32 i7\npeu.pc1c neq | bru.bra {name}_unpack\n")
}

/// [`next_piece`] for packed weights: the next block of outputs starts with unpacking.
fn next_unpacked(name: &str, pieces: u32) -> String {
    next_piece(name, pieces).replace(
        &format!("iau.addi i31 i31 1\n{name}_same:"),
        &format!("iau.addi i31 i31 1\ncmu.cmz.i32 i18\npeu.pc1c neq | bru.bra {name}_fresh\n{name}_same:"),
    )
}

/// Kernels that make one vector of 8 channels from 9 vectors of a window, one output pixel after another. `uses`: cycle at
/// which each of the 9 (in v0..v8) is needed. `middle` places the arithmetic and gives the register of the result, the
/// cycle it is ready and the last one in which it may be stored.
/// Windows with fewer rows or columns name one of them twice.
fn pixelwise(name: &str, period: i64, uses: [i64; 9], bytes: bool, constants: &str, middle: impl Fn(&mut Grid) -> (String, i64, i64)) -> String {
    const LOOP: u8 = 2;
    const ALL: u8 = 3;
    let (load, word) = (latency("lsu0.ldx.64.l"), latency("lsu0.ldi.32"));
    let mut g = Grid::new(period, 0);
    // the branch stands alone, its six more cycles end the pass
    let branch = period - 7;
    g.put("peu.pc1c neq", branch, branch, LOOP);
    g.put(&format!("bru.bra {name}_loop"), branch, branch, LOOP);
    g.close(branch);
    g.put("cmu.cmz.i32 i23", branch - 1, branch - 1, LOOP);
    let (result, ready, end) = middle(&mut g);
    g.put("iau.subi i23 i23 1", 0, branch - 2, LOOP);
    // the stores have the narrowest choice of cycles
    let place = g.put("lsu.ldi.32 i24 i29", ready - word - 5, end - 2 - word, ALL);
    let place = g.put("iau.add i25 i21 i24", place + word, (end - 1).min(place + period), ALL) + 1;
    let end = end.min(place - 1 + period);
    if bytes {
        g.put(&format!("lsu.st.64.l {result} i25"), ready.max(place), end, ALL);
    } else {
        let s = g.put(&format!("lsu.sti.64.l {result} i25"), ready.max(place), end - 1, ALL);
        g.follow(&format!("lsu.st.64.h {result} i25"), s, s + 1, end, ALL);
    }
    // rows of the window: i8, i9, i10; columns: i2, i4, i6 and 8 bytes further i3, i5, i7
    let first = uses.iter().map(|u| u - period + 1).min().unwrap_or(0);
    let row0 = g.put("iau.add i8 i20 i14", first - 1, first + 3, ALL);
    let row1 = g.put("iau.add i9 i8 i12", row0 + 1, row0 + 4, ALL);
    let row2 = g.put("iau.add i10 i8 i13", row0 + 1, row0 + 5, ALL);
    g.put("lsu.ldi.32 i14 i15", row0 - period + 1, row0 - word, ALL);
    for (k, u) in uses.iter().enumerate() {
        let (row, made) = [(8, row0), (9, row1), (10, row2)][k / 3];
        for (h, half) in ["l", "h"].iter().enumerate() {
            // not before the last use by the pixel before, and while the row still belongs to this pixel
            let from = (u - period + 1).max(made + 1);
            g.put(&format!("lsu.ldx.64.{half} v{k} i{row} i{}", 2 + 2 * (k % 3) + h), from, (u - load).min(made + period), ALL);
        }
    }

    let mut t = enter(name);
    t += &words(&[("i20", 2), ("i21", 3), ("i15", 4), ("i29", 5), ("i2", 6), ("i6", 7), ("i7", 8), ("i24", 10), ("i25", 11), ("i12", 12), ("i13", 13), ("i4", 14), ("i5", 15), ("i8", 16), ("i9", 17), ("i10", 18)]);
    t += "iau.sub i23 i2 i1\niau.mini i23 i23 i18\niau.sub i18 i18 i23\n\
          iau.mul i6 i6 i19\niau.mul i7 i7 i19\niau.mul i8 i8 i31\niau.mul i9 i9 i31\niau.mul i25 i25 i31\n\
          iau.shli i0 i1 2\niau.add i15 i15 i0\niau.add i29 i29 i0\niau.add i20 i20 i6\niau.add i20 i20 i8\n\
          iau.add i21 i21 i7\niau.add i21 i21 i9\niau.add i24 i24 i25\n\
          iau.addi i6 i5 0\niau.addi i7 i5 8\niau.addi i5 i4 8\nlsu.ldil i2 0\nlsu.ldil i3 8\n";
    t += constants;
    let (low, high) = g.passes();
    let mut code = pack(&t);
    for j in low..high {
        code += &join_waits(&g.lines(0, |p| p <= j));
    }
    code += &format!("{name}_loop:\n{}", join_waits(&g.lines(1, |_| true)));
    code + &pack(&next_piece(name, 9))
}

/// Load a vector from a base register and a distance.
fn load_vector(v: usize, base: &str, at: usize) -> String {
    format!("lsu.ldo.64.l v{v} {base} {at}\nlsu.ldo.64.h v{v} {base} {}\n", at + 8)
}

/// Depthwise convolution, 3x3: every channel has its own 9 weights (v9..v17) and bias (v18); the scale is in them.
fn depthwise() -> String {
    // i24: 9 weights and the bias of these 8 channels, i10: limits, then a vector of ones
    let constants: String = (0..10).map(|k| load_vector(9 + k, "i24", 16 * k)).collect::<String>()
        + &load_vector(30, "i10", 0) + &load_vector(31, "i10", 16) + &load_vector(19, "i10", 32);
    let text = pixelwise("dw9", 17, std::array::from_fn(|k| 1 + k as i64), false, &constants, |g| {
        g.put("vau.macpz.f16 v18 v19", 0, 0, 3);
        for k in 0..9 {
            let op = match k { 0 | 1 => "vau.macpz.f16".into(), 8 => "vau.macpw.f16 v20".to_string(), _ => "vau.macp.f16".into() };
            g.put(&format!("{op} v{k} v{}", 9 + k), 1 + k, 1 + k, 3);
        }
        let made = 9 + latency("vau.macpw.f16");
        let c = g.put("cmu.clampab.f16 v20 v30 v31", made, made + 2, 3);
        // the total of the next pixel goes into the same register
        ("v20".into(), c + latency("cmu.clampab.f16"), 9 + 17)
    });
    format!("; depthwise 3x3: 17 cycles for a pixel of 8 channels\n{text}")
}

/// Largest of up to 9 vectors. `bytes`: the output has 1 byte per value, 0..255 for 0..1.
fn largest(name: &str, bytes: bool) -> String {
    let max = latency("cmu.max.f16");
    // four pairs, two pairs of those, the ninth, the rest; cycles 6 and 7 belong to the end of the loop
    let pairs = [0, 2, 4, 5];
    let text = pixelwise(name, 14, [0, 0, 2, 2, 4, 4, 5, 5, 12], bytes, "", |g| {
        for (k, at) in pairs.into_iter().enumerate() {
            g.put(&format!("cmu.max.f16 v{} v{} v{}", 9 + k, 2 * k, 2 * k + 1), at, at, 3);
        }
        g.put("cmu.max.f16 v14 v11 v12", pairs[3] + max, pairs[3] + max, 3);
        let a = g.put("cmu.max.f16 v13 v9 v10", pairs[1] + max, 12 - max, 3);
        let c = g.put("cmu.max.f16 v15 v13 v8", a + max, 12, 3);
        let e = g.put("cmu.max.f16 v16 v14 v15", c + max, c + max + 6, 3);
        if bytes {
            let f = g.put("cmu.cpvv.f16.u8fs v17 v16", e + max, e + 13, 3);
            return ("v17".into(), f + latency("cmu.cpvv.f16.u8fs"), f + 13);
        }
        ("v16".into(), e + max, e + 13)
    });
    format!("; largest of a window up to 3x3{}: 14 cycles for a pixel of 8 channels\n{text}", if bytes { ", to 1-byte values" } else { "" })
}

/// Average over all pixels, 8 channels at a time; every pixel is 8 cycles.
fn average() -> String {
    let mut g = Grid::new(8, 0);
    g.put("peu.pc1c neq", 1, 1, 2);
    g.put("bru.bra mean_loop", 1, 1, 2);
    g.close(1);
    g.put("cmu.cmz.i32 i23", 0, 0, 2);
    // the test comes first, so the counter starts one lower
    g.put("iau.subi i23 i23 1", 2, 7, 2);
    let at = g.put("lsu.ldo.64.l v0 i4 0", 0, 0, 3);
    g.put("lsu.ldo.64.h v0 i4 8", at, at, 3);
    g.put("iau.add i4 i4 i5", at, at, 3);
    g.put("vau.add.f16 v1 v1 v0", at + latency("lsu0.ldo.64.l"), at + 7, 3);
    // a unit is a block of 8 channels at one output pixel, which is the only one: i31 counts them
    let mut t = String::from("; average over all pixels: 8 cycles for each pixel of 8 channels\n");
    let outer = enter("mean")
        + &words(&[("i4", 2), ("i6", 3), ("i5", 4), ("i7", 5), ("i8", 6), ("i9", 7)])
        // S0, D0, step from pixel to pixel, step from row to row less the pixels in it, pixels in a row, rows
        + "iau.shli i0 i31 4\niau.add i4 i4 i0\niau.add i6 i6 i0\nvau.xor v1 v1 v1\nvau.xor v5 v5 v5\n"
        + "mean_row:\niau.subi i23 i8 1\n";
    let (low, high) = g.passes();
    t += &pack(&outer);
    for j in low..high {
        t += &join_waits(&g.lines(0, |p| p <= j));
    }
    t += &format!("mean_loop:\n{}", join_waits(&g.lines(1, |_| true)));
    // every row has a sum of its own: one sum over thousands of pixels would stop growing. Its last addition takes a moment.
    t += "    nop 2\n";
    // the loop may have gone on to pixels behind the row
    let back = "iau.sub i4 i4 i5\n".repeat((high - low) as usize);
    t += &pack(&(back + "vau.add.f16 v5 v5 v1\nvau.xor v1 v1 v1\niau.add i4 i4 i7\niau.subi i9 i9 1\ncmu.cmz.i32 i9\npeu.pc1c neq | bru.bra mean_row\n"
        + &words(&[("i10", 8)]) + &load_vector(2, "i10", 0) + &load_vector(3, "i10", 16) + &load_vector(4, "i10", 32)
        + "vau.mul.f16 v1 v5 v4\ncmu.clampab.f16 v1 v2 v3\nlsu.sti.64.l v1 i6\nlsu.st.64.h v1 i6\n\
           iau.addi i31 i31 1\niau.subi i18 i18 1\ncmu.cmz.i32 i18\npeu.pc1c neq | bru.bra mean_piece\nmean_done:\n" + &leave()));
    t
}

/// Zeros for the border around a tensor: runs of vectors of 16 bytes.
fn fill() -> String {
    // words: address, step from run to run, vectors in a run
    String::from("; zeros: runs of 16-byte vectors, 8 cycles each\n")
        + &pack(&(enter("fill") + &words(&[("i4", 2), ("i5", 3), ("i6", 4)])
            + "iau.mul i0 i5 i1\niau.add i4 i4 i0\nvau.xor v0 v0 v0\nfill_run:\niau.addi i2 i4 0\niau.addi i3 i6 0\n"))
        + "fill_loop:\n    iau.subi i3 i3 1\n    cmu.cmz.i32 i3\n    peu.pc1c neq | bru.bra fill_loop\n    lsu0.sti.64.l v0 i2\n    lsu0.sti.64.l v0 i2\n    nop 4\n"
        + &pack(&(String::from("iau.add i4 i4 i5\niau.subi i18 i18 1\ncmu.cmz.i32 i18\npeu.pc1c neq | bru.bra fill_run\nfill_done:\n") + &leave()))
}

/// All programs, in the order in which they lie in memory.
pub fn all() -> Vec<(&'static str, String)> {
    vec![
        ("driver", driver()),
        ("conv_hh", conv("conv_hh", false, false, None, false)),
        ("conv_hb", conv("conv_hb", false, true, None, false)),
        ("conv_bh", conv("conv_bh", true, false, None, false)),
        ("conv_bb", conv("conv_bb", true, true, None, false)),
        ("dw9", depthwise()),
        ("max9", largest("max9", false)),
        ("max9b", largest("max9b", true)),
        ("mean", average()),
        ("fill", fill()),
        ("conv_h4", conv("conv_h4", false, true, Some(4), false)),
        ("conv_h2", conv("conv_h2", false, true, Some(2), false)),
        ("conv_h1", conv("conv_h1", false, true, Some(1), false)),
        ("conv_b4", conv("conv_b4", true, true, Some(4), false)),
        ("conv_b2", conv("conv_b2", true, true, Some(2), false)),
        ("conv_b1", conv("conv_b1", true, true, Some(1), false)),
        ("conv_h8f", conv("conv_h8f", false, true, Some(8), true)),
        ("conv_h4f", conv("conv_h4f", false, true, Some(4), true)),
        ("conv_h2f", conv("conv_h2f", false, true, Some(2), true)),
        ("conv_h1f", conv("conv_h1f", false, true, Some(1), true)),
        ("conv_b8f", conv("conv_b8f", true, true, Some(8), true)),
        ("conv_b4f", conv("conv_b4f", true, true, Some(4), true)),
        ("conv_b2f", conv("conv_b2f", true, true, Some(2), true)),
        ("conv_b1f", conv("conv_b1f", true, true, Some(1), true)),
    ]
}

/// The programs a network needs. Every SHAVE has a copy in its own slice: that is how SHAVEs are known to run their code,
/// and 12 of them would wait for each other at a single one. The copies of SHAVEs 1 and 2, 3 and 4 and so on have the
/// memory of both slices between them, so that it is in as few pieces as possible.
pub struct Code {
    text: String,
    labels: HashMap<String, u32>,
    /// Bytes of a copy, a multiple of 16.
    pub size: u32,
}

impl Code {
    fn new(text: String) -> R<Code> {
        let p = assemble(&text, CMX)?;
        Ok(Code { text, labels: p.labels.into_iter().map(|(name, at)| (name, at - CMX)).collect(), size: (p.bytes.len() as u32).next_multiple_of(16) })
    }

    /// Distance of a label from the beginning of the copy it is in.
    pub fn label(&self, name: &str) -> R<u32> {
        self.labels.get(name).copied().ok_or(format!("no label {name}"))
    }

    /// Where the copy of a SHAVE begins: at the end of the slice, or at its start if the number is odd.
    pub fn base(&self, shave: usize) -> u32 {
        let slice = CMX + SLICE * shave as u32;
        if shave % 2 == 0 { slice + SLICE - self.size } else { slice }
    }

    pub fn copies(&self) -> R<Vec<(u32, Vec<u8>)>> {
        (0..SHAVES).map(|n| Ok((self.base(n), assemble(&self.text, self.base(n))?.bytes))).collect()
    }

    /// The memory of the 12 slices without the copies: first address, end.
    pub fn free(&self) -> Vec<(u32, u32)> {
        let mut from = CMX;
        let mut out: Vec<(u32, u32)> = (0..SHAVES).map(|n| (std::mem::replace(&mut from, self.base(n) + self.size), self.base(n))).collect();
        out.push((from, CMX + SHAVES as u32 * SLICE));
        out.retain(|r| r.1 > r.0);
        out
    }
}

/// All programs, and every selection of them that was asked for.
pub struct Programs {
    all: Vec<(&'static str, String)>,
    known: Mutex<HashMap<BTreeSet<String>, Arc<Code>>>,
}

impl Default for Programs {
    fn default() -> Self {
        Programs { all: all(), known: Mutex::default() }
    }
}

impl Programs {
    /// The driver and the kernels with these names; other names (parts of the driver) are left out.
    pub fn code(&self, names: &BTreeSet<String>) -> R<Arc<Code>> {
        let mut known = self.known.lock().map_err(|_| "a thread failed")?;
        if let Some(c) = known.get(names) {
            return Ok(c.clone());
        }
        let text = self.all.iter().filter(|(n, _)| *n == "driver" || names.contains(*n)).map(|k| k.1.as_str()).collect();
        let c = Arc::new(Code::new(text)?);
        known.insert(names.clone(), c.clone());
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files the Blood tools read are what this generator makes.
    #[test]
    fn saved_programs_are_these() {
        for (k, (name, text)) in all().into_iter().enumerate() {
            let p = format!("{}/../../kernels/{k:02}-{name}.shv", env!("CARGO_MANIFEST_DIR"));
            assert!(std::fs::read_to_string(&p).unwrap() == text, "{p} is old: cargo run --example kernels");
        }
    }

    #[test]
    fn copies_leave_long_pieces() {
        let c = Programs::default().code(&["mean".to_string()].into()).unwrap();
        assert_eq!((c.label("stop"), c.size % 16), (Ok(0), 0));
        let free = c.free();
        assert_eq!(free.len(), 7);
        assert_eq!((free[0], free[1].1 - free[1].0), ((CMX, CMX + SLICE - c.size), 2 * SLICE - 2 * c.size));
        for (n, (at, b)) in c.copies().unwrap().into_iter().enumerate() {
            assert_eq!((at, at & 15, (at - CMX) / SLICE, (at + b.len() as u32 - 1 - CMX) / SLICE), (c.base(n), 0, n as u32, n as u32));
            assert!(free.iter().all(|f| at + b.len() as u32 <= f.0 || f.1 <= at));
        }
    }

    #[test]
    fn all_programs_assemble() {
        for (name, text) in all() {
            let whole = if name == "driver" { text } else { driver() + &text };
            let p = shave_asm::asm::assemble(&whole, 0x7000_0000).unwrap_or_else(|e| panic!("{name}: {e}"));
            println!("{name}: {} bytes", p.bytes.len());
        }
    }
}
