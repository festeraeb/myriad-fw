//! Pictures: read from a stream, and fitted into the size a network wants.
//!
//! The stream is one PPM file after the other ("P6", 1 byte per colour), which ffmpeg writes from any picture or film:
//! `ffmpeg -i FILE -f image2pipe -c:v ppm -`.

use crate::image::Image;
use crate::net::Shape;
use crate::plan::R;
use std::io::{Read, Write};

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    /// 3 bytes per pixel, row by row.
    pub rgb: Vec<u8>,
}

/// How a picture gets the size of the network's input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    /// All of it, proportions kept, the rest filled with this grey.
    Bars(u8),
    /// All of it, proportions not kept.
    Stretch,
    /// The middle: the network's input covers this share of the shorter side.
    Crop(f32),
}

/// Where a pixel of the network's input lies in the picture: x = (column - from[0]) * step[0].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    from: [f32; 2],
    step: [f32; 2],
    size: [f32; 2],
}

impl Place {
    /// A box in the network's input as a box in the picture.
    pub fn back(&self, area: [f32; 4]) -> [f32; 4] {
        std::array::from_fn(|k| ((area[k] - self.from[k % 2]) * self.step[k % 2]).clamp(0.0, self.size[k % 2]))
    }
}

/// Largest side of a picture that is read.
const LARGEST: usize = 20_000;

impl Fit {
    /// From the network's text: `fit bars 114`, `fit stretch` or `fit crop 0.875`. A network that finds things gets bars
    /// when it says nothing, any other the whole picture stretched.
    pub fn of(i: &Image) -> R<Fit> {
        let t = i.note("fit").unwrap_or(if i.note("box").is_some() { "bars 114" } else { "stretch" });
        let bad = || format!("the network says \"fit {t}\"");
        match t.split_once(' ').unwrap_or((t, "")) {
            ("stretch", "") => Ok(Fit::Stretch),
            ("bars", g) => g.parse().map(Fit::Bars).map_err(|_| bad()),
            ("crop", s) => s.parse().ok().filter(|s| (0.1..=1.0).contains(s)).map(Fit::Crop).ok_or_else(bad),
            _ => Err(bad()),
        }
    }
}

/// For every new pixel the first old one and the weights of those that make it up (a triangle as wide as the step, or
/// two pixels when the picture grows): `n` new pixels show the old ones from `from` on, each `step` wide.
fn weights(n: usize, from: f32, step: f32, old: usize) -> Vec<(usize, Vec<f32>)> {
    let half = step.max(1.0);
    (0..n).map(|k| {
        let middle = from + (k as f32 + 0.5) * step;
        let first = ((middle - half + 0.5).max(0.0) as usize).min(old - 1);
        let end = ((middle + half + 0.5) as usize).clamp(first + 1, old);
        let w: Vec<f32> = (first..end).map(|x| (1.0 - ((x as f32 + 0.5 - middle) / half).abs()).max(0.0)).collect();
        let sum: f32 = w.iter().sum();
        // at the very edge no pixel may be near enough: take the nearest
        if sum > 0.0 { (first, w.iter().map(|w| w / sum).collect()) } else { (first, vec![1.0]) }
    }).collect()
}

impl Picture {
    /// The next picture of the stream, or nothing at its end. The first lines are read byte by byte: a file or a pipe wants a
    /// buffer in front.
    pub fn read(from: &mut impl Read) -> R<Option<Picture>> {
        let mut numbers = vec![];
        let mut word = |first: bool| -> R<Option<String>> {
            let mut t = String::new();
            let mut note = false;
            loop {
                let mut b = [0];
                match from.read(&mut b).map_err(|e| e.to_string())? {
                    0 if first && t.is_empty() => return Ok(None),
                    0 => return Err("the picture ends in its first line".into()),
                    _ => {}
                }
                match b[0] {
                    b'\n' if note => note = false,
                    _ if note => {}
                    b'#' if t.is_empty() => note = true,
                    c if c.is_ascii_whitespace() => {
                        if !t.is_empty() {
                            return Ok(Some(t));
                        }
                    }
                    c if t.len() < 8 => t.push(c as char),
                    _ => return Err("this is not a PPM picture".into()),
                }
            }
        };
        match word(true)? {
            None => return Ok(None),
            Some(t) if t == "P6" => {}
            Some(_) => return Err("this is not a PPM picture (P6)".into()),
        }
        for _ in 0..3 {
            let t = word(false)?.unwrap_or_default();
            numbers.push(t.parse::<usize>().map_err(|_| format!("a PPM picture with the size \"{t}\""))?);
        }
        let [w, h, 255] = numbers[..] else { return Err("a PPM picture must have 1 byte per colour".into()) };
        if !(1..=LARGEST).contains(&w) || !(1..=LARGEST).contains(&h) {
            return Err(format!("a picture of {w} x {h} pixels"));
        }
        let mut rgb = vec![];
        from.by_ref().take((3 * w * h) as u64).read_to_end(&mut rgb).map_err(|e| e.to_string())?;
        if rgb.len() != 3 * w * h {
            return Err(format!("a picture of {w} x {h} pixels ends after {} bytes", rgb.len()));
        }
        Ok(Some(Picture { w, h, rgb }))
    }

    pub fn write(&self, to: &mut impl Write) -> std::io::Result<()> {
        write!(to, "P6\n{} {}\n255\n", self.w, self.h)?;
        to.write_all(&self.rgb)
    }

    /// The four corners of the picture, each this share of its width and height, and where each begins.
    pub fn corners(&self, share: f64) -> [(Picture, [f32; 2]); 4] {
        let [w, h] = [self.w, self.h].map(|n| ((n as f64 * share) as usize).clamp(1, n));
        [(0, 0), (0, self.h - h), (self.w - w, 0), (self.w - w, self.h - h)].map(|(x, y)| {
            let rgb = (y..y + h).flat_map(|y| &self.rgb[3 * (y * self.w + x)..][..3 * w]).copied().collect();
            (Picture { w, h, rgb }, [x as f32, y as f32])
        })
    }

    /// What the network gets: 1 byte per value, 3 colours or 1 grey. And where its pixels lie in this picture.
    pub fn fit(&self, to: Shape, how: Fit) -> (Vec<u8>, Place) {
        let (size, new) = ([self.w as f32, self.h as f32], [to.w, to.h]);
        // the part of the input that shows the picture, and the old pixels for one new pixel
        let each = [size[0] / to.w as f32, size[1] / to.h as f32];
        let (part, step, first) = match how {
            Fit::Stretch => (new, each, [0.0; 2]),
            Fit::Bars(_) => {
                let s = each[0].max(each[1]);
                let part = [0, 1].map(|k| ((size[k] / s).round() as usize).clamp(1, new[k]));
                (part, [size[0] / part[0] as f32, size[1] / part[1] as f32], [0.0; 2])
            }
            Fit::Crop(share) => {
                let s = each[0].min(each[1]) * share;
                (new, [s; 2], [0, 1].map(|k| (size[k] - s * new[k] as f32) / 2.0))
            }
        };
        let left = [0, 1].map(|k| (new[k] - part[k]) / 2);
        let (across, down) = (weights(part[0], first[0], step[0], self.w), weights(part[1], first[1], step[1], self.h));
        // every row that is needed, made narrow, goes at once into the new rows that show some of it
        let mut sums = vec![0.0f32; 3 * part[0] * part[1]];
        let mut narrow = Vec::with_capacity(3 * part[0]);
        let mut done = 0;
        for y in down[0].0..self.h {
            while down.get(done).is_some_and(|(f, w)| f + w.len() <= y) {
                done += 1;
            }
            if done == down.len() {
                break;
            }
            let row = &self.rgb[3 * self.w * y..][..3 * self.w];
            narrow.clear();
            for (f, w) in &across {
                let mut sum = [0.0f32; 3];
                for (px, w) in row[3 * f..].chunks_exact(3).zip(w) {
                    (0..3).for_each(|c| sum[c] += w * px[c] as f32);
                }
                narrow.extend(sum);
            }
            for (k, (f, w)) in down.iter().enumerate().skip(done).take_while(|(_, (f, _))| *f <= y) {
                sums[3 * part[0] * k..].iter_mut().zip(&narrow).for_each(|(s, x)| *s += w[y - f] * x);
            }
        }
        let grey = if let Fit::Bars(g) = how { g } else { 0 };
        let mut out = vec![grey; to.c * to.w * to.h];
        for y in 0..part[1] {
            for x in 0..part[0] {
                let px: [f32; 3] = std::array::from_fn(|c| sums[3 * (y * part[0] + x) + c]);
                let at = to.c * ((y + left[1]) * to.w + x + left[0]);
                if to.c == 1 {
                    out[at] = (0.299 * px[0] + 0.587 * px[1] + 0.114 * px[2]).round() as u8;
                } else {
                    (0..3).for_each(|c| out[at + c] = px[c].round() as u8);
                }
            }
        }
        (out, Place { from: [0, 1].map(|k| left[k] as f32 - first[k] / step[k]), step, size })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> Picture {
        Picture { w, h, rgb: (0..w * h).flat_map(|k| f(k % w, k / w)).collect() }
    }

    #[test]
    fn a_stream_of_pictures() {
        let (a, b) = (plain(3, 2, |x, y| [x as u8, y as u8, b'#']), plain(1, 1, |_, _| [10, 13, 32]));
        let mut s = vec![];
        a.write(&mut s).unwrap();
        s.extend(b"P6 # made by hand\n# another line\n1\t1 255\n\x0a\x0d\x20");
        let mut r = &s[..];
        assert_eq!(Picture::read(&mut r), Ok(Some(a)));
        assert_eq!(Picture::read(&mut r), Ok(Some(b)));
        assert_eq!(Picture::read(&mut r), Ok(None));
        for bad in [&b"P5\n1 1\n255\n\0"[..], b"P6\n1 1\n65535\n\0\0\0\0\0\0", b"P6\n2 1\n255\nabc", b"P6\n0 1\n255\n", b"P6\n1", b"GIF89a_and_so_on"] {
            assert!(Picture::read(&mut &bad[..]).is_err(), "{:?}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn a_wide_picture_gets_bars() {
        // 8 x 2 into 4 x 4: 4 x 1 pixels, each the middle of 2 x 2, one and a half rows of grey above (rounded down)
        let p = plain(8, 2, |x, _| [10 * (x / 2) as u8 + 50; 3]);
        let (b, place) = p.fit(Shape { c: 3, h: 4, w: 4 }, Fit::Bars(114));
        let rows: Vec<&[u8]> = b.chunks_exact(12).collect();
        assert!(rows[0].iter().chain(rows[2]).chain(rows[3]).all(|x| *x == 114), "{rows:?}");
        // the triangle reaches into the neighbours; the middle of the steps stays
        assert_eq!((rows[1][3], rows[1][6]), (60, 70));
        assert_eq!(place.back([1.0, 1.0, 3.0, 2.0]), [2.0, 0.0, 6.0, 2.0]);
        assert_eq!(place.back([-5.0, 0.0, 99.0, 99.0]), [0.0, 0.0, 8.0, 2.0]);
    }

    #[test]
    fn the_same_size_changes_nothing() {
        let p = plain(5, 4, |x, y| [(50 * x) as u8, (60 * y) as u8, (x * y) as u8]);
        for how in [Fit::Stretch, Fit::Bars(1)] {
            assert_eq!(p.fit(Shape { c: 3, h: 4, w: 5 }, how).0, p.rgb);
        }
        assert_eq!(plain(4, 4, |x, _| [x as u8; 3]).fit(Shape { c: 3, h: 4, w: 4 }, Fit::Crop(1.0)).0[..12], [0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3]);
    }

    #[test]
    fn four_corners() {
        let p = plain(5, 4, |x, y| [x as u8, y as u8, 7]);
        let c = p.corners(0.6);
        assert_eq!(c.each_ref().map(|(p, at)| (p.w, p.h, p.rgb[0], p.rgb[1], *at)),
            [(3, 2, 0, 0, [0.0, 0.0]), (3, 2, 0, 2, [0.0, 2.0]), (3, 2, 2, 0, [2.0, 0.0]), (3, 2, 2, 2, [2.0, 2.0])]);
        assert_eq!(c[3].0.rgb[15..], [4, 3, 7]);
        assert_eq!(plain(1, 1, |_, _| [9; 3]).corners(0.3)[3], (plain(1, 1, |_, _| [9; 3]), [0.0, 0.0]));
    }

    #[test]
    fn the_middle_and_grey() {
        // 6 x 4, the inner 2 x 2 of the middle 4 x 4 is red
        let p = plain(6, 4, |x, y| if (2..4).contains(&x) && (1..3).contains(&y) { [255, 0, 0] } else { [0, 0, 255] });
        let (b, place) = p.fit(Shape { c: 3, h: 2, w: 2 }, Fit::Crop(0.5));
        assert_eq!(b, [255, 0, 0].repeat(4));
        assert_eq!(place.back([0.0, 0.0, 2.0, 2.0]), [2.0, 1.0, 4.0, 3.0]);
        assert_eq!(p.fit(Shape { c: 1, h: 2, w: 2 }, Fit::Crop(0.5)).0, [76; 4]);
    }

    /// Far apart in both directions: done row by row this needs no more than the picture and what comes out.
    #[test]
    fn a_strip_becomes_very_wide() {
        let p = plain(1, 20_000, |_, y| [(y / 100) as u8; 3]);
        let (b, _) = p.fit(Shape { c: 1, h: 2, w: 65_536 }, Fit::Stretch);
        assert_eq!((b.len(), b[0], b[65_535], b[65_536]), (131_072, b[65_535], b[0], b[131_071]));
        assert!(b[0] > 40 && b[0] < 80 && b[65_536] > 120 && b[65_536] < 160, "{} {}", b[0], b[65_536]);
    }
}
