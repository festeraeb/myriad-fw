//! `look` and `raw` with a source that takes its time between two pictures, as a camera does that only speaks when something
//! moves.

mod small;

use shave12::look::Job;
use shave12::monitor::Monitor;
use shave12::net;
use small::Sleepy;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn a_picture_that_comes_late_is_still_seen() {
    let (dir, file) = small::network("look_slow");
    // in the place of ffmpeg: a picture, four seconds nothing, a picture
    let ffmpeg = dir.join("ffmpeg");
    std::fs::write(&ffmpeg, "#!/bin/sh\none() { printf 'P6 8 8 255\\n'; head -c 192 /dev/zero; }\none; sleep 4; one\n").unwrap();
    std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("PATH", format!("{}:{}", dir.display(), std::env::var("PATH").unwrap()));
    let mut m = Monitor { link: Sleepy::new() };
    Job::new(&[file.to_str().unwrap(), "camera"]).unwrap().run(&mut m, false).unwrap();
}

#[test]
fn raw_waits_for_a_picture_too() {
    /// How many bytes it has given of its two pictures.
    struct Slow(usize);
    impl Read for Slow {
        fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 192 {
                std::thread::sleep(Duration::from_secs(4));
            }
            let n = to.len().min(192 - self.0 % 192).min(384 - self.0);
            to[..n].fill(9);
            self.0 += n;
            Ok(n)
        }
    }
    let (_, file) = small::network("raw_slow");
    let (image, mut out) = (net::network(file.to_str().unwrap()).unwrap(), vec![]);
    net::raw(&mut Monitor { link: Sleepy::new() }, &image, false, Slow(0), &mut out).unwrap();
    assert_eq!(out.len(), 2 * 8, "two numbers for each of two pictures");
    assert_eq!(out[..8], out[8..]);
}

/// A program that sends one picture and wants its answer before it sends the next.
#[test]
fn raw_answers_at_once() {
    let (_, file) = small::network("raw_answers");
    let mut c = Command::new(env!("CARGO_BIN_EXE_shave12")).args(["raw", "model", "-"]).arg(file)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let (mut to, mut from) = (c.stdin.take().unwrap(), c.stdout.take().unwrap());
    let (give, answers) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut b = [0; 8];
        while from.read_exact(&mut b).is_ok() && give.send(b).is_ok() {}
    });
    for _ in 0..3 {
        to.write_all(&[7; 192]).unwrap();
        let answer = answers.recv_timeout(Duration::from_secs(20));
        if answer.is_err() {
            c.kill().unwrap();
        }
        answer.expect("no answer as long as the next picture is missing");
    }
    drop(to);
    assert!(c.wait().unwrap().success());
}
