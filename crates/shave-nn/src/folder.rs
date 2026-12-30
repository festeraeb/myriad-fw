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

/// A text in JSON from behind its first quote: what it says, and what follows it.
fn text(t: &str) -> Option<(String, &str)> {
    fn four(c: &mut std::str::Chars) -> Option<u16> {
        let (h, rest) = c.as_str().split_at_checked(4)?;
        *c = rest.chars();
        u16::from_str_radix(h, 16).ok()
    }
    let mut out = String::new();
    let mut c = t.chars();
    loop {
        out.push(match c.next()? {
            '"' => return Some((out, c.as_str())),
            '\\' => match c.next()? {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'u' => {
                    let mut all = vec![four(&mut c)?];
                    // a character beyond the first 65536 is written as two halves
                    if (0xD800..0xDC00).contains(&all[0]) && (c.next()?, c.next()?) == ('\\', 'u') {
                        all.push(four(&mut c)?);
                    }
                    char::decode_utf16(all).next()?.ok()?
                }
                e => ['"', '\\', '/'].contains(&e).then_some(e)?,
            },
            plain => plain,
        });
    }
}

/// What follows the value at the start of `t`, however deep that goes.
fn behind(mut t: &str) -> Option<&str> {
    let mut depth = 0;
    loop {
        t = t.trim_start_matches(|c: char| c.is_whitespace() || (depth > 0 && (c == ',' || c == ':')));
        t = match t.chars().next()? {
            '"' => text(&t[1..])?.1,
            c @ ('[' | '{' | ']' | '}') => {
                depth += if c == '[' || c == '{' { 1 } else { -1 };
                &t[1..]
            }
            _ => &t[t.find(|c: char| c.is_whitespace() || [',', ']', '}'].contains(&c))?..],
        };
        if depth <= 0 {
            return Some(t);
        }
    }
}

/// The value of a key of the outermost object in a JSON file, from its first character on.
fn find<'a>(json: &'a str, name: &str) -> Option<&'a str> {
    let mut t = json.trim_start().strip_prefix('{')?;
    loop {
        t = t.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        let (key, rest) = text(t.strip_prefix('"')?)?;
        let value = rest.trim_start().strip_prefix(':')?.trim_start();
        if key == name {
            return Some(value);
        }
        t = behind(value)?;
    }
}

/// The list `"name": [..]`, item by item; items are numbers or texts.
fn list(json: &str, name: &str) -> Option<Vec<String>> {
    let mut t = find(json, name)?.strip_prefix('[')?;
    let mut out = vec![];
    loop {
        t = t.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if t.starts_with(']') {
            return Some(out);
        }
        let (item, rest) = match t.strip_prefix('"') {
            Some(q) => text(q)?,
            None => t.split_at_checked(t.find([',', ']'])?).map(|(a, b)| (a.trim().to_string(), b))?,
        };
        out.push(item);
        t = rest;
    }
}

/// The number or text `"name": ..`.
fn item(json: &str, name: &str) -> Option<String> {
    let t = find(json, name)?;
    Some(match t.strip_prefix('"') {
        Some(q) => text(q)?.0,
        None => t[..t.find([',', '}', '\n'])?].trim().into(),
    })
}

/// The facts for `found` and `picture`, one to a line of the compiled network's text (so none has a line break in it).
fn notes(meta: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = ["fit", "parts"].iter().filter_map(|k| Some((k.to_string(), item(meta, k)?))).collect();
    for (from, to) in [("classes", "class"), ("bars", "bar")] {
        out.extend(list(meta, from).unwrap_or_default().into_iter().map(|x| (to.to_string(), x)));
    }
    if let Some(function) = item(meta, "box_function") {
        let get = |name: &str| item(meta, name).unwrap_or_default();
        out.extend([("stride", get("stride")), ("box", format!("{function} {}", get("box_unit"))), ("overlap", get("overlap"))].map(|(k, v)| (k.into(), v)));
    }
    out.iter_mut().for_each(|n| n.1 = n.1.replace(char::is_control, " "));
    out
}

impl Folder {
    pub fn open(dir: impl Into<PathBuf>) -> R<Folder> {
        let dir = dir.into();
        let float = Net::from_onnx(&onnx::read(&read(dir.join("model.onnx"))?)?)?;
        let meta = String::from_utf8(read(dir.join("meta.json"))?).map_err(|e| e.to_string())?;
        if behind(&meta).is_none_or(|rest| !rest.trim().is_empty()) {
            return Err("meta.json is not JSON".into());
        }
        let numbers = |name: &str| -> R<Vec<f32>> {
            let l = list(&meta, name).ok_or(format!("meta.json: no {name}"))?;
            l.iter().map(|x| x.parse().map_err(|_| format!("meta.json: {name}: {x}"))).collect()
        };
        let (mean, scale) = (numbers("mean")?, numbers("scale")?);
        let colours = float.tensors[float.input].1.c;
        if mean.len() != colours || scale.len() != colours || !mean.iter().chain(&scale).all(|x| x.is_finite()) || scale.contains(&0.0) {
            return Err(format!("meta.json: mean {mean:?} and scale {scale:?} for {colours} values per pixel"));
        }
        let mut net = float.clone();
        net.take_bytes(&mean, &scale)?;
        // a network without right answers (a detector) has no such file
        let labels = std::fs::read_to_string(dir.join("labels.csv")).unwrap_or_default();
        let labels = labels.lines().skip(1).filter_map(|l| l.split(',').nth(1)?.parse().ok()).collect();
        Ok(Folder { dir, float, net, mean, scale, labels, classes: list(&meta, "classes").unwrap_or_default(), notes: notes(&meta) })
    }

    /// Input of picture `k` as the network in the file wants it.
    pub fn input(&self, k: usize) -> R<Vec<f32>> {
        self.numbers(self.dir.join(format!("inputs/{k:03}.f32")), self.net.input)
    }
    pub fn output(&self, k: usize) -> R<Vec<f32>> {
        self.numbers(self.dir.join(format!("outputs/{k:03}.f32")), self.net.output)
    }

    /// The file has as many numbers as the tensor.
    fn numbers(&self, p: PathBuf, tensor: usize) -> R<Vec<f32>> {
        let (x, n) = (floats(&p)?, self.net.tensors[tensor].1.count());
        if x.len() == n { Ok(x) } else { Err(format!("{}: {} numbers instead of {n}", p.display(), x.len())) }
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
            Ok(list) => (kept, list.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "f32")).count()),
            Err(_) => (self.dir.join("inputs"), 4),
        };
        let mut r: Option<Ranges> = None;
        let pictures: Vec<usize> = (0..n.unwrap_or(all)).collect();
        for some in pictures.chunks(8) {
            let parts: Vec<Ranges> = std::thread::scope(|s| {
                let all: Vec<_> = some.iter().map(|k| (k, &dir)).map(|(k, dir)| s.spawn(move || -> R<Ranges> {
                    let mut r = Ranges::default();
                    r.add(&self.net, &self.net.run(&self.unit(&self.to_bytes(&self.numbers(dir.join(format!("{k:03}.f32")), self.net.input)?))));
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
        let (names, numbers) = (self.classes.len(), self.net.tensors[self.net.output].1.count());
        if names > 0 && names != numbers && !self.notes.iter().any(|n| n.0 == "box") {
            return Err(format!("meta.json: {names} classes for a network that gives {numbers} numbers"));
        }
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
        // the way other programs write names: everything beyond ASCII as numbers, quotes with a backslash
        let j = r#"{"classes": ["caf\u00e9", "a \"b\", c", "\ud83e\udd8c \\ \/", "\u5bb6"], "fit": "crop\t0.5"}"#;
        assert_eq!(list(j, "classes").unwrap(), ["café", "a \"b\", c", "🦌 \\ /", "家"]);
        assert_eq!(item(j, "fit").unwrap(), "crop\t0.5");
        // the name of a key as a text, and as a key further inside
        let j = r#"{"classes": ["fit", "scale"], "training": {"scale": [9], "fit": "bars 1", "x": [{"y": "]}"}]}, "fit": "crop 0.875", "scale": [1]}"#;
        assert_eq!((item(j, "fit").unwrap(), list(j, "scale").unwrap()), ("crop 0.875".into(), vec!["1".into()]));
        assert_eq!((item(j, "y"), item(j, "bars")), (None, None));
        assert_eq!(behind(&format!(" {j}\n")), Some("\n"));
        for bad in ["", "{", r#"{"a": [1, 2}"#, r#"{"a": "b}"#, r#"{"a": "\x"}"#, r#"{"a": "\ud83e"}"#] {
            assert!(behind(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn as_many_names_as_numbers() {
        use crate::net::{Layer, Op, Shape, Window};
        let shape = |c| Shape { c, h: 1, w: 1 };
        let win = Window { kh: 1, kw: 1, sh: 1, sw: 1, pad: [0; 4] };
        let op = Op::Conv { win, depthwise: false, weights: vec![0.5; 9], bias: vec![0.0; 3], lo: 0.0, hi: 1.0 };
        let net = Net { tensors: vec![("x".into(), shape(3)), ("y".into(), shape(3))], layers: vec![Layer { name: "l".into(), op, inputs: vec![0], output: 1 }], output: 1, ..Default::default() };
        let mut r = Ranges::default();
        r.add(&net, &net.run(&[0.5; 3]));
        let with = |names: &[&str], notes: Vec<(String, String)>| {
            let classes = names.iter().map(|n| n.to_string()).collect();
            Folder { dir: "".into(), float: net.clone(), net: net.clone(), mean: vec![], scale: vec![], labels: vec![], classes, notes }.compile(&r, &Options::default())
        };
        assert!(with(&[], vec![]).is_ok() && with(&["a", "b", "c"], vec![]).is_ok());
        // these were left away without a word
        assert!(with(&["a", "b"], vec![]).unwrap_err().contains("2 classes"));
        // with boxes there are 4 numbers more, and `found` looks at that
        assert!(with(&["a", "b"], vec![("box".into(), "exp 8".into())]).is_ok());
    }

    #[test]
    fn names_stay_one_line_each() {
        let text: Vec<String> = notes(r#"{"classes": ["a\nb", "c\r\n"], "fit": "stretch"}"#).iter().map(|(k, v)| format!("{k} {v}")).collect();
        assert_eq!(text, ["fit stretch", "class a b", "class c  "]);
    }

    #[test]
    fn facts_for_boxes() {
        let j = "{\"classes\": [\"a\", \"b c\"],\n \"bars\": [0.5, 0.25],\n \"stride\": 16, \"box_function\": \"exp\",\n\"box_unit\": 8,\"overlap\": 0.5, \"parts\": 0.6\n}";
        let text: Vec<String> = notes(j).iter().map(|(k, v)| format!("{k} {v}")).collect();
        assert_eq!(text, ["parts 0.6", "class a", "class b c", "bar 0.5", "bar 0.25", "stride 16", "box exp 8", "overlap 0.5"]);
        assert_eq!(notes("{\"mean\": [0]}"), []);
    }
}
