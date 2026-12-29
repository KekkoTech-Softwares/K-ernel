// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// ktest.rs — self tests, run at every boot.
//
// A suite is a function full of kcheck!(). The module it belongs to lists it in
// a TESTS table, and run() goes through the tables.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::console::{self, kerr, kprint};
use crate::{ahci, arch, disk, exfat, fat, fdt_test, input, keyboard, mm, ntfs, nvme, pci, shell, syscall, task_test, ui, usb, user_test, volume};

pub type Suite = (&'static str, fn());

const LIVE: &[Suite] = &[("task", task_test::run), ("user", user_test::run), ("disk", disk::test_live)];
const OTHERS: &[Suite] = &[("ahci", ahci::test), ("disk", disk::test), ("exfat", exfat::test), ("fat", fat::test), ("fdt", fdt_test::run), ("input", input::test), ("keyboard", keyboard::test), ("ntfs", ntfs::test), ("nvme", nvme::test), ("pci", pci::test), ("shell", shell::test), ("syscall", syscall::test), ("ui", ui::test), ("usb", usb::test), ("volume", volume::test)];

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

/// The ones that run at boot with interrupts off, and the ones that need them on.
pub fn run() {
    run_suites("kernel", arch::TESTS.iter().chain(mm::TESTS).chain(OTHERS));
}

pub fn run_live() {
    run_suites("programs", LIVE.iter());
}

/// Details on the serial port only, the verdict on every channel.
fn run_suites(what: &str, suites: impl Iterator<Item = &'static Suite>) {
    let start = totals();
    let before = console::set_channels(console::SERIAL | console::DETAILS);
    kprint!("\nSelf tests: {what}\n");
    for (name, suite) in suites {
        let (checks, failed) = totals();
        kprint!("  {name:<12}");
        suite();
        let (checks, failed) = (totals().0 - checks, totals().1 - failed);
        kprint!("  {}/{checks}\n", checks - failed);
    }

    console::set_channels(console::ALL);
    kprint!("  {what:<12}");
    match (totals().0 - start.0, totals().1 - start.1) {
        (0, _) => kerr!("no self test ran\n"),
        (checks, 0) => kprint!("all {checks} checks passed ;-)\n"),
        (checks, failed) => {
            kerr!("{failed} of {checks} checks FAILED :-(\n");
            kerr!("the Commissioner will hear about this\n");
        }
    }
    console::set_channels(before);
}
