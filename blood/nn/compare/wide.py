#!/usr/bin/env python3
# p4-ok: a second, independent source of networks for the comparison, written with the ONNX writer next to it (networks.py) and numpy
"""wide.py FOLDER FROM TO [chip]: random networks like real ones, some of them just about too large, through both compilers.

Pictures of 8x8 to 224x224 in 1 or 3 colours (rarely another number), 1 to 25 layers, 8 to 512 channels, all operations in all
orders the reader takes, weights from 1e-4 to 1e3, channels of zeros, large numbers to add, branches of unequal depth, a
convolution of step 2 joined with a max pool, answers that are joined. Each network is compiled three times: with the memory of
the slices, with that above them too, and with one more set of options. The bytes must be the same, or the refusal.

With `keep` all folders stay. With `layers` those with a list for every layer
are looked at layer by layer. With `chip` the files of the Blood program whose ranges were measured run in the model of the chip, against the answer of the CPU.
Prints a line for each file or refusal. A network is kept in FOLDER only when something differs."""
import json, os, shutil, subprocess, sys
import numpy as np

sys.dont_write_bytecode = True
from networks import Network, blob, tensor  # noqa: E402

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUST = os.environ.get("RUST", f"{HERE}/tmp/ref/bin")
RUST = RUST if os.path.isabs(RUST) else os.path.join(HERE, RUST)
FACTS = f"{HERE}/tmp/target/release/facts"
MORE = "more=70180000,701f4000"


class Wide(Network):
    """Counts layers, and the multiply-adds, which say whether the CPU can measure the ranges in a moment."""

    def __init__(self, rng, size):
        super().__init__(rng, size)
        self.layers, self.work, self.positive, self.what = 0, 0, True, []
        # one kind of size for the weights of the whole network, or another one for each layer
        self.tame = rng.random() < 0.6
        self.scale = 10 ** rng.uniform(-0.5, 0.5)

    def one_of(self, *list):
        return list[self.rng.integers(len(list))]

    def channels(self):
        c = int(8 * 2 ** self.rng.uniform(0, 6))
        return c if self.rng.random() < 0.1 else max(8, c // 8 * 8)

    def numbers(self, outs, ins, kh, kw):
        """Weights that keep the size of the values, or not."""
        rng = self.rng
        w = rng.normal(0, 1, (outs, ins, kh, kw)) / np.sqrt(ins * kh * kw)
        w *= self.scale if self.tame else 10 ** rng.uniform(-4, 3)
        if not self.tame:
            w *= 10 ** rng.uniform(-2, 2, (outs, 1, 1, 1))
        if rng.random() < 0.15:
            w[rng.random(outs) < 0.3] = 0
        if rng.random() < 0.05:
            w[...] = 0
        if rng.random() < 0.1:
            w[rng.random(w.shape) < 0.8] = 0
        if rng.random() < 0.3:
            # few values per weight, another step for every channel: 1, 2 or 4 bits
            bits, step = self.one_of(1, 2, 4), np.abs(w).max(axis=(1, 2, 3), keepdims=True) / 7 + 1e-6
            n = np.where(w < 0, -1, 1) if bits == 1 else np.clip(np.rint(w / step), *((-1, 1) if bits == 2 else (-8, 7)))
            w = n * step.astype(np.float32)
        return w.astype(np.float32)

    def bias(self, outs):
        return (self.rng.normal(0, 1, outs) * (0.3 if self.tame else 10 ** self.rng.uniform(-3, 5))).astype(np.float32)

    def behind(self, outs):
        """Batch norm, sum, activation."""
        rng = self.rng
        if rng.random() < 0.25:
            v = [rng.uniform(0.3, 2, outs), rng.normal(0, 0.5, outs), rng.normal(0, 0.5, outs), rng.uniform(0.2, 2, outs)]
            self.node("BatchNormalization", [self.t] + [self.constant(x.astype(np.float32), "n") for x in v])
        if rng.random() < 0.1:
            self.node("Add", [self.t, self.constant(rng.normal(0, 1, [1, outs, 1, 1]).astype(np.float32), "a")])
        kind = self.one_of("Relu", "Relu", "Relu", "six", "none", "band")
        if kind == "Relu":
            self.node("Relu", [self.t])
        elif kind != "none":
            lo = 0.0 if kind == "six" else float(rng.uniform(-3, 0.5))
            self.node("Clip", [self.t], min=float(np.float32(lo)), max=6.0)
        self.positive = kind in ("Relu", "six")

    def conv(self, outs=None, k=None, step=None, pad=None, depthwise=False):
        rng, (c, h, w) = self.rng, self.size
        outs = c if depthwise else outs or self.channels()
        k = k or self.one_of((1, 1), (1, 1), (3, 3), (3, 3), (3, 3), (5, 5), (1, 3), (3, 1), (2, 2), (7, 7))
        k = (min(k[0], h), min(k[1], w))
        step = step or (self.one_of((1, 1), (1, 1), (2, 2), (2, 1), (3, 3)) if min(h, w) > 6 else (1, 1))
        if pad is None:
            pad = self.one_of([k[0] // 2, k[1] // 2] * 2, [k[0] // 2, k[1] // 2] * 2, [0] * 4, [int(rng.integers(0, k[i % 2])) for i in range(4)])
        size = [outs] + self.over(k, step, pad)
        inputs = [self.t, self.constant(self.numbers(outs, 1 if depthwise else c, *k))]
        if rng.random() < 0.8:
            inputs.append(self.constant(self.bias(outs), "b"))
        attrs = {"group": c} if depthwise else {}
        self.node("Conv", inputs, size, strides=list(step), pads=list(pad), **attrs)
        self.layers += 1
        self.work += (1 if depthwise else c) * k[0] * k[1] * size[0] * size[1] * size[2]
        self.what.append(f"{'d' if depthwise else 'c'}{k[0]}x{k[1]}/{step[0]}{step[1]}")
        self.behind(outs)

    def pool(self, kind=None, k=None, step=None, pad=None):
        rng, (c, h, w) = self.rng, self.size
        kind = kind or self.one_of("MaxPool", "MaxPool", "AveragePool")
        k = k or self.one_of((2, 2), (3, 3), (3, 3), (2, 3), (1, 2))
        k = (min(k[0], h), min(k[1], w))
        step = step or self.one_of((2, 2), (2, 2), (1, 1), (2, 1))
        attrs, free = {}, pad is None
        if free:
            pad = [int(rng.integers(0, k[i % 2])) for i in range(4)] if kind == "MaxPool" and rng.random() < (0.4 if self.positive else 0.05) else [0] * 4
        if free and rng.random() < (0.3 if kind == "MaxPool" and self.positive else 0.04) and pad == [0] * 4:
            attrs["ceil_mode"] = 1
            for i, n in enumerate((h, w)):
                room = n - k[i]
                if room % step[i] and room // step[i] * step[i] + step[i] < n:
                    pad[i + 2] += step[i] - room % step[i]
        self.node(kind, [self.t], [c] + self.over(k, step, pad), kernel_shape=list(k), strides=list(step), **({} if "ceil_mode" in attrs else {"pads": list(pad)}), **attrs)
        self.layers += 1
        self.what.append(f"{'m' if kind == 'MaxPool' else 'a'}{k[0]}x{k[1]}/{step[0]}{step[1]}")

    def join(self, parts):
        """`parts`: functions that each compute one of the tensors from where the network is now."""
        start = (self.t, self.size, self.positive)
        names, c, sizes, positive = [], 0, set(), True
        for part in parts:
            self.t, self.size, self.positive = start
            part()
            names.append(self.t)
            c += self.size[0]
            sizes.add(tuple(self.size[1:]))
            positive &= self.positive
        assert len(sizes) == 1, sizes
        self.node("Concat", names, [c, *sizes.pop()], axis=1)
        self.layers += 1
        self.positive = positive
        self.what.append(f"join{len(parts)}")

    def eight(self):
        """Channels for a part of a join, most often whole vectors."""
        c = max(8, self.channels() // self.one_of(1, 2, 4))
        return c if self.rng.random() < 0.03 else c // 8 * 8

    def block(self):
        rng, (c, h, w) = self.rng, self.size
        kind = self.one_of("conv", "conv", "conv", "separable", "separable", "fire", "smaller", "uneven", "pool", "pool", "pools")
        same = lambda k: (lambda: self.conv(self.eight(), k, (1, 1), [k[0] // 2, k[1] // 2] * 2))
        if min(h, w) < 3 and kind not in ("conv", "separable"):
            kind = "conv"
        if kind == "conv":
            self.conv()
        elif kind == "separable":
            self.conv(k=(3, 3), depthwise=True, step=self.one_of((1, 1), (2, 2)) if min(h, w) > 4 else (1, 1), pad=self.one_of([1] * 4, [0, 0, 1, 1]) if min(h, w) > 4 else [1] * 4)
            self.conv(k=(1, 1), step=(1, 1), pad=[0] * 4)
        elif kind == "fire":
            self.conv(max(8, c // 32 * 8), (1, 1), (1, 1), [0] * 4)
            self.join([same((1, 1)), same((3, 3))] + ([same((1, 3))] if rng.random() < 0.2 else []))
        elif kind == "smaller":
            # both see the same rows and columns
            pad = self.one_of([0] * 4, [1] * 4 if self.positive else [0] * 4)
            parts = [lambda: self.conv(self.eight(), (3, 3), (2, 2), list(pad)), lambda: self.pool("MaxPool", (3, 3), (2, 2), list(pad))]
            if rng.random() < 0.4:
                parts.append(lambda: (self.conv(self.eight(), (1, 1), (1, 1), [0] * 4), self.conv(self.eight(), (3, 3), (2, 2), list(pad))))
            self.join([parts[k] for k in rng.permutation(len(parts))] if c % 8 == 0 else parts[:1] + parts[:1])
        elif kind == "uneven":
            deep = int(rng.integers(2, 5))
            parts = [same((1, 1)), lambda: [same(self.one_of((3, 3), (1, 3), (1, 1)))() for _ in range(deep)]]
            if self.positive and rng.random() < 0.5:
                parts.append(lambda: (self.pool("MaxPool", (3, 3), (1, 1), [1] * 4), same((1, 1))()))
            self.join([parts[k] for k in rng.permutation(len(parts))])
        elif kind == "pools":
            # only max pools write this one, so it can have 1 byte per value
            self.join([lambda: (same((1, 1))(), self.pool("MaxPool", (2, 2), (2, 2), [0] * 4)), lambda: (same((3, 3))(), self.pool("MaxPool", (2, 2), (2, 2), [0] * 4))])
        else:
            self.pool()

    def end(self):
        rng = self.rng
        kind = self.one_of("as it is", "conv", "average", "average", "matrix", "matrix", "average, matrix", "joined")
        if kind == "conv":
            self.conv(self.one_of(1, 5, 10, 24, 1000), (1, 1), (1, 1), [0] * 4)
        elif kind == "joined" and min(self.size[1:]) > 2:
            one = lambda: self.conv(self.eight(), (1, 1), (1, 1), [0] * 4)
            self.join([one, lambda: (one(), self.conv(self.eight(), (3, 3), (1, 1), [1] * 4), one())])
        if "average" in kind:
            if rng.random() < 0.7:
                self.node("GlobalAveragePool", [self.t], [self.size[0], 1, 1])
            else:
                self.node("ReduceMean", [self.t], [self.size[0], 1, 1], axes=[2, 3], keepdims=1)
            self.layers += 1
        if "matrix" in kind:
            ins, outs = int(np.prod(self.size)), self.one_of(1, 2, 10, 100, 1000)
            if ins * outs < 3_000_000:
                flat = self.node("Flatten", [self.t])
                w = self.numbers(ins, outs, 1, 1).reshape(ins, outs) * np.float32(np.sqrt(outs / ins))
                self.node("Gemm", [flat, self.constant(w), self.constant(self.bias(outs), "b")], [outs, 1, 1])
                self.layers += 1
                self.work += ins * outs
                if rng.random() < 0.5:
                    self.node("Softmax", [self.t], axis=1)
        self.what.append(kind)


def network(seed):
    rng = np.random.default_rng([seed, 77])
    side = lambda: int(8 * 2 ** rng.uniform(0, 4.81))
    h = side()
    n = Wide(rng, [int(rng.choice([1, 3, 3, 3, 3, 1, 4, 2, 8])), h, h if rng.random() < 0.5 else side()])
    depth = int(rng.integers(1, 26))
    # the picture goes into a convolution, and no other layer reads it
    n.conv(outs=int(rng.choice([8, 16, 24, 32, 64])))
    while n.layers < depth:
        before = n.layers
        n.block()
        # large tensors become small soon, as in real networks, but not always
        if n.size[1] * n.size[2] * n.size[0] > 300_000 and min(n.size[1:]) > 4 and rng.random() < 0.7:
            n.pool("MaxPool", (2, 2), (2, 2), [0] * 4)
        assert n.layers > before
    n.end()
    return n, rng


def words(r):
    text = r.stderr.strip().splitlines() or [""]
    if r.returncode in (0, 1):
        t = text[-1].removeprefix("Error: ")
        return t[1:-1].replace('\\"', '"').replace("\\\\", "\\") if t.startswith('"') else t
    return f"STOPS with {r.returncode}: {' '.join(text)[:300]}"


def main():
    chip = "chip" in sys.argv
    env = dict(os.environ, TMPDIR=f"{HERE}/tmp")
    for seed in range(int(sys.argv[2]), int(sys.argv[3])):
        folder = os.path.join(sys.argv[1], str(seed))
        os.makedirs(f"{folder}/inputs", exist_ok=True)
        os.makedirs(f"{folder}/outputs", exist_ok=True)
        n, rng = network(seed)
        open(f"{folder}/model.onnx", "wb").write(n.bytes())
        c = n.first[0]
        # a border around the picture wants a picture whose zero is black
        mean = [0.0] * c if rng.random() < 0.92 else [round(float(x), 2) for x in rng.uniform(90, 140, c)]
        scale = [float(np.float32(1 / 255))] * c if rng.random() < 0.6 else [round(float(x), 4) for x in rng.uniform(0.005, 0.03, c)]
        json.dump({"mean": mean, "scale": scale}, open(f"{folder}/meta.json", "w"))
        measured = n.work < 60_000_000 and rng.random() < 0.8
        # what comes out of a picture of bytes
        bytes_ = rng.integers(0, 256, n.first)
        x = (bytes_ - np.array(mean)[:, None, None]) * np.array(scale)[:, None, None]
        x.astype("<f4").tofile(f"{folder}/inputs/000.f32")
        if not measured:
            big = lambda: float(np.float32(rng.choice([0, 10 ** rng.uniform(-2, 1), 10 ** rng.uniform(-1, 3), 10 ** rng.uniform(1, 6)], p=[0.03, 0.4, 0.5, 0.07])))
            lines = [f"{kind} {k} {np.array(v, '>f4').tobytes().hex()} # {v}" for kind, count in (("tensor", n.layers + 1), ("sum", n.layers))
                     for k, v in enumerate([big() for _ in range(count)])]
            open(f"{folder}/ranges.txt", "w").write("\n".join(lines) + "\n")
        third = "timing" if "layers" in sys.argv else str(rng.choice(["timing", "half", f"weights={rng.integers(1, 15)}", f"timing {MORE}", f"half {MORE}", f"weights={rng.integers(8, 16)} {MORE}", "ddr", f"ddr {MORE}", "unpacked", f"ddr unpacked {MORE}", f"timing ddr {MORE}"]))
        bad = False
        for options in ([], [MORE], third.split()):
            a, b = f"{folder}/a.shvn", f"{folder}/b.shvn"
            for f in (a, b):
                if os.path.exists(f): os.remove(f)
            more = ["calibrate=1"] if measured else []
            r = subprocess.run([f"{RUST}/model", folder, "0", *options, *more, f"save={a}"], capture_output=True, text=True, env=env)
            s = subprocess.run([f"{HERE}/out/shave-nn", "compile", folder, b, *options, *more], capture_output=True, text=True, env=env)
            what = f"{seed} {'x'.join(map(str, n.first))} layers {n.layers} {' '.join(options) or '-'}"
            if r.returncode == s.returncode == 0 and open(a, "rb").read() == open(b, "rb").read():
                strips, small = s.stdout.count("strips:"), s.stdout.count("bytes:")
                print(f"same file {what} | {os.path.getsize(b)} bytes, {strips} strips, {small} tensors in bytes, {'measured' if measured else 'made up'}", end="")
                if "layers" in sys.argv and measured and options[:1] == ["timing"]:
                    t = subprocess.run([FACTS, "layers", folder, b, *options, *more], capture_output=True, text=True, env=env)
                    print(f" | {t.stdout.strip()}{words(t) if t.returncode else ''}", end="")
                elif chip and measured:
                    t = subprocess.run([FACTS, "chip", folder, b], capture_output=True, text=True, env=env)
                    print(f" | chip {t.stdout.strip()}{words(t) if t.returncode else ''}", end="")
                    bad |= t.returncode != 0
                print(flush=True)
            elif r.returncode == s.returncode == 1 and words(r) == words(s):
                print(f"same refusal {what} | {words(s)[:260]}", flush=True)
            else:
                bad = True
                print(f"DIFFERENT {what} | Rust {r.returncode} {words(r)[:300]} | Blood {s.returncode} {words(s)[:300]} | {' '.join(n.what)}", flush=True)
        if not bad and "keep" not in sys.argv:
            shutil.rmtree(folder)


main()
