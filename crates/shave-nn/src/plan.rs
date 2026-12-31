//! Lays layers out in the chip's memory and writes the records the kernels work through (spec section 19).

use crate::kernels::{Code, OWN, RECORD_BYTES};
use shave_asm::f16;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub type R<T> = Result<T, String>;

pub const CMX: u32 = shave_asm::sim::CMX;
pub const SHAVES: usize = 12;
pub const SLICE: u32 = 0x2_0000;
/// Pixels one list of positions may cover; larger pictures repeat the list with a step.
const LIST_PIXELS: usize = 256;

/// Where a tensor lies: pixel after pixel, each with all its channels. Pixels outside (a border of zeros) are allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    /// Address of channel 0 of the pixel in row 0, column 0.
    pub at: u32,
    /// Bytes from a pixel to its right neighbour, and to the one below.
    pub pixel: u32,
    pub row: u32,
    /// 1 byte per value (0..255 for 0..1) instead of a 16-bit float.
    pub bytes: bool,
}

impl View {
    pub fn size(&self) -> u32 {
        if self.bytes { 1 } else { 2 }
    }
    pub fn offset(&self, y: i64, x: i64) -> i64 {
        y * self.row as i64 + x * self.pixel as i64
    }
}

/// Windows over a tensor: the first one begins at (top, left), negative inside the border.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Windows {
    pub kh: usize,
    pub kw: usize,
    pub sh: usize,
    pub sw: usize,
    pub top: i64,
    pub left: i64,
}

/// What a convolution computes with. `at(output, input, row, column)` gives a weight.
pub struct Weights<'a> {
    pub ins: usize,
    pub outs: usize,
    pub at: &'a dyn Fn(usize, usize, usize, usize) -> f32,
    pub bias: &'a [f32],
    /// Factor between stored and true values: of the input, of the output.
    pub scale: (f32, f32),
    pub lo: f32,
    pub hi: f32,
}

/// What a stored weight of 1 stands for in one output channel: the largest weight becomes 127, whatever its size in
/// memory. Where the weights are tiny beside the bias (a dead channel), the bias sets the unit, so that it stays small.
pub fn unit(weights: impl Iterator<Item = f32>, bias: f32) -> f32 {
    let u = (weights.fold(0.0f32, |m, w| m.max(w.abs())) / 127.0).max(bias.abs() / 32768.0);
    if u > 0.0 { u } else { 1.0 }
}

/// Weights of one output channel that lie on a grid of few steps: the step and the number each weight is of it. 1 bit: two
/// values, one the negative of the other. 2 bits: these and zero. 4 bits: -8 to 7 steps. Networks trained for such weights
/// need no mark in their file: the numbers show it.
fn steps(weights: &[f32], bits: u32) -> Option<f32> {
    let most = weights.iter().fold(0.0f32, |m, w| m.max(w.abs()));
    if most == 0.0 {
        return (bits > 1).then_some(1.0);
    }
    let grid = |u: f32| {
        weights.iter().all(|w| {
            let n = (w / u).round_ties_even();
            (w / u - n).abs() < 1e-3 && if bits == 4 { (-8.0..=7.0).contains(&n) } else { n.abs() <= 1.0 && (n != 0.0 || bits == 2) }
        })
    };
    (1..=if bits == 4 { 8 } else { 1 }).map(|n| most / n as f32).find(|&u| grid(u))
}

/// Number under which the rooms for unpacked weights are kept among the weights.
pub const ROOMS: usize = usize::MAX;

/// The memory outside the slices, 512 MB. It answers only after it was started.
pub const FAR: u32 = 0x8000_0000;
pub const FAR_END: u32 = 0xA000_0000;
pub const FAR_TABLES: u32 = 0x9000_0000;

/// Largest 16-bit float. A factor that would be larger belongs to a layer whose output is cut off long before.
const LARGEST_HALF: f32 = 65504.0;

/// Memory handed out from one end to the other.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    pub from: u32,
    pub to: u32,
}

impl Room {
    pub fn take(&mut self, bytes: usize, align: u32, what: &str) -> R<u32> {
        let at = self.from.next_multiple_of(align);
        let end = at as u64 + bytes as u64;
        if end > self.to as u64 {
            return Err(format!("no room for {what}: {bytes} bytes, {} are left", self.to.saturating_sub(at)));
        }
        self.from = end as u32;
        Ok(at)
    }
}

fn put_words(out: &mut Vec<u8>, w: impl IntoIterator<Item = u32>) {
    w.into_iter().for_each(|w| out.extend(w.to_le_bytes()));
}

fn put_halves(out: &mut Vec<u8>, h: impl IntoIterator<Item = f32>) {
    h.into_iter().for_each(|h| out.extend(f16::from_f32(h).to_le_bytes()));
}

/// Collects what goes into the memory before the first run.
pub struct Writer<'a> {
    /// The programs in the SHAVEs' slices; without them the records are good for counting only.
    pub code: Option<&'a Code>,
    /// Small tables: positions, offsets, bias and scale.
    pub tables: Room,
    /// Weights by layer: (blocks of 8 outputs, bytes of a block).
    pub sizes: BTreeMap<usize, (usize, usize)>,
    pub parts: Vec<(u32, Vec<u8>)>,
    known: HashMap<Vec<u8>, u32>,
    /// Bytes of tables by kind, for the reader of the plan.
    pub used: BTreeMap<String, usize>,
    /// Address of every block.
    pub placed: HashMap<usize, Vec<u32>>,
    written: HashSet<usize>,
    pub records: Vec<u8>,
    /// Names of the programs in the records.
    pub programs: BTreeSet<String>,
    /// Cycles of work given to every SHAVE since the last wait.
    pub load: [u64; SHAVES],
    pub waits: u32,
    /// Where the next weights go in the memory outside the slices.
    pub far: u32,
    /// Tables there, behind all weights: what a kernel reads once for every block.
    pub far_tables: Room,
    /// Layers with weights of 4, 2 or 1 bits: how many bits.
    pub packed: BTreeMap<usize, u32>,
}

/// Rows of the output that share one list of positions: `pieces` times `rows` rows from row `first` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cover {
    first: usize,
    rows: usize,
    pieces: usize,
}

fn cover(h: usize, w: usize, per: usize) -> Vec<Cover> {
    if h * w <= LIST_PIXELS {
        return vec![Cover { first: 0, rows: h, pieces: 1 }];
    }
    // whole groups of pixels in a list; a list that fits the height without a rest is the best
    let least = (1..=per).find(|r| r * w % per == 0).unwrap_or(per);
    let most = (LIST_PIXELS / w / least).max(1);
    let rows = (1..=most).rev().map(|k| k * least).find(|r| h % r == 0).filter(|r| r * w * 2 >= LIST_PIXELS).unwrap_or(most * least);
    let rows = rows.min(h);
    let pieces = h / rows;
    let mut c = vec![Cover { first: 0, rows, pieces }];
    if pieces * rows < h {
        c.push(Cover { first: pieces * rows, rows: h - pieces * rows, pieces: 1 });
    }
    c
}

impl<'a> Writer<'a> {
    pub fn new(code: Option<&'a Code>, tables: Room) -> Self {
        Writer {
            code,
            tables,
            sizes: BTreeMap::new(),
            parts: vec![],
            known: HashMap::new(),
            used: BTreeMap::new(),
            placed: HashMap::new(),
            written: HashSet::new(),
            records: vec![],
            programs: BTreeSet::new(),
            load: [0; SHAVES],
            waits: 0,
            far: FAR,
            far_tables: Room { from: FAR_TABLES, to: FAR_END },
            packed: BTreeMap::new(),
        }
    }

    /// A table in memory; one that is there already is used again.
    pub fn table(&mut self, bytes: Vec<u8>, what: &str) -> R<u32> {
        if let Some(&at) = self.known.get(&bytes) {
            return Ok(at);
        }
        let at = self.tables.take(bytes.len(), 16, what)?;
        self.keep(at, bytes, what)
    }

    /// The same in the memory outside the slices.
    fn far_table(&mut self, bytes: Vec<u8>, what: &str) -> R<u32> {
        if let Some(&at) = self.known.get(&bytes) {
            return Ok(at);
        }
        let at = self.far_tables.take(bytes.len(), 16, what)?;
        self.keep(at, bytes, what)
    }

    fn keep(&mut self, at: u32, bytes: Vec<u8>, what: &str) -> R<u32> {
        *self.used.entry(what.into()).or_default() += bytes.len();
        self.known.insert(bytes.clone(), at);
        self.parts.push((at, bytes));
        Ok(at)
    }

    /// Bytes of all weights.
    pub fn all_weights(&self) -> usize {
        self.sizes.values().map(|s| s.0 * s.1.next_multiple_of(16)).sum()
    }

    /// Find room for the weights of all layers in `sizes`, the largest blocks first. `free`: pieces of memory (first address,
    /// end), each inside one slice. The blocks of a layer are spread over them, so that the SHAVEs do not all read from the
    /// same slice. What is left of the pieces is given back.
    pub fn place_weights(&mut self, mut free: Vec<(u32, u32)>) -> R<Vec<(u32, u32)>> {
        free.iter_mut().for_each(|f| f.0 = f.0.next_multiple_of(16));
        let mut order: Vec<(usize, usize, usize)> = self.sizes.iter().map(|(l, s)| (s.1, *l, s.0)).collect();
        order.sort_by_key(|&(bytes, layer, _)| (std::cmp::Reverse(bytes), layer));
        // only a try in which all fit counts
        let mut placed = HashMap::new();
        for (bytes, layer, blocks) in order {
            let bytes = bytes.next_multiple_of(16) as u32;
            let mut at = vec![];
            for _ in 0..blocks {
                let s = (0..free.len()).max_by_key(|&s| (free[s].1.saturating_sub(free[s].0), std::cmp::Reverse(s))).ok_or("no memory for weights")?;
                if free[s].0 + bytes > free[s].1 {
                    return Err(format!("no room for {} bytes of weights in {} slices", self.all_weights(), free.len()));
                }
                at.push(free[s].0);
                free[s].0 += bytes;
            }
            placed.insert(layer, at);
        }
        self.placed = placed;
        Ok(free)
    }

    /// Divide `units` of equal cost into one range per SHAVE so that all have the same work since the last wait.
    fn share(&mut self, units: usize, cost: u64) -> [(usize, usize); SHAVES] {
        let mut count = [0; SHAVES];
        for _ in 0..units {
            let n = (0..SHAVES).min_by_key(|&n| (self.load[n], n)).unwrap_or(0);
            count[n] += 1;
            self.load[n] += cost;
        }
        let mut from = 0;
        count.map(|c| {
            from += c;
            (from - c, c)
        })
    }

    /// Where a program is in the copy every SHAVE has.
    fn program(&mut self, name: &str) -> R<u32> {
        self.programs.insert(name.into());
        self.code.map_or(Ok(0), |c| c.label(name))
    }

    /// `own`: block, piece, unit in the piece, number of units for every SHAVE.
    pub fn record(&mut self, program: &str, words: &[u32], own: [[usize; 4]; SHAVES]) -> R<()> {
        if own.iter().flatten().any(|x| *x > 0xFFFF) {
            return Err(format!("{program}: a layer is too large for one record"));
        }
        let mut r = vec![];
        put_words(&mut r, [self.program(program)?, RECORD_BYTES]);
        put_words(&mut r, words.iter().copied());
        r.resize(OWN as usize, 0);
        put_words(&mut r, own.into_iter().flat_map(|o| [o[0] << 16 | o[1], o[2] << 16 | o[3]]).map(|x| x as u32));
        self.records.extend(r);
        Ok(())
    }

    /// All SHAVEs wait for each other. `flags`: 12 words that are 0 at the start of a run.
    pub fn wait(&mut self, flags: u32) -> R<()> {
        self.waits += 1;
        self.load = [0; SHAVES];
        let at = self.program("wait")?;
        put_words(&mut self.records, [at, 16, flags, self.waits]);
        Ok(())
    }

    /// All SHAVEs stop; the LEON may start them again behind this record.
    pub fn halt(&mut self) -> R<()> {
        let at = self.program("halt")?;
        put_words(&mut self.records, [at, 16, 0, 0]);
        Ok(())
    }

    /// Lists of the positions of output pixels, `per` at a time: offsets in the input and in the output.
    fn positions(&mut self, c: Cover, w: usize, per: usize, extra: usize, win: &Windows, src: &View, dst: &View) -> R<(u32, u32, usize)> {
        let pixels = c.rows * w;
        let groups = pixels.div_ceil(per);
        let (mut s, mut d) = (vec![], vec![]);
        // the last group is filled up with its last pixel; the kernels also read a little past the end of the first list
        for k in 0..groups * per + extra {
            let k = k.min(pixels - 1);
            let (y, x) = ((k / w) as i64, (k % w) as i64);
            s.push(src.offset(y * win.sh as i64, x * win.sw as i64) as u32);
            d.push(dst.offset(y, x) as u32);
        }
        d.truncate(groups * per);
        let (mut a, mut b) = (vec![], vec![]);
        put_words(&mut a, s);
        put_words(&mut b, d);
        Ok((self.table(a, "positions")?, self.table(b, "positions")?, groups))
    }

    /// One convolution over `h` x `w` output pixels. `layer`: number under which its weights are kept; `small`: weights of
    /// 1 byte, or of 4, 2 or 1 bits if all of them can be written so without a change and `pack` is set. `far`: they lie in
    /// the memory outside the slices.
    #[allow(clippy::too_many_arguments)]
    pub fn conv(&mut self, layer: usize, src: &View, dst: &View, h: usize, w: usize, win: &Windows, k: &Weights, small: bool, pack: bool, far: bool) -> R<()> {
        // the input values of a window, 8 per vector, and where each vector lies from the first pixel of the window
        let size = src.size() as usize;
        let values = src.pixel as usize / size;
        let dense = values == k.ins || values < 8;
        let (run, runs) = if dense { (values * win.kw, win.kh) } else { (k.ins, win.kh * win.kw) };
        let mut vectors: Vec<(i64, Vec<Option<(usize, usize, usize)>>)> = vec![];
        for r in 0..runs {
            let (ky, first) = if dense { (r, 0) } else { (r / win.kw, r % win.kw) };
            for v in 0..run.div_ceil(8) {
                let input = |l: usize| {
                    let e = 8 * v + l;
                    let (kx, c) = if dense { (e / values, e % values) } else { (first, e) };
                    (kx < win.kw && c < k.ins).then_some((ky, kx, c))
                };
                vectors.push((src.offset(ky as i64, first as i64) + (8 * v * size) as i64, (0..8).map(input).collect()));
            }
        }
        if vectors.len() % 2 != 0 {
            // the second half of the last 16 inputs: weights of zero, any address
            vectors.push((vectors[0].0, vec![None; 8]));
        }
        if vectors.iter().any(|v| v.0 % 8 != 0) || src.pixel as usize * win.sw % 8 != 0 {
            return Err(format!("inputs of {} bytes per pixel cannot be read in steps of 8", src.pixel));
        }
        let blocks = vectors.len() / 2;
        let mut t = vec![];
        put_words(&mut t, vectors.iter().chain(&vectors[..2]).map(|v| v.0 as u32));
        let table = self.table(t, "window")?;

        let outs = k.outs.div_ceil(8);
        let unit: Vec<f32> = (0..k.outs).map(|o| {
            let used = vectors.iter().flat_map(|v| v.1.iter().flatten());
            // the factor from sums to outputs, unit * out / in, must stay a normal 16-bit float (above 2^-14)
            unit(used.map(|&(ky, kx, c)| (k.at)(o, c, ky, kx)), k.bias[o]).max(k.scale.0 / k.scale.1 / 8192.0)
        }).collect();
        // the same for weights on a grid; 1 bit has no zero for the places without an input
        let full = vectors.iter().all(|v| v.1.iter().all(Option::is_some));
        let values: Vec<Vec<f32>> = if small && pack {
            (0..k.outs).map(|o| vectors.iter().flat_map(|v| v.1.iter().flatten()).map(|&(ky, kx, c)| (k.at)(o, c, ky, kx)).collect()).collect()
        } else {
            vec![]
        };
        let grid = [1, 2, 4].into_iter().filter(|&b| small && pack && (b > 1 || full)).find_map(|bits| {
            let of_one = if bits == 4 { 16.0 } else { 64.0 };
            let u = values.iter().map(|w| steps(w, bits).map(|u| u / of_one)).collect::<Option<Vec<f32>>>()?;
            // the limits of `unit` and of the factor below hold here too
            let fits = u.iter().zip(k.bias).all(|(u, b)| *u >= b.abs() / 32768.0 && *u >= k.scale.0 / k.scale.1 / 8192.0);
            fits.then_some((bits, u))
        });
        let (bits, unit) = match grid {
            Some((bits, u)) => (Some(bits), u),
            None => ((far && small).then_some(8), unit),
        };
        let far = far && bits.is_some();
        let mut constants = vec![];
        for o in 0..outs {
            let f = |g: &dyn Fn(usize) -> f32| (0..8).map(|l| if 8 * o + l < k.outs { g(8 * o + l) } else { 0.0 }).collect::<Vec<f32>>();
            put_halves(&mut constants, f(&|o| k.bias[o] * k.scale.0 / unit[o]));
            put_halves(&mut constants, f(&|o| (unit[o] * k.scale.1 / k.scale.0).min(LARGEST_HALF)));
        }
        let constants = self.table(constants, "bias and scale")?;
        let limits = self.limits(k.lo * k.scale.1, k.hi * k.scale.1, 1.0)?;

        let weight = |o: usize, at: Option<(usize, usize, usize)>| match at {
            Some((ky, kx, c)) if o < k.outs => (k.at)(o, c, ky, kx) / unit[o],
            _ => 0.0,
        };
        let bytes = match bits {
            Some(b) => blocks * 16 * b as usize,
            None => blocks * if small { 128 } else { 256 },
        };
        let mut rooms = 0;
        if let Some(b) = bits {
            if b < 8 {
                self.packed.insert(layer, b);
            }
            let most = self.sizes.get(&ROOMS).map_or(0, |s| s.1).max(128 * blocks);
            self.sizes.insert(ROOMS, (SHAVES, most));
            let at = self.placed.get(&ROOMS).cloned().unwrap_or_else(|| (0..SHAVES as u32).map(|n| 0xC000_0000 + n).collect());
            let mut t = vec![];
            put_words(&mut t, at);
            rooms = self.table(t, "rooms for unpacked weights")?;
        }
        // the first time only the size is of interest: the place is chosen when all sizes are known. Until then numbers that
        // no other table can hold, so that the tables take the same room both times.
        let places: Vec<u32> = if far {
            if !self.placed.contains_key(&layer) {
                let mut room = Room { from: self.far, to: FAR_TABLES };
                let at = (0..outs).map(|_| room.take(bytes, 16, "weights outside the slices")).collect::<R<_>>()?;
                self.far = room.from;
                self.placed.insert(layer, at);
            }
            self.placed[&layer].clone()
        } else {
            self.sizes.insert(layer, (outs, bytes));
            self.placed.get(&layer).cloned().unwrap_or_else(|| (0..outs as u32).map(|o| 0x4000_0000 + layer as u32 * 1024 + o).collect())
        };
        if self.code.is_some() && self.placed.contains_key(&layer) && self.written.insert(layer) {
            let inputs = || vectors.iter().flat_map(|v| v.1.iter().copied());
            for (o, at) in places.iter().enumerate() {
                let mut b: Vec<u8> = vec![];
                if let Some(bits) = bits.filter(|b| *b < 8) {
                    // four weights 8 bits apart in every word: first the ones that need no shift to the top of their byte
                    let all: Vec<u8> = inputs().flat_map(|i| (0..8).map(move |l| (l, i))).map(|(l, i)| weight(8 * o + l, i).round_ties_even() as i8 as u8).collect();
                    for w in all.chunks_exact(32 / bits as usize) {
                        b.extend((0..4).map(|l| w.iter().skip(l).step_by(4).enumerate().fold(0u8, |m, (j, x)| m | (x & crate::kernels::unpacked(bits).0) >> (bits as usize * j))));
                    }
                } else if small {
                    inputs().for_each(|i| b.extend((0..8).map(|l| weight(8 * o + l, i).round_ties_even() as i8 as u8)));
                } else {
                    for half in [0, 4] {
                        inputs().for_each(|i| put_halves(&mut b, (half..half + 4).map(|l| weight(8 * o + l, i))));
                    }
                }
                self.parts.push((*at, b));
            }
        }
        let mut t = vec![];
        put_words(&mut t, places);
        let places = self.table(t, "addresses of weights")?;

        let kind = match bits {
            Some(b) => format!("{b}{}", if far { "f" } else { "" }),
            None => if small { "b" } else { "h" }.into(),
        };
        let program = format!("conv_{}{kind}", if src.bytes { "b" } else { "h" });
        for c in cover(h, w, 4) {
            let (sources, positions, groups) = self.positions(c, w, 4, 4, win, src, dst)?;
            let s0 = src.at.wrapping_add(src.offset(win.top + (c.first * win.sh) as i64, win.left) as u32);
            let d0 = dst.at.wrapping_add(dst.offset(c.first as i64, 0) as u32);
            let per = c.pieces * groups;
            let own = self.share(outs * per, (92 * blocks) as u64).map(|(u, count)| [u / per, u % per / groups, u % groups, count]);
            self.record(&program, &[
                s0, d0, sources, positions, groups as u32,
                (c.rows * win.sh) as u32 * src.row, c.rows as u32 * dst.row, c.pieces as u32,
                places, 0, 128 * blocks as u32, table, blocks as u32, constants, 32, 16, limits, rooms,
            ], own)?;
        }
        Ok(())
    }

    /// Kernels that go pixel by pixel over windows of up to 3x3: `constants` is a table with `step` bytes per 8 channels.
    #[allow(clippy::too_many_arguments)]
    fn pixels(&mut self, program: &str, cost: u64, src: &View, dst: &View, c: usize, h: usize, w: usize, win: &Windows, constants: (u32, u32), limits: u32) -> R<()> {
        if win.kh > 3 || win.kw > 3 || src.bytes {
            return Err(format!("a window of {}x{} is too large for {program}", win.kh, win.kw));
        }
        // a smaller window names its last row or column twice
        let far = |k: usize, step: u32| (k.min(2).saturating_sub(1) as u32 * step, k.saturating_sub(1) as u32 * step);
        let ((r1, r2), (c1, c2)) = (far(win.kh, src.row), far(win.kw, src.pixel));
        let blocks = c.div_ceil(8);
        for c in cover(h, w, 1) {
            let (sources, places, pixels) = self.positions(c, w, 1, 3, win, src, dst)?;
            let s0 = src.at.wrapping_add(src.offset(win.top + (c.first * win.sh) as i64, win.left) as u32);
            let d0 = dst.at.wrapping_add(dst.offset(c.first as i64, 0) as u32);
            let per = c.pieces * pixels;
            let own = self.share(blocks * per, cost).map(|(u, count)| [u / per, u % per / pixels, u % pixels, count]);
            self.record(program, &[
                s0, d0, sources, places, pixels as u32,
                (c.rows * win.sh) as u32 * src.row, c.rows as u32 * dst.row, c.pieces as u32,
                constants.0, constants.1, r1, r2, c1, c2, 8 * src.size(), 8 * dst.size(), limits,
            ], own)?;
        }
        Ok(())
    }

    /// Limits of the result, then a vector of one number.
    fn limits(&mut self, lo: f32, hi: f32, number: f32) -> R<u32> {
        let largest = f16::to_f32(0x7BFF);
        let mut t = vec![];
        [lo, hi].iter().for_each(|x| put_halves(&mut t, [x.clamp(-largest, largest); 8]));
        put_halves(&mut t, [number; 8]);
        self.table(t, "limits")
    }

    /// Depthwise convolution up to 3x3; `at` of the weights is asked with input 0.
    pub fn depthwise(&mut self, src: &View, dst: &View, h: usize, w: usize, win: &Windows, k: &Weights, far: bool) -> R<()> {
        let mut t = vec![];
        for b in 0..k.outs.div_ceil(8) {
            let lanes = |f: &dyn Fn(usize) -> f32| (0..8).map(|l| if 8 * b + l < k.outs { f(8 * b + l) } else { 0.0 }).collect::<Vec<f32>>();
            for (y, x) in (0..9).map(|n| (n / 3, n % 3)) {
                let inside = y < win.kh && x < win.kw;
                put_halves(&mut t, lanes(&|o| if inside { ((k.at)(o, 0, y, x) * k.scale.1 / k.scale.0).clamp(-LARGEST_HALF, LARGEST_HALF) } else { 0.0 }));
            }
            put_halves(&mut t, lanes(&|o| k.bias[o] * k.scale.1));
        }
        let constants = if far { self.far_table(t, "weights of depthwise layers outside the slices")? } else { self.table(t, "weights of a depthwise layer")? };
        let limits = self.limits(k.lo * k.scale.1, k.hi * k.scale.1, 1.0)?;
        self.pixels("dw9", 17, src, dst, k.outs, h, w, win, (constants, 160), limits)
    }

    /// Largest value of windows up to 3x3; with an output of bytes the values must lie between 0 and 1.
    pub fn largest(&mut self, src: &View, dst: &View, c: usize, h: usize, w: usize, win: &Windows) -> R<()> {
        self.pixels(if dst.bytes { "max9b" } else { "max9" }, 14, src, dst, c, h, w, win, (0, 0), 0)
    }

    /// Average over `h` x `w` pixels into one, times `factor`.
    pub fn mean(&mut self, src: &View, dst: &View, c: usize, h: usize, w: usize, factor: f32) -> R<()> {
        let far = f32::INFINITY;
        let t = self.limits(-far, far, (factor / (h * w) as f32).min(LARGEST_HALF))?;
        let own = self.share(c.div_ceil(8), (8 * h * w) as u64).map(|(first, n)| [first, 0, 0, n]);
        self.record("mean", &[src.at, dst.at, src.pixel, src.row - w as u32 * src.pixel, w as u32, h as u32, t], own)
    }

    /// Zeros: `runs` times `bytes` (a multiple of 16), `step` bytes apart.
    pub fn fill(&mut self, at: u32, step: u32, bytes: u32, runs: usize) -> R<()> {
        if at % 8 != 0 || bytes % 16 != 0 || step % 8 != 0 {
            return Err(format!("zeros at {at:#x}, {bytes} bytes, step {step}"));
        }
        let own = self.share(runs, 16 + bytes as u64 / 2).map(|(first, n)| [0, 0, first, n]);
        self.record("fill", &[at, step, bytes / 16], own)
    }
}

/// The parts of memory joined where they touch, in the order of their addresses.
pub fn join(mut parts: Vec<(u32, Vec<u8>)>) -> R<Vec<(u32, Vec<u8>)>> {
    parts.sort_by_key(|p| p.0);
    let mut out: Vec<(u32, Vec<u8>)> = vec![];
    for (at, b) in parts {
        match out.last_mut() {
            Some((a, last)) if *a as usize + last.len() > at as usize => return Err(format!("two things at {at:#x}: {} bytes from {a:#x}, and {} bytes", last.len(), b.len())),
            Some((a, last)) if *a as usize + last.len() == at as usize => last.extend(b),
            _ => out.push((at, b)),
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::kernels::Programs;
    use shave_asm::sim::Machine;
    use std::sync::Arc;

    pub struct Random(pub u64);
    impl Random {
        pub fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        /// Between -1 and 1.
        pub fn float(&mut self) -> f32 {
            (self.next() % 20001) as f32 / 10000.0 - 1.0
        }
        pub fn pick(&mut self, from: usize, to: usize) -> usize {
            from + (self.next() >> 8) as usize % (to - from + 1)
        }
    }

    /// A copy with all kernels takes 12.4 KB: at the end of slices 0, 2, .. and at the start of slices 1, 3, ..
    fn programs() -> Arc<Code> {
        let all = crate::kernels::all().into_iter().map(|k| k.0.to_string()).collect();
        Programs::default().code(&all).unwrap()
    }

    /// 12 counters, then tables and work list, in slice 0; weights in slices 1 to 4; tensors above the slices of the SHAVEs.
    const FLAGS: u32 = CMX;
    const INPUT: u32 = CMX + 12 * SLICE;
    const OUTPUT: u32 = CMX + 15 * SLICE;
    fn tables(k: &Code) -> Room {
        Room { from: FLAGS + 48, to: k.base(0) }
    }
    fn slices_for_weights(k: &Code) -> Vec<(u32, u32)> {
        (1..5).map(|n| if n % 2 == 0 { (CMX + n * SLICE, k.base(n as usize)) } else { (k.base(n as usize) + k.size, CMX + (n + 1) * SLICE) }).collect()
    }

    /// Run what `w` holds on 12 cores; the cycles it took.
    fn finish(mut w: Writer, m: &mut Machine) -> u64 {
        w.wait(FLAGS).unwrap();
        w.halt().unwrap();
        let records = w.tables.take(w.records.len(), 16, "records").unwrap();
        let k = w.code.unwrap();
        for (at, b) in join(w.parts).unwrap().into_iter().chain(k.copies().unwrap()) {
            m.put(at, &b);
        }
        m.put(records, &w.records);
        m.put(FLAGS, &[0; 48]);
        for n in 0..SHAVES {
            (m.cores[n].i[18], m.cores[n].i[17], m.cores[n].i[30]) = (records, 8 * n as u32, k.base(n) + k.label("stop").unwrap());
            m.start(n, k.base(n) + k.label("start").unwrap());
        }
        let t = m.now;
        m.run(50_000_000).unwrap();
        assert!((0..SHAVES).all(|n| m.cores[n].stopped == Some(31)));
        m.now - t
    }

    /// The same sums as the kernel, in the same order, one after another.
    fn reference(x: &dyn Fn(usize) -> u16, w: &dyn Fn(usize) -> u16, n: usize, bias: u16, scale: u16, lo: u16, hi: u16) -> u16 {
        let mut sum = bias;
        for b in 0..n / 16 {
            let mut chain = [0u16; 3];
            for k in 0..16 {
                let p = f16::mul(x(16 * b + k), w(16 * b + k));
                chain[k % 3] = if k < 3 { p } else { f16::add(chain[k % 3], p) };
            }
            sum = f16::add(sum, f16::add(f16::add(chain[1], chain[2]), chain[0]));
        }
        let y = f16::mul(sum, scale);
        let y = if f16::to_f64(y) > f16::to_f64(lo) { y } else { lo };
        if f16::to_f64(y) < f16::to_f64(hi) { y } else { hi }
    }

    struct Case {
        ins: usize,
        outs: usize,
        h: usize,
        w: usize,
        win: Windows,
        pixel: usize,
        bytes: bool,
        small: bool,
        bits: Option<u32>,
        far: bool,
    }

    fn check(c: &Case, seed: u64) -> String {
        let k = programs();
        let mut r = Random(seed);
        let size = if c.bytes { 1 } else { 2 };
        // the input with a border as wide as the window
        let (sh, sw) = ((c.h - 1) * c.win.sh + c.win.kh + 8, (c.w - 1) * c.win.sw + c.win.kw + 8);
        let (above, left) = (-c.win.top.min(0), -c.win.left.min(0));
        let row = (sw * c.pixel).next_multiple_of(8) as u32;
        let from = INPUT + 0x100;
        let src = View { at: from + above as u32 * row + (left as usize * c.pixel).next_multiple_of(8) as u32, pixel: c.pixel as u32, row, bytes: c.bytes };
        let outs = c.outs.next_multiple_of(8);
        let dst = View { at: OUTPUT, pixel: 2 * outs as u32 + 16, row: (c.w * (2 * outs + 16) + 32) as u32, bytes: false };
        let mut m = Machine::new(SHAVES);
        let mut values: Vec<u8> = vec![];
        for _ in 0..sh * row as usize / size {
            if c.bytes { values.push(r.next() as u8) } else { put_halves(&mut values, [4.0 * r.float()]) }
        }
        m.put(from, &values);
        m.put(dst.at, &vec![0xAA; SLICE as usize]);

        let weights: Vec<f32> = (0..c.outs * c.ins * c.win.kh * c.win.kw).map(|k| match c.bits {
            None => 0.3 * r.float(),
            // every channel has its own step
            Some(b) => (1 + k / (c.ins * c.win.kh * c.win.kw)) as f32 * 0.02 * match b { 4 => r.pick(0, 15) as f32 - 8.0, 2 => r.pick(0, 2) as f32 - 1.0, _ => 2.0 * r.pick(0, 1) as f32 - 1.0 },
        }).collect();
        let bias: Vec<f32> = (0..c.outs).map(|_| r.float()).collect();
        let at = |o: usize, i: usize, y: usize, x: usize| weights[((o * c.ins + i) * c.win.kh + y) * c.win.kw + x];
        let ws = Weights { ins: c.ins, outs: c.outs, at: &at, bias: &bias, scale: (1.0, 0.5), lo: -1.5, hi: 1.0 };
        let mut w = Writer::new(None, tables(&k));
        w.conv(0, &src, &dst, c.h, c.w, &c.win, &ws, c.small, true, c.far).unwrap();
        assert_eq!(w.packed.get(&0).copied(), c.bits);
        w.place_weights(slices_for_weights(&k)).unwrap();
        w = Writer { placed: w.placed, ..Writer::new(Some(&k), tables(&k)) };
        w.conv(0, &src, &dst, c.h, c.w, &c.win, &ws, c.small, true, c.far).unwrap();
        assert_eq!(w.packed.get(&0).copied(), c.bits);
        let work: u64 = w.records.chunks_exact(RECORD_BYTES as usize).map(|r| (0..12).map(|n| u16::from_le_bytes([r[OWN as usize + 4 + 8 * n], r[OWN as usize + 5 + 8 * n]]) as u64).max().unwrap()).sum();
        let cycles = finish(w, &mut m);

        // what the kernel should have computed, from the values in memory
        let values = c.pixel / size;
        let dense = values == c.ins || values < 8;
        let half = |at: u32| u16::from_le_bytes(m.bytes(at, 2).try_into().unwrap());
        let mut terms: Vec<Option<(usize, usize, usize)>> = vec![];
        for y in 0..c.win.kh {
            if dense {
                let n = (values * c.win.kw).next_multiple_of(8);
                terms.extend((0..n).map(|e| (e / values < c.win.kw && e % values < c.ins).then_some((y, e / values, e % values))));
            } else {
                terms.extend((0..c.win.kw).flat_map(|x| (0..c.ins.next_multiple_of(8)).map(move |i| (i < c.ins).then_some((y, x, i)))));
            }
        }
        terms.resize(terms.len().next_multiple_of(16), None);
        let mut different = 0;
        for y in 0..c.h {
            for x in 0..c.w {
                for o in 0..outs {
                    let got = half(dst.at + y as u32 * dst.row + x as u32 * dst.pixel + 2 * o as u32);
                    let unit = unit((0..terms.len()).filter_map(|t| terms[t]).filter(|_| o < c.outs).map(|(a, b, i)| at(o, i, a, b)), 0.0);
                    let unit = match c.bits { Some(b) if o < c.outs => (1 + o) as f32 * 0.02 / if b == 4 { 16.0 } else { 64.0 }, _ => unit };
                    let input = |t: usize| terms[t].map_or(0, |(ky, kx, i)| {
                        let a = src.offset((y * c.win.sh + ky) as i64 + c.win.top, (x * c.win.sw + kx) as i64 + c.win.left) + (i * size) as i64;
                        let a = (src.at as i64 + a) as u32;
                        if c.bytes { f16::from_f64(m.bytes(a, 1)[0] as f64 / 255.0) } else { half(a) }
                    });
                    let weight = |t: usize| terms[t].filter(|_| o < c.outs).map_or(0, |(ky, kx, i)| {
                        let v = at(o, i, ky, kx) / unit;
                        f16::from_f32(if c.small { v.round_ties_even() } else { v })
                    });
                    let (b, s) = if o < c.outs { (f16::from_f32(bias[o] / unit), f16::from_f32(unit * 0.5)) } else { (0, 0) };
                    let want = reference(&input, &weight, terms.len(), b, s, f16::from_f32(-0.75), f16::from_f32(0.5));
                    // zero has two signs; the sums of nothing may end with either
                    different += usize::from(got != want && (got | want) & 0x7FFF != 0);
                }
                // nothing beside the pixel was touched
                assert!(m.bytes(dst.at + y as u32 * dst.row + x as u32 * dst.pixel + 2 * outs as u32, 16).iter().all(|b| *b == 0xAA));
            }
        }
        assert_eq!(different, 0, "of {} numbers", c.h * c.w * outs);
        let ideal = work * 92 * (terms.len() / 16) as u64;
        format!("{}x{} of {}->{} to {}x{}: {cycles} cycles, loops alone {ideal}", c.win.kh, c.win.kw, c.ins, c.outs, c.h, c.w)
    }

    /// Weights of 4, 2 and 1 bits give the sums their values ask for, bit by bit.
    #[test]
    fn packed_weights_are_exact() {
        let one = Windows { kh: 1, kw: 1, sh: 1, sw: 1, top: 0, left: 0 };
        let three = Windows { kh: 3, kw: 3, sh: 1, sw: 1, top: -1, left: -1 };
        let mut cases = vec![];
        for (b, far) in [(4, false), (2, false), (1, false), (8, true), (4, true), (2, true), (1, true)] {
            let bits = (b < 8).then_some(b);
            cases.extend([
                Case { ins: 16, outs: 8, h: 1, w: 4, win: one, pixel: 32, bytes: false, small: true, bits, far },
                Case { ins: 32, outs: 24, h: 3, w: 6, win: one, pixel: 64, bytes: false, small: true, bits, far },
                Case { ins: 48, outs: 100, h: 7, w: 9, win: one, pixel: 96, bytes: false, small: true, bits, far },
                Case { ins: 16, outs: 40, h: 13, w: 13, win: three, pixel: 32, bytes: false, small: true, bits, far },
                // one block of outputs for all SHAVEs, and many of them for each
                Case { ins: 16, outs: 8, h: 24, w: 24, win: three, pixel: 32, bytes: false, small: true, bits, far },
                Case { ins: 64, outs: 256, h: 1, w: 1, win: one, pixel: 128, bytes: false, small: true, bits, far },
            ]);
            if b > 1 {
                // places without an input need a zero
                cases.push(Case { ins: 24, outs: 10, h: 4, w: 11, win: one, pixel: 80, bytes: false, small: true, bits, far });
                cases.push(Case { ins: 3, outs: 8, h: 40, w: 24, win: Windows { sh: 2, sw: 2, top: 0, left: 0, ..three }, pixel: 4, bytes: true, small: true, bits, far });
            }
        }
        cases.push(Case { ins: 8, outs: 16, h: 12, w: 12, win: Windows { kh: 2, kw: 1, ..one }, pixel: 8, bytes: true, small: true, bits: Some(1), far: false });
        std::thread::scope(|s| {
            let done: Vec<_> = cases.iter().enumerate().map(|(k, c)| (c.bits.unwrap_or(8), c.far, s.spawn(move || check(c, 777 + k as u64)))).collect();
            for (b, far, t) in done {
                println!("{b} bits{}: {}", if far { " from far" } else { "" }, t.join().unwrap());
            }
        });
    }

    #[test]
    fn convolutions_are_exact() {
        let one = Windows { kh: 1, kw: 1, sh: 1, sw: 1, top: 0, left: 0 };
        let three = Windows { kh: 3, kw: 3, sh: 1, sw: 1, top: -1, left: -1 };
        let cases = [
            // one block of 16 inputs, two, three; more SHAVEs than groups of pixels; rests of 1, 2, 3 pixels
            Case { ins: 16, outs: 8, h: 1, w: 4, win: one, pixel: 32, bytes: false, small: false, bits: None, far: false },
            Case { ins: 8, outs: 16, h: 5, w: 5, win: one, pixel: 16, bytes: false, small: true, bits: None, far: false },
            Case { ins: 32, outs: 24, h: 3, w: 6, win: one, pixel: 64, bytes: false, small: true, bits: None, far: false },
            Case { ins: 48, outs: 40, h: 7, w: 9, win: one, pixel: 96, bytes: false, small: false, bits: None, far: false },
            // part of a joined tensor, outputs that do not fill a vector
            Case { ins: 24, outs: 10, h: 4, w: 11, win: one, pixel: 80, bytes: false, small: true, bits: None, far: false },
            Case { ins: 8, outs: 16, h: 13, w: 13, win: three, pixel: 16, bytes: false, small: true, bits: None, far: false },
            Case { ins: 16, outs: 100, h: 6, w: 7, win: three, pixel: 32, bytes: false, small: false, bits: None, far: false },
            // pictures of 1 byte per value, 4 and 8 per pixel
            Case { ins: 3, outs: 8, h: 40, w: 24, win: Windows { sh: 2, sw: 2, top: 0, left: 0, ..three }, pixel: 4, bytes: true, small: true, bits: None, far: false },
            Case { ins: 3, outs: 8, h: 23, w: 24, win: Windows { sh: 2, sw: 2, top: 0, left: 0, ..three }, pixel: 4, bytes: true, small: false, bits: None, far: false },
            Case { ins: 1, outs: 8, h: 28, w: 28, win: Windows { kh: 5, kw: 5, top: -2, left: -2, ..one }, pixel: 8, bytes: true, small: false, bits: None, far: false },
        ];
        std::thread::scope(|s| {
            let done: Vec<_> = cases.iter().enumerate().map(|(k, c)| s.spawn(move || check(c, 12345 + k as u64))).collect();
            for t in done {
                println!("{}", t.join().unwrap());
            }
        });
    }

    /// Random input with a border of `edge` pixels; the machine, the view of its first real pixel, room for the output.
    fn picture(r: &mut Random, c: usize, h: usize, w: usize, edge: usize) -> (Machine, View, View) {
        let mut m = Machine::new(SHAVES);
        let (pixel, row) = (2 * c as u32, (2 * c * (w + edge)) as u32);
        let from = INPUT;
        let mut values = vec![];
        put_halves(&mut values, (0..(h + 2 * edge) * (w + edge) * c + edge * c).map(|_| 4.0 * r.float()));
        m.put(from, &values);
        m.put(OUTPUT, &vec![0xAA; SLICE as usize]);
        let dst = View { at: OUTPUT + 64, pixel: pixel + 16, row: 0, bytes: false };
        (m, View { at: from + edge as u32 * (row + pixel), pixel, row, bytes: false }, dst)
    }

    fn half(m: &Machine, at: u32) -> u16 {
        u16::from_le_bytes(m.bytes(at, 2).try_into().unwrap())
    }

    #[test]
    fn windows_pixel_by_pixel_are_exact() {
        let k = programs();
        let mut r = Random(99);
        for (c, h, w, win) in [
            (8, 1, 1, Windows { kh: 3, kw: 3, sh: 1, sw: 1, top: -1, left: -1 }),
            (32, 13, 13, Windows { kh: 3, kw: 3, sh: 1, sw: 1, top: -1, left: -1 }),
            (16, 24, 24, Windows { kh: 3, kw: 3, sh: 2, sw: 2, top: 0, left: 0 }),
            (24, 5, 7, Windows { kh: 2, kw: 2, sh: 2, sw: 2, top: 0, left: 0 }),
            (8, 6, 5, Windows { kh: 1, kw: 3, sh: 1, sw: 1, top: 0, left: -1 }),
        ] {
            let (ih, iw) = (h * win.sh + 2, w * win.sw + 2);
            for kind in ["dw9", "max9", "max9b"] {
                let (mut m, src, mut dst) = picture(&mut r, c, ih, iw, 1);
                dst.row = w as u32 * dst.pixel + 32;
                dst.bytes = kind == "max9b";
                let weights: Vec<f32> = (0..c * 9).map(|_| 0.3 * r.float()).collect();
                let bias: Vec<f32> = (0..c).map(|_| r.float()).collect();
                let at = |o: usize, _: usize, y: usize, x: usize| weights[(o * 3 + y) * 3 + x];
                let mut wr = Writer::new(Some(&k), tables(&k));
                if kind == "dw9" {
                    wr.depthwise(&src, &dst, h, w, &win, &Weights { ins: 1, outs: c, at: &at, bias: &bias, scale: (1.0, 0.5), lo: -1.0, hi: 0.9 }, false).unwrap();
                } else {
                    wr.largest(&src, &dst, c, h, w, &win).unwrap();
                }
                let cycles = finish(wr, &mut m);
                let mut wrong = 0;
                for (y, x, o) in (0..h * w * c).map(|n| (n / c / w, n / c % w, n % c)) {
                    let input = |ky: usize, kx: usize| half(&m, (src.at as i64 + src.offset((y * win.sh + ky) as i64 + win.top, (x * win.sw + kx) as i64 + win.left)) as u32 + 2 * o as u32);
                    let place = dst.at + y as u32 * dst.row + x as u32 * dst.pixel + dst.size() * o as u32;
                    if kind == "dw9" {
                        let mut chain = [0u16; 3];
                        for t in 0..10 {
                            let p = if t == 0 { f16::from_f32(bias[o] * 0.5) } else {
                                let (ky, kx) = ((t - 1) / 3, (t - 1) % 3);
                                if ky < win.kh && kx < win.kw { f16::mul(input(ky, kx), f16::from_f32(at(o, 0, ky, kx) * 0.5)) } else { 0 }
                            };
                            chain[t % 3] = if t < 3 { p } else { f16::add(chain[t % 3], p) };
                        }
                        let y = f16::to_f64(f16::add(f16::add(chain[1], chain[2]), chain[0]));
                        let want = y.max(f16::to_f64(f16::from_f32(-0.5))).min(f16::to_f64(f16::from_f32(0.45)));
                        wrong += usize::from(f16::to_f64(half(&m, place)) != want);
                    } else {
                        let want = (0..win.kh * win.kw).map(|t| f16::to_f64(input(t / win.kw, t % win.kw))).fold(f64::NEG_INFINITY, f64::max);
                        wrong += usize::from(if dst.bytes { m.bytes(place, 1)[0] != (want * 255.0).round_ties_even() as u8 } else { f16::to_f64(half(&m, place)) != want });
                    }
                }
                println!("{kind} {}x{} step {} over {h}x{w}x{c}: {cycles} cycles", win.kh, win.kw, win.sh);
                assert_eq!(wrong, 0, "{kind} {h}x{w}x{c}");
            }
        }
    }

    #[test]
    fn mean_and_zeros() {
        let k = programs();
        let mut r = Random(7);
        for (c, h, w, edge) in [(8, 1, 1, 0), (256, 3, 3, 0), (1000, 13, 13, 0), (40, 5, 6, 1)] {
            let (mut m, src, dst) = picture(&mut r, c, h, w, edge);
            let mut wr = Writer::new(Some(&k), tables(&k));
            wr.mean(&src, &dst, c, h, w, 0.5).unwrap();
            let cycles = finish(wr, &mut m);
            for o in 0..c {
                let row = |y: usize| (0..w).fold(0, |s, x| f16::add(s, half(&m, src.at + y as u32 * src.row + x as u32 * src.pixel + 2 * o as u32)));
                let sum = (0..h).fold(0, |s, y| f16::add(s, row(y)));
                let want = f16::mul(sum, f16::from_f32(0.5 / (h * w) as f32));
                assert_eq!(f16::to_f64(half(&m, dst.at + 2 * o as u32)), f16::to_f64(want), "{c} {h} {w} channel {o}");
            }
            println!("mean of {h}x{w}x{c}: {cycles} cycles");
        }
        let mut m = Machine::new(SHAVES);
        let at = OUTPUT;
        m.put(at, &[7; 4000]);
        let mut wr = Writer::new(Some(&k), tables(&k));
        wr.fill(at + 16, 120, 48, 30).unwrap();
        wr.fill(at + 3800, 8, 16, 1).unwrap();
        finish(wr, &mut m);
        for (n, b) in m.bytes(at, 4000).iter().enumerate() {
            let zero = (16..16 + 30 * 120).contains(&n) && (n - 16) % 120 < 48 || (3800..3816).contains(&n);
            assert_eq!(*b == 0, zero, "byte {n}");
        }
    }

    #[test]
    fn covers_are_complete() {
        for (h, w) in [(1, 1), (13, 13), (28, 28), (48, 48), (55, 55), (111, 111), (96, 96), (3, 1000), (1, 257)] {
            for per in [1, 4] {
                let mut next = 0;
                for c in cover(h, w, per) {
                    assert_eq!(c.first, next);
                    assert!(c.pieces == 1 || c.rows * w % per == 0, "{h} {w} {c:?}");
                    next += c.rows * c.pieces;
                }
                assert_eq!(next, h);
            }
        }
    }
}
