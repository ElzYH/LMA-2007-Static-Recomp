//! The material's state-block apply natively (#171): 0x8222d948 `apply(ctx r3, block r4)`, called
//! for every draw by the effect framework.
//!
//! The game's version: when the block's pass differs from the one in `ctx +0x21c`, every dirty word
//! of the state manager is reset (a 128-byte zero, then all-ones lines over `+0x120` / `+0x124`
//! counts); then the pass's vertex and pixel shaders are set (0x823305a8 / 0x823302a0); then the
//! render states (device vtable +0x38 + k) and the sampler states (+0x1bc + k) of the block, each
//! list in three forms (a value from the parameter pool, a pool float converted to an int, an
//! immediate); then, when `ctx +0x2b4` asks, the block's dirty masks are ORed into the manager's,
//! and the block and pass are kept at `ctx +0x214 / +0x218`.
//!
//! The native one does the same writes and calls in the same order. MIN/MAGFILTER (nearly every
//! sampler state) go straight to `hooks::set_filter`; any other setter, and the shaders, are guest
//! calls through `rec::call`, made in the game's frame with its r15-r31 at that call site, so a
//! slice that stops inside one resumes in the game's own code after it.
//!
//! Block (r4): +8 pass (+0x48 / +0x4c -> shaders), +0xc render states (+0x10 / +0x14 / +0x18 counts,
//! entries of 8 bytes from +0x1c: device offset, value word), +0x10 sampler states (+0x80 / +0x84 /
//! +0x88 counts, entries from +0x8c: u16 state, u16 device offset, value word). A value word with
//! bit 31 set indexes the shared pool `*ctx[0x12c]`, else the own pool `ctx[0x128]`, by `word << 4`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use guest::cpu::{Cpu, Stop};
use guest::mem::Memory;

pub const MATERIAL_APPLY: u32 = 0x8222_D948;
const SET_VERTEX_SHADER: u32 = 0x8233_05A8;
const SET_PIXEL_SHADER: u32 = 0x8233_02A0;
/// A global the dirty reset of `+0x124` depends on (with `ctx +0x2b8`).
const SHARED_RESET: u32 = 0x8271_A9B8;
const FRAME: u32 = 0x1a0;

pub static MATERIAL_GAME: std::sync::OnceLock<crate::rec::FuncFn> = std::sync::OnceLock::new();
/// [applies, sampler and render states set natively, setters called as guest code, slices resumed in the game].
pub static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// LMA_HLE_COMMIT=check: [applies compared, differ, not compared (the game's didn't return)].
pub static CHECK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A pool value: bit 31 of `w` picks the shared pool `shared`, else `own`; the entry is `w << 4`.
fn pool_addr(w: u32, own: u32, shared: u32) -> u32 {
    (w << 4).wrapping_add(if w >> 31 != 0 { shared } else { own })
}

/// `lvlx` at `a`, `vctsxs`, then `stvewx` to `slot` and its word read back (what the game passes).
fn pool_int(m: &mut Memory, a: u32, slot: u32) -> u32 {
    let line = u128::from_be_bytes(m.read_n::<16>(a & !15)) << (8 * (a & 15));
    let k = (slot & 15) >> 2;
    let x = f32::from_bits((line >> (96 - 32 * k)) as u32);
    let v = if x.is_nan() { 0 } else { x.clamp(i32::MIN as f32, i32::MAX as f32) as i32 as u32 };
    m.write32(slot & !3, v);
    m.read32(slot)
}

/// The blend word the blend setters store (device +0x2d38's low half with its colour fields mirrored
/// into the high half, unless +0x2d3c bit 30 says the separate alpha word stands as it is).
fn blend_word(m: &mut Memory, dev: u32, w3c: u32) -> u32 {
    let w38 = m.read32(dev + 0x2d38);
    if w3c & 0x4000_0000 != 0 {
        return w38;
    }
    let x = w38 & 0xffff;
    let hi = (((x & 0x1010) | (x << 4)) << 12) & 0xffff_0000 & !0x0010_0000 & !0x1000_0000;
    hi | x
}

/// The render-state setters the material blocks call (leaves of D3D's SetRenderState), natively:
/// true when `target` is one of them. 0x8233aee8 separate-alpha enable, 0x8233b008 / 0x8233b098
/// blend fields (+0x2d38 bits 0..4 / 8..12; nothing more while +0x2d3c bit 31 is clear), then the
/// blend word into RB_BLENDCONTROL0..3 and dirty 0x407; 0x8233b4c0 a +0x28b4 bit (0 while +0x2f98
/// is 0), dirty 0x800 | 1 << 49.
fn render_state(m: &mut Memory, target: u32, dev: u32, v: u32) -> bool {
    let blend = |m: &mut Memory, w: u32| {
        for off in [0x28b8, 0x28d8, 0x28dc, 0x28e0] {
            m.write32(dev + off, w);
        }
        let d = m.read64(dev + 0x10);
        m.write64(dev + 0x10, d | 0x407);
    };
    match target {
        0x8233_AEE8 => {
            let w3c = (m.read32(dev + 0x2d3c) & 0x7fff_ffff) | (v << 31);
            m.write32(dev + 0x2d3c, w3c);
            let w = if v == 0 { 0x0001_0001 } else { blend_word(m, dev, w3c) };
            blend(m, w);
        }
        0x8233_B008 | 0x8233_B098 => {
            let w3c = m.read32(dev + 0x2d3c);
            let (shift, mask) = if target == 0x8233_B008 { (0, 0x1f) } else { (8, 0x1f00) };
            let w38 = m.read32(dev + 0x2d38);
            m.write32(dev + 0x2d38, (w38 & !mask) | ((v << shift) & mask));
            if w3c & 0x8000_0000 != 0 {
                let w = blend_word(m, dev, w3c);
                blend(m, w);
            }
        }
        0x8233_B4C0 => {
            m.write32(dev + 0x2d54, v);
            let v = if m.read32(dev + 0x2f98) == 0 { 0 } else { v };
            let w = m.read32(dev + 0x28b4);
            m.write32(dev + 0x28b4, (w & !2) | ((v << 1) & 2));
            let d = m.read64(dev + 0x10);
            m.write64(dev + 0x10, d | 0x800 | 1 << 49);
        }
        _ => return false,
    }
    true
}

/// The sampler-state setters besides MIN/MAGFILTER that the blocks call (D3D's SetSamplerState
/// leaves, which the recompiler inlines at the game's call site), natively: a field of sampler
/// `i`'s fetch constant (+0x400 + 24i: word 3 bits 23..24 for 0x8233c9a0, word 0 bits 13..15 /
/// 10..12 for 0x8233ce10 / 0x8233cdc0, word 5's low two bits = value != 0 for 0x8233cd50), then
/// the slot's dirty bit (1 << 63 >> (i + 20)) into +0x10.
fn sampler_state(m: &mut Memory, target: u32, dev: u32, i: u32, v: u32) -> bool {
    let (off, f): (u32, fn(u32, u32) -> u32) = match target {
        0x8233_C9A0 => (12, |w, v| (w & !0x0180_0000) | (v.rotate_left(23) & 0x0180_0000)),
        0x8233_CE10 => (0, |w, v| (w & !0xe000) | (v.rotate_left(13) & 0xe000)),
        0x8233_CDC0 => (0, |w, v| (w & !0x1c00) | (v.rotate_left(10) & 0x1c00)),
        0x8233_CD50 => (20, |w, v| (w & !3) | (v != 0) as u32),
        _ => return false,
    };
    let a = dev.wrapping_add(0x400).wrapping_add(i.wrapping_mul(24)).wrapping_add(off);
    let w = m.read32(a);
    m.write32(a, f(w, v));
    // srd: the shift is 7 bits; 64 and more give 0
    let sh = i.wrapping_add(20) & 0x7f;
    let bit = if sh < 64 { (1u64 << 63) >> sh } else { 0 };
    let d = m.read64(dev + 0x10);
    m.write64(dev + 0x10, d | bit);
    true
}

/// A setter or shader call: MIN/MAGFILTER natively when their native blocks are on; anything else
/// as guest code (a full budget, as check mode runs the game's), from `ret`. `Some(r)`: the call
/// didn't come back to `ret` (a stop inside it, or the call-depth limit), and `r` goes to the
/// dispatcher with the game's frame and registers in place.
fn setter(c: &mut Cpu, m: &mut Memory, b: &mut i64, target: u32, args: &[u32], ret: u32) -> Option<Result<u32, Stop>> {
    if crate::hooks::set_texture_mode() == Some("1") && args.len() == 3 {
        let min = target == crate::hooks::D3D_SET_MINFILTER;
        if min || target == crate::hooks::D3D_SET_MAGFILTER {
            crate::hooks::set_filter(min, m, args[0], args[1], args[2]);
            STATS[1].fetch_add(1, Relaxed);
            return None;
        }
    }
    if args.len() == 3 && sampler_state(m, target, args[0], args[1], args[2]) {
        STATS[1].fetch_add(1, Relaxed);
        return None;
    }
    if args.len() == 2 && render_state(m, target, args[0], args[1]) {
        STATS[1].fetch_add(1, Relaxed);
        return None;
    }
    STATS[2].fetch_add(1, Relaxed);
    for (k, a) in args.iter().enumerate() {
        c.gpr[3 + k] = *a as u64;
    }
    c.lr = ret as u64;
    let (budget, big) = (*b, i64::MAX / 4);
    *b = big;
    let r = guest::rec::call(c, m, target, b);
    *b = budget - (big - *b);
    if matches!(r, Ok(next) if next == ret) {
        return None;
    }
    STATS[3].fetch_add(1, Relaxed);
    Some(r)
}

/// The block-table entry (in `guest::hooks::ADDRESSES`: its 23 callers call it directly).
pub fn material_block(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64) -> Result<u32, Stop> {
    let game = *MATERIAL_GAME.get().expect("installed with the block");
    match (pc == MATERIAL_APPLY, crate::hle_commit::mode()) {
        (true, Some("1")) => apply(c, m, b),
        (true, Some("check")) => check(c, m, pc, b, game),
        _ => game(c, m, pc, b),
    }
}

/// The places an apply changes (its callees' too: the device's state and dirty words, the
/// manager's dirty lines and its block/pass words), as (address, length).
fn regions(m: &mut Memory, ctx: u32) -> [(u32, u32); 3] {
    let device = m.read32(ctx + 0x2bc);
    let dirty = m.read32(ctx + 0x100) & !127;
    [(device, 0x4000), (ctx & !127, 0x400), (dirty, 0x200)]
}

fn snapshot(m: &mut Memory, rs: &[(u32, u32)]) -> Vec<Vec<u8>> {
    rs.iter()
        .map(|&(a, n)| {
            let mut v = vec![0u8; n as usize];
            m.read(a, &mut v);
            v
        })
        .collect()
}

fn restore(m: &mut Memory, rs: &[(u32, u32)], s: &[Vec<u8>]) {
    for (&(a, _), v) in rs.iter().zip(s) {
        m.write(a, v);
    }
}

/// The game's apply, then the native one from the same memory and registers (every callee sets
/// state, so running them again is the same); the regions and the returned registers compared.
fn check(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64, game: crate::rec::FuncFn) -> Result<u32, Stop> {
    let ctx = c.gpr[3] as u32;
    let rs = regions(m, ctx);
    let before = snapshot(m, &rs);
    let entry = c.clone();
    let lr = c.lr as u32 & !3;
    let (budget, big) = (*b, i64::MAX / 4);
    *b = big;
    let r = game(c, m, pc, b);
    *b = budget - (big - *b);
    if !matches!(r, Ok(next) if next == lr) {
        CHECK[2].fetch_add(1, Relaxed);
        return r;
    }
    let got = snapshot(m, &rs);
    let regs_game: Vec<u64> = (14..32).map(|k| c.gpr[k]).chain([c.gpr[1], c.lr]).collect();
    let after_game = c.clone();
    restore(m, &rs, &before);
    *c = entry;
    let mut nb = i64::MAX / 4;
    let rn = apply(c, m, &mut nb);
    let native = snapshot(m, &rs);
    let regs_native: Vec<u64> = (14..32).map(|k| c.gpr[k]).chain([c.gpr[1], c.lr]).collect();
    let n = CHECK[0].fetch_add(1, Relaxed) + 1;
    let same = matches!(rn, Ok(next) if next == lr) && native == got && regs_native == regs_game;
    if !same {
        if CHECK[1].fetch_add(1, Relaxed) < 8 {
            let at = rs.iter().zip(native.iter().zip(&got)).find_map(|(&(a, _), (x, y))| x.iter().zip(y).position(|(p, q)| p != q).map(|i| a + i as u32));
            eprintln!("LMA_HLE_COMMIT check: material apply of {ctx:#x} from {lr:#010x}: native {rn:?}, first differing byte {at:x?}, registers {}", if regs_native == regs_game { "same" } else { "differ" });
        }
        restore(m, &rs, &got);
    }
    *c = after_game;
    if n.is_power_of_two() || n % 100_000 == 0 {
        eprintln!("LMA_HLE_COMMIT check: {n} material applies compared, {} differ, {} not compared", CHECK[1].load(Relaxed), CHECK[2].load(Relaxed));
    }
    r
}

/// The native apply (see the module comment).
fn apply(c: &mut Cpu, m: &mut Memory, b: &mut i64) -> Result<u32, Stop> {
    STATS[0].fetch_add(1, Relaxed);
    *b -= 1;
    // prologue: mflr r12; __savegprlr_15; stwu r1, -0x1a0(r1)
    c.gpr[12] = c.lr;
    guest::rec::save_gprlr(c, m, 15);
    let sp = c.gpr[1] as u32;
    let fp = sp.wrapping_sub(FRAME);
    m.write32(fp, sp);
    c.gpr[1] = fp as u64;
    let (ctx, block) = (c.gpr[3] as u32, c.gpr[4] as u32);
    let pass = m.read32(block + 8);
    let (rs, ss) = (m.read32(block + 0xc), m.read32(block + 0x10));
    for (r, v) in [(15, block), (25, ctx), (16, pass), (21, rs), (22, ss)] {
        c.gpr[r] = v as u64;
    }
    // the stack words the game keeps and reloads (+0x1b4 ctx, +0x1bc block, +0x64 / +0x5c / +0x54)
    for (off, v) in [(0x1b4, ctx), (0x1bc, block), (0x64, pass), (0x5c, rs), (0x54, ss)] {
        m.write32(fp + off, v);
    }
    let cur = m.read32(ctx + 0x21c);
    if cur == 0 || (pass != 0 && pass != m.read32(cur + 8)) {
        let ones = [0xffu8; 16];
        m.write_n::<16>(fp + 0x70, &ones);
        m.write_n::<128>(ctx & !127, &[0; 128]);
        let mut k = 0u32;
        if m.read32(ctx + 0x120) != 0 {
            loop {
                m.write_n::<16>(ctx.wrapping_add(8 * k) & !15, &ones);
                k += 2;
                if k >= m.read32(ctx + 0x120) {
                    break;
                }
            }
        }
        m.write32(fp + 0x50, k);
        if m.read32(SHARED_RESET) == 0 || m.read32(ctx + 0x2b8) == 0 {
            let d = m.read32(ctx + 0x100);
            m.write_n::<128>(d & !127, &[0; 128]);
            let mut k = 0u32;
            m.write32(fp + 0x50, k);
            if m.read32(ctx + 0x124) != 0 {
                loop {
                    let d = m.read32(ctx + 0x100);
                    m.write_n::<16>(d.wrapping_add(k << 3) & !15, &ones);
                    k += 2;
                    m.write32(fp + 0x50, k);
                    if k >= m.read32(ctx + 0x124) {
                        break;
                    }
                }
            }
        }
    }
    let device = m.read32(ctx + 0x2bc);
    c.gpr[31] = device as u64;
    m.write32(fp + 0xf8, device);
    let vs = { let p = m.read32(pass + 0x48); m.read32(p) };
    if let Some(r) = setter(c, m, b, SET_VERTEX_SHADER, &[device, vs], 0x8222_DA78) {
        return r;
    }
    let ps = { let p = m.read32(pass + 0x4c); m.read32(p) };
    if let Some(r) = setter(c, m, b, SET_PIXEL_SHADER, &[device, ps], 0x8222_DA88) {
        return r;
    }
    let flags = m.read32(ctx + 0x2b4);
    let rs_on = ((flags >> 2) & 1).wrapping_sub(1) & (m.read32(rs + 0x10) | m.read32(rs + 0x14) | m.read32(rs + 0x18));
    let ss_on = ((flags >> 3) & 1).wrapping_sub(1) & (m.read32(ss + 0x84) | m.read32(ss + 0x88) | m.read32(ss + 0x80));
    for (r, v) in [(18, ss + 0x88), (19, ss + 0x84), (26, rs + 0x14), (17, ctx + 0x2b4), (23, rs + 0x18), (24, ss + 0x80), (20, ss_on)] {
        c.gpr[r] = v as u64;
    }
    m.write32(fp + 0xec, rs_on);
    m.write32(fp + 0xf4, ss_on);
    if rs_on | ss_on != 0 {
        let own = m.read32(ctx + 0x128);
        let shared = { let p = m.read32(ctx + 0x12c); m.read32(p) };
        c.gpr[28] = own as u64;
        c.gpr[27] = shared as u64;
        m.write32(fp + 0xb8, own);
        m.write32(fp + 0xb0, shared);
        let mut e = rs + 0x1c;
        if rs_on != 0 {
            // (count's address, the value form, the call's return address)
            for (count_at, form, ret) in [(rs + 0x10, 0, 0x8222_DB78u32), (rs + 0x14, 1, 0x8222_DC04), (rs + 0x18, 2, 0x8222_DC54)] {
                let mut i = 0u32;
                c.gpr[29] = 0;
                while i < m.read32(count_at) {
                    c.gpr[30] = e as u64;
                    let (off, w) = (m.read32(e), m.read32(e + 4));
                    let v = match form {
                        0 => m.read32(pool_addr(w, own, shared)),
                        1 => pool_int(m, pool_addr(w, own, shared), fp + 0x100),
                        _ => w,
                    };
                    let f = m.read32(device.wrapping_add(off).wrapping_add(0x38));
                    if let Some(r) = setter(c, m, b, f, &[device, v], ret) {
                        return r;
                    }
                    i += 1;
                    e += 8;
                    c.gpr[29] = i as u64;
                }
            }
        }
        if ss_on != 0 {
            let mut e = ss + 0x8c;
            for (count_at, form, ret) in [(ss + 0x80, 0, 0x8222_DCD8u32), (ss + 0x84, 1, 0x8222_DD68), (ss + 0x88, 2, 0x8222_DDB8)] {
                let mut i = 0u32;
                c.gpr[29] = 0;
                while i < m.read32(count_at) {
                    // the last loop walks r30 two bytes in (its loads are relative to e + 2)
                    c.gpr[30] = (if form == 2 { e + 2 } else { e }) as u64;
                    let (state, off, w) = (m.read16(e) as u32, m.read16(e + 2) as u32, m.read32(e + 4));
                    let v = match form {
                        0 => m.read32(pool_addr(w, own, shared)),
                        1 => pool_int(m, pool_addr(w, own, shared), fp + 0xa0),
                        _ => w,
                    };
                    let f = m.read32(device.wrapping_add(off).wrapping_add(0x1bc));
                    if let Some(r) = setter(c, m, b, f, &[device, state, v], ret) {
                        return r;
                    }
                    i += 1;
                    e += 8;
                    c.gpr[29] = i as u64;
                }
            }
        }
    }
    if m.read32(ctx + 0x2b4) & 3 != 0 {
        // the block's dirty masks into the manager's: rs line into +0x140, ss's 8 lines into +0x180..
        let or_line = |m: &mut Memory, dst: u32, src: u32| {
            let (a, s) = (m.read_n::<16>(dst & !15), m.read_n::<16>(src & !15));
            m.write_n::<16>(dst & !15, &std::array::from_fn(|i| a[i] | s[i]));
        };
        or_line(m, ctx + 0x140, rs);
        for k in 0..8 {
            or_line(m, ctx + 0x180 + 16 * k, ss + 16 * k);
        }
    }
    m.write32(ctx + 0x214, block);
    m.write32(ctx + 0x218, pass);
    // epilogue: addi r1, 0x1a0; __restgprlr_15
    c.gpr[1] = sp as u64;
    guest::rec::rest_gprlr(c, m, 15);
    Ok(c.lr as u32 & !3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_words_pick_the_pool_by_bit_31() {
        assert_eq!(pool_addr(3, 0x1000, 0x8000), 0x1030);
        assert_eq!(pool_addr(0x8000_0003, 0x1000, 0x8000), 0x8030);
    }

    /// The converted pool value: truncated, saturated, NaN 0; the word the stvewx slot selects.
    /// The leaves: the blend word's colour fields mirrored above (bits 20 and 28 cleared), the
    /// separate-alpha switch off writing 0x00010001 to all four blend registers, a blend field
    /// stored alone while +0x2d3c bit 31 is clear, the 0x28b4 bit gated by +0x2f98, and a sampler
    /// field with its slot's dirty bit (none for a shift of 64).
    #[test]
    fn render_and_sampler_leaves_write_their_fields_and_dirty_bits() {
        let mut m = crate::mem::Memory::new();
        let dev = 0x4050_0000u32;
        m.write32(dev + 0x2d38, 0x1f1f);
        assert_eq!(blend_word(&mut m, dev, 0), 0x0f0f_1f1f);
        assert_eq!(blend_word(&mut m, dev, 0x4000_0000), 0x1f1f, "bit 30: the word as it is");
        assert!(render_state(&mut m, 0x8233_AEE8, dev, 0));
        for off in [0x28b8, 0x28d8, 0x28dc, 0x28e0] {
            assert_eq!(m.read32(dev + off), 0x0001_0001);
        }
        assert_eq!((m.read32(dev + 0x2d3c), m.read64(dev + 0x10)), (0, 0x407));
        // bit 31 clear: the field only
        m.write64(dev + 0x10, 0);
        assert!(render_state(&mut m, 0x8233_B098, dev, 0x05));
        assert_eq!((m.read32(dev + 0x2d38), m.read64(dev + 0x10), m.read32(dev + 0x28b8)), (0x051f, 0, 0x0001_0001));
        // bit 31 set: the blend word goes out too
        m.write32(dev + 0x2d3c, 0x8000_0000);
        assert!(render_state(&mut m, 0x8233_B008, dev, 0x02));
        assert_eq!((m.read32(dev + 0x2d38), m.read32(dev + 0x28e0)), (0x0502, 0x0502_0502));
        // the 0x28b4 bit: 0 while +0x2f98 is 0
        m.write32(dev + 0x28b4, 0xff);
        assert!(render_state(&mut m, 0x8233_B4C0, dev, 1));
        assert_eq!((m.read32(dev + 0x2d54), m.read32(dev + 0x28b4)), (1, 0xfd));
        m.write32(dev + 0x2f98, 1);
        assert!(render_state(&mut m, 0x8233_B4C0, dev, 1));
        assert_eq!(m.read32(dev + 0x28b4), 0xff);
        assert_eq!(m.read64(dev + 0x10) & (0x800 | 1 << 49), 0x800 | 1 << 49);
        assert!(!render_state(&mut m, 0x8233_0000, dev, 1), "not a leaf");
        // samplers: slot 2's word 3 bits 23..24, dirty bit 63 - 22; slot 44 (shift 64): no bit
        m.write64(dev + 0x10, 0);
        assert!(sampler_state(&mut m, 0x8233_C9A0, dev, 2, 3));
        assert_eq!((m.read32(dev + 0x400 + 48 + 12), m.read64(dev + 0x10)), (0x0180_0000, 1 << (63 - 22)));
        assert!(sampler_state(&mut m, 0x8233_CD50, dev, 44, 7));
        assert_eq!((m.read32(dev + 0x400 + 24 * 44 + 20) & 3, m.read64(dev + 0x10)), (1, 1 << (63 - 22)));
        assert!(!sampler_state(&mut m, 0x8233_0000, dev, 0, 0));
    }

    #[test]
    fn pool_ints_truncate_and_saturate() {
        let mut m = crate::mem::Memory::new();
        let (a, slot) = (0x4070_0000u32, 0x4070_1000u32);
        for (k, f) in [2.9f32, -1.5, 3e10, f32::NAN].iter().enumerate() {
            m.write32(a + 4 * k as u32, f.to_bits());
        }
        assert_eq!(pool_int(&mut m, a, slot), 2);
        assert_eq!(pool_int(&mut m, a + 4, slot), (-1i32) as u32);
        assert_eq!(pool_int(&mut m, a + 8, slot), i32::MAX as u32);
        assert_eq!(pool_int(&mut m, a + 12, slot), 0);
        // a slot at word 2 of its line takes the vector's word 2
        assert_eq!(pool_int(&mut m, a, slot + 8), (3e10f32 as i32) as u32);
    }
}
