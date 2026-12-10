//! Minimal stderr logging with counted verbosity.

use std::sync::atomic::{AtomicU8, Ordering};

static LEVEL: AtomicU8 = AtomicU8::new(0);

pub fn set(level: u8) {
    LEVEL.store(level, Ordering::Relaxed);
}

pub fn level() -> u8 {
    LEVEL.load(Ordering::Relaxed)
}

/// Top-level progress, shown from `-v` upwards.
pub fn step(message: &str) {
    if level() >= 1 {
        eprintln!("talkmaster: {message}");
    }
}

/// Per-unit and per-clip detail, shown from `-vv` upwards.
pub fn detail(message: &str) {
    if level() >= 2 {
        eprintln!("  {message}");
    }
}

/// Commands and low-level decisions, shown from `-vvv` upwards.
pub fn trace(message: &str) {
    if level() >= 3 {
        eprintln!("    {message}");
    }
}
