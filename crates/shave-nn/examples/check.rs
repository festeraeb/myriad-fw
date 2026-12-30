//! check FOLDER [N]: the first N pictures of a test network (model.onnx, inputs/, outputs/, labels.csv) on the CPU,
//! compared with the answers another program gave.
use shave_nn::{net::Net, onnx};
use std::path::Path;

fn floats(p: impl AsRef<Path>) -> Result<Vec<f32>, String> {
    let b = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.as_ref().display()))?;
    Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = Path::new(&args[0]);
    let n: usize = args.get(1).map_or(Ok(50), |n| n.parse()).map_err(|_| "how many?")?;
    let net = Net::from_onnx(&onnx::read(&std::fs::read(dir.join("model.onnx")).map_err(|e| e.to_string())?)?)?;
    let labels = std::fs::read_to_string(dir.join("labels.csv")).map_err(|e| e.to_string())?;
    let labels: Vec<usize> = labels.lines().skip(1).map(|l| l.split(',').nth(1).and_then(|x| x.parse().ok()).ok_or(format!("label in {l}"))).collect::<Result<_, _>>()?;
    let top = |x: &[f32]| (0..x.len()).max_by(|&a, &b| x[a].total_cmp(&x[b])).unwrap_or(0);
    let (mut worst, mut largest, mut same, mut right) = (0.0f32, 0.0f32, 0, 0);
    let n = n.min(labels.len());
    for (k, label) in labels.iter().enumerate().take(n) {
        let y = net.run(&floats(dir.join(format!("inputs/{k:03}.f32")))?).swap_remove(net.output);
        let want = floats(dir.join(format!("outputs/{k:03}.f32")))?;
        assert_eq!(y.len(), want.len());
        worst = y.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(worst, f32::max);
        largest = want.iter().map(|x| x.abs()).fold(largest, f32::max);
        same += usize::from(top(&y) == top(&want));
        right += usize::from(top(&y) == *label);
    }
    println!("{n} pictures: largest difference {worst} (answers up to {largest}), same class {same}, right class {right}");
    Ok(())
}
