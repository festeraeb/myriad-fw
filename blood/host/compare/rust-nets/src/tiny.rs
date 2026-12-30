//! A network and pictures small enough for `blood test`. Its weights are thought up by hand: it finds red and blue things.

use shave_nn::compile::{compile, Options, Ranges};
use shave_nn::net::{Layer, Net, Op, Shape, Window};
use std::io::{self, Write};

/// What the 8 numbers of the first layer are: how much each colour counts, each of 3 rows and each of 3 columns.
const LOOKS: [[[f32; 3]; 3]; 8] = [
    // red, blue, green, bright
    [[1.0, -0.5, -0.5], EVEN, EVEN],
    [[-0.5, -0.5, 1.0], EVEN, EVEN],
    [[-0.5, 1.0, -0.5], EVEN, EVEN],
    [ALL, EVEN, EVEN],
    // brighter on the left, on the right, above, below
    [ALL, EVEN, [1.0, 0.0, -1.0]],
    [ALL, EVEN, [-1.0, 0.0, 1.0]],
    [ALL, [1.0, 0.0, -1.0], EVEN],
    [ALL, [-1.0, 0.0, 1.0], EVEN],
];
const ALL: [f32; 3] = [0.33; 3];
const EVEN: [f32; 3] = [0.25, 0.5, 0.25];
/// The answer from the 8 numbers and 1: red, blue, and how far the box reaches to the left, up, to the right, down.
const SAYS: [[f32; 9]; 6] = [
    [14.0, -9.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -4.0],
    [-9.0, 14.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -4.0],
    [0.5, 0.25, 0.0, 0.1, 1.0, -1.0, 0.0, 0.0, 0.2],
    [0.5, 0.25, 0.0, 0.1, 0.0, 0.0, 1.0, -1.0, 0.1],
    [0.5, 0.25, 0.0, 0.1, -1.0, 1.0, 0.0, 0.0, 0.2],
    [0.5, 0.25, 0.0, 0.1, 0.0, 0.0, -1.0, 1.0, 0.1],
];

fn conv(k: usize, step: usize, pad: usize, depthwise: bool, weights: Vec<f32>, bias: Vec<f32>, lo: f32) -> Op {
    Op::Conv { win: Window { kh: k, kw: k, sh: step, sw: step, pad: [pad; 4] }, depthwise, weights, bias, lo, hi: f32::INFINITY }
}

/// Every second pixel with those around it, then the mean of 3 x 3 of those, then the answer.
fn network() -> Net {
    let looks = LOOKS.iter().flat_map(|[c, y, x]| (0..27).map(|n| c[n / 9] * y[n / 3 % 3] * x[n % 3])).collect();
    let layers = [
        conv(3, 2, 1, false, looks, vec![0.0; 8], 0.0),
        conv(3, 1, 1, true, vec![1.0 / 9.0; 72], vec![0.0; 8], 0.0),
        conv(1, 1, 0, false, SAYS.iter().flat_map(|s| s[..8].to_vec()).collect(), SAYS.iter().map(|s| s[8]).collect(), f32::NEG_INFINITY),
    ];
    let mut net = Net { output: 3, ..Net::default() };
    net.tensors.push(("picture".into(), Shape { c: 3, h: 24, w: 32 }));
    for (k, op) in layers.into_iter().enumerate() {
        net.tensors.push((format!("tensor {k}"), Shape { c: [8, 8, 6][k], h: 12, w: 16 }));
        net.layers.push(Layer { name: format!("layer {k}"), op, inputs: vec![k], output: k + 1 });
    }
    net
}

/// Grey, with things of one colour: left, top, right, bottom.
fn picture(w: usize, h: usize, things: &[([usize; 4], [u8; 3])]) -> Vec<u8> {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for n in 0..w * h {
        let (x, y) = (n % w, n / w);
        let on = things.iter().find(|(a, _)| x >= a[0] && y >= a[1] && x < a[2] && y < a[3]);
        out.extend(on.map_or([(90 + x + 2 * y) as u8; 3], |t| t.1));
    }
    out
}

/// Things all over a picture of any size: large ones, small ones that only a closer look finds, and some across the edges of its
/// corners.
pub fn things(w: usize, h: usize) -> Vec<u8> {
    let at = |x: usize, y: usize, size: usize, colour| {
        let (x, y) = (x * w / 100, y * h / 100);
        ([x, y, x + (size * w / 100).max(1), y + (size * h / 100).max(1)], colour)
    };
    let (red, blue) = ([220, 30, 20], [20, 40, 230]);
    picture(w, h, &[at(5, 5, 6, red), at(15, 30, 25, blue), at(52, 45, 20, red), at(80, 8, 5, blue), at(90, 90, 10, red), at(30, 85, 7, blue), at(57, 2, 9, red)])
}

/// FOLDER/tiny.shvn and FOLDER/look.ppm: two pictures with things in them, one with none.
pub fn write(folder: &str) -> io::Result<()> {
    let net = network();
    // every picture is between all dark and all of one colour
    let mut ranges = Ranges::default();
    for colour in 0..8 {
        let s = net.tensors[0].1;
        let planes: Vec<f32> = (0..s.count()).map(|n| (colour >> (n / (s.h * s.w)) & 1) as f32 * (n % 7) as f32 / 6.0).collect();
        ranges.add(&net, &net.run(&planes));
    }
    let mut i = compile(&net, &ranges, &Options::default()).expect("the small network");
    let mut add = |key: &str, text: &str| i.notes.push((key.into(), text.into()));
    [("class", "red thing"), ("class", "blue \"thing\""), ("bar", "0.5"), ("bar", "0.4"), ("stride", "2"), ("box", "exp 4"), ("overlap", "0.3")]
        .iter()
        .for_each(|(k, t)| add(k, t));
    std::fs::write(format!("{folder}/tiny.shvn"), i.to_bytes())?;
    let mut o = std::fs::File::create(format!("{folder}/look.ppm"))?;
    o.write_all(&picture(40, 24, &[([4, 6, 14, 15], [220, 30, 20]), ([24, 8, 36, 18], [20, 40, 230])]))?;
    o.write_all(&picture(9, 14, &[]))?;
    o.write_all(&picture(32, 24, &[([1, 1, 5, 5], [230, 10, 10]), ([18, 13, 31, 23], [240, 20, 30])]))
}
