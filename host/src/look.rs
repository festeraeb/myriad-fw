//! `shave12 look`: what a network sees in pictures and films.
//!
//!   shave12 look STREAM PAYLOAD NETWORK [FILE..] [fps=N] [save=FOLDER] [--power-on]
//!
//! NETWORK is a compiled network (`model FOLDER 0 save=NETWORK`, crates/shave-nn/examples/model.rs). A FILE is a picture or
//! a film, read with ffmpeg, of a film N pictures per second (all without fps=N). Without a FILE the pictures come from
//! standard input as PPM, one after the other. Every picture gives one line of JSON on standard output:
//!
//!   {"file":"yard.jpg","picture":0,"ms":21.40,"found":[{"name":"deer","score":0.912,"box":[410,220,655,480]}]}
//!
//! `ms` is the time from sending the picture to the stick until the answer is back. A model of the chip says `model_ms`
//! instead: what its cycles are at 600 MHz, without transfers. The box is left, top, right, bottom in pixels of the picture
//! and is missing when the network names whole pictures. save=FOLDER keeps every picture with its boxes drawn.

use crate::input::{Ahead, Stdin};
use crate::monitor::{Link, Monitor};
use crate::net;
use crate::usb::R;
use shave_nn::found::{Found, Reader};
use shave_nn::image::Image;
use shave_nn::picture::{Fit, Picture};
use shave_nn::run;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

/// A network with everything needed between a picture and names.
pub struct Eye {
    pub image: Image,
    pub reader: Reader,
    fit: Fit,
    /// Besides the whole picture also its four corners, each this share of its width and height: finds what is small.
    parts: Option<f64>,
}

impl Eye {
    pub fn new(image: Image) -> R<Eye> {
        // others would get some of their values from nowhere
        let c = image.input.shape.c;
        if ![1, 3].contains(&c) {
            return Err(format!("the network wants {c} values per pixel, and a picture has 3 colours or 1 grey"));
        }
        let parts = image.note("parts").map(|t| t.parse().ok().filter(|s| (0.1..1.0).contains(s) && image.note("box").is_some()).ok_or(format!("the network says \"parts {t}\""))).transpose()?;
        Ok(Eye { reader: Reader::new(&image)?, fit: Fit::of(&image)?, parts, image })
    }

    /// What is in the picture, with boxes in its own pixels, and the milliseconds the stick took with both transfers (a
    /// model: without them, at 600 MHz). The network must have been loaded (`net::start`).
    pub fn see<L: Link>(&self, m: &mut Monitor<L>, p: &Picture) -> R<(Vec<Found>, f64)> {
        let (whole, mut ms) = self.look(m, p)?;
        let Some(share) = self.parts else { return Ok((whole, ms)) };
        let mut all: Vec<_> = whole.into_iter().map(|f| (f, false)).collect();
        for (part, at) in p.corners(share) {
            let (found, more) = self.look(m, &part)?;
            ms += more;
            // two pixels of the network's picture from an edge that is not one of the whole picture counts as cut off there
            let near = 2.0 * (part.w as f32 / self.image.input.shape.w as f32).max(part.h as f32 / self.image.input.shape.h as f32);
            let (part, size) = ([part.w as f32, part.h as f32], [p.w as f32, p.h as f32]);
            all.extend(found.into_iter().map(|mut f| {
                let a = f.area.unwrap_or_default();
                let cut = (0..2).any(|k| (at[k] > 0.0 && a[k] < near) || (at[k] + part[k] < size[k] && a[k + 2] > part[k] - near));
                f.area = f.area.map(|a| std::array::from_fn(|k| a[k] + at[k % 2]));
                (f, cut)
            }));
        }
        Ok((self.reader.join(all), ms))
    }

    /// One look of the network at the whole of a picture.
    fn look<L: Link>(&self, m: &mut Monitor<L>, p: &Picture) -> R<(Vec<Found>, f64)> {
        let (bytes, place) = p.fit(self.image.input.shape, self.fit);
        let t = Instant::now();
        let (y, cycles) = run::run(m, &self.image, &bytes)?;
        let ms = if m.link.model() { cycles.last().map_or(0.0, |c| *c as f64 / 6e5) } else { 1e3 * t.elapsed().as_secs_f64() };
        // such a number reaches no bar and no JSON: whatever was made of it would look like an answer
        if let Some(k) = y.iter().position(|v| !v.is_finite()) {
            return Err(format!("the network gave no answer: number {k} of {} is {}", y.len(), y[k]));
        }
        let mut found = self.reader.read(&y);
        found.iter_mut().for_each(|f| f.area = f.area.map(|a| place.back(a)));
        Ok((found, ms))
    }
}

/// A text as JSON wants it.
pub fn json(t: &str) -> String {
    let mut out = String::from("\"");
    for c in t.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if (c as u32) < 32 => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

impl Eye {
    /// What was found, as a list in JSON.
    pub fn list(&self, found: &[Found]) -> String {
        let one = |f: &Found| {
            let area = f.area.map(|a| format!(",\"box\":[{}]", a.map(|x| format!("{x:.0}")).join(","))).unwrap_or_default();
            format!("{{\"name\":{},\"score\":{:.3}{area}}}", json(self.reader.name(f)), f.score)
        };
        format!("[{}]", found.iter().map(one).collect::<Vec<_>>().join(","))
    }

    /// The picture with its boxes and names, written by ffmpeg.
    fn save(&self, p: &Picture, found: &[Found], to: &Path) -> R<()> {
        const COLOURS: [&str; 9] = ["red", "cyan", "yellow", "magenta", "lime", "orange", "white", "deepskyblue", "violet"];
        let size = (p.w.max(p.h) / 40).max(10);
        let mut filters = vec!["format=rgb24".to_string()];
        for (k, f) in found.iter().enumerate() {
            let [l, t, r, b] = f.area.unwrap_or([0.0, (k * size) as f32 * 1.3, 0.0, 0.0]).map(|x| x as usize);
            let colour = COLOURS[f.class % COLOURS.len()];
            if f.area.is_some() {
                filters.push(format!("drawbox=x={l}:y={t}:w={}:h={}:color={colour}:t={}", (r - l).max(1), (b - t).max(1), (size / 8).max(1)));
            }
            let name: String = self.reader.name(f).chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect();
            filters.push(format!("drawtext=text='{name} {:.0}':x={l}:y={t}:fontsize={size}:fontcolor=black:box=1:boxcolor={colour}", 100.0 * f.score));
        }
        let mut c = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "image2pipe", "-c:v", "ppm", "-i", "-", "-vf", &filters.join(","), "-q:v", "3"])
            .arg(to).stdin(Stdio::piped()).spawn().map_err(|e| format!("ffmpeg: {e}"))?;
        let sent = p.write(c.stdin.as_mut().ok_or("ffmpeg takes no picture")?);
        let end = c.wait().map_err(|e| format!("ffmpeg: {e}"))?;
        if end.success() && sent.is_ok() { Ok(()) } else { Err(format!("{} was not written", to.display())) }
    }
}

pub struct Job {
    eye: Eye,
    files: Vec<String>,
    fps: Option<String>,
    save: Option<PathBuf>,
}

impl Job {
    pub fn new(args: &[&str]) -> R<Job> {
        let file = args.first().ok_or("which network?")?;
        let mut job = Job { eye: Eye::new(net::network(file)?)?, files: vec![], fps: None, save: None };
        for a in &args[1..] {
            match a.split_once('=') {
                Some(("fps", n)) if n.parse::<f32>().is_ok_and(|n| n > 0.0) => job.fps = Some(format!("fps={n}")),
                Some(("save", to)) => {
                    std::fs::create_dir_all(to).map_err(|e| format!("{to}: {e}"))?;
                    job.save = Some(to.into());
                }
                _ if a.starts_with("--") => {}
                _ => job.files.push(a.to_string()),
            }
        }
        Ok(job)
    }

    pub fn run<L: Link>(&self, m: &mut Monitor<L>, power: bool) -> R<()> {
        tell!("network: {}", self.eye.image.note("memory").unwrap_or(""));
        net::start(m, &self.eye.image, power)?;
        let mut all = Sum { pictures: 0, ms: 0.0, names: vec![0; self.eye.reader.classes.len()] };
        if self.files.is_empty() {
            self.stream(m, None, Stdin, &mut all)?;
        }
        for f in &self.files {
            let mut c = Command::new("ffmpeg");
            c.args(["-v", "error", "-nostdin", "-i", f]);
            if let Some(fps) = &self.fps {
                c.args(["-vf", fps]);
            }
            let mut c = c.args(["-f", "image2pipe", "-pix_fmt", "rgb24", "-c:v", "ppm", "-"]).stdout(Stdio::piped()).spawn().map_err(|e| format!("ffmpeg: {e}"))?;
            let r = self.stream(m, Some(f), BufReader::new(c.stdout.take().ok_or("ffmpeg gives no pictures")?), &mut all);
            // on an error above ffmpeg may still be writing
            if r.is_err() {
                let _ = c.kill();
            }
            let end = c.wait().map_err(|e| format!("ffmpeg: {e}"))?;
            r.map_err(|e| format!("{f}: {e}"))?;
            if !end.success() {
                return Err(format!("{f}: not all of it was read, ffmpeg ended with {end}"));
            }
        }
        let names: Vec<String> = all.names.iter().zip(&self.eye.reader.classes).filter(|(n, _)| **n > 0).map(|(n, c)| format!("{c} in {n}")).collect();
        let clock = if m.link.model() { "ms of a model" } else { "ms" };
        tell!("{} pictures, {:.2} {clock} each; {}", all.pictures, all.ms / all.pictures.max(1) as f64, names.join(", "));
        Ok(())
    }

    fn stream<L: Link>(&self, m: &mut Monitor<L>, file: Option<&str>, mut from: impl Read + Send + 'static, all: &mut Sum) -> R<()> {
        let pictures = Ahead::new(move || Picture::read(&mut from));
        let mut n = 0;
        while let Some(p) = pictures.next(m)?? {
            let (found, ms) = self.eye.see(m, &p)?;
            let (name, clock) = (file.map(|f| format!("\"file\":{},", json(f))).unwrap_or_default(), if m.link.model() { "model_ms" } else { "ms" });
            say!("{{{name}\"picture\":{n},\"{clock}\":{ms:.2},\"found\":{}}}", self.eye.list(&found));
            std::io::stdout().flush().map_err(|e| e.to_string())?;
            if let Some(dir) = &self.save {
                self.eye.save(&p, &found, &dir.join(format!("{:06}.jpg", all.pictures)))?;
            }
            // of a whole picture only the likeliest name counts; one that has no other beside it has to be likelier than not
            let said = match &found[..] {
                all if all.iter().any(|f| f.area.is_some()) => all,
                [only] if only.score < 0.5 => &[],
                all => &all[..all.len().min(1)],
            };
            for (k, count) in all.names.iter_mut().enumerate() {
                *count += usize::from(said.iter().any(|f| f.class == k));
            }
            (n, all.pictures, all.ms) = (n + 1, all.pictures + 1, all.ms + ms);
        }
        if n == 0 { Err("no picture".into()) } else { Ok(()) }
    }
}

struct Sum {
    pictures: usize,
    ms: f64,
    /// Pictures in which each class was found.
    names: Vec<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_in_json() {
        assert_eq!(json("a \"b\" \\ c\n"), "\"a \\\"b\\\" \\\\ c\\u000a\"");
    }
}
