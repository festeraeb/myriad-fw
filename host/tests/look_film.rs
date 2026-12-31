//! `shave12 look` with an ffmpeg that does not get to the end of the film.

mod small;

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn a_film_that_ends_early_is_an_error() {
    let (dir, file) = small::network("look_film");
    // two pictures, then the end that the test asks for
    let ffmpeg = dir.join("ffmpeg");
    std::fs::write(&ffmpeg, "#!/bin/sh\nfor k in 1 2; do printf 'P6 8 8 255\\n'; head -c 192 /dev/zero; done\nexit $FILM_END\n").unwrap();
    std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let look = |end: &str| {
        let o = Command::new(env!("CARGO_BIN_EXE_shave12"))
            .args(["look", "model", "-"]).arg(&file).arg("film.mp4")
            .env("PATH", &path).env("FILM_END", end).output().unwrap();
        (o.status.success(), String::from_utf8(o.stdout).unwrap().lines().count(), String::from_utf8(o.stderr).unwrap())
    };
    let (good, lines, text) = look("0");
    assert!(good && lines == 2, "{text}");
    let (good, lines, text) = look("255");
    assert_eq!(lines, 2);
    assert!(!good, "ffmpeg failed after two pictures, and look says: {text}");
}
