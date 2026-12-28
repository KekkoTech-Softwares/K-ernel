// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// mod.rs — memory management.

pub mod pmm;
mod pmm_test;

use crate::arch;
use crate::ktest::Suite;

/// Takes over the memory of the machine. Once, at boot.
///
/// # Safety
/// `mb_info` is what the bootloader left in ebx, and its magic was right.
pub unsafe fn init(mb_info: u64) {
    // SAFETY: forwarded to the caller.
    let ram_end = unsafe { pmm::init(mb_info) };
    arch::paging_init(ram_end);
}

pub const TESTS: &[Suite] = &[("pmm", pmm_test::run)];
