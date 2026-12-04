/* SPDX-License-Identifier: MIT */
/* The self-extracting picker (stub.rs): the entry and the copier at 0x01C30000; the unpacker, the stream and their
 * RAM in .hi, loaded right after them in the file but run at SFX_HI, past both the app's end (SFX_APP_END) and this
 * file's. */
ENTRY(sloppy_sfx_entry)
MEMORY {
    lo (rwx) : ORIGIN = 0x1c30000, LENGTH = 0x4fd80
    hi (rwx) : ORIGIN = SFX_HI, LENGTH = 0x1c7f000 - SFX_HI
}
SECTIONS {
    .entry 0x1c30000 : { KEEP(*(.entry)) *(.text.lo .text.lo.*) . = ALIGN(4); } > lo
    .hi : {
        __hi_start = .;
        *(.text .text.*) *(.rodata .rodata.*) *(.data .data.*)
        . = ALIGN(4);
        __hi_end = .;
    } > hi AT > lo
    __hi_lma = LOADADDR(.hi);
    .bss (NOLOAD) : { *(.bss .bss.*) *(COMMON) . = ALIGN(4); } > hi
    __app_room_end = SFX_APP_END;
    __file_end = LOADADDR(.hi) + SIZEOF(.hi);
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) *(.llvm_addrsig) }
    ASSERT(SFX_HI >= SFX_APP_END, "the unpacker would run inside the app it unpacks")
    ASSERT(SFX_HI >= __file_end, "the unpacker's copy would overlap where it's copied from")
    ASSERT(SFX_APP_END - 0x1c30000 <= 0x4fd80, "the app is bigger than a RAM app may be")
}
