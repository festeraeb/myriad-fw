//! What `look` makes of numbers that are none.

use shave12::look::Eye;
use shave12::monitor::{Link, Monitor};
use shave12::shave_nn::compile::{compile, Options, Ranges};
use shave12::shave_nn::net::{Layer, Net, Op, Shape, Window};
use shave12::shave_nn::picture::Picture;

/// A chip whose network always gives these numbers, 1 per channel.
struct Says(Vec<u16>);

impl Link for Says {
    fn ask(&mut self, q: &[u8]) -> Result<Vec<u8>, String> {
        let word = |k: usize| u32::from_le_bytes(q[4 * k..4 * k + 4].try_into().unwrap());
        Ok(match q[0] {
            b'L' => (q.len() as u32 - 16).to_le_bytes().into(),
            b'C' => shave_ctl::OK.to_le_bytes().into(),
            _ => vec![0; word(2) as usize],
        })
    }
    fn ask_with(&mut self, _: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
        Ok((data.len() as u32).to_le_bytes().into())
    }
    fn ask_for(&mut self, _: &[u8], n: usize) -> Result<Vec<u8>, String> {
        let mut b: Vec<u8> = self.0.iter().flat_map(|h| h.to_le_bytes()).collect();
        b.resize(n, 0);
        Ok(b)
    }
}

fn see(notes: &[(&str, &str)], numbers: &[u16]) -> Result<String, String> {
    let c = numbers.len();
    let win = Window { kh: 8, kw: 8, sh: 1, sw: 1, pad: [0; 4] };
    let op = Op::Conv { win, depthwise: false, weights: vec![0.1; 192 * c], bias: vec![0.0; c], lo: f32::NEG_INFINITY, hi: f32::INFINITY };
    let net = Net {
        tensors: vec![("x".into(), Shape { c: 3, h: 8, w: 8 }), ("y".into(), Shape { c, h: 1, w: 1 })],
        layers: vec![Layer { name: "all".into(), op, inputs: vec![0], output: 1 }],
        output: 1,
        ..Default::default()
    };
    let mut ranges = Ranges::default();
    ranges.add(&net, &net.run(&[0.5; 192]));
    let mut image = compile(&net, &ranges, &Options::default())?;
    image.notes.extend(notes.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let eye = Eye::new(image)?;
    let mut m = Monitor { link: Says(numbers.to_vec()) };
    let (found, _) = eye.see(&mut m, &Picture { w: 8, h: 8, rgb: vec![9; 192] })?;
    Ok(eye.list(&found))
}

#[test]
fn a_number_that_is_none_is_an_error() {
    let (nan, inf, one, two) = (0x7E00, 0x7C00, 0x3C00, 0x4000);
    let classes = [("class", "a"), ("class", "b"), ("class", "c")];
    assert_eq!(see(&classes, &[one, two, one]).unwrap().matches("name").count(), 3);
    let boxes = [("class", "deer"), ("bar", "0.5"), ("stride", "8"), ("box", "exp 8"), ("overlap", "0.5")];
    assert!(see(&boxes, &[two, 0, 0, 0, 0]).unwrap().contains("deer"));
    for bad in [nan, inf, inf | 0x8000] {
        // a list with NaN in it is not JSON
        let r = see(&classes, &[one, bad, two]);
        assert!(r.is_err(), "{r:?}");
        // from a detector this is not "nothing there"
        for at in 0..5 {
            let mut y = [two, 0, 0, 0, 0];
            y[at] = bad;
            let r = see(&boxes, &y);
            assert!(r.is_err(), "{r:?}");
        }
    }
}
