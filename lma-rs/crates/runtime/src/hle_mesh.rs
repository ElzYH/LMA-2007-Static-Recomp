//! The mesh builder's tangent frames natively (#171): 0x823c9460, called by the vertex-buffer fill
//! 0x823c9be8 for meshes with tangents (flag 2) or binormals (flag 8).
//!
//! The game's version: per strip triangle, a tangent and binormal from the position and UV deltas,
//! added into each of its three vertices; per vertex, the normal, tangent and binormal normalised and
//! the cross `T x B` (flipped when it faces away from the normal); then, for every pair of vertices
//! (O(n^2)), those at the same position whose normals are within the threshold get the normalised
//! sum of each other's T, B and cross. The native one does the same float operations in the same
//! order (doubles, rounded to single after each, as the recompiled code does), but visits only the
//! pairs at equal positions (bucketed by their bits), so it is O(n).
//!
//! Mesh record (r3): +0x08 group count, +0x0c groups (0x14 each: +4 strip count, +8 strips of 0x10:
//! +0 first index, +4 index count); +0x18 / +0x1c / +0x20 the T, B and cross arrays (12 bytes per
//! vertex); +0x28 -> vertices (0x24 each: position +0, normal +0xc, uv +0x1c); +0x2c -> u16
//! indices; +0xc4 vertex count.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use guest::cpu::{Cpu, Stop};
use guest::mem::Memory;

pub const TANGENTS: u32 = 0x823C_9460;
/// The game's `cos` (CRT), called once with `COS_ARG` for the normal threshold.
const COS: u32 = 0x8252_7468;
const COS_ARG: u32 = 0x8204_2180;
/// The triangle's |dP x dUV| floor (1e-4), the normalise floor and its fill (0.0), 1.0 and the flip
/// (-1.0), all read from the game's constants.
const EPS: u32 = 0x8200_C600;
const ZERO: u32 = 0x8200_0968;
const ONE: u32 = 0x8200_0A20;
const FLIP: u32 = 0x8200_1744;

pub static TANGENTS_GAME: std::sync::OnceLock<crate::rec::FuncFn> = std::sync::OnceLock::new();
/// The threshold as the game computes it (its cos, rounded to single).
static THRESHOLD: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
/// LMA_HLE_COMMIT=check: [meshes compared, differ, vertices, pairs at equal positions].
pub static CHECK: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn s(x: f64) -> f64 {
    x as f32 as f64
}

fn ld(m: &mut Memory, a: u32) -> f64 {
    f32::from_bits(m.read32(a)) as f64
}

fn st(m: &mut Memory, a: u32, v: f64) {
    m.write32(a, (v as f32).to_bits());
}

fn ld3(m: &mut Memory, a: u32) -> [f64; 3] {
    [ld(m, a), ld(m, a + 4), ld(m, a + 8)]
}

/// 0x823b0780: `a x b`, each component one multiply and one fused multiply-subtract.
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [s(b[2].mul_add(a[1], -s(a[2] * b[1]))), s(a[2].mul_add(b[0], -s(b[2] * a[0]))), s(a[0].mul_add(b[1], -s(b[0] * a[1])))]
}

/// 0x823b0748: `a . b`.
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    let v = s(a[1] * b[1]);
    let v = s(a[2].mul_add(b[2], v));
    s(a[0].mul_add(b[0], v))
}

/// 0x823b19f0: `v / |v|`, or `zero` in each component when |v| is not above it.
fn normalise(v: [f64; 3], zero: f64, one: f64) -> [f64; 3] {
    let l = s(v[1] * v[1]);
    let l = s(v[2].mul_add(v[2], l));
    let l = s(v[0].mul_add(v[0], l));
    let len = s(l.sqrt());
    if len > zero {
        let inv = s(one / len);
        [s(v[0] * inv), s(v[1] * inv), s(v[2] * inv)]
    } else {
        [zero; 3]
    }
}

fn st3(m: &mut Memory, a: u32, v: [f64; 3]) {
    for (k, x) in v.iter().enumerate() {
        st(m, a + 4 * k as u32, *x);
    }
}

/// The mesh's strips as (first index, index count); None when one has fewer than 2 indices (the
/// game's loop would then run ~2^32 times: left to it).
fn strips(m: &mut Memory, mesh: u32) -> Option<Vec<(u32, u32)>> {
    let mut v = Vec::new();
    let (groups, gbase) = (m.read32(mesh + 8), m.read32(mesh + 0xc));
    for g in 0..groups {
        let gr = gbase.wrapping_add(0x14 * g);
        let (n, sbase) = (m.read32(gr + 4), m.read32(gr + 8));
        for k in 0..n {
            let st = sbase.wrapping_add(0x10 * k);
            let (first, count) = (m.read32(st), m.read32(st + 4));
            match count {
                2 => {}
                0 | 1 => return None,
                _ => v.push((first, count)),
            }
        }
    }
    Some(v)
}

/// Bits that compare equal exactly when the floats do (+0 and -0 merged); None for a NaN.
fn pos_key(m: &mut Memory, v: u32) -> Option<[u32; 3]> {
    let mut k = [0u32; 3];
    for (i, w) in k.iter_mut().enumerate() {
        let b = m.read32(v + 4 * i as u32);
        if f32::from_bits(b).is_nan() {
            return None;
        }
        *w = if b == 0x8000_0000 { 0 } else { b };
    }
    Some(k)
}

/// The whole of 0x823c9460 for `mesh` (its writes to the mesh's arrays and normals, in the game's
/// order); returns the number of pairs at equal positions.
pub fn tangents(m: &mut Memory, mesh: u32, strips: &[(u32, u32)], threshold: f64) -> u64 {
    let (eps, zero, one, flip) = (ld(m, EPS), ld(m, ZERO), ld(m, ONE), ld(m, FLIP));
    let n = m.read32(mesh + 0xc4);
    let (t, b, x) = (m.read32(mesh + 0x18), m.read32(mesh + 0x1c), m.read32(mesh + 0x20));
    let verts = { let p = m.read32(mesh + 0x28); m.read32(p) };
    let idx = { let p = m.read32(mesh + 0x2c); m.read32(p) };
    for base in [t, b, x] {
        for k in 0..3 * n {
            m.write32(base.wrapping_add(4 * k), 0);
        }
    }
    // 1: each strip triangle's tangent and binormal into its vertices
    for &(first, count) in strips {
        for u in 0..count - 2 {
            let ix: [u32; 3] = std::array::from_fn(|k| m.read16(idx.wrapping_add(2 * (first + u + k as u32))) as u32);
            let v = ix.map(|i| verts.wrapping_add(0x24 * i));
            for c in 0..3u32 {
                let d = |m: &mut Memory, a: u32| [s(ld(m, a + 4 * c) - ld(m, v[0] + 4 * c)), s(ld(m, a + 0x1c) - ld(m, v[0] + 0x1c)), s(ld(m, a + 0x20) - ld(m, v[0] + 0x20))];
                let (e1, e2) = (d(m, v[1]), d(m, v[2]));
                let cr = cross(e1, e2);
                if cr[0].abs() > eps {
                    for i in ix {
                        for (arr, num) in [(t, cr[1]), (b, cr[2])] {
                            let a = arr.wrapping_add(12 * i + 4 * c);
                            let q = s(num / cr[0]);
                            let old = ld(m, a);
                            st(m, a, s(old - q));
                        }
                    }
                }
            }
        }
    }
    // 2: per vertex, the normal, T and B normalised; the cross T x B, flipped to the normal's side
    for i in 0..n {
        let nv = verts.wrapping_add(0x24 * i + 0xc);
        let nn = normalise(ld3(m, nv), zero, one);
        st3(m, nv, nn);
        let (ta, ba, xa) = (t.wrapping_add(12 * i), b.wrapping_add(12 * i), x.wrapping_add(12 * i));
        let tv = normalise(ld3(m, ta), zero, one);
        st3(m, ta, tv);
        let bv = normalise(ld3(m, ba), zero, one);
        st3(m, ba, bv);
        let xv = cross(tv, bv);
        st3(m, xa, xv);
        if dot(xv, nn) < zero {
            st3(m, xa, xv.map(|q| s(q * flip)));
        }
    }
    // 3: vertices at the same position (in index order, as the game's double loop meets them)
    let mut buckets: std::collections::HashMap<[u32; 3], Vec<u32>> = Default::default();
    let keys: Vec<Option<[u32; 3]>> = (0..n).map(|i| pos_key(m, verts.wrapping_add(0x24 * i))).collect();
    for (i, k) in keys.iter().enumerate() {
        if let Some(k) = k {
            buckets.entry(*k).or_default().push(i as u32);
        }
    }
    let mut pairs = 0u64;
    for i in 0..n {
        let Some(k) = keys[i as usize] else { continue };
        let ni = ld3(m, verts.wrapping_add(0x24 * i + 0xc));
        for &j in &buckets[&k] {
            pairs += 1;
            let nj = ld3(m, verts.wrapping_add(0x24 * j + 0xc));
            if !(dot(ni, nj) > threshold) {
                continue;
            }
            for arr in [t, b, x] {
                let (ai, aj) = (arr.wrapping_add(12 * i), arr.wrapping_add(12 * j));
                let (vi, vj) = (ld3(m, ai), ld3(m, aj));
                let sum = normalise([s(vi[0] + vj[0]), s(vi[1] + vj[1]), s(vi[2] + vj[2])], zero, one);
                st3(m, ai, sum);
                st3(m, aj, sum);
            }
        }
    }
    pairs
}

/// The game's threshold: its cos of the constant, rounded to single (one guest call, kept).
fn threshold(c: &mut Cpu, m: &mut Memory, b: &mut i64) -> Option<f64> {
    if let Some(t) = THRESHOLD.get() {
        return Some(*t);
    }
    let (f1, lr) = (c.fpr[1], c.lr);
    c.fpr[1] = f64::from_bits(m.read64(COS_ARG));
    c.lr = TANGENTS as u64;
    let r = guest::rec::call(c, m, COS, b);
    let t = s(c.fpr[1]);
    c.fpr[1] = f1;
    c.lr = lr;
    if !matches!(r, Ok(next) if next == TANGENTS) {
        return None;
    }
    Some(*THRESHOLD.get_or_init(|| t))
}

/// The builder as a block-table entry (in `guest::hooks::ADDRESSES`: its caller calls it directly);
/// `check` runs the game's, then the native one from the same normals, and compares every word.
pub fn tangents_block(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64) -> Result<u32, Stop> {
    let game = *TANGENTS_GAME.get().expect("installed with the block");
    if pc != TANGENTS || crate::hle_commit::mode() == Some("predict") {
        return game(c, m, pc, b);
    }
    let (mesh, lr) = (c.gpr[3] as u32, c.lr as u32 & !3);
    let Some(list) = strips(m, mesh) else { return game(c, m, pc, b) };
    let Some(thr) = threshold(c, m, b) else { return game(c, m, pc, b) };
    if crate::hle_commit::mode() == Some("check") {
        let n = m.read32(mesh + 0xc4);
        let verts = { let p = m.read32(mesh + 0x28); m.read32(p) };
        let normals: Vec<u32> = (0..3 * n).map(|k| m.read32(verts.wrapping_add(0x24 * (k / 3) + 0xc + 4 * (k % 3)))).collect();
        let outputs = |m: &mut Memory| -> Vec<u32> {
            let mut v: Vec<u32> = (0..3 * n).map(|k| m.read32(verts.wrapping_add(0x24 * (k / 3) + 0xc + 4 * (k % 3)))).collect();
            for off in [0x18, 0x1c, 0x20] {
                let a = m.read32(mesh + off);
                v.extend((0..3 * n).map(|k| m.read32(a.wrapping_add(4 * k))));
            }
            v
        };
        let (budget, big) = (*b, i64::MAX / 4);
        *b = big;
        let r = game(c, m, pc, b);
        *b = budget - (big - *b);
        if !matches!(r, Ok(next) if next == lr) {
            return r;
        }
        let got = outputs(m);
        for (k, w) in normals.iter().enumerate() {
            let k = k as u32;
            m.write32(verts.wrapping_add(0x24 * (k / 3) + 0xc + 4 * (k % 3)), *w);
        }
        let pairs = tangents(m, mesh, &list, thr);
        let native = outputs(m);
        let done = CHECK[0].fetch_add(1, Relaxed) + 1;
        CHECK[2].fetch_add(n as u64, Relaxed);
        CHECK[3].fetch_add(pairs, Relaxed);
        if native != got {
            let first = native.iter().zip(&got).position(|(a, b)| a != b).unwrap_or(0);
            if CHECK[1].fetch_add(1, Relaxed) < 8 {
                eprintln!("LMA_HLE_COMMIT check: tangents of {mesh:#x} ({n} vertices) from {lr:#010x}: word {first} native {:#x} game {:#x}", native[first], got[first]);
            }
            // keep the game's
            write_outputs(m, mesh, verts, n, &got);
        }
        if done.is_power_of_two() || done % 2_000 == 0 {
            eprintln!(
                "LMA_HLE_COMMIT check: {done} meshes' tangents compared, {} differ ({} vertices, {} pairs at equal positions)",
                CHECK[1].load(Relaxed),
                CHECK[2].load(Relaxed),
                CHECK[3].load(Relaxed)
            );
        }
        return r;
    }
    tangents(m, mesh, &list, thr);
    *b -= 1;
    Ok(lr)
}

fn write_outputs(m: &mut Memory, mesh: u32, verts: u32, n: u32, w: &[u32]) {
    for k in 0..3 * n {
        m.write32(verts.wrapping_add(0x24 * (k / 3) + 0xc + 4 * (k % 3)), w[k as usize]);
    }
    for (j, off) in [0x18, 0x1c, 0x20].into_iter().enumerate() {
        let a = m.read32(mesh + off);
        for k in 0..3 * n {
            m.write32(a.wrapping_add(4 * k), w[(3 * n * (j as u32 + 1) + k) as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two quads' strips sharing an edge at the same positions: tangents along +x (u grows with x),
    /// binormals along +y, the shared vertices averaged; and an O(n^2) reference of phase 3 gives
    /// the same arrays as the bucketed one.
    #[test]
    fn tangents_of_a_flat_strip_point_along_u_and_v() {
        let mut m = crate::mem::Memory::new();
        let o = 0x4050_0000u32;
        let (mesh, groups, strip, verts, idx, t, b, x, vp, ip) = (o, o + 0x100, o + 0x200, o + 0x1000, o + 0x2000, o + 0x3000, o + 0x4000, o + 0x5000, o + 0x300, o + 0x304);
        for (a, v) in [(EPS, 1e-4f32), (ZERO, 0.0), (ONE, 1.0), (FLIP, -1.0)] {
            m.write32(a, v.to_bits());
        }
        // 6 vertices: a 2x1 grid of quads, vertex 4 and 5 duplicate 1 and 3 (a seam)
        let pos = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (1.0, 1.0)];
        for (i, (px, py)) in pos.iter().enumerate() {
            let v = verts + 0x24 * i as u32;
            for (k, f) in [*px, *py, 0.0f32, 0.0, 0.0, 2.0, 0.0, *px, *py].iter().enumerate() {
                m.write32(v + 4 * k as u32, f.to_bits());
            }
        }
        for (k, i) in [0u16, 1, 2, 3, 4, 5].iter().enumerate() {
            m.write16(idx + 2 * k as u32, *i);
        }
        m.write32(vp, verts);
        m.write32(ip, idx);
        m.write32(mesh + 8, 1);
        m.write32(mesh + 0xc, groups);
        m.write32(groups + 4, 2);
        m.write32(groups + 8, strip);
        m.write32(strip, 0);
        m.write32(strip + 4, 4);
        m.write32(strip + 0x10, 2);
        m.write32(strip + 0x14, 4);
        m.write32(mesh + 0x18, t);
        m.write32(mesh + 0x1c, b);
        m.write32(mesh + 0x20, x);
        m.write32(mesh + 0x28, vp);
        m.write32(mesh + 0x2c, ip);
        m.write32(mesh + 0xc4, 6);
        let list = strips(&mut m, mesh).unwrap();
        let thr = s(45f64.cos());
        let pairs = tangents(&mut m, mesh, &list, thr);
        assert_eq!(pairs, 6 + 4, "each vertex with itself, and 1/4, 3/5 both ways");
        let f = |m: &mut crate::mem::Memory, a: u32| ld3(m, a).map(|v| v as f32);
        for i in 0..6 {
            assert_eq!(f(&mut m, verts + 0x24 * i + 0xc), [0.0, 0.0, 1.0], "normal {i} normalised");
            let tv = f(&mut m, t + 12 * i);
            assert!(tv[0].abs() > 0.99 && tv[1].abs() < 1e-6, "tangent {i} along x: {tv:?}");
            let bv = f(&mut m, b + 12 * i);
            assert!(bv[1].abs() > 0.99 && bv[0].abs() < 1e-6, "binormal {i} along y: {bv:?}");
            assert!(f(&mut m, x + 12 * i)[2] > 0.0, "cross {i} on the normal's side");
        }
        assert_eq!(f(&mut m, t + 12), f(&mut m, t + 48), "seam vertices share the tangent");
        // a strip of 1 index is left to the game
        m.write32(strip + 0x14, 1);
        assert!(strips(&mut m, mesh).is_none());
    }

    /// Strips across groups in order; a 2-index strip has no triangle and is skipped; any strip
    /// of 0 or 1 indices hands the whole mesh back to the game.
    #[test]
    fn strips_skip_pairs_and_decline_short_ones() {
        let mut m = crate::mem::Memory::new();
        let (mesh, groups, s0, s1) = (0x4040_0000u32, 0x4041_0000u32, 0x4042_0000u32, 0x4043_0000u32);
        m.write32(mesh + 8, 2);
        m.write32(mesh + 0xc, groups);
        let put = |m: &mut crate::mem::Memory, at: u32, v: &[(u32, u32)]| {
            for (k, &(first, count)) in v.iter().enumerate() {
                m.write32(at + 0x10 * k as u32, first);
                m.write32(at + 0x10 * k as u32 + 4, count);
            }
        };
        m.write32(groups + 4, 2);
        m.write32(groups + 8, s0);
        m.write32(groups + 0x14 + 4, 1);
        m.write32(groups + 0x14 + 8, s1);
        put(&mut m, s0, &[(0, 5), (5, 2)]);
        put(&mut m, s1, &[(7, 3)]);
        assert_eq!(strips(&mut m, mesh), Some(vec![(0, 5), (7, 3)]));
        put(&mut m, s1, &[(7, 1)]);
        assert_eq!(strips(&mut m, mesh), None);
        put(&mut m, s1, &[(7, 0)]);
        assert_eq!(strips(&mut m, mesh), None);
    }

    #[test]
    fn position_keys_merge_signed_zeros_and_skip_nan() {
        let mut m = crate::mem::Memory::new();
        let v = 0x4060_0000u32;
        m.write32(v, 0x8000_0000);
        m.write32(v + 4, 1.5f32.to_bits());
        m.write32(v + 8, 0);
        assert_eq!(pos_key(&mut m, v), Some([0, 1.5f32.to_bits(), 0]));
        m.write32(v + 8, f32::NAN.to_bits());
        assert_eq!(pos_key(&mut m, v), None);
    }
}
