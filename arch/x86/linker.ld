/* SPDX-License-Identifier: GPL-2.0-only
 * Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
 *
 * linker.ld — where each part of the kernel ends up in memory.
 *
 * The kernel is loaded at 1 MiB. Below that mark low memory is crowded with
 * legacy structures (BIOS interrupt vector table, BIOS data area, video
 * buffers, option ROMs), so 1 MiB is the first genuinely free address and
 * the usual convention on x86.
 */

ENTRY(_start)

SECTIONS
{
    . = 1M;

    /* kernel_start and kernel_end will let the Physical Memory Manager
     * (phase 4) mark the frames occupied by the kernel itself as used. */
    kernel_start = .;

    /* .multiboot comes first: the header must sit within the first 8 KiB. */
    .text BLOCK(4K) : ALIGN(4K)
    {
        KEEP(*(.multiboot)) /* nothing refers to it: --gc-sections would drop it */
        *(.text .text.*)
    }

    .rodata BLOCK(4K) : ALIGN(4K)
    {
        *(.rodata .rodata.*)
    }

    .data BLOCK(4K) : ALIGN(4K)
    {
        *(.data .data.*)
        *(.got .got.*)      /* the prebuilt libcore is position-independent */
    }

    /* .bss takes no space in the ELF file: it is memory zeroed at runtime,
     * and it is where the stack defined in boot.s lives. */
    .bss BLOCK(4K) : ALIGN(4K)
    {
        *(COMMON)
        *(.bss .bss.*)
    }

    kernel_end = .;

    /* Unwind tables from libcore: useless, a panic here stops the machine.
     * --gc-sections already drops them; this is the safety net, because a
     * section not listed above can be placed after kernel_end, in RAM the
     * physical memory manager believes to be free. */
    /DISCARD/ :
    {
        *(.eh_frame .eh_frame_hdr .gcc_except_table .gcc_except_table.*)
        *(.note .note.*)
    }
}
