//! Value-level forms of the integer instructions the recompiler's IR emits natively (#145, M1):
//! each takes and returns plain values (registers in host locals), with exactly the interpreter's
//! semantics (`Cpu::exec`, `rec::*`). Flags come back as values too: `cr` is a 4-bit field (LT=8,
//! GT=4, EQ=2, SO=1) built from `so`, `ca` a bool. The recompiler checks every one of these against
//! the interpreter on random inputs (`recomp::ir::tests`).

const LT: u8 = 8;
const GT: u8 = 4;
const EQ: u8 = 2;

/// cr field for a signed compare, with the SO bit from `so`.
#[inline(always)]
pub fn cr_signed(a: i64, b: i64, so: bool) -> u8 {
    (if a < b { LT } else if a > b { GT } else { EQ }) | so as u8
}
/// cr field for an unsigned compare, with the SO bit from `so`.
#[inline(always)]
pub fn cr_unsigned(a: u64, b: u64, so: bool) -> u8 {
    (if a < b { LT } else if a > b { GT } else { EQ }) | so as u8
}
/// cr0 of a record form: the low 32 bits of the result compared with 0, signed.
#[inline(always)]
pub fn cr0(v: u64, so: bool) -> u8 {
    cr_signed(v as u32 as i32 as i64, 0, so)
}
/// cmpi / cmp with the L bit: 64-bit or sign-extended 32-bit operands.
#[inline(always)]
pub fn cmp_signed(l: bool, a: u64, b: u64, so: bool) -> u8 {
    if l { cr_signed(a as i64, b as i64, so) } else { cr_signed(a as u32 as i32 as i64, b as u32 as i32 as i64, so) }
}
#[inline(always)]
pub fn cmp_unsigned(l: bool, a: u64, b: u64, so: bool) -> u8 {
    if l { cr_unsigned(a, b, so) } else { cr_unsigned(a as u32 as u64, b as u32 as u64, so) }
}

#[inline(always)]
pub fn rlwinm(s: u64, sh: u32, mask: u32) -> u64 {
    ((s as u32).rotate_left(sh) & mask) as u64
}
#[inline(always)]
pub fn rlwimi(s: u64, a: u64, sh: u32, mask: u32) -> u64 {
    (((s as u32).rotate_left(sh) & mask) | (a as u32 & !mask)) as u64
}
#[inline(always)]
pub fn rlwnm(s: u64, b: u64, mask: u32) -> u64 {
    ((s as u32).rotate_left(b as u32 & 31) & mask) as u64
}
#[inline(always)]
pub fn mullw(a: u64, b: u64) -> u64 {
    (a as u32 as i32 as i64).wrapping_mul(b as u32 as i32 as i64) as u64
}
#[inline(always)]
pub fn mulli(a: u64, i: i64) -> u64 {
    (a as i64).wrapping_mul(i) as u64
}
#[inline(always)]
pub fn neg(a: u64) -> u64 {
    (a as i64).wrapping_neg() as u64
}
#[inline(always)]
pub fn slw(x: u64, y: u64) -> u64 {
    let n = y as u32 & 63;
    if n > 31 { 0 } else { ((x as u32) << n) as u64 }
}
#[inline(always)]
pub fn srw(x: u64, y: u64) -> u64 {
    let n = y as u32 & 63;
    if n > 31 { 0 } else { ((x as u32) >> n) as u64 }
}
#[inline(always)]
pub fn sld(x: u64, y: u64) -> u64 {
    let n = y as u32 & 127;
    if n > 63 { 0 } else { x << n }
}
#[inline(always)]
pub fn srd(x: u64, y: u64) -> u64 {
    let n = y as u32 & 127;
    if n > 63 { 0 } else { x >> n }
}
#[inline(always)]
pub fn extsh(x: u64) -> u64 {
    x as u16 as i16 as i64 as u64
}
#[inline(always)]
pub fn extsb(x: u64) -> u64 {
    x as u8 as i8 as i64 as u64
}
#[inline(always)]
pub fn extsw(x: u64) -> u64 {
    x as u32 as i32 as i64 as u64
}
#[inline(always)]
pub fn cntlzw(x: u64) -> u64 {
    (x as u32).leading_zeros() as u64
}
#[inline(always)]
pub fn cntlzd(x: u64) -> u64 {
    x.leading_zeros() as u64
}
/// sraw (n from rb) / srawi (n immediate): (result, ca).
#[inline(always)]
pub fn sraw(s: u64, n: u32) -> (u64, bool) {
    let n = n & 63;
    let v = s as u32 as i32;
    let (r, lost) = if n > 31 {
        ((v >> 31) as i64, v < 0)
    } else {
        let lost = n > 0 && (v as u32) << (32 - n) != 0;
        ((v >> n) as i64, lost)
    };
    (r as u64, v < 0 && lost)
}
/// srad / sradi: (result, ca).
#[inline(always)]
pub fn srad(s: u64, n: u32) -> (u64, bool) {
    let n = n & 127;
    let v = s as i64;
    let (r, lost) = if n > 63 { (v >> 63, v < 0) } else { let lost = n > 0 && (v as u64) << (64 - n) != 0; (v >> n, lost) };
    (r as u64, v < 0 && lost)
}
/// subfic: (result, ca).
#[inline(always)]
pub fn subfic(a: u64, simm: u64) -> (u64, bool) {
    (simm.wrapping_sub(a), (simm as u32) >= a as u32)
}
/// addic: (result, ca).
#[inline(always)]
pub fn addic(a: u64, simm: u64) -> (u64, bool) {
    (a.wrapping_add(simm), (a as u32).checked_add(simm as u32).is_none())
}
/// Effective address of a D-form access (`ra` already resolved to 0 for the zero form).
#[inline(always)]
pub fn ea(base: u64, off: i32) -> u32 {
    (base as u32).wrapping_add(off as u32)
}
#[inline(always)]
pub fn ea_x(base: u64, index: u64) -> u32 {
    (base as u32).wrapping_add(index as u32)
}
#[inline(always)]
pub fn lha(v: u16) -> u64 {
    v as i16 as i64 as u64
}
#[inline(always)]
pub fn lwa(v: u32) -> u64 {
    v as i32 as i64 as u64
}
/// fcmpu / fcmpo: the cr field (unordered = FU alone, the field's fourth bit, where integer compares put SO; neither touches the FPSCR here, as
/// `Cpu::fp`).
#[inline(always)]
pub fn fcmp(a: f64, b: f64) -> u8 {
    if a.is_nan() || b.is_nan() { 1 } else if a < b { LT } else if a > b { GT } else { EQ }
}
/// fctiwz (15) / fctidz (815): toward zero, saturating, NaN to the most negative integer, as the
/// FPR bits (`Cpu::fp_to_int`'s z forms; they don't read FPSCR[RN]).
#[inline(always)]
pub fn fctiz(xo10: u32, b: f64) -> f64 {
    let v = b.trunc();
    let bits = if xo10 == 15 {
        (if v.is_nan() { i32::MIN } else { v.clamp(i32::MIN as f64, i32::MAX as f64) as i32 }) as u32 as u64
    } else {
        (if v.is_nan() { i64::MIN } else { v as i64 }) as u64
    };
    f64::from_bits(bits)
}
/// fcfid: the FPR's bits as a signed integer, converted.
#[inline(always)]
pub fn fcfid(b: f64) -> f64 {
    b.to_bits() as i64 as f64
}
/// Opcode 30's rotates (rldicl, rldicr, rldic, rldimi, rldcl, rldcr; sub-ops 0..4), `rec::md30`'s
/// value: `s` = rS, `a` = rA's old value (rldimi inserts into it), `b` = rB (rldcl, rldcr). `w` is
/// a literal at every call site, so the field decoding folds away.
#[inline(always)]
pub fn md30(w: u32, s: u64, a: u64, b: u64) -> u64 {
    use crate::cpu::mask64;
    let f = |from: u32, to: u32| (w >> (31 - to)) & ((1 << (to - from + 1)) - 1);
    let sh = f(16, 20) | (f(30, 30) << 5);
    let mb6 = f(21, 25) | (f(26, 26) << 5);
    match f(27, 29) {
        0 => s.rotate_left(sh) & mask64(mb6, 63),
        1 => s.rotate_left(sh) & mask64(0, mb6),
        2 => s.rotate_left(sh) & mask64(mb6, 63 - sh),
        3 => {
            let m = mask64(mb6, 63 - sh);
            (s.rotate_left(sh) & m) | (a & !m)
        }
        _ => {
            let n = b as u32 & 63;
            if f(30, 30) == 0 { s.rotate_left(n) & mask64(mb6, 63) } else { s.rotate_left(n) & mask64(0, mb6) }
        }
    }
}
/// XO-form arithmetic without OE (`rec::xo`): (result, ca). The forms that don't write ca return
/// it unchanged. `xo9` is a literal at every call site.
#[inline(always)]
pub fn xo(xo9: u32, a: u64, b: u64, ca: bool) -> (u64, bool) {
    let (a32, b32) = (a as u32, b as u32);
    match xo9 {
        266 => (a.wrapping_add(b), ca),
        40 => (b.wrapping_sub(a), ca),
        104 => ((a as i64).wrapping_neg() as u64, ca),
        235 => ((a32 as i32 as i64).wrapping_mul(b32 as i32 as i64) as u64, ca),
        233 => ((a as i64).wrapping_mul(b as i64) as u64, ca),
        75 => ((((a32 as i32 as i64) * (b32 as i32 as i64)) >> 32) as u64, ca),
        11 => (((a32 as u64 * b32 as u64) >> 32) as u64, ca),
        73 => ((((a as i64 as i128) * (b as i64 as i128)) >> 64) as u64, ca),
        9 => ((((a as u128) * (b as u128)) >> 64) as u64, ca),
        491 => (if b32 == 0 { 0 } else { (a32 as i32).wrapping_div(b32 as i32) as u32 as u64 }, ca),
        459 => (if b32 == 0 { 0 } else { (a32 / b32) as u64 }, ca),
        489 => (if b == 0 { 0 } else { (a as i64).wrapping_div(b as i64) as u64 }, ca),
        457 => (if b == 0 { 0 } else { a / b }, ca),
        10 => (a.wrapping_add(b), a32.checked_add(b32).is_none()),
        8 => (b.wrapping_sub(a), b32 >= a32),
        138 => {
            let (s1, c1) = a32.overflowing_add(b32);
            let (_, c2) = s1.overflowing_add(ca as u32);
            (a.wrapping_add(b).wrapping_add(ca as u64), c1 | c2)
        }
        136 => {
            let (s1, c1) = (!a32).overflowing_add(b32);
            let (_, c2) = s1.overflowing_add(ca as u32);
            ((!a).wrapping_add(b).wrapping_add(ca as u64), c1 | c2)
        }
        202 => (a.wrapping_add(ca as u64), a32.checked_add(ca as u32).is_none()),
        200 => ((!a).wrapping_add(ca as u64), (!a32).checked_add(ca as u32).is_none()),
        234 => (a.wrapping_add(ca as u64).wrapping_sub(1), a32 != 0 || ca),
        232 => ((!a).wrapping_add(ca as u64).wrapping_sub(1), !a32 != 0 || ca),
        _ => unreachable!("xo {xo9}"),
    }
}
