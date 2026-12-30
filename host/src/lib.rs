//! The Movidius stick with our own firmware, as programs on the host use it: [`stick`] boots it, [`monitor`] talks to it,
//! [`net`] runs neural networks on it and [`look`] says what they see. The rest brings the chip up step by step and
//! compares it with models of it. `main.rs` makes commands of all this.

pub use shave_nn;

pub mod board;
pub mod chip;
pub mod lab;
pub mod leon;
pub mod link;
pub mod look;
pub mod monitor;
pub mod net;
pub mod speed;
pub mod stages;
pub mod stick;
pub mod trial;
pub mod usb;
