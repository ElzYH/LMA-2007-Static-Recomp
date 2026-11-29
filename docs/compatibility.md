# What runs it, and what has been tested

What each release supports, and what has actually been tried on real machines. "Supported" means
the code is meant to handle it; "Tested" means someone ran it. If yours isn't listed or doesn't
work, open an issue: the first-run screen shows a code such as `[SETUP-DISK]`, and `setup.log`
in the app's data folder has the details (press **O** on that screen to open the folder).

## Computers

| Computer | Download | Supported | Tested |
|---|---|---|---|
| Mac, Apple Silicon (M1 or later), macOS 12+ | `lma-<version>-mac-arm64-app.zip` (LMA.app) | Yes | The full first run on an M4 Max (macOS 26): from an empty data folder it set up its own compiler, recompiled the game from the player's files, built it and started it. That took 8 minutes on a clean account with no Rust (v0.2.0) and 4 minutes in v0.3.1's test. |
| Mac, Intel | none | Build from source | Not tested. |
| Windows 10/11, x64 | `lma-<version>-windows-x64.zip` | Yes | The app opens and shows the disc screen (v0.3.0). The full first run hasn't been completed end to end on Windows yet. A player on Windows 11 got as far as building the recompiler before the Rust problem v0.3.1 fixes. |
| Windows on ARM | none | No | Not tested. |
| Linux x64 / ARM64 | none | Build from source (`tools/build_from_disc.py`) | The build script's unit tests only. Not run on a real Linux machine. |

**What the first run needs:**
- Internet once, for the compiler download (about 300 MB).
- About 15 GB of free disk space and about 8 GB of memory.
- 10 to 40 minutes.
- On a Mac, Apple's Command Line Tools. The app opens their installer if they're missing.

Nothing else: since v0.3.1 the app always uses its own private Rust compiler, whatever Rust is on the computer.

## Your copy of the game

LMA Manager 2007 for Xbox 360. No game files come with the app.

| What you give it | Supported | Tested |
|---|---|---|
| A full disc image (`.iso`) from DiscImageCreator or a similar tool (XGD1, XGD2 or XGD3) | Yes: the app finds the game partition itself | Unit tests with built test images. Not yet run on a real dump. |
| A trimmed XISO (`.iso`) | Yes | Unit tests with built test images. |
| A Games-on-Demand package: the title folder, or its header file | Yes | Unit tests with built test packages. |
| A folder that already holds `default.xex` (an extracted disc) | Yes | Yes, in every first-run test above. |
| Any of the above inside a `.zip`, `.7z` or `.rar` | Yes (.rar needs tar, 7-Zip or WinRAR on the computer, which Windows 10/11 and macOS have) | Unit tests with built archives. |

The app checks the copy before it builds: it must be the Xbox 360 release (title 434D07D2, version 1) with every file at full size. A trimmed image that dropped files, or the PS2 version, is turned away with a message.

Drop it onto the window, or press Enter (A on a pad) to pick it. To extract by hand:
`lma-cli disc <image or GOD header> extract <folder>`.

## Controls

| Input | Supported | Tested |
|---|---|---|
| Keyboard and mouse | Yes | Yes: used in every play test. |
| Xbox controllers (Xbox button prompts) | Yes | No recorded test with a real pad yet. |
| PlayStation controllers (PS5 button prompts) | Yes | No recorded test with a real pad yet. |

## Known limits

- Intel Macs, Windows on ARM and Linux have no download yet: build from source.
- Sound on Windows builds from a first run hasn't been checked by ear yet (it is linked in).
