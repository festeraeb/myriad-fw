//! net FILE.onnx : the layers. net FILE.onnx INPUT.f32 : the answer on the CPU, one number per line.
use shave_nn::{net::Net, onnx};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = std::fs::read(&args[0]).map_err(|e| e.to_string())?;
    let net = Net::from_onnx(&onnx::read(&file)?)?;
    let Some(input) = args.get(1) else {
        print!("{}", net.describe());
        return Ok(());
    };
    let x: Vec<f32> = std::fs::read(input).map_err(|e| e.to_string())?.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let all = net.run(&x);
    all[net.output].iter().for_each(|v| println!("{v}"));
    Ok(())
}
