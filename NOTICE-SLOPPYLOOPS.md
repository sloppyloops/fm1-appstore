# SloppyLoops fork: notice

This repository is a fork of m-apps (MIT, Copyright (c) 2026 Julius Vitkauskas, with MPL-2.0 and Apache-2.0 parts as
upstream's README and `LICENSES/` say). The fork adds `apps/sloppy` (the SloppyLoops picker), `apps/keyprobe`,
`kit/encoders.rs`, `kit/leds.rs`, `kit/master.rs`, `tools/sloppy_*`, `tests/sloppy_*` and changes a few kit and WiFi
files.

| Files | Licence |
|---|---|
| our own code: `apps/sloppy/*` (except `deps/vendor`), `apps/keyprobe`, `tools/sloppy_*`, `tests/sloppy_*` | MIT, Copyright (c) 2026 the SloppyLoops contributors |
| files with `SPDX-License-Identifier: MPL-2.0`: `apps/wifi/*` (upstream; `apps/wifi/net.rs` has four methods added for the picker, still MPL-2.0), `kit/audio.rs`, `kit/keys.rs`, `kit/encoders.rs`, `kit/leds.rs`, `kit/master.rs`, `kit/textentry.rs` | MPL-2.0 ([LICENSES/MPL-2.0.txt](LICENSES/MPL-2.0.txt)); their source is this repository |
| `apps/mp3/minimp3.rs` | CC0-1.0 (a port of minimp3) |
| `apps/sloppy/deps/vendor/*` | each crate's own licence (0BSD, MIT, Apache-2.0, BSD-3-Clause; taken under MIT where offered): see `apps/sloppy/NOTICE.TXT` |
| the Barlow font data | OFL-1.1 ([LICENSES/OFL-1.1-Barlow.txt](LICENSES/OFL-1.1-Barlow.txt)) |

The picker binary carries `apps/sloppy/NOTICE.TXT`, which names this repository as its source (MPL-2.0 §3.2).

## Credits

SloppyLoops builds on other people's open work. Thank you.

| Who | Project | What we use | Licence |
|---|---|---|---|
| Julius Vitkauskas | [m-bootloader](https://github.com/jvitkauskas/m-bootloader) | the bootloader, its spec, the RAM stage, MIDI mode, the flash drivers (this fork's base) | MIT |
| Julius Vitkauskas | [m-apps](https://github.com/jvitkauskas/m-apps) | the RAM-app kit, the WiFi app, the picker's base | MIT (parts MPL-2.0, Apache-2.0) |
| Julius Vitkauskas | [pi32v2-llvm](https://github.com/jvitkauskas/pi32v2-llvm), [pi32v2-rust](https://github.com/jvitkauskas/pi32v2-rust), [M-Flasher](https://github.com/jvitkauskas/m-flasher) | the toolchain; download-mode recovery | Apache-2.0 WITH LLVM-exception; Rust's MIT OR Apache-2.0 |
| Charles Vestal | fm1-base, [fm1-radio](https://github.com/charlesvestal/fm1-radio) | FM-1 hardware knowledge (panel, WiFi), the font generator, the password entry page `kit/textentry.rs` is adapted from | MPL-2.0 |
| Leo Kuroshita (@kurogedelic, Hügelton Instruments), Charles Vestal, Kerem Kilic (Ellic Studio) | felucca-bsp | key tables, LEDs, MASTER pot, audio out (`kit/keys.rs`, `kit/leds.rs`, `kit/master.rs`, `kit/audio.rs`) | MPL-2.0 |
| Henri David (hdavid, Optimist), Leo Kuroshita, Charles Vestal | (as credited in m-apps' `apps/wifi/NOTICE.TXT`) | the WiFi app's radio, WPA2 station and DHCP, which the picker uses as they are | MPL-2.0 (some offered GPL-3.0-only OR MPL-2.0, taken under MPL-2.0) |
| Joakim Eriksson | fm1-emu | the FM-1 emulator the boot chain and picker were tested in first; its model of the FM-1 encoders | MIT |
| Zhuhai Jieli Technology; Zhuhai Shengke / M-VAVE | AC79 SDK | hardware facts (register maps) behind the WiFi app's Apache-2.0 parts; no SDK code in the bootloader | Apache-2.0 |

Vendored crates (smoltcp, salty, heapless, ...) and minimp3 (CC0-1.0) are listed with their licences in
`apps/sloppy/NOTICE.TXT` (fm1-appstore). M-VAVE and FM-1 are M-VAVE's trademarks; this project is not affiliated
with M-VAVE.

The SloppyLoops app store and SloppyLoops Boot are maintained by SloppyLoops: issues go to
[sloppyloops/fm1-appstore](https://github.com/sloppyloops/fm1-appstore/issues), not to m-apps or m-bootloader.
