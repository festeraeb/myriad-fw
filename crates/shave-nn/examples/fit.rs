//! Pictures as a network gets them: `fit WIDTH HEIGHT bars 114|stretch|crop 0.875 < PICTURES.ppm > FITTED.ppm`.
use shave_nn::{image::*, net::Shape, picture::*, plan::View};
use std::io::{stdin, stdout, BufReader, BufWriter};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [w, h, how @ ..] = &args[..] else { return Err("fit WIDTH HEIGHT bars 114|stretch|crop 0.875".into()) };
    let shape = Shape { c: 3, h: h.parse().map_err(|_| "HEIGHT")?, w: w.parse().map_err(|_| "WIDTH")? };
    let port = Port { view: View { at: 0, pixel: 3, row: 0, bytes: true }, shape, factor: 1.0, memory: (0, 0) };
    let notes = vec![("fit".to_string(), how.join(" "))];
    let how = Fit::of(&Image { parts: vec![], input: port.clone(), output: port, code: [0; 12], start: 0, next: 0, stop: 0, end: 0, flags: 0, list: 0, steps: vec![], notes })?;
    let (mut from, mut to) = (BufReader::new(stdin()), BufWriter::new(stdout()));
    while let Some(p) = Picture::read(&mut from)? {
        Picture { w: shape.w, h: shape.h, rgb: p.fit(shape, how).0 }.write(&mut to).map_err(|e| e.to_string())?;
    }
    Ok(())
}
