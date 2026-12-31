//! From a network to an [`Image`]: strips, factors, addresses, and from them the tables and the work list.

use crate::image::{Image, Port, Stop, END, STOPS};
use crate::kernels::{Code, Programs};
use crate::net::{Net, Op, Shape, Window};
use crate::plan::{join, unit, Room, View, Weights, Windows, Writer, CMX, FAR, R, SHAVES, SLICE};
use crate::strips::{choose, cut};
use std::collections::HashMap;
use std::sync::Arc;

/// Sums inside the kernels are kept below this (the largest 16-bit float is 65504).
const LARGEST_SUM: f32 = 16000.0;
/// Values are stored at most this much larger than they are, unless all of a tensor are below 1: then its largest becomes this.
const LARGEST_FACTOR: f32 = 16.0;

#[derive(Clone, Debug)]
pub struct Options {
    /// Weights of 1 byte for convolutions.
    pub small: bool,
    /// Weights of 4, 2 or 1 bits where the numbers of a layer allow it without a change.
    pub pack: bool,
    /// Weights of ordinary convolutions in the 512 MB outside the slices; every SHAVE fetches the block it works on.
    pub far: bool,
    /// Slices that hold weights, from slice 0 on: how many. Without a number as few as possible; the last of them is then
    /// shared with tensors.
    pub weights: Option<usize>,
    /// Memory for tensors besides what is left in slices 0 to 11: (from, to).
    pub more: Vec<(u32, u32)>,
    /// Stop after every step, to measure it.
    pub timing: bool,
    /// Compute the steps from the first layer to the second in this many strips of rows (names of layers). Without these
    /// and without `bytes` the compiler chooses both.
    pub strips: Vec<(String, String, usize)>,
    /// Tensors kept with 1 byte per value (names).
    pub bytes: Vec<String>,
    /// Use only so many bytes of memory for tensors: tests small networks in strips.
    pub(crate) room: u32,
}

impl Default for Options {
    fn default() -> Self {
        Options { small: true, pack: true, far: false, weights: None, more: vec![], timing: false, strips: vec![], bytes: vec![], room: u32::MAX }
    }
}

impl Options {
    /// From words like `half`, `unpacked`, `ddr`, `timing`, `weights=SLICES`, `strips=LAYER,LAYER,N`, `bytes=TENSOR`, `more=FROM,TO`; what is
    /// something else is left alone.
    pub fn from_words<'a>(words: impl IntoIterator<Item = &'a str>) -> R<Options> {
        let mut o = Options::default();
        for w in words {
            let bad = || format!("cannot read {w}");
            match w.split_once('=').unwrap_or((w, "")) {
                ("half", "") => o.small = false,
                ("unpacked", "") => o.pack = false,
                ("ddr", "") => o.far = true,
                ("timing", "") => o.timing = true,
                ("weights", n) => o.weights = Some(n.parse().map_err(|_| bad())?),
                ("bytes", t) => o.bytes.push(t.into()),
                ("strips", t) => {
                    let [a, b, n] = t.split(',').collect::<Vec<_>>()[..] else { return Err(bad()) };
                    o.strips.push((a.into(), b.into(), n.parse().map_err(|_| bad())?));
                }
                ("more", t) => {
                    let mut e = t.split(',').map(|x| u32::from_str_radix(x, 16));
                    let (Some(Ok(a)), Some(Ok(b)), None) = (e.next(), e.next(), e.next()) else { return Err(bad()) };
                    o.more.push((a, b));
                }
                ("half" | "timing", _) => return Err(bad()),
                _ => {}
            }
        }
        Ok(o)
    }
}

/// What a network computes with real pictures: largest value of every tensor, and the largest sum inside every
/// convolution when nothing cancels; for one that is not depthwise with the units of [`unit`]. Measured once, kept in a
/// file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ranges {
    pub tensors: Vec<f32>,
    pub sums: Vec<f32>,
}

impl Ranges {
    /// `all`: every tensor of one picture, as [`Net::run`] gives them.
    pub fn add(&mut self, net: &Net, all: &[Vec<f32>]) {
        self.tensors.resize(net.tensors.len(), 0.0);
        self.sums.resize(net.layers.len(), 0.0);
        for (r, t) in self.tensors.iter_mut().zip(all) {
            *r = t.iter().fold(*r, |m, x| m.max(x.abs()));
        }
        for (k, l) in net.layers.iter().enumerate() {
            let Op::Conv { win, depthwise, weights, bias, .. } = &l.op else { continue };
            let per = weights.len() / bias.len();
            let mut abs = weights.clone();
            let mut b = bias.clone();
            for (w, b) in abs.chunks_mut(per).zip(&mut b) {
                let unit = if *depthwise { 1.0 } else { unit(w.iter().copied(), *b) };
                w.iter_mut().for_each(|x| *x = x.abs() / unit);
                *b = b.abs() / unit;
            }
            let op = Op::Conv { win: *win, depthwise: *depthwise, weights: abs, bias: b, lo: f32::NEG_INFINITY, hi: f32::INFINITY };
            let (s, d) = (net.tensors[l.inputs[0]].1, net.tensors[l.output].1);
            let x: Vec<f32> = all[l.inputs[0]].iter().map(|x| x.abs()).collect();
            let y = crate::net::compute(&op, &[&x], s, d);
            self.sums[k] = y.iter().fold(self.sums[k], |m, x| m.max(*x));
        }
    }

    /// The larger of both, for pictures measured apart.
    pub fn join(&mut self, o: &Ranges) {
        for (a, b) in self.tensors.iter_mut().zip(&o.tensors).chain(self.sums.iter_mut().zip(&o.sums)) {
            *a = a.max(*b);
        }
    }

    /// One line per tensor and layer: the number as the bits of a 32-bit float, readable behind it.
    pub fn text(&self, net: &Net) -> String {
        let line = |kind: &str, k: usize, x: f32, name: &str| format!("{kind} {k} {:08x} # {x} {name}\n", x.to_bits());
        let t = self.tensors.iter().enumerate().map(|(k, x)| line("tensor", k, *x, &net.tensors[k].0));
        t.chain(self.sums.iter().enumerate().map(|(k, x)| line("sum", k, *x, &net.layers[k].name))).collect()
    }

    pub fn read(text: &str) -> R<Ranges> {
        let mut r = Ranges::default();
        for l in text.lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            let [kind, k, bits, ..] = w[..] else { continue };
            let list = match kind { "tensor" => &mut r.tensors, "sum" => &mut r.sums, _ => return Err(format!("ranges: {l}")) };
            let (Ok(k), Ok(bits)) = (k.parse::<usize>(), u32::from_str_radix(bits, 16)) else { return Err(format!("ranges: {l}")) };
            if k != list.len() {
                return Err(format!("ranges: {l}: not in order"));
            }
            list.push(f32::from_bits(bits));
        }
        Ok(r)
    }
}

/// A piece of memory that holds a tensor (or several, side by side in the channels), or some of its rows.
#[derive(Clone, Debug)]
pub(crate) struct Store {
    pub name: String,
    pub shape: Shape,
    pub factor: f32,
    pub bytes: bool,
    /// Pixels of zeros needed around it: above, left, below, right.
    pub border: [usize; 4],
    pub view: View,
    /// Bytes from its first to its last, and how far in the pixel (0, 0) is.
    pub size: u32,
    pub inner: u32,
    /// First and last step that uses it.
    pub life: (usize, usize),
}

impl Store {
    fn begin(&self) -> u32 {
        self.view.at - self.inner
    }
    fn overlaps(&self, o: &Store) -> bool {
        self.begin() < o.begin() + o.size && o.begin() < self.begin() + self.size
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub layer: usize,
    pub src: usize,
    /// First channel in the store that is read.
    pub from: usize,
    pub dst: usize,
    /// First channel and row that is written.
    pub to: (usize, usize),
    /// The row of the whole tensor it begins with.
    pub row: usize,
    pub out: Shape,
    pub win: Windows,
}

/// Stores and steps of a network, tensors that are joined share a store.
fn lower(net: &Net) -> R<(Vec<Store>, Vec<Step>)> {
    // where a tensor lies: store and first channel
    let mut place: Vec<Option<(usize, usize)>> = vec![None; net.tensors.len()];
    let mut stores: Vec<Store> = vec![];
    let store = |name: &str, shape: Shape| Store {
        name: name.into(), shape, factor: 1.0, bytes: false, border: [0; 4],
        view: View { at: 0, pixel: 0, row: 0, bytes: false }, size: 0, inner: 0, life: (usize::MAX, 0),
    };
    for l in net.layers.iter().filter(|l| matches!(l.op, Op::Concat)) {
        let mut channel = 0;
        for &i in &l.inputs {
            if channel % 8 != 0 || place[i].is_some() || i == net.input {
                return Err(format!("{}: parts must be whole vectors of 8 channels and belong to one layer", l.name));
            }
            place[i] = Some((stores.len(), channel));
            channel += net.tensors[i].1.c;
        }
        if place[l.output].is_some() {
            return Err(format!("{}: joined tensors that are joined again are not supported", l.name));
        }
        place[l.output] = Some((stores.len(), 0));
        stores.push(store(&net.tensors[l.output].0, net.tensors[l.output].1));
    }
    for (k, t) in net.tensors.iter().enumerate() {
        if place[k].is_none() {
            place[k] = Some((stores.len(), 0));
            stores.push(store(&t.0, t.1));
        }
    }
    let place: Vec<(usize, usize)> = place.into_iter().flatten().collect();
    let mut steps = vec![];
    for (n, l) in net.layers.iter().enumerate() {
        let (Op::Conv { win, .. } | Op::MaxPool(win) | Op::AvgPool(win)) = &l.op else { continue };
        let Window { kh, kw, sh, sw, pad } = *win;
        let ((src, from), (dst, channel)) = (place[l.inputs[0]], place[l.output]);
        let win = Windows { kh, kw, sh, sw, top: -(pad[0] as i64), left: -(pad[1] as i64) };
        steps.push(Step { layer: n, src, from, dst, to: (channel, 0), row: 0, out: net.tensors[l.output].1, win });
    }
    // the input is the first store, the output the second in what follows
    let (a, b) = (place[net.input].0, place[net.output].0);
    let swap = |x: usize| if x == a { 0 } else if x < a { x + 1 } else { x };
    stores[..=a].rotate_right(1);
    steps.iter_mut().for_each(|s| (s.src, s.dst) = (swap(s.src), swap(s.dst)));
    if swap(b) == 0 || place[net.output].1 != 0 {
        return Err("the output of the network must be computed by a layer of its own".into());
    }
    if steps.last().is_some_and(|s| s.dst != swap(b)) {
        return Err("the output of the network must be what its last layer computes".into());
    }
    Ok((stores, steps))
}

/// Factors between stored and true values: sums must fit into 16-bit floats, bytes hold 0 to 1.
fn scale(net: &Net, stores: &mut [Store], steps: &[Step], ranges: &Ranges, largest: &[f32]) {
    // a max pool keeps the values, so its input and output share the factor
    let mut same: Vec<usize> = (0..stores.len()).collect();
    loop {
        let mut changed = false;
        for s in steps.iter().filter(|s| matches!(net.layers[s.layer].op, Op::MaxPool(_))) {
            let m = same[s.src].min(same[s.dst]);
            changed |= same[s.src] != m || same[s.dst] != m;
            (same[s.src], same[s.dst]) = (m, m);
        }
        if !changed {
            break;
        }
    }
    let mut value = vec![0.0f32; stores.len()];
    for (k, x) in largest.iter().enumerate() {
        value[same[k]] = value[same[k]].max(*x);
    }
    let power = |x: f32| x.log2().floor().exp2();
    let mut top: Vec<f32> = value.iter().map(|&x| if x > 0.0 && x < 1.0 { power(LARGEST_FACTOR / x.max(1e-20)) } else { LARGEST_FACTOR }).collect();
    let mut limit = |store: usize, value: f32, most: f32| {
        if value > 0.0 {
            let t = &mut top[same[store]];
            *t = t.min((most / value).log2().floor().exp2());
        }
    };
    for (k, value) in largest.iter().enumerate() {
        limit(k, *value, LARGEST_SUM);
    }
    for s in steps {
        match &net.layers[s.layer].op {
            // a depthwise convolution sums up in the scale of its output, the others in the scale of the input
            Op::Conv { depthwise: true, .. } => limit(s.dst, ranges.sums[s.layer], LARGEST_SUM),
            Op::Conv { .. } => limit(s.src, ranges.sums[s.layer], LARGEST_SUM),
            Op::AvgPool(w) => limit(s.src, largest[s.src] * (w.kh * w.kw) as f32, LARGEST_SUM),
            _ => {}
        }
    }
    for k in (1..stores.len()).filter(|&k| stores[k].bytes) {
        top[same[k]] = top[same[k]].min(1.0 / largest[k].max(1e-6));
    }
    // the factor of an average, out / in / pixels, must stay a normal 16-bit float (above 2^-14)
    for s in steps.iter().rev() {
        if let Op::AvgPool(w) = &net.layers[s.layer].op {
            let most = top[same[s.dst]] * 16384.0 / (w.kh * w.kw).next_power_of_two() as f32;
            top[same[s.src]] = top[same[s.src]].min(most);
        }
    }
    // what a layer multiplies with, weight or unit times out / in, must be a normal 16-bit float too: the input is kept smaller
    // for a layer with small weights, as long as its values stay far above 2^-14; and the output, where it would be too large
    let fixed: Vec<bool> = (0..stores.len()).map(|m| (0..stores.len()).any(|k| same[k] == m && (k == 0 || stores[k].bytes))).collect();
    let sizes: Vec<(usize, usize, f32, f32, f32)> = steps.iter().filter_map(|s| {
        let Op::Conv { depthwise, weights, bias, .. } = &net.layers[s.layer].op else { return None };
        // 0 for a channel that is nothing at all
        let of = |(w, b): (&[f32], &f32)| match w.iter().fold(0.0f32, |m, w| m.max(w.abs())) {
            x if *depthwise => x,
            0.0 if *b == 0.0 => 0.0,
            _ => unit(w.iter().copied(), *b),
        };
        let all: Vec<f32> = weights.chunks(weights.len() / bias.len()).zip(bias).map(of).collect();
        let most = all.iter().fold(0.0f32, |m, x| m.max(*x));
        let least = all.iter().copied().filter(|x| *x > 0.0).fold(most, f32::min);
        Some((same[s.src], same[s.dst], least, most, if *depthwise { 512.0 } else { 8192.0 }))
    }).collect();
    let floor = |store: usize| if value[store] > 0.0 { power(4.0 / value[store]) } else { 0.0 };
    for _ in 0..2 * steps.len() {
        let before = top.clone();
        // an average multiplies with out / in / pixels
        for s in steps.iter().rev() {
            let Op::AvgPool(w) = &net.layers[s.layer].op else { continue };
            let (src, dst, n) = (same[s.src], same[s.dst], (w.kh * w.kw).next_power_of_two() as f32);
            if !fixed[src] {
                top[src] = top[src].min((top[dst] * 16384.0 / n).max(floor(src)));
            }
            if !fixed[dst] {
                top[dst] = top[dst].min((top[src] * 16384.0).max(floor(dst)));
            }
        }
        for &(src, dst, least, most, room) in sizes.iter().rev().filter(|s| s.3 > 0.0) {
            if !fixed[src] && value[src] > 0.0 {
                top[src] = top[src].min(power(least * top[dst] * room).max(floor(src)));
            }
            if !fixed[dst] {
                top[dst] = top[dst].min(power(16384.0 * if src == same[0] { 1.0 } else { top[src] } / most).max(floor(dst)));
            }
        }
        if top == before {
            break;
        }
    }
    for (k, s) in stores.iter_mut().enumerate() {
        s.factor = if k == 0 { 1.0 } else { top[same[k]] };
    }
}

/// Zeros needed around every store, and from that its size.
pub(crate) fn shapes(net: &Net, stores: &mut [Store], steps: &[Step]) -> R<()> {
    for s in steps {
        let t = &mut stores[s.src];
        let over = |first: i64, n: usize, step: usize, k: usize, size: usize| {
            let end = first + ((n - 1) * step + k) as i64;
            ((-first).max(0) as usize, (end - size as i64).max(0) as usize)
        };
        let (above, below) = over(s.win.top, s.out.h, s.win.sh, s.win.kh, t.shape.h);
        let (left, right) = over(s.win.left, s.out.w, s.win.sw, s.win.kw, t.shape.w);
        for (b, x) in t.border.iter_mut().zip([above, left, below, right]) {
            *b = (*b).max(x);
        }
    }
    // a picture of up to 4 colours takes 4 bytes per pixel, if all windows begin at multiples of 8 bytes; otherwise 8. For windows
    // that begin at odd columns the picture itself lies 4 bytes aside.
    let c = stores[0].shape.c;
    let windows = || steps.iter().filter(|s| s.src == 0).map(|s| s.win);
    let odd = windows().any(|w| w.left % 2 != 0);
    let small = c <= 4 && windows().all(|w| w.sw % 2 == 0 && (w.left % 2 != 0) == odd);
    if small && (stores[0].border[1] % 2 != 0) != odd {
        stores[0].border[1] += 1;
    }
    stores[0].bytes = true;
    for (k, t) in stores.iter_mut().enumerate() {
        let values = if k == 0 && small { 4 } else { t.shape.c.next_multiple_of(8) };
        let pixel = (values * if t.bytes { 1 } else { 2 }) as u32;
        let [above, left, below, right] = t.border.map(|b| b as u32);
        let row = ((t.shape.w as u32 + left.max(right)) * pixel).next_multiple_of(8);
        if row as u64 * (t.shape.h as u64 + above as u64 + below as u64) >= 1 << 31 {
            return Err(format!("{} is too large", t.name));
        }
        t.view = View { at: 0, pixel, row, bytes: t.bytes };
        t.inner = above * row + left * pixel;
        if k > 0 || !small {
            t.inner = t.inner.next_multiple_of(16);
        }
        // until `place` finds its address
        t.view.at = CMX + t.inner;
        // the last row has room for both sides like the others (`border` writes them together), and a vector may reach a little
        // behind the last pixel of a picture
        t.size = (t.inner + (t.shape.h as u32 - 1 + below) * row + (t.shape.w as u32 + left.max(right)) * pixel + 8).next_multiple_of(16);
    }
    // the border may be there for another layer
    let outside = |s: &Step| {
        let over = |first: i64, n: usize, step: usize, k: usize, size: usize| first < 0 || first + ((n - 1) * step + k) as i64 > size as i64;
        let t = &stores[s.src].shape;
        over(s.win.top, s.out.h, s.win.sh, s.win.kh, t.h) || over(s.win.left, s.out.w, s.win.sw, s.win.kw, t.w)
    };
    if steps.iter().any(|s| matches!(net.layers[s.layer].op, Op::MaxPool(_)) && outside(s) && !never_negative(net, net.layers[s.layer].inputs[0])) {
        return Err("a max pool over a border needs an input without negative values".into());
    }
    // the first or the last window of a max pool, up and down or across
    let empty = |s: &Step| {
        let none = |first: i64, n: usize, step: usize, k: usize, size: usize| first + k as i64 <= 0 || first + ((n - 1) * step) as i64 >= size as i64;
        let t = &stores[s.src].shape;
        none(s.win.top, s.out.h, s.win.sh, s.win.kh, t.h) || none(s.win.left, s.out.w, s.win.sw, s.win.kw, t.w)
    };
    if let Some(s) = steps.iter().find(|s| matches!(net.layers[s.layer].op, Op::MaxPool(_)) && empty(s)) {
        return Err(format!("{}: a window of a max pool lies in the border", net.layers[s.layer].name));
    }
    Ok(())
}

/// Whether all parts of a store come from max pools.
pub(crate) fn from_pools(net: &Net, steps: &[Step], store: usize) -> bool {
    steps.iter().filter(|s| s.dst == store).all(|s| matches!(net.layers[s.layer].op, Op::MaxPool(_)))
}

/// Whether a tensor holds only numbers from 0 on.
pub(crate) fn never_negative(net: &Net, tensor: usize) -> bool {
    tensor == net.input || net.layers.iter().filter(|l| l.output == tensor).all(|l| match &l.op {
        Op::Conv { lo, .. } => *lo >= 0.0,
        _ => l.inputs.iter().all(|&t| never_negative(net, t)),
    })
}

/// The store that found no place.
pub(crate) struct NoRoom {
    pub why: String,
}

/// Addresses for the stores: large ones first, each in the first place that is free while it is needed.
pub(crate) fn place(stores: &mut [Store], rooms: &[(u32, u32)]) -> Result<(), NoRoom> {
    let mut order: Vec<usize> = (0..stores.len()).filter(|&k| stores[k].life.0 != usize::MAX).collect();
    order.sort_by_key(|&k| (std::cmp::Reverse(stores[k].size), k));
    let mut done: Vec<usize> = vec![];
    for &k in &order {
        let (life, size) = (stores[k].life, stores[k].size);
        let mut found = None;
        'rooms: for &(from, to) in rooms {
            let mut at = from.next_multiple_of(16);
            while at + size <= to {
                let hit = done.iter().map(|&d| &stores[d]).find(|d| {
                    d.life.0 <= life.1 && life.0 <= d.life.1 && at < d.begin() + d.size && d.begin() < at + size
                });
                match hit {
                    Some(d) => at = (d.begin() + d.size).next_multiple_of(16),
                    None => {
                        found = Some(at);
                        break 'rooms;
                    }
                }
            }
        }
        let at = found.ok_or_else(|| {
            let others: Vec<String> = done.iter().map(|&d| &stores[d]).filter(|d| d.life.0 <= life.1 && life.0 <= d.life.1)
                .map(|d| format!("{} {:#x} {} bytes", d.name, d.begin(), d.size)).collect();
            let why = format!("no room for {} ({size} bytes, steps {} to {}) in {rooms:x?} beside {}", stores[k].name, life.0, life.1, others.join(", "));
            NoRoom { why }
        })?;
        stores[k].view.at = at + stores[k].inner;
        done.push(k);
    }
    Ok(())
}

/// Records that write the zeros around a store.
fn border(w: &mut Writer, t: &Store) -> R<()> {
    let [above, left, below, right] = t.border.map(|b| b as u32);
    let (row, pixel) = (t.view.row, t.view.pixel);
    let (at, h, width) = (t.view.at, t.shape.h as u32, t.shape.w as u32);
    let side = left.max(right) * pixel;
    if side % 16 != 0 || pixel % 16 != 0 {
        return Err(format!("{}: a border of {side} bytes", t.name));
    }
    let across = left * pixel + width * pixel + right * pixel;
    if above > 0 {
        w.fill(at - above * row - left * pixel, row, across, above as usize)?;
    }
    if side > 0 {
        if left > 0 {
            w.fill(at - left * pixel, row, left * pixel, 1)?;
        }
        // right of a row and left of the next one are the same memory
        w.fill(at + width * pixel, row, side, h as usize)?;
    }
    if below > 0 {
        w.fill(at + h * row - left * pixel, row, across, below as usize)?;
    }
    Ok(())
}

/// Stores and steps with their factors and sizes, `o.strips` applied.
pub(crate) fn arrange(net: &Net, ranges: &Ranges, o: &Options) -> R<(Vec<Store>, Vec<Step>)> {
    let (mut stores, mut steps) = lower(net)?;
    let layer = |name: &str| net.layers.iter().position(|l| l.name == name).ok_or(format!("no layer {name}"));
    for name in &o.bytes {
        let k = stores.iter().position(|t| t.name == *name).ok_or(format!("no tensor {name}"))?;
        if net.tensors.iter().position(|t| t.0 == *name).is_none_or(|t| !never_negative(net, t)) {
            return Err(format!("{name} may hold numbers below zero, bytes cannot"));
        }
        if !from_pools(net, &steps, k) {
            return Err(format!("{name} is not made by max pools alone, and only they write bytes"));
        }
        stores[k].bytes = true;
    }
    let largest: Vec<f32> = stores.iter().map(|s| net.tensors.iter().position(|t| t.0 == s.name).map_or(0.0, |k| ranges.tensors[k])).collect();
    scale(net, &mut stores, &steps, ranges, &largest);
    for (a, b, n) in &o.strips {
        let (a, b) = (layer(a)?, layer(b)?);
        let first = steps.iter().position(|s| s.layer == a).ok_or("strips begin at a layer that computes nothing")?;
        let last = steps.iter().rposition(|s| s.layer == b).ok_or("strips end at a layer that computes nothing")?;
        if last < first {
            return Err("strips end before they begin".into());
        }
        cut(&mut stores, &mut steps, first, last, *n)?;
    }
    shapes(net, &mut stores, &steps)?;
    lives(&mut stores, &steps);
    Ok((stores, steps))
}

/// First and last step that uses each store; the picture and the answer are there from the start and until the end.
pub(crate) fn lives(stores: &mut [Store], steps: &[Step]) {
    stores.iter_mut().for_each(|s| s.life = (usize::MAX, 0));
    for (k, s) in steps.iter().enumerate() {
        for t in [s.src, s.dst] {
            let l = &mut stores[t].life;
            *l = (l.0.min(k), l.1.max(k));
        }
    }
    stores[0].life.0 = 0;
    if let Some(s) = steps.last() {
        stores[s.dst].life.1 = steps.len();
    }
}

/// Where everything but the tensors lies, known after the first pass.
pub(crate) struct Layout {
    code: Arc<Code>,
    flags: u32,
    tables: Room,
    list: Room,
    placed: HashMap<usize, Vec<u32>>,
    /// Memory for tensors.
    pub rooms: Vec<(u32, u32)>,
    note: String,
}

/// One pass over all steps: tables, weights and work list go into `w`. In the first pass (`last` = false) the stores have
/// no addresses yet and only the sizes count.
fn pass(net: &Net, o: &Options, stores: &[Store], steps: &[Step], w: &mut Writer, flags: u32, last: bool) -> R<Vec<Stop>> {
    let mut stops: Vec<Stop> = vec![];
    // zeros around stores whose memory nothing else uses are written once, by the host
    let used = |t: &Store| t.life.0 != usize::MAX;
    // without addresses: all of them
    let shared: Vec<bool> = (0..stores.len()).map(|k| {
        !last || stores.iter().enumerate().any(|(j, t)| j != k && used(t) && used(&stores[k]) && t.overlaps(&stores[k]))
    }).collect();
    if last {
        for (_, t) in stores.iter().enumerate().filter(|(k, t)| *k != 0 && used(t) && !shared[*k] && t.border != [0; 4]) {
            w.parts.push((t.begin(), vec![0; t.size as usize]));
        }
    }
    // stores read and written since the SHAVEs last waited for each other
    let mut open: Vec<(usize, bool)> = vec![];
    for (k, s) in steps.iter().enumerate() {
        // without addresses: as many waits as there can be
        let hit = !last || open.iter().any(|&(t, written)| {
            (written && t == s.src) || (!written && t == s.dst) || (t != s.dst && stores[t].overlaps(&stores[s.dst]))
        });
        if (hit || o.timing) && !open.is_empty() {
            w.wait(flags)?;
            open.clear();
        }
        open.extend([(s.src, false), (s.dst, true)]);
        let (src, dst) = (&stores[s.src], &stores[s.dst]);
        if dst.life.0 == k && shared[s.dst] && dst.border != [0; 4] {
            border(w, dst)?;
        }
        let shift = |t: &Store, c: usize, r: usize| View { at: t.view.at + r as u32 * t.view.row + c as u32 * t.view.size(), ..t.view };
        let (a, b) = (shift(src, s.from, 0), shift(dst, s.to.0, s.to.1));
        let l = &net.layers[s.layer];
        match &l.op {
            Op::Conv { win, depthwise, weights, bias, lo, hi } => {
                let ins = weights.len() / bias.len() / win.kh / win.kw;
                let at = |o: usize, i: usize, y: usize, x: usize| weights[((o * ins + i) * win.kh + y) * win.kw + x];
                let ws = Weights { ins, outs: bias.len(), at: &at, bias, scale: (src.factor, dst.factor), lo: *lo, hi: *hi };
                if *depthwise {
                    w.depthwise(&a, &b, s.out.h, s.out.w, &s.win, &ws, o.far)
                } else {
                    w.conv(s.layer, &a, &b, s.out.h, s.out.w, &s.win, &ws, o.small, o.pack, o.far)
                }
            }
            Op::MaxPool(_) => w.largest(&a, &b, s.out.c, s.out.h, s.out.w, &s.win),
            // an average over a small window is a depthwise convolution with equal weights
            Op::AvgPool(win) if win.kh <= 3 && win.kw <= 3 => {
                let at = |_: usize, _: usize, _: usize, _: usize| 1.0 / (win.kh * win.kw) as f32;
                let far = f32::INFINITY;
                let ws = Weights { ins: 1, outs: s.out.c, at: &at, bias: &vec![0.0; s.out.c], scale: (src.factor, dst.factor), lo: -far, hi: far };
                w.depthwise(&a, &b, s.out.h, s.out.w, &s.win, &ws, o.far)
            }
            Op::AvgPool(_) if (s.out.h, s.out.w) == (1, 1) && s.win.top == 0 && s.win.left == 0 => {
                w.mean(&a, &b, s.out.c, s.win.kh, s.win.kw, dst.factor / src.factor)
            }
            _ => Err("this window is not supported".into()),
        }.map_err(|e| format!("{}: {e}", l.name))?;
        let work = work(net, s);
        if o.timing {
            w.wait(flags)?;
            w.halt()?;
            open.clear();
            let part = if s.out.h == net.tensors[l.output].1.h { String::new() } else { format!(" rows {} to {}", s.row, s.row + s.out.h - 1) };
            let port = Port { view: b, shape: s.out, factor: dst.factor, memory: (dst.begin(), dst.size) };
            stops.push(Stop { name: l.name.clone() + &part, work, made: Some((l.output, s.row, port)) });
        } else if let Some(all) = stops.last_mut() {
            all.work += work;
        } else {
            stops.push(Stop { name: "all".into(), work, made: None });
        }
    }
    if !o.timing {
        w.wait(flags)?;
        w.halt()?;
    }
    Ok(stops)
}

/// Multiply-adds of a step.
pub(crate) fn work(net: &Net, s: &Step) -> u64 {
    match &net.layers[s.layer].op {
        Op::Conv { weights, .. } => (weights.len() * s.out.h * s.out.w) as u64,
        _ => 0,
    }
}

/// Cycles of a step on 12 SHAVEs, from the lengths of the loops in the kernels.
pub(crate) fn cycles(net: &Net, s: &Step) -> u64 {
    let pixels = s.out.h * s.out.w;
    let c = s.out.c.div_ceil(8);
    let n = match &net.layers[s.layer].op {
        Op::Conv { depthwise: false, weights, bias, .. } => 92 * (weights.len() / bias.len()).div_ceil(16) * c * pixels.div_ceil(4),
        Op::Conv { .. } => 17 * c * pixels,
        Op::MaxPool(_) => 14 * c * pixels,
        Op::AvgPool(w) => 8 * c * w.kh * w.kw * pixels,
        _ => 0,
    };
    n as u64 / SHAVES as u64
}

/// Room for programs, tables, work list and weights, and what is left for tensors: the programs at both ends of the
/// slices ([`Code`]), tables and list in slice 0, then the weights, and the tensors above them.
pub(crate) fn layout(net: &Net, o: &Options, programs: &Programs, stores: &[Store], steps: &[Step]) -> R<Layout> {
    // everything in one row, to see how much it is
    let row = Room { from: CMX, to: CMX + SHAVES as u32 * SLICE };
    let mut w = Writer::new(None, row);
    pass(net, o, stores, steps, &mut w, CMX, false)?;
    let code = programs.code(&w.programs)?;
    let mut free = code.free();
    for &(from, to) in &o.more {
        match free.last_mut() {
            Some(last) if last.1 == from => last.1 = to,
            _ => free.push((from, to)),
        }
    }
    let first = free.first_mut().ok_or("no memory")?;
    let mut tables = Room { from: first.0, to: first.1 };
    let flags = tables.take(4 * SHAVES, 16, "flags")?;
    let mut behind = tables;
    behind.take((w.tables.from - row.from) as usize, 16, "the tables")?;
    tables.to = behind.from;
    first.0 = behind.from.next_multiple_of(16);
    // the work list behind the tables, or in the next piece that has room for it
    let bytes = w.records.len() as u32;
    let at = free.iter_mut().find(|f| f.0 + bytes <= f.1).ok_or_else(|| format!("no room for the work list: {bytes} bytes"))?;
    let list = Room { from: at.0, to: at.0 + bytes };
    at.0 = list.to.next_multiple_of(16);

    // weights in as few slices as they can be packed into, and those as full as they get
    let mut slices: Vec<(u32, u32)> = vec![];
    for &(mut from, to) in &free {
        while from < to {
            let end = (from + 1).next_multiple_of(SLICE).min(to);
            slices.push((from, end));
            from = end;
        }
    }
    let all = w.all_weights();
    let within = |n: u32| slices.iter().copied().filter(|s| s.0 < CMX + n * SLICE).collect::<Vec<_>>();
    let mut last = 0;
    let mut left = (1..=16).find_map(|n| {
        last = n;
        w.place_weights(within(n)).ok()
    }).ok_or_else(|| format!("no room for {all} bytes of weights"))?;
    if let Some(n) = o.weights {
        last = last.max(n.min(16) as u32);
        left = w.place_weights(within(last))?;
    } else {
        // the last slice from its start: everything behind belongs to the tensors
        for k in (1..SLICE / 1024).rev() {
            let mut some = within(last);
            let Some(s) = some.last_mut() else { break };
            s.1 = s.1.saturating_sub(1024 * k).max(s.0);
            if let Ok(l) = w.place_weights(some) {
                left = l;
                break;
            }
        }
    }
    let end = left.last().map_or(CMX, |l| l.1);
    let mut rooms: Vec<(u32, u32)> = free.iter().map(|f| (f.0.max(end), f.1)).filter(|f| f.1 > f.0).collect();
    // what is left at the ends of the slices with weights; the last of them may go on
    match (left.pop(), rooms.first_mut()) {
        (Some(l), Some(r)) if l.1 == r.0 => r.0 = l.0,
        (Some(l), _) => left.push(l),
        _ => {}
    }
    rooms.extend(left.into_iter().filter(|l| l.1 > l.0));
    let mut most = o.room;
    for r in &mut rooms {
        r.1 = r.1.min(r.0.saturating_add(most));
        most -= r.1 - r.0;
    }
    rooms.retain(|r| r.1 > r.0);
    let mut note: Vec<String> = w.used.iter().map(|(what, n)| format!("{what} {n}")).collect();
    if w.far > FAR {
        note.push(format!("weights outside the slices {}", w.far - FAR));
    }
    note.push(format!("code 12 x {}, work list {}, weights {all} up to {end:#x}", code.size, w.records.len()));
    if !w.packed.is_empty() {
        let l: Vec<String> = w.packed.iter().map(|(l, b)| format!("{} {b}", net.layers[*l].name)).collect();
        note.push(format!("bits per weight: {}", l.join(" ")));
    }
    Ok(Layout { code, flags, tables, list, placed: w.placed, rooms, note: note.join(", ") })
}

/// Whether weights of 4, 2 and 1 bits take less memory in all than weights of 1 byte: every SHAVE needs a room to unpack
/// them, which a small network does not earn back.
fn packing_saves(net: &Net, ranges: &Ranges, o: &Options, programs: &Programs) -> R<bool> {
    let (stores, steps) = arrange(net, ranges, o)?;
    let bytes = |pack: bool| -> R<usize> {
        let mut w = Writer::new(None, Room { from: CMX, to: CMX + SHAVES as u32 * SLICE });
        pass(net, &Options { pack, ..o.clone() }, &stores, &steps, &mut w, CMX, false)?;
        Ok(w.all_weights() + SHAVES * programs.code(&w.programs)?.size as usize)
    };
    Ok(bytes(true)? < bytes(false)?)
}

/// Without strips in the options they are chosen here, where a network needs them.
pub fn compile(net: &Net, ranges: &Ranges, o: &Options) -> R<Image> {
    if (ranges.tensors.len(), ranges.sums.len()) != (net.tensors.len(), net.layers.len()) {
        let (a, b) = ((ranges.tensors.len(), ranges.sums.len()), (net.tensors.len(), net.layers.len()));
        return Err(format!("ranges for another network: {} tensors and {} sums instead of {} and {}", a.0, a.1, b.0, b.1));
    }
    if let Some(k) = ranges.tensors.iter().position(|x| !x.is_finite()) {
        return Err(format!("{}: its largest value is not finite", net.tensors[k].0));
    }
    if ranges.sums.iter().any(|x| !x.is_finite()) {
        return Err("ranges: a sum is not finite".into());
    }
    for l in &net.layers {
        if matches!(&l.op, Op::Conv { weights, bias, .. } if weights.iter().chain(bias).any(|x| !x.is_finite())) {
            return Err(format!("{}: a weight is not finite", l.name));
        }
    }
    if o.more.iter().any(|&(from, to)| from < CMX || from > to || to > END) {
        return Err(format!("more={:x?}: the memory ends at {END:#x}", o.more));
    }
    let programs = Programs::default();
    let o = &Options { pack: o.pack && (o.far || packing_saves(net, ranges, o, &programs)?), ..o.clone() };
    let (o, stores, steps, l) = if o.strips.is_empty() && o.bytes.is_empty() {
        choose(net, ranges, &programs, o)?
    } else {
        let (mut stores, steps) = arrange(net, ranges, o)?;
        let l = layout(net, o, &programs, &stores, &steps)?;
        place(&mut stores, &l.rooms).map_err(|e| format!("{}; besides: {}", e.why, l.note))?;
        (o.clone(), stores, steps, l)
    };
    let output = steps.last().map(|s| s.dst).ok_or("the network computes nothing")?;
    let mut w = Writer::new(Some(&l.code), l.tables);
    w.placed = l.placed;
    let stops = pass(net, &o, &stores, &steps, &mut w, l.flags, true)?;
    w.parts.extend(l.code.copies()?);
    if w.records.len() as u32 > l.list.to - l.list.from {
        return Err("the work list grew while it was written".into());
    }
    w.parts.push((l.list.from, std::mem::take(&mut w.records)));
    let port = |t: &Store| Port { view: t.view, shape: t.shape, factor: t.factor, memory: (t.begin(), t.size) };
    let parts = join(w.parts)?;
    let tensors = stores.iter().filter(|t| t.life.0 != usize::MAX).map(|t| t.begin() + t.size);
    let end = parts.iter().filter(|p| p.0 < FAR).map(|(at, b)| at + b.len() as u32).chain(tensors).max().ok_or("the network computes nothing")?;
    let mut notes = vec![("softmax".into(), if net.softmax { "yes" } else { "no" }.into()), ("memory".into(), l.note)];
    notes.extend(o.strips.iter().map(|(a, b, n)| ("strips".into(), format!("{a} to {b}: {n}"))));
    notes.extend(o.bytes.iter().map(|t| ("bytes".into(), t.clone())));
    if stops.len() > STOPS {
        return Err(format!("{} stops, but {STOPS} are the most", stops.len()));
    }
    let image = Image {
        parts,
        input: port(&stores[0]),
        output: port(&stores[output]),
        code: std::array::from_fn(|n| l.code.base(n)),
        start: l.code.label("start")?,
        next: l.code.label("next")?,
        stop: l.code.label("stop")?,
        flags: l.flags,
        list: l.list.from,
        end,
        steps: stops,
        notes,
    };
    // what the loader would refuse is said here
    image.check(END).map(|()| image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::Layer;
    use crate::plan::tests::Random;
    use crate::run::{load, run};
    use shave_asm::sim::Machine;

    fn add(net: &mut Net, op: Op, inputs: &[usize], c: usize) -> usize {
        let s = net.tensors[inputs[0]].1;
        let out = match &op {
            Op::Conv { win, .. } | Op::MaxPool(win) | Op::AvgPool(win) => win.over(s, c).unwrap(),
            Op::Concat => Shape { c, ..s },
        };
        let k = net.layers.len();
        net.tensors.push((format!("tensor {k}"), out));
        net.output = net.tensors.len() - 1;
        net.layers.push(Layer { name: format!("layer{k}"), op, inputs: inputs.to_vec(), output: net.output });
        net.output
    }

    /// Layers of one pixel, every weight and every bias of a layer the same: (depthwise, channels, weight, bias).
    fn even(layers: &[(bool, usize, f32, f32)]) -> R<Vec<f32>> {
        let mut net = Net::default();
        net.tensors.push(("picture".into(), Shape { c: 8, h: 1, w: 1 }));
        let win = Window { kh: 1, kw: 1, sh: 1, sw: 1, pad: [0; 4] };
        let mut t = 0;
        for &(depthwise, c, weight, bias) in layers {
            let ins = if depthwise { 1 } else { net.tensors[t].1.c };
            let op = Op::Conv { win, depthwise, weights: vec![weight; c * ins], bias: vec![bias; c], lo: f32::NEG_INFINITY, hi: f32::INFINITY };
            t = add(&mut net, op, &[t], c);
        }
        let mut ranges = Ranges::default();
        ranges.add(&net, &net.run(&[1.0; 8]));
        let image = compile(&net, &ranges, &Options::default())?;
        let mut m = Machine::new(SHAVES);
        load(&mut m, &image)?;
        Ok(run(&mut m, &image, &[255; 8])?.0)
    }

    #[test]
    fn weights_of_every_size_are_kept() {
        let near = |y: Vec<f32>, want: f32| assert!(y.iter().all(|y| (y / want - 1.0).abs() < 0.002), "{want}: {y:?}");
        near(even(&[(false, 128, 100.0, 0.0), (true, 128, 0.003, 0.0), (false, 8, 1.0, 0.0)]).unwrap(), 307.2);
        near(even(&[(false, 8, 1e10, 0.0), (false, 8, 0.0, 1000.0)]).unwrap(), 1000.0);
        near(even(&[(false, 8, 1e-4, 0.0), (true, 8, 1e-3, 0.0), (false, 8, 1e6, 0.0)]).unwrap(), 6.4);
        assert!(even(&[(false, 8, f32::NAN, 0.0)]).is_err());
    }

    /// The answer for a picture of ones, of layers with the size 1 x 1 in front of an average over the picture or none.
    fn answer(w: usize, layers: Vec<(bool, Vec<f32>, usize, f32)>, average: bool) -> Vec<f32> {
        let win = Window { kh: 1, kw: 1, sh: 1, sw: 1, pad: [0; 4] };
        let mut net = Net { tensors: vec![("picture".into(), Shape { c: 8, h: 1, w })], ..Default::default() };
        for (t, (depthwise, weights, outs, hi)) in layers.into_iter().enumerate() {
            let op = Op::Conv { win, depthwise, weights, bias: vec![0.0; outs], lo: f32::NEG_INFINITY, hi };
            net.tensors.push((format!("t{t}"), Shape { c: outs, h: 1, w }));
            net.layers.push(Layer { name: format!("layer{t}"), op, inputs: vec![t], output: t + 1 });
        }
        if average {
            let (t, c) = (net.tensors.len(), net.tensors[net.tensors.len() - 1].1.c);
            net.tensors.push(("mean".into(), Shape { c, h: 1, w: 1 }));
            net.layers.push(Layer { name: "mean".into(), op: Op::AvgPool(Window { kw: w, ..win }), inputs: vec![t - 1], output: t });
        }
        net.output = net.tensors.len() - 1;
        let mut ranges = Ranges::default();
        ranges.add(&net, &net.run(&vec![1.0; 8 * w]));
        let mut m = Machine::new(SHAVES);
        let image = compile(&net, &ranges, &Options::default()).unwrap();
        load(&mut m, &image).unwrap();
        run(&mut m, &image, &vec![255; 8 * w]).unwrap().0
    }

    #[test]
    fn channels_of_very_different_size_and_an_average_behind_a_limit() {
        // one channel has 50000 x 0.00001, the others 1 x 0.5; then all are added up, and the first alone
        let (first, own) = ([vec![6250.0; 8], vec![0.125; 127 * 8]].concat(), [vec![1e-5], vec![0.5; 127]].concat());
        let sums: Vec<f32> = (0..8 * 128).map(|k| if k > 0 && k < 128 { 0.0 } else { 1.0 }).collect();
        let far = f32::INFINITY;
        let y = answer(1, vec![(false, first, 128, far), (true, own, 128, far), (false, sums, 8, far)], false);
        assert!((y[0] - 0.5).abs() < 0.01 && y[1..].iter().all(|y| (y - 64.0).abs() < 0.2), "{y:?}");
        // numbers of 1e17 that are cut off at 6
        assert_eq!(answer(2, vec![(false, vec![1e10; 64], 8, far), (false, vec![1e6; 64], 8, 6.0)], true), [6.0; 8]);
    }

    fn conv(r: &mut Random, s: Shape, outs: usize, win: Window, depthwise: bool, relu: bool) -> Op {
        let ins = if depthwise { 1 } else { s.c };
        let n = ins * win.kh * win.kw;
        let weights = (0..outs * n).map(|_| r.float() * 1.7 / (n as f32).sqrt()).collect();
        let bias = (0..outs).map(|_| r.float() * 0.2).collect();
        Op::Conv { win, depthwise, weights, bias, lo: if relu { 0.0 } else { f32::NEG_INFINITY }, hi: f32::INFINITY }
    }

    /// Up to 8 layers of all kinds behind a small picture, with windows, steps and borders at random.
    fn network(r: &mut Random) -> Net {
        let mut net = Net::default();
        net.tensors.push(("picture".into(), Shape { c: [1, 3, 4, 8][r.pick(0, 3)], h: r.pick(12, 48), w: r.pick(12, 48) }));
        let mut t = 0;
        // values below zero may not go into a pool with a border
        let mut positive = true;
        for _ in 0..r.pick(2, 8) {
            let s = net.tensors[t].1;
            let side = |r: &mut Random, n: usize, k: usize| if n < 6 { (1, k / 2) } else { (r.pick(1, 2), r.pick(0, k - 1)) };
            let (kh, kw) = [(1, 1), (3, 3), (3, 3), (1, 3), (2, 2)][r.pick(0, 4)];
            let ((sh, top), (sw, left)) = (side(r, s.h, kh), side(r, s.w, kw));
            let win = Window { kh, kw, sh, sw, pad: [top, left, r.pick(top, kh - 1), r.pick(left, kw - 1)] };
            let one = Window { kh: 1, kw: 1, sh: 1, sw: 1, pad: [0; 4] };
            let relu = r.pick(0, 3) > 0;
            t = match r.pick(0, 7) {
                0 | 1 if t != 0 => {
                    let op = conv(r, s, s.c, win, true, relu);
                    positive = relu;
                    add(&mut net, op, &[t], s.c)
                }
                2 if t != 0 && (positive || win.pad == [0; 4]) => add(&mut net, Op::MaxPool(win), &[t], s.c),
                3 | 4 if t != 0 => {
                    let (a, b) = (8 * r.pick(1, 3), 8 * r.pick(1, 3));
                    let three = Window { kh: 3, kw: 3, pad: [1; 4], ..one };
                    let (x, y) = (conv(r, s, a, one, false, relu), conv(r, s, b, three, false, relu));
                    positive = relu;
                    let (x, y) = (add(&mut net, x, &[t], a), add(&mut net, y, &[t], b));
                    add(&mut net, Op::Concat, &[x, y], a + b)
                }
                _ => {
                    let outs = 8 * r.pick(1, 4);
                    let op = conv(r, s, outs, win, false, relu);
                    positive = relu;
                    add(&mut net, op, &[t], outs)
                }
            };
        }
        let outs = r.pick(1, 13);
        let op = conv(r, net.tensors[t].1, outs, Window { kh: 1, kw: 1, sh: 1, sw: 1, pad: [0; 4] }, false, false);
        add(&mut net, op, &[t], outs);
        net
    }

    /// Networks nobody thought of. Without strips the model of the chip gives what 32-bit floats give, with strips the same to
    /// the last bit; also for a second picture, so nothing that stays in the memory is destroyed. NETWORKS=FROM,TO tries others.
    #[test]
    fn random_networks() {
        let one = |seed: u64| -> (usize, usize, f32) {
            let mut r = Random(seed * 0x9E37_79B9 + 1);
            let net = network(&mut r);
            let pictures: Vec<Vec<u8>> = (0..2).map(|_| (0..net.tensors[0].1.count()).map(|_| r.next() as u8).collect()).collect();
            // colours of a pixel together: for the stick; one plane after the other: for the floats
            let s = net.tensors[0].1;
            let planes = |p: &[u8]| -> Vec<f32> { (0..s.count()).map(|n| p[n % (s.h * s.w) * s.c + n / (s.h * s.w)] as f32 / 255.0).collect() };
            let mut ranges = Ranges::default();
            let want: Vec<Vec<f32>> = pictures.iter().map(|p| {
                let all = net.run(&planes(p));
                ranges.add(&net, &all);
                all[net.output].clone()
            }).collect();
            let answers = |o: &Options, order: [usize; 2]| -> R<(Vec<(String, String)>, [Vec<f32>; 2])> {
                let image = compile(&net, &ranges, o)?;
                let mut m = Machine::new(SHAVES);
                load(&mut m, &image)?;
                let mut y = [vec![], vec![]];
                for k in order {
                    y[k] = run(&mut m, &image, &pictures[k])?.0;
                }
                // what lies above belongs to the monitor and the program of the LEON
                assert!(m.bytes(image.end, (CMX + 16 * SLICE - image.end) as usize).iter().all(|b| *b == 0), "network {seed} writes above its end");
                Ok((image.notes.into_iter().filter(|n| n.0 == "strips" || n.0 == "bytes").collect(), y))
            };
            let whole = Options { small: false, ..Options::default() };
            // one strip is the whole layer, and the compiler chooses nothing else
            let (_, y) = answers(&Options { strips: vec![("layer0".into(), "layer0".into(), 1)], ..whole.clone() }, [0, 1]).unwrap_or_else(|e| panic!("network {seed}: {e}"));
            let mut far = 0f32;
            for (y, want) in y.iter().zip(&want) {
                let top = want.iter().fold(0.1f32, |m, x| m.max(x.abs()));
                far = y.iter().zip(want).fold(far, |m, (a, b)| m.max((a - b).abs() / top));
            }
            assert!(far < 0.02, "network {seed}: {far}\n{:?}", net.layers.iter().map(|l| (&l.name, &l.inputs, net.tensors[l.output].1)).collect::<Vec<_>>());
            // less and less memory, until nothing helps any more
            let largest = net.tensors.iter().map(|t| 2 * t.1.count() as u32).max().unwrap_or(0) + 4096;
            let (mut tried, mut strips) = (0, 0);
            for part in [16, 12, 9, 7, 5, 4] {
                let o = Options { room: largest / 8 * part, ..whole.clone() };
                let Ok((n, z)) = answers(&o, [1, 0]) else { continue };
                tried += 1;
                strips += n.iter().filter(|n| n.0 == "strips").count();
                let numbers = || y.iter().flatten().zip(z.iter().flatten());
                let off = numbers().fold(0.0f32, |m, (a, b)| m.max((a - b).abs())) / want.iter().flatten().fold(0.1f32, |m, x| m.max(x.abs()));
                // tensors of 1 byte per value are less exact
                if off > if n.iter().any(|n| n.0 == "bytes") { 0.02 } else { 0.0 } {
                    let layers: Vec<_> = net.layers.iter().map(|l| (&l.name, match &l.op { Op::Conv { win, depthwise, .. } => format!("conv {depthwise} {win:?}"), Op::MaxPool(w) => format!("pool {w:?}"), _ => "join".into() }, &l.inputs, net.tensors[l.output].1)).collect();
                    panic!("network {seed} with {} bytes of memory: {n:?} change {} of {} numbers by up to {off}\npicture {:?}\n{layers:#?}", o.room, numbers().filter(|n| n.0 != n.1).count(), numbers().count(), net.tensors[0].1);
                }
            }
            (tried, strips, far)
        };
        let numbers = std::env::var("NETWORKS").unwrap_or("0,60".into());
        let (from, to) = numbers.split_once(',').map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap())).unwrap();
        let next = std::sync::atomic::AtomicU64::new(from);
        let all: Vec<_> = std::thread::scope(|s| {
            let started: Vec<_> = (0..12).map(|_| s.spawn(|| {
                let mut done = vec![];
                loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if k >= to {
                        return done;
                    }
                    done.push(one(k));
                }
            })).collect();
            started.into_iter().flat_map(|t| t.join().unwrap()).collect()
        });
        let strips: usize = all.iter().map(|a| a.1).sum();
        println!("{} networks, {} times with little memory, {strips} groups of strips, largest difference {:.4}", all.len(), all.iter().map(|a| a.0).sum::<usize>(), all.iter().fold(0.0f32, |m, a| m.max(a.2)));
        assert!(strips > all.len());
    }
}
