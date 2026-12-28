// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// shell.rs — the prompt, and the commands behind it. Part of the kernel until there
// is a user space to move it to.

use alloc::format;
use alloc::string::String;

use crate::arch;
use crate::console::{self, Color, kprint};
use crate::input::{self, Line};
use crate::ktest::kcheck;
use crate::{ui, version};

struct Command {
    /// The first is the one to remember, the others are shorter.
    names: &'static [&'static str],
    help: &'static str,
    run: fn(&str),
}

const fn command(names: &'static [&'static str], help: &'static str, run: fn(&str)) -> Command {
    Command { names, help, run }
}

const COMMANDS: &[Command] = &[
    command(&["help"], "this list", help),
    command(&["clear", "cls"], "clears the screen", |_| ui::shell_page()),
    command(&["version"], "version and licence", |_| {
        kprint!("\n");
        version::print();
        kprint!("\n");
    }),
    command(&["mem"], "memory, in use and free", |_| block("Memory", &ui::memory())),
    command(&["tasks"], "what is running", |_| block("Tasks", &ui::tasks())),
    command(&["uptime"], "time since the boot", |_| block("Time", &ui::uptime())),
    command(&["log"], "what the boot said, self tests included", log),
    command(&["keymap"], "keyboard layout: keymap it, keymap us", keymap),
    command(&["reboot", "rebt"], "starts again", |_| {
        kprint!("wheels up...\n");
        arch::reboot();
        kprint!("this machine does not say how to reboot it\n");
    }),
    command(&["shutdown", "shtdwn"], "turns the machine off", |_| {
        kprint!("7-Adam-15, end of watch.\n");
        arch::power_off();
        kprint!("This machine does not say how to turn it off: do it by hand, it is safe.\n");
        arch::irq_disable();
        loop {
            arch::halt();
        }
    }),
];

/// A title, what there is to say, and air around it.
fn block(title: &str, text: &str) {
    console::section(title);
    kprint!("{text}\n");
}

/// The command a line asks for, and the rest of the line.
fn parse(line: &str) -> (Option<&'static Command>, &str, &str) {
    let line = line.trim();
    let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
    (COMMANDS.iter().find(|c| c.names.contains(&name)), name, rest.trim())
}

fn help(_: &str) {
    let line = |c: &Command| format!("  {:<20}{}\n", c.names.join(", "), c.help);
    block("Commands", &COMMANDS.iter().map(line).collect::<String>());
    kprint!("Tab goes through the pages: boot, self tests, system.\n\n");
}

/// A screen at a time.
fn log(_: &str) {
    const ROWS: usize = 19; // under the table, with the question
    let text = console::log(console::LOG) + &console::log(console::DETAILS);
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
    ui::shell_page();
    kprint!("7-Adam-15, show this kernel on duty. Type help, or press Tab.\n");
    if console::had_errors() {
        console::colored(Color::LightRed, format_args!("Something went wrong at boot: see the pages.\n"));
    }
    kprint!("\n");

    let mut line = Line::new();
    loop {
        console::colored(Color::LightCyan, format_args!("> "));
        loop {
            let key = match input::wait() {
                '\t' => ui::pages(),
                other => Some(other),
            };
            if key.is_some_and(|c| line.echo(c)) {
                break;
            }
        }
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
        command.map(|c| (c.names[0], rest))
    };
    kcheck!(found("help") == Some(("help", "")));
    kcheck!(found("  keymap   it ") == Some(("keymap", "it")));
    kcheck!(found("").is_none() && found("   ").is_none());
    kcheck!(found("helpx").is_none() && found("hel").is_none() && found("HELP").is_none());
    kcheck!(found("cls") == Some(("clear", "")) && found("rebt") == Some(("reboot", "")));
    kcheck!(found("shtdwn") == Some(("shutdown", "")) && found("halt").is_none());
    // A name means one thing.
    let names = || COMMANDS.iter().flat_map(|c| c.names);
    kcheck!(names().all(|n| names().filter(|m| *m == n).count() == 1));
}
