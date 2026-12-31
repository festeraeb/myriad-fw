# Neural networks on the stick

From an ONNX file to names on a picture, with our own firmware. No Intel software is needed for any step.

## 1. Build

Needs Rust (stable, and nightly for the LEON program), `llvm-mc` with the SPARC target, and `ffmpeg` for photos and films.

```
tools/build.sh              # firmware for small networks: out/usbmon.mvcmd, out/leon.bin, out/shave12
tools/build.sh top          # firmware that leaves more memory free (SqueezeNet needs it): the same files in out/top/
cargo build --release -p shave-nn --examples
```

The build starts both images in a model of the chip and stops if they do not answer.

## 2. A folder per network

| File | What |
|---|---|
| `model.onnx` | the network, weights inside the file, one picture at a time |
| `meta.json` | facts, see below |
| `calibration/000.f32` .. or `inputs/000.f32` .. | sample pictures, as the network wants them (32-bit floats, colour after colour). At least 4; about 30 are better. They show how large the values in each layer get. |
| `outputs/000.f32` .. | optional: right answers from another program, to compare with |
| `labels.csv` | optional: `number,class` |

`meta.json`:

| Key | Meaning |
|---|---|
| `mean`, `scale` | one number per colour: value = (byte - mean) * scale |
| `fit` | how a photo of another size is fitted: `"bars 114"` keeps the proportions and fills up with that grey, `"stretch"`, `"crop 0.875"` cuts out the middle |
| `classes` | names, in the order of the output |
| `bars` | only for networks that find things: from which score on a class counts, one number per class |
| `parts` | only for networks with boxes: `0.6` = look at the whole picture and at its four corners, each 0.6 of the width and height. Five times the work, finds what is small. The `bars` have to be chosen for it. Only `look` does this, `raw` does not |
| `stride`, `box_function`, `box_unit`, `overlap` | only for networks with boxes: pixels per cell; `exp` or `relu`; what the four distances are multiplied with; how much two boxes may overlap |

A network with `bars` has one cell per `stride` x `stride` pixels and, in each cell, one number per class (before the sigmoid) and then the distances to the left, top, right and bottom side of a box.
Without `bars` the output is one number per class, and the three best names are given.

## 3. What the compiler takes

| Operation | Limits |
|---|---|
| Conv | any window and step; padding also uneven; groups only one channel each (depthwise), then up to 3x3 |
| Relu, Clip, BatchNormalization, adding a constant | right behind a Conv, Gemm or MatMul; batch norm and constant before the activation |
| MaxPool | up to 3x3; over a border only after an activation |
| AveragePool | up to 3x3 without a border, or the whole picture |
| GlobalAveragePool, ReduceMean | over rows and columns |
| Concat | of channels; every part but the last a multiple of 8 channels |
| Gemm, MatMul | with a constant matrix |
| Reshape, Flatten, Squeeze, Unsqueeze, Dropout, Identity | only a matrix product or a softmax can follow a changed shape |
| Softmax | at the very end (the computer does it) |

Everything else is refused with the name of the layer, for example adding two tensors (the shortcuts of ResNet and MobileNetV2). One input, one output.

Size: code, weights and tensors together must fit into about 1.5 MB, or 1.9 MB with the firmware `top`. Weights take 1 byte each. When the tensors do not fit, the compiler computes the first layers in strips.

## 4. Try it without a stick

```
out/target/release/examples/model FOLDER 5                 # compile, run 5 pictures in the model of the chip, compare with outputs/
out/target/release/examples/model FOLDER 1 timing          # every tensor against full precision, cycles of every layer
out/target/release/examples/model FOLDER 0 save=NAME.shvn  # only compile (more=70180000,701f4000 for the firmware `top`)
out/shave12 look model - NAME.shvn PHOTO.jpg               # names (and boxes) for a photo or a film
out/shave12 net model out FOLDER 1                         # the same through the firmware images, instruction by instruction: slow
```

The model computes with 16-bit floats like the chip. It does not know how long the memory lets the cores wait, so its times are too short. Measured on the stick on 2026-12-30:

| Network | Cycles on the stick | In the model | One picture, both transfers included |
|---|---|---|---|
| digits | 116,000 | 36,500 | 0.8 ms |
| person or not | 451,000 | 166,000 | 2.1 ms |
| SqueezeNet 1.1 (`top`) | 10.6 million | 5.8 million | 23 ms |
| our camera network, 320 x 192 (`top`) | 10.6 million | 5.7 million | 25 ms |

The rest is waiting for memory: all cores together get about 16 bytes a cycle out of one 128 KB slice (`shave12 speed`), and a tensor lies in few slices. Depthwise layers wait the longest, four times as long as they compute.

## 5. On the stick

```
out/shave12 net out/usbmon.mvcmd out/leon.bin FOLDER 5 timing --power-on
out/shave12 look out/usbmon.mvcmd out/leon.bin NAME.shvn PHOTO.jpg --power-on
ffmpeg -v error -i FILM.mp4 -vf fps=2 -f image2pipe -c:v ppm - | out/shave12 look out/usbmon.mvcmd out/leon.bin NAME.shvn --power-on
```

- One line of JSON per picture: `{"file":..,"picture":0,"ms":..,"found":[{"name":"dog","score":0.93,"box":[left,top,right,bottom]}]}`. Boxes are in pixels of the photo.
- `save=FOLDER` also writes the pictures with the boxes drawn in.
- `--power-on` switches on the power islands of the cores; without it the program stops when they are off.
- At the end the cores are halted and switched off, then the chip is reset, so the next network starts on a quiet chip. `--stay-powered` only halts them.
- Nothing is written to the stick for good. After the program ends the stick is back in its boot ROM; when it was stopped with Ctrl-C or killed, some seconds later.

## 6. How exact

- 16-bit floats, weights of ordinary convolutions as 8-bit whole numbers with one scale per output channel.
- Networks trained with 4-bit, three-valued or 1-bit weights: the compiler sees it and stores 4, 2 or 1 bits per weight. Rounding a finished network to so few values does not work; it has to be trained that way.
- Largest difference from ONNX Runtime in the model of the chip, over all test pictures: digits 0.22 (scores up to 34), person detection 0.11, SqueezeNet 1.1 1.24 (scores up to 53).
- The best class stays the same on 1000 of 1000 digits, 993 of 1000 person pictures and 38 of 38 photos. `half` as an option of `model` keeps 16-bit weights.
- A tensor has one factor for all its numbers, 16 bits wide. A network whose layers have weights or channels of extremely different size (thousands of times) can lose more than that, without a message: compare its answers with those
  of ONNX Runtime (`model FOLDER N` does) before using it. Of 231 random networks made to be difficult, 28 have a layer that loses more than rounding explains; the three test networks have none.


## 7. Networks larger than the memory of the cores

The cores have 2 MB between them. The stick has 512 MB more beside them. With the option `ddr` the weights go there, and every core fetches the block of weights it is about to use. Pictures and everything
between the layers stay in the 2 MB, so what has to fit there is the widest pair of layers, not the network.

**It runs on the stick** (2026-12-31): every byte of every layer is what our model of the chip computes, from Rust and from Blood.

```
out/target/release/examples/model FOLDER 1 ddr more=70180000,701f4000 save=NAME.shvn
MEMORY=VENDOR.mvcmd tools/build.sh top far                                             # firmware for it: out/far/
out/far/shave12 trial out/far/usbmon.mvcmd out/far/leon.bin - far --power-on           # first: is the memory there, and do the cores read it right
out/far/shave12 speed out/far/usbmon.mvcmd out/far/leon.bin --power-on                 # how fast
out/far/shave12 net out/far/usbmon.mvcmd out/far/leon.bin FOLDER 1 ddr --power-on
```

- The memory has to be started before it answers. We have no program of our own for that yet. `MEMORY` is a firmware file of the vendor's kit you have (`MvNCAPI-ma2450.mvcmd`, or the one of Google's vision
  kit); its first part, which starts the memory, runs in front of our monitor. `out/far/usbmon.mvcmd` then has a piece of the vendor's firmware in it. It is for your own machine: do not pass it on.
- On the stick, one picture with both transfers: MobileNet v1 128x128 14.6 ms (without `ddr` it does not fit), SqueezeNet 1.1 29.6 ms (23 ms with its weights in the slices).
- In the model (600 MHz, one picture, without the transfers; it knows no waiting between the cores):

| Network | Weights | Without `ddr` | With `ddr` |
|---|---|---|---|
| SqueezeNet 1.1, 8 bits | 1.2 MB | 9.56 ms | 11.78 ms |
| SqueezeNet 1.1, rounded to 4 bits | 0.6 MB | | 10.85 ms |
| MobileNet v1, 128x128 (made-up weights) | 4.3 MB | does not fit | 10.26 ms |
| MobileNet v1, 224x224 (made-up weights) | 4.3 MB | does not fit | 21.27 ms |

- 12 cores together read 1150 MB/s with one load unit each, 1880 MB/s with both in turn (`speed`, 2026-12-31). The kernels use one so far. [aiy-myriad](https://github.com/ZeroMips/aiy-myriad) measured about 1000 MB/s on the same chip.
- Between the cores and this memory is a cache that does not see what the host writes, and it keeps its contents through a reset of the chip. The host tool empties it after every write (spec 19.7).
- Fewer bits per weight help twice here: less to fetch, and less to keep.
