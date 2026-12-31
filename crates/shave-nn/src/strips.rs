//! Layers that are too large for the memory are computed in strips of rows, from a tensor that fits to one that fits
//! again; what lies between them needs room for one strip only. Neighbouring strips overlap by the rows the windows need,
//! and that work is done twice. [`choose`] looks for the strips with the least of it.

use crate::compile::{arrange, cycles, from_pools, layout, lives, never_negative, place, shapes, Layout, NoRoom, Options, Ranges, Step, Store};
use crate::kernels::Programs;
use crate::net::{Net, Op};
use crate::plan::R;
use std::collections::BTreeMap;
use std::ops::Range;

/// Rows of the input that rows `r` of the output need.
fn rows_needed(s: &Step, r: (i64, i64), height: usize) -> (i64, i64) {
    let a = s.win.top + r.0 * s.win.sh as i64;
    let b = s.win.top + (r.1 - 1) * s.win.sh as i64 + s.win.kh as i64;
    // a window that sees nothing but the border still gets one row to lie beside
    let a = a.clamp(0, height as i64 - 1);
    (a, b.clamp(a + 1, height as i64))
}

/// Compute steps `a..=b` in `n` strips of rows. What is only used between them gets small stores, one per strip.
pub(crate) fn cut(stores: &mut Vec<Store>, steps: &mut Vec<Step>, a: usize, b: usize, n: usize) -> R<()> {
    if n == 0 {
        return Err("layers in 0 strips".into());
    }
    let last = steps[b].dst;
    let height = stores[last].shape.h;
    if n > height {
        return Err("a strip without rows".into());
    }
    let inside = |s: usize| s != last && steps[a..=b].iter().any(|x| x.dst == s);
    if steps.iter().enumerate().any(|(k, x)| k > b && inside(x.src) || (k < a || k > b) && inside(x.dst)) {
        return Err("a tensor inside the strips is read behind them, or a part of it is computed before or behind them".into());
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
            t.row = from as usize;
            t.win.top += from * s.win.sh as i64 - base(s.src);
            t.src = *own.get(&s.src).unwrap_or(&s.src);
            t.dst = *own.get(&s.dst).unwrap_or(&s.dst);
            new.push(t);
        }
    }
    steps.splice(a..=b, new);
    Ok(())
}

/// Cycles a step costs besides its loops: 12 SHAVEs start and wait for the last.
const PER_STEP: u64 = 600;
/// Most strips tried for a group.
const MOST: usize = 48;

/// Memory for tensors: its pieces, all of it, and the longest piece.
struct Space {
    rooms: Vec<(u32, u32)>,
    all: u64,
    piece: u64,
}

impl Space {
    /// `rooms` without their first `less` bytes.
    fn new(rooms: &[(u32, u32)], less: u64) -> Space {
        let mut rooms = rooms.to_vec();
        let mut less = less as u32;
        for r in &mut rooms {
            let n = less.min(r.1 - r.0);
            r.0 += n;
            less -= n;
        }
        rooms.retain(|r| r.1 > r.0);
        let sizes = || rooms.iter().map(|r| (r.1 - r.0) as u64);
        Space { all: sizes().sum(), piece: sizes().max().unwrap_or(0), rooms }
    }

    /// Whether everything that is there during `steps` finds a place.
    fn holds(&self, mut stores: Vec<Store>, steps: Range<usize>) -> Result<(), NoRoom> {
        stores.retain(|s| s.life.0 != usize::MAX && s.life.0 < steps.end && s.life.1 >= steps.start);
        for k in steps {
            let there = || stores.iter().filter(|s| s.life.0 <= k && k <= s.life.1).map(|s| s.size as u64);
            if there().any(|n| n > self.piece) || there().sum::<u64>() > self.all {
                let (n, all, piece) = (there().sum::<u64>(), self.all, self.piece);
                return Err(NoRoom { why: format!("{n} bytes of tensors, {all} bytes of memory, {piece} of them in one piece") });
            }
        }
        place(&mut stores, &self.rooms)
    }
}

fn cost(net: &Net, steps: &[Step]) -> u64 {
    steps.iter().map(|s| cycles(net, s) + PER_STEP).sum()
}

/// Steps computed together: first and last, and the number of strips; with 1 it is one step over a whole tensor.
type Group = (usize, usize, usize);

/// Cycles of the steps `from..=to` in `n` strips, if they fit into `space` by themselves.
fn try_group(net: &Net, stores: &[Store], steps: &[Step], (from, to, n): Group, space: &Space) -> R<u64> {
    let (mut t, mut s) = (stores.to_vec(), steps.to_vec());
    if n > 1 {
        cut(&mut t, &mut s, from, to, n)?;
        // strips need other borders than the whole tensors
        t.iter_mut().for_each(|t| t.border = [0; 4]);
        shapes(net, &mut t, &s)?;
        lives(&mut t, &s);
    }
    let all = from..from + n * (to - from + 1);
    let c = cost(net, &s[all.clone()]);
    space.holds(t, all).map(|_| c).map_err(|e| e.why)
}

/// The groups that cover all steps for the least cycles, where each fits into `space` by itself.
fn groups(net: &Net, stores: &[Store], steps: &[Step], space: &Space) -> R<Vec<Group>> {
    // for the first k steps: cycles, and the group they end with
    let mut best: Vec<Option<(u64, Group)>> = vec![None; steps.len() + 1];
    best[0] = Some((0, (0, 0, 0)));
    let mut why = String::new();
    for from in 0..steps.len() {
        let Some((before, _)) = best[from] else { continue };
        for to in from..steps.len() {
            let mut found = None;
            let reason = |e: &str| format!("{} to {}: {e}", net.layers[steps[from].layer].name, net.layers[steps[to].layer].name);
            let one = if from == to { try_group(net, stores, steps, (from, to, 1), space) } else { Err(String::new()) };
            if let Ok(c) = one {
                found = Some((before + c, (from, to, 1)));
            } else {
                // one row cannot be divided: this is the reason if there is no other
                if let (Err(e), true, 1) = (&one, why.is_empty() && from == to, steps[to].out.h) {
                    why = reason(e);
                }
                // the more strips, the less memory, and the more is computed twice
                let (mut low, mut high) = (1, steps[to].out.h.min(MOST));
                if high > 1 {
                    match try_group(net, stores, steps, (from, to, high), space) {
                        Ok(c) => found = Some((before + c, (from, to, high))),
                        Err(e) => {
                            why = reason(&e);
                            continue;
                        }
                    }
                }
                while high > low + 1 {
                    let n = (low + high) / 2;
                    match try_group(net, stores, steps, (from, to, n), space) {
                        Ok(c) => (high, found) = (n, Some((before + c, (from, to, n)))),
                        Err(_) => low = n,
                    }
                }
            }
            if let Some(f) = found.filter(|f| best[to + 1].is_none_or(|b| f.0 < b.0)) {
                best[to + 1] = Some(f);
            }
        }
    }
    let mut list = vec![];
    let mut k = steps.len();
    while k > 0 {
        let (_, g) = best[k].ok_or_else(|| format!("no strips help, {why}"))?;
        list.push(g);
        k = g.0;
    }
    list.reverse();
    Ok(list)
}

/// The options with what was chosen, and the plan they lead to.
type Found = (Options, Vec<Store>, Vec<Step>, Layout);

/// Strips (and tensors of 1 byte per value) with which everything fits, for the least work.
pub(crate) fn choose(net: &Net, ranges: &Ranges, programs: &Programs, o: &Options) -> R<Found> {
    // only a max pool writes bytes, and only convolutions read them; nothing in them is below zero
    let (whole, plain) = arrange(net, ranges, o)?;
    let small: Vec<String> = plain.iter().filter(|s| matches!(net.layers[s.layer].op, Op::MaxPool(_)) && never_negative(net, net.layers[s.layer].inputs[0])).map(|s| s.dst).filter(|&t| {
        whole[t].border == [0; 4] && from_pools(net, &plain, t) && plain.iter().filter(|s| s.src == t).all(|s| matches!(net.layers[s.layer].op, Op::Conv { depthwise: false, .. }))
    }).map(|t| whole[t].name.clone()).collect();
    // one set of such tensors: what it costs, and all that belongs to it
    let with = |set: u32| -> R<(u64, Found)> {
        let bytes: Vec<String> = small.iter().enumerate().filter(|(k, _)| set >> k & 1 != 0).map(|(_, t)| t.clone()).collect();
        let mut p = Options { bytes, ..o.clone() };
        let (stores, steps, l) = try_with(net, ranges, programs, &mut p)?;
        // values of 1 byte are less exact: they must save a twentieth of the work
        let c = cost(net, &steps);
        Ok((c + c / 20 * p.bytes.len() as u64, (p, stores, steps, l)))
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

/// Strips for `o`, and the plan they lead to.
fn try_with(net: &Net, ranges: &Ranges, programs: &Programs, o: &mut Options) -> R<(Vec<Store>, Vec<Step>, Layout)> {
    let (stores, steps) = arrange(net, ranges, o)?;
    let mut rooms = layout(net, o, programs, &stores, &steps)?.rooms;
    let mut why = String::new();
    for round in 0..12 {
        let space = Space::new(&rooms, rooms.iter().map(|r| (r.1 - r.0) as u64).sum::<u64>() * round / 64);
        let list = groups(net, &stores, &steps, &space).map_err(|e| if why.is_empty() { e } else { why.clone() })?;
        let name = |k: usize| net.layers[steps[k].layer].name.clone();
        o.strips = list.iter().filter(|g| g.2 > 1).map(|&(a, b, n)| (name(a), name(b), n)).collect();
        let (mut stores, steps) = arrange(net, ranges, o)?;
        let l = layout(net, o, programs, &stores, &steps)?;
        match place(&mut stores, &l.rooms) {
            Ok(()) => return Ok((stores, steps, l)),
            Err(e) => why = e.why,
        }
        // the work list of the strips takes room too; and where the groups do not fit to each other, less room helps
        rooms = l.rooms;
    }
    Err(why)
}
