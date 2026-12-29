// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// version.rs — the one place where the version is written.

use crate::arch;
use crate::console::{self, Color, kprint, section};

pub const NAME: &str = "K-ernel";
pub const VERSION: &str = "0.5.0";
pub const CODENAME: &str = "Leonardo";
pub const STAGE: &str = "Pre-Alpha";
pub const COPYRIGHT: &str = "Copyright (C) 2026 KekkoTech Softwares";
pub const HOME: &str = "kekko.tech/k-ernel";
const RUST: [&str; 3] = ["Rust core, alloc", "MIT or Apache-2.0", "the base of the language"];

/// Who made it, where to find it, and on what terms: the GPL wants a program to say it
/// when it starts, and to say that there is no warranty.
pub fn about() {
    console::colored(Color::LightCyan, format_args!("{NAME} v{VERSION} - {CODENAME} | {STAGE}\n"));
    kprint!("{COPYRIGHT}\n{HOME}\n");
    section("Licence");
    kprint!("  GNU General Public License, version 2 only (GPL-2.0-only).\n");
    kprint!("  Free software, with ABSOLUTELY NO WARRANTY.\n");
    section("Open source by others");
    for [what, licence, why] in arch::OTHERS_WORK.iter().chain([&RUST]) {
        kprint!("  {what:<18}{licence:<19}{why}\n");
    }
}
