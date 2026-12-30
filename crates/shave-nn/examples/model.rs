//! model FOLDER [N] [half] [timing] [weights=SLICES] [strips=LAYER,LAYER,N] [bytes=TENSOR] [more=FROM,TO]:
//! compile a test network and run N pictures in the model of the chip.
use shave_nn::{compile::*, kernels, net::Net, onnx, run};
use std::path::Path;

fn floats(p: impl AsRef<Path>) -> Result<Vec<f32>, String> {
    let b = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.as_ref().display()))?;
    Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = Path::new(&args[0]);
    let has = |w: &str| args.iter().any(|a| a == w);
    let n: usize = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(1);
    let mut net = Net::from_onnx(&onnx::read(&std::fs::read(dir.join("model.onnx")).map_err(|e| e.to_string())?)?)?;
    let c = net.tensors[net.input].1.c;
    let meta = std::fs::read_to_string(dir.join("meta.json")).map_err(|e| e.to_string())?;
    let list = |name: &str| -> Result<Vec<f32>, String> {
        let t = meta.split_once(&format!("\"{name}\": [")).and_then(|x| x.1.split_once(']')).ok_or(format!("no {name}"))?.0;
        t.split(',').map(|x| x.trim().parse().map_err(|_| format!("{name}: {x}"))).collect()
    };
    let (mean, scale) = (list("mean")?, list("scale")?);
    let float = net.clone();
    net.take_bytes(&mean, &scale)?;
    let text: String = kernels::all().into_iter().map(|k| k.1).collect();
    let programs = shave_asm::asm::assemble(&text, 0x7000_0000)?;
    let bytes = |x: &[f32]| -> Vec<u8> {
        let area = x.len() / c;
        (0..x.len()).map(|i| (x[i % c * area + i / c] / scale[i % c] + mean[i % c]).round() as u8).collect()
    };
    // the picture as the changed network wants it: byte / 255, colour after colour
    let unit = |p: &[u8]| -> Vec<f32> { let area = p.len() / c; (0..p.len()).map(|i| p[i % area * c + i / area] as f32 / 255.0).collect() };
    let calibration = args.iter().find_map(|a| a.strip_prefix("calibrate=")).map_or(4, |n| n.parse().unwrap_or(4));
    let parts: Vec<Ranges> = std::thread::scope(|t| {
        let all: Vec<_> = (0..calibration).map(|k| {
            let (net, dir, bytes, unit) = (&net, &dir, &bytes, &unit);
            t.spawn(move || -> Result<Ranges, String> {
                let mut r = Ranges::default();
                r.add(net, &net.run(&unit(&bytes(&floats(dir.join(format!("inputs/{k:03}.f32")))?))));
                Ok(r)
            })
        }).collect();
        all.into_iter().map(|t| t.join().map_err(|_| "a calibration failed".to_string())?).collect::<Result<_, _>>()
    })?;
    let mut ranges = parts[0].clone();
    for p in &parts[1..] {
        ranges.join(p);
    }
    let mut o = Options { small: !has("half"), timing: has("timing"), ..Default::default() };
    if let Some(w) = args.iter().find_map(|a| a.strip_prefix("weights=")) {
        o.weights = Some(w.parse().map_err(|_| "weights")?);
    }
    for a in &args {
        if let Some(w) = a.strip_prefix("strips=") {
            let w: Vec<&str> = w.split(',').collect();
            o.strips.push((w[0].into(), w[1].into(), w[2].parse().map_err(|_| "strips")?));
        }
        if let Some(w) = a.strip_prefix("bytes=") {
            o.bytes.push(w.into());
        }
        if let Some((x, y)) = a.strip_prefix("more=").and_then(|w| w.split_once(',')) {
            let hex = |t: &str| u32::from_str_radix(t, 16).map_err(|_| format!("address {t}"));
            o.more.push((hex(x)?, hex(y)?));
        }
    }
    let image = compile(&net, &ranges, &programs, &o)?;
    println!("image: {} bytes in {} parts, code {}", image.parts.iter().map(|p| p.1.len()).sum::<usize>(), image.parts.len(), programs.bytes.len());
    println!("{}", image.memory);
    println!("input {:x?} output {:x?}", image.input, image.output);
    let labels = std::fs::read_to_string(dir.join("labels.csv")).map_err(|e| e.to_string())?;
    let labels: Vec<usize> = labels.lines().skip(1).filter_map(|l| l.split(',').nth(1)?.parse().ok()).collect();
    let top = |x: &[f32]| (0..x.len()).max_by(|&a, &b| x[a].total_cmp(&x[b])).unwrap_or(0);
    let (mut worst, mut same, mut right, mut cycles) = (0.0f32, 0, 0, vec![]);
    let mut m = shave_asm::sim::Machine::new(12);
    run::load(&mut m, &image)?;
    for k in 0..n {
        let x = floats(dir.join(format!("inputs/{k:03}.f32")))?;
        let picture = bytes(&x);
        if o.timing && k == 0 {
            for (name, far, top) in run::compare(&mut m, &image, &picture, &float.run(&x))? {
                println!("{name:40} differs by {far:10.6} of {top:10.4}");
            }
        }
        let (y, t) = run::run(&mut m, &image, &picture)?;
        cycles = t;
        let want = floats(dir.join(format!("outputs/{k:03}.f32")))?;
        worst = y.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(worst, f32::max);
        same += usize::from(top(&y) == top(&want));
        right += usize::from(top(&y) == labels[k]);
        if k == 0 {
            println!("model {:?}\nwant  {:?}", &y[..y.len().min(10)], &want[..want.len().min(10)]);
        }
    }
    println!("{n} pictures: largest difference {worst}, same class {same}, right class {right}, {} cycles = {:.3} ms at 600 MHz", cycles[cycles.len() - 1], cycles[cycles.len() - 1] as f64 / 6e5);
    let mut before = 0;
    for (s, t) in image.steps.iter().zip(&cycles) {
        println!("{:9} cycles {:6.1} multiply-adds per cycle  {}", t - before, s.work as f64 / (t - before) as f64, s.name);
        before = *t;
    }
    Ok(())
}
