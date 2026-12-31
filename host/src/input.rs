//! Pictures and lines that come when they come: read beside the work with the stick, which must not be left in silence.

use crate::monitor::{Link, Monitor};
use crate::usb::R;
use std::io::{BufRead, ErrorKind, Read};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::Duration;

/// Longest line of text that is read: all memory of the chip in hex, twice.
const LINE: u64 = 8 << 20;

/// What a function gives, call after call, one ahead of its use.
pub struct Ahead<T>(Receiver<T>);

impl<T: Send + 'static> Ahead<T> {
    pub fn new(mut read: impl FnMut() -> T + Send + 'static) -> Ahead<T> {
        let (give, take) = sync_channel(0);
        std::thread::spawn(move || while give.send(read()).is_ok() {});
        Ahead(take)
    }

    /// The next one, however long it takes: a stick that hears nothing for some seconds resets itself.
    pub fn next<L: Link>(&self, m: &mut Monitor<L>) -> R<T> {
        loop {
            match self.0.recv_timeout(Duration::from_secs(2)) {
                Ok(x) => return Ok(x),
                Err(RecvTimeoutError::Timeout) => m.echo()?,
                Err(RecvTimeoutError::Disconnected) => return Err("reading the input broke off".into()),
            }
        }
    }
}

/// Standard input. "Nothing there yet" is no error: the program at the other end may have set the pipe up like that.
pub struct Stdin;

impl Read for Stdin {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        loop {
            match std::io::stdin().read(to) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(2)),
                r => return r,
            }
        }
    }
}

/// The next line without its end, or nothing after the last.
pub fn line(from: &mut impl BufRead) -> R<Option<String>> {
    let mut t = vec![];
    from.take(LINE + 1).read_until(b'\n', &mut t).map_err(|e| e.to_string())?;
    if t.is_empty() {
        return Ok(None);
    }
    if t.len() as u64 > LINE {
        return Err(format!("a line of more than {LINE} characters"));
    }
    if t.last() == Some(&b'\n') {
        t.pop();
        if t.last() == Some(&b'\r') {
            t.pop();
        }
    }
    String::from_utf8(t).map(Some).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        let mut from = &b"p 70000000 1\r\n\nlast"[..];
        let all: Vec<String> = std::iter::from_fn(|| line(&mut from).unwrap()).collect();
        assert_eq!(all, ["p 70000000 1", "", "last"]);
        assert!(line(&mut &b"\xff\n"[..]).is_err());
        assert!(line(&mut std::io::BufReader::new(std::io::repeat(b'a'))).is_err(), "a line without end");
    }
}
