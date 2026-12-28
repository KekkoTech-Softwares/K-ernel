// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
//
// task.rs — several things at once: kernel tasks, and who runs next.
//
// Round robin: whoever is ready waits in a queue, and the timer takes the CPU away
// from the one running at every tick, asked or not. All tasks share the kernel's
// memory and its fate: a panic in one stops the machine.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch;
use crate::lock::Lock;
use crate::mm::{paging, pmm};

/// Where task stacks are mapped, one slot each. The stack is the lower half of its
/// slot and nothing is mapped in the upper half, so running past the end of one is
/// a fault. ARM's vectors.s relies on it too: bit 15 of the stack pointer is 0
/// inside, and 1 right below.
const STACKS: u64 = 0xFFFF_C000_0000_0000;
const SLOT: u64 = 64 * 1024;
const STACK_SIZE: u64 = 32 * 1024;
const MAX_STACKS: u64 = 1 << 20;

fn stack(slot: u64) -> Range<u64> {
    // One slot further up: below the first stack there must be a hole as well.
    let start = STACKS + (slot + 1) * SLOT;
    start..start + STACK_SIZE
}

/// Is this address in one of the holes between two stacks?
pub fn is_stack_guard(at: u64) -> bool {
    (STACKS..STACKS + MAX_STACKS * SLOT).contains(&at) && at % SLOT >= STACK_SIZE
}

type Entry = Box<dyn FnOnce() + Send>;

struct Task {
    id: u64,
    name: &'static str,
    /// The stack pointer, while the task is not running. Shared, because
    /// arch::switch() writes it after the task has gone back to its queue.
    sp: Arc<AtomicU64>,
    /// Where interrupts from ring 3 will start pushing.
    stack_top: u64,
    /// None for the one that was there before all the others.
    slot: Option<u64>,
    /// Until it starts.
    entry: Option<Entry>,
    /// Runs when nobody else wants to, and never waits in the queue.
    idle: bool,
}

/// What happens to the task that leaves the CPU.
#[derive(Clone, Copy)]
enum Fate {
    Ready,
    /// Not before this tick.
    Sleep(u64),
    Dead,
}

struct Scheduler {
    current: Task,
    /// None while it is running.
    idle: Option<Task>,
    ready: VecDeque<Task>,
    // ponytail: every tick looks at all of them. Keep them in order of time when
    // there are hundreds.
    sleeping: Vec<(u64, Task)>,
    /// Stacks of dead tasks. They stay mapped, for the next ones.
    free_slots: Vec<u64>,
    /// Tasks ever made.
    ids: u64,
    /// Stacks ever made.
    slots: u64,
}

/// None until init().
static SCHEDULER: Lock<Option<Scheduler>> = Lock::new(None);

/// What arch::switch() needs, all of it copied out of the scheduler.
struct Switch {
    save: Arc<AtomicU64>,
    load: u64,
    stack_top: u64,
}

impl Scheduler {
    /// Room for every task in every list, made while there is time: moving one from
    /// list to list happens in an interrupt, and must not need memory.
    fn make_room(&mut self) {
        let all = self.slots as usize + 2;
        self.ready.reserve(all - self.ready.len());
        self.sleeping.reserve(all - self.sleeping.len());
        self.free_slots.reserve(all - self.free_slots.len());
    }

    fn new_slot(&mut self) -> u64 {
        if let Some(slot) = self.free_slots.pop() {
            return slot;
        }
        assert!(self.slots + 1 < MAX_STACKS, "task: too many");
        let slot = self.slots;
        self.slots += 1;
        for page in stack(slot).step_by(pmm::FRAME_SIZE as usize) {
            let frame = pmm::alloc_contig(1, 1).expect("task: no memory for a stack");
            paging::map_data(page, frame);
        }
        slot
    }

    fn create(&mut self, name: &'static str, entry: Entry, idle: bool) -> Task {
        let slot = self.new_slot();
        self.make_room();
        let stack_top = stack(slot).end;
        // SAFETY: a stack of STACK_SIZE bytes that no task is using.
        let sp = unsafe { arch::prepare_stack(stack_top, start) };
        self.ids += 1;
        Task {
            id: self.ids - 1,
            name,
            sp: Arc::new(AtomicU64::new(sp)),
            stack_top,
            slot: Some(slot),
            entry: Some(entry),
            idle,
        }
    }

    fn wake(&mut self, now: u64) {
        let mut i = 0;
        while i < self.sleeping.len() {
            if self.sleeping[i].0 <= now {
                let (_, task) = self.sleeping.swap_remove(i);
                self.ready.push_back(task);
            } else {
                i += 1;
            }
        }
    }

    /// Puts the next task in `current`. None if the one there may as well go on.
    fn next(&mut self, fate: Fate) -> Option<Switch> {
        let next = match (self.ready.pop_front(), fate) {
            (Some(task), _) => task,
            (None, Fate::Ready) => return None,
            // The idle task is always Ready, so it is not the one leaving.
            (None, _) => self.idle.take().expect("task: the idle task is not there"),
        };
        let switch = |save, next: &Task| Switch {
            save,
            load: next.sp.load(Ordering::Relaxed),
            stack_top: next.stack_top,
        };
        let result = switch(self.current.sp.clone(), &next);
        let previous = core::mem::replace(&mut self.current, next);
        match fate {
            _ if previous.idle => self.idle = Some(previous),
            Fate::Ready => self.ready.push_back(previous),
            Fate::Sleep(until) => self.sleeping.push((until, previous)),
            // We are still running on that stack, but nobody can take it before we
            // are off it: that would need this CPU.
            Fate::Dead => self.free_slots.extend(previous.slot),
        }
        Some(result)
    }
}

/// Leaves the CPU to somebody else. Returns when it is our turn again.
fn switch(fate: Fate) {
    let irq = arch::irq_save();
    let next = SCHEDULER.with(|s| s.as_mut().and_then(|s| s.next(fate)));
    if let Some(Switch { save, load, stack_top }) = next {
        // A dead task never comes back to drop this, so it must own nothing: the
        // other owner is gone too, and what is left is the count to give back.
        let at = save.as_ptr();
        if matches!(fate, Fate::Dead) {
            static NOWHERE: AtomicU64 = AtomicU64::new(0);
            drop(save);
            // SAFETY: as below; what is saved is never loaded.
            unsafe { arch::switch(NOWHERE.as_ptr(), load, stack_top) };
            unreachable!("a dead task came back");
        }
        // SAFETY: interrupts are off and stay off until the other task turns them
        // on again. `load` was saved by this same function, or made by
        // prepare_stack(); `at` is alive as long as `save`, on this stack.
        unsafe { arch::switch(at, load, stack_top) };
    }
    arch::irq_restore(irq);
}

/// The first thing a new task runs, with interrupts off.
extern "C" fn start() -> ! {
    let entry = SCHEDULER.with(|s| s.as_mut().and_then(|s| s.current.entry.take()));
    arch::irq_enable();
    entry.expect("task: started twice")();
    switch(Fate::Dead);
    unreachable!("a dead task came back");
}

/// Makes a task of the code that is running, and one for when there is nothing to
/// do. Once, at boot, before interrupts are on.
pub fn init() {
    SCHEDULER.with(|s| {
        assert!(s.is_none(), "task: init() twice");
        let scheduler = s.insert(Scheduler {
            current: Task {
                id: 0,
                name: "shell",
                sp: Arc::new(AtomicU64::new(0)),
                stack_top: arch::boot_stack_top(),
                slot: None,
                entry: None,
                idle: false,
            },
            idle: None,
            ready: VecDeque::new(),
            sleeping: Vec::new(),
            free_slots: Vec::new(),
            ids: 1,
            slots: 0,
        });
        let idle = scheduler.create(
            "idle",
            Box::new(|| {
                loop {
                    arch::halt();
                }
            }),
            true,
        );
        scheduler.idle = Some(idle);
    });
}

/// Starts a task. It ends when `f` returns.
// ponytail: no memory is a panic. An error to return, before anything from outside
// the kernel can ask for a task.
pub fn spawn(name: &'static str, f: impl FnOnce() + Send + 'static) {
    let entry = Box::new(f);
    SCHEDULER.with(|s| {
        let s = s.as_mut().expect("task: spawn() before init()");
        let task = s.create(name, entry, false);
        s.ready.push_back(task);
    });
}

/// Sleeps for at least `ticks` whole ticks. Not in an interrupt handler.
pub fn sleep(ticks: u64) {
    assert!(arch::irq_enabled(), "task: sleeping with interrupts off");
    // The tick in progress does not count: it may be about to end.
    switch(Fate::Sleep(arch::timer_ticks() + ticks + 1));
}

/// For the timer's interrupt, once the interrupt controller is done with it: we may
/// be gone for a while.
pub fn tick() {
    SCHEDULER.with(|s| {
        if let Some(s) = s {
            s.wake(arch::timer_ticks());
        }
    });
    switch(Fate::Ready);
}

/// Stacks that were made, and how many of them wait for a new task.
pub fn stacks() -> (u64, usize) {
    SCHEDULER.with(|s| s.as_ref().map_or((0, 0), |s| (s.slots, s.free_slots.len())))
}

/// Every task: number, name, and what it is doing.
pub fn list() -> Vec<(u64, &'static str, &'static str)> {
    let mut all = SCHEDULER.with(|s| {
        let mut all = Vec::new();
        if let Some(s) = s {
            let mut add = |t: &Task, state| all.push((t.id, t.name, state));
            add(&s.current, "running");
            s.idle.iter().for_each(|t| add(t, "waiting for the others to rest"));
            s.ready.iter().for_each(|t| add(t, "ready"));
            s.sleeping.iter().for_each(|(_, t)| add(t, "sleeping"));
        }
        all
    });
    all.sort_unstable();
    all
}
