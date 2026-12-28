/* SPDX-License-Identifier: GPL-2.0-only
 * Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
 *
 * linker.ld — where each part of the kernel ends up in memory.
 *
 * Linked in the top 2 GiB, loaded wherever the bootloader likes: the physical
 * address is found out at run time. The file is a raw image, so the header in
 * .head must be its first byte.
 */

ENTRY(_start)

SECTIONS
{
    . = 0xFFFFFFFF80000000;     /* KERNEL_BASE in arch/aarch64/mod.rs */
    kernel_start = .;

    .text : ALIGN(4K)
    {
        text_start = .;
        KEEP(*(.head))
        *(.text .text.*)
    }

    .rodata : ALIGN(4K)
    {
        rodata_start = .;       /* paging.rs gives each part its own permissions */
        *(.rodata .rodata.*)
    }

    .data : ALIGN(4K)
    {
        data_start = .;
        *(.data .data.*)
        *(.got .got.*)
    }

    /* Out of .bss, which boot.s clears while it is running on these tables. */
    .boot.bss (NOLOAD) : ALIGN(4K)
    {
        *(.boot.bss)
    }

    .bss (NOLOAD) : ALIGN(4K)
    {
        bss_start = .;
        *(COMMON)
        *(.bss .bss.*)
        . = ALIGN(4K);
    }

    /* boot.s maps the image 2 MiB at a time. Whatever shares the last block with it
     * would be reachable through two mappings, one cached and one not: nothing
     * may. It costs less than 2 MiB. */
    . = ALIGN(2M);
    kernel_end = .;
    image_size = kernel_end - kernel_start;

    /* A section not listed above could be placed after kernel_end, in RAM the
     * physical memory manager believes to be free. */
    /DISCARD/ :
    {
        *(.eh_frame .eh_frame_hdr .gcc_except_table .gcc_except_table.*)
        *(.note .note.*)
    }
}
