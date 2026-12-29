// SPDX-License-Identifier: GPL-2.0-only
// Copyright (c) 2026 KekkoTech Softwares
//
// lock.rs — data that more than one piece of code may want at once.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::{arch, task};

/// Interrupts stay off while it is held, so a handler may take it too: it can
/// never find it busy. On one CPU, finding it busy means the holder called itself:
/// waiting would never end, so it panics.
// ponytail: waits instead of panicking when there is a second CPU.
pub struct Lock<T> {
    busy: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: with() lets in one user at a time, whoever it is.
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(value: T) -> Self {
        Lock { busy: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let irq = arch::irq_save();
        assert!(!self.busy.swap(true, Ordering::Acquire), "lock: taken again by its holder");
        // SAFETY: busy was clear and is now set, so this is the only reference.
        let result = f(unsafe { &mut *self.value.get() });
        self.busy.store(false, Ordering::Release);
        arch::irq_restore(irq);
        result
    }
}

/// Data that is used for a long time, by who waits for a device: the others sleep until
/// it is their turn, and interrupts stay on. Not in an interrupt handler.
pub struct Turns<T>(Lock<Option<T>>);

impl<T> Turns<T> {
    pub const fn new(value: T) -> Self {
        Turns(Lock::new(Some(value)))
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut value = loop {
            match self.0.with(|v| v.take()) {
                Some(value) => break value,
                None => task::sleep(1),
            }
        };
        let result = f(&mut value);
        self.0.with(|v| *v = Some(value));
        result
    }
}
