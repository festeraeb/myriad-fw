#!/usr/bin/env python3
# p4-ok: runs our two compilers with odd spellings; glue for the comparison only
"""odd.py FOLDER: digits with ranges.txt, options and meta.json in odd spellings, through both compilers: the same file or the same words."""
import json, os, shutil, subprocess, sys

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUST = os.path.join(HERE, os.environ.get("RUST", "tmp/ref/bin"))
NETS = os.path.join(HERE, os.environ.get("NETS", "../nets"))
folder, wrong = sys.argv[1], 0
os.makedirs(folder, exist_ok=True)
for f in ("model.onnx", "meta.json"):
    shutil.copy(f"{NETS}/digits/{f}", folder)
good = open(f"{NETS}/digits/ranges.txt", encoding="utf8").read()
lines = good.splitlines()
kind, number, bits = lines[0].split()[:3]


def run(program, out, options):
    """The file, or the exit code and the last words."""
    if os.path.exists(out):
        os.remove(out)
    # Rust fills the memory with a piece at the end of the addresses
    r = subprocess.run(["prlimit", "--as=4000000000", "timeout", "15"] + program + options, capture_output=True, text=True)
    if r.returncode == 0:
        return open(out, "rb").read()
    text = (r.stderr.strip().splitlines() or [""])[-1].removeprefix("Error: ").strip('"').replace('\\"', '"').replace("\\u{feff}", "\ufeff")
    return r.returncode, text.split(" (os error")[0].strip()


def both(name, text, options=()):
    global wrong
    options = list(options)
    with open(f"{folder}/ranges.txt", "wb") as f:
        f.write(text if isinstance(text, bytes) else text.encode())
    a, b = f"{folder}/a.shvn", f"{folder}/b.shvn"
    r = run([f"{RUST}/model", folder, "0", f"save={a}"], a, options), run([f"{HERE}/out/shave-nn", "compile", folder, b], b, options)
    show = ["a file" if isinstance(x, bytes) else x for x in r]
    if r[0] == r[1]:
        print("same     ", repr(name), show[0])
    elif options and show[1] == (1, f"unknown option {options[0]}"):
        print("stricter ", repr(name), show[0], show[1])
    elif "ffffffff" in name and show[0][0] in (124, 134, -6):
        print("no end   ", repr(name), "in Rust;", show[1])
    else:
        wrong += 1
        print("DIFFERENT", repr(name), show[0], show[1])


both("as it is", good)
for name, end in (("CR LF", "\r\n"), ("CR", "\r"), ("nothing", "")):
    both(f"lines end with {name}", end.join(lines))
for space in "\t", "\u3000", "\u00a0", "\u0085", "\x0b\x0c", "\x1c", "\u200b":
    both(f"space is {space!a}", good.replace(" ", space))
first = lambda *words: "\n".join([" ".join(words)] + lines[1:])
for n in "+0", "-0", "00", "0x0", "", "1", "18446744073709551616", "0_0":
    both(f"number {n!r}", first(kind, n, bits))
for n in ("+" + bits, "-" + bits, "0" + bits, "00000000000" + bits, "1" + bits, bits.upper(), "g", "7fc00000", "ffc00000", "7f800000", "ff800000",
          "80000000", "00000001", "00000000", "bf800000", "7f7fffff", "0x3f80", "3f8_0"):
    both(f"bits {n!r}", first(kind, number, n))
both("Tensor", first("Tensor", number, bits))
for name, text in (("two words more", good + "tensor 7\n"), ("other words", good + "hello there world\n"), ("a remark", good + "# a remark is long\n"),
                   ("a mark for the order of bytes", "\ufeff" + good), ("empty", ""), ("no text", b"tensor 0 \xff\n"), ("zero at the end", good + "\0")):
    both(name, text)
for o in ("weights=+3", "weights=", "weights=3 ", "weights=0", "weights=-1", "weights=1e1", "weights=\uff13", "strips=", "strips=conv1", "strips=conv1,pool1",
          "strips=conv1,pool1,+2", "strips=conv1,pool1,2,3", "strips=,,2", "bytes=", "bytes=pool1", "bytes=x", "more=", "more=70180000", "more=70180000,",
          "more=0x70180000,701f4000", "more=+70180000,701f4000", "more=701f4000,70180000", "more=70180001,701f4000", "more=70000000,70200000",
          "more=0,ffffffff", "more=ffffff00,ffffffff", "more=70180000,1701f4000", "more=70180000,701f4000,1", "more=70180000,70180000", "calibrate=0",
          "calibrate=+0", "calibrate=", "calibrate=x", "halff", "half=", "timing=1", "TIMING"):
    both(o, good, [o])
for o in (["weights=3", "weights=4"], ["more=70180000,701a0000", "more=701b0000,701f4000"], ["bytes=conv1", "bytes=pool1"], ["strips=conv1,pool1,2", "strips=conv1,pool1,4"]):
    both(" ".join(o), good, o)
# facts for whoever reads the answers, in any order and as text or number: they go into the file always in the same order
meta = json.load(open(f"{folder}/meta.json", encoding="utf8"))
boxes = {"overlap": 0.5, "box_unit": 8, "box_function": "exp", "stride": 16, "bars": [0.5, 0.25]}
for more in ({"parts": 0.6}, {"parts": "0.6", "fit": "stretch"}, {"fit": "bars 114", "parts": 0.60}, {**boxes, "parts": 0.6, "fit": "crop 0.875"}, boxes,
             {"parts": None}, {"parts": [0.6]}, {"parts": "a\nb"}, {"parts": ""}, {"parts": 6e-1, "Parts": 1}, {"x": {"parts": 0.6}}):
    for order in {**meta, **more}, {**more, **meta}:
        json.dump(order, open(f"{folder}/meta.json", "w"))
        both(f"meta.json begins with {next(iter(order))}, has {more}", good)
sys.exit(wrong > 0)
