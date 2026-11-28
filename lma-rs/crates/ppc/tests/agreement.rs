//! The field helpers and the two classifiers (hand-written `mnemonic`, generated `lookup`).
use ppc::{bits, lookup, mnemonic, opcd, xo10, xo9};

/// Fields number bits from the MSB: `mflr r0` (0x7c0802a6) is opcode 31, rD 0, spr 0x100
/// (lr, its halves swapped), xo 339; `add r3,r3,r4` is xo 266 in both the 10- and 9-bit forms.
#[test]
fn field_helpers() {
    assert_eq!(bits(0x8000_0000, 0, 0), 1);
    assert_eq!(bits(0x0000_0001, 31, 31), 1);
    assert_eq!(bits(0xffff_ffff, 6, 10), 31);
    let mflr = 0x7c0802a6;
    assert_eq!((opcd(mflr), bits(mflr, 6, 10), bits(mflr, 11, 20), xo10(mflr)), (31, 0, 0x100, 339));
    let add = 0x7c632214;
    assert_eq!((opcd(add), bits(add, 6, 10), bits(add, 11, 15), bits(add, 16, 20), xo9(add), xo10(add)), (31, 3, 3, 4, 266, 266));
    assert_eq!(opcd(0x4e800020), 19); // blr
    assert_eq!(xo10(0x4e800020), 16);
}

/// The hand-written classifier and the generated table name every word alike (the table's
/// `x` suffix and `.` aside), over 300k pseudo-random words. The only words one of them
/// names alone: POWER string loads/stores, `dcbi` and `mcrxr` (the table only), and a
/// `dcbz` with a non-zero rD (the classifier only: the table is strict, Xenon's dcbz128 is rD 1).
#[test]
fn classifier_and_table_agree() {
    let table_only = ["dcbi", "lswi", "lswx", "mcrxr", "stswi", "stswx"];
    let mut x: u64 = 0x1234_5678;
    let mut both = 0;
    for _ in 0..300_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let w = x as u32;
        match (mnemonic(w), lookup(w)) {
            (Some(m), Some(l)) if !m.starts_with("vmx") => {
                let (m, l) = (m.trim_end_matches('.'), l.trim_end_matches('.'));
                assert!(l.starts_with(m), "{w:#010x}: {m} vs {l}");
                both += 1;
            }
            (Some(m), None) => assert!(m.starts_with("vmx") || (m == "dcbz" && bits(w, 6, 10) != 0), "{w:#010x}: {m} not in the table"),
            (None, Some(l)) => assert!(table_only.contains(&l), "{w:#010x}: {l} not classified"),
            _ => {}
        }
    }
    assert!(both > 10_000, "{both}");
}

/// Every primary opcode with every 10-bit extended opcode and both Rc values (the register
/// fields random), so no extended form is left to chance: the classifier and the table name each
/// word alike, as in `classifier_and_table_agree`. This covers the 9-bit XO forms and the A-form's
/// 5-bit one too, since both are the low bits of the same field.
#[test]
fn every_extended_opcode_agrees() {
    let table_only = ["dcbi", "lswi", "lswx", "mcrxr", "stswi", "stswx"];
    let mut x: u64 = 0x0BAD_5EED;
    let mut both = 0;
    for op in 0..64u32 {
        for xo in 0..1024u32 {
            for rc in 0..2u32 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let w = (op << 26) | (x as u32 & 0x03FF_F800) | (xo << 1) | rc;
                match (mnemonic(w), lookup(w)) {
                    (Some(m), Some(l)) if !m.starts_with("vmx") => {
                        let (m, l) = (m.trim_end_matches('.'), l.trim_end_matches('.'));
                        assert!(l.starts_with(m), "{w:#010x} (op {op} xo {xo}): {m} vs {l}");
                        both += 1;
                    }
                    (Some(m), None) => assert!(m.starts_with("vmx") || (m == "dcbz" && bits(w, 6, 10) != 0), "{w:#010x} (op {op} xo {xo}): {m} not in the table"),
                    (None, Some(l)) => assert!(table_only.contains(&l), "{w:#010x} (op {op} xo {xo}): {l} not classified"),
                    _ => {}
                }
            }
        }
    }
    assert!(both > 50_000, "{both}");
}
