#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# The crates.io crates sloppy uses (apps/sloppy/deps: smoltcp and what it needs, vendored), built by cargo:
#   sloppy_deps.sh pi32v2 OUT RUSTC SYSROOT AR   for the unit, against the kit's sysroot, as bitcode (linker-plugin LTO),
#                                                with every object in one archive, OUT/deps.o, for the app's link
#   sloppy_deps.sh host OUT                      for the computer, for tests/sloppy_host.rs
# Each crate's rlib lands in OUT as lib<name>.rlib, for --extern and -L dependency=.
set -euo pipefail
mode=$1 out=$2
root=$(cd "$(dirname "$0")/.." && pwd)
manifest=$root/apps/sloppy/deps/Cargo.toml
mkdir -p "$out"
out=$(cd "$out" && pwd)
[ "$mode" = pi32v2 ] && sysroot=$(cd "$4" && pwd)
# From the crate's folder, so cargo takes its .cargo/config.toml: the vendored sources, never the network.
cd "$root/apps/sloppy/deps"
target_dir=$out/target
# smoltcp's sizes (its build.rs): one address, a few neighbours, one route, short DNS names.
export SMOLTCP_IFACE_MAX_ADDR_COUNT=1 SMOLTCP_IFACE_NEIGHBOR_CACHE_COUNT=4 SMOLTCP_IFACE_MAX_ROUTE_COUNT=1 \
    SMOLTCP_DNS_MAX_NAME_SIZE=64 SMOLTCP_IFACE_MAX_MULTICAST_GROUP_COUNT=1
if [ "$mode" = pi32v2 ]; then
    rustc=$3 ar=$5
    CARGO_TARGET_DIR=$target_dir RUSTC_BOOTSTRAP=1 RUSTC=$rustc \
    RUSTFLAGS="--sysroot $sysroot -Csymbol-mangling-version=v0 -Zunstable-options -Cpanic=immediate-abort -Zlocation-detail=none -Cllvm-args=-inline-minsize-hint-threshold=50 -Clinker-plugin-lto -Cdebuginfo=0 --remap-path-prefix=$root=." \
        cargo build --quiet --release --offline --manifest-path "$manifest" --target pi32v2-unknown-none \
        ${SLOPPY_FEATURES:+--features "$SLOPPY_FEATURES"}
    release=$target_dir/pi32v2-unknown-none/release
else
    # The host's tests also run a DNS server on the simulated network: UDP (feature host). SLOPPY_FEATURES names the
# features: the Ed25519 crate (sig-compact or sig-salty) and, for the host, host.
    CARGO_TARGET_DIR=$target_dir cargo build --quiet --release --offline --manifest-path "$manifest" --features "${SLOPPY_FEATURES:-host}"
    release=$target_dir/release
fi
rm -f "$out"/*.rlib "$out"/*.so "$out"/*.o
rm -rf "$out/objs" && mkdir -p "$out/objs"
# (cargo up to 1.99 keeps them in deps/, from 1.100 in build/<crate>/<hash>/out/)
find "$release" -name 'lib*.rlib' | while read -r f; do
    name=$(basename "$f" .rlib); name=${name%-*}
    cp "$f" "$out/$name.rlib"
    if [ "$mode" = pi32v2 ]; then
        for o in $("$ar" t "$f" | grep '\.o$' || true); do
            "$ar" p "$f" "$o" > "$out/objs/${name#lib}-$o"
        done
    fi
done
# Procedural macros (salty's zeroize_derive) run in the compiler: the computer's, beside the rlibs.
find "$target_dir/release" -name 'lib*.so' 2>/dev/null | while read -r f; do
    name=$(basename "$f" .so); cp "$f" "$out/${name%-*}.so"
done
if [ "$mode" = pi32v2 ]; then
    # One archive of them all, named .o so the app's link rule takes it: lld reads it by its contents, an archive, and
    # takes from it only what the app uses.
    "$ar" rcs "$out/deps.o" "$out"/objs/*.o
fi
