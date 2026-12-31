//! Every instruction form of the Rust encoder with every value its fields take, then the test programs and some random
//! numbers. compare/forms.blood prints the same with the Blood encoder.
use shave_asm::{programs as p, Insn, Insn::*, Lsu::*, I, MAX_OFFSET};
use std::io::{self, BufWriter, Write};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

fn words(name: &str, w: &[u32]) -> String {
    format!("{name}: {}", hex(&w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>()))
}

fn main() -> io::Result<()> {
    let mut o = BufWriter::new(io::stdout().lock());
    let mut line = |text: String, i: Insn| writeln!(o, "{text} = {}", hex(&i.encode()));
    for n in 1..=8 {
        line(format!("NOP {n}"), Nop(n))?;
    }
    for r in 0..32 {
        line(format!("BRU.SWIH {r}"), Swih(r))?;
    }
    for r in 0..32 {
        for delay in 0..=255 {
            line(format!("BRU.JMP i{r} {delay}"), Jmp(I(r), delay))?;
        }
    }
    for d in 0..32 {
        for a in 0..32 {
            for b in 0..32 {
                line(format!("IAU.ADD i{d} i{a} i{b}"), Add(I(d), I(a), I(b)))?;
            }
        }
    }
    for d in 0..32 {
        for a in 0..32 {
            for v in 0..128 {
                line(format!("IAU.ADD i{d} i{a} {v}"), AddImm(I(d), I(a), v))?;
            }
        }
    }
    for (name, make) in [
        ("LSU0.LDO.32", (|r, b, o| Ldo32(L0, r, b, o)) as fn(I, I, u16) -> Insn),
        ("LSU1.LDO.32", |r, b, o| Ldo32(L1, r, b, o)),
        ("LSU0.STO.32", |r, b, o| Sto32(L0, r, b, o)),
        ("LSU1.STO.32", |r, b, o| Sto32(L1, r, b, o)),
    ] {
        for r in 0..32 {
            for b in 0..32 {
                for offset in (0..=MAX_OFFSET).step_by(4) {
                    line(format!("{name} i{r} i{b} {offset}"), make(I(r), I(b), offset))?;
                }
            }
        }
    }

    writeln!(o, "{}", words("stub", &p::stub()))?;
    let (code, stop) = p::sled();
    writeln!(o, "{} stop {stop}", words("sled", &code))?;
    let (code, stop) = p::probe(Add(I(5), I(6), I(7)));
    writeln!(o, "{} stop {stop}", words("probe", &code))?;
    let (code, stop) = p::store_word();
    writeln!(o, "{} stop {stop}", words("store", &code))?;
    writeln!(o, "{}", words("sum", &p::index_and_sum()))?;
    let a = p::add_blocks();
    writeln!(o, "{} turn {} finish {}", words("add_blocks", &a.code), a.turn, a.finish)?;
    let mut x = 0xA11C_E000;
    for _ in 0..1000 {
        x = shave_ctl::next_random(x);
        writeln!(o, "random {x:08x}")?;
    }
    o.flush()
}
