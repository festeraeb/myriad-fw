# The LEON program in Blood

The program for the control processor of the Movidius NCS1 stick (Myriad 2 MA2450: a LEON, SPARC V8, little-endian, no operating
system) written in [Blood](https://github.com/anomalyco/blood) 0.0.26. It does what the Rust crate `shave-ctl` and its entry `fw/` in
myriad-fw do: the same twelve operations, the same numbers, the same reads and writes in the same order. It is loaded to the same address
and called in the same way, so the host tool and the USB monitor need no change. A change in `crates/shave-ctl` has to be made here too;
`tools/compare_leon.py` shows whether both still do the same.

| | Rust | Blood |
|---|---|---|
| Size of the image, above the slices / in the last 48 KB (`top`) | 4460 / 4460 bytes | 4992 / 5000 bytes |
| Arithmetic that does not fit into 32 bits | wraps around, unnoticed | resets the chip |
| All five stages in the emulator (`check_leon.py`) | pass | pass |
| Networks in the model (`shave12 net model`) | right answers | the same output |
| All five stages on the stick | pass (2026-12-29, the version of that day) | pass (2026-12-30, twice, in turn with Rust) |
| Stage e on the stick, on 1 SHAVE and on 12 | 0.875 ms and 0.0889 ms (2026-12-30) | 0.875 ms and 0.0885 ms (the same day) |
| Digits and person or not on the stick | all bytes as in the model | all bytes as in the model |

## Build and test

    ./build-leon-blood.sh                   # out/leon.bin, about 15 s the first time, 2 s after that
    ./build-leon-blood.sh top               # out/top/leon.bin, the program for the last 48 KB of the memory
    tools/test.sh                           # 26 tests of the logic on a model chip, for both

Needed: `blood` 0.0.26, LLVM 18 (`llvm-link`, `opt`, `llc`, `llvm-nm`) and the linker in `shave12`, the host tool of myriad-fw. The scripts
take it from `out/` of the myriad-fw tree this folder lies in, or of the one in `MYRIAD_FW` (for the build also: `SHAVE12=path`). Such paths can
stand in `local.env`, which the scripts read first and git leaves out. Two builds in different folders give the same bytes. What the scripts write
stays in `out/`.

On the stick, both programs in turn, three times, with the times of stage e (one alone: `shave12 run usbmon.mvcmd out/leon.bin --power-on`):

    tools/on_stick.sh out/stick RUST.bin out/leon.bin

Without the stick, the program as built, in two SPARC emulators (the first and the last line use the same one):

    python3 -I tools/check_leon.py --aiy CLONE --isa TEMPLATES        # in myriad-fw, with this image as out/leon.bin
    shave12 trial model FOLDER -                                      # FOLDER: usbmon.bin of myriad-fw and this leon.bin
    python3 -I tools/compare_leon.py --aiy CLONE RUST.bin out/leon.bin [--top]

The first plays all five stages through our real USB monitor. The second does so with short programs, and `shave12 net model FOLDER NETWORK`
with whole networks. The third gives both programs the same random requests, also wrong ones and chips with a defect, and compares every load,
store and wait. When the Rust program changes, it says at which request the two are different, and it names the request that makes one of them
reset the chip.

## Files

| | |
|---|---|
| `src/ctl.blood` | all of the logic, on a service `Bus` (read, write, wait) |
| `src/ctl_tests.blood` | its tests; the `Bus` there is a model of the chip |
| `src/chip.blood` | the `Bus` with real loads and stores, and `leon_main(op, arg)` |
| `rt/leon_rt.ll` | what Blood cannot say: entry code, one load, one store, the counted wait, the trap |
| `build-leon-blood.sh` | source to image |
| `tools/test.sh` | the tests, for both places in memory |
| `tools/compare_leon.py` | two images, same requests, same bus use? And how many instructions |
| `tools/on_stick.sh` | two images on the stick, in turn, with times |
| `local.env` | paths of one machine for the scripts, if they are needed; not in git |

## How it works

Blood has no SPARC target, but it writes LLVM IR as text, and LLVM has one. `wasm32-unknown-unknown` is the target whose pointers have
32 bits and whose bytes lie in the order of our LEON, so its IR is right for us but for the name of the machine.

1. `blood build --target wasm32-unknown-unknown --emit ir`. Our functions are in one of the 27 files; Blood's own runtime and `main` are in
   two others, and those stay out.
2. `sed`: the triple and data layout of the LEON, no WebAssembly CPU settings, no functions moved to 64-byte borders.
3. `llvm-link` with `rt/leon_rt.ll`, `opt` (keep only what `leon_main` reaches, small code), `llc -mtriple=sparcel -mcpu=leon3`.
4. `shave12 link` puts the entry code first and fills in the addresses. The script stops if the program needs anything that is not in
   `rt/leon_rt.ll`, or if the image is too long for its place.

The service costs nothing: which `Bus` is meant is known when the program is built, so `Bus.rd(at)` becomes one `ld` instruction.

## What Blood 0.0.26 lacks for a bare machine

| Missing | What we do |
|---|---|
| A SPARC target, or any without an operating system but WebAssembly | the detour above |
| Volatile loads and stores. The compiler has them (the intrinsics `volatile_load_at` and `volatile_store_at`), but `std` has no function for them and an application may not name an intrinsic. `std.ffi.Ptr.read` is an ordinary load: LLVM removed both of two reads of one register in our test | an `extern service` with two functions of three lines of IR, put inline |
| Assembler, and a say in which section a function goes to | the entry and the wait are in `rt/leon_rt.ll` |
| An entry other than `main`. A function nobody calls is not in the IR | a `main` that calls `leon_main` and never runs |
| A bare C entry by default: `@export` brings thread state and an arena as soon as the function calls C | `@c_fn("leon_main", signal_safe: true)`; `provide` has to be in a function of its own then |
| Settings for a build, like the features of Cargo | `const TOP: bool` in `src/ctl.blood`; the script changes that line in a copy |
| A switch for "small code" with `--emit ir` (`--opt` is refused), and a mark for it in the IR | `opt -passes='default<Os>' -disable-loop-unrolling` |

A struct inside an enum is copied with `memcpy`, byte by byte: with `job(k) -> Option<Job>` the program needs that function and has 5164 bytes,
764 more than with `job(k, mut j) -> bool`.

## The checks stay on

Blood checks additions, subtractions, multiplications and shifts while the program runs. A failed check writes 0 to 0x10F00020, as every trap of the
monitor does: the chip starts again in its boot ROM. No request of the host leads there; the last test of `src/ctl_tests.blood` and
`compare_leon.py` look for one. A SHAVE program that goes wrong can: in the emulator one overwrites the job list while the LEON reads it.
Then the Rust program writes 0x800 to 0x20EF1000, in the block of the power controller, and the Blood program resets the chip.

| Build | Bytes | Instructions per round, 12 SHAVEs | per stop of a network |
|---|---|---|---|
| Rust, `opt-level = "s"` | 3776 | 3109 | 544 |
| Blood as it is | 4404 | 3623 | 528 |
| Blood, `@overflow(wrap)` on every function, as Rust's release build counts (one store less per SHAVE and stop) | 3996 | 3382 | 532 |
| Blood as it is, but with LLVM's own form of the checks (the same) | 4756 | 3945 | 515 |

The last two columns are what the LEON does to start 12 SHAVEs and see them stop, counted in the emulator (`compare_leon.py` prints them)
with SHAVEs that stop at once. The last two rows were measured one version earlier. Loads and stores are the same in both programs: 324 per round, 98 per stop.

Two things made the checks cheap. LLVM 18 makes nine SPARC instructions of the check of one addition; `rt/leon_rt.ll` says the same with a
plain compare, which is three or four. And `requires k < 2 * SHAVES` on `job_at` tells the compiler that the addresses of a job are small:
one check instead of eight.

## Sources

The code here is our own (Apache-2.0, as myriad-fw). Used, and not in this folder: the Blood compiler (anomalyco/blood, MIT), LLVM 18
(Apache-2.0 with LLVM exceptions), Dirk Eibach's [aiy-myriad](https://github.com/ZeroMips/aiy-myriad) (MIT: the register facts, and the SPARC
emulator `host/lemu.py`), and the SHAVE decoding table of [nfcxx](https://github.com/take-cheeze/nfcxx) (MIT, by `check_leon.py`).
