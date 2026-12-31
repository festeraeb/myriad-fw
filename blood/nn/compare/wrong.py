#!/usr/bin/env python3
# p4-ok: shows faults of our own reader with the network writer next to it (networks.py) and numpy; no program here does that
"""wrong.py FOLDER: valid networks that both programs read without a message and compute wrong. numpy gives the right answers.

Prints for the Rust and the Blood program: right, off by how much of the largest number, how many numbers, or the refusal. The first
network is a control and must be right. Once the reader is corrected, all of them should be right or refused."""
import os, subprocess, sys
import numpy as np

sys.dont_write_bytecode = True
from networks import Network, blob, tensor  # noqa: E402

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PROGRAMS = {"Rust": [os.environ.get("RUST", f"{HERE}/tmp/ref/bin") + "/net"], "Blood": [f"{HERE}/out/shave-nn", "net"]}
rng = np.random.default_rng(7)
NORM = {"s": [0.5, 2, 1.5, 1], "shift": [0.3, -0.2, 0.1, 0], "mean": [0.2, 0.1, -0.4, 0], "variance": [1, 0.5, 2, 1]}
CONSTANTS = {name: np.array(v, np.float32) for name, v in {
    "w": rng.normal(0, 1, (4, 2, 3, 3)), "b": rng.normal(0, 1, 4), "columns": rng.normal(0, 1, (1, 1, 1, 4)), "half": [0.5], **NORM}.items()}
CONSTANTS["wide"] = np.array([1, 4, 2, 8])


def conv(x):
    """4 channels of 4 x 4 from 2 of 6 x 6."""
    one = lambda w, b: [[(w * x[:, i:i + 3, j:j + 3]).sum() + b for j in range(4)] for i in range(4)]
    return np.array([one(w, b) for w, b in zip(CONSTANTS["w"].astype(float), CONSTANTS["b"].astype(float))])


def norm(y):
    s, shift, mean, variance = (np.array(v)[:, None, None] for v in NORM.values())
    return (y - mean) * s / np.sqrt(variance + 1e-5) + shift


def relu(y):
    return np.maximum(y, 0)


def softmax(y):
    return np.exp(y) / np.exp(y).sum(0)


# name: nodes behind the convolution conv1 (operation, inputs, attributes); the right answer from what comes out of conv1
CASES = {
    "batch norm, relu (control)": ([("BatchNormalization", ["conv1", *NORM]), ("Relu", ["batchnormalization2"])], lambda y: relu(norm(y))),
    "relu, batch norm": ([("Relu", ["conv1"]), ("BatchNormalization", ["relu2", *NORM])], lambda y: norm(relu(y))),
    "relu, add": ([("Relu", ["conv1"]), ("Add", ["relu2", "half"])], lambda y: relu(y) + 0.5),
    "relu of a second name": ([("Identity", ["conv1"]), ("Relu", ["identity2"]), ("Concat", ["relu3", "conv1"], {"axis": 1})],
                              lambda y: np.concatenate([relu(y), y])),
    "add along the columns": ([("Add", ["conv1", "columns"])], lambda y: y + CONSTANTS["columns"][0]),
    "mean over the channels": ([("ReduceMean", ["conv1"], {"axes": [1]})], lambda y: y.mean(0)),
    "softmax, pool": ([("Softmax", ["conv1"], {"axis": 1}), ("MaxPool", ["softmax2"], {"kernel_shape": [1, 1]})], softmax),
    "two clips apart": ([("Clip", ["conv1"], {"min": 0.0, "max": 1.0}), ("Clip", ["clip2"], {"min": 2.0, "max": 3.0})],
                        lambda y: np.clip(np.clip(y, 0, 1), 2, 3)),
    "other rows and columns, pool": ([("Reshape", ["conv1", "wide"]), ("MaxPool", ["reshape2"], {"kernel_shape": [2, 1], "strides": [2, 1]})],
                                     lambda y: y.reshape(4, 2, 8).max(1)),
}


def main():
    folder = sys.argv[1]
    os.makedirs(folder, exist_ok=True)
    x = rng.normal(0, 1, (2, 6, 6)).astype("<f4")
    x.tofile(f"{folder}/input.f32")
    for name, (nodes, answer) in CASES.items():
        n = Network(rng, [2, 6, 6])
        n.init = b"".join(blob(5, tensor(k, a)) for k, a in CONSTANTS.items())
        for op, inputs, *attrs in [("Conv", ["x", "w", "b"])] + nodes:
            n.node(op, inputs, [4, 4, 4], name=op, **(attrs[0] if attrs else {}))
        file = f"{folder}/{name.replace(' ', '-')}.onnx"
        open(file, "wb").write(n.bytes())
        right, said = answer(conv(x.astype(float))).ravel(), []
        for who, program in PROGRAMS.items():
            r = subprocess.run(program + [file, f"{folder}/input.f32"], capture_output=True, text=True)
            y = np.array(r.stdout.split(), float)
            if r.returncode:
                said.append(f"{who} refuses: {r.stderr.strip()}")
            elif len(y) != len(right):
                said.append(f"{who} gives {len(y)} numbers instead of {len(right)}")
            else:
                far, most = np.abs(y - right).max(), np.abs(right).max()
                said.append(f"{who} right" if far < 1e-5 * most else f"{who} off by {far:.3g} of {most:.3g}")
        print(f"{name}: {', '.join(said)}")


main()
