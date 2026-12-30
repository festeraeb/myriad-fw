//! `shave12 look` with an ffmpeg that does not get to the end of the film.

use shave12::shave_nn::compile::{compile, Options, Ranges};
use shave12::shave_nn::net::{Layer, Net, Op, Shape, Window};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn a_film_that_ends_early_is_an_error() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("look_film");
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
    std::fs::write(dir.join("net.shvn"), compile(&net, &ranges, &Options::default()).unwrap().to_bytes()).unwrap();
    // two pictures, then the end that the test asks for
    let ffmpeg = dir.join("ffmpeg");
    std::fs::write(&ffmpeg, "#!/bin/sh\nfor k in 1 2; do printf 'P6 8 8 255\\n'; head -c 192 /dev/zero; done\nexit $FILM_END\n").unwrap();
    std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let look = |end: &str| {
        let o = Command::new(env!("CARGO_BIN_EXE_shave12"))
            .args(["look", "model", "-"]).arg(dir.join("net.shvn")).arg("film.mp4")
            .env("PATH", &path).env("FILM_END", end).output().unwrap();
        (o.status.success(), String::from_utf8(o.stdout).unwrap().lines().count(), String::from_utf8(o.stderr).unwrap())
    };
    let (good, lines, text) = look("0");
    assert!(good && lines == 2, "{text}");
    let (good, lines, text) = look("255");
    assert_eq!(lines, 2);
    assert!(!good, "ffmpeg failed after two pictures, and look says: {text}");
}
