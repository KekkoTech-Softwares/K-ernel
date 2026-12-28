# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
#
# K-ernel toolchain: Rust + QEMU + GRUB + xorriso + GDB.

# amd64 is forced because grub-pc-bin (the x86 BIOS boot images) has no arm64
# build. On Apple Silicon, Docker Desktop emulates amd64 transparently.
# Pinned by digest: the tag moves whenever Debian republishes it.
FROM --platform=linux/amd64 debian:bookworm-slim@sha256:88200866dfff7ea7f5cbcb6ec7c8a701889efe6fe859fe64d6990e4b07ea4171

RUN apt-get update && apt-get install -y --no-install-recommends \
    binutils \
    make \
    gdb-multiarch \
    qemu-system-x86 \
    qemu-system-arm \
    grub-pc-bin \
    grub-efi-amd64-bin \
    grub-common \
    xorriso \
    mtools \
    xz-utils \
    && rm -rf /var/lib/apt/lists/*

# rustc, its own linker included, and a libcore for each machine: bare metal, no
# floating point registers. Archives pinned by checksum, no rustup: one compiler,
# forever the same.
ARG RUST_VERSION=1.101.0
ARG RUST_DIST=https://static.rust-lang.org/dist
ADD --checksum=sha256:e4b015cbd2cc8abd44ab79e97f813e9f6053069ef1cb3093829d2f25e1a6baed \
    ${RUST_DIST}/rustc-${RUST_VERSION}-x86_64-unknown-linux-gnu.tar.xz /tmp/rust/
ADD --checksum=sha256:1eb55234ab47efbe0cdf2e26d428b8206bb7ec03b8a2f05cc3f276014b49e4a5 \
    ${RUST_DIST}/rust-std-${RUST_VERSION}-x86_64-unknown-none.tar.xz /tmp/rust/
ADD --checksum=sha256:1e2fda4bbe531f504fd344ae4349341a573d063ef808ec552f333507775a8883 \
    ${RUST_DIST}/rust-std-${RUST_VERSION}-aarch64-unknown-none-softfloat.tar.xz /tmp/rust/
RUN cd /tmp/rust \
    && for a in *.tar.xz; do tar xf "$a" && rm "$a"; done \
    && for d in */; do "$d/install.sh" --prefix=/opt/rust --disable-ldconfig; done \
    && cd / && rm -rf /tmp/rust
ENV PATH="/opt/rust/bin:${PATH}"

WORKDIR /kernel

CMD ["/bin/bash"]
