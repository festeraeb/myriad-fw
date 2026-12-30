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
| person or not | 451,000 | 163,000 | 2.1 ms |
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
- Largest difference from ONNX Runtime in the model of the chip, over all test pictures: digits 0.22 (scores up to 34), person detection 0.11, SqueezeNet 1.1 1.24 (scores up to 53).
- The best class stays the same on 1000 of 1000 digits, 993 of 1000 person pictures and 38 of 38 photos. `half` as an option of `model` keeps 16-bit weights.
- A tensor has one factor for all its numbers, 16 bits wide. A network whose layers have weights or channels of extremely different size (thousands of times) can lose more than that, without a message: compare its answers with those
  of ONNX Runtime (`model FOLDER N` does) before using it. Of 231 random networks made to be difficult, 28 have a layer that loses more than rounding explains; the three test networks have none.
