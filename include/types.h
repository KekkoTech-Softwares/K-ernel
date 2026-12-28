/* SPDX-License-Identifier: GPL-2.0-only
 * Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
 *
 * types.h — the two address spaces, as two different names.
 */

#ifndef TYPES_H
#define TYPES_H

#include <stdint.h>

/* A PHYSICAL address: a place in real RAM, or in the registers of a PCIe
 * card. 64 bits on every architecture, 32-bit ones included: the BARs of a modern
 * card and the entries of the Multiboot memory map can sit above 4 GiB, and a
 * 32-bit type cannot even name them. */
typedef uint64_t phys_addr_t;

/* A VIRTUAL address: what running code sees. As wide as a pointer. */
typedef uintptr_t virt_addr_t;

#endif //TYPES_H
