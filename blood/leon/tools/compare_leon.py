#!/usr/bin/env python3
"""compare_leon.py : give two LEON programs (the Rust one and the Blood one) the same requests in a SPARC emulator. Both
must give the same answers and use the bus in the same way: the same loads and stores of the same values in the same
order, and the same waits. No request may make one of them reset the chip.

  python3 -I tools/compare_leon.py --aiy CLONE ONE.bin OTHER.bin [--top] [--sticks 40] [--requests 60] [--seed 1]

CLONE   a clone of github.com/ZeroMips/aiy-myriad (MIT), outside this folder: its host/lemu.py is the emulator.
--top   the two are programs for the last 48 KB of the memory.

Requests are random, many of them wrong on purpose. The chip behind the registers is a model (as in src/ctl_tests.blood),
and now and then one with a defect. A pass says that the two programs are the same to the chip, not that they are right.
At the end one case where they are allowed to differ: a SHAVE overwrites the job list while the LEON reads it. And how many
instructions one more round of a run, or one more stop of a network, takes when the SHAVEs end at once.
"""
import argparse, random, struct, sys, types

ap = argparse.ArgumentParser()
ap.add_argument("--aiy", required=True)
ap.add_argument("--top", action="store_true")
ap.add_argument("--sticks", type=int, default=40)
ap.add_argument("--requests", type=int, default=60)
ap.add_argument("--seed", type=int, default=1)
ap.add_argument("one")
ap.add_argument("other")
opt = ap.parse_args()
sys.modules["fwimage"] = types.SimpleNamespace(SEGMENTS=[])  # it wants Google's firmware; it gets none
sys.path.insert(0, opt.aiy + "/host")
import lemu  # noqa: E402

CPR, SCK, PWR, S0, CMX = 0x10F00000, 0x20FC0000, 0x20EF0000, 0x20F00000, 0x70000000
# end of the free memory, the program and what may still be it, parameters, stack
if opt.top:
    LEON, CODE, CODE_END, PARAM, STACK_END, STACK_TOP = 0x701F4000, 0x701FA000, 0x701FEF80, 0x701F9000, 0x701FEF80, 0x701FFF80
else:
    LEON, CODE, CODE_END, PARAM, STACK_END, STACK_TOP = 0x70180000, 0x701E0000, 0x701E8000, 0x701E8000, 0x701ED000, 0x701EF000
SAVED = STACK_TOP + 0x20  # the entry code keeps the caller's registers in these words
UPA, MASK, TIMER = 0x8000, 0xFFFFFFFF, 0x10F200E8
DEFECTS = [None] * 12 + ["dead island", "live island", "busy cache", "lost bit", "stuck"]


class Reset(Exception):
    """The program wrote to the chip's reset register."""


class Machine(lemu.Emulator):
    """One program on one stick. `bus` is the list of what it did to the world outside its own code and stack."""

    def __init__(self, image, islands_on, defect):
        super().__init__(max_steps=1 << 62)
        self.mem = bytearray(0x200000)
        self.mem[CODE - CMX : CODE - CMX + len(image)] = image
        on = 0xFFFFF if islands_on else 0xF8007
        self.r = {CPR: 0xE0450BFF, PWR + 0x20: 0 if islands_on else 0x7FF8, PWR + 0x24: on, PWR + 0x28: on, SCK + 0x50: 0x10000}
        self.defect, self.left, self.bus, self.reads = defect, [0] * 12, [], 0
        self.wim, self.deepest, self.lowest = 2, 1, STACK_TOP

    def word(self, a):
        return struct.unpack_from("<I", self.mem, a - CMX)[0] if CMX <= a < CMX + 0x200000 else self.r.get(a, 0)

    def put(self, a, *values):
        for v in values:
            if CMX <= a < CMX + 0x200000:
                struct.pack_into("<I", self.mem, a - CMX, v & MASK)
            else:
                self.r[a] = v & MASK
            a += 4

    def islands(self):
        return self.word(PWR + 0x24) & self.word(PWR + 0x28) & ~(0x40 if self.defect == "dead island" else 0) | (0x40 if self.defect == "live island" else 0)

    def alive(self, n):
        return (self.islands() >> 3 + n & 1 and not self.word(PWR + 0x20) >> 3 + n & 1 and self.word(SCK + 0x48) >> n & 1
                and self.word(SCK + 0x50) >> n & 1 and self.word(CPR) & UPA and self.word(CPR + 0x10) & UPA)

    # ---- what the program sees
    def load(self, a, size, signed=False):
        if a % size:
            raise RuntimeError("unaligned load %08x at %08x" % (a, self.pc))
        if a == self.pc:  # the instruction itself
            return self.word(a)
        if STACK_END <= a < SAVED:
            v = int.from_bytes(self.mem[a - CMX : a - CMX + size], "little")
            return v - (1 << 8 * size) & MASK if signed and v >> 8 * size - 1 else v
        if size != 4 or CODE <= a < CODE_END:
            raise RuntimeError("%d-byte load of %08x at %08x" % (size, a, self.pc))
        for n in range(12):  # the SHAVEs that run
            if self.left[n]:
                self.left[n] -= 1
                if not self.left[n]:
                    self.finish(n)
        self.reads += 1
        v, o = self.word(a), a & 0xFFFF
        if S0 <= a < S0 + 0xC0000:
            if not self.alive(a - S0 >> 16):
                v = 0
            elif self.defect == "busy cache" and o == 0x6010:
                v = 1
            elif self.defect == "lost bit" and 0x1180 <= o < 0x1200:
                v &= ~1
        elif a == PWR + 0x2C:
            v = 0xFF600000 | self.islands()
        elif a == TIMER:  # the running counter of this chip counts loads, and starts anew soon after the start
            v = self.reads - 5000 & MASK
        self.bus.append(("load", a, v))
        return v

    def store(self, a, size, v):
        v &= (1 << 8 * size) - 1
        if a % size:
            raise RuntimeError("unaligned store %08x at %08x" % (a, self.pc))
        if STACK_END <= a < SAVED:
            self.lowest = min(self.lowest, a)
            self.mem[a - CMX : a - CMX + size] = v.to_bytes(size, "little")
            return
        if size != 4 or CODE <= a < CODE_END or a >= CMX + 0x200000:
            raise RuntimeError("%d-byte store to %08x at %08x" % (size, a, self.pc))
        self.bus.append(("store", a, v))
        if a == CPR + 0x20:
            raise Reset
        for put, clear, at in ((CPR + 8, CPR + 0x28, CPR), (SCK + 0x54, SCK + 0x58, SCK + 0x48)):
            if a in (put, clear):
                self.r[at] = self.word(at) | v if a == put else self.word(at) & ~v
                return
        if S0 <= a < S0 + 0xC0000:
            n = a - S0 >> 16
            if not self.alive(n):
                return
            if a & 0xFFFF == 0x1000:  # the word at the entry says how many loads the program takes
                runs = v == 0x800 and not (self.defect == "stuck" and n in (5, 6))
                self.left[n] = self.word(self.word(S0 + 0x10000 * n + 0x1024) & ~3) if runs else 0
        self.put(a, v)

    def finish(self, n):
        """The model's program: number, sum and mark as in stage d of the bring-up, then the stop in the 16 bytes of the
        stub in i30, at another byte for each SHAVE."""
        s = S0 + 0x10000 * n
        order = self.word(s + 0x11C8)
        out = self.word(order + 8)
        self.put(out, self.word(order), self.word(order) + self.word(order + 4), self.word(order + 12))
        self.put(s + 0x1024, self.word(s + 0x11F8) + n)
        self.put(s + 0x100C, 0x3F000)

    # ---- the instructions the emulator lacks: rd %wim, wr %wim; and the counted wait
    def _alu(self, op3, rd, a, b, pc, npc, nnpc, w):
        if op3 == 0x2A:
            self.set_reg(rd, self.wim)
            return nnpc
        if op3 == 0x32:
            self.wim = (a ^ b) & 0xFF
            return nnpc
        if op3 == 0x3C:
            if self.wim:
                raise RuntimeError("save with a window mask set")
            self.deepest = max(self.deepest, len(self.win) + 1)
        return super()._alu(op3, rd, a, b, pc, npc, nnpc, w)

    def step(self):
        w = self.word(self.pc)
        if w & 0xC1F83FFF == 0x80A02001 and self.word(self.pc + 4) == 0x12BFFFFF:  # subcc %rX, 1, %rX; bne back to it
            x = w >> 25 & 31
            if self.reg(x) != 1:  # note how long, and make this turn the last
                self.bus.append(("wait", self.reg(x)))
                self.set_reg(x, 1)
        super().step()

    def request(self, op, arg):
        """Call the program as the monitor does. Its registers must be as before."""
        self.bus = []
        self.g = [0, 0x111, 0x222, 0x333, 0x1200C000, 0x701C0000, 0x40, 0x777]
        keep = ([0xA0 + k for k in range(8)], [0xB0 + k for k in range(8)])
        self.win = [(list(keep[0]), list(keep[1]), [op, arg, 0, 0, 0, 0, 0xDEAD0000, 0x70180100 - 8])]
        self.wim, self.icc, self.y = 2, 0, 0
        self.pc, self.npc = CODE, CODE + 4
        self.steps = 0
        while self.pc != 0x70180100:
            self.step()
            self.steps += 1
            if self.steps > 50_000_000:
                raise RuntimeError("no end at %08x" % self.pc)
        ins, locs, outs = self.win[0]
        state = (self.g[4:], (ins, locs), outs[6:], self.wim, len(self.win))
        if state != ([0x1200C000, 0x701C0000, 0x40, 0x777], keep, [0xDEAD0000, 0x70180100 - 8], 2, 1):
            raise RuntimeError("the caller's registers changed: %s" % (state,))
        return outs[0]


ODD = [0, 1, 2, 3, 4, 11, 12, 15, 16, 24, 25, 128, 129, 0xFFC, 0x1000, 0x1180, 0x1FFC, 0x2000, 0x6FFFFFFC, 0x70000000, 0x70000002,
       0x70001000, 0x7017FFF0, 0x7017FFFC, 0x70180000, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFC, 0xFFFFFFFF, LEON - 48, LEON - 44,
       LEON - 16, LEON - 4, LEON]


def draw(rng):
    """One request: operation, argument and the words to put into memory before it."""
    op, few = rng.choice([0, 1, 2, 3, 4, 5, 6, 7, 7, 7, 8, 9, 10, 10, 10, 11, 12, MASK]), rng.randrange
    odd = rng.random() < 0.3
    words = {PARAM + 4 * k: rng.choice(ODD) if odd else rng.getrandbits(32) for k in range(36)}
    arg = rng.choice(ODD) if odd else few(13)

    def param(*v):
        words.update({PARAM + 4 * k: x for k, x in enumerate(v)})

    at = CMX + 4 * few((LEON - CMX) // 4)
    if op == 1:
        param(0x504F5752 if few(4) else 0)
    elif op in (2, 3, 4) and not odd:
        param(*((at, CMX + 4 * few(0x60000), few(200)) if op == 2 else (at, few(200), few(4) and rng.getrandbits(32))))
    elif op == 2:
        words[PARAM + 4] = rng.choice([0x70000000, 0x70000002, 0x7017FFFC, 0xFFFFFFF0, 0x20F01000])  # not our own code
    elif op in (8, 9) and not odd:
        param(0x1000 + 4 * few(0x400), few(130) if few(4) else 127 + few(3))
    elif op == 7:
        # the run takes rounds times limit: keep both small. Two jobs together on one SHAVE cannot both end
        arg, limit, serial = few(20) and 1 + few(3), few(400), few(2)
        count = rng.choice([few(26), 24, 25]) if few(3) == 0 else 1 + few(5)
        param(count, limit, serial)
        for k in range(count):
            who = few(12) if serial or few(20) == 0 else k % 12
            home = CMX + 0x20000 * who
            order, out = home + 0x7000 + 64 * k, home + 0x7800 + 64 * k
            words.update({home + 0x1000: few(100), order: who, order + 4: rng.getrandbits(32), order + 8: out})
            words.update({order + 12: 0xD07E0000 + k})
            job = [who, home + 0x1000 + few(4), home + 0xF000, out + 8 if few(4) else 0, 0xD07E0000 + k, order, few(4) and 1]
            if few(60) == 0:
                job[few(7)] = rng.choice(ODD)
            words.update({PARAM + 12 + 28 * k + 4 * i: v for i, v in enumerate(job)})
    elif op == 10:
        # a list, and a driver of which each SHAVE has its own copy. The model ends as after a job: it takes i18 for an
        # order. Limit and stops stay small
        arg = few(5) if few(20) else rng.choice([245 + few(8), MASK])
        start, more, stop = 16 * few(16) + few(4), 0x200 + 16 * few(16) + few(4), 0x400 + 16 * few(16)
        code = [CMX + 0x20000 * k + 0x1000 + 16 * few(64) for k in range(12)]
        flags, order = (CMX + 0x20000 * few(12) + at + 16 * few(16) for at in (0x2000, 0x3000))
        for c in code:
            words.update({c + (label & ~3): 1 + few(80) if few(100) else 0 for label in (start, more)})
        words.update({order: few(99), order + 4: rng.getrandbits(32), order + 8: order + 0x800, order + 12: 0xD07E0000})
        param(order if few(3) else 0, start, more, stop, flags, few(300), rng.choice([0, TIMER]), *code)
        if few(5) == 0:
            words[PARAM + 4 * rng.choice([0, 1, 2, 3, 4, 7 + few(12)])] = rng.choice(ODD)
    elif op == 11:
        param(rng.choice([0, 1, 0x504F5752, 0x504F5752]))
    return op, arg, words


def show(bus, k):
    return " ".join(x if isinstance(x, str) else "%08x" % x for x in bus[k]) if k < len(bus) else "nothing more"


rng = random.Random(opt.seed)
images = [open(p, "rb").read() for p in (opt.one, opt.other)]
answers, accesses, steps = {}, 0, [0, 0]
deepest, lowest = [1, 1], [STACK_TOP, STACK_TOP]
for stick in range(opt.sticks):
    islands_on, defect = rng.random() < 0.5, rng.choice(DEFECTS)
    pair = [Machine(i, islands_on, defect) for i in images]
    if stick % 5:  # most sticks start with all SHAVEs up
        for m in pair:
            m.put(PARAM, 0x504F5752)
            for n in range(12):
                m.request(1, n)
    for number in range(opt.requests):
        op, arg, words = draw(rng)
        where = "stick %d (%s), request %d: op %d arg %#x" % (stick, defect or "good", number, op, arg)
        got = []
        for m, path in zip(pair, (opt.one, opt.other)):
            for a, v in words.items():
                m.put(a, v)
            try:
                got.append(m.request(op, arg))
            except Reset:
                sys.exit("RESETS THE CHIP  %s: %s" % (where, path))
        one, other = pair[0].bus, pair[1].bus
        if got[0] != got[1]:
            sys.exit("DIFFERENT ANSWERS  %s: %#x and %#x" % (where, *got))
        if one != other:
            k = next(k for k in range(max(len(one), len(other))) if show(one, k) != show(other, k))
            sys.exit("DIFFERENT BUS USE  %s: access %d is '%s' and '%s'" % (where, k, show(one, k), show(other, k)))
        name = {0x600D: "OK", 0x53485631: "hello"}.get(got[0], "%04X" % got[0])
        answers[op, name] = answers.get((op, name), 0) + 1
        accesses += len(one)
        for k, m in enumerate(pair):
            steps[k] += m.steps
    for m in pair:  # all but the program itself and its stack
        m.mem[CODE - CMX : CODE_END - CMX] = bytes(CODE_END - CODE)
        m.mem[STACK_END - CMX : SAVED - CMX] = bytes(SAVED - STACK_END)
    a, b = pair[0].mem, pair[1].mem
    if a != b or pair[0].r != pair[1].r:
        sys.exit("DIFFERENT END  stick %d: memory or registers" % stick)
    for k, m in enumerate(pair):
        deepest[k], lowest[k] = max(deepest[k], m.deepest), min(lowest[k], m.lowest)

for op in sorted({k[0] for k in answers}):
    print("  op %x: %s" % (op, "  ".join("%s %d" % (a, n) for (o, a), n in sorted(answers.items()) if o == op)))
for k, path in enumerate((opt.one, opt.other)):
    print("  %s: %d bytes, %d instructions, windows %d of 8, stack %d bytes"
          % (path, len(images[k]), steps[k], deepest[k], STACK_TOP - lowest[k]))
print("SAME  %d requests on %d sticks, %d bus accesses and waits" % (opt.sticks * opt.requests, opt.sticks, accesses))

for path, image in zip((opt.one, opt.other), images):
    m = Machine(image, True, None)
    for n in range(2):
        m.request(1, n)
    m.put(PARAM, 2, 100, 0)
    for k in range(2):
        home = CMX + 0x20000 * k
        m.put(home + 0x1000, 1)
        m.put(PARAM + 12 + 28 * k, k, home + 0x1000, home + 0xF000, 0, 0, home + 0x7000, 1)
    m.put(CMX + 0x7000, MASK, 0, PARAM + 12 + 28, 0)  # SHAVE 0 puts a wild number where job 1 names its SHAVE
    try:
        m.request(7, 1)
        wild = [x for x in m.bus if x[0] == "store" and x[1] < CMX and not S0 <= x[1] < S0 + 0xC0000]
        print("  overwritten job list, %s: %s" % (path, "; ".join(show(wild, k) for k in range(len(wild))) or "no wild store"))
    except Reset:
        print("  overwritten job list, %s: resets the chip" % path)

for path, image in zip((opt.one, opt.other), images):
    m = Machine(image, True, None)
    for n in range(12):
        m.request(1, n)
    for what, op in (("round, 12 SHAVEs together", 7), ("round, 12 jobs on one SHAVE", 7), ("stop of a network", 10)):
        if op == 7:
            jobs = [(0 if "one" in what else k, CMX + 0x20000 * (0 if "one" in what else k), k) for k in range(12)]
            m.put(PARAM, 12, 1000, int("one" in what))
            for n, home, k in jobs:
                order = home + 0x7000 + 64 * k
                m.put(home + 0x1000, 1)
                m.put(order, n, k, order + 0x800, 0xD07E0000 + k)
                m.put(PARAM + 12 + 28 * k, n, home + 0x1000, home + 0xF000, order + 0x808, 0xD07E0000 + k, order, 1)
        else:
            for k in range(12):
                m.put(CMX + 0x20000 * k + 0x1000, 1)
            m.put(CMX + 0x7000, 0, 0, CMX + 0x7800, 0)
            m.put(PARAM, CMX + 0x7000, 0, 0, 0x1000, CMX + 0x3000, 1000, TIMER, *(CMX + 0x20000 * k + 0x1000 for k in range(12)))
        took = []
        for times in (1, 11):
            if m.request(op, times) != 0x600D:
                sys.exit("%s does not run: %s" % (what, path))
            took.append((m.steps, len(m.bus)))
        (a, b), (c, d) = took
        print("  one more %s, %s: %d instructions, %d bus accesses" % (what, path, (c - a) / 10, (d - b) / 10))
