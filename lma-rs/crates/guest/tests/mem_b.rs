//! The accessors the recompiled code uses (`read32_b` and friends, with the base from `base_ptr`
//! read once per block) against the plain ones: the same bytes, big-endian, at aligned and
//! unaligned addresses, across a 64 KB page, through the 0xC0000000 alias and at the end of the
//! directly mapped range (0xE0000000), where the fast path hands over to the plain one. Plus the
//! reservation stores' compare-exchange (`cas32`/`cas64`) and `cstr`.

use guest::mem::Memory;

/// Addresses the parts reach: plain, unaligned, a 64 KB page crossing, the physical alias, the
/// last bytes below 0xE0000000 (8 fit at ..F8; at ..FC a doubleword runs past the fast range).
const ADDRS: [u32; 9] = [0x4000_0000, 0x4000_0001, 0x4000_FFFE, 0x8200_0003, 0xA000_0020, 0xC000_0040, 0xDFFF_FFF8, 0xDFFF_FFFC, 0x7FFF_FFFD];

fn bytes(m: &mut Memory, a: u32, n: u32) -> Vec<u8> {
    (0..n).map(|i| m.read8(a.wrapping_add(i))).collect()
}

#[test]
fn b_writes_read_back_through_the_plain_accessors_big_endian() {
    let mut m = Memory::new();
    let b = m.base_ptr();
    for (k, &a) in ADDRS.iter().enumerate() {
        let k = k as u64;
        let v = 0x0102_0304_0506_0708u64.wrapping_mul(k + 1);
        m.write64_b(b, a, v);
        assert_eq!(m.read64(a), v, "{a:#x}: write64_b / read64");
        assert_eq!(bytes(&mut m, a, 8), v.to_be_bytes(), "{a:#x}: big-endian bytes");
        m.write32_b(b, a, v as u32 ^ 0xFFFF);
        assert_eq!(m.read32(a), v as u32 ^ 0xFFFF, "{a:#x}: write32_b / read32");
        m.write16_b(b, a, 0xBEEF);
        assert_eq!(m.read16(a), 0xBEEF, "{a:#x}: write16_b / read16");
        m.write8_b(b, a, 0x5A);
        assert_eq!(m.read8(a), 0x5A, "{a:#x}: write8_b / read8");
    }
}

#[test]
fn plain_writes_read_back_through_the_b_accessors() {
    let mut m = Memory::new();
    let b = m.base_ptr();
    for (k, &a) in ADDRS.iter().enumerate() {
        let v = 0xF0E1_D2C3_B4A5_9687u64.rotate_left(k as u32 * 8);
        m.write64(a, v);
        assert_eq!(m.read64_b(b, a), v, "{a:#x}: read64_b");
        assert_eq!(m.read32_b(b, a), (v >> 32) as u32, "{a:#x}: read32_b sees the high word first");
        assert_eq!(m.read16_b(b, a), (v >> 48) as u16, "{a:#x}: read16_b");
        assert_eq!(m.read8_b(b, a), (v >> 56) as u8, "{a:#x}: read8_b");
    }
}

/// 0xC0000000.. is an alias of physical memory (0xA0000000.. here, as `mem_pages` shows): a store
/// through either address is seen through the other, on the fast path too.
#[test]
fn the_physical_alias_is_one_memory_on_the_fast_path() {
    let mut m = Memory::new();
    let b = m.base_ptr();
    m.write32_b(b, 0xC000_0100, 0x1234_5678);
    assert_eq!(m.read32_b(b, 0xA000_0100), 0x1234_5678);
    assert_eq!(m.read32(0xA000_0100), 0x1234_5678);
    m.write32_b(b, 0xA000_0200, 0x9ABC_DEF0);
    assert_eq!(m.read32_b(b, 0xC000_0200), 0x9ABC_DEF0);
}

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android", windows))]
#[test]
fn the_flat_mapping_has_a_base() {
    assert!(!Memory::new().base_ptr().is_null());
}

#[test]
fn cas_stores_only_over_the_expected_value() {
    let mut m = Memory::new();
    for a in [0x4000_1000u32, 0x4000_1002] {
        // aligned: the host compare-exchange; misaligned: read, compare and write
        m.write32(a, 7);
        assert!(!m.cas32(a, 8, 9), "{a:#x}: a different value fails");
        assert_eq!(m.read32(a), 7, "{a:#x}: and stores nothing");
        assert!(m.cas32(a, 7, 0x1122_3344), "{a:#x}: the expected value succeeds");
        assert_eq!(bytes(&mut m, a, 4), [0x11, 0x22, 0x33, 0x44], "{a:#x}: big-endian as the guest sees it");
    }
    for a in [0x4000_2000u32, 0x4000_2004] {
        m.write64(a, 0xAAAA_0000_0000_0001);
        assert!(!m.cas64(a, 1, 2), "{a:#x}: compares all 64 bits");
        assert!(m.cas64(a, 0xAAAA_0000_0000_0001, 0x0102_0304_0506_0708), "{a:#x}");
        assert_eq!(m.read64(a), 0x0102_0304_0506_0708, "{a:#x}");
        assert_eq!(m.read8(a), 1, "{a:#x}: big-endian");
    }
}

#[test]
fn cstr_stops_at_the_nul_or_the_limit() {
    let mut m = Memory::new();
    for (i, &c) in b"default.xex\0tail".iter().enumerate() {
        m.write8(0x4000_3000 + i as u32, c);
    }
    assert_eq!(m.cstr(0x4000_3000, 64), "default.xex");
    assert_eq!(m.cstr(0x4000_3000, 7), "default", "at most max bytes");
    assert_eq!(m.cstr(0x4000_300C, 4), "tail");
    assert_eq!(m.cstr(0x4000_4000, 8), "", "zeroed memory is the empty string");
}
