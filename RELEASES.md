# Releases: what sloppyloops.io/get sends, and how to rebuild it

| File | Version | Bytes | sha256 |
|---|---|---:|---|
| `build/fm1/sloppy-sfx.app` (release: `SLOPPY_RELEASE=1`) | 0.13 | 108552 | `6688a7cc2efb99ab6841407990d948e4e3990c4d59fbd075fc4106281688553a` |

```sh
git submodule update --init --recursive
make TOOLCHAIN=... PI32V2_RUST=... SLOPPY_RELEASE=1 build/fm1/sloppy-sfx.app
sha256sum build/fm1/sloppy-sfx.app
```

The bootloader files it works with are listed in fm1-bootloader's RELEASES.md.
