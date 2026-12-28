# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
#
# config.mk — x86-64: a disk image, for CDs and USB sticks, that GRUB boots
# through Multiboot 2 from both a BIOS and UEFI.

# Bare metal: no operating system, no SSE, no red zone. The "kernel" code model is
# for code linked in the top 2 GiB, see linker.ld.
RUSTFLAGS += --target x86_64-unknown-none -C code-model=kernel
USER_RUSTFLAGS += --target x86_64-unknown-none -C code-model=small

# A kernel GRUB cannot recognise fails here, not in GRUB.
CHECK = grub-file --is-x86-multiboot2 $(KERNEL) || (echo "ERROR: missing Multiboot header" && false)

IMAGE     := $(BUILD)/k-ernel.iso
QEMU      := qemu-system-x86_64
QEMU_BOOT := -cdrom $(IMAGE)
ISODIR    := $(BUILD)/isodir

$(IMAGE): $(KERNEL) grub.cfg
	mkdir -p $(ISODIR)/boot/grub
	cp $(KERNEL) $(ISODIR)/boot/kernel.bin
	cp grub.cfg $(ISODIR)/boot/grub/grub.cfg
	grub-mkrescue -o $@ $(ISODIR) 2>/dev/null

# Renders the actual VGA screen inside the terminal (needs an interactive
# terminal). To quit: Ctrl-C.
run-vga: $(IMAGE)
	$(QEMU) $(QEMU_BOOT) -display curses -serial file:$(BUILD)/serial.log
