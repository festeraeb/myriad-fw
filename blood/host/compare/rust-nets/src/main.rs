//! What the parts of `look` in the Rust tree make of random input. compare/nets.blood does the same with the Blood ones.
//!   rust-nets scale | found | facts | ppm    random pictures scaled, random answers read, networks with odd facts in their
//!                                         text, streams of pictures with faults
//!   rust-nets corners | join              corners cut out of random pictures, random looks at one picture put together
//!   rust-nets files FILE..                what is in the file of a network, or why it is refused
//!   rust-nets words NETWORK               the same when a word before its programs is another one, for every such word
//!   rust-nets time < PICTURES.ppm         milliseconds for reading and for scaling a picture
//! And it makes files for both tools:
//!   rust-nets damage NETWORK FOLDER N     N damaged copies, FOLDER/000 and on
//!   rust-nets boxes FILE BAR FIT..        a network of random weights, 16 things with odd names and boxes around them
//!   rust-nets odd NETWORK FOLDER          the network with something odd: colours that no picture has, rows in one place, an
//!                                         answer that is no number, an answer of one number
//!   rust-nets note NETWORK TO KEY TEXT     the network with one fact more, for example parts 0.6
//!   rust-nets things W H                   a picture with red and blue things of many sizes, as PPM
//!   rust-nets noise N BYTES                N times so many random bytes, for `raw`
//!   rust-nets tiny FOLDER                 a small network and pictures for `blood test`

mod random;
mod tiny;

use shave12::look::Eye;
use shave_ctl::next_random;
use shave_nn::found::Found;
use shave_nn::image::{Image, Port};
use shave_nn::net::Shape;
use shave_nn::picture::{Fit, Picture};
use shave_nn::plan::View;
use std::io::{self, BufWriter, Write};
use std::time::Instant;

/// Random numbers, the same in both languages.
struct Dice(u32);

impl Dice {
    fn word(&mut self) -> u32 {
        self.0 = next_random(self.0);
        self.0
    }
    /// 0 to `sides` - 1.
    fn roll(&mut self, sides: usize) -> usize {
        self.word() as usize % sides
    }
}

/// The first pictures have these sizes.
const SIZES: [(usize, usize); 6] = [(1, 1), (2000, 1500), (1, 1500), (2000, 1), (1920, 1080), (224, 224)];

/// Noise, or (`few`) only black and white: then many sums end exactly in a half.
fn pixels(d: &mut Dice, count: usize, few: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(count + 4);
    while out.len() < count {
        out.extend(d.word().to_le_bytes().map(|b| if !few { b } else if b < 128 { 0 } else { 255 }));
    }
    out.truncate(count);
    out
}

fn scale(o: &mut impl Write) -> io::Result<()> {
    let mut d = Dice(0x5CA1_E000);
    for n in 0..200 {
        let to = Shape { c: 1 + 2 * d.roll(2), h: 1 + d.roll(240), w: 1 + d.roll(320) };
        let (mut w, mut h) = (1 + d.roll(2000), 1 + d.roll(1500));
        if n < SIZES.len() {
            (w, h) = SIZES[n];
        } else if n % 4 == 3 {
            // a whole number of old pixels for a new one
            (w, h) = ((to.w * (1 + d.roll(5))).min(2000), (to.h * (1 + d.roll(5))).min(1500));
        }
        let few = d.roll(3) == 0;
        let p = Picture { w, h, rgb: pixels(&mut d, 3 * w * h, few) };
        let (grey, share) = (d.roll(256) as u8, [1.0, 0.875, 0.5, 0.1 + d.roll(900) as f32 / 1000.0][d.roll(4)]);
        for (name, how) in [("bars", Fit::Bars(grey)), ("stretch", Fit::Stretch), ("crop", Fit::Crop(share))] {
            let (bytes, place) = p.fit(to, how);
            write!(o, "{n} {w}x{h} {}x{}x{} {name}", to.c, to.h, to.w)?;
            for _ in 0..3 {
                let area = std::array::from_fn(|_| d.roll(4000) as f32 / 10.0 - 40.0);
                place.back(area).iter().try_for_each(|x| write!(o, " {:08x}", x.to_bits()))?;
            }
            writeln!(o)?;
            o.write_all(&bytes)?;
        }
    }
    Ok(())
}

const NAMES: [&str; 6] = ["person", "traffic light", "a \"cat\", or two", "G\u{fc}rteltier \\ \u{1f43e}", "tab\there", "100% 'dog'"];
const BARS: [&str; 8] = ["0.5", "0.3", "0.9", "0", "1", "-1", "5e-1", "0.7310586"];
const UNITS: [&str; 4] = ["8", "16", "0.5", "1e3"];
const SHARES: [&str; 5] = ["0.5", "0", "1", "0.25", "-1"];
const ODD: [u32; 12] = [
    0x7FC0_0000, 0xFFC0_0000, 0x7F80_0001, 0xFFFF_FFFF, 0x7F80_0000, 0xFF80_0000, 0, 0x8000_0000, 1, 0x7F7F_FFFF, 0xFF7F_FFFF, 0x4330_0000,
];

/// A network of which only the text and the sizes count.
fn made_up(out: Shape, notes: Vec<(String, String)>) -> Image {
    let port = |shape| Port { view: View { at: 0, pixel: 0, row: 0, bytes: false }, shape, factor: 1.0, memory: (0, 0) };
    let input = port(Shape { c: 3, h: 96, w: 128 });
    Image { parts: vec![], input, output: port(out), code: [0; 12], start: 0, next: 0, stop: 0, flags: 0, list: 0, end: 0, steps: vec![], notes }
}

/// Mostly small numbers in steps (so that some are equal), now and then an odd one.
fn answer(d: &mut Dice, count: usize) -> Vec<f32> {
    let (odd, step) = (d.roll(3) == 0, [2.0, 16.0, 1000.0][d.roll(3)]);
    (0..count).map(|_| if odd && d.roll(9) == 0 { f32::from_bits(ODD[d.roll(ODD.len())]) } else { (d.roll(12 * step as usize) as f32 - 7.0 * step) / step }).collect()
}

fn found(o: &mut impl Write) -> io::Result<()> {
    let mut d = Dice(0xF00D_0000);
    for n in 0..1000 {
        let (classes, boxes) = (1 + d.roll(NAMES.len()), d.roll(4) != 0);
        let mut notes: Vec<(&str, String)> = NAMES[..classes].iter().map(|c| ("class", c.to_string())).collect();
        // without boxes the names count only when there is one for every number
        let mut out = Shape { c: classes, h: 1, w: 1 + d.roll(2) };
        if boxes {
            out = Shape { c: classes + 4, h: 1 + d.roll(9), w: 1 + d.roll(9) };
            notes.extend((0..classes).map(|_| ("bar", BARS[d.roll(BARS.len())].to_string())));
            notes.push(("stride", UNITS[d.roll(2)].to_string()));
            notes.push(("box", format!("{} {}", ["exp", "relu"][d.roll(2)], UNITS[d.roll(UNITS.len())])));
            notes.push(("overlap", SHARES[d.roll(SHARES.len())].to_string()));
        }
        let eye = Eye::new(made_up(out, notes.into_iter().map(|(k, v)| (k.to_string(), v)).collect())).unwrap();
        let found = eye.reader.read(&answer(&mut d, out.count()));
        write!(o, "{n} {}", eye.list(&found))?;
        for f in &found {
            write!(o, " {} {:08x}", f.class, f.score.to_bits())?;
            f.area.iter().flatten().try_for_each(|x| write!(o, " {:08x}", x.to_bits()))?;
        }
        writeln!(o)?;
    }
    Ok(())
}

/// Numbers as somebody might write them into the text of a network.
const TEXTS: [&str; 40] = [
    "0.5", "1", "16", "0", "-0", "5.", ".5", "1e1", "1E1", "+1", "1e400", "-1e400", "1e-50", "inf", "-inf", "Infinity", "INF", "nan", "NaN", "-nan",
    "1_0", "0x10", " 1", "1 ", "", "1f", "1.5.2", "\u{663}", "114", "+114", "256", "-1", "0.1", "1.0", "1.0000001", "0.0999999", "00.5", "1e", ".", "+",
];
/// The key of a fact, and what may stand before the number.
const FACTS: [(&str, &[&str]); 5] = [("fit", &["bars ", "crop ", "stretch", "stretch ", ""]), ("box", &["exp ", "relu ", "exp", "sqrt "]), ("stride", &[""]), ("overlap", &[""]), ("parts", &[""])];

fn facts(o: &mut impl Write) -> io::Result<()> {
    let mut d = Dice(0xFAC7_5000);
    for n in 0..3000 {
        // most numbers are good ones: one bad fact is enough to refuse the network
        let mut text = |before: &str| format!("{before}{}", TEXTS[if d.roll(4) != 0 { d.roll(3) } else { d.roll(TEXTS.len()) }]);
        let mut notes = vec![("class", "cat".to_string()), ("bar", text(""))];
        let mut more: Vec<_> = FACTS.iter().map(|(key, before)| before.iter().map(|b| (*key, text(b))).collect::<Vec<_>>()).collect();
        for list in &mut more {
            if d.roll(12) != 0 {
                notes.push(list.swap_remove(d.roll(list.len())));
            }
        }
        let out = Shape { c: 4 + d.roll(9).min(1), h: 1, w: 1 };
        write!(o, "{n} ")?;
        match Eye::new(made_up(out, notes.into_iter().map(|(k, v)| (k.to_string(), v)).collect())) {
            Err(e) => writeln!(o, "{e}")?,
            Ok(eye) => writeln!(o, "{}", eye.list(&eye.reader.read(&[0.0, 0.5, 0.25, 0.75, 1.0][..out.c])))?,
        }
    }
    Ok(())
}

/// Small pictures, and what is in their corners.
fn corners(o: &mut impl Write) -> io::Result<()> {
    let mut d = Dice(0xC042_0000);
    for n in 0..2000 {
        let (w, h) = (1 + d.roll(if n % 2 == 0 { 9 } else { 300 }), 1 + d.roll(if n % 3 == 0 { 9 } else { 200 }));
        let share = (100 + d.roll(900)) as f64 / 1000.0;
        let p = Picture { w, h, rgb: pixels(&mut d, 3 * w * h, false) };
        write!(o, "{n} {w}x{h}")?;
        for (c, at) in p.corners(share) {
            write!(o, " {}x{} {:08x} {:08x} {:08x}", c.w, c.h, at[0].to_bits(), at[1].to_bits(), crc(&c.rgb))?;
        }
        writeln!(o)?;
    }
    Ok(())
}

/// Several looks at one picture, put together. Few places and few scores: many boxes lie on each other, many are equally sure.
fn join(o: &mut impl Write) -> io::Result<()> {
    let mut d = Dice(0x4014_0000);
    for n in 0..3000 {
        let mut notes: Vec<(&str, &str)> = NAMES[..3].iter().map(|c| ("class", *c)).collect();
        notes.extend([("bar", "0"), ("bar", "0"), ("bar", "0"), ("stride", "8"), ("box", "exp 8"), ("overlap", SHARES[d.roll(SHARES.len())])]);
        let notes = notes.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let eye = Eye::new(made_up(Shape { c: 7, h: 1, w: 1 }, notes)).unwrap();
        let mut looks = vec![];
        for _ in 0..d.roll(30) {
            let (class, score) = (d.roll(3), d.roll(12) as f32 / 12.0);
            let mut area: [f32; 4] = std::array::from_fn(|_| d.roll(8) as f32 * 10.5);
            // now and then a box that is turned round, or one that is no box
            if d.roll(9) != 0 {
                (0..2).for_each(|k| area[k + 2] += area[k]);
            }
            if d.roll(40) == 0 {
                let side = d.roll(4);
                area[side] = f32::from_bits(ODD[d.roll(ODD.len())]);
            }
            looks.push((Found { class, score, area: Some(area) }, d.roll(2) == 0));
        }
        write!(o, "{n}")?;
        for f in eye.reader.join(looks) {
            write!(o, " {} {:08x}", f.class, f.score.to_bits())?;
            f.area.iter().flatten().try_for_each(|x| write!(o, " {:08x}", x.to_bits()))?;
        }
        writeln!(o)?;
    }
    Ok(())
}

/// Words for the first lines of a PPM picture, most of them wrong.
const WORDS: [&[u8]; 24] = [
    b"1", b"2", b"3", b"7", b"255", b"+5", b"007", b"0", b"20001", b"20000", b"99999999", b"100000000", b"-1", b"1e1", b"5a", b"#x\n4", b"4#x", b"P6",
    b"P5", b"\xC3\xBC", b"65535", b"\x0B", b"\x0C6", b"0x10",
];

/// Some pictures one behind the other.
fn stream(d: &mut Dice) -> Vec<u8> {
    let mut out = vec![];
    for _ in 0..d.roll(4) {
        let (w, h) = (1 + d.roll(9), 1 + d.roll(9));
        let space = [" ", "\n", "\t\r\n", " # a remark 5\n"];
        let words = [b"P6".to_vec(), w.to_string().into(), h.to_string().into(), b"255".to_vec()];
        for (k, word) in words.iter().enumerate() {
            let odd = d.roll(60) == 0;
            out.extend(if odd { WORDS[d.roll(WORDS.len())] } else { word });
            out.extend(if k < 3 { space[d.roll(4)] } else { "\n" }.bytes());
        }
        out.extend(pixels(d, 3 * w * h, false));
    }
    match d.roll(5) {
        0 if !out.is_empty() => out.truncate(d.roll(out.len())),
        1 if !out.is_empty() => {
            let at = d.roll(out.len());
            out[at] = d.word() as u8;
        }
        2 => out.push(d.word() as u8),
        _ => {}
    }
    out
}

fn ppm(o: &mut impl Write) -> io::Result<()> {
    let mut d = Dice(0x9900_0000);
    for n in 0..5000 {
        let bytes = stream(&mut d);
        let mut from = &bytes[..];
        write!(o, "{n}")?;
        loop {
            match Picture::read(&mut from) {
                Ok(Some(p)) => write!(o, " {}x{} {:08x}", p.w, p.h, crc(&p.rgb))?,
                Ok(None) => break writeln!(o, " end")?,
                Err(e) => break writeln!(o, " {e}")?,
            }
        }
    }
    Ok(())
}

/// Not compared: how long it takes.
fn time(o: &mut impl Write) -> io::Result<()> {
    let (mut from, to) = (io::stdin().lock(), Shape { c: 3, h: 96, w: 96 });
    let (mut n, mut read, mut fit, mut sum) = (0, 0.0, 0.0, 0);
    loop {
        let t = Instant::now();
        let Some(p) = Picture::read(&mut from).unwrap() else { break };
        read += t.elapsed().as_secs_f64();
        let t = Instant::now();
        sum += p.fit(to, Fit::Stretch).0[0] as usize;
        fit += t.elapsed().as_secs_f64();
        n += 1;
    }
    writeln!(o, "{n} pictures ({sum}): reading {:.2} ms, scaling {:.2} ms", 1e3 * read / n as f64, 1e3 * fit / n as f64)
}

fn crc(b: &[u8]) -> u32 {
    !b.iter().fold(u32::MAX, |c, &x| (0..8).fold(c ^ x as u32, |c, _| c >> 1 ^ 0xEDB8_8320 * (c & 1)))
}

/// Where the monitor begins in the two memory layouts, and the end of the chip's memory.
const ENDS: [u32; 3] = [0x7018_0000, 0x701F_4000, 0x7020_0000];

/// Values of a tensor that no file of a real network has: nobody needs to make them.
const MANY: usize = 1 << 21;

fn port(o: &mut impl Write, p: &Port) -> io::Result<()> {
    let (v, s) = (p.view, p.shape);
    write!(o, " [{:x} {} {} {} {}x{}x{} {:08x} {:x} {}]", v.at, v.pixel, v.row, v.bytes, s.c, s.h, s.w, p.factor.to_bits(), p.memory.0, p.memory.1)
}

fn network(o: &mut impl Write, i: &Image) -> io::Result<()> {
    write!(o, "{} parts", i.parts.len())?;
    i.parts.iter().try_for_each(|(at, b)| write!(o, " {at:x} {} {:08x}", b.len(), crc(b)))?;
    port(o, &i.input)?;
    port(o, &i.output)?;
    i.code.iter().chain([&i.start, &i.next, &i.stop, &i.flags, &i.list]).try_for_each(|w| write!(o, " {w:x}"))?;
    write!(o, " {} stops, {} notes, end {:x};", i.steps.len(), i.notes.len(), i.end)?;
    for end in ENDS {
        write!(o, " {}", i.check(end).err().unwrap_or("fits".into()))?;
    }
    match Eye::new(i.clone()) {
        Err(e) => write!(o, " {e}")?,
        Ok(eye) => write!(o, " {} classes", eye.reader.classes.len())?,
    }
    if i.input.shape.count() <= MANY {
        let p: Vec<u8> = (0..i.input.shape.count()).map(|k| (k * 7 >> 3) as u8).collect();
        match i.input.picture(&p) {
            Ok((_, b)) => write!(o, " picture {:08x}", crc(&b))?,
            Err(e) => write!(o, " {e}")?,
        }
    }
    if i.output.shape.count() <= MANY {
        let b: Vec<u8> = (0..i.output.span()).map(|k| (k * 5 >> 2) as u8).collect();
        let y: Vec<u8> = i.output.values(&b).iter().flat_map(|x| x.to_bits().to_le_bytes()).collect();
        write!(o, " values {:08x}", crc(&y))?;
    }
    Ok(())
}

fn files(o: &mut impl Write, names: &[String]) -> io::Result<()> {
    for name in names {
        write!(o, "{name} ")?;
        match Image::from_bytes(&std::fs::read(name)?) {
            Ok(i) => network(o, &i)?,
            Err(e) => write!(o, "{e}")?,
        }
        writeln!(o)?;
    }
    Ok(())
}

fn set_word(b: &mut [u8], k: usize, value: u32) {
    b[4 * k..4 * k + 4].copy_from_slice(&value.to_le_bytes());
}

fn make_sum_right(b: &mut [u8]) {
    let end = b.len() - 4;
    let sum = crc(&b[..end]).to_le_bytes();
    b[end..].copy_from_slice(&sum);
}

/// Words before the programs of a network: its 43 of head, address and size of every part, the work of every stop.
fn head(b: &[u8]) -> usize {
    let word = |k: usize| u32::from_le_bytes(b[4 * k..4 * k + 4].try_into().unwrap()) as usize;
    43 + 2 * word(40) + 2 * word(41)
}

fn words(o: &mut impl Write, name: &str) -> io::Result<()> {
    let whole = std::fs::read(name)?;
    for k in 0..head(&whole) {
        for new in BAD {
            let mut b = whole.clone();
            set_word(&mut b, k, new);
            make_sum_right(&mut b);
            write!(o, "word {k} is {new:x}: ")?;
            match Image::from_bytes(&b) {
                Ok(i) => network(o, &i)?,
                Err(e) => write!(o, "{e}")?,
            }
            writeln!(o)?;
        }
    }
    Ok(())
}

/// Values a word of the head is replaced by.
const BAD: [u32; 14] = [0, 1, 3, 16, 251, 0xFFFF, 0x1_0000, 0x1_0001, 0x7000_0000, 0x701F_FFFC, 0x7020_0000, 0x7FFF_FFF0, 0x8000_0000, 0xFFFF_FFFF];

/// One damage: the end cut off, one bit, random bytes, or a word of the head.
fn damaged(b: &mut Vec<u8>, kind: usize, d: &mut Dice) {
    let word = |k: usize| u32::from_le_bytes(b[4 * k..4 * k + 4].try_into().unwrap()) as usize;
    let (head, text) = (4 * head(b), word(42));
    // the programs and weights are most of the file, but what stands before and behind them matters more here
    let at = [d.roll(b.len()), d.roll(head), d.roll(head), b.len() - 4 - 1 - d.roll(text)][d.roll(4)];
    match kind {
        0 => b.truncate([d.roll(b.len()), at][d.roll(2)]),
        1 => b[at] ^= 1 << d.roll(8),
        2 => (0..1 + d.roll(8)).for_each(|k| if at + k < b.len() { b[at + k] = d.word() as u8 }),
        _ => {
            let k = d.roll(head / 4);
            let new = if d.roll(2) == 0 { BAD[d.roll(BAD.len())] } else { (word(k) as u32).wrapping_add([1, 4, 16, 512, u32::MAX, 0x1_0000][d.roll(6)]) };
            set_word(b, k, new);
        }
    }
}

fn damage(network: &str, folder: &str, count: usize) -> io::Result<()> {
    let (whole, mut d) = (std::fs::read(network)?, Dice(0xDA3A_6E00));
    for n in 0..count {
        let mut b = whole.clone();
        damaged(&mut b, n % 4, &mut d);
        // two of three get a checksum that is right
        if n % 3 != 0 && b.len() > 4 {
            make_sum_right(&mut b);
        }
        std::fs::write(format!("{folder}/{n:03}"), b)?;
    }
    Ok(())
}

/// The first channels of the answer are the scores of things, the last four the sides of the box.
fn boxes(to: &str, bar: &str, fit: &str) -> io::Result<()> {
    let mut i = random::network();
    let things = i.output.shape.c - 4;
    let mut add = |key: &str, text: &str| i.notes.push((key.into(), text.into()));
    (0..things).for_each(|k| add("class", NAMES.get(k).unwrap_or(&format!("thing {k}").as_str())));
    (0..things).for_each(|_| add("bar", bar));
    [("stride", "8"), ("box", "exp 8"), ("overlap", "0.5"), ("fit", fit)].iter().for_each(|(k, t)| add(k, t));
    std::fs::write(to, i.to_bytes())
}

fn odd(network: &str, folder: &str) -> io::Result<()> {
    let whole = Image::from_bytes(&std::fs::read(network)?).expect(network);
    let write = |name: &str, i: &Image| std::fs::write(format!("{folder}/{name}.shvn"), i.to_bytes());
    let mut i = whole.clone();
    i.input.shape.c = 2;
    write("two-colours", &i)?;
    // 65536 rows of them fit, and a picture for them does not
    let mut i = whole.clone();
    (i.input.view.row, i.input.view.pixel) = (0, 1);
    i.input.shape = Shape { c: 1, h: 1 << 16, w: (i.input.memory.1 / 2) as usize };
    write("rows-in-one-place", &i)?;
    // one row as wide as a row can be: a high picture must not be kept in that width
    let mut i = whole.clone();
    let from = i.input.memory.0;
    i.input.memory.1 = i.end - from;
    let w = (i.input.memory.1 as usize).min(1 << 16);
    i.input.view = View { at: from, pixel: 1, row: w as u32, ..i.input.view };
    i.input.shape = Shape { c: 1, h: 1, w };
    write("wide", &i)?;
    // the true values are too large for a float
    let mut i = whole.clone();
    i.output.factor = f32::MIN_POSITIVE;
    write("no-answer", &i)?;
    let mut i = whole;
    i.output.shape.c = 1;
    i.notes.retain(|n| n.0 != "class");
    i.notes.push(("class".into(), "zero, or \"0\"".into()));
    write("one-number", &i)
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let list: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut o = BufWriter::new(io::stdout().lock());
    match list[..] {
        ["scale"] => scale(&mut o)?,
        ["found"] => found(&mut o)?,
        ["facts"] => facts(&mut o)?,
        ["ppm"] => ppm(&mut o)?,
        ["corners"] => corners(&mut o)?,
        ["join"] => join(&mut o)?,
        ["note", network, to, key, text] => {
            let mut i = Image::from_bytes(&std::fs::read(network)?).expect(network);
            i.notes.push((key.into(), text.into()));
            std::fs::write(to, i.to_bytes())?
        }
        ["things", w, h] => o.write_all(&tiny::things(w.parse().expect(w), h.parse().expect(h)))?,
        ["files", ..] => files(&mut o, &args[1..])?,
        ["time"] => time(&mut o)?,
        ["words", network] => words(&mut o, network)?,
        ["odd", network, folder] => odd(network, folder)?,
        ["noise", n, bytes] => {
            let count = n.parse::<usize>().expect(n) * bytes.parse::<usize>().expect(bytes);
            o.write_all(&pixels(&mut Dice(0x4A30_0001), count, false))?
        }
        ["zeros", object, to, size, align] => {
            // section 1 becomes one of so many zeros, which begins at a multiple of `align`
            let mut b = std::fs::read(object)?;
            let table = u32::from_le_bytes(b[32..36].try_into().expect("4 bytes")) as usize;
            for (k, v) in [(1, 8), (2, 2), (5, size.parse::<u32>().expect(size)), (8, align.parse().expect(align))] {
                b[table + 40 + 4 * k..][..4].copy_from_slice(&v.to_le_bytes());
            }
            std::fs::write(to, b)?
        }
        ["tiny", folder] => tiny::write(folder)?,
        ["damage", network, folder, n] => damage(network, folder, n.parse().expect(n))?,
        ["boxes", to, bar, ref fit @ ..] => boxes(to, bar, &fit.join(" "))?,
        _ => panic!("see the head of main.rs"),
    }
    o.flush()
}
