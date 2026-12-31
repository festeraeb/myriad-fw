//! `shave12 net`: neural networks on the stick, compared with the answers another program gave and with the model of the
//! chip.
//!
//!   shave12 net STREAM PAYLOAD FOLDER [N] [--power-on] [options]    N pictures on the stick
//!   shave12 net model - FOLDER [N] [options]                        the same without a stick
//!
//! FOLDER is a test network (`shave_nn::folder`). Options: those of the compiler (`shave_nn::compile::Options`),
//! `exact` compares what every step computes with the model byte by byte, `calibrate=N`.

use crate::board::Board;
use crate::input::Ahead;
use crate::monitor::{name, Link, Monitor, Programs};
use crate::usb::R;
use shave_ctl::{LEON, OK, SHAVES, SLICES_END};
use shave_nn::folder::{top, Folder, Score};
use shave_nn::image::Image;
use shave_nn::run::{self, Chip};
use shave_nn::compile;
use std::io::{Read, Write};
use std::time::Instant;

/// Low word of a counter that runs in the model. On our stick it stands still.
pub const TIMER: u32 = 0x10F2_00E8;
/// Without a counter the LEON counts the turns of its waiting loop: so many cycles each (measured by `shave12 speed`).
const TURN: u64 = 38;
/// Turns of that loop per stop, 38 million cycles.
const LIMIT: u32 = 1_000_000;

/// The counter to ask for, and the cycles one count stands for.
fn clock<L: Link>(m: &Monitor<L>) -> (u32, u64) {
    if m.link.model() { (TIMER, 1) } else { (0, TURN) }
}

fn programs(i: &Image) -> Programs {
    Programs { code: i.code, labels: [i.start, i.next, i.stop], flags: i.flags }
}

impl<L: Link> Chip for Monitor<L> {
    fn write(&mut self, at: u32, bytes: &[u8]) -> R<()> {
        self.stream_in(at, bytes)
    }
    fn read(&mut self, at: u32, n: usize) -> R<Vec<u8>> {
        self.stream_out(at, n)
    }
    fn go(&mut self, image: &Image, list: Option<u32>) -> R<u64> {
        let (timer, each) = clock(self);
        let r = self.net(list.unwrap_or(0), &programs(image), 1, LIMIT, timer)?;
        Ok(r[0] as u64 * each)
    }
    fn list(&mut self, image: &Image, list: u32, stops: usize) -> R<Vec<u64>> {
        let (timer, each) = clock(self);
        let r = self.net(list, &programs(image), stops as u32, LIMIT, timer)?;
        Ok(r.into_iter().map(|t| t as u64 * each).collect())
    }
}

/// All SHAVEs up and the network in the chip's memory, compared after writing. The milliseconds for writing it.
pub fn start<L: Link>(m: &mut Monitor<L>, image: &Image, power: bool) -> R<f64> {
    if image.end > LEON {
        let other = if LEON > SLICES_END { "it was compiled for more memory than there is" } else { "take the firmware and the program made by `tools/build.sh top`" };
        return Err(format!("this network needs the memory up to {:#x}, and this firmware begins at {LEON:#x}: {other}", image.end));
    }
    image.check(LEON)?;
    for n in 0..SHAVES {
        match m.bring_up(n, power)? {
            OK => {}
            code => return Err(format!("SHAVE {n}: {}", name(code))),
        }
    }
    let t = Instant::now();
    run::load(m, image)?;
    let ms = 1e3 * t.elapsed().as_secs_f64();
    for (at, b) in &image.parts {
        let back = m.stream_out(*at, b.len())?;
        if let Some(k) = (0..b.len()).find(|&k| back[k] != b[k]) {
            return Err(format!("memory at {:#010x} reads {:#04x}, written {:#04x}", at + k as u32, back[k], b[k]));
        }
    }
    Ok(ms)
}

/// A compiled network from its file.
pub fn network(file: &str) -> R<Image> {
    Image::from_bytes(&crate::stick::read(file)?).map_err(|e| format!("{file}: {e}"))
}

/// Pictures in, answers out, until there are no more. A picture has the size the network wants, 1 byte per value, colours of a
/// pixel together; an answer is all its numbers as 32-bit floats, low byte first, in the order channel, row, column. Each
/// answer goes out before the next picture is waited for.
pub fn raw<L: Link>(m: &mut Monitor<L>, image: &Image, power: bool, mut from: impl Read + Send + 'static, mut to: impl Write) -> R<()> {
    start(m, image, power)?;
    let (mut n, t) = (0, Instant::now());
    let size = image.input.shape.count();
    let pictures = Ahead::new(move || {
        let mut picture = vec![];
        from.by_ref().take(size as u64).read_to_end(&mut picture).map(|_| picture).map_err(|e| e.to_string())
    });
    loop {
        let picture = pictures.next(m)??;
        if picture.is_empty() {
            break;
        }
        if picture.len() < size {
            return Err(format!("picture {n} is cut off: {} bytes of {size}", picture.len()));
        }
        let (y, _) = run::run(m, image, &picture)?;
        let bytes: Vec<u8> = y.iter().flat_map(|v| v.to_le_bytes()).collect();
        to.write_all(&bytes).and_then(|()| to.flush()).map_err(|e| e.to_string())?;
        n += 1;
    }
    tell!("{n} pictures in {:.1} s", t.elapsed().as_secs_f64());
    Ok(())
}

pub struct Job {
    folder: Folder,
    image: Image,
    pictures: usize,
    exact: bool,
}

impl Job {
    pub fn new(args: &[&str]) -> R<Job> {
        let folder = Folder::open(*args.first().ok_or("which folder?")?)?;
        let pictures = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(1);
        let mut o = compile::Options::from_words(args[1..].iter().copied())?;
        let exact = args.contains(&"exact");
        o.timing |= exact;
        if LEON > SLICES_END {
            o.more.push((SLICES_END, LEON));
        }
        let n = args.iter().find_map(|a| a.strip_prefix("calibrate=")).map(|n| n.parse().map_err(|_| "calibrate")).transpose()?;
        let image = folder.compile(&folder.ranges(n)?, &o)?;
        say!("network: {} bytes; {}", image.parts.iter().map(|p| p.1.len()).sum::<usize>(), image.note("memory").unwrap_or(""));
        Ok(Job { folder, image, pictures, exact })
    }

    pub fn run<L: Link>(&self, m: &mut Monitor<L>, power: bool) -> R<()> {
        let ms = start(m, &self.image, power)?;
        say!("12 SHAVEs up, network loaded in {ms:.1} ms, all of it reads back as written");
        let f = &self.folder;
        if self.exact {
            let mut model = Board::new().machine;
            run::load(&mut model, &self.image)?;
            let (mut wrong, mut bytes) = (0, 0);
            for s in run::same(m, &mut model, &self.image, &f.picture(0)?)? {
                say!("{:32} {:8} bytes, {} different; {:9} cycles, model {:9}", s.name, s.bytes, s.different, s.cycles[0], s.cycles[1]);
                if !s.first.is_empty() {
                    say!("    {}", s.first.iter().map(|(k, x, y)| format!("value {k}: {x:04x}, model {y:04x}")).collect::<Vec<_>>().join("; "));
                }
                wrong += s.different;
                bytes += s.bytes;
            }
            say!("{}", if wrong == 0 { format!("all {bytes} bytes of all steps are what the model computes") } else { format!("NOT what the model computes: {wrong} of {bytes} bytes") });
        }
        let (mut score, mut whole, mut cycles) = (Score::default(), 0.0, vec![]);
        for k in 0..self.pictures {
            let picture = f.picture(k)?;
            let t = Instant::now();
            let (y, c) = run::run(m, &self.image, &picture)?;
            whole += t.elapsed().as_secs_f64();
            cycles = c;
            let want = f.output(k)?;
            score.add(&y, &want, f.labels.get(k).copied());
            if k == 0 {
                let class = |x: &[f32]| f.classes.get(top(x)).cloned().unwrap_or_default();
                say!("picture 0: {} {} ({:.3}), expected {} {} ({:.3})", top(&y), class(&y), y[top(&y)], top(&want), class(&want), want[top(&want)]);
            }
        }
        say!("{score:?}");
        say!("{:.2} ms per picture with both transfers; the last one took the SHAVEs {} cycles", 1e3 * whole / self.pictures as f64, cycles.last().unwrap_or(&0));
        if self.image.steps.len() > 1 {
            let mut before = 0;
            for (s, t) in self.image.steps.iter().zip(&cycles) {
                say!("{:9}  {:6.1} multiply-adds per count  {}", t - before, s.work as f64 / (t - before).max(1) as f64, s.name);
                before = *t;
            }
        }
        Ok(())
    }
}
