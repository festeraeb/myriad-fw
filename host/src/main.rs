//! Bring up the 12 SHAVEs of the Movidius stick with our own firmware. Normally run by `tools/shave12.sh`.
//!
//!   shave12 link OBJECT ADDRESS ENTRY_SECTION IMAGE    object -> flat image
//!   shave12 stream IMAGE ADDRESS STREAM                flat image -> boot stream
//!   shave12 withmemory VENDOR STREAM BOTH              our boot stream behind the vendor's start-up of the 512 MB (host/src/link.rs)
//!   shave12 run STREAM PAYLOAD [--power-on] [--until a..e]
//!   shave12 model [--power-on] [--islands-on] [--until a..e]    the same stages against the model, no stick
//!   shave12 socket PATH PAYLOAD [..]                   the same against an emulator on a socket (tools/check_leon.py)
//!   shave12 lab STREAM PAYLOAD [--power-on]            run pieces of machine code from standard input (host/src/lab.rs)
//!   shave12 look STREAM PAYLOAD NETWORK [FILE..]       what a network sees in pictures and films (host/src/look.rs)
//!   shave12 net STREAM PAYLOAD FOLDER [N] [..]         a network against the answers of another program (host/src/net.rs)
//!   shave12 raw STREAM PAYLOAD NETWORK < IN > OUT      pictures and answers as plain numbers, for other programs (host/src/net.rs)
//!   shave12 trial|fuzz STREAM PAYLOAD [..]             the chip against the model, program by program (host/src/trial.rs)
//!   shave12 speed STREAM PAYLOAD                       waiting times of the memory (host/src/speed.rs)
//!   shave12 manners MONITOR                            the monitor as built, in the model, with odd requests (host/src/leon.rs)
//!
//! At the end the SHAVEs are halted and switched off, then the chip is reset, so the next network finds it as after its boot.
//! With `--stay-powered` they are only halted.
//!
//! For `run`, `lab`, `look`, `net`, `raw`, `trial`, `fuzz` and `speed` a model can take the place of the stick: `model -` instead of STREAM PAYLOAD
//! answers as our firmware would (host/src/board.rs), `model FOLDER` runs the usbmon.bin and leon.bin in that folder
//! (host/src/leon.rs).

use shave12::monitor::{to_words, AnyLink, Monitor};
use shave12::stick::{read, Stick};
use shave12::usb::R;
use shave12::{chip, input, lab, leon, link, look, net, say, speed, stages, tell, trial};
use std::process::ExitCode;

fn write(path: &str, data: &[u8]) -> R<()> {
    say!("{path}: {} bytes", data.len());
    std::fs::write(path, data).map_err(|e| format!("{path}: {e}"))
}

fn number(text: &str) -> R<u32> {
    u32::from_str_radix(text.trim_start_matches("0x"), 16).map_err(|e| format!("{text}: {e}"))
}

/// Work with the stick, or with a model of it, with what goes on said on standard output.
fn connected(stream: &str, payload: &str, work: impl FnOnce(&mut Monitor<AnyLink>) -> R<()>) -> R<()> {
    with(Stick::open(stream, payload, |t| say!("{t}"))?, work)
}

fn with(mut s: Stick, work: impl FnOnce(&mut Monitor<AnyLink>) -> R<()>) -> R<()> {
    s.power_off = !std::env::args().any(|a| a == "--stay-powered");
    let done = work(&mut s.m);
    let quiet = s.quiet();
    done.and(quiet).and_then(|()| s.faults())
}

fn main() -> ExitCode {
    let args = match std::env::args_os().skip(1).map(|a| a.into_string()).collect::<Result<Vec<_>, _>>() {
        Ok(a) => a,
        Err(name) => {
            eprintln!("shave12: {name:?} is not UTF-8: give the file another name");
            return ExitCode::from(64);
        }
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut o = stages::Options { power: args.contains(&"--power-on"), until: 'e' };
    if let Some(i) = args.iter().position(|a| *a == "--until") {
        match args.get(i + 1).and_then(|s| s.chars().next()).filter(|c| ('a'..='e').contains(c)) {
            Some(c) => o.until = c,
            None => return usage(),
        }
    }
    let known = |a: &&str| matches!(*a, "-" | "--power-on" | "--stay-powered" | "--islands-on" | "--until");
    if args.iter().any(|a| a.starts_with('-') && !known(a)) {
        return usage();
    }
    let result = match args[..] {
        ["link", object, base, first, image] => {
            (|| write(image, &link::link(&read(object)?, number(base)?, first)?))()
        }
        ["stream", image, base, stream] => (|| write(stream, &link::boot_stream(&read(image)?, number(base)?)?))(),
        ["withmemory", vendor, stream, both] => (|| write(both, &link::with_memory(&read(vendor)?, &read(stream)?)?))(),
        ["run", stream, payload, ..] => connected(stream, payload, |m| stages::run(m, &o)),
        ["lab", stream, payload, ..] => connected(stream, payload, |m| lab::run(m, o.power)),
        ["speed", stream, payload, ..] => connected(stream, payload, |m| speed::run(m, o.power)),
        ["manners", monitor] => read(monitor).and_then(|b| leon::Whole::manners(&b)).map(|()| say!("the monitor behaves")),
        ["trial", stream, payload, file, ref names @ ..] => {
            let names: Vec<&str> = names.iter().copied().filter(|n| !n.starts_with("--")).collect();
            connected(stream, payload, |m| trial::trial(m, o.power, file, &names))
        }
        ["fuzz", stream, payload, ref rest @ ..] => {
            trial::Fuzz::new(rest).and_then(|f| connected(stream, payload, |m| f.run(m, o.power)))
        }
        ["net", stream, payload, ref rest @ ..] => {
            net::Job::new(rest).and_then(|job| connected(stream, payload, |m| job.run(m, o.power)))
        }
        // its standard output is for programs
        ["look", stream, payload, ref rest @ ..] => look::Job::new(rest)
            .and_then(|job| with(Stick::open(stream, payload, |t| tell!("{t}"))?, |m| job.run(m, o.power))),
        ["raw", stream, payload, file, ..] => net::network(file)
            .and_then(|image| with(Stick::open(stream, payload, |t| tell!("{t}"))?, |m| net::raw(m, &image, o.power, input::Stdin, std::io::stdout()))),
        ["socket", path, payload, ..] => {
            say!("EMULATOR ONLY: no stick is used.\n");
            let link = std::os::unix::net::UnixStream::connect(path).map(chip::Remote).map_err(|e| format!("{path}: {e}"));
            link.and_then(|link| {
                let mut m = Monitor { link };
                m.install(&to_words(&read(payload)?))?;
                stages::run(&mut m, &o)
            })
        }
        ["model", ..] => {
            say!("MODEL ONLY: no stick is used. A pass here shows that our programs fit together,\n\
                      not that they work on the chip.\n");
            let mut m = Monitor { link: chip::Chip::new(args.contains(&"--islands-on"), chip::Defect::None) };
            m.install(&[0; 4]).and_then(|()| stages::run(&mut m, &o)).and_then(|()| match m.link.faults[..] {
                [] => Ok(()),
                _ => Err(m.link.faults.join("; ")),
            })
        }
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tell!("shave12: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    tell!("usage: shave12 run STREAM PAYLOAD [--power-on] [--until a..e] | model [--power-on] [--islands-on] [--until a..e] | look .. | net .. | raw .. | trial .. | fuzz .. | speed .. | manners .. | lab .. | socket .. | link .. | stream .. | withmemory ..");
    ExitCode::from(64)
}
