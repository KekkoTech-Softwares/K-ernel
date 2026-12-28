/* SPDX-License-Identifier: GPL-2.0-only
 * Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
 *
 * linker.ld — where each part of the kernel ends up in memory.
 *
 * Loaded at 1 MiB, the first address free of BIOS leftovers, but linked to run
 * in the top 2 GiB: the lower half of the address space belongs to the
 * programs of the future, and -mcmodel=kernel expects exactly this range.
 * Only .boot is linked where it is loaded: it runs before paging is on.
 */

ENTRY(_start)
EXTERN(_start)      /* it lives in the Rust archive: ask for it by name */

KERNEL_BASE = 0xFFFFFFFF80000000;   /* same value as in arch/x86_64/mod.rs */

SECTIONS
{
    . = 1M;

    /* The image as the physical memory manager must see it: everything between
     * these two is taken. Upper-half addresses, like every other symbol. */
    kernel_start = . + KERNEL_BASE;

    .boot :
    {
        KEEP(*(.multiboot)) /* first: GRUB only searches the first 8 KiB */
        *(.boot)
    }

    .boot.bss (NOLOAD) : ALIGN(4K)
    {
        *(.boot.bss)
    }

    . = ALIGN(4K);
    . += KERNEL_BASE;

    .text : AT(ADDR(.text) - KERNEL_BASE) ALIGN(4K)
    {
        *(.text .text.*)
    }

    .rodata : AT(ADDR(.rodata) - KERNEL_BASE) ALIGN(4K)
    {
        *(.rodata .rodata.*)
    }

    .data : AT(ADDR(.data) - KERNEL_BASE) ALIGN(4K)
    {
        *(.data .data.*)
        *(.got .got.*)
    }

    .bss : AT(ADDR(.bss) - KERNEL_BASE) ALIGN(4K)
    {
        *(COMMON)
        *(.bss .bss.*)
    }

    kernel_end = .;

    /* A section not listed above could be placed after kernel_end, in RAM the
     * physical memory manager believes to be free. */
    /DISCARD/ :
    {
        *(.eh_frame .eh_frame_hdr .gcc_except_table .gcc_except_table.*)
        *(.note .note.*)
    }
}
