//! The Movidius stick with our own firmware, as programs on the host use it: [`stick`] boots it, [`monitor`] talks to it,
//! [`net`] runs neural networks on it and [`look`] says what they see. The rest brings the chip up step by step and
//! compares it with models of it. `main.rs` makes commands of all this.

pub use shave_nn;

/// `println!` for a program that holds the stick. When nobody reads any more (`| head`) `println!` ends the program at once and
/// the chip stays as it is; this one goes on without output, so that the chip is reset at the end.
#[macro_export]
macro_rules! say {
    ($($text:tt)*) => {{
        if cfg!(test) {
            // so that the tests are quiet
            println!($($text)*);
        } else {
            let _ = std::io::Write::write_fmt(&mut std::io::stdout(), format_args!("{}\n", format_args!($($text)*)));
        }
    }};
}

/// The same for the error output.
#[macro_export]
macro_rules! tell {
    ($($text:tt)*) => {{
        let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{}\n", format_args!($($text)*)));
    }};
}

pub mod board;
pub mod chip;
pub mod input;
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
