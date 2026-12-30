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

/// Largest difference of every tensor from `want`, stop by stop: name, difference, largest value.
pub fn compare(chip: &mut dyn Chip, image: &Image, picture: &[u8], want: &[Vec<f32>]) -> R<Vec<(String, f32, f32)>> {
    let (at, b) = image.input.picture(picture)?;
    chip.write(at, &b)?;
    let mut out = vec![];
    for (k, s) in image.steps.iter().enumerate() {
        chip.go(image, (k == 0).then_some(image.list))?;
        let Some((t, port)) = &s.tensor else { continue };
        let got = port.values(&chip.read(port.view.at, port.span())?);
        let far = got.iter().zip(&want[*t]).map(|(a, b)| (a - b).abs()).fold(0.0f32, |m, x| if x.is_nan() { x } else { m.max(x) });
        out.push((s.name.clone(), far, want[*t].iter().fold(0.0f32, |m, x| m.max(x.abs()))));
    }
    Ok(out)
}

/// The same picture on two chips: stop by stop the name, the bytes of the finished tensor and how many of them differ,
/// and the cycles of both.
pub struct Same {
    pub name: String,
    pub bytes: usize,
    pub different: usize,
    pub cycles: [u64; 2],
}

pub fn same(a: &mut dyn Chip, b: &mut dyn Chip, image: &Image, picture: &[u8]) -> R<Vec<Same>> {
    let (at, p) = image.input.picture(picture)?;
    a.write(at, &p)?;
    b.write(at, &p)?;
    image.steps.iter().enumerate().map(|(k, s)| {
        let list = (k == 0).then_some(image.list);
        let cycles = [a.go(image, list)?, b.go(image, list)?];
        let (bytes, different) = match &s.tensor {
            None => (0, 0),
            Some((_, port)) => {
                let (x, y) = (a.read(port.view.at, port.span())?, b.read(port.view.at, port.span())?);
                (x.len(), x.iter().zip(&y).filter(|(x, y)| x != y).count())
            }
        };
        Ok(Same { name: s.name.clone(), bytes, different, cycles })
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
