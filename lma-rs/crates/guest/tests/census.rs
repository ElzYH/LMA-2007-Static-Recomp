//! A local-only census (ignored by default; needs your own game image, never committed): every
//! instruction word of the game's code run once through the interpreter on a fresh CPU, and the
//! mnemonics it reports as unimplemented, with their site counts and first pc. The recompiler sends
//! whatever it doesn't lower to this interpreter, so a gap here stops the game if that site runs.
//!
//! `lma-cli xex-info default.xex --dump-image <img.bin>`, then
//! `LMA_CENSUS_IMAGE=<img.bin> cargo test --release -p guest --test census -- --ignored --nocapture`
//! (the image's base is 0x82000000; `LMA_CENSUS_TEXT=<start>:<size>` overrides .text's range).

use guest::cpu::{Cpu, Stop};
use guest::mem::Memory;

#[test]
#[ignore]
fn every_instruction_of_the_game_is_implemented() {
    let Some(path) = std::env::var_os("LMA_CENSUS_IMAGE") else {
        eprintln!("LMA_CENSUS_IMAGE unset: skipped");
        return;
    };
    let img = std::fs::read(path).expect("the image");
    let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap();
    let (start, size) = std::env::var("LMA_CENSUS_TEXT").ok().and_then(|t| t.split_once(':').map(|(a, b)| (hex(a), hex(b)))).unwrap_or((0x820C_0000, 0x61_F264));
    let mut m = Memory::new();
    let mut gaps: std::collections::BTreeMap<String, (u32, u32)> = Default::default();
    let mut seen = std::collections::HashSet::new();
    let (mut words, mut ran) = (0u32, 0u32);
    for pc in (start..start + size).step_by(4) {
        let at = (pc - 0x8200_0000) as usize;
        let w = u32::from_be_bytes(img[at..at + 4].try_into().unwrap());
        words += 1;
        let Some(name) = ppc::mnemonic(w) else { continue };
        // one run per distinct word: the interpreter's result only depends on the word
        if !seen.insert(w) {
            if let Some(g) = gaps.get_mut(name) {
                g.0 += 1;
            }
            continue;
        }
        ran += 1;
        let mut c = Cpu::default();
        c.pc = pc;
        c.gpr[1] = 0x7000_0000;
        // a panic is a gap too (named apart): one bad word mustn't end the census
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c.exec(&mut m, w)));
        let gap = match r {
            Err(_) => Some(format!("{name} (panicked)")),
            Ok(Err(Stop::Unimplemented { mnemonic, .. })) => Some(mnemonic.unwrap_or(name).to_string()),
            Ok(_) => None,
        };
        if let Some(g) = gap {
            gaps.entry(g).or_insert((0, pc)).0 += 1;
        }
    }
    eprintln!("{words} words, {ran} distinct decoded words run; unimplemented: {}", gaps.len());
    for (n, (sites, first)) in &gaps {
        eprintln!("  {n}: {sites} sites, first at {first:#010x}");
    }
}
