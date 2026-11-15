//! Material Mascot on a canvas.
//!
//! The character, its states and its animation are the `mascot-core` crate
//! (github.com/maxmaster55/material-mascot): a pure function from state and
//! time to pixels. This module gives it a canvas, the page's colours and a
//! clock, and adds "show this for a moment, then settle".

use std::cell::{Cell, RefCell};

use leptos::html;
use leptos::prelude::*;
use mascot_core::{Palette, Rgb, Style};
use wasm_bindgen::{Clamped, JsCast};
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

pub use mascot_core::State as Mood;

use crate::motion;
use crate::store::store;

/// Frames painted per second. The mascot moves slowly; this is plenty.
const FPS: f64 = 30.0;
/// The largest canvas side, in device pixels.
const MAX_SIDE: u32 = 440;
/// The smallest side a still mascot is painted at, in device pixels.
const STILL_SIDE: u32 = 76;

/// A CSS colour such as `#6a3fc4`, as the renderer's colour.
fn parse_hex(text: &str) -> Option<Rgb> {
    let hex = text.trim().strip_prefix('#')?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some(Rgb::hex(value)),
        // `#abc` is `#aabbcc`.
        3 => {
            let wide = |n: u32| (n & 0xf) * 0x11;
            Some(Rgb(
                wide(value >> 8) as u8,
                wide(value >> 4) as u8,
                wide(value) as u8,
            ))
        }
        _ => None,
    }
}

/// One of the page's colours, by its CSS variable.
fn page_colour(name: &str, fallback: u32) -> Rgb {
    document()
        .document_element()
        .and_then(|root| window().get_computed_style(&root).ok().flatten())
        .and_then(|style| style.get_property_value(name).ok())
        .and_then(|value| parse_hex(&value))
        .unwrap_or(Rgb::hex(fallback))
}

/// The mascot in the page's colours: the body takes the primary colour and
/// the eyes the colour meant for text on it, so they read in every theme.
fn style(still: bool) -> Style {
    Style {
        palette: Palette::from_body(page_colour("--p", 0x6a3fc4), page_colour("--onp", 0xffffff)),
        life: !still,
        ..Style::DEFAULT
    }
}

fn paint(
    canvas: &HtmlCanvasElement,
    mascot: &mascot_core::Mascot,
    now_ms: u64,
    style: &Style,
    buf: &mut Vec<u8>,
) {
    let side = canvas.width();
    buf.clear();
    buf.resize((side * side * 4) as usize, 0);
    mascot.render_rgba8888(now_ms, side, style, buf);
    let context = canvas
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|context| context.dyn_into::<CanvasRenderingContext2d>().ok());
    let image = ImageData::new_with_u8_clamped_array_and_sh(Clamped(buf), side, side);
    if let (Some(context), Ok(image)) = (context, image) {
        let _ = context.put_image_data(&image, 0.0, 0.0);
    }
}

/// The canvas side, in device pixels, that fills `canvas` on screen.
fn device_side(canvas: &HtmlCanvasElement, min: u32, max: u32) -> u32 {
    let ratio = window().device_pixel_ratio().clamp(1.0, 3.0);
    let rect = canvas.get_bounding_client_rect();
    let css = rect.width().max(rect.height());
    if css > 0.0 {
        ((css * ratio).round() as u32).clamp(min, max)
    } else {
        min
    }
}

// ---- The live mascot ------------------------------------------------------

struct Live {
    core: mascot_core::Mascot,
    canvas: HtmlCanvasElement,
    buf: Vec<u8>,
    style: Style,
    still: bool,
    clock_ms: f64,
    painted_ms: f64,
    /// When the page's colour was last read; themes can change under us.
    styled_ms: f64,
    /// Where to go once a passing state (a pop, a smile) has been shown.
    after: Option<(f64, Mood)>,
}

thread_local! {
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
    /// The mood to rest in, kept while no mascot is on screen.
    static RESTING: Cell<Mood> = const { Cell::new(Mood::Sleepy) };
}

impl Live {
    fn enter(&mut self, mood: Mood) {
        self.core.set_state(mood, self.clock_ms as u64);
        motion::kick();
    }

    fn tick(&mut self, dt: f64) {
        self.clock_ms += dt * 1000.0;
        if let Some((at, then)) = self.after {
            if self.clock_ms >= at {
                self.after = None;
                self.enter(then);
            }
        }
        if self.clock_ms - self.painted_ms >= 1000.0 / FPS {
            self.draw();
        }
    }

    fn draw(&mut self) {
        if self.clock_ms - self.styled_ms >= 500.0 || self.painted_ms == f64::MIN {
            self.styled_ms = self.clock_ms;
            self.style = style(self.still);
        }
        // Follow the size the page gives it, at the screen's sharpness.
        let side = device_side(&self.canvas, 96, MAX_SIDE);
        if self.canvas.width() != side {
            self.canvas.set_width(side);
            self.canvas.set_height(side);
        }
        self.painted_ms = self.clock_ms;
        paint(
            &self.canvas,
            &self.core,
            self.clock_ms as u64,
            &self.style,
            &mut self.buf,
        );
    }
}

fn with_live(f: impl FnOnce(&mut Live)) {
    LIVE.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            if let Some(live) = slot.as_mut() {
                f(live);
            }
        }
    });
}

/// Morphs to `mood` and stays there.
pub fn set(mood: Mood) {
    with_live(|live| {
        live.after = None;
        live.enter(mood);
    });
}

/// Shows `mood` for `seconds`, then settles into `then`.
pub fn flash(mood: Mood, seconds: f64, then: Mood) {
    RESTING.set(then);
    with_live(|live| {
        live.after = Some((live.clock_ms + seconds * 1000.0, then));
        live.enter(mood);
    });
}

/// Changes what a passing mood settles into, or the mood itself.
pub fn rest(mood: Mood) {
    RESTING.set(mood);
    with_live(|live| match &mut live.after {
        Some((_, then)) => *then = mood,
        None if live.core.state() != mood => live.enter(mood),
        None => {}
    });
}

pub fn state() -> Option<Mood> {
    LIVE.with(|slot| slot.borrow().as_ref().map(|live| live.core.state()))
}

/// The mascot on the overview: it breathes, drifts and blinks, and shows
/// how the router is doing. Poke it and it smiles.
#[component]
pub fn LiveMascot() -> impl IntoView {
    let canvas = NodeRef::<html::Canvas>::new();
    let ticker = StoredValue::new(None::<u32>);
    canvas.on_load(move |canvas: HtmlCanvasElement| {
        let still = motion::reduced_motion();
        let mut live = Live {
            core: mascot_core::Mascot::new(RESTING.get()),
            canvas,
            buf: Vec::new(),
            style: style(still),
            still,
            clock_ms: 0.0,
            painted_ms: f64::MIN,
            styled_ms: 0.0,
            after: None,
        };
        live.draw();
        LIVE.with(|slot| *slot.borrow_mut() = Some(live));
        let id = motion::add_ticker(|dt| {
            with_live(|live| live.tick(dt));
            true
        });
        ticker.set_value(Some(id));
    });
    on_cleanup(move || {
        if let Some(Some(id)) = ticker.try_get_value() {
            motion::remove_ticker(id);
        }
        LIVE.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                *slot = None;
            }
        });
    });
    let poke = move |_| {
        let rest = store().mood();
        flash(Mood::Happy, 1.6, rest);
    };
    view! {
        <button class="mascot" id="mascot" type="button" aria-label="Poke the mascot" on:click=poke>
            <canvas node_ref=canvas width="96" height="96" aria-hidden="true"></canvas>
        </button>
    }
}

/// While the pointer is over the hero card, the mascot pays attention.
pub fn listen(on: bool) {
    match (on, state()) {
        (true, Some(Mood::Idle)) => set(Mood::Listening),
        (false, Some(Mood::Listening)) => set(store().mood()),
        _ => {}
    }
}

// ---- Still mascots ----------------------------------------------------------

/// A mascot that holds one pose, for rows that show the state that fits
/// them. Painted at its displayed size, and again when the theme changes.
#[component]
pub fn MascotStill(mood: Mood) -> impl IntoView {
    let canvas = NodeRef::<html::Canvas>::new();
    let theme = store().theme;
    Effect::new(move |_| {
        theme.track();
        let Some(canvas) = canvas.get() else { return };
        // After the theme's colours and the row's layout are in place.
        request_animation_frame(move || {
            let side = device_side(&canvas, STILL_SIDE, 512);
            if canvas.width() != side {
                canvas.set_width(side);
                canvas.set_height(side);
            }
            // A moment into the state, where its pose has settled.
            paint(
                &canvas,
                &mascot_core::Mascot::new(mood),
                1200,
                &style(true),
                &mut Vec::new(),
            );
            let _ = canvas.set_attribute("data-painted", "");
        });
    });
    view! {
        <canvas
            node_ref=canvas
            class="mascot-still"
            data-mascot=mood.name()
            width=STILL_SIDE
            height=STILL_SIDE
            aria-hidden="true"
        ></canvas>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_colours_are_read() {
        assert_eq!(parse_hex(" #6a3fc4 "), Some(Rgb(0x6a, 0x3f, 0xc4)));
        assert_eq!(parse_hex("#abc"), Some(Rgb(0xaa, 0xbb, 0xcc)));
        assert_eq!(parse_hex("rgb(1, 2, 3)"), None);
    }
}
