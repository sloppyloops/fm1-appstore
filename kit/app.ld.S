/* SPDX-License-Identifier: MIT */
/* An app's slot: m-bootloader's docs/SPEC.md §11.8, without its top 0xd80 bytes, which hold the log (kit/log.h). */
ENTRY(app_entry)
#ifdef APP_STACKS_AT
/* An app that never returns may keep its stacks below the slots too (APP_STACKS_AT to APP_STACKS_END), leaving its
 * slot to code and .bss; its .dma then ends where they start. */
#define APP_LOW_END APP_STACKS_AT
#else
#define APP_LOW_END 0x01C20000
#endif
MEMORY {
    slot (rwx) : ORIGIN = APP_ORIGIN, LENGTH = APP_LENGTH
    /* Below the slots, for buffers an app keeps out of its own (.dma). Not loaded. An app that returns has from
     * 0x01C16800 (SPEC §11.8); the card's stage 2 has from 0x01C0A800 (§11.5), as has an app that always resets. */
    low (rw) : ORIGIN = APP_LOW, LENGTH = APP_LOW_END - APP_LOW
#ifdef APP_STACKS_AT
    stacks (rw) : ORIGIN = APP_STACKS_AT, LENGTH = APP_STACKS_END - APP_STACKS_AT
#endif
}
SECTIONS {
    .text ORIGIN(slot) : {
        KEEP(*(.entry))
        *(.text .text.*) *(.ram_text .ram_text.*) *(.rodata .rodata.*)
        *(.data .data.*)
        . = ALIGN(4);
    } > slot
    __payload_end = .;
    .bss (NOLOAD) : {
        __bss_start = .;
        *(.bss .bss.*) *(COMMON) *(.noinit .noinit.*)
        . = ALIGN(8); __bss_end = .;
    } > slot
    .stacks (NOLOAD) : {
        __exception_stack_bottom = .; . += 1024; __exception_stack_top = .;
        __main_stack_bottom = .; . += APP_STACK; __main_stack_top = .;
#ifdef APP_STACKS_AT
    } > stacks
#else
    } > slot
#endif
    __ram_end = .;
    .dma (NOLOAD) : { *(.dma .dma.*) } > low
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) *(.llvm_addrsig) }
    ASSERT(__payload_end - ORIGIN(slot) + 8 <= LENGTH(slot), "the file, with its trailer, doesn't fit the slot")
}
