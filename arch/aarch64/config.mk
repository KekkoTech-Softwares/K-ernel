# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
#
# config.mk — ARMv8-A: a raw image in the format of the Linux boot protocol.

# Bare metal, no floating point registers. The linker leaves .bss out of the file:
# boot.s clears it.
RUSTFLAGS += --target aarch64-unknown-none-softfloat
USER_RUSTFLAGS += --target aarch64-unknown-none-softfloat

CHECK = true

IMAGE     := $(BUILD)/kernel.img
OBJCOPY   := $(shell $(RUSTC) --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-objcopy
QEMU      := qemu-system-aarch64
# gic-version: the default is a GICv2, which servers no longer have.
QEMU_BOOT := -M virt,gic-version=3 -cpu cortex-a72 -kernel $(IMAGE)

# The last check is for the magic the bootloader looks for, 56 bytes in.
$(IMAGE): $(KERNEL)
	$(OBJCOPY) -O binary $< $@
	@[ "$$(dd if=$@ bs=1 skip=56 count=3 2>/dev/null)" = ARM ] \
		|| (echo "ERROR: no boot header" && rm $@ && false)
