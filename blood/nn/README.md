# The network compiler for the Movidius NCS1 in Blood

`shave-nn` turns a small neural network (an ONNX file) into one file (`.shvn`) that our open firmware runs on the Movidius NCS1 stick.
The chip on it, a Myriad 2 MA2450, has 12 vector cores called SHAVEs and 2 MB of fast memory. The compiler decides where everything lies
in that memory and writes the list of work for the 12 cores.

It is a port of the Rust crates `shave-asm` and `shave-nn` of this repository as of commit 897d774; [docs/NETWORKS.md](../../docs/NETWORKS.md)
is the guide for the whole. It uses [Blood](https://github.com/anomalyco/blood) 0.0.26, its standard library and one function of the C
maths library. The measure: for the same input the same bytes. State of 2026-12-30: wherever both
programs wrote a file it was the same, byte for byte ([Proof](#proof)); some options and networks are refused only here (below). What it compiles runs on the stick (2026-12-31: also weights of 4, 2 and 1 bits, and weights in the 512 MB); the comparisons use the model of the chip.

## Commands

    ./build.sh                                  writes src/data.blood, checks, tests, builds out/shave-nn
    out/shave-nn compile FOLDER OUT.shvn        a network for the stick; the folder holds model.onnx, meta.json and ranges.txt or pictures
        more=70180000,701f4000                  also use the memory above the slices (needs the `top` firmware)
        timing                                  stop after every step, to measure it
        calibrate=N                             measure the largest values with N pictures instead of reading ranges.txt
        ddr                                         weights in the 512 MB outside the slices (needs the `far` firmware)
        weights=N strips=LAYER,LAYER,N bytes=TENSOR half unpacked        only to try something else than what is chosen
    out/shave-nn net FILE.onnx [INPUT.f32]      its layers, or its answer on the CPU
    out/shave-nn ranges FOLDER [N]              what belongs into ranges.txt; with N measured with N pictures
    out/shave-nn asm FILE.shv [ADDRESS] [OUT.bin]       a program for the SHAVEs as bytes, with labels and cycles
    compare/compare.sh [short]                  everything against the Rust program

Exit code 0, 1 with a message, 64 for wrong arguments. A kernel other than the driver uses a label of the driver, so `asm` wants both:
`cat ../../kernels/00-driver.shv ../../kernels/05-dw9.shv > x.shv`.

## Files

Same names as in Rust, also for functions, so that a change there can be found here. Lines without tests:

| Blood | lines | Rust | lines | |
|---|---|---|---|---|
| `src/isa.blood` | 264 | `isa.rs` | 264 | the table of instructions; writes and reads a packet |
| `src/asm.blood` | 215 | `asm.rs` | 208 | text to bytes |
| `src/f16.blood` | 50 | `f16.rs` | 78 | 16-bit floats |
| `src/onnx.blood` | 296 | `onnx.rs` | 285 | the ONNX file: nodes and constants |
| `src/net.blood` | 720 | `net.rs` | 605 | the network as a short list of layers; computes it on the CPU |
| `src/folder.blood` | 373 | `folder.rs` | 281 | a folder with a network, its facts and pictures; reads JSON |
| `src/plan.blood` | 440 | `plan.rs` | 457 | the records of work for one layer, its tables and weights |
| `src/strips.blood` | 257 | `strips.rs` | 244 | layers too large for the memory, computed in strips of rows |
| `src/compile.blood` | 752 | `compile.rs` | 771 | stores, factors, addresses; puts it all together |
| `src/image.blood` | 205 | `image.rs` | 235 | the file: writes, reads, checks |
| all ten | 3572 | | 3428 | |
| `src/kernels.blood` | 70 | `kernels.rs` | | which kernels a network needs, and 12 copies of them. The generator of the kernels stays in Rust |
| `src/main.blood`, `src/listing.blood`, `src/text.blood` | 200 | `examples/` | | the commands, what `asm` prints, failures and numbers as text |
| `src/data.blood` | | | | the texts of `isa/` and `kernels/`, made by `data.sh`. Never edit it |

`isa/` and `kernels/` are those of this repository, the same for both compilers. The tests have 1432 lines. `tests/kernels.sha256` and `tests/networks.txt` hold what
the Rust program makes; the comparisons write them anew.

## From a network to a file

1. `net` folds batch norms, biases and activations into convolutions and pools. `folder` measures the largest values.
2. `compile.arrange` gives every tensor a store with a border of zeros, and a factor that keeps sums inside 16-bit floats.
3. `compile.layout` places programs, tables, work list and weights; what is left is for tensors.
4. If the tensors do not fit, `strips.choose` tries all divisions of the layers into groups, each in as few strips as fit, with and
   without tensors of 1 byte per value, and takes the one with the fewest cycles; of equal ones the first.
5. `compile.place` gives the stores addresses, `compile.pass` writes the records, `image` the file.

## Proof

`blood test`: 99 tests, no Rust needed. When there were 89 we put 43 mistakes into the compiler, one at a time. The tests noticed 40; of the
other three two change nothing in the result and one only a tie with one cycle between. Of 11 mistakes in the lines that are new since 359e35f
they notice all. The Rust test of the very different channels runs in the model of the chip; here the test looks at the factors, and
`faults.py` at the answers.

`compare/compare.sh` (2.5 minutes on a quiet machine, 13 on a very busy one; at most 6 processes) runs both programs side by side. The first time
`compare/reference.sh` builds the Rust programs from the tree named in `compare/rust/Cargo.toml` into `tmp/ref/bin`. On 2026-12-30: 233
lines the same, 5 stricter, none different. It needs cargo, python3 with numpy, `NETS=`, a folder
with the networks digits, person and squeezenet11, and `LARGE=`, a folder with five larger networks of random weights. Neither is in the repository. The parts run alone too:

* `compiler.sh [NETWORKS]`: digits, person, squeezenet11 and five networks with random weights, each with and without `more=` and `timing`,
  and with other options; odd options; 160 random networks with 10 sets of options each (775 files the same, 825 refusals with the same
  words); damaged files. Then files made here run in the model of the chip: 141 of random networks, at most 0.0069 away from the answers
  of 32-bit floats, and `shave12 look` with a photo of a dog: person and squeezenet11 (it says Samoyed).
* `wide.sh [FROM] [TO] [chip|layers]` (not part of compare.sh): random networks from another source, like real ones: pictures of 8x8 to
  224x224, up to 25 layers and more, 8 to 512 channels, joins of all kinds, weights from 1e-4 to 1e3, a quarter of them too large or not
  allowed. Networks 0 to 999, 3 sets of options each: 2255 times the same file, 745 times the same refusal, none different. (The compiler of 359e35f, against the Rust program of 6ef270a: 511 files of the first 500 networks differ.) With `chip`
  they run in the model of the chip, 1419 files of 490 networks. Those with weights of ordinary size and `half` were at most 0.63 % off (40
  files of the first 500 networks, measured with 8ae9b5e). With bytes, or with weights of very different size, some answers are far off, in both programs alike; `layers`
  compares every layer alone and names those that lose more than rounding may, with `WHY=1` before `facts layers` also why (28 of 231 networks, 35 in 359e35f, 48 in 8ae9b5e; the reasons are under
  [Wrong in the Rust program](#wrong-in-the-rust-program)).
* `odd.py FOLDER`: `ranges.txt` and options in 86 odd spellings, and `meta.json` with facts for the boxes, `fit` and `parts` in many orders.
* `reader.sh [COUNT]`: layers, answers, checksums of all weights and tensors, ranges; random, broken and once wrongly read networks.
* `assembler.sh`: all kernels at 9 addresses, 35 240 random packets and texts with mistakes, every 32-bit float to 16 bits.
* `numbers.sh` (6 minutes, not part of compare.sh): the text of every 32-bit float.
* `faults.py FOLDER`: see below. It ends with exit code 1 if a file with wrong numbers is not the same in both.

`same` means the same bytes or the same words. `stricter`: only Blood refuses. `DIFFERENT` or `WRONG` makes the exit code 1.

## What differs from Rust

* What Rust gets wrong is refused with a message or done right, see the next section, except for wrong numbers. Unknown options are refused, too;
  Rust ignores them.
* Addresses have 64 bits and rows a sign, so nothing wraps around. Rust uses 32 bits and `usize`.
* One thread; Rust tries the sets of 1-byte tensors on several.
* `Error: words` where Rust prints `Error: "words"`; no error numbers of the system; "is not UTF-8" in other words.
* Two mistakes in the instruction table are refused only here: a field outside the instruction, and `0x` twice.
* Not here: running a network in the model of the chip, and `Stop.made`, `Port.span`, `picture`, `own`, `values`, which only that needs.
  [`../host`](../host/README.md) has what the host needs.

## Wrong in the Rust program

`python3 compare/faults.py tmp/faults` makes the smallest networks we know and shows what both do. All wrong refusals and panics we found
in 92744c9 and 8ae9b5e are gone; both programs say the same in every case. Two of the four wrong numbers known in 359e35f are right in
6ef270a: 50000 x 0.00001 beside 1 x 0.5 in a depthwise layer, and the average of numbers of 1e17 cut off at 6. What is left is **the same
here**, or files would differ:

| Case | Answer | Right |
|---|---|---|
| 256 channels to 256 to 8, weights 1 and 0.3 | 20656 | 19840 (with `half` 19856, measured with 359e35f) |
| 3 added to nothing, where other pixels have 2e10 and are cut off at 6 | 0 | 3 |

Both come from the one factor each tensor has, and from `scale` (with `keep_weights` here), which chooses it:

* Few steps: weights get fewer steps when the output has a much smaller factor than the input, because the unit is then `input / output /
  8192`. The input could be stored smaller, but `scale` stops at 4 / largest value, and the picture cannot change at all.
* A number to add is lost where it times the factor of the input / unit is below 2^-14.

`wide.sh 0 500 layers`: 28 of 231 networks have a layer that loses more than rounding may, 38 layers together. 27 of the 28 had one in
359e35f, too; 417 is new (a unit 102 times larger). 271 had the bad average; now two of its other layers lose the number they add and give 0 instead of 6. In 23 networks a layer is off by more than 1 % of its largest number, in 11 by more than 20 %
(359e35f: 30 and 15). None is the rounding of weights to 8 bits: that is allowed for. The last row is the rounding of 16-bit sums. digits, person
and squeezenet11 have no such layer (at most 0.23, 0.41 and 0.36 of what rounding may do).

| Reason | Network: layer (difference in % of the largest number of the layer) |
|---|---|
| few steps, 27 | 6: conv53 (36.88), 6: conv65 (44.97), 6: conv7 (1.46), 60: conv58 (0.96), 62: conv39 (2.76), 66: conv45 (2.97), 108: conv106 (1.73), 108: conv18 (1.11), 123: conv24 (15.57), 162: conv41 (30.25), 186: conv47 (2.55), 244: conv78 (0.58), 271: conv42 (88.23), 272: conv11 (61.56), 283: conv58 (6.05), 283: conv7 (7.65), 291: conv12 (36.05), 323: conv53 (100), 334: conv46 (44.61), 337: conv32 (7.85), 360: conv30 (100), 374: conv60 (1.45), 417: conv6 (6.74), 450: conv62 (8.81), 489: conv13 (69.77), 489: conv17 (99.98), 494: conv34 (4.57) |
| few steps, behind the picture, 4 | 47: conv2 (4.9), 123: conv2 (100), 166: conv2 (15.84), 374: conv2 (1.91) |
| number to add lost, 5 | 2: conv39 (49.69), 123: conv8 (0.02), 271: conv72 (100), 271: conv76 (100), 460: conv37 (0.06) |
| 16-bit sums, 2 | 41: globalaveragepool10 (0.57), 440: averagepool13 (0.72) |

## Times

Measured with 8ae9b5e. Seconds to compile on our server, three runs each, in brackets the processor time of the first. The load fell from 186 to 172 (5 minutes) after a standstill, 6 to 7 at the moment.

| | Rust | Blood |
|---|---|---|
| digits | 0.097 0.043 0.040 (0.033) | 0.054 0.023 0.024 (0.021) |
| person | 0.106 0.083 0.079 (0.074) | 0.058 0.055 0.055 (0.054) |
| mb050x5 | 0.141 0.109 0.111 (0.106) | 0.079 0.078 0.073 (0.071) |
| squeezenet11 `more=` | 1.030 0.965 0.987 (2.951) | 1.847 1.865 1.701 (1.829) |
| mb050x5 `more=` | 0.160 0.145 0.152 (0.144) | 0.105 0.100 0.106 (0.096) |
| mb075x5 `more=` | 0.330 0.263 0.285 (0.259) | 0.198 0.171 0.194 (0.186) |
| mb100x2 `more=` | 0.196 0.229 0.165 (0.146) | 0.106 0.102 0.102 (0.090) |
| squeeze `more=` | 1.013 0.981 0.899 (2.101) | 1.237 1.384 1.338 (1.228) |

## What Blood lacked, and traps

* No name for a type, no function inside a function, no parameter types in a closure; a closure that captures something cannot be kept in a
  variable. Everything small becomes a function of the module.
* `[x]` without a type is an array of fixed size, not a `Vec`. No patterns for lists.
* `f(g()?) catch { _ => .. }` also catches the failure of `g`: two lines.
* `let (a, b) = (xs[i], xs[j])` in a loop can make a later `mut` fail with `mut_place_empty`.
* Integers stop the program when they overflow, but `.to_u32()`, `.to_u64()` and `.to_i64()` cut without a word.
* `"$x"` of an f32 is not the text Rust makes (`text.number`); `max` and `min` treat -0 and "not a number" differently (`net.larger`).
* An enum cannot be changed in its place: `std.mem.replace`, change, put back.
* Every `.blood` file below this folder is source, also in `tmp/`, unless its folder has a `package.blood` of its own. Never name a result so.
* `std.sys.Fs.write` makes a file only the owner can read: `folder.write`.
* `blood profile` needs `perf_event_paranoid` below 4.
