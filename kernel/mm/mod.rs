// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// mod.rs — memory management.

pub mod pmm;
mod pmm_test;

use crate::ktest::Suite;

pub const TESTS: &[Suite] = &[("pmm", pmm_test::run)];
