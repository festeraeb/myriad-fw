//! check FOLDER [N]: the first N pictures of a test network on the CPU, compared with the answers another program gave.
use shave_nn::folder::{Folder, Score};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let f = Folder::open(args.first().ok_or("which folder?")?)?;
    let n: usize = args.get(1).map_or(Ok(50), |n| n.parse()).map_err(|_| "how many?")?;
    let mut s = Score::default();
    for k in 0..n {
        let y = f.float.run(&f.input(k)?).swap_remove(f.float.output);
        s.add(&y, &f.output(k)?, f.labels.get(k).copied());
    }
    println!("{s:?}");
    Ok(())
}
