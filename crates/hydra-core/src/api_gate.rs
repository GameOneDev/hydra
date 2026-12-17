//! How many Hydra API requests are on the wire at once, and which go first.
//!
//! The API runs 3 requests per user per process and queues the rest (its
//! request-concurrency middleware); a burst of 15-19 (a game page, the
//! startup prefetch) mostly waits there, in arrival order. Here at most
//! [`MAX_IN_FLIGHT`] are sent at a time, what a screen is waiting on before
//! what was asked ahead of a visit:
//!
//! - [`Priority::Foreground`] (the default): the next free slot.
//! - [`Priority::Background`] (prefetches): at most [`MAX_BACKGROUND`] slots,
//!   and none while a foreground request waits.
//!
//! A request's priority is its thread's ([`with_priority`]); the token
//! refresh inside a request is not counted (its caller holds the slot).

use std::cell::Cell;
use std::sync::{Condvar, Mutex};

/// The API's own advice for one user across its processes.
pub const MAX_IN_FLIGHT: usize = 6;
pub const MAX_BACKGROUND: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Foreground,
    Background,
}

thread_local! {
    static PRIORITY: Cell<Priority> = const { Cell::new(Priority::Foreground) };
}

/// Runs `work` with this thread's requests at `priority`.
pub fn with_priority<R>(priority: Priority, work: impl FnOnce() -> R) -> R {
    let previous = PRIORITY.with(|p| p.replace(priority));
    let result = work();
    PRIORITY.with(|p| p.set(previous));
    result
}

pub fn priority() -> Priority {
    PRIORITY.with(Cell::get)
}

#[derive(Default)]
struct State {
    active: usize,
    background: usize,
    foreground_waiting: usize,
}

/// One host's slots.
struct Gate {
    state: Mutex<State>,
    freed: Condvar,
    max_in_flight: usize,
    max_background: usize,
}

impl Gate {
    const fn new(max_in_flight: usize, max_background: usize) -> Gate {
        Gate {
            state: Mutex::new(State {
                active: 0,
                background: 0,
                foreground_waiting: 0,
            }),
            freed: Condvar::new(),
            max_in_flight,
            max_background,
        }
    }

    fn acquire(&'static self) -> Slot {
        let priority = priority();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if priority == Priority::Foreground {
            state.foreground_waiting += 1;
        }
        loop {
            let free = match priority {
                Priority::Foreground => state.active < self.max_in_flight,
                Priority::Background => {
                    state.active < self.max_in_flight
                        && state.background < self.max_background
                        && state.foreground_waiting == 0
                }
            };
            if free {
                break;
            }
            state = self.freed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.active += 1;
        match priority {
            Priority::Foreground => state.foreground_waiting -= 1,
            Priority::Background => state.background += 1,
        }
        Slot(priority, self)
    }
}

static OFFICIAL: Gate = Gate::new(MAX_IN_FLIGHT, MAX_BACKGROUND);

/// Fork: requests routed to the self-hosted server have their own slots. The
/// limits above are official Hydra's advice for its API; a server that is
/// slow or down must not hold them while official requests wait.
pub const MAX_SERVER_IN_FLIGHT: usize = 4;
pub const MAX_SERVER_BACKGROUND: usize = 2;
static SERVER: Gate = Gate::new(MAX_SERVER_IN_FLIGHT, MAX_SERVER_BACKGROUND);

/// A slot, given back when dropped.
pub struct Slot(Priority, &'static Gate);

/// Waits for a slot at this thread's priority.
pub fn acquire() -> Slot {
    OFFICIAL.acquire()
}

/// Fork: waits for a slot on the host a request goes to (the self-hosted
/// server's own, or official Hydra's).
pub fn acquire_for(self_hosted: bool) -> Slot {
    if self_hosted {
        SERVER.acquire()
    } else {
        OFFICIAL.acquire()
    }
}

/// Fork: a foreground request to the self-hosted server would get a slot
/// now (a hint: another request may take it first). An optional lookup in
/// front of an answer official already gave skips a full gate instead of
/// waiting in it.
pub fn server_has_room() -> bool {
    let state = SERVER.state.lock().unwrap_or_else(|e| e.into_inner());
    state.active < SERVER.max_in_flight
}

impl Drop for Slot {
    fn drop(&mut self) {
        let gate = self.1;
        let mut state = gate.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        if self.0 == Priority::Background {
            state.background -= 1;
        }
        drop(state);
        gate.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_requests_dont_wait_for_official_slots() {
        // every official slot held: a server request still gets a slot
        let held: Vec<Slot> = (0..MAX_IN_FLIGHT).map(|_| acquire_for(false)).collect();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let slot = acquire_for(true);
            let _ = sender.send(());
            drop(slot);
        });
        let got = receiver.recv_timeout(std::time::Duration::from_secs(5));
        drop(held);
        assert!(
            got.is_ok(),
            "the server request waited for an official slot"
        );
    }
}
