# SPDX-License-Identifier: MIT
# sloppy: the WiFi firmware picker's prototype, for the FM-1 only (FM1_ONLY_APPS, in the Makefile). It uses crates from
# crates.io (apps/sloppy/deps, vendored): smoltcp and what it needs, built by cargo for pi32v2 against the kit's sysroot
# (tools/sloppy_deps.sh), passed to rustc with --extern, and linked as one archive, deps.o.
FM1_ONLY_APPS += sloppy
SLOPPY_DEPS := build/sloppy-deps/pi32v2
SLOPPY_DEPS_SRC := apps/sloppy/deps/Cargo.toml apps/sloppy/deps/Cargo.lock apps/sloppy/deps/src/lib.rs tools/sloppy_deps.sh
# SLOPPY_SIG: the Ed25519 crate, salty (the default: smaller) or compact (ed25519-compact); none only measures. What it was
# built with is remembered, so changing it builds the deps and the app again.
SLOPPY_SIG ?= salty
build/sloppy-sig.txt: FORCE
	@mkdir -p build
	@echo '$(SLOPPY_SIG)' | cmp -s - $@ || echo '$(SLOPPY_SIG)' > $@
SLOPPY_FEATURES := $(if $(filter salty,$(SLOPPY_SIG)),sig-salty,$(if $(filter none,$(SLOPPY_SIG)),,sig-compact))
SLOPPY_SIG_EXTERN := $(if $(filter salty,$(SLOPPY_SIG)),--extern salty=$(SLOPPY_DEPS)/libsalty.rlib,$(if $(filter none,$(SLOPPY_SIG)),,--extern ed25519_compact=$(SLOPPY_DEPS)/libed25519_compact.rlib))
$(SLOPPY_DEPS)/stamp: $(SLOPPY_DEPS_SRC) build/rust/sysroot.stamp build/sloppy-sig.txt
	SLOPPY_FEATURES=$(SLOPPY_FEATURES) tools/sloppy_deps.sh pi32v2 $(SLOPPY_DEPS) $(abspath $(RUSTC)) build/rust/sysroot $(abspath $(AR))
	touch $@
$(SLOPPY_DEPS)/deps.o: $(SLOPPY_DEPS)/stamp
sloppy_CFG := --extern smoltcp=$(SLOPPY_DEPS)/libsmoltcp.rlib -L dependency=$(SLOPPY_DEPS) $(SLOPPY_SIG_EXTERN) --cfg 'sloppy_sig="$(SLOPPY_SIG)"' $(if $(SLOPPY_MEASURE),--cfg sloppy_nonet) $(if $(SLOPPY_DRY),--cfg sloppy_dry) $(if $(SLOPPY_AUDIO),--cfg sloppy_audio) $(if $(SLOPPY_RELEASE),--cfg sloppy_release) $(if $(SLOPPY_TESTKEYS),--cfg sloppy_testkeys) $(if $(SLOPPY_NOCONFIRM),--cfg sloppy_noconfirm) $(if $(or $(SLOPPY_DRY),$(SLOPPY_TESTKEYS)),--cfg sloppy_keys)
# SLOPPY_RELEASE=1: a release build, which accepts catalogs signed by the production keys only (sig.rs); the default
# is a development build, which accepts the development key too.
# SLOPPY_AUDIO=1: sound previews on a firmware's page (preview.rs, apps/mp3's minimp3 built mono only: --cfg
# sloppy_audio). Off by default since 2026-12-03 (no sound on the unit with 8f7214e; launch without, BUILD.md).
# SLOPPY_DRY=1: the dry run, with no erase or program in it (build/fm1/sloppy-dry.app below makes it as its own file).
# What the app was built with is remembered, so changing it builds the app again.
build/sloppy-opts.txt: FORCE
	@mkdir -p build
	@echo '$(SLOPPY_SIG) $(SLOPPY_DRY) $(SLOPPY_MEASURE) $(SLOPPY_RELEASE) $(SLOPPY_TESTKEYS) $(SLOPPY_AUDIO) $(SLOPPY_NOCONFIRM)' | cmp -s - $@ || echo '$(SLOPPY_SIG) $(SLOPPY_DRY) $(SLOPPY_MEASURE) $(SLOPPY_RELEASE) $(SLOPPY_TESTKEYS) $(SLOPPY_AUDIO) $(SLOPPY_NOCONFIRM)' > $@
# SLOPPY_TESTKEYS=1: a test build for unattended runs on a test unit: installs for real, and takes a key script
# (keys= in the settings, sloppy_cfg.py --keys), each install summed up on the screen and left in RAM. Never a release.
ifneq ($(and $(SLOPPY_RELEASE),$(SLOPPY_TESTKEYS)),)
$(error SLOPPY_TESTKEYS is for test units only: not with SLOPPY_RELEASE)
endif
sloppy_DEPS := $(SLOPPY_DEPS)/stamp build/sloppy-sig.txt build/sloppy-opts.txt
sloppy_DEPS += apps/mp3/minimp3.rs $(wildcard apps/wifi/*.rs apps/wifi/bsp/*.rs)
# The dry run as a file of its own: the app built with SLOPPY_DRY=1, copied, and checked to have no flash writing in
# it (no write-enable or unprotect of the flash: every erase and program needs both), then the install build made again
# in its place, which must have them. Both must keep .dma (the buffers below 0x01C20000) under the settings record at
# 0x01C1FE00.
build/fm1/sloppy-dry.app: FORCE
	$(MAKE) SLOPPY_DRY=1 build/fm1/sloppy.app
	! $(TOOLCHAIN)/bin/llvm-nm -C build/fm1/sloppy.elf | grep -E 'platform::flash::(wren|unprotect)'
	grep -q SLOPPY-BUILD:DRY-RUN build/fm1/sloppy.app
	python3 tools/sloppy_check.py $(TOOLCHAIN)/bin/llvm-objdump build/fm1/sloppy.elf
	cp build/fm1/sloppy.app $@
	cp build/fm1/sloppy.elf build/fm1/sloppy-dry.elf
	cp build/fm1/sloppy.map build/fm1/sloppy-dry.map
	$(MAKE) build/fm1/sloppy.app
	grep -q SLOPPY-BUILD:INSTALL build/fm1/sloppy.app
	$(TOOLCHAIN)/bin/llvm-nm -C build/fm1/sloppy.elf | grep -qE 'platform::flash::wren'
	python3 tools/sloppy_check.py $(TOOLCHAIN)/bin/llvm-objdump build/fm1/sloppy.elf
# The test build as a file of its own (build/fm1/sloppy-test-sfx.app from it): installs, takes key scripts.
build/fm1/sloppy-test.app: FORCE
	$(MAKE) SLOPPY_TESTKEYS=1 build/fm1/sloppy.app
	grep -q SLOPPY-BUILD:TESTKEY build/fm1/sloppy.app
	cp build/fm1/sloppy.app $@
	cp build/fm1/sloppy.elf build/fm1/sloppy-test.elf
	$(MAKE) build/fm1/sloppy.app
	grep -q SLOPPY-BUILD:INSTALL build/fm1/sloppy.app
# Boot v2: the trial-fail test build (build/fm1/sloppy-trialfail-sfx.app from it): a test build that never confirms
# itself, restarting as a crash would (picker.rs NOCONFIRM), for testing the bootloader's fall back on a unit unattended.
build/fm1/sloppy-trialfail.app: FORCE
	$(MAKE) SLOPPY_TESTKEYS=1 SLOPPY_NOCONFIRM=1 build/fm1/sloppy.app
	grep -q SLOPPY-BUILD:TESTKEY build/fm1/sloppy.app
	cp build/fm1/sloppy.app $@
	$(MAKE) build/fm1/sloppy.app
	grep -q SLOPPY-BUILD:INSTALL build/fm1/sloppy.app
# A bigger stack: smoltcp's poll, with a frame on it (tools/sloppy_stack.py: ~28 KB deepest by direct calls).
# The link's LTO at O2, not O3: 3.8 KB smaller, for the flash slot (the radio's timed code keeps its own
# optimize(speed) attributes).
sloppy_LTO := O2
sloppy_STACK := 0x8000
# The picker never returns (it always resets), so below its slot it has, by SPEC §11.8, the rows from 0x01C0A800 (the
# update route's RAM stage and the card launcher's, both gone by then: the launcher's record is copied at the start):
# .dma from there (BUFS, the radio's DMA, the preview's sound buffer and decoder), and its stacks (1 KiB + 0x8000) at
# the top of the free rows, just under the settings record at 0x01C1FE00, which leaves the slot to code and .bss.
sloppy_LOW := 0x1c0a800
sloppy_STACKS_AT := 0x1c17a00
sloppy_STACKS_END := 0x1c1fe00
build/fm1/sloppy.elf: $(SLOPPY_DEPS)/deps.o
# The stack differs with the options: the linker script is made again when they change.
build/fm1/sloppy/app.ld: build/sloppy-opts.txt

# The host test: seam, HTTP, settings and smoltcp over a simulated access point and server (tests/sloppy_host.rs).
SLOPPY_HOST_DEPS := build/sloppy-deps/host
$(SLOPPY_HOST_DEPS)/stamp: $(SLOPPY_DEPS_SRC)
	SLOPPY_FEATURES=host,sig-salty tools/sloppy_deps.sh host $(SLOPPY_HOST_DEPS)
	touch $@
build/host/sloppy_host: tests/sloppy_host.rs $(filter-out apps/sloppy/screens.rs apps/sloppy/main.rs,$(wildcard apps/sloppy/*.rs)) apps/sloppy/catalog_key.bin $(SLOPPY_HOST_DEPS)/stamp Makefile
	@mkdir -p $(@D)
	$(HOST_RUSTC) $(HOST_FLAGS) --extern smoltcp=$(SLOPPY_HOST_DEPS)/libsmoltcp.rlib --extern salty=$(SLOPPY_HOST_DEPS)/libsalty.rlib -L dependency=$(SLOPPY_HOST_DEPS) $< -o $@
# The same test as a release build sees it: the production keys only.
build/host/sloppy_release_host: tests/sloppy_host.rs $(filter-out apps/sloppy/screens.rs apps/sloppy/main.rs,$(wildcard apps/sloppy/*.rs)) apps/sloppy/catalog_key.bin $(SLOPPY_HOST_DEPS)/stamp Makefile
	@mkdir -p $(@D)
	$(HOST_RUSTC) $(HOST_FLAGS) --cfg sloppy_release --extern smoltcp=$(SLOPPY_HOST_DEPS)/libsmoltcp.rlib --extern salty=$(SLOPPY_HOST_DEPS)/libsalty.rlib -L dependency=$(SLOPPY_HOST_DEPS) $< -o $@
# No-room checks: every catalog firmware's relocate::plan against the index's flag bit 2 (sloppy_noroom_host SERVE_DIR).
build/host/sloppy_noroom_host: tests/sloppy_noroom_host.rs $(filter-out apps/sloppy/screens.rs apps/sloppy/main.rs,$(wildcard apps/sloppy/*.rs)) apps/sloppy/catalog_key.bin $(SLOPPY_HOST_DEPS)/stamp Makefile
	@mkdir -p $(@D)
	$(HOST_RUSTC) $(HOST_FLAGS) --extern smoltcp=$(SLOPPY_HOST_DEPS)/libsmoltcp.rlib --extern salty=$(SLOPPY_HOST_DEPS)/libsalty.rlib -L dependency=$(SLOPPY_HOST_DEPS) $< -o $@
# The demo recording (tools/sloppy_demo.py): picker.rs itself on a simulated unit, as the default build (no sound);
# sloppy_demo_audio_host: the same with sound previews (SLOPPY_AUDIO=1), for their tests.
build/host/sloppy_demo_host: tests/sloppy_demo_host.rs $(wildcard apps/sloppy/*.rs) apps/sloppy/catalog_key.bin $(SLOPPY_HOST_DEPS)/stamp build/host/libkit.rlib Makefile
	@mkdir -p $(@D)
	$(HOST_RUSTC) $(HOST_FLAGS) -C opt-level=2 --cfg sloppy_keys --extern kit=build/host/libkit.rlib -L build/host --extern smoltcp=$(SLOPPY_HOST_DEPS)/libsmoltcp.rlib --extern salty=$(SLOPPY_HOST_DEPS)/libsalty.rlib -L dependency=$(SLOPPY_HOST_DEPS) $< -o $@
build/host/sloppy_demo_audio_host: tests/sloppy_demo_host.rs $(wildcard apps/sloppy/*.rs) apps/sloppy/catalog_key.bin $(SLOPPY_HOST_DEPS)/stamp build/host/libkit.rlib Makefile
	@mkdir -p $(@D)
	$(HOST_RUSTC) $(HOST_FLAGS) -C opt-level=2 --cfg sloppy_audio --cfg sloppy_keys --extern kit=build/host/libkit.rlib -L build/host --extern smoltcp=$(SLOPPY_HOST_DEPS)/libsmoltcp.rlib --extern salty=$(SLOPPY_HOST_DEPS)/libsalty.rlib -L dependency=$(SLOPPY_HOST_DEPS) $< -o $@
APP_TESTS += tests/sloppy_bootv2_test.py tests/sloppy_test.py tests/sloppy_screens_test.py tests/sloppy_demo_test.py tests/sloppy_noroom_test.py tests/trial_path_test.py tests/sloppy_lights_test.py tests/sloppy_wifi_usb_test.py tests/sloppy_keep_test.py tests/sloppy_felucca_test.py tests/sloppy_clean_test.py tests/sloppy_keep016_test.py tests/sloppy_identify_only_test.py
sloppy_LICENSES := LICENSES/Apache-2.0.txt

# The self-extracting picker (apps/sloppy/sfx): build/fm1/sloppy-sfx.app and build/fm1/sloppy-dry-sfx.app, each a stub
# at 0x01C30000 and the app packed as m-bootloader packs stage 1, which unpacks the app in place and runs it. These are
# the files to keep in a flash slot; run-ram, MIDI mode and the launcher start them as they start any app.
UPKR ?= $(abspath $(TOOLCHAIN)/../upkr/bin/upkr)
# What a flash slot takes after its 16-byte head (apps/sloppy/relocate.rs SLOT_SIZE, 0x1C000).
SLOPPY_SLOT_MOST := 114672
build/fm1/sfx/stub.o: apps/sloppy/sfx/stub.rs apps/sloppy/sfx/unpack.rs apps/sloppy/sfx/upkr32.rs build/fm1/rust/libmboot.rlib
	@mkdir -p $(@D)
	$(RUSTC) $(call rust_flags,$(RUST_OPT)) --crate-name sloppy_sfx --crate-type lib --emit=obj --extern mboot=build/fm1/rust/libmboot.rlib -L build/fm1/rust $< -o $@
build/fm1/sfx/%.stream: build/fm1/%.app tools/sloppy_sfx.py m-bootloader/tools/pack_stage1.py
	@mkdir -p $(@D)
	UPKR=$(UPKR) python3 tools/sloppy_sfx.py stream $< $@
build/fm1/sfx/%.ld: build/fm1/sfx/%.stream apps/sloppy/sfx/sfx.ld.S
	$(CLANG) -E -P -x c $$(python3 tools/sloppy_sfx.py layout build/fm1/$*.app $<) apps/sloppy/sfx/sfx.ld.S -o $@
build/fm1/sfx/%-start.o: build/fm1/sfx/%.stream apps/sloppy/sfx/sfx_start.S
	$(CLANG) -target pi32v2 -mcpu=r3 -DSFX_STREAM='"$(abspath $<)"' -DSFX_EXTRA='"$(abspath $<).extra"' -c apps/sloppy/sfx/sfx_start.S -o $@
build/fm1/sfx/%.elf: build/fm1/sfx/%-start.o build/fm1/sfx/stub.o build/fm1/rust/mboot.o $(RUNTIME) build/fm1/sfx/%.ld
	$(LINK) --plugin-opt=O3 --relax --gc-sections -T build/fm1/sfx/$*.ld -Map build/fm1/sfx/$*.map -o $@ $(filter %.o,$^)
build/fm1/%-sfx.app: build/fm1/sfx/%.elf build/host/sloppy_sfx_host
	$(OBJCOPY) -O binary -j .entry -j .hi $< build/fm1/sfx/$*.raw
	python3 $(MB)/tools/stage2.py --app fm1 build/fm1/sfx/$*.raw $@
	build/host/sloppy_sfx_host build/fm1/$*.app $@ $$($(TOOLCHAIN)/bin/llvm-nm $< | awk '/ (__hi_lma|__hi_start|__hi_end|sfx_stream|sfx_stream_end|sfx_record|__app_room_end)$$/ {printf "%s=%s ", $$3, $$1}')
	@# A flash slot (relocate.rs SLOT_SIZE, 92 KiB) holds it with its 16-byte head.
	@test $$(stat -c %s $@) -le $(SLOPPY_SLOT_MOST) || { echo "$@: $$(stat -c %s $@) B, more than a slot's $(SLOPPY_SLOT_MOST)"; rm -f $@; false; }
	@# And a sector after it for its keep sector (relocate.rs keep_at: the history and the network chosen on the unit).
	@test $$(stat -c %s $@) -le $$(($(SLOPPY_SLOT_MOST) - 4096)) || echo "WARNING: $@: $$(stat -c %s $@) B: kept in a slot, it has no room for its history and kept network (at most $$(($(SLOPPY_SLOT_MOST) - 4096)) B)"
build/host/sloppy_sfx_host: tests/sloppy_sfx_host.rs apps/sloppy/sfx/unpack.rs apps/sloppy/sfx/upkr32.rs build/host/libkit.rlib
	$(HOST_RUSTC) $(HOST_FLAGS) --extern mboot=build/host/libmboot.rlib -L build/host $< -o $@
.SECONDARY: build/fm1/sfx/sloppy-trialfail.stream build/fm1/sfx/sloppy-trialfail.elf build/fm1/sfx/sloppy-trialfail.ld build/fm1/sfx/sloppy-trialfail-start.o build/fm1/sfx/sloppy-test.stream build/fm1/sfx/sloppy-test.elf build/fm1/sfx/sloppy-test.ld build/fm1/sfx/sloppy-test-start.o build/fm1/sfx/sloppy.stream build/fm1/sfx/sloppy-dry.stream build/fm1/sfx/sloppy.elf build/fm1/sfx/sloppy-dry.elf build/fm1/sfx/sloppy.ld build/fm1/sfx/sloppy-dry.ld build/fm1/sfx/sloppy-start.o build/fm1/sfx/sloppy-dry-start.o
