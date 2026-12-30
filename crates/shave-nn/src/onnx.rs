//! Reads the part of the ONNX format that small image networks use. The file is a protobuf message; the few field
//! numbers needed are written out here (github.com/onnx/onnx, onnx/onnx.proto, Apache-2.0), so no library is used.

use std::collections::HashMap;

pub type R<T> = Result<T, String>;

/// One field of a message: its number and its value.
enum Value<'a> {
    Int(u64),
    Fixed32(u32),
    Fixed64,
    Bytes(&'a [u8]),
}

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn varint(&mut self) -> R<u64> {
        let mut v = 0u64;
        for k in 0..10 {
            let (&b, rest) = self.0.split_first().ok_or("the file ends inside a number")?;
            self.0 = rest;
            v |= ((b & 0x7F) as u64) << (7 * k);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("a number of more than 10 bytes".into())
    }
    fn take(&mut self, n: usize) -> R<&'a [u8]> {
        if n > self.0.len() {
            return Err("the file ends inside a field".into());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn next(&mut self) -> R<Option<(u32, Value<'a>)>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let key = self.varint()?;
        let value = match key & 7 {
            0 => Value::Int(self.varint()?),
            1 => {
                self.take(8)?;
                Value::Fixed64
            }
            2 => {
                let n = self.varint()? as usize;
                Value::Bytes(self.take(n)?)
            }
            5 => Value::Fixed32(u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| "4 bytes")?)),
            k => return Err(format!("field kind {k}: not an ONNX file?")),
        };
        Ok(Some(((key >> 3) as u32, value)))
    }
    /// Repeated integers, one by one or packed.
    fn ints(value: Value, out: &mut Vec<i64>) -> R<()> {
        match value {
            Value::Int(v) => out.push(v as i64),
            Value::Bytes(b) => {
                let mut f = Fields(b);
                while !f.0.is_empty() {
                    out.push(f.varint()? as i64);
                }
            }
            _ => return Err("integer list of another kind".into()),
        }
        Ok(())
    }
    fn floats(value: Value, out: &mut Vec<f32>) -> R<()> {
        match value {
            Value::Fixed32(v) => out.push(f32::from_bits(v)),
            Value::Bytes(b) => out.extend(le_f32(b)?),
            _ => return Err("number list of another kind".into()),
        }
        Ok(())
    }
}

/// How many numbers a tensor of these sizes has, if that is a number one can work with.
pub fn count(dims: &[usize]) -> Option<usize> {
    dims.iter().try_fold(1usize, |n, &d| n.checked_mul(d)).filter(|&n| n < 1 << 31)
}

fn le_f32(b: &[u8]) -> R<Vec<f32>> {
    if b.len() % 4 != 0 {
        return Err("float data of odd length".into());
    }
    Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

fn text(v: &Value) -> R<String> {
    match v {
        Value::Bytes(b) => String::from_utf8(b.to_vec()).map_err(|_| "a name is not text".into()),
        _ => Err("a name of another kind".into()),
    }
}

fn bytes<'a>(v: &Value<'a>) -> R<&'a [u8]> {
    match v {
        Value::Bytes(b) => Ok(b),
        _ => Err("a message of another kind".into()),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tensor {
    pub dims: Vec<usize>,
    /// Numbers as f32; empty for a tensor of integers.
    pub data: Vec<f32>,
    pub ints: Vec<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct Attribute {
    pub f: f32,
    pub i: i64,
    pub s: String,
    pub t: Option<Tensor>,
    pub ints: Vec<i64>,
    pub floats: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub op: String,
    pub name: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub attributes: HashMap<String, Attribute>,
}

impl Node {
    pub fn int(&self, name: &str, default: i64) -> i64 {
        self.attributes.get(name).map_or(default, |a| a.i)
    }
    pub fn ints(&self, name: &str) -> Option<&[i64]> {
        self.attributes.get(name).map(|a| &a.ints[..])
    }
    pub fn text(&self, name: &str) -> &str {
        self.attributes.get(name).map_or("", |a| &a.s)
    }
}

#[derive(Debug, Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub constants: HashMap<String, Tensor>,
    /// Inputs that are not constants, with their sizes.
    pub inputs: Vec<(String, Vec<usize>)>,
    pub outputs: Vec<String>,
}

fn tensor(b: &[u8]) -> R<(String, Tensor)> {
    let (mut name, mut t, mut kind) = (String::new(), Tensor::default(), 0);
    let (mut raw, mut dims, mut small): (Option<&[u8]>, Vec<i64>, Vec<i64>) = (None, vec![], vec![]);
    let mut f = Fields(b);
    while let Some((n, v)) = f.next()? {
        match n {
            1 => Fields::ints(v, &mut dims)?,
            2 => if let Value::Int(k) = v { kind = k },
            4 => Fields::floats(v, &mut t.data)?,
            5 => Fields::ints(v, &mut small)?,
            7 => Fields::ints(v, &mut t.ints)?,
            8 => name = text(&v)?,
            9 => raw = Some(bytes(&v)?),
            13 | 14 => return Err(format!("tensor {name}: its data is in another file")),
            _ => {}
        }
    }
    t.dims = dims.iter().map(|&d| usize::try_from(d).map_err(|_| format!("tensor {name}: size {d}"))).collect::<R<_>>()?;
    let count = count(&t.dims).ok_or(format!("tensor {name}: size {:?}", t.dims))?;
    match (kind, raw) {
        (1, Some(r)) => t.data = le_f32(r)?,
        (7, Some(r)) => t.ints = r.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap_or_default())).collect(),
        (6, Some(r)) => t.ints = r.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap_or_default()) as i64).collect(),
        (6, None) => t.ints = small,
        (1 | 7, None) => {}
        _ => return Err(format!("tensor {name}: number type {kind} is not supported")),
    }
    if t.data.len().max(t.ints.len()) != count {
        return Err(format!("tensor {name}: {} numbers for size {:?}", t.data.len().max(t.ints.len()), t.dims));
    }
    Ok((name, t))
}

fn node(b: &[u8]) -> R<Node> {
    let mut out = Node::default();
    let mut f = Fields(b);
    while let Some((n, v)) = f.next()? {
        match n {
            1 => out.inputs.push(text(&v)?),
            2 => out.outputs.push(text(&v)?),
            3 => out.name = text(&v)?,
            4 => out.op = text(&v)?,
            5 => {
                let (mut name, mut a) = (String::new(), Attribute::default());
                let mut g = Fields(bytes(&v)?);
                while let Some((n, v)) = g.next()? {
                    match (n, &v) {
                        (1, _) => name = text(&v)?,
                        (2, Value::Fixed32(x)) => a.f = f32::from_bits(*x),
                        (3, Value::Int(x)) => a.i = *x as i64,
                        (4, _) => a.s = text(&v).unwrap_or_default(),
                        (5, _) => a.t = Some(tensor(bytes(&v)?)?.1),
                        (7, _) => Fields::floats(v, &mut a.floats)?,
                        (8, _) => Fields::ints(v, &mut a.ints)?,
                        _ => {}
                    }
                }
                out.attributes.insert(name, a);
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Name and sizes; a size that is a name (such as the batch) or not a size (-1) counts as 1.
fn value_info(b: &[u8]) -> R<(String, Vec<usize>)> {
    let (mut name, mut dims) = (String::new(), vec![]);
    let mut f = Fields(b);
    while let Some((n, v)) = f.next()? {
        match n {
            1 => name = text(&v)?,
            2 => {
                let mut ty = Fields(bytes(&v)?);
                while let Some((1, v)) = ty.next()? {
                    let mut tt = Fields(bytes(&v)?);
                    while let Some((n, v)) = tt.next()? {
                        if n != 2 {
                            continue;
                        }
                        let mut shape = Fields(bytes(&v)?);
                        while let Some((_, v)) = shape.next()? {
                            let mut d = 1;
                            let mut dim = Fields(bytes(&v)?);
                            while let Some((n, v)) = dim.next()? {
                                if let (1, Value::Int(x)) = (n, v) {
                                    d = usize::try_from(x as i64).unwrap_or(1).max(1);
                                }
                            }
                            dims.push(d);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok((name, dims))
}

pub fn read(file: &[u8]) -> R<Graph> {
    let mut g = Graph::default();
    let mut model = Fields(file);
    let mut found = false;
    while let Some((n, v)) = model.next()? {
        if n != 7 {
            continue;
        }
        found = true;
        let mut f = Fields(bytes(&v)?);
        while let Some((n, v)) = f.next()? {
            match n {
                1 => g.nodes.push(node(bytes(&v)?)?),
                5 => {
                    let (name, t) = tensor(bytes(&v)?)?;
                    g.constants.insert(name, t);
                }
                11 => g.inputs.push(value_info(bytes(&v)?)?),
                12 => g.outputs.push(value_info(bytes(&v)?)?.0),
                _ => {}
            }
        }
    }
    if !found {
        return Err("no network in this file: not an ONNX model".into());
    }
    g.inputs.retain(|(n, _)| !g.constants.contains_key(n));
    Ok(g)
}
