/* SPDX-License-Identifier: MIT */
/* The self-extracting picker's first byte (stub.rs), and its stream (tools/sloppy_sfx.py), which goes up with .hi. */
.section .entry,"ax",@progbits
.global sloppy_sfx_entry
.type sloppy_sfx_entry,@function
sloppy_sfx_entry:
    goto sloppy_sfx_lo
.size sloppy_sfx_entry,.-sloppy_sfx_entry

.section .rodata.sfx_stream,"a",@progbits
.balign 4
.global sfx_stream
.global sfx_stream_end
sfx_stream:
    .incbin SFX_STREAM
sfx_stream_end:

/* The settings record, empty (SLPYSLOT), for tools/sloppy_cfg.py; then the build's marker (SLOPPY-BUILD:...), so that
 * tool can tell a dry run from an install in this file too. */
.section .rodata.sfx_record,"a",@progbits
.balign 4
.global sfx_record
sfx_record:
    .incbin SFX_EXTRA
