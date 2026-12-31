//! What the programs `net` and `model` do not show, as text with checksums; compare/facts.blood prints the same.
use shave_nn::folder::{top, Folder, Score};
use shave_nn::net::{softmax, Net, Op, Shape};
use shave_nn::onnx;

/// FNV-1a over 32-bit words; all kinds of "not a number" count as the same.
fn sum(words: impl Iterator<Item = u32>) -> String {
    format!("{:016x}", words.fold(0xcbf29ce484222325u64, |h, w| (h ^ w as u64).wrapping_mul(0x100000001b3)))
}
fn bits(x: &[f32]) -> String {
    sum(x.iter().map(|v| if v.is_nan() { 0x7FC00000 } else { v.to_bits() }))
}
fn bytes(x: &[u8]) -> String {
    sum(x.iter().map(|v| *v as u32))
}
fn floats(path: &str) -> Vec<f32> {
    std::fs::read(path).unwrap().chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn layers(n: &Net) {
    for l in &n.layers {
        let Op::Conv { weights, bias, lo, hi, .. } = &l.op else { println!("layer {}", l.name); continue };
        println!("layer {} weights {} bias {} from {:08x} to {:08x}", l.name, bits(weights), bits(bias), lo.to_bits(), hi.to_bits());
    }
}

/// Where the difference of one number `at` of a layer comes from. `scale`: factors of the input and the output. The steps of the
/// chip one after the other, each with exact sums: what a 16-bit float cannot hold, weights of 1 byte, the least unit; what is
/// left is the rounding of the sums themselves.
fn why(op: &Op, x: &[f32], s: Shape, d: Shape, at: usize, scale: (f32, f32), half: bool, chip: f32, cpu: f32) -> String {
    let half_float = |v: f64| shave_asm::f16::to_f32(shave_asm::f16::from_f32(v as f32)) as f64;
    let (i, o) = (scale.0 as f64, scale.1 as f64);
    let top = x.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    let Op::Conv { win, depthwise, weights, bias, lo, hi } = op else {
        let Op::AvgPool(w) = op else { return "a max pool".into() };
        return format!("chip {chip} cpu {cpu}, input up to {top}, out / in / pixels = {}", o / i / (w.kh * w.kw) as f64);
    };
    let (c, y, xx) = (at / d.w / d.h, at / d.w % d.h, at % d.w);
    let per = weights.len() / bias.len();
    let own = &weights[c * per..][..per];
    let exact = shave_nn::plan::unit(own.iter().copied(), bias[c]) as f64;
    let raised = exact.max(i / o / 8192.0);
    // products of a weight, changed by `f`, and its input
    let sum = |f: &dyn Fn(f64) -> f64| {
        let (mut all, mut size, mut n) = (0.0, 0.0, 0);
        for k in 0..per {
            let (p, ky, kx) = (k / (win.kh * win.kw), k / win.kw % win.kh, k % win.kw);
            let (r, q) = ((y * win.sh + ky).wrapping_sub(win.pad[0]), (xx * win.sw + kx).wrapping_sub(win.pad[1]));
            if r < s.h && q < s.w {
                let v = f(own[k] as f64) * x[(if *depthwise { c } else { p }) * s.h * s.w + r * s.w + q] as f64;
                (all, size, n) = (all + v, size + v.abs(), n + (v != 0.0) as usize);
            }
        }
        (all, size, n)
    };
    let clamp = |v: f64| v.max(*lo as f64).min(*hi as f64);
    let b = bias[c] as f64;
    let (right, size, n) = sum(&|w| w);
    let step = |u: f64| move |w: f64| if half { half_float(w / u) * u } else { (w / u).round_ties_even() * u };
    let (parts, factor) = if *depthwise {
        (vec![("weights in 16 bits", sum(&|w| half_float(w * o / i) * i / o).0 + b), ("bias in 16 bits", sum(&|w| half_float(w * o / i) * i / o).0 + half_float(b * o) / o)], 1.0)
    } else {
        (vec![("weights in steps", sum(&step(exact)).0 + b), ("the unit made larger", sum(&step(raised)).0 + b), ("bias in 16 bits", sum(&step(raised)).0 + half_float(b * i / raised) * raised / i)], raised * o / i)
    };
    let mut t = format!("chip {chip} cpu {cpu} ({n} products, together {size:.4}, bias {b}); unit {exact:.3e}{}, unit x out / in {factor:.3e};", if raised > exact { format!(" made {:.1} times larger", raised / exact) } else { String::new() });
    // why the compiler did not make the input smaller for this channel
    let all = weights.chunks(per).zip(bias).map(|(w, b)| if *depthwise { w.iter().fold(0.0f32, |m, w| m.max(w.abs())) } else { shave_nn::plan::unit(w.iter().copied(), *b) } as f64);
    let most = all.fold(0.0f64, f64::max);
    let mine = if *depthwise { own.iter().fold(0.0f32, |m, w| m.max(w.abs())) as f64 } else { exact };
    t += &format!(" 1/{:.0} of the largest channel{};", most / mine, if i == 1.0 { ", input is the picture".into() } else { format!(", largest input {:.3} stored", top as f64 * i) });
    let mut before = right + b;
    for (name, now) in parts {
        if now != before { t += &format!(" {name} {:.4},", now - before); }
        before = now;
    }
    t + &format!(" the sums {:.4} ({} of the largest input {top})", chip as f64 - clamp(before), if *depthwise { "depthwise" } else { "conv" })
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match &args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        // net FILE.onnx INPUT.f32 MEANS SCALES: layers, tensors, the layers for bytes, softmax
        ["net", file, input, mean, scale] => {
            let mut n = Net::from_onnx(&onnx::read(&std::fs::read(file).unwrap())?)?;
            layers(&n);
            let all = n.run(&floats(input));
            for (t, x) in n.tensors.iter().zip(&all) {
                println!("tensor {} {}x{}x{} {}", t.0, t.1.c, t.1.h, t.1.w, bits(x));
            }
            println!("softmax {}", bits(&softmax(&all[n.output])));
            let list = |t: &str| t.split(',').map(|x| x.parse::<f32>().unwrap()).collect::<Vec<_>>();
            match n.take_bytes(&list(mean), &list(scale)) {
                Ok(()) => layers(&n),
                Err(e) => println!("bytes: {e}"),
            }
        }
        // folder DIR N: what is in it, and its first N pictures
        ["folder", dir, n] => {
            let f = Folder::open(*dir)?;
            layers(&f.net);
            println!("labels {:?}\nclasses {:?}", f.labels, f.classes);
            f.notes.iter().for_each(|(k, v)| println!("note {k} {v}"));
            let (mut s, mut one) = (Score::default(), Score::default());
            for k in 0..n.parse().unwrap() {
                let (x, p, want) = (f.input(k)?, f.picture(k)?, f.output(k)?);
                let y = f.float.run(&x).swap_remove(f.float.output);
                println!("picture {k} {} {} {} top {}", bytes(&p), bits(&f.unit(&p)), bits(&y), top(&y));
                if k % 2 == 0 { s.add(&y, &want, f.labels.get(k).copied()) } else { one.add(&y, &want, f.labels.get(k).copied()) }
            }
            s.join(&one);
            println!("score {} {:08x} {} {}", s.pictures, s.largest_difference.to_bits(), s.same_class, s.right_class);
        }
        // chip DIR FILE: a compiled file in the model of the chip with picture 0, against the network on the CPU in 32-bit floats
        ["chip", dir, file] => {
            let f = Folder::open(*dir)?;
            let image = shave_nn::image::Image::from_bytes(&std::fs::read(file).map_err(|e| e.to_string())?)?;
            let mut m = shave_asm::sim::Machine::new(12);
            shave_nn::run::load(&mut m, &image)?;
            let picture = f.picture(0)?;
            let (y, cycles) = shave_nn::run::run(&mut m, &image, &picture)?;
            // a second time: what the first one left behind must not matter
            let again = shave_nn::run::run(&mut m, &image, &picture)?.0;
            let want = f.net.run(&f.unit(&picture)).swap_remove(f.net.output);
            let most = want.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            let far = y.iter().zip(&want).fold(0.0f32, |m, (a, b)| if m.is_nan() || (a - b).is_nan() { f32::NAN } else { m.max((a - b).abs()) });
            println!("{} numbers, off by {far} of {most} = {:.5}, {} cycles{}", y.len(), far / most, cycles[cycles.len() - 1], if bits(&y) == bits(&again) { "" } else { ", ANOTHER ANSWER THE SECOND TIME" });
        }
        // answer DIR FILE: the first numbers the file gives for picture 0 in the model of the chip
        ["answer", dir, file] => {
            let image = shave_nn::image::Image::from_bytes(&std::fs::read(file).map_err(|e| e.to_string())?)?;
            let mut m = shave_asm::sim::Machine::new(12);
            shave_nn::run::load(&mut m, &image)?;
            let y = shave_nn::run::run(&mut m, &image, &Folder::open(*dir)?.picture(0)?)?.0;
            println!("{:?}", &y[..y.len().min(16)]);
        }
        // layers DIR FILE WORD... (with WHY=1 also the reasons): FILE was compiled with these words, `timing` among them. Every layer alone: what the chip computed
        // from the numbers it had, against the CPU with the same numbers. The largest difference, in parts of what rounding may
        // do (more than 1 is told by layer): half a step of a weight of 1 byte for each number, 2^-8 of the sum when nothing cancels, 2^-8 of the largest
        // number of the layer (a tensor has one scale), and all of a number below 2^-14 in this scale
        ["layers", dir, file, words @ ..] => {
            let f = Folder::open(*dir)?;
            let measure = words.iter().find_map(|w| w.strip_prefix("calibrate=")).map(|n| n.parse().unwrap());
            let image = f.compile(&f.ranges(measure)?, &shave_nn::compile::Options::from_words(words.iter().copied())?)?;
            if image.to_bytes() != std::fs::read(file).map_err(|e| e.to_string())? {
                return Err("another file".into());
            }
            let mut m = shave_asm::sim::Machine::new(12);
            shave_nn::run::load(&mut m, &image)?;
            let picture = f.picture(0)?;
            let mut chip: Vec<Vec<f32>> = f.net.tensors.iter().map(|t| vec![0.0; t.1.count()]).collect();
            chip[f.net.input] = f.unit(&picture);
            let mut least = vec![0.0f32; f.net.tensors.len()];
            // rows that nobody needs are not computed
            let mut there: Vec<Vec<bool>> = f.net.tensors.iter().map(|t| vec![false; t.1.count()]).collect();
            let (at, b) = image.input.picture(&picture)?;
            shave_nn::run::Chip::write(&mut m, at, &b)?;
            for (k, s) in image.steps.iter().enumerate() {
                shave_nn::run::Chip::go(&mut m, &image, (k == 0).then_some(image.list))?;
                let (t, row, port) = s.made.as_ref().ok_or("compile it with timing")?;
                let got = port.values(&shave_nn::run::Chip::read(&mut m, port.view.at, port.span())?);
                let (h, w, all) = (port.shape.h, port.shape.w, f.net.tensors[*t].1);
                least[*t] = 1.0 / 16384.0 / port.factor;
                for (n, v) in got.iter().enumerate() {
                    let k = n / (h * w) * all.h * all.w + row * w + n % (h * w);
                    (chip[*t][k], there[*t][k]) = (*v, true);
                }
            }
            // the largest numbers of the network in 32-bit floats
            let real: Vec<f32> = f.net.run(&f.unit(&picture)).iter().map(|t| t.iter().fold(0.0, |m: f32, x| m.max(x.abs()))).collect();
            let mut factor: Vec<f32> = least.iter().map(|x| 1.0 / 16384.0 / x).collect();
            let (mut most, mut bad) = (0.0f32, String::new());
            for l in &f.net.layers {
                let x: Vec<Vec<f32>> = l.inputs.iter().map(|i| chip[*i].clone()).collect();
                let x: Vec<&[f32]> = x.iter().map(|x| &x[..]).collect();
                let (s, d) = (f.net.tensors[l.inputs[0]].1, f.net.tensors[l.output].1);
                let y = shave_nn::net::compute(&l.op, &x, s, d);
                if let Op::Concat = l.op {
                    factor[l.output] = factor[l.inputs[0]];
                    chip[l.output] = y;
                    continue;
                }
                let size: Vec<f32> = x[0].iter().map(|x| x.abs()).collect();
                let may = match &l.op {
                    Op::Conv { win, depthwise, weights, bias, .. } => {
                        let (mut weights, mut bias) = (weights.clone(), bias.clone());
                        let per = weights.len() / bias.len();
                        for (w, b) in weights.chunks_mut(per).zip(&mut bias) {
                            let half = if words.contains(&"half") { 0.0 } else { shave_nn::plan::unit(w.iter().copied(), *b) / 2.0 };
                            w.iter_mut().for_each(|w| *w = w.abs() / 256.0 + half);
                            *b = b.abs() / 256.0;
                        }
                        shave_nn::net::compute(&Op::Conv { win: *win, depthwise: *depthwise, weights, bias, lo: f32::MIN, hi: f32::MAX }, &[&size], s, d)
                    }
                    op => shave_nn::net::compute(op, &[&size], s, d).iter().map(|x| x / 256.0).collect(),
                };
                let top = y.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                if std::env::var("SHOW").is_ok_and(|n| n == l.name) {
                    println!("{} {:?} from {s:?} {}", l.name, match &l.op { Op::Conv { win, .. } => *win, Op::MaxPool(w) | Op::AvgPool(w) => *w, _ => unreachable!() }, f.net.tensors[l.inputs[0]].0);
                    for k in 0..y.len() {
                        let part = (chip[l.output][k] - y[k]).abs() / (may[k] + least[l.output]);
                        if part > 1.0 { println!("channel {} row {} column {}: chip {} cpu {} rounding {}", k / d.h / d.w, k / d.w % d.h, k % d.w, chip[l.output][k], y[k], may[k]); }
                    }
                }
                let (mut worst, mut place) = (0.0f32, 0);
                for (k, (((a, b), may), _)) in chip[l.output].iter().zip(&y).zip(&may).zip(&there[l.output]).enumerate().filter(|x| *x.1.1) {
                    let part = (a - b).abs() / (may + least[l.output] + top / 256.0 + f32::MIN_POSITIVE);
                    if !(part <= worst) {
                        (worst, place) = (part, k);
                    }
                }
                if !(worst <= most) {
                    most = worst;
                }
                if !(worst <= 1.0) {
                    let kind = match &l.op { Op::Conv { depthwise: true, .. } => "depthwise", Op::Conv { .. } => "conv", Op::MaxPool(_) => "maxpool", _ => "avgpool" };
                    let factors = (1.0 / 16384.0 / least[l.inputs[0]], 1.0 / 16384.0 / least[l.output]);
                    bad += &format!(" {kind} {} {worst:.1} from {} to {};", l.name, factors.0, factors.1);
                    if std::env::var("WHY").is_ok() {
                        let input = if l.inputs[0] == f.net.input { 1.0 } else { factor[l.inputs[0]] };
                        let part = 100.0 * (chip[l.output][place] - y[place]).abs() / real[l.output];
                        println!("    {kind} {} {worst:.1}, {part:.2} % of {}: {}", l.name, real[l.output], why(&l.op, x[0], s, d, place, (input, factors.1), words.contains(&"half"), chip[l.output][place], y[place]));
                    }
                }
            }
            println!("{} layers, at most {most:.3} of what rounding may do;{bad}", f.net.layers.len());
        }
        // texts EXPONENT: the texts of all numbers with these 8 bits of exponent
        ["texts", e] => {
            let e: u32 = e.parse().unwrap();
            let all = (0..1u32 << 23).flat_map(|k| f32::from_bits(e << 23 | k).to_string().into_bytes());
            println!("texts {e} {}", sum(all.map(u32::from)));
        }
        // functions EXPONENT: the same numbers through functions of the C library
        ["functions", e] => {
            let e: u32 = e.parse().unwrap();
            let all = |f: fn(f32) -> f32| sum((0..1u32 << 23).map(|k| f(f32::from_bits(e << 23 | k))).map(|v| if v.is_nan() { 0x7FC00000 } else { v.to_bits() }));
            println!("functions {e} exp {} log2 {} exp2 {}", all(f32::exp), all(f32::log2), all(f32::exp2));
        }
        // parse FILE: every line as a number
        ["parse", file] => {
            for l in std::fs::read_to_string(file).unwrap().lines() {
                match l.parse::<f32>() {
                    Ok(v) => println!("{:08x} {l}", if v.is_nan() { 0x7FC00000 } else { v.to_bits() }),
                    Err(_) => println!("no {l}"),
                }
            }
        }
        _ => return Err("facts net | folder | chip | texts | functions | parse".into()),
    }
    Ok(())
}
