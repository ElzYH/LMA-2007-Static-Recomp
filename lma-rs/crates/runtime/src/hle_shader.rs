//! SetVertexShader 0x823305a8 and SetPixelShader 0x823302a0 natively (#171).
//!
//! `set(device r3, shader r4)`, as the game's two functions (the same shape, the vertex one's
//! offsets in brackets):
//! - the bound shader at device +0x3080 [+0x3084], when there is one, is retired: with the
//!   device's fence word +0x2a1c set, it goes into the shader's +8; otherwise, when the shader's
//!   first word shares a bit with +0x2a20, an 8-byte packet `{shader >> 2 with the top bit of a
//!   stack word, -1}` goes at the command cursor +0x335c (room checked against +0x3360; with no
//!   room the game's function runs, as its make-room call can't be repeated here);
//! - the new shader is stored; dirty +0x10 |= 1<<52 | 1<<49 [1<<51, and +0x2a3a's top bit
//!   cleared];
//! - its patch block at shader + 0x28 [+0x368] + *(that + 0x14), when non-zero: the float-constant
//!   dirty mask +8 [+0] loses the block's first doubleword, +0x18 |= 2 when its second isn't 0,
//!   then three lists after +0x20 (up to +0x18's length): {u16, count, u32} entries skipped up to
//!   a zero count; {u16 offset, u16 count, count words} copied into device + 0x400 + offset; and
//!   {offset, count, count/2 (and, or) pairs} masked into it.
//!
//! The stack below the caller's r1 is left as the game's leaves it (the saved r28..r31 and lr, the
//! back chain, the packet's two words, the copy routine's last destination at -0x88): the packet
//! takes its top bit from a word there that the function never writes first.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use guest::cpu::{Cpu, Stop};
use guest::mem::Memory;

pub const SET_PIXEL_SHADER: u32 = 0x8233_02A0;
pub const SET_VERTEX_SHADER: u32 = 0x8233_05A8;

pub static GAMES: [std::sync::OnceLock<crate::rec::FuncFn>; 2] = [std::sync::OnceLock::new(), std::sync::OnceLock::new()];
/// [native sets, declined (no command room, an odd masked count, a list past 4 KB)].
pub static STATS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// LMA_HLE_COMMIT=check: [compared, differ, not compared].
pub static CHECK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

struct Kind {
    slot: u32,
    base: u32,
    mask: u32,
    dirty: u64,
    vertex: bool,
}

const PIXEL: Kind = Kind { slot: 0x3080, base: 0x28, mask: 8, dirty: 1 << 52 | 1 << 49, vertex: false };
const VERTEX: Kind = Kind { slot: 0x3084, base: 0x368, mask: 0, dirty: 1 << 51, vertex: true };

/// What the patch lists will do: (copies as (destination, source, bytes), masked runs as
/// (destination, pairs at, pair count)); None when the game's loop would run on (an odd count
/// wraps its 16-bit counter) or the lists are implausibly long.
type Plan = (Vec<(u32, u32, u32)>, Vec<(u32, u32, u32)>);

fn plan(m: &mut Memory, dev: u32, blk: u32) -> Option<Plan> {
    let mut p = blk.wrapping_add(0x20);
    let len = m.read32(blk.wrapping_add(0x18));
    if len > 0x1000 {
        return None;
    }
    let end = p.wrapping_add(len);
    let dst = dev.wrapping_add(0x400);
    let (mut copies, mut masked) = (Vec::new(), Vec::new());
    if p >= end {
        return Some((copies, masked));
    }
    // list 1: skipped up to a zero count (its 4-byte header ends it)
    loop {
        let n = m.read16(p.wrapping_add(2));
        p = p.wrapping_add(4);
        if n == 0 {
            break;
        }
        p = p.wrapping_add(4);
        if p >= end {
            break;
        }
    }
    if p >= end {
        return Some((copies, masked));
    }
    // list 2: copies
    loop {
        let (n, off) = (m.read16(p.wrapping_add(2)) as u32, m.read16(p) as u32);
        p = p.wrapping_add(4);
        if n == 0 {
            break;
        }
        copies.push((dst.wrapping_add(off), p, 4 * n));
        p = p.wrapping_add(4 * n);
        if p >= end {
            return Some((copies, masked));
        }
    }
    // list 3: masked runs
    while p < end {
        let (n, off) = (m.read16(p.wrapping_add(2)) as u32, m.read16(p) as u32);
        p = p.wrapping_add(4);
        if n == 0 {
            break;
        }
        if n % 2 != 0 {
            return None;
        }
        masked.push((dst.wrapping_add(off), p, n / 2));
        p = p.wrapping_add(4 * n);
    }
    Some((copies, masked))
}

/// The native set; None (nothing written) when the game's function has to run.
fn set(c: &mut Cpu, m: &mut Memory, k: &Kind) -> Option<()> {
    let (dev, shader) = (c.gpr[3] as u32, c.gpr[4] as u32);
    let sp = c.gpr[1] as u32;
    let old = m.read32(dev + k.slot);
    let fence = m.read32(dev + 0x2a1c);
    let packet = old != 0 && fence == 0 && m.read32(dev + 0x2a20) & m.read32(old) != 0;
    let cursor = m.read32(dev + 0x335c);
    if packet && cursor >= m.read32(dev + 0x3360) {
        return None;
    }
    let blk = if shader != 0 {
        let base = shader.wrapping_add(k.base);
        match m.read32(base.wrapping_add(0x14)) {
            0 => None,
            off => Some(base.wrapping_add(off)),
        }
    } else {
        None
    };
    let lists = match blk {
        Some(b) => Some(plan(m, dev, b)?),
        None => None,
    };
    // the prologue's saves (0x82525748) and the frame's back chain
    for (i, r) in (28..32).enumerate() {
        m.write64(sp.wrapping_sub(0x28 - 8 * i as u32), c.gpr[r]);
    }
    m.write32(sp.wrapping_sub(8), c.lr as u32);
    let frame = sp.wrapping_sub(0x80);
    m.write32(frame, sp);
    if old != 0 {
        if fence != 0 {
            m.write32(old + 8, fence);
        } else if packet {
            let w = m.read32(frame + 0x50);
            let w = (w & 0xC000_0000 | old >> 2 & 0x3FFF_FFFF) & !0x4000_0000;
            m.write32(frame + 0x54, u32::MAX);
            m.write32(frame + 0x50, w);
            m.write64(cursor, (w as u64) << 32 | 0xFFFF_FFFF);
            m.write32(dev + 0x335c, cursor.wrapping_add(8));
        }
    }
    m.write32(dev + k.slot, shader);
    if k.vertex {
        let b = m.read8(dev + 0x2a3a);
        m.write8(dev + 0x2a3a, b & 0x7f);
    }
    let d = m.read64(dev + 0x10);
    m.write64(dev + 0x10, d | k.dirty);
    if let (Some(blk), Some((copies, masked))) = (blk, lists) {
        let f = m.read64(dev + k.mask);
        let clear = m.read64(blk);
        m.write64(dev + k.mask, f & !clear);
        if m.read64(blk + 8) != 0 {
            let g = m.read64(dev + 0x18);
            m.write64(dev + 0x18, g | 2);
        }
        let mut buf = Vec::new();
        for &(to, from, n) in &copies {
            buf.resize(n as usize, 0);
            m.read(from, &mut buf);
            m.write(to, &buf);
            // the copy routine keeps its destination (r3, the 64-bit sum) under its caller's frame
            let off = to.wrapping_sub(dev).wrapping_sub(0x400) as u64;
            m.write64(frame.wrapping_sub(8), c.gpr[3].wrapping_add(0x400 + off));
        }
        for &(to, pairs, n) in &masked {
            for j in 0..n {
                let a = to.wrapping_add(4 * j);
                let (and, or) = (m.read32(pairs + 8 * j), m.read32(pairs + 8 * j + 4));
                let v = m.read32(a);
                m.write32(a, v & and | or);
            }
        }
    }
    Some(())
}

fn block(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64, k: &Kind, game: crate::rec::FuncFn) -> Result<u32, Stop> {
    let lr = c.lr as u32 & !3;
    match crate::hle_commit::mode() {
        Some("1") => {
            if set(c, m, k).is_none() {
                STATS[1].fetch_add(1, Relaxed);
                return game(c, m, pc, b);
            }
            STATS[0].fetch_add(1, Relaxed);
            *b -= 1;
            Ok(lr)
        }
        Some("check") => check(c, m, pc, b, k, game),
        _ => game(c, m, pc, b),
    }
}

/// The places a set can change: the device's first 0x12000 bytes (its state, the 0x400.. constants
/// a 16-bit offset reaches, the cursor), the stack under the caller's frame, the old shader's
/// fence word and the packet's 8 bytes.
fn regions(m: &mut Memory, c: &Cpu, k: &Kind) -> Vec<(u32, u32)> {
    let dev = c.gpr[3] as u32;
    let old = m.read32(dev + k.slot);
    let mut r = vec![(dev, 0x12000), ((c.gpr[1] as u32).wrapping_sub(0x90), 0x90), (m.read32(dev + 0x335c), 8)];
    if old != 0 {
        r.push((old, 16));
    }
    r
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

/// The game's set, then the native one from the same memory and registers; regions and the
/// callee-saved registers compared; the game's result kept.
fn check(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64, k: &Kind, game: crate::rec::FuncFn) -> Result<u32, Stop> {
    let rs = regions(m, c, k);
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
    let after = c.clone();
    restore(m, &rs, &before);
    let mut nc = entry;
    let native = set(&mut nc, m, k);
    let mine = snapshot(m, &rs);
    let n = CHECK[0].fetch_add(1, Relaxed) + 1;
    let regs_same = (14..32).all(|i| nc.gpr[i] == after.gpr[i]) && nc.gpr[1] == after.gpr[1];
    if native.is_none() {
        CHECK[2].fetch_add(1, Relaxed);
        restore(m, &rs, &got);
    } else if mine != got || !regs_same {
        if CHECK[1].fetch_add(1, Relaxed) < 8 {
            let at = rs.iter().zip(mine.iter().zip(&got)).find_map(|(&(a, _), (x, y))| x.iter().zip(y).position(|(p, q)| p != q).map(|i| a + i as u32));
            eprintln!("LMA_HLE_COMMIT check: {} shader set from {lr:#010x}: first differing byte {at:x?}, registers {}", if k.vertex { "vertex" } else { "pixel" }, if regs_same { "same" } else { "differ" });
        }
        restore(m, &rs, &got);
    }
    if n.is_power_of_two() || n % 200_000 == 0 {
        eprintln!("LMA_HLE_COMMIT check: {n} shader sets compared, {} differ, {} not compared", CHECK[1].load(Relaxed), CHECK[2].load(Relaxed));
    }
    *c = after;
    r
}

pub fn pixel_block(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64) -> Result<u32, Stop> {
    let game = *GAMES[0].get().expect("installed with the block");
    if pc != SET_PIXEL_SHADER {
        return game(c, m, pc, b);
    }
    block(c, m, pc, b, &PIXEL, game)
}

pub fn vertex_block(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64) -> Result<u32, Stop> {
    let game = *GAMES[1].get().expect("installed with the block");
    if pc != SET_VERTEX_SHADER {
        return game(c, m, pc, b);
    }
    block(c, m, pc, b, &VERTEX, game)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pixel shader with a patch block: the old one retired by packet, the new one stored, the
    /// mask cleared, one copied run and one masked pair; the stack words as the game leaves them.
    #[test]
    fn pixel_set_retires_the_old_and_applies_the_patch() {
        let mut m = crate::mem::Memory::new();
        let (dev, old, sh, sp, cur) = (0x4050_0000u32, 0x4060_0000u32, 0x4070_0000u32, 0x4080_1000u32, 0x4090_0000u32);
        m.write32(dev + 0x3080, old);
        m.write32(old, 0x10);
        m.write32(dev + 0x2a20, 0x30);
        m.write32(dev + 0x335c, cur);
        m.write32(dev + 0x3360, cur + 0x100);
        m.write64(dev + 8, 0xFF);
        m.write32(sp - 0x80 + 0x50, 0xC000_0000); // the stack word's top bits
        let blk = sh + 0x28 + 0x40;
        m.write32(sh + 0x28 + 0x14, 0x40);
        m.write64(blk, 0x0F);
        m.write64(blk + 8, 1);
        let p = blk + 0x20;
        // list 1: one entry, then its end; list 2: 2 words at +0x10; its end; list 3: one pair at +0x20
        let words: [u32; 10] = [0x0000_0001, 0, 0x0000_0000, 0x0010_0002, 0xAAAA_AAAA, 0xBBBB_BBBB, 0x0000_0000, 0x0020_0002, 0xFFFF_0000, 0x0000_1234];
        for (i, w) in words.iter().enumerate() {
            m.write32(p + 4 * i as u32, *w);
        }
        m.write32(blk + 0x18, 4 * words.len() as u32);
        m.write32(dev + 0x400 + 0x20, 0x5678_9ABC);
        let mut c = Cpu::default();
        c.gpr[3] = dev as u64;
        c.gpr[4] = sh as u64;
        c.gpr[1] = sp as u64;
        c.gpr[28] = 0x28;
        c.lr = 0x8222_DA88;
        assert_eq!(set(&mut c, &mut m, &PIXEL), Some(()));
        assert_eq!(m.read32(dev + 0x3080), sh);
        assert_eq!(m.read64(dev + 0x10), 1 << 52 | 1 << 49);
        assert_eq!(m.read64(dev + 8), 0xF0);
        assert_eq!(m.read64(dev + 0x18), 2);
        let w = 0x8000_0000 | old >> 2;
        assert_eq!(m.read64(cur), (w as u64) << 32 | 0xFFFF_FFFF, "top bit from the stack word, bit 30 cleared");
        assert_eq!(m.read32(dev + 0x335c), cur + 8);
        assert_eq!((m.read32(dev + 0x410), m.read32(dev + 0x414)), (0xAAAA_AAAA, 0xBBBB_BBBB));
        assert_eq!(m.read32(dev + 0x420), 0x5678_1234);
        assert_eq!((m.read64(sp - 0x28), m.read32(sp - 8), m.read32(sp - 0x80)), (0x28, 0x8222_DA88, sp));
        assert_eq!(m.read64(sp - 0x88), (dev + 0x410) as u64, "the copy's destination");
    }

    /// The list walk's ends: an empty block, list 1 running to the length (no copies), a copy
    /// ending exactly at the length (no masked runs), and a length past 4 KB declined.
    #[test]
    fn plan_stops_at_the_length_and_declines_long_lists() {
        let mut m = crate::mem::Memory::new();
        let (dev, blk) = (0x4050_0000u32, 0x4070_0000u32);
        assert_eq!(plan(&mut m, dev, blk), Some((vec![], vec![])), "length 0");
        // list 1: two entries, no terminator, length 16
        m.write32(blk + 0x18, 16);
        m.write32(blk + 0x20, 0x0000_0001);
        m.write32(blk + 0x28, 0x0000_0001);
        assert_eq!(plan(&mut m, dev, blk), Some((vec![], vec![])));
        // list 1's end, then one copy of a word ending at the length
        m.write32(blk + 0x18, 12);
        m.write32(blk + 0x20, 0);
        m.write32(blk + 0x24, 0x0008_0001);
        assert_eq!(plan(&mut m, dev, blk), Some((vec![(dev + 0x408, blk + 0x28, 4)], vec![])));
        m.write32(blk + 0x18, 0x1001);
        assert_eq!(plan(&mut m, dev, blk), None);
    }

    /// Their callers call them directly: the recompiled parts must go through the table.
    #[test]
    fn both_sets_go_through_the_table() {
        for a in [SET_PIXEL_SHADER, SET_VERTEX_SHADER] {
            assert!(guest::hooks::ADDRESSES.contains(&a), "{a:#x} is not in guest::hooks::ADDRESSES");
        }
    }

    /// The fence word set: the old shader takes it, no packet; an odd masked count declines.
    #[test]
    fn fence_retires_without_a_packet_and_odd_counts_decline() {
        let mut m = crate::mem::Memory::new();
        let (dev, old, sh, sp) = (0x4050_0000u32, 0x4060_0000u32, 0x4070_0000u32, 0x4080_1000u32);
        m.write32(dev + 0x3084, old);
        m.write32(dev + 0x2a1c, 77);
        m.write32(dev + 0x335c, 0x4090_0000);
        m.write8(dev + 0x2a3a, 0xFF);
        let mut c = Cpu::default();
        c.gpr[3] = dev as u64;
        c.gpr[4] = sh as u64;
        c.gpr[1] = sp as u64;
        assert_eq!(set(&mut c, &mut m, &VERTEX), Some(()));
        assert_eq!((m.read32(old + 8), m.read32(dev + 0x335c)), (77, 0x4090_0000));
        assert_eq!((m.read8(dev + 0x2a3a), m.read64(dev + 0x10)), (0x7F, 1 << 51));
        // an odd masked count: nothing written
        let blk = sh + 0x368 + 0x20;
        m.write32(sh + 0x368 + 0x14, 0x20);
        m.write32(blk + 0x20, 0); // list 1 ends
        m.write32(blk + 0x24, 0); // list 2 ends
        m.write32(blk + 0x28, 0x0000_0003);
        m.write32(blk + 0x18, 0x20);
        m.write32(dev + 0x3084, 0);
        assert_eq!(set(&mut c, &mut m, &VERTEX), None);
        assert_eq!(m.read32(dev + 0x3084), 0);
    }
}
