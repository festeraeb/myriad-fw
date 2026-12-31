//! Runs a compiled network on anything that has the chip's memory and its 12 SHAVEs: the stick, or the model of it.

use crate::image::Image;
use crate::plan::{R, SHAVES};
use shave_asm::sim::Machine;

pub trait Chip {
    fn write(&mut self, at: u32, bytes: &[u8]) -> R<()>;
    fn read(&mut self, at: u32, n: usize) -> R<Vec<u8>>;
    /// Let all SHAVEs run until they stop: from the start of a list of records, or on from the last stop. The cycles it took.
    fn go(&mut self, image: &Image, list: Option<u32>) -> R<u64>;
    /// A list with `stops` stops: the cycles up to every one of them.
    fn list(&mut self, image: &Image, list: u32, stops: usize) -> R<Vec<u64>> {
        let mut sum = 0;
        (0..stops).map(|k| {
            sum += self.go(image, (k == 0).then_some(list))?;
            Ok(sum)
        }).collect()
    }
}

pub fn load(chip: &mut dyn Chip, image: &Image) -> R<()> {
    for (at, b) in &image.parts {
        chip.write(*at, b)?;
    }
    Ok(())
}

/// One picture of bytes, colours of a pixel together: the values of the output and the cycles at every stop.
pub fn run(chip: &mut dyn Chip, image: &Image, picture: &[u8]) -> R<(Vec<f32>, Vec<u64>)> {
    let (at, b) = image.input.picture(picture)?;
    chip.write(at, &b)?;
    let cycles = chip.list(image, image.list, image.steps.len())?;
    let out = chip.read(image.output.view.at, image.output.span())?;
    Ok((image.output.values(&out), cycles))
}

/// Largest difference of what every step computed from `want`: name, difference, largest value.
pub fn compare(chip: &mut dyn Chip, image: &Image, picture: &[u8], want: &[Vec<f32>]) -> R<Vec<(String, f32, f32)>> {
    let (at, b) = image.input.picture(picture)?;
    chip.write(at, &b)?;
    let mut out = vec![];
    for (k, s) in image.steps.iter().enumerate() {
        chip.go(image, (k == 0).then_some(image.list))?;
        let Some((t, row, port)) = &s.made else { continue };
        let got = port.values(&chip.read(port.view.at, port.span())?);
        let (h, w) = (port.shape.h, port.shape.w);
        let plane = want[*t].len() / port.shape.c;
        let part = (0..got.len()).map(|n| want[*t][n / (h * w) * plane + row * w + n % (h * w)]);
        let (far, top) = got.iter().zip(part).fold((0.0f32, 0.0f32), |(far, top), (a, b)| {
            let d = (a - b).abs();
            (if d.is_nan() || far.is_nan() { f32::NAN } else { far.max(d) }, top.max(b.abs()))
        });
        out.push((s.name.clone(), far, top));
    }
    Ok(out)
}

/// The same picture on two chips: step by step the name, the bytes it computed and how many of them differ, and the cycles
/// of both.
pub struct Same {
    pub name: String,
    pub bytes: usize,
    pub different: usize,
    pub cycles: [u64; 2],
    /// The first of them: where, and the 16 bits on both chips.
    pub first: Vec<(usize, u16, u16)>,
}

pub fn same(a: &mut dyn Chip, b: &mut dyn Chip, image: &Image, picture: &[u8]) -> R<Vec<Same>> {
    let (at, p) = image.input.picture(picture)?;
    a.write(at, &p)?;
    b.write(at, &p)?;
    image.steps.iter().enumerate().map(|(k, s)| {
        let list = (k == 0).then_some(image.list);
        let cycles = [a.go(image, list)?, b.go(image, list)?];
        let (_, _, port) = s.made.as_ref().ok_or("the image does not say what its steps compute: compile it with timing")?;
        let (x, y) = (port.own(&a.read(port.view.at, port.span())?), port.own(&b.read(port.view.at, port.span())?));
        let (bytes, different) = (x.len(), x.iter().zip(&y).filter(|(x, y)| x != y).count());
        let pairs = |b: &[u8]| b.chunks_exact(2).map(|h| u16::from_le_bytes([h[0], h[1]])).collect::<Vec<_>>();
        let first = pairs(&x).into_iter().zip(pairs(&y)).enumerate().filter(|(_, (x, y))| x != y).take(4).map(|(k, (x, y))| (k, x, y)).collect();
        Ok(Same { name: s.name.clone(), bytes, different, cycles, first })
    }).collect()
}

impl Chip for Machine {
    fn write(&mut self, at: u32, bytes: &[u8]) -> R<()> {
        self.put(at, bytes);
        Ok(())
    }
    fn read(&mut self, at: u32, n: usize) -> R<Vec<u8>> {
        Ok(self.bytes(at, n).to_vec())
    }
    fn go(&mut self, image: &Image, list: Option<u32>) -> R<u64> {
        if list.is_some() {
            self.put(image.flags, &[0; 4 * SHAVES]);
        }
        let from = self.now;
        for n in 0..SHAVES {
            if let Some(list) = list {
                let i = &mut self.cores[n].i;
                (i[18], i[17], i[30]) = (list, 8 * n as u32, image.code[n] + image.stop);
            }
            self.start(n, image.code[n] + if list.is_some() { image.start } else { image.next });
        }
        // at most 100 ms of the chip's time
        Machine::run(self, 60_000_000)?;
        Ok(self.now - from)
    }
}
