#!/usr/bin/env python3
# p4-ok: shows faults of our own Rust compiler with the network writer next to it (networks.py); no program here does that
"""faults.py FOLDER: the smallest networks known on which the Rust compiler panics, does not end, or writes a file that is wrong
or that nobody can load. Prints what it does and what the Blood port does. Once the Rust compiler is corrected, both should say the same."""
import json, os, resource, struct, subprocess, sys
import numpy as np

sys.dont_write_bytecode = True
from networks import Network, blob, tensor  # noqa: E402

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUST = os.environ.get("RUST", f"{HERE}/tmp/ref/bin")
rng = np.random.default_rng(3)


def conv(n, x, ins, outs, size, k=1, name=None, **attrs):
    """A convolution of tensor `x` with random weights; `size`: rows and columns of its output."""
    w = rng.normal(0, 0.3, (outs, ins, k, k)).astype(np.float32)
    return n.node("Conv", [x, n.constant(w), n.constant(np.zeros(outs, np.float32))], [outs, *size], name=name or f"conv{n.count}", **attrs)


def network(*size):
    n = Network(rng, list(size))
    n.rng = np.random.default_rng(1)
    return n


def behind():
    n = network(3, 8, 8)
    y = conv(n, "x", 3, 8, (8, 8), name="conv1")
    conv(n, y, 8, 16, (8, 8), name="conv2")
    n.size = [8, 8, 8]
    return n, [y]


def joined():
    n = network(3, 8, 8)
    a, b = conv(n, "x", 3, 8, (8, 8), name="conv1"), conv(n, "x", 3, 8, (8, 8), name="conv2")
    n.node("Concat", [a, b], [16, 8, 8], name="both", axis=1)
    n.size = [8, 8, 8]
    return n, [a]


def flat():
    n = network(1, 1, 257)
    conv(n, "x", 1, 8, (1, 257), name="conv1")
    return n, None


def deep():
    n = network(1, 8, 8)
    y = conv(n, "x", 1, 8, (8, 8), name="conv1")
    conv(n, y, 8, 8, (11, 8), name="conv2", pads=[0, 0, 3, 0])
    return n, None


def nothing():
    n = network(1, 8, 8)
    conv(n, "x", 1, 8, (8, 8), name="conv1")
    n.node("Relu", [n.t], name="relu")
    n.node("MaxPool", [n.t], [8, 11, 11], name="pool", kernel_shape=[2, 2], pads=[2, 2, 2, 2])
    return n, None


def stops():
    n = network(1, 48, 8)
    y = conv(n, "x", 1, 8, (48, 8), name="conv1")
    for k in range(2, 7):
        y = conv(n, y, 8, 8, (48, 8), name=f"conv{k}")
    return n, None


def row():
    n = network(8, 1, 256)
    conv(n, "x", 8, 1024, (1, 256), name="conv1")
    return n, None


def huge():
    n = network(1, 32768, 32768)
    conv(n, "x", 1, 8, (64, 64), name="conv1", strides=[512, 512])
    return n, None


def full():
    n = network(8, 2, 2)
    t, before = "x", 8
    for k, c in enumerate((144, 400, 464)):
        w = [n.constant(np.full((c, before, 1, 1), 0.5, np.float32)), n.constant(np.zeros(c, np.float32))]
        t, before = n.node("Conv", [t, *w], [c, 2, 2], name=f"conv{k + 1}"), c
    return n, None


def strip():
    n = network(1, 8, 8)
    y = conv(n, "x", 1, 8, (8, 8), name="conv1")
    n.node("MaxPool", [y], [8, 4, 4], name="pool1", kernel_shape=[2, 2], strides=[2, 2])
    return n, None


def dead():
    n = network(3, 8, 8)
    a, b = conv(n, "x", 3, 8, (8, 8), name="conv1"), conv(n, "x", 3, 8, (8, 8), name="conv2")
    conv(n, a, 8, 24, (8, 8), name="conv3")
    n.node("Concat", [a, b], [16, 8, 8], name="both", axis=1)
    return n, None


def alone():
    n = network(8, 4, 4)
    y = conv(n, "x", 8, 8, (4, 4), name="conv1")
    n.node("Add", [n.constant(np.zeros((1, 8, 1, 1), np.float32))], name="add")
    return n, None


def empty():
    n = network(3, 8, 8)
    n.node("Conv", ["x", n.constant(np.zeros((8, 3, 0, 0), np.float32))], [8, 9, 9], name="conv1")
    return n, None


def small():
    n = network(3, 8, 8)
    conv(n, "x", 3, 8, (8, 8), name="conv1")
    return n, None


def thin():
    n = network(8, 1, 1)
    y = n.node("Conv", ["x", n.constant(np.full((128, 8, 1, 1), 100, np.float32))], [128, 1, 1], name="conv1")
    y = n.node("Conv", [y, n.constant(np.full((128, 1, 1, 1), 0.003, np.float32))], [128, 1, 1], name="conv2", group=128)
    n.node("Conv", [y, n.constant(np.ones((8, 128, 1, 1), np.float32))], [8, 1, 1], name="conv3")
    return n, None


def far():
    n = network(8, 1, 1)
    y = n.node("Conv", ["x", n.constant(np.full((8, 8, 1, 1), 1e10, np.float32))], [8, 1, 1], name="conv1")
    n.node("Conv", [y, n.constant(np.zeros((8, 8, 1, 1), np.float32)), n.constant(np.full(8, 1000, np.float32))], [8, 1, 1], name="conv2")
    return n, None


def one(n, y, w, b=0.0, **attrs):
    """A convolution of 1 x 1 with these weights, `b` added everywhere; or a depthwise one for a list of weights."""
    w = np.array(w, np.float32)
    attrs |= {"group": len(w)} if w.ndim == 1 else {}
    w = w.reshape(len(w), -1, 1, 1)
    return n.node("Conv", [y, n.constant(w), n.constant(np.full(len(w), b, np.float32))], [len(w), *n.size[1:]], name=f"conv{n.count}", **attrs)


def steps():
    n = network(8, 1, 1)
    y = one(n, "x", np.full((256, 8), 0.125))
    w = np.full((256, 256), 0.3)
    w[:, 0] = 1
    one(n, one(n, y, w), np.ones((8, 256)))
    return n, None


def beside():
    n = network(8, 1, 1)
    w = np.full((128, 8), 0.125)
    w[0] *= 50000
    y = one(n, one(n, "x", w), [1e-5] + [0.5] * 127)
    w = np.ones((8, 128))
    w[0, 1:] = 0
    one(n, y, w)
    return n, None


def capped():
    n = network(8, 1, 2)
    y = one(n, one(n, "x", np.full((8, 8), 1e10)), np.full((8, 8), 1e6))
    y = n.node("Clip", [y], min=0.0, max=6.0)
    n.node("GlobalAveragePool", [y], [8, 1, 1])
    return n, None


def added():
    n = network(8, 1, 2)
    y = one(n, "x", np.full((8, 8), 1e6))
    y = one(n, y, np.full((8, 8), 300.0), 3.0)
    n.node("Clip", [y], min=0.0, max=6.0)
    return n, None


def none():
    n = network(3, 8, 8)
    w = np.full((8, 3, 1, 1), 0.5, np.float32)
    w[0, 1] = np.nan
    n.node("Conv", ["x", n.constant(w)], [8, 8, 8], name="conv1")
    return n, None


# what, network, options, lines of ranges.txt (none: measured from pictures)
CASES = [
    ("a layer behind the output (right: 8 x 8 x 8 numbers)", behind, [], None),
    ("an output that is joined with another tensor too (right: 8 x 8 x 8 numbers)", joined, [], None),
    ("a picture of 1 x 257 pixels", flat, [], None),
    ("11 strips of 11 rows, the last 3 of them border", deep, ["strips=conv1,conv2,11"], None),
    ("a max pool with windows that see nothing but border", nothing, [], None),
    ("288 stops", stops, ["timing", "strips=conv1,conv6,48"], None),
    ("one row that does not fit (the reason is missing)", row, [], None),
    ("a picture of 32768 x 32768 pixels", huge, [], (2, 1)),
    ("weights that fill two slices to less than 1 KB", full, [], (4, 3)),
    ("ranges.txt with a line too few", flat, [], (1, 1)),
    ("ranges.txt with a line too many", deep, [], (4, 2)),
    ("9 strips of an answer with 4 rows", strip, ["strips=conv1,pool1,9"], None),
    ("a layer nobody reads behind the parts of the answer (right: 16 x 8 x 8 numbers)", dead, [], None),
    ("a sum of one tensor, a constant", alone, [], None),
    ("a convolution of 8 x 3 x 0 x 0 weights", empty, [], None),
    ("weights in more slices than a number has", small, ["weights=18432"], None),
    ("memory at the end of the addresses", small, ["more=ffffff00,ffffffff"], None),
    ("a weight that is no number, ranges given", none, [], (2, 1)),
]


# networks whose files are the same and give wrong numbers: what, network, picture, right answer
NUMBERS = [
    ("800 times 0.003 in a depthwise layer, 128 of them added up", thin, [1] * 8, "8 times 307.2"),
    ("a layer that adds 1000 to nothing, behind numbers of 1e10", far, [1] * 8, "8 times 1000"),
    ("256 channels to 256 to 8, weights 1 and 0.3: the weights in between have few steps", steps, [1] * 8, "8 times 19840"),
    ("50000 x 0.00001 in a depthwise layer beside 1 x 0.5, then 128 of them added up", beside, [1] * 8, "0.5 and 7 times 64"),
    ("numbers of 1e17 cut off at 6, then their average", capped, [1] * 16, "8 times 6"),
    ("3 added to nothing, where other pixels have 2e10 and are cut off at 6", added, [1, 0] * 8, "6 and 3 in turns"),
]


def said(program, folder, out, options):
    """What became of it: the size of the answer in the file, and whether it can be loaded; or the last words."""
    if os.path.exists(out):
        os.remove(out)
    try:
        r = subprocess.run(program + options, capture_output=True, text=True, timeout=10,
                           preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_AS, (4 << 30, 4 << 30)))
    except subprocess.TimeoutExpired:
        return "does not end in 10 s"
    text = (r.stderr.strip().splitlines() or [""])
    if r.returncode == 101:
        return "panics: " + next((l for l in text if not l.startswith(("thread", "note:"))), text[0])
    if r.returncode < 0:
        return "is stopped at 4 GB: " + text[0]
    if r.returncode:
        return text[-1]
    w = struct.unpack("<43I", open(out, "rb").read(172))
    # the picture is the wrong one, but the file is loaded before anybody looks at it
    look = subprocess.run([f"{RUST}/shave12", "look", "model", "-", out, os.path.join(folder, "none.jpg")], capture_output=True, text=True).stderr
    bad = next((l.split(": ", 2)[-1] for l in look.splitlines() if "damaged" in l or "cut off" in l), None)
    return f"a file with an answer of {w[34]} x {w[35]} x {w[36]} numbers" + (f", and shave12 says: {bad}" if bad else "")


def main():
    different = False
    for k, (what, make, options, ranges) in enumerate(CASES):
        folder = os.path.join(sys.argv[1], str(k))
        os.makedirs(f"{folder}/inputs", exist_ok=True)
        n, outputs = make()
        with open(f"{folder}/model.onnx", "wb") as f:
            f.write(n.bytes(outputs))
        c = n.first[0]
        json.dump({"mean": [0.0] * c, "scale": [1.0] * c}, open(f"{folder}/meta.json", "w"))
        if ranges:
            bits = struct.pack(">f", 1.0).hex()
            lines = [f"{kind} {i} {bits} # 1" for kind, count in zip(("tensor", "sum"), ranges) for i in range(count)]
            open(f"{folder}/ranges.txt", "w").write("\n".join(lines) + "\n")
        else:
            for i in range(4):
                rng.integers(0, 2, n.first).astype("<f4").tofile(f"{folder}/inputs/{i:03}.f32")
        out = f"{folder}/out.shvn"
        print(f"{what} {' '.join(options)}")
        print("    Rust:  ", said([f"{RUST}/model", folder, "0", f"save={out}"], folder, out, options))
        print("    Blood: ", said([f"{HERE}/out/shave-nn", "compile", folder, out], folder, out, options), flush=True)
    for what, make, picture, right in NUMBERS:
        folder = os.path.join(sys.argv[1], make.__name__)
        os.makedirs(f"{folder}/inputs", exist_ok=True)
        n, _ = make()
        open(f"{folder}/model.onnx", "wb").write(n.bytes())
        json.dump({"mean": [0.0] * 8, "scale": [1.0] * 8}, open(f"{folder}/meta.json", "w"))
        np.array(picture, "<f4").tofile(f"{folder}/inputs/000.f32")
        print(f"{what} (right: {right})")
        made = {"Rust": [f"{RUST}/model", folder, "0", "calibrate=1", f"save={folder}/rust.shvn"],
                "Blood": [f"{HERE}/out/shave-nn", "compile", folder, f"{folder}/blood.shvn", "calibrate=1"]}
        for name, program in made.items():
            out = f"{folder}/{name.lower()}.shvn"
            if os.path.exists(out):
                os.remove(out)
            subprocess.run(program, check=True, capture_output=True)
            print(f"    {name + ':':7}", subprocess.run([f"{HERE}/tmp/target/release/facts", "answer", folder, out], check=True, capture_output=True, text=True).stdout.strip(), flush=True)
        same = open(f"{folder}/rust.shvn", "rb").read() == open(f"{folder}/blood.shvn", "rb").read()
        print("    the same file" if same else "    DIFFERENT files", flush=True)
        different |= not same
    sys.exit(different)


main()
