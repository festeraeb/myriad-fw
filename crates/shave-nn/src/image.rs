//! A network ready for the chip: everything that goes into its memory once, and where the picture and the answer lie.
//! Kept in a file, so that whoever runs it needs no compiler.
//!
//! The file is made of 32-bit words, low byte first: "SHVN", version, `start`, `next`, `stop`, `flags`, `list`; where the
//! programs of the 12 SHAVEs begin (12 words); the input and the output with 10 words each (address, bytes per pixel, bytes per row, 1 for bytes or 0 for 16-bit floats,
//! channels, rows, columns, factor as a 32-bit float, address and size of its memory); number of parts, number of stops,
//! bytes of text. Then address and size of every part, the multiply-adds of every stop (low word, high word), the bytes
//! of the parts (each filled up to whole words), and the text: a line with the name of every stop, then lines "key value".

use crate::net::Shape;
use crate::plan::{View, R, SHAVES};

/// A tensor in memory, seen from outside.
#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    pub view: View,
    pub shape: Shape,
    /// Stored value divided by true value.
    pub factor: f32,
    /// All its memory with the border: address and bytes.
    pub memory: (u32, u32),
}

impl Port {
    /// Bytes from the first to the last value.
    pub fn span(&self) -> usize {
        ((self.shape.h as u32 - 1) * self.view.row + self.shape.w as u32 * self.view.pixel) as usize
    }
    /// A picture of 1 byte per value, colours of a pixel together: what is written, and where. The zeros around it are
    /// written too, because the memory may have been used for something else.
    pub fn picture(&self, p: &[u8]) -> R<(u32, Vec<u8>)> {
        let s = self.shape;
        if p.len() != s.count() || !self.view.bytes {
            return Err(format!("the network wants {} x {} pixels of {} bytes", s.w, s.h, s.c));
        }
        let (begin, size) = self.memory;
        let first = (self.view.at - begin) as usize;
        let mut out = vec![0; size as usize];
        for (k, px) in p.chunks_exact(s.c).enumerate() {
            let at = first + k / s.w * self.view.row as usize + k % s.w * self.view.pixel as usize;
            out[at..at + s.c].copy_from_slice(px);
        }
        Ok((begin, out))
    }
    /// True values in the order channel, row, column from the bytes at `view.at`.
    pub fn values(&self, b: &[u8]) -> Vec<f32> {
        let (s, v) = (self.shape, self.view);
        (0..s.count()).map(|n| {
            let (c, y, x) = (n / s.w / s.h, n / s.w % s.h, n % s.w);
            let at = y * v.row as usize + x * v.pixel as usize + c * v.size() as usize;
            let stored = if v.bytes { b[at] as f32 / 255.0 } else { shave_asm::f16::to_f32(u16::from_le_bytes([b[at], b[at + 1]])) };
            stored / self.factor
        }).collect()
    }
}

/// What was done before a stop.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub name: String,
    /// Multiply-adds of its convolutions.
    pub work: u64,
    /// The tensor of the network that is complete now, and where it lies until something else needs the memory.
    pub tensor: Option<(usize, Port)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    /// Everything to write before the first run, by address.
    pub parts: Vec<(u32, Vec<u8>)>,
    pub input: Port,
    pub output: Port,
    /// Where the copy of the programs begins that a SHAVE runs.
    pub code: [u32; SHAVES],
    /// Distances from there: start of a list, after a stop, the stop itself.
    pub start: u32,
    pub next: u32,
    pub stop: u32,
    /// 12 words that must be 0 when a list starts.
    pub flags: u32,
    /// The list of records for a picture.
    pub list: u32,
    /// Every stop of the list.
    pub steps: Vec<Stop>,
    /// What else is good to know: ("softmax", "yes"), and what `found` needs, such as ("class", "cat") for every class.
    pub notes: Vec<(String, String)>,
}

const MAGIC: u32 = u32::from_le_bytes(*b"SHVN");
const VERSION: u32 = 2;
/// Words before the lists of parts and stops.
const HEAD: usize = 7 + SHAVES + 20 + 3;

impl Port {
    fn words(&self) -> [u32; 10] {
        let (v, s) = (self.view, self.shape);
        [v.at, v.pixel, v.row, v.bytes as u32, s.c as u32, s.h as u32, s.w as u32, self.factor.to_bits(), self.memory.0, self.memory.1]
    }
    fn from_words(w: &[u32]) -> Port {
        Port {
            view: View { at: w[0], pixel: w[1], row: w[2], bytes: w[3] != 0 },
            shape: Shape { c: w[4] as usize, h: w[5] as usize, w: w[6] as usize },
            factor: f32::from_bits(w[7]),
            memory: (w[8], w[9]),
        }
    }
}

impl Image {
    pub fn note(&self, key: &str) -> Option<&str> {
        self.notes.iter().find(|n| n.0 == key).map(|n| n.1.as_str())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let text: String = self.steps.iter().map(|s| format!("{}\n", s.name)).chain(self.notes.iter().map(|(k, v)| format!("{k} {v}\n"))).collect();
        let mut w = vec![MAGIC, VERSION, self.start, self.next, self.stop, self.flags, self.list];
        w.extend(self.code);
        w.extend(self.input.words());
        w.extend(self.output.words());
        w.extend([self.parts.len() as u32, self.steps.len() as u32, text.len() as u32]);
        w.extend(self.parts.iter().flat_map(|p| [p.0, p.1.len() as u32]));
        w.extend(self.steps.iter().flat_map(|s| [s.work as u32, (s.work >> 32) as u32]));
        let mut out: Vec<u8> = w.iter().flat_map(|w| w.to_le_bytes()).collect();
        for p in &self.parts {
            out.extend(&p.1);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        out.extend(text.bytes());
        out
    }

    pub fn from_bytes(b: &[u8]) -> R<Image> {
        let short = || "the file of the network is cut off".to_string();
        let word = |k: usize| b.get(4 * k..4 * k + 4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).ok_or_else(short);
        if word(0)? != MAGIC || word(1)? != VERSION {
            return Err("this is not a network for the chip (or one of another version)".into());
        }
        let head: Vec<u32> = (0..HEAD).map(word).collect::<R<_>>()?;
        let ports = 7 + SHAVES;
        let [parts, stops, text] = std::array::from_fn(|k| head[ports + 20 + k] as usize);
        let mut at = 4 * (HEAD + 2 * parts + 2 * stops);
        let mut list = vec![];
        for k in 0..parts {
            let (to, n) = (word(HEAD + 2 * k)?, word(HEAD + 2 * k + 1)? as usize);
            list.push((to, b.get(at..at + n).ok_or_else(short)?.to_vec()));
            at += n.next_multiple_of(4);
        }
        let text = std::str::from_utf8(b.get(at..at + text).ok_or_else(short)?).map_err(|e| e.to_string())?;
        let mut lines = text.lines();
        let steps = (0..stops).map(|k| {
            let w = HEAD + 2 * parts + 2 * k;
            Ok(Stop { name: lines.next().ok_or_else(short)?.into(), work: word(w)? as u64 | (word(w + 1)? as u64) << 32, tensor: None })
        }).collect::<R<_>>()?;
        Ok(Image {
            parts: list,
            input: Port::from_words(&head[ports..ports + 10]),
            output: Port::from_words(&head[ports + 10..ports + 20]),
            code: std::array::from_fn(|n| head[7 + n]),
            start: head[2],
            next: head[3],
            stop: head[4],
            flags: head[5],
            list: head[6],
            steps,
            notes: lines.filter_map(|l| l.split_once(' ')).map(|(k, v)| (k.into(), v.into())).collect(),
        })
    }
}
