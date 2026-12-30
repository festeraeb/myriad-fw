//! Bring up the 12 SHAVEs of the Movidius stick with our own firmware. Normally run by `tools/shave12.sh`.
//!
//!   shave12 link OBJECT ADDRESS ENTRY_SECTION IMAGE    object -> flat image
//!   shave12 stream IMAGE ADDRESS STREAM                flat image -> boot stream
//!   shave12 run STREAM PAYLOAD [--power-on] [--until a..e]
//!   shave12 model [--power-on] [--islands-on] [--until a..e]    the same stages against the model, no stick
//!   shave12 socket PATH PAYLOAD [..]                   the same against an emulator on a socket (tools/check_leon.py)
//!   shave12 lab STREAM PAYLOAD [--power-on]            run pieces of machine code from standard input (host/src/lab.rs)
//!   shave12 net STREAM PAYLOAD FOLDER [N] [..]         neural networks (host/src/net.rs)
//!   shave12 trial|fuzz STREAM PAYLOAD [..]             the chip against the model, program by program (host/src/trial.rs)
//!   shave12 speed STREAM PAYLOAD                       waiting times of the memory (host/src/speed.rs)
//!
//! For `run`, `lab`, `net`, `trial`, `fuzz` and `speed` a model can take the place of the stick: `model -` instead of STREAM PAYLOAD
//! answers as our firmware would (host/src/board.rs), `model FOLDER` runs the usbmon.bin and leon.bin in that folder
//! (host/src/leon.rs).

mod board;
mod chip;
mod lab;
mod leon;
mod link;
mod monitor;
mod net;
mod speed;
mod stages;
mod trial;
mod usb;

use monitor::{to_words, Link, Monitor};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use usb::{Usb, OURS, R, ROM, STOCK};

fn read(path: &str) -> R<Vec<u8>> {
    std::fs::read(path).map_err(|e| format!("{path}: {e}"))
}

fn write(path: &str, data: &[u8]) -> R<()> {
    println!("{path}: {} bytes", data.len());
    std::fs::write(path, data).map_err(|e| format!("{path}: {e}"))
}

fn number(text: &str) -> R<u32> {
    u32::from_str_radix(text.trim_start_matches("0x"), 16).map_err(|e| format!("{text}: {e}"))
}

/// The stick in its boot ROM. One that runs a firmware already, the stock one or ours, is asked to reset itself first.
fn stick_in_rom() -> R<std::path::PathBuf> {
    // stock: reset request of the NCSDK v1 protocol, 64 bytes, command 1 (movidius-rust, src/v1.rs)
    let mut stock_reset = [0; 64];
    stock_reset[0] = 1;
    for (id, reset) in [(STOCK, &stock_reset[..]), (OURS, b"R")] {
        if let Some(p) = usb::find(id).pop() {
            println!("stick runs {:04x}:{:04x}, asking it to reset", id.0, id.1);
            Usb::open(&p)?.send(reset)?;
            usb::wait_for(ROM, Duration::from_secs(30))?;
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    usb::find(ROM).pop().ok_or("no Movidius stick on this machine".into())
}

/// STREAM and PAYLOAD of the command line: the stick with our firmware, or a model of both.
fn connected(stream: &str, payload: &str, work: impl FnOnce(&mut Monitor<Box<dyn Link>>) -> R<()>) -> R<()> {
    if stream != "model" {
        return on_the_stick(stream, payload, work);
    }
    println!("MODEL ONLY: no stick is used.\n");
    let mut m: Monitor<Box<dyn Link>> = if payload == "-" {
        Monitor { link: Box::new(board::Board::new()) }
    } else {
        let mut m: Monitor<Box<dyn Link>> = Monitor { link: Box::new(leon::Whole::new(&read(&format!("{payload}/usbmon.bin"))?)?) };
        m.install(&to_words(&read(&format!("{payload}/leon.bin"))?))?;
        m
    };
    work(&mut m).and_then(|()| match m.link.faults() {
        [] => Ok(()),
        f => Err(f.join("; ")),
    })
}

fn on_the_stick(stream: &str, payload: &str, work: impl FnOnce(&mut Monitor<Box<dyn Link>>) -> R<()>) -> R<()> {
    let (stream, payload) = (read(stream)?, read(payload)?);
    let rom = stick_in_rom()?;
    println!("stick in its boot ROM: {}", rom.display());
    Usb::open(&rom)?.send(&stream)?;
    let start = Instant::now();
    let ours = usb::wait_for(OURS, Duration::from_secs(15))?;
    println!("our firmware answers as 1209:0001 after {:.1} s: {}", start.elapsed().as_secs_f64(), ours.display());
    std::thread::sleep(Duration::from_millis(1500));

    let mut m: Monitor<Box<dyn Link>> = Monitor { link: Box::new(Usb::open(&ours)?) };
    let hello: Vec<u8> = (0..512).map(|i| (i * 7) as u8 | 0x80).collect();
    let result = match m.link.ask(&hello) {
        Ok(back) if back == hello => m.install(&to_words(&payload)).and_then(|()| {
            println!("LEON program loaded and answering\n");
            work(&mut m)
        }),
        Ok(_) => Err("the monitor does not echo what we send".into()),
        Err(e) => Err(e),
    };
    // whatever happened: chip reset, back to the boot ROM
    m.link.reset();
    drop(m);
    match usb::wait_for(ROM, Duration::from_secs(30)) {
        Ok(p) => println!("chip reset, the stick is back in its boot ROM: {}", p.display()),
        Err(e) => println!("AFTER THE RESET: {e}. Unplug the stick and plug it in again."),
    }
    result
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut o = stages::Options { power: args.contains(&"--power-on"), until: 'e' };
    if let Some(i) = args.iter().position(|a| *a == "--until") {
        match args.get(i + 1).and_then(|s| s.chars().next()).filter(|c| ('a'..='e').contains(c)) {
            Some(c) => o.until = c,
            None => return usage(),
        }
    }
    let known = |a: &&str| matches!(*a, "-" | "--power-on" | "--islands-on" | "--until");
    if args.iter().any(|a| a.starts_with('-') && !known(a)) {
        return usage();
    }
    let result = match args[..] {
        ["link", object, base, first, image] => {
            (|| write(image, &link::link(&read(object)?, number(base)?, first)?))()
        }
        ["stream", image, base, stream] => (|| write(stream, &link::boot_stream(&read(image)?, number(base)?)?))(),
        ["run", stream, payload, ..] => connected(stream, payload, |m| stages::run(m, &o)),
        ["lab", stream, payload, ..] => connected(stream, payload, |m| lab::run(m, o.power)),
        ["speed", stream, payload, ..] => connected(stream, payload, |m| speed::run(m, o.power)),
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
        ["socket", path, payload, ..] => {
            println!("EMULATOR ONLY: no stick is used.\n");
            let link = std::os::unix::net::UnixStream::connect(path).map(chip::Remote).map_err(|e| format!("{path}: {e}"));
            link.and_then(|link| {
                let mut m = Monitor { link };
                m.install(&to_words(&read(payload)?))?;
                stages::run(&mut m, &o)
            })
        }
        ["model", ..] => {
            println!("MODEL ONLY: no stick is used. A pass here shows that our programs fit together,\n\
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
            eprintln!("shave12: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: shave12 run STREAM PAYLOAD [--power-on] [--until a..e] | model [--power-on] [--islands-on] [--until a..e] | net .. | trial .. | fuzz .. | speed .. | lab .. | socket .. | link .. | stream ..");
    ExitCode::from(64)
}
