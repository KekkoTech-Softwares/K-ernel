# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
#
# Makefile — builds the kernel, creates the ISO and runs it under QEMU.
#
# Run this INSIDE the toolchain container (see docker/run.sh): rustc and
# grub-mkrescue are not available on the host.

RUSTC   := rustc

# The architecture we build for: x86_64 or aarch64, as in "make ARCH=aarch64 run".
# Selects arch/$(ARCH): its sources, its private modules, its linker script and,
# in config.mk, what the two do differently here.
ARCH    ?= x86_64

BUILD   := build/$(ARCH)

# Where sources live. "kernel/" is generic, architecture-independent code;
# "arch/$(ARCH)/" is the machine-specific part (boot, serial, interrupts),
# pulled in by kernel/main.rs as a module whose own submodules are private: that
# is what keeps generic code away from the registers.
KERNEL_DIR := kernel
ARCH_DIR   := arch/$(ARCH)

LINKER  := $(ARCH_DIR)/linker.ld
KERNEL  := $(BUILD)/kernel.elf

# overflow-checks: off by default in an optimized build. Here an arithmetic
#   overflow on an address has to stop the machine, not wrap around.
# max-page-size: the default would align the file to 2 MiB, pushing the Multiboot
#   header past the 32 KiB where GRUB looks for it.
# The linker is the one that comes with rustc.
RUSTFLAGS := --edition 2024 --crate-type bin --crate-name kernel \
             -O -D warnings -C panic=abort -C relocation-model=static \
             -C codegen-units=1 -C overflow-checks=on \
             -C link-arg=-T$(LINKER) -C link-arg=-zmax-page-size=4096

USER_RUSTFLAGS := --edition 2024 --crate-type bin -O -D warnings -C panic=abort \
                  -C relocation-model=static -C overflow-checks=on -C strip=symbols \
                  -C link-arg=-Tuser/program.ld -C link-arg=-zmax-page-size=4096

# boot.s is among them: mod.rs includes it.
SOURCES := $(shell find $(KERNEL_DIR) $(ARCH_DIR) -name '*.rs' -o -name '*.s' -o -name '*.cp437')

# User programs: a crate each, linked at an address of their own, and put inside the
# kernel, which finds them through this variable.
USER := $(BUILD)/user/hello $(BUILD)/user/trial
$(KERNEL): export PROGRAMS := $(CURDIR)/$(BUILD)/user

# A kernel that failed its check must not look ready the next time.
.DELETE_ON_ERROR:

.PHONY: all image run run-vga debug clean

all: $(KERNEL)

# Must define IMAGE (what the machine boots), QEMU and QEMU_BOOT, and add to
# RUSTFLAGS.
include $(ARCH_DIR)/config.mk

$(BUILD)/user/%: user/%.rs user/system.rs user/program.ld Makefile $(ARCH_DIR)/config.mk
	@mkdir -p $(@D)
	$(RUSTC) $(USER_RUSTFLAGS) --crate-name $* -o $@ $<

# One crate, one rustc call: main.rs pulls in the other files by itself.
$(KERNEL): $(USER) $(SOURCES) $(LINKER) Makefile $(ARCH_DIR)/config.mk
	@mkdir -p $(BUILD)
	$(RUSTC) $(RUSTFLAGS) -o $@ $(KERNEL_DIR)/main.rs
	@$(CHECK)

image: $(IMAGE)
	@echo "Ready: $(IMAGE)"

# Normal run: no graphical window (the container has no display), so the
# serial output lands straight in this terminal.
# To quit QEMU: Ctrl-C. The Ctrl-A X escape does not apply here: it only
# works when the monitor and the serial port share one channel, which is not
# the case with a plain -serial stdio.
run: $(IMAGE)
	$(QEMU) $(QEMU_BOOT) -display none -serial stdio

# Starts QEMU halted, waiting for GDB on port 1234.
# From a second shell inside the container:
#   gdb-multiarch build/<arch>/kernel.elf -ex 'target remote :1234' -ex 'break kernel_main'
debug: $(IMAGE)
	$(QEMU) $(QEMU_BOOT) -display none -serial stdio -s -S

clean:
	rm -rf build
