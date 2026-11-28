//! The bounding-box frustum test and its vector transform natively (#171).
//!
//! 0x823b0fc0 `transform(out r3, v r4, m r5)`: the vec4 `v` times the 4x4 row-major `m`, each
//! component the game's chain of one multiply and three fused multiply-adds (rounded to single
//! after each, as the recompiled code does), in its order.
//!
//! 0x823b4f58 `test(corners r3) -> r3`: the 8 corners (vec4s, 16 bytes apart) through the
//! view-projection at `*0x827b6c10 + 0xd0`; per axis, how many are below -w (x, y) or 0 (z) and
//! above w. 0 = all 8 outside one plane (culled), 4 = none outside any (inside), else 8 | 2 (some
//! corner in front of the near plane) | 16 (some beyond the far one).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use guest::cpu::{Cpu, Stop};
use guest::mem::Memory;

pub const TRANSFORM: u32 = 0x823B_0FC0;
pub const FRUSTUM_TEST: u32 = 0x823B_4F58;
/// The view state holding the view-projection (at +0xd0).
const VIEW: u32 = 0x827B_6C10;
/// The z test's 0.0.
const ZERO: u32 = 0x8200_0968;

pub static GAMES: [std::sync::OnceLock<crate::rec::FuncFn>; 2] = [std::sync::OnceLock::new(), std::sync::OnceLock::new()];
/// LMA_HLE_COMMIT=check: [transforms compared, differ, tests compared, differ].
pub static CHECK: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn s(x: f64) -> f64 {
    x as f32 as f64
}

fn floats<const N: usize>(m: &mut Memory, a: u32) -> [f64; N] {
    std::array::from_fn(|i| f32::from_bits(m.read32(a.wrapping_add(4 * i as u32))) as f64)
}

/// `v * m` as 0x823b0fc0 computes it.
pub fn transform(v: [f64; 4], m: &[f64; 16]) -> [f64; 4] {
    // component j: m[4+j]*v1 first, then + m[8+j]*v2 or + m[j]*v0 as the game orders them
    let x = s(v[0].mul_add(m[0], s(m[12].mul_add(v[3], s(m[4].mul_add(v[1], s(m[8] * v[2])))))));
    let y = s(m[13].mul_add(v[3], s(m[9].mul_add(v[2], s(m[1].mul_add(v[0], s(m[5] * v[1])))))));
    let z = s(m[14].mul_add(v[3], s(m[10].mul_add(v[2], s(m[2].mul_add(v[0], s(m[6] * v[1])))))));
    let w = s(m[15].mul_add(v[3], s(m[11].mul_add(v[2], s(m[3].mul_add(v[0], s(m[7] * v[1])))))));
    [x, y, z, w]
}

/// 0x823b4f58's answer for the corners at `corners` against `vp`.
pub fn frustum_test(m: &mut Memory, corners: u32, vp: &[f64; 16], zero: f64) -> u32 {
    // below / above counts for x, y, z
    let (mut lo, mut hi) = ([0u32; 3], [0u32; 3]);
    let mut flags = 0u32;
    for k in 0..8u32 {
        let [x, y, z, w] = transform(floats::<4>(m, corners.wrapping_add(16 * k)), vp);
        let nw = -w;
        if nw > x {
            lo[0] += 1;
        } else if x > w {
            hi[0] += 1;
        }
        if nw > y {
            lo[1] += 1;
        } else if y > w {
            hi[1] += 1;
        }
        if z < zero {
            flags |= 2;
            lo[2] += 1;
        } else if z > w {
            flags |= 16;
            hi[2] += 1;
        }
    }
    let mut inside = 0;
    for a in 0..3 {
        if lo[a] == 8 || hi[a] == 8 {
            return 0;
        }
        if lo[a] == 0 && hi[a] == 0 {
            inside += 1;
        }
    }
    if inside == 3 { 4 } else { flags | 8 }
}

fn view_projection(m: &mut Memory) -> [f64; 16] {
    let v = m.read32(VIEW);
    floats::<16>(m, v.wrapping_add(0xd0))
}

/// Both as block-table entries (in `guest::hooks::ADDRESSES`: their callers call them directly).
pub fn transform_block(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64) -> Result<u32, Stop> {
    let game = *GAMES[0].get().expect("installed with the block");
    let mode = crate::hle_commit::mode();
    if pc != TRANSFORM || !matches!(mode, Some("1") | Some("check")) {
        return game(c, m, pc, b);
    }
    let (out, v, mat, lr) = (c.gpr[3] as u32, c.gpr[4] as u32, c.gpr[5] as u32, c.lr as u32 & !3);
    let r = transform(floats::<4>(m, v), &floats::<16>(m, mat));
    let words = r.map(|x| (x as f32).to_bits());
    if mode == Some("check") {
        let res = game(c, m, pc, b);
        if !matches!(res, Ok(next) if next == lr) {
            return res;
        }
        let got: [u32; 4] = std::array::from_fn(|i| m.read32(out + 4 * i as u32));
        let n = CHECK[0].fetch_add(1, Relaxed) + 1;
        if got != words && CHECK[1].fetch_add(1, Relaxed) < 8 {
            eprintln!("LMA_HLE_COMMIT check: transform from {lr:#010x}: native {words:x?}, game {got:x?}");
        }
        if n % 1_000_000 == 0 {
            eprintln!("LMA_HLE_COMMIT check: {n} transforms compared, {} differ", CHECK[1].load(Relaxed));
        }
        return res;
    }
    for (i, w) in words.iter().enumerate() {
        m.write32(out + 4 * i as u32, *w);
    }
    *b -= 1;
    Ok(lr)
}

pub fn frustum_block(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64) -> Result<u32, Stop> {
    let game = *GAMES[1].get().expect("installed with the block");
    let mode = crate::hle_commit::mode();
    if pc != FRUSTUM_TEST || !matches!(mode, Some("1") | Some("check")) {
        return game(c, m, pc, b);
    }
    let (corners, lr) = (c.gpr[3] as u32, c.lr as u32 & !3);
    let vp = view_projection(m);
    let zero = f32::from_bits(m.read32(ZERO)) as f64;
    let want = frustum_test(m, corners, &vp, zero);
    if mode == Some("check") {
        let res = game(c, m, pc, b);
        if !matches!(res, Ok(next) if next == lr) {
            return res;
        }
        let got = c.gpr[3] as u32;
        let n = CHECK[2].fetch_add(1, Relaxed) + 1;
        if got != want && CHECK[3].fetch_add(1, Relaxed) < 8 {
            eprintln!("LMA_HLE_COMMIT check: frustum test of {corners:#x} from {lr:#010x}: native {want}, game {got}");
        }
        if n % 200_000 == 0 {
            eprintln!("LMA_HLE_COMMIT check: {n} frustum tests compared, {} differ", CHECK[3].load(Relaxed));
        }
        return res;
    }
    c.gpr[3] = want as u64;
    *b -= 1;
    Ok(lr)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: [f64; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

    #[test]
    fn transform_by_identity_and_a_translation() {
        assert_eq!(transform([1.0, 2.0, 3.0, 1.0], &ID), [1.0, 2.0, 3.0, 1.0]);
        let mut t = ID;
        t[12] = 5.0; // row-major: row 3 = translation, v * m
        assert_eq!(transform([1.0, 2.0, 3.0, 1.0], &t), [6.0, 2.0, 3.0, 1.0]);
    }

    /// A unit box around a point: inside, straddling the near plane (8 | 2), and wholly beyond x.
    #[test]
    fn frustum_answers_inside_straddling_and_culled() {
        let mut m = crate::mem::Memory::new();
        let a = 0x4080_0000u32;
        let put = |m: &mut crate::mem::Memory, c: [f32; 3]| {
            for k in 0..8u32 {
                let p = [c[0] + if k & 1 != 0 { 0.1 } else { -0.1 }, c[1] + if k & 2 != 0 { 0.1 } else { -0.1 }, c[2] + if k & 4 != 0 { 0.1 } else { -0.1 }, 1.0];
                for (i, f) in p.iter().enumerate() {
                    m.write32(a + 16 * k + 4 * i as u32, f.to_bits());
                }
            }
        };
        put(&mut m, [0.0, 0.0, 0.5]);
        assert_eq!(frustum_test(&mut m, a, &ID, 0.0), 4);
        put(&mut m, [0.0, 0.0, 0.0]);
        assert_eq!(frustum_test(&mut m, a, &ID, 0.0), 8 | 2);
        put(&mut m, [3.0, 0.0, 0.5]);
        assert_eq!(frustum_test(&mut m, a, &ID, 0.0), 0);
    }
}
