// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// ui.rs — how things look: the table at the top, and the pages Tab goes through.
//
// Made for the 80x25 of a PC screen. A terminal on the serial port gets the same,
// on its alternate screen, so that the shell is as it was when the pages close.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::console::{self, Color, kprint};
use crate::ktest::kcheck;
use crate::mm::pmm;
use crate::disk::{self, Disk};
use crate::volume::{self, Drive};
use crate::{TIMER_HZ, arch, input, keyboard, task, version};

/// One less than the screen has on each side: a full row would wrap by itself.
const WIDTH: usize = 78;
const HEIGHT: usize = 24; // what a terminal has: the screen of a PC has one more
/// Rows of header().
const HEADER: usize = 4;

/// The first thing on the screen.
const TITLE: &str = "
               ██  ██                                       ██
               ██ ██         ▄████▄  ██▄██  █████▄  ▄████▄  ██
               ████    ████  ██▄▄██  ███▀▀  ██  ██  ██▄▄██  ██
               ██ ██         ██▀▀▀▀  ██     ██  ██  ██▀▀▀▀  ██
               ██  ██        ▀████▀  ██     ██  ██  ▀████▀  ██
";
const MAKER: &str = "
    ██  ██  ██████  ██  ██  ██  ██   ████   ██████  ██████   █████  ██  ██
    ██ ██   ██      ██ ██   ██ ██   ██  ██    ██    ██      ██      ██  ██
    ████    █████   ████    ████    ██  ██    ██    █████   ██      ██████
    ██ ██   ██      ██ ██   ██ ██   ██  ██    ██    ██      ██      ██  ██
    ██  ██  ██████  ██  ██  ██  ██   ████     ██    ██████   █████  ██  ██
";

/// The name, then what there is to know about it, each for as long as it takes to read;
/// then the screen is empty again. A terminal keeps them above the boot.
pub fn splash() {
    kprint!("\n\n\n");
    console::colored(Color::LightCyan, format_args!("{TITLE}"));
    kprint!("\n{:^WIDTH$}\n", "Coded with passion by");
    console::colored(Color::LightRed, format_args!("{MAKER}\n"));
    kprint!("{:^WIDTH$}\n", version::COPYRIGHT);
    arch::wait_ms(2000);
    arch::screen_clear();
    kprint!("\n");
    version::about();
    arch::wait_ms(3000);
    arch::screen_clear();
}

/// Made again every time it is shown.
type Page = (&'static str, fn() -> String);

const PAGES: &[Page] = &[
    ("Boot", || console::log(console::LOG)),
    ("Tests", tests),
    ("System", system),
    ("Settings", settings),
];
/// The one with a key of its own, see pages().
const SETTINGS: usize = 4;

/// The three rows of a table with one row of cells, the last one as wide as it takes.
fn table(cells: &[&str]) -> [String; 3] {
    let mut rows = [String::from("┌"), String::from("│"), String::from("└")];
    let mut left = WIDTH - 1;
    for (i, cell) in cells.iter().enumerate() {
        let last = i + 1 == cells.len();
        let width = if last { left - 1 } else { cell.chars().count() + 2 };
        left -= width + 1;
        let line = "─".repeat(width);
        rows[0] += &format!("{line}{}", if last { "┐" } else { "┬" });
        rows[1] += &format!(" {cell:<w$}│", w = width - 1);
        rows[2] += &format!("{line}{}", if last { "┘" } else { "┴" });
    }
    rows
}

/// What every page starts with. `page` is the open one, 0 is the shell.
fn header(page: usize) {
    let version = format!("v{}", version::VERSION);
    let cells = [version::NAME, &version, version::CODENAME, version::STAGE, arch::NAME];
    for row in table(&cells) {
        console::colored(Color::LightCyan, format_args!("{row}\n"));
    }
    let mut used = 0;
    for (i, name) in ["Shell"].into_iter().chain(PAGES.iter().map(|p| p.0)).enumerate() {
        let tab = if i == page { format!("[{name}] ") } else { format!(" {name}  ") };
        used += tab.len();
        console::colored(
            if i == page { Color::LightCyan } else { Color::LightGrey },
            format_args!("{tab}"),
        );
    }
    kprint!("{:>w$}", "Tab: next page", w = WIDTH - used);
}

/// An empty shell page.
pub fn shell_page() {
    console::clear();
    header(0);
    kprint!("\n\n");
    arch::screen_fix(); // it stays there while the rest scrolls
}

/// A bar of `width` cells, with `part` out of `whole` of them full.
pub fn bar(part: u64, whole: u64, width: usize) -> String {
    let full = (part.min(whole) * width as u64 / whole.max(1)) as usize;
    // Something is not nothing.
    let full = full.max((part > 0) as usize);
    "█".repeat(full) + &"░".repeat(width - full)
}

/// A row with a name and a value, as in the boot page.
pub fn row(what: &str, value: &str) -> String {
    format!("  {what:<12}{value}\n")
}

/// An amount of memory in the three units, rounded down.
pub fn size(kib: u64) -> String {
    let (mib, gib) = (kib * 10 / 1024, kib * 100 / (1024 * 1024));
    let (tenths, hundredths) = (mib % 10, gib % 100);
    format!("{kib} KiB = {}.{tenths} MiB = {}.{hundredths:02} GiB", mib / 10, gib / 100)
}

pub fn memory() -> String {
    let (total, free) = (pmm::total_kib(), pmm::free_kib());
    let used = total.saturating_sub(free);
    let percent = used * 100 / total.max(1);
    row("in use", &format!("{} {percent}%", bar(used, total, 40)))
        + &row("", &size(used))
        + &row("free", &size(free))
        + &row("total", &size(total))
}

/// Days, hours, minutes and seconds.
fn clock(seconds: u64) -> (u64, u64, u64, u64) {
    (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
}

pub fn uptime() -> String {
    let (days, h, m, s) = clock(arch::timer_ticks() / TIMER_HZ as u64);
    row("up for", &format!("{days} days, {h:02}:{m:02}:{s:02}"))
}

pub fn disks() -> String {
    let line = |(i, d): (usize, Arc<Disk>)| {
        let id = &d.identity;
        format!("  {i:<4}{:<6}{:<42}{}\n", d.bus, id.model, units(id.bytes()))
    };
    let all: String = disk::list().into_iter().enumerate().map(line).collect();
    let drive = |d: Arc<Drive>| {
        let volume = d.files.volume();
        let on = disk::list().iter().position(|x| Arc::ptr_eq(x, &volume.disk)).unwrap_or(0);
        format!("  {}:  {} on disk {on:<34}{}\n", d.letter, d.files.format(), units(volume.bytes()))
    };
    let drives: String = volume::list().into_iter().map(drive).collect();
    match (all.is_empty(), drives.is_empty()) {
        (true, _) => "  none that the kernel can read\n".into(),
        (_, true) => all + "\n  no drives: files are read only from FAT32 and exFAT for now\n",
        _ => all + "\n" + &drives,
    }
}

/// As the makers of disks count: in thousands.
fn units(bytes: u64) -> String {
    let (one, unit) = match bytes {
        0..1_000_000_000 => (1_000_000, "MB"),
        1_000_000_000..1_000_000_000_000 => (1_000_000_000, "GB"),
        _ => (1_000_000_000_000, "TB"),
    };
    format!("{}.{} {unit}", bytes / one, bytes % one / (one / 10))
}

/// The suites two in a row, without their dots; the rest as it is.
fn tests() -> String {
    let log = console::log(console::DETAILS);
    let mut all = String::new();
    let mut half = false;
    for line in log.lines().filter(|l| !l.is_empty()) {
        let score = line.split_whitespace().last().filter(|s| s.contains('/'));
        match (line.strip_prefix("  ").and_then(|l| l.split_whitespace().next()), score) {
            (Some(name), Some(score)) => {
                all += &format!("  {name:<12}{score:<22}");
                half = !half;
                if !half {
                    all.push('\n');
                }
            }
            _ => {
                if core::mem::take(&mut half) {
                    all.push('\n');
                }
                all += &format!("{line}\n");
            }
        }
    }
    all
}

pub fn tasks() -> String {
    let line = |(id, name, state)| format!("  {id:<6}{name:<16}{state}\n");
    task::list().into_iter().map(line).collect()
}

fn system() -> String {
    format!("Memory\n{}\nTime\n{}\nTasks\n{}", memory(), uptime(), tasks())
}

fn settings() -> String {
    let (layout, detect) = match keyboard::keymap() {
        Some(i) => (keyboard::KEYMAPS[i], "press D to detect it again"),
        None => ("chosen by the terminal at the other end", "no keyboard here"),
    };
    String::from("Keyboard\n") + &row("layout", layout) + &row("detection", detect)
}

/// Titles start at the margin.
fn color_of(line: &str) -> Color {
    if line.trim_start().starts_with(['┌', '│', '└']) {
        return Color::Yellow; // a question
    }
    match line.as_bytes() {
        [b'[', ..] => Color::LightRed, // [ ERR  ]
        [] | [b' ', ..] => Color::LightGrey,
        _ => Color::LightCyan,
    }
}

/// Exactly `rows` lines, each as wide as the page: what was there goes. Too long is
/// cut, and it says so. An empty one comes first, if there is room.
fn fit(text: &str, rows: usize) -> Vec<String> {
    let mut lines: Vec<&str> = text.trim_start_matches('\n').lines().collect();
    if lines.len() > rows {
        lines.truncate(rows - 1);
        lines.push("  ... the rest is in log");
    }
    if lines.len() < rows {
        lines.insert(0, "");
    }
    lines.resize(rows, "");
    let cut = |line: &str| line.chars().take(WIDTH).collect::<String>();
    lines.into_iter().map(|line| format!("{:<WIDTH$}", cut(line))).collect()
}

fn show(page: usize, text: &str) {
    console::home();
    header(page);
    for line in fit(text, HEIGHT - HEADER) {
        console::next_row();
        console::colored(color_of(&line), format_args!("{line}"));
    }
}

/// From the shell to the first page, and on at each Tab until the shell is back.
/// Any other key goes back at once, and is returned: whoever types wants the shell.
pub fn pages() -> Option<char> {
    let mut key = None;
    console::page(true);
    'pages: for page in 1..=PAGES.len() {
        loop {
            show(page, &PAGES[page - 1].1());
            match input::wait_until(arch::timer_ticks() + TIMER_HZ as u64) {
                None => {} // a second has passed: some of them change
                Some('\t') => break,
                Some('d' | 'D') if page == SETTINGS => {
                    if let Some(current) = keyboard::keymap() {
                        show(page, &input::question(current));
                        input::detect_keymap(current);
                    }
                }
                Some(c) => {
                    key = Some(c);
                    break 'pages;
                }
            }
        }
    }
    console::page(false);
    key.filter(|c| !matches!(c, '\n' | '\x1b'))
}

pub fn test() {
    let t = table(&["ab", "c"]);
    kcheck!(t.iter().all(|row| row.chars().count() == 78));
    kcheck!(t[0].starts_with("┌────┬──") && t[0].ends_with("─┐"));
    kcheck!(t[1].starts_with("│ ab │ c  ") && t[1].ends_with(" │"));

    kcheck!(bar(1, 4, 8) == "██░░░░░░" && bar(0, 4, 2) == "░░" && bar(4, 4, 2) == "██");
    kcheck!(bar(1, 1000, 3) == "█░░" && bar(9, 4, 2) == "██" && bar(0, 0, 2) == "░░");
    // A box: all its rows start and end in the same place.
    kcheck!((0..keyboard::KEYMAPS.len()).all(|i| {
        input::question(i).lines().all(|l| l.starts_with("  ") && l.chars().count() == 62)
    }));
    kcheck!(PAGES[SETTINGS - 1].0 == "Settings" && settings().starts_with("Keyboard\n"));
    kcheck!(clock(93_784) == (1, 2, 3, 4) && clock(86_399) == (0, 23, 59, 59));

    kcheck!(units(500_107_862_016) == "500.1 GB" && units(67_108_864) == "67.1 MB");
    kcheck!(units(2_000_398_934_016) == "2.0 TB");
    kcheck!(size(1536) == "1536 KiB = 1.5 MiB = 0.00 GiB");
    kcheck!(size(3 << 20) == "3145728 KiB = 3072.0 MiB = 3.00 GiB");
    kcheck!(size(1_100_000) == "1100000 KiB = 1074.2 MiB = 1.04 GiB");

    let long = "x".repeat(200);
    let page = fit(&format!("\n\na\n{long}\n"), 4);
    kcheck!(page.len() == 4 && page.iter().all(|l| l.chars().count() == 78));
    kcheck!(page[0].trim().is_empty() && page[1].starts_with("a ") && page[2].starts_with("xx"));
    kcheck!(page[3].trim().is_empty());
    let page = fit("1\n2\n3\n4\n5", 4);
    kcheck!(page.len() == 4 && page[2].starts_with('3') && page[3].contains("log"));
    kcheck!(fit("1\n2\n3\n4", 4)[3].starts_with('4'));
}
