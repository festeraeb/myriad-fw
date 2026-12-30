//! Small image networks on the 12 SHAVEs of a Myriad 2, from an ONNX file to the work list the firmware runs.
#![forbid(unsafe_code)]

pub mod compile;
pub mod folder;
pub mod found;
pub mod image;
pub mod kernels;
pub mod net;
pub mod onnx;
pub mod picture;
pub mod plan;
pub mod run;
mod strips;
