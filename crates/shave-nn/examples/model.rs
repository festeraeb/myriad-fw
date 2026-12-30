//! Compile a test network and run pictures in the model of the chip: see [`HELP`].
use shave_nn::folder::{top, Folder, Score};
use shave_nn::{compile::*, kernels, run};

const HELP: &str = "model FOLDER [N] [options]: compile a network and run its first N pictures in a model of the chip (0: only compile)
  more=70180000,701f4000   also use the memory above the slices; the firmware variant for large networks has it free
  timing                   compare every tensor with the same network in full precision, and give the cycles of every layer
  calibrate=N              measure the ranges of all tensors with N pictures (calibration/ if there is one, or inputs/)
  keep                     write the ranges to the folder, so that they are the same next time
  threads=N                pictures at the same time
  save=FILE                write the compiled network
  wait=BYTES,CYCLES,LATE   let the cores wait for each other: bytes of memory with one port, cycles for an access of 8 bytes,
                           cycles it may be late without harm (a guess, until the chip is measured)
Where everything lies in memory, which first layers are computed in strips of rows and which tensors have 1 byte per value
is chosen by the program. Only to try something else: weights=SLICES strips=LAYER,LAYER,N bytes=TENSOR half (16-bit weights)";

fn main() -> Result<(), String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        println!("{HELP}");
        return Ok(());
    }
    // an older version wanted the first slice as well
    args.retain(|a| {
        let old = a.starts_with("weights=") && a.contains(',');
        if old {
            println!("{a}: no longer used, the program finds the place for the weights");
        }
        !old
    });
    let value = |name: &str| args.iter().filter_map(|a| a.strip_prefix(name)).collect::<Vec<_>>();
    let number = |name: &str| value(name).first().map(|t| t.parse::<usize>().map_err(|_| format!("{name}{t}"))).transpose();
    let f = Folder::open(args.first().ok_or("which folder?")?)?;
    let n: usize = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(1);
    let o = Options::from_words(args.iter().skip(1).map(String::as_str))?;
    let calibrate = number("calibrate=")?;
    let ranges = f.ranges(calibrate)?;
    if args.iter().any(|a| a == "keep") {
        f.keep(&ranges)?;
    }
    let t = std::time::Instant::now();
    let image = compile(&f.net, &ranges, &kernels::programs()?, &o)?;
    println!("compiled in {:.1} s", t.elapsed().as_secs_f64());
    println!("image: {} bytes in {} parts", image.parts.iter().map(|p| p.1.len()).sum::<usize>(), image.parts.len());
    println!("{}\ninput {:x?}\noutput {:x?}", image.note("memory").unwrap_or(""), image.input, image.output);
    if let Some(file) = value("save=").first() {
        std::fs::write(file, image.to_bytes()).map_err(|e| format!("{file}: {e}"))?;
    }
    if n == 0 {
        return Ok(());
    }
    let wait = match value("wait=").first() {
        None => None,
        Some(t) => {
            let x: Vec<f64> = t.split(',').map(|x| x.parse().map_err(|_| format!("wait={t}"))).collect::<Result<_, _>>()?;
            let [part, access, patience] = x[..] else { return Err(format!("wait={t}")) };
            Some(shave_asm::sim::Wait { part: part as usize, access, patience })
        }
    };
    let threads = number("threads=")?.unwrap_or(1).min(n);
    let one = |first: usize| -> Result<(Score, Vec<u64>), String> {
        let (mut score, mut cycles) = (Score::default(), vec![]);
        let mut m = shave_asm::sim::Machine::new(12);
        m.wait = wait;
        run::load(&mut m, &image)?;
        for k in (first..n).step_by(threads) {
            let picture = f.picture(k)?;
            if o.timing && k == 0 {
                for (name, far, top) in run::compare(&mut m, &image, &picture, &f.float.run(&f.input(k)?))? {
                    println!("{name:40} differs by {far:10.6} of {top:10.4}");
                }
            }
            let (y, t) = run::run(&mut m, &image, &picture)?;
            let want = f.output(k)?;
            score.add(&y, &want, f.labels.get(k).copied());
            cycles = t;
            if k == 0 {
                println!("model {} {:?}\nwant  {} {:?}", top(&y), &y[..y.len().min(8)], top(&want), &want[..want.len().min(8)]);
            }
        }
        Ok((score, cycles))
    };
    let done: Vec<_> = std::thread::scope(|s| {
        let all: Vec<_> = (0..threads).map(|k| { let one = &one; s.spawn(move || one(k)) }).collect();
        all.into_iter().map(|t| t.join().map_err(|_| "a thread failed".to_string())?).collect::<Result<_, String>>()
    })?;
    let mut score = Score::default();
    done.iter().for_each(|d| score.join(&d.0));
    let cycles = &done[0].1;
    println!("{score:?}, {} cycles = {:.3} ms at 600 MHz", cycles[cycles.len() - 1], cycles[cycles.len() - 1] as f64 / 6e5);
    let mut before = 0;
    for (s, t) in image.steps.iter().zip(cycles) {
        println!("{:9} cycles {:6.1} multiply-adds per cycle  {}", t - before, s.work as f64 / (t - before) as f64, s.name);
        before = *t;
    }
    Ok(())
}
