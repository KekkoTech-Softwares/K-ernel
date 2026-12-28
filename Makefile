# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
#
# Makefile — builds the kernel, creates the ISO and runs it under QEMU.
#
# Run this INSIDE the toolchain container (see docker/run.sh): rustc and
# grub-mkrescue are not available on the host.

RUSTC   := rustc
QEMU    := qemu-system-x86_64

# The architecture we build for. Selects arch/$(ARCH): its sources, its
# private modules and its linker script. Portability (ARM/RISC-V) starts
# here — the rest of the build is architecture-agnostic.
ARCH    := x86_64

# Bare metal: no operating system, no SSE, no red zone.
RUST_TARGET := x86_64-unknown-none

BUILD   := build
ISODIR  := $(BUILD)/isodir

# Where sources live. "kernel/" is generic, architecture-independent code;
# "arch/$(ARCH)/" is the machine-specific part (boot, VGA, serial, port I/O),
# pulled in by kernel/main.rs as a module whose own submodules are private: that
# is what keeps generic code away from the ports.
KERNEL_DIR := kernel
ARCH_DIR   := arch/$(ARCH)

LINKER  := $(ARCH_DIR)/linker.ld

KERNEL  := $(BUILD)/kernel.bin
ISO     := $(BUILD)/k-ernel.iso

# overflow-checks: off by default in an optimized build. Here an arithmetic
#   overflow on an address has to stop the machine, not wrap around.
# code-model=kernel: linked in the top 2 GiB, see linker.ld.
# max-page-size: the default would align the file to 2 MiB, pushing the Multiboot
#   header past the 8 KiB where GRUB looks for it.
# The linker is the one that comes with rustc.
RUSTFLAGS := --edition 2024 --crate-type bin --crate-name kernel \
             --target $(RUST_TARGET) -O -D warnings -C panic=abort \
             -C relocation-model=static -C code-model=kernel \
             -C codegen-units=1 -C overflow-checks=on \
             -C link-arg=-T$(LINKER) -C link-arg=-zmax-page-size=4096

# boot.s is among them: mod.rs includes it.
SOURCES := $(shell find $(KERNEL_DIR) $(ARCH_DIR) -name '*.rs' -o -name '*.s')

.PHONY: all iso run run-vga debug clean check

all: $(KERNEL)

# One crate, one rustc call: main.rs pulls in the other files by itself.
$(KERNEL): $(SOURCES) $(LINKER)
	@mkdir -p $(BUILD)
	$(RUSTC) $(RUSTFLAGS) -o $@ $(KERNEL_DIR)/main.rs
	@grub-file --is-x86-multiboot $@ \
		&& echo "OK: valid Multiboot header" \
		|| (echo "ERROR: missing Multiboot header" && false)

# Explicit check, handy after touching boot.s or the linker script.
check: $(KERNEL)
	grub-file --is-x86-multiboot $(KERNEL) && echo "Multiboot: OK"

iso: $(ISO)

$(ISO): $(KERNEL) grub.cfg
	mkdir -p $(ISODIR)/boot/grub
	cp $(KERNEL) $(ISODIR)/boot/kernel.bin
	cp grub.cfg $(ISODIR)/boot/grub/grub.cfg
	grub-mkrescue -o $@ $(ISODIR) 2>/dev/null

# Normal run: no graphical window (the container has no display), so the
# serial output lands straight in this terminal.
# To quit QEMU: Ctrl-C. The Ctrl-A X escape does not apply here: it only
# works when the monitor and the serial port share one channel, which is not
# the case with a plain -serial stdio.
run: $(ISO)
	$(QEMU) -cdrom $(ISO) -display none -serial stdio

# Renders the actual VGA screen inside the terminal (needs an interactive
# terminal). To quit: Ctrl-C.
run-vga: $(ISO)
	$(QEMU) -cdrom $(ISO) -display curses -serial file:$(BUILD)/serial.log

# Starts QEMU halted, waiting for GDB on port 1234.
# From a second shell inside the container:
#   gdb build/kernel.bin -ex 'target remote :1234' -ex 'break kernel_main'
debug: $(ISO)
	$(QEMU) -cdrom $(ISO) -display none -serial stdio -s -S

clean:
	rm -rf $(BUILD)
