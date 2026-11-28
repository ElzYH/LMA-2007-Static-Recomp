//! `native::xo`, `native::md30` and the FP conversions the IR emits natively (#145, #1026) against
//! the helpers they replace, at the edge values random registers almost never hit: divisors 0 and
//! -1 with the most negative dividend, carries in and out at 0 and u32::MAX, and every rotate's
//! shift and mask ends.
use guest::cpu::Cpu;
use guest::{native, rec};

const EDGES: [u64; 12] = [
    0,
    1,
    2,
    0x7FFF_FFFF,
    0x8000_0000,
    0xFFFF_FFFF,
    0x1_0000_0000,
    0x7FFF_FFFF_FFFF_FFFF,
    0x8000_0000_0000_0000,
    0xFFFF_FFFF_FFFF_FFFF,
    0xFFFF_FFFF_8000_0000,
    0x1234_5678_9ABC_DEF0,
];

#[test]
fn xo_matches_the_helper_at_the_edges() {
    for xo9 in rec::XO_ARITH {
        for &a in &EDGES {
            for &b in &EDGES {
                for ca in [false, true] {
                    let mut c = Cpu::default();
                    c.gpr[3] = a;
                    c.gpr[4] = b;
                    c.ca = ca;
                    rec::xo(&mut c, xo9, 5, 3, 4, false);
                    let got = native::xo(xo9, a, b, ca);
                    assert_eq!(got, (c.gpr[5], c.ca), "xo {xo9}: a {a:#x} b {b:#x} ca {ca}");
                }
            }
        }
    }
}

#[test]
fn md30_matches_the_helper_at_every_shift_and_mask_end() {
    let s = 0x8123_4567_89AB_CDEFu64;
    let a = 0x0F0F_0F0F_F0F0_F0F0u64;
    for sub in 0u32..4 {
        for sh in [0u32, 1, 31, 32, 33, 63] {
            for mb in [0u32, 1, 31, 32, 63] {
                let w = (30 << 26) | (3 << 21) | (5 << 16) | ((sh & 31) << 11) | ((mb & 31) << 6) | ((mb >> 5) << 5) | (sub << 2) | ((sh >> 5) << 1);
                let mut c = Cpu::default();
                c.gpr[3] = s;
                c.gpr[5] = a;
                rec::md30(&mut c, w);
                assert_eq!(native::md30(w, s, a, 0), c.gpr[5], "sub-op {sub} sh {sh} mb {mb}");
            }
        }
    }
    // rldcl / rldcr: the shift from rB's low six bits only
    for x in [8u32, 9] {
        for n in [0u64, 1, 63, 64, 65, 0xFFFF_FFFF_FFFF_FFC1] {
            for mb in [0u32, 31, 32, 63] {
                let w = (30 << 26) | (3 << 21) | (5 << 16) | (4 << 11) | ((mb & 31) << 6) | ((mb >> 5) << 5) | (x << 1);
                let mut c = Cpu::default();
                c.gpr[3] = s;
                c.gpr[4] = n;
                rec::md30(&mut c, w);
                assert_eq!(native::md30(w, s, 0, n), c.gpr[5], "xo {x} n {n:#x} mb {mb}");
            }
        }
    }
}

#[test]
fn fp_conversions_match_the_interpreter_at_the_edges() {
    let c = Cpu::default();
    for b in [0.0, -0.0, 0.5, -0.5, 1.5, -1.5, 2147483647.5, 2147483648.0, -2147483649.0, 9.3e18, -9.3e18, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        for xo10 in [15u32, 815] {
            assert_eq!(native::fctiz(xo10, b).to_bits(), c.fp_to_int(xo10, b).to_bits(), "fcti{} of {b}", if xo10 == 15 { "wz" } else { "dz" });
        }
    }
    for bits in [0u64, 1, 0x8000_0000_0000_0000, 0x7FFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF] {
        assert_eq!(native::fcfid(f64::from_bits(bits)), bits as i64 as f64);
    }
    for (a, b, want) in [(1.0, 2.0, 8u8), (2.0, 1.0, 4), (0.0, -0.0, 2), (f64::NAN, 1.0, 1), (1.0, f64::NAN, 1)] {
        assert_eq!(native::fcmp(a, b), want, "fcmp {a} {b}");
    }
}
