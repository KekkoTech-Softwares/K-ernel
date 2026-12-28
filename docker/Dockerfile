# SPDX-License-Identifier: GPL-2.0-only
# Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
#
# K-ernel toolchain: i686-elf cross-compiler + Rust + NASM + QEMU + GRUB + xorriso + GDB.
# See guide.md, phase 0.

# amd64 is forced because grub-pc-bin (the x86 BIOS boot images) has no arm64
# build. On Apple Silicon, Docker Desktop emulates amd64 transparently.
# Pinned by digest: the tag moves whenever Debian republishes it, and a new
# base throws away the cached GCC build, which takes hours under emulation.
FROM --platform=linux/amd64 debian:bookworm-slim@sha256:88200866dfff7ea7f5cbcb6ec7c8a701889efe6fe859fe64d6990e4b07ea4171

ARG BINUTILS_VERSION=2.42
ARG GCC_VERSION=13.2.0
ARG TARGET=i686-elf
ARG PREFIX=/opt/cross

ENV PATH="${PREFIX}/bin:${PATH}"

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    bison \
    flex \
    libgmp3-dev \
    libmpc-dev \
    libmpfr-dev \
    libisl-dev \
    texinfo \
    wget \
    ca-certificates \
    nasm \
    make \
    gdb \
    qemu-system-x86 \
    grub-pc-bin \
    grub-common \
    xorriso \
    mtools \
    && rm -rf /var/lib/apt/lists/*

# --- Cross-compiler: binutils ---
RUN mkdir -p /usr/src/cross && cd /usr/src/cross \
    && wget -q https://ftp.gnu.org/gnu/binutils/binutils-${BINUTILS_VERSION}.tar.gz \
    && tar xf binutils-${BINUTILS_VERSION}.tar.gz \
    && mkdir build-binutils && cd build-binutils \
    && ../binutils-${BINUTILS_VERSION}/configure \
        --target=${TARGET} --prefix=${PREFIX} \
        --with-sysroot --disable-nls --disable-werror \
    && make -j"$(nproc)" \
    && make install \
    && cd / && rm -rf /usr/src/cross/binutils-${BINUTILS_VERSION} /usr/src/cross/build-binutils /usr/src/cross/binutils-${BINUTILS_VERSION}.tar.gz

# --- Cross-compiler: gcc (no headers, no libc: a "freestanding" compiler) ---
RUN cd /usr/src/cross \
    && wget -q https://ftp.gnu.org/gnu/gcc/gcc-${GCC_VERSION}/gcc-${GCC_VERSION}.tar.gz \
    && tar xf gcc-${GCC_VERSION}.tar.gz \
    && mkdir build-gcc && cd build-gcc \
    && ../gcc-${GCC_VERSION}/configure \
        --target=${TARGET} --prefix=${PREFIX} \
        --disable-nls --enable-languages=c,c++ --without-headers \
    && make -j"$(nproc)" all-gcc \
    && make -j"$(nproc)" all-target-libgcc \
    && make install-gcc \
    && make install-target-libgcc \
    && cd / && rm -rf /usr/src/cross

# --- Rust, for the parts of kernel/ that parse or own memory ---
# After GCC on purpose: a new layer here leaves the hours-long ones cached.
# There is no prebuilt bare-metal i686 target. i586-unknown-linux-gnu is the
# closest one that ships a compiled libcore, and unlike i686 its libcore has no
# SSE: the kernel never enables SSE, so one such instruction would be a #UD.
# Two archives pinned by checksum, no rustup: one compiler, one target, forever
# the same.
ARG RUST_VERSION=1.101.0
ARG RUST_DIST=https://static.rust-lang.org/dist
ADD --checksum=sha256:e4b015cbd2cc8abd44ab79e97f813e9f6053069ef1cb3093829d2f25e1a6baed \
    ${RUST_DIST}/rustc-${RUST_VERSION}-x86_64-unknown-linux-gnu.tar.xz /tmp/rust/
ADD --checksum=sha256:e0c4c022ebc536b4697f76960f4ca646973d723b7ca8b13bf358d3cac046c177 \
    ${RUST_DIST}/rust-std-${RUST_VERSION}-i586-unknown-linux-gnu.tar.xz /tmp/rust/
RUN cd /tmp/rust \
    && for a in *.tar.xz; do tar xf "$a" && rm "$a"; done \
    && for d in */; do "$d/install.sh" --prefix=/opt/rust --disable-ldconfig; done \
    && cd / && rm -rf /tmp/rust
ENV PATH="/opt/rust/bin:${PATH}"

WORKDIR /kernel

CMD ["/bin/bash"]
