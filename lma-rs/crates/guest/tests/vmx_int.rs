//! VMX integer and permute semantics in the interpreter, checked against the AltiVec architecture
//! (expected values written from the spec, not from the code): packs with saturation, merges,
//! permutes and shifts by octets and bits, splats, unpacks, saturating arithmetic and the compares'
//! cr6.

use guest::cpu::Cpu;
use guest::mem::Memory;

/// VX-form: vD, vA (or UIMM/SIMM), vB, extended opcode.
fn vx(vd: u32, va: u32, vb: u32, xo: u32) -> u32 {
    (4 << 26) | (vd << 21) | (va << 16) | (vb << 11) | xo
}
/// VA-form: vD, vA, vB, vC (or SH for vsldoi), extended opcode (6 bits).
fn va_form(vd: u32, va: u32, vb: u32, vc: u32, xo: u32) -> u32 {
    (4 << 26) | (vd << 21) | (va << 16) | (vb << 11) | (vc << 6) | xo
}

fn from_words(x: [u32; 4]) -> [u8; 16] {
    let mut v = [0u8; 16];
    for i in 0..4 {
        v[4 * i..4 * i + 4].copy_from_slice(&x[i].to_be_bytes());
    }
    v
}
fn from_halves(x: [u16; 8]) -> [u8; 16] {
    let mut v = [0u8; 16];
    for i in 0..8 {
        v[2 * i..2 * i + 2].copy_from_slice(&x[i].to_be_bytes());
    }
    v
}
fn words(v: &[u8; 16]) -> [u32; 4] {
    std::array::from_fn(|i| u32::from_be_bytes(v[4 * i..4 * i + 4].try_into().unwrap()))
}
fn halves(v: &[u8; 16]) -> [u16; 8] {
    std::array::from_fn(|i| u16::from_be_bytes(v[2 * i..2 * i + 2].try_into().unwrap()))
}

/// Runs `w` with v1 = a, v2 = b, v4 = c; returns v3 and cr6.
fn run(w: u32, a: [u8; 16], b: [u8; 16], c: [u8; 16]) -> ([u8; 16], u8) {
    let mut cpu = Cpu::default();
    let mut m = Memory::new();
    cpu.vr[1] = a;
    cpu.vr[2] = b;
    cpu.vr[4] = c;
    cpu.cr[6] = 0xF;
    cpu.exec(&mut m, w).unwrap();
    (cpu.vr[3], cpu.cr[6])
}
fn run2(w: u32, a: [u8; 16], b: [u8; 16]) -> [u8; 16] {
    run(w, a, b, [0; 16]).0
}

const BYTES: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
const HIGH: [u8; 16] = [16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31];

#[test]
fn packs_saturate() {
    let a = from_halves([0x7FFF, 0x8000, 0x00FF, 0x0100, 0xFFFF, 0x0000, 0x0080, 0xFF80]);
    let b = from_halves([1, 2, 3, 4, 5, 6, 7, 8]);
    // vpkshus (270): signed halves to unsigned bytes, clamped to 0..255
    assert_eq!(run2(vx(3, 1, 2, 270), a, b), [255, 0, 255, 255, 0, 0, 128, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
    // vpkshss (398): signed halves to signed bytes, clamped to -128..127
    assert_eq!(run2(vx(3, 1, 2, 398), a, b), [127, 0x80, 127, 127, 0xFF, 0, 127, 0x80, 1, 2, 3, 4, 5, 6, 7, 8]);
    // vpkuhus (142; 14 is the modulo vpkuhum): unsigned halves to unsigned bytes, at most 255
    assert_eq!(run2(vx(3, 1, 2, 142), a, b), [255, 255, 255, 255, 255, 0, 128, 255, 1, 2, 3, 4, 5, 6, 7, 8]);
    let wa = from_words([0x7FFF_FFFF, 0x8000_0000, 0x0000_8000, 0xFFFF_8000]);
    let wb = from_words([1, 0xFFFF_FFFF, 65535, 65536]);
    // vpkswss (462): signed words to signed halves
    assert_eq!(halves(&run2(vx(3, 1, 2, 462), wa, wb)), [0x7FFF, 0x8000, 0x7FFF, 0x8000, 1, 0xFFFF, 0x7FFF, 0x7FFF]);
    // vpkswus (334): signed words to unsigned halves
    assert_eq!(halves(&run2(vx(3, 1, 2, 334), wa, wb)), [0xFFFF, 0, 0x8000, 0, 1, 0, 0xFFFF, 0xFFFF]);
}

#[test]
fn merges_interleave_the_high_and_low_halves() {
    // vmrghb (12), vmrglb (268)
    assert_eq!(run2(vx(3, 1, 2, 12), BYTES, HIGH), [0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23]);
    assert_eq!(run2(vx(3, 1, 2, 268), BYTES, HIGH), [8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31]);
    // vmrghh (76)
    assert_eq!(run2(vx(3, 1, 2, 76), BYTES, HIGH), [0, 1, 16, 17, 2, 3, 18, 19, 4, 5, 20, 21, 6, 7, 22, 23]);
    // vmrghw (140), vmrglw (396)
    let (a, b) = (from_words([1, 2, 3, 4]), from_words([5, 6, 7, 8]));
    assert_eq!(words(&run2(vx(3, 1, 2, 140), a, b)), [1, 5, 2, 6]);
    assert_eq!(words(&run2(vx(3, 1, 2, 396), a, b)), [3, 7, 4, 8]);
}

#[test]
fn permutes_and_octet_shifts() {
    // vperm: each control byte's low 5 bits index the 32 bytes vA||vB
    let ctl = [31, 0, 16, 15, 0x20 | 1, 0xE0 | 17, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    let (r, _) = run(va_form(3, 1, 2, 4, 43), BYTES, HIGH, ctl);
    assert_eq!(r, [31, 0, 16, 15, 1, 17, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    // vsldoi SH=5: bytes 5..20 of vA||vB
    assert_eq!(run2(va_form(3, 1, 2, 5, 44), BYTES, HIGH), [5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20]);
    // vslo (1036) / vsro (1100): by (vB[15] >> 3) & 15 octets
    let mut sh = [0u8; 16];
    sh[15] = 3 << 3;
    assert_eq!(run2(vx(3, 1, 2, 1036), BYTES, sh), [3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 0, 0]);
    assert_eq!(run2(vx(3, 1, 2, 1100), BYTES, sh), [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    // vsl (452) / vsr (708): the whole register by vB[15] & 7 bits (the spec has every byte's count equal)
    let one = [0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    let bits = [3u8; 16];
    assert_eq!(run2(vx(3, 1, 2, 452), one, bits), [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8]);
    assert_eq!(run2(vx(3, 1, 2, 708), one, bits), [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn splats_and_unpacks_sign_extend() {
    // vspltisw (908): SIMM -3 in every word; vspltish (844); vspltb (524) byte 9 of vB
    assert_eq!(words(&run2(vx(3, 0x1D, 0, 908), [0; 16], [0; 16])), [0xFFFF_FFFD; 4]);
    assert_eq!(halves(&run2(vx(3, 0x0F, 0, 844), [0; 16], [0; 16])), [15; 8]);
    assert_eq!(run2(vx(3, 9, 2, 524), [0; 16], HIGH), [25; 16]);
    // vupkhsb (526): the high 8 signed bytes to halves; vupkhsh (590): the high 4 halves to words
    let b = [0x80, 0x7F, 0xFF, 1, 0, 2, 0xFE, 3, 9, 9, 9, 9, 9, 9, 9, 9];
    assert_eq!(halves(&run2(vx(3, 0, 2, 526), [0; 16], b)), [0xFF80, 0x7F, 0xFFFF, 1, 0, 2, 0xFFFE, 3]);
    let hb = from_halves([0x8000, 0x7FFF, 0xFFFF, 1, 9, 9, 9, 9]);
    assert_eq!(words(&run2(vx(3, 0, 2, 590), [0; 16], hb)), [0xFFFF_8000, 0x7FFF, 0xFFFF_FFFF, 1]);
}

#[test]
fn saturating_arithmetic_and_shifts_by_element() {
    let a = from_words([0x7FFF_FFF0, 0x8000_0010, 5, 0xFFFF_FFFF]);
    let b = from_words([0x100, 0xFFFF_FF00, 0xFFFF_FFFA, 0xFFFF_FFFF]);
    // vaddsws (896): signed, saturating
    assert_eq!(words(&run2(vx(3, 1, 2, 896), a, b)), [0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF, 0xFFFF_FFFE]);
    // vsubsws (1920)
    assert_eq!(words(&run2(vx(3, 1, 2, 1920), a, b)), [0x7FFF_FEF0, 0x8000_0110, 11, 0]);
    // vadduws (640): unsigned, saturating
    assert_eq!(words(&run2(vx(3, 1, 2, 640), a, b)), [0x7FFF_FFFF + 0xF1, 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF]);
    // vaddshs (832) and vavgsh (1346, rounds up)
    let ha = from_halves([0x7FF0, 0x8010, 3, 0xFFFF, 1, 2, 3, 4]);
    let hb = from_halves([0x0100, 0xFF00, 0xFFFE, 0xFFFF, 2, 2, 2, 2]);
    assert_eq!(halves(&run2(vx(3, 1, 2, 832), ha, hb)), [0x7FFF, 0x8000, 1, 0xFFFE, 3, 4, 5, 6]);
    assert_eq!(halves(&run2(vx(3, 1, 2, 1346), ha, hb)), [0x4078, 0xBF88, 1, 0xFFFF, 2, 2, 3, 3]);
    // vsraw (900): arithmetic, by the low 5 bits of each word of vB; vrlh (68): rotate halves
    let s = from_words([0x8000_0000, 0x8000_0000, 0x7000_0000, 0x8000_0000]);
    let n = from_words([4, 31, 0x24, 0]);
    assert_eq!(words(&run2(vx(3, 1, 2, 900), s, n)), [0xF800_0000, 0xFFFF_FFFF, 0x0700_0000, 0x8000_0000]);
    let r = from_halves([0x8001, 0x1234, 0, 0, 0, 0, 0, 0]);
    let k = from_halves([1, 0x14, 0, 0, 0, 0, 0, 0]); // 0x14 & 15 = 4
    assert_eq!(halves(&run2(vx(3, 1, 2, 68), r, k))[..2], [0x0003, 0x2341]);
}

#[test]
fn compares_set_cr6_only_with_rc() {
    let a = from_words([1, 2, 3, 4]);
    // vcmpequw. (134 | Rc 0x400): all equal sets cr6's "all" bit (8)
    let (r, cr) = run(vx(3, 1, 2, 134 | 0x400), a, a, [0; 16]);
    assert_eq!((words(&r), cr), ([!0; 4], 8));
    // none equal: the "none" bit (2)
    let (r, cr) = run(vx(3, 1, 2, 134 | 0x400), a, from_words([5, 6, 7, 8]), [0; 16]);
    assert_eq!((words(&r), cr), ([0; 4], 2));
    // some equal: neither
    let (_, cr) = run(vx(3, 1, 2, 134 | 0x400), a, from_words([1, 6, 3, 8]), [0; 16]);
    assert_eq!(cr, 0);
    // without Rc cr6 keeps its value (run() starts it at 0xF)
    let (_, cr) = run(vx(3, 1, 2, 134), a, a, [0; 16]);
    assert_eq!(cr, 0xF);
    // vcmpgtsw (902) is signed, vcmpgtuh (582) unsigned
    let (r, _) = run(vx(3, 1, 2, 902), from_words([0, 0xFFFF_FFFF, 5, 0x8000_0000]), from_words([0xFFFF_FFFF, 0, 5, 0x7FFF_FFFF]), [0; 16]);
    assert_eq!(words(&r), [!0, 0, 0, 0]);
    let (r, _) = run(vx(3, 1, 2, 582), from_halves([0xFFFF, 0, 1, 1, 0, 0, 0, 0]), from_halves([0, 0xFFFF, 1, 0, 0, 0, 0, 0]), [0; 16]);
    assert_eq!(halves(&r)[..4], [0xFFFF, 0, 0, 0xFFFF]);
}

/// `v` in the IBM-numbered bits s..=e of an instruction word.
fn field(v: u32, s: u32, e: u32) -> u32 {
    v << (31 - e)
}
/// Opcode 6 (VMX128) with vD and vB below 32 (their high bits 0), bits 11..15 and the bits that
/// select the form.
fn op6(vd: u32, b11_15: u32, vb: u32, form: u32) -> u32 {
    (6 << 26) | (vd << 21) | (b11_15 << 16) | (vb << 11) | form
}
fn run_d(w: u32, b: [u8; 16], d_old: [u8; 16]) -> [u8; 16] {
    let mut cpu = Cpu::default();
    let mut m = Memory::new();
    cpu.vr[2] = b;
    cpu.vr[3] = d_old;
    cpu.exec(&mut m, w).unwrap();
    cpu.vr[3]
}

#[test]
fn vpermwi128_picks_words_by_two_bit_fields() {
    let b = from_words([10, 11, 12, 13]);
    // PERM's low 5 bits in 11..15, high 3 in 23..25; bits 21-22 = 01 and 26-27 = 01 select the form
    let w = |perm: u32| op6(3, perm & 31, 2, field(0b01, 21, 22) | field(perm >> 5, 23, 25) | field(0b01, 26, 27));
    assert_eq!(words(&run_d(w(0b00_01_10_11), b, [0; 16])), [10, 11, 12, 13], "word i from PERM bits 7-2i..6-2i");
    assert_eq!(words(&run_d(w(0b11_10_01_00), b, [0; 16])), [13, 12, 11, 10]);
    assert_eq!(words(&run_d(w(0b10_10_10_10), b, [0; 16])), [12; 4]);
}

#[test]
fn vrlimi128_rotates_then_inserts_the_masked_words() {
    let b = from_words([1, 2, 3, 4]);
    let old = from_words([9, 9, 9, 9]);
    // mask in 11..15 (8 = word 0), rotate in 24..25; bits 21-23 = 111 and 26-27 = 01
    let w = |mask: u32, rot: u32| op6(3, mask, 2, field(0b111, 21, 23) | field(rot, 24, 25) | field(0b01, 26, 27));
    assert_eq!(words(&run_d(w(0b1010, 1), b, old)), [2, 9, 4, 9], "rotated left one word: 2 3 4 1");
    assert_eq!(words(&run_d(w(0b1111, 0), b, old)), [1, 2, 3, 4]);
    assert_eq!(words(&run_d(w(0b0001, 3), b, old)), [9, 9, 9, 3], "rotated three: 4 1 2 3");
}

#[test]
fn vupkd3d128_unpacks_d3dcolor_and_half_pairs() {
    // the type is UIMM >> 2 (bits 11..15); bits 21..27 = 1111111
    let w = |ty: u32| op6(3, ty << 2, 2, field(0b111_1111, 21, 27));
    let one = 1.0f32.to_bits();
    // D3DCOLOR (type 0): ARGB in the last word -> R, G, B, A as 1.0 + byte * 2^-23
    let c = from_words([0, 0, 0, 0x80_10_20_30]);
    assert_eq!(words(&run_d(w(0), c, [0; 16])), [one | 0x10, one | 0x20, one | 0x30, one | 0x80]);
    // two IEEE halves (type 3) in the last word -> x, y, 0, 1.0
    let h = from_words([0, 0, 0, 0x3C00_C000]); // 1.0, -2.0
    assert_eq!(words(&run_d(w(3), h, [0; 16])), [one, (-2.0f32).to_bits(), 0, one]);
    // four halves (type 5) in the last two words
    let h4 = from_words([0, 0, 0x3800_4400, 0x0000_8000]); // 0.5, 4.0, +0, -0
    assert_eq!(words(&run_d(w(5), h4, [0; 16])), [0.5f32.to_bits(), 4.0f32.to_bits(), 0, 0x8000_0000]);
}

/// The VMX128 multiply-adds take their third operand from vD (no vC field), each in its own order
/// (Xenia's vmaddfp128 / vmaddcfp128 / vnmsubfp128): a*b + d, a*d + b, -(a*d - b). The game's code
/// has vmaddfp128 and vmaddcfp128 (10 and 8 sites); vnmsubfp128 read v5 (bits 23..25 of its opcode)
/// before 3 Nov, unused by the game.
#[test]
fn vmx128_multiply_adds_take_vd_as_the_third_operand() {
    let w = |form: u32| (5 << 26) | (3 << 21) | (1 << 16) | (2 << 11) | field(form, 22, 25) | field(1, 27, 27);
    let splat = |x: f32| from_words([x.to_bits(); 4]);
    let go = |form: u32| {
        let mut cpu = Cpu::default();
        let mut m = Memory::new();
        (cpu.vr[1], cpu.vr[2], cpu.vr[3], cpu.vr[5]) = (splat(2.0), splat(3.0), splat(5.0), splat(100.0));
        cpu.exec(&mut m, w(form)).unwrap();
        f32::from_bits(words(&cpu.vr[3])[0])
    };
    assert_eq!(go(0b0011), 11.0, "vmaddfp128: a*b + d");
    assert_eq!(go(0b0100), 13.0, "vmaddcfp128: a*d + b");
    assert_eq!(go(0b0101), -7.0, "vnmsubfp128: -(a*d - b)");
}

/// Opcode 5 (VMX128) with vD = v3, vA = v1, vB = v2: `form` in bits 22..25, bit 27 set.
fn op5(form: u32) -> u32 {
    (5 << 26) | (3 << 21) | (1 << 16) | (2 << 11) | field(form, 22, 25) | field(1, 27, 27)
}

#[test]
fn vmx128_dot_products_splat_their_sum() {
    let a = from_words([1.0f32, 2.0, 3.0, 4.0].map(f32::to_bits));
    let b = from_words([5.0f32, 6.0, 7.0, 8.0].map(f32::to_bits));
    // vmsum3fp128: the first three lanes' products summed (5 + 12 + 21), in every lane
    assert_eq!(words(&run2(op5(0b0110), a, b)), [38.0f32.to_bits(); 4]);
    // vmsum4fp128: all four (+ 32)
    assert_eq!(words(&run2(op5(0b0111), a, b)), [70.0f32.to_bits(); 4]);
}

#[test]
fn vsel128_takes_its_mask_from_vd() {
    let mut cpu = Cpu::default();
    let mut m = Memory::new();
    cpu.vr[1] = [0xAA; 16];
    cpu.vr[2] = [0x55; 16];
    cpu.vr[3] = [0x0F; 16]; // the mask: low nibbles from vB, high from vA
    cpu.exec(&mut m, op5(0b1101)).unwrap();
    assert_eq!(cpu.vr[3], [0xA5; 16]);
}

#[test]
fn vmx128_splats() {
    let b = from_words([10, 11, 12, 13]);
    // vspltw128: word UIMM (bits 11..15) of vB in every word
    assert_eq!(words(&run_d(op6(3, 2, 2, field(0b111_0011, 21, 27)), b, [0; 16])), [12; 4]);
    // vspltisw128: SIMM (bits 11..15, here -16) sign-extended in every word
    assert_eq!(words(&run_d(op6(3, 0x10, 0, field(0b111_0111, 21, 27)), [0; 16], [0; 16])), [0xFFFF_FFF0; 4]);
}

/// vsrab (772): each signed byte shifted right by its own count & 7. The game has six (one routine
/// at 0x8247a3a8..); the interpreter had no arm, so reaching one stopped the game.
#[test]
fn vsrab_shifts_each_signed_byte() {
    let a = [0x80, 0x80, 0x7F, 0xFF, 0x40, 0xC0, 1, 0x80, 0, 0, 0, 0, 0, 0, 0, 0];
    let b = [1, 7, 3, 4, 2, 0x0A, 0, 0xF9, 0, 0, 0, 0, 0, 0, 0, 0]; // 0x0A & 7 = 2, 0xF9 & 7 = 1
    assert_eq!(run2(vx(3, 1, 2, 772), a, b), [0xC0, 0xFF, 0x0F, 0xFF, 0x10, 0xF0, 1, 0xC0, 0, 0, 0, 0, 0, 0, 0, 0]);
}

/// vpkd3d128's three forms in the game (#145): D3DCOLOR and FLOAT16_2 into word 0 (pack 1, shift
/// 3), FLOAT16_4 into words 0-1 (pack 2, shift 2), the other words vD's; D3DCOLOR's lanes are
/// 3.0-biased (the game feeds 3.0 - x) and clamped. Other forms stay unimplemented.
#[test]
fn vpkd3d128_packs_the_games_three_forms() {
    let w = |ty: u32, pack: u32, shift: u32| op6(3, ty << 2 | pack, 2, field(0b110, 21, 23) | field(shift, 24, 25) | field(0b01, 26, 27));
    let lanes = |v: [f32; 4]| from_words(v.map(f32::to_bits));
    let old = from_words([0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444]);
    let c = |byte: u32| f32::from_bits(0x4040_0000 | byte); // 3.0 + byte * 2^-22
    // D3DCOLOR: x y z w = R G B A -> ARGB
    let r = words(&run_d(w(0, 1, 3), lanes([c(0x10), c(0x20), c(0x30), c(0x80)]), old));
    assert_eq!(r, [0x8010_2030, 0x2222_2222, 0x3333_3333, 0x4444_4444]);
    // clamped: below 3.0 is 0, above the top 0xFF, NaN 0
    let r = words(&run_d(w(0, 1, 3), lanes([2.0, 5.0, f32::NAN, c(0xFF)]), old));
    assert_eq!(r[0], 0xFF00_FF00);
    // FLOAT16_2: x, y as halves
    let r = words(&run_d(w(3, 1, 3), lanes([1.0, -2.0, 7.0, 7.0]), old));
    assert_eq!(r, [0x3C00_C000, 0x2222_2222, 0x3333_3333, 0x4444_4444]);
    // FLOAT16_4: words 0-1; round to nearest even (1 + 2^-11 is halfway: down to 1.0; 1 + 3 * 2^-11 up)
    let r = words(&run_d(w(5, 2, 2), lanes([0.5, 4.0, 1.0 + 2f32.powi(-11), 1.0 + 3.0 * 2f32.powi(-11)]), old));
    assert_eq!(r, [0x3800_4400, 0x3C00_3C02, 0x3333_3333, 0x4444_4444]);
    // overflow to infinity, and the smallest subnormal
    let r = words(&run_d(w(3, 1, 3), lanes([1e6, 2f32.powi(-24), 0.0, 0.0]), old));
    assert_eq!(r[0], 0x7C00_0001);
    // a form the game doesn't have (FLOAT16_2 at pack 2) stays unimplemented
    let mut cpu = Cpu::default();
    assert!(cpu.exec(&mut Memory::new(), w(3, 2, 2)).is_err());
}

/// mac-ci's review of #1048: D3DCOLOR packed by vpkd3d128 unpacks to the same colour through
/// vupkd3d128, so the pack's byte order agrees with the unpack's (which the test above pins to the
/// architecture). The step between them is the game's bias: unpack gives 1.0 + byte * 2^-23 per
/// lane, the pack takes 3.0 + byte * 2^-22, and (x - 1.0) * 2 + 3.0 maps one onto the other exactly.
#[test]
fn d3dcolor_pack_and_unpack_round_trip() {
    let unpack = op6(3, 0, 2, field(0b111_1111, 21, 27));
    let pack = op6(3, 1, 2, field(0b110, 21, 23) | field(3, 24, 25) | field(0b01, 26, 27));
    let mut x = 0x9E37_79B9u32;
    for argb in [0u32, 0xFFFF_FFFF, 0x8010_2030, 0x00FF_00FF, 0xFF00_FF00, 0x0102_0304].into_iter().chain((0..200).map(|_| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    })) {
        let lanes = words(&run_d(unpack, from_words([0, 0, 0, argb]), [0; 16]));
        let biased = lanes.map(|l| ((f32::from_bits(l) - 1.0) * 2.0 + 3.0).to_bits());
        let r = words(&run_d(pack, from_words(biased), [0; 16]));
        assert_eq!(r[0], argb, "{argb:#010x}: lanes {lanes:x?}");
    }
}
