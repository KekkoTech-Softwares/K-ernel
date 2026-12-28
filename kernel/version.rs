// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// version.rs — the one place where the version is written.

use crate::console::{self, Color, kprint};

pub const NAME: &str = "K-ernel";
pub const VERSION: &str = "0.5.0";
pub const CODENAME: &str = "Leonardo";
pub const STAGE: &str = "Pre-Alpha";
pub const COPYRIGHT: &str = "Copyright (C) 2026 KekkoTech Softwares (Matteo Checcacci)";
/// The two things the GPL wants a program to say when it starts.
pub const LICENSE: &str = "Free software under GPL-2.0-only, with ABSOLUTELY NO WARRANTY.";

pub fn print() {
    console::colored(Color::LightCyan, format_args!("{NAME} v{VERSION} - {CODENAME} | {STAGE}\n"));
    kprint!("{COPYRIGHT}\n{LICENSE}\n");
}
