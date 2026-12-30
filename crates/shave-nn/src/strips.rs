//! Layers that are too large for the memory are computed in strips of rows, from a tensor that fits to one that fits
//! again; what lies between them needs room for one strip only. Neighbouring strips overlap by the rows the windows need,
//! and that work is done twice. [`choose`] looks for the strips with the least of it.

use crate::compile::{arrange, layout, lives, place, shapes, work, Layout, Options, Ranges, Step, Store};
use crate::kernels::Programs;
use crate::net::{Net, Op};
use crate::plan::R;
use std::collections::BTreeMap;

/// Rows of the input that rows `r` of the output need.
fn rows_needed(s: &Step, r: (i64, i64), height: usize) -> (i64, i64) {
    let a = s.win.top + r.0 * s.win.sh as i64;
    let b = s.win.top + (r.1 - 1) * s.win.sh as i64 + s.win.kh as i64;
    (a.max(0), b.min(height as i64))
}

/// Compute steps `a..=b` in `n` strips of rows. What is only used between them gets small stores, one per strip.
pub(crate) fn cut(stores: &mut Vec<Store>, steps: &mut Vec<Step>, a: usize, b: usize, n: usize) -> R<()> {
    let last = steps[b].dst;
    let height = stores[last].shape.h;
    let inside = |s: usize| s != last && steps[a..=b].iter().any(|x| x.dst == s);
    if steps.iter().enumerate().any(|(k, x)| k > b && inside(x.src)) {
        return Err("a tensor inside the strips is read behind them".into());
    }
    let mut new = vec![];
    for k in 0..n {
        let mut need: BTreeMap<usize, (i64, i64)> = BTreeMap::new();
        need.insert(last, ((height * k / n) as i64, (height * (k + 1) / n) as i64));
        for s in steps[a..=b].iter().rev() {
            let r = *need.get(&s.dst).ok_or("a step inside the strips computes something that is not needed")?;
            let x = rows_needed(s, r, stores[s.src].shape.h);
            let e = need.entry(s.src).or_insert(x);
            *e = (e.0.min(x.0), e.1.max(x.1));
        }
        let mut own: BTreeMap<usize, usize> = BTreeMap::new();
        for (&s, r) in need.iter().filter(|x| inside(*x.0)) {
            let mut t = stores[s].clone();
            t.name = format!("{} {k}", t.name);
            t.shape.h = (r.1 - r.0) as usize;
            own.insert(s, stores.len());
            stores.push(t);
        }
        let base = |s: usize| if inside(s) { need[&s].0 } else { 0 };
        for s in &steps[a..=b] {
            let (from, to) = need[&s.dst];
            let mut t = s.clone();
            t.out.h = (to - from) as usize;
            t.to.1 = (from - base(s.dst)) as usize;
            t.win.top += from * s.win.sh as i64 - base(s.src);
            t.src = *own.get(&s.src).unwrap_or(&s.src);
            t.dst = *own.get(&s.dst).unwrap_or(&s.dst);
            new.push(t);
        }
    }
    steps.splice(a..=b, new);
    Ok(())
}

/// Work a record costs besides its multiply-adds (starting 12 SHAVEs, waiting for the last), in multiply-adds.
const PER_STEP: u64 = 50_000;
/// Most strips tried for a group.
const MOST: usize = 48;

/// Memory for tensors: all of it, and its longest piece.
#[derive(Clone, Copy)]
struct Space {
    all: u64,
    piece: u64,
}

/// Bytes of all tensors that must be there at every step; more than there can be where one of them is longer than any piece
/// of the memory.
fn need(stores: &[Store], steps: &[Step], piece: u64) -> Vec<u64> {
    (0..steps.len()).map(|k| {
        let there = || stores.iter().filter(|s| s.life.0 <= k && k <= s.life.1 && s.life.0 != usize::MAX).map(|s| s.size as u64);
        if there().any(|n| n > piece) { u64::MAX } else { there().sum() }
    }).collect()
}

fn cost(net: &Net, steps: &[Step]) -> u64 {
    steps.iter().map(|s| work(net, s) + PER_STEP).sum()
}

/// The cheapest strips that cover steps `a..=b` and need no more than `room`: first and last step, number, cost.
fn best(net: &Net, stores: &[Store], steps: &[Step], (a, b): (usize, usize), room: Space) -> Option<(usize, usize, usize, u64)> {
    let mut found: Option<(usize, usize, usize, u64)> = None;
    for from in (0..=a).rev() {
        for to in b..steps.len() {
            let height = steps[to].out.h;
            for n in 2..=height.min(MOST) {
                let (mut t, mut s) = (stores.to_vec(), steps.to_vec());
                if cut(&mut t, &mut s, from, to, n).is_err() {
                    break;
                }
                let c = cost(net, &s);
                // more strips only cost more
                if found.is_some_and(|f| f.3 <= c) {
                    break;
                }
                if shapes(net, &mut t, &s).is_err() {
                    break;
                }
                lives(&mut t, &s);
                let inside = from..from + n * (to - from + 1);
                if need(&t, &s, room.piece)[inside].iter().all(|x| *x <= room.all) {
                    found = Some((from, to, n, c));
                    break;
                }
            }
        }
    }
    found
}

/// The options with what was chosen, and the plan they lead to.
type Found = (Options, Vec<Store>, Vec<Step>, Layout);

/// Strips (and tensors of 1 byte per value) with which everything fits, for the least work.
pub(crate) fn choose(net: &Net, ranges: &Ranges, programs: &Programs, o: &Options) -> R<Found> {
    // only a max pool writes bytes, and only convolutions read them
    let (whole, plain) = arrange(net, ranges, o)?;
    let small: Vec<String> = plain.iter().filter(|s| matches!(net.layers[s.layer].op, Op::MaxPool(_))).map(|s| s.dst).filter(|&t| {
        whole[t].border == [0; 4] && plain.iter().filter(|s| s.src == t).all(|s| matches!(net.layers[s.layer].op, Op::Conv { depthwise: false, .. }))
    }).map(|t| whole[t].name.clone()).collect();
    // one set of such tensors: what it costs, and all that belongs to it
    let with = |set: u32| -> R<(u64, Found)> {
        let bytes: Vec<String> = small.iter().enumerate().filter(|(k, _)| set >> k & 1 != 0).map(|(_, t)| t.clone()).collect();
        let mut why = String::new();
        // less room than there is, when the pieces do not fit into each other
        for less in 0..8 {
            let mut p = Options { bytes: bytes.clone(), ..o.clone() };
            match try_with(net, ranges, programs, &mut p, less) {
                Ok(r) => {
                    // values of 1 byte are less exact: they must save a twentieth of the work
                    let c = cost(net, &r.1) + cost(net, &r.1) / 20 * bytes.len() as u64;
                    return Ok((c, (p, r.0, r.1, r.2)));
                }
                Err(e) => why = e,
            }
        }
        Err(why)
    };
    let none = with(0);
    if none.as_ref().is_ok_and(|f| f.1 .0.strips.is_empty()) {
        return none.map(|f| f.1);
    }
    let sets: Vec<u32> = (1..1 << small.len().min(4)).collect();
    let mut all = vec![none];
    for some in sets.chunks(8) {
        all.extend(std::thread::scope(|s| {
            let started: Vec<_> = some.iter().map(|&set| s.spawn({ let with = &with; move || with(set) })).collect();
            started.into_iter().map(|t| t.join().unwrap_or(Err("the search failed".into()))).collect::<Vec<_>>()
        }));
    }
    let why = all.iter().filter_map(|r| r.as_ref().err()).next_back().cloned().unwrap_or_default();
    // the first of equal ones
    let best = all.into_iter().flatten().reduce(|a, b| if b.0 < a.0 { b } else { a });
    best.map(|f| f.1).ok_or(format!("the network does not fit: {why}"))
}

/// Add strips to `o` wherever more than the room is needed; they leave `less` + 1 thirty-seconds of it aside.
fn try_with(net: &Net, ranges: &Ranges, programs: &Programs, o: &mut Options, less: u64) -> R<(Vec<Store>, Vec<Step>, Layout)> {
    loop {
        let (mut stores, steps) = arrange(net, ranges, o)?;
        let l = layout(net, o, programs, &stores, &steps)?;
        let room: u64 = l.rooms.iter().map(|r| (r.1 - r.0) as u64).sum();
        let piece = l.rooms.iter().map(|r| (r.1 - r.0) as u64).max().unwrap_or(0);
        let much = need(&stores, &steps, piece);
        let Some(a) = much.iter().position(|x| *x > room) else {
            place(&mut stores, &l.rooms)?;
            return Ok((stores, steps, l));
        };
        let b = a + much[a..].iter().take_while(|x| **x > room).count() - 1;
        let name = |k: usize| net.layers[steps[k].layer].name.clone();
        let taken = |k: usize| o.strips.iter().any(|(x, y, _)| {
            let at = |n: &str| net.layers.iter().position(|l| l.name == n).unwrap_or(0);
            (at(x)..=at(y)).contains(&steps[k].layer)
        });
        if taken(a) || taken(b) {
            return Err(format!("{} does not fit into {room} bytes with {piece} in one piece", name(a)));
        }
        // the work list of the strips takes room too
        let space = Space { all: room - room * (1 + less) / 32, piece };
        let (from, to, n, _) = best(net, &stores, &steps, (a, b), space).ok_or_else(|| format!("no strips help {} to {}", name(a), name(b)))?;
        if (from..=to).any(taken) {
            return Err(format!("strips around {} would overlap others", name(a)));
        }
        o.strips.push((name(from), name(to), n));
    }
}
