//! `cargo run --example kernels`: writes the programs for the SHAVEs as text into `kernels/`, one file each. The names
//! start with a number: in this order they lie in memory. Rust makes them when it needs them; Blood reads these files.

fn main() -> Result<(), String> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../kernels");
    for (k, (name, text)) in shave_nn::kernels::all().into_iter().enumerate() {
        let p = format!("{dir}/{k:02}-{name}.shv");
        std::fs::write(&p, &text).map_err(|e| format!("{p}: {e}"))?;
        println!("{name:8} {:5} lines", text.lines().count());
    }
    Ok(())
}
