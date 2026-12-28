// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// ktest.rs — self tests, run at every boot.
//
// A suite is a function full of kcheck!(). The module it belongs to lists it in
// a TESTS table, and run() goes through the tables.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::console::{self, kerr, kinfo, kprint};
use crate::{arch, fdt_test, input, mm};

pub type Suite = (&'static str, fn());

const OTHERS: &[Suite] = &[("fdt", fdt_test::run), ("input", input::test)];

static CHECKS: AtomicU32 = AtomicU32::new(0);
static FAILED: AtomicU32 = AtomicU32::new(0);

/// Use kcheck!(), which fills in the last three arguments.
pub fn check(ok: bool, file: &str, line: u32, what: &str) {
    CHECKS.fetch_add(1, Relaxed);
    if ok {
        kprint!(".");
    } else {
        FAILED.fetch_add(1, Relaxed);
        kerr!("\n{file}:{line}  {what}\n");
    }
}

macro_rules! kcheck {
    ($cond:expr) => {
        $crate::ktest::check($cond, file!(), line!(), stringify!($cond))
    };
}
pub(crate) use kcheck;

fn totals() -> (u32, u32) {
    (CHECKS.load(Relaxed), FAILED.load(Relaxed))
}

/// Details on the serial port only, the verdict on every channel.
pub fn run() {
    let before = console::set_channels(console::SERIAL);
    kprint!("\n---- self tests ----\n");
    for (name, suite) in arch::TESTS.iter().chain(mm::TESTS).chain(OTHERS) {
        let (checks, failed) = totals();
        kprint!("{name:<10}");
        suite();
        let (checks, failed) = (totals().0 - checks, totals().1 - failed);
        kprint!("  {}/{checks}\n", checks - failed);
    }

    console::set_channels(console::ALL);
    match totals() {
        (0, _) => kerr!("no self test ran\n"),
        (checks, 0) => {
            kinfo!("all {checks} checks passed ;-)\n");
            kinfo!("Rule 3: don't believe what you're told. Double-checked.\n");
        }
        (checks, failed) => {
            kerr!("{failed} of {checks} checks FAILED :-(\n");
            kerr!("the Commissioner will hear about this\n");
        }
    }
    console::set_channels(before);
}
