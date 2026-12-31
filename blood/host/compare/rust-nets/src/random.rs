//! A network of the usual kind for finding things, with random weights: what it finds means nothing, but it finds a lot.

use shave_ctl::next_random;
use shave_nn::compile::{compile, Options, Ranges};
use shave_nn::image::Image;
use shave_nn::net::{Layer, Net, Op, Shape, Window};

/// Side of the window, step, one window per channel or all channels together, channels that come out.
const LAYERS: [(usize, usize, bool, usize); 8] =
    [(3, 2, false, 16), (3, 1, true, 16), (1, 1, false, 32), (3, 2, true, 32), (1, 1, false, 64), (3, 2, true, 64), (1, 1, false, 64), (1, 1, false, 20)];

pub fn network() -> Image {
    let mut x = 0x7A4D_0001;
    let mut noise = || {
        x = next_random(x);
        x as f32 / u32::MAX as f32 - 0.5
    };
    let mut s = Shape { c: 3, h: 128, w: 160 };
    let mut net = Net { output: LAYERS.len(), ..Net::default() };
    net.tensors.push(("picture".into(), s));
    for (n, (side, step, depthwise, c)) in LAYERS.into_iter().enumerate() {
        let last = n + 1 == LAYERS.len();
        let (from, size) = (if depthwise { 1 } else { s.c }, 6.0 / side as f32);
        let weights = (0..c * from * side * side).map(|_| noise() * size / (from as f32).sqrt()).collect();
        let bias = (0..c).map(|_| noise() * 0.5).collect();
        let win = Window { kh: side, kw: side, sh: step, sw: step, pad: [side / 2; 4] };
        s = Shape { c, h: s.h.div_ceil(step), w: s.w.div_ceil(step) };
        let op = Op::Conv { win, depthwise, weights, bias, lo: if last { f32::NEG_INFINITY } else { 0.0 }, hi: if last { f32::INFINITY } else { 6.0 } };
        net.tensors.push((format!("tensor {n}"), s));
        net.layers.push(Layer { name: format!("layer {n}"), op, inputs: vec![n], output: n + 1 });
    }
    let mut ranges = Ranges::default();
    for _ in 0..4 {
        let picture: Vec<f32> = (0..net.tensors[0].1.count()).map(|_| noise() + 0.5).collect();
        ranges.add(&net, &net.run(&picture));
    }
    let mut options = Options::default();
    options.more.push((0x7018_0000, 0x701F_4000));
    compile(&net, &ranges, &options).expect("the random network")
}
