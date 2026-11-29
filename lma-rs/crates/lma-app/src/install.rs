//! First run (#766 b): when no game is configured, the launcher asks for the player's own disc.
//! Dropping a disc image (.iso), a Games-on-Demand package (its title folder or header file) or a
//! folder holding `default.xex` onto the window starts the install: a folder is used where it is,
//! an image or package is extracted (`lma_data::disc`) into the app's data folder, next to the
//! config file, with its progress on the launcher. Once done the game folder is remembered in the
//! config and the launcher shows the versions as usual. Nothing from the game ships with the app.

use bevy::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Where an install stands; shared with the worker thread.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Waiting for the player to drop their disc.
    Idle,
    /// Reading `from`: `done` of `total` bytes extracted.
    Working { from: String, done: u64, total: u64 },
    /// Decoding the game's sound once (`audio_cache_dir`): `done` of `total` files.
    Caching { done: usize, total: usize },
    /// The game folder (holds default.xex).
    Done(PathBuf),
    /// What went wrong; the player can drop something else.
    Failed(String),
}

#[derive(Resource, Clone)]
pub struct Install(pub Arc<Mutex<State>>);

impl Default for Install {
    fn default() -> Self {
        Install(Arc::new(Mutex::new(State::Idle)))
    }
}

/// The folder an extracted disc goes to: `game/` next to the config file.
pub fn install_dir() -> Option<PathBuf> {
    crate::config::path().and_then(|p| p.parent().map(|d| d.join("game")))
}

/// The decoded-audio cache the install builds (`runtime::xact_cache`, #824): every XMA wave of
/// the disc decoded once, next to the config file, so native audio (#828) never decodes during
/// play. `use_audio_cache` hands it to the runtime.
pub fn audio_cache_dir() -> Option<PathBuf> {
    crate::config::path().and_then(|p| p.parent().map(|d| d.join("audio-cache")))
}

/// Point the runtime at the install's audio cache, when there is one and LMA_AUDIO_CACHE isn't set.
pub fn use_audio_cache() {
    if std::env::var_os("LMA_AUDIO_CACHE").is_none() {
        if let Some(dir) = audio_cache_dir().filter(|d| d.is_dir()) {
            runtime::native_audio::set_audio_cache(dir);
        }
    }
}

/// Build the audio cache for the game in `game` into `out` (one commentary language, the one
/// native audio plays: LMA_AUDIO_LANGUAGE, default Data_01), with progress in `state`. A cache that
/// is already there is kept. Errors are reported and the install still succeeds: native audio
/// then decodes on demand.
fn build_audio_cache(game: &Path, out: &Path, state: &Mutex<State>) {
    if out.is_dir() {
        return;
    }
    let language = std::env::var("LMA_AUDIO_LANGUAGE").unwrap_or_else(|_| "Data_01".into());
    let tmp = out.with_extension("part");
    let _ = std::fs::remove_dir_all(&tmp);
    let res = runtime::xact_cache::build(game, Some(&language), &tmp, &|done, total| *state.lock().unwrap() = State::Caching { done, total });
    match res {
        // nothing decoded (no sound banks found): no cache, rather than an empty one that hides them
        Ok(sum) if sum.waves == 0 => {
            let _ = std::fs::remove_dir_all(&tmp);
            eprintln!("install: no sound banks to decode; native audio decodes as it plays");
        }
        Ok(_) => {
            if let Err(e) = std::fs::rename(&tmp, out) {
                eprintln!("install: the audio cache couldn't be put in place ({e})");
            }
        }
        Err(e) => eprintln!("install: the audio cache wasn't built ({e}); native audio decodes as it plays"),
    }
}

/// A progress bar for the setup screens: `[#####-----]  50%`.
pub(crate) fn bar(pct: u64) -> String {
    let pct = pct.min(100) as usize;
    let filled = pct * 30 / 100;
    format!("[{}{}]  {pct}%", "#".repeat(filled), "-".repeat(30 - filled))
}

/// Minutes and seconds since the first run began (the install or the build), ticking every second
/// so the screen never looks stuck while a step has no measure of its own.
pub(crate) fn clock() -> String {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let s = START.get_or_init(std::time::Instant::now).elapsed().as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

/// The launcher's text for the install: what to do, or how far it has got.
pub fn note(state: &State) -> String {
    const ASK: &str = "Drop your LMA Manager 2007 (Xbox 360) game here,\nor press Enter (A on a pad) to find it.\n\nWorks with .iso, .zip, .7z, .rar,\na Games-on-Demand folder or a game folder.";
    let pct = |done: u64, total: u64| if total > 0 { done * 100 / total } else { 0 };
    match state {
        State::Idle => format!("Welcome!\n\n{ASK}"),
        State::Working { from, done, total } => format!("Copying {from}\n\n{}   {}\n\nFirst time only.", bar(pct(*done, *total)), clock()),
        State::Caching { done, total } => format!("Getting the sound ready\n\n{}   {}\n\nFirst time only.", bar(pct(*done as u64, *total as u64)), clock()),
        State::Done(_) => "Copied.".into(),
        State::Failed(e) => format!("That didn't work: {e}\n\n{ASK}"),
    }
}

/// The install itself (run on its own thread): a .zip, .7z or .rar is unpacked first (`unpack`)
/// and the disc inside it used; a folder holding default.xex is used as is, anything else is
/// opened as a disc and extracted to `dest`; then the game's sound is decoded into `cache` when
/// given (`audio_cache_dir`). The state ends Done or Failed.
pub fn run(source: &Path, dest: &Path, cache: Option<&Path>, state: &Mutex<State>) {
    let set = |s: State| *state.lock().unwrap() = s;
    let from = source.file_name().map_or_else(|| source.display().to_string(), |n| n.to_string_lossy().into_owned());
    let Some(kind) = archive_kind(source) else {
        return install_disc(source, &from, dest, cache, state);
    };
    // the archive is unpacked beside the game folder, and that copy removed once installed
    let work = dest.with_file_name("unpacked");
    let _ = std::fs::remove_dir_all(&work);
    let label = from.clone();
    set(State::Working { from: label.clone(), done: 0, total: 0 });
    let found = unpack(kind, source, &work, &|done, total| set(State::Working { from: label.clone(), done, total }))
        .and_then(|()| find_disc(&work).ok_or_else(|| format!("{from} has no LMA Manager 2007 disc in it (an .iso, a Games-on-Demand package or a folder with default.xex)")));
    match found {
        Err(e) => set(State::Failed(e)),
        // a game folder in the archive becomes the game folder itself (a move, not a copy)
        Ok(inner) if inner.join("default.xex").is_file() => {
            let _ = std::fs::remove_dir_all(dest);
            let moved = dest.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::rename(&inner, dest));
            match moved {
                Ok(()) => install_disc(dest, &from, dest, cache, state),
                Err(e) => set(State::Failed(format!("{}: {e}", dest.display()))),
            }
        }
        Ok(inner) => install_disc(&inner, &from, dest, cache, state),
    }
    let _ = std::fs::remove_dir_all(&work);
}

/// A disc, a Games-on-Demand package or a game folder: checked (`check_game`, `check_complete`)
/// and, unless it's a folder, extracted to `dest`.
fn install_disc(source: &Path, from: &str, dest: &Path, cache: Option<&Path>, state: &Mutex<State>) {
    let set = |s: State| *state.lock().unwrap() = s;
    let mut disc = match lma_data::disc::Disc::open(source) {
        Ok(d) => d,
        Err(e) => return set(State::Failed(other_disc(source).map_or_else(|| e.to_string(), |what| format!("{from} is {what}: this needs the Xbox 360 disc of LMA Manager 2007")))),
    };
    let entries = match disc.entries() {
        Ok(e) => e,
        Err(e) => return set(State::Failed(e.to_string())),
    };
    if disc.kind() == lma_data::disc::Kind::Folder {
        if let Err(e) = check_game(&source.join("default.xex")).and_then(|()| check_complete(&entries)) {
            return set(State::Failed(e));
        }
        if let Some(out) = cache {
            build_audio_cache(source, out, state);
        }
        return set(State::Done(source.to_path_buf()));
    }
    // the game's own file first: another game or build is turned away before the whole disc is read
    let xex = disc.extract(dest, |e| e.path.eq_ignore_ascii_case("default.xex"), |_, _| {});
    let checked = match xex {
        Ok(_) if dest.join("default.xex").is_file() => check_game(&dest.join("default.xex")).and_then(|()| check_complete(&entries)),
        Ok(_) => Err(format!("{from} has no default.xex: is it LMA Manager 2007?")),
        Err(e) => Err(e.to_string()),
    };
    if let Err(e) = checked {
        return set(State::Failed(e));
    }
    set(State::Working { from: from.to_string(), done: 0, total: 0 });
    match disc.extract(dest, |_| true, |done, total| set(State::Working { from: from.to_string(), done, total })) {
        Ok(_) => {
            if let Some(out) = cache {
                build_audio_cache(dest, out, state);
            }
            set(State::Done(dest.to_path_buf()))
        }
        Err(e) => set(State::Failed(e.to_string())),
    }
}

/// Every file of the disc this port fits (size, path), from `disc_files.txt`; the tests use a
/// small disc of their own.
#[cfg(not(test))]
fn disc_files() -> Vec<(u64, &'static str)> {
    parse_disc_files(include_str!("disc_files.txt"))
}

#[cfg(test)]
fn disc_files() -> Vec<(u64, &'static str)> {
    parse_disc_files(tests::DISC_FILES)
}

fn parse_disc_files(list: &'static str) -> Vec<(u64, &'static str)> {
    list.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once(' ')).filter_map(|(size, path)| Some((size.parse().ok()?, path))).collect()
}

/// The copy holds every file of the disc at its full size, or which ones it lacks: a copy cut
/// short (a USB stick pulled early, an image trimmed too far) builds but fails in a match.
fn check_complete(entries: &[lma_data::disc::Entry]) -> Result<(), String> {
    let have: std::collections::HashMap<String, u64> = entries.iter().filter(|e| !e.dir).map(|e| (e.path.to_ascii_lowercase(), e.size as u64)).collect();
    let files = disc_files();
    let missing: Vec<&str> = files.iter().filter(|(size, path)| have.get(&path.to_ascii_lowercase()) != Some(size)).map(|(_, path)| *path).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let some = missing.iter().take(3).copied().collect::<Vec<_>>().join(", ");
    let more = if missing.len() > 3 { format!(" and {} more", missing.len() - 3) } else { String::new() };
    Err(format!("this copy of the game is incomplete: {} of the disc's {} files are missing or cut short ({some}{more}); copy it from the disc again", missing.len(), files.len()))
}

/// The kinds of archive a disc may come in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Archive {
    Zip,
    SevenZip,
    Rar,
}

/// `path` is an archive, by its first bytes (the name may be anything).
fn archive_kind(path: &Path) -> Option<Archive> {
    use std::io::Read;
    let mut head = [0u8; 7];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    match head {
        [b'P', b'K', 3 | 5, 4 | 6, ..] => Some(Archive::Zip),
        [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, _] => Some(Archive::SevenZip),
        [b'R', b'a', b'r', b'!', 0x1A, 0x07, _] => Some(Archive::Rar),
        _ => None,
    }
}

/// An archive entry's name as a path inside `into`, or None when it would leave it (`..`, an
/// absolute path, a drive).
fn inside(into: &Path, name: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = name.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() || name.starts_with(['/', '\\']) || parts.iter().any(|p| *p == ".." || p.contains(':')) {
        return None;
    }
    Some(parts.iter().fold(into.to_path_buf(), |p, part| p.join(part)))
}

/// Copies `r` into a new file at `to`, counting into `done` for the progress.
fn write_entry(r: &mut dyn std::io::Read, to: &Path, done: &mut u64, total: u64, progress: &dyn Fn(u64, u64)) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut out = std::io::BufWriter::new(std::fs::File::create(to)?);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut out, &buf[..n])?;
        *done += n as u64;
        progress(*done, total);
    }
    std::io::Write::flush(&mut out)
}

/// Unpacks the archive at `src` into `into`: a .zip or .7z here, a .rar with the computer's own
/// tools (tar on macOS and Windows 11, else 7-Zip or WinRAR's UnRAR), as no Rust crate reads one
/// under this project's licence.
fn unpack(kind: Archive, src: &Path, into: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    let name = src.file_name().map_or_else(|| src.display().to_string(), |n| n.to_string_lossy().into_owned());
    std::fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    let unsafe_name = |entry: &str| format!("{name} holds a file that would land outside its folder ({entry}); it was not unpacked");
    match kind {
        Archive::Zip => {
            let file = std::fs::File::open(src).map_err(|e| format!("{name}: {e}"))?;
            let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| format!("{name}: not a zip this can read ({e})"))?;
            let mut total = 0;
            for i in 0..zip.len() {
                total += zip.by_index_raw(i).map(|e| e.size()).unwrap_or(0);
            }
            let mut done = 0;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).map_err(|e| format!("{name}: {e}"))?;
                let Some(to) = entry.enclosed_name().and_then(|p| inside(into, &p.to_string_lossy())) else {
                    return Err(unsafe_name(&entry.name().map(|n| n.into_owned()).unwrap_or_default()));
                };
                if entry.is_dir() {
                    std::fs::create_dir_all(&to).map_err(|e| format!("{}: {e}", to.display()))?;
                } else {
                    write_entry(&mut entry, &to, &mut done, total, progress).map_err(|e| format!("unpacking {name}: {e}"))?;
                }
            }
            Ok(())
        }
        Archive::SevenZip => {
            let mut seven = sevenz_rust2::ArchiveReader::open(src, sevenz_rust2::Password::empty()).map_err(|e| format!("{name}: not a 7z this can read ({e})"))?;
            let total = seven.archive().files.iter().map(|f| f.size()).sum();
            let mut done = 0;
            let mut refused = None;
            seven
                .for_each_entries(|entry, reader| {
                    let Some(to) = inside(into, entry.name()) else {
                        refused = Some(unsafe_name(entry.name()));
                        return Err(std::io::Error::other("unsafe name").into());
                    };
                    if entry.is_directory() {
                        std::fs::create_dir_all(&to)?;
                    } else {
                        write_entry(reader, &to, &mut done, total, progress)?;
                    }
                    Ok(true)
                })
                .map_err(|e| refused.take().unwrap_or_else(|| format!("unpacking {name}: {e}")))
        }
        Archive::Rar => unpack_rar(src, into).map_err(|why| format!("{name} couldn't be unpacked: {why}")),
    }
}

/// A .rar through the first of the computer's tools that unpacks it.
fn unpack_rar(src: &Path, into: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut seven_zips = vec![PathBuf::from("7z"), PathBuf::from("7zz")];
    let mut unrars = vec![PathBuf::from("unrar")];
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(dir) = std::env::var_os(var).map(PathBuf::from) {
                seven_zips.push(dir.join("7-Zip").join("7z.exe"));
                unrars.push(dir.join("WinRAR").join("UnRAR.exe"));
            }
        }
    }
    let mut tries: Vec<Command> = Vec::new();
    let mut tar = Command::new("tar");
    tar.arg("-xf").arg(src).arg("-C").arg(into);
    tries.push(tar);
    for exe in seven_zips {
        let mut c = Command::new(exe);
        c.args(["x", "-y", "-bd"]).arg(format!("-o{}", into.display())).arg(src);
        tries.push(c);
    }
    for exe in unrars {
        let mut c = Command::new(exe);
        c.args(["x", "-y", "-idq"]).arg(src).arg(format!("{}{}", into.display(), std::path::MAIN_SEPARATOR));
        tries.push(c);
    }
    let mut last = String::from("this computer has nothing that opens a .rar (on Windows, 7-Zip or WinRAR does): unpack it and drop the .iso instead");
    for mut c in tries {
        match c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output() {
            Ok(out) if out.status.success() => return Ok(()),
            // a tool that ran and failed (an old tar without RAR, a damaged archive): its reason, then the next
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                if let Some(line) = err.lines().rev().find(|l| !l.trim().is_empty()) {
                    last = line.trim().to_string();
                }
                let _ = std::fs::remove_dir_all(into);
                let _ = std::fs::create_dir_all(into);
            }
            Err(_) => {}
        }
    }
    Err(last)
}

/// The disc in an unpacked archive: the shallowest folder with default.xex, Games-on-Demand
/// package or disc image under `root`.
fn find_disc(root: &Path) -> Option<PathBuf> {
    let mut level = vec![root.to_path_buf()];
    for _ in 0..5 {
        let mut next = Vec::new();
        for dir in level {
            if dir.join("default.xex").is_file() {
                return Some(dir);
            }
            let mut items: Vec<PathBuf> = std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path()).collect();
            items.sort();
            for p in items {
                if p.is_dir() {
                    // a Games-on-Demand title folder opens as a disc; any other folder is looked into
                    if !p.join("default.xex").is_file() && lma_data::disc::Disc::open(&p).is_ok() {
                        return Some(p);
                    }
                    next.push(p);
                } else if lma_data::disc::Disc::open(&p).is_ok() {
                    return Some(p);
                }
            }
        }
        level = next;
    }
    None
}

/// The one build of the game this port fits (title id, media id, version from default.xex's
/// execution info): every address the runtime hooks is this build's. Another game, or another
/// build, is turned away here, before a first run spends 10-30 minutes building it (#1116).
const GAME: (u32, u32, u32) = (0x434D_07D2, 0x4A6F_374B, 1);

/// default.xex's (title id, media id, version), from its execution-info header (0x40006).
fn exec_info(d: &[u8]) -> Option<(u32, u32, u32)> {
    let be = |o: usize| d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if d.get(..4)? != b"XEX2" {
        return None;
    }
    (0..be(20)? as usize).find_map(|i| {
        let at = 24 + i * 8;
        (be(at)? == 0x40006).then(|| be(at + 4)).flatten()
    }).and_then(|v| {
        let v = v as usize;
        Some((be(v + 12)?, be(v)?, be(v + 4)?))
    })
}

/// The game at `xex` is the build this port fits, or why not, for the player.
fn check_game(xex: &Path) -> Result<(), String> {
    let d = std::fs::read(xex).map_err(|e| format!("{}: {e}", xex.display()))?;
    match exec_info(&d) {
        Some(id) if id == GAME => Ok(()),
        Some((title, media, version)) if title == GAME.0 => Err(format!(
            "this is LMA Manager 2007, but not the build this port is made for (media id {media:08X}, version {version}; it needs {:08X}, version {}): please report it on GitHub",
            GAME.1, GAME.2
        )),
        Some((title, ..)) => Err(format!("this isn't LMA Manager 2007 (its title id is {title:08X}): drop your LMA Manager 2007 disc")),
        None => Err("its default.xex isn't an Xbox 360 game: drop your LMA Manager 2007 disc".into()),
    }
}

/// A disc image that isn't an Xbox 360 one but a CD/DVD one (ISO 9660): the PlayStation 2
/// version, most likely, with the same name.
fn other_disc(path: &Path) -> Option<&'static str> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let mut pvd = [0u8; 40];
    f.seek(SeekFrom::Start(16 * 2048)).ok()?;
    f.read_exact(&mut pvd).ok()?;
    (&pvd[1..6] == b"CD001").then(|| if pvd[8..].starts_with(b"PLAYSTATION") { "the PlayStation 2 version" } else { "a CD or DVD image, not an Xbox 360 one" })
}

/// Starts installing from `source` on its own thread.
fn begin(source: PathBuf, install: &Install) {
    let Some(dest) = install_dir() else {
        *install.0.lock().unwrap() = State::Failed("no folder for the app's data on this computer".into());
        return;
    };
    let state = install.0.clone();
    *state.lock().unwrap() = State::Working { from: source.display().to_string(), done: 0, total: 0 };
    let cache = audio_cache_dir();
    std::thread::spawn(move || run(&source, &dest, cache.as_deref(), &state));
}

/// A file dropped on the window while the game isn't set up starts the install (one at a time).
pub fn on_drop(mut drops: MessageReader<bevy::window::FileDragAndDrop>, launcher: Res<crate::launcher::Launcher>, install: Res<Install>) {
    for d in drops.read() {
        let bevy::window::FileDragAndDrop::DroppedFile { path_buf, .. } = d else { continue };
        if !launcher.needs_game() || matches!(*install.0.lock().unwrap(), State::Working { .. } | State::Caching { .. }) {
            continue;
        }
        begin(path_buf.clone(), &install);
    }
}

/// The Windows picker's filter: disc images and Games-on-Demand header files, which have no
/// extension (`*.` matches those), then everything.
const WINDOWS_FILTER: &str = "Disc image, archive or Games-on-Demand file (*.iso;*.zip;*.7z;*.rar; no extension)|*.iso;*.zip;*.7z;*.rar;*.|Disc image or archive (*.iso;*.zip;*.7z;*.rar)|*.iso;*.zip;*.7z;*.rar|All files (*.*)|*.*";

/// The system's own file picker, in its own process (no window toolkit in the app): Ok(None) if the
/// player cancelled, Err if this computer has none (Linux without zenity or kdialog).
pub fn pick_file() -> Result<Option<PathBuf>, String> {
    const PROMPT: &str = "Choose your LMA Manager 2007 disc image (.iso, or a .zip, .7z or .rar of it) or Games-on-Demand file";
    let out = if cfg!(target_os = "macos") {
        std::process::Command::new("osascript").args(["-e", &format!("POSIX path of (choose file with prompt \"{PROMPT}\")")]).output()
    } else if cfg!(windows) {
        let ps = format!("Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = '{PROMPT}'; $d.Filter = '{WINDOWS_FILTER}'; if ($d.ShowDialog() -eq 'OK') {{ $d.FileName }}");
        std::process::Command::new("powershell").args(["-NoProfile", "-STA", "-Command", &ps]).output()
    } else {
        std::process::Command::new("zenity")
            .args(["--file-selection", &format!("--title={PROMPT}")])
            .output()
            .or_else(|_| std::process::Command::new("kdialog").args(["--getopenfilename", ".", "*", "--title", PROMPT]).output())
    };
    let out = out.map_err(|_| "this computer has no file picker (zenity or kdialog): drop the disc image onto this window instead".to_string())?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

/// Enter / Space / A / a click while the game isn't set up opens the file picker (one at a time).
pub fn browse(keys: Res<ButtonInput<KeyCode>>, mouse: Res<ButtonInput<MouseButton>>, gamepads: Query<&Gamepad>, launcher: Res<crate::launcher::Launcher>, install: Res<Install>, prepare: Res<crate::prepare::Prepare>, mut open: Local<Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>, String>>>>) {
    if let Some(rx) = open.as_ref() {
        match rx.try_recv() {
            Ok(Ok(Some(path))) => {
                *open = None;
                begin(path, &install);
            }
            Ok(Err(e)) => {
                *open = None;
                *install.0.lock().unwrap() = State::Failed(e);
            }
            Ok(Ok(None)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => *open = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        return;
    }
    let pressed = keys.any_just_pressed([KeyCode::Enter, KeyCode::Space]) || mouse.just_pressed(MouseButton::Left) || gamepads.iter().any(|g| g.just_pressed(GamepadButton::South));
    // a preparation that failed (no network, a full disk) is tried again, from the installed game
    let failed = matches!(*prepare.0.lock().unwrap(), crate::prepare::State::Failed(_));
    if failed && pressed {
        if let Some(dir) = crate::config::Config::load().game_dir {
            crate::prepare::start(&prepare, dir.join("default.xex"));
        }
        return;
    }
    if !launcher.needs_game() || matches!(*install.0.lock().unwrap(), State::Working { .. } | State::Caching { .. } | State::Done(_)) || *prepare.0.lock().unwrap() != crate::prepare::State::Idle {
        return;
    }
    if pressed {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(pick_file());
        });
        *open = Some(rx);
    }
}

/// The launcher follows the install: its note while working, and once done the game folder
/// remembered in the config and the versions offered.
pub fn follow(install: Res<Install>, prepare: Res<crate::prepare::Prepare>, mut launcher: ResMut<crate::launcher::Launcher>) {
    // once the preparation runs (prepare.rs), it has the launcher's text
    if !launcher.needs_game() || *prepare.0.lock().unwrap() != crate::prepare::State::Idle {
        return;
    }
    let state = install.0.lock().unwrap().clone();
    if let State::Done(dir) = &state {
        use_audio_cache();
        let mut cfg = crate::config::Config::load();
        cfg.game_dir = Some(std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()));
        if let Err(e) = cfg.save() {
            launcher.note = format!("Installed, but the setting couldn't be saved: {e}");
        }
        // the downloaded app has no game in it: build it for this computer first (prepare.rs)
        if crate::prepare::is_shell() {
            // a zip has no installer: the app puts its own shortcut on the desktop, once
            crate::shortcut::make();
            crate::prepare::start(&prepare, dir.join("default.xex"));
            return;
        }
        launcher.game_found(dir.join("default.xex").to_string_lossy().into_owned());
        return;
    }
    let text = note(&state);
    if launcher.note != text {
        launcher.note = text;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A default.xex that is only its header: the magic, one optional header (execution info,
    /// 0x40006) and that info's media id, version, base version and title id.
    fn xex((title, media, version): (u32, u32, u32)) -> Vec<u8> {
        let mut d = b"XEX2".to_vec();
        d.resize(20, 0);
        for w in [1, 0x40006, 32, media, version, version, title, 0, 0] {
            d.extend_from_slice(&u32::to_be_bytes(w));
        }
        d
    }

    /// The tests' disc: the game's own file and one more (`disc_files` reads this under test).
    pub(super) const DISC_FILES: &str = "# the tests' disc\n56 default.xex\n5 speech.bin\n";

    /// The tests' disc as files.
    fn disc() -> Vec<(&'static str, Vec<u8>)> {
        vec![("default.xex", xex(GAME)), ("speech.bin", b"hello".to_vec())]
    }

    /// The tests' disc written into `dir` as a game folder.
    fn game_folder(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        for (name, bytes) in disc() {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
    }

    #[test]
    fn a_folder_with_the_game_is_used_where_it_is() {
        let dir = std::env::temp_dir().join(format!("lma-install-folder-{}", std::process::id()));
        game_folder(&dir);
        let state = Mutex::new(State::Idle);
        run(&dir, &dir.join("unused"), None, &state);
        assert_eq!(*state.lock().unwrap(), State::Done(dir.clone()));
        assert!(!dir.join("unused").exists(), "nothing is copied");
        std::fs::remove_dir_all(dir).ok();
    }

    /// An XDVDFS image of `files` in its root (sector 32 the volume descriptor, 33 the root table,
    /// one sector per file from 34; each entry's right branch is the next).
    fn image_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        use lma_data::disc::{MAGIC, SECTOR};
        let mut root = Vec::new();
        for (i, (name, bytes)) in files.iter().enumerate() {
            let start = root.len();
            root.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x80, name.len() as u8]);
            root[start + 4..start + 8].copy_from_slice(&(34 + i as u32).to_le_bytes());
            root[start + 8..start + 12].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
            root.extend_from_slice(name.as_bytes());
            root.resize(root.len().div_ceil(4) * 4, 0xFF);
            if i + 1 < files.len() {
                let next = (root.len() / 4) as u16;
                root[start + 2..start + 4].copy_from_slice(&next.to_le_bytes());
            }
        }
        let mut img = vec![0u8; (34 + files.len()) * SECTOR as usize];
        let at = |n: u64| (n * SECTOR) as usize;
        img[at(32)..at(32) + 20].copy_from_slice(MAGIC);
        img[at(32) + 20..at(32) + 24].copy_from_slice(&33u32.to_le_bytes());
        img[at(32) + 24..at(32) + 28].copy_from_slice(&(root.len() as u32).to_le_bytes());
        img[at(33)..at(33) + root.len()].copy_from_slice(&root);
        for (i, (_, bytes)) in files.iter().enumerate() {
            img[at(34 + i as u64)..at(34 + i as u64) + bytes.len()].copy_from_slice(bytes);
        }
        img
    }

    /// The tests' disc as an image, with `xex` for its default.xex.
    fn image(xex: &[u8]) -> Vec<u8> {
        image_of(&[("default.xex", xex.to_vec()), ("speech.bin", b"hello".to_vec())])
    }

    /// A disc image is extracted into the app's folder, which then holds the game (the first run
    /// prepares it from there).
    #[test]
    fn a_disc_image_is_installed_into_the_apps_folder() {
        let dir = std::env::temp_dir().join(format!("lma-install-image-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("LMA.iso"), image(&xex(GAME))).unwrap();
        let state = Mutex::new(State::Idle);
        run(&dir.join("LMA.iso"), &dir.join("game"), None, &state);
        assert_eq!(*state.lock().unwrap(), State::Done(dir.join("game")));
        assert_eq!(std::fs::read(dir.join("game").join("default.xex")).unwrap(), xex(GAME));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn something_else_fails_with_a_reason_and_asks_again() {
        let dir = std::env::temp_dir().join(format!("lma-install-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("photo.jpg"), vec![0u8; 4096]).unwrap();
        let state = Mutex::new(State::Idle);
        run(&dir.join("photo.jpg"), &dir.join("out"), None, &state);
        let s = state.lock().unwrap().clone();
        assert!(matches!(&s, State::Failed(e) if e.contains("not an Xbox 360 disc image")), "{s:?}");
        assert!(note(&s).contains("Drop your LMA Manager 2007"));
        std::fs::remove_dir_all(dir).ok();
    }

    /// A game folder without the game's sound banks gets no audio cache (an empty one would hide
    /// them from native audio later), and the install still succeeds.
    #[test]
    fn no_sound_banks_no_audio_cache() {
        let dir = std::env::temp_dir().join(format!("lma-install-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        game_folder(&dir);
        let cache = dir.join("audio-cache");
        let state = Mutex::new(State::Idle);
        run(&dir, &dir.join("unused"), Some(&cache), &state);
        assert_eq!(*state.lock().unwrap(), State::Done(dir.clone()));
        assert!(!cache.exists() && !cache.with_extension("part").exists(), "no empty cache left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Another game, another build of this one, or no game at all is turned away at once, with
    /// why, and the launcher asks for the disc again (#1116).
    #[test]
    fn only_the_build_this_port_fits_is_installed() {
        let dir = std::env::temp_dir().join(format!("lma-install-other-{}", std::process::id()));
        let cases: [(Vec<u8>, &str); 4] = [
            (xex((0x4541_08E6, 0x5C08_7C2C, 3)), "isn't LMA Manager 2007 (its title id is 454108E6)"),
            (xex((GAME.0, 0x1234_5678, 2)), "not the build this port is made for (media id 12345678, version 2"),
            (b"MZ not a game".to_vec(), "isn't an Xbox 360 game"),
            (Vec::new(), "isn't an Xbox 360 game"),
        ];
        for (bytes, why) in cases {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("default.xex"), &bytes).unwrap();
            let state = Mutex::new(State::Idle);
            run(&dir, &dir.join("unused"), None, &state);
            let s = state.lock().unwrap().clone();
            assert!(matches!(&s, State::Failed(e) if e.contains(why)), "{why}: {s:?}");
            assert!(note(&s).contains("Drop your LMA Manager 2007"), "asks again: {s:?}");
            // from a disc image too
            std::fs::write(dir.join("other.iso"), image(&bytes)).unwrap();
            run(&dir.join("other.iso"), &dir.join("game"), None, &state);
            assert!(matches!(&*state.lock().unwrap(), State::Failed(e) if e.contains(why)), "{why} (image)");
        }
        std::fs::remove_dir_all(dir).ok();
    }

    /// The PlayStation 2 version (an ISO 9660 image with the same name) is named as such.
    #[test]
    fn the_ps2_version_is_named() {
        let dir = std::env::temp_dir().join(format!("lma-install-ps2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut img = vec![0u8; 18 * 2048];
        img[16 * 2048..16 * 2048 + 6].copy_from_slice(b"\x01CD001");
        img[16 * 2048 + 8..16 * 2048 + 19].copy_from_slice(b"PLAYSTATION");
        std::fs::write(dir.join("LMA PS2.iso"), &img).unwrap();
        let state = Mutex::new(State::Idle);
        run(&dir.join("LMA PS2.iso"), &dir.join("game"), None, &state);
        let s = state.lock().unwrap().clone();
        assert!(matches!(&s, State::Failed(e) if e == "LMA PS2.iso is the PlayStation 2 version: this needs the Xbox 360 disc of LMA Manager 2007"), "{s:?}");
        img[16 * 2048 + 8..16 * 2048 + 19].copy_from_slice(b"WIN32      ");
        std::fs::write(dir.join("LMA PS2.iso"), &img).unwrap();
        run(&dir.join("LMA PS2.iso"), &dir.join("game"), None, &state);
        assert!(matches!(&*state.lock().unwrap(), State::Failed(e) if e.contains("a CD or DVD image, not an Xbox 360 one")));
        std::fs::remove_dir_all(dir).ok();
    }

    /// A copy missing a file, or with one cut short, is turned away naming it; the real list has
    /// every file of the disc.
    #[test]
    fn an_incomplete_copy_says_what_it_lacks() {
        let dir = std::env::temp_dir().join(format!("lma-install-short-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = Mutex::new(State::Idle);
        let short = |s: &State| matches!(s, State::Failed(e) if e.contains("incomplete: 1 of the disc's 2 files") && e.contains("speech.bin"));
        // a folder without it, then with it cut short
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("default.xex"), xex(GAME)).unwrap();
        run(&dir, &dir.join("unused"), None, &state);
        assert!(short(&state.lock().unwrap()), "{:?}", state.lock().unwrap());
        std::fs::write(dir.join("speech.bin"), b"hel").unwrap();
        run(&dir, &dir.join("unused"), None, &state);
        assert!(short(&state.lock().unwrap()), "{:?}", state.lock().unwrap());
        // an image without it: turned away before the rest is extracted
        std::fs::write(dir.join("short.iso"), image_of(&[("default.xex", xex(GAME))])).unwrap();
        run(&dir.join("short.iso"), &dir.join("game"), None, &state);
        assert!(short(&state.lock().unwrap()), "{:?}", state.lock().unwrap());
        std::fs::remove_dir_all(&dir).ok();

        let real = parse_disc_files(include_str!("disc_files.txt"));
        assert_eq!(real.len(), 230);
        assert!(real.contains(&(7_774_208, "default.xex")));
        assert_eq!(real.iter().map(|(size, _)| size).sum::<u64>(), 5_125_864_241);
    }

    /// The tests' disc packed as `kind` (a .zip or .7z), as a game folder inside `LMA/` or as an
    /// image inside it.
    fn archive(kind: Archive, as_image: bool, to: &Path) {
        let src = to.with_extension("src");
        let _ = std::fs::remove_dir_all(&src);
        if as_image {
            std::fs::create_dir_all(src.join("LMA")).unwrap();
            std::fs::write(src.join("LMA").join("LMA Manager 2007.iso"), image(&xex(GAME))).unwrap();
        } else {
            game_folder(&src.join("LMA"));
        }
        match kind {
            Archive::Zip => {
                let mut zip = zip::ZipWriter::new(std::fs::File::create(to).unwrap());
                let opts = zip::write::SimpleFileOptions::default();
                for e in std::fs::read_dir(src.join("LMA")).unwrap().flatten() {
                    zip.start_file(format!("LMA/{}", e.file_name().to_string_lossy()), opts).unwrap();
                    std::io::Write::write_all(&mut zip, &std::fs::read(e.path()).unwrap()).unwrap();
                }
                zip.finish().unwrap();
            }
            Archive::SevenZip => sevenz_rust2::compress_to_path(&src, to).unwrap(),
            Archive::Rar => unreachable!("no Rust writer for .rar"),
        }
        std::fs::remove_dir_all(&src).unwrap();
    }

    /// A .zip or .7z of a game folder or of a disc image installs like the folder or image itself,
    /// and the unpacked copy is removed after.
    #[test]
    fn a_zip_or_7z_of_the_game_installs() {
        let dir = std::env::temp_dir().join(format!("lma-install-archive-{}", std::process::id()));
        for (kind, ext) in [(Archive::Zip, "zip"), (Archive::SevenZip, "7z")] {
            for as_image in [false, true] {
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                // the name doesn't matter: the first bytes say what it is
                let file = dir.join(format!("download.{}", if as_image { "bin" } else { ext }));
                archive(kind, as_image, &file);
                assert_eq!(archive_kind(&file), Some(kind));
                let state = Mutex::new(State::Idle);
                run(&file, &dir.join("game"), None, &state);
                let s = state.lock().unwrap().clone();
                assert_eq!(s, State::Done(dir.join("game")), "{ext} image={as_image}");
                for (name, bytes) in disc() {
                    assert_eq!(std::fs::read(dir.join("game").join(name)).unwrap(), bytes, "{ext} image={as_image}: {name}");
                }
                assert!(!dir.join("unpacked").exists(), "{ext} image={as_image}: the unpacked copy is removed");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A .rar goes through the computer's own tools: with WinRAR here, one is made and installed;
    /// a machine with no tool that opens it says so.
    #[test]
    fn a_rar_of_the_game_installs_with_the_computers_tools() {
        let dir = std::env::temp_dir().join(format!("lma-install-rar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("LMA.iso"), image(&xex(GAME))).unwrap();
        let rar = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("WinRAR").join("Rar.exe")).filter(|p| p.is_file());
        let Some(rar) = rar else {
            eprintln!("no WinRAR here: the .rar install isn't tried");
            return;
        };
        let made = std::process::Command::new(rar).args(["a", "-ep", "-idq"]).arg(dir.join("LMA.rar")).arg(dir.join("LMA.iso")).status().unwrap();
        assert!(made.success());
        assert_eq!(archive_kind(&dir.join("LMA.rar")), Some(Archive::Rar));
        let state = Mutex::new(State::Idle);
        run(&dir.join("LMA.rar"), &dir.join("game"), None, &state);
        assert_eq!(*state.lock().unwrap(), State::Done(dir.join("game")));
        assert_eq!(std::fs::read(dir.join("game").join("speech.bin")).unwrap(), b"hello");
        assert!(!dir.join("unpacked").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// An archive with no game in it, or one whose names would leave its folder, is turned away.
    #[test]
    fn an_archive_without_the_game_or_with_escaping_names_fails() {
        let dir = std::env::temp_dir().join(format!("lma-install-badzip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_of = |name: &str, file: &str| {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(dir.join(name)).unwrap());
            zip.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut zip, b"x").unwrap();
            zip.finish().unwrap();
        };
        let state = Mutex::new(State::Idle);
        zip_of("photos.zip", "readme.txt");
        run(&dir.join("photos.zip"), &dir.join("game"), None, &state);
        assert!(matches!(&*state.lock().unwrap(), State::Failed(e) if e.contains("photos.zip has no LMA Manager 2007 disc in it")), "{:?}", state.lock().unwrap());
        zip_of("evil.zip", "../escaped.txt");
        run(&dir.join("evil.zip"), &dir.join("game"), None, &state);
        assert!(matches!(&*state.lock().unwrap(), State::Failed(e) if e.contains("would land outside its folder")), "{:?}", state.lock().unwrap());
        assert!(!dir.join("escaped.txt").exists());
        assert!(!dir.join("unpacked").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_entry_stays_inside_its_folder() {
        let into = Path::new("/u");
        assert_eq!(inside(into, "LMA/Data_01/a.xwb"), Some(into.join("LMA").join("Data_01").join("a.xwb")));
        assert_eq!(inside(into, "LMA\\default.xex"), Some(into.join("LMA").join("default.xex")));
        assert_eq!(inside(into, "./a"), Some(into.join("a")));
        for bad in ["../a", "a/../../b", "/etc/x", "\\x", "C:/x", "", "./"] {
            assert_eq!(inside(into, bad), None, "{bad}");
        }
    }

    #[test]
    fn progress_is_a_bar_with_a_percentage() {
        let n = note(&State::Working { from: "LMA.iso".into(), done: 3_500_000_000, total: 7_000_000_000 });
        assert!(n.starts_with("Copying LMA.iso\n\n"), "{n}");
        assert!(n.contains(&format!("[{}{}]  50%", "#".repeat(15), "-".repeat(15))), "{n}");
        // before the size is known the bar is there, empty, and the clock ticks
        let n = note(&State::Working { from: "LMA.7z".into(), done: 0, total: 0 });
        assert!(n.contains(&format!("[{}]  0%   0:0", "-".repeat(30))), "{n}");
        assert!(note(&State::Idle).contains("Welcome"));
        assert_eq!(bar(250), format!("[{}]  100%", "#".repeat(30)));
    }

    #[test]
    fn the_windows_picker_shows_god_header_files() {
        let first = WINDOWS_FILTER.split('|').nth(1).unwrap();
        assert!(first.split(';').any(|p| p == "*.iso") && first.split(';').any(|p| p == "*.") && first.split(';').any(|p| p == "*.zip"), "{first}");
        assert_eq!(WINDOWS_FILTER.split('|').count() % 2, 0, "pairs of label|patterns");
        assert!(!WINDOWS_FILTER.contains('\''), "it sits in a PowerShell single-quoted string");
    }
}
