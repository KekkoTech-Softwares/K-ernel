// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// boot.s — Multiboot header, and the road from 32-bit protected mode to a
// 64-bit kernel running in the upper half of the address space.
//
// GRUB hands over in 32-bit protected mode with paging off. Everything in
// .boot is linked where it is loaded, at 1 MiB, because it runs before the
// addresses the rest of the kernel is linked at exist. The Multiboot header
// comes first: it must sit within the first 8 KiB of the file.

.set PRESENT_WRITE, 0x3
.set HUGE_PAGE,     0x80            // in a page directory: 2 MiB, no table below
.set NO_EXECUTE_HI, 0x80000000      // bit 63, seen from the upper dword

.section .multiboot, "a"
.balign 4
.long 0x1BADB002                    // Multiboot 1 magic
.long 0x3                           // align modules, give me the memory map
.long -(0x1BADB002 + 0x3)           // the three must add up to 0

.section .boot, "ax"
.code32
.global _start
_start:
    cld
    mov esp, offset early_stack_top
    mov edi, eax                    // first argument: the magic
    mov esi, ebx                    // second: Multiboot info, a physical address

    // Long mode (bit 29) and no-execute (bit 20). Both or nothing: a kernel
    // that cannot forbid executing data is not the one we want to boot.
    mov eax, 0x80000000
    cpuid
    cmp eax, 0x80000001
    jb no_long_mode
    mov eax, 0x80000001
    cpuid
    and edx, (1 << 29) | (1 << 20)
    cmp edx, (1 << 29) | (1 << 20)
    jne no_long_mode

    // Good enough to reach Rust, where paging.rs builds the real ones.
    // Physical 0-4 GiB in 2 MiB pages, reached through three doors:
    //   PML4[0]    identity: only until the jump below, then removed
    //   PML4[256]  0xFFFF800000000000: all of it, never executable
    //   PML4[511]  0xFFFFFFFF80000000: the first GiB, where the kernel runs
    mov dword ptr [boot_pml4], offset boot_pdpt_direct + PRESENT_WRITE
    mov dword ptr [boot_pml4 + 256 * 8], offset boot_pdpt_direct + PRESENT_WRITE
    mov dword ptr [boot_pml4 + 256 * 8 + 4], NO_EXECUTE_HI
    mov dword ptr [boot_pml4 + 511 * 8], offset boot_pdpt_kernel + PRESENT_WRITE
    mov dword ptr [boot_pdpt_direct], offset boot_pd + PRESENT_WRITE
    mov dword ptr [boot_pdpt_direct + 8], offset boot_pd + 0x1000 + PRESENT_WRITE
    mov dword ptr [boot_pdpt_direct + 16], offset boot_pd + 0x2000 + PRESENT_WRITE
    mov dword ptr [boot_pdpt_direct + 24], offset boot_pd + 0x3000 + PRESENT_WRITE
    mov dword ptr [boot_pdpt_kernel + 510 * 8], offset boot_pd + PRESENT_WRITE

    xor ecx, ecx
    mov eax, PRESENT_WRITE + HUGE_PAGE
2:  mov dword ptr [boot_pd + ecx * 8], eax
    add eax, 0x200000
    inc ecx
    cmp ecx, 4 * 512
    jne 2b

    mov eax, offset boot_pml4
    mov cr3, eax
    mov eax, cr4
    or eax, 1 << 5                  // PAE: 64-bit table entries
    mov cr4, eax
    mov ecx, 0xC0000080             // EFER
    rdmsr
    or eax, (1 << 8) | (1 << 11)    // LME, and NXE: bit 63 means no-execute
    wrmsr
    mov eax, cr0
    or eax, (1 << 31) | (1 << 16)   // PG, and WP: read-only binds ring 0 too
    mov cr0, eax

    // Still 32-bit code, in compatibility mode. Loading a 64-bit code segment
    // is what completes the switch.
    lgdt [boot_gdt_ptr]
    mov eax, offset start64         // "push offset" would assemble as 16 bits
    push 0x08
    push eax
    retf

no_long_mode:
    // No console yet, so straight to the screen: white on red.
    mov esi, offset no_long_mode_text
    mov edi, 0xB8000
    mov ah, 0x4F
2:  lodsb
    test al, al
    jz 3f
    stosw
    jmp 2b
3:  cli
    hlt
    jmp 3b

no_long_mode_text:
    .asciz "K-ernel needs a 64-bit CPU with no-execute support."

.balign 8
boot_gdt:                           // replaced by gdt.rs as soon as it can
    .quad 0
    .quad 0x00AF9A000000FFFF        // ring 0 code, L bit set
boot_gdt_ptr:
    .word . - boot_gdt - 1
    .long boot_gdt

.code64
start64:
    movabs rax, offset start_high
    jmp rax

.section .boot.bss, "aw", @nobits
.balign 4096
boot_pml4:          .skip 0x1000
boot_pdpt_direct:   .skip 0x1000
boot_pdpt_kernel:   .skip 0x1000
boot_pd:            .skip 0x4000
early_stack:        .skip 64        // one far return, nothing more
early_stack_top:

.section .bss.stack, "aw", @nobits
.balign 4096
.global boot_stack_guard
boot_stack_guard:   .skip 0x1000    // left unmapped by paging.rs
boot_stack:         .skip 0x8000    // 32 KiB
.global boot_stack_top
boot_stack_top:

.text
start_high:
    // The null selector is a valid data segment in 64-bit ring 0, and unlike
    // any other it needs no GDT: the one loaded is about to vanish.
    xor eax, eax
    mov ds, eax
    mov es, eax
    mov ss, eax
    mov fs, eax
    mov gs, eax
    movabs rsp, offset boot_stack_top

    // Drop the identity map. From here on address 0 is not mapped, so a null
    // pointer is a page fault and not a read of the BIOS data.
    movabs rax, 0xFFFF800000000000 + 0
    mov rcx, cr3
    mov qword ptr [rax + rcx], 0
    mov cr3, rcx

    // The upper halves survived a mode switch: architecturally undefined.
    mov edi, edi
    mov esi, esi
    xor ebp, ebp
    call kernel_main                // rsp is 16-byte aligned here, as it must
2:  cli
    hlt
    jmp 2b
