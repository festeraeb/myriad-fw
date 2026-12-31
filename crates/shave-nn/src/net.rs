//! A network as a short list of layers: convolutions (with bias and clamp folded in), pools and joins.
//! Everything an ONNX file expresses in more pieces (batch norm, separate bias, relu, reshape before a matrix product) is
//! folded into these. [`Net::run`] computes them on the CPU, which checks the reading against other programs.

use crate::onnx::{count, Graph, Node, Tensor, R};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub c: usize,
    pub h: usize,
    pub w: usize,
}

impl Shape {
    pub fn count(&self) -> usize {
        self.c * self.h * self.w
    }
}

/// Window of a convolution or pool; pad is top, left, bottom, right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub kh: usize,
    pub kw: usize,
    pub sh: usize,
    pub sw: usize,
    pub pad: [usize; 4],
}

impl Window {
    pub(crate) fn over(&self, s: Shape, c: usize) -> R<Shape> {
        let size = |n: usize, k: usize, st: usize, a: usize, b: usize| {
            (n + a + b).checked_sub(k).map(|x| x / st + 1).ok_or(format!("window {k} is larger than its input {n}"))
        };
        Ok(Shape { c, h: size(s.h, self.kh, self.sh, self.pad[0], self.pad[2])?, w: size(s.w, self.kw, self.sw, self.pad[1], self.pad[3])? })
    }
}

#[derive(Clone, Debug)]
pub enum Op {
    /// Weights in the order output channel, input channel, row, column; depthwise has one input channel per output.
    Conv { win: Window, depthwise: bool, weights: Vec<f32>, bias: Vec<f32>, lo: f32, hi: f32 },
    MaxPool(Window),
    AvgPool(Window),
    Concat,
}

#[derive(Clone, Debug)]
pub struct Layer {
    pub name: String,
    pub op: Op,
    pub inputs: Vec<usize>,
    pub output: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Net {
    /// Name and size of every tensor.
    pub tensors: Vec<(String, Shape)>,
    pub layers: Vec<Layer>,
    pub input: usize,
    pub output: usize,
    /// The file ends with a softmax; the host computes it.
    pub softmax: bool,
}

struct Build<'a> {
    g: &'a Graph,
    net: Net,
    /// ONNX name to tensor; several names may mean the same one.
    ids: HashMap<String, usize>,
    /// Sizes of a name in the file: those of its tensor, or others after a reshape.
    sizes: HashMap<String, Vec<usize>>,
    /// How many nodes read the numbers behind a name.
    uses: HashMap<String, usize>,
    /// The tensor that goes into the softmax, and the names of what comes out.
    soft: Option<usize>,
    behind: Vec<String>,
}

/// `want` of a reshape: 0 stays as it is, -1 is what is left.
fn reshaped(from: &[usize], want: &[i64]) -> Option<Vec<usize>> {
    let all = count(from)?;
    let mut to: Vec<usize> = vec![];
    for (k, &d) in want.iter().enumerate() {
        to.push(match d {
            0 => *from.get(k)?,
            -1 => 1,
            _ => usize::try_from(d).ok()?,
        });
    }
    if let Some(k) = want.iter().position(|&d| d == -1) {
        to[k] = all / count(&to)?.max(1);
    }
    (count(&to)? == all).then_some(to)
}

/// Largest step, border or window: more would only be a damaged file.
const FAR: i64 = 1 << 16;

fn window(n: &Node, k: (usize, usize), input: Shape) -> R<Window> {
    let two = |name: &str| -> R<(usize, usize)> {
        match n.ints(name) {
            None => Ok((1, 1)),
            Some(&[a, b]) if (1..FAR).contains(&a) && (1..FAR).contains(&b) => Ok((a as usize, b as usize)),
            Some(x) => Err(format!("{}: {name} {x:?}", n.name)),
        }
    };
    let (sh, sw) = two("strides")?;
    if two("dilations")? != (1, 1) {
        return Err(format!("{}: spread-out windows (dilations) are not supported", n.name));
    }
    let mut pad = match n.ints("pads") {
        None => [0; 4],
        Some(p) if p.len() == 4 && p.iter().all(|x| (0..FAR).contains(x)) => std::array::from_fn(|k| p[k] as usize),
        Some(x) => return Err(format!("{}: pads {x:?}", n.name)),
    };
    let same = |n: usize, k: usize, s: usize| ((n.div_ceil(s) - 1) * s + k).saturating_sub(n);
    match n.text("auto_pad") {
        "" | "NOTSET" => {}
        "VALID" => pad = [0; 4],
        kind @ ("SAME_UPPER" | "SAME_LOWER") => {
            let (h, w) = (same(input.h, k.0, sh), same(input.w, k.1, sw));
            let (a, b) = (h / 2, w / 2);
            pad = if kind == "SAME_UPPER" { [a, b, h - a, w - b] } else { [h - a, w - b, a, b] };
        }
        x => return Err(format!("{}: auto_pad {x}", n.name)),
    }
    Window { kh: k.0, kw: k.1, sh, sw, pad }.over(input, 1).map_err(|e| format!("{}: {e}", n.name))?;
    if n.int("ceil_mode", 0) != 0 {
        // the same as padding below and to the right until the last window fits, unless it would start outside
        let more = |n: usize, k: usize, s: usize, a: usize, b: usize| {
            let rest = (n + a + b - k) % s;
            if rest == 0 || (n + a + b - k) / s * s + s >= n + a { 0 } else { s - rest }
        };
        pad[2] += more(input.h, k.0, sh, pad[0], pad[2]);
        pad[3] += more(input.w, k.1, sw, pad[1], pad[3]);
    }
    Ok(Window { kh: k.0, kw: k.1, sh, sw, pad })
}

impl<'a> Build<'a> {
    fn tensor(&mut self, name: &str, s: Shape) -> usize {
        self.net.tensors.push((name.into(), s));
        self.ids.insert(name.into(), self.net.tensors.len() - 1);
        self.sizes.insert(name.into(), vec![1, s.c, s.h, s.w]);
        self.net.tensors.len() - 1
    }
    /// Input `k` as a list of numbers: its tensor, and its sizes in the file.
    fn list(&self, n: &Node, k: usize) -> R<(usize, &[usize])> {
        let name = n.inputs.get(k).ok_or(format!("{}: input {k} is missing", n.name))?;
        if self.behind.contains(name) {
            return Err(format!("{} ({}): nothing can follow a softmax", n.name, n.op));
        }
        let id = self.ids.get(name).ok_or(format!("{} ({}): its input {name} is not computed by a layer we know", n.name, n.op))?;
        Ok((*id, &self.sizes[name]))
    }
    /// Input `k` as channels, rows and columns.
    fn id(&self, n: &Node, k: usize) -> R<usize> {
        let (id, sizes) = self.list(n, k)?;
        let s = self.net.tensors[id].1;
        if sizes == [1, s.c, s.h, s.w] || (s.h * s.w == 1 && sizes == [1, s.c]) {
            return Ok(id);
        }
        Err(format!("{} ({}): its input was reshaped from {} to {sizes:?}; only a matrix product or a softmax can follow", n.name, n.op, dims(s)))
    }
    fn channels(&self, n: &Node) -> R<usize> {
        Ok(self.net.tensors[self.id(n, 0)?].1.c)
    }
    fn constant(&self, n: &Node, k: usize) -> R<&'a Tensor> {
        let name = n.inputs.get(k).ok_or(format!("{}: input {k} is missing", n.name))?;
        self.g.constants.get(name).ok_or(format!("{} ({}): {name} is not a constant", n.name, n.op))
    }
    fn is_constant(&self, n: &Node, k: usize) -> bool {
        n.inputs.get(k).is_some_and(|x| self.g.constants.contains_key(x))
    }
    fn layer(&mut self, n: &Node, op: Op, inputs: Vec<usize>, out: Shape) {
        let output = self.tensor(&n.outputs[0], out);
        self.net.layers.push(Layer { name: if n.name.is_empty() { n.outputs[0].clone() } else { n.name.clone() }, op, inputs, output });
    }
    /// The convolution that made input 0 of `n`, if nothing else reads it: the place to fold `n` into.
    fn before(&mut self, n: &Node) -> R<&mut Layer> {
        let id = self.id(n, 0)?;
        if self.uses.get(&n.inputs[0]).copied().unwrap_or(0) != 1 {
            return Err(format!("{} ({}): its input is read by other nodes too", n.name, n.op));
        }
        self.net.layers.iter_mut().find(|l| l.output == id && matches!(l.op, Op::Conv { .. }))
            .ok_or(format!("{} ({}) does not follow a convolution", n.name, n.op))
    }
    /// Weights and bias of the convolution before `n`, which has no activation yet.
    fn sums(&mut self, n: &Node) -> R<(&mut [f32], &mut [f32])> {
        let what = format!("{} ({})", n.name, n.op);
        match &mut self.before(n)?.op {
            Op::Conv { weights, bias, lo: f32::NEG_INFINITY, hi: f32::INFINITY, .. } => Ok((weights, bias)),
            _ => Err(format!("{what}: after an activation it is not supported")),
        }
    }
    /// The same tensor under another name, with other sizes if there are any.
    fn alias(&mut self, n: &Node, id: usize, sizes: Option<Vec<usize>>) {
        let (from, to) = (&n.inputs[0], &n.outputs[0]);
        let others = self.uses.get(from).map_or(0, |u| u.saturating_sub(1));
        *self.uses.entry(to.clone()).or_default() += others;
        let sizes = sizes.unwrap_or_else(|| self.sizes[from].clone());
        self.sizes.insert(to.clone(), sizes);
        self.ids.insert(to.clone(), id);
    }
    /// Numbers of attribute `name`, or of input 1 (where newer files have them), with negative ones counted from `n` down.
    fn axes(&self, n: &Node, rank: usize) -> R<Option<Vec<usize>>> {
        let given = match n.ints("axes") {
            Some(a) => a.to_vec(),
            None if n.inputs.get(1).is_some_and(|x| !x.is_empty()) => self.constant(n, 1)?.ints.clone(),
            None => return Ok(None),
        };
        let one = |a: i64| usize::try_from(if a < 0 { a + rank as i64 } else { a }).ok().filter(|&a| a < rank);
        given.iter().map(|&a| one(a)).collect::<Option<Vec<usize>>>().map(Some).ok_or(format!("{}: axes {given:?} of {rank}", n.name))
    }
    /// Convolution over the whole input: a matrix product, `at(output, input)` in the order channel, row, column.
    fn full(&mut self, n: &Node, input: usize, outs: usize, at: impl Fn(usize, usize) -> f32, bias: Vec<f32>) {
        let s = self.net.tensors[input].1;
        let weights = (0..outs).flat_map(|o| (0..s.count()).map(move |i| (o, i))).map(|(o, i)| at(o, i)).collect();
        let win = Window { kh: s.h, kw: s.w, sh: 1, sw: 1, pad: [0; 4] };
        let op = Op::Conv { win, depthwise: false, weights, bias, lo: f32::NEG_INFINITY, hi: f32::INFINITY };
        self.layer(n, op, vec![input], Shape { c: outs, h: 1, w: 1 });
    }

    fn node(&mut self, n: &Node) -> R<()> {
        let kernel = |x: Option<&[i64]>| match x {
            Some(&[a, b]) if (1..FAR).contains(&a) && (1..FAR).contains(&b) => Ok((a as usize, b as usize)),
            _ => Err(format!("{}: window size {x:?}", n.name)),
        };
        match n.op.as_str() {
            "Conv" => {
                let input = self.id(n, 0)?;
                let s = self.net.tensors[input].1;
                let w = self.constant(n, 1)?;
                let &[o, i, kh, kw] = &w.dims[..] else { return Err(format!("{}: weights of size {:?}", n.name, w.dims)) };
                let groups = usize::try_from(n.int("group", 1)).unwrap_or(0);
                let depthwise = groups > 1;
                if i.checked_mul(groups) != Some(s.c) || (depthwise && (groups != s.c || o != s.c)) || kh.max(kw) >= FAR as usize {
                    return Err(format!("{}: {o} x {i} channels in {groups} groups on {} inputs is not supported", n.name, s.c));
                }
                let bias = if n.inputs.get(2).is_some_and(|x| !x.is_empty()) { self.constant(n, 2)?.data.clone() } else { vec![0.0; o] };
                if o > 0 && w.data.is_empty() {
                    return Err(format!("{}: weights of size {:?}", n.name, w.dims));
                }
                if bias.len() != o || w.data.len() != o * i * kh * kw {
                    return Err(format!("{}: {} weights and {} numbers to add for {o} channels", n.name, w.data.len(), bias.len()));
                }
                let win = window(n, (kh, kw), s)?;
                let op = Op::Conv { win, depthwise, weights: w.data.clone(), bias, lo: f32::NEG_INFINITY, hi: f32::INFINITY };
                self.layer(n, op, vec![input], win.over(s, o)?);
            }
            "BatchNormalization" => {
                let c: Vec<Vec<f32>> = (1..5).map(|k| self.constant(n, k).map(|t| t.data.clone())).collect::<R<_>>()?;
                let eps = n.attributes.get("epsilon").map_or(1e-5, |a| a.f);
                let id = self.id(n, 0)?;
                let (weights, bias) = self.sums(n)?;
                if c.iter().any(|x| x.len() != bias.len()) {
                    return Err(format!("{}: not one number for each of {} channels", n.name, bias.len()));
                }
                let per = weights.len() / bias.len();
                for o in 0..bias.len() {
                    let k = c[0][o] / (c[3][o] + eps).sqrt();
                    weights[o * per..][..per].iter_mut().for_each(|w| *w *= k);
                    bias[o] = (bias[o] - c[2][o]) * k + c[1][o];
                }
                self.alias(n, id, None);
            }
            "Add" if n.inputs.len() == 2 && (self.is_constant(n, 1) || self.is_constant(n, 0)) => {
                let mut n = n.clone();
                if self.is_constant(&n, 0) {
                    n.inputs.swap(0, 1);
                }
                let n = &n;
                let (id, c) = (self.id(n, 0)?, self.channels(n)?);
                let t = self.constant(n, 1)?;
                // the sizes count from the last one: a list of c numbers belongs to the columns, unless there are only channels
                let each = if self.sizes[&n.inputs[0]].len() == 2 { vec![c] } else { vec![c, 1, 1] };
                let wide: Vec<usize> = t.dims.iter().copied().skip_while(|&d| d == 1).collect();
                if t.data.is_empty() || !(t.data.len() == 1 || wide == each) {
                    return Err(format!("{}: adds numbers of size {:?} to {c} channels", n.name, t.dims));
                }
                let (_, bias) = self.sums(n)?;
                bias.iter_mut().enumerate().for_each(|(o, b)| *b += t.data[o % t.data.len()]);
                self.alias(n, id, None);
            }
            "Relu" | "Clip" => {
                let bound = |k: usize, name: &str, none: f32| -> R<f32> {
                    if n.inputs.get(k).is_some_and(|x| !x.is_empty()) {
                        return self.constant(n, k)?.data.first().copied().ok_or(format!("{}: empty bound", n.name));
                    }
                    Ok(n.attributes.get(name).map_or(none, |a| a.f))
                };
                let (a, b) = if n.op == "Relu" { (0.0, f32::INFINITY) } else {
                    (bound(1, "min", f32::NEG_INFINITY)?, bound(2, "max", f32::INFINITY)?)
                };
                if a.is_nan() || b.is_nan() || a > b {
                    return Err(format!("{}: from {a} to {b}", n.name));
                }
                let l = self.before(n)?;
                let id = l.output;
                let Op::Conv { lo, hi, .. } = &mut l.op else { return Err("not a convolution".into()) };
                // right for a second clamp too, also when the two have nothing in common
                (*lo, *hi) = (lo.clamp(a, b), hi.clamp(a, b));
                self.alias(n, id, None);
            }
            "MaxPool" | "AveragePool" => {
                let input = self.id(n, 0)?;
                let s = self.net.tensors[input].1;
                let win = window(n, kernel(n.ints("kernel_shape"))?, s)?;
                if n.op == "AveragePool" && win.pad != [0; 4] {
                    return Err(format!("{}: average over a border is not supported", n.name));
                }
                let op = if n.op == "MaxPool" { Op::MaxPool(win) } else { Op::AvgPool(win) };
                self.layer(n, op, vec![input], win.over(s, s.c)?);
            }
            "GlobalAveragePool" | "ReduceMean" => {
                let input = self.id(n, 0)?;
                let s = self.net.tensors[input].1;
                if n.op == "ReduceMean" {
                    let mut axes = self.axes(n, self.sizes[&n.inputs[0]].len())?.unwrap_or_default();
                    axes.sort();
                    if axes != [2, 3] {
                        return Err(format!("{}: only an average of rows and columns is supported, not of {axes:?}", n.name));
                    }
                }
                let win = Window { kh: s.h, kw: s.w, sh: 1, sw: 1, pad: [0; 4] };
                self.layer(n, Op::AvgPool(win), vec![input], Shape { c: s.c, h: 1, w: 1 });
                if n.op == "ReduceMean" && n.int("keepdims", 1) == 0 {
                    self.sizes.insert(n.outputs[0].clone(), vec![1, s.c]);
                }
            }
            "Concat" => {
                if n.inputs.is_empty() {
                    return Err(format!("{}: nothing to join", n.name));
                }
                let inputs: Vec<usize> = (0..n.inputs.len()).map(|k| self.id(n, k)).collect::<R<_>>()?;
                let s: Vec<Shape> = inputs.iter().map(|&i| self.net.tensors[i].1).collect();
                let rank = self.sizes[&n.inputs[0]].len();
                if ![1, 1 - rank as i64].contains(&n.int("axis", 1)) || s.iter().any(|x| (x.h, x.w) != (s[0].h, s[0].w)) {
                    return Err(format!("{}: only channels can be joined", n.name));
                }
                self.layer(n, Op::Concat, inputs, Shape { c: s.iter().map(|x| x.c).sum(), ..s[0] });
                if rank == 2 {
                    self.sizes.insert(n.outputs[0].clone(), vec![1, s.iter().map(|x| x.c).sum()]);
                }
            }
            "Gemm" | "MatMul" => {
                let (input, sizes) = self.list(n, 0)?;
                let count = sizes.last().copied().unwrap_or(0);
                if count != self.net.tensors[input].1.count() {
                    return Err(format!("{}: a matrix product with inputs of size {sizes:?}; only with one list of numbers", n.name));
                }
                let w = self.constant(n, 1)?;
                let &[a, b] = &w.dims[..] else { return Err(format!("{}: matrix of size {:?}", n.name, w.dims)) };
                let turned = n.int("transB", 0) != 0;
                let (ins, outs) = if turned { (b, a) } else { (a, b) };
                if ins != count || n.int("transA", 0) != 0 {
                    return Err(format!("{}: {ins} inputs, but the layer before gives {count}", n.name));
                }
                let k = |name: &str| n.attributes.get(name).map_or(1.0, |x| x.f);
                let (alpha, beta) = (k("alpha"), k("beta"));
                let c = if n.inputs.get(2).is_some_and(|x| !x.is_empty()) { self.constant(n, 2)?.data.clone() } else { vec![0.0] };
                if w.data.len() != ins * outs || ![1, outs].contains(&c.len()) {
                    return Err(format!("{}: {} weights and {} numbers to add for {outs} outputs", n.name, w.data.len(), c.len()));
                }
                let bias = (0..outs).map(|o| beta * c[o % c.len()]).collect();
                self.full(n, input, outs, |o, i| alpha * w.data[if turned { o * ins + i } else { i * outs + o }], bias);
                self.sizes.insert(n.outputs[0].clone(), vec![1, outs]);
            }
            // the order channel, row, column stays, so these only give the tensor another name and other sizes
            "Reshape" | "Flatten" | "Dropout" | "Identity" | "Squeeze" | "Unsqueeze" => {
                let name = n.inputs.first().cloned().unwrap_or_default();
                if self.behind.contains(&name) {
                    self.behind.push(n.outputs[0].clone());
                    return Ok(());
                }
                let (id, from) = self.list(n, 0)?;
                let to = match n.op.as_str() {
                    "Reshape" => {
                        let want = &self.constant(n, 1)?.ints;
                        reshaped(from, want).ok_or(format!("{}: {from:?} cannot become {want:?}", n.name))?
                    }
                    "Flatten" => {
                        let a = n.int("axis", 1);
                        let a = usize::try_from(if a < 0 { a + from.len() as i64 } else { a }).unwrap_or(0).min(from.len());
                        vec![from[..a].iter().product(), from[a..].iter().product()]
                    }
                    "Squeeze" => {
                        let axes = self.axes(n, from.len())?;
                        let gone = |k: usize| axes.as_ref().map_or(from[k] == 1, |a| a.contains(&k));
                        (0..from.len()).filter(|&k| !gone(k)).map(|k| from[k]).collect()
                    }
                    "Unsqueeze" => {
                        let new = n.ints("axes").map_or_else(|| self.constant(n, 1).map(|t| t.ints.len()), |a| Ok(a.len()))?;
                        let axes = self.axes(n, from.len() + new)?.unwrap_or_default();
                        let mut old = from.iter();
                        (0..from.len() + new).map(|k| if axes.contains(&k) { 1 } else { old.next().copied().unwrap_or(1) }).collect()
                    }
                    _ => from.to_vec(),
                };
                if count(&to) != Some(self.net.tensors[id].1.count()) {
                    return Err(format!("{}: {from:?} cannot become {to:?}", n.name));
                }
                self.alias(n, id, Some(to));
            }
            "Softmax" => {
                // over all numbers there are, which must lie along one axis
                let (id, sizes) = self.list(n, 0)?;
                let count = self.net.tensors[id].1.count();
                let along = |a: i64| sizes.get(usize::try_from(if a < 0 { a + sizes.len() as i64 } else { a }).unwrap_or(9)) == Some(&count);
                if !n.attributes.get("axis").map_or(along(1) || along(-1), |a| along(a.i)) {
                    return Err(format!("{}: a softmax of {sizes:?} along one axis; only of one list of numbers", n.name));
                }
                if self.soft.replace(id).is_some() {
                    return Err(format!("{}: a second softmax", n.name));
                }
                self.behind.push(n.outputs[0].clone());
            }
            op => return Err(format!("{}: operation {op} is not supported", n.name)),
        }
        Ok(())
    }
}

impl Net {
    pub fn from_onnx(g: &Graph) -> R<Net> {
        if let Some(n) = g.nodes.iter().find(|n| n.outputs.is_empty()) {
            return Err(format!("{} ({}): a node without an output", n.name, n.op));
        }
        // constants that are nodes, or reshaped constants, become plain constants
        let mut g2 = Graph { nodes: vec![], constants: g.constants.clone(), inputs: g.inputs.clone(), outputs: g.outputs.clone() };
        for n in &g.nodes {
            let known = n.inputs.first().and_then(|x| g2.constants.get(x)).cloned();
            match (n.op.as_str(), known) {
                ("Constant", _) => {
                    let t = n.attributes.get("value").and_then(|a| a.t.clone()).ok_or(format!("{}: constant without a value", n.name))?;
                    g2.constants.insert(n.outputs[0].clone(), t);
                }
                ("Reshape", Some(mut t)) => {
                    let want = n.inputs.get(1).and_then(|x| g2.constants.get(x)).map(|x| x.ints.clone()).ok_or("reshape without a size")?;
                    t.dims = reshaped(&t.dims, &want).ok_or(format!("{}: {:?} cannot become {want:?}", n.name, t.dims))?;
                    g2.constants.insert(n.outputs[0].clone(), t);
                }
                ("Identity", Some(t)) => {
                    g2.constants.insert(n.outputs[0].clone(), t);
                }
                _ => g2.nodes.push(n.clone()),
            }
        }
        let [(name, dims)] = &g2.inputs[..] else { return Err(format!("{} inputs instead of one", g2.inputs.len())) };
        let shape = match dims[..] {
            [1, c, h, w] | [c, h, w] => Shape { c, h, w },
            _ => return Err(format!("input of size {dims:?} instead of 1, channels, rows, columns")),
        };
        let size = |s: Shape| count(&[s.c, s.h, s.w]).filter(|n| *n > 0);
        size(shape).ok_or(format!("input of size {dims:?}"))?;
        let mut uses: HashMap<String, usize> = HashMap::new();
        for x in g2.nodes.iter().flat_map(|n| &n.inputs).chain(&g2.outputs) {
            *uses.entry(x.clone()).or_default() += 1;
        }
        let mut b = Build { g: &g2, net: Net::default(), ids: HashMap::new(), sizes: HashMap::new(), uses, soft: None, behind: vec![] };
        b.net.input = b.tensor(name, shape);
        for n in &g2.nodes {
            b.node(n)?;
            // only the newest tensor can be new, and its size was made of numbers in the file
            if let Some((name, s)) = b.net.tensors.last().filter(|t| size(t.1).is_none()) {
                return Err(format!("{name}: {} numbers", self::dims(*s)));
            }
        }
        // several outputs only when they are the same numbers, before and after a softmax
        let mut outputs: Vec<usize> = vec![];
        for out in &g2.outputs {
            let id = if b.behind.contains(out) { b.soft } else { b.ids.get(out).copied() };
            outputs.push(id.ok_or(format!("output {out} is not computed"))?);
        }
        b.net.output = *outputs.first().ok_or("the network has no output")?;
        // the chip's answer is what the last layer computes
        if b.net.layers.last().map(|l| l.output) != Some(b.net.output) {
            return Err(format!("the output {} is not what the last layer computes", g2.outputs.join(", ")));
        }
        if outputs.iter().chain(&b.soft).any(|&o| o != b.net.output) {
            return Err(format!("the network has more than one output ({}); only one is supported", g2.outputs.join(", ")));
        }
        b.net.softmax = b.soft.is_some();
        Ok(b.net)
    }

    /// Everything on the CPU in f32, order channel, row, column. Returns every tensor.
    pub fn run(&self, input: &[f32]) -> Vec<Vec<f32>> {
        let mut t: Vec<Vec<f32>> = vec![vec![]; self.tensors.len()];
        t[self.input] = input.to_vec();
        for l in &self.layers {
            let x: Vec<&[f32]> = l.inputs.iter().map(|&i| &t[i][..]).collect();
            t[l.output] = compute(&l.op, &x, self.tensors[l.inputs[0]].1, self.tensors[l.output].1);
        }
        t
    }

    /// The same network for pictures given as byte / 255, when it was trained on (byte - mean) * scale per colour.
    pub fn take_bytes(&mut self, mean: &[f32], scale: &[f32]) -> R<()> {
        let input = self.input;
        for l in self.layers.iter_mut().filter(|l| l.inputs.contains(&input)) {
            let Op::Conv { win, depthwise: false, weights, bias, .. } = &mut l.op else {
                return Err(format!("{}: the picture must go into a convolution", l.name));
            };
            if win.pad != [0; 4] && mean.iter().any(|m| *m != 0.0) {
                return Err(format!("{}: a border around a picture whose zero is not black", l.name));
            }
            let (outs, area) = (bias.len(), win.kh * win.kw);
            let ins = weights.len() / outs / area;
            for o in 0..outs {
                for i in 0..ins {
                    let w = &mut weights[(o * ins + i) * area..][..area];
                    bias[o] -= w.iter().sum::<f32>() * mean[i] * scale[i];
                    w.iter_mut().for_each(|w| *w *= 255.0 * scale[i]);
                }
            }
        }
        Ok(())
    }

    /// The layers as text, one per line; the Blood reader prints the same.
    pub fn describe(&self) -> String {
        let mut t = format!("input {}\n", dims(self.tensors[self.input].1));
        for l in &self.layers {
            let from: Vec<String> = l.inputs.iter().map(|i| i.to_string()).collect();
            let what = match &l.op {
                Op::Conv { win, depthwise, weights, lo, hi, .. } => {
                    let kind = if *depthwise { "depthwise" } else { "conv" };
                    format!("{kind} {} weights {} clamp {lo} {hi}", describe_window(win), weights.len())
                }
                Op::MaxPool(w) => format!("maxpool {}", describe_window(w)),
                Op::AvgPool(w) => format!("avgpool {}", describe_window(w)),
                Op::Concat => "concat".into(),
            };
            t += &format!("{} = {what} of {} -> {}\n", l.output, from.join(" "), dims(self.tensors[l.output].1));
        }
        t + &format!("output {}{}\n", self.output, if self.softmax { " softmax" } else { "" })
    }
}

/// One layer in f32: inputs `x` of size `s` (the first one), output of size `d`.
pub fn compute(op: &Op, x: &[&[f32]], s: Shape, d: Shape) -> Vec<f32> {
    if let Op::Concat = op {
        return x.concat();
    }
    let x = x[0];
    let mut out = vec![0.0f32; d.count()];
    let (Op::Conv { win, .. } | Op::MaxPool(win) | Op::AvgPool(win)) = op else { return out };
    // calls f(kernel row, kernel column, place in a plane) for the part of a window inside the picture
    let over = |y: usize, xx: usize, f: &mut dyn FnMut(usize, usize, usize)| {
        for ky in 0..win.kh {
            for kx in 0..win.kw {
                let (r, c) = ((y * win.sh + ky).wrapping_sub(win.pad[0]), (xx * win.sw + kx).wrapping_sub(win.pad[1]));
                if r < s.h && c < s.w {
                    f(ky, kx, r * s.w + c);
                }
            }
        }
    };
    for (n, o) in out.iter_mut().enumerate() {
        let (c, y, xx) = (n / d.w / d.h, n / d.w % d.h, n % d.w);
        let plane = |i: usize| &x[i * s.h * s.w..][..s.h * s.w];
        match op {
            Op::Conv { depthwise, weights, bias, lo, hi, .. } => {
                let ins = if *depthwise { 1 } else { s.c };
                let mut sum = bias[c];
                for i in 0..ins {
                    let p = plane(if *depthwise { c } else { i });
                    let w = &weights[(c * ins + i) * win.kh * win.kw..][..win.kh * win.kw];
                    over(y, xx, &mut |ky, kx, at| sum += w[ky * win.kw + kx] * p[at]);
                }
                *o = sum.max(*lo).min(*hi);
            }
            Op::MaxPool(_) => {
                *o = f32::NEG_INFINITY;
                over(y, xx, &mut |_, _, at| *o = o.max(plane(c)[at]));
            }
            _ => {
                over(y, xx, &mut |_, _, at| *o += plane(c)[at]);
                *o /= (win.kh * win.kw) as f32;
            }
        }
    }
    out
}

fn dims(s: Shape) -> String {
    format!("{}x{}x{}", s.c, s.h, s.w)
}

fn describe_window(w: &Window) -> String {
    let p = w.pad;
    format!("{}x{} step {}x{} pad {} {} {} {}", w.kh, w.kw, w.sh, w.sw, p[0], p[1], p[2], p[3])
}

pub fn softmax(x: &[f32]) -> Vec<f32> {
    let top = x.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let e: Vec<f32> = x.iter().map(|v| (v - top).exp()).collect();
    let sum: f32 = e.iter().sum();
    e.iter().map(|v| v / sum).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onnx::Attribute;

    /// A network in a few words, one node each: `Op input,input output name=1,2 ..`; upper case letters are constants.
    fn build(text: &str, constants: &[(&str, &[usize], &[f32])], input: [usize; 4], outputs: &[&str]) -> R<Net> {
        let nodes = text.split(';').map(|line| {
            let mut w = line.split_whitespace();
            let mut next = || w.next().unwrap_or_default().to_string();
            let mut n = Node { op: next(), inputs: next().split(',').map(String::from).collect(), outputs: vec![next()], ..Node::default() };
            for (k, v) in w.filter_map(|x| x.split_once('=')) {
                let ints: Vec<i64> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                n.attributes.insert(k.into(), Attribute { i: ints[0], ints, ..Attribute::default() });
            }
            n
        }).collect();
        let constant = |&(k, dims, data): &(&str, &[usize], &[f32])| {
            let ints = data.iter().map(|&x| x as i64).collect();
            (k.to_string(), Tensor { dims: dims.to_vec(), data: data.to_vec(), ints })
        };
        Net::from_onnx(&Graph {
            nodes,
            constants: constants.iter().map(constant).collect(),
            inputs: vec![("x".into(), input.to_vec())],
            outputs: outputs.iter().map(|o| o.to_string()).collect(),
        })
    }

    /// What is folded into a convolution, or only renames a tensor, must be computed in the order of the file or refused.
    #[test]
    fn order_of_the_pieces() {
        let one: &[(&str, &[usize], &[f32])] = &[
            ("W", &[2, 2, 1, 1], &[1.0, 0.0, 0.0, 1.0]), ("V", &[1, 2, 1, 1], &[1.0, 10.0]), ("H", &[1], &[0.5]), ("P", &[2, 1, 1], &[1.0, 2.0]), ("Q", &[2], &[1.0, 2.0]),
            ("ONE", &[2], &[1.0, 1.0]), ("NIL", &[2], &[0.0, 0.0]), ("A", &[], &[0.0]), ("B", &[], &[1.0]), ("C", &[], &[2.0]), ("D", &[], &[3.0]),
            ("S1", &[4], &[1.0, 2.0, 1.0, 2.0]), ("S2", &[4], &[1.0, 1.0, 2.0, 2.0]), ("S3", &[2], &[0.0, -1.0]), ("M", &[4, 1], &[1.0, 1.0, 1.0, 1.0]), ("AX", &[2], &[-1.0, -2.0]),
        ];
        // two channels of two columns
        let x = [-1.0, 0.25, 2.0, 5.0];
        let run = |text: &str, outputs: &[&str]| build(text, one, [1, 2, 1, 2], outputs).map(|n| n.run(&x).swap_remove(n.output));
        let good: &[(&str, &[f32])] = &[
            ("Conv x,W c; Relu c y", &[0.0, 0.25, 2.0, 5.0]),
            ("Conv x,W c; Add c,H y", &[-0.5, 0.75, 2.5, 5.5]),
            ("Conv x,W c; Add P,c y", &[0.0, 1.25, 4.0, 7.0]),
            ("Conv x,W c; BatchNormalization c,Q,Q,NIL,ONE y", &[0.0, 1.25, 6.0, 12.0]),
            ("Conv x,W c; Clip c,A,B r; Clip r,C,D y", &[2.0; 4]),
            ("Conv x,W c; Clip c,A,D r; Clip r,B,C y", &[1.0, 1.0, 2.0, 2.0]),
            ("Conv x,W c; Reshape c,S3 f; Reshape f,S1 g; Conv g,V y", &[19.0, 50.25]),
            ("Conv x,W c; Flatten c f; Gemm f,M y", &[6.25]),
            ("Conv x,W c; ReduceMean c m axes=-1,2; Conv m,V y", &[34.625]),
            ("Conv x,W c; ReduceMean c,AX m keepdims=0; Conv m,W y", &[-0.375, 3.5]),
        ];
        for (text, want) in good {
            let got = run(text, &["y"]).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert!(got.iter().zip(*want).all(|(a, b)| (a - b).abs() < 1e-3) && got.len() == want.len(), "{text}: {got:?} instead of {want:?}");
        }
        let refused = [
            ("Conv x,W c; Relu c r; Add r,H y", "after an activation"),
            ("Conv x,W c; Relu c r; BatchNormalization r,Q,Q,NIL,ONE y", "after an activation"),
            ("Conv x,W c; Add c,Q y", "adds numbers of size [2]"),
            ("Conv x,W c; Identity c d; Relu d r; Concat r,c y", "read by other nodes"),
            ("Conv x,W c; ReduceMean c y axes=1", "rows and columns"),
            ("Conv x,W c; ReduceMean c y", "rows and columns"),
            ("Conv x,W c; Reshape c,S2 r; MaxPool r y kernel_shape=1,1", "reshaped"),
            ("Conv x,W c; Softmax c y axis=1", "one list of numbers"),
            ("Conv x,W c; Flatten c f; Softmax f s; Gemm s,M y", "nothing can follow a softmax"),
        ];
        for (text, why) in refused {
            let e = run(text, &["y"]).expect_err(text);
            assert!(e.contains(why), "{text}: {e}");
        }
        // more than one output: only the numbers before and after the softmax
        let soft = "Conv x,W c; Flatten c f; Softmax f s";
        assert!(build(soft, one, [1, 2, 1, 2], &["f", "s"]).unwrap().softmax);
        assert!(build(soft, one, [1, 2, 1, 2], &["s"]).unwrap().softmax);
        assert!(run("Conv x,W c; Conv c,V y", &["y", "c"]).unwrap_err().contains("more than one output"));
        assert!(run("Conv x,W c; Conv c,V y; Flatten c f; Softmax f s", &["y"]).unwrap_err().contains("more than one output"));
    }

    /// Fields of a protobuf message: numbers, or bytes with their length in front.
    fn number(n: u32, mut v: u64) -> Vec<u8> {
        let mut b = vec![(n << 3) as u8];
        while v > 0x7F {
            b.push(v as u8 | 0x80);
            v >>= 7;
        }
        b.push(v as u8);
        b
    }
    fn field(n: u32, data: &[u8]) -> Vec<u8> {
        let mut b = number(n, data.len() as u64);
        b[0] |= 2;
        b.extend(data);
        b
    }
    fn message(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }

    /// No file may stop the program: whatever byte is wrong, there is a network to run or an error.
    #[test]
    fn damaged_files() {
        let constant = |name: &str, dims: &[u64], data: &[f32]| {
            let raw: Vec<u8> = data.iter().flat_map(|x| x.to_le_bytes()).collect();
            field(5, &message(&[dims.iter().flat_map(|&d| number(1, d)).collect(), number(2, 1), field(8, name.as_bytes()), field(9, &raw)]))
        };
        let node = |op: &str, inputs: &[&str], out: &str, ints: &[(&str, &[u64])]| {
            let list = |&(k, v): &(&str, &[u64])| field(5, &message(&[field(1, k.as_bytes()), number(3, v[0]), v.iter().flat_map(|&x| number(8, x)).collect()]));
            let inputs = inputs.iter().flat_map(|i| field(1, i.as_bytes())).collect();
            field(1, &message(&[inputs, field(2, out.as_bytes()), field(4, op.as_bytes()), ints.iter().flat_map(list).collect()]))
        };
        let port = |n: u32, name: &str, dims: &[u64]| {
            let shape: Vec<u8> = dims.iter().flat_map(|&d| field(1, &number(1, d))).collect();
            field(n, &message(&[field(1, name.as_bytes()), field(2, &field(1, &message(&[number(1, 1), field(2, &shape)])))]))
        };
        let shape = |name: &str, to: &[u64]| field(5, &message(&[number(1, to.len() as u64), number(2, 7), to.iter().flat_map(|&d| number(7, d)).collect(), field(8, name.as_bytes())]));
        let graph = message(&[
            constant("W", &[2, 2, 3, 3], &[0.1; 36]), constant("Q", &[2], &[1.0, 2.0]), constant("D", &[2, 1, 1, 1], &[1.0, 2.0]), constant("M", &[16, 2], &[0.5; 32]), shape("T", &[0, 16]),
            node("Conv", &["x", "W"], "c", &[("pads", &[1, 1, 1, 1]), ("strides", &[2, 2])]),
            node("BatchNormalization", &["c", "Q", "Q", "Q", "Q"], "b", &[]), node("Relu", &["b"], "r", &[]),
            node("Conv", &["r", "D"], "d", &[("group", &[2])]), node("MaxPool", &["r"], "p", &[("kernel_shape", &[3, 3]), ("pads", &[1, 1, 1, 1]), ("ceil_mode", &[1])]),
            node("Concat", &["d", "p"], "j", &[("axis", &[1])]), node("AveragePool", &["j"], "a", &[("kernel_shape", &[2, 2]), ("strides", &[2, 2])]),
            node("Reshape", &["a", "T"], "f", &[]), node("Gemm", &["f", "M"], "g", &[]), node("Softmax", &["g"], "y", &[("axis", &[1])]),
            port(11, "x", &[1, 2, 8, 8]), port(12, "y", &[1, 2]),
        ]);
        let file = field(7, &graph);
        let run = |b: &[u8]| -> R<usize> {
            let n = Net::from_onnx(&crate::onnx::read(b)?)?;
            let numbers = n.tensors[n.input].1.count();
            // a damaged size may be large and still be one
            if n.tensors.iter().map(|t| t.1.count()).sum::<usize>() < 100_000 {
                n.run(&vec![0.5; numbers]);
            }
            Ok(n.layers.len())
        };
        assert_eq!(run(&file), Ok(6));
        let (mut good, mut bad) = (0, 0);
        let mut b = file.clone();
        for k in 0..b.len() {
            for new in [0, 1, 2, 4, 0x12, 0x7F, 0x80, 0xFF, file[k] ^ 1, file[k] ^ 8, file[k].wrapping_add(1), file[k].wrapping_sub(1)] {
                b[k] = new;
                *(if run(&b).is_ok() { &mut good } else { &mut bad }) += 1;
            }
            b[k] = file[k];
            // a number of ten bytes in the place of one
            let long = [&file[..k], &[0xFF; 9], &[1], &file[k + 1..]].concat();
            let _ = run(&long);
            let _ = run(&file[..k]);
        }
        assert!(good > 100 && bad > 1000, "{good} still a network, {bad} refused");
    }
}
