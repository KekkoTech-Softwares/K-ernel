// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// mod.rs — memory management.

use core::ops::Range;

use crate::RacyCell;
use crate::ktest::Suite;

mod heap;
mod heap_test;
pub mod paging;
mod paging_test;
pub mod pmm;
mod pmm_test;
pub mod space;

pub const TESTS: &[Suite] =
    &[("pmm", pmm_test::run), ("paging", paging_test::run), ("heap", heap_test::run)];

/// A piece of the physical address space, as the firmware describes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub base: u64,
    pub len: u64,
    /// Ordinary RAM, to be used freely. Otherwise: hands off.
    pub available: bool,
}

/// A memory map, whoever wrote it. It is read more than once, and it is not to
/// be trusted: an `Err` means it stopped making sense.
pub trait RegionMap: Iterator<Item = Result<Region, ()>> + Clone {}
impl<T: Iterator<Item = Result<Region, ()>> + Clone> RegionMap for T {}

/// Takes over the memory of the machine. Once, at boot; from here on there is a
/// heap too. `map_bytes` is where the
/// map itself is.
///
/// # Safety
/// What the map calls available is RAM, and nobody else is using it.
pub unsafe fn init(map: impl RegionMap, map_bytes: Range<u64>) {
    /// Parsed once and kept: it is about to be read for every 2 MiB of RAM.
    static MAP: RacyCell<[Region; 512]> =
        RacyCell::new([Region { base: 0, len: 0, available: false }; 512]);
    // SAFETY: boot, one CPU, and init() runs once.
    let copy = unsafe { &mut *MAP.get() };
    let mut count = 0;
    for region in map {
        let slot = copy.get_mut(count).expect("memory map: more than 512 regions");
        *slot = region.expect("memory map: malformed");
        count += 1;
    }
    let map = copy[..count].iter().copied().map(Ok);

    // SAFETY: forwarded to the caller.
    let ram_end = unsafe { pmm::init(map.clone(), map_bytes) };
    paging::init(map, ram_end);
}
