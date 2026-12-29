# myriad-fw

Our own firmware for the Intel Movidius NCS1 (Myriad 2, MA2450). No Intel code.

Status (2026-12-13): our code boots on the chip, sets the clocks and caches, enumerates over USB as its own device
(1209:0001) and runs a small monitor: echo, memory read and write, reset, and loading and calling our own code on the
LEON processor, with a trap table that resets the chip on a fault. It does not run neural networks: the 12 SHAVE vector
cores are still powered off under this firmware. The host side for Intel's stock firmware is a separate project,
[movidius-rust](https://github.com/festeraeb/movidius-rust).

Licence: Apache-2.0 (`LICENSE`). The full bring-up record, with every measurement, is `docs/USB_BRINGUP_SPEC.md`.

## Milestone A (2026-10-31): our code runs on the chip

`probe/pa.s` and `probe/pb.s` count down a loop on the LEON control processor, then write 0 to the CPR
master-reset register (0x10F00020), which restarts the chip into its USB boot ROM (USB id 03e7:2150).
`tools/mkmvcmd.py` wraps the code in an MA2x boot stream (label, two 0x20FC00xx enables, load into CMX
at 0x70180000, exec). `tools/probe_run.sh` boots one and times the USB id changes.

| Probe | Loop count | Stick back as 03e7:2150 after |
|---|---|---|
| A | 2^26 | 10.98 s |
| B | 2^28 | 42.74 s |

Ratio 3.9 for a 4x loop (about 0.4 s is USB re-enumeration), so the delay is our loop, not a watchdog.
About 6.3 M loop iterations per second: the boot ROM leaves the LEON on a slow clock (roughly 25 MHz).

Build a probe (LLVM): `llvm-mc --triple=sparcel -filetype=obj pa.s -o pa.o && llvm-objcopy -O binary -j .text pa.o pa.bin`,
then `python3 tools/mkmvcmd.py pa.bin pa.mvcmd`.

## Facts used (from our own measurements and our notes on the hardware)

- LEON is SPARC V8, little-endian. Boot ROM accepts an MA2x stream over USB bulk endpoint 0x01.
- MA2x opcodes: 0xa8 label, 0x9a write32 addr value, 0x8a load addr words data (data word-aligned), 0xba call-init, 0xa4 exec addr mode.
- CPR block at 0x10F00000; writing 0 to 0x10F00020 resets the chip. A free-running timer lives at 0x10F20000.

## Clock and cache (2026-10-31)

Same timing method, 2^29 loop (3 instructions per pass), stick back as 03e7:2150 after:

| Probe | What it does | Time | Loop passes/s |
|---|---|---|---|
| (B scaled) | boot ROM state: caches off | ~85 s | 6.3 M |
| C | PLL0 to 600 MHz, caches off | 31.75 s | 17 M |
| E | caches on, boot ROM clock | 7.69 s | 73 M |
| D | PLL0 to 600 MHz and caches on | 3.07 s | 206 M |

So the boot ROM leaves the LEON near 220 MHz with caches off (not 12 MHz as first guessed); D runs at ~600 MHz,
about 33x faster than milestone A. Registers (our notes): reference clock 12 MHz; PLL0 setting 0x10F00050
(bits 11+ = multiplier/2 - 1, bits 6..10 = input divider - 1, bit 2 = VCO range, bits 4..5 = log2 output divider;
0x18810 = 600 MHz); PLL0 status 0x10F00054 (bit 1 ready for a write, bit 0 locked, bit 2 lock error);
system clock divider 0x10F00030 (numerator<<16 | denominator); 0x10F00034 bit 0 set = bypass, clear = run from PLL0.
LEON cache control is ASI 2 address 0: 0x1000F turns both caches and instruction burst fetch on.

## The 12 SHAVEs (2026-12-29): all 12 run our code

`tools/shave12.sh` brings up the 12 vector cores stage by stage: one powered and readable, one running our code, each of the 12, all 12
together, then a block addition split over them and compared word for word. It stops at the first no, resets the chip and starts
`movidius-daemon` again. The power islands of the SHAVEs are off on our stick; switching them on needs `--power-on`.

- `crates/shave-ctl`: what the LEON does with the SHAVEs (Rust, no_std); `fw/` makes the program for the chip from it.
- `crates/shave-asm`: a small SHAVE encoder, a model that checks cycles, and the test programs.
- `host/`: linker, boot stream, USB and the stages, no libraries.
- `tools/check_leon.py`: runs the built firmware in an emulator and compares its register writes with a known-good sequence.

All five stages pass on our stick, twice in a row: all 12 started together wrote the right words in 10 of 10 rounds, and 49152 additions
were right word for word. That took 0.88 ms on one SHAVE and 0.090 ms on 12, 9.8 times as fast. The instruction bytes and how each was
proven: docs/USB_BRINGUP_SPEC.md section 17.

## Credits

The SHAVE registers, their start order, the calling convention and the stop instruction are facts from Dirk Eibach's
[aiy-myriad](https://github.com/ZeroMips/aiy-myriad) (MIT), who has all 12 SHAVEs of this chip running. Encodings come from
[nfcxx](https://github.com/take-cheeze/nfcxx) (MIT) and, for load and store,
[npunlock-work](https://github.com/lallolapalooza/npunlock-work) (MIT). The code here is our own; no file of these projects is in this repo.

## Next

The encoder has one instruction per packet and integers only: next are several per packet, the vector unit (VAU) and the DMA.
USB works since 2026-10-31 (docs/USB_BRINGUP_SPEC.md section 14).
