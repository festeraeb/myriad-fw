# myriad-fw

Our own firmware for the Intel Movidius NCS1 (Myriad 2, MA2450), and a compiler that puts neural networks on it. No Intel code, no Intel tools.
One exception, only if you ask for it: to use the stick's 512 MB, you give the build a vendor file of your own that starts that memory ([docs/NETWORKS.md](docs/NETWORKS.md), 7).

## Status (2026-12-31)

| What | On the stick | In our model of the chip |
|---|---|---|
| Boots, USB, memory read and write, own code on the LEON processor | yes, since 2026-10-31 | yes |
| All 12 SHAVE vector cores run our code | yes, since 2026-12-29 | yes |
| Vector instructions: 44 of the forms our networks use | yes, 2026-12-30 | yes |
| Whole neural networks | yes, 2026-12-30: digits 0.8 ms, person or not 2.1 ms, SqueezeNet 1.1 23 ms per picture, with both transfers | yes, the same bytes |
| Networks larger than 2 MB, weights in the stick's 512 MB | yes, 2026-12-31: MobileNet v1 at 128x128, 15 ms per picture ([how](docs/NETWORKS.md)) | yes, the same bytes |
| Weights of 4, 2 and 1 bits | yes, 2026-12-31 | yes, the same bytes |

- In the model the three networks give the class ONNX Runtime gives, on all but 7 of 2,038 test pictures (weights in 8 bits).
- The model runs the firmware images as they are built, instruction by instruction. It does not know how long the memory lets the cores wait.
- What the chip has shown, rule by rule: `docs/USB_BRINGUP_SPEC.md`, section 18.4.

Licence: Apache-2.0 (`LICENSE`). A host program for Intel's own firmware is a separate project: [movidius-rust](https://github.com/festeraeb/movidius-rust).

## Try it

```
tools/build.sh                                      # firmware and host program -> out/   (`tools/build.sh top` for large networks -> out/top/)
tools/shave12.sh                                    # on the stick: the 12 cores, step by step
out/shave12 look model - NETWORK.shvn PHOTO.jpg     # a network in the model of the chip, no stick needed
```

How to put a network of your own on it, and what the compiler takes: [docs/NETWORKS.md](docs/NETWORKS.md).

A program that runs wild on the cores can hang the stick. Then only unplugging helps. Nothing is written to the stick for good.

## What is where

| Folder | What |
|---|---|
| `usb/` | the USB monitor, in SPARC assembly: read, write, load, call, stream |
| `fw/`, `crates/shave-ctl` | the program for the LEON: starts and stops the SHAVEs, runs a network |
| `crates/shave-asm` | assembler for the SHAVEs, and the model of them |
| `crates/shave-nn` | the compiler: ONNX file in, one image for the chip out |
| `kernels/`, `isa/` | the programs of the SHAVEs as text, and the table of instructions they use |
| `host/` | program and library for the computer: boot, USB, tests, `look` |
| `blood/` | the same once more in the language [Blood](https://github.com/anomalyco/blood), to choose from. [The LEON program](blood/leon/README.md), [the host tool](blood/host/README.md) and [the compiler](blood/nn/README.md): they do the same as the Rust ones, and all three run on the stick. The host tool is also a small web service for the networks of a folder (2026-12-31) |
| `docs/` | [networks](docs/NETWORKS.md), [the whole record with every measurement](docs/USB_BRINGUP_SPEC.md), [earlier steps](docs/HISTORY.md) |

## Credits

The SHAVE registers, their start order, the calling convention and the stop instruction are facts from Dirk Eibach's
[aiy-myriad](https://github.com/ZeroMips/aiy-myriad) (MIT), who has all 12 SHAVEs of this chip running. Encodings come from
[nfcxx](https://github.com/take-cheeze/nfcxx) (MIT) and, for load and store,
[npunlock-work](https://github.com/lallolapalooza/npunlock-work) (MIT). The code here is our own; no file of these projects is in this repo.
