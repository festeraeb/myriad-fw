//! asm FILE [ADDRESS]: assemble a text; prints every label with its address, and how many bytes the code takes per cycle
//! from label to label (what the instruction fetch has to deliver).
use shave_asm::asm::assemble;
use shave_asm::isa::{decode, Packet};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args.first().ok_or("which file?")?;
    let base = args.get(1).map_or(Ok(0x7000_0000), |a| u32::from_str_radix(a.trim_start_matches("0x"), 16)).map_err(|e| e.to_string())?;
    let p = assemble(&std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?, base)?;
    let mut labels: Vec<(u32, &str)> = p.labels.iter().map(|(n, a)| (*a, n.as_str())).collect();
    labels.sort();
    labels.push((base + p.bytes.len() as u32, "end"));
    if labels[0].0 > base {
        labels.insert(0, (base, "begin"));
    }
    for w in labels.windows(2) {
        let (mut at, end) = ((w[0].0 - base) as usize, (w[1].0 - base) as usize);
        let (mut cycles, mut packets, mut longest) = (0, 0, 0);
        // most bytes in 8 cycles one after another
        let mut last: Vec<usize> = vec![];
        let mut most = 0;
        while at < end {
            let (what, n) = decode(&p.bytes[at..])?;
            let c = if let Packet::Nop(c) = what { c } else { 1 };
            last.extend((0..c).map(|k| if k == 0 { n } else { 0 }));
            most = most.max(last.iter().rev().take(8).sum());
            (cycles, packets, longest, at) = (cycles + c, packets + 1, longest.max(n), at + n);
        }
        let bytes = end - (w[0].0 - base) as usize;
        println!("{:#010x} {:16} {bytes:5} bytes {cycles:5} cycles {packets:4} packets, longest {longest:2}, {:.2} bytes a cycle, at most {most} in 8", w[0].0, w[0].1, bytes as f64 / (cycles as f64).max(1.0));
    }
    Ok(())
}
