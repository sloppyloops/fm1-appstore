# The device catalog

What the SloppyLoops picker (`apps/sloppy`) downloads to list and install firmwares, and to update itself. The public
catalog is served from `fm1.sloppyloops.io`. It is plain HTTP: every byte that matters is covered by an Ed25519
signature, directly or through a SHA-256 in a signed file, so the transport needs no TLS. All integers are little
endian.

- **Device side:** `apps/sloppy/catalog.rs` (formats), `dir.rs` (the in-RAM directory), `sig.rs` (keys and Ed25519),
  `sha256.rs`, `install.rs` (writing an image), `selfinstall.rs` and `rollout.rs` (the picker's own files). `no_std`,
  no allocation, everything untrusted until its signature or hash checks.
- **Generator:** `tools/sloppy_catalog.py` (MIT), from FM-1 update packages (`.fwsc`). Its package parsing follows
  fm1-native's `crates/fm1-soc/src/fwsc.rs` (MIT, Joakim Eriksson). Signing needs Python's `cryptography`; thumbnails
  from screenshots need Pillow.
- **Tests:** `tests/sloppy_test.py` (a catalog made by the generator, read by the device code from files and over the
  simulated network) and the host builds under `tests/`.

## Files

All beside the index URL the picker is given (`url=` in its settings, `docs/WEB-INSTALLER.md` section 2):

| File | Signed | What |
|---|---|---|
| `catalog.sig` | yes | the catalog head: one signature over all index pages, by their SHA-256 (optional) |
| `index-p0.sig`, `index-p1.sig`, ... | yes | the index in pages: one 320-byte entry per firmware |
| `index.sig` | yes | the index in one file (what `sloppy_catalog.py` writes); used when there are no pages |
| `<id>.man` | yes | one firmware's manifest: where it goes in flash, its footprint, the SHA-256 of the image and of every 4 KiB sector |
| `<id>.img` | by the manifest | the flash image: exactly the bytes an install writes, extent after extent, whole 4 KiB sectors |
| `<id>.inf` | yes | credits and description for the firmware's page, bound to its manifest by hash (optional) |
| `<id>.qoi` | by the index | thumbnail, 120 x 120 QOI, at most 4,096 bytes (the unit's cache slot) |
| `<id>.mp3` | by the `.inf` | optional 5 s audio preview, at most 24 KiB (mono, at most 32 kbps); played only by builds with `SLOPPY_AUDIO=1` |
| `picker-fm1.sig` | yes | the picker's own release: version, size, SHA-256 |
| `picker-fm1.bin` | by the `.sig` | the picker's slot image |
| `picker-fm1.roll` | yes | the staged rollout of that release |

The manifest is signed on its own as well as hashed in the index, so a single firmware can be offered without the
index. A manifest names its image by a URL relative to its own, or an absolute `http://` URL.

How much the unit fetches at most: a manifest 8 KiB; `catalog.sig`, `picker-fm1.sig`, `picker-fm1.roll` and an `.inf`
1 KiB each.

## Signed envelope

Every signed file (`catalog.sig`, index pages, `index.sig`, `*.man`, `*.inf`, `picker-fm1.sig`, `picker-fm1.roll`):

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `SLPYSIG1` |
| 8 | 4 | body length L; must equal the file length - 80 |
| 12 | 4 | key id: the first 4 bytes of SHA-256(public key) |
| 16 | 64 | Ed25519 signature (RFC 8032, pure Ed25519, no context) over the body |
| 80 | L | the body; it starts with its own magic, so one kind of file can't pass for another |

**Verification** (`catalog::open`): the envelope's form and length; the key id must be one of the keys this build
accepts (else `Error::Key`); the signature must check with that key (else `Error::Signature`); then the body's own
parser checks its magic, its device (1 = FM-1) and its fields (else `Error::Body`). A listed key id over another key's
signature fails the signature check.

## Keys

`apps/sloppy/sig.rs`:

| Build | Accepts |
|---|---|
| release (`make SLOPPY_RELEASE=1`) | exactly the two SloppyLoops production keys: the current one (`f217419e...`) and the next (`5aa55d4d...`), so the key can be rotated without a new picker |
| development (the default) | the production keys and the development key, `apps/sloppy/catalog_key.bin` (32 bytes, the public key) |

Only public keys are in this repository. The private halves of the production keys are held offline by the
SloppyLoops maintainers and are in no repository; the development key's private half is in no repository either. The
key id lets a build list more than one key, and a signed file names the one that signed it.

Ed25519 comes from the `salty` crate (Apache-2.0 OR MIT; the default, about 10.6 KB of code in the picker) or
`ed25519-compact` (MIT, about 18.3 KB; `make SLOPPY_SIG=compact`). Both are vendored.

## The catalog head: `catalog.sig`

One Ed25519 check for the whole catalog instead of one per page (each check takes about two seconds on the unit at
its slowest clock). Body:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `SLPYCAT1` |
| 8 | 2 | device: 1 = FM-1 |
| 10 | 2 | pages P (1 to 16) |
| 12 | 4 | serial (the pages') |
| 16 | 4 | created, unix seconds (low 32 bits) |
| 20 | 4 | zeros |
| 24 | P x 32 | SHA-256 of each `index-pN.sig` file, whole, as served |

`sloppy_catalog.py --key SEED --head DIR` signs one for the pages already in `DIR`.

**How the picker loads the catalog** (`picker.rs` `load_catalog`):

1. It fetches `catalog.sig` and checks its signature. If there is one, it streams `index-p0.sig` into its directory an
   entry at a time, hashing the file as it comes, and keeps the page only if its SHA-256 is the head's and the page
   says it is page 0 with the expected entry count; the home screen is drawn then. The other pages come the same way
   between frames.
2. Without a `catalog.sig`, it fetches `index-p0.sig`, checks that page's own signature, and learns from it how many
   pages there are; the others follow, each checked by its own signature.
3. Without either, it fetches the one `index.sig` the URL names.

An install fetches its entry's page again and checks it the same way (by the head's hash, or by its signature), and
refuses if the page changed ("The firmware list changed: start again").

## Index body

Each page, and `index.sig`:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `SLPYIDX1` |
| 8 | 2 | device: 1 = FM-1 |
| 10 | 2 | entry count N |
| 12 | 4 | serial, raised on every publish (signed; not yet used to refuse an older index) |
| 16 | 8 | created, unix seconds |
| 24 | 2 | this page (0 for a whole index) |
| 26 | 2 | pages (0 for a whole index) |
| 28 | 4 | reserved, 0 |
| 32 | N x 320 | entries |

The body length must be exactly 32 + N x 320, and every entry's id must be valid. A page holds at most 255 entries;
the picker's directory takes up to 640 firmwares in all.

### Index entry (320 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 32 | id: `a-z 0-9 . _ -`, zero padded (the catalog's file names) |
| 32 | 32 | name |
| 64 | 64 | one line about it |
| 128 | 16 | version |
| 144 | 4 | image bytes |
| 148 | 4 | manifest file bytes |
| 152 | 32 | SHA-256 of the manifest file, envelope included |
| 184 | 4 | app bytes: the app extent (from `0x4000`) as installed |
| 188 | 32 | SHA-256 of the app extent, which the unit compares with its own flash to mark the installed firmware |
| 220 | 4 | flags: bit 0 the firmware doesn't work fully on the UC25HQ80 flash chip (shown before the manifest is fetched); bit 1 a staff pick |
| 224 | 32 | author |
| 256 | 4 | tags: bit n = Synth, Drums, Groovebox, Generative, Chords, Chiptune, Sequencer, Ambient, Experimental, Retro, Sampler, Game (bit 0 first) |
| 260 | 2 | rank: 1 = most popular, 0 = unranked |
| 262 | 2 | media: bit 0 thumbnail, bit 1 preview |
| 264 | 4 | added: the release date, unix seconds (the "New" shelf) |
| 268 | 4 | thumbnail bytes |
| 272 | 32 | SHA-256 of the thumbnail |
| 304 | 4 | preview bytes |
| 308 | 1 | category: 1 Synths, 2 Grooveboxes, 3 Generative, 4 Drums, 5 Chords, 6 Chiptune, 7 Platform; 0 none |
| 309 | 1 | licence: 1 GPL-3.0, 2 MPL-2.0, 3 MIT, 4 Apache-2.0, 5 BSD-3-Clause, 6 GPL-2.0, 7 LGPL-3.0, 8 CC0-1.0; 0 unknown |
| 310 | 2 | 0 |
| 312 | 8 | the first 8 bytes of the preview's SHA-256 |

Texts are zero padded and cut at a character boundary. The unit's fonts are ASCII, so the generator drops accents
(`ascii()`). `sloppy_catalog.py` leaves bytes 308..320 zero; they are filled by a builder that knows categories and
licences.

A thumbnail is kept only if it has exactly the entry's length and the first 4 bytes of its SHA-256 match the entry's
(the picker's compact directory keeps only those 4 bytes; the QOI decoder is bounds-checked, so a picture is the most a
forged one could change). With `--media DIR` the generator takes `<id>.qoi` as
it is, or `<id>.png` (a 240 x 240 screenshot) halved by nearest pixel and cut to 16 colours (8, then 4, if still too
big); without either, it draws a stand-in (the name on its first tag's colour). A thumbnail over 4,096 bytes isn't
listed.

## Credits: `<id>.inf`

Optional, signed, fetched when a firmware's page opens. Body:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `SLPYINF1` |
| 8 | 2 | device: 1 = FM-1 |
| 12 | 32 | id (must be the entry's) |
| 44 | 32 | SHA-256 of the firmware's manifest file (binds the credits to it) |
| 76 | 4 | preview bytes |
| 80 | 32 | SHA-256 of the preview (checked before it plays) |
| 116 | 4 | stars |
| 120 | 4 | published, unix seconds |
| 128 | ... | six texts, each a length byte and its bytes: author, licence, source URL, release URL, preview URL, description |

The body is padded with zeros to a multiple of 4. Bytes 10..12, 112..116 and 124..128 are not read by the picker.

## Manifest body

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `SLPYFWM1` |
| 8 | 2 | device: 1 = FM-1 |
| 10 | 2 | the chip key the image is scrambled with, as stored (the unit's own must match) |
| 12 | 2 | extent count E (1 to 4) |
| 14 | 2 | log2 of the sector size: 12 |
| 16 | 32 + 32 + 64 + 16 | id, name, line, version (as in the index) |
| 160 | 32 | SHA-256 of the whole image file |
| 192 | 4 | image bytes (= sectors x 4096) |
| 196 | 4 | sector count S |
| 200 | 32 | SHA-256 of the source `.fwsc` (provenance) |
| 232 | 2 | URL length U (at least 1) |
| 234 | 2 | refused chip count C (0 to 4) |
| 236 | E x 16 | extents: u32 flash address, u32 bytes, u32 first sector in the image file, u32 flags (bit 0: a resource region, the firmware's data, not the app) |
| ... | C x 4 | JEDEC IDs of flash chips it is known not to work fully on |
| ... | 4 | footprint: u16 count F (0 to 16), u16 flags (bit 0: known; bit 1: a clean-over list follows the runs) |
| ... | F x 8 | u32 address, u32 bytes (whole sectors): where the firmware writes at runtime above its app |
| ... | 4 + K x 4 | only if footprint flags bit 1: u16 count K (0 to 8), u16 0, then K x the first 4 bytes of SHA-256 of a catalog id (all zero: any other firmware, unknown ones included) |
| ... | U | the image URL, then zero padding to a multiple of 4 |
| ... | S x 32 | SHA-256 of each 4 KiB sector of the image file |

**The parser refuses** (`Manifest::parse`): another device; E not 1..4; a sector size other than 4 KiB; more than 4
refused chips or 16 footprint runs or 8 clean-over entries; extents not sector aligned, outside `0x4000`-`0xFEFFF`
(never the boot area, never the key area), not one after another in the image file, overlapping, or not adding up to
S; footprint runs not sector aligned or past the end of the flash; an invalid id; a body length other than the fields
imply.

**The install policy refuses** (`install::policy`, `install::allowed`): an unknown flash chip (neither `0x856014` P25Q80
nor `0xB36014` UC25HQ80); a chip key other than the unit's own; a first extent that isn't the app at `0x4000` ending
by `0x97000`; any other extent that isn't a resource region inside `0x97000`-`0xDFFFF`. A chip the manifest lists is a
warning, not a refusal: the firmware installs and plays, but its saves won't stick on that chip.

**The footprint** says where the firmware writes at runtime (from an emulator survey of its flash writes). The picker
uses it to keep its own copy out of the firmware's way (`relocate.rs`). When it isn't known, the unit assumes all of the
data area, `0x93000`-`0xE8FFF`. The generator always adds `0xE0000`-`0xE8FFF` (what Felucca-family firmware erases at
every start), and merges more than 16 runs into one span.

**The clean-over list** names firmwares this one must not be installed over without erasing their saved data first
(`docs/WEB-INSTALLER.md`, "Install over another firmware"). The generator fills it from `tools/sloppy_clean_over.txt`.

**Why a SHA-256 per sector.** The unit can't hold a whole image in RAM, so it checks each sector **before** it erases
and programs it, as the image streams in. A signed CRC could be forged by whoever controls the HTTP stream, and a bad
sector would be written before the whole-image hash caught it; with SHA-256 per sector nothing unverified reaches the
flash. The same hashes let the unit skip sectors it already has. Cost: 32 bytes per sector.

### What the image holds

The generator reads the package's flash image, the chip key, the app area (always `0x4000`) and the protected image's
end:

- **Extent 0, the app:** flash `0x4000` up to the protected end rounded up to 4 KiB, bytes **as stored** (scrambled
  with the chip key), padded with `0xFF`. The boot area (`0x0`-`0x3FFF`) is never included: the bootloader stays.
- **Extent 1, a resource region,** only if the package has a valid resource entry: where its loader would write it
  (for example Melodee's at `0xCB000`), with the commit record blanked when its payload CRC fails, as the firmware's
  own loader does.

### How an install uses it

1. The entry's page is fetched again and checked (above); the manifest is fetched, its SHA-256 must be the entry's, its
   signature must check, its id must be the entry's, and the install policy must allow it, all before the image is
   fetched.
2. The image streams in. Each 4 KiB sector, once whole, is checked against the manifest's SHA-256 before the flash is
   touched (a mismatch stops it there); compared with flash (the same is skipped); otherwise erased, programmed and read
   back. The first app sector (`0x4000`, the app's head) is erased before anything else is written and programmed last
   of all, so an install that stops leaves no head, which the bootloader's checked start refuses.
3. All extents are read back and must hash to the image's SHA-256. Then the unit restarts into the new firmware.
4. After a power cut, running the install again skips every sector already right: it resumes.

## The picker's own files

**`picker-fm1.sig`** (`selfinstall::Package`), body 56 bytes:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `SLPYPKR1` |
| 8 | 2 | device: 1 |
| 10 | 2 | 0 |
| 12 | 4 | version (0.13 = 13; higher than the running picker's is an update) |
| 16 | 4 | image bytes (head and app) |
| 20 | 4 | offset of the app's empty settings record in the image |
| 24 | 32 | SHA-256 of the image |

**`picker-fm1.bin`**: a 16-byte head placeholder (`SLP2`, the app's size, generation 0, confirmed, tries `FF`, the
version, CRC16/XMODEM of bytes 0..10 and 12..14) followed by the self-extracting picker exactly as built, with its
settings record empty. The unit hashes the image as signed, then writes its own head in place of the placeholder
(fm1-bootloader `docs/BOOT-V2.md`). The generator refuses a build whose trailer CRC would straddle two sectors.

**`picker-fm1.roll`** (`rollout::Rollout`), body 24 bytes:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `SLPYROL1` |
| 8 | 4 | the version it is about (`picker-fm1.sig`'s) |
| 12 | 2 | the share of units that take it by themselves, in thousandths (0 to 1000) |
| 14 | 2 | flags: bit 0 stopped; bit 1 stable (units with no second free slot take it too); other bits 0 |
| 16 | 4 | the oldest running version that takes it by itself |
| 20 | 4 | 0 |

No `.roll`, or one about another version, means no unit updates by itself (it fails closed); a person can still update
from Settings unless the release is stopped. How a unit decides is in fm1-bootloader `docs/BOOT-V2.md`, "Auto-update".

```sh
# the picker's files for a release, with a rollout to 5 % of units
tools/sloppy_catalog.py --key SEED --picker build/fm1/sloppy-sfx.app 14 serve --rollout 50
# later: everyone; or stop it
tools/sloppy_catalog.py --key SEED --rollout-for 14 serve --rollout 1000
tools/sloppy_catalog.py --key SEED --rollout-for 14 serve --rollout 0,stopped
```

`--rollout` takes `PERMILLE[,stopped][,stable][,min=N]`.

## Registry

`sloppy_catalog.py --registry FILE` reads names, descriptions and browsing fields from a JSON file (`registry_meta`).
It is optional: without it, the names, lines and versions come from the command line (`ID=PATH.fwsc:name:line:version`),
or default to the id. The shape it reads:

```json
{
  "firmwares": [
    {
      "id": "example-synth",
      "name": "Example Synth",
      "description": "Two-operator FM with a step sequencer",
      "version": "1.2.0",
      "author": { "name": "A. Maker" },
      "stars": 42,
      "category": "synth",
      "tags": ["fm", "sequencer"],
      "release": { "published": "2026-11-20T12:00:00Z" },
      "package": { "sha256": "<lowercase hex SHA-256 of the .fwsc file>" }
    }
  ]
}
```

| Field | Used for |
|---|---|
| `package.sha256` (or a top-level `sha256`) | the key: a package given on the command line is matched by its file's SHA-256. Entries without one are ignored |
| `name` (else `id`) | the entry's name |
| `description` | the entry's line |
| `version` | the entry's version; also used by the chip rules below |
| `author.name` | the entry's author |
| `stars` | rank: firmwares sorted by stars, 1 the most; 0 stars stays unranked |
| `release.published` | `added` (its first 10 characters, `YYYY-MM-DD`) |
| `category`, `tags` | the tag bits, from these words (case-insensitive): Synth: `synth fm wavetable dx7 analog`; Drums: `drums drum-machine 808 percussive`; Groovebox: `groovebox`; Generative: `generative euclidean`; Chords: `chords`; Chiptune: `chiptune sid`; Sequencer: `sequencer tracker arpeggiator`; Ambient: `ambient drone`; Experimental: `experimental glitch`; Retro: `retro lo-fi`; Sampler: `sampler looper`; Game: `platform game` |

Text given on the command line wins over the registry's. `--tags ID=word,word` gives tags to a firmware the registry
doesn't have. Other fields in the file are ignored.

Flash-chip rules (`CHIP_RULES`, plus `--refuse-chip ID=0xJEDEC`): firmwares known not to save on the UC25HQ80
(`0xB36014`), matched by id (`felucca`, `felucca-...`, `choralroot`, ...) and version, get that chip in their
manifest's refused list and index flags bit 0.

## Build your own catalog

```sh
# 1. a key of your own: 32 random bytes, kept private (created with mode 600)
tools/sloppy_catalog.py --new-key my.seed

# 2. its public half, as the development key a development picker accepts
tools/sloppy_catalog.py --public my.seed apps/sloppy/catalog_key.bin

# 3. a development picker (no SLOPPY_RELEASE) with that key built in
make TOOLCHAIN=... PI32V2_RUST=... build/fm1/sloppy-sfx.app

# 4. the catalog: index.sig, <id>.man, <id>.img (and thumbnails with --media)
tools/sloppy_catalog.py --key my.seed --out serve --serial 1 \
    [--registry registry.json] [--media media/] [--footprint survey/] \
    mysynth=packages/mysynth.fwsc "other=packages/other.fwsc:Other:One line about it:1.0"

# 5. optionally the picker's own files, so units keep and update it from your catalog
tools/sloppy_catalog.py --key my.seed --picker build/fm1/sloppy-sfx.app 13 serve --rollout 1000

# 6. serve it (HTTP/1.1, keeps connections open as the picker expects)
tools/sloppy_serve.py serve 8099
```

Then give the picker `url=http://<your host>:8099/index.sig` in its settings (`tools/sloppy_cfg.py`, or
`docs/WEB-INSTALLER.md` section 2).

A **release** picker accepts only the SloppyLoops production keys (their public halves are in `apps/sloppy/sig.rs`), so
it will refuse a catalog signed with your key. A **development** build accepts the production keys and the development
key in `apps/sloppy/catalog_key.bin`: for your own catalog, build a development picker with your own
`catalog_key.bin` as above. Keep the seed file out of any repository.

Other options: `--footprint DIR` reads the emulator's flash-write survey (`<package sha256>.json` per package) into each
manifest's footprint; `--created N` fixes the time stamps so the output is repeatable; `--head DIR` signs a
`catalog.sig` for index pages already in a directory.

The images are the makers' firmware under their own licences; serve them as their licences allow.

## Open points

- Rollback protection: the serial is signed, but the unit doesn't yet remember the last one it saw.
- Text fields are UTF-8 in the format; the unit's fonts are ASCII, so the generator writes ASCII.
