//! VMX loads and stores in the interpreter, checked against the architecture (AltiVec, and the
//! Cell/Xenon lvlx/lvrx/stvlx/stvrx): 16-byte alignment, the left/right partial forms at every kind
//! of offset, lvsl/lvsr's permute controls, the element forms, and RA = 0 meaning 0.

use guest::cpu::Cpu;
use guest::mem::Memory;

/// X-form opcode 31: vD/vS, RA, RB, extended opcode.
fn x31(vd: u32, ra: u32, rb: u32, xo: u32) -> u32 {
    (31 << 26) | (vd << 21) | (ra << 16) | (rb << 11) | (xo << 1)
}
const LVX: u32 = 103;
const STVX: u32 = 231;
const LVSL: u32 = 6;
const LVSR: u32 = 38;
const LVEWX: u32 = 71;
const STVEWX: u32 = 199;
const LVLX: u32 = 519;
const LVRX: u32 = 551;
const STVLX: u32 = 647;
const STVRX: u32 = 679;

const BLOCK: u32 = 0x4010_0000;
const PATTERN: [u8; 16] = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAF];
const SRC: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// Memory with PATTERN at BLOCK and 0xEE in the blocks around it; r4 = BLOCK, r5 = `off`.
fn setup(off: u32) -> (Cpu, Memory) {
    let mut c = Cpu::default();
    let mut m = Memory::new();
    for i in 0..48u32 {
        m.write8(BLOCK - 16 + i, 0xEE);
    }
    m.write(BLOCK, &PATTERN);
    c.gpr[4] = BLOCK as u64;
    c.gpr[5] = off as u64;
    (c, m)
}
fn block(m: &mut Memory, at: u32) -> [u8; 16] {
    let mut v = [0u8; 16];
    m.read(at, &mut v);
    v
}

#[test]
fn lvx_and_stvx_ignore_the_low_four_bits() {
    let (mut c, mut m) = setup(7);
    c.exec(&mut m, x31(3, 4, 5, LVX)).unwrap();
    assert_eq!(c.vr[3], PATTERN);
    c.vr[6] = SRC;
    c.exec(&mut m, x31(6, 4, 5, STVX)).unwrap();
    assert_eq!(block(&mut m, BLOCK), SRC);
    assert_eq!(block(&mut m, BLOCK + 16), [0xEE; 16], "nothing past the block");
}

#[test]
fn ra_zero_is_zero_not_r0() {
    let (mut c, mut m) = setup(0);
    c.gpr[0] = 0x1000; // would move the address if RA = 0 read r0
    c.gpr[5] = BLOCK as u64;
    c.exec(&mut m, x31(3, 0, 5, LVX)).unwrap();
    assert_eq!(c.vr[3], PATTERN);
}

#[test]
fn lvlx_and_lvrx_split_an_unaligned_vector() {
    for off in [0u32, 1, 5, 15] {
        let (mut c, mut m) = setup(off);
        c.vr[3] = [0x55; 16];
        c.exec(&mut m, x31(3, 4, 5, LVLX)).unwrap();
        // the bytes from EA to the block's end, left-justified, zeros after
        let want: [u8; 16] = std::array::from_fn(|i| if i < (16 - off) as usize { PATTERN[off as usize + i] } else { 0 });
        assert_eq!(c.vr[3], want, "lvlx at +{off}");
        c.vr[3] = [0x55; 16];
        c.exec(&mut m, x31(3, 4, 5, LVRX)).unwrap();
        // the bytes from the block's start to EA, right-justified, zeros before; all zero when aligned
        let want: [u8; 16] = std::array::from_fn(|i| if i >= (16 - off) as usize { PATTERN[i - (16 - off) as usize] } else { 0 });
        assert_eq!(c.vr[3], want, "lvrx at +{off}");
    }
}

#[test]
fn stvlx_and_stvrx_store_only_their_part() {
    for off in [0u32, 3, 15] {
        let (mut c, mut m) = setup(off);
        c.vr[6] = SRC;
        c.exec(&mut m, x31(6, 4, 5, STVLX)).unwrap();
        // the vector's left 16 - off bytes at EA..block end; the bytes before EA kept
        let want: [u8; 16] = std::array::from_fn(|i| if i < off as usize { PATTERN[i] } else { SRC[i - off as usize] });
        assert_eq!(block(&mut m, BLOCK), want, "stvlx at +{off}");
        assert_eq!(block(&mut m, BLOCK + 16), [0xEE; 16]);
        let (mut c, mut m) = setup(off);
        c.vr[6] = SRC;
        c.exec(&mut m, x31(6, 4, 5, STVRX)).unwrap();
        // the vector's right `off` bytes at the block's start..EA; nothing when aligned
        let want: [u8; 16] = std::array::from_fn(|i| if i < off as usize { SRC[16 - off as usize + i] } else { PATTERN[i] });
        assert_eq!(block(&mut m, BLOCK), want, "stvrx at +{off}");
        assert_eq!(block(&mut m, BLOCK - 16), [0xEE; 16]);
    }
}

#[test]
fn lvsl_and_lvsr_give_the_permute_controls() {
    for off in [0u32, 3, 15] {
        let (mut c, mut m) = setup(off);
        c.exec(&mut m, x31(3, 4, 5, LVSL)).unwrap();
        assert_eq!(c.vr[3], std::array::from_fn(|i| (off + i as u32) as u8), "lvsl at +{off}");
        c.exec(&mut m, x31(3, 4, 5, LVSR)).unwrap();
        assert_eq!(c.vr[3], std::array::from_fn(|i| (16 - off + i as u32) as u8), "lvsr at +{off}");
    }
}

#[test]
fn element_forms_use_the_word_the_address_names() {
    let (mut c, mut m) = setup(9); // word 2 (bytes 8..12), the low two bits ignored
    c.exec(&mut m, x31(3, 4, 5, LVEWX)).unwrap();
    assert_eq!(c.vr[3][8..12], PATTERN[8..12]);
    c.vr[6] = SRC;
    c.exec(&mut m, x31(6, 4, 5, STVEWX)).unwrap();
    let mut want = PATTERN;
    want[8..12].copy_from_slice(&SRC[8..12]);
    assert_eq!(block(&mut m, BLOCK), want, "only word 2 stored");
}

/// stvehx (opcode 31, XO 167): the halfword element the address names, at EA & !1. The game has one;
/// the interpreter had no arm.
#[test]
fn stvehx_stores_the_named_halfword() {
    let (mut c, mut m) = setup(7); // halfword 3 (bytes 6..8), the low bit ignored
    c.vr[6] = SRC;
    c.exec(&mut m, x31(6, 4, 5, 167)).unwrap();
    let mut want = PATTERN;
    want[6..8].copy_from_slice(&SRC[6..8]);
    assert_eq!(block(&mut m, BLOCK), want);
}
