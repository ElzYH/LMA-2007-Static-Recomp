//! The D3D effect-state commit, `0x82381f68` (#171): ~10% of the night match's game thread under
//! `LMA_HLE_D3D=2` (26 Oct). Called before each draw with the effect context in r3, it walks the
//! context's dirty words against the effect's parameter tables and, for every dirty parameter,
//! copies float constants into the device's shadow, calls the device's int and bool constant
//! setters, or sets a texture. Two table sets run in turn, each with eight loops (one table each):
//!
//! - loops 0 and 1, float constants: each set bit of `tables[k] & dirty` is a 16-byte record. Its
//!   word 0 indexes the value table (`(w0 >> 15) & 0x1fff8`, the value's pool slot at +4) and word
//!   1 (loop 0) or 2 (loop 1) gives the register (`& 0x3ff`) and the vector count less one
//!   (`(w >> 10) & 3`). The vectors go to `device + (112 + reg) * 16` (loop 0) or
//!   `device + (368 + reg) * 16` (loop 1), and the device's dirty word at +0 or +8 gets the bits
//!   of the 4-register groups they touch (bit 63 = group 0).
//! - loops 2-5: the int and bool constant setters (0x823301b0, 0x82330200, 0x82330100, 0x82330158).
//! - loops 6-7: SetTexture (0x82338d08).
//!
//! This first step is `LMA_HLE_COMMIT=check`: the game's commit runs as before, and the float
//! loops' writes are predicted natively beforehand and compared with what the game wrote.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The commit: `commit(effect context)`.
pub const D3D_COMMIT: u32 = 0x8238_1F68;
/// The second table set is the shared one at `*SHARED_TABLES` when both of these words are
/// nonzero: the context's +0x2b8 and the global at `SHARED_ON`.
const SHARED_TABLES: u32 = 0x827B_35F4;
const SHARED_ON: u32 = 0x8271_A9B8;

/// One table set's inputs.
#[derive(Clone, Copy)]
struct Set {
    /// the 64-bit dirty words ANDed with the tables, and how many
    dirty: u32,
    words: u32,
    /// eight mask arrays (pointers) at +0..+0x1c, records at +0x40 / +0x44
    tables: u32,
    records: u32,
    /// the value table (entries of 8 bytes, the pool slot at +4) and the vector pool
    values: u32,
    pool: u32,
    /// the int constants' count-table (16-byte entries; the table set's +0x50)
    ints: u32,
}

/// What the float loops write: vectors (address, 16 bytes) in order, and the device dirty words'
/// bits (address, bits ORed in).
#[derive(Debug, Default, PartialEq)]
pub struct FloatWrites {
    pub vectors: Vec<(u32, [u32; 4])>,
    pub dirty: Vec<(u32, u64)>,
}

/// The dirty groups a parameter at `reg` with `extra` more vectors touches (bit 63 = group 0), as
/// the game computes them: `srad` of bit 63 by the group count, then `srd` by the first group. Both
/// take the shift's low 7 bits as PPC does (`srd` by 64-127 gives 0, `srad` all sign bits), so a
/// register at 256 or above gives the game's result instead of Rust's masked or panicking shift.
fn group_mask(reg: u32, extra: u32) -> u64 {
    let srad = |x: i64, n: u32| if n & 127 >= 64 { x >> 63 } else { x >> (n & 127) };
    let srd = |x: u64, n: u32| if n & 127 >= 64 { 0 } else { x >> (n & 127) };
    let groups = ((reg + extra) >> 2).wrapping_sub(reg >> 2);
    srd(srad(i64::MIN, groups) as u64, reg >> 2)
}

/// The two table sets of the context at `ctx`, as the commit reads them.
fn sets(read32: &mut impl FnMut(u32) -> u32, ctx: u32) -> [Set; 2] {
    let tables = read32(ctx + 0x218);
    let own = Set { dirty: ctx, words: read32(ctx + 0x120), tables, records: read32(tables + 0x40), values: read32(ctx + 0x108), pool: read32(ctx + 0x128), ints: read32(tables + 0x50) };
    let shared = if read32(ctx + 0x2b8) != 0 && read32(SHARED_ON) != 0 { read32(SHARED_TABLES) } else { tables };
    let (values_at, pool_at) = (read32(ctx + 0x10c), read32(ctx + 0x12c));
    let second = Set {
        dirty: read32(ctx + 0x100),
        words: read32(ctx + 0x124),
        tables: shared + 0x20,
        records: read32(shared + 0x44),
        values: read32(values_at),
        pool: read32(pool_at),
        ints: read32(shared + 0x50),
    };
    [own, second]
}

/// The float loops' writes for the context at `ctx` (device at `ctx+0x2bc`), in the commit's order.
pub fn float_writes(read32: &mut impl FnMut(u32) -> u32, read64: &mut impl FnMut(u32) -> u64, ctx: u32) -> FloatWrites {
    let device = read32(ctx + 0x2bc);
    let mut out = FloatWrites::default();
    for set in sets(read32, ctx) {
        for (k, (word_at, base, dirty_at)) in [(4u32, 112u32, 0u32), (8, 368, 8)].into_iter().enumerate() {
            let mask_table = read32(set.tables + 4 * k as u32);
            for i in 0..set.words.min(64) {
                let mut bits = read64(set.dirty + 8 * i) & read64(mask_table + 8 * i);
                let records = set.records + 0x400 * i;
                while bits != 0 {
                    let bit = bits.leading_zeros();
                    bits &= !(1u64 << (63 - bit));
                    let rec = records + 16 * bit;
                    let entry = set.values + ((read32(rec) >> 15) & 0x1fff8);
                    let src = set.pool + ((read32(entry + 4) & 0xffff) << 4);
                    let w = read32(rec + word_at);
                    let (reg, extra) = (w & 0x3ff, (w >> 10) & 3);
                    for v in 0..=extra {
                        let at = src + 16 * v;
                        out.vectors.push((device + (base + reg + v) * 16, [read32(at), read32(at + 4), read32(at + 8), read32(at + 12)]));
                    }
                    let mask = group_mask(reg, extra);
                    out.dirty.push((device + dirty_at, mask));
                }
            }
        }
    }
    out
}

/// LMA_HLE_COMMIT=1: the float loops natively on guest memory (as `float_writes` predicts them),
/// then the dirty bits that only the float tables use are cleared, so the game's commit, which
/// runs next, finds no float work and does the rest (preamble, int and bool constants, textures,
/// the final clear). False (nothing done) when the context has preamble parameters (+0x2b4 bits
/// 4/5): their setters run before the loops in the game, so the order would change.
pub fn apply(m: &mut guest::mem::Memory, ctx: u32) -> bool {
    if m.read32(ctx + 0x2b4) & 0x30 != 0 {
        return false;
    }
    let device = m.read32(ctx + 0x2bc);
    let sets = sets(&mut |a| m.read32(a), ctx);
    // the two float loops write apart (+0x700 / +0x1700, dirty words +0 / +8) and only read the
    // pool, so a word's bits for both are done together; a clean word costs one read. Vectors are
    // copied as raw 16-byte lines through the inlined fast path (`read_n`/`write_n`; the slow
    // `Memory::read`/`write` measured slower than four read32/write32)
    for set in sets {
        let tables: [u32; 8] = std::array::from_fn(|k| m.read32(set.tables + 4 * k as u32));
        for i in 0..set.words.min(64) {
            let dirty = m.read64(set.dirty + 8 * i);
            if dirty == 0 {
                continue;
            }
            let floats = [m.read64(tables[0] + 8 * i), m.read64(tables[1] + 8 * i)];
            if dirty & (floats[0] | floats[1]) == 0 {
                continue;
            }
            let records = set.records + 0x400 * i;
            for (k, (word_at, base, dirty_at)) in [(4u32, 112u32, 0u32), (8, 368, 8)].into_iter().enumerate() {
                let mut bits = dirty & floats[k];
                while bits != 0 {
                    let bit = bits.leading_zeros();
                    bits &= !(1u64 << (63 - bit));
                    let rec = records + 16 * bit;
                    let entry = set.values + ((m.read32(rec) >> 15) & 0x1fff8);
                    let src = set.pool + ((m.read32(entry + 4) & 0xffff) << 4);
                    let w = m.read32(rec + word_at);
                    let (reg, extra) = (w & 0x3ff, (w >> 10) & 3);
                    for v in 0..=extra {
                        let x = m.read_n::<16>(src + 16 * v);
                        m.write_n::<16>(device + (base + reg + v) * 16, &x);
                    }
                    let mask = group_mask(reg, extra);
                    let d = m.read64(device + dirty_at);
                    m.write64(device + dirty_at, d | mask);
                }
            }
            let others = (2..8).fold(0u64, |a, k| a | m.read64(tables[k] + 8 * i));
            let float_only = (floats[0] | floats[1]) & !others;
            if dirty & float_only != 0 {
                m.write64(set.dirty + 8 * i, dirty & !float_only);
            }
        }
    }
    true
}

/// The technique select before a draw, `select(effect)` (#171, ~5% of the night match's thread):
/// when the global technique name (`TECHNIQUE_NAME`, a C string) differs from the effect's current
/// technique's (entry `+0x18` of the 12-byte entries at +0x48, count at +0x1c, name pointer first),
/// the game searches the entries by name byte by byte and stores the first match's index at +0x18;
/// then it applies the technique (0x823c16e0) and calls each parameter's setter.
pub const TECHNIQUE_SELECT: u32 = 0x823B_F000;
const TECHNIQUE_NAME: u32 = 0x827B_8D40;

/// Whether the C strings at `a` and `b` are equal, as the game's loop compares them (up to `a`'s
/// terminator, which `b` must have at the same place).
fn c_str_eq(m: &mut guest::mem::Memory, a: u32, b: u32) -> bool {
    for k in 0..256 {
        let (x, y) = (m.read8(a + k), m.read8(b + k));
        if x != y {
            return false;
        }
        if x == 0 {
            return true;
        }
    }
    false
}

/// The index the game's search would store at `effect + 0x18`, when it would search and find one.
pub fn technique_index(m: &mut guest::mem::Memory, effect: u32) -> Option<u32> {
    let count = m.read32(effect + 0x1c);
    if m.read8(TECHNIQUE_NAME) == 0 || m.read32(effect + 8) == 0 || count == 0 {
        return None;
    }
    let current = m.read32(effect + 0x18);
    let current_name = m.read32(effect + 0x48 + 12 * current);
    if c_str_eq(m, TECHNIQUE_NAME, current_name) {
        return None;
    }
    (0..count.min(4096)).find(|&i| {
        let name = m.read32(effect + 0x48 + 12 * i);
        c_str_eq(m, TECHNIQUE_NAME, name)
    })
}

/// LMA_HLE_COMMIT=check for the technique select: [compared, differ, not compared].
pub static TECH_CHECK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static TECH_GAME: std::sync::OnceLock<crate::rec::FuncFn> = std::sync::OnceLock::new();

/// The technique select as a block-table entry: the search natively, then the game's function,
/// whose first compare then matches and skips its own search.
pub fn technique_block_for(game: crate::rec::FuncFn) -> crate::rec::FuncFn {
    let _ = TECH_GAME.set(game);
    technique_block
}

fn technique_block(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, pc: u32, b: &mut i64) -> Result<u32, guest::cpu::Stop> {
    let game = TECH_GAME.get().expect("installed through technique_block_for");
    if pc != TECHNIQUE_SELECT {
        return game(c, m, pc, b);
    }
    // `predict` checks only the commit's float writes: the select stays the game's
    if mode() == Some("predict") {
        return game(c, m, pc, b);
    }
    let effect = c.gpr[3] as u32;
    if loop_count_on() {
        SELECTS.fetch_add(1, Relaxed);
    }
    let found = technique_index(m, effect);
    if mode() == Some("check") {
        let lr = c.lr as u32 & !3;
        let want = found.unwrap_or_else(|| m.read32(effect + 0x18));
        // the select calls the technique's apply and every parameter setter, which outlast a slice
        // more often than not: the check runs it to its return, then charges what it used
        let (budget, big) = (*b, i64::MAX / 4);
        *b = big;
        let r = game(c, m, pc, b);
        *b = budget - (big - *b);
        if !matches!(r, Ok(next) if next == lr) {
            TECH_CHECK[2].fetch_add(1, Relaxed);
            return r;
        }
        let n = TECH_CHECK[0].fetch_add(1, Relaxed) + 1;
        let got = m.read32(effect + 0x18);
        if got != want && TECH_CHECK[1].fetch_add(1, Relaxed) < 8 {
            eprintln!("LMA_HLE_COMMIT check: technique select from {lr:#010x}: native {want}, game {got}");
        }
        if n % 5000 == 0 {
            eprintln!("LMA_HLE_COMMIT check: {n} technique selects compared, {} differ, {} not compared", TECH_CHECK[1].load(Relaxed), TECH_CHECK[2].load(Relaxed));
        }
        return r;
    }
    if let Some(i) = found {
        m.write32(effect + 0x18, i);
    }
    if mode() == Some("1") && select_loop_on() {
        let r = setter_loop(c, m, b, effect);
        if hle_log() {
            let k = LOOP_COUNT[0].load(Relaxed) + LOOP_COUNT[2].load(Relaxed) + LOOP_COUNT[3].load(Relaxed);
            if k % 50_000 == 0 {
                eprintln!("LMA_HLE_LOG: {} setter loops finished natively ({} guest setters called); left to the game: {} the apply has work, {} stopped in a guest setter", LOOP_COUNT[0].load(Relaxed), LOOP_COUNT[1].load(Relaxed), LOOP_COUNT[2].load(Relaxed), LOOP_COUNT[3].load(Relaxed));
            }
        }
        if let Some(r) = r {
            return r;
        }
    }
    game(c, m, pc, b)
}

/// The device's current effect: the select's apply (0x823c16e0) does nothing when it is already
/// `*(effect + 0x14)`, and otherwise calls 0x823307b8 and stores it.
const CURRENT_EFFECT: u32 = 0x827B_9514;
/// The instruction after the setter loop's `bctrl` (0x823bf134), the return address it gives each
/// setter.
const SETTER_RETURN: u32 = 0x823B_F138;
/// The setter loop's thunks whose native set never calls guest code (`PARAM_ENTRIES` indices):
/// matrix, the two vector thunks, float, int, the transform setters.
const LOOP_NATIVE: [usize; 18] = [1, 3, 4, 6, 8, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24];
/// The native setter loop's [selects finished natively, guest setters it called, left to the game
/// (the apply has work), handed to the game's loop (a guest setter's slice stopped)].
pub static LOOP_COUNT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// LMA_HLE_LOOP_COUNT=1: every setter the select's loop calls, by target, natively or not (with the
/// loop off too: the game's loop counted at its `bctrl` through the table), printed at exit.
static LOOP_SETTERS: std::sync::Mutex<Option<std::collections::HashMap<u32, u64>>> = std::sync::Mutex::new(None);
static SELECTS: AtomicU64 = AtomicU64::new(0);

/// LMA_HLE_LOG, read once (the select checks it on every call).
fn hle_log() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LMA_HLE_LOG").is_some())
}

fn loop_count_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LMA_HLE_LOOP_COUNT").is_some())
}

fn count_setter(f: u32) {
    *LOOP_SETTERS.lock().unwrap().get_or_insert_with(Default::default).entry(f).or_default() += 1;
}

/// The LMA_HLE_LOOP_COUNT report: selects, setters per select by target (most first).
pub fn loop_count_report() {
    if !loop_count_on() {
        return;
    }
    let n = SELECTS.load(Relaxed).max(1);
    let mut v: Vec<(u32, u64)> = LOOP_SETTERS.lock().unwrap().clone().unwrap_or_default().into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let total: u64 = v.iter().map(|x| x.1).sum();
    eprintln!("LMA_HLE_LOOP_COUNT: {n} selects, {:.4} setters per select", total as f64 / n as f64);
    for (f, k) in v {
        eprintln!("LMA_HLE_LOOP_COUNT:   {f:#010x} {:.4} per select", k as f64 / n as f64);
    }
}

/// LMA_HLE_SELECT_LOOP=0 leaves the select's setter loop to the game (on by default with the commit).
fn select_loop_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LMA_HLE_SELECT_LOOP").map_or(true, |v| v != "0"))
}

/// The select after its search, natively (#171): with the apply a no-op (the effect is current),
/// `for i in 0..*(effect + 0xc0)`: the setter `*(effect + 0x22c + 4i)`, when there is one, called
/// as `(*(effect + 8), *(effect + 0x2a4 + 4i), *(effect + 0x1b4 + 4i))`, in the select's frame
/// (rebuilt as its prologue leaves it: the setters' save-area writes land where the game's do).
/// The native setters run in place; any other is called through the table with the state the
/// game's loop has at its `bctrl` (r26-r31, the frame, lr = the loop's return), so when its slice
/// stops, the select returns that pc and the game's own loop finishes from 0x823bf138. None
/// (nothing done) when the apply has work.
fn setter_loop(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, b: &mut i64, effect: u32) -> Option<Result<u32, guest::cpu::Stop>> {
    if m.read32(CURRENT_EFFECT) != m.read32(effect + 0x14) {
        LOOP_COUNT[2].fetch_add(1, Relaxed);
        return None;
    }
    let ready = |k: usize| PARAM_GAMES[k].get().is_some();
    let (lr, sp) = (c.lr as u32 & !3, c.gpr[1] as u32);
    let saved: [u64; 6] = std::array::from_fn(|k| c.gpr[26 + k]);
    // the prologue: savegprlr_26 (r26-r31 at -0x38.., lr at -8), then stwu r1, -0x90(r1)
    for (k, &v) in saved.iter().enumerate() {
        m.write64(sp - 0x38 + 8 * k as u32, v);
    }
    m.write32(sp - 8, lr);
    m.write32(sp - 0x90, sp);
    c.gpr[1] = (sp - 0x90) as u64;
    let ctx = m.read32(effect + 8);
    let mut i = 0;
    while i < m.read32(effect + 0xc0) {
        let f = m.read32(effect + 0x22c + 4 * i);
        if f != 0 {
            (c.gpr[3], c.gpr[4], c.gpr[5], c.ctr) = (ctx as u64, m.read32(effect + 0x2a4 + 4 * i) as u64, m.read32(effect + 0x1b4 + 4 * i) as u64, f as u64);
            c.lr = SETTER_RETURN as u64;
            if loop_count_on() {
                count_setter(f);
            }
            match LOOP_NATIVE.into_iter().find(|&k| PARAM_ENTRIES[k] == f && ready(k)) {
                Some(k) => {
                    let r = PARAM_BLOCKS[k](c, m, f, b);
                    debug_assert!(matches!(r, Ok(SETTER_RETURN)), "a loop-native set returned {r:x?}");
                }
                None => {
                    // the game's loop registers at its bctrl (callee-saved: the setter keeps them)
                    (c.gpr[26], c.gpr[27], c.gpr[28]) = (ctx as u64, 0xf0, i as u64);
                    (c.gpr[29], c.gpr[30], c.gpr[31]) = ((effect + 0x22c + 4 * i) as u64, (effect + 0x1b4 + 4 * i) as u64, effect as u64);
                    LOOP_COUNT[1].fetch_add(1, Relaxed);
                    let r = guest::rec::call(c, m, f, b);
                    if !matches!(r, Ok(SETTER_RETURN)) || *b <= 0 {
                        // stopped inside the setter (or the slice is spent): the game's loop goes on from here
                        LOOP_COUNT[3].fetch_add(1, Relaxed);
                        return Some(r);
                    }
                }
            }
        }
        i += 1;
    }
    for (k, &v) in saved.iter().enumerate() {
        c.gpr[26 + k] = v;
    }
    (c.gpr[1], c.lr) = (sp as u64, lr as u64);
    LOOP_COUNT[0].fetch_add(1, Relaxed);
    *b -= 1;
    Some(Ok(lr))
}

/// The effect's set-parameter (#171; a leaf, 3.9% of the night match's thread under the native
/// commit): `set(ctx r3, handle r4, src r5)` writes one parameter's value into its pool slot and
/// marks it dirty for the commit (`full`), from the same table set the commit reads (handle bit 0:
/// the context's own or the shared set; bits 18-31: the value entry, as the commit's records).
/// The setter loop's thunk 0x82323950 calls it with `(r3, r5, *(r4 + 4))`.
pub const SET_PARAM: u32 = 0x8232_33A0;
pub const SET_PARAM_THUNK: u32 = 0x8232_3950;
/// The one-vector set `set_vector(ctx r3, handle r4, src r5)`: one row of the parameter's `cols`
/// floats into its slot's first vector, the same dirty bit; it also leaves `src` in the caller's
/// parameter save area (r1 + 36). The setter loop reaches it through two thunks that swap r4/r5.
pub const SET_VECTOR: u32 = 0x823B_E618;
pub const SET_VECTOR_THUNKS: [u32; 2] = [0x823B_FEB0, 0x823B_FEC0];
/// The one-float and one-int sets: `set_float(ctx r3, handle r4, f1)` stores f1 as single precision
/// in the slot's first word; `set_int(ctx, handle, value r5)` stores the value converted to float
/// (`vcfsx`, through the caller's save area r1 + 36, where it stays). Thunks: 0x823bfea0 (`f1 =
/// *(float *)r4`, swap) and 0x823bfed0 (`r5 = *(int *)r4`, swap).
pub const SET_FLOAT: u32 = 0x823B_E448;
pub const SET_FLOAT_THUNK: u32 = 0x823B_FEA0;
pub const SET_INT: u32 = 0x823B_E4D8;
pub const SET_INT_THUNK: u32 = 0x823B_FED0;
/// The texture parameter's setter `set_texture(ctx r3, texture r4, handle r5)` (10.8% of the setter
/// loop's calls): the raw one-word set 0x823b0480 (the word unconverted) of the texture's previous
/// binding (+0x24 context, +0x28 handle) to 0 when another context held it, then of (ctx, handle)
/// to its fetch header (+0x18, or +0x20), the binding recorded, and last the sampler cache
/// 0x823b0020(texture, +0x2c), whose return is the setter's. Without a texture (*0x827b5c5c not -1:
/// the cache's slot 0 instead of `texture`, or none) nothing happens.
pub const SET_TEXTURE_PARAM: u32 = 0x823B_FEE0;
/// The raw one-word set `set_raw(ctx r3, handle r4, word r5)` (a leaf; the texture setter's, and
/// called directly from elsewhere).
pub const SET_RAW: u32 = 0x823B_0480;
/// The sets that recompiled code calls directly (`bl`), listed in `guest::hooks::ADDRESSES` so those
/// calls go through the table to the native block (the thunks are only reached by `bctrl`).
pub const DIRECT_SETS: [u32; 9] = [SET_PARAM, SET_VECTOR, SET_FLOAT, SET_INT, SET_TEXTURE_PARAM, SET_RAW, SAMPLER_CACHE, MATRIX_MULTIPLY, SET_MATRIX_ARRAY];
/// The sampler cache `bind(texture r3, sampler r4)`: when the sampler is enabled (bit s of
/// *0x827b5c5c), the texture's sampler states (LOD bias +0x94, +0x98, MAG +0xa0, MIN +0x9c, +0xc8,
/// +0xcc) through the game's cached setters, the three render states (+0xa4/+0xa8/+0xac) for
/// sampler 3 or one with no texture in the next slot, then SetTexture(sampler, header +0x18 or
/// +0x20) unless the slot already holds it, the slot (0x827b5c0c[s]) recorded. Without a texture:
/// the last bound slot below s's render states, SetTexture(s, 0). A texture marked for upload
/// (+0x6c) is the game's (0x823af020 builds it).
pub const SAMPLER_CACHE: u32 = 0x823B_0020;
const SAMPLER_ON: u32 = 0x827B_5C5C;
const DEVICE_PTR: u32 = 0x827B_5B0C;
/// The cached setters' tables (one word a sampler, or one word): LOD bias (floats), +0x98, MAG,
/// MIN, +0xc8, +0xcc; and the three render states.
const CACHE_LOD: u32 = 0x827B_722C;
const CACHE_98: u32 = 0x827B_718C;
const CACHE_MAG: u32 = 0x827B_716C;
const CACHE_MIN: u32 = 0x827B_717C;
const CACHE_C8: u32 = 0x827B_719C;
const CACHE_CC: u32 = 0x827B_71AC;
const CACHE_RS: [u32; 3] = [0x827B_70AC, 0x827B_70B0, 0x827B_7124];
/// The LOD bias scale (32.0) the device setter multiplies by.
const LOD_SCALE: u32 = 0x8201_8544;
const TEXTURE_OVERRIDE_ON: u32 = 0x827B_5C5C;
const TEXTURE_SLOTS: u32 = 0x827B_5C0C;
/// The select masks (16 bytes each; one picks the rows, all ones the transposed columns) and the
/// dirty byte's bit masks (8 bytes), in the game's data.
const PARAM_MASKS: u32 = 0x8202_96E0;
const PARAM_BITS: u32 = 0x8202_CC08;

/// The 16 bytes of the aligned line holding `a`.
fn line(m: &mut guest::mem::Memory, a: u32) -> u128 {
    u128::from_be_bytes(m.read_n::<16>(a & !15))
}

/// One row as the game loads it: `lvlx(p) | lvrx(p + len) << (16 - len) bytes`, so the `len` bytes
/// at `p`, then what `lvlx` read past them up to `p`'s line end (the select masks them off).
fn param_row(m: &mut guest::mem::Memory, p: u32, len: u32) -> u128 {
    let lvlx = line(m, p) << (8 * (p & 15));
    let e = p.wrapping_add(len);
    let n = e & 15;
    let lvrx = if n == 0 { 0 } else { line(m, e) >> (8 * (16 - n)) };
    lvlx | lvrx.checked_shl(8 * (16 - len)).unwrap_or(0)
}

/// `set(ctx, handle, src)` natively: up to four rows of `cols` floats from `src` (missing rows
/// repeat: offsets 0, rows > 1, (rows - 1) & 2, rows - 1 rows on), transposed, each of the slot's
/// four vectors the row or the column as the parameter's mask selects; then the dirty bit
/// `(handle >> 1) & 0x1ffff` of the set's dirty bytes.
pub fn set_param(m: &mut guest::mem::Memory, ctx: u32, handle: u32, src: u32) {
    let own = handle & 1 == 0;
    let values = if own { m.read32(ctx + 0x108) } else { let a = m.read32(ctx + 0x10c); m.read32(a) };
    let pool = if own { m.read32(ctx + 0x128) } else { let a = m.read32(ctx + 0x12c); m.read32(a) };
    let dirty = if own { ctx } else { m.read32(ctx + 0x100) };
    let entry = values + ((handle >> 15) & 0x1fff8);
    let (w0, w1) = (m.read32(entry), m.read32(entry + 4));
    let (last, cols) = ((w0 >> 7) & 3, ((w0 >> 9) & 3) + 1);
    let len = 4 * cols;
    let rows = [0, (last != 0) as u32, last & 2, last].map(|k| param_row(m, src.wrapping_add(len * k), len));
    let word = |v: u128, i: usize| (v >> (96 - 32 * i)) as u32;
    let cols_v: [u128; 4] = std::array::from_fn(|j| (0..4).fold(0u128, |v, i| v << 32 | word(rows[i], j) as u128));
    let mask = line(m, PARAM_MASKS + (((((w0 >> 4) & 7) + 1) * 4) & !15));
    let slot = pool + ((w1 << 4) & 0xffff0);
    for k in 0..4 {
        let v = (rows[k] & !mask) | (cols_v[k] & mask);
        for i in 0..4 {
            m.write32(slot + 16 * k as u32 + 4 * i as u32, word(v, i));
        }
    }
    let bit = (handle >> 1) & 0x1ffff;
    let at = dirty + (bit >> 3);
    let b = m.read8(PARAM_BITS + (bit & 7)) | m.read8(at);
    m.write8(at, b);
}

/// The set's slot (its first word) and dirty byte for `handle`: (slot, dirty byte address).
fn param_slot(m: &mut guest::mem::Memory, ctx: u32, handle: u32) -> (u32, u32) {
    let own = handle & 1 == 0;
    let values = if own { m.read32(ctx + 0x108) } else { let a = m.read32(ctx + 0x10c); m.read32(a) };
    let pool = if own { m.read32(ctx + 0x128) } else { let a = m.read32(ctx + 0x12c); m.read32(a) };
    let dirty = if own { ctx } else { m.read32(ctx + 0x100) };
    let entry = values + ((handle >> 15) & 0x1fff8);
    (pool + ((m.read32(entry + 4) << 4) & 0xffff0), dirty + (((handle >> 1) & 0x1ffff) >> 3))
}

/// The one-word sets (`SET_FLOAT`, `SET_INT`): `word` into the slot's first word, the dirty bit.
pub fn set_word(m: &mut guest::mem::Memory, ctx: u32, handle: u32, word: u32) {
    let (slot, at) = param_slot(m, ctx, handle);
    m.write32(slot, word);
    let b = m.read8(PARAM_BITS + ((handle >> 1) & 7)) | m.read8(at);
    m.write8(at, b);
}

/// `set_vector(ctx, handle, src)` natively (see `SET_VECTOR`).
pub fn set_vector(m: &mut guest::mem::Memory, ctx: u32, handle: u32, src: u32) {
    let own = handle & 1 == 0;
    let values = if own { m.read32(ctx + 0x108) } else { let a = m.read32(ctx + 0x10c); m.read32(a) };
    let pool = if own { m.read32(ctx + 0x128) } else { let a = m.read32(ctx + 0x12c); m.read32(a) };
    let dirty = if own { ctx } else { m.read32(ctx + 0x100) };
    let entry = values + ((handle >> 15) & 0x1fff8);
    let (w0, w1) = (m.read32(entry), m.read32(entry + 4));
    let v = param_row(m, src, 4 * (((w0 >> 9) & 3) + 1));
    let slot = pool + ((w1 << 4) & 0xffff0);
    for i in 0..4 {
        m.write32(slot + 4 * i, (v >> (96 - 32 * i)) as u32);
    }
    let bit = (handle >> 1) & 0x1ffff;
    let at = dirty + (bit >> 3);
    let b = m.read8(PARAM_BITS + (bit & 7)) | m.read8(at);
    m.write8(at, b);
}

/// LMA_HLE_COMMIT=check for the set-parameter: [compared, differ].
pub static PARAM_CHECK: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The parameter sets that differ only in a vector's lanes past its `cols` (stack contents).
pub static PARAM_LANES: AtomicU64 = AtomicU64::new(0);

/// The value entry of `handle`'s parameter (its `w0`, `w1`).
fn param_entry(m: &mut guest::mem::Memory, ctx: u32, handle: u32) -> u32 {
    let values = if handle & 1 == 0 { m.read32(ctx + 0x108) } else { let a = m.read32(ctx + 0x10c); m.read32(a) };
    values + ((handle >> 15) & 0x1fff8)
}
/// The entries the native sets replace (the sets and their thunks), each with the game's block.
/// The setter loop's transform setters (from the semantic table 0x823bff78 fills), `(ctx r3, _,
/// handle r5)`, over the transform block `*TRANSFORMS` (the getter 0x823b4798): 0x823bf730 sets the
/// matrix at block + 0x110; 0x823bf6d8 and 0x823bf680 set the product `multiply(block + 0x110,
/// block + 0x50 / + 0xd0)`, made by the game's 4x4 multiply 0x823b1120 (a straight-line leaf) into
/// their frame at +0x50; 0x823bf780 copies the vector at block + 0x160 to its frame at +0x50
/// (0x823b47a8) and sets it as a vector.
pub const TRANSFORM_SET: u32 = 0x823B_F730;
pub const TRANSFORM_PRODUCT_SET: u32 = 0x823B_F6D8;
pub const TRANSFORM_PRODUCT_SET_2: u32 = 0x823B_F680;
pub const TRANSFORM_VECTOR_SET: u32 = 0x823B_F780;
/// The setter loop's object word thunk `(ctx r3, src r4, handle r5)`: `obj = *(src + 4)`, then the
/// raw word set of `*(obj + 0x20)` when `*(obj + 0x68) & 0x1000`, else of `*(obj + 0x18)` (0x823c04e8).
pub const OBJECT_WORD_SET: u32 = 0x8232_3390;
/// The light count setter `(ctx r3, _, handle r5)`: the entries `i < *LIGHT_COUNT` of `*LIGHT_LIST`
/// that are set and whose first word is 1, at most 3, as an int set (when the handle is set), from
/// its frame (savegprlr_28, stwu -0x80).
pub const LIGHT_COUNT_SET: u32 = 0x823B_F920;
const LIGHT_COUNT: u32 = 0x827B_706C;
const LIGHT_LIST: u32 = 0x827B_707C;
/// The setter loop's structured-parameter thunk `(ctx r3, src r4, handle r5)`: the value stream at
/// `*(src + 4)` into the parameter (`desc_set`; the game's 0x8238a798).
pub const DESC_SET_THUNK: u32 = 0x8232_3940;
/// Colour and fog setters `(ctx r3, _, handle r5)` over the scene block `SCENE` (0x827b7098), each
/// a vector set from its frame: 0x823bfce8 the colour word at +0x58 as (r, g, b, a) bytes times
/// `BYTE_SCALE`, 0x823bfe10 the one at +0x70 as (r, g, b) (its fourth lane is what the frame holds),
/// 0x823bfd98 the fog `(+0x60, +0x64, FOG_K / (+0x64 - +0x60), +0x68)`.
pub const COLOUR_SET: u32 = 0x823B_FCE8;
pub const COLOUR3_SET: u32 = 0x823B_FE10;
pub const FOG_SET: u32 = 0x823B_FD98;
const SCENE: u32 = 0x827B_7098;
const BYTE_SCALE: u32 = 0x8202_9864;
const FOG_K: u32 = 0x8200_0A20;
/// The scene's unsigned word at +0x54 as an unsigned int set (a thunk to 0x823be578), and the light
/// setters over the active lights (at most 3: `LIGHT_LIST` entries set whose first word is 1),
/// each a 3-vector array set (0x823be6f0) from its frame when the handle is set: 0x823bf9a8 the
/// lights' directions (+0x20) negated, at +0x60; 0x823bfbb0 their colour words (+0x30) as
/// (r, g, b, a) bytes times `BYTE_SCALE`, at +0x70.
pub const SCENE_UINT_SET: u32 = 0x823B_FDF8;
pub const LIGHT_DIR_SET: u32 = 0x823B_F9A8;
pub const LIGHT_COLOUR_SET: u32 = 0x823B_FBB0;
const TRANSFORMS: u32 = 0x827B_6C10;
pub const MATRIX_MULTIPLY: u32 = 0x823B_1120;
/// The game's multiply (its recompiled function): the check's reference and the fallback.
pub static MATRIX_MULTIPLY_GAME: std::sync::OnceLock<crate::rec::FuncFn> = std::sync::OnceLock::new();
/// The order in which the game's multiply adds each element's four terms `a[i][k] * b[k][j]` (its
/// scheduling: the first a single multiply, the rest `fmadds` onto it, each rounded to single).
const MATMUL_ORDER: [[u32; 4]; 16] = [[1, 0, 2, 3], [1, 0, 2, 3], [1, 0, 2, 3], [1, 0, 2, 3], [1, 0, 2, 3], [1, 0, 2, 3], [1, 0, 2, 3], [1, 0, 2, 3], [1, 0, 2, 3], [1, 0, 2, 3], [2, 1, 3, 0], [1, 0, 2, 3], [1, 0, 2, 3], [3, 2, 0, 1], [1, 0, 2, 3], [1, 0, 2, 3]];

/// `multiply(out r3, a r4, b r5)` (0x823b1120) natively: the 4x4 product `a * b` (row-major floats)
/// as the game computes it (doubles, a fused multiply-add per term, rounded to single after each,
/// in `MATMUL_ORDER`), into the same stack temporaries below r1 and then `out` (which may be `a` or
/// `b`); also its save of f14-f31 and lr below r1, as `savefpr_14` leaves them.
pub fn matrix_multiply(c: &guest::cpu::Cpu, m: &mut guest::mem::Memory, out: u32, a: u32, b: u32) {
    // five bulk accesses (the fast path) instead of ~80 word ones: the bytes are the same
    let floats = |raw: [u8; 64]| -> [f64; 16] { std::array::from_fn(|i| f32::from_be_bytes(raw[4 * i..4 * i + 4].try_into().unwrap()) as f64) };
    let av = floats(m.read_n::<64>(a));
    let bv = floats(m.read_n::<64>(b));
    let sp = c.gpr[1] as u32;
    m.write32(sp - 8, c.lr as u32);
    let mut save = [0u8; 144];
    for n in 14..32usize {
        save[8 * (n - 14)..8 * (n - 13)].copy_from_slice(&c.fpr[n].to_bits().to_be_bytes());
    }
    m.write_n::<144>(sp - 0x98, &save);
    let mut r = [0u8; 64];
    for e in 0..16 {
        let (i, j) = (e / 4, e % 4);
        let o = MATMUL_ORDER[e];
        let mut v = (av[4 * i + o[0] as usize] * bv[4 * o[0] as usize + j]) as f32 as f64;
        for &k in &o[1..] {
            v = av[4 * i + k as usize].mul_add(bv[4 * k as usize + j], v) as f32 as f64;
        }
        r[4 * e..4 * e + 4].copy_from_slice(&(v as f32).to_be_bytes());
    }
    m.write_n::<64>(sp - 0xd0, &r);
    m.write_n::<64>(out, &r);
}

/// LMA_HLE_COMMIT=check for the multiply: [compared, differ].
pub static MATMUL_CHECK: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The multiply as a block-table entry (it is in `guest::hooks::ADDRESSES`, so its direct callers
/// come here too); `check` runs the game's and compares the 16 words of `out`.
pub fn matrix_multiply_block(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, pc: u32, b: &mut i64) -> Result<u32, guest::cpu::Stop> {
    let game = *MATRIX_MULTIPLY_GAME.get().expect("installed with the block");
    if pc != MATRIX_MULTIPLY || mode() == Some("predict") {
        return game(c, m, pc, b);
    }
    let (out, a, bb, lr) = (c.gpr[3] as u32, c.gpr[4] as u32, c.gpr[5] as u32, c.lr as u32 & !3);
    if mode() == Some("check") {
        let before: Vec<u32> = (0..16).map(|i| m.read32(out + 4 * i)).collect();
        let (av, bv): (Vec<u32>, Vec<u32>) = ((0..16).map(|i| m.read32(a + 4 * i)).collect(), (0..16).map(|i| m.read32(bb + 4 * i)).collect());
        let (budget, big) = (*b, i64::MAX / 4);
        *b = big;
        let r = game(c, m, pc, b);
        *b = budget - (big - *b);
        if !matches!(r, Ok(next) if next == lr) {
            return r;
        }
        let got: Vec<u32> = (0..16).map(|i| m.read32(out + 4 * i)).collect();
        // the native one from the inputs as they were (out may alias a or b)
        for i in 0..16 {
            m.write32(out + 4 * i, before[i as usize]);
            m.write32(a + 4 * i, av[i as usize]);
            m.write32(bb + 4 * i, bv[i as usize]);
        }
        matrix_multiply(c, m, out, a, bb);
        let native: Vec<u32> = (0..16).map(|i| m.read32(out + 4 * i)).collect();
        let n = MATMUL_CHECK[0].fetch_add(1, Relaxed) + 1;
        if native != got && MATMUL_CHECK[1].fetch_add(1, Relaxed) < 8 {
            eprintln!("LMA_HLE_COMMIT check: multiply from {lr:#010x}: native {native:x?}, game {got:x?}");
        }
        if n % 200_000 == 0 {
            eprintln!("LMA_HLE_COMMIT check: {n} matrix multiplies compared, {} differ", MATMUL_CHECK[1].load(Relaxed));
        }
        return r;
    }
    matrix_multiply(c, m, out, a, bb);
    *b -= 1;
    Ok(lr)
}

pub const PARAM_ENTRIES: [u32; 25] = [SET_PARAM, SET_PARAM_THUNK, SET_VECTOR, SET_VECTOR_THUNKS[0], SET_VECTOR_THUNKS[1], SET_FLOAT, SET_FLOAT_THUNK, SET_INT, SET_INT_THUNK, SET_TEXTURE_PARAM, SET_RAW, SAMPLER_CACHE, TRANSFORM_SET, TRANSFORM_PRODUCT_SET, TRANSFORM_PRODUCT_SET_2, TRANSFORM_VECTOR_SET, OBJECT_WORD_SET, LIGHT_COUNT_SET, COLOUR_SET, COLOUR3_SET, FOG_SET, SCENE_UINT_SET, LIGHT_DIR_SET, LIGHT_COLOUR_SET, DESC_SET_THUNK];
static PARAM_GAMES: [std::sync::OnceLock<crate::rec::FuncFn>; 25] = [const { std::sync::OnceLock::new() }; 25];

pub fn param_block_for(addr: u32, game: crate::rec::FuncFn) -> crate::rec::FuncFn {
    let k = PARAM_ENTRIES.iter().position(|&a| a == addr).expect("one of PARAM_ENTRIES");
    let _ = PARAM_GAMES[k].set(game);
    PARAM_BLOCKS[k]
}

const PARAM_BLOCKS: [crate::rec::FuncFn; 25] = [param_block::<0>, param_block::<1>, param_block::<2>, param_block::<3>, param_block::<4>, param_block::<5>, param_block::<6>, param_block::<7>, param_block::<8>, param_block::<9>, param_block::<10>, param_block::<11>, param_block::<12>, param_block::<13>, param_block::<14>, param_block::<15>, param_block::<16>, param_block::<17>, param_block::<18>, param_block::<19>, param_block::<20>, param_block::<21>, param_block::<22>, param_block::<23>, param_block::<24>];

/// The slot and dirty byte a `set` writes: (slot address, its 64 bytes, dirty byte address, value).
fn param_writes(m: &mut guest::mem::Memory, ctx: u32, handle: u32) -> (u32, [u32; 16], u32, u8) {
    let own = handle & 1 == 0;
    let values = if own { m.read32(ctx + 0x108) } else { let a = m.read32(ctx + 0x10c); m.read32(a) };
    let pool = if own { m.read32(ctx + 0x128) } else { let a = m.read32(ctx + 0x12c); m.read32(a) };
    let dirty = if own { ctx } else { m.read32(ctx + 0x100) };
    let slot = pool + ((m.read32(values + ((handle >> 15) & 0x1fff8) + 4) << 4) & 0xffff0);
    let at = dirty + (((handle >> 1) & 0x1ffff) >> 3);
    (slot, std::array::from_fn(|i| m.read32(slot + 4 * i as u32)), at, m.read8(at))
}

/// The texture setter's own writes (before the sampler cache) in order, `(address, value, is a
/// byte)`, with `(texture, its +0x2c)` for the cache call; None when it returns early. Pure: the
/// second set's dirty byte includes the first's when they share it.
/// A texture set's writes (address, value, byte?), at most 6: on the stack (a Vec's free per set
/// was 1% of the match thread's host time).
#[derive(Default)]
struct Writes {
    w: [(u32, u32, bool); 6],
    n: usize,
}

impl Writes {
    fn push(&mut self, x: (u32, u32, bool)) {
        self.w[self.n] = x;
        self.n += 1;
    }
    fn as_slice(&self) -> &[(u32, u32, bool)] {
        &self.w[..self.n]
    }
}

fn texture_param_writes(m: &mut guest::mem::Memory, ctx: u32, texture: u32, handle: u32) -> Option<(Writes, u32, u32)> {
    if texture == 0 {
        return None;
    }
    let texture = if m.read32(TEXTURE_OVERRIDE_ON) != u32::MAX { m.read32(TEXTURE_SLOTS) } else { texture };
    if texture == 0 {
        return None;
    }
    let mut w = Writes::default();
    let raw = |m: &mut guest::mem::Memory, w: &mut Writes, ctx: u32, handle: u32, word: u32| {
        let (slot, at) = param_slot(m, ctx, handle);
        let now = w.as_slice().iter().rev().find(|x| x.2 && x.0 == at).map_or_else(|| m.read8(at), |x| x.1 as u8);
        w.push((slot, word, false));
        w.push((at, (m.read8(PARAM_BITS + ((handle >> 1) & 7)) | now) as u32, true));
    };
    let (old_ctx, old_handle) = (m.read32(texture + 0x24), m.read32(texture + 0x28));
    if old_ctx != 0 && old_ctx != ctx {
        raw(m, &mut w, old_ctx, old_handle, 0);
    }
    let header = match m.read32(texture + 0x18) { 0 => m.read32(texture + 0x20), h => h };
    raw(m, &mut w, ctx, handle, header);
    w.push((texture + 0x24, ctx, false));
    w.push((texture + 0x28, handle, false));
    Some((w, texture, m.read32(texture + 0x2c)))
}

fn apply_writes(m: &mut guest::mem::Memory, w: &[(u32, u32, bool)]) {
    for &(a, v, byte) in w {
        if byte { m.write8(a, v as u8) } else { m.write32(a, v) }
    }
}

/// LMA_HLE_COMMIT=check for the texture setter: [compared, differ].
pub static TEXPARAM_CHECK: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn texture_param(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, b: &mut i64, game: crate::rec::FuncFn, ctx: u32, texture: u32, handle: u32) -> Result<u32, guest::cpu::Stop> {
    let lr = c.lr as u32 & !3;
    if mode() == Some("check") {
        // predict (nothing written), run the game's setter, compare what it left at those places
        let want = texture_param_writes(m, ctx, texture, handle);
        let (budget, big) = (*b, i64::MAX / 4);
        *b = big;
        let r = game(c, m, SET_TEXTURE_PARAM, b);
        *b = budget - (big - *b);
        if !matches!(r, Ok(next) if next == lr) {
            return r;
        }
        let mut last = std::collections::HashMap::new();
        for &(a, v, byte) in want.as_ref().map(|w| w.0.as_slice()).unwrap_or(&[]) {
            last.insert(a, (v, byte));
        }
        let bad = last.iter().filter(|(&a, &(v, byte))| if byte { m.read8(a) as u32 != v } else { m.read32(a) != v }).count();
        let n = TEXPARAM_CHECK[0].fetch_add(1, Relaxed) + 1;
        if bad > 0 && TEXPARAM_CHECK[1].fetch_add(1, Relaxed) < 8 {
            eprintln!("LMA_HLE_COMMIT check: texture setter from {lr:#010x}: {bad} of {} places differ", last.len());
        }
        if n % 50_000 == 0 {
            eprintln!("LMA_HLE_COMMIT check: {n} texture sets compared, {} differ", TEXPARAM_CHECK[1].load(Relaxed));
        }
        return r;
    }
    let Some((w, texture, slot)) = texture_param_writes(m, ctx, texture, handle) else {
        *b -= 1;
        return Ok(lr);
    };
    apply_writes(m, w.as_slice());
    // the sampler cache last, as the setter's tail: its return (or where its slice stopped) is ours
    c.gpr[3] = texture as u64;
    c.gpr[4] = slot as u64;
    *b -= 1;
    guest::rec::call(c, m, SAMPLER_CACHE, b)
}

/// One sampler's fetch-word field at device + 0x400 + 24 s + `word`, its dirty bit.
fn sampler_field(m: &mut guest::mem::Memory, dev: u32, s: u32, word: u32, mask: u32, v: u32) {
    let a = dev + 0x400 + 24 * s + word;
    let w = m.read32(a);
    m.write32(a, w & !mask | v & mask);
    let sh = (s + 20) & 0x7f;
    let bit = if sh < 64 { (1u64 << 63) >> sh } else { 0 };
    let d = m.read64(dev + 0x10);
    m.write64(dev + 0x10, d | bit);
}

/// The three render-state setters (0x8233b008, 0x8233b098, 0x8233af78): a field of +0x2d38, and when
/// +0x2d3c bit 31 is set the word (expanded unless bit 30) into +0x28b8, +0x28d8..+0x28e0, dirty
/// +0x10 |= 0x407.
fn render_state(m: &mut guest::mem::Memory, dev: u32, k: usize, v: u32) {
    let (shift, mask) = [(0, 0x1f), (8, 0x1f00), (5, 0xe0)][k];
    let w = m.read32(dev + 0x2d38) & !mask | (v << shift) & mask;
    m.write32(dev + 0x2d38, w);
    let flags = m.read32(dev + 0x2d3c);
    if flags & 0x8000_0000 == 0 {
        return;
    }
    let x = if flags & 0x4000_0000 == 0 { (w & 0x1010 | (w & 0xefef) << 4) << 12 | w & 0xffff } else { w };
    for a in [0x28b8, 0x28d8, 0x28dc, 0x28e0] {
        m.write32(dev + a, x);
    }
    let d = m.read64(dev + 0x10);
    m.write64(dev + 0x10, d | 0x407);
}

fn render_states(m: &mut guest::mem::Memory, dev: u32, from: u32) {
    for k in 0..3 {
        let v = m.read32(from + 0xa4 + 4 * k as u32);
        m.write32(CACHE_RS[k], v);
        render_state(m, dev, k, v);
    }
}

/// The sampler cache natively up to its SetTexture: `Some((sampler, header, mask))` to call it
/// with, None when it returns before; Err(()) when it is the game's (a texture to upload).
fn sampler_cache_native(m: &mut guest::mem::Memory, texture: u32, s: u32) -> Result<Option<(u32, u32, u64)>, ()> {
    let on = m.read32(SAMPLER_ON);
    if (1u32.checked_shl(s).unwrap_or(0)) & on == 0 {
        return Ok(None);
    }
    let dev = m.read32(DEVICE_PTR);
    let sh = (s + 20) & 0x7f;
    let mask = if sh < 64 { (1u64 << 63) >> sh } else { 0 };
    if texture == 0 {
        if m.read32(TEXTURE_SLOTS + 4 * s) == 0 {
            return Ok(None);
        }
        // the first empty slot (up to 8): the one below it, when that is below s, gives the states
        let mut n = 0;
        if m.read32(TEXTURE_SLOTS) != 0 {
            loop {
                if n >= 8 {
                    break;
                }
                n += 1;
                if m.read32(TEXTURE_SLOTS + 4 * n) == 0 {
                    break;
                }
            }
        }
        if n < s && n != 0 {
            let t = m.read32(TEXTURE_SLOTS + 4 * (n - 1));
            render_states(m, dev, t);
        }
        return Ok(Some((s, 0, mask)));
    }
    if m.read32(texture + 0x6c) != 0 {
        return Err(());
    }
    m.write32(texture + 0x2c, s);
    // LOD bias: a changed float (NaN always) through the device setter
    // as the game: lfs into f1, stfs to the stack, lfs again (host conversions both ways)
    let lod = ((f32::from_bits(m.read32(texture + 0x94)) as f64) as f32).to_bits();
    if f32::from_bits(m.read32(CACHE_LOD + 4 * s)) as f64 != f32::from_bits(lod) as f64 {
        let scaled = f32::from_bits(lod) * f32::from_bits(m.read32(LOD_SCALE));
        let i = if scaled.is_nan() { i64::MIN } else { scaled as i64 } as u32;
        sampler_field(m, dev, s, 0x10, 0x003f_f000, i << 12);
        m.write32(CACHE_LOD + 4 * s, lod);
    }
    let v98 = m.read32(texture + 0x98);
    sampler_field(m, dev, s, 0x0c, 0x0180_0000, (v98 & 3) << 23);
    m.write32(CACHE_98 + 4 * s, v98);
    let mag = m.read32(texture + 0xa0);
    crate::hooks::set_filter(false, m, dev, s, mag);
    m.write32(CACHE_MAG + 4 * s, mag);
    let min = m.read32(texture + 0x9c);
    crate::hooks::set_filter(true, m, dev, s, min);
    m.write32(CACHE_MIN + 4 * s, min);
    let vc8 = m.read32(texture + 0xc8);
    sampler_field(m, dev, s, 0, 0x1c00, (vc8 & 7) << 10);
    m.write32(CACHE_C8 + 4 * s, vc8);
    let vcc = m.read32(texture + 0xcc);
    sampler_field(m, dev, s, 0, 0xe000, (vcc & 7) << 13);
    m.write32(CACHE_CC + 4 * s, vcc);
    if s == 3 || m.read32(TEXTURE_SLOTS + 4 + 4 * s) == 0 {
        render_states(m, dev, texture);
    }
    if m.read32(TEXTURE_SLOTS + 4 * s) == texture {
        return Ok(None);
    }
    let header = match m.read32(texture + 0x18) { 0 => m.read32(texture + 0x20), h => h };
    Ok(Some((s, header, mask)))
}

/// Every word the sampler cache (and its SetTexture) may write for `(texture, s)`.
fn sampler_cache_words(m: &mut guest::mem::Memory, texture: u32, s: u32) -> Vec<u32> {
    let dev = m.read32(DEVICE_PTR);
    let f = dev + 0x400 + 24 * s;
    let slot = dev + (0xbfc + s) * 4;
    let mut a: Vec<u32> = (0..6).map(|k| f + 4 * k).collect();
    a.extend([dev + 0x10, dev + 0x14, dev + 0x2d38, dev + 0x28b8, dev + 0x28d8, dev + 0x28dc, dev + 0x28e0, slot]);
    a.extend([CACHE_LOD, CACHE_98, CACHE_MAG, CACHE_MIN, CACHE_C8, CACHE_CC].map(|t| t + 4 * s));
    a.extend(CACHE_RS);
    a.push(TEXTURE_SLOTS + 4 * s);
    if texture != 0 {
        a.push(texture + 0x2c);
    }
    let old = m.read32(slot);
    if old != 0 {
        a.push(old + 8);
    }
    a
}

/// LMA_HLE_COMMIT=check for the sampler cache: [compared, differ, not compared].
pub static SAMPLER_CHECK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The whole sampler cache natively when its SetTexture is too: Ok(true) done, Ok(false) declined
/// before writing anything; Err((s, header, mask)) when everything but SetTexture is done.
fn sampler_cache_run(m: &mut guest::mem::Memory, texture: u32, s: u32) -> Result<bool, (u32, u32, u64)> {
    match sampler_cache_native(m, texture, s) {
        Err(()) => Ok(false),
        Ok(None) => Ok(true),
        Ok(Some((s, header, mask))) => {
            let dev = m.read32(DEVICE_PTR);
            m.write32(TEXTURE_SLOTS + 4 * s, texture);
            if crate::hooks::set_texture(m, dev, s, header, mask) { Ok(true) } else { Err((s, header, mask)) }
        }
    }
}

pub fn sampler_block(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, pc: u32, b: &mut i64, game: crate::rec::FuncFn) -> Result<u32, guest::cpu::Stop> {
    let (texture, s) = (c.gpr[3] as u32, c.gpr[4] as u32);
    let lr = c.lr as u32 & !3;
    if mode() == Some("check") {
        let addrs = sampler_cache_words(m, texture, s);
        let before: Vec<u32> = addrs.iter().map(|&a| m.read32(a)).collect();
        let done = sampler_cache_run(m, texture, s);
        let native: Vec<u32> = addrs.iter().map(|&a| m.read32(a)).collect();
        for (&a, &v) in addrs.iter().zip(&before) {
            m.write32(a, v);
        }
        let (budget, big) = (*b, i64::MAX / 4);
        *b = big;
        let r = game(c, m, pc, b);
        *b = budget - (big - *b);
        if done != Ok(true) || !matches!(r, Ok(next) if next == lr) {
            let k = SAMPLER_CHECK[2].fetch_add(1, Relaxed) + 1;
            if k % 50_000 == 0 || k == 1 {
                let why = match done { Ok(true) => "the game's run stopped", Ok(false) => "no bind", Err(_) => "left to the game" };
                eprintln!("LMA_HLE_COMMIT check: {k} sampler binds not compared (last: {why}), {} compared", SAMPLER_CHECK[0].load(Relaxed));
            }
            return r;
        }
        let got: Vec<u32> = addrs.iter().map(|&a| m.read32(a)).collect();
        let n = SAMPLER_CHECK[0].fetch_add(1, Relaxed) + 1;
        if got != native && SAMPLER_CHECK[1].fetch_add(1, Relaxed) < 8 {
            let first = addrs.iter().zip(got.iter().zip(&native)).find(|(_, (g, n))| g != n).map(|(a, (g, n))| (*a, *g, *n));
            eprintln!("LMA_HLE_COMMIT check: sampler cache (texture {texture:#x}, sampler {s}) from {lr:#010x}: first difference (address, game, native) {first:x?}");
        }
        if n % 50_000 == 0 {
            eprintln!("LMA_HLE_COMMIT check: {n} sampler binds compared, {} differ, {} not compared", SAMPLER_CHECK[1].load(Relaxed), SAMPLER_CHECK[2].load(Relaxed));
        }
        return r;
    }
    match sampler_cache_run(m, texture, s) {
        Ok(true) => {
            *b -= 1;
            Ok(lr)
        }
        Ok(false) => game(c, m, pc, b),
        Err((s, header, mask)) => {
            // SetTexture left to the game (a replaced texture under a zero fence): its call as our tail
            c.gpr[3] = m.read32(DEVICE_PTR) as u64;
            c.gpr[4] = s as u64;
            c.gpr[5] = header as u64;
            c.gpr[6] = mask;
            *b -= 1;
            guest::rec::call(c, m, crate::hooks::D3D_SET_TEXTURE, b)
        }
    }
}

/// What a native set writes: a matrix (`set_param`), a vector, or one word (a float's bits, or an
/// int converted as `vcfsx` does).
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Matrix,
    Vector,
    Float,
    Int,
    /// an unsigned int (`vcfux`, 0x823be578)
    Uint,
    /// `count` vectors (0x823be6f0; 0 = the parameter's own element count)
    VectorArray(u32),
    /// a structured parameter from a value stream (0x8238a798 -> 0x8238a3e8)
    Desc,
    /// `count` matrices (0x823d1930; 0 = the parameter's own element count)
    MatrixArray(u32),
}

/// What a set of `kind` can write, `(address, a byte)`: the slot's 16 words and the dirty byte, or
/// for a vector array each element's slot vector and dirty byte.
fn set_spots(m: &mut guest::mem::Memory, kind: Kind, ctx: u32, handle: u32) -> Vec<(u32, bool)> {
    if let Kind::VectorArray(count) = kind {
        let (entry, pool, dirty, n) = array_parts(m, ctx, handle, count);
        let bit0 = (handle >> 1) & 0x1ffff;
        let mut v = Vec::new();
        for k in 0..n {
            let slot = pool + ((m.read32(entry + 8 * (k + 1) + 4) << 4) & 0xffff0);
            v.extend((0..4).map(|i| (slot + 4 * i, false)));
            v.push((dirty + ((bit0 + k) >> 3), true));
        }
        return v;
    }
    if let Kind::MatrixArray(count) = kind {
        let (entry, pool, dirty, n) = array_parts(m, ctx, handle, count);
        let slot0 = pool + ((m.read32(entry + 12) << 4) & 0xffff0);
        let bit0 = (handle >> 1) & 0x1ffff;
        let mut v = Vec::new();
        for k in 0..n {
            v.extend((0..16).map(|i| (slot0 + 64 * k + 4 * i, false)));
            v.push((dirty + ((bit0 + k) >> 3), true));
        }
        return v;
    }
    if kind == Kind::Desc {
        let mut v = Vec::new();
        desc_set(m, ctx, handle, 0, Some(&mut v));
        return v;
    }
    let (slot, _, at, _) = param_writes(m, ctx, handle);
    let mut v: Vec<(u32, bool)> = (0..16).map(|i| (slot + 4 * i, false)).collect();
    v.push((at, true));
    v
}

fn snap(m: &mut guest::mem::Memory, spots: &[(u32, bool)]) -> Vec<u32> {
    spots.iter().map(|&(a, byte)| if byte { m.read8(a) as u32 } else { m.read32(a) }).collect()
}

/// A vector array's value entry (the header; its elements' entries follow, 8 bytes each), pool,
/// dirty bytes and element count (`count`, or the header's own `(w0 >> 2) & 0x3fff` when 0).
fn array_parts(m: &mut guest::mem::Memory, ctx: u32, handle: u32, count: u32) -> (u32, u32, u32, u32) {
    let own = handle & 1 == 0;
    let values = if own { m.read32(ctx + 0x108) } else { let a = m.read32(ctx + 0x10c); m.read32(a) };
    let pool = if own { m.read32(ctx + 0x128) } else { let a = m.read32(ctx + 0x12c); m.read32(a) };
    let dirty = if own { ctx } else { m.read32(ctx + 0x100) };
    let entry = values + ((handle >> 15) & 0x1fff8);
    let n = if count != 0 { count } else { (m.read32(entry) >> 2) & 0x3fff };
    (entry, pool, dirty, n)
}

/// `set_vector_array(ctx, handle, src, count)` natively (0x823be6f0): element k (entry header +
/// 8(k + 1), dirty bit `bit + k`) gets one row of its `cols` floats from `src`, as `set_vector`
/// loads it, and `src` moves on by those `cols` floats.
pub fn set_vector_array(m: &mut guest::mem::Memory, ctx: u32, handle: u32, src: u32, count: u32) {
    let (entry, pool, dirty, n) = array_parts(m, ctx, handle, count);
    let bit0 = (handle >> 1) & 0x1ffff;
    let mut src = src;
    for k in 0..n {
        let (w0, w1) = (m.read32(entry + 8 * (k + 1)), m.read32(entry + 8 * (k + 1) + 4));
        let len = 4 * (((w0 >> 9) & 3) + 1);
        let v = param_row(m, src, len);
        let bit = bit0 + k;
        let at = dirty + (bit >> 3);
        let byte = m.read8(PARAM_BITS + (bit & 7)) | m.read8(at);
        m.write8(at, byte);
        let slot = pool + ((w1 << 4) & 0xffff0);
        for i in 0..4 {
            m.write32(slot + 4 * i, (v >> (96 - 32 * i)) as u32);
        }
        src = src.wrapping_add(len);
    }
}

/// `set(ctx, handle, src)` of a structured parameter (0x8238a798, the recursive 0x8238a3e8) natively:
/// the value entries from the handle's on, walked as the game does, each leaf element taking its
/// rows from the stream `src` (which moves on by rows x cols floats), ints converted (`vcfsx`)
/// when `(w0 & 0xc) == 4`, one dirty bit each from the handle's on. With `spots`, nothing is
/// written: the words and dirty bytes it would write are listed instead (`src` is not read then).
fn desc_set(m: &mut guest::mem::Memory, ctx: u32, handle: u32, src: u32, mut spots: Option<&mut Vec<(u32, bool)>>) {
    let own = handle & 1 == 0;
    let values = if own { m.read32(ctx + 0x108) } else { let a = m.read32(ctx + 0x10c); m.read32(a) };
    let pool = if own { m.read32(ctx + 0x128) } else { let a = m.read32(ctx + 0x12c); m.read32(a) };
    let dirty = if own { ctx } else { m.read32(ctx + 0x100) };
    let entry = values + ((handle >> 15) & 0x1fff8);
    let (mut bit, mut src) = ((handle >> 1) & 0x1ffff, src);
    desc_walk(m, entry, pool, dirty, &mut bit, &mut src, &mut spots, 0);
}

fn desc_walk(m: &mut guest::mem::Memory, entry: u32, pool: u32, dirty: u32, bit: &mut u32, src: &mut u32, spots: &mut Option<&mut Vec<(u32, bool)>>, depth: u32) {
    if depth > 16 {
        return;
    }
    let w = m.read32(entry);
    let (mut e, mut count) = (entry, 1);
    if w & 3 == 2 {
        (e, count) = (entry + 8, (w >> 2) & 0x3fff);
    }
    let we = m.read32(e);
    if we & 3 != 0 {
        // a struct (its members follow it) or an array of them: each member's subtree in turn
        if e == entry {
            (count, e) = ((we >> 2) & 0x3fff, e + 8);
        }
        for _ in 0..count {
            desc_walk(m, e, pool, dirty, bit, src, spots, depth + 1);
            let w2 = m.read32(e);
            e += 8 * if w2 & 3 == 0 { 1 } else { m.read16(e + 6) as u32 };
        }
        return;
    }
    let end = bit.wrapping_add(count);
    while *bit < end {
        let (w0, w1) = (m.read32(e), m.read32(e + 4));
        let (last, cols) = ((w0 >> 7) & 3, ((w0 >> 9) & 3) + 1);
        let len = 4 * cols;
        let slot = pool + ((w1 << 4) & 0xffff0);
        let at = dirty + (*bit >> 3);
        match spots {
            Some(v) => {
                let words = if last == 0 { 4 } else { 16 };
                v.extend((0..words).map(|i| (slot + 4 * i, false)));
                v.push((at, true));
            }
            None => {
                let int = w0 & 0xc == 4;
                let conv = |v: u128| -> u128 {
                    if !int {
                        return v;
                    }
                    (0..4).fold(0u128, |a, i| a << 32 | ((v >> (96 - 32 * i)) as u32 as i32 as f32).to_bits() as u128)
                };
                let word = |v: u128, i: usize| (v >> (96 - 32 * i)) as u32;
                let byte = m.read8(PARAM_BITS + (*bit & 7)) | m.read8(at);
                if last == 0 {
                    let v = conv(param_row(m, *src, len));
                    m.write8(at, byte);
                    for i in 0..4 {
                        m.write32(slot + 4 * i as u32, word(v, i));
                    }
                } else {
                    let rows = [0, (last != 0) as u32, last & 2, last].map(|k| conv(param_row(m, src.wrapping_add(len * k), len)));
                    let cols_v: [u128; 4] = std::array::from_fn(|j| (0..4).fold(0u128, |v, i| v << 32 | word(rows[i], j) as u128));
                    let mask = line(m, PARAM_MASKS + (((((w0 >> 4) & 7) + 1) * 4) & !15));
                    m.write8(at, byte);
                    for k in 0..4 {
                        let v = (rows[k] & !mask) | (cols_v[k] & mask);
                        for i in 0..4 {
                            m.write32(slot + 16 * k as u32 + 4 * i as u32, word(v, i));
                        }
                    }
                }
            }
        }
        *src = src.wrapping_add(len * (last + 1));
        *bit += 1;
        e += 8;
    }
}

/// `set_matrix_array(ctx, handle, src, count)` natively (0x823d1930, bone palettes): the array's
/// first element gives every element's rows, cols and mask; element k is `set_param`'s rows from
/// `src + k * rows * cols floats`, transposed under the mask, into the first element's slot + 64k,
/// with dirty bit `bit + k`.
pub fn set_matrix_array(m: &mut guest::mem::Memory, ctx: u32, handle: u32, src: u32, count: u32) {
    let (entry, pool, dirty, n) = array_parts(m, ctx, handle, count);
    let (w0, w1) = (m.read32(entry + 8), m.read32(entry + 12));
    let (last, cols) = ((w0 >> 7) & 3, ((w0 >> 9) & 3) + 1);
    let len = 4 * cols;
    let mask = line(m, PARAM_MASKS + (((((w0 >> 4) & 7) + 1) * 4) & !15));
    let slot0 = pool + ((w1 << 4) & 0xffff0);
    let bit0 = (handle >> 1) & 0x1ffff;
    let word = |v: u128, i: usize| (v >> (96 - 32 * i)) as u32;
    for k in 0..n {
        let s = src.wrapping_add(k * len * (last + 1));
        let rows = [0, (last != 0) as u32, last & 2, last].map(|r| param_row(m, s.wrapping_add(len * r), len));
        let cols_v: [u128; 4] = std::array::from_fn(|j| (0..4).fold(0u128, |v, i| v << 32 | word(rows[i], j) as u128));
        let bit = bit0 + k;
        let at = dirty + (bit >> 3);
        let byte = m.read8(PARAM_BITS + (bit & 7)) | m.read8(at);
        m.write8(at, byte);
        let slot = slot0 + 64 * k;
        for r in 0..4 {
            let v = (rows[r] & !mask) | (cols_v[r] & mask);
            for i in 0..4 {
                m.write32(slot + 16 * r as u32 + 4 * i as u32, word(v, i));
            }
        }
    }
}

/// The matrix-array set as a block-table entry (in `guest::hooks::ADDRESSES`: its caller, the draw
/// 0x823d16f8, calls it directly).
pub const SET_MATRIX_ARRAY: u32 = 0x823D_1930;
static MATRIX_ARRAY_GAME: std::sync::OnceLock<crate::rec::FuncFn> = std::sync::OnceLock::new();

pub fn matrix_array_block_for(game: crate::rec::FuncFn) -> crate::rec::FuncFn {
    let _ = MATRIX_ARRAY_GAME.set(game);
    matrix_array_block
}

fn matrix_array_block(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, pc: u32, b: &mut i64) -> Result<u32, guest::cpu::Stop> {
    let game = *MATRIX_ARRAY_GAME.get().expect("installed through matrix_array_block_for");
    if pc != SET_MATRIX_ARRAY || mode() == Some("predict") {
        return game(c, m, pc, b);
    }
    let (r3, r4, r5, r6) = (c.gpr[3] as u32, c.gpr[4] as u32, c.gpr[5] as u32, c.gpr[6] as u32);
    native_set(c, m, b, game, pc, Kind::MatrixArray(r6), r3, r4, r5)
}

/// `src`: the source address (matrix, vector), the float's single-precision bits, or the int.
fn native_set(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, b: &mut i64, game: crate::rec::FuncFn, pc: u32, kind: Kind, ctx: u32, handle: u32, src: u32) -> Result<u32, guest::cpu::Stop> {
    let set = |c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory| match kind {
        Kind::Matrix => set_param(m, ctx, handle, src),
        Kind::Vector => {
            set_vector(m, ctx, handle, src);
            m.write32(c.gpr[1] as u32 + 36, src);
        }
        // a float's bits, or the raw set's word: stored as they are
        Kind::Float => set_word(m, ctx, handle, src),
        Kind::Int => {
            set_word(m, ctx, handle, (src as i32 as f32).to_bits());
            m.write32(c.gpr[1] as u32 + 36, src);
        }
        Kind::Uint => {
            set_word(m, ctx, handle, (src as f32).to_bits());
            m.write32(c.gpr[1] as u32 + 36, src);
        }
        Kind::VectorArray(n) => set_vector_array(m, ctx, handle, src, n),
        Kind::Desc => desc_set(m, ctx, handle, src, None),
        Kind::MatrixArray(n) => set_matrix_array(m, ctx, handle, src, n),
    };
    let lr = c.lr as u32 & !3;
    if mode() == Some("check") {
        // the game's own run first (into its slot and byte), then the native one over it from the
        // state before: the slot and byte must come out the same
        let spots = set_spots(m, kind, ctx, handle);
        let before = snap(m, &spots);
        let (budget, big) = (*b, i64::MAX / 4);
        *b = big;
        let r = game(c, m, pc, b);
        *b = budget - (big - *b);
        if !matches!(r, Ok(next) if next == lr) {
            return r;
        }
        let after = snap(m, &spots);
        for (&(a, byte), &v) in spots.iter().zip(&before).rev() {
            if byte { m.write8(a, v as u8) } else { m.write32(a, v) }
        }
        set(c, m);
        let native = snap(m, &spots);
        let n = PARAM_CHECK[0].fetch_add(1, Relaxed) + 1;
        // a vector of fewer than 4 floats: the game loads 16 bytes, so its last lanes are whatever
        // its source (often a stack frame) holds past them; those lanes don't count
        let unused = match kind {
            Kind::Vector => {
                let e = param_entry(m, ctx, handle);
                let cols = ((m.read32(e) >> 9) & 3) + 1;
                (cols as usize..4).collect::<Vec<_>>()
            }
            _ => vec![],
        };
        let differs = (0..native.len()).any(|i| native[i] != after[i] && !unused.contains(&i));
        if !differs && native != after {
            PARAM_LANES.fetch_add(1, Relaxed);
        }
        if differs && PARAM_CHECK[1].fetch_add(1, Relaxed) < 8 {
            eprintln!("LMA_HLE_COMMIT check: set-parameter {handle:#x} ({pc:#x}) from {lr:#010x}: native {native:x?}, game {after:x?}");
        }
        if n % 20_000 == 0 {
            eprintln!("LMA_HLE_COMMIT check: {n} parameter sets compared, {} differ ({} only in a short vector's unused lanes)", PARAM_CHECK[1].load(Relaxed), PARAM_LANES.load(Relaxed));
        }
        return r;
    }
    set(c, m);
    *b -= 1;
    Ok(lr)
}

/// A product setter (`TRANSFORM_PRODUCT_SET`, `_2`): the multiply (natively) of the transform
/// block's +0x110 and +`second` into the frame it builds (savegprlr_28, stwu -0xc0) at +0x50, as
/// called from the setter (lr = `ret`); then the matrix set.
fn product_set(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, b: &mut i64, game: crate::rec::FuncFn, pc: u32, second: u32, ret: u32) -> Result<u32, guest::cpu::Stop> {
    let (r3, r5) = (c.gpr[3] as u32, c.gpr[5] as u32);
    let (sp, lr, t) = (c.gpr[1] as u32, c.lr as u32, m.read32(TRANSFORMS));
    for r in 28..32u32 {
        m.write64(sp - 0x28 + 8 * (r - 28), c.gpr[r as usize]);
    }
    m.write32(sp - 8, lr);
    m.write32(sp - 0xc0, sp);
    let frame = sp - 0xc0;
    // the multiply as the setter calls it: r1 = its frame, lr = the setter's return point
    (c.gpr[1], c.lr) = (frame as u64, ret as u64);
    matrix_multiply(c, m, frame + 0x50, t + 0x110, t + second);
    (c.gpr[1], c.lr) = (sp as u64, lr as u64);
    native_set(c, m, b, game, pc, Kind::Matrix, r3, r5, frame + 0x50)
}

fn param_block<const K: usize>(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, pc: u32, b: &mut i64) -> Result<u32, guest::cpu::Stop> {
    let game = *PARAM_GAMES[K].get().expect("installed through param_block_for");
    if pc != PARAM_ENTRIES[K] || mode() == Some("predict") {
        return game(c, m, pc, b);
    }
    let (r3, r4, r5) = (c.gpr[3] as u32, c.gpr[4] as u32, c.gpr[5] as u32);
    if pc == SET_TEXTURE_PARAM {
        return texture_param(c, m, b, game, r3, r4, r5);
    }
    if pc == SAMPLER_CACHE {
        // needs the native SetTexture (and its MIN/MAG filters): LMA_HLE_SETTEX on
        if crate::hooks::set_texture_mode() != Some("1") {
            return game(c, m, pc, b);
        }
        return sampler_block(c, m, pc, b, game);
    }
    match pc {
        SET_PARAM => native_set(c, m, b, game, pc, Kind::Matrix, r3, r4, r5),
        SET_VECTOR => native_set(c, m, b, game, pc, Kind::Vector, r3, r4, r5),
        SET_FLOAT => native_set(c, m, b, game, pc, Kind::Float, r3, r4, (c.fpr[1] as f32).to_bits()),
        SET_INT => native_set(c, m, b, game, pc, Kind::Int, r3, r4, r5),
        SET_RAW => native_set(c, m, b, game, pc, Kind::Float, r3, r4, r5), // a word as it is
        SET_FLOAT_THUNK => {
            // `r11 = r4; r4 = r5; f1 = lfs(r11)`, then the set
            let f1 = f32::from_bits(m.read32(r4)) as f64;
            if mode() != Some("check") {
                (c.gpr[11], c.gpr[4], c.fpr[1]) = (r4 as u64, r5 as u64, f1);
            }
            native_set(c, m, b, game, pc, Kind::Float, r3, r5, (f1 as f32).to_bits())
        }
        SET_INT_THUNK => {
            // `r11 = r4; r4 = r5; r5 = *r11`, then the set
            let v = m.read32(r4);
            if mode() != Some("check") {
                (c.gpr[11], c.gpr[4], c.gpr[5]) = (r4 as u64, r5 as u64, v as u64);
            }
            native_set(c, m, b, game, pc, Kind::Int, r3, r5, v)
        }
        TRANSFORM_SET => {
            let src = m.read32(TRANSFORMS) + 0x110;
            native_set(c, m, b, game, pc, Kind::Matrix, r3, r5, src)
        }
        TRANSFORM_PRODUCT_SET => product_set(c, m, b, game, pc, 0x50, 0x823B_F714),
        TRANSFORM_PRODUCT_SET_2 => product_set(c, m, b, game, pc, 0xd0, 0x823B_F6BC),
        OBJECT_WORD_SET => {
            let obj = m.read32(r4 + 4);
            let at = if m.read32(obj + 0x68) & 0x1000 != 0 { 0x20 } else { 0x18 };
            let w = m.read32(obj + at);
            if mode() != Some("check") {
                (c.gpr[11], c.gpr[4], c.gpr[5]) = (r4 as u64, r5 as u64, w as u64);
            }
            native_set(c, m, b, game, pc, Kind::Float, r3, r5, w)
        }
        LIGHT_COUNT_SET => {
            let (sp, lr) = (c.gpr[1] as u32, c.lr as u32);
            for r in 28..32u32 {
                m.write64(sp - 0x28 + 8 * (r - 28), c.gpr[r as usize]);
            }
            m.write32(sp - 8, lr);
            m.write32(sp - 0x80, sp);
            let (count, list) = (m.read32(LIGHT_COUNT), m.read32(LIGHT_LIST));
            let n = (0..count).filter(|&i| {
                let e = m.read32(list + 4 * i);
                e != 0 && m.read32(e) == 1
            }).count() as u32;
            if r5 == 0 {
                *b -= 1;
                return Ok(lr & !3);
            }
            c.gpr[1] = (sp - 0x80) as u64;
            let r = native_set(c, m, b, game, pc, Kind::Int, r3, r5, n.min(3));
            c.gpr[1] = sp as u64;
            r
        }
        DESC_SET_THUNK => {
            let src = m.read32(r4 + 4);
            if mode() != Some("check") {
                (c.gpr[11], c.gpr[4], c.gpr[5]) = (r4 as u64, r5 as u64, src as u64);
            }
            native_set(c, m, b, game, pc, Kind::Desc, r3, r5, src)
        }
        SCENE_UINT_SET => {
            let w = m.read32(SCENE + 0x54);
            if mode() != Some("check") {
                (c.gpr[4], c.gpr[5]) = (r5 as u64, w as u64);
            }
            native_set(c, m, b, game, pc, Kind::Uint, r3, r5, w)
        }
        LIGHT_DIR_SET | LIGHT_COLOUR_SET => {
            // savegprlr_26 (r26-r31 at -0x38.., lr at -8; the colour setter also f31 at -0x40), stwu
            let (sp, lr) = (c.gpr[1] as u32, c.lr as u32);
            let dirs = pc == LIGHT_DIR_SET;
            for r in 26..32u32 {
                m.write64(sp - 0x38 + 8 * (r - 26), c.gpr[r as usize]);
            }
            m.write32(sp - 8, lr);
            if !dirs {
                m.write64(sp - 0x40, c.fpr[31].to_bits());
            }
            let frame = sp - if dirs { 0xc0 } else { 0xe0 };
            m.write32(frame, sp);
            let (at, zeros) = if dirs { (0x60, 36) } else { (0x70, 48) };
            for k in (0..zeros).step_by(4) {
                m.write32(frame + at + k, 0);
            }
            let k = f32::from_bits(m.read32(BYTE_SCALE));
            let (count, mut found, mut i) = (m.read32(LIGHT_COUNT), 0u32, 0u32);
            while count != 0 && found < 3 {
                let list = m.read32(LIGHT_LIST);
                let e = m.read32(list + 4 * i);
                if e != 0 && m.read32(e) == 1 {
                    if dirs {
                        for j in 0..4 {
                            let w = m.read32(e + 0x20 + 4 * j);
                            m.write32(frame + 0x50 + 4 * j, w);
                        }
                        for j in 0..3 {
                            let w = m.read32(frame + 0x50 + 4 * j);
                            m.write32(frame + 0x60 + 12 * found + 4 * j, w ^ 0x8000_0000);
                        }
                    } else {
                        let col = m.read32(e + 0x30);
                        for (j, s) in [16u32, 8, 0, 24].into_iter().enumerate() {
                            m.write64(frame + 0x50 + 8 * j as u32, ((col >> s) & 0xff) as u64);
                            m.write32(frame + 0x70 + 16 * found + 4 * j as u32, (((col >> s) & 0xff) as f32 * k).to_bits());
                        }
                    }
                    found += 1;
                }
                i += 1;
                if i >= m.read32(LIGHT_COUNT) {
                    break;
                }
            }
            if r5 == 0 {
                *b -= 1;
                return Ok(lr & !3);
            }
            native_set(c, m, b, game, pc, Kind::VectorArray(3), r3, r5, frame + at)
        }
        COLOUR_SET | COLOUR3_SET | FOG_SET => {
            // (frame size, the vector's offset, its words, the integer temporaries the game leaves)
            let k = f32::from_bits(m.read32(BYTE_SCALE));
            let byte = |c: u32, s: u32| ((c >> s) & 0xff) as f32 * k;
            let (size, at, v, temps): (u32, u32, Vec<u32>, Vec<(u32, u64)>) = match pc {
                COLOUR_SET => {
                    let c = m.read32(SCENE + 0x58);
                    let v = [byte(c, 16), byte(c, 8), byte(c, 0), byte(c, 24)].map(f32::to_bits).to_vec();
                    (0x90, 0x70, v, vec![(0x58, ((c >> 8) & 0xff) as u64), (0x50, ((c >> 16) & 0xff) as u64), (0x60, (c & 0xff) as u64)])
                }
                COLOUR3_SET => {
                    let c = m.read32(SCENE + 0x70);
                    let v = [byte(c, 16), byte(c, 8), byte(c, 0)].map(f32::to_bits).to_vec();
                    (0x80, 0x60, v, vec![(0x50, ((c >> 16) & 0xff) as u64), (0x58, ((c >> 8) & 0xff) as u64)])
                }
                _ => {
                    let mut f = |o: u32| f32::from_bits(m.read32(SCENE + o));
                    let (near, far, w) = (f(0x60), f(0x64), f(0x68));
                    let q = f32::from_bits(m.read32(FOG_K)) / (far - near);
                    (0x70, 0x50, [near, far, q, w].map(f32::to_bits).to_vec(), vec![])
                }
            };
            let (sp, frame) = (c.gpr[1] as u32, c.gpr[1] as u32 - size);
            m.write32(sp - 8, c.lr as u32);
            m.write32(frame, sp);
            for (o, t) in temps {
                m.write64(frame + o, t);
            }
            for (j, w) in v.iter().enumerate() {
                m.write32(frame + at + 4 * j as u32, *w);
            }
            if mode() != Some("check") {
                c.gpr[4] = r5 as u64;
            }
            c.gpr[1] = frame as u64;
            let r = native_set(c, m, b, game, pc, Kind::Vector, r3, r5, frame + at);
            c.gpr[1] = sp as u64;
            r
        }
        TRANSFORM_VECTOR_SET => {
            // its frame (lr at -8, r30/r31 at -0x18/-0x10, stwu -0x80) and the copied vector at +0x50;
            // the vector set leaves its source at the frame's +36
            let (sp, t) = (c.gpr[1] as u32, m.read32(TRANSFORMS));
            let frame = sp - 0x80;
            m.write32(sp - 8, c.lr as u32);
            m.write64(sp - 0x18, c.gpr[30]);
            m.write64(sp - 0x10, c.gpr[31]);
            m.write32(frame, sp);
            for k in 0..4 {
                let w = m.read32(t + 0x160 + 4 * k);
                m.write32(frame + 0x50 + 4 * k, w);
            }
            c.gpr[1] = frame as u64;
            let r = native_set(c, m, b, game, pc, Kind::Vector, r3, r5, frame + 0x50);
            c.gpr[1] = sp as u64;
            r
        }
        SET_PARAM_THUNK => {
            // `r4, r5 = r5, *(r4 + 4)` (r11 keeps the old r4), then the set as its tail branch; in
            // check mode the game's thunk and set run inside the check (the branch may skip the table)
            let src = m.read32(r4 + 4);
            if mode() != Some("check") {
                (c.gpr[11], c.gpr[4], c.gpr[5]) = (r4 as u64, r5 as u64, src as u64);
            }
            native_set(c, m, b, game, pc, Kind::Matrix, r3, r5, src)
        }
        _ => {
            // the vector thunks: r4 and r5 swapped (through r11)
            if mode() != Some("check") {
                (c.gpr[11], c.gpr[4], c.gpr[5]) = (r4 as u64, r5 as u64, r4 as u64);
            }
            native_set(c, m, b, game, pc, Kind::Vector, r3, r5, r4)
        }
    }
}

/// Loops 2-5 of one table set, the int and bool constant setters (0x823301b0 / 0x82330200 and
/// 0x82330100 / 0x82330158, small leaf functions), natively; with `write` false, only whether they
/// can be: an int parameter of more than one register reads the game's stack past the one vector
/// the commit builds there, so that commit stays the game's.
/// - ints (loops 2, 3; record word 1 / 2, count-table index at record byte 13 / 12): register
///   `(w >> 12) & 0xff`; the word is the value's first lane converted (`vctsxs`) and the
///   count-table entry's lanes 1-2, low bytes, as `z << 16 | y << 8 | x`, at device +
///   (0x9c8 / 0x9d8 + register) * 4.
/// - bools (loops 4, 5; word 1 / 2, register at record byte 15 / 14): `((w >> 30) & 3) + 1` bits
///   from the value's lanes (`vctuxs`, bit 0) at bit `register + j` (LSB-first) of the words from
///   device + 0x9c0 / 0x9c4 * 4.
/// - every call ORs 2 into the device's 64-bit +0x18.
fn int_bool_consts(m: &mut guest::mem::Memory, set: &Set, device: u32, write: bool) -> bool {
    let tables: [u32; 8] = std::array::from_fn(|k| m.read32(set.tables + 4 * k as u32));
    let mut called = false;
    for k in 2..6usize {
        let word_at = if k % 2 == 0 { 4 } else { 8 };
        for i in 0..set.words.min(16) {
            let mut bits = m.read64(set.dirty + 8 * i) & m.read64(tables[k] + 8 * i);
            let records = set.records + 0x400 * i;
            while bits != 0 {
                let bit = bits.leading_zeros();
                bits &= !(1u64 << (63 - bit));
                let rec = records + 16 * bit;
                let w = m.read32(rec + word_at);
                if k < 4 && (w >> 20) & 3 != 0 {
                    return false;
                }
                if !write {
                    continue;
                }
                called = true;
                let entry = set.values + ((m.read32(rec) >> 15) & 0x1fff8);
                let src = set.pool + ((m.read32(entry + 4) << 4) & 0xffff0);
                if k < 4 {
                    let x = f32::from_bits(m.read32(src)) as i32 as u32 & 0xff;
                    let t = set.ints + 16 * m.read8(rec + if k == 2 { 13 } else { 12 }) as u32;
                    let (y, z) = (m.read32(t + 4) & 0xff, m.read32(t + 8) & 0xff);
                    let base = if k == 2 { 0x9c8 } else { 0x9d8 };
                    m.write32(device + (base + ((w >> 12) & 0xff)) * 4, z << 16 | y << 8 | x);
                } else {
                    let reg = m.read8(rec + if k == 4 { 15 } else { 14 }) as u32;
                    let base = if k == 4 { 0x9c0 } else { 0x9c4 };
                    for j in 0..((w >> 30) & 3) + 1 {
                        let n = reg + j;
                        let v = f32::from_bits(m.read32(src + 4 * j)) as u32 & 1;
                        let at = device + (base + (n >> 5)) * 4;
                        let old = m.read32(at);
                        m.write32(at, old & !(1 << (n & 31)) | v << (n & 31));
                    }
                }
            }
        }
    }
    if called {
        let d = m.read64(device + 0x18);
        m.write64(device + 0x18, d | 2);
    }
    true
}

/// The whole commit natively, for the common case: no preamble parameters, no int parameter of more
/// than one register (see `int_bool_consts`), and a device fence that isn't 0 (the one case
/// SetTexture leaves to the game). Then: the float loops (`apply`), the int and bool constants
/// (`int_bool_consts`), both table sets' SetTexture loops (`hooks::set_texture`, the native SetTexture), and
/// the clear of both dirty arrays (the game's two `dcbz128`). False (nothing done) otherwise.
pub fn full(m: &mut guest::mem::Memory, ctx: u32) -> bool {
    if m.read32(ctx + 0x2b4) & 0x30 != 0 || !crate::hooks::set_texture_mode().is_some_and(|s| s == "1") {
        return false;
    }
    let device = m.read32(ctx + 0x2bc);
    if m.read32(device + 0x2a1c) == 0 {
        return false;
    }
    let sets = sets(&mut |a| m.read32(a), ctx);
    if !sets.iter().all(|set| int_bool_consts(m, set, device, false)) {
        return false;
    }
    apply(m, ctx);
    // the int and bool constants (loops 2-5) write their own device words and OR +0x18, apart from
    // the float loops' regions: after them, set by set
    for set in &sets {
        int_bool_consts(m, set, device, true);
    }
    // the texture loops write the fetch constants, the slots and dirty word +0x10, apart from the
    // float loops' regions: after them in any order, set by set, loop 6 before loop 7 as the game
    for set in &sets {
        let tables: [u32; 8] = std::array::from_fn(|k| m.read32(set.tables + 4 * k as u32));
        for (k, word_at) in [(6usize, 4u32), (7, 8)] {
            for i in 0..set.words.min(16) {
                let mut bits = m.read64(set.dirty + 8 * i) & m.read64(tables[k] + 8 * i);
                let records = set.records + 0x400 * i;
                while bits != 0 {
                    let bit = bits.leading_zeros();
                    bits &= !(1u64 << (63 - bit));
                    let rec = records + 16 * bit;
                    let entry = set.values + ((m.read32(rec) >> 15) & 0x1fff8);
                    let slot = m.read32(entry + 4) & 0xffff;
                    let tex = m.read32(set.pool + (slot << 4));
                    let sampler = (m.read32(rec + word_at) >> 22) & 0xff;
                    let shift = (sampler + 0x14) & 0x7f;
                    let mask = if shift >= 64 { 0 } else { (1u64 << 63) >> shift };
                    // the fence was checked above, the only case it declines
                    crate::hooks::set_texture(m, device, sampler, tex, mask);
                }
            }
        }
    }
    for set in &sets {
        let line = set.dirty & !127;
        m.write(line, &[0u8; 128]);
    }
    true
}

/// LMA_HLE_COMMIT=check: [commits compared, mismatched, unseen (the game's call ran past the slice),
/// vectors predicted, dirty words predicted, commits done wholly natively (`full`)].
pub static CHECK: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static GAME: std::sync::OnceLock<crate::rec::FuncFn> = std::sync::OnceLock::new();

/// LMA_HLE_COMMIT, under LMA_HLE_D3D=2: `1` (the default; `0` leaves it all to the game) the effect
/// framework natively (the commit's loops, `apply`, and every module that keys on this); `check` runs each
/// commit twice from the same state, the game's alone and `apply` + the game's, and compares the
/// device block and both dirty arrays; `predict` compares `float_writes` with the game's writes.
/// `check` and `predict` are diagnostics, not for play or gates: `check` runs each commit's
/// setters (int, bool, SetTexture) twice and restores only the device block and the dirty arrays.
pub fn mode() -> Option<&'static str> {
    static MODE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| parse_mode(std::env::var("LMA_HLE_COMMIT").ok().as_deref()))
}

/// `mode`'s answer for the switch's value (None: unset).
fn parse_mode(v: Option<&str>) -> Option<&'static str> {
    match v {
        Some("0" | "off" | "false") => None,
        Some("check") => Some("check"),
        Some("predict") => Some("predict"),
        Some("1") | None => Some("1"),
        Some(v) => {
            // a typo must not measure the same build twice in an A/B
            eprintln!("LMA_HLE_COMMIT={v:?} isn't 0/1/check/predict: the native path stays on");
            Some("1")
        }
    }
}

/// The memory `check` compares: the device block and both table sets' dirty words.
fn snapshot(m: &mut guest::mem::Memory, ctx: u32) -> Vec<(u32, Vec<u8>)> {
    let device = m.read32(ctx + 0x2bc);
    let mut out = Vec::new();
    for (a, n) in [(device, 0x4000usize), (ctx, 8 * 64), (m.read32(ctx + 0x100), 8 * 64)] {
        let mut b = vec![0u8; n];
        m.read(a, &mut b);
        out.push((a, b));
    }
    out
}

fn restore(m: &mut guest::mem::Memory, snap: &[(u32, Vec<u8>)]) {
    for (a, b) in snap {
        m.write(*a, b);
    }
}

/// The commit as a block-table entry (`Machine::install_blocks`).
pub fn block_for(game: crate::rec::FuncFn) -> crate::rec::FuncFn {
    let _ = GAME.set(game);
    block
}

fn block(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, pc: u32, b: &mut i64) -> Result<u32, guest::cpu::Stop> {
    let game = GAME.get().expect("installed through block_for");
    if pc != D3D_COMMIT {
        return game(c, m, pc, b);
    }
    let ctx = c.gpr[3] as u32;
    match mode() {
        Some("1") => {
            if full(m, ctx) {
                *b -= 1;
                return Ok(c.lr as u32 & !3);
            }
            apply(m, ctx);
            return game(c, m, pc, b);
        }
        Some("check") => return check(c, m, pc, b, game, ctx),
        _ => {}
    }
    let want = {
        let mm = std::cell::RefCell::new(&mut *m);
        float_writes(&mut |a| mm.borrow_mut().read32(a), &mut |a| mm.borrow_mut().read64(a), ctx)
    };
    let lr = c.lr as u32 & !3;
    let r = game(c, m, pc, b);
    if !matches!(r, Ok(next) if next == lr) {
        CHECK[2].fetch_add(1, Relaxed);
        return r;
    }
    // the last write to each vector wins; every dirty bit predicted must be set now
    let mut last = std::collections::HashMap::new();
    for (a, v) in &want.vectors {
        last.insert(*a, *v);
    }
    let bad_vec = last.iter().filter(|(a, v)| (0..4).any(|k| m.read32(**a + 4 * k) != v[k as usize])).count();
    let bad_dirty = want.dirty.iter().filter(|(a, bits)| m.read64(*a) & bits != *bits).count();
    CHECK[3].fetch_add(want.vectors.len() as u64, Relaxed);
    CHECK[4].fetch_add(want.dirty.len() as u64, Relaxed);
    let n = CHECK[0].fetch_add(1, Relaxed) + 1;
    if bad_vec + bad_dirty > 0 {
        let k = CHECK[1].fetch_add(1, Relaxed);
        if k < 8 {
            eprintln!("LMA_HLE_COMMIT check: commit from {lr:#010x}: {bad_vec} of {} vectors and {bad_dirty} of {} dirty words differ", last.len(), want.dirty.len());
        }
    }
    if n % 5000 == 0 {
        let k = |i: usize| CHECK[i].load(Relaxed);
        eprintln!("LMA_HLE_COMMIT check: {n} commits compared, {} differ, {} unseen; {} vectors and {} dirty groups predicted", k(1), k(2), k(3), k(4));
    }
    r
}

/// `check`: the game's commit alone, then from the same state `apply` + the game's commit; the
/// device block and dirty words must end the same. The second run's state is the one kept.
fn check(c: &mut guest::cpu::Cpu, m: &mut guest::mem::Memory, pc: u32, b: &mut i64, game: &crate::rec::FuncFn, ctx: u32) -> Result<u32, guest::cpu::Stop> {
    let lr = c.lr as u32 & !3;
    let before = snapshot(m, ctx);
    let (cpu0, b0) = (c.clone(), *b);
    let r = game(c, m, pc, b);
    if !matches!(r, Ok(next) if next == lr) || m.read32(ctx + 0x2b4) & 0x30 != 0 {
        CHECK[2].fetch_add(1, Relaxed);
        return r;
    }
    let pure = snapshot(m, ctx);
    restore(m, &before);
    *c = cpu0;
    *b = b0;
    let r = if full(m, ctx) {
        CHECK[5].fetch_add(1, Relaxed);
        Ok(lr)
    } else if apply(m, ctx) {
        game(c, m, pc, b)
    } else {
        CHECK[2].fetch_add(1, Relaxed);
        return game(c, m, pc, b);
    };
    let hybrid = snapshot(m, ctx);
    let differ = pure.iter().zip(&hybrid).filter(|(p, h)| p.1 != h.1).count();
    let n = CHECK[0].fetch_add(1, Relaxed) + 1;
    if differ > 0 {
        let k = CHECK[1].fetch_add(1, Relaxed);
        if k < 8 {
            let first = pure.iter().zip(&hybrid).find(|(p, h)| p.1 != h.1).map(|(p, h)| p.0 + p.1.iter().zip(&h.1).position(|(x, y)| x != y).unwrap_or(0) as u32);
            eprintln!("LMA_HLE_COMMIT check: commit from {lr:#010x}: {differ} of 3 regions differ, first at {first:#x?}");
        }
    }
    if n % 5000 == 0 {
        eprintln!("LMA_HLE_COMMIT check: {n} commits run both ways ({} wholly native), {} differ, {} not compared", CHECK[5].load(Relaxed), CHECK[1].load(Relaxed), CHECK[2].load(Relaxed));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_on_unless_turned_off() {
        for v in [None, Some("1"), Some("on"), Some("yes")] {
            assert_eq!(super::parse_mode(v), Some("1"), "{v:?}");
        }
        for v in ["0", "off", "false"] {
            assert_eq!(super::parse_mode(Some(v)), None, "{v}");
        }
        assert_eq!(super::parse_mode(Some("check")), Some("check"));
        assert_eq!(super::parse_mode(Some("predict")), Some("predict"));
    }

    /// One float parameter, loop 0, two vectors at register 6: the copies and the dirty bits of
    /// groups 1 (registers 4-7) only; and the same record through loop 1's word lands 256
    /// registers on with its own dirty word.
    #[test]
    fn a_float_parameter_lands_in_the_device_shadow() {
        let mut mem = std::collections::HashMap::<u32, u32>::new();
        let mut w = |a: u32, v: u32| {
            mem.insert(a, v);
        };
        let (ctx, tables, device, records, values, pool) = (0x1000u32, 0x2000u32, 0x10_0000u32, 0x3000u32, 0x4000u32, 0x5000u32);
        w(ctx + 0x218, tables);
        w(ctx + 0x2bc, device);
        w(ctx + 0x120, 1);
        w(ctx + 0x108, values);
        w(ctx + 0x128, pool);
        w(tables + 0x40, records);
        w(tables, 0x6000); // loop 0's mask array
        w(tables + 4, 0x6100); // loop 1's: empty
        // dirty word 0 of the context and loop 0's mask: bit 63 - 2 (record 2)
        w(ctx, 0x2000_0000);
        w(0x6000, 0x2000_0000);
        let rec = records + 16 * 2;
        w(rec, 3 << 18); // value entry 3: (w0 >> 15) & 0x1fff8 = 24
        w(rec + 4, 6 | 1 << 10); // register 6, two vectors
        w(values + 24 + 4, 7); // pool slot 7
        for k in 0..8 {
            w(pool + 7 * 16 + 4 * k, 0x3f80_0000 + k);
        }
        let mut r32 = |a: u32| *mem.get(&a).unwrap_or(&0);
        let mut r64 = |a: u32| (*mem.get(&a).unwrap_or(&0) as u64) << 32 | *mem.get(&(a + 4)).unwrap_or(&0) as u64;
        let got = float_writes(&mut r32, &mut r64, ctx);
        assert_eq!(got.vectors, vec![(device + 118 * 16, [0x3f80_0000, 0x3f80_0001, 0x3f80_0002, 0x3f80_0003]), (device + 119 * 16, [0x3f80_0004, 0x3f80_0005, 0x3f80_0006, 0x3f80_0007])]);
        assert_eq!(got.dirty, vec![(device, 1u64 << 62)], "registers 6-7: group 1 only");
    }

    /// The texture setter's writes: the previous owner's slot cleared first, then this context's
    /// slot gets the header, both dirty bytes OR the handle's bit, and the texture records its owner;
    /// with the override on, the override slot's texture is set instead.
    #[test]
    fn texture_param_clears_the_old_owner_then_sets_its_own() {
        let mut m = crate::mem::Memory::new();
        let (ctx, old, tex) = (0x4010_0000u32, 0x4020_0000u32, 0x4030_0000u32);
        // own handle (bit 0 clear): value entry 8 bytes in, dirty bit index 5, dirty byte = ctx + 0
        let handle = 0x0004_000Au32;
        for (c, values, pool) in [(ctx, 0x4011_0000u32, 0x4012_0000u32), (old, 0x4021_0000, 0x4022_0000)] {
            m.write32(c + 0x108, values);
            m.write32(c + 0x128, pool);
            m.write32(values + 8 + 4, 2); // pool slot 2: pool + 0x20
            m.write8(c, 0x01);
        }
        m.write8(PARAM_BITS + 5, 0x04);
        m.write32(TEXTURE_OVERRIDE_ON, u32::MAX);
        m.write32(tex + 0x18, 0x1234_5000);
        m.write32(tex + 0x24, old);
        m.write32(tex + 0x28, handle);
        m.write32(tex + 0x2c, 3);
        let (w, t, slot) = texture_param_writes(&mut m, ctx, tex, handle).expect("a texture");
        assert_eq!((t, slot), (tex, 3));
        assert_eq!(w.as_slice(), &[(0x4022_0020, 0, false), (old, 0x05, true), (0x4012_0020, 0x1234_5000, false), (ctx, 0x05, true), (tex + 0x24, ctx, false), (tex + 0x28, handle, false)]);
        // the same owner: nothing to clear
        m.write32(tex + 0x24, ctx);
        let (w, ..) = texture_param_writes(&mut m, ctx, tex, handle).unwrap();
        assert_eq!(w.n, 4);
        // the override on: its slot's texture, and none at all is no write
        m.write32(TEXTURE_OVERRIDE_ON, 0);
        m.write32(TEXTURE_SLOTS, 0);
        assert!(texture_param_writes(&mut m, ctx, tex, handle).is_none());
        assert!(texture_param_writes(&mut m, ctx, 0, handle).is_none());
    }

    /// The group mask as PPC computes it, including registers at 256 and above (shift 64+).
    #[test]
    fn group_masks_follow_the_ppc_shifts() {
        assert_eq!(group_mask(6, 1), 1 << 62, "registers 6-7: group 1");
        assert_eq!(group_mask(2, 3), 0b11 << 62, "registers 2-5: groups 0 and 1");
        assert_eq!(group_mask(255, 0), 1, "group 63, the last bit");
        assert_eq!(group_mask(256, 0), 0, "group 64: srd by 64 gives 0, as on the 360");
        assert_eq!(group_mask(1020, 3), 0);
    }

    /// `apply` on guest memory writes what `float_writes` predicts, sets the dirty group, and
    /// clears the context's dirty bit that only a float table uses (one an int table shares stays).
    #[test]
    fn apply_writes_the_prediction_and_clears_float_only_bits() {
        let mut m = crate::mem::Memory::new();
        let o = 0x4010_0000u32;
        let (ctx, tables, device, records, values, pool) = (o, o + 0x1000, o + 0x10_0000, o + 0x2000, o + 0x3000, o + 0x4000);
        let mut w = |a: u32, v: u32| m.write32(a, v);
        w(ctx + 0x218, tables);
        w(ctx + 0x2bc, device);
        w(ctx + 0x120, 1);
        w(ctx + 0x108, values);
        w(ctx + 0x128, pool);
        w(tables + 0x40, records);
        for k in 0..8 {
            w(tables + 4 * k, o + 0x6000 + 0x100 * k); // eight mask arrays
        }
        w(ctx, 0x2000_0000 | 0x1000_0000); // dirty: records 2 and 3
        w(o + 0x6000, 0x2000_0000 | 0x1000_0000); // loop 0 has both
        w(o + 0x6200, 0x1000_0000); // loop 2 (int) also has record 3
        for (r, reg) in [(2u32, 6u32), (3, 40)] {
            let rec = records + 16 * r;
            w(rec, 3 << 18);
            w(rec + 4, reg | 1 << 10);
        }
        w(values + 24 + 4, 7);
        for k in 0..8 {
            w(pool + 7 * 16 + 4 * k, 0x3f80_0000 + k);
        }
        let want = {
            let mm = std::cell::RefCell::new(&mut m);
            float_writes(&mut |a| mm.borrow_mut().read32(a), &mut |a| mm.borrow_mut().read64(a), ctx)
        };
        assert!(apply(&mut m, ctx));
        for (a, v) in &want.vectors {
            assert_eq!([m.read32(*a), m.read32(a + 4), m.read32(a + 8), m.read32(a + 12)], *v);
        }
        assert_eq!(m.read64(device), (1u64 << 62) | (1u64 << 53), "groups 1 and 10");
        assert_eq!(m.read64(ctx), 0x1000_0000u64 << 32, "record 2's bit cleared, record 3's (shared with an int table) kept");
        m.write32(ctx + 0x2b4, 0x10);
        assert!(!apply(&mut m, ctx), "preamble parameters: left to the game");
    }

    /// The set-parameter natively: a 4x4 matrix under an all-ones mask lands transposed, a 3x2
    /// parameter under a zero mask keeps its rows, each row the 8 bytes at its place and what the
    /// aligned load read past them; the dirty bit lands in the set's byte.
    #[test]
    fn set_param_writes_rows_or_columns_and_the_dirty_bit() {
        let mut m = crate::mem::Memory::new();
        let o = 0x4010_0000u32;
        let (ctx, values, pool, src) = (o, o + 0x1000, o + 0x2000, o + 0x3000);
        m.write32(ctx + 0x108, values);
        m.write32(ctx + 0x128, pool);
        for k in 0..16 {
            m.write32(PARAM_MASKS + 16 + 4 * (k % 4), u32::MAX); // line 1: all ones
            m.write32(PARAM_MASKS + 4 * (k % 4), 0);
            m.write32(src + 4 * k, 0x100 + k);
        }
        for k in 0..8 {
            m.write8(PARAM_BITS + k, 0x80 >> k);
        }
        // value entry 2 (handle bits 18..): rows 4, cols 4, mask line 1 ((w0 >> 4) & 7 = 3 -> 16)
        m.write32(values + 16, 3 << 7 | 3 << 9 | 3 << 4);
        m.write32(values + 16 + 4, 5); // pool slot 5
        let handle = 2 << 18 | 11 << 1; // own set, dirty bit 11
        set_param(&mut m, ctx, handle, src);
        let slot = pool + 5 * 16;
        let got: Vec<u32> = (0..16).map(|i| m.read32(slot + 4 * i)).collect();
        let want: Vec<u32> = (0..16).map(|i| 0x100 + (i % 4) * 4 + i / 4).collect();
        assert_eq!(got, want, "transposed");
        assert_eq!(m.read8(ctx + 1), 0x10, "bit 11: byte 1, mask 0x80 >> 3");
        // entry 3: rows 2, cols 2, mask line 0 (rows kept); from src + 4 (not aligned)
        m.write32(values + 24, 1 << 7 | 1 << 9);
        m.write32(values + 24 + 4, 9);
        set_param(&mut m, ctx, 3 << 18, src + 4);
        let slot = pool + 9 * 16;
        let got: Vec<u32> = (0..16).map(|i| m.read32(slot + 4 * i)).collect();
        // rows at src+4 and src+12 (row 2 repeats row 0, row 3 = row 1); past the 8 bytes, what lvlx
        // read up to the line end (src + 16): row 0 keeps 0x103, row 1 (from src + 12) nothing
        assert_eq!(got, vec![0x101, 0x102, 0x103, 0, 0x103, 0x104, 0, 0, 0x101, 0x102, 0x103, 0, 0x103, 0x104, 0, 0]);
        // the one-vector set: entry 3's two floats from src + 8 into slot 9's first vector only
        m.write32(slot + 16, 0xaaaa);
        set_vector(&mut m, ctx, 3 << 18 | 2 << 1, src + 8);
        assert_eq!((0..5).map(|i| m.read32(slot + 4 * i)).collect::<Vec<_>>(), vec![0x102, 0x103, 0, 0, 0xaaaa]);
        assert_eq!(m.read8(ctx), 0x80 | 0x20, "bit 2, beside the earlier set's bit 0");
        // a one-word set: the first word only, dirty bit 9 (byte 1, 0x80 >> 1)
        set_word(&mut m, ctx, 3 << 18 | 9 << 1, (-3i32 as f32).to_bits());
        assert_eq!((m.read32(slot), m.read32(slot + 4)), ((-3.0f32).to_bits(), 0x103));
        assert_eq!(m.read8(ctx + 1), 0x10 | 0x40);
    }

    /// The vector-array set: element k (entry header + 8(k + 1)) gets its row from `src`, which moves
    /// on by that element's floats; dirty bits from the handle's on, one per element; count 0 = the
    /// header's own count.
    #[test]
    fn set_vector_array_fills_each_element_and_its_bit() {
        let mut m = crate::mem::Memory::new();
        let o = 0x4020_0000u32;
        let (ctx, values, pool, src) = (o, o + 0x1000, o + 0x2000, o + 0x3000);
        m.write32(ctx + 0x108, values);
        m.write32(ctx + 0x128, pool);
        for k in 0..16 {
            m.write32(src + 4 * k, 0x200 + k);
        }
        for k in 0..8 {
            m.write8(PARAM_BITS + k, 0x80 >> k);
        }
        // header entry 4 (values + 32): its own count 2 at (w0 >> 2); elements: 3 floats, then 4
        m.write32(values + 32, 2 << 2);
        m.write32(values + 40, 2 << 9);
        m.write32(values + 44, 6);
        m.write32(values + 48, 3 << 9);
        m.write32(values + 52, 7);
        set_vector_array(&mut m, ctx, 4 << 18 | 6 << 1, src, 0);
        let row = |m: &mut crate::mem::Memory, s: u32| (0..4).map(|i| m.read32(pool + s * 16 + 4 * i)).collect::<Vec<_>>();
        // element 0: 3 floats at src, then what the aligned load read past them (0x203)
        assert_eq!(row(&mut m, 6), vec![0x200, 0x201, 0x202, 0x203]);
        // element 1: 4 floats from src + 12
        assert_eq!(row(&mut m, 7), vec![0x203, 0x204, 0x205, 0x206]);
        assert_eq!(m.read8(ctx), 0x02 | 0x01, "bits 6 and 7");
        // an explicit count of 1 sets only the first element
        m.write32(pool + 7 * 16, 0);
        set_vector_array(&mut m, ctx, 4 << 18 | 6 << 1, src + 16, 1);
        assert_eq!(row(&mut m, 6)[0], 0x204);
        assert_eq!(m.read32(pool + 7 * 16), 0);
    }

    /// The matrix-array set: two 4x4 elements from consecutive 16-float blocks into the first
    /// element's slot + 64k, one dirty bit each; a full mask stores each element transposed.
    #[test]
    fn set_matrix_array_fills_each_matrix_and_its_bit() {
        let mut m = crate::mem::Memory::new();
        let o = 0x4040_0000u32;
        let (ctx, values, pool, src) = (o, o + 0x1000, o + 0x2000, o + 0x3000);
        m.write32(ctx + 0x108, values);
        m.write32(ctx + 0x128, pool);
        for k in 0..32 {
            m.write32(src + 4 * k, 0x300 + k);
        }
        for k in 0..8 {
            m.write8(PARAM_BITS + k, 0x80 >> k);
        }
        for i in 0..4 {
            m.write32(PARAM_MASKS + 4 * i, 0);
            m.write32(PARAM_MASKS + 16 + 4 * i, !0);
        }
        // entry 4 (values + 32), first element: 4 rows (last 3), 4 cols, mask line 0; slot 2
        m.write32(values + 40, 3 << 7 | 3 << 9);
        m.write32(values + 44, 2);
        let handle = 4 << 18 | 6 << 1;
        let at = |m: &mut crate::mem::Memory, k: u32, r: u32, i: u32| m.read32(pool + 32 + 64 * k + 16 * r + 4 * i);
        set_matrix_array(&mut m, ctx, handle, src, 2);
        for k in 0..2 {
            for r in 0..4 {
                for i in 0..4 {
                    assert_eq!(at(&mut m, k, r, i), 0x300 + 16 * k + 4 * r + i, "element {k} row {r} col {i}");
                }
            }
        }
        assert_eq!(m.read8(ctx), 0x02 | 0x01, "bits 6 and 7");
        // mask line 1 (all ones): transposed
        m.write32(values + 40, 3 << 7 | 3 << 9 | 3 << 4);
        set_matrix_array(&mut m, ctx, handle, src, 2);
        for k in 0..2 {
            for r in 0..4 {
                for i in 0..4 {
                    assert_eq!(at(&mut m, k, r, i), 0x300 + 16 * k + 4 * i + r, "element {k} row {r} col {i}");
                }
            }
        }
    }

    /// The structured set: a struct of a 2-float vector and an array of two 4-int vectors takes
    /// 2 + 4 + 4 values from the stream in order, the ints converted, one dirty bit per leaf element.
    #[test]
    fn desc_set_walks_a_struct_and_its_array() {
        let mut m = crate::mem::Memory::new();
        let o = 0x4030_0000u32;
        let (ctx, values, pool, src) = (o, o + 0x1000, o + 0x2000, o + 0x3000);
        m.write32(ctx + 0x108, values);
        m.write32(ctx + 0x128, pool);
        for k in 0..2 {
            m.write32(src + 4 * k, (1.5f32 + k as f32).to_bits());
        }
        for k in 2..12 {
            m.write32(src + 4 * k, k);
        }
        for k in 0..8 {
            m.write8(PARAM_BITS + k, 0x80 >> k);
        }
        let e = |k: u32| values + 8 * k;
        // entry 1: struct (w & 3 = 1) of 2 members, subtree of 5 entries (lhz +6)
        m.write32(e(1), 2 << 2 | 1);
        m.write16(e(1) + 6, 5);
        // entry 2: vector of 2 floats -> slot 3
        m.write32(e(2), 1 << 9);
        m.write32(e(2) + 4, 3);
        // entry 3: array (w & 3 = 2) of 2, size 3 (lhz +6), elements 4-int vectors -> slots 4, 5
        m.write32(e(3), 2 << 2 | 2);
        m.write16(e(3) + 6, 3);
        for (k, s) in [(4u32, 4u32), (5, 5)] {
            m.write32(e(k), 3 << 9 | 4);
            m.write32(e(k) + 4, s);
        }
        desc_set(&mut m, ctx, 1 << 18, src, None);
        let row = |m: &mut crate::mem::Memory, s: u32| (0..4).map(|i| m.read32(pool + s * 16 + 4 * i)).collect::<Vec<_>>();
        assert_eq!(row(&mut m, 3)[..2], [1.5f32.to_bits(), 2.5f32.to_bits()]);
        assert_eq!(row(&mut m, 4), [2u32, 3, 4, 5].map(|v| (v as f32).to_bits()));
        assert_eq!(row(&mut m, 5), [6u32, 7, 8, 9].map(|v| (v as f32).to_bits()));
        assert_eq!(m.read8(ctx), 0x80 | 0x40 | 0x20, "bits 0, 1, 2");
        let mut spots = Vec::new();
        desc_set(&mut m, ctx, 1 << 18, 0, Some(&mut spots));
        assert_eq!(spots.len(), 3 * 5);
    }

    /// Every set recompiled code calls directly is in the guest's hooked addresses, so those calls
    /// reach the native block through the table instead of the game's function.
    #[test]
    fn directly_called_sets_go_through_the_table() {
        for a in DIRECT_SETS {
            assert!(guest::hooks::ADDRESSES.contains(&a), "{a:#x} is not in guest::hooks::ADDRESSES");
            assert!(PARAM_ENTRIES.contains(&a) || [MATRIX_MULTIPLY, SET_MATRIX_ARRAY].contains(&a), "{a:#x} is not a parameter set");
        }
    }

    /// Loops 2 and 4 natively: an int register gets the value's converted first lane and the
    /// count-table entry's low bytes, two bools land LSB-first across a word boundary, +0x18 gets
    /// bit 1; an int parameter of two registers declines before anything is written.
    #[test]
    fn int_and_bool_constants_land_in_the_device() {
        let mut m = crate::mem::Memory::new();
        let o = 0x4010_0000u32;
        let (ctx, tables, device, records, values, pool, ints) = (o, o + 0x1000, o + 0x10_0000, o + 0x2000, o + 0x3000, o + 0x4000, o + 0x5000);
        m.write32(ctx + 0x218, tables);
        m.write32(ctx + 0x2bc, device);
        m.write32(ctx + 0x120, 1);
        m.write32(ctx + 0x108, values);
        m.write32(ctx + 0x128, pool);
        m.write32(tables + 0x40, records);
        m.write32(tables + 0x50, ints);
        for k in 0..8 {
            m.write32(tables + 4 * k, o + 0x6000 + 0x100 * k);
        }
        m.write32(ctx, 0x2000_0000 | 0x1000_0000); // dirty: records 2 and 3
        m.write32(o + 0x6200, 0x2000_0000); // loop 2 (ints): record 2
        m.write32(o + 0x6400, 0x1000_0000); // loop 4 (bools): record 3
        let (int_rec, bool_rec) = (records + 32, records + 48);
        m.write32(int_rec, 3 << 18); // value entry 3 -> pool slot 7
        m.write32(int_rec + 4, 5 << 12); // int register 5, one register
        m.write8(int_rec + 13, 1); // count-table entry 1
        m.write32(ints + 16 + 4, 0x111);
        m.write32(ints + 16 + 8, 0x222);
        m.write32(bool_rec, 4 << 18); // value entry 4 -> pool slot 8
        m.write32(bool_rec + 4, 1 << 30); // two bools
        m.write8(bool_rec + 15, 31); // from bool register 31
        m.write32(values + 24 + 4, 7);
        m.write32(values + 32 + 4, 8);
        m.write32(pool + 7 * 16, 3.7f32.to_bits());
        m.write32(pool + 8 * 16, 1.0f32.to_bits());
        m.write32(pool + 8 * 16 + 4, 0.0f32.to_bits());
        m.write32(device + 0x9c1 * 4, 1); // bool 32, cleared by the second lane
        m.write64(device + 0x18, 0x100);
        let set = sets(&mut |a| m.read32(a), ctx)[0];
        assert!(int_bool_consts(&mut m, &set, device, true));
        assert_eq!(m.read32(device + (0x9c8 + 5) * 4), 0x22 << 16 | 0x11 << 8 | 3);
        assert_eq!(m.read32(device + 0x9c0 * 4), 1 << 31);
        assert_eq!(m.read32(device + 0x9c1 * 4), 0);
        assert_eq!(m.read64(device + 0x18), 0x102);
        m.write32(int_rec + 4, 6 << 12 | 1 << 20); // two registers: the game's stack
        m.write32(device + (0x9c8 + 6) * 4, 0xdead);
        assert!(!int_bool_consts(&mut m, &set, device, false));
        assert_eq!(m.read32(device + (0x9c8 + 6) * 4), 0xdead);
    }

    /// The technique search: the first entry whose name equals the global one, only when the
    /// current entry's name differs; a longer name with the same start is not equal.
    #[test]
    fn the_technique_search_finds_the_first_equal_name() {
        let mut m = crate::mem::Memory::new();
        let put = |m: &mut crate::mem::Memory, a: u32, s: &[u8]| m.write(a, s);
        let (effect, names) = (0x4020_0000u32, 0x4021_0000u32);
        put(&mut m, TECHNIQUE_NAME, b"Lit\0");
        put(&mut m, names, b"Unlit\0");
        put(&mut m, names + 0x10, b"Lite\0");
        put(&mut m, names + 0x20, b"Lit\0");
        put(&mut m, names + 0x30, b"Lit\0");
        m.write32(effect + 8, 1);
        m.write32(effect + 0x1c, 4);
        for i in 0..4 {
            m.write32(effect + 0x48 + 12 * i, names + 0x10 * i);
        }
        m.write32(effect + 0x18, 0);
        assert_eq!(technique_index(&mut m, effect), Some(2), "'Lite' isn't 'Lit'; the first 'Lit' wins");
        m.write32(effect + 0x18, 3);
        assert_eq!(technique_index(&mut m, effect), None, "the current one already matches: no search");
        m.write8(TECHNIQUE_NAME, 0);
        m.write32(effect + 0x18, 0);
        assert_eq!(technique_index(&mut m, effect), None, "no global name: no search");
    }
}
