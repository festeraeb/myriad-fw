//! A network as a short list of layers: convolutions (with bias and clamp folded in), pools and joins.
//! Everything an ONNX file expresses in more pieces (batch norm, separate bias, relu, reshape before a matrix product) is
//! folded into these. [`Net::run`] computes them on the CPU, which checks the reading against other programs.

use crate::onnx::{Graph, Node, Tensor, R};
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
    fn over(&self, s: Shape, c: usize) -> R<Shape> {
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
    /// How many nodes read a name.
    uses: HashMap<&'a str, usize>,
}

fn window(n: &Node, k: (usize, usize), input: Shape) -> R<Window> {
    let two = |name: &str| -> R<(usize, usize)> {
        match n.ints(name) {
            None => Ok((1, 1)),
            Some(&[a, b]) if a > 0 && b > 0 => Ok((a as usize, b as usize)),
            Some(x) => Err(format!("{}: {name} {x:?}", n.name)),
        }
    };
    let (sh, sw) = two("strides")?;
    if two("dilations")? != (1, 1) {
        return Err(format!("{}: spread-out windows (dilations) are not supported", n.name));
    }
    let mut pad = match n.ints("pads") {
        None => [0; 4],
        Some(&[a, b, c, d]) if a >= 0 && b >= 0 && c >= 0 && d >= 0 => [a as usize, b as usize, c as usize, d as usize],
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
        self.net.tensors.len() - 1
    }
    fn id(&self, n: &Node, k: usize) -> R<usize> {
        let name = n.inputs.get(k).ok_or(format!("{}: input {k} is missing", n.name))?;
        self.ids.get(name).copied().ok_or(format!("{} ({}): its input {name} is not computed by a layer we know", n.name, n.op))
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
        if self.uses.get(n.inputs[0].as_str()).copied().unwrap_or(0) != 1 {
            return Err(format!("{} ({}): its input is read by other nodes too", n.name, n.op));
        }
        self.net.layers.iter_mut().find(|l| l.output == id && matches!(l.op, Op::Conv { .. }))
            .ok_or(format!("{} ({}) does not follow a convolution", n.name, n.op))
    }
    /// The same tensor under another name.
    fn alias(&mut self, n: &Node, id: usize) {
        self.ids.insert(n.outputs[0].clone(), id);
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
            Some(&[a, b]) if a > 0 && b > 0 => Ok((a as usize, b as usize)),
            _ => Err(format!("{}: window size {x:?}", n.name)),
        };
        match n.op.as_str() {
            "Conv" => {
                let input = self.id(n, 0)?;
                let s = self.net.tensors[input].1;
                let w = self.constant(n, 1)?;
                let &[o, i, kh, kw] = &w.dims[..] else { return Err(format!("{}: weights of size {:?}", n.name, w.dims)) };
                let groups = n.int("group", 1) as usize;
                let depthwise = groups > 1;
                if i * groups != s.c || (depthwise && (groups != s.c || o != s.c)) {
                    return Err(format!("{}: {o} x {i} channels in {groups} groups on {} inputs is not supported", n.name, s.c));
                }
                let bias = if n.inputs.len() > 2 { self.constant(n, 2)?.data.clone() } else { vec![0.0; o] };
                let win = window(n, (kh, kw), s)?;
                let op = Op::Conv { win, depthwise, weights: w.data.clone(), bias, lo: f32::NEG_INFINITY, hi: f32::INFINITY };
                self.layer(n, op, vec![input], win.over(s, o)?);
            }
            "BatchNormalization" => {
                let c: Vec<Vec<f32>> = (1..5).map(|k| self.constant(n, k).map(|t| t.data.clone())).collect::<R<_>>()?;
                let eps = n.attributes.get("epsilon").map_or(1e-5, |a| a.f);
                let l = self.before(n)?;
                let Op::Conv { weights, bias, .. } = &mut l.op else { return Err("not a convolution".into()) };
                let per = weights.len() / bias.len();
                for o in 0..bias.len() {
                    let k = c[0][o] / (c[3][o] + eps).sqrt();
                    weights[o * per..][..per].iter_mut().for_each(|w| *w *= k);
                    bias[o] = (bias[o] - c[2][o]) * k + c[1][o];
                }
                let id = l.output;
                self.alias(n, id);
            }
            "Add" if self.is_constant(n, 1) => {
                let t = self.constant(n, 1)?.data.clone();
                let l = self.before(n)?;
                let Op::Conv { bias, .. } = &mut l.op else { return Err("not a convolution".into()) };
                if t.len() != bias.len() && t.len() != 1 {
                    return Err(format!("{}: adds {} numbers to {} channels", n.name, t.len(), bias.len()));
                }
                bias.iter_mut().enumerate().for_each(|(o, b)| *b += t[o % t.len()]);
                let id = l.output;
                self.alias(n, id);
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
                let l = self.before(n)?;
                let Op::Conv { lo, hi, .. } = &mut l.op else { return Err("not a convolution".into()) };
                (*lo, *hi) = (lo.max(a), hi.min(b));
                let id = l.output;
                self.alias(n, id);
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
                let win = Window { kh: s.h, kw: s.w, sh: 1, sw: 1, pad: [0; 4] };
                self.layer(n, Op::AvgPool(win), vec![input], Shape { c: s.c, h: 1, w: 1 });
            }
            "Concat" => {
                let inputs: Vec<usize> = (0..n.inputs.len()).map(|k| self.id(n, k)).collect::<R<_>>()?;
                let s: Vec<Shape> = inputs.iter().map(|&i| self.net.tensors[i].1).collect();
                if n.int("axis", 1) != 1 || s.iter().any(|x| (x.h, x.w) != (s[0].h, s[0].w)) {
                    return Err(format!("{}: only channels can be joined", n.name));
                }
                self.layer(n, Op::Concat, inputs, Shape { c: s.iter().map(|x| x.c).sum(), ..s[0] });
            }
            "Gemm" | "MatMul" => {
                let input = self.id(n, 0)?;
                let count = self.net.tensors[input].1.count();
                let w = self.constant(n, 1)?;
                let &[a, b] = &w.dims[..] else { return Err(format!("{}: matrix of size {:?}", n.name, w.dims)) };
                let turned = n.int("transB", 0) != 0;
                let (ins, outs) = if turned { (b, a) } else { (a, b) };
                if ins != count || n.int("transA", 0) != 0 {
                    return Err(format!("{}: {ins} inputs, but the layer before gives {count}", n.name));
                }
                let k = |name: &str| n.attributes.get(name).map_or(1.0, |x| x.f);
                let (alpha, beta) = (k("alpha"), k("beta"));
                let bias = if n.inputs.len() > 2 { self.constant(n, 2)?.data.iter().map(|x| x * beta).collect() } else { vec![0.0; outs] };
                self.full(n, input, outs, |o, i| alpha * w.data[if turned { o * ins + i } else { i * outs + o }], bias);
            }
            // the order channel, row, column stays, so these only give the tensor another name
            "Reshape" | "Flatten" | "Dropout" | "Identity" | "Squeeze" | "Unsqueeze" => {
                let id = self.id(n, 0)?;
                self.alias(n, id);
            }
            "Softmax" => {
                self.net.softmax = true;
                let id = self.id(n, 0)?;
                self.alias(n, id);
            }
            op => return Err(format!("{}: operation {op} is not supported", n.name)),
        }
        Ok(())
    }
}

impl Net {
    pub fn from_onnx(g: &Graph) -> R<Net> {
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
                    let count: usize = t.dims.iter().product();
                    let known: i64 = want.iter().filter(|&&d| d > 0).product();
                    t.dims = want.iter().map(|&d| if d > 0 { d as usize } else { count / known.max(1) as usize }).collect();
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
        let mut uses: HashMap<&str, usize> = HashMap::new();
        for x in g2.nodes.iter().flat_map(|n| &n.inputs).chain(&g2.outputs) {
            *uses.entry(x).or_default() += 1;
        }
        let mut b = Build { g: &g2, net: Net::default(), ids: HashMap::new(), uses };
        b.net.input = b.tensor(name, shape);
        for n in &g2.nodes {
            b.node(n)?;
        }
        let out = g2.outputs.first().ok_or("the network has no output")?;
        b.net.output = *b.ids.get(out).ok_or(format!("output {out} is not computed"))?;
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
