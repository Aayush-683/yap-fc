//! G.711 µ-law.

pub fn linear_to_ulaw(s: i16) -> u8 {
    const BIAS: i32 = 0x84;
    let mut x = s as i32;
    let sign = if x < 0 {
        x = -x;
        0x80
    } else {
        0
    };
    x = (x + BIAS).min(32635 + BIAS);
    let mut exp = 7;
    while exp > 0 && x & (0x4000 >> (7 - exp)) == 0 {
        exp -= 1;
    }
    let mant = (x >> (exp + 3)) & 0x0F;
    !(sign | (exp << 4) | mant) as u8
}

pub fn ulaw_to_linear(u: u8) -> i16 {
    let u = !u;
    let sign = u & 0x80;
    let exp = ((u >> 4) & 0x07) as i32;
    let mant = (u & 0x0F) as i32;
    let x = (((mant << 3) + 0x84) << exp) - 0x84;
    (if sign != 0 { -x } else { x }) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_is_close() {
        for s in [-30000i16, -1000, -10, 0, 10, 1000, 30000] {
            let back = ulaw_to_linear(linear_to_ulaw(s));
            assert!((back as i32 - s as i32).abs() <= (s as i32).abs() / 16 + 8, "{s} -> {back}");
        }
    }
}
