//! A stand-in for the stick, to compare the two host tools byte for byte when no stick is free, and to see what they do
//! when something goes wrong. It is preloaded into the tool, answers the USB calls from a model in the Rust tree and shows
//! the tool a folder of our own in place of the USB part of /sys and /dev.
//! It behaves as we believe the stick does: a pass here says nothing about the real one.
//!
//!   STANDIN=FOLDER             a folder for its files (needed); the traffic goes to FOLDER/log, in the format of usblog.c
//!   STANDIN_NETS=1             the model is host/src/board.rs, which runs whole networks; what a real chip would have done
//!                              wrong with our programs goes to FOLDER/faults. Otherwise it is host/src/chip.rs: faster, it
//!                              can have defects, and it knows no networks
//!   STANDIN_START=rom|stock|ours     what runs on the stick at the start (rom)
//!   STANDIN_DEFECT=KIND[:N]    dead-island:N, other-store, bad-word:N, hangs:N (see chip.rs)
//!   STANDIN_SILENT=N           the stick stops answering after N requests, until its reset
//!   STANDIN_DEAD=1             the reset does not bring it back either
//!   STANDIN_DEAF=N             it does not listen to the first N requests for a reset
//!   STANDIN_ERROR=K:ERRNO      transfer K (0: the first piece of the boot stream) fails with this error number
//!   STANDIN_SPOIL=N:SEED       about one reply in N comes back wrong: one bit, all of it, or cut short
//!   STANDIN_REPLAY=LOG         answers come from the log of an earlier run, so the time left is that of the tool
//!   STANDIN_NONBLOCK=1         standard input answers "nothing there yet" in place of waiting
//!   STANDIN_TIMES=FILE         begin and end of every transfer in nanoseconds, endpoint, bytes

// open, open64 and openat take their last argument as `...`, which stable Rust cannot define; on x86-64 it comes in the
// same register as a plain third (fourth) argument
#![allow(invalid_runtime_symbol_definitions)]

use shave12::board::Board;
use shave12::chip::{Chip, Defect};
use shave12::monitor::{to_words, Link};
use shave12::usb::{Id, OURS, ROM, STOCK};
use shave_ctl::{next_random, Bus, OP_RUN};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_long, c_ulong, c_void, CStr, CString};
use std::fs::{self, File};
use std::io::Write;
use std::sync::Mutex;
use std::time::Instant;

enum Model {
    Parts(Chip),
    Nets(Box<Board>),
}

/// A request with data behind it: what has come so far.
struct Coming {
    request: Vec<u8>,
    data: Vec<u8>,
}

struct Stick {
    folder: String,
    log: File,
    runs: Id,
    device: u32,
    /// What the boot ROM has got so far.
    stream: Vec<u8>,
    model: Model,
    coming: Option<Coming>,
    /// What the host has not fetched yet: whole replies, or in a replay the transfers of the earlier run.
    replies: VecDeque<Vec<u8>>,
    replay: bool,
    asked: usize,
    /// Requests for a reset that still get lost.
    deaf: usize,
    transfers: u32,
    /// Random number that decides what to spoil.
    noise: u32,
    times: Option<File>,
    start: Instant,
}

/// What the stick answered in an earlier run.
fn read_log(path: &str) -> VecDeque<Vec<u8>> {
    let d = fs::read(path).expect(path);
    let (mut at, mut out) = (0, VecDeque::new());
    while at < d.len() {
        let end = at + 5 + u32::from_le_bytes([d[at + 1], d[at + 2], d[at + 3], d[at + 4]]) as usize;
        if d[at] == b'R' {
            out.push_back(d[at + 5..end].to_vec());
        }
        at = end;
    }
    out
}

static STICK: Mutex<Option<Stick>> = Mutex::new(None);

extern "C" {
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
}

/// STANDIN_NONBLOCK=1: standard input does not wait, as if another program had set it up like that.
extern "C" fn at_start() {
    if std::env::var_os("STANDIN_NONBLOCK").is_some() {
        unsafe { fcntl(0, 4, fcntl(0, 3) | 0o4000) };
    }
}

#[used]
#[link_section = ".init_array"]
static AT_START: extern "C" fn() = at_start;

fn knob(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// A knob with two numbers, A:B.
fn pair(name: &str) -> Option<(u32, u32)> {
    let text = knob(name)?;
    let (a, b) = text.split_once(':').expect(name);
    Some((a.parse().expect(name), b.parse().expect(name)))
}

fn new_model() -> Model {
    if knob("STANDIN_NETS").is_some() {
        return Model::Nets(Box::new(Board::new()));
    }
    let text = knob("STANDIN_DEFECT").unwrap_or_default();
    let (kind, n) = text.split_once(':').unwrap_or((&text, "0"));
    let n = n.parse().expect("STANDIN_DEFECT=KIND:N");
    let defect = match kind {
        "dead-island" => Defect::DeadIsland(n),
        "other-store" => Defect::OtherStore,
        "bad-word" => Defect::BadWord(n),
        "hangs" => Defect::Hangs(n),
        _ => Defect::None,
    };
    Model::Parts(Chip::new(false, defect))
}

impl Model {
    /// The answer to a request without data behind it.
    fn answer(&mut self, q: &[u8]) -> Vec<u8> {
        if !b"PLCDWG".contains(&q[0]) {
            return q.to_vec();
        }
        let (mut q, w) = (q.to_vec(), to_words(q));
        let reply = match self {
            Model::Nets(b) if q[0] == b'G' => b.ask_for(&q, w[2] as usize),
            Model::Nets(b) => b.ask(&q),
            Model::Parts(c) if q[0] == b'W' => {
                c.wr(w[1], w[2]);
                Ok(q[8..12].to_vec())
            }
            Model::Parts(c) => {
                // more rounds of the same jobs change nothing; two are enough here
                if q[0] == b'C' && w[2] == OP_RUN && w[3] > 2 {
                    q[12..16].copy_from_slice(&2u32.to_le_bytes());
                }
                c.ask(&q)
            }
        };
        reply.unwrap_or(REFUSED.to_vec())
    }

    /// The answer to a request with data behind it. The real monitor refuses before the data comes; no tool should ever see
    /// that, both look at the addresses first.
    fn take(&mut self, q: &[u8], data: &[u8]) -> Vec<u8> {
        match self {
            Model::Nets(b) => b.ask_with(q, data).unwrap(),
            Model::Parts(_) => REFUSED.to_vec(),
        }
    }
}

const REFUSED: [u8; 4] = 0xBAD0_BAD0u32.to_le_bytes();

impl Stick {
    fn new() -> Stick {
        let folder = knob("STANDIN").expect("STANDIN=FOLDER");
        let runs = match knob("STANDIN_START").as_deref() {
            Some("stock") => STOCK,
            Some("ours") => OURS,
            _ => ROM,
        };
        fs::create_dir_all(format!("{folder}/devices/1-10")).unwrap();
        fs::create_dir_all(format!("{folder}/dev/001")).unwrap();
        let replay = knob("STANDIN_REPLAY");
        let mut s = Stick {
            log: File::create(format!("{folder}/log")).unwrap(),
            folder,
            runs,
            device: 6,
            stream: vec![],
            model: new_model(),
            coming: None,
            replies: replay.as_deref().map_or(VecDeque::new(), read_log),
            replay: replay.is_some(),
            asked: 0,
            deaf: knob("STANDIN_DEAF").map_or(0, |n| n.parse().expect("STANDIN_DEAF=N")),
            transfers: 0,
            noise: pair("STANDIN_SPOIL").map_or(1, |(_, seed)| seed),
            times: knob("STANDIN_TIMES").map(|f| File::create(f).unwrap()),
            start: Instant::now(),
        };
        s.appear(Some(runs));
        s
    }

    /// The stick comes back on the bus with this id, or not at all.
    fn appear(&mut self, id: Option<Id>) {
        let (devices, node) = (format!("{}/devices/1-10", self.folder), format!("{}/dev/001", self.folder));
        let _ = fs::remove_file(format!("{node}/{:03}", self.device));
        self.device += 1;
        let (vendor, product) = id.unwrap_or((0, 0));
        self.runs = (vendor, product);
        fs::write(format!("{devices}/idVendor"), format!("{vendor:04x}\n")).unwrap();
        fs::write(format!("{devices}/idProduct"), format!("{product:04x}\n")).unwrap();
        fs::write(format!("{devices}/busnum"), "1\n").unwrap();
        fs::write(format!("{devices}/devnum"), format!("{}\n", self.device)).unwrap();
        fs::write(format!("{node}/{:03}", self.device), "").unwrap();
    }

    fn reset(&mut self) {
        if let Model::Nets(b) = &self.model {
            fs::write(format!("{}/faults", self.folder), b.faults.join("\n")).unwrap();
        }
        self.model = new_model();
        self.stream.clear();
        self.coming = None;
        self.replies.clear();
        self.asked = 0;
        self.appear(if knob("STANDIN_DEAD").is_some() { None } else { Some(ROM) });
    }

    /// One transfer from the host.
    fn sent(&mut self, data: &[u8]) {
        if self.runs == ROM {
            self.stream.extend(data);
            if whole_stream(&self.stream) {
                self.appear(Some(OURS));
            }
            return;
        }
        if let Some(mut c) = self.coming.take() {
            c.data.extend(data);
            return self.collect(c);
        }
        if data == b"R" && self.deaf > 0 {
            self.deaf -= 1;
            return;
        }
        if self.runs == STOCK || data == b"R" {
            return self.reset();
        }
        self.asked += 1;
        if knob("STANDIN_SILENT").is_some_and(|n| self.asked > n.parse().expect("STANDIN_SILENT=N")) {
            return;
        }
        if data.len() == 12 && data.starts_with(b"S\0\0\0") {
            return self.collect(Coming { request: data.to_vec(), data: vec![] });
        }
        if !self.replay {
            let reply = self.model.answer(data);
            self.reply(reply);
        }
    }

    /// Goes on when all the data of a request is there.
    fn collect(&mut self, c: Coming) {
        if c.data.len() < to_words(&c.request)[2] as usize {
            self.coming = Some(c);
        } else if !self.replay {
            let reply = self.model.take(&c.request, &c.data);
            self.reply(reply);
        }
    }

    fn reply(&mut self, mut reply: Vec<u8>) {
        self.spoil(&mut reply);
        self.replies.push_back(reply);
    }

    /// One transfer to the host; a long reply takes several.
    fn fetched(&mut self, into: &mut [u8]) -> c_long {
        let Some(mut r) = self.replies.pop_front() else { return -(ETIMEDOUT as c_long) };
        let n = r.len().min(into.len());
        into[..n].copy_from_slice(&r[..n]);
        if n < r.len() {
            self.replies.push_front(r.split_off(n));
        }
        self.write_log(b'R', &into[..n]);
        n as c_long
    }

    /// The error number of this transfer, if it has to fail.
    fn error(&mut self) -> Option<c_long> {
        self.transfers += 1;
        pair("STANDIN_ERROR").filter(|&(k, _)| k + 1 == self.transfers).map(|(_, e)| e as c_long)
    }

    fn spoil(&mut self, reply: &mut Vec<u8>) {
        let Some((every, _)) = pair("STANDIN_SPOIL") else { return };
        self.noise = next_random(self.noise);
        if reply.is_empty() || !self.noise.is_multiple_of(every) {
            return;
        }
        let r = next_random(self.noise) as usize;
        let k = r / 4 % reply.len();
        match r % 4 {
            0 => reply.truncate(k),
            1 => reply.fill(0xFF),
            _ => reply[k] ^= 1 << (r / 64 % 8),
        }
    }

    fn write_log(&mut self, kind: u8, data: &[u8]) {
        self.log.write_all(&[kind]).unwrap();
        self.log.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        self.log.write_all(data).unwrap();
    }

    fn bulk(&mut self, ep: u32, data: &mut [u8]) -> c_long {
        if self.runs == (0, 0) {
            return -(ENODEV as c_long);
        }
        if let Some(e) = self.error() {
            return -e;
        }
        if ep != 0x01 {
            return self.fetched(data);
        }
        self.write_log(b'S', data);
        self.sent(data);
        data.len() as c_long
    }
}

/// The boot ROM reads record after record; the last one, 0xA4 and five bytes, starts the program.
fn whole_stream(s: &[u8]) -> bool {
    let mut at = 4;
    loop {
        let byte = |k: usize| s.get(at + k).map_or(0, |&b| b as usize);
        at += match byte(0) {
            0 if at < s.len() => 1,
            0xA8 => 3 + (byte(1) | byte(2) << 8),
            0x9A => 9,
            0x8A => 7 + 4 * (byte(5) | byte(6) << 8),
            0xA4 => return at + 6 <= s.len(),
            _ => return false,
        };
    }
}

extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn __errno_location() -> *mut c_int;
}
const NEXT: *mut c_void = -1isize as *mut c_void;
const ENODEV: c_int = 19;
const ETIMEDOUT: c_int = 110;

/// The C library's own function of this name.
unsafe fn real<F: Copy>(name: &CStr) -> F {
    let p = dlsym(NEXT, name.as_ptr());
    assert!(!p.is_null());
    std::mem::transmute_copy(&p)
}

/// The path the tool really gets.
unsafe fn shown(path: *const c_char) -> CString {
    let text = CStr::from_ptr(path);
    let Ok(t) = text.to_str() else { return text.into() };
    for (from, to) in [("/sys/bus/usb/devices", "devices"), ("/dev/bus/usb", "dev")] {
        if let Some(rest) = t.strip_prefix(from) {
            let mut stick = STICK.lock().unwrap();
            let folder = &stick.get_or_insert_with(Stick::new).folder;
            return CString::new(format!("{folder}/{to}{rest}")).unwrap();
        }
    }
    text.into()
}

#[no_mangle]
unsafe extern "C" fn open(path: *const c_char, flags: c_int, mode: c_int) -> c_int {
    real::<extern "C" fn(*const c_char, c_int, c_int) -> c_int>(c"open")(shown(path).as_ptr(), flags, mode)
}

#[no_mangle]
unsafe extern "C" fn open64(path: *const c_char, flags: c_int, mode: c_int) -> c_int {
    real::<extern "C" fn(*const c_char, c_int, c_int) -> c_int>(c"open64")(shown(path).as_ptr(), flags, mode)
}

#[no_mangle]
unsafe extern "C" fn openat(dir: c_int, path: *const c_char, flags: c_int, mode: c_int) -> c_int {
    real::<extern "C" fn(c_int, *const c_char, c_int, c_int) -> c_int>(c"openat")(dir, shown(path).as_ptr(), flags, mode)
}

#[no_mangle]
unsafe extern "C" fn opendir(path: *const c_char) -> *mut c_void {
    real::<extern "C" fn(*const c_char) -> *mut c_void>(c"opendir")(shown(path).as_ptr())
}

#[repr(C)]
struct Bulk {
    ep: u32,
    len: u32,
    timeout_ms: u32,
    data: *mut u8,
}

#[no_mangle]
unsafe extern "C" fn ioctl(fd: c_int, request: c_ulong, arg: *mut c_void) -> c_int {
    if request == 0x8004_550F {
        return 0;
    }
    if request != 0xC018_5502 {
        return real::<extern "C" fn(c_int, c_ulong, *mut c_void) -> c_int>(c"ioctl")(fd, request, arg);
    }
    let b = &*arg.cast::<Bulk>();
    let data = std::slice::from_raw_parts_mut(b.data, b.len as usize);
    let mut stick = STICK.lock().unwrap();
    let s = stick.get_or_insert_with(Stick::new);
    let begin = s.start.elapsed().as_nanos();
    let n = s.bulk(b.ep, data);
    if let Some(f) = &mut s.times {
        writeln!(f, "{begin} {} {:#x} {n}", s.start.elapsed().as_nanos(), b.ep).unwrap();
    }
    if n < 0 {
        *__errno_location() = -n as c_int;
        return -1;
    }
    n as c_int
}
