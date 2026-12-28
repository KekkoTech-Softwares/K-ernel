// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// program.rs — the programs there are. They travel inside the kernel until there is a
// filesystem to read them from.

macro_rules! program {
    ($name:literal) => {
        include_bytes!(concat!(env!("PROGRAMS"), "/", $name))
    };
}

pub const TRIAL: &[u8] = program!("trial");

/// Name, file, argument.
pub const PROGRAMS: &[(&str, &[u8], u64)] = &[
    ("hello", program!("hello"), 0),
    ("crash", TRIAL, 1), // reads the kernel's memory
    ("spin", TRIAL, 21), // never ends
];
