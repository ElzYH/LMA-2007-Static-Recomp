//! HLE D3D, M2 check (#171): the D3D device's register shadow at each hooked draw against the
//! register file the command processor has when it executes that draw's packet.
//!
//! The game's state setters write the device's shadow of the GPU register file and set dirty bits;
//! the runtime's draws flush the dirty groups as PM4 packets (Windows' M0 on #171). So the device
//! is the state a native draw would consume. With LMA_HLE_D3D=check a hook on each draw entry
//! snapshots the shadow groups below and the device's command-buffer cursor (the draw's packets
//! are written after it), then declines, so the game runs unchanged. `Gpu` looks up the snapshot
//! of each draw packet by the packet's address: the newest snapshot whose cursor lies before it.
//! Predicated tiling runs the same packets once per tile, and every pass finds the same snapshot
//! (pairing in call order, the first version on win/hle-census, lost track after the first tile).

use crate::backend::GuestMem;
use std::collections::BTreeMap;

/// A shadow group: `count` registers from `reg`, held in the device at `offset` (one word each).
pub struct Group {
    pub reg: u32,
    pub count: u32,
    pub offset: u32,
}

/// The groups the runtime's draws flush (offsets into the device, from the draw entries' flush
/// calls; win/hle-census). Shader state is committed by another routine: not checked yet.
pub const GROUPS: &[Group] = &[
    Group { reg: 0x4800, count: 192, offset: 0x0400 },  // fetch constants: 32 x 6 (textures, vertex streams)
    Group { reg: 0x4000, count: 1024, offset: 0x0700 }, // vertex shader float constants
    Group { reg: 0x4400, count: 1024, offset: 0x1700 }, // pixel shader float constants
    Group { reg: 0x4900, count: 64, offset: 0x2700 },   // boolean and loop constants
    Group { reg: 0x2000, count: 16, offset: 0x2800 },
    Group { reg: 0x2100, count: 21, offset: 0x284C },
    Group { reg: 0x2180, count: 5, offset: 0x28A0 },
    Group { reg: 0x2200, count: 12, offset: 0x28B4 },
    Group { reg: 0x2280, count: 21, offset: 0x28E4 },
    Group { reg: 0x2300, count: 38, offset: 0x2938 },
    Group { reg: 0x2380, count: 8, offset: 0x29D0 },
];

/// One hooked draw: its entry point and the shadow registers, in `GROUPS` order; and the device's
/// words from `DEVICE_WORDS` (bound objects: render targets, shaders, declarations).
pub struct Snapshot {
    pub entry: u32,
    /// The command processor's frame count when the call was made.
    pub frame: u64,
    /// The call's primitive and count (VGT_DRAW_INITIATOR bits 0-5 and 16-31), when it draws.
    pub prim_count: Option<(u32, u32)>,
    /// For the report's examples: the caller (LR), the device, its five dirty masks at the call.
    pub lr: u32,
    pub dev: u32,
    pub masks: [u64; 5],
    /// Candidate formulas, for DrawIndexedVertices (#171 M2): VS microcode address and dwords, PS
    /// address and dwords, the index data's address for 16- and 32-bit indices.
    pub cand: Option<[u32; 6]>,
    /// The bound index buffer's first 8 words (where its format and endian bits are).
    pub ib_words: [u32; 8],
    /// Resolve (#171 M1b): the copy registers derived from the call's arguments (`hooks::resolve_copy`).
    pub resolve: Option<[u32; 5]>,
    pub regs: Vec<u32>,
    pub device: Vec<u32>,
}

/// The device range copied into each snapshot (where the bound objects' pointers are).
pub const DEVICE_WORDS: (u32, u32) = (0x2C00, 0x3400);
/// Draw packets whose bound shaders are looked for in the device (`find_shaders`).
const SHADER_PROBES: u64 = 4000;

/// A snapshot of hooked draw `entry` on the device at `dev`: the model's registers (`Model::regs`)
/// in `GROUPS` order, and the device's words.
pub fn snapshot(mem: &mut dyn GuestMem, entry: u32, dev: u32, model: &[u32], frame: u64) -> Snapshot {
    let regs = GROUPS.iter().flat_map(|g| model[g.reg as usize..(g.reg + g.count) as usize].iter().copied()).collect();
    let mut dw = vec![0u8; (DEVICE_WORDS.1 - DEVICE_WORDS.0) as usize];
    mem.read(dev.wrapping_add(DEVICE_WORDS.0), &mut dw);
    let device = dw.chunks_exact(4).map(|w| u32::from_be_bytes(w.try_into().unwrap())).collect();
    let masks = std::array::from_fn(|k| r64(mem, dev + DIRTY + 8 * k as u32));
    Snapshot { entry, frame, prim_count: None, lr: 0, dev, masks, cand: None, ib_words: [0; 8], resolve: None, regs, device }
}

/// A draw made on the host from the device (#171 M2, LMA_HLE_D3D=2): the hook records it and writes
/// an `HLE_DRAW` NOP naming it; the command processor applies it at that NOP, in stream order with
/// the packets around it (and again on every tiling pass: records are looked up, not taken).
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct HleDraw {
    /// Registers changed since the previous record (the model's flush), as runs (first register,
    /// count) over `vals`.
    pub runs: Vec<(u32, u32)>,
    pub vals: Vec<u32>,
    /// Vertex and pixel shader microcode: (guest address, dwords), or None to keep what is bound.
    pub vs: Option<(u32, u32)>,
    pub ps: Option<(u32, u32)>,
    /// The draw packet's words: VGT_DRAW_INITIATOR, index buffer base and size dword.
    pub init: u32,
    pub index_base: u32,
    pub index_size: u32,
    /// The command processor's frame when it was made (records of old frames are dropped).
    pub frame: u64,
    /// Read the microcode again even at the bound address: the runtime ran a draw since the last
    /// record (it may have patched the vertex shader in place).
    pub reload: bool,
    /// A native Resolve instead of a draw (#171 M1b): the copy registers (RB_COPY_CONTROL,
    /// DEST_BASE, DEST_PITCH, DEST_INFO) and D3D's source rect (x0, y0, x1, y1).
    pub resolve: Option<([u32; 4], [i32; 4])>,
}

/// The runs of set bits in the `n`-bit field of `mask` whose top bit is `top`, item j being bit
/// `top - j`: (first item, count), first item first.
fn bit_runs(mask: u64, top: u32, n: u32) -> impl Iterator<Item = (u32, u32)> {
    // left-align the field: item j is then bit 63 - j
    let mut rest = if n == 0 { 0 } else { (mask >> (top + 1 - n)) << (64 - n) };
    let mut base = 0u32;
    std::iter::from_fn(move || {
        if rest == 0 {
            return None;
        }
        let skip = rest.leading_zeros();
        rest <<= skip;
        let len = rest.leading_ones();
        let start = base + skip;
        base = start + len;
        rest = if len >= 64 { 0 } else { rest << len };
        Some((start, len))
    })
}

/// LMA_HLE_D3D=2's state (#171 M2), shared by the native draw (a block-table entry, which has no
/// Machine) and the command processor that draws its records.
pub struct Native {
    /// The GPU registers as the native draws leave them.
    pub model: Model,
    /// Host draw records by id (`hooks::HLE_DRAW`), the command processor's frame.
    pub draws: Draws,
    pub frame: u64,
    /// The game's own draw ran since the last record (`HleDraw::reload`).
    pub reload: bool,
    /// [native draws, declined: no shaders/indices/room, VS binding to patch, relink]; calls.
    pub counts: [u64; 4],
    pub calls: u64,
    /// LMA_HLE_LOG=1: the counts every 2^15 calls.
    pub log: bool,
}

impl Default for Native {
    fn default() -> Self {
        Self { model: Model::default(), draws: Draws::default(), frame: 0, reload: true, counts: [0; 4], calls: 0, log: std::env::var("LMA_HLE_LOG").as_deref() == Ok("1") }
    }
}

pub static NATIVE: std::sync::Mutex<Option<Native>> = std::sync::Mutex::new(None);

/// Tests that put records into `NATIVE` (or draw through it) hold this, so a parallel test's
/// records don't move the ring between a draw's take and put back (flaky gpu::tests::hle_*).
#[cfg(test)]
pub static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The draw records still to be drawn, for a save state: the ring's first id and its records
/// (the `HLE_DRAW` NOPs in the command buffer name them; without them a loaded state skips those
/// draws on its first frame).
pub fn saved_draws() -> Option<(u32, Vec<Option<HleDraw>>)> {
    NATIVE.lock().unwrap().as_ref().map(|n| n.draws.saved())
}

/// After a state load: the native path starts afresh (the register model seeds itself from the
/// loaded device shadow at its next call, not from the previous session's registers) with the
/// state's draw records.
pub fn load_draws(saved: Option<(u32, Vec<Option<HleDraw>>)>) {
    let mut native = NATIVE.lock().unwrap();
    *native = None;
    if let Some((first, ring)) = saved {
        native.get_or_insert_with(Default::default).draws = Draws::restored(first, ring);
    }
}

/// The draw records of the last frames, by id: ids are handed out in order, so a ring indexed by
/// `id - first` (a hash map's insert and remove per drawn marker, and two allocations per record,
/// were a fifth of the native path's host time). Dropped records' buffers are reused.
#[derive(Default)]
pub struct Draws {
    ring: std::collections::VecDeque<Option<HleDraw>>,
    first: u32,
    spare: Vec<(Vec<(u32, u32)>, Vec<u32>)>,
}

impl Draws {
    /// The id the next `push` gets.
    pub fn next(&self) -> u32 {
        self.first.wrapping_add(self.ring.len() as u32)
    }

    pub fn push(&mut self, d: HleDraw) -> u32 {
        let id = self.next();
        self.ring.push_back(Some(d));
        id
    }

    /// Record `d` as `id`: the next id, or (a test, a restart) a new ring from it.
    pub fn insert(&mut self, id: u32, d: HleDraw) {
        if id != self.next() {
            self.ring.clear();
            self.first = id;
        }
        self.push(d);
    }

    fn slot(&mut self, id: u32) -> Option<&mut Option<HleDraw>> {
        self.ring.get_mut(id.wrapping_sub(self.first) as usize)
    }

    /// Take record `id` out to draw it (`put` returns it: tile passes draw it again).
    pub fn take(&mut self, id: u32) -> Option<HleDraw> {
        self.slot(id)?.take()
    }

    pub fn put(&mut self, id: u32, d: HleDraw) {
        if let Some(s) = self.slot(id) {
            *s = Some(d);
        }
    }

    /// Drop the records made before frame `frame` (they are in frame order).
    pub fn drop_before(&mut self, frame: u64) {
        while self.ring.front().is_some_and(|d| d.as_ref().is_none_or(|d| d.frame < frame)) {
            if let Some(Some(d)) = self.ring.pop_front() {
                if self.spare.len() < 4096 {
                    self.spare.push((d.runs, d.vals));
                }
            }
            self.first = self.first.wrapping_add(1);
        }
    }

    /// The ring for a save state: its first id and its records (drawn ones are None).
    pub fn saved(&self) -> (u32, Vec<Option<HleDraw>>) {
        (self.first, self.ring.iter().cloned().collect())
    }

    /// A ring from `saved`: the same ids name the same records.
    pub fn restored(first: u32, ring: Vec<Option<HleDraw>>) -> Self {
        Self { ring: ring.into(), first, spare: Vec::new() }
    }

    /// Empty buffers for the next record's changes, reused from a dropped record when there is one.
    pub fn buffers(&mut self) -> (Vec<(u32, u32)>, Vec<u32>) {
        let (mut runs, mut vals) = self.spare.pop().unwrap_or_default();
        runs.clear();
        vals.clear();
        (runs, vals)
    }
}

fn r32(mem: &mut dyn GuestMem, a: u32) -> u32 {
    let mut b = [0u8; 4];
    mem.read(a, &mut b);
    u32::from_be_bytes(b)
}

fn r64(mem: &mut dyn GuestMem, a: u32) -> u64 {
    (r32(mem, a) as u64) << 32 | r32(mem, a.wrapping_add(4)) as u64
}

/// The device's dirty masks (bit b of a mask = `1 << b`): float constants of the vertex and pixel
/// shaders (+0x00, +0x08; bit 63-k = c[4k..4k+3]), then +0x10 (state 0x2200.., fetch slots,
/// 0x2180.., shader changes), +0x18 (bool/loop, 0x2100.., 0x2000.., 0x2280..), +0x20 (0x2300..,
/// 0x2380.., clip planes). Map from the runtime's flush (Ghidra, #171).
const DIRTY: u32 = 0x00;
/// The bound pixel and vertex shader objects.
pub const DEVICE_PS: u32 = 0x3080;
pub const DEVICE_VS: u32 = 0x3084;

/// The GPU's registers as the runtime's draw flush leaves them (#171 M2), kept on the host: at each
/// hooked draw, the groups the device's dirty masks mark are copied from its shadow, then the
/// bound shaders' literal constants and the registers the shader commit derives from them, and the
/// draw's own BaseVertexIndex. The runtime's internal writes (Resolve's and clears' state) are
/// re-dirtied by them, so the next draw's copy covers them too.
pub struct Model {
    pub regs: Vec<u32>,
    /// A Resolve ran since the last flush: it sent its copy registers (0x2318..0x231b, shadow
    /// +0x2998..) after its own partial flush, and reset the control and info words to 0.
    resolved: bool,
    /// Seeded from the whole shadow at the first call (a state loads mid-match, the masks clean).
    seeded: bool,
    /// Registers written since the last `take_changes`, in order, as runs (first, count) over `vals`
    /// (a native draw sends only these).
    runs: Vec<(u32, u32)>,
    vals: Vec<u32>,
    /// The shadow bytes being copied (reused).
    buf: Vec<u8>,
}

impl Default for Model {
    fn default() -> Self {
        Self { regs: vec![0; crate::gpu::REG_COUNT], resolved: false, seeded: false, runs: Vec::new(), vals: Vec::new(), buf: Vec::new() }
    }
}

impl Model {
    fn copy(&mut self, mem: &mut dyn GuestMem, dev: u32, reg: u32, count: u32, offset: u32) {
        self.copy_from(mem, dev.wrapping_add(offset), reg, count);
    }

    /// `count` registers from `reg`, read from guest address `src` in one read.
    fn copy_from(&mut self, mem: &mut dyn GuestMem, src: u32, reg: u32, count: u32) {
        let mut buf = std::mem::take(&mut self.buf);
        buf.resize(count as usize * 4, 0); // grows once: the buffer is kept
        mem.read(src, &mut buf);
        let base = reg as usize;
        self.note(reg, count);
        // one bounds check and a bulk append (a push per word reloaded the vectors each time)
        let dst = &mut self.regs[base..base + count as usize];
        for (d, w) in dst.iter_mut().zip(buf.chunks_exact(4)) {
            *d = u32::from_be_bytes(w.try_into().unwrap());
        }
        self.vals.extend_from_slice(dst);
        self.buf = buf;
    }

    /// `vals` into the registers from `reg`, recorded as a draw's own writes (BeginVertices' fetch
    /// slot 31, #171): sent with the next `take_changes`, in the order written.
    pub fn set_run(&mut self, reg: u32, vals: &[u32]) {
        for (k, &v) in vals.iter().enumerate() {
            self.set(reg + k as u32, v);
        }
    }

    fn set(&mut self, reg: u32, v: u32) {
        self.regs[reg as usize] = v;
        self.note(reg, 1);
        self.vals.push(v);
    }

    /// `count` registers from `reg` follow in `vals`: a new run, or the last one grown.
    fn note(&mut self, reg: u32, count: u32) {
        match self.runs.last_mut() {
            Some((b, n)) if *b + *n == reg => *n += count,
            _ => self.runs.push((reg, count)),
        }
    }

    /// The registers written since the last call, as (runs, values), in the order written (a
    /// register written twice is sent twice; the command processor applies them in order).
    /// `empty`: the buffers to collect the next changes in.
    pub fn take_changes(&mut self, empty: (Vec<(u32, u32)>, Vec<u32>)) -> (Vec<(u32, u32)>, Vec<u32>) {
        let (mut nr, mut nv) = empty;
        // the next draw's buffers start at this one's size (growing from empty was a third of the cost)
        nr.reserve(self.runs.len().max(16));
        nv.reserve(self.vals.len().max(64));
        (std::mem::replace(&mut self.runs, nr), std::mem::replace(&mut self.vals, nv))
    }

    /// Forget the registers written so far (the check compares the whole model instead).
    pub fn clear_changes(&mut self) {
        self.runs.clear();
        self.vals.clear();
    }

    /// The registers `mask` marks, one each: bit `top - j` -> register `reg + j`, j < `n`, from the
    /// shadow at `offset + 4j`.
    fn runs(&mut self, mem: &mut dyn GuestMem, dev: u32, mask: u64, top: u32, reg: u32, n: u32, offset: u32) {
        // the marked bits of the field, a run of consecutive ones copied in one read
        for (start, len) in bit_runs(mask, top, n) {
            self.copy(mem, dev, reg + start, len, offset + 4 * start);
        }
    }

    /// A shader's literal constants (82343df0): the table at `header + *(header + 0x14) + 0x20`,
    /// 8-byte entries {u16 start vec4, u16 count dwords, u32 offset} up to a count of 0, each loaded
    /// from `base + offset` into the constant file at 0x4000 + 4 x start.
    fn literals(&mut self, mem: &mut dyn GuestMem, header: u32, base: u32) {
        let table = header.wrapping_add(r32(mem, header + 0x14)).wrapping_add(0x20);
        for e in 0..64 {
            let w = r32(mem, table + 8 * e);
            let (start, count) = (w >> 16, w & 0xFFFF);
            if count == 0 {
                break;
            }
            let src = base.wrapping_add(r32(mem, table + 8 * e + 4));
            // in one read, cut at the end of the constant file
            let r = 0x4000 + 4 * start;
            let n = count.min(0x400).min(0x4800u32.saturating_sub(r));
            if n > 0 {
                self.copy_from(mem, src, r, n);
            }
        }
    }

    /// A draw's flush (`draw`: all five masks, the shader commit, BaseVertexIndex `base_vertex`), or
    /// the partial one Resolve and clears run first (state groups only).
    pub fn flush(&mut self, mem: &mut dyn GuestMem, dev: u32, draw: bool, base_vertex: Option<u32>) {
        if !std::mem::replace(&mut self.seeded, true) {
            for g in GROUPS {
                self.copy(mem, dev, g.reg, g.count, g.offset);
            }
        }
        // the five masks in one read
        let mut mb = [0u8; 40];
        mem.read(dev + DIRTY, &mut mb);
        let m = |k: usize| u64::from_be_bytes(mb[8 * k..8 * k + 8].try_into().unwrap());
        let (m10, m18, m20) = (m(2), m(3), m(4));
        if std::mem::replace(&mut self.resolved, !draw) {
            self.copy(mem, dev, 0x2319, 2, 0x299C);
            self.set(0x2318, 0);
            self.set(0x231B, 0);
        }
        if draw {
            // float constants: bit 63-k = 16 registers from 4k vec4s; consecutive blocks in one read
            for (mask, reg, offset) in [(m(0), 0x4000, 0x700), (m(1), 0x4400, 0x1700)] {
                for (k, n) in bit_runs(mask, 63, 64) {
                    self.copy(mem, dev, reg + 16 * k, 16 * n, offset + 64 * k);
                }
            }
            // fetch slots: +0x10 bit 43-k = slot k (6 registers)
            for (k, n) in bit_runs(m10, 43, 32) {
                self.copy(mem, dev, 0x4800 + 6 * k, 6 * n, 0x400 + 24 * k);
            }
            if m18 >> 1 & 1 == 1 {
                self.copy(mem, dev, 0x4900, 40, 0x2700);
            }
        }
        self.runs(mem, dev, m10, 11, 0x2200, 12, 0x28B4);
        self.runs(mem, dev, m10, 48, 0x2180, 5, 0x28A0);
        self.runs(mem, dev, m18, 22, 0x2100, 21, 0x284C);
        self.runs(mem, dev, m18, 38, 0x2000, 16, 0x2800);
        self.runs(mem, dev, m18, 59, 0x2280, 21, 0x28E4);
        self.runs(mem, dev, m20, 37, 0x2300, 38, 0x2938);
        if !draw {
            return;
        }
        self.runs(mem, dev, m20, 45, 0x2380, 8, 0x29D0);
        // the shader commit (82343ff0): literals, then what it derives into the shadow and sends
        let (ps, vs) = (r32(mem, dev + DEVICE_PS), r32(mem, dev + DEVICE_VS));
        let (ps_changed, vs_changed) = (m10 >> 52 & 1 == 1, m10 >> 51 & 1 == 1);
        if ps != 0 && ps_changed {
            let base = r32(mem, ps + 0x18);
            self.literals(mem, ps + 0x28, base);
        }
        if vs != 0 && vs_changed {
            let base = r32(mem, vs + 0x1C);
            self.literals(mem, vs + 0x368, base);
        }
        if vs != 0 && (ps_changed || vs_changed) {
            let vsb = vs.wrapping_add(r32(mem, vs + 0x380)).wrapping_add(0x368);
            let psb = if ps != 0 { ps.wrapping_add(r32(mem, ps + 0x40)) } else { 0 };
            let (p8, pc) = if psb != 0 { (r32(mem, psb + 0x30), r32(mem, psb + 0x34)) } else { (0, 0) };
            let (cntl, misc) = (r32(mem, vsb + 8) | p8, r32(mem, vsb + 0xC) | pc);
            self.set(0x2180, cntl);
            self.set(0x2181, misc);
            if psb != 0 && ps_changed {
                let v = r32(mem, psb + 0x40);
                self.set(0x2182, v);
            }
        }
        if let Some(b) = base_vertex {
            self.set(0x2102, b);
        }
    }
}

/// BeginVertices (immediate-mode draws): its fetch slot 31 is written by the call itself.
const BEGIN_VERTICES: u32 = 0x8233_93D0;

/// How far a draw packet may lie past its snapshot's cursor: the runtime's flush and the draw
/// packet itself (all float constants dirty at once is ~8 KB).
const MAX_DRAW_BYTES: u32 = 0x4000;

/// The check's tally, reported at the end of a run.
#[derive(Default)]
pub struct Check {
    /// Snapshots by the guest physical address their draw's packets start at.
    pub by_addr: BTreeMap<u32, Snapshot>,
    /// Draw packets checked against a snapshot (tile passes count each time), and those with none.
    pub checked: u64,
    pub unhooked: u64,
    /// Registers that differed: register -> (draws, an example (shadow, command processor)).
    pub diffs: BTreeMap<(u32, u32), (u64, (u32, u32))>,
    /// Per draw entry: (draw packets checked, those with a state difference outside the top ALU
    /// constants).
    pub by_entry: BTreeMap<u32, (u64, u64)>,
    /// Packets that write the top ALU constants (0x43f0.., 0x47f0..), which never reach the shadow:
    /// (packet kind: 0 type-0 or the type-3 opcode, first register, count) -> (packets, inside a
    /// hooked call's packets, an example packet address, its source address for LOAD_ALU_CONSTANT).
    pub top_writes: BTreeMap<(u32, u32, u32), (u64, u64, u32, u32)>,
    /// Where the bound shaders are in the device: (0 vertex / 1 pixel, device offset of an object
    /// pointer, word offset in the object holding the microcode address) -> draw packets it held for,
    /// over `probes` draw packets.
    pub shader_hits: std::collections::HashMap<(u32, u32, u32, i32), u64>,
    pub probes: u64,
    /// Draw packets whose primitive or count isn't their snapshot's call's (packets the runtime wrote
    /// elsewhere, e.g. replayed after the call): not compared.
    pub foreign: u64,
    /// Draw packets by (command processor frame - the snapshot's frame), clamped to -2..=2.
    pub frame_gap: [u64; 5],
    /// The GPU's registers as the runtime's flushes leave them (the snapshots' source).
    pub model: Model,
    /// The packet that last wrote each register (physical address), and for a differing register
    /// an example of it: (register, entry) -> (writer packet, the hooked entry it sat in or 0).
    last_writer: std::collections::HashMap<u32, (u32, u32, u32, u32)>,
    pub writers: BTreeMap<(u32, u32), ((u32, u32, u32, u32), u32)>,
    /// Where the hooked state writers' packets start (`hooks::D3D_STATE_WRITERS`): only to name a
    /// register's writer, never paired with a draw.
    pub marks: BTreeMap<u32, u32>,
    /// Draw packets with candidates, and how often each candidate matched the command processor.
    pub cand_checked: u64,
    /// Resolve's copy draws against `Snapshot::resolve` (#171 M1b): [checked, RB_COPY_CONTROL equal,
    /// DEST_BASE equal, DEST_BASE moved by one of the device's tile origins (+0x31ac, a tile pass's
    /// predicated write), DEST_PITCH equal, DEST_INFO equal, DEST_BASE otherwise], and the first mismatches.
    pub resolve_hits: [u64; 7],
    pub resolve_examples: Vec<String>,
    pub cand_hits: [u64; 6],
    /// Per bit of the index buffer's first 8 words: draws where it equals the packet's 32-bit flag;
    /// per 2-bit field (word, shift): draws where it equals the size dword's endian bits.
    pub ib_bit32: Vec<u64>,
    pub ib_endian: Vec<u64>,
    /// Draw packets by their size dword's endian bits (0..3).
    pub endians: [u64; 4],
    /// The first DrawIndexedVertices packets (after two frames) whose RB_SURFACE_INFO differs.
    pub examples: Vec<String>,
    first_frame: u64,
    /// The fetch-constant words the bound shaders read, by (vertex, pixel shader) code pointer.
    used: std::collections::HashMap<(usize, usize), Vec<bool>>,
}

/// Which of the 192 fetch-constant words shaders `vs` and `ps` read: a texture slot t is the six
/// words from 6t, a vertex stream v the two from 2v. The runtime flushes only those, so the others
/// may hold anything in the command processor's registers.
pub fn used_fetch_words(vs: &[u32], ps: &[u32]) -> Vec<bool> {
    let mut used = vec![false; 192];
    for code in [vs, ps] {
        if code.is_empty() {
            continue;
        }
        let sh = crate::shader::Shader::new(code.to_vec());
        for t in sh.texture_consts() {
            used.iter_mut().skip(6 * t as usize).take(6).for_each(|u| *u = true);
        }
        for v in sh.vertex_fetch_consts() {
            used.iter_mut().skip(2 * v as usize).take(2).for_each(|u| *u = true);
        }
    }
    used
}

impl Check {
    /// A hooked draw entry: its snapshot, its packets starting after the cursor at physical `at`.
    pub fn hooked(&mut self, at: u32, s: Snapshot) {
        if self.by_addr.is_empty() && self.checked == 0 {
            self.first_frame = s.frame;
        }
        // the command buffer is reused: a snapshot over the same range replaces older ones there
        let stale: Vec<u32> = self.by_addr.range(at.saturating_sub(MAX_DRAW_BYTES)..at.saturating_add(MAX_DRAW_BYTES)).map(|(&a, _)| a).filter(|&a| a >= at).collect();
        for a in stale {
            self.by_addr.remove(&a);
        }
        self.clear_marks(at);
        self.by_addr.insert(at, s);
    }

    /// A hooked state writer (`hooks::D3D_STATE_WRITERS`) whose packets start at `at`.
    pub fn mark(&mut self, at: u32, entry: u32) {
        self.clear_marks(at);
        self.marks.insert(at, entry);
    }

    /// Marks from an earlier pass over this stretch of the (reused) command buffer.
    fn clear_marks(&mut self, at: u32) {
        let stale: Vec<u32> = self.marks.range(at..at.saturating_add(MAX_DRAW_BYTES)).map(|(&a, _)| a).collect();
        for a in stale {
            self.marks.remove(&a);
        }
    }

    /// A draw packet at guest physical `addr`, the command processor's registers `regs`: compared
    /// with the snapshot of the hooked draw that wrote it.
    pub fn draw(&mut self, addr: u32, init: u32, regs: &[u32], vs: &std::sync::Arc<Vec<u32>>, ps: &std::sync::Arc<Vec<u32>>, frame: u64) {
        let Some((_, s)) = self.by_addr.range(..=addr).next_back().filter(|(&a, _)| addr - a < MAX_DRAW_BYTES) else {
            self.unhooked += 1;
            return;
        };
        if s.prim_count.is_some_and(|(p, n)| (p, n) != (init & 0x3F, init >> 16)) {
            self.foreign += 1;
            return;
        }
        self.checked += 1;
        self.frame_gap[(frame as i64 - s.frame as i64).clamp(-2, 2) as usize + 2] += 1;
        // only at the copy draw itself (RB_MODECONTROL 6): the Resolve's window also holds other draws
        if let Some(want) = s.resolve.filter(|_| regs.get(0x2208).is_some_and(|m| m & 7 == 6)) {
            let got: [u32; 4] = std::array::from_fn(|k| regs.get(0x2318 + k).copied().unwrap_or(0));
            let h = &mut self.resolve_hits;
            h[0] += 1;
            h[1] += (got[0] == want[0]) as u64;
            let (got_base, want_base) = (crate::gpu::phys(got[1]), crate::gpu::phys(want[1]));
            h[2] += (got_base == want_base) as u64;
            if got_base != want_base {
                // the runtime's per-tile write: base + (y x pitch + x x 32) x bpp for tile i of +0x30b8,
                // origins as (x, y) pairs at +0x31ac
                let dw = |a: u32| s.device.get(((a - DEVICE_WORDS.0) / 4) as usize).copied().unwrap_or(0);
                let pitch = want[2] & 0x3FFF;
                let tile = (0..dw(0x30B8).min(16)).any(|i| {
                    let (x, y) = (dw(0x31AC + 8 * i), dw(0x31B0 + 8 * i));
                    got_base == crate::gpu::phys(want[1].wrapping_add(y.wrapping_mul(pitch).wrapping_add(x.wrapping_mul(32)).wrapping_mul(want[4])))
                });
                h[if tile { 3 } else { 6 }] += 1;
            }
            h[4] += (got[2] == want[2]) as u64;
            h[5] += (got[3] == want[3]) as u64;
            if (got[0] != want[0] || got[2] != want[2] || got[3] != want[3]) && self.resolve_examples.len() < 6 {
                self.resolve_examples.push(format!("resolve packet {addr:#010x}: CP {:#010x} {:#010x} {:#010x} {:#010x}, derived {:#010x} {:#010x} {:#010x} {:#010x}", got[0], got[1], got[2], got[3], want[0], want[1], want[2], want[3]));
            }
        }
        let used = self.used.entry((std::sync::Arc::as_ptr(vs) as usize, std::sync::Arc::as_ptr(ps) as usize)).or_insert_with(|| used_fetch_words(vs, ps)).clone();
        let mut i = 0;
        let mut differs = false;
        for g in GROUPS {
            for k in 0..g.count {
                let r = g.reg + k;
                // 0x2203 (HiZ) is computed in the flush; BeginVertices writes fetch slot 31 itself
                let own = r == 0x2203 || (s.entry == BEGIN_VERTICES && (0x48BA..0x48C0).contains(&r));
                if own || (0x4800..0x48C0).contains(&r) && !used[(r - 0x4800) as usize] {
                    i += 1;
                    continue;
                }
                let (shadow, cp) = (s.regs[i], regs.get(r as usize).copied().unwrap_or(0));
                if shadow != cp && r == 0x2000 && s.entry == 0x8233_9CA8 && s.frame >= self.first_frame + 2 && self.examples.len() < 8 {
                    let w = self.last_writer.get(&r).copied().unwrap_or_default();
                    let wcall = self.writer_of(w.0);
                    self.examples.push(format!(
                        "draw packet {addr:#010x} (call {:#010x} from lr {:#010x}, device {:#010x}, frame {}): model {shadow:#010x}, CP {cp:#010x}; masks {:016x} {:016x} {:016x} {:016x} {:016x}; RT0 {:#010x} depth {:#010x}; 0x2000 last written at {:#010x} ({} bytes before) in {:#010x}",
                        s.entry, s.lr, s.dev, s.frame, s.masks[0], s.masks[1], s.masks[2], s.masks[3], s.masks[4],
                        s.device.get(((0x2F88 - DEVICE_WORDS.0) / 4) as usize).copied().unwrap_or(0),
                        s.device.get(((0x2F98 - DEVICE_WORDS.0) / 4) as usize).copied().unwrap_or(0),
                        w.0, addr.wrapping_sub(w.0) as i32, wcall));
                }
                if shadow != cp {
                    let e = self.diffs.entry((s.entry, r)).or_insert((0, (shadow, cp)));
                    e.0 += 1;
                    if e.0 == 1 {
                        let w = self.last_writer.get(&r).copied().unwrap_or_default();
                        let inside = self.writer_of(w.0);
                        self.writers.insert((s.entry, r), (w, inside));
                    }
                    // the top ALU constants never reach the shadow (written into the command buffer)
                    differs |= !(0x43F0..0x4400).contains(&r) && !(0x47F0..0x4800).contains(&r);
                }
                i += 1;
            }
        }
        let e = self.by_entry.entry(s.entry).or_default();
        e.0 += 1;
        e.1 += differs as u64;
    }

    /// The hooked call (draw entry or state writer) whose packets the one at `addr` is among, or 0.
    pub fn writer_of(&self, addr: u32) -> u32 {
        let d = self.by_addr.range(..=addr).next_back().map(|(&a, s)| (a, s.entry));
        let w = self.marks.range(..=addr).next_back().map(|(&a, &e)| (a, e));
        match d.max(w) {
            Some((a, e)) if addr - a < MAX_DRAW_BYTES => e,
            _ => 0,
        }
    }

    /// A packet at physical `addr` writing `count` registers from `base` (from memory at `src` for
    /// LOAD_ALU_CONSTANT): tallied when it touches the top ALU constants.
    pub fn const_write(&mut self, kind: u32, base: u32, count: u32, addr: u32, src: u32) {
        if base < 0x4000 {
            for r in base..base + count {
                self.last_writer.insert(r, (addr, kind, base, count));
            }
        }
        let top = |lo: u32| base < lo + 16 && base + count > lo;
        if !(top(0x43F0) || top(0x47F0)) {
            return;
        }
        let inside = self.by_addr.range(..=addr).next_back().is_some_and(|(&a, _)| addr - a < MAX_DRAW_BYTES);
        let e = self.top_writes.entry((kind, base, count)).or_insert((0, 0, addr, src));
        e.0 += 1;
        e.1 += inside as u64;
    }

    /// For the first `SHADER_PROBES` draw packets: every device word of the draw's snapshot that
    /// points at an object holding the microcode address the command processor bound (`vs`, `ps`:
    /// IM_LOAD addresses), tallied by where it sits.
    /// The draw packet at `addr` against its snapshot's candidate formulas: the bound shaders
    /// ((address, dwords) of the last IM_LOADs) and the packet's index base.
    pub fn check_candidates(&mut self, addr: u32, vs: (u32, u32), ps: (u32, u32), index_base: u32, init: u32, size: u32) {
        let Some((_, s)) = self.by_addr.range(..=addr).next_back().filter(|(&a, _)| addr - a < MAX_DRAW_BYTES) else { return };
        let Some(c) = s.cand else { return };
        let phys = |a: u32| crate::gpu::phys(a & !3);
        self.cand_checked += 1;
        let hit = [phys(c[0]) == phys(vs.0), c[1] == vs.1, phys(c[2]) == phys(ps.0), c[3] == ps.1, phys(c[4]) == phys(index_base), phys(c[5]) == phys(index_base)];
        for (k, h) in hit.iter().enumerate() {
            self.cand_hits[k] += *h as u64;
        }
        let (idx32, endian) = (init >> 11 & 1, size >> 30);
        self.endians[endian as usize] += 1;
        self.ib_bit32.resize(256, 0);
        self.ib_endian.resize(256, 0);
        for w in 0..8 {
            for b in 0..32 {
                let v = s.ib_words[w] >> b;
                self.ib_bit32[32 * w + b] += (v & 1 == idx32) as u64;
                self.ib_endian[32 * w + b] += (v & 3 == endian) as u64;
            }
        }
    }

    pub fn find_shaders(&mut self, mem: &mut impl crate::backend::CpMem, addr: u32, vs: u32, ps: u32) {
        if self.probes >= SHADER_PROBES {
            return;
        }
        let Some((_, s)) = self.by_addr.range(..=addr).next_back().filter(|(&a, _)| addr - a < MAX_DRAW_BYTES) else { return };
        self.probes += 1;
        let phys = |a: u32| crate::gpu::phys(a & !3);
        let mut hits = Vec::new();
        for (i, &p) in s.device.iter().enumerate() {
            if !(0x3000_0000..0xE000_0000).contains(&p) || p & 3 != 0 {
                continue;
            }
            for j in 0..64u32 {
                let w = mem.read32(p.wrapping_add(4 * j));
                for (kind, code) in [(0, vs), (1, ps)] {
                    // the microcode address, or one a little below it (a header before the code)
                    let delta = phys(code).wrapping_sub(phys(w)) as i32;
                    if code != 0 && w > 0x1000 && (0..0x400).contains(&delta) {
                        hits.push((kind, DEVICE_WORDS.0 + 4 * i as u32, j, delta));
                    }
                }
            }
        }
        for h in hits {
            *self.shader_hits.entry(h).or_default() += 1;
        }
    }

    pub fn report(&self) -> String {
        let mut s = format!("hle check: {} draw packets checked, {} without a hooked draw, {} not their call's draw; {} registers differed", self.checked, self.unhooked, self.foreign, self.diffs.len());
        s.push_str(&format!("\n  draw packets by frames since their call [-2, -1, 0, 1, 2+]: {:?}", self.frame_gap));
        for (entry, (n, d)) in &self.by_entry {
            s.push_str(&format!("\n  entry {entry:#010x}: {n} draw packets, {d} with other state differences"));
        }
        let mut top: Vec<_> = self.top_writes.iter().collect();
        top.sort_by_key(|(_, (n, ..))| std::cmp::Reverse(*n));
        for ((kind, base, count), (n, inside, at, src)) in top.iter().take(12) {
            s.push_str(&format!("\n  top-constant packet kind {kind:#04x} regs {base:#06x}+{count}: {n} ({inside} inside a hooked call's packets), e.g. at {at:#010x} from {src:#010x}"));
        }
        let h = self.resolve_hits;
        let k: Vec<u64> = crate::hooks::RESOLVE_KINDS.iter().map(|a| a.load(std::sync::atomic::Ordering::Relaxed)).collect();
        s.push_str(&format!("\n  resolve calls {}: with a clear {}, under tiling {}, mip/slice {}, plain copies {}", k[0], k[1], k[2], k[3], k[4]));
        s.push_str(&format!("\n  resolve copies over {} packets: RB_COPY_CONTROL {}, DEST_BASE equal {} (moved by a tile origin {}, otherwise {}), DEST_PITCH {}, DEST_INFO {}", h[0], h[1], h[2], h[3], h[6], h[4], h[5]));
        for e in &self.resolve_examples {
            s.push_str(&format!("\n    {e}"));
        }
        s.push_str(&format!("\n  candidates over {} draw packets: VS address {}, VS dwords {}, PS address {}, PS dwords {}, index base (16-bit) {}, (32-bit) {}", self.cand_checked, self.cand_hits[0], self.cand_hits[1], self.cand_hits[2], self.cand_hits[3], self.cand_hits[4], self.cand_hits[5]));
        if !self.ib_bit32.is_empty() {
            let best = |v: &Vec<u64>| { let mut i: Vec<usize> = (0..v.len()).collect(); i.sort_by_key(|&k| std::cmp::Reverse(v[k])); i.into_iter().take(4).map(|k| format!("word {} bit {}: {}", k / 32, k % 32, v[k])).collect::<Vec<_>>().join(", ") };
            s.push_str(&format!("\n  index buffer: the 32-bit flag best matches {}; the endian bits {}; packets by endian 0..3: {:?}", best(&self.ib_bit32), best(&self.ib_endian), self.endians));
        }
        for e in &self.examples {
            s.push_str(&format!("\n  example: {e}"));
        }
        let mut sh: Vec<_> = self.shader_hits.iter().collect();
        sh.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        for ((kind, off, j, delta), n) in sh.iter().take(12) {
            s.push_str(&format!("\n  bound {} shader: device +{off:#x} -> object word {j} (+{delta:#x}): {n} of {} draw packets", ["vertex", "pixel"][*kind as usize], self.probes));
        }
        let mut worst: Vec<_> = self.diffs.iter().collect();
        worst.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
        // Resolve's copy draw has its own state (M1b): left out of the list
        for ((entry, r), (n, (a, b))) in worst.iter().filter(|((e, r), _)| *e != 0x8234_02F8 && !(0x43F0..0x4400).contains(r) && !(0x47F0..0x4800).contains(r)).take(40) {
            let ((w, kind, base, count), inside) = self.writers.get(&(*entry, *r)).copied().unwrap_or_default();
            s.push_str(&format!("\n  {entry:#010x} reg {r:#06x}: {n} draws (e.g. shadow {a:#010x}, command processor {b:#010x}; last written by the packet at {w:#010x} (kind {kind:#04x}, {base:#06x}+{count}), in {})", if inside == 0 { "no hooked call".to_string() } else { format!("{inside:#010x}") }));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_records_are_taken_put_back_and_dropped_by_frame() {
        let mut d = Draws::default();
        let rec = |frame, v| HleDraw { vals: vec![v], frame, ..Default::default() };
        assert_eq!((d.push(rec(0, 1)), d.push(rec(0, 2)), d.push(rec(1, 3))), (0, 1, 2));
        let r = d.take(1).unwrap();
        assert_eq!(r.vals, [2]);
        assert!(d.take(1).is_none(), "taken");
        d.put(1, r);
        assert_eq!(d.take(1).unwrap().vals, [2], "put back for the next tile pass");
        d.drop_before(1);
        assert!(d.take(0).is_none());
        assert_eq!(d.take(2).unwrap().vals, [3], "ids survive the drop");
        assert_eq!(d.push(rec(2, 4)), 3);
        // the dropped record's buffers come back empty, with their capacity
        let (runs, vals) = d.buffers();
        assert!(runs.is_empty() && vals.is_empty() && vals.capacity() >= 1);
        d.insert(9, rec(2, 5));
        assert_eq!((d.take(9).unwrap().vals, d.next()), (vec![5], 10));
    }

    /// A save state keeps the ring (#171): after a load the same ids name the same records, a
    /// record already drawn stays gone, new records continue the ids, and the bytes are bincode's.
    #[test]
    fn draw_records_survive_a_save_state() {
        let mut d = Draws::default();
        let rec = |v| HleDraw { runs: vec![(0x2000, 1)], vals: vec![v], vs: Some((0x1000, 8)), init: v, frame: 3, ..Default::default() };
        d.insert(40, rec(1));
        d.push(rec(2));
        d.push(rec(3));
        d.take(41);
        let bytes = bincode::serialize(&Some(d.saved())).unwrap();
        let (first, ring): (u32, Vec<Option<HleDraw>>) = bincode::deserialize::<Option<_>>(&bytes).unwrap().unwrap();
        let mut l = Draws::restored(first, ring);
        let r = l.take(40).unwrap();
        assert_eq!((r.runs, r.vals, r.vs, r.init, r.frame), (vec![(0x2000, 1)], vec![1], Some((0x1000, 8)), 1, 3));
        assert!(l.take(41).is_none(), "drawn before the save");
        assert_eq!(l.take(42).unwrap().vals, [3]);
        assert_eq!(l.push(rec(4)), 43);
        // an older state has no records: the load reads None
        assert!(bincode::deserialize::<Option<(u32, Vec<Option<HleDraw>>)>>(&bincode::serialize(&None::<(u32, Vec<Option<HleDraw>>)>).unwrap()).unwrap().is_none());
    }

    /// bit_runs: runs of set bits, item j = bit top - j, within the field only.
    #[test]
    fn bit_runs_find_the_runs_of_marked_items() {
        let v = |mask, top, n| bit_runs(mask, top, n).collect::<Vec<_>>();
        assert_eq!(v(0, 63, 64), vec![]);
        assert_eq!(v(u64::MAX, 63, 64), vec![(0, 64)]);
        assert_eq!(v(1 << 63 | 1 << 62 | 1 << 60, 63, 64), vec![(0, 2), (3, 1)]);
        assert_eq!(v(1, 63, 64), vec![(63, 1)]);
        // +0x10's fetch slots: bits 43..12 (slot k = bit 43 - k); the bits around them are ignored
        assert_eq!(v(1 << 43 | 1 << 42 | 1 << 12 | 1 << 11 | 1 << 44, 43, 32), vec![(0, 2), (31, 1)]);
        // a 12-bit field at the bottom (0x2200.., bit 11 - j)
        assert_eq!(v(0b1001_0000_0011, 11, 12), vec![(0, 1), (3, 1), (10, 2)]);
    }

    #[test]
    fn groups_do_not_overlap_in_the_device_or_the_register_file() {
        let mut dev: Vec<(u32, u32)> = GROUPS.iter().map(|g| (g.offset, g.offset + 4 * g.count)).collect();
        dev.sort();
        assert!(dev.windows(2).all(|w| w[0].1 <= w[1].0), "device ranges overlap: {dev:x?}");
        let mut regs: Vec<(u32, u32)> = GROUPS.iter().map(|g| (g.reg, g.reg + g.count)).collect();
        regs.sort();
        assert!(regs.windows(2).all(|w| w[0].1 <= w[1].0), "register ranges overlap: {regs:x?}");
    }

    /// The model copies exactly what the dirty masks mark, from where the shadow keeps it: a float
    /// constant block, a fetch slot, one register of the 0x2200 and 0x2300 groups; the partial flush
    /// leaves constants alone; BaseVertexIndex comes from the call.
    #[test]
    fn model_copies_what_the_dirty_masks_mark() {
        let mut mem = crate::mem::Memory::new();
        let dev = 0x4000_0000u32;
        for i in 0..0x3400u32 / 4 {
            mem.write32(dev + 4 * i, 0x1000_0000 + i); // every shadow word names its offset
        }
        let set64 = |mem: &mut crate::mem::Memory, off: u32, v: u64| {
            mem.write32(dev + off, (v >> 32) as u32);
            mem.write32(dev + off + 4, v as u32);
        };
        for k in 0..5 {
            set64(&mut mem, 8 * k, 0);
        }
        mem.write32(dev + DEVICE_PS, 0);
        mem.write32(dev + DEVICE_VS, 0);
        set64(&mut mem, 0x00, 1 << (63 - 2)); // VS c8..c11 = regs 0x4020..0x402f
        set64(&mut mem, 0x10, 1 << (43 - 3) | 1 << (11 - 5)); // fetch slot 3, reg 0x2205
        set64(&mut mem, 0x20, 1 << (37 - 1)); // reg 0x2301
        let mut model = Model { seeded: true, ..Model::default() }; // no seeding: only the marked groups
        model.flush(&mut mem, dev, false, None);
        assert_eq!(model.regs[0x4020], 0, "the partial flush sends no constants");
        assert_eq!(model.regs[0x2205], 0x1000_0000 + (0x28B4 + 4 * 5) / 4);
        model.flush(&mut mem, dev, true, Some(7));
        assert_eq!(model.regs[0x4020], 0x1000_0000 + (0x700 + 64 * 2) / 4);
        assert_eq!(model.regs[0x402F], 0x1000_0000 + (0x700 + 64 * 2 + 60) / 4);
        assert_eq!((model.regs[0x401F], model.regs[0x4030]), (0, 0), "only that block");
        assert_eq!(model.regs[0x4800 + 18], 0x1000_0000 + (0x400 + 24 * 3) / 4);
        assert_eq!(model.regs[0x2301], 0x1000_0000 + (0x2938 + 4) / 4);
        assert_eq!((model.regs[0x2300], model.regs[0x2204]), (0, 0));
        assert_eq!(model.regs[0x2102], 7);
    }

    /// After a partial flush (Resolve's or a clear's), the next flush carries Resolve's copy
    /// registers: RB_COPY_DEST_BASE / PITCH from the shadow (+0x299c), RB_COPY_CONTROL and
    /// DEST_INFO reset to 0, as the runtime's Resolve left them; a draw flush after a draw doesn't.
    #[test]
    fn model_sends_resolves_copy_registers_once_after_a_partial_flush() {
        let mut mem = crate::mem::Memory::new();
        let dev = 0x4000_0000u32;
        for i in 0..0x3400u32 / 4 {
            mem.write32(dev + 4 * i, 0x1000_0000 + i);
        }
        for k in 0..10 {
            mem.write32(dev + 4 * k, 0); // clean masks
        }
        mem.write32(dev + DEVICE_PS, 0);
        mem.write32(dev + DEVICE_VS, 0);
        let mut model = Model { seeded: true, ..Model::default() };
        model.regs[0x2318] = 0x55;
        model.regs[0x231B] = 0x66;
        model.flush(&mut mem, dev, false, None);
        let _ = model.take_changes(Default::default());
        model.flush(&mut mem, dev, true, None);
        let (base, pitch) = (0x1000_0000 + 0x299C / 4, 0x1000_0000 + 0x29A0 / 4);
        assert_eq!(&model.regs[0x2318..0x231C], &[0, base, pitch, 0]);
        let (runs, vals) = model.take_changes(Default::default());
        assert_eq!(runs, [(0x2319, 2), (0x2318, 1), (0x231B, 1)]);
        assert_eq!(vals, [base, pitch, 0, 0]);
        model.flush(&mut mem, dev, true, None);
        assert!(model.take_changes(Default::default()).0.is_empty(), "draw after draw: nothing");
    }

    /// The shader commit's part of the model: with the shaders marked changed (+0x10 bits 51, 52), each
    /// shader's literal table (header + *(header + 0x14) + 0x20: {u16 start vec4, u16 count, offset})
    /// loads its constants from the shader's memory, and SQ_PROGRAM_CNTL / CONTEXT_MISC /
    /// INTERPOLATOR_CNTL come from the VS variant block and the PS block; unmarked, nothing moves.
    #[test]
    fn model_loads_shader_literals_and_program_control() {
        let mut mem = crate::mem::Memory::new();
        let (dev, ps, vs) = (0x4000_0000u32, 0x4100_0000u32, 0x4200_0000u32);
        mem.write32(dev + DEVICE_PS, ps);
        mem.write32(dev + DEVICE_VS, vs);
        // PS: block at PS + *(PS+0x40); header PS+0x28 with its table 0x40 further; literals at *(PS+0x18)
        mem.write32(ps + 0x40, 0x100);
        mem.write32(ps + 0x100 + 0x30, 0x0000_0010); // SQ_PROGRAM_CNTL's PS part
        mem.write32(ps + 0x100 + 0x34, 0x0000_0200); // SQ_CONTEXT_MISC's
        mem.write32(ps + 0x100 + 0x40, 0x0000_0777); // SQ_INTERPOLATOR_CNTL
        mem.write32(ps + 0x28 + 0x14, 0x20);
        let table = ps + 0x28 + 0x20 + 0x20;
        mem.write32(table, 256 << 16 | 4); // c256 (the PS bank), 4 words, offset 0
        mem.write32(table + 4, 0);
        mem.write32(table + 8, 511 << 16 | 8); // c511, 8 words from offset 0x10: cut at the file's end
        mem.write32(table + 12, 0x10);
        mem.write32(table + 16, 0); // count 0 ends the table
        mem.write32(ps + 0x18, 0x4300_0000);
        for k in 0..12 {
            mem.write32(0x4300_0000 + 4 * k, 0x3F80_0000 + k);
        }
        // VS: variant 0's block at VS + *(VS+0x380) + 0x368; an empty literal table
        mem.write32(vs + 0x380, 0x40);
        mem.write32(vs + 0x368 + 0x40 + 8, 0x0000_0001);
        mem.write32(vs + 0x368 + 0x40 + 0xC, 0x0000_0004);
        mem.write32(vs + 0x368 + 0x14, 0x10);
        let set64 = |mem: &mut crate::mem::Memory, off: u32, v: u64| {
            mem.write32(dev + off, (v >> 32) as u32);
            mem.write32(dev + off + 4, v as u32);
        };
        for k in 0..5 {
            set64(&mut mem, 8 * k, 0);
        }
        let mut model = Model { seeded: true, ..Model::default() };
        model.flush(&mut mem, dev, true, Some(0));
        assert_eq!(model.regs[0x4400], 0, "shaders not marked changed: no literals");
        set64(&mut mem, 0x10, 1 << 52 | 1 << 51);
        model.flush(&mut mem, dev, true, Some(0));
        assert_eq!(&model.regs[0x4400..0x4404], &[0x3F80_0000, 0x3F80_0001, 0x3F80_0002, 0x3F80_0003], "PS literals at c256");
        assert_eq!((&model.regs[0x47FC..0x4800], model.regs[0x4800]), (&[0x3F80_0004, 0x3F80_0005, 0x3F80_0006, 0x3F80_0007][..], 0), "c511 stops at the constant file's end");
        assert_eq!((model.regs[0x2180], model.regs[0x2181], model.regs[0x2182]), (0x11, 0x204, 0x777));
    }

    /// A draw packet finds the snapshot of the call that wrote it, again on a second tile pass; a
    /// packet with no hooked call before it (or too far past one) counts as unhooked.
    #[test]
    fn draw_packets_find_their_snapshot_by_address() {
        let total: u32 = GROUPS.iter().map(|g| g.count).sum();
        let mut regs = vec![0u32; 0x4A00];
        regs[0x2000] = 7;
        let mut c = Check::default();
        let none = std::sync::Arc::new(Vec::new()); // no shader: no fetch words compared
        let mut shadow = vec![0u32; total as usize];
        shadow[192 + 2048 + 64] = 7; // 0x2000: the first register after the fetch, float and bool/loop groups
        shadow[192] = 1; // 0x4000 differs
        c.hooked(0x1000, Snapshot { entry: 0, frame: 0, prim_count: None, lr: 0, dev: 0, masks: [0; 5], cand: None, ib_words: [0; 8], resolve: None, regs: shadow.clone(), device: Vec::new() });
        c.hooked(0x2000, Snapshot { entry: 0, frame: 0, prim_count: None, lr: 0, dev: 0, masks: [0; 5], cand: None, ib_words: [0; 8], resolve: None, regs: vec![0; total as usize], device: Vec::new() });
        c.draw(0x0800, 0, &regs, &none, &none, 0); // before any snapshot
        c.draw(0x1100, 0, &regs, &none, &none, 0); // the first call's draw
        c.draw(0x1100, 0, &regs, &none, &none, 0); // its second tile pass
        c.draw(0x2010, 0, &regs, &none, &none, 0); // the second call's draw: 0x2000 differs there (shadow 0, CP 7)
        c.draw(0x2000 + MAX_DRAW_BYTES, 0, &regs, &none, &none, 0); // far past it
        assert_eq!((c.checked, c.unhooked), (3, 2));
        assert_eq!(c.diffs[&(0, 0x4000)], (2, (1, 0)));
        assert_eq!(c.diffs[&(0, 0x2000)], (1, (0, 7)));
        // a new call over the same buffer range replaces the old snapshot there
        c.hooked(0x1000, Snapshot { entry: 0, frame: 0, prim_count: None, lr: 0, dev: 0, masks: [0; 5], cand: None, ib_words: [0; 8], resolve: None, regs: vec![0; total as usize], device: Vec::new() });
        assert_eq!(c.by_addr.len(), 1);
    }
}
