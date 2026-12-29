// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// shell.rs — the prompt, and the commands behind it. Part of the kernel until there
// is a user space to move it to.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::arch;
use crate::console::{self, Color, kprint};
use crate::files::{self, Entry, Files};
use crate::input::{self, Line};
use crate::ktest::kcheck;
use crate::program::PROGRAMS;
use crate::task::{self, Outcome};
use crate::{keyboard, ui, version, volume};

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
        version::about();
        kprint!("\n");
    }),
    command(&["run"], "starts a program; without a name, lists them", run_program),
    command(&["mem"], "memory, in use and free", |_| block("Memory", &ui::memory())),
    command(&["disks"], "the disks there are", |_| block("Disks", &ui::disks())),
    command(&["dir", "ls"], "what is in a directory: dir D:\\", directory),
    command(&["type", "cat"], "shows a file: type D:\\readme.txt", show),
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
    kprint!("Tab goes through the pages: boot, self tests, system, settings.\n");
    kprint!("More about it: {}\n\n", version::HOME);
}

/// A screen at a time.
struct Pager {
    rows: usize,
}

impl Pager {
    /// False: enough.
    fn line(&mut self, line: &str) -> bool {
        const ROWS: usize = 19; // under the table, with the question
        let needed = line.chars().count() / 80 + 1; // a full row wraps, then ends
        if self.rows + needed > ROWS {
            kprint!("-- any key goes on, q stops --");
            let key = input::wait();
            kprint!("\r                              \r");
            if matches!(key, 'q' | '\x03') {
                return false;
            }
            self.rows = 0;
        }
        self.rows += needed;
        kprint!("{line}\n");
        true
    }
}

fn log(_: &str) {
    let text = console::log(console::LOG) + &console::log(console::DETAILS);
    let mut pager = Pager { rows: 0 };
    text.lines().all(|line| pager.line(line));
}

/// The drive a path starts with, and the rest.
fn split_path(path: &str) -> Option<(char, &str)> {
    let path = path.trim_matches('"');
    let letter = path.chars().next().filter(char::is_ascii_alphabetic)?;
    Some((letter, path[1..].strip_prefix(':')?))
}

/// Does something with what a path leads to, or says why not.
fn with_path(path: &str, act: fn(&dyn Files, &Entry, &mut Pager) -> Result<(), files::Error>) {
    let Some((letter, rest)) = split_path(path) else {
        let drives: Vec<_> = volume::list().iter().map(|d| format!("{}:", d.letter)).collect();
        return match drives.is_empty() {
            true => kprint!("there is no drive to read: see disks\n"),
            false => kprint!("which one? Start from a drive, as in {}\\. There are: {}\n", drives[0], drives.join(" ")),
        };
    };
    let Some(drive) = volume::find(letter) else {
        return kprint!("there is no drive {}:\n", letter.to_ascii_uppercase());
    };
    let files = &*drive.files;
    if let Err(why) = files.find(rest).and_then(|e| act(files, &e, &mut Pager { rows: 0 })) {
        kprint!("{path}: {why}\n");
    }
}

fn directory(path: &str) {
    with_path(path, |files, entry, pager| {
        let line = |e: &Entry| match e.is_directory {
            true => format!("  {:>12}  {}", "<DIR>", e.name),
            false => format!("  {:>12}  {}", e.size, e.name),
        };
        if !entry.is_directory {
            pager.line(&line(entry));
            return Ok(());
        }
        files.list(entry, &mut |e| pager.line(&line(&e)))
    });
}

/// A file as text.
fn show(path: &str) {
    with_path(path, |files, entry, pager| {
        // ponytail: a line longer than this is cut, maybe through a letter with an accent.
        const LONGEST: usize = 800;
        let mut rest = Vec::new();
        let mut print = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes).replace('\t', "    ");
            pager.line(&text.trim_end_matches('\r').chars().map(files::printable).collect::<String>())
        };
        let (mut wanted, mut cut) = (true, false);
        files.read(entry, &mut |piece| {
            for &byte in piece {
                if byte != b'\n' {
                    rest.push(byte);
                }
                if byte == b'\n' && cut && matches!(rest[..], [] | [b'\r']) {
                    cut = false; // it had just gone to a new line
                    rest.clear();
                } else if byte == b'\n' || rest.len() == LONGEST {
                    wanted = print(&rest);
                    cut = byte != b'\n';
                    rest.clear();
                }
                if !wanted {
                    return false;
                }
            }
            true
        })?;
        if wanted && !rest.is_empty() {
            print(&rest);
        }
        Ok(())
    });
}

fn run_program(name: &str) {
    let Some(&(name, file, argument)) = PROGRAMS.iter().find(|p| p.0 == name) else {
        let names: Vec<_> = PROGRAMS.iter().map(|p| p.0).collect();
        kprint!("run what? There are: {}\n", names.join(", "));
        return;
    };
    let program = match task::start_program(name, file, argument) {
        Ok(program) => program,
        Err(why) => return kprint!("{name}: cannot start: {why}\n"),
    };
    // It gets what is typed, all but Ctrl-C.
    let outcome = loop {
        if let Some(outcome) = program.outcome() {
            break outcome;
        }
        match input::wait_until(arch::timer_ticks() + 1) {
            Some('\x03') => program.stop(),
            Some(key) => program.press(key),
            None => {}
        }
    };
    match outcome {
        Outcome::Ended(0) => {}
        Outcome::Ended(code) => kprint!("{name}: ended with {code}\n"),
        Outcome::Stopped => kprint!("{name}: stopped\n"),
        Outcome::Fault { what, at, address } => {
            kprint!("{name}: stopped by the kernel: {what}, at {at:#x}");
            if let Some(address) = address {
                kprint!(", wanted {address:#x}");
            }
            kprint!("\n");
        }
    }
}

fn keymap(wanted: &str) {
    let Some(current) = keyboard::keymap() else {
        kprint!("no keyboard here: the terminal at the other end decides\n");
        return;
    };
    match keyboard::KEYMAPS.iter().position(|&k| k == wanted) {
        Some(i) => keyboard::set_keymap(i),
        None if wanted.is_empty() => {
            kprint!("{}, out of: {}\n", keyboard::KEYMAPS[current], keyboard::KEYMAPS.join(", "));
        }
        None => kprint!("{wanted}: no such layout, only {}\n", keyboard::KEYMAPS.join(", ")),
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
        console::colored(Color::LightCyan, format_args!("{} > ", version::NAME));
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
    kcheck!(split_path("d:\\a b\\c") == Some(('d', "\\a b\\c")) && split_path("\"D:/x\"") == Some(('D', "/x")));
    kcheck!(["", ":", "a", "è:", "\\a", "1:"].iter().all(|p| split_path(p).is_none()));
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
