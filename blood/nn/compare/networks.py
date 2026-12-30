#!/usr/bin/env python3
# p4-ok: glue around the existing Python writer of ONNX files (onnx_small.py, numpy); the task asks for test networks made with it
"""networks.py FOLDER [COUNT] [SEED]: random small networks with an input each, networks that must be refused, broken files.

Every network NAME.onnx comes with NAME.f32 (an input) and NAME.args (mean and scale of the colours). networks.txt says what is
in them. Uses the small ONNX writer of the test networks and adds what it does not write: texts, tensors as attributes, whole
numbers as constants, and constants in the older field instead of raw bytes."""
import os, sys
from decimal import Decimal, getcontext
import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.dont_write_bytecode = True
from onnx_small import blob, num, varint, write_attr  # noqa: E402


def tensor(name, a, raw=True):
    """A constant; `raw`: as bytes, otherwise in the field for its kind."""
    a = np.asarray(a)
    kind = {"float32": 1, "int32": 6, "int64": 7, "float64": 11}[a.dtype.name]
    if raw:
        data = blob(9, a.tobytes())
    elif kind == 1:
        data = blob(4, a.tobytes())
    else:
        data = blob({6: 5, 7: 7}[kind], b"".join(varint(int(x)) for x in a.ravel()))
    return b"".join(num(1, d) for d in a.shape) + num(2, kind) + blob(8, name) + data


def attribute(name, v):
    if isinstance(v, str):
        return blob(1, name) + blob(4, v) + num(20, 3)
    if isinstance(v, np.ndarray):
        return blob(1, name) + blob(5, tensor("", v)) + num(20, 4)
    return write_attr(name, v)


def value(name, shape):
    """Name and size of an input or output; a text in the shape is a named size."""
    dims = b"".join(blob(1, blob(2, d) if isinstance(d, str) else num(1, d)) for d in shape)
    return blob(1, name) + blob(2, blob(1, num(1, 1) + blob(2, dims)))


class Network:
    """Collects nodes; `t` is the newest tensor and `size` its channels, rows, columns."""

    def __init__(self, rng, size, batch=1):
        self.rng, self.nodes, self.init, self.count, self.has = rng, b"", b"", 0, []
        self.t, self.first, self.size, self.batch, self.inputs = "x", size, size, batch, None

    def new(self, what):
        self.count += 1
        return f"{what}{self.count}"

    def constant(self, a, what="w"):
        name = self.new(what)
        if self.rng.random() < 0.1:
            self.nodes += blob(1, blob(2, name) + blob(3, "make_" + name) + blob(4, "Constant") + blob(5, attribute("value", np.asarray(a))))
            self.has.append("constant as node")
        else:
            self.init += blob(5, tensor(name, a, self.rng.random() < 0.8))
        return name

    def node(self, op, inputs, size=None, name=None, **attrs):
        out = self.new(op.lower())
        name = (f"{op}_{out}" if self.rng.random() < 0.9 else "") if name is None else name
        self.nodes += blob(1, b"".join(blob(1, i) for i in inputs) + blob(2, out) + blob(3, name) + blob(4, op) +
                           b"".join(blob(5, attribute(k, v)) for k, v in attrs.items()))
        self.t, self.size = out, size or self.size
        return out

    def bytes(self, outputs=None):
        inputs = self.inputs or [value("x", ([self.batch] if self.batch else []) + list(self.first))]
        g = self.nodes + blob(2, "random") + self.init + b"".join(blob(11, i) for i in inputs)
        g += b"".join(blob(12, value(o, [1, self.size[0]])) for o in ([self.t] if outputs is None else outputs))
        return num(1, 7) + blob(2, "compare/networks.py") + blob(7, g) + blob(8, blob(1, "") + num(2, 13))

    def weights(self, shape):
        w = self.rng.normal(0, 1, shape) * 10 ** self.rng.uniform(-2, 0.5)
        if self.rng.random() < 0.2:
            w[self.rng.random(shape) < 0.3] = 0
        if self.rng.random() < 0.1:
            w[0] = -0.0
        return w.astype(np.float32)

    def window(self, sizes, border=True):
        """Size of a window that fits, its steps and border, and the attributes that say so."""
        rng, (_, h, w) = self.rng, self.size
        k = [min(a, b) for a, b in zip(sizes[rng.integers(len(sizes))], (h, w))]
        s = [int(x) for x in rng.choice([1, 1, 2, 2, 3], 2)] if rng.random() < 0.3 else [int(rng.choice([1, 2]))] * 2
        attrs = {} if s == [1, 1] and rng.random() < 0.5 else {"strides": s}
        kind = str(rng.choice(["", "pads", "pads", "even", "SAME_UPPER", "SAME_LOWER", "VALID", "NOTSET"])) if border else ""
        p = [0] * 4
        if kind == "even":
            p = attrs["pads"] = [k[0] // 2, k[1] // 2] * 2
        elif kind in ("pads", "NOTSET"):
            p = attrs["pads"] = [int(rng.integers(0, max(k[i % 2], 2))) for i in range(4)]
        elif kind.startswith("SAME"):
            more = [max((-(-n // st) - 1) * st + kk - n, 0) for n, st, kk in zip((h, w), s, k)]
            p = [m // 2 for m in more] + [m - m // 2 for m in more]
            p = p[2:] + p[:2] if kind == "SAME_LOWER" else p
        if kind.isupper():
            attrs["auto_pad"] = kind
        self.has += [f"window {k[0]}x{k[1]}", f"step {s[0]}x{s[1]}", "border " + (kind or "none")]
        return k, s, p, attrs

    def over(self, k, s, p):
        return [(n + p[i] + p[i + 2] - k[i]) // s[i] + 1 for i, n in enumerate(self.size[1:])]

    def after(self, c):
        """What may follow a convolution and is folded into it."""
        rng = self.rng
        if rng.random() < 0.15:
            self.node(str(rng.choice(["Identity", "Dropout"])), [self.t])
            self.has.append("name only")
        if rng.random() < 0.4:
            v = [rng.normal(1, 0.5, c), rng.normal(0, 1, c), rng.normal(0, 1, c), rng.uniform(0, 2, c)]
            names = [self.constant(x.astype(np.float32), "bn") for x in v]
            self.node("BatchNormalization", [self.t] + names, **({"epsilon": 1e-3} if rng.random() < 0.5 else {}))
            self.has.append("batch norm")
        if rng.random() < 0.2:
            a = rng.normal(0, 1, [c, 1, 1] if rng.random() < 0.6 else [1]).astype(np.float32)
            self.node("Add", [self.t, self.constant(a, "b")])
            self.has.append("add")
        what = str(rng.choice(["Relu", "Clip", "old Clip", "Clip with one bound", "no clamp"]))
        lo, hi = float(np.float32(rng.uniform(-2, 0.5))), float(np.float32(rng.uniform(0.6, 6)))
        if what == "Relu":
            self.node("Relu", [self.t])
        elif what == "Clip":
            self.node("Clip", [self.t, self.constant(np.float32(lo)), self.constant(np.float32(hi))])
        elif what == "old Clip":
            self.node("Clip", [self.t], min=lo, max=hi)
        elif what == "Clip with one bound":
            self.node("Clip", [self.t] + (["", self.constant(np.float32(hi))] if rng.random() < 0.5 else [self.constant(np.float32(lo))]))
        self.has.append(what)
        if rng.random() < 0.1:
            self.node("Relu", [self.t])

    def conv(self, outs=None, same=False):
        """`same`: rows and columns stay as they are."""
        rng, c = self.rng, self.size[0]
        deep = c > 1 and rng.random() < 0.35 and outs in (None, c)
        outs = c if deep else outs or int(rng.integers(1, 9))
        if same:
            k, s, p, attrs = [3, 3], [1, 1], [1] * 4, {"pads": [1] * 4}
        else:
            k, s, p, attrs = self.window([(1, 1), (3, 3), (3, 3), (1, 3), (3, 1), (5, 5), (2, 2)])
        if deep:
            attrs["group"] = c
        if rng.random() < 0.5:
            attrs["kernel_shape"] = k
        size = [outs] + self.over(k, s, p)
        inputs = [self.t, self.constant(self.weights([outs, 1 if deep else c] + k))]
        if rng.random() < 0.6:
            b = self.weights([outs])
            b[rng.random(outs) < 0.2] = -0.0
            inputs.append(self.constant(b, "b"))
            self.has.append("bias")
        self.node("Conv", inputs, size, **attrs)
        self.has.append("depthwise" if deep else "conv")
        self.after(outs)

    def pool(self):
        rng, (c, h, w) = self.rng, self.size
        average = rng.random() < 0.4
        k, s, p, attrs = self.window([(2, 2), (3, 3), (3, 2), (1, 2)], border=not average)
        if rng.random() < 0.4:
            attrs["ceil_mode"] = 1
            self.has.append("ceil")
            for i, n in enumerate((h, w)):
                room = n + p[i] + p[i + 2] - k[i]
                if room % s[i] and room // s[i] * s[i] + s[i] < n + p[i]:
                    p[i + 2] += s[i] - room % s[i]
        self.node("AveragePool" if average else "MaxPool", [self.t], [c] + self.over(k, s, p), kernel_shape=k, **attrs)
        self.has.append("average pool" if average else "max pool")

    def branches(self):
        """Several layers on the same tensor, joined again."""
        rng, start, size = self.rng, self.t, self.size
        names, c = [], 0
        for _ in range(int(rng.integers(2, 4))):
            self.t, self.size = start, size
            self.conv(int(rng.integers(1, 6)), same=True)
            names.append(self.t)
            c += self.size[0]
        if rng.random() < 0.3:
            names.append(start)
            c += size[0]
        self.node("Concat", names, [c] + list(size[1:]), axis=1)
        self.has.append("Concat")

    def product(self, op):
        """A matrix product over everything there is."""
        rng = self.rng
        ins, outs = int(np.prod(self.size)), int(rng.integers(1, 12))
        if rng.random() < 0.5:
            flat = self.node("Flatten", [self.t])
        else:
            flat = self.node("Reshape", [self.t, self.constant(np.array([1, -1], np.int64), "shape")])
        w = self.weights([ins, outs])
        turned = op == "Gemm" and rng.random() < 0.5
        if turned:
            w = w.T
        if rng.random() < 0.3:
            # the matrix is kept with another shape first, as some old files have it
            matrix = self.node("Reshape", [self.constant(w.reshape(1, -1)), self.constant(np.array([w.shape[0], -1], np.int64), "shape")])
            self.has.append("matrix reshaped")
        else:
            matrix = self.constant(w)
        if op == "MatMul":
            self.node(op, [flat, matrix], [outs, 1, 1])
            if rng.random() < 0.7:
                self.node("Add", [self.t, self.constant(self.weights([1, outs]), "b")])
        else:
            attrs = {"transB": 1} if turned else {}
            if rng.random() < 0.5:
                attrs.update(alpha=float(np.float32(rng.uniform(0.2, 2))), beta=float(np.float32(rng.uniform(0.2, 2))))
            bias = [self.constant(self.weights([outs]), "b")] if rng.random() < 0.7 else []
            self.node(op, [flat, matrix] + bias, [outs, 1, 1], **attrs)
        self.has.append(op + " turned" * turned)

    def end(self):
        rng = self.rng
        op = str(rng.choice(["Gemm", "Gemm", "MatMul", "GlobalAveragePool", "ReduceMean", "nothing"]))
        if op in ("Gemm", "MatMul"):
            self.product(op)
            if rng.random() < 0.5:
                self.node("Relu", [self.t])
                self.product(op)
        elif op != "nothing":
            self.node(op, [self.t], [self.size[0], 1, 1], **({"axes": [2, 3]} if op == "ReduceMean" else {}))
            self.has.append(op)
        if rng.random() < 0.4:
            self.node("Softmax", [self.t], axis=1)
            self.has.append("Softmax")


def random_network(rng):
    n = Network(rng, [int(x) for x in rng.integers([1, 5, 5], [5, 15, 15])], [1, 1, 1, "N", None][rng.integers(5)])
    n.conv()
    for _ in range(int(rng.integers(0, 5))):
        [n.conv, n.conv, n.pool, n.branches][rng.integers(4)]()
    n.end()
    return n


def numbers(rng, count, special=False):
    x = rng.normal(0, 1, count) * 10 ** rng.uniform(-1, 1)
    if special:
        for v in (np.nan, np.inf, -np.inf, -0.0, 0.0, 1e-42, 3e38, -3e38):
            x[rng.random(count) < 0.02] = v
    return x.astype("<f4").tobytes()


def plain(rng, op="Conv", w=None, b=None, inputs=("x", "w", "b"), **attrs):
    """One convolution, 2 channels to 3 with a window of 3 x 3 on 6 x 6; the arguments make it wrong."""
    n = Network(rng, [2, 6, 6])
    n.init += blob(5, tensor("w", n.weights([3, 2, 3, 3]) if w is None else w)) + blob(5, tensor("b", n.weights([3]) if b is None else b))
    n.node(op, inputs, [3, 4, 4], name="first", **attrs)
    return n


def corners(rng):
    """Networks for the corners of the number format: name, network, input."""
    def one(name, x, *bounds, w=None, b=None, **attrs):
        n = Network(rng, [1, 1, len(x)])
        w = np.full((2, 1, 1, 1), -0.0, np.float32) if w is None else w
        n.node("Conv", ["x", n.constant(w), n.constant(np.full(len(w), -0.0, np.float32) if b is None else b)], name="first", **attrs)
        if bounds:
            n.node("Clip", [n.t] + [n.constant(np.float32(v)) for v in bounds], name="bounds")
        return name, n, x
    ones, x = np.ones((1, 1, 1, 1), np.float32), [0.0, -0.0, 1.0, -1.0, np.nan, np.inf, -np.inf, 1e-42]
    # a sum of nothing but -0; it shows in the bias of the network for bytes
    yield one("zeros", x)
    for name, *bounds in (("zero", 0.0, 2.0), ("minus-zero", -0.0, 2.0), ("zero-above", -2.0, 0.0), ("minus-zero-above", -2.0, -0.0),
                          ("no-number", np.nan, 1.0), ("no-number-above", -1.0, np.nan), ("crossed", 1.0, -1.0), ("point", 0.5, 0.5)):
        yield one("bounds-" + name, x, *bounds, w=ones)
    yield one("ends", x, w=np.array([[[[3e38]]], [[[1e-45]]], [[[np.nan]]]], np.float32), b=np.array([3e38, 0, 1], np.float32))
    n = Network(rng, [1, 2, 4])
    n.node("MaxPool", ["x"], [1, 1, 2], kernel_shape=[2, 2], strides=[2, 2])
    yield "pool-zeros", n, [0.0, -0.0, np.nan, np.nan, -0.0, 0.0, np.nan, -1.0]
    n = Network(rng, [1, 2, 4])
    n.node("AveragePool", ["x"], [1, 1, 2], kernel_shape=[2, 2], strides=[2, 2])
    yield "average-zeros", n, [-0.0, -0.0, np.inf, -np.inf, -0.0, -0.0, 1.0, -1.0]
    name, n, x = one("norm", x, w=ones)
    s = [n.constant(np.array([v], np.float32)) for v in (2.0, 1.0, 0.5, -1.0)]
    n.node("BatchNormalization", [n.t] + s, name="norm")
    yield "norm-of-negative", n, x


def refused(rng):
    """Networks both programs must refuse."""
    def f32(*shape):
        return rng.normal(0, 1, shape).astype(np.float32)

    def then(op, inputs=(), init={}, **attrs):
        n = plain(rng)
        for name, a in init.items():
            n.init += blob(5, tensor(name, a))
        n.node(op, [n.t] + list(inputs), name="second", **attrs)
        return n

    def with_constant(data):
        n = plain(rng)
        n.init += blob(5, data)
        return n

    def with_inputs(*shapes):
        n = plain(rng)
        n.inputs = [value(name, s) for name, s in zip("xy", shapes)]
        return n
    yield "operator", plain(rng, "Convolution")
    yield "operator-later", then("LeakyRelu", alpha=0.1)
    yield "weights-channels", plain(rng, w=f32(3, 5, 3, 3))
    yield "weights-dims", plain(rng, w=f32(3, 2, 9))
    yield "weights-missing", plain(rng, inputs=["x", "nothing"])
    yield "weights-none", plain(rng, inputs=["x"])
    yield "weights-large", plain(rng, w=f32(3, 2, 7, 7))
    yield "weights-float64", plain(rng, w=rng.normal(0, 1, (3, 2, 3, 3)))
    yield "input-missing", plain(rng, inputs=["y", "w", "b"])
    yield "input-none", plain(rng, inputs=[])
    yield "bias-missing", plain(rng, inputs=["x", "w", "c"])
    yield "groups", plain(rng, w=f32(4, 1, 3, 3), group=2)
    yield "groups-0", plain(rng, group=0)
    yield "groups-negative", plain(rng, w=f32(3, 1, 3, 3), group=-1)
    yield "strides-0", plain(rng, strides=[0, 1])
    yield "strides-1", plain(rng, strides=[1])
    yield "dilations", plain(rng, dilations=[2, 2])
    yield "pads-negative", plain(rng, pads=[0, 0, -1, 0])
    yield "pads-2", plain(rng, pads=[1, 1])
    yield "auto-pad", plain(rng, auto_pad="SAME")
    yield "clip-bound", then("Clip", ["lo"])
    yield "clip-empty", then("Clip", ["lo"], {"lo": f32(0)})
    yield "add-size", then("Add", ["a"], {"a": f32(2)})
    yield "add-tensor", then("Add", ["x"])
    yield "norm-missing", then("BatchNormalization", ["s", "s", "s"], {"s": f32(3)})
    yield "pool-size", then("MaxPool")
    yield "pool-size-1", then("MaxPool", kernel_shape=[2])
    yield "pool-size-0", then("MaxPool", kernel_shape=[0, 2])
    yield "pool-large", then("MaxPool", kernel_shape=[9, 9])
    yield "pool-border", then("AveragePool", kernel_shape=[2, 2], pads=[1, 1, 1, 1])
    yield "matrix-size", then("Gemm", ["m"], {"m": f32(7, 5)})
    yield "matrix-dims", then("Gemm", ["m"], {"m": f32(48)})
    yield "matrix-turned", then("Gemm", ["m"], {"m": f32(48, 5)}, transA=1)
    yield "concat-axis", then("Concat", ["conv1"], axis=2)
    yield "concat-size", then("Concat", ["x"], axis=1)
    n = then("MaxPool", kernel_shape=[1, 1])
    n.node("Relu", [n.t], name="late")
    yield "relu-after-pool", n
    n = then("Relu")
    n.node("Relu", ["conv1"], name="two")
    yield "relu-read-twice", n
    yield "constant-size", with_constant(num(1, 7) + num(2, 1) + blob(8, "odd") + blob(9, bytes(8)))
    yield "constant-bytes", with_constant(num(1, 2) + num(2, 1) + blob(8, "odd") + blob(9, bytes(7)))
    yield "constant-negative", with_constant(num(1, -2) + num(2, 1) + blob(8, "odd") + blob(9, bytes(8)))
    yield "constant-elsewhere", with_constant(num(1, 2) + num(2, 1) + blob(8, "far") + num(14, 1))
    yield "constant-kind", with_constant(num(1, 2) + num(2, 10) + blob(8, "half") + blob(9, bytes(4)))
    yield "two-inputs", with_inputs([1, 2, 6, 6], [1, 2, 6, 6])
    yield "input-dims", with_inputs([2, 6])
    yield "input-batch", with_inputs([4, 2, 6, 6])
    n = plain(rng)
    n.t = "elsewhere"
    yield "output-missing", n


def odd(rng):
    """Wrong networks that the Rust program does not refuse when it reads them: it takes them, or stops with a panic."""
    n = Network(rng, [2, 6, 6])
    n.node("Concat", [], name="none")
    yield "concat-nothing", n
    yield "bias-short", plain(rng, b=np.ones(2, np.float32))
    yield "bias-long", plain(rng, b=np.ones(5, np.float32))
    yield "weights-whole-numbers", plain(rng, w=np.ones((3, 2, 3, 3), np.int64))
    n = plain(rng)
    n.init += blob(5, tensor("s", np.ones(2, np.float32)))
    n.node("BatchNormalization", [n.t] + ["s"] * 4, name="norm")
    yield "norm-short", n
    n = plain(rng)
    n.init += blob(5, tensor("m", rng.normal(0, 1, (48, 5)).astype(np.float32))) + blob(5, tensor("s", np.array([48, 3], np.int64)))
    n.node("Reshape", ["m", "s"], name="shape")
    n.node("Gemm", ["conv1", n.t], name="product")
    yield "reshape-size", n


def texts(rng, count):
    """Numbers as they may stand in meta.json: short ones, long ones, exactly between two floats, and what is not a number."""
    for x in rng.integers(0, 1 << 32, count, np.uint64).astype(np.uint32).view(np.float32).tolist() + rng.normal(0, 100, count).tolist():
        a = np.float32(x)
        if not np.isfinite(a) or abs(a) > 3.4e38:
            continue
        middle = (Decimal(float(a)) + Decimal(float(np.nextafter(a, np.float32(np.inf))))) / 2
        yield from (repr(x), str(a), f"{a:.3f}"[:60], f"{a:e}", str(middle), str(middle) + "1", str(middle)[:-1])
    yield from ("", "+1", "-1", "+-1", ".5", "5.", ".", "1e5", "1E5", "1e+5", "1e-5", "1e", "1e400", "1e-400", "-1e400", "-0", "0x10",
                "1_000", " 1", "1 ", "inf", "-inf", "INF", "infinity", "Infinity", "nan", "NaN", "-nan", "+nan", "nano", "1,5", "1.5.5",
                "00012", "1" * 50, "0." + "0" * 50 + "1", "3.4028235e38", "3.4028236e38", "3.40282357e38", "1.4e-45", "7e-46", "7.1e-46")


def main():
    folder, count, seed = sys.argv[1], int((sys.argv + ["60"])[2]), int((sys.argv + ["", "1"])[3])
    os.makedirs(folder, exist_ok=True)
    table = open(f"{folder}/networks.txt", "w")
    getcontext().prec = 200
    open(f"{folder}/texts.txt", "w").write("".join(x + "\n" for x in texts(np.random.default_rng([seed, 1 << 21]), 100 * count)))

    def put(name, data, colours=2, x=None, has=()):
        open(f"{folder}/{name}.onnx", "wb").write(data)
        open(f"{folder}/{name}.f32", "wb").write(numbers(rng, 800) if x is None else x)
        mean = np.zeros(colours) if rng.random() < 0.5 else rng.uniform(0, 255, colours)
        both = (",".join(repr(float(np.float32(v))) for v in l) for l in (mean, rng.uniform(0.001, 0.1, colours)))
        open(f"{folder}/{name}.args", "w").write(" ".join(both))
        table.write(f"{name}: {', '.join(has)}\n")

    for k in range(count):
        rng = np.random.default_rng([seed, k])
        n = random_network(rng)
        data, special = n.bytes(), k % 5 == 4
        put(f"net{k:04}", data, n.first[0], numbers(rng, int(np.prod(n.first)), special), n.has + ["special numbers"] * special)
        put(f"cut{k:04}", data[:int(rng.integers(1, len(data)))])
        for j in range(4):
            at = int(rng.integers(len(data)))
            put(f"hit{k:04}-{j}", data[:at] + bytes([data[at] ^ int(rng.integers(1, 256))]) + data[at + 1:], n.first[0])
    rng = np.random.default_rng([seed, 1 << 20])
    for name, n, x in corners(rng):
        put(f"net-{name}", n.bytes(), 1, np.array(x, "<f4").tobytes(), n.has)
    for name, n in refused(rng):
        put(f"bad-{name}", n.bytes())
    put("bad-no-output", plain(rng).bytes(outputs=[]))
    put("bad-empty", b"")
    put("bad-other-file", b"\x89PNG\r\n\x1a\n" + bytes(50))
    for name, n in odd(rng):
        put(f"odd-{name}", n.bytes())


if __name__ == "__main__":
    main()
