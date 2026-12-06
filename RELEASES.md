# Releases: what sloppyloops.io/get sends, and how to rebuild it

## Picker 0.16 (the 1845b0b release build)

The current release: clean start off by default and asked first, never writing into a firmware's data (blank-or-own
slots), one clear "removes the store" screen, the /get keep replacing an older copy of ours, the keep ledger (a keep
cut by the power stays ours), and identify-only catalog records (recognised on a unit, never listed or offered).

| File | Version | Bytes | sha256 |
|---|---|---:|---|
| `build/fm1/sloppy-sfx.app` (release: `SLOPPY_RELEASE=1`) | 0.16 | 110440 | `15716eb8b789fd091c5aafb0bfc079b7b0a05d389c875f3345a58e759b5e31da` |

Built at revision `1845b0b` of the pre-publication history, whose source tree is this repository's commit
"SloppyLoops picker 0.16 (1845b0b release)". The release build accepts catalogs signed by the production
catalog keys only; the binary holds their public halves (`RELEASE_KEYS` in `apps/sloppy/sig.rs`), so no private key
is needed to build it. Rebuild from a clean checkout of that commit:

```sh
git submodule update --init --recursive
make TOOLCHAIN=... PI32V2_RUST=... SLOPPY_RELEASE=1 build/fm1/sloppy-sfx.app
sha256sum build/fm1/sloppy-sfx.app
```

## Earlier: 0.13 (2d683f4 release, first published release)

| File | Version | Bytes | sha256 |
|---|---|---:|---|
| `build/fm1/sloppy-sfx.app` (release: `SLOPPY_RELEASE=1`) | 0.13 | 108552 | `6688a7cc2efb99ab6841407990d948e4e3990c4d59fbd075fc4106281688553a` |

```sh
git submodule update --init --recursive
make TOOLCHAIN=... PI32V2_RUST=... SLOPPY_RELEASE=1 build/fm1/sloppy-sfx.app
sha256sum build/fm1/sloppy-sfx.app
```

The bootloader files it works with are listed in fm1-bootloader's RELEASES.md.
