// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// shell.rs — the prompt, and the commands behind it. Part of the kernel until there
// is a user space to move it to.

use crate::arch;
use crate::console::{self, kprint};
use crate::input::{self, Line};
use crate::ktest::kcheck;
use crate::mm::pmm;
use crate::{TIMER_HZ, task, version};

struct Command {
    name: &'static str,
    help: &'static str,
    run: fn(&str),
}

const fn command(name: &'static str, help: &'static str, run: fn(&str)) -> Command {
    Command { name, help, run }
}

const COMMANDS: &[Command] = &[
    command("help", "this list", help),
    command("clear", "clears the screen", |_| console::clear()),
    command("cls", "same as clear", |_| console::clear()),
    command("version", "version and licence", |_| version::print()),
    command("mem", "free memory", |_| kprint!("{} KiB free\n", pmm::free_kib())),
    command("tasks", "what is running", tasks),
    command("uptime", "time since the boot", |_| {
        let (days, h, m, s) = clock(arch::timer_ticks() / TIMER_HZ as u64);
        kprint!("{days} days, {h:02}:{m:02}:{s:02}\n");
    }),
    command("log", "what the boot said, details included", log),
    command("keymap", "keyboard layout, to see it or to change it", keymap),
    command("reboot", "starts again", |_| {
        kprint!("wheels up...\n");
        arch::reboot();
        kprint!("this machine does not say how to reboot it\n");
    }),
    command("halt", "stops the kernel", |_| {
        kprint!("Stopped. It is safe to turn the machine off.\n");
        arch::irq_disable();
        loop {
            arch::halt();
        }
    }),
];

/// The command a line asks for, and the rest of the line.
fn parse(line: &str) -> (Option<&'static Command>, &str, &str) {
    let line = line.trim();
    let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
    (COMMANDS.iter().find(|c| c.name == name), name, rest.trim())
}

/// Days, hours, minutes and seconds.
fn clock(seconds: u64) -> (u64, u64, u64, u64) {
    (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
}

fn help(_: &str) {
    for c in COMMANDS {
        kprint!("  {:<12}{}\n", c.name, c.help);
    }
}

fn tasks(_: &str) {
    for (id, name, state) in task::list() {
        kprint!("  {id:<6}{name:<12}{state}\n");
    }
}

/// A screen at a time.
fn log(_: &str) {
    const ROWS: usize = 23;
    let text = console::log();
    let mut rows = 0;
    for line in text.lines() {
        let needed = line.chars().count() / 80 + 1; // a full row wraps, then ends
        if rows + needed > ROWS {
            kprint!("-- any key goes on, q stops --");
            let key = input::wait();
            kprint!("\r                              \r");
            if key == 'q' {
                return;
            }
            rows = 0;
        }
        rows += needed;
        kprint!("{line}\n");
    }
}

fn keymap(wanted: &str) {
    let Some(current) = arch::keymap() else {
        kprint!("no keyboard here: the terminal at the other end decides\n");
        return;
    };
    match arch::KEYMAPS.iter().position(|&k| k == wanted) {
        Some(i) => arch::set_keymap(i),
        None if wanted.is_empty() => {
            kprint!("{}, out of: {}\n", arch::KEYMAPS[current], arch::KEYMAPS.join(", "));
        }
        None => kprint!("{wanted}: no such layout, only {}\n", arch::KEYMAPS.join(", ")),
    }
}

pub fn run() -> ! {
    // The log is about the boot, and `log` must not add to it.
    console::set_channels(console::DEVICES);
    let mut line = Line::new();
    loop {
        kprint!("> ");
        while !line.echo(input::wait()) {}
        let text = line.take();
        match parse(&text) {
            (Some(command), _, rest) => (command.run)(rest),
            (None, "", _) => {}
            (None, name, _) => kprint!("{name}: no such command, try help\n"),
        }
    }
}

pub fn test() {
    let found = |line| {
        let (command, _, rest) = parse(line);
        command.map(|c| (c.name, rest))
    };
    kcheck!(found("help") == Some(("help", "")));
    kcheck!(found("  keymap   it ") == Some(("keymap", "it")));
    kcheck!(found("").is_none() && found("   ").is_none());
    kcheck!(found("helpx").is_none() && found("hel").is_none() && found("HELP").is_none());
    kcheck!(clock(93_784) == (1, 2, 3, 4));
    kcheck!(clock(86_399) == (0, 23, 59, 59));
}
