//! The stick one level deeper than [`crate::board`]: our monitor and our LEON program as built, run instruction by
//! instruction from the start, with a host on a model of the USB controller in front of them and [`Board`] behind.
//! What it finds are mistakes in those two programs. It knows nothing of time, caches or the USB cable.

use crate::board::Board;
use crate::monitor::{request, to_words, Link};
use crate::usb::R;
use shave_ctl::{Bus, CMX, FAR, FAR_BYTES, FAR_STREAM, LEON, SLICES_END};

/// Where the boot ROM puts the monitor and starts it.
const LOADED: u32 = 0x7018_0000;
/// Registers of the USB controller, as in `usb/usbmon.s`.
const USB: u32 = 0x1200_C000;
const EVENT_BUFFER: u32 = USB + 0x400;
const EVENT_COUNT: u32 = USB + 0x40C;
const DCTL: u32 = USB + 0x704;
const DSTS: u32 = USB + 0x70C;
/// First command register; one every 16 bytes, its three parameters in front of it.
const COMMAND: u32 = USB + 0x80C;
/// Physical endpoints: control out and in, bulk out and in.
const EP: [usize; 4] = [0, 1, 2, 3];
/// Kinds of transfers in bits 4 to 9 of a transfer block's last word.
const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const STATUS_IN: u32 = 3;
const STATUS_OUT: u32 = 4;
const DATA: u32 = 5;

/// What a store to the reset register says.
const RESET: &str = "it resets the chip";
/// Register %l5 of the monitor: passes of its main loop since the last sign of life.
const IDLE: u32 = 21;
/// Instructions of a pause.
const PAUSE: u32 = 100_000;

/// SPARC V8 without floating point. Every trap is an error: the monitor's trap table resets the chip.
struct Cpu {
    pc: u32,
    npc: u32,
    g: [u32; 8],
    /// Per window the 8 `out` and the 8 `local` registers; the `in` registers are the `out` ones of the next window.
    w: [[u32; 16]; 8],
    cwp: usize,
    wim: u32,
    y: u32,
    /// Negative, zero, overflow, carry.
    icc: [bool; 4],
    steps: u64,
}

pub struct Whole {
    pub board: Board,
    cpu: Cpu,
    /// Transfer block the controller was given, per endpoint.
    started: [Option<u32>; 4],
    /// Bytes of events the monitor has not taken yet, and where the next one goes.
    pending: u32,
    event_at: u32,
    /// The monitor has started its first transfer.
    listens: bool,
}

impl Cpu {
    fn slot(&mut self, r: u32) -> &mut u32 {
        let (r, w) = (r as usize, self.cwp);
        match r {
            0..=7 => &mut self.g[r],
            8..=23 => &mut self.w[w][r - 8],
            _ => &mut self.w[(w + 1) % 8][r - 24],
        }
    }
    fn get(&mut self, r: u32) -> u32 {
        if r == 0 { 0 } else { *self.slot(r) }
    }
    fn set(&mut self, r: u32, v: u32) {
        if r != 0 {
            *self.slot(r) = v;
        }
    }
    fn condition(&self, c: u32) -> bool {
        let [n, z, v, carry] = self.icc;
        let base = match c & 7 {
            0 => false,
            1 => z,
            2 => z || n != v,
            3 => n != v,
            4 => carry || z,
            5 => carry,
            6 => n,
            _ => v,
        };
        base != (c & 8 != 0)
    }

    /// Arithmetic and logic by the low 4 bits of the operation; the second value: overflow and carry.
    fn compute(&mut self, op: u32, a: u32, b: u32) -> Option<(u32, bool, bool)> {
        let c = self.icc[3] as u32;
        let add = |x: u32| {
            let r = a as u64 + b as u64 + x as u64;
            (r as u32, (!(a ^ b) & (a ^ r as u32)) >> 31 != 0, r >> 32 != 0)
        };
        let sub = |x: u32| {
            let r = a.wrapping_sub(b).wrapping_sub(x);
            (r, ((a ^ b) & (a ^ r)) >> 31 != 0, (b as u64 + x as u64) > a as u64)
        };
        let plain = |r: u32| (r, false, false);
        Some(match op {
            0 => add(0),
            8 => add(c),
            4 => sub(0),
            12 => sub(c),
            1 => plain(a & b),
            2 => plain(a | b),
            3 => plain(a ^ b),
            5 => plain(a & !b),
            6 => plain(a | !b),
            7 => plain(!(a ^ b)),
            10 | 11 => {
                let p = if op == 10 { a as u64 * b as u64 } else { (a as i32 as i64 * b as i32 as i64) as u64 };
                self.y = (p >> 32) as u32;
                plain(p as u32)
            }
            14 if b != 0 => plain((((self.y as u64) << 32 | a as u64) / b as u64).min(u32::MAX as u64) as u32),
            15 if b != 0 => {
                let q = ((self.y as u64) << 32 | a as u64) as i64 / b as i32 as i64;
                plain(q.clamp(i32::MIN as i64, i32::MAX as i64) as u32)
            }
            _ => return None,
        })
    }
}

impl Whole {
    /// The boot ROM has loaded the monitor and jumps to it; a host then finds the device and configures it.
    pub fn new(monitor: &[u8]) -> R<Whole> {
        let mut board = Board::new();
        board.machine.put(LOADED, monitor);
        // clocks: settled and locked; the controller still runs for the boot ROM
        board.wr(0x10F0_0054, 3);
        board.wr(DCTL, 1 << 31);
        // registers hold anything
        let cpu = Cpu { pc: LOADED, npc: LOADED + 4, g: [0xDEAD_BEEF; 8], w: [[0xDEAD_BEEF; 16]; 8], cwp: 0, wim: 2, y: 0, icc: [false; 4], steps: 0 };
        let mut s = Whole { board, cpu, started: [None; 4], pending: 0, event_at: 0, listens: false };
        s.event(1 | 1 << 8)?;
        s.event(1 | 2 << 8)?;
        let device = s.control(&[0x80, 6, 0, 1, 0, 0, 18, 0])?;
        if device.get(8..12) != Some(&[0x09, 0x12, 0x01, 0x00]) {
            return Err(format!("device descriptor {device:02x?}"));
        }
        let strings = s.control(&[0x80, 6, 2, 3, 9, 4, 255, 0])?;
        let all = s.control(&[0x80, 6, 0, 2, 0, 0, 255, 0])?;
        if strings.first() != Some(&(strings.len() as u8)) || all.len() != 32 {
            return Err(format!("descriptors {strings:02x?} {all:02x?}"));
        }
        s.control(&[0, 5, 5, 0, 0, 0, 0, 0])?;
        s.control(&[0, 9, 1, 0, 0, 0, 0, 0])?;
        Ok(s)
    }

    // ---- the host's side of the USB controller

    /// Run until a transfer is started on this endpoint, and take it: transfer block, buffer, bytes.
    fn transfer(&mut self, ep: usize, kind: u32) -> R<(u32, u32, u32)> {
        let end = self.cpu.steps + 3_000_000_000;
        while self.started[ep].is_none() {
            if self.cpu.steps > end {
                return Err(format!("the LEON hangs at {:#010x}", self.cpu.pc));
            }
            let pc = self.cpu.pc;
            self.step().map_err(|e| format!("the LEON at {pc:#010x}: {e}"))?;
        }
        let at = self.started[ep].take().unwrap_or(0);
        let w = to_words(self.board.machine.bytes(at, 16));
        if w[3] & 1 == 0 || w[3] >> 4 & 0x3F != kind || w[1] != 0 {
            return Err(format!("endpoint {ep}: transfer block {w:08x?}, wanted kind {kind}"));
        }
        let n = w[2] & 0xFF_FFFF;
        if w[0] >= FAR && (w[0] - FAR) as u64 + n as u64 <= FAR_BYTES as u64 {
            self.board.touch(w[0], n as usize);
        } else if w[0] < CMX || w[0] as u64 + n as u64 > CMX as u64 + 0x20_0000 {
            return Err(format!("endpoint {ep}: {n} bytes at {:#010x}", w[0]));
        }
        Ok((at, w[0], n))
    }

    /// The controller is done with a transfer block; `left` bytes of the buffer were not used.
    fn done(&mut self, block: u32, left: u32) {
        let last = to_words(self.board.machine.bytes(block + 12, 4))[0] & !1;
        self.board.machine.put(block + 8, &left.to_le_bytes());
        self.board.machine.put(block + 12, &last.to_le_bytes());
    }

    /// The host sends one transfer.
    fn send(&mut self, ep: usize, kind: u32, data: &[u8]) -> R<()> {
        let (block, buffer, room) = self.transfer(ep, kind)?;
        if data.len() > room as usize || (ep == EP[2] && room % 512 != 0) {
            return Err(format!("endpoint {ep}: {} bytes for a buffer of {room}", data.len()));
        }
        self.board.machine.put(buffer, data);
        self.done(block, room - data.len() as u32);
        Ok(())
    }

    /// The host reads one transfer.
    fn receive(&mut self, ep: usize, kind: u32) -> R<Vec<u8>> {
        let (block, buffer, n) = self.transfer(ep, kind)?;
        let data = self.board.machine.bytes(buffer, n as usize).to_vec();
        self.done(block, 0);
        Ok(data)
    }

    fn event(&mut self, e: u32) -> R<()> {
        // the first one has to wait until the monitor listens
        while self.board.rd(DCTL) >> 31 == 0 || self.started[0].is_none() && !self.listens {
            self.step().map_err(|e| format!("the LEON at {:#010x}: {e}", self.cpu.pc))?;
        }
        self.listens = true;
        let at = self.board.rd(EVENT_BUFFER) + self.event_at;
        self.board.machine.put(at, &e.to_le_bytes());
        self.event_at = (self.event_at + 4) & 0xFFF;
        self.pending += 4;
        Ok(())
    }

    /// A control transfer without data to the device: the answer, if one is asked for.
    fn control(&mut self, request: &[u8; 8]) -> R<Vec<u8>> {
        let complete = |ep: usize| (ep as u32) << 1 | 1 << 6;
        let status_wanted = |ep: usize| (ep as u32) << 1 | 3 << 6 | 2 << 12;
        self.send(EP[0], SETUP, request)?;
        self.event(complete(0))?;
        if request[0] & 0x80 == 0 {
            // the host asks for the status, which the monitor sends as an empty answer
            while self.pending > 0 {
                self.step()?;
            }
            self.event(status_wanted(1))?;
            self.receive(EP[1], STATUS_IN)?;
            return Ok(vec![]);
        }
        let data = self.receive(EP[1], DATA)?;
        self.event(status_wanted(0))?;
        self.send(EP[0], STATUS_OUT, &[])?;
        self.event(complete(0))?;
        Ok(data)
    }

    /// What no other check here tries: many events, pauses, an empty packet, requests for memory the monitor does not give or
    /// take, and everything after which the stick has to come back by itself (`tools/build.sh` runs this with every image).
    pub fn manners(monitor: &[u8]) -> R<()> {
        whole_constants(&to_words(monitor))?;
        let mut s = Whole::new(monitor)?;
        let polls = s.requests()?;
        // no end for a host that says something every 5 seconds, even if every instruction took only one cycle at 600 MHz
        s.cpu.set(IDLE, (7.0 * 600e6 / (PAUSE as f64 / polls as f64)) as u32);
        (0..1000).try_for_each(|_| s.step())?;
        s.echoes().map_err(|e| format!("after 7 seconds without a request: {e}"))?;
        s.cpu.set(IDLE, u32::MAX - 1);
        s.leaves("nobody asks for anything")?;

        let mut s = Whole::new(monitor)?;
        s.event(1 | 1 << 8)?;
        s.leaves("the host resets the port of the configured device")?;

        // a program is killed after 3 of 20 packets: the monitor takes the next request for the rest of its stream
        let mut s = Whole::new(monitor)?;
        s.send(EP[2], NORMAL, &request(b'S', &[CMX, 20 * 512]))?;
        s.send(EP[2], NORMAL, &[&[7; 3 * 512][..], b"R"].concat())?;
        s.send(EP[2], NORMAL, b"R")?;
        s.leaves("it is asked twice in the middle of a stream")
    }

    fn leaves(&mut self, when: &str) -> R<()> {
        match (0..100_000).find_map(|_| self.step().err()) {
            Some(e) if e == RESET => Ok(()),
            e => Err(format!("the stick does not come back when {when}: {}", e.unwrap_or("the monitor goes on".into()))),
        }
    }

    /// Requests of all kinds. How often the monitor looks for one in a pause.
    fn requests(&mut self) -> R<u32> {
        // more events than there is room for before the ring begins again
        for _ in 0..500 {
            self.control(&[0x80, 0, 0, 0, 0, 0, 2, 0])?;
        }
        let idle = [0; 3].map(|_| {
            (0..PAUSE).try_for_each(|_| self.step())?;
            let passes = self.cpu.get(IDLE);
            self.echoes().map(|()| passes)
        });
        let [_, a, b] = idle.map(|n| n.unwrap_or(0));
        if a < 1000 || b > a + a / 2 {
            return Err(format!("requests do not reset the idle counter: {a}, then {b}"));
        }
        self.send(EP[2], NORMAL, &[])?;
        self.echoes()?;
        let end = CMX + 0x20_0000;
        let refused = [
            (b'G', end, 4), (b'G', end - 4, 8), (b'G', CMX + 4, 0x20_0000), (b'G', CMX - 4, 4), (b'G', FAR - 4, 4), (b'G', CMX, 0),
            (b'S', LEON, 512), (b'S', LEON - 512, 513), (b'S', CMX - 512, 512), (b'S', CMX, 0), (b'S', CMX, u32::MAX), (b'S', CMX, 0x20_0000),
        ];
        let far = self.ask(&request(b'G', &[FAR, 8]))?.len() == 8;
        let far_end = FAR + FAR_BYTES;
        let refused_far = [
            (b'G', far_end, 4), (b'G', far_end - 4, 8), (b'G', FAR, 0), (b'G', FAR, FAR_STREAM + 1), (b'G', u32::MAX, 4),
            (b'S', far_end, 512), (b'S', far_end - 512, 513), (b'S', FAR, 0), (b'S', FAR, FAR_STREAM + 1), (b'S', FAR, u32::MAX), (b'S', FAR - 512, 512),
        ];
        if far {
            // it is told apart from an address in the slices, and arrives where it should
            let data: Vec<u8> = (0..1536u32).map(|k| (k * 31 >> 3) as u8).collect();
            for (at, n) in [(FAR, 512), (FAR + 0x12_3450, 1001), (FAR + 0x40_0000, 1536)] {
                let got = self.ask_with(&request(b'S', &[at, n as u32]), &data[..n])?;
                if got != (n as u32).to_le_bytes() || self.ask_for(&request(b'G', &[at, n as u32]), n)? != data[..n] {
                    return Err(format!("{n} bytes to {at:#010x} and back: {got:02x?}"));
                }
            }
            if self.board.rd(0x30F1_003C) != u32::MAX || self.board.rd(0x30F1_0040) != u32::MAX {
                return Err("the clocks on the way to the memory outside the slices are off".into());
            }
        }
        for (op, at, n) in refused.into_iter().chain(refused_far) {
            if self.ask(&request(op, &[at, n]))? != 0xBAD0_BAD0u32.to_le_bytes() {
                return Err(format!("the monitor does not refuse {} {at:#010x} {n:#x}", op as char));
            }
        }
        for (at, n) in [(end - 4, 4), (CMX, 0x20_0000)] {
            self.ask_for(&request(b'G', &[at, n as u32]), n)?;
        }
        self.echoes().map(|()| a)
    }

    fn echoes(&mut self) -> R<()> {
        let hello = [0xF1; 64];
        if self.ask(&hello)? == hello { Ok(()) } else { Err("no echo".into()) }
    }

    // ---- the LEON's side

    fn load(&mut self, a: u32, size: u32) -> R<u32> {
        if a % size != 0 {
            return Err(format!("trap: load of {size} bytes from {a:#010x}"));
        }
        if a >= CMX {
            if a - CMX > 0x20_0000 - size {
                return Err(format!("trap: load from {a:#010x}"));
            }
            if a < SLICES_END {
                self.board.finish();
            }
            return Ok(self.board.machine.bytes(a, size as usize).iter().rev().fold(0, |v, &b| v << 8 | b as u32));
        }
        match a {
            _ if size != 4 => Err(format!("load of {size} bytes from the register {a:#010x}")),
            DSTS => Ok(if self.board.rd(DCTL) >> 31 == 0 { 1 << 22 } else { 0 }),
            EVENT_COUNT => Ok(self.pending),
            _ => Ok(self.board.rd(a)),
        }
    }

    fn store(&mut self, a: u32, size: u32, v: u32) -> R<()> {
        if a % size != 0 {
            return Err(format!("trap: store of {size} bytes to {a:#010x}"));
        }
        if a >= CMX {
            if a - CMX > 0x20_0000 - size {
                return Err(format!("trap: store to {a:#010x}"));
            }
            self.board.machine.put(a, &v.to_le_bytes()[..size as usize]);
            return Ok(());
        }
        let v = match a {
            _ if size != 4 => return Err(format!("store of {size} bytes to the register {a:#010x}")),
            0x10F0_0020 => return Err(RESET.into()),
            // the reset of the controller and its commands are done at once
            DCTL => v & !(1 << 30),
            EVENT_COUNT => {
                self.pending = self.pending.checked_sub(v).ok_or("more events taken than there are")?;
                return Ok(());
            }
            _ if a >= COMMAND && (a - COMMAND) % 16 == 0 && a - COMMAND < 64 && v & 0x400 != 0 => {
                let ep = (a - COMMAND) as usize / 16;
                if v & 15 == 6 {
                    let block = self.board.rd(a - 8);
                    if self.started[ep].replace(block).is_some() {
                        return Err(format!("a second transfer on endpoint {ep}"));
                    }
                }
                v & !0x400
            }
            _ => v,
        };
        self.board.wr(a, v);
        Ok(())
    }

    fn step(&mut self) -> R<()> {
        let w = self.load(self.cpu.pc, 4)?;
        self.cpu.steps += 1;
        let (pc, npc) = (self.cpu.pc, self.cpu.npc);
        let (rd, op3) = (w >> 25 & 31, w >> 19 & 63);
        let mut after = npc.wrapping_add(4);
        let unknown = || Err(format!("instruction {w:#010x}"));
        match (w >> 30, w >> 22 & 7) {
            (1, _) => {
                self.cpu.set(15, pc);
                after = pc.wrapping_add(w << 2);
            }
            (0, 4) => self.cpu.set(rd, w << 10),
            (0, 2) => {
                let (c, annul) = (rd & 15, w >> 29 & 1 == 1);
                let to = pc.wrapping_add(((w << 10) as i32 >> 8) as u32);
                if self.cpu.condition(c) {
                    after = to;
                    if annul && c == 8 {
                        (self.cpu.pc, self.cpu.npc) = (to, to.wrapping_add(4));
                        return Ok(());
                    }
                } else if annul {
                    (self.cpu.pc, self.cpu.npc) = (npc.wrapping_add(4), npc.wrapping_add(8));
                    return Ok(());
                }
            }
            (0, _) => return unknown(),
            (kind, _) => {
                let a = self.cpu.get(w >> 14 & 31);
                let b = if w >> 13 & 1 == 1 { ((w << 19) as i32 >> 19) as u32 } else { self.cpu.get(w & 31) };
                let sum = a.wrapping_add(b);
                if kind == 3 {
                    self.memory(op3, rd, sum, w)?;
                } else {
                    match op3 {
                        0x00..=0x1F => {
                            let Some((r, v, c)) = self.cpu.compute(op3 & 15, a, b) else { return unknown() };
                            if op3 & 16 != 0 {
                                self.cpu.icc = [r >> 31 != 0, r == 0, v, c];
                            }
                            self.cpu.set(rd, r);
                        }
                        0x25 => self.cpu.set(rd, a << (b & 31)),
                        0x26 => self.cpu.set(rd, a >> (b & 31)),
                        0x27 => self.cpu.set(rd, (a as i32 >> (b & 31)) as u32),
                        0x28 => {
                            let y = self.cpu.y;
                            self.cpu.set(rd, y);
                        }
                        0x29 => self.cpu.set(rd, 0xF300_00C0 | self.cpu.cwp as u32),
                        0x2A => self.cpu.set(rd, self.cpu.wim),
                        0x30 => self.cpu.y = a ^ b,
                        // state (the window stays) and trap table
                        0x31 if (a ^ b) & 7 == self.cpu.cwp as u32 => {}
                        0x32 => self.cpu.wim = (a ^ b) & 0xFF,
                        0x33 => {}
                        0x38 => {
                            if sum & 3 != 0 {
                                return Err(format!("trap: jump to {sum:#010x}"));
                            }
                            self.cpu.set(rd, pc);
                            after = sum;
                        }
                        0x3C | 0x3D => {
                            let to = (self.cpu.cwp + if op3 == 0x3C { 7 } else { 1 }) % 8;
                            if self.cpu.wim >> to & 1 == 1 {
                                return Err("trap: out of register windows".into());
                            }
                            self.cpu.cwp = to;
                            self.cpu.set(rd, sum);
                        }
                        _ => return unknown(),
                    }
                }
            }
        }
        (self.cpu.pc, self.cpu.npc) = (npc, after);
        Ok(())
    }

    fn memory(&mut self, op3: u32, rd: u32, a: u32, w: u32) -> R<()> {
        match op3 {
            0 | 1 | 2 | 9 | 10 => {
                let size = [4, 1, 2][(op3 & 3) as usize];
                let v = self.load(a, size)?;
                let up = 32 - 8 * size;
                self.cpu.set(rd, if op3 & 8 != 0 { ((v << up) as i32 >> up) as u32 } else { v });
            }
            4 | 5 | 6 => {
                let v = self.cpu.get(rd);
                self.store(a, [4, 1, 2][(op3 & 3) as usize], v)?;
            }
            3 | 7 if a % 8 != 0 || rd & 1 == 1 => return Err(format!("trap: double word at {a:#010x}")),
            3 => {
                for k in 0..2 {
                    let v = self.load(a + 4 * k, 4)?;
                    self.cpu.set(rd + k, v);
                }
            }
            7 => {
                for k in 0..2 {
                    let v = self.cpu.get(rd + k);
                    self.store(a + 4 * k, 4, v)?;
                }
            }
            // cache control
            0x14 if (w >> 5 & 0xFF, a) == (2, 0) => {}
            _ => return Err(format!("instruction {w:#010x}")),
        }
        Ok(())
    }
}

impl Link for Whole {
    fn ask(&mut self, request: &[u8]) -> R<Vec<u8>> {
        self.send(EP[2], NORMAL, request)?;
        self.receive(EP[3], NORMAL)
    }
    fn ask_with(&mut self, request: &[u8], data: &[u8]) -> R<Vec<u8>> {
        self.send(EP[2], NORMAL, request)?;
        self.send(EP[2], NORMAL, data)?;
        self.receive(EP[3], NORMAL)
    }
    fn ask_for(&mut self, request: &[u8], n: usize) -> R<Vec<u8>> {
        let b = self.ask(request)?;
        if b.len() == n { Ok(b) } else { Err(format!("{} bytes instead of {n}", b.len())) }
    }
    fn model(&self) -> bool {
        true
    }
    fn faults(&self) -> &[String] {
        &self.board.faults
    }
}

/// `set` with a number that takes two instructions, in the delay slot of a call: only the first half would get there in time.
fn whole_constants(code: &[u32]) -> R<()> {
    for (k, w) in code.windows(3).enumerate() {
        let (call, sethi) = (w[0] >> 30 == 1, w[1] >> 30 == 0 && w[1] >> 22 & 7 == 4);
        let or = w[2] >> 30 == 2 && w[2] >> 19 & 63 == 2 && w[2] >> 13 & 1 == 1;
        let r = w[1] >> 25 & 31;
        if call && sethi && or && (w[2] >> 25 & 31, w[2] >> 14 & 31) == (r, r) {
            return Err(format!("the call at {:#x} gets {:#x} instead of {:#x}", 4 * k, w[1] << 10, w[1] << 10 | w[2] & 0xFFF));
        }
    }
    Ok(())
}
