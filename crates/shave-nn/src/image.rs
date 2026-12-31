//! A network ready for the chip: everything that goes into its memory once, and where the picture and the answer lie.
//! Kept in a file, so that whoever runs it needs no compiler.
//!
//! The file is made of 32-bit words, low byte first: "SHVN", version, `start`, `next`, `stop`, `flags`, `list`, `end`; where the
//! programs of the 12 SHAVEs begin (12 words); the input and the output with 10 words each (address, bytes per pixel, bytes per row, 1 for bytes or 0 for 16-bit floats,
//! channels, rows, columns, factor as a 32-bit float, address and size of its memory); number of parts, number of stops,
//! bytes of text. Then address and size of every part, the multiply-adds of every stop (low word, high word), the bytes
//! of the parts (each filled up to whole words), the text: a line with the name of every stop, then lines "key value"; and
//! 4 bytes CRC-32 of all that, as in zip files: a damaged program could make the stick hang.

use crate::net::Shape;
use crate::plan::{View, CMX, FAR, FAR_END, R, SHAVES};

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
    /// The bytes of the values alone, from the bytes at `view.at`: what lies between the pixels belongs to others.
    pub fn own(&self, b: &[u8]) -> Vec<u8> {
        let (s, v) = (self.shape, self.view);
        (0..s.h * s.w).flat_map(|k| &b[k / s.w * v.row as usize + k % s.w * v.pixel as usize..][..s.c * v.size() as usize]).copied().collect()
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
    /// What was computed: the tensor, the first of its rows, and where they lie until something else needs the memory.
    pub made: Option<(usize, usize, Port)>,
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
    /// End of the memory it uses, that of its tensors too.
    pub end: u32,
    /// Every stop of the list.
    pub steps: Vec<Stop>,
    /// What else is good to know: ("softmax", "yes"), and what `found` needs, such as ("class", "cat") for every class.
    pub notes: Vec<(String, String)>,
}

/// End of the chip's memory.
pub(crate) const END: u32 = CMX + 0x20_0000;
/// Most stops of one run, as in the program of the LEON.
pub(crate) const STOPS: usize = 250;
const MAGIC: u32 = u32::from_le_bytes(*b"SHVN");
const VERSION: u32 = 4;
/// Words before the lists of parts and stops.
const HEAD: usize = 8 + SHAVES + 20 + 3;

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
    /// Does the tensor lie inside its memory, and that below `end`?
    fn check(&self, end: u32) -> bool {
        let (v, s) = (self.view, self.shape);
        if ![s.c, s.h, s.w].iter().all(|n| (1..=1 << 16).contains(n)) || v.pixel >= 1 << 21 || v.row >= 1 << 21 {
            return false;
        }
        let size = v.size() as u64;
        let last = v.at as u64 + (s.h as u64 - 1) * v.row as u64 + (s.w as u64 - 1) * v.pixel as u64 + s.c as u64 * size;
        inside(self.memory.0, self.memory.1, end) && v.at >= self.memory.0 && last <= self.memory.0 as u64 + self.memory.1 as u64
            && s.c as u64 * size <= v.pixel as u64 && (s.h == 1 || s.w as u64 * v.pixel as u64 <= v.row as u64)
            && self.factor.is_normal() && self.factor > 0.0
    }
}

/// CRC-32 (polynomial 0xEDB88320).
fn crc(b: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|k| (0..8).fold(k as u32, |c, _| c >> 1 ^ 0xEDB8_8320 * (c & 1)));
    !b.iter().fold(u32::MAX, |c, &x| c >> 8 ^ table[(c as u8 ^ x) as usize])
}

fn inside(at: u32, bytes: u32, end: u32) -> bool {
    at >= CMX && at as u64 + bytes as u64 <= end as u64
}

impl Image {
    pub fn note(&self, key: &str) -> Option<&str> {
        self.notes.iter().find(|n| n.0 == key).map(|n| n.1.as_str())
    }

    /// Whatever is written, started or read lies in the memory below `most`. A damaged file must not get as far as the chip.
    pub fn check(&self, most: u32) -> R<()> {
        let end = self.end.min(most);
        let whole = |at: u32, bytes: u32, step: u32| at % step == 0 && inside(at, bytes, end);
        // instructions begin at any byte; only the stop is looked for by its 16 bytes
        let code = |c: &u32| whole(*c, 16, 16) && [(self.start, 1), (self.next, 1), (self.stop, 16)].iter().all(|&(d, step)| d < 1 << 17 && whole(c.wrapping_add(d), 16, step));
        let wrong = |what: &str| Err(format!("the file of the network is damaged: impossible address or size for {what}"));
        if let Some((at, b)) = self.parts.iter().find(|p| {
            let far = p.0 >= FAR && p.0 % 4 == 0 && p.0 as u64 + p.1.len() as u64 <= FAR_END as u64;
            !far && !whole(p.0, p.1.len() as u32, 4)
        }) {
            return wrong(&format!("{} bytes at {at:#x}", b.len()));
        }
        for (good, what) in [
            (self.end <= most, "its memory"), (self.input.check(end) && self.input.view.bytes, "the picture"), (self.output.check(end), "the answer"), (self.code.iter().all(code), "the programs"),
            (whole(self.flags, 4 * SHAVES as u32, 4), "the counters"), (whole(self.list, 16, 16), "the list"), ((1..=STOPS).contains(&self.steps.len()), "the stops"),
        ] {
            if !good {
                return wrong(what);
            }
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let text: String = self.steps.iter().map(|s| format!("{}\n", s.name)).chain(self.notes.iter().map(|(k, v)| format!("{k} {v}\n"))).collect();
        let mut w = vec![MAGIC, VERSION, self.start, self.next, self.stop, self.flags, self.list, self.end];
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
        out.extend(crc(&out).to_le_bytes());
        out
    }

    pub fn from_bytes(b: &[u8]) -> R<Image> {
        let short = || "the file of the network is cut off".to_string();
        let word = |k: usize| b.get(4 * k..4 * k + 4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).ok_or_else(short);
        if word(0)? != MAGIC || word(1)? != VERSION {
            return Err("this is not a network for the chip (or one of another version)".into());
        }
        let (b, sum) = b.split_at(b.len() - 4);
        if crc(b).to_le_bytes() != sum {
            return Err("the file of the network is damaged: its checksum is wrong".into());
        }
        let head: Vec<u32> = (0..HEAD).map(word).collect::<R<_>>()?;
        let ports = 8 + SHAVES;
        let [parts, stops, text] = std::array::from_fn(|k| head[ports + 20 + k] as usize);
        if parts > b.len() / 8 || stops > STOPS || text > b.len() {
            return Err(short());
        }
        let mut at = 4 * (HEAD + 2 * parts + 2 * stops);
        let mut list = vec![];
        for k in 0..parts {
            let (to, n) = (word(HEAD + 2 * k)?, word(HEAD + 2 * k + 1)? as usize);
            list.push((to, b.get(at..at + n).ok_or_else(short)?.to_vec()));
            at = (at + n).next_multiple_of(4);
        }
        let text = std::str::from_utf8(b.get(at..at + text).ok_or_else(short)?).map_err(|e| e.to_string())?;
        let mut lines = text.lines();
        let steps = (0..stops).map(|k| {
            let w = HEAD + 2 * parts + 2 * k;
            Ok(Stop { name: lines.next().ok_or_else(short)?.into(), work: word(w)? as u64 | (word(w + 1)? as u64) << 32, made: None })
        }).collect::<R<_>>()?;
        let image = Image {
            parts: list,
            input: Port::from_words(&head[ports..ports + 10]),
            output: Port::from_words(&head[ports + 10..ports + 20]),
            code: std::array::from_fn(|n| head[8 + n]),
            start: head[2],
            next: head[3],
            stop: head[4],
            flags: head[5],
            list: head[6],
            end: head[7],
            steps,
            notes: lines.filter_map(|l| l.split_once(' ')).map(|(k, v)| (k.into(), v.into())).collect(),
        };
        image.check(END)?;
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Image {
        let port = |at: u32, bytes: bool| Port {
            view: View { at, pixel: 16, row: 64, bytes },
            shape: Shape { c: 8, h: 2, w: 4 },
            factor: 1.0,
            memory: (at, 128),
        };
        Image {
            parts: vec![(CMX, vec![1, 2, 3, 4, 5]), (CMX + 0x100, vec![7; 32])],
            input: port(CMX + 0x200, true),
            output: port(CMX + 0x300, false),
            code: std::array::from_fn(|n| CMX + 0x2_0000 * n as u32),
            start: 0,
            next: 16,
            stop: 32,
            flags: CMX + 0x400,
            list: CMX + 0x500,
            end: CMX + 0x18_0000,
            steps: vec![Stop { name: "all of it".into(), work: 5 << 33, made: None }],
            notes: vec![("class".into(), "a cat, or \"two\"".into())],
        }
    }

    #[test]
    fn a_file_and_back() {
        let i = small();
        assert_eq!(crc(b"123456789"), 0xCBF4_3926);
        let mut b = i.to_bytes();
        assert_eq!(Image::from_bytes(&b).unwrap(), i);
        // one bit anywhere: refused
        for k in 0..8 * b.len() {
            b[k / 8] ^= 1 << (k % 8);
            assert!(Image::from_bytes(&b).is_err(), "bit {k}");
            b[k / 8] ^= 1 << (k % 8);
        }
        // cut off anywhere: refused
        for n in 0..b.len() {
            assert!(Image::from_bytes(&b[..n]).is_err(), "{n} of {} bytes", b.len());
        }
        // any word of the head replaced, and the checksum made right: refused, or all addresses are still good
        let end = b.len() - 4;
        let words = HEAD + 2 * 2;
        for k in 0..words {
            let old: [u8; 4] = b[4 * k..4 * k + 4].try_into().unwrap();
            for new in [0, 1, 4, 0x7F, 0xFFFF, 0x7000_0000, 0x701F_FFFC, 0x7020_0000, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFF0, u32::MAX] {
                b[4 * k..4 * k + 4].copy_from_slice(&new.to_le_bytes());
                let sum = crc(&b[..end]).to_le_bytes();
                b[end..].copy_from_slice(&sum);
                if let Ok(i) = Image::from_bytes(&b) {
                    i.check(END).unwrap();
                    assert!(i.end <= END);
                    // what the host does with the two tensors
                    i.input.picture(&vec![0; i.input.shape.count()]).ok();
                    i.output.values(&vec![0; i.output.span()]);
                }
            }
            b[4 * k..4 * k + 4].copy_from_slice(&old);
        }
        assert!(i.check(i.end).is_ok() && i.check(i.end - 1).is_err());
        // the last program begins at 0x160000 and its stop 32 bytes behind: an end below that is a lie
        assert!(Image { end: CMX + 0x16_0030, ..small() }.check(END).is_ok() && Image { end: CMX + 0x16_002F, ..small() }.check(END).is_err());
    }
}
