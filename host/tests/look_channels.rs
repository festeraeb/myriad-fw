//! `look` has pictures with three colours: networks that want something else.

use shave12::board::Board;
use shave12::look::Eye;
use shave12::monitor::Monitor;
use shave12::net::start;
use shave12::shave_nn::compile::{compile, Options, Ranges};
use shave12::shave_nn::net::{Layer, Net, Op, Shape, Window};
use shave12::shave_nn::picture::Picture;

/// One picture through a network with `c` values per pixel, as a program does it.
fn see(c: usize) -> Result<usize, String> {
    let win = Window { kh: 8, kw: 8, sh: 1, sw: 1, pad: [0; 4] };
    let op = Op::Conv { win, depthwise: false, weights: vec![0.1; 128 * c], bias: vec![0.0; 2], lo: f32::NEG_INFINITY, hi: f32::INFINITY };
    let net = Net {
        tensors: vec![("x".into(), Shape { c, h: 8, w: 8 }), ("y".into(), Shape { c: 2, h: 1, w: 1 })],
        layers: vec![Layer { name: "all".into(), op, inputs: vec![0], output: 1 }],
        output: 1,
        ..Default::default()
    };
    let mut ranges = Ranges::default();
    ranges.add(&net, &net.run(&vec![0.5; 64 * c]));
    let eye = Eye::new(compile(&net, &ranges, &Options::default())?)?;
    let mut m = Monitor { link: Board::new() };
    start(&mut m, &eye.image, false)?;
    Ok(eye.see(&mut m, &Picture { w: 8, h: 8, rgb: vec![9; 192] })?.0.len())
}

#[test]
fn a_picture_has_three_colours_or_one_grey() {
    assert_eq!((see(1), see(3)), (Ok(2), Ok(2)));
    // more values than colours: some would never be written, and the answer would look like any other
    for c in [4, 5, 8, 2] {
        let r = see(c);
        assert!(r.is_err(), "{c} values per pixel: {r:?}");
    }
}
