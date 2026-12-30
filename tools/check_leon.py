#!/usr/bin/env python3
"""check_leon.py : run our real LEON code (monitor and SHAVE program, as built) without a stick, and compare what it
writes to the hardware with what Dirk Eibach's programs write.

  python3 -I tools/check_leon.py --aiy CLONE --isa TEMPLATES [--until a..e] [--islands-on]

CLONE      a clone of github.com/ZeroMips/aiy-myriad (MIT), outside this repo: its SPARC emulator host/lemu.py runs our
           code, and its leon/sim.c and kit/shaves.py give the register writes to compare with. Nothing is downloaded.
TEMPLATES  all_templates.json of github.com/take-cheeze/nfcxx, tools/npu-isa (MIT), outside this repo: the SHAVE model
           here decodes with that table, not with our encoder. Load and store differ on the MA2450 (spec 17):
           their fields are written down here a second time.

The hardware behind the registers is a model. A pass says that our code does what we intend, not that the chip agrees.
"""
import argparse, json, os, re, socket, struct, subprocess, sys, tempfile, types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ap = argparse.ArgumentParser()
ap.add_argument("--aiy", required=True)
ap.add_argument("--isa", required=True)
ap.add_argument("--until", default="e")
ap.add_argument("--islands-on", action="store_true")
opt = ap.parse_args()

# his modules want his kit's libraries and Google's firmware image; we give them empty ones
sys.modules["fwimage"] = types.SimpleNamespace(SEGMENTS=[])
sys.modules["myr"] = types.SimpleNamespace(ChipError=RuntimeError)
sys.path[:0] = [opt.aiy + "/host", opt.aiy + "/kit"]
import lemu  # noqa: E402
import shaves  # noqa: E402

CPR, SCK, PWR, S0 = 0x10F00000, 0x20FC0000, 0x20EF0000, 0x20F00000
CMX, UPA = 0x70000000, 0x8000
MASK = 0xFFFFFFFF


def symbols(path):
    out = subprocess.run(["llvm-readelf-18" if os.path.exists("/usr/bin/llvm-readelf-18") else
                          "/usr/lib/llvm-18/bin/llvm-readelf", "-sW", path], capture_output=True, text=True, check=True)
    return {f[7]: int(f[1], 16) for f in (l.split() for l in out.stdout.splitlines())
            if len(f) == 8 and f[0][:-1].isdigit()}


# ---- SHAVE, decoded with the published table
class Isa:
    NAMES = {"BRU.JMP i1": "jmp", "BRU.SWIH 1": "swih", "IAU.ADD i1 i2 i3": "add", "IAU.ADD i19 i19 16": "addi"}
    # value in bits 12-16, base in bits 17-21, byte offset from bit 25
    MEMORY = {0x01400200: "ldo", 0x01400600: "sto"}

    def __init__(self, path):
        table = json.load(open(path))
        self.t = []
        for key, name in self.NAMES.items():
            e = table[key]
            mask, val = e["fixed_mask"], e["fixed_val"]
            if name == "jmp":
                mask &= 0xFFFF  # the third byte is the size of the delay code (patent US 11,579,872)
            if name == "addi":  # the table fixes the immediate of its one sample; the notes give 7 bits from bit 23
                mask &= ~(0x7F << 23)
                val &= ~(0x7F << 23)
            bits = [e["fields"][k]["bits"] for k in sorted(e["fields"])]
            self.t.append((name, e["len"], mask, val, bits))
        for val, name in self.MEMORY.items():
            for unit in (0xC2, 0xC9):
                self.t.append((name, 5, 0x01C00FFF, val | unit, [range(12, 17), range(17, 22), range(25, 40)]))

    def decode(self, raw):
        if raw[0] & 0x0F == 0:
            return "nop", [(raw[0] >> 4) + 1], 1
        for name, n, mask, val, bits in self.t:
            w = int.from_bytes(raw[:n], "little")
            if w & mask == val:
                f = [sum((w >> b & 1) << k for k, b in enumerate(bs)) for bs in bits]
                if name == "addi":
                    f.append(w >> 23 & 0x7F)
                return name, f, n
        raise RuntimeError("the published table does not know %s" % raw.hex(" "))

    def run(self, mem, r, pc):
        now, ready, jump, seen = 0, [0] * 32, None, {}

        def get(k):
            if ready[k] > now:
                raise RuntimeError("i%d is read %d cycles too early at %08x" % (k, ready[k] - now, pc))
            return r[k]

        while True:
            if jump and now >= jump[1]:
                if now > jump[1]:
                    raise RuntimeError("code after the delay cycles at %08x" % pc)
                pc, jump = jump[0], None
            if pc not in seen:
                seen[pc] = self.decode(bytes(mem[pc - CMX : pc - CMX + 5]))
            name, f, n = seen[pc]
            took = 1
            if name == "nop":
                took = f[0]
            elif name == "swih":
                return f[0], pc
            elif name == "jmp":
                jump = (get(f[0]), now + 7)
            elif name in ("add", "addi"):
                r[f[0]] = (get(f[1]) + (get(f[2]) if name == "add" else f[2])) & MASK
                ready[f[0]] = now + 1
            else:
                at = get(f[1]) + f[2] - CMX
                if not 0 <= at < 0x200000 or at & 3:
                    raise RuntimeError("SHAVE reaches %08x" % (at + CMX))
                if name == "ldo":
                    r[f[0]] = struct.unpack_from("<I", mem, at)[0]
                    ready[f[0]] = now + 7
                else:
                    struct.pack_into("<I", mem, at, get(f[0]))
            now += took
            pc += n


# ---- the chip: his emulator for the LEON, our model for what lies behind the registers
class Chip(lemu.Emulator):
    def __init__(self, isa, islands_on):
        super().__init__(max_steps=1 << 62)
        self.mem = bytearray(0x200000)
        self.isa = isa
        on = 0xFFFFF if islands_on else 0xF8007
        self.r = {CPR: 0xE0450BFF, CPR + 4: 0xC4, PWR + 0x20: 0 if islands_on else 0x7FF8, PWR + 0x24: on,
                  PWR + 0x28: on, SCK + 0x50: 0x10000}
        self.wim, self.deepest, self.waits, self.wlog = 2, 0, [], []

    def alive(self, n):
        g = lambda a: self.r.get(a, 0)
        return (self.islands() >> 3 + n & 1 and not g(PWR + 0x20) >> 3 + n & 1 and g(SCK + 0x48) >> n & 1
                and g(SCK + 0x50) >> n & 1 and g(CPR) & UPA and g(CPR + 0x10) & UPA)

    def islands(self):
        return self.r[PWR + 0x24] & self.r[PWR + 0x28]

    def load(self, addr, size, signed=False):
        if addr % size:
            raise RuntimeError("unaligned load %08x at %08x" % (addr, self.pc))
        if CMX <= addr < CMX + 0x200000:
            v = int.from_bytes(self.mem[addr - CMX : addr - CMX + size], "little")
            return v - (1 << 8 * size) & MASK if signed and v >> 8 * size - 1 else v
        if size != 4:
            raise RuntimeError("%d-byte load from %08x" % (size, addr))
        if S0 <= addr < S0 + 0xC0000 and not self.alive(addr - S0 >> 16):
            return 0
        if addr == PWR + 0x2C:
            return 0xFF600000 | self.islands()
        return self.r.get(addr, 0)

    def store(self, addr, size, v):
        if addr % size:
            raise RuntimeError("unaligned store %08x at %08x" % (addr, self.pc))
        v &= (1 << 8 * size) - 1
        if CMX <= addr < CMX + 0x200000:
            self.mem[addr - CMX : addr - CMX + size] = v.to_bytes(size, "little")
            return
        if size != 4:
            raise RuntimeError("%d-byte store to %08x" % (size, addr))
        self.wlog.append((addr, v))
        for put, clear, at in ((CPR + 8, CPR + 0x28, CPR), (SCK + 0x54, SCK + 0x58, SCK + 0x48)):
            if addr in (put, clear):
                old = self.r.get(at, 0)
                self.r[at] = old | v if addr == put else old & ~v
                return
        if S0 <= addr < S0 + 0xC0000:
            n = addr - S0 >> 16
            if not self.alive(n):
                return
            self.r[addr] = v
            if addr & 0xFFFF == 0x1000 and v == 0x800:
                s = S0 + 0x10000 * n
                regs = [self.r.get(s + 0x1180 + 4 * k, 0) for k in range(32)]
                reason, pc = self.isa.run(self.mem, regs, self.r[s + 0x1024])
                self.r.update({s + 0x1180 + 4 * k: x for k, x in enumerate(regs)})
                self.r[s + 0x100C], self.r[s + 0x1024] = 0x1000 | reason << 13, pc
            return
        self.r[addr] = v

    # privileged instructions his emulator does not need
    def _alu(self, op3, rd, a, b, pc, npc, nnpc, w):
        if op3 == 0x2A:
            self.set_reg(rd, self.wim)
            return nnpc
        if op3 == 0x32:
            self.wim = (a ^ b) & 0xFF
            return nnpc
        if op3 == 0x3C:
            self.deepest = max(self.deepest, len(self.win))
            if self.wim:
                raise RuntimeError("save with a window mask set: the monitor's trap table would reset the chip")
        return super()._alu(op3, rd, a, b, pc, npc, nnpc, w)

    def _mem(self, op3, rd, addr, w):
        if op3 != 0x14:  # sta to ASI 2 (cache control)
            super()._mem(op3, rd, addr, w)
        elif (w >> 5 & 0xFF, addr) != (2, 0):
            raise RuntimeError("sta to ASI %d, %08x" % (w >> 5 & 0xFF, addr))


MON, DATA, LEON = 0x70180000, 0x701C0000, 0x701E0000
chip = Chip(Isa(opt.isa), opt.islands_on)
image = open(ROOT + "/out/usbmon.bin", "rb").read()
chip.mem[MON - CMX : MON - CMX + len(image)] = image
mon = symbols(ROOT + "/out/usbmon.o")
handler, sent = MON + mon["bulk_out_ev"], MON + mon["trb_start"]


def monitor(request):
    """Our monitor's own code from 'a bulk packet arrived' to 'start the reply'."""
    chip.mem[DATA + 0x400 - CMX : DATA + 0x400 - CMX + len(request)] = request
    chip.store(DATA + 0x28, 4, 512 - len(request))
    chip.g = [0, 0x111, 1, 0x333, 0x1200C000, DATA, 0x40, 0]
    keep = tuple(0xA0 + k for k in range(16))
    chip.win = [(list(keep[:8]), list(keep[8:]), [0] * 8)]  # %i, %l, %o
    chip.wim, chip.icc, chip.y = 2, 0, 0
    chip.pc, chip.npc = handler, handler + 4
    steps = 0
    while chip.pc != sent:
        chip.step()
        steps += 1
        if steps > 2_000_000_000:
            raise RuntimeError("monitor hangs at %08x" % chip.pc)
    state = (chip.g[4:], chip.win[0][0], chip.win[0][1], chip.wim, len(chip.win))
    if state != ([0x1200C000, DATA, 0x40, 0], list(keep[:8]), list(keep[8:]), 2, 1):
        raise RuntimeError("the monitor's registers changed: %s" % (state,))
    if chip.reg(8) != 3 or chip.reg(10) != DATA + 0x600:
        raise RuntimeError("reply on the wrong endpoint or from the wrong buffer")
    n = chip.reg(11)
    return bytes(chip.mem[DATA + 0x600 - CMX : DATA + 0x600 - CMX + n])


def note_waits(step=chip.step):
    """The wait loop only counts: note how long it would take, run it for real three times, then cut it short."""
    w = chip.load(chip.pc, 4)
    # subcc %rX, 1, %rX; bne back to it
    if w & 0xC1F83FFF == 0x80A02001 and chip.pc >= LEON and chip.load(chip.pc + 4, 4) == 0x12BFFFFF:
        loops = chip.reg(w >> 25 & 31)
        if not note_waits.inside:
            chip.waits.append((len(chip.wlog), loops / 206.0))  # 206 loops per us at 600 MHz, docs/HISTORY.md probe D
            note_waits.inside = True
            if len(chip.waits) > 3:
                chip.set_reg(w >> 25 & 31, 1)
        note_waits.inside = chip.reg(w >> 25 & 31) != 1
    step()


note_waits.inside = False
chip.step = note_waits
path = tempfile.mktemp(prefix="leon-", dir=ROOT + "/out")
server = socket.socket(socket.AF_UNIX)
server.bind(path)
server.listen(1)
args = [ROOT + "/out/shave12", "socket", path, ROOT + "/out/leon.bin", "--until", opt.until]
host = subprocess.Popen(args + ([] if opt.islands_on else ["--power-on"]))
line, _ = server.accept()
os.unlink(path)


def take(n):
    got = b""
    while len(got) < n:
        part = line.recv(n - len(got))
        if not part:
            return None
        got += part
    return got


count = 0
while (head := take(2)) is not None:
    reply = monitor(take(struct.unpack("<H", head)[0]))
    line.sendall(struct.pack("<H", len(reply)) + reply)
    count += 1
good = host.wait() == 0
print("%d requests through the real monitor and LEON code; deepest window %d of 8; host tool says %s"
      % (count, chip.deepest, "pass" if good else "FAIL"))
good &= chip.deepest <= 6


# ---- compare with his programs
def names(log):
    return ["%08x <- %08x" % w for w in log]


def report(title, his, ours, expected):
    """Differences must be exactly the ones we know and can explain."""
    import difflib
    print("\n" + title)
    diff = [d for d in difflib.ndiff(names(his), names(ours)) if d[0] in "+-"]
    for d in diff:
        why = expected.get(d, "NOT EXPLAINED")
        print("  %s %s   %s" % ("only he  " if d[0] == "-" else "only ours", d[2:], why))
    same = sum(1 for d in difflib.ndiff(names(his), names(ours)) if d[0] == " ")
    print("  %d writes the same and in the same order" % same)
    bad = [d for d in diff if d not in expected] + [d for d in expected if d not in diff]
    print("  " + ("as expected" if not bad else "UNEXPECTED: %s" % bad))
    return not bad


first = [i for i, w in enumerate(chip.wlog) if w == (S0 + 0x1000, 0x804)][1] + 1
ours = [w for w in chip.wlog[:first]]
if not opt.islands_on:
    with tempfile.TemporaryDirectory(dir=ROOT + "/out") as tmp:
        subprocess.run(["gcc", "-w", "-o", tmp + "/sim", opt.aiy + "/leon/sim.c"], check=True)
        text = subprocess.run([tmp + "/sim", "0"], capture_output=True, text=True, check=True).stdout
    his = [(int(a, 16), int(b, 16)) for a, b in re.findall(r"(0x\w+) <- (0x\w+)", text)]
    his = his[: [i for i, w in enumerate(his) if w == (S0 + 0x1000, 0x804)][1] + 1]
    good &= report("SHAVE 0 from 'island off', his leon/shave1.c (first) and ours", his, ours, {
        "- 10f00008 <- a005004e": "our monitor has these clocks on already (usbmon.s, CPR+0)",
        "- 10f0000c <- 000000c0": "the same, CPR+4",
        "- 10f0002c <- 00000000": "clears no bit",
        "- 10f0000c <- 00000000": "sets no bit",
        "- 10f00010 <- 00000000": "he pulses the reset of the whole domain; we only release it, USB may hang on it",
        "- 10f00014 <- 00000000": "writes back what is there",
        "- 20fc0050 <- 00000ffe": "his model starts at 0xfff, ours at 0x10000 (his measured value); same operation",
        "+ 20fc0050 <- 00010000": "the same operation",
    })


class Recorder:
    def __init__(self):
        self.log = []

    def script(self, cmds, *_):
        self.log += [(c[1], c[2]) for c in cmds if c[0] == "w"]
        return [0] * 12 + [CMX + 0x20000 * i for i in range(12)]  # i18 and pc as after a stop


rec = Recorder()
his = shaves.Shaves(rec)
his.entry = {n: CMX + 0x20000 * n + 0x100 for n in range(12)}
his.run({n: 0x1000 + n for n in range(12)})
if opt.until >= "d":
    # his start of 12, and our last start of 12 in stage d: the same writes per SHAVE, all 12 released at the end
    end = None
    for i in range(len(chip.wlog) - 11):
        if [w[0] for w in chip.wlog[i : i + 12]] == [S0 + 0x10000 * n + 0x1000 for n in range(12)] \
                and all(w[1] == 0x800 for w in chip.wlog[i : i + 12]):
            end = i + 12
            break
    begin = max(i for i, w in enumerate(chip.wlog[: end - 12]) if w == (S0 + 0x1000, 0x804))
    ours = [w if w[0] & 0xFFFF != 0x11C8 else (w[0], 0x1000 + (w[0] - S0 >> 16)) for w in chip.wlog[begin:end]]
    mine = rec.log[max(i for i, w in enumerate(rec.log) if w == (S0 + 0x1000, 0x804)) :]
    good &= report("start of all 12, his kit/shaves.py and ours (first round of stage d)", mine, ours, {
        "+ %08x <- 00000020" % (S0 + 0x10000 * n + 0x6000): "he does this once after loading (load())" for n in range(12)
    })

# waits between the power steps: at least his 10 and 63 us
if not opt.islands_on:
    power = [i for i, w in enumerate(chip.wlog) if w[0] == PWR + 0x28][:12]
    waits = dict()
    for at, us in chip.waits:
        waits[at] = max(waits.get(at, 0), us)
    shortest = min(waits.get(i + 1, 0) for i in power)
    print("\nshortest wait between the two switch-on requests: %.0f us (his: about 63)" % shortest)
    good &= shortest >= 63
print("\nRESULT", "all checks passed (emulator and model, not the chip)" if good else "FAILED")
sys.exit(not good)
