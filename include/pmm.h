/* SPDX-License-Identifier: GPL-2.0-only
 * Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
 *
 * pmm.h — physical memory manager: who owns each frame of RAM.
 *
 * Implemented in Rust (kernel/mm/pmm.rs); this is its C face. The two must be
 * kept in step by hand: nothing checks one signature against the other.
 *
 * Do not call any of this from an interrupt handler: a call that lands in the
 * middle of another one panics, rather than hand the same frame out twice.
 */

#ifndef PMM_H
#define PMM_H

#include <stddef.h>

#include "types.h"

#define PMM_FRAME_SIZE 4096u

/* Reads the Multiboot memory map and takes ownership of the RAM it describes,
 * up to 4 GiB. mb_info is the physical address the bootloader left behind.
 * Call it once, and only after checking the Multiboot magic: without it
 * mb_info is a leftover register, not an address. A map that does not hold
 * together panics: guessing which RAM exists is worse than not booting. */
void pmm_init(phys_addr_t mb_info);

/* count consecutive frames, the first one aligned to align frames (a power of
 * two). Returns 0 when no such run is free — never a valid result, because the
 * first MiB is never handed out. The content is whatever was there before:
 * clear it before anyone less privileged can see it. */
phys_addr_t pmm_alloc_contig(size_t count, size_t align);

static inline phys_addr_t pmm_alloc_frame(void)
{
    return pmm_alloc_contig(1, 1);
}

/* Gives frames back. A double free, an unaligned address or a frame the
 * allocator never owned panics here, where the culprit is still on the stack. */
void pmm_free_contig(phys_addr_t base, size_t count);

size_t pmm_free_frames(void);

void test_pmm(void); /* self test suite, see ktest.h */

#endif //PMM_H
