//! `look` with a source that takes its time between two pictures, as a camera does that only speaks when something moves.

use shave12::board::Board;
use shave12::look::Job;
use shave12::monitor::{Link, Monitor};
use shave12::shave_nn::compile::{compile, Options, Ranges};
use shave12::shave_nn::net::{Layer, Net, Op, Shape, Window};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

/// The model, and like the stick it is gone when it has heard nothing for too long.
struct Sleepy {
    board: Board,
    heard: Instant,
}

impl Sleepy {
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

#[test]
fn a_picture_that_comes_late_is_still_seen() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("look_slow");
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
    // in the place of ffmpeg: a picture, four seconds nothing, a picture
    let ffmpeg = dir.join("ffmpeg");
    std::fs::write(&ffmpeg, "#!/bin/sh\none() { printf 'P6 8 8 255\\n'; head -c 192 /dev/zero; }\none; sleep 4; one\n").unwrap();
    std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("PATH", format!("{}:{}", dir.display(), std::env::var("PATH").unwrap()));
    let mut m = Monitor { link: Sleepy { board: Board::new(), heard: Instant::now() } };
    Job::new(&[file.to_str().unwrap(), "camera"]).unwrap().run(&mut m, false).unwrap();
}
