//! Whether the computer runs on its battery, for the battery saver (F2, #844; the maintainer, 26 Oct: "at one
//! point on this laptop it would kill battery in an hour"). macOS asks IOKit's power sources,
//! Windows GetSystemPowerStatus, Linux `/sys/class/power_supply`; elsewhere, or when the answer is
//! unknown, it counts as mains.

/// True while the machine draws on its battery.
pub fn on_battery() -> bool {
    imp::on_battery()
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    type CFTypeRef = *const c_void;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
        /// "AC Power", "Battery Power" or "UPS Power"; not owned (get rule).
        fn IOPSGetProvidingPowerSourceType(snapshot: CFTypeRef) -> CFTypeRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFStringGetCString(s: CFTypeRef, buf: *mut u8, len: isize, encoding: u32) -> u8;
    }

    const UTF8: u32 = 0x0800_0100;

    pub fn on_battery() -> bool {
        // SAFETY: the snapshot is released once read; the type string belongs to it
        unsafe {
            let snap = IOPSCopyPowerSourcesInfo();
            if snap.is_null() {
                return false;
            }
            let kind = IOPSGetProvidingPowerSourceType(snap);
            let mut buf = [0u8; 64];
            let ok = !kind.is_null() && CFStringGetCString(kind, buf.as_mut_ptr(), buf.len() as isize, UTF8) != 0;
            CFRelease(snap);
            ok && buf.starts_with(b"Battery Power")
        }
    }
}

#[cfg(windows)]
mod imp {
    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }

    pub fn on_battery() -> bool {
        let mut s = SystemPowerStatus::default();
        // SAFETY: a plain struct the call fills in; ACLineStatus 0 is offline (on battery), 255 unknown
        unsafe { GetSystemPowerStatus(&mut s) != 0 && s.ac_line_status == 0 }
    }
}

/// Linux's answer from a `/sys/class/power_supply`-shaped folder: on the battery when a battery is
/// discharging and no mains, USB or UPS supply is online. A desktop (no battery), a missing folder or
/// unreadable files count as mains.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn on_battery_in(dir: &std::path::Path) -> bool {
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default();
    let (mut discharging, mut online) = (false, false);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        match read(p.join("type")).as_str() {
            "Battery" => discharging |= read(p.join("status")) == "Discharging",
            "Mains" | "USB" | "USB_C" | "UPS" => online |= read(p.join("online")) == "1",
            _ => {}
        }
    }
    discharging && !online
}

#[cfg(target_os = "linux")]
mod imp {
    pub fn on_battery() -> bool {
        super::on_battery_in(std::path::Path::new("/sys/class/power_supply"))
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod imp {
    pub fn on_battery() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    /// The query answers without crashing, quickly enough to poll every few seconds.
    #[test]
    fn the_power_source_answers_quickly() {
        let t = std::time::Instant::now();
        for _ in 0..10 {
            let _ = super::on_battery();
        }
        assert!(t.elapsed() < std::time::Duration::from_millis(500), "{:?} for 10 queries", t.elapsed());
    }

    /// Linux's power_supply folder: a discharging battery with the charger out is the battery; the
    /// charger in (mains or USB-C), a full battery, or a desktop without one is mains. (The real
    /// USB-C name has a ':' (`...USBC000:001`), which Windows can't put in a folder name.)
    #[test]
    fn linux_power_supplies() {
        let root = std::env::temp_dir().join(format!("lma-power-{}", std::process::id()));
        let case = |name: &str, supplies: &[(&str, &[(&str, &str)])]| {
            let d = root.join(name);
            for (dev, files) in supplies {
                std::fs::create_dir_all(d.join(dev)).unwrap();
                for (f, v) in *files {
                    std::fs::write(d.join(dev).join(f), format!("{v}\n")).unwrap();
                }
            }
            super::on_battery_in(&d)
        };
        let bat = |status| ("BAT0", vec![("type", "Battery"), ("status", status)]);
        let (b0, b1) = (bat("Discharging"), bat("Charging"));
        assert!(case("unplugged", &[(b0.0, &b0.1), ("AC", &[("type", "Mains"), ("online", "0")])]));
        assert!(!case("plugged", &[(b1.0, &b1.1), ("AC", &[("type", "Mains"), ("online", "1")])]));
        assert!(!case("usb_c", &[(b0.0, &b0.1), ("ucsi-source-psy-USBC000-001", &[("type", "USB"), ("online", "1")])]));
        assert!(!case("full", &[("BAT0", &[("type", "Battery"), ("status", "Full")])]));
        assert!(!case("desktop", &[("AC", &[("type", "Mains"), ("online", "1")])]));
        assert!(!super::on_battery_in(&root.join("missing")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
