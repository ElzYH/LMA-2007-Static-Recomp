//! A desktop shortcut to the app, made once when the game is first installed (Windows). The
//! download is a plain zip with no installer, so nothing else makes one (the Mac has LMA.app).

/// The shortcut's name on the desktop.
pub const NAME: &str = "LMA Manager 2007";

/// The PowerShell that makes the shortcut: the desktop's real folder (OneDrive moves it), and the
/// paths from the environment, so no path is ever quoted into the script.
const SCRIPT: &str = "$d = [Environment]::GetFolderPath('Desktop'); \
    if (-not $d) { exit 1 }; \
    $p = Join-Path $d ($env:LMA_SHORTCUT_NAME + '.lnk'); \
    if (Test-Path -LiteralPath $p) { exit 0 }; \
    $s = (New-Object -ComObject WScript.Shell).CreateShortcut($p); \
    $s.TargetPath = $env:LMA_SHORTCUT_EXE; \
    $s.WorkingDirectory = $env:LMA_SHORTCUT_DIR; \
    $s.IconLocation = $env:LMA_SHORTCUT_EXE + ',0'; \
    $s.Description = 'Play LMA Manager 2007'; \
    $s.Save()";

/// Makes the desktop shortcut to this app if there isn't one (Windows; elsewhere nothing). It
/// runs in the background and a failure only goes to the log: the game doesn't need it.
pub fn make() {
    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else { return };
        let Some(dir) = exe.parent().map(|d| d.to_path_buf()) else { return };
        std::thread::spawn(move || {
            use std::os::windows::process::CommandExt;
            const NO_WINDOW: u32 = 0x0800_0000;
            let out = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
                .env("LMA_SHORTCUT_NAME", NAME)
                .env("LMA_SHORTCUT_EXE", &exe)
                .env("LMA_SHORTCUT_DIR", &dir)
                .creation_flags(NO_WINDOW)
                .output();
            match out {
                Ok(o) if o.status.success() => {}
                Ok(o) => eprintln!("lma-app: no desktop shortcut ({})", String::from_utf8_lossy(&o.stderr).trim()),
                Err(e) => eprintln!("lma-app: no desktop shortcut ({e})"),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The script takes every path from the environment: nothing is spliced into it.
    #[test]
    fn the_script_takes_its_paths_from_the_environment() {
        for v in ["$env:LMA_SHORTCUT_NAME", "$env:LMA_SHORTCUT_EXE", "$env:LMA_SHORTCUT_DIR", "Test-Path -LiteralPath"] {
            assert!(SCRIPT.contains(v), "{v}");
        }
        assert!(!SCRIPT.contains(":\\"), "no path written into the script");
    }

    /// On this computer (Windows): the script makes a working shortcut in a given folder.
    #[cfg(windows)]
    #[test]
    fn the_script_makes_a_shortcut() {
        let d = std::env::temp_dir().join(format!("lma-shortcut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // the same script with the desktop swapped for the test folder
        let script = SCRIPT.replace("[Environment]::GetFolderPath('Desktop')", "$env:LMA_TEST_DESKTOP");
        let exe = std::env::current_exe().unwrap();
        let st = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
            .env("LMA_TEST_DESKTOP", &d)
            .env("LMA_SHORTCUT_NAME", NAME)
            .env("LMA_SHORTCUT_EXE", &exe)
            .env("LMA_SHORTCUT_DIR", exe.parent().unwrap())
            .status()
            .unwrap();
        assert!(st.success());
        let lnk = d.join(format!("{NAME}.lnk"));
        assert!(lnk.is_file(), "{}", lnk.display());
        let _ = std::fs::remove_dir_all(&d);
    }
}
