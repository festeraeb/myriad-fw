//! What several tests need: a small network in a file, and a stick that does not stand silence.
#![allow(dead_code)]

use shave12::board::Board;
use shave12::monitor::Link;
use shave12::shave_nn::compile::{compile, Options, Ranges};
use shave12::shave_nn::net::{Layer, Net, Op, Shape, Window};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A new folder for one test, and in it a network for pictures of 8 x 8 with two answers.
pub fn network(name: &str) -> (PathBuf, PathBuf) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let win = Window { kh: 8, kw: 8, sh: 1, sw: 1, pad: [0; 4] };
    let op = Op::Conv { win, depthwise: false, weights: vec![0.1; 384], bias: vec![0.0; 2], lo: f32::NEG_INFINITY, hi: f32::INFINITY };
    let net = Net {
        tensors: vec![("x".into(), Shape { c: 3, h: 8, w: 8 }), ("y".into(), Shape { c: 2, h: 1, w: 1 })],
        layers: vec![Layer { name: "all".into(), op, inputs: vec![0], output: 1 }],
        output: 1,
        ..Default::default()
    };
    let mut ranges = Ranges::default();
    ranges.add(&net, &net.run(&[0.5; 192]));
    let file = dir.join("net.shvn");
    std::fs::write(&file, compile(&net, &ranges, &Options::default()).unwrap().to_bytes()).unwrap();
    (dir, file)
}

/// The model, and like the stick it is gone when it has heard nothing for too long.
pub struct Sleepy {
    board: Board,
    heard: Instant,
}

impl Sleepy {
    pub fn new() -> Sleepy {
        Sleepy { board: Board::new(), heard: Instant::now() }
    }

    fn hear(&mut self) -> Result<(), String> {
        let silence = std::mem::replace(&mut self.heard, Instant::now()).elapsed();
        if silence > Duration::from_millis(2600) { Err(format!("the stick has reset itself after {silence:.1?} of silence")) } else { Ok(()) }
    }
}

impl Link for Sleepy {
    fn ask(&mut self, q: &[u8]) -> Result<Vec<u8>, String> {
        self.hear()?;
        // the monitor sends back what is no request
        if q[0] >= 0x80 { Ok(q.into()) } else { self.board.ask(q) }
    }
    fn ask_with(&mut self, q: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
        self.hear()?;
        self.board.ask_with(q, data)
    }
    fn ask_for(&mut self, q: &[u8], n: usize) -> Result<Vec<u8>, String> {
        self.hear()?;
        self.board.ask_for(q, n)
    }
}
