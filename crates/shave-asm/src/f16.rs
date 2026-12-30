//! 16-bit floats as the SHAVE computes them: round to nearest, ties to even, results below 2^-14 become zero.

/// Smallest value the vector unit keeps.
const SMALLEST: f64 = 1.0 / 16384.0;

pub fn from_f64(x: f64) -> u16 {
    let sign = if x.is_sign_negative() { 0x8000 } else { 0 };
    let a = x.abs();
    if a.is_nan() {
        return 0x7E00;
    }
    if a >= 65520.0 {
        return sign | 0x7C00;
    }
    // below the smallest normal number the grid is that of the smallest one; what does not round up to it is zero
    let e = if a < SMALLEST { -14 } else { ((a.to_bits() >> 52) as i32 - 1023).max(-14) };
    let m = (a * 2f64.powi(10 - e)).round_ties_even() as u32;
    if m < 1024 { sign } else { sign | (((e + 14) as u32) << 10).wrapping_add(m) as u16 }
}

/// The same as [`from_f64`], by moving bits. Without branches, so that eight of them become vector instructions.
#[inline(always)]
pub fn from_f32(x: f32) -> u16 {
    let b = x.to_bits();
    let (sign, a) = (b >> 16 & 0x8000, b & 0x7FFF_FFFF);
    let m = a.wrapping_sub(0x3800_0000);
    let normal = m.wrapping_add(0xFFF + (m >> 13 & 1)) >> 13;
    // below 2^-14 only what rounds up to it is kept
    let small = if a >= 0x387F_E000 { 0x0400 } else { 0 };
    let r = if a < 0x3880_0000 { small } else { normal };
    let r = if a >= 0x477F_F000 { 0x7C00 } else { r };
    if a > 0x7F80_0000 { 0x7E00 } else { (sign | r) as u16 }
}

pub fn to_f64(h: u16) -> f64 {
    to_f32(h) as f64
}

#[inline(always)]
pub fn to_f32(h: u16) -> f32 {
    let (sign, a) = ((h as u32 & 0x8000) << 16, h as u32 & 0x7FFF);
    // move the exponent by a product, which also counts the leading zeros of the smallest numbers
    let x = (f32::from_bits(a << 13) * f32::from_bits(0x7780_0000)).to_bits();
    f32::from_bits(sign | if a >= 0x7C00 { x | 0x7F80_0000 } else { x })
}

// A 32-bit float has more than twice the bits of a 16-bit one, so rounding twice gives the same as rounding once.
#[inline(always)]
pub fn add(a: u16, b: u16) -> u16 {
    from_f32(to_f32(a) + to_f32(b))
}

#[inline(always)]
pub fn mul(a: u16, b: u16) -> u16 {
    from_f32(to_f32(a) * to_f32(b))
}

/// `a * b`, and that added to `sum`: one term of a running sum in 8 lanes.
pub fn term(sum: Option<&[u16; 8]>, a: &[u16; 8], b: &[u16; 8]) -> [u16; 8] {
    let mut r = [0; 8];
    for l in 0..8 {
        r[l] = mul(a[l], b[l]);
    }
    if let Some(s) = sum {
        for l in 0..8 {
            r[l] = add(s[l], r[l]);
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_number_comes_back() {
        for h in 0..=0xFFFFu16 {
            let x = to_f64(h);
            let want = if x.is_nan() { 0x7E00 } else if h & 0x7C00 == 0 { h & 0x8000 } else { h };
            assert_eq!(from_f64(x), want, "{h:#06x} = {x}");
        }
    }

    #[test]
    fn both_ways_of_rounding_agree() {
        let mut x = 0u32;
        for _ in 0..2_000_000 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let f = f32::from_bits(x);
            assert_eq!(from_f32(f), from_f64(f as f64), "{f:e}");
        }
        for h in 0..=0x7BFFu16 {
            // the numbers between two neighbours: a little below, on and above the middle
            let (a, b) = (to_f32(h), to_f32(h + 1));
            let m = (a + b) / 2.0;
            for f in [f32::from_bits(m.to_bits() - 1), m, f32::from_bits(m.to_bits() + 1)] {
                assert_eq!((from_f32(f), from_f32(-f)), (from_f64(f as f64), from_f64(-f as f64)), "{f:e}");
            }
        }
    }

    #[test]
    fn rounding() {
        assert_eq!(from_f64(1.0 + 1.0 / 2048.0), 0x3C00, "a tie goes to the even number");
        assert_eq!(from_f64(1.0 + 3.0 / 2048.0), 0x3C02);
        assert_eq!(from_f64(1.0 + 1.0001 / 2048.0), 0x3C01);
        assert_eq!(from_f64(2.0 - 1.0 / 4096.0), 0x4000, "carry into the exponent");
        assert_eq!(from_f64(SMALLEST * (1.0 - 1.0 / 4096.0)), 0x0400, "rounds up to the smallest number");
        assert_eq!(from_f64(SMALLEST * 0.99), 0, "flushed");
        assert_eq!((from_f64(65519.0), from_f64(65520.0), from_f64(-1e9)), (0x7BFF, 0x7C00, 0xFC00));
        assert_eq!((mul(0x3C00, 0xC000), add(0x3C00, 0xBC00)), (0xC000, 0));
    }
}
