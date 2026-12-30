//! What the numbers of a network say: the likeliest classes of a picture, or the things in it with a box around each.
//!
//! The facts for this come with the network, as lines of its text (`image::Image::notes`): `class NAME` for every class in
//! the order of the channels. A network that finds things has besides `bar SCORE` for every class, `stride PIXELS`
//! (distance of two cells), `box exp UNIT` or `box relu UNIT`, `overlap SHARE`. A cell then holds one number per class
//! (its sigmoid is the score) and four numbers v: the box reaches from the middle of the cell e^v (or v, at least 0) times
//! UNIT pixels to the left, to the top, to the right and to the bottom.

use crate::image::Image;
use crate::net::Shape;
use crate::plan::R;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub class: usize,
    /// 0 to 1.
    pub score: f32,
    /// Left, top, right, bottom in pixels of the network's picture; nothing when the network names the whole picture.
    pub area: Option<[f32; 4]>,
}

#[derive(Clone, Debug, PartialEq)]
struct Boxes {
    bars: Vec<f32>,
    stride: f32,
    exp: bool,
    unit: f32,
    overlap: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reader {
    pub classes: Vec<String>,
    /// Channels, rows and columns of the output, columns and rows of the picture.
    out: Shape,
    size: [f32; 2],
    boxes: Option<Boxes>,
}

/// Classes that are named when the network looks at the whole picture.
const BEST: usize = 3;

/// Common area of two boxes divided by the area of both together.
fn overlap(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let area = |x: &[f32; 4]| (x[2] - x[0]).max(0.0) * (x[3] - x[1]).max(0.0);
    let both = area(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]);
    both / (area(a) + area(b) - both).max(f32::MIN_POSITIVE)
}

/// How much of box `a` lies in box `b`.
fn inside(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let area = |x: &[f32; 4]| (x[2] - x[0]).max(0.0) * (x[3] - x[1]).max(0.0);
    area(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]) / area(a).max(f32::MIN_POSITIVE)
}

impl Reader {
    pub fn new(i: &Image) -> R<Reader> {
        let all = |key: &str| i.notes.iter().filter(|n| n.0 == key).map(|n| n.1.clone()).collect::<Vec<_>>();
        let number = |key: &str, t: &str| t.parse::<f32>().ok().filter(|x| x.is_finite()).ok_or(format!("the network says \"{key} {t}\""));
        let one = |key: &str| i.note(key).ok_or(format!("the network has no \"{key}\"")).and_then(|t| number(key, t));
        let (mut classes, out) = (all("class"), i.output.shape);
        let boxes = match i.note("box") {
            None => None,
            Some(t) => {
                let (kind, unit) = t.split_once(' ').ok_or("the network has no unit for its boxes")?;
                let bars = all("bar").iter().map(|t| number("bar", t)).collect::<R<Vec<_>>>()?;
                if classes.is_empty() || bars.len() != classes.len() || out.c != classes.len() + 4 || !["exp", "relu"].contains(&kind) {
                    return Err(format!("{} classes, {} bars, {} numbers for a cell, box {t}: this does not fit together", classes.len(), bars.len(), out.c));
                }
                Some(Boxes { bars, stride: one("stride")?, exp: kind == "exp", unit: number("box", unit)?, overlap: one("overlap")? })
            }
        };
        if boxes.is_none() && classes.len() != out.count() {
            classes = (0..out.count()).map(|k| k.to_string()).collect();
        }
        Ok(Reader { classes, out, size: [i.input.shape.w as f32, i.input.shape.h as f32], boxes })
    }

    /// From the output (channel, row, column) to what it says, the surest first.
    pub fn read(&self, y: &[f32]) -> Vec<Found> {
        let mut found: Vec<Found> = match &self.boxes {
            Some(b) => self.cells(b, y),
            // one class has no other to be compared with: its sigmoid, as in a cell
            None if y.len() == 1 => vec![Found { class: 0, score: 1.0 / (1.0 + (-y[0]).exp()), area: None }],
            None => {
                let top = y.iter().fold(f32::NEG_INFINITY, |m, x| m.max(*x));
                let e: Vec<f32> = y.iter().map(|x| (x - top).exp()).collect();
                let sum: f32 = e.iter().sum();
                e.iter().enumerate().map(|(class, e)| Found { class, score: e / sum, area: None }).collect()
            }
        };
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
        let Some(b) = &self.boxes else {
            found.truncate(BEST);
            return found;
        };
        Self::once(found, b.overlap)
    }

    /// Several looks at one picture as one: boxes in its pixels, and whether the edge of a look cut the thing off. What is cut
    /// off and lies in a box of the same class that is not, is that thing: it leaves its score, if that is higher.
    pub fn join(&self, looks: Vec<(Found, bool)>) -> Vec<Found> {
        let (cut, mut found): (Vec<_>, Vec<_>) = looks.into_iter().partition(|(_, cut)| *cut);
        for (f, _) in cut {
            let whole = found.iter_mut().filter(|(w, cut)| !cut && w.class == f.class).find(|(w, _)| w.area.zip(f.area).is_some_and(|(w, f)| inside(&f, &w) > 0.7));
            match whole {
                Some((w, _)) => w.score = w.score.max(f.score),
                None => found.push((f, true)),
            }
        }
        let mut found: Vec<Found> = found.into_iter().map(|(f, _)| f).collect();
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
        Self::once(found, self.boxes.as_ref().map_or(1.0, |b| b.overlap))
    }

    /// Of boxes of one class that overlap only the surest.
    fn once(found: Vec<Found>, most: f32) -> Vec<Found> {
        let mut kept: Vec<Found> = vec![];
        for f in found {
            let again = |k: &&Found| k.class == f.class && k.area.zip(f.area).is_some_and(|(k, f)| overlap(&k, &f) > most);
            if kept.iter().find(again).is_none() {
                kept.push(f);
            }
        }
        kept
    }

    fn cells(&self, b: &Boxes, y: &[f32]) -> Vec<Found> {
        let (n, Shape { h, w, .. }) = (self.classes.len(), self.out);
        let mut found = vec![];
        for cell in 0..h * w {
            let at = |channel: usize| y[channel * h * w + cell];
            let middle = [(cell % w) as f32 + 0.5, (cell / w) as f32 + 0.5].map(|x| x * b.stride);
            // a value that is not a number never reaches a bar
            for (class, bar) in b.bars.iter().enumerate() {
                let score = 1.0 / (1.0 + (-at(class)).exp());
                if score >= *bar {
                    let side = |k: usize| {
                        let v = at(n + k);
                        let far = b.unit * if b.exp { v.exp() } else { v.max(0.0) };
                        let at = middle[k % 2] + if k < 2 { -far } else { far };
                        at.clamp(0.0, self.size[k % 2])
                    };
                    found.push(Found { class, score, area: Some(std::array::from_fn(side)) });
                }
            }
        }
        found
    }

    pub fn name(&self, f: &Found) -> &str {
        &self.classes[f.class]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Port;
    use crate::plan::View;

    fn image(notes: &[(&str, &str)], c: usize, h: usize, w: usize) -> Image {
        let port = |c, h, w| Port { view: View { at: 0, pixel: 0, row: 0, bytes: false }, shape: Shape { c, h, w }, factor: 1.0, memory: (0, 0) };
        let notes = notes.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Image { parts: vec![], input: port(3, 32, 64), output: port(c, h, w), code: [0; 12], start: 0, next: 0, stop: 0, flags: 0, list: 0, end: 0, steps: vec![], notes }
    }

    #[test]
    fn several_looks_at_one_picture() {
        let notes = [("class", "person"), ("class", "car"), ("bar", "0.5"), ("bar", "0.5"), ("stride", "16"), ("box", "relu 8"), ("overlap", "0.5")];
        let r = Reader::new(&image(&notes, 6, 2, 4)).unwrap();
        let f = |class, score, area| Found { class, score, area: Some(area) };
        let car = [100.0, 0.0, 300.0, 100.0];
        let said = r.join(vec![
            (f(1, 0.6, car), false),
            (f(1, 0.9, [100.0, 0.0, 180.0, 100.0]), true), // the left piece of the car
            (f(0, 0.8, [110.0, 10.0, 130.0, 90.0]), true), // another class
            (f(1, 0.7, [310.0, 0.0, 380.0, 60.0]), true),  // a piece of a car nobody saw whole
            (f(0, 0.7, [111.0, 10.0, 131.0, 90.0]), false), // the same person, not cut off: takes over the higher score
        ]);
        assert_eq!(said, [f(1, 0.9, car), f(0, 0.8, [111.0, 10.0, 131.0, 90.0]), f(1, 0.7, [310.0, 0.0, 380.0, 60.0])]);
    }

    #[test]
    fn a_picture_gets_its_likeliest_classes() {
        let r = Reader::new(&image(&[("class", "cat"), ("class", "other animal")], 2, 1, 1)).unwrap();
        let f = r.read(&[0.0, 3.0f32.ln()]);
        assert_eq!((r.name(&f[0]), r.name(&f[1])), ("other animal", "cat"));
        assert!((f[0].score - 0.75).abs() < 1e-6 && (f[1].score - 0.25).abs() < 1e-6);
        // no names: numbers
        let r = Reader::new(&image(&[], 5, 1, 1)).unwrap();
        assert_eq!(r.read(&[0.0, 1.0, 9.0, 2.0, 3.0]).iter().map(|f| r.name(f)).collect::<Vec<_>>(), ["2", "4", "3"]);
        // one number alone is yes or no, not always yes
        let r = Reader::new(&image(&[("class", "person")], 1, 1, 1)).unwrap();
        let score = |y: f32| r.read(&[y])[0].score;
        assert!(score(-20.0) < 1e-6 && (score(-(3.0f32.ln())) - 0.25).abs() < 1e-6 && score(0.0) == 0.5 && score(20.0) > 0.999, "{} {}", score(-20.0), score(0.0));
    }

    #[test]
    fn cells_become_boxes() {
        let notes = [("class", "person"), ("class", "car"), ("bar", "0.5"), ("bar", "0.9"), ("stride", "16"), ("box", "relu 8"), ("overlap", "0.5")];
        let r = Reader::new(&image(&notes, 6, 2, 4)).unwrap();
        // 8 cells; nothing anywhere
        let mut y = vec![-9.0; 6 * 8];
        assert_eq!(r.read(&y), []);
        // person in row 1, column 1 (middle 24, 24) and, weaker, in column 2 with nearly the same box; car below its bar
        let mut put = |cell: usize, v: [f32; 6]| (0..6).for_each(|c| y[c * 8 + cell] = v[c]);
        put(5, [2.0, 2.0, 2.0, 1.0, 1.0, 5.0]);
        put(6, [1.0, -9.0, 3.9, 1.0, -1.0, 5.0]);
        put(0, [0.5, -9.0, 0.0, 0.0, 1.0, 1.0]);
        let f = r.read(&y);
        assert_eq!(f.iter().map(|f| (r.name(f), f.area.unwrap())).collect::<Vec<_>>(), [
            ("person", [8.0, 16.0, 32.0, 32.0]),
            ("person", [8.0, 8.0, 16.0, 16.0]),
        ]);
        assert!((f[0].score - 0.880797).abs() < 1e-5);
        let e = Reader::new(&image(&[&notes[..5], &[("box", "exp 8"), ("overlap", "0.5")]].concat(), 6, 2, 4)).unwrap();
        let mut y = vec![f32::NAN; 6 * 8];
        [5.0, 5.0, 0.0, 0.0, 2.0f32.ln(), 0.0].iter().enumerate().for_each(|(c, v)| y[c * 8 + 1] = *v);
        assert_eq!(e.read(&y).iter().map(|f| f.area.unwrap()).collect::<Vec<_>>(), [[16.0, 0.0, 40.0, 16.0]; 2]);
    }

    #[test]
    fn facts_that_do_not_fit_are_refused() {
        let notes = [("class", "a"), ("bar", "0.5"), ("stride", "16"), ("box", "exp 16"), ("overlap", "0.5")];
        assert!(Reader::new(&image(&notes, 5, 1, 1)).is_ok());
        assert!(Reader::new(&image(&notes, 6, 1, 1)).is_err());
        assert!(Reader::new(&image(&notes[..4], 5, 1, 1)).is_err());
        assert!(Reader::new(&image(&[&notes[..3], &[("box", "sqrt 16"), ("overlap", "1")]].concat(), 5, 1, 1)).is_err());
        assert!(Reader::new(&image(&[&notes[2..], &[("class", "a"), ("bar", "x")]].concat(), 5, 1, 1)).is_err());
    }
}
