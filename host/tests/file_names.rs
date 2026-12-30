//! File names that are not UTF-8, as old cameras and memory cards have them.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::Command;

#[test]
fn a_name_that_cannot_be_read_is_said() {
    let o = Command::new(env!("CARGO_BIN_EXE_shave12")).args(["look", "model", "-", "net.shvn"]).arg(OsStr::from_bytes(b"caf\xE9.jpg")).output().unwrap();
    let text = String::from_utf8(o.stderr).unwrap();
    assert!(!text.contains("panicked"), "{text}");
    assert!(o.status.code() == Some(64) && text.contains("caf"), "{text}");
}
