//! SHAVE bring-up for the Myriad 2 (MA2450): power, clock, reset, start, stop.
//!
//! The same code runs on the LEON (`fw/`, with real loads and stores) and on the host against a model chip.
//! It is reached through one entry, [`dispatch`], called by the USB monitor's `C` command.
//!
//! Own code. The register facts come from Dirk Eibach's lab notes and programs (github.com/ZeroMips/aiy-myriad, MIT)
//! and from our own measurements; spec section 16 says which is which.
#![no_std]

/// 32-bit hardware and memory access, and a wait.
pub trait Bus {
    fn rd(&mut self, addr: u32) -> u32;
    fn wr(&mut self, addr: u32, val: u32);
    fn delay_us(&mut self, us: u32);
}

// ---- registers
/// Clock and reset block. +0x08 sets clock bits, +0x28 clears them, +0x10 holds resets (1 = released).
pub const CPR: u32 = 0x10F0_0000;
/// Clock bit of the domain the SHAVEs hang on (called UPA in his notes).
pub const CPR_UPA: u32 = 1 << 15;
/// SHAVE group. +0x48 clock state, +0x50 resets (1 = released), +0x54 sets clocks, +0x58 clears clocks; bit n = SHAVE n.
pub const SCK: u32 = 0x20FC_0000;
/// Bits above the 12 SHAVEs: always written as ones, as in every sequence of his that ran.
pub const SCK_REST: u32 = 0xFFFF_F000;
/// Power islands. +0x20 isolation, +0x24 and +0x28 the two switch-on requests, +0x2C state; bit 3+n = SHAVE n.
pub const PWR: u32 = 0x20EF_0000;

pub const SHAVES: u32 = 12;
pub const CMX: u32 = 0x7000_0000;
pub const CMX_BYTES: u32 = 0x20_0000;
pub const SLICE: u32 = 0x2_0000;
/// The 512 MB outside the slices. They answer only after their start-up (`shave12 withmemory`), and only a monitor built for
/// them (`tools/build.sh .. far`) streams there.
pub const FAR: u32 = 0x8000_0000;
pub const FAR_BYTES: u32 = 0x2000_0000;
/// Most bytes of one stream there: a transfer block counts up to 24 bits, in whole packets.
pub const FAR_STREAM: u32 = 0xFF_FE00;
/// The cache between the SHAVEs and that memory. It holds what they once read, through a reset of the chip too, and does not
/// see what others write. +0x8C: 1 holds it, 0 lets it go on; +0x24: what to do, 2 forgets all; +0x84: bits 0 and 1, not done yet.
pub const CACHE: u32 = 0x20FD_0000;
pub const CACHE_DO: u32 = CACHE + 0x24;
pub const CACHE_BUSY: u32 = CACHE + 0x84;
pub const CACHE_HOLD: u32 = CACHE + 0x8C;
pub const CACHE_FORGET: u32 = 2;
/// End of the slices of the 12 SHAVEs.
pub const SLICES_END: u32 = CMX + SHAVES * SLICE;

/// Offsets in the register block of one SHAVE.
pub mod sreg {
    pub const RESET: u32 = 0x0000;
    pub const WINDOWS: u32 = 0x0020;
    pub const CACHE: u32 = 0x0024;
    pub const CTRL: u32 = 0x1000;
    pub const HALT_REASON: u32 = 0x100C;
    pub const CLEAR_STATUS: u32 = 0x1010;
    pub const PC: u32 = 0x1024;
    pub const RESET2: u32 = 0x1058;
    /// i0; register i(k) is 4*k further on.
    pub const I0: u32 = 0x1180;
    /// v0; register v(k) is 16*k further on.
    pub const V0: u32 = 0x1300;
    pub const ICACHE_CTRL: u32 = 0x6000;
    pub const ICACHE_BUSY: u32 = 0x6010;
    pub const L2_WINDOW: u32 = 0x7000;
}
pub const CTRL_HALT: u32 = 0x804;
pub const CTRL_RUN: u32 = 0x800;
/// Halt reason after BRU.SWIH 0x1f. Other bits of the register may be set too.
pub const HALT_SWIH_1F: u32 = 0x3F000;

pub const fn shave(n: u32) -> u32 {
    0x20F0_0000 + 0x1_0000 * n
}
pub const fn slice(n: u32) -> u32 {
    CMX + SLICE * n
}
pub const fn island(n: u32) -> u32 {
    8 << n
}

// ---- memory of the LEON: the monitor (code, data, trap table) and what it calls. The same numbers are in usb/usbmon.s.
/// Everything from here to the end of the memory belongs to the LEON; what lies below is free for networks. With the
/// feature `top` these are the last 48 KB, without it (as in the first bring-up) the 512 KB above the SHAVEs' slices.
pub const LEON: u32 = if cfg!(feature = "top") { 0x701F_4000 } else { SLICES_END };
/// Window in which the monitor loads and calls.
pub const SCRATCH: (u32, u32) = if cfg!(feature = "top") { (LEON + 0x5000, 0x7020_0000) } else { (0x701E_0000, 0x701F_0000) };
pub const PAYLOAD: u32 = if cfg!(feature = "top") { 0x701F_A000 } else { 0x701E_0000 };
pub const PARAM: u32 = if cfg!(feature = "top") { SCRATCH.0 } else { 0x701E_8000 };
pub const RESULT: u32 = PARAM + if cfg!(feature = "top") { 0x400 } else { 0x800 };
pub const STAGING: u32 = if cfg!(feature = "top") { PARAM + 0x800 } else { 0x701E_A000 };
pub const STAGING_WORDS: u32 = if cfg!(feature = "top") { 512 } else { 2048 };
/// Stack of the LEON program, growing down; it keeps registers of the monitor in the 28 bytes above.
pub const STACK_TOP: u32 = if cfg!(feature = "top") { 0x701F_FF80 } else { 0x701E_F000 };

// ---- operations
pub const OP_HELLO: u32 = 0;
/// arg = SHAVE; PARAM[0] = [`POWER_KEY`] allows the writes to the power controller.
pub const OP_BRING_UP: u32 = 1;
/// PARAM = destination, source, words.
pub const OP_COPY: u32 = 2;
/// PARAM = destination, words, value.
pub const OP_FILL: u32 = 3;
/// PARAM = destination, words, seed: xorshift32 numbers.
pub const OP_GEN: u32 = 4;
/// arg = SHAVE, PARAM = i0..i31.
pub const OP_SET_REGS: u32 = 5;
/// arg = SHAVE, RESULT = i0..i31.
pub const OP_GET_REGS: u32 = 6;
/// arg = rounds, PARAM = jobs, wait limit, one after the other (1) or together (0), then [`JOB_WORDS`] per job.
pub const OP_RUN: u32 = 7;

/// arg = SHAVE, PARAM = offset in its register block, words: copied to RESULT.
pub const OP_GET_BLOCK: u32 = 8;
/// arg = SHAVE, PARAM = offset in its register block, words, then the words.
pub const OP_SET_BLOCK: u32 = 9;
/// Largest block of the two operations above.
pub const BLOCK_WORDS: u32 = 128;
/// arg = number of stops to run through; PARAM = list of records (0: go on behind the last stop), then where `start`,
/// `next` and `stop` of the driver are in the programs of a SHAVE, address of the 12 counters, wait limit, address of a
/// running counter (0: none), and the addresses of the programs of all 12 SHAVEs (each in its own slice). RESULT = stops
/// done, SHAVEs that did not stop (one bit each), then the count at every stop since the start.
pub const OP_NET: u32 = 10;
/// Before the chip is reset for another network: halt all SHAVEs; with PARAM[0] = [`POWER_KEY`] also take their clocks and
/// their power. RESULT = SHAVEs that could be halted, one bit each.
pub const OP_SHUT_DOWN: u32 = 11;
pub const NET_WORDS: u32 = 7 + SHAVES;
pub const NET_HEAD: u32 = 2;
/// Most stops of one call.
pub const NET_STOPS: u32 = 250;

pub const HELLO: u32 = 0x5348_5631;
/// The host passes this only when it was started with --power-on.
pub const POWER_KEY: u32 = 0x504F_5752;

pub const JOB_WORDS: u32 = 7;
/// Job: SHAVE, entry, stop stub, mark address (0 = none), mark value, i18, flags.
pub const JOB_SET_REGS: u32 = 1;
/// RESULT of a run: loops waited, job that failed, then halt reason, pc and i18 per job.
pub const RUN_HEAD: u32 = 2;
pub const RUN_WORDS: u32 = 3;

pub const OK: u32 = 0x600D;
pub const E_OP: u32 = 0xE001;
pub const E_ARG: u32 = 0xE002;
/// Island off or isolated, and no power key: nothing was written.
pub const E_NEEDS_POWER: u32 = 0xE003;
/// The island did not report "on".
pub const E_NO_POWER: u32 = 0xE004;
pub const E_ICACHE: u32 = 0xE005;
/// The register file of the SHAVE does not hold what was written.
pub const E_REGFILE: u32 = 0xE006;
pub const E_TIMEOUT: u32 = 0xE007;
/// The island still reports "on" after it was switched off.
pub const E_STILL_ON: u32 = 0xE008;

const POLLS: u32 = 20_000;
/// His 64 and 400 loop waits ran with the boot ROM's caches off, about 6.3 million loops per second (docs/HISTORY.md, probe B):
/// 10 and 63 us. Ours are twice that, in microseconds, so they do not shrink at 600 MHz with the cache on.
const SETTLE_US: u32 = 20;
const SWITCH_US: u32 = 130;

fn in_slices(addr: u32, words: u32) -> bool {
    addr & 3 == 0 && (CMX..SLICES_END).contains(&addr) && words <= (SLICES_END - addr) / 4
}

/// In the memory that is not the LEON's.
fn is_free(addr: u32, words: u32) -> bool {
    addr & 3 == 0 && (CMX..LEON).contains(&addr) && words <= (LEON - addr) / 4
}

/// Power (only with the key), clock, reset and a register-file check of SHAVE `n`; leaves it halted.
pub fn bring_up(b: &mut impl Bus, n: u32, key: u32) -> u32 {
    if n >= SHAVES {
        return E_ARG;
    }
    let (bit, isl, s) = (1 << n, island(n), shave(n));
    let off = b.rd(PWR + 0x2C) & isl == 0;
    let isolated = b.rd(PWR + 0x20) & isl != 0;
    if (off || isolated) && key != POWER_KEY {
        return E_NEEDS_POWER;
    }
    b.wr(SCK + 0x58, bit);
    b.delay_us(SETTLE_US);
    if off {
        b.wr(CPR + 0x28, CPR_UPA);
        b.delay_us(SETTLE_US);
        let v = b.rd(PWR + 0x28);
        b.wr(PWR + 0x28, v | isl);
        b.delay_us(SWITCH_US);
        let v = b.rd(PWR + 0x24);
        b.wr(PWR + 0x24, v | isl);
        let mut left = POLLS;
        while b.rd(PWR + 0x2C) & isl == 0 {
            if left == 0 {
                return E_NO_POWER;
            }
            left -= 1;
        }
    }
    b.wr(CPR + 0x08, CPR_UPA);
    b.delay_us(SETTLE_US);
    let v = b.rd(CPR + 0x10);
    if v & CPR_UPA == 0 {
        b.wr(CPR + 0x10, v | CPR_UPA);
        b.delay_us(SETTLE_US);
    }
    b.wr(SCK + 0x54, SCK_REST);
    b.delay_us(SETTLE_US);
    // reset pulse of this SHAVE only; the others keep running or stay halted
    let v = b.rd(SCK + 0x50);
    b.wr(SCK + 0x50, v & !bit);
    b.delay_us(SETTLE_US);
    b.wr(SCK + 0x50, 0xFFFF_FFFF);
    b.delay_us(SETTLE_US);
    b.wr(SCK + 0x54, SCK_REST | bit);
    b.delay_us(SETTLE_US);
    if isolated {
        let v = b.rd(PWR + 0x20);
        b.wr(PWR + 0x20, v & !isl);
        b.delay_us(SETTLE_US);
    }

    b.wr(s + sreg::CTRL, CTRL_HALT);
    let mut left = POLLS;
    while b.rd(s + sreg::ICACHE_BUSY) & 1 != 0 {
        if left == 0 {
            return E_ICACHE;
        }
        left -= 1;
    }
    b.wr(s + sreg::RESET, 0xFFFF_FFEA);
    b.wr(s + sreg::RESET2, 0x2AA);
    b.wr(s + sreg::RESET, 0xFFFF_FFD7);
    b.delay_us(SETTLE_US);
    b.wr(s + sreg::CACHE, 0);
    b.wr(s + sreg::L2_WINDOW, 0);
    b.wr(s + sreg::WINDOWS, 0);
    b.wr(s + sreg::ICACHE_CTRL, 0x20);
    b.delay_us(SETTLE_US);
    b.wr(s + sreg::CTRL, CTRL_HALT);
    for v in [0x1234_ABCD, 0x55AA_00FF] {
        b.wr(s + sreg::I0 + 4 * 18, v);
        if b.rd(s + sreg::I0 + 4 * 18) != v {
            return E_REGFILE;
        }
    }
    OK
}

/// Halt every SHAVE that has power, a clock and no reset; the others are left alone, they might not answer the bus at all.
/// With the key each of them then goes through [`bring_up`] backwards. That order is ours: nobody has measured one.
fn shut_down(b: &mut impl Bus, key: u32) -> u32 {
    let (on, isolated) = (b.rd(PWR + 0x2C), b.rd(PWR + 0x20));
    let (clocks, free) = (b.rd(SCK + 0x48), b.rd(SCK + 0x50));
    let group = b.rd(CPR) & b.rd(CPR + 0x10) & CPR_UPA != 0;
    let mut up = 0;
    for n in 0..SHAVES {
        if group && on & !isolated & island(n) != 0 && clocks & free & 1 << n != 0 {
            up |= 1 << n;
            b.wr(shave(n) + sreg::CTRL, CTRL_HALT);
        }
    }
    b.wr(RESULT, up);
    b.delay_us(SETTLE_US);
    for n in (0..SHAVES).filter(|n| up & 1 << n != 0) {
        // what it still fetches has to arrive before its clock goes
        let mut left = POLLS;
        while b.rd(shave(n) + sreg::ICACHE_BUSY) & 1 != 0 {
            if left == 0 {
                return E_ICACHE;
            }
            left -= 1;
        }
    }
    if key != POWER_KEY {
        return OK;
    }
    for n in (0..SHAVES).filter(|n| up & 1 << n != 0) {
        let isl = island(n);
        b.wr(SCK + 0x58, 1 << n);
        b.delay_us(SETTLE_US);
        let v = b.rd(PWR + 0x20);
        b.wr(PWR + 0x20, v | isl);
        b.delay_us(SETTLE_US);
        let v = b.rd(SCK + 0x50);
        b.wr(SCK + 0x50, v & !(1 << n));
        b.delay_us(SETTLE_US);
        for request in [0x24, 0x28] {
            let v = b.rd(PWR + request);
            b.wr(PWR + request, v & !isl);
            b.delay_us(SWITCH_US);
        }
        let mut left = POLLS;
        while b.rd(PWR + 0x2C) & isl != 0 {
            if left == 0 {
                return E_STILL_ON;
            }
            left -= 1;
        }
    }
    OK
}

struct Job {
    s: u32,
    entry: u32,
    stub: u32,
    mark: u32,
    want: u32,
    arg: u32,
    flags: u32,
    stack: u32,
}

fn job(b: &mut impl Bus, k: u32) -> Option<Job> {
    let p = PARAM + 12 + 4 * JOB_WORDS * k;
    let n = b.rd(p);
    let j = Job {
        s: shave(n & 15),
        entry: b.rd(p + 4),
        stub: b.rd(p + 8),
        mark: b.rd(p + 12),
        want: b.rd(p + 16),
        arg: b.rd(p + 20),
        flags: b.rd(p + 24),
        stack: slice(n & 15) + SLICE - 16,
    };
    (n < SHAVES && in_slices(j.entry & !3, 1) && in_slices(j.stub, 4) && (j.mark == 0 || in_slices(j.mark, 1)))
        .then_some(j)
}

fn prepare(b: &mut impl Bus, j: &Job) {
    b.wr(j.s + sreg::CTRL, CTRL_HALT);
    if j.mark != 0 {
        b.wr(j.mark, 0);
    }
    b.wr(j.s + sreg::ICACHE_CTRL, 0x20);
    if j.flags & JOB_SET_REGS != 0 {
        b.wr(j.s + sreg::I0 + 4 * 19, j.stack);
        b.wr(j.s + sreg::I0 + 4 * 30, j.stub);
        b.wr(j.s + sreg::I0 + 4 * 18, j.arg);
    }
    b.wr(j.s + sreg::CLEAR_STATUS, 0xFFFF_FFFF);
    b.wr(j.s + sreg::PC, j.entry);
}

/// Stopped at the stub. The halt reason alone is not enough: right after a start it still shows the previous stop,
/// so the mark in memory and the program counter (set to the entry before the start) count too.
fn stopped(b: &mut impl Bus, j: &Job) -> bool {
    (j.mark == 0 || b.rd(j.mark) == j.want)
        && b.rd(j.s + sreg::PC) & !15 == j.stub
        && b.rd(j.s + sreg::HALT_REASON) & HALT_SWIH_1F == HALT_SWIH_1F
}

fn wait(b: &mut impl Bus, j: &Job, loops: &mut u32, limit: u32) -> bool {
    while !stopped(b, j) {
        if *loops >= limit {
            return false;
        }
        *loops += 1;
    }
    true
}

fn run(b: &mut impl Bus, rounds: u32) -> u32 {
    let (count, limit, serial) = (b.rd(PARAM), b.rd(PARAM + 4), b.rd(PARAM + 8) != 0);
    if count == 0 || count > 2 * SHAVES || rounds == 0 {
        return E_ARG;
    }
    for k in 0..count {
        if job(b, k).is_none() {
            return E_ARG;
        }
    }
    let mut total = 0u32;
    let mut failed = count;
    'rounds: for _ in 0..rounds {
        let mut loops = 0;
        if !serial {
            for k in 0..count {
                if let Some(j) = job(b, k) {
                    prepare(b, &j);
                }
            }
            for k in 0..count {
                let n = b.rd(PARAM + 12 + 4 * JOB_WORDS * k);
                b.wr(shave(n) + sreg::CTRL, CTRL_RUN);
            }
        }
        for k in 0..count {
            if let Some(j) = job(b, k) {
                if serial {
                    prepare(b, &j);
                    b.wr(j.s + sreg::CTRL, CTRL_RUN);
                    loops = 0;
                }
                let before = loops;
                let done = wait(b, &j, &mut loops, limit);
                total = total.wrapping_add(loops - before);
                if !done {
                    failed = k;
                    break 'rounds;
                }
            }
        }
    }
    b.wr(RESULT, total);
    b.wr(RESULT + 4, failed);
    for k in 0..count {
        if let Some(j) = job(b, k) {
            let r = RESULT + 4 * (RUN_HEAD + RUN_WORDS * k);
            for (i, reg) in [sreg::HALT_REASON, sreg::PC, sreg::I0 + 4 * 18].into_iter().enumerate() {
                let v = b.rd(j.s + reg);
                b.wr(r + 4 * i as u32, v);
            }
            b.wr(j.s + sreg::CTRL, CTRL_HALT);
        }
    }
    if failed == count { OK } else { E_TIMEOUT }
}

/// Let all 12 SHAVEs work through a list of records (spec section 19), `stops` times until they all stop.
fn net(b: &mut impl Bus, stops: u32) -> u32 {
    let [list, start, next, stop, flags, limit, timer] = core::array::from_fn(|k| b.rd(PARAM + 4 * k as u32));
    if stops == 0 || stops > NET_STOPS || !is_free(flags, SHAVES) || (list != 0 && !is_free(list, 4)) {
        return E_ARG;
    }
    for n in 0..SHAVES {
        let code = b.rd(PARAM + 28 + 4 * n);
        let known = |at: u32| in_slices(code.wrapping_add(at) & !3, 1);
        if (code | stop) & 15 != 0 || !known(start) || !known(next) || !known(stop) {
            return E_ARG;
        }
    }
    for n in 0..SHAVES {
        let s = shave(n);
        b.wr(s + sreg::CTRL, CTRL_HALT);
        if list != 0 {
            let code = b.rd(PARAM + 28 + 4 * n);
            b.wr(flags + 4 * n, 0);
            b.wr(s + sreg::ICACHE_CTRL, 0x20);
            b.wr(s + sreg::I0 + 4 * 17, 8 * n);
            b.wr(s + sreg::I0 + 4 * 18, list);
            b.wr(s + sreg::I0 + 4 * 30, code.wrapping_add(stop));
        }
    }
    let begin = if timer != 0 { b.rd(timer) } else { 0 };
    let mut count = 0u32;
    for k in 0..stops {
        let first = if k == 0 && list != 0 { start } else { next };
        for n in 0..SHAVES {
            let code = b.rd(PARAM + 28 + 4 * n);
            // one that stopped by itself still has CTRL_RUN there; every start proven on the chip goes from halted to running
            b.wr(shave(n) + sreg::CTRL, CTRL_HALT);
            b.wr(shave(n) + sreg::CLEAR_STATUS, 0xFFFF_FFFF);
            b.wr(shave(n) + sreg::PC, code.wrapping_add(first));
        }
        for n in 0..SHAVES {
            b.wr(shave(n) + sreg::CTRL, CTRL_RUN);
        }
        // one after another: all have to come anyway
        let mut left = limit;
        for n in 0..SHAVES {
            let (s, end) = (shave(n), b.rd(PARAM + 28 + 4 * n).wrapping_add(stop));
            // the reason alone may still be the one of the stop before; the program counter was set since. No code runs into
            // `stop` (it is the first thing in every copy), so a counter that is some packets ahead of the work is not taken for it
            while b.rd(s + sreg::PC) & !15 != end || b.rd(s + sreg::HALT_REASON) & HALT_SWIH_1F != HALT_SWIH_1F {
                if left == 0 {
                    return late(b, k, stop);
                }
                left -= 1;
            }
        }
        count = if timer != 0 { b.rd(timer).wrapping_sub(begin) } else { count.wrapping_add(limit - left) };
        b.wr(RESULT + 4 * (NET_HEAD + k), count);
    }
    b.wr(RESULT, stops);
    b.wr(RESULT + 4, 0);
    OK
}

/// Halt all SHAVEs and say which ones had not stopped.
fn late(b: &mut impl Bus, done: u32, stop: u32) -> u32 {
    let mut open = 0;
    for n in 0..SHAVES {
        if b.rd(shave(n) + sreg::PC) & !15 != b.rd(PARAM + 28 + 4 * n).wrapping_add(stop) {
            open |= 1 << n;
        }
        b.wr(shave(n) + sreg::CTRL, CTRL_HALT);
    }
    b.wr(RESULT, done);
    b.wr(RESULT + 4, open);
    E_TIMEOUT
}

/// Next number of the test data (xorshift32; never 0 for a seed that is not 0).
pub const fn next_random(mut x: u32) -> u32 {
    x ^= x << 13;
    x ^= x >> 17;
    x ^ (x << 5)
}

/// The one entry of the LEON program.
pub fn dispatch(b: &mut impl Bus, op: u32, arg: u32) -> u32 {
    match op {
        OP_HELLO => HELLO,
        OP_BRING_UP => {
            let key = b.rd(PARAM);
            bring_up(b, arg, key)
        }
        OP_COPY | OP_FILL | OP_GEN => {
            let (dst, x, y) = (b.rd(PARAM), b.rd(PARAM + 4), b.rd(PARAM + 8));
            let words = if op == OP_COPY { y } else { x };
            if !is_free(dst, words) || (op == OP_COPY && x & 3 != 0) {
                return E_ARG;
            }
            let mut v = y;
            for i in 0..words {
                if op == OP_COPY {
                    v = b.rd(x + 4 * i);
                } else if op == OP_GEN {
                    v = next_random(v);
                }
                b.wr(dst + 4 * i, v);
            }
            OK
        }
        OP_SET_REGS | OP_GET_REGS => {
            if arg >= SHAVES {
                return E_ARG;
            }
            let regs = shave(arg) + sreg::I0;
            let (from, to) = if op == OP_SET_REGS { (PARAM, regs) } else { (regs, RESULT) };
            if op == OP_SET_REGS {
                b.wr(shave(arg) + sreg::CTRL, CTRL_HALT);
            }
            for i in 0..32 {
                let v = b.rd(from + 4 * i);
                b.wr(to + 4 * i, v);
            }
            OK
        }
        OP_GET_BLOCK | OP_SET_BLOCK => {
            let (off, words) = (b.rd(PARAM), b.rd(PARAM + 4));
            if arg >= SHAVES || off & 3 != 0 || !(0x1000..0x2000).contains(&off) || words > BLOCK_WORDS {
                return E_ARG;
            }
            let regs = shave(arg) + off;
            let (from, to) = if op == OP_SET_BLOCK { (PARAM + 8, regs) } else { (regs, RESULT) };
            for i in 0..words {
                let v = b.rd(from + 4 * i);
                b.wr(to + 4 * i, v);
            }
            OK
        }
        OP_RUN => run(b, arg),
        OP_NET => net(b, arg),
        OP_SHUT_DOWN => {
            let key = b.rd(PARAM);
            shut_down(b, key)
        }
        _ => E_OP,
    }
}
