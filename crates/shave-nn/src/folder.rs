//! A folder with a network and pictures to try it on: `model.onnx`, `meta.json` ("mean" and "scale" of the colours, value =
//! (byte - mean) * scale; optional "classes", and for a network that finds things "bars", "stride", "box_function",
//! "box_unit", "overlap", see `found`; "fit", see `picture`), `inputs/000.f32` ..., `outputs/000.f32` ... (32-bit floats, the answers of
//! another program), `labels.csv` (number, class, ...), `ranges.txt` (measured when it is missing, with the pictures in
//! `calibration/` if there are any, otherwise with those in `inputs/`).

use crate::compile::{self, Options, Ranges};
use crate::image::Image;
use crate::net::Net;
use crate::onnx;
use crate::plan::R;
use std::path::{Path, PathBuf};

pub struct Folder {
    dir: PathBuf,
    /// The network as it is in the file, and one that takes the bytes of a picture.
    pub float: Net,
    pub net: Net,
    mean: Vec<f32>,
    scale: Vec<f32>,
    pub labels: Vec<usize>,
    pub classes: Vec<String>,
    /// What goes along with the compiled network for whoever reads its answers (`found`).
    pub notes: Vec<(String, String)>,
}

fn read(p: impl AsRef<Path>) -> R<Vec<u8>> {
    std::fs::read(&p).map_err(|e| format!("{}: {e}", p.as_ref().display()))
}

fn floats(p: impl AsRef<Path>) -> R<Vec<f32>> {
    Ok(read(p)?.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

/// The list after `"name": [` in a JSON file, item by item; items are numbers or texts without escapes.
fn list(json: &str, name: &str) -> Option<Vec<String>> {
    let mut t = json.split_once(&format!("\"{name}\""))?.1.trim_start().strip_prefix(':')?.trim_start().strip_prefix('[')?;
    let mut out = vec![];
    loop {
        t = t.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if t.starts_with(']') {
            return Some(out);
        }
        let (item, rest) = match t.strip_prefix('"') {
            Some(q) => q.split_once('"')?,
            None => t.split_at(t.find([',', ']'])?),
        };
        out.push(item.trim().into());
        t = rest;
    }
}

/// The number or text after `"name":`.
fn item(json: &str, name: &str) -> Option<String> {
    let t = json.split_once(&format!("\"{name}\""))?.1.trim_start().strip_prefix(':')?.trim_start();
    Some(match t.strip_prefix('"') {
        Some(q) => q.split_once('"')?.0.into(),
        None => t[..t.find([',', '}', '\n'])?].trim().into(),
    })
}

/// The facts for `found` and `picture`, one to a line of the compiled network's text.
fn notes(meta: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = item(meta, "fit").map(|f| ("fit".into(), f)).into_iter().collect();
    for (from, to) in [("classes", "class"), ("bars", "bar")] {
        out.extend(list(meta, from).unwrap_or_default().into_iter().map(|x| (to.to_string(), x)));
    }
    if let Some(function) = item(meta, "box_function") {
        let get = |name: &str| item(meta, name).unwrap_or_default();
        out.extend([("stride", get("stride")), ("box", format!("{function} {}", get("box_unit"))), ("overlap", get("overlap"))].map(|(k, v)| (k.into(), v)));
    }
    out
}

impl Folder {
    pub fn open(dir: impl Into<PathBuf>) -> R<Folder> {
        let dir = dir.into();
        let float = Net::from_onnx(&onnx::read(&read(dir.join("model.onnx"))?)?)?;
        let meta = String::from_utf8(read(dir.join("meta.json"))?).map_err(|e| e.to_string())?;
        let numbers = |name: &str| -> R<Vec<f32>> {
            let l = list(&meta, name).ok_or(format!("meta.json: no {name}"))?;
            l.iter().map(|x| x.parse().map_err(|_| format!("meta.json: {name}: {x}"))).collect()
        };
        let (mean, scale) = (numbers("mean")?, numbers("scale")?);
        let mut net = float.clone();
        net.take_bytes(&mean, &scale)?;
        // a network without right answers (a detector) has no such file
        let labels = std::fs::read_to_string(dir.join("labels.csv")).unwrap_or_default();
        let labels = labels.lines().skip(1).filter_map(|l| l.split(',').nth(1)?.parse().ok()).collect();
        Ok(Folder { dir, float, net, mean, scale, labels, classes: list(&meta, "classes").unwrap_or_default(), notes: notes(&meta) })
    }

    /// Input of picture `k` as the network in the file wants it.
    pub fn input(&self, k: usize) -> R<Vec<f32>> {
        floats(self.dir.join(format!("inputs/{k:03}.f32")))
    }
    pub fn output(&self, k: usize) -> R<Vec<f32>> {
        floats(self.dir.join(format!("outputs/{k:03}.f32")))
    }

    /// Picture `k`: 1 byte per value, colours of a pixel together.
    pub fn picture(&self, k: usize) -> R<Vec<u8>> {
        Ok(self.to_bytes(&self.input(k)?))
    }

    fn to_bytes(&self, x: &[f32]) -> Vec<u8> {
        let c = self.mean.len();
        let area = x.len() / c;
        (0..x.len()).map(|i| (x[i % c * area + i / c] / self.scale[i % c] + self.mean[i % c]).round() as u8).collect()
    }

    /// What `net` wants: byte / 255, colour after colour.
    pub fn unit(&self, picture: &[u8]) -> Vec<f32> {
        let c = self.mean.len();
        let area = picture.len() / c;
        (0..picture.len()).map(|i| picture[i % area * c + i / area] as f32 / 255.0).collect()
    }

    /// Largest values with the first `n` pictures; without `n` those in `ranges.txt`, or of 4 pictures, or of all the
    /// pictures kept for this.
    pub fn ranges(&self, n: Option<usize>) -> R<Ranges> {
        if let (None, Ok(t)) = (n, std::fs::read_to_string(self.dir.join("ranges.txt"))) {
            return Ranges::read(&t);
        }
        let kept = self.dir.join("calibration");
        let (dir, all) = match std::fs::read_dir(&kept) {
            Ok(list) => (kept, list.count()),
            Err(_) => (self.dir.join("inputs"), 4),
        };
        let mut r: Option<Ranges> = None;
        let pictures: Vec<usize> = (0..n.unwrap_or(all)).collect();
        for some in pictures.chunks(8) {
            let parts: Vec<Ranges> = std::thread::scope(|s| {
                let all: Vec<_> = some.iter().map(|k| (k, &dir)).map(|(k, dir)| s.spawn(move || -> R<Ranges> {
                    let mut r = Ranges::default();
                    r.add(&self.net, &self.net.run(&self.unit(&self.to_bytes(&floats(dir.join(format!("{k:03}.f32")))?))));
                    Ok(r)
                })).collect();
                all.into_iter().map(|t| t.join().map_err(|_| "measuring the ranges failed".to_string())?).collect::<R<_>>()
            })?;
            for p in parts {
                match &mut r {
                    Some(r) => r.join(&p),
                    None => r = Some(p),
                }
            }
        }
        r.ok_or("ranges need a picture".into())
    }

    /// The network for the chip, with the facts for whoever reads its answers.
    pub fn compile(&self, r: &Ranges, o: &Options) -> R<Image> {
        let mut i = compile::compile(&self.net, r, o)?;
        i.notes.extend(self.notes.iter().cloned());
        Ok(i)
    }

    pub fn keep(&self, r: &Ranges) -> R<()> {
        let p = self.dir.join("ranges.txt");
        std::fs::write(&p, r.text(&self.net)).map_err(|e| format!("{}: {e}", p.display()))
    }
}

/// Number of the largest value.
pub fn top(x: &[f32]) -> usize {
    (0..x.len()).max_by(|&a, &b| x[a].total_cmp(&x[b])).unwrap_or(0)
}

/// Comparison of answers with those of another program.
#[derive(Clone, Copy, Debug, Default)]
pub struct Score {
    pub pictures: usize,
    pub largest_difference: f32,
    pub same_class: usize,
    pub right_class: usize,
}

/// The larger difference. An answer that is no number is the worst of all; `max` would forget it.
fn worse(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() { f32::NAN } else { a.max(b) }
}

impl Score {
    pub fn add(&mut self, got: &[f32], want: &[f32], label: Option<usize>) {
        self.pictures += 1;
        self.largest_difference = got.iter().zip(want).map(|(a, b)| (a - b).abs()).fold(self.largest_difference, worse);
        self.same_class += usize::from(top(got) == top(want));
        self.right_class += usize::from(Some(top(got)) == label);
    }
    pub fn join(&mut self, o: &Score) {
        self.pictures += o.pictures;
        self.largest_difference = worse(self.largest_difference, o.largest_difference);
        self.same_class += o.same_class;
        self.right_class += o.right_class;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_answer_stays_in_the_score() {
        let mut s = Score::default();
        s.add(&[1.0, f32::NAN, 2.0], &[1.0, 1.0, 1.0], None);
        s.add(&[1.0], &[1.5], None);
        assert!(s.largest_difference.is_nan());
        let mut whole = Score { largest_difference: 0.25, ..Score::default() };
        whole.join(&s);
        whole.join(&Score::default());
        assert!(whole.largest_difference.is_nan() && whole.pictures == 2);
    }

    #[test]
    fn lists_in_json() {
        let j = r#"{"mean": [1.5, 2, -3e-1], "x": 1, "classes" : [ "a, b", "c" ], "none": []}"#;
        assert_eq!(list(j, "mean").unwrap(), ["1.5", "2", "-3e-1"]);
        assert_eq!(list(j, "classes").unwrap(), ["a, b", "c"]);
        assert_eq!(list(j, "none").unwrap(), [""; 0]);
        assert_eq!(list(j, "y"), None);
        assert_eq!(item(j, "x").unwrap(), "1");
    }

    #[test]
    fn facts_for_boxes() {
        let j = "{\"classes\": [\"a\", \"b c\"],\n \"bars\": [0.5, 0.25],\n \"stride\": 16, \"box_function\": \"exp\",\n\"box_unit\": 8,\"overlap\": 0.5\n}";
        let text: Vec<String> = notes(j).iter().map(|(k, v)| format!("{k} {v}")).collect();
        assert_eq!(text, ["class a", "class b c", "bar 0.5", "bar 0.25", "stride 16", "box exp 8", "overlap 0.5"]);
        assert_eq!(notes("{\"mean\": [0]}"), []);
    }
}
