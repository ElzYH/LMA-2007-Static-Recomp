//! The interpreter's shared helpers (`guest::cpu`), checked against the PowerPC architecture
//! (Book I: the BO field, the rotate masks, fctiw/fctid and the CR compare bits). The recompiled
//! code calls the same helpers (`Cpu::branch_cond`, `Cpu::fp_to_int` through `rec::fpx`), so a
//! wrong answer here is wrong in both.

use guest::cpu::{mask32, mask64, Cpu};

const LT: u8 = 8;
const GT: u8 = 4;
const EQ: u8 = 2;
const SO: u8 = 1;

/// A CPU with CR1[EQ] (bit 6) = `bit` and CTR = `ctr`.
fn cpu(bit: bool, ctr: u64) -> Cpu {
    let mut c = Cpu::default();
    c.cr[1] = if bit { EQ } else { 0 };
    c.ctr = ctr;
    c
}

/// (BO, the named form, CR bit, CTR before) -> (taken, CTR after), from Book I's BO table:
/// 0b0000y bdnzf, 0b0001y bdzf, 0b001zy bf, 0b0100y bdnzt, 0b0101y bdzt, 0b011zy bt,
/// 0b1z00y bdnz, 0b1z01y bdz, 0b1z1zz always.
#[test]
fn branch_cond_follows_the_bo_table() {
    let cases: &[(u32, &str, bool, u64, bool, u64)] = &[
        (16, "bdnz", false, 2, true, 1),
        (16, "bdnz", false, 1, false, 0),
        (18, "bdz", false, 1, true, 0),
        (18, "bdz", false, 2, false, 1),
        (12, "bt", true, 5, true, 5),
        (12, "bt", false, 5, false, 5),
        (4, "bf", false, 5, true, 5),
        (4, "bf", true, 5, false, 5),
        (8, "bdnzt", true, 2, true, 1),
        (8, "bdnzt", true, 1, false, 0),
        (8, "bdnzt", false, 2, false, 1),
        (0, "bdnzf", false, 2, true, 1),
        (0, "bdnzf", true, 2, false, 1),
        (10, "bdzt", true, 1, true, 0),
        (10, "bdzt", true, 2, false, 1),
        (2, "bdzf", false, 1, true, 0),
        (2, "bdzf", false, 2, false, 1),
        (20, "always", false, 0, true, 0),
        (20, "always", true, 7, true, 7),
        // the y (prediction hint) bit and BO's other "z" bits change nothing
        (13, "bt+y", true, 5, true, 5),
        (5, "bf+y", true, 5, false, 5),
        (17, "bdnz+y", false, 2, true, 1),
        (24, "bdnz (z set)", true, 1, false, 0),
        (28, "always (1z1zz)", false, 3, true, 3),
        (14, "bt (z set)", true, 3, true, 3),
        (14, "bt (z set)", false, 3, false, 3),
    ];
    for &(bo, name, bit, ctr, taken, after) in cases {
        let mut c = cpu(bit, ctr);
        assert_eq!(c.branch_cond(bo, 6), taken, "{name} (BO {bo:#07b}), CR bit {bit}, CTR {ctr}");
        assert_eq!(c.ctr, after, "{name} (BO {bo:#07b}): CTR after");
    }
}

/// The CR bit `bi` is field bi/4, bit LT, GT, EQ, SO in that order.
#[test]
fn branch_cond_reads_the_named_cr_bit() {
    for bi in 0..32u32 {
        let mut c = Cpu::default();
        c.cr[(bi / 4) as usize] = 8 >> (bi % 4);
        for other in 0..32u32 {
            assert_eq!(c.branch_cond(12, other), other == bi, "bt on bit {other} with only bit {bi} set");
        }
    }
}

fn to_int(rn: u32, xo10: u32, b: f64) -> u64 {
    let mut c = Cpu::default();
    c.fpscr = rn;
    c.fp_to_int(xo10, b).to_bits()
}

/// fctiw (14) / fctiwz (15): the low word holds the result (the high word is undefined in the
/// architecture, so only the low word is checked).
fn w(rn: u32, xo10: u32, b: f64) -> i32 {
    to_int(rn, xo10, b) as u32 as i32
}

#[test]
fn fctiw_rounds_as_fpscr_rn_says() {
    // RN 0: nearest, ties to even
    assert_eq!(w(0, 14, 2.5), 2);
    assert_eq!(w(0, 14, 3.5), 4);
    assert_eq!(w(0, 14, -2.5), -2);
    assert_eq!(w(0, 14, 1.4999), 1);
    assert_eq!(w(0, 14, -0.4), 0);
    // RN 1: toward zero
    assert_eq!(w(1, 14, 2.7), 2);
    assert_eq!(w(1, 14, -2.7), -2);
    // RN 2: toward +infinity
    assert_eq!(w(2, 14, 2.1), 3);
    assert_eq!(w(2, 14, -2.7), -2);
    // RN 3: toward -infinity
    assert_eq!(w(3, 14, 2.7), 2);
    assert_eq!(w(3, 14, -2.1), -3);
}

#[test]
fn fctiwz_truncates_whatever_rn_says() {
    for rn in 0..4 {
        assert_eq!(w(rn, 15, 2.7), 2, "RN {rn}");
        assert_eq!(w(rn, 15, -2.7), -2, "RN {rn}");
        assert_eq!(w(rn, 15, 0.999), 0, "RN {rn}");
    }
}

#[test]
fn fctiw_saturates_and_nan_gives_the_most_negative() {
    for xo in [14, 15] {
        assert_eq!(w(0, xo, 3.0e9), i32::MAX);
        assert_eq!(w(0, xo, -3.0e9), i32::MIN);
        assert_eq!(w(0, xo, f64::INFINITY), i32::MAX);
        assert_eq!(w(0, xo, f64::NEG_INFINITY), i32::MIN);
        assert_eq!(w(0, xo, f64::NAN), i32::MIN);
        assert_eq!(w(0, xo, 2147483647.0), i32::MAX);
        assert_eq!(w(0, xo, -2147483648.0), i32::MIN);
    }
}

#[test]
fn fctid_rounds_saturates_and_maps_nan() {
    let d = |rn, xo, b| to_int(rn, xo, b) as i64;
    assert_eq!(d(0, 814, 2.5), 2);
    assert_eq!(d(0, 814, -3.5), -4);
    assert_eq!(d(2, 814, 2.1), 3);
    assert_eq!(d(3, 814, -2.1), -3);
    assert_eq!(d(0, 815, -3.9), -3);
    assert_eq!(d(2, 815, 3.9), 3);
    assert_eq!(d(0, 814, 1.0e19), i64::MAX);
    assert_eq!(d(0, 814, -1.0e19), i64::MIN);
    assert_eq!(d(0, 815, f64::INFINITY), i64::MAX);
    assert_eq!(d(0, 814, f64::NAN), i64::MIN);
    assert_eq!(d(0, 815, f64::NAN), i64::MIN);
    // beyond f32's precision, exact in f64 (2^53 + 2)
    assert_eq!(d(0, 814, 9007199254740994.0), 9007199254740994);
    assert_eq!(d(0, 815, -4294967296.0), -4294967296);
}

#[test]
fn rotate_masks_run_from_mb_to_me_and_wrap() {
    assert_eq!(mask32(0, 31), u32::MAX);
    assert_eq!(mask32(4, 27), 0x0FFF_FFF0);
    assert_eq!(mask32(31, 31), 1);
    assert_eq!(mask32(0, 0), 0x8000_0000);
    // mb > me: the mask wraps around
    assert_eq!(mask32(31, 0), 0x8000_0001);
    assert_eq!(mask32(28, 3), 0xF000_000F);

    assert_eq!(mask64(0, 63), u64::MAX);
    assert_eq!(mask64(32, 63), 0xFFFF_FFFF);
    assert_eq!(mask64(0, 31), 0xFFFF_FFFF_0000_0000);
    assert_eq!(mask64(63, 63), 1);
    assert_eq!(mask64(0, 0), 0x8000_0000_0000_0000);
    assert_eq!(mask64(63, 0), 0x8000_0000_0000_0001);
    assert_eq!(mask64(60, 3), 0xF000_0000_0000_000F);
    // every non-wrapping mask has me - mb + 1 ones
    for mb in 0..64 {
        for me in mb..64 {
            assert_eq!(mask64(mb, me).count_ones(), me - mb + 1, "mask64({mb}, {me})");
        }
    }
}

#[test]
fn compares_set_one_of_lt_gt_eq_and_copy_so() {
    let mut c = Cpu::default();
    c.set_cr_signed(2, -1, 1);
    assert_eq!(c.cr[2], LT);
    c.set_cr_unsigned(2, u64::MAX, 1);
    assert_eq!(c.cr[2], GT, "unsigned: all ones is the largest");
    c.set_cr_signed(3, 7, 7);
    assert_eq!(c.cr[3], EQ);
    c.so = true;
    c.set_cr_unsigned(4, 0, 1);
    assert_eq!(c.cr[4], LT | SO);
    assert_eq!(c.cr[2], GT, "other fields stay");
}

/// Rc=1 sets CR0 from the low word as a signed 32-bit value. This pins the interpreter's current
/// behaviour (32-bit compare semantics), which the recompiled code shares; whether the 360 runs titles
/// in 64-bit mode, where CR0 compares the whole result, is an open question (see the PR).
#[test]
fn rc_compares_the_low_word_signed() {
    let rc = |r: u64| {
        let mut c = Cpu::default();
        c.rc(1, r);
        c.cr[0]
    };
    assert_eq!(rc(0x1_0000_0000), EQ);
    assert_eq!(rc(0x8000_0000), LT);
    assert_eq!(rc(0x7FFF_FFFF), GT);
    assert_eq!(rc(0xFFFF_FFFF_FFFF_FFFF), LT);
    let mut c = Cpu::default();
    c.cr[0] = GT;
    c.rc(0, 0);
    assert_eq!(c.cr[0], GT, "Rc=0 leaves CR0");
}
