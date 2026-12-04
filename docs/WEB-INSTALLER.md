# The web installer and the unit

How the web installer page ([sloppyloops.io/get](https://sloppyloops.io/get), Chrome or Edge on a computer, Web
MIDI with SysEx) talks to an M-VAVE FM-1: which files it sends, how it puts the WiFi settings into the picker, the
route that installs the bootloader from any firmware, WiFi setup over USB MIDI, and "Remove SloppyLoops". This
document is the protocol only; it describes what "the page" does, not how the site is built. Everything the unit does
here is in this repository (`apps/sloppy`) and in the fm1-bootloader repository
(MIDI mode, the RAM stage, the boot and restore writers: its `docs/SPEC.md` §11.6-§11.11 and `docs/BOOT-V2.md`).

Sections 1 to 8 are numbered because the source refers to them by number.

## Transport and frames

The page uses `navigator.requestMIDIAccess({ sysex: true })`. The FM-1 is a class-compliant USB-MIDI device under
every program that runs on it here: the firmware's own update service, m-bootloader's MIDI mode and the RAM stage
(`FM-1 Update`, 1209:0002, identity `ota-FM-1_900`), and the picker (`FM-1 SloppyLoops`, the same IDs; section 7).
Only ports whose name looks like an FM-1, or that appeared during an install, are ever sent anything.

**The frame** (the M-UPGRADE update protocol's, as MIDI mode and the picker use it): `F0`, then 8-to-7 packed bytes
(the bytes as one bit stream, least significant bit first, cut into 7-bit groups), then `F7`. Unpacked:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 2 | `00 59` |
| 2 | 1 | command |
| 3 | 3 | body length, LE |
| 6 | n | body |
| 6+n | 1 | `~(sum of the body bytes) & 0xFF` |

Fixed messages: `UPGRADE` `F0 22 24 35 7F F7` (start an update), `F0 22 24 35 7D F7` (go to ROM download mode),
`F0 22 24 35 7E F7` (restart, MIDI mode and the stage). Identity queries: `HS_QUERY` `F0 00 32 45 00 00 00 40 7F F7`
(command `0x11`, no body: every FM-1 firmware and loader answers with a 27-byte text body) and `HS_FULL`
`F0 00 32 45 08 00 00 40 00 7E 01 F7` (the same with body `01`: firmwares built on felucca-bsp answer the short query
with `NAME_ddd` and this one with their whole identity).

**MIDI mode and the RAM stage** (fm1-bootloader SPEC §11.6, §11.7) answer, besides the update protocol:

| Command | Body | Answer |
|---|---|---|
| `0x11` | none | the 27-byte identity (`ota-FM-1_900`) |
| `0x12` | none | `MBOOT`, protocol 1, kind (1 bootloader's MIDI mode, 2 RAM stage), flags (bit 0: `0x25` answered), chip key u16, capacity u32, JEDEC ID u32, the flash's unique ID (8 bytes), two zeros, the version as text with a closing zero |
| `0x23` | `00`, address u32, count u24 (1..512) | those 8 bytes, then `count` bytes of raw flash as stored |
| `0x24` | the same | those 8 bytes, then the CRC-32 of the range, u32 |
| `0x25` | `RUN`, `00`, the app's size u32 | those 8 bytes once the app is loaded; then USB stops and the app runs |

While loading an app (`0x25`) the unit asks for it with `0x30` read requests (a flag byte, a u32 offset in the file, a
u24 length, at most 512): first the 8-byte trailer, then the whole file from the start. The page answers each with the
same 8 bytes followed by the data. Anything refused gets command `0` with body `01`. Stock firmware's update service
uses the same frame and on some versions its `0x21` erases a sector unchecked: a page asks `0x12` before any read and
never builds commands from data.

## 1. The picker file the page sends

`sloppy-sfx.app`: the release build of the picker (`make SLOPPY_RELEASE=1 build/fm1/sloppy-sfx.app`), a
self-extracting RAM app (fm1-bootloader SPEC §11.8). The page pins it by SHA-256 (see `RELEASES.md`). It is sent with
MIDI mode's or the stage's `0x25` like any RAM app; it runs from RAM, joins the WiFi in its settings (or lets the
person pick one on the unit), and shows the store. `sloppy-dry-sfx.app` is the dry-run variant, which never writes
flash.

## 2. Putting the settings into it

The file contains exactly one empty settings record: the 8 bytes `SLPYSLOT` followed by 504 zero bytes (512 in all),
uncompressed (the self-extracting stub keeps it outside the packed stream). The page replaces those 512 bytes in the
browser, then fixes the file's trailer CRC. `tools/sloppy_cfg.py` does the same on a computer.

```
record = "SLPYCFG1" + u16le(len(text)) + u16le(0) + u32le(crc32(text)) + text, zero-padded to 512 bytes
text   = "ssid=<name>\npassword=<8..63 characters, empty for an open network>\nurl=<catalog index URL>\n"
         (UTF-8, no CR or LF inside values; ssid 1..32 bytes; url http://host[:port]/path/index.sig;
          the whole text at most 496 bytes)
crc32  = the zlib / IEEE CRC-32 (reflected poly 0xEDB88320, init 0xFFFFFFFF, final xor 0xFFFFFFFF)

file = the bytes of sloppy-sfx.app
assert file[-8:-4] == "APP1"                      // the trailer: "APP1", u16 CRC, u8 board, u8 format
at   = indexOf(file[0:-8], "SLPYSLOT")            // exactly once; the 504 bytes after it all zero
file[at : at+512] = record
crc  = crc16_xmodem(file[0:-8])                   // poly 0x1021, init 0, no reflection, no final xor
file[-4:-2] = u16le(crc)
```

`crc16_xmodem`: `crc = 0; for b of data { crc ^= b << 8; repeat 8 { crc = (crc & 0x8000) ? ((crc << 1) ^ 0x1021) & 0xFFFF : (crc << 1) & 0xFFFF } }`.

The record holds the password: the page patches it in the browser only and never uploads or stores it.

**Keys of the text** (`apps/sloppy/config.rs`; `key=value` lines as `/WIFI.TXT` has them, `docs/WIFI-TXT.md`, `#`
comments allowed):

| Key | Meaning |
|---|---|
| `ssid`, `password` | the network. Both may be left out: the picker then shows "Pick your WiFi" on the unit (the networks it hears; the password typed on the piano keys) |
| `url` | the signed catalog index's URL (`http://`, see `docs/CATALOG.md`); its other files are found beside it |
| `install=1` | keep the picker on the unit without asking (section 3) |
| `clock=keep` / `clock=fast` | leave the CPU clock as started / raise it to 320 MHz from `run-ram` too |
| `keys=`, `auto=`, `then=`, `end=` | test and dry-run builds only (fm1-bootloader `docs/BOOT-V2.md`, "Unattended tests") |

**Which settings win:** a record left in RAM at `0x01C1FE00` by whatever started the app is checked first, wiped once
read, and wins alone. Otherwise, if a copy of the picker is kept on the unit, the network kept beside it (the last one
that worked) wins over the file's record, and the network kept before that one, or else the file's, is tried once if
the kept one doesn't join.

## 3. Self-install and self-update

**Catalog files** (beside `index.sig`; `tools/sloppy_catalog.py --key SEED --picker SFX VERSION DIR`, formats in
`docs/CATALOG.md`):

- `picker-fm1.bin`: the slot image: a 16-byte head placeholder (`SLP2`, the app's size, generation 0, confirmed,
  tries `FF`, the version, CRC16; the unit writes its own head in its place) and `sloppy-sfx.app` as built, its
  settings record empty.
- `picker-fm1.sig`: signed like every catalog file (`SLPYSIG1` envelope, Ed25519); body 56 bytes: `SLPYPKR1`, u16
  device 1, u16 0, u32 version (0.13 = 13; higher is an update), u32 image bytes, u32 offset of the empty settings
  record in the image, SHA-256 of the image.
- `picker-fm1.roll`: the staged rollout of updates (fm1-bootloader `docs/BOOT-V2.md`, "Auto-update"). Nothing for the
  page to do.

**Started with settings and no copy kept** (the page ran it with `0x25`): after the catalog's first page it asks "Keep
SloppyLoops?" (hold PLAY 1 s: yes; REC: not now), or does it at once when the settings have `install=1`. It needs the
firmware on the unit to be one the catalog knows: the firmware's manifest says where that firmware keeps its data. For
an unknown firmware all of its data area is assumed, no slot is free, and the picker says "No room next to this
firmware" and writes nothing.

**What it does** (`selfinstall.rs`): fetches and checks `picker-fm1.sig`; picks a slot (B at `0xBD000` first, then A at
`0x9F000`, 112 KiB each) clear of the firmware's data and of `0xE0000`-`0xE8FFF`; erases that slot's head sector;
streams `picker-fm1.bin` in, writing each sector as it comes, with the settings record replaced by the running
picker's **network name, password and catalog URL only** (never `install=` or a test's keys) and the app trailer's CRC
made again; checks the SHA-256 of all of it; writes the head sector last (a self-install's head: confirmed, the next
generation); checks the copy as the bootloader does; sends the `selfinstall` metric. About 2 s of writing. It never
writes the boot area. A power cut anywhere leaves either no copy that checks or the whole copy.

**Then** it shows "SloppyLoops is kept. To start it: hold PLAY while switching on." and goes on to the store (no
restart).

**Self-update** (started from a slot, and the catalog's version is higher): by itself when the rollout file says so,
after a 3 s countdown that REC stops; or from Settings > "Check for updates". The new copy goes into the other slot on
trial, the old one stays as the fallback, the unit restarts into the new copy, and the new copy confirms itself once it
is up (fm1-bootloader `docs/BOOT-V2.md`). The settings and the keep sector are carried over. `update` metric.

Failures say what happened and "Your FM-1 is as it was."; the metric then carries `why=fail`.

## 4. What the picker shows

The splash "SLOPPYLOOPS / Firmware picker", a two-page welcome (shown once per kept copy, every time when nothing is
kept; any key goes on, and a HELLO from the page skips it), "Connecting to WiFi", "Getting the firmware list", then the
store: a home carousel with shelves, Search, A-Z and the Library. The controls it teaches: turn SELECT to browse, PLAY
to open (hold to install), REC to go back, GLO for Settings (Splash at start, Early updates, Check for updates, About
this FM-1, Remove SloppyLoops). Failures say what happened and what to do, with PLAY to try again.

### Install over another firmware

A firmware keeps its saved data (songs, presets, settings) in the FM-1's data area, `0x93000`-`0xE8FFF`, at places of
its own choosing. A different firmware installed over it reads its own places at start, and can find the old
firmware's data there instead. Some firmwares then crash at start: an install of ChoralRoot over SLOOP is known to have
left an FM-1 in ROM boot, and ChoralRoot's own installer refuses to install over SLOOP, Felucca betas and unknown
firmwares for this reason. A correct install of a good firmware can therefore still leave a unit that doesn't start.

So the picker's install has a **clean start** (`apps/sloppy/install.rs` `clean`, `picker.rs`):

- **On by default** when the chosen firmware is not the one installed (including when the installed one is unknown to
  the catalog); off when reinstalling the same firmware. On a firmware's page OCT- / OCT+ turns it off and on; the page
  says whose saved data will be erased.
- **Compulsory** when the firmware's manifest lists the installed firmware in its "clean over" list (or lists `*`, any
  other firmware, unknown ones included). These lists come from `tools/sloppy_clean_over.txt` (`<new id> over <old id
  or *>`, by catalog id), which `tools/sloppy_catalog.py` writes into each manifest (`docs/CATALOG.md`). If the person
  turned the clean start off, the picker turns it back on and asks them to hold PLAY again; nothing has been written
  at that point.
- **What it erases:** first the firmware's head sector at `0x4000` (so a cut leaves no firmware that passes the
  bootloader's check, rather than a half-cleaned one), then every sector of `0x93000`-`0xE8FFF` that isn't blank,
  except the picker's own kept slot (its copy and keep sector) and the new image's own extents. Then the install runs
  as usual. The `clean` metric is sent with the `install` metric.

The saved data of the old firmware is gone after a clean start. The page's "save a copy first" backup (the whole
flash) is the way to keep it. The page's own routes (sections 6 and 8) never write the data area except the picker's
slots; a firmware installed by another route (MIDI mode, a firmware's own updater) is written without a clean start.

## 5. Device metrics

The picker counts a few events with plain HTTP GETs to the catalog's host, the same privacy model as the site's play
statistics: no id, every value from a small fixed set, counted from the server's access log. Best effort: one try,
never in the way of a key; some are sent at once, others at the next idle moment.

```
GET http://<catalog host>/pwa/d.txt?ev=<event>[&fw=<id>]&v=<picker version>&chip=<old|new>[&why=<reason>][&t=<bucket>][&dry=1]
```

The parameters, in this order (`picker.rs` `metric`):

| Parameter | Values |
|---|---|
| `ev` | `start`, `install`, `install-fail`, `clean`, `selfinstall`, `update`, `update-confirm`, `update-fallback`, `update-later`, `remove` |
| `fw` | only a catalog id (`install`, `install-fail`, `clean`), or `picker-<version>` (`update-fallback`); absent otherwise |
| `v` | this picker's version, e.g. `0.13` |
| `chip` | `old` (P25Q80) or `new` (UC25HQ80): the FM-1's flash chip |
| `why` | `install-fail`: `net`, `hash`, `flash`, `space` or `user`; `selfinstall` / `update` / `remove`: `fail`; `update-fallback`: `trial` |
| `t` | `install`, `selfinstall`, `update`: seconds taken, as `lt10`, `10-20`, `20-30`, `30-60` or `gt60` |
| `dry` | `1` from a dry-run build (counted apart) |

| Event | When |
|---|---|
| `start` | once per run, after the firmware list's first page |
| `install` | right before the restart into the installed firmware |
| `clean` | with `install`, when that install made a clean start |
| `install-fail` | an install that stopped |
| `selfinstall`, `update` | the picker kept or updated itself (or failed to: `why=fail`) |
| `update-confirm` | a new copy confirmed itself after an update |
| `update-fallback` | the bootloader fell back from a copy that failed its trial |
| `update-later` | REC during the update countdown |
| `remove` | Remove SloppyLoops |

Never sent: a unit id, the flash's unique id, a MAC address, the WiFi name, anything typed, or anything about the
owner. Like any HTTP request, the server sees the address the request comes from; the counts come from the access
log, and the server answers anything (an empty 200 is fine).

## 6. From any firmware: the stage route and the boot writer

How the page installs the bootloader and the picker on a unit, from any firmware the RAM stage runs on (M-VAVE's
015/016, Baud Girl, Felucca, SLOOP, ChoralRoot, Melodee), with no detour through another installer and no key held.
Felucca-family firmware refuses m-bootloader's own installer package but stores the stage (fm1-bootloader SPEC
§11.7), and the stage runs RAM apps.

**Files** (from fm1-bootloader `build/fm1/`, pinned by SHA-256 as in `RELEASES.md`): `stage.fwsc` (for M-VAVE's
firmware), `stage-listed.fwsc` (for every other firmware), `boot-writer.app` (carries the exact `uboot.boot` it
installs: the page also needs that `uboot.boot` for the check in step 7), and the picker (section 1, settings with
`install=1`).

**Steps** (nothing writes before step 3 succeeds):

1. **Find.** `HS_QUERY` (2 tries, 1 s each), then `HS_FULL` (0.6 s) if the answer is `NAME_ddd`. `FM-1_0NN` (not
   `000`) -> `stage.fwsc`; any other `FM-1_<digits>` -> `stage-listed.fwsc`; `ota-FM-1_900` -> already MIDI mode or a
   stage: go to step 5; anything else -> refused. Show what will happen; nothing more is sent until the person
   confirms.
2. **Confirm** (tick and button). The person is told the unit restarts into a small helper, which installs the
   bootloader (a few seconds) and then SloppyLoops; their firmware and its sounds stay; keep the cable in.
3. **Stage it.** `UPGRADE`, wait 2 s, then answer the firmware's `0x30` reads from the package's logical image (the
   `.fwsc` without its 20 marker bytes; at most 512 bytes each, 10 ms before each answer; refuse anything outside the
   image) and the read of `0xE0000000` with `success\0`. Idle limit 8 s. A refusal shows on the unit as `UPDATE /
   FAILED -n` and writes nothing: the page says the firmware didn't take the helper and nothing was written.
4. **Wait** 3 s, then look for up to 30 s for `ota-FM-1_900` (port `FM-1 Update`, possibly under another name: also
   look at ports that appeared after step 3). **Never send `UPGRADE` to it** (the stage would install a package).
5. **Ask `0x12` first,** before any read: `MBOOT`, kind 2 (stage) or 1 (MIDI mode), flags bit 0 set, capacity
   `0x100000`, JEDEC `0x856014` or `0xB36014`. Anything else: stop, nothing written. Keep the chip key it gives. The
   stage goes back to the firmware after 5 minutes with no message, so steps 5 to 8 keep moving.
6. **Backup (offered).** The whole flash with `0x23` (512 bytes each) and `0x24` per 64 KiB to check it (about a
   minute), saved as a file on the person's computer. Then `before` = `0x24` CRC-32 of `[0, 0x4000)`.
7. **Boot writer.** `0x25 RUN` with its size; answer its `0x30` reads (the trailer first, then all of it); the `0x25`
   answer says it is loaded; USB goes. It checks the bootloader it carries, the flash chip, the boot area and the chip
   key, writes only the sectors that differ (`0x1000`, `0x2000`, `0x3000`, then `0x0000`), verifies, shows its result
   with a code for 1.5 s and returns; the stage brings USB back. Look for `ota-FM-1_900` again for up to 30 s
   (expect 3 to 6 s). While it runs: "Installing the bootloader. Don't unplug: about 5 seconds."
   **Check (read only):** `0x23` 32 bytes at `0x20` (the boot record: decode with key `0xFFFF`; CRC-16 of bytes 2..31 =
   bytes 0..1; name `uboot.boot`, address `0xA0`, length = the `uboot.boot`'s size, the file CRC at +2 = CRC-16/XMODEM
   of the `uboot.boot`), and `0x24` CRC-32 of `[0xA0, 0xA0 + size)` = CRC-32 of the `uboot.boot` as stored (its
   16-byte header and its payload each XORed with the CRC-16 keystream from `0xFFFF`). Then:
   - both match: **installed**, go on;
   - else `0x24` of `[0, 0x4000)` = `before`: **refused, nothing written**: stop. The unit's screen shows why: 16 bad
     file (reload the page), 18/19 memory chip unknown, 20 chip key, 21 boot area unknown, 22 read failed. Switching
     the unit off and on gives the firmware as it was;
   - else **written partway** (32/33 on the screen): "Keep the FM-1 on and connected: trying again", and repeat step 7
     (the writer finishes from the plan it kept in RAM). After 2 retries: keep the FM-1 on and connected and get help.
     Never tell the person to switch off now: a cut leaves no bootloader, and recovery is ROM download mode.
8. **Picker.** `0x25 RUN` the picker with `install=1` (sections 2 and 3). It keeps itself in a slot and goes on to the
   store on the unit (it doesn't return; its own USB device appears, section 7). The person is told: "Done.
   SloppyLoops is on your FM-1. From now on: switch it on and it starts your firmware after a short SloppyLoops
   screen; hold PLAY while switching on to swap firmware."

**Timeouts:** step 3 idle 8 s; step 4 and after the writer 30 s; each `0x12` or `0x23` answer 2.5 s; a `0x24` of
16 KiB 6.5 s; app loads 12 s idle.

**What the page can't see:** the writer's code itself (the stage doesn't pass it on); the check in step 7 stands in for
it, and the unit's screen shows it. A power cut during the second or so of step 7's writes leaves no bootloader; the
chip's ROM download mode (REC at power-on, or the unit's USB download device) and M-Flasher are the way back.

## 7. WiFi setup over USB MIDI, two-way

Improv-Serial style: the page never types or guesses an SSID. It asks the running picker what it hears, the person
picks one from that list and types only the password, the picker joins and answers with the exact outcome, and keeps
the network only once it has worked. Byte layer: `apps/sloppy/wire.rs`; result codes: `apps/sloppy/why.rs`; a
reference host side: `tools/sloppy_wifi_usb.py` (tested against the picker itself on the simulated unit,
`tests/sloppy_wifi_usb_test.py`).

**Finding the picker.** Every route starts an app with USB down: MIDI mode's `0x25` answers, waits, then takes its
device off the bus and runs the app. So the host sees `FM-1 Update` disappear, then a new device appear when the picker
puts its own on the bus at its start (about 1 s after the `0x25` answer): class-compliant USB-MIDI, the same IDs
1209:0002, product string **`FM-1 SloppyLoops`** (an operating system may show a cached name such as `FM-1 Update`).
With Web MIDI: listen for `statechange`, open the new input and output whose name contains `FM-1`, then send HELLO
every 0.5 s for up to 15 s until it answers. MIDI mode answers HELLO with its refusal (command `0`, body `01`): that is
how a page tells the two apart. If no host enumerates the device within 3 s (a charger, a power bank), the picker takes
it off the bus again.

The picker puts USB up on every route, also when the bootloader starts it from its slot: with the cable in and the page
open, WiFi can be fixed any time the picker is on a WiFi screen, not only right after an install.

**Frame:** as above. Example HELLO: `F0 00 32 01 02 00 00 40 7F F7`. The bodies below are unpacked bytes.

| Command | Direction | Body | Answer / meaning |
|---|---|---|---|
| `40` HELLO | page -> picker | none | `40` status: `SLPY`, protocol `01`, version u32 LE (13 = 0.13), state u8, last result u8 (`FF` none yet), flags u8 (bit 0 dry-run build, bit 1 a picker copy is stored on this FM-1, bit 2 SCAN/JOIN taken now), RSSI i8 (last join), channel u8, IPv4 4 bytes (a.b.c.d, 0 = none), name length u8, name (the network in use or being joined; never the password) |
| `41` SCAN | page -> picker | none | after the scan (about 2 s): `41` [`00`, count, then per network: RSSI i8 dBm, bars 1-4, security (0 WPA2, 1 open, 2 can't join: WPA3, enterprise, WEP), channel 1-13, name length, name], strongest first, at most 16, hidden networks left out. `41 [01]` = busy |
| `42` JOIN | page -> picker | flags (bit 0: keep it if it works; other bits 0), name length (1-32), name, password length (0 open, or 8-63), password | at once `42 [00]` accepted, `[01]` busy, `[02]` bad request; then `45` STEP events, then `43` RESULT, then (keep and success) `44` SAVED |
| `43` RESULT | picker -> page | code (table below), step reached, RSSI i8, channel, refusal kind (0 none, 1 auth status, 2 assoc status, 3 deauth reason, 4 disassoc reason), its 802.11 code u16 LE, IPv4 4 bytes | sent after every join attempt from any source (the page's, the unit's own, the start's); success (code 0) only after the catalog's first page loaded |
| `44` SAVED | picker -> page | one byte: 0 kept on the FM-1 (beside the stored picker), 1 kept with the picker copy stored just now (a self-install with `install=1`), 2 not kept: no picker copy stored on this FM-1 (used for this run only), 3 the FM-1's memory didn't take it, 4 dry-run build (nothing written) | |
| `45` STEP | picker -> page | step: 0 radio, 1 finding the network, 2 making the key (1-2 s), 3 joining, 4 getting an address, 6 getting the catalog; `07 <seconds>` waiting before trying again (backoff) | progress only |
| other | page -> picker | | `00 [01]` (as MIDI mode refuses) |

Only send `40` to `42` after HELLO has identified the picker; never send MIDI mode's commands to it (it refuses them).

**States** (HELLO status byte 9): 0 starting (splash or welcome; a HELLO skips the welcome), 1 choosing (the network
list, the password screen or a problem screen: SCAN and JOIN taken), 2 joining, 3 getting the catalog, 4 in the store
(SCAN and JOIN answered busy: the WiFi works; to change it, restart the picker). Requests that arrive during 2 or 3 are
answered when the picker next waits on a screen.

**Result codes** (RESULT byte 0, HELLO status byte 10; never renumbered), and what the page should say:

| Code | Meaning | The page says / does |
|---:|---|---|
| 0 | joined, got an address, reached the catalog | done (wait for SAVED if keeping) |
| 1 | not heard on 2.4 GHz | "Not found: is it a 5 GHz-only network? The FM-1 needs 2.4 GHz." Scan again |
| 2 | WPA3-only, enterprise, WEP, or protected management frames required | use a WPA2 network or a phone hotspot |
| 3 | needs a password (none sent) | ask for it |
| 4 | wrong password (the handshake's third message never came with a decent signal, at least -75 dBm, or the router sent reason 2, 14, 15 or 23) | "That password didn't work: check capitals and try again"; keep the typed password editable |
| 5 | too far (the same failure, or no answer, with a weak signal) | move the FM-1 closer and try again (don't blame the password) |
| 6 | the router didn't answer (decent signal) | try again, or restart the router |
| 7 | the router refused it (a MAC filter or similar) | the router may block new devices |
| 8 | the router is full (status 17 / reason 5) | too many devices on the router |
| 9 | no handshake started | restart the router, then try again |
| 10 | joined, no address (DHCP) | the router gave no address |
| 11 | no DNS | no internet on this WiFi (name lookup failed) |
| 12 | catalog unreachable (connect, timeout, HTTP 4xx/5xx) | can't reach the SloppyLoops catalog |
| 13 | a sign-in page (HTTP 3xx/511, or HTML where the catalog should be) | this WiFi needs a sign-in page, which the FM-1 can't open: use another WiFi or a phone hotspot |
| 14 | the catalog didn't check | the firmware list didn't load right: try again in a minute |

**Keeping.** A network (from the page or typed on the unit) is written only after it has joined, got an address and
loaded the catalog's first page: a failed attempt never overwrites a working one. It goes into the keep sector beside
the stored picker, at keep sector + 2048 (the 512-byte record of section 2); the network kept before it moves to keep
sector + 2560 (a new password for the same network replaces it in place). A later start tries the kept network, and
if it doesn't join, the previous one (or the file's own), before showing anything.

**Backoff.** After three failed joins in a row to one network, every further try waits 15 s first (STEP `07 0F`; the
unit shows "Waiting a moment"), so routers that block a station after repeated failures don't lock the FM-1 out. The
page shows the wait and doesn't send more JOINs (they're answered when the wait ends).

**Timeouts (page):** HELLO answer 1 s (retry every 0.5 s, 15 s in all after `0x25`); SCAN answer 6 s; JOIN's
accepted/busy 1 s; RESULT 75 s after accepted (a join takes up to about 25 s, the catalog up to about 15 s, plus a
15 s backoff); SAVED 30 s after RESULT 0 (a self-install with `install=1` writes the picker first).

**The unit's own screens:** every WiFi problem screen says the reason and what to do, and in its bar "Or fix it at
sloppyloops.io/get, by cable"; PLAY tries again (or retypes the password when that is the cure), SELECT picks another
network, REC goes back to the list.

The bodies don't depend on USB: another transport (for example an HTTP setup page served by the unit as an access
point) could carry the same JOIN body and RESULT/SAVED bytes; the picker takes requests from any source.

## 8. Boot v2: the start, and "Remove SloppyLoops"

**What the unit does at power-on** (fm1-bootloader `docs/BOOT-V2.md`), for the page's text:

| At power-on | |
|---|---|
| nothing | "SLOPPY LOOPS / HOLD PLAY TO SWAP" for about half a second, then the firmware (Settings on the unit can turn the screen off) |
| PLAY held | straight into SloppyLoops (no menu) |
| HOME held a second | the bootloader's menu (MIDI MODE, DOWNLOAD MODE, SLOPPYLOOPS, BOOT APP) |
| REC held a second | ROM download mode (M-Flasher) |
| any other key | the firmware at once (its own power-on shortcuts work as before) |

With no SloppyLoops kept on the unit (removed, or never kept), it starts exactly as m-bootloader: PLAY held opens the
menu, and there is no splash. **MIDI mode for the page:** "hold HOME while switching on, then choose MIDI MODE" (once
SloppyLoops is kept, PLAY opens SloppyLoops instead). SloppyLoops updates itself (on WiFi, inside SloppyLoops only,
never while a firmware plays); if a new version doesn't start, the unit goes back to the one before by itself.

**Remove SloppyLoops** (behind the same Web MIDI connection as installing):

1. **"Remove SloppyLoops, keep the bootloader"** (no backup needed, no risk): done on the unit. Hold PLAY while
   switching on, press GLO, choose "Remove SloppyLoops", hold PLAY. The unit erases SloppyLoops' copies and keep
   sectors and restarts into the firmware. No page step. GLO works on the WiFi problem screens too, so a unit whose
   WiFi doesn't work can still do it.
2. **"Back to the M-VAVE bootloader"** (needs the backup the page saved before installing; the person picks the file,
   and it never leaves the computer):
   - Check the file: exactly 1 MiB. Its first 16 KiB are what goes back.
   - Reach the stage or MIDI mode as in section 6, steps 1 to 5 (`ota-FM-1_900`, the `0x12` checks).
   - **Fill the restore writer:** in `restore-writer.app` (fm1-bootloader `build/fm1/`, pinned by SHA-256) find the 8
     bytes `SLPYRST1` (exactly once in the file; the 16,384 bytes after it are all zero), replace those 16,384 bytes
     with the backup's bytes `[0, 0x4000)`, then fix the trailer CRC as section 2 does (`crc16_xmodem(file[0:-8])`
     into `file[-4:-2]`).
   - `before` = `0x24` CRC-32 of `[0, 0x4000)`. "Putting the M-VAVE bootloader back. Don't unplug: about 5 seconds."
   - `0x25 RUN` it as the boot writer (section 6 step 7: answer its `0x30` reads, wait for the stage to come back).
   - **Check:** `0x24` CRC-32 of `[0, 0x4000)` = CRC-32 of the backup's first 16 KiB: **restored** ("Done: switch the
     FM-1 off and on. It starts your firmware with M-VAVE's bootloader; SloppyLoops is gone."). Else = `before`:
     refused, nothing written; the unit's screen shows the code (below). Else written partway (32/33 on the screen):
     "Keep the FM-1 on and connected: trying again", and run it again (it starts over from the same file); after 2
     retries, keep it on and get help.
   - After the boot area, it also erases SloppyLoops' copies on the unit (only slots whose SloppyLoops head checks).
   - **No backup:** M-VAVE's own updater puts the M-VAVE firmware and bootloader back. This project never ships
     M-VAVE's or JieLi's bootloader.

**Codes** of the restore writer (the boot writer's, plus 23): 0 restored, 1 already the same (nothing written at
all), 16 bad file (reload the page), 17 started from `run-ram` (nothing written), 18 no flash or not 1 MiB, 19 unknown
flash chip, 20 **this backup is from another FM-1** (its chip key isn't this unit's), 22 read failed, 23 **the
backup's bootloader is damaged** (use another backup), 32 write failed, 33 verify failed. 16 to 31: nothing written;
32 and up: the boot area was written to, keep the unit on and run the writer again.
