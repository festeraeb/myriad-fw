//! From a network to an [`Image`]: strips, factors, addresses, and from them the tables and the work list.

use crate::image::{Image, Port, Stop};
use crate::kernels::{Code, Programs};
use crate::net::{Net, Op, Shape, Window};
use crate::plan::{join, unit, Room, View, Weights, Windows, Writer, CMX, R, SHAVES, SLICE};
use crate::strips::{choose, cut};
use std::collections::HashMap;
use std::sync::Arc;

/// Sums inside the kernels are kept below this (the largest 16-bit float is 65504).
const LARGEST_SUM: f32 = 16000.0;
/// Values are stored at most this much larger than they are.
const LARGEST_FACTOR: f32 = 16.0;

#[derive(Clone, Debug)]
pub struct Options {
    /// Weights of 1 byte for convolutions.
    pub small: bool,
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
}

impl Default for Options {
    fn default() -> Self {
        Options { small: true, weights: None, more: vec![], timing: false, strips: vec![], bytes: vec![] }
    }
}

impl Options {
    /// From words like `half`, `timing`, `weights=SLICES`, `strips=LAYER,LAYER,N`, `bytes=TENSOR`, `more=FROM,TO`; what is
    /// something else is left alone.
    pub fn from_words<'a>(words: impl IntoIterator<Item = &'a str>) -> R<Options> {
        let mut o = Options::default();
        for w in words {
            let bad = || format!("cannot read {w}");
            match w.split_once('=').unwrap_or((w, "")) {
                ("half", "") => o.small = false,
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
        steps.push(Step { layer: n, src, from, dst, to: (channel, 0), out: net.tensors[l.output].1, win });
    }
    // the input is the first store, the output the second in what follows
    let (a, b) = (place[net.input].0, place[net.output].0);
    let swap = |x: usize| if x == a { 0 } else if x < a { x + 1 } else { x };
    stores[..=a].rotate_right(1);
    steps.iter_mut().for_each(|s| (s.src, s.dst) = (swap(s.src), swap(s.dst)));
    if swap(b) == 0 || place[net.output].1 != 0 {
        return Err("the output of the network must be computed by a layer of its own".into());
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
    let mut top = vec![LARGEST_FACTOR; stores.len()];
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
    // a picture of up to 4 colours takes 4 bytes per pixel, if all windows begin at multiples of 8 bytes; otherwise 8
    let c = stores[0].shape.c;
    let even = steps.iter().filter(|s| s.src == 0).all(|s| s.win.sw % 2 == 0 && s.win.left % 2 == 0);
    stores[0].bytes = true;
    for (k, t) in stores.iter_mut().enumerate() {
        let values = if k == 0 && c <= 4 && even { 4 } else { t.shape.c.next_multiple_of(8) };
        let pixel = (values * if t.bytes { 1 } else { 2 }) as u32;
        let [above, left, below, right] = t.border.map(|b| b as u32);
        let row = ((t.shape.w as u32 + left.max(right)) * pixel).next_multiple_of(8);
        t.view = View { at: 0, pixel, row, bytes: t.bytes };
        t.inner = (above * row + left * pixel).next_multiple_of(16);
        // a vector may reach a little behind the last pixel of a picture
        t.size = (t.inner + (t.shape.h as u32 - 1 + below) * row + (t.shape.w as u32 + right) * pixel + 8).next_multiple_of(16);
    }
    if steps.iter().any(|s| stores[s.src].border != [0; 4] && matches!(net.layers[s.layer].op, Op::MaxPool(_)) && !never_negative(net, s.layer)) {
        return Err("a max pool over a border needs an input without negative values".into());
    }
    Ok(())
}

fn never_negative(net: &Net, layer: usize) -> bool {
    let input = net.layers[layer].inputs[0];
    input == net.input || net.layers.iter().filter(|l| l.output == input).all(|l| match &l.op {
        Op::Conv { lo, .. } => *lo >= 0.0,
        Op::Concat => false,
        _ => false,
    })
}

/// Addresses for the stores: large ones first, each in the first place that is free while it is needed.
pub(crate) fn place(stores: &mut [Store], rooms: &[(u32, u32)]) -> R<()> {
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
            format!("no room for {} ({size} bytes, steps {} to {}) in {rooms:x?} beside {}", stores[k].name, life.0, life.1, others.join(", "))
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
        let t = stores.iter_mut().find(|t| t.name == *name).ok_or(format!("no tensor {name}"))?;
        t.bytes = true;
    }
    let largest: Vec<f32> = stores.iter().map(|s| net.tensors.iter().position(|t| t.0 == s.name).map_or(0.0, |k| ranges.tensors[k])).collect();
    scale(net, &mut stores, &steps, ranges, &largest);
    for (a, b, n) in &o.strips {
        let (a, b) = (layer(a)?, layer(b)?);
        let first = steps.iter().position(|s| s.layer == a).ok_or("strips begin at a layer that computes nothing")?;
        let last = steps.iter().rposition(|s| s.layer == b).ok_or("strips end at a layer that computes nothing")?;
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
    list: u32,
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
    let shared: Vec<bool> = (0..stores.len()).map(|k| {
        stores.iter().enumerate().any(|(j, t)| j != k && used(t) && used(&stores[k]) && t.overlaps(&stores[k]))
    }).collect();
    if last {
        for (_, t) in stores.iter().enumerate().filter(|(k, t)| *k != 0 && used(t) && !shared[*k] && t.border != [0; 4]) {
            w.parts.push((t.begin(), vec![0; t.size as usize]));
        }
    }
    // stores read and written since the SHAVEs last waited for each other
    let mut open: Vec<(usize, bool)> = vec![];
    for (k, s) in steps.iter().enumerate() {
        let hit = open.iter().any(|&(t, written)| {
            (written && t == s.src) || (!written && t == s.dst) || (t != s.dst && stores[t].overlaps(&stores[s.dst]))
        });
        if (hit || o.timing) && !open.is_empty() {
            w.wait(flags)?;
            open.clear();
        }
        open.extend([(s.src, false), (s.dst, true)]);
        let (src, dst) = (&stores[s.src], &stores[s.dst]);
        if dst.life.0 == k && (shared[s.dst] || !last) && dst.border != [0; 4] {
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
                    w.depthwise(&a, &b, s.out.h, s.out.w, &s.win, &ws)
                } else {
                    w.conv(s.layer, &a, &b, s.out.h, s.out.w, &s.win, &ws, o.small)
                }
            }
            Op::MaxPool(_) => w.largest(&a, &b, s.out.c, s.out.h, s.out.w, &s.win),
            // an average over a small window is a depthwise convolution with equal weights
            Op::AvgPool(win) if win.kh <= 3 && win.kw <= 3 => {
                let at = |_: usize, _: usize, _: usize, _: usize| 1.0 / (win.kh * win.kw) as f32;
                let far = f32::INFINITY;
                let ws = Weights { ins: 1, outs: s.out.c, at: &at, bias: &vec![0.0; s.out.c], scale: (src.factor, dst.factor), lo: -far, hi: far };
                w.depthwise(&a, &b, s.out.h, s.out.w, &s.win, &ws)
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
            let whole = s.to.1 == 0 && s.out.h == net.tensors[l.output].1.h;
            let port = Port { view: b, shape: net.tensors[l.output].1, factor: dst.factor, memory: (dst.begin(), dst.size) };
            stops.push(Stop { name: l.name.clone(), work, tensor: whole.then_some((l.output, port)) });
        } else if let Some(all) = stops.last_mut() {
            all.work += work;
        } else {
            stops.push(Stop { name: "all".into(), work, tensor: None });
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
    let list = behind.take(w.records.len(), 16, "the work list")?;
    first.0 = behind.from.next_multiple_of(16);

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
        last = last.max(n as u32);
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
    let mut note: Vec<String> = w.used.iter().map(|(what, n)| format!("{what} {n}")).collect();
    note.push(format!("code 12 x {}, work list {}, weights {all} up to {end:#x}", code.size, w.records.len()));
    Ok(Layout { code, flags, tables, list, placed: w.placed, rooms, note: note.join(", ") })
}

/// Without strips in the options they are chosen here, where a network needs them.
pub fn compile(net: &Net, ranges: &Ranges, o: &Options) -> R<Image> {
    let programs = Programs::default();
    let (o, stores, steps, l) = if o.strips.is_empty() && o.bytes.is_empty() {
        choose(net, ranges, &programs, o)?
    } else {
        let (mut stores, steps) = arrange(net, ranges, o)?;
        let l = layout(net, o, &programs, &stores, &steps)?;
        place(&mut stores, &l.rooms).map_err(|e| format!("{e}; besides: {}", l.note))?;
        (o.clone(), stores, steps, l)
    };
    let output = steps.last().map(|s| s.dst).ok_or("the network computes nothing")?;
    let mut w = Writer::new(Some(&l.code), l.tables);
    w.placed = l.placed;
    let stops = pass(net, &o, &stores, &steps, &mut w, l.flags, true)?;
    if w.tables.from > l.list {
        return Err("the tables grew while they were written".into());
    }
    w.parts.extend(l.code.copies()?);
    w.parts.push((l.list, std::mem::take(&mut w.records)));
    let port = |t: &Store| Port { view: t.view, shape: t.shape, factor: t.factor, memory: (t.begin(), t.size) };
    let mut notes = vec![("softmax".into(), if net.softmax { "yes" } else { "no" }.into()), ("memory".into(), l.note)];
    notes.extend(o.strips.iter().map(|(a, b, n)| ("strips".into(), format!("{a} to {b}: {n}"))));
    notes.extend(o.bytes.iter().map(|t| ("bytes".into(), t.clone())));
    Ok(Image {
        parts: join(w.parts)?,
        input: port(&stores[0]),
        output: port(&stores[output]),
        code: std::array::from_fn(|n| l.code.base(n)),
        start: l.code.label("start")?,
        next: l.code.label("next")?,
        stop: l.code.label("stop")?,
        flags: l.flags,
        list: l.list,
        steps: stops,
        notes,
    })
}
