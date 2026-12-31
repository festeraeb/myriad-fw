//! The stick from its boot ROM to our running firmware, and back.

use crate::monitor::{to_words, AnyLink, Link, Monitor};
use crate::usb::{self, Usb, OURS, R, ROM, STOCK};
use crate::{board, leon};
use std::io::Read;
use std::time::{Duration, Instant};

/// Our monitor and our LEON program, running on the stick or in a model of it. The chip is reset when this is dropped.
pub struct Stick {
    pub m: Monitor<AnyLink>,
    /// Switch the SHAVEs off, not only halt them, before the chip is reset, so the next network finds a quiet chip.
    pub power_off: bool,
    /// The LEON program is there and can be called.
    installed: bool,
    say: fn(String),
}

/// Longest file that is read: a network with 512 MB of weights and some more.
const FILE: u64 = 600 << 20;

pub fn read(path: &str) -> R<Vec<u8>> {
    let mut b = vec![];
    let n = std::fs::File::open(path).and_then(|f| f.take(FILE + 1).read_to_end(&mut b)).map_err(|e| format!("{path}: {e}"))?;
    if n as u64 > FILE { Err(format!("{path}: longer than the {} MB of anything that belongs here", FILE >> 20)) } else { Ok(b) }
}

/// `ask` a stick that runs our monitor for a reset until it is `back` in its boot ROM, 15 times in half a minute or a little
/// more. Once is not enough: when a stream was broken off in the middle, the monitor takes the request for the rest of it.
fn until_back<P>(mut ask: impl FnMut() -> R<()>, mut back: impl FnMut(Duration) -> R<P>) -> R<P> {
    let mut asked = Ok(());
    for _ in 0..15 {
        // the stick may be gone by now, on its way back
        asked = ask();
        if let Ok(p) = back(Duration::from_secs(2)) {
            return Ok(p);
        }
    }
    asked?;
    back(Duration::ZERO)
}

/// The stick in its boot ROM. One that runs a firmware already, the stock one or ours, is asked to reset itself first.
fn in_rom(say: fn(String)) -> R<std::path::PathBuf> {
    // stock: reset request of the NCSDK v1 protocol, 64 bytes, command 1 (movidius-rust, src/v1.rs)
    let mut stock_reset = [0; 64];
    stock_reset[0] = 1;
    for (id, reset) in [(STOCK, &stock_reset[..]), (OURS, b"R")] {
        if let Some(p) = usb::find(id).pop() {
            say(format!("stick runs {:04x}:{:04x}, asking it to reset", id.0, id.1));
            if id == OURS {
                // another program that uses it holds it: then this fails at once
                drop(Usb::open(&p)?);
                until_back(|| Usb::open(&p)?.send(reset), |limit| usb::wait_for(ROM, limit))?;
            } else {
                Usb::open(&p)?.send(reset)?;
                usb::wait_for(ROM, Duration::from_secs(30))?;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    usb::find(ROM).pop().ok_or("no Movidius stick on this machine".into())
}

/// A mix-up of files has to show before anything goes to the stick: the boot ROM and the LEON run whatever they are given.
fn firmware(stream: &[u8], payload: &[u8]) -> R<()> {
    if !stream.starts_with(b"MA2x") {
        return Err("the first file is not a boot stream (usbmon.mvcmd)".into());
    }
    // the longest one that leaves its parameters and its stack alone, in both layouts
    if payload.is_empty() || payload.len() % 4 != 0 || payload.len() > 0x5000 || payload.starts_with(b"MA2x") || payload.starts_with(b"\x7FELF") {
        return Err("the second file is not a LEON program (leon.bin)".into());
    }
    Ok(())
}

impl Stick {
    /// `stream` is the monitor as a boot stream, `payload` the LEON program. Progress goes to `say`.
    pub fn boot(stream: &[u8], payload: &[u8], say: fn(String)) -> R<Stick> {
        firmware(stream, payload)?;
        let rom = in_rom(say)?;
        say(format!("stick in its boot ROM: {}", rom.display()));
        Usb::open(&rom)?.send(stream)?;
        let start = Instant::now();
        let ours = usb::wait_for(OURS, Duration::from_secs(15))?;
        say(format!("our firmware answers as 1209:0001 after {:.1} s: {}", start.elapsed().as_secs_f64(), ours.display()));
        std::thread::sleep(Duration::from_millis(1500));
        let mut s = Stick { m: Monitor { link: Box::new(Usb::open(&ours)?) }, power_off: true, installed: false, say };
        s.echo()?;
        s.m.install(&to_words(payload))?;
        s.installed = true;
        say("LEON program loaded and answering\n".into());
        Ok(s)
    }

    /// The names of two files for [`Self::boot`]; or `model` and `-`: a model that answers as our firmware would; or `model`
    /// and a folder: a model that runs the usbmon.bin and leon.bin in it.
    pub fn open(stream: &str, payload: &str, say: fn(String)) -> R<Stick> {
        if stream != "model" {
            return Stick::boot(&read(stream)?, &read(payload)?, say);
        }
        say("MODEL ONLY: no stick is used.\n".into());
        if payload == "-" {
            return Ok(Stick { m: Monitor { link: Box::new(board::Board::new()) }, power_off: true, installed: true, say });
        }
        let mut s = Stick { m: Monitor { link: Box::new(leon::Whole::new(&read(&format!("{payload}/usbmon.bin"))?)?) }, power_off: true, installed: false, say };
        s.m.install(&to_words(&read(&format!("{payload}/leon.bin"))?))?;
        s.installed = true;
        Ok(s)
    }

    /// See [`Monitor::echo`].
    pub fn echo(&mut self) -> R<()> {
        self.m.echo()
    }

    /// Halt the SHAVEs while the monitor still listens, so that the reset for the next network finds a quiet chip. Called once, at
    /// the end; one that does not listen any more is only reset.
    pub fn quiet(&mut self) -> R<()> {
        if !std::mem::take(&mut self.installed) {
            return Ok(());
        }
        self.echo()?;
        let n = self.m.shut_down(self.power_off)?.count_ones();
        if n > 0 {
            (self.say)(format!("{n} SHAVEs halted{}", if self.power_off { " and switched off" } else { "" }));
        }
        Ok(())
    }

    /// What a model saw that a real chip would have done wrong with our programs.
    pub fn faults(&self) -> R<()> {
        match self.m.link.faults() {
            [] => Ok(()),
            f => Err(f.join("; ")),
        }
    }
}

impl Drop for Stick {
    fn drop(&mut self) {
        if let Err(e) = self.quiet() {
            (self.say)(format!("the SHAVEs were not halted before the reset: {e}"));
        }
        if self.m.link.model() {
            return;
        }
        let mut first = true;
        let ask = || {
            if std::mem::take(&mut first) {
                self.m.link.reset();
                // let go of the device before it leaves the bus
                self.m.link = Box::new(board::Board::new());
                return Ok(());
            }
            usb::find(OURS).pop().map_or(Ok(()), |p| Usb::open(&p)?.send(b"R"))
        };
        (self.say)(match until_back(ask, |limit| usb::wait_for(ROM, limit)) {
            Ok(p) => format!("chip reset, the stick is back in its boot ROM: {}", p.display()),
            Err(e) => format!("AFTER THE RESET: {e}. Unplug the stick and plug it in again."),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A stick that does not listen to the first `lost` requests and is back at once after the next one, or by itself after
    /// `alone` seconds: how many requests it got and how many seconds were waited, or the error.
    fn reset(lost: u32, alone: u64) -> R<(u32, u64)> {
        let (asked, waited) = (Cell::new(0), Cell::new(0));
        let ask = || {
            asked.set(asked.get() + 1);
            // a request that nobody takes ends after some seconds with an error
            if lost > 5 { Err("USB endpoint 0x01: Connection timed out".into()) } else { Ok(()) }
        };
        let back = |limit: Duration| {
            if asked.get() > lost {
                return Ok(());
            }
            waited.set((waited.get() + limit.as_secs()).min(alone));
            if waited.get() >= alone { Ok(()) } else { Err("no 03e7:2150 on the USB bus".into()) }
        };
        until_back(ask, back).map(|()| (asked.get(), waited.get()))
    }

    #[test]
    fn a_stick_left_behind_comes_back() {
        assert_eq!(reset(0, 600), Ok((1, 0)));
        // the first 'R' became the last byte of a stream that a killed program had begun
        let (asked, waited) = reset(1, 600).expect("one lost request, and the stick is given up");
        assert!(asked == 2 && waited <= 5, "{asked} requests, {waited} s");
        // deaf until it resets itself
        assert!(reset(6, 9).is_ok());
        // it never comes back: that is said after half a minute
        assert!(reset(1000, 600).is_err());
    }

    #[test]
    fn mixed_up_files_are_noticed() {
        let (stream, program) = (b"MA2x\xA8 and so on".as_slice(), [1u8; 64].as_slice());
        assert!(firmware(stream, program).is_ok());
        for (a, b) in [(program, stream), (stream, stream), (program, program), (stream, &[]), (stream, &program[..63]), (&[], program), (stream, &[0; 0x5004]), (stream, b"\x7FELF\x01\x01\x01\x00")] {
            assert!(firmware(a, b).is_err());
        }
    }
}
