//! The CRT's strncpy 0x82526180 natively (#171: the effect code copies parameter and technique
//! names with it, ~1% of the match thread's host time byte by byte through guest memory).
//!
//! `strncpy(dst r3, src r4, n r5)`: up to `n` bytes copied, stopping after the first NUL; the rest
//! of the `n` filled with zeros; r3 (dst) returned. The game's loop leaves only volatile registers
//! changed (r9..r11, ctr, cr0, cr6), which no caller reads.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use guest::cpu::{Cpu, Stop};
use guest::mem::Memory;

pub const STRNCPY: u32 = 0x8252_6180;

pub static GAME: std::sync::OnceLock<crate::rec::FuncFn> = std::sync::OnceLock::new();
/// LMA_HLE_COMMIT=check: [compared, differ].
pub static CHECK: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// strncpy as the game's loop does it.
pub fn strncpy(m: &mut Memory, dst: u32, src: u32, n: u32) {
    let mut i = 0u32;
    while i < n {
        let b = m.read8(src.wrapping_add(i));
        m.write8(dst.wrapping_add(i), b);
        i += 1;
        if b == 0 {
            for j in i..n {
                m.write8(dst.wrapping_add(j), 0);
            }
            return;
        }
    }
}

pub fn strncpy_block(c: &mut Cpu, m: &mut Memory, pc: u32, b: &mut i64) -> Result<u32, Stop> {
    let game = *GAME.get().expect("installed with the block");
    let mode = crate::hle_commit::mode();
    let (dst, src, n) = (c.gpr[3] as u32, c.gpr[4] as u32, c.gpr[5] as u32);
    // a huge n is a caller's bug or an unbounded copy: the game's own loop for those
    if pc != STRNCPY || !matches!(mode, Some("1") | Some("check")) || n > 0x10000 {
        return game(c, m, pc, b);
    }
    let lr = c.lr as u32 & !3;
    if mode == Some("check") {
        let mut before = vec![0u8; n as usize];
        m.read(dst, &mut before);
        let res = game(c, m, pc, b);
        if !matches!(res, Ok(next) if next == lr) {
            return res;
        }
        let mut got = vec![0u8; n as usize];
        m.read(dst, &mut got);
        m.write(dst, &before);
        strncpy(m, dst, src, n);
        let mut mine = vec![0u8; n as usize];
        m.read(dst, &mut mine);
        let k = CHECK[0].fetch_add(1, Relaxed) + 1;
        if mine != got && CHECK[1].fetch_add(1, Relaxed) < 8 {
            eprintln!("LMA_HLE_COMMIT check: strncpy of {n} bytes from {lr:#010x} differs");
        }
        m.write(dst, &got);
        if k.is_power_of_two() || k % 1_000_000 == 0 {
            eprintln!("LMA_HLE_COMMIT check: {k} strncpys compared, {} differ", CHECK[1].load(Relaxed));
        }
        return res;
    }
    strncpy(m, dst, src, n);
    *b -= 1;
    Ok(lr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_to_the_nul_then_pads_and_stops_at_n() {
        let mut m = crate::mem::Memory::new();
        let (src, dst) = (0x4050_0000u32, 0x4060_0000u32);
        for (i, b) in b"abc\0zz".iter().enumerate() {
            m.write8(src + i as u32, *b);
        }
        for i in 0..8 {
            m.write8(dst + i, 0xEE);
        }
        strncpy(&mut m, dst, src, 6);
        let got: Vec<u8> = (0..8).map(|i| m.read8(dst + i)).collect();
        assert_eq!(got, b"abc\0\0\0\xEE\xEE", "padded to n with zeros, nothing past n");
        strncpy(&mut m, dst, src, 2);
        assert_eq!((m.read8(dst), m.read8(dst + 1), m.read8(dst + 2)), (b'a', b'b', b'c'), "n reached first: no NUL added");
        strncpy(&mut m, dst + 7, src, 0);
        assert_eq!(m.read8(dst + 7), 0xEE);
    }

    #[test]
    fn strncpy_goes_through_the_table() {
        assert!(guest::hooks::ADDRESSES.contains(&STRNCPY));
    }
}
