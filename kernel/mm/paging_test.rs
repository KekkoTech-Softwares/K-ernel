// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// paging_test.rs — boot self tests for the page tables: they try what must not
// work, and see whether the CPU agrees.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use super::paging::{Entry, Fault, for_each_page, phys_to_virt, sections};
use super::{paging, pmm};
use crate::arch::{self, probe};
use crate::ktest::kcheck;

const MISSING: Option<Fault> = Some(Fault::Missing);
const DENIED: Option<Fault> = Some(Fault::Denied);

pub fn run() {
    static RET: AtomicU32 = AtomicU32::new(u32::from_le_bytes(probe::RET)); // in .data
    let (text, rodata, data) = sections();
    let ret = RET.as_ptr() as u64;
    let direct =
        |virt: u64| virt - 0xFFFF_FFFF_8000_0000 + arch::load_address() + 0xFFFF_8000_0000_0000;

    kcheck!(probe::read(text).is_none() && probe::write(text) == DENIED);
    kcheck!(probe::read(rodata).is_none() && probe::write(rodata) == DENIED);
    kcheck!(probe::write(data).is_none());
    kcheck!(probe::execute(ret) == DENIED);
    // The same bytes, from the other side.
    kcheck!(probe::read(direct(text)).is_none() && probe::write(direct(text)) == DENIED);
    kcheck!(probe::write(direct(data - 1)) == DENIED && probe::write(direct(data)).is_none());
    kcheck!(probe::execute(direct(ret)) == DENIED);
    kcheck!(RET.load(Relaxed) == u32::from_le_bytes(probe::RET));

    kcheck!(probe::read(0) == MISSING);
    // RAM is not a place for registers: neither what the kernel uses nor what the PMM gives out.
    let taken = [paging::kernel_image().start, paging::kernel_image().end - 1, 0, u64::MAX];
    kcheck!(taken.iter().all(|&at| paging::map_registers(at, 4096).is_none()));
    let frame = pmm::alloc_contig(1, 1);
    kcheck!(frame.is_some_and(|f| paging::map_registers(f, 4096).is_none()));
    frame.into_iter().for_each(|f| pmm::free_contig(f, 1));
    let guards = arch::stack_guards();
    kcheck!(guards.iter().all(|&g| g % 4096 == 0));
    kcheck!(guards.iter().all(|&g| probe::read(g) == MISSING));
    kcheck!(guards.iter().all(|&g| probe::write(g + 4096).is_none()));

    // Everything there is, in case the addresses above were lucky ones.
    let (mut pages, mut bad) = (0, 0);
    for_each_page(arch::entry::root(), |page| {
        pages += 1;
        bad += matches!(
            page,
            Entry::Page { write: true, execute: true, .. } | Entry::Page { user: true, .. }
        ) as u32;
    });
    kcheck!(pages >= 512 && bad == 0);

    // The highest RAM there is, and the 4 GiB line when it is crossed.
    for align in [1, 1 << 20] {
        if let Some(frame) = pmm::alloc_contig(1, align) {
            kcheck!(frame.is_multiple_of(align as u64 * 4096));
            kcheck!(phys_to_virt(frame, 4096).is_some_and(|p| probe::write(p as u64).is_none()));
            pmm::free_contig(frame, 1);
        }
    }
}
