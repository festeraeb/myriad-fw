//! Just enough linker for our two LEON programs: 32-bit little-endian SPARC ELF object in, flat image for one address
//! out. The usual linkers know big-endian SPARC only.

type R<T> = Result<T, String>;

struct Section {
    name: String,
    kind: u32,
    flags: u32,
    offset: usize,
    size: usize,
    link: usize,
    info: usize,
    align: usize,
}

const ALLOC: u32 = 2;
const NOBITS: u32 = 8;
const RELA: u32 = 4;
const SYMTAB: u32 = 2;
/// All memory of the chip.
const MOST: usize = 0x20_0000;

fn u32_at(d: &[u8], at: usize) -> R<u32> {
    let b = d.get(at..at + 4).ok_or(format!("object ends before {at:#x}"))?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u16_at(d: &[u8], at: usize) -> R<usize> {
    let b = d.get(at..at + 2).ok_or(format!("object ends before {at:#x}"))?;
    Ok(u16::from_le_bytes([b[0], b[1]]) as usize)
}

fn text_at(d: &[u8], at: usize) -> String {
    d.get(at..).unwrap_or(&[]).iter().take_while(|&&c| c != 0).map(|&c| c as char).collect()
}

/// Link the object for `base`; the section `first` (the entry) comes first.
pub fn link(obj: &[u8], base: u32, first: &str) -> R<Vec<u8>> {
    const HEAD: [u8; 7] = [0x7F, b'E', b'L', b'F', 1, 1, 1];
    if !obj.starts_with(&HEAD) || u16_at(obj, 16)? != 1 || u16_at(obj, 18)? != 2 {
        return Err("not a 32-bit little-endian SPARC object".into());
    }
    let (table, count, names) = (u32_at(obj, 32)? as usize, u16_at(obj, 48)?, u16_at(obj, 50)?);
    let names = u32_at(obj, table + 40 * names + 16)? as usize;
    let mut sections = Vec::new();
    for i in 0..count {
        let f = |k: usize| u32_at(obj, table + 40 * i + 4 * k).map(|v| v as usize);
        sections.push(Section {
            name: text_at(obj, names + f(0)?),
            kind: f(1)? as u32,
            flags: f(2)? as u32,
            offset: f(4)?,
            size: f(5)?,
            link: f(6)?,
            info: f(7)?,
            align: f(8)?.max(4),
        });
    }

    let mut order: Vec<usize> =
        (0..count).filter(|&i| sections[i].flags & ALLOC != 0 && sections[i].size > 0).collect();
    order.sort_by_key(|&i| sections[i].name != first);
    if order.first().is_none_or(|&i| sections[i].name != first) {
        return Err(format!("no section {first}"));
    }
    let mut image = Vec::new();
    let mut place = vec![None; count];
    for &i in &order {
        let s = &sections[i];
        let at = image.len().next_multiple_of(s.align);
        if at + s.size > MOST {
            return Err(format!("{} does not fit: {} bytes at {at:#x} of {MOST:#x}", s.name, s.size));
        }
        image.resize(at, 0);
        place[i] = Some(image.len());
        if s.kind == NOBITS {
            image.resize(image.len() + s.size, 0);
        } else {
            image.extend(obj.get(s.offset..s.offset + s.size).ok_or(format!("{} is cut off", s.name))?);
        }
    }

    for r in sections.iter().filter(|s| s.kind == RELA) {
        let Some(Some(at)) = place.get(r.info).copied() else { continue };
        let symbols = sections.get(r.link).filter(|s| s.kind == SYMTAB).ok_or("relocations without symbols")?;
        for k in 0..r.size / 12 {
            let e = r.offset + 12 * k;
            let (offset, info, addend) = (u32_at(obj, e)? as usize, u32_at(obj, e + 4)?, u32_at(obj, e + 8)?);
            let sym = symbols.offset + 16 * (info >> 8) as usize;
            let (value, home) = (u32_at(obj, sym + 4)?, u16_at(obj, sym + 14)?);
            let Some(Some(target)) = place.get(home).copied().filter(|_| home != 0) else {
                let strings = sections[symbols.link].offset;
                return Err(format!("undefined symbol {}", text_at(obj, strings + u32_at(obj, sym)? as usize)));
            };
            let to = (base + target as u32).wrapping_add(value).wrapping_add(addend);
            let here = at + offset;
            let away = to.wrapping_sub(base + here as u32) as i32 >> 2;
            let old = u32_at(&image, here)?;
            let new = match info & 0xFF {
                3 => to,
                7 => 1 << 30 | away as u32 & 0x3FFF_FFFF,
                8 if (-(1 << 21)..1 << 21).contains(&away) => old & !0x3F_FFFF | away as u32 & 0x3F_FFFF,
                9 => old & !0x3F_FFFF | to >> 10,
                12 => old & !0x3FF | to & 0x3FF,
                kind => return Err(format!("relocation type {kind} at {here:#x} is not supported")),
            };
            image[here..here + 4].copy_from_slice(&new.to_le_bytes());
        }
    }
    image.resize(image.len().next_multiple_of(4), 0);
    Ok(image)
}

/// Boot stream for the boot ROM: load one image and start it (formats: docs/HISTORY.md, `tools/mkmvcmd.py`).
pub fn boot_stream(image: &[u8], base: u32) -> R<Vec<u8>> {
    if image.is_empty() || image.len() % 4 != 0 {
        return Err(format!("an image of {} bytes: the boot ROM loads whole words", image.len()));
    }
    let words = u16::try_from(image.len() / 4).map_err(|_| format!("{} bytes are too many for one load command", image.len()))?;
    fn label(out: &mut Vec<u8>, text: &str) {
        out.push(0xA8);
        out.extend(&(text.len() as u32 + 2).to_le_bytes()[..3]);
        out.extend(text.bytes().chain([0]));
    }
    fn long(out: &mut Vec<u8>, v: u32) {
        out.extend(v.to_le_bytes());
    }
    let mut out = b"MA2x".to_vec();
    label(&mut out, "cesarops-probe.elf");
    for at in [0x20FC_0028, 0x20FC_0030] {
        out.push(0x9A);
        long(&mut out, at);
        long(&mut out, 0x1111_1111);
    }
    label(&mut out, ".text");
    while !(out.len() + 7).is_multiple_of(4) {
        out.push(0);
    }
    out.push(0x8A);
    long(&mut out, base);
    out.extend(words.to_le_bytes());
    out.extend(image);
    out.push(0xA4);
    long(&mut out, base);
    out.push(0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_what_is_not_an_object() {
        assert!(link(b"\x7fELF\x02\x01\x01", 0, ".text").is_err());
        assert!(link(&[], 0, ".text").is_err());
    }

    /// Byte for byte what `tools/mkmvcmd.py` writes, the format our probes and the monitor booted with.
    #[test]
    fn boot_stream_as_before() {
        let code = [1u8, 0, 0, 0, 2, 0, 0, 0];
        let s = boot_stream(&code, 0x7018_0000).unwrap();
        let mut want = b"MA2x\xa8\x14\0\0cesarops-probe.elf\0".to_vec();
        want.extend(b"\x9a\x28\x00\xfc\x20\x11\x11\x11\x11\x9a\x30\x00\xfc\x20\x11\x11\x11\x11\xa8\x07\0\0.text\0");
        while !(want.len() + 7).is_multiple_of(4) {
            want.push(0);
        }
        want.extend(b"\x8a\x00\x00\x18\x70\x02\x00");
        assert_eq!(want.len() % 4, 0, "the data must be word aligned");
        want.extend(code);
        want.extend(b"\xa4\x00\x00\x18\x70\x00");
        assert_eq!(s, want);
    }

    #[test]
    fn length_of_a_large_image() {
        let s = boot_stream(&[7; 70_000], 0x7018_0000).unwrap();
        let at = s.len() - 6 - 70_000 - 2;
        assert_eq!(s[at..at + 2], 17_500u16.to_le_bytes());
        assert!(boot_stream(&vec![7; 262_144], 0x7018_0000).is_err());
        assert!(boot_stream(&[7; 5], 0x7018_0000).is_err() && boot_stream(&[], 0x7018_0000).is_err());
    }
}
