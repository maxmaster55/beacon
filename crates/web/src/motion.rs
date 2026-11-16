//! Motion: weave-motion springs whose values are Leptos signals, and one
//! `requestAnimationFrame` loop that runs only while something moves.
//!
//! Because these are springs and not timelines, a new target mid-flight
//! keeps the current position and velocity. Besides springs, the loop runs
//! "tickers": things that draw every frame while they are on screen, such
//! as the live mascot and the history chart.
//!
//! Lists whose rows appear, move and leave are in [`list`].

use std::cell::{Cell, RefCell};

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use weave_web::Motion;

mod list;

pub use list::{FlipGroup, Presence};

struct Track {
    value: RwSignal<f64>,
    /// Moving, or settled since the last frame and owed one final write.
    live: bool,
}

struct Delayed {
    at: f64,
    id: u32,
    target: f64,
}

/// Something drawn every frame; it returns whether it wants another.
type Ticker = Box<dyn FnMut(f64) -> bool>;

struct Animator {
    motion: Motion,
    tracks: Vec<Option<Track>>,
    delayed: Vec<Delayed>,
    /// Seconds of animation time. Only advances while the loop runs.
    clock: f64,
    tickers: Vec<(u32, Ticker)>,
    next_ticker: u32,
    /// Removed while their list was out running a frame: dropped after it.
    removed: Vec<u32>,
}

thread_local! {
    static ANIM: RefCell<Animator> = RefCell::new(Animator {
        motion: Motion::new_expressive(reduced_motion()),
        tracks: Vec::new(),
        delayed: Vec::new(),
        clock: 0.0,
        tickers: Vec::new(),
        next_ticker: 0,
        removed: Vec::new(),
    });
    static FRAME: RefCell<Option<Closure<dyn FnMut(f64)>>> = const { RefCell::new(None) };
    static SCHEDULED: Cell<bool> = const { Cell::new(false) };
    static LAST_FRAME: Cell<f64> = const { Cell::new(0.0) };
}

/// Whether the person asked the system for less movement.
pub fn reduced_motion() -> bool {
    window()
        .match_media("(prefers-reduced-motion: reduce)")
        .ok()
        .flatten()
        .is_some_and(|query| query.matches())
}

/// Makes sure a frame is scheduled.
pub fn kick() {
    if SCHEDULED.replace(true) {
        return;
    }
    FRAME.with(|frame| {
        let mut frame = frame.borrow_mut();
        let callback = frame.get_or_insert_with(|| Closure::new(on_frame));
        if window()
            .request_animation_frame(callback.as_ref().unchecked_ref())
            .is_err()
        {
            SCHEDULED.set(false);
        }
    });
}

fn on_frame(now: f64) {
    SCHEDULED.set(false);
    let last = LAST_FRAME.replace(now);
    // The first frame after a pause has no previous timestamp to measure from.
    let dt = if last == 0.0 {
        1.0 / 60.0
    } else {
        ((now - last) / 1000.0).clamp(0.0, 0.1)
    };
    if tick(dt) {
        kick();
    } else {
        LAST_FRAME.set(0.0);
    }
}

/// One frame. Values are written to their signals after the animator is
/// released, so whatever reacts to them may start springs of its own.
fn tick(dt: f64) -> bool {
    let (writes, springs_moving) = ANIM.with(|anim| {
        let mut anim = anim.borrow_mut();
        anim.clock += dt;
        let clock = anim.clock;
        let mut due = Vec::new();
        anim.delayed.retain(|d| {
            if d.at <= clock {
                due.push((d.id, d.target));
                false
            } else {
                true
            }
        });
        for (id, target) in due {
            anim.motion.set_target(id, target);
            if let Some(Some(track)) = anim.tracks.get_mut(id as usize) {
                track.live = true;
            }
        }
        let active = anim.motion.advance(dt);
        let Animator { motion, tracks, .. } = &mut *anim;
        let mut writes = Vec::new();
        for (slot, track) in tracks.iter_mut().enumerate() {
            let Some(track) = track else { continue };
            if !track.live {
                continue;
            }
            let id = slot as u32;
            writes.push((track.value, motion.value(id)));
            if !motion.is_active(id) {
                track.live = false;
            }
        }
        (writes, active || !anim.delayed.is_empty())
    });
    for (signal, value) in writes {
        signal.try_set(value);
    }
    // Tickers run outside the borrow too: one may add or remove another.
    let mut tickers = ANIM.with(|anim| std::mem::take(&mut anim.borrow_mut().tickers));
    let mut drawing = false;
    for (id, ticker) in tickers.iter_mut() {
        // One may have removed another earlier in this frame.
        if ANIM.with(|anim| anim.borrow().removed.contains(id)) {
            continue;
        }
        drawing |= ticker(dt);
    }
    ANIM.with(|anim| {
        let mut anim = anim.borrow_mut();
        // Keep any added during this frame, after the ones that ran, and
        // drop any removed during it.
        let added = std::mem::take(&mut anim.tickers);
        tickers.extend(added);
        let removed = std::mem::take(&mut anim.removed);
        tickers.retain(|(id, _)| !removed.contains(id));
        anim.tickers = tickers;
    });
    springs_moving || drawing
}

/// Adds something to draw every frame until [`remove_ticker`].
pub fn add_ticker(ticker: impl FnMut(f64) -> bool + 'static) -> u32 {
    let id = ANIM.with(|anim| {
        let mut anim = anim.borrow_mut();
        anim.next_ticker += 1;
        let id = anim.next_ticker;
        anim.tickers.push((id, Box::new(ticker)));
        id
    });
    kick();
    id
}

pub fn remove_ticker(id: u32) {
    ANIM.with(|anim| {
        let mut anim = anim.borrow_mut();
        anim.tickers.retain(|(other, _)| *other != id);
        // In case its list is out running a frame right now.
        anim.removed.push(id);
    });
}

/// A spring whose value is a signal. `Copy`, so it can go into closures.
#[derive(Clone, Copy)]
pub struct Spring {
    id: u32,
    value: RwSignal<f64>,
}

impl Spring {
    /// A spring resting at `value`. `preset` is a weave token name: "fast",
    /// "default", "expressive" or "gentle". It is released when the
    /// component that made it goes away.
    pub fn new(value: f64, preset: &str) -> Spring {
        let signal = RwSignal::new(value);
        let id = ANIM.with(|anim| {
            let mut anim = anim.borrow_mut();
            let id = anim.motion.spring(value, preset);
            let slot = id as usize;
            if anim.tracks.len() <= slot {
                anim.tracks.resize_with(slot + 1, || None);
            }
            anim.tracks[slot] = Some(Track {
                value: signal,
                live: false,
            });
            id
        });
        on_cleanup(move || release(id));
        Spring { id, value: signal }
    }

    /// A spring that follows `target` whenever it changes.
    pub fn follow(initial: f64, preset: &str, target: impl Fn() -> f64 + 'static) -> Spring {
        let spring = Spring::new(initial, preset);
        Effect::new(move |_| spring.to(target()));
        spring
    }

    pub fn get(self) -> f64 {
        self.value.get()
    }

    pub fn signal(self) -> Signal<f64> {
        self.value.into()
    }

    /// Where it is heading.
    pub fn target(self) -> f64 {
        ANIM.with(|anim| anim.borrow().motion.target(self.id))
    }

    pub fn to(self, target: f64) {
        let moved = ANIM.with(|anim| {
            let mut anim = anim.borrow_mut();
            if (anim.motion.target(self.id) - target).abs() < 1e-9 {
                return false;
            }
            anim.motion.set_target(self.id, target);
            if let Some(Some(track)) = anim.tracks.get_mut(self.id as usize) {
                track.live = true;
            }
            true
        });
        if moved {
            kick();
        }
    }

    /// Heads for `target` after `delay` seconds.
    pub fn to_after(self, target: f64, delay: f64) {
        if delay <= 0.0 {
            return self.to(target);
        }
        ANIM.with(|anim| {
            let mut anim = anim.borrow_mut();
            let at = anim.clock + delay;
            anim.delayed.push(Delayed {
                at,
                id: self.id,
                target,
            });
        });
        kick();
    }
}

fn release(id: u32) {
    ANIM.with(|anim| {
        if let Ok(mut anim) = anim.try_borrow_mut() {
            anim.motion.release(id);
            if let Some(slot) = anim.tracks.get_mut(id as usize) {
                *slot = None;
            }
            anim.delayed.retain(|d| d.id != id);
        }
    });
}
