//! First run, second half: the app that's downloaded carries no game code (its game-blocks are the
//! empty stubs), so after the disc is installed (install.rs) it builds the game for this computer:
//! a private Rust toolchain (unless one is installed), the source shipped with the app, the game's
//! code recompiled from the player's own default.xex, and a release build. The launcher shows each
//! stage with a progress bar; once built, this app and every later start hand over to the built
//! game at once (`handover`). Nothing from the game is downloaded or uploaded.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// Where the preparation stands; shared with the worker thread.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    /// `stage` of `STAGES`, its progress in percent (None: no measure), and a detail line.
    Working { stage: usize, pct: Option<u32>, detail: String },
    /// The built game.
    Done(PathBuf),
    Failed(String),
}

pub const STAGES: [&str; 4] = ["Getting the compiler", "Copying files", "Reading your game", "Building the game"];

/// Where each stage starts on the setup's one bar, in percent (from a first run's timings: the
/// game's build is most of it).
const STAGE_START: [u32; 5] = [0, 10, 13, 30, 100];

/// The game's code is recompiled into this many parts (gb00..gb31), the build's slow packages.
const GAME_PARTS: u32 = 32;
const PART_WEIGHT: u32 = 8;

/// How much a built package counts toward the build's bar: a part of the game's code (gb00..)
/// PART_WEIGHT, and so is lma-app itself (the last one, with the long link); any other package 1.
fn part_weight(name: &str) -> u32 {
    let is_part = name.len() == 4 && name.starts_with("gb") && name[2..].bytes().all(|b| b.is_ascii_digit());
    if is_part || name == "lma-app" || name == "lma_app" { PART_WEIGHT } else { 1 }
}

/// The whole setup's percentage: the stage's start, plus its own progress across its share.
fn overall(stage: usize, pct: Option<u32>) -> u64 {
    let (a, b) = (STAGE_START[stage], STAGE_START[stage + 1]);
    u64::from(a + (b - a) * pct.unwrap_or(0).min(100) / 100)
}

#[derive(bevy::prelude::Resource, Clone)]
pub struct Prepare(pub Arc<Mutex<State>>);

impl Default for Prepare {
    fn default() -> Self {
        Prepare(Arc::new(Mutex::new(State::Idle)))
    }
}

/// This app has no recompiled game in it (the downloadable shell).
pub fn is_shell() -> bool {
    game_blocks::PARTS.iter().all(|p| p.is_empty())
}

/// The app's data folder (next to its config file; `LMA_DATA_DIR` moves it, for tests).
fn data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("LMA_DATA_DIR") {
        return Some(PathBuf::from(d));
    }
    crate::config::path().and_then(|p| p.parent().map(Path::to_path_buf))
}

const EXE: &str = std::env::consts::EXE_SUFFIX;

/// The built game, if it is built and belongs to this app (the stamp: this app's own size and
/// modification time, so an updated app builds again).
pub fn built_game() -> Option<PathBuf> {
    let build = data_dir()?.join("build");
    let exe = build.join("lma-rs").join("target").join("release").join(format!("lma-app{EXE}"));
    (exe.is_file() && std::fs::read_to_string(build.join(".built-by")).ok()? == stamp()).then_some(exe)
}

fn stamp() -> String {
    let me = std::env::current_exe().ok().and_then(|p| std::fs::metadata(p).ok());
    me.map(|m| format!("{} {:?}", m.len(), m.modified().ok())).unwrap_or_default()
}

/// Replaces this process with the built game (same arguments); returns only if that failed.
pub fn handover(exe: &Path) -> std::io::Error {
    let mut cmd = Command::new(exe);
    cmd.args(std::env::args_os().skip(1));
    // the built game looks for its button glyphs beside its own exe, deep in the build folder:
    // hand it the sets this app found (a release's assets/, LMA.app's Resources)
    for (var, dir) in glyph_env(crate::device::glyphs_dir, |v| std::env::var_os(v).is_some()) {
        cmd.env(var, dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.exec()
    }
    #[cfg(not(unix))]
    {
        match cmd.spawn() {
            Ok(_) => std::process::exit(0),
            Err(e) => e,
        }
    }
}

/// `LMA_GLYPHS_<SET>` for each glyph set `find` finds whose variable isn't set already (`is_set`).
fn glyph_env(find: impl Fn(&str) -> Option<PathBuf>, is_set: impl Fn(&str) -> bool) -> Vec<(String, PathBuf)> {
    ["ps5", "keyboard"].into_iter().filter_map(|set| {
        let var = format!("LMA_GLYPHS_{}", set.to_uppercase());
        if is_set(&var) { None } else { find(set).map(|d| (var, d)) }
    }).collect()
}

/// The source shipped with the app: `source/` next to the executable (or in a macOS bundle's
/// Resources), `LMA_SOURCE`, or, when run from a checkout, the checkout itself.
pub fn source_dir() -> Option<PathBuf> {
    let has = |d: &Path| d.join("lma-rs").join("Cargo.toml").is_file();
    if let Some(d) = std::env::var_os("LMA_SOURCE").map(PathBuf::from).filter(|d| has(d)) {
        return Some(d);
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for d in [dir.join("source"), dir.join("../Resources/source")] {
        if has(&d) {
            return Some(d);
        }
    }
    dir.ancestors().find(|d| has(d)).map(Path::to_path_buf)
}

/// The app's own cargo in `tools/`, installed on the first run. The computer's own Rust (if any) is
/// never used: a rustup with no default, an MSVC toolchain without Visual Studio or an old version
/// all broke first runs, and the player shouldn't have to install or fix anything.
fn find_cargo(tools: &Path) -> Option<PathBuf> {
    Some(tools.join("cargo").join("bin").join(format!("cargo{EXE}"))).filter(|p| p.is_file())
}

/// The toolchain installed when there's none: on Windows the GNU one, which brings its own linker
/// (MSVC's needs Visual Studio; the PC builds with GNU too).
const TOOLCHAIN: &str = if cfg!(windows) { "stable-x86_64-pc-windows-gnu" } else { "stable" };

/// What a build needs besides Rust: a C compiler and linker (macOS: Apple's Command Line Tools,
/// whose installer this opens; Linux: the distribution's build tools). None when it's there.
fn missing_c_tools() -> Option<String> {
    let has = |cmd: &str, args: &[&str]| Command::new(cmd).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    if cfg!(target_os = "macos") {
        if has("xcode-select", &["-p"]) {
            return None;
        }
        // the installer's window once a run: a retry while it installs doesn't open it again
        static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ASKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let _ = Command::new("xcode-select").arg("--install").stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
        return Some("Apple's Command Line Tools are needed to build the game: install them in the window that just opened (a few minutes), then press Enter".into());
    }
    if cfg!(windows) || has("cc", &["--version"]) {
        return None;
    }
    Some("a C compiler is needed to build the game: install your distribution's build tools (build-essential, base-devel or gcc), then press Enter".into())
}

/// rustup's installer for this computer.
fn rustup_url() -> Option<String> {
    let triple = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("windows", "x86_64") => "x86_64-pc-windows-gnu",
        _ => return None,
    };
    Some(format!("https://static.rust-lang.org/rustup/dist/{triple}/rustup-init{EXE}"))
}

fn download(url: &str, to: &Path) -> Result<(), String> {
    let ok = if cfg!(windows) {
        Command::new("powershell").args(["-NoProfile", "-Command", &format!("Invoke-WebRequest -UseBasicParsing -Uri '{url}' -OutFile '{}'", to.display())]).status()
    } else {
        Command::new("curl").args(["-fsSL", "-o"]).arg(to).arg(url).status()
    };
    match ok {
        Ok(s) if s.success() => Ok(()),
        _ => Err(format!("couldn't download the compiler from {url} (is this computer online?)")),
    }
}

/// The toolchain's environment: a private one lives in `tools/` (CARGO_HOME, RUSTUP_HOME);
/// `toolchain` pins rustup's choice when the rustup has no default.
fn cargo_env(cmd: &mut Command, tools: &Path, cargo: &Path, toolchain: Option<&str>) {
    if cargo.starts_with(tools) {
        cmd.env("CARGO_HOME", tools.join("cargo")).env("RUSTUP_HOME", tools.join("rustup"));
    }
    // the player's own Rust settings mustn't reach the app's build
    for k in ["RUSTUP_TOOLCHAIN", "RUSTC", "RUSTC_WRAPPER", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET"] {
        cmd.env_remove(k);
    }
    if let Some(t) = toolchain {
        cmd.env("RUSTUP_TOOLCHAIN", t);
    }
    if let Some(bin) = cargo.parent() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let joined = std::env::join_paths(std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&path))).unwrap_or(path);
        cmd.env("PATH", joined);
    }
}

/// How many crates the game build compiles at once: one per 8 GB of memory, at most one per
/// core, at least one.
fn build_jobs(cores: usize, memory_gb: u64) -> usize {
    ((memory_gb / 8) as usize).clamp(1, cores.max(1))
}

/// This computer's memory in GB, or None when it can't be read.
fn memory_gb() -> Option<u64> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct MemoryStatusEx { len: u32, load: u32, total: u64, avail: u64, page_total: u64, page_avail: u64, virt_total: u64, virt_avail: u64, ext: u64 }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalMemoryStatusEx(m: *mut MemoryStatusEx) -> i32;
        }
        let mut m = MemoryStatusEx { len: std::mem::size_of::<MemoryStatusEx>() as u32, load: 0, total: 0, avail: 0, page_total: 0, page_avail: 0, virt_total: 0, virt_avail: 0, ext: 0 };
        // SAFETY: a correctly sized MEMORYSTATUSEX with its length set, as the call requires
        (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then(|| m.total >> 30)
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("sysctl").args(["-n", "hw.memsize"]).output().ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok().map(|b| b >> 30)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb = info.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.trim().trim_end_matches("kB").trim().parse::<u64>().ok()?;
        Some(kb >> 20)
    }
}

/// Whether rustup's error says it has no toolchain to run (installed without a default one).
fn no_default_toolchain(stderr: &[u8]) -> bool {
    let s = String::from_utf8_lossy(stderr);
    s.contains("no default is configured") || s.contains("no default toolchain") || s.contains("rustup default stable")
}

/// Whether the rustc beside `cargo` targets the GNU toolchain (`host: ...-gnu`); true without one.
fn active_is_gnu(cargo: &Path) -> bool {
    let rustc = cargo.with_file_name(format!("rustc{EXE}"));
    match Command::new(&rustc).arg("-vV").stderr(Stdio::null()).output() {
        Ok(o) if o.status.success() => host_is_gnu(&o.stdout),
        _ => true,
    }
}

fn host_is_gnu(vv: &[u8]) -> bool {
    String::from_utf8_lossy(vv).lines().find_map(|l| l.strip_prefix("host: ")).map_or(true, |h| !h.trim().ends_with("-msvc"))
}

/// Makes sure `cargo` runs. A rustup with no default toolchain (installed with "none", or the
/// default removed) can't run cargo at all: then this installs the stable toolchain with that
/// rustup and returns it, to be pinned for this app's builds only (the player's default stays).
/// On Windows the same happens when the active toolchain is MSVC (the build links with GNU).
fn usable_toolchain(tools: &Path, cargo: &Path) -> Result<Option<&'static str>, String> {
    let try_cargo = |t: Option<&str>| {
        let mut c = Command::new(cargo);
        c.arg("--version");
        cargo_env(&mut c, tools, cargo, t);
        let out = c.stdout(Stdio::null()).stderr(Stdio::piped()).output();
        if let Ok(o) = &out {
            log_run(&c, &o.status, &o.stderr);
        }
        out
    };
    let out = try_cargo(None).map_err(|e| format!("cargo couldn't start: {e}"))?;
    // on Windows the build needs the GNU toolchain: an MSVC default without Visual Studio fails at
    // the first link ("link.exe not found"), so a rustup that isn't on GNU gets it pinned too
    if out.status.success() && !(cfg!(windows) && !active_is_gnu(cargo)) {
        return Ok(None);
    }
    if !out.status.success() && !no_default_toolchain(&out.stderr) {
        return Err(format!("Rust is installed but cargo doesn't run:\n{}", tail(&out.stderr)));
    }
    let rustup = cargo.with_file_name(format!("rustup{EXE}"));
    let mut c = Command::new(if rustup.is_file() { rustup.as_os_str() } else { "rustup".as_ref() });
    c.args(["toolchain", "install", TOOLCHAIN, "--profile", "minimal"]);
    cargo_env(&mut c, tools, cargo, None);
    let inst = c.stdout(Stdio::null()).stderr(Stdio::piped()).output();
    if let Ok(o) = &inst {
        log_run(&c, &o.status, &o.stderr);
    }
    // a working MSVC cargo with no rustup to switch it: build with it (Visual Studio may be there)
    let working = out.status.success();
    let inst = match inst {
        Ok(i) => i,
        Err(_) if working => return Ok(None),
        Err(e) => return Err(format!("rustup couldn't start: {e}")),
    };
    if !inst.status.success() && working {
        return Ok(None);
    }
    if !inst.status.success() {
        return Err(format!("installing the Rust toolchain failed:\n{}", tail(&inst.stderr)));
    }
    let out = try_cargo(Some(TOOLCHAIN)).map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("the Rust toolchain was installed but cargo still doesn't run:\n{}", tail(&out.stderr)));
    }
    Ok(Some(TOOLCHAIN))
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let name = e.file_name();
        // never the source's own build output, git data or recompiled parts
        if matches!(name.to_str(), Some("target" | "target-pgo" | ".git" | "parts")) {
            continue;
        }
        let (src, dst) = (e.path(), to.join(&name));
        if e.file_type()?.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// The packages in `cargo tree --prefix none` output (a repeated one ends with "(*)").
fn tree_count(out: &[u8]) -> u32 {
    let s = String::from_utf8_lossy(out);
    s.lines().map(|l| l.trim_end_matches(" (*)").trim()).filter(|l| !l.is_empty()).collect::<std::collections::BTreeSet<_>>().len() as u32
}

/// The number of crates a build of `-p lma-app` compiles, from cargo's lock (the progress bar's
/// whole; build scripts make the true count a little higher, so the bar stops at 99 until done).
fn crate_count(lock: &Path) -> u32 {
    std::fs::read_to_string(lock).map(|s| s.matches("[[package]]").count() as u32).unwrap_or(600).max(1)
}

/// `setup.log` in the app's data folder: what the first run did, every tool's full output and the
/// computer it ran on, so a failed first run can be reported with one file (a report once said only "(nothing)":
/// the cause came from a photo of the screen). Paths under
/// the player's home folder are written as `~`.
static LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);
pub const LOG_NAME: &str = "setup.log";

fn private(s: &str) -> String {
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default();
    if home.len() > 1 {
        s.replace(&home, "~")
    } else {
        s.to_string()
    }
}

fn log(s: &str) {
    if let Some(f) = LOG.lock().unwrap().as_mut() {
        use std::io::Write;
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{t}] {}", private(s));
        let _ = f.flush();
    }
}

/// A tool's run in the log: its command line, how it ended and all it printed on stderr.
fn log_run(cmd: &Command, status: &std::process::ExitStatus, stderr: &[u8]) {
    let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    log(&format!("$ {} {}\n  -> {status}\n{}", cmd.get_program().to_string_lossy(), args.join(" "), capped(&String::from_utf8_lossy(stderr))));
}

/// A tool's output for the log: its first 100 and last 300 lines (the game's build prints
/// warnings by the megabyte; a report must stay attachable, and an error is at the end).
fn capped(s: &str) -> String {
    let lines: Vec<&str> = s.trim_end().lines().collect();
    if lines.len() <= 400 {
        return lines.join("\n");
    }
    format!("{}\n[... {} lines left out ...]\n{}", lines[..100].join("\n"), lines.len() - 400, lines[lines.len() - 300..].join("\n"))
}

fn log_open(data: &Path) {
    let _ = std::fs::create_dir_all(data);
    *LOG.lock().unwrap() = std::fs::File::create(data.join(LOG_NAME)).ok();
    log(&format!(
        "LMA Manager 2007 first run: lma-app {} ({}), {} {}, data folder {}",
        env!("CARGO_PKG_VERSION"),
        stamp(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        data.display()
    ));
    for k in ["RUSTUP_TOOLCHAIN", "RUSTUP_HOME", "CARGO_HOME", "RUSTFLAGS", "RUSTC_WRAPPER"] {
        if let Some(v) = std::env::var_os(k) {
            log(&format!("player's environment: {k}={} (not used by the build)", v.to_string_lossy()));
        }
    }
}

/// Known first-run problems: a code to quote in a report, and what the player can do.
pub const KNOWN: [(&str, &[&str], &str); 8] = [
    ("SETUP-RUST-DEFAULT", &["no default is configured", "no default toolchain"], "Rust's settings on this computer got in the way. Press Enter to try again; if it happens again, report it with setup.log."),
    ("SETUP-NETWORK", &["couldn't download", "Could not resolve host", "failed to download", "spurious network error", "Unable to connect", "network is unreachable"], "The download failed: check this computer is online (a VPN or firewall can block it), then press Enter."),
    ("SETUP-DISK", &["No space left on device", "os error 28", "os error 112", "not enough space on the disk"], "The disk is full: the build needs about 15 GB free. Free some space, then press Enter."),
    ("SETUP-BLOCKED", &["Access is denied", "os error 5)", "Permission denied", "os error 13", "used by another process", "os error 32"], "Something blocked a file (often antivirus): allow the app's data folder in your antivirus, then press Enter."),
    ("SETUP-PATH-LONG", &["os error 206", "filename or extension is too long", "path too long"], "A file path is too long for Windows: move the app to a short folder such as C:\\LMA, then press Enter."),
    ("SETUP-MEMORY", &["memory allocation of", "out of memory", "signal: 9, SIGKILL", "os error 1455", "paging file is too small"], "The computer ran out of memory: close other programs (the build needs about 8 GB), then press Enter."),
    ("SETUP-LINKER", &["linker `cc` not found", "link.exe` not found", "xcrun: error", "invalid active developer path"], "The C tools the build needs are missing (Mac: Apple's Command Line Tools). Install them, then press Enter."),
    ("SETUP-SOURCE", &["isn't next to the app", "couldn't find a 'source'"], "The download is incomplete: unzip the whole download again (keep the 'source' folder beside the app)."),
];

/// The known problem a failure looks like (from its message and the whole log).
pub fn diagnose(text: &str) -> Option<(&'static str, &'static str)> {
    KNOWN.iter().find(|(_, pats, _)| pats.iter().any(|p| text.contains(p))).map(|(code, _, fix)| (*code, *fix))
}

/// The screen's text for a failure: what failed, the known fix if any, and where the details are.
fn failure(e: &str, data: Option<&Path>) -> String {
    let log_text = data.and_then(|d| std::fs::read_to_string(d.join(LOG_NAME)).ok()).unwrap_or_default();
    let mut s = private(e);
    match diagnose(&format!("{e}\n{log_text}")) {
        Some((code, fix)) => s += &format!("\n\n{fix}\n[{code}]"),
        None => s += "\n\n[SETUP-OTHER]",
    }
    if data.is_some_and(|d| d.join(LOG_NAME).is_file()) {
        s += &format!("\nThe details are in {LOG_NAME}: press O to open its folder, and attach it to a bug report.");
    }
    s
}

/// The whole preparation (run on its own thread): ends Done or Failed.
pub fn run(xex: &Path, state: &Mutex<State>) {
    let set = |s: State| *state.lock().unwrap() = s;
    let data = data_dir();
    match prepare(xex, &set) {
        Ok(exe) => {
            log(&format!("done: {}", exe.display()));
            set(State::Done(exe))
        }
        Err(e) => {
            log(&format!("FAILED: {e}"));
            set(State::Failed(failure(&e, data.as_deref())))
        }
    }
}

fn prepare(xex: &Path, set: &dyn Fn(State)) -> Result<PathBuf, String> {
    let work = |stage, pct: Option<u32>, detail: &str| {
        // the step's detail is for setup.log (each one once: the build's progress repeats it)
        if !detail.is_empty() && pct.is_none() {
            log(detail);
        }
        set(State::Working { stage, pct, detail: detail.to_string() })
    };
    let data = data_dir().ok_or("no folder for the app's data on this computer")?;
    log_open(&data);
    let (tools, build) = (data.join("tools"), data.join("build"));
    // 1. a compiler
    work(0, None, "Setting up the compiler");
    if let Some(e) = missing_c_tools() {
        return Err(e);
    }
    let cargo = match find_cargo(&tools) {
        Some(c) => c,
        None => {
            std::fs::create_dir_all(&tools).map_err(|e| e.to_string())?;
            let url = rustup_url().ok_or("this computer's system isn't supported yet")?;
            let init = tools.join(format!("rustup-init{EXE}"));
            work(0, None, "Downloading the Rust compiler (about 300 MB once)");
            download(&url, &init)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&init, std::fs::Permissions::from_mode(0o755));
            }
            work(0, None, "Installing the Rust compiler (private to this app)");
            let mut c = Command::new(&init);
            c.args(["-y", "--profile", "minimal", "--default-toolchain", TOOLCHAIN, "--no-modify-path"])
                .env("CARGO_HOME", tools.join("cargo"))
                .env("RUSTUP_HOME", tools.join("rustup"))
                .env_remove("RUSTUP_TOOLCHAIN");
            let out = c.stdout(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| format!("the Rust installer couldn't start: {e}"))?;
            log_run(&c, &out.status, &out.stderr);
            if !out.status.success() {
                return Err(format!("the Rust compiler couldn't be installed:\n{}", tail(&out.stderr)));
            }
            find_cargo(&tools).ok_or("the Rust compiler was installed but cargo isn't there")?
        }
    };
    // a toolchain that runs (installs stable if the private rustup has no default)
    work(0, None, "Checking the Rust compiler");
    let toolchain = usable_toolchain(&tools, &cargo)?;
    // 2. the source, copied where the build may write
    work(1, None, "");
    let src = source_dir().ok_or("the game's source isn't next to the app (a 'source' folder)")?;
    if !build.join("lma-rs").join("Cargo.toml").is_file() || std::fs::read_to_string(build.join(".built-by")).ok().as_deref() != Some(&stamp()) {
        let _ = std::fs::remove_file(build.join(".built-by"));
        copy_tree(&src, &build).map_err(|e| format!("copying the source: {e}"))?;
    }
    let rs = build.join("lma-rs");
    let cargo_cmd = |args: &[&str]| {
        let mut c = Command::new(&cargo);
        c.args(args).current_dir(&rs);
        cargo_env(&mut c, &tools, &cargo, toolchain);
        c
    };
    // 3. the recompiler, then the game's code from the player's default.xex
    work(2, None, "Building the recompiler");
    let mut c = cargo_cmd(&["build", "--release", "-p", "recomp"]);
    let out = c.stdout(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| e.to_string())?;
    log_run(&c, &out.status, &out.stderr);
    if !out.status.success() {
        return Err(format!("building the recompiler failed:\n{}", tail(&out.stderr)));
    }
    work(2, None, "Translating every function of the game (a minute or two)");
    let recomp = rs.join("target").join("release").join(format!("lma-recomp{EXE}"));
    let mut c = Command::new(&recomp);
    c.arg(xex).args(["all", "crates/game-blocks", "999999", "32"]).current_dir(&rs);
    let out = c.output().map_err(|e| e.to_string())?;
    log_run(&c, &out.status, &out.stderr);
    if !out.status.success() {
        return Err(format!("recompiling the game failed:\n{}", tail(&out.stderr)));
    }
    // 4. the game, with a progress bar from cargo's own messages
    // the whole: the packages this build compiles (cargo tree), else every package in the lock
    let tree = cargo_cmd(&["tree", "-p", "lma-app", "-e", "normal,build", "--prefix", "none"]).stderr(Stdio::null()).output().ok();
    let total = tree.filter(|o| o.status.success()).map(|o| tree_count(&o.stdout)).filter(|&n| n > 0).unwrap_or_else(|| crate_count(&rs.join("Cargo.lock")));
    work(3, Some(0), "");
    // the game's sound: the decoder-only static FFmpeg shipped beside the source (tools/ffmpeg_min.sh's
    // output as `ffmpeg-min/`, LGPL); without it the game builds and runs silent
    let ffmpeg = build.join("ffmpeg-min");
    let sound = ffmpeg.join("include").is_dir() && ffmpeg.join("lib").is_dir();
    let mut args = vec!["build", "--release", "-p", "lma-app", "--message-format", "json-render-diagnostics"];
    if sound {
        args.extend(["--features", "xma-ffmpeg"]);
    }
    let mut cmd = cargo_cmd(&args);
    if sound {
        cmd.env("FFMPEG_DIR", &ffmpeg).env("FFMPEG_STATIC", "1");
    }
    // the game's parts take a few GB each to compile: one per core ran a 32 GB PC out of
    // memory (#1143); a CARGO_BUILD_JOBS the player set wins
    if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
        if let Some(gb) = memory_gb() {
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
            let jobs = build_jobs(cores, gb);
            log(&format!("{jobs} build jobs ({cores} cores, {gb} GB)"));
            cmd.env("CARGO_BUILD_JOBS", jobs.to_string());
        }
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stderr = child.stderr.take().map(|e| std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = std::io::Read::read_to_end(&mut std::io::BufReader::new(e), &mut v);
        v
    }));
    let mut done = 0u32;
    // the 32 parts (the game's own code) come last and each takes many times a library's time:
    // counted PART_WEIGHT times, or the bar sat at 80-99% for the last minutes
    let whole = total + (GAME_PARTS + 1) * (PART_WEIGHT - 1);
    for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        // one artifact per package (a build script is a second one: not counted)
        if line.contains("\"reason\":\"compiler-artifact\"") && !line.contains("\"kind\":[\"custom-build\"]") {
            let name = line.split("\"name\":\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("");
            done += part_weight(name);
            let detail = if name.starts_with("gb") { format!("the game's code: part {name}") } else { name.to_string() };
            work(3, Some((done * 100 / whole).min(99)), &detail);
        }
    }
    let st = child.wait().map_err(|e| e.to_string())?;
    let err = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
    log_run(&cmd, &st, &err);
    if !st.success() {
        return Err(format!("building the game failed:\n{}", tail(&err)));
    }
    let exe = rs.join("target").join("release").join(format!("lma-app{EXE}"));
    std::fs::write(build.join(".built-by"), stamp()).map_err(|e| e.to_string())?;
    Ok(exe)
}

/// The last lines of a tool's output, for an error message.
fn tail(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(8)..].join("\n")
}

/// The launcher's text for the preparation.
pub fn note(state: &State) -> String {
    match state {
        State::Idle => String::new(),
        // one bar for the whole setup; the detail goes to setup.log, not the screen
        State::Working { stage, pct, .. } => {
            let stage = (*stage).min(STAGES.len() - 1);
            format!(
                "Setting up the game\n\n{}   {}\nStep {} of {}: {}\n\nAbout 20 minutes, first time only.\nYou can leave it running.",
                crate::install::bar(overall(stage, *pct)),
                crate::install::clock(),
                stage + 1,
                STAGES.len(),
                STAGES[stage]
            )
        }
        State::Done(_) => "Ready! Starting the game...".into(),
        State::Failed(e) => format!("Setup didn't work:\n\n{e}\n\nPress Enter (A on a pad) to try again."),
    }
}

/// Starts the preparation for the game at `xex` (once).
pub fn start(prepare: &Prepare, xex: PathBuf) {
    let mut s = prepare.0.lock().unwrap();
    if matches!(*s, State::Working { .. } | State::Done(_)) {
        return;
    }
    *s = State::Working { stage: 0, pct: None, detail: String::new() };
    let state = prepare.0.clone();
    std::thread::spawn(move || run(&xex, &state));
}

/// O on a failed first run opens the folder with setup.log (to attach it to a report).
pub fn open_log(keys: bevy::prelude::Res<bevy::prelude::ButtonInput<bevy::prelude::KeyCode>>, prepare: bevy::prelude::Res<Prepare>) {
    if !keys.just_pressed(bevy::prelude::KeyCode::KeyO) || !matches!(*prepare.0.lock().unwrap(), State::Failed(_)) {
        return;
    }
    if let Some(d) = data_dir() {
        let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let _ = Command::new(opener).arg(&d).spawn();
    }
}

/// The launcher follows the preparation, and hands over to the built game when it's done.
pub fn follow(prepare: bevy::prelude::Res<Prepare>, mut launcher: bevy::prelude::ResMut<crate::launcher::Launcher>) {
    let state = prepare.0.lock().unwrap().clone();
    if state == State::Idle {
        return;
    }
    let text = note(&state);
    if launcher.note != text {
        launcher.note = text;
    }
    if let State::Done(exe) = state {
        let e = handover(&exe);
        *prepare.0.lock().unwrap() = State::Failed(format!("the game is built but couldn't be started: {e}\n{}", exe.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The built game gets the glyph sets the shell app found, but never over a variable the
    /// player set (#908 review).
    #[test]
    fn the_handover_passes_the_glyph_sets_on() {
        let find = |set: &str| (set == "ps5").then(|| PathBuf::from("/app/assets/glyphs/ps5"));
        assert_eq!(glyph_env(find, |_| false), [("LMA_GLYPHS_PS5".to_string(), PathBuf::from("/app/assets/glyphs/ps5"))]);
        assert!(glyph_env(find, |v| v == "LMA_GLYPHS_PS5").is_empty());
    }

    #[test]
    fn the_note_is_one_bar_for_the_whole_setup() {
        // halfway through the build: 30% + half of the last 70%
        let n = note(&State::Working { stage: 3, pct: Some(50), detail: "the game's code: part gb07".into() });
        assert!(n.contains(&format!("[{}{}]  65%", "#".repeat(19), "-".repeat(11))), "{n}");
        assert!(n.contains("Step 4 of 4: Building the game"), "{n}");
        assert!(!n.contains("gb07"), "the detail is for the log: {n}");
        // a step with no measure of its own still shows the bar, at where that step starts
        let n = note(&State::Working { stage: 0, pct: None, detail: "Installing the Rust compiler".into() });
        assert!(n.contains("]  0%") && n.contains("Step 1 of 4: Getting the compiler"), "{n}");
        assert_eq!((overall(1, None), overall(2, None), overall(3, Some(100))), (10, 13, 100));
        assert_eq!((part_weight("gb07"), part_weight("gb31"), part_weight("bevy_ecs"), part_weight("gbx1")), (PART_WEIGHT, PART_WEIGHT, 1, 1));
    }

    #[test]
    fn the_copy_skips_build_output_and_parts() {
        let d = std::env::temp_dir().join(format!("lma-prepare-copy-{}", std::process::id()));
        let (src, dst) = (d.join("src"), d.join("dst"));
        for p in ["lma-rs/crates/a.rs", "lma-rs/target/big", "lma-rs/crates/game-blocks/parts/gb00.rs", ".git/HEAD"] {
            let f = src.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        copy_tree(&src, &dst).unwrap();
        assert!(dst.join("lma-rs/crates/a.rs").is_file());
        for p in ["lma-rs/target", "lma-rs/crates/game-blocks/parts", ".git"] {
            assert!(!dst.join(p).exists(), "{p} copied");
        }
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn a_rustup_without_a_default_is_recognised() {
        // the message a player saw (rustup 1.28, Windows)
        let e = b"error: rustup could not choose a version of cargo to run, because one wasn't specified explicitly, and no default is configured.\nhelp: run 'rustup default stable' to download the latest stable release of Rust and set it as your default toolchain.";
        assert!(no_default_toolchain(e));
        assert!(!no_default_toolchain(b"error: linker `cc` not found"));
    }

    #[test]
    fn an_msvc_rustc_is_not_gnu() {
        assert!(!host_is_gnu(b"rustc 1.100.1\nhost: x86_64-pc-windows-msvc\n"));
        assert!(host_is_gnu(b"rustc 1.100.1\nhost: x86_64-pc-windows-gnu\n"));
        assert!(host_is_gnu(b"rustc 1.100.1\nhost: aarch64-apple-darwin\n"));
    }

    #[test]
    fn a_long_output_keeps_its_start_and_end() {
        let long: String = (0..10_000).map(|i| format!("line {i}\n")).collect();
        let c = capped(&long);
        assert_eq!(c.lines().count(), 401);
        assert!(c.starts_with("line 0\n") && c.ends_with("line 9999") && c.contains("[... 9600 lines left out ...]"));
        assert_eq!(capped("a\nb\n"), "a\nb");
    }

    #[test]
    fn known_problems_get_a_code_and_a_fix() {
        let issue = "error: rustup could not choose a version of cargo to run, because one wasn't specified explicitly, and no default is configured.";
        assert_eq!(diagnose(issue).map(|d| d.0), Some("SETUP-RUST-DEFAULT"));
        assert_eq!(diagnose("error: failed to write: No space left on device (os error 28)").map(|d| d.0), Some("SETUP-DISK"));
        assert_eq!(diagnose("Access is denied. (os error 5)").map(|d| d.0), Some("SETUP-BLOCKED"));
        assert_eq!(diagnose("error: linker `link.exe` not found").map(|d| d.0), Some("SETUP-LINKER"));
        assert_eq!(diagnose("couldn't download the compiler from https://x (is this computer online?)").map(|d| d.0), Some("SETUP-NETWORK"));
        assert_eq!(diagnose("something new"), None);
        let codes: std::collections::BTreeSet<_> = KNOWN.iter().map(|k| k.0).collect();
        assert_eq!(codes.len(), KNOWN.len(), "codes are unique");
    }

    #[test]
    fn a_failure_points_at_the_log_and_hides_the_home_folder() {
        let d = std::env::temp_dir().join(format!("lma-prep-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        log_open(&d);
        log("error: something odd");
        *LOG.lock().unwrap() = None;
        let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap();
        let text = failure(&format!("building failed in {home}/x"), Some(&d));
        assert!(text.contains("~/x") && !text.contains(&home), "{text}");
        assert!(text.contains("[SETUP-OTHER]") && text.contains("press O") && text.contains(LOG_NAME), "{text}");
        let log_text = std::fs::read_to_string(d.join(LOG_NAME)).unwrap();
        assert!(log_text.contains("first run") && log_text.contains("something odd"), "{log_text}");
        assert!(!failure("x", None).contains("press O"), "no log, no pointer to it");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_the_apps_own_cargo_is_used() {
        let d = std::env::temp_dir().join(format!("lma-prep-cargo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(find_cargo(&d), None, "the computer's Rust is never picked");
        let bin = d.join("cargo").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(format!("cargo{EXE}")), b"").unwrap();
        assert_eq!(find_cargo(&d), Some(bin.join(format!("cargo{EXE}"))));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_players_rust_settings_are_cleared() {
        let mut c = Command::new("cargo");
        cargo_env(&mut c, Path::new("/t"), Path::new("/t/cargo/bin/cargo"), None);
        assert!(c.get_envs().any(|(k, v)| k == "RUSTFLAGS" && v.is_none()));
        assert!(c.get_envs().any(|(k, v)| k == "RUSTUP_TOOLCHAIN" && v.is_none()));
        // joined as cargo_env joins it: "/t\rustup" on Windows
        assert!(c.get_envs().any(|(k, v)| k == "RUSTUP_HOME" && v == Some(Path::new("/t").join("rustup").as_os_str())));
    }

    #[test]
    fn a_pinned_toolchain_reaches_cargo() {
        let mut c = Command::new("cargo");
        cargo_env(&mut c, Path::new("/nowhere"), Path::new("/usr/bin/cargo"), Some(TOOLCHAIN));
        assert!(c.get_envs().any(|(k, v)| k == "RUSTUP_TOOLCHAIN" && v == Some(TOOLCHAIN.as_ref())));
    }

    #[test]
    fn a_rustup_installer_for_this_computer() {
        let url = rustup_url().expect("the Mac and the PC are supported");
        assert!(url.starts_with("https://static.rust-lang.org/rustup/dist/") && url.contains("rustup-init"), "{url}");
    }

    /// The machines that build this (the Mac with its Command Line Tools, CI) have a C compiler,
    /// so the check passes there; on Windows the GNU toolchain brings its own.
    #[test]
    fn a_build_machine_has_its_c_tools() {
        assert_eq!(missing_c_tools(), None);
        assert!(!cfg!(windows) || TOOLCHAIN.ends_with("windows-gnu"));
    }

    /// A later start hands over to the built game only while the stamp is this app's: an updated
    /// app (another size or time) builds again.
    #[test]
    fn the_built_game_is_used_only_with_this_apps_stamp() {
        let d = std::env::temp_dir().join(format!("lma-prepare-built-{}", std::process::id()));
        let exe = d.join("build/lma-rs/target/release").join(format!("lma-app{EXE}"));
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        // LMA_DATA_DIR is read only by data_dir(), and no other test sets it
        std::env::set_var("LMA_DATA_DIR", &d);
        assert_eq!(built_game(), None, "no stamp: not built by this app");
        std::fs::write(d.join("build/.built-by"), "1 other").unwrap();
        assert_eq!(built_game(), None, "another app's stamp");
        std::fs::write(d.join("build/.built-by"), stamp()).unwrap();
        assert_eq!(built_game(), Some(exe));
        std::env::remove_var("LMA_DATA_DIR");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn a_failure_says_why_and_how_to_retry() {
        let n = note(&State::Failed("no network".into()));
        assert!(n.contains("no network") && n.contains("Press Enter (A on a pad) to try again"), "{n}");
    }

    #[test]
    fn the_tree_counts_each_package_once() {
        assert_eq!(tree_count(b"lma-app v0.1.0 (/x)\nbevy v0.16.1\nlog v0.4.27\nlog v0.4.27 (*)\n\n"), 3);
    }

    #[test]
    fn the_crate_count_comes_from_the_lock() {
        let d = std::env::temp_dir().join(format!("lma-prepare-lock-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("Cargo.lock"), "[[package]]\nname = \"a\"\n\n[[package]]\nname = \"b\"\n").unwrap();
        assert_eq!(crate_count(&d.join("Cargo.lock")), 2);
        std::fs::remove_dir_all(d).ok();
    }

    /// The whole first run, from a default.xex to a built game (10-30 min):
    /// `LMA_PREPARE_XEX=<default.xex> LMA_DATA_DIR=<empty dir> LMA_SOURCE=<checkout> cargo test -p lma-app --bin lma-app -- --ignored the_whole_first_run --nocapture`
    #[test]
    #[ignore]
    fn the_whole_first_run() {
        let xex = PathBuf::from(std::env::var_os("LMA_PREPARE_XEX").expect("LMA_PREPARE_XEX"));
        let last = Mutex::new(String::new());
        let r = prepare(&xex, &|s| {
            let n = note(&s);
            let mut l = last.lock().unwrap();
            if *l != n {
                eprintln!("{n}\n--");
                *l = n;
            }
        });
        let exe = r.expect("the preparation failed");
        assert!(exe.is_file(), "{}", exe.display());
    }

    /// The game build's jobs follow the memory (one per 8 GB) and never pass the cores.
    #[test]
    fn build_jobs_follow_the_memory() {
        assert_eq!(build_jobs(16, 32), 4);
        assert_eq!(build_jobs(16, 16), 2);
        assert_eq!(build_jobs(8, 8), 1);
        assert_eq!(build_jobs(8, 4), 1);
        assert_eq!(build_jobs(4, 128), 4);
        assert_eq!(build_jobs(0, 64), 1);
        assert!(memory_gb().is_some_and(|gb| gb > 0), "this computer's memory");
    }
}
