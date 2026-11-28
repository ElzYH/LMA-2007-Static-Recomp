//! `guest::tune`'s lookups and rewrites, which the recompiler (`at`, `sites`), the mod loader
//! (`by_name`, `with_imm`) and the runtime (`reset` between sessions) rely on. The table's own
//! consistency (ranges, overlaps, MODS.md) is tested next to it in `tune.rs`.

use guest::tune::{at, by_name, imm, reset, sites, tune, with_imm, Kind, TUNABLES, TUNE};
use std::sync::atomic::Ordering::Relaxed;

/// Every instruction site of an `Imm` entry (its own and the `also` ones) maps back to it, only
/// with its vanilla word: a different word at the same address isn't the game's instruction.
#[test]
fn at_finds_each_site_with_its_vanilla_word_only() {
    for (i, t) in TUNABLES.iter().enumerate() {
        let Kind::Imm(w) = t.kind else {
            assert_eq!(at(t.site, 0), None, "{}: a data entry has no instruction site", t.name);
            continue;
        };
        for (site, word) in sites(t) {
            assert_eq!(at(site, word), Some(i), "{} at {site:#x}", t.name);
            assert_eq!(at(site, word ^ 1), None, "{} at {site:#x}: another word", t.name);
            assert_eq!(at(site + 4, word), None, "{}: the next word's address", t.name);
        }
        assert_eq!(sites(t)[0], (t.site, w), "{}: its own site comes first", t.name);
        assert_eq!(sites(t).len(), 1 + t.also.len(), "{}", t.name);
    }
}

#[test]
fn by_name_finds_each_entry_and_nothing_else() {
    for (i, t) in TUNABLES.iter().enumerate() {
        assert_eq!(by_name(t.name), Some(i));
    }
    assert_eq!(by_name(""), None);
    assert_eq!(by_name("no_such_tunable"), None);
    if let Some(t) = TUNABLES.first() {
        assert_eq!(by_name(&t.name.to_uppercase()), None, "names are case-sensitive");
    }
}

/// A mod's value goes into the instruction's low 16 bits and reads back the same through `imm`,
/// at both ends of the entry's range; the opcode and registers stay.
#[test]
fn with_imm_round_trips_over_each_range() {
    for t in TUNABLES {
        let Kind::Imm(w) = t.kind else { continue };
        assert_eq!(with_imm(w, imm(w)), w, "{}: the vanilla value rewrites to the vanilla word", t.name);
        for v in [t.min, t.max, imm(w)] {
            let nw = with_imm(w, v);
            assert_eq!(nw & 0xFFFF_0000, w & 0xFFFF_0000, "{}: opcode and registers kept", t.name);
            assert_eq!(imm(nw), v, "{}: {v} reads back", t.name);
        }
    }
}

/// `reset` puts every slot back to the game's value (a new session after a modded one).
/// The only test in this binary that writes `TUNE`, so parallel tests can't see its values.
#[test]
fn reset_restores_every_vanilla_value() {
    for (i, t) in TUNABLES.iter().enumerate() {
        let v = if t.max > t.min { t.max } else { t.min };
        TUNE[i].store(v.wrapping_add(1), Relaxed);
    }
    reset();
    for (i, t) in TUNABLES.iter().enumerate() {
        assert_eq!(tune(i), imm(t.word()) as i64, "{}", t.name);
    }
}
