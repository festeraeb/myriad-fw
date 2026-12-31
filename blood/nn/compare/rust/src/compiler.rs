//! The Rust side of compiler.sh: compiles networks nobody thought of and prints a checksum of every file, or why there is
//! none. `compare/compiler.blood` makes the same networks and prints the same. The modules of the compiler are taken in as
//! files, not as a crate, because the option `room` (little memory) is only open inside it.
#![allow(dead_code)]
macro_rules! modules { ($($name:ident $path:literal)*) => { $(#[path = $path] mod $name;)* } }
modules! {
    compile "../../../../../crates/shave-nn/src/compile.rs"
    image "../../../../../crates/shave-nn/src/image.rs"
    kernels "../../../../../crates/shave-nn/src/kernels.rs"
    net "../../../../../crates/shave-nn/src/net.rs"
    onnx "../../../../../crates/shave-nn/src/onnx.rs"
    plan "../../../../../crates/shave-nn/src/plan.rs"
    run "../../../../../crates/shave-nn/src/run.rs"
    strips "../../../../../crates/shave-nn/src/strips.rs"
}
use compile::{compile, Options, Ranges};
use image::Image;
use net::{Layer, Net, Op, Shape, Window};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Random numbers, the same in every run; those of the tests in plan.rs.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Between -1 and 1.
    fn float(&mut self) -> f32 {
        (self.next() % 20001) as f32 / 10000.0 - 1.0
    }
    fn pick(&mut self, from: usize, to: usize) -> usize {
        from + (self.next() >> 8) as usize % (to - from + 1)
    }
    fn of(&mut self, list: &[usize]) -> usize {
        list[self.pick(0, list.len() - 1)]
    }
}

/// Adds a layer behind tensor `inputs[0]` with `c` channels; nothing if its window is too large. Gives the new tensor.
fn add(net: &mut Net, op: Op, inputs: &[usize], c: usize) -> Option<usize> {
    let s = net.tensors[inputs[0]].1;
    let out = match &op {
        Op::Conv { win, .. } | Op::MaxPool(win) | Op::AvgPool(win) => win.over(s, c).ok()?,
        Op::Concat => Shape { c, ..s },
    };
    let k = net.layers.len();
    net.tensors.push((format!("tensor {k}"), out));
    net.output = net.tensors.len() - 1;
    net.layers.push(Layer { name: format!("layer{k}"), op, inputs: inputs.to_vec(), output: net.output });
    Some(net.output)
}

fn conv(r: &mut Random, s: Shape, outs: usize, win: Window, depthwise: bool, relu: bool) -> Op {
    let ins = if depthwise { 1 } else { s.c };
    let n = ins * win.kh * win.kw;
    let weights = (0..outs * n).map(|_| r.float() * 1.7 / (n as f32).sqrt()).collect();
    let bias = (0..outs).map(|_| r.float() * 0.2).collect();
    Op::Conv { win, depthwise, weights, bias, lo: if relu { 0.0 } else { f32::NEG_INFINITY }, hi: if relu && r.pick(0, 3) == 0 { 6.0 } else { f32::INFINITY } }
}

/// Up to 8 layers of all kinds behind a small picture. `wild`: also wide and flat pictures, borders larger than the window,
/// branches, any number of channels, and layers the compiler refuses.
fn network(r: &mut Random, wild: bool) -> Net {
    let mut net = Net::default();
    let picture = if wild {
        Shape { c: r.of(&[1, 2, 3, 4, 5, 8, 12]), h: r.of(&[1, 2, 3, 5, 9, 16, 40]), w: r.of(&[1, 2, 7, 16, 65, 87, 130, 258, 301]) }
    } else {
        Shape { c: r.of(&[1, 3, 4, 8]), h: r.pick(12, 48), w: r.pick(12, 48) }
    };
    net.tensors.push(("picture".into(), picture));
    let mut t = 0;
    for _ in 0..r.pick(2, 8) {
        if wild && r.pick(0, 5) == 0 {
            t = r.pick(0, net.tensors.len() - 1);
        }
        let s = net.tensors[t].1;
        let (kh, kw) = [(1, 1), (3, 3), (3, 3), (1, 3), (2, 2), (5, 5), (4, 1)][r.pick(0, if wild { 6 } else { 4 })];
        let beyond = if wild && r.pick(0, 9) == 0 { 2 } else { 0 };
        let mut side = |n: usize, k: usize| if n < 6 { (1, k / 2) } else { (r.pick(1, if wild { 3 } else { 2 }), r.pick(0, k - 1 + beyond)) };
        let ((sh, top), (sw, left)) = (side(s.h, kh), side(s.w, kw));
        let win = Window { kh, kw, sh, sw, pad: [top, left, r.pick(top, kh - 1 + beyond), r.pick(left, kw - 1 + beyond)] };
        let one = Window { kh: 1, kw: 1, sh: 1, sw: 1, pad: [0; 4] };
        let relu = r.pick(0, 3) > 0;
        let some = |r: &mut Random| if wild && r.pick(0, 3) == 0 { r.pick(1, 40) } else { 8 * r.pick(1, 4) };
        let made = match r.pick(0, 9) {
            0 | 1 if t != 0 => {
                let op = conv(r, s, s.c, win, true, relu);
                add(&mut net, op, &[t], s.c)
            }
            2 if t != 0 => add(&mut net, Op::MaxPool(win), &[t], s.c),
            3 if t != 0 => add(&mut net, Op::AvgPool(Window { pad: [0; 4], ..win }), &[t], s.c),
            4 if wild && t != 0 => add(&mut net, Op::AvgPool(Window { kh: s.h, kw: s.w, ..one }), &[t], s.c),
            5 | 6 if t != 0 => {
                let (a, b) = (some(r), some(r));
                let three = Window { kh: 3, kw: 3, pad: [1; 4], ..one };
                let (x, y) = (conv(r, s, a, one, false, relu), conv(r, s, b, three, false, relu));
                let x = add(&mut net, x, &[t], a);
                let y = add(&mut net, y, &[t], b);
                match (x, y) {
                    (Some(x), Some(y)) => add(&mut net, Op::Concat, &[x, y], a + b),
                    _ => None,
                }
            }
            _ => {
                let outs = some(r);
                let op = conv(r, s, outs, win, false, relu);
                add(&mut net, op, &[t], outs)
            }
        };
        t = made.unwrap_or(t);
    }
    let outs = r.pick(1, 13);
    let op = conv(r, net.tensors[t].1, outs, Window { kh: 1, kw: 1, sh: 1, sw: 1, pad: [0; 4] }, false, false);
    add(&mut net, op, &[t], outs);
    net
}

/// Largest values as if they had been measured; now and then one that is 0 or very large.
fn ranges(r: &mut Random, net: &Net) -> Ranges {
    let mut some = |n: usize| (0..n).map(|_| r.float().abs() * [0.0, 0.01, 1.0, 3.0, 30.0, 30.0, 1000.0, 1e6][r.pick(0, 7)]).collect();
    Ranges { tensors: some(net.tensors.len()), sums: some(net.layers.len()) }
}

/// Bytes of the largest tensor and a little more.
fn largest(net: &Net) -> u32 {
    net.tensors.iter().map(|t| 2 * t.1.count() as u32).max().unwrap_or(0) + 4096
}

/// Less and less memory, until nothing helps any more.
const PARTS: [u32; 6] = [16, 12, 9, 7, 5, 4];

fn options(r: &mut Random, net: &Net) -> Vec<Options> {
    let largest = largest(net);
    let mut all: Vec<Options> = PARTS.iter().map(|part| {
        Options { room: largest / 8 * part, small: r.pick(0, 1) == 0, timing: r.pick(0, 3) == 0, ..Options::default() }
    }).collect();
    all.push(Options { weights: Some(r.pick(0, 14)), more: vec![(0x7018_0000, 0x701F_4000)], ..Options::default() });
    all.push(Options { room: largest, more: vec![(0x7018_0000, 0x7018_0000 + 16 * r.pick(1, 2000) as u32), (0x701A_0000, 0x701B_0000)], ..Options::default() });
    let mut layer = || r.pick(0, net.layers.len() - 1);
    let (a, b) = (layer(), layer());
    let (a, b) = (&net.layers[a.min(b)], &net.layers[a.max(b)]);
    let count = r.pick(1, net.tensors[b.output].1.h.min(6));
    all.push(Options { strips: vec![(a.name.clone(), b.name.clone(), count)], timing: r.pick(0, 1) == 0, ..Options::default() });
    all.push(Options { bytes: vec![net.tensors[r.pick(1, net.tensors.len() - 1)].0.clone()], ..Options::default() });
    all
}

fn sum(b: &[u8]) -> String {
    format!("{:016x}", b.iter().fold(0xcbf29ce484222325u64, |h, x| (h ^ *x as u64).wrapping_mul(0x100000001b3)))
}

/// Compiles, and reads the file back.
fn tried(net: &Net, ranges: &Ranges, o: &Options) -> String {
    let once = || -> Result<String, String> {
        let b = compile(net, ranges, o)?.to_bytes();
        let back = Image::from_bytes(&b).map_or_else(|e| e, |i| if i.to_bytes() == b { "the same".into() } else { "changed".into() });
        Ok(format!("{} bytes {}, read back {back}", b.len(), sum(&b)))
    };
    catch_unwind(AssertUnwindSafe(once)).unwrap_or(Err("PANIC".into())).unwrap_or_else(|e| e)
}

/// Network number `seed`, its ranges and the options to try.
fn problem(seed: u64) -> (Net, Ranges, Vec<Options>) {
    let mut r = Random(seed * 0x9E37_79B9 + 1);
    let net = network(&mut r, seed % 2 == 1);
    let ranges = ranges(&mut r, &net);
    let all = options(&mut r, &net);
    (net, ranges, all)
}

/// Files the Blood program made for network `seed` (`compiler.blood`, `files`), in the model of the chip: without strips the
/// answers of 32-bit floats, with strips the same to the last bit (less exact with tensors of bytes), as in the test
/// `random_networks` of the Rust compiler. Gives the number of files, and of those for which the Rust compiler panics. Ranges
/// that are not finite (a max pool over nothing but border) are refused by the Blood program; the file Rust makes of them is
/// damaged.
fn right(dir: &str, seed: u64) -> Result<(usize, usize, f32), String> {
    let (net, _, _) = problem(seed);
    let s = net.tensors[0].1;
    let mut r = Random(seed * 0x9E37_79B9 + 7);
    let pictures: Vec<Vec<u8>> = (0..2).map(|_| (0..s.count()).map(|_| r.next() as u8).collect()).collect();
    let mut ranges = Ranges::default();
    let want: Vec<Vec<f32>> = pictures.iter().map(|p| {
        let all = net.run(&(0..s.count()).map(|n| p[n % (s.h * s.w) * s.c + n / (s.h * s.w)] as f32 / 255.0).collect::<Vec<_>>());
        ranges.add(&net, &all);
        all[net.output].clone()
    }).collect();
    let mut all = vec![Options { small: false, strips: vec![("layer0".into(), "layer0".into(), 1)], ..Options::default() }];
    all.extend(PARTS.iter().map(|part| Options { small: false, room: largest(&net) / 8 * part, ..Options::default() }));
    let (mut files, mut own, mut far, mut whole) = (0, 0, 0.0f32, None);
    for (k, o) in all.iter().enumerate() {
        let made = catch_unwind(AssertUnwindSafe(|| compile(&net, &ranges, o).map(|i| i.to_bytes())));
        let Ok(b) = std::fs::read(format!("{dir}/{seed}.{k}")) else {
            let finite = ranges.tensors.iter().chain(&ranges.sums).all(|x| x.is_finite());
            if finite && matches!(made, Ok(Ok(_))) { return Err(format!("{seed} {k}: only the Rust compiler has a file")) }
            continue;
        };
        files += 1;
        match made {
            Ok(Ok(m)) if m == b => {}
            Err(_) => own += 1,
            _ => return Err(format!("{seed} {k}: the Rust compiler gives something else")),
        }
        let image = Image::from_bytes(&b)?;
        let mut m = shave_asm::sim::Machine::new(12);
        run::load(&mut m, &image)?;
        let mut y = vec![vec![]; 2];
        for p in [1, 0] {
            y[p] = run::run(&mut m, &image, &pictures[p]).map_err(|e| format!("{seed} {k}: {e}"))?.0;
        }
        let apart = |x: &[Vec<f32>]| {
            let top = want.iter().flatten().fold(0.1f32, |m, x| m.max(x.abs()));
            y.iter().flatten().zip(x.iter().flatten()).fold(0.0f32, |m, (a, b)| m.max((a - b).abs() / top))
        };
        let (floats, first) = (apart(&want), apart(whole.get_or_insert(y.clone())));
        far = far.max(floats);
        if floats > 0.02 || first > 0.0 && image.notes.iter().all(|n| n.0 != "bytes") {
            return Err(format!("{seed} {k}: {floats} from the floats, {first} from the first file, {:?}", image.notes));
        }
    }
    Ok((files, own, far))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::panic::set_hook(Box::new(|_| {}));
    match &args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        // networks FROM TO: numbers of networks
        ["networks", from, to] => {
            for seed in from.parse().unwrap()..to.parse().unwrap() {
                let (net, ranges, all) = problem(seed);
                println!("network {seed}\n{}", net.describe());
                for (k, o) in all.iter().enumerate() {
                    println!("{seed} {k}: {}", tried(&net, &ranges, o));
                }
            }
        }
        // right DIR FROM TO: files of the Blood program
        ["right", dir, from, to] => {
            let (mut files, mut own, mut far) = (0, 0, 0.0f32);
            for seed in from.parse().unwrap()..to.parse().unwrap() {
                match right(dir, seed) {
                    Ok(x) => (files, own, far) = (files + x.0, own + x.1, far.max(x.2)),
                    Err(e) => println!("WRONG {e}"),
                }
            }
            println!("{files} files, {own} of them where the Rust compiler panics, at most {far:.4} from the answers of 32-bit floats");
        }
        // case SEED K: what was chosen for one of them
        ["case", seed, k] => {
            let (net, ranges, all) = problem(seed.parse().unwrap());
            let i = compile(&net, &ranges, &all[k.parse::<usize>().unwrap()])?;
            println!("{}", net.describe());
            i.notes.iter().for_each(|n| println!("{}: {}", n.0, n.1));
            i.parts.iter().for_each(|p| println!("{:x} {} bytes {}", p.0, p.1.len(), sum(&p.1)));
        }
        // damage FILE: every word before the parts replaced, with a checksum that is right again
        ["damage", file] => {
            let good = std::fs::read(file).map_err(|e| e.to_string())?;
            let end = good.len() - 4;
            let word = |k: usize| u32::from_le_bytes([good[4 * k], good[4 * k + 1], good[4 * k + 2], good[4 * k + 3]]) as usize;
            for k in 0..43 + 2 * word(40) + 2 * word(41) {
                for new in [0, 1, 4, 0x7F, 0xFFFF, 0x7000_0000, 0x701F_FFFC, 0x7020_0000, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFF0, u32::MAX] {
                    let mut b = good.clone();
                    b[4 * k..4 * k + 4].copy_from_slice(&new.to_le_bytes());
                    let crc = !b[..end].iter().fold(u32::MAX, |c, &x| (0..8).fold(c ^ x as u32, |c, _| c >> 1 ^ 0xEDB8_8320 * (c & 1)));
                    b[end..].copy_from_slice(&crc.to_le_bytes());
                    let said = catch_unwind(|| Image::from_bytes(&b).map(|i| sum(&i.to_bytes()))).unwrap_or(Err("PANIC".into())).unwrap_or_else(|e| e);
                    println!("word {k} = {new:x}: {said}");
                }
            }
            for n in (0..good.len()).step_by(good.len() / 100) {
                println!("{n} bytes: {}", Image::from_bytes(&good[..n]).map_or_else(|e| e, |_| "read".into()));
            }
        }
        _ => return Err("compiler networks FROM TO | right DIR FROM TO | case SEED K | damage FILE".into()),
    }
    Ok(())
}
