//! Motion for keyed lists, in the manner of Android's RecyclerView. A row
//! belongs to one key for as long as that key is listed: it plays its
//! entrance once, springs to its new place when the order changes, and
//! fades out where it is when it is dropped.
//!
//! - [`FlipGroup`] moves the rows. Give each row an attribute holding its
//!   key and call [`FlipGroup::watch`] once; every later change to the
//!   order is animated, whatever caused it.
//! - [`Presence`] keeps a dropped row in the list until it has faded.
//!
//! The entrance and the fade themselves are CSS: `.item` and
//! `.item.leaving` in beacon.css.

use std::collections::HashMap;
use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use weaver_layout::{AnimatedLayout, Rect};

use super::{add_ticker, reduced_motion, remove_ticker};

#[wasm_bindgen]
extern "C" {
    /// An element, for `getAnimations`: web-sys only has it behind its
    /// unstable flag.
    type Animatable;

    #[wasm_bindgen(method, js_name = getAnimations)]
    fn animations(this: &Animatable, options: &JsValue) -> js_sys::Array;
}

/// Springs the keyed children of a container to their new places when
/// their order changes (FLIP: measure, reorder, then animate the difference).
#[derive(Copy, Clone)]
pub struct FlipGroup {
    container_id: &'static str,
    attr: &'static str,
    layout: StoredValue<AnimatedLayout<String>>,
    ticker: StoredValue<Option<u32>>,
}

impl FlipGroup {
    /// Movement smaller than this, in pixels, is not worth a `translate`.
    const EPSILON: f64 = 0.5;

    /// Animates the direct children of the element with id `container_id`
    /// that carry the attribute `attr`, whose value is the row's key.
    ///
    /// Call it from the component that renders the container. It watches
    /// the container itself, so rows move smoothly however their order came
    /// to change: a signal, a drag, a filter. There is nothing to call
    /// around each change.
    pub fn watch(container_id: &'static str, attr: &'static str) -> Self {
        let group = Self {
            container_id,
            attr,
            layout: StoredValue::new(AnimatedLayout::<String>::expressive()),
            ticker: StoredValue::new(None),
        };
        on_cleanup(move || {
            if let Some(Some(id)) = group.ticker.try_get_value() {
                remove_ticker(id);
            }
        });
        // Effects run after the view is mounted, when the container exists.
        Effect::new(move |_| group.observe());
        group
    }

    /// Where each row is laid out now, by key, from the container's top
    /// left corner. Movement still in flight is left out.
    pub fn measure(&self) -> HashMap<String, Rect> {
        self.layout
            .try_with_value(|layout| self.measure_with(layout))
            .unwrap_or_default()
    }

    /// A point in the viewport, such as a pointer event's `clientX` and
    /// `clientY`, in the coordinates [`FlipGroup::measure`] uses.
    pub fn local(&self, client_x: f64, client_y: f64) -> (f64, f64) {
        let Some(container) = self.container() else {
            return (client_x, client_y);
        };
        let origin = container.get_bounding_client_rect();
        (client_x - origin.left(), client_y - origin.top())
    }

    fn container(&self) -> Option<web_sys::HtmlElement> {
        document()
            .get_element_by_id(self.container_id)?
            .dyn_into()
            .ok()
    }

    /// The container's rows and their keys.
    fn rows(&self, container: &web_sys::HtmlElement) -> Vec<(String, web_sys::HtmlElement)> {
        let children = container.children();
        (0..children.length())
            .filter_map(|i| {
                let el = children.item(i)?;
                let key = el.get_attribute(self.attr)?;
                Some((key, el.dyn_into().ok()?))
            })
            .collect()
    }

    /// Watches the container for rows being added, removed or moved.
    /// Mutation callbacks run before the browser paints, so a row is never
    /// seen at its new place before it starts moving there.
    fn observe(self) {
        let Some(container) = self.container() else {
            return;
        };
        let before = StoredValue::new(self.measure());
        let on_mutation =
            Closure::<dyn FnMut(js_sys::Array)>::new(move |records: js_sys::Array| {
                let after = before.try_with_value(|known| {
                    for record in records.iter() {
                        let added = record
                            .unchecked_into::<web_sys::MutationRecord>()
                            .added_nodes();
                        for i in 0..added.length() {
                            let row = added
                                .item(i)
                                .and_then(|node| node.dyn_into::<web_sys::Element>().ok());
                            if let Some(row) = row {
                                let was_here = row
                                    .get_attribute(self.attr)
                                    .is_some_and(|key| known.contains_key(&key));
                                if was_here {
                                    settle_animations(&row);
                                }
                            }
                        }
                    }
                    self.transition(known)
                });
                if let Some(Some(after)) = after {
                    before.set_value(after);
                }
            });
        let Ok(mutations) = web_sys::MutationObserver::new(on_mutation.as_ref().unchecked_ref())
        else {
            return;
        };
        let options = web_sys::MutationObserverInit::new();
        // Only direct children: text or a spring changing inside a row is not a move.
        options.set_child_list(true);
        if mutations
            .observe_with_options(&container, &options)
            .is_err()
        {
            return;
        }
        // Rows also shift with no child added or removed, when the container
        // is resized or a row grows. The next move must start from there.
        let on_resize = Closure::<dyn FnMut()>::new(move || {
            if let Some(rects) = self
                .layout
                .try_with_value(|layout| self.measure_with(layout))
            {
                before.try_set_value(rects);
            }
        });
        let resizes = web_sys::ResizeObserver::new(on_resize.as_ref().unchecked_ref()).ok();
        if let Some(resizes) = &resizes {
            resizes.observe(&container);
        }
        // The observers call the closures, so both live as long as the effect.
        let observers = StoredValue::new_local(Some((mutations, on_mutation, resizes, on_resize)));
        on_cleanup(move || {
            observers.try_update_value(|value| {
                if let Some((mutations, _on_mutation, resizes, _on_resize)) = value.take() {
                    mutations.disconnect();
                    if let Some(resizes) = resizes {
                        resizes.disconnect();
                    }
                }
            });
        });
    }

    fn measure_with(&self, layout: &AnimatedLayout<String>) -> HashMap<String, Rect> {
        let Some(container) = self.container() else {
            return HashMap::new();
        };
        let within: &web_sys::Element = &container;
        let parent = container.offset_parent();
        let origin = container.get_bounding_client_rect();
        self.rows(&container)
            .into_iter()
            .map(|(key, row)| {
                // Offsets are pure layout: no entrance, exit or FLIP
                // transform can leak into where the next move starts from.
                let row_parent = row.offset_parent();
                let (x, y) = if row_parent.as_ref() == Some(within) {
                    (
                        row.offset_left() + container.client_left(),
                        row.offset_top() + container.client_top(),
                    )
                } else if row_parent.is_some() && row_parent == parent {
                    (
                        row.offset_left() - container.offset_left(),
                        row.offset_top() - container.offset_top(),
                    )
                } else {
                    // No shared offset parent: fall back to what is drawn,
                    // less the movement this group itself has applied.
                    let drawn = row.get_bounding_client_rect();
                    let rect = Rect::new(
                        drawn.left() - origin.left(),
                        drawn.top() - origin.top(),
                        drawn.width(),
                        drawn.height(),
                    );
                    let rect = layout.strip_offset(&key, rect, Self::EPSILON);
                    return (key, rect);
                };
                let rect = Rect::new(
                    f64::from(x),
                    f64::from(y),
                    f64::from(row.offset_width()),
                    f64::from(row.offset_height()),
                );
                (key, rect)
            })
            .collect()
    }

    /// Writes each row's remaining distance to its inline `translate`.
    fn apply_with(&self, layout: &AnimatedLayout<String>) {
        let Some(container) = self.container() else {
            return;
        };
        for (key, row) in self.rows(&container) {
            let style = row.style();
            let _ = match layout.translation(&key, Self::EPSILON) {
                Some((dx, dy)) => style.set_property("translate", &format!("{dx:.1}px {dy:.1}px")),
                None => style.remove_property("translate").map(drop),
            };
        }
    }

    /// Starts every row that is not where `before` has it on its way to
    /// where it is now. Returns where the rows are now, or `None` once the
    /// component is gone.
    fn transition(&self, before: &HashMap<String, Rect>) -> Option<HashMap<String, Rect>> {
        let this = *self;
        let after = this
            .layout
            .try_with_value(|layout| this.measure_with(layout))?;
        this.layout.update_value(|layout| {
            layout.set_reduced_motion(reduced_motion());
            layout.transition(before, after.iter().map(|(key, rect)| (key.clone(), *rect)));
            this.apply_with(layout);
        });
        let moving = !this.layout.with_value(AnimatedLayout::is_settled);
        match this.ticker.get_value() {
            Some(id) if !moving => {
                remove_ticker(id);
                this.ticker.set_value(None);
            }
            None if moving => {
                let id = add_ticker(move |dt| {
                    let mut moving = false;
                    this.layout.update_value(|layout| {
                        moving = layout.advance(dt);
                        this.apply_with(layout);
                    });
                    if !moving {
                        // Returning false only stops the frames; a ticker
                        // stays registered until it is removed.
                        if let Some(id) = this.ticker.get_value() {
                            remove_ticker(id);
                        }
                        this.ticker.set_value(None);
                    }
                    moving
                });
                this.ticker.set_value(Some(id));
            }
            _ => {}
        }
        Some(after)
    }
}

/// Puts the CSS animations in `row` at their end.
///
/// The browser moves a node by removing and re-inserting it, and that
/// starts the animations inside it again, entrances included. A row that
/// was already listed is moving, not entering.
fn settle_animations(row: &web_sys::Element) {
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"subtree".into(), &JsValue::TRUE);
    for animation in row
        .unchecked_ref::<Animatable>()
        .animations(&options)
        .iter()
    {
        // Transitions and script animations are not restarted by a move.
        if js_sys::Reflect::has(&animation, &"animationName".into()).unwrap_or(false) {
            // An endless animation cannot finish; it refuses and carries on.
            let _ = animation.unchecked_into::<web_sys::Animation>().finish();
        }
    }
}

/// How long a row takes to fade out, in milliseconds. `.item.leaving` in
/// beacon.css runs for as long.
const EXIT_MS: f64 = 220.0;

/// The rows of a keyed list, where a row that is dropped stays in place
/// until it has faded out.
///
/// Say which keys are wanted with [`Presence::show`]. Render
/// [`Presence::rows`] in a keyed `<For>`, and give each row
/// `class:leaving` from [`Presence::is_leaving`]. With a [`FlipGroup`] on
/// the same container, the rows under a dropped row close up once it has
/// gone.
#[derive(Copy, Clone)]
pub struct Presence {
    rows: RwSignal<Vec<String>>,
    /// When each fading row started to fade.
    leaving: RwSignal<HashMap<String, f64>>,
}

impl Default for Presence {
    fn default() -> Self {
        Self::new()
    }
}

impl Presence {
    pub fn new() -> Self {
        Self {
            rows: RwSignal::new(Vec::new()),
            leaving: RwSignal::new(HashMap::new()),
        }
    }

    /// The keys to render, in order: those wanted and those still fading.
    pub fn rows(self) -> ReadSignal<Vec<String>> {
        self.rows.read_only()
    }

    /// Whether the row for `key` is fading out. Reactive.
    pub fn is_leaving(self, key: &str) -> bool {
        self.leaving.with(|leaving| leaving.contains_key(key))
    }

    /// Whether `key` was wanted the last time [`Presence::show`] was called.
    /// Not reactive.
    pub fn is_listed(self, key: &str) -> bool {
        self.rows
            .with_untracked(|rows| rows.iter().any(|row| row == key))
            && !self
                .leaving
                .with_untracked(|leaving| leaving.contains_key(key))
    }

    /// Sets the keys that are wanted now, in order. Rows no longer wanted
    /// start fading; one that is wanted again before it has gone stays.
    pub fn show(self, wanted: Vec<String>) {
        let now = js_sys::Date::now();
        let exit = if reduced_motion() { 0.0 } else { EXIT_MS };
        let mut leaving = self.leaving.get_untracked();
        let rows = self
            .rows
            .with_untracked(|shown| reconcile(shown, wanted, &mut leaving, now, exit));
        let started = self
            .leaving
            .with_untracked(|old| leaving.keys().any(|key| !old.contains_key(key)));
        if self.leaving.with_untracked(|old| *old != leaving) {
            self.leaving.set(leaving);
        }
        if self.rows.with_untracked(|shown| *shown != rows) {
            self.rows.set(rows);
        }
        if started {
            // A little after the fade, so the timer cannot fire before it ends.
            set_timeout(
                move || self.prune(),
                Duration::from_millis(EXIT_MS as u64 + 20),
            );
        }
    }

    /// Takes out the rows that have finished fading.
    fn prune(self) {
        let now = js_sys::Date::now();
        let mut gone = Vec::new();
        // The component may be gone by the time the timer fires.
        self.leaving.try_update(|leaving| {
            leaving.retain(|key, since| {
                let fading = now - *since < EXIT_MS;
                if !fading {
                    gone.push(key.clone());
                }
                fading
            });
        });
        if !gone.is_empty() {
            self.rows
                .try_update(|rows| rows.retain(|row| !gone.contains(row)));
        }
    }
}

/// The rows to show: `wanted`, and each row of `shown` that is not wanted
/// any more, until it has faded for `exit` milliseconds. `leaving` holds
/// when each fading row started, and is brought up to date.
///
/// A fading row stays under the row it was already under, so that neither
/// it nor its neighbours are moved out of their way while it fades.
fn reconcile(
    shown: &[String],
    wanted: Vec<String>,
    leaving: &mut HashMap<String, f64>,
    now: f64,
    exit: f64,
) -> Vec<String> {
    let mut rows = wanted;
    leaving.retain(|key, _| !rows.contains(key));
    let mut below = 0;
    for key in shown {
        if let Some(index) = rows.iter().position(|row| row == key) {
            below = index + 1;
            continue;
        }
        let since = *leaving.entry(key.clone()).or_insert(now);
        if now - since < exit {
            rows.insert(below, key.clone());
            below += 1;
        } else {
            leaving.remove(key);
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|key| (*key).to_owned()).collect()
    }

    #[test]
    fn a_dropped_row_fades_where_it_was() {
        let mut leaving = HashMap::new();
        let rows = reconcile(
            &keys(&["a", "b", "c"]),
            keys(&["a", "c"]),
            &mut leaving,
            1000.0,
            220.0,
        );
        assert_eq!(rows, keys(&["a", "b", "c"]));
        assert_eq!(leaving.get("b"), Some(&1000.0));
    }

    #[test]
    fn a_faded_row_is_dropped() {
        let mut leaving = HashMap::from([("b".to_owned(), 1000.0)]);
        let shown = keys(&["a", "b", "c"]);
        let rows = reconcile(&shown, keys(&["a", "c"]), &mut leaving, 1100.0, 220.0);
        assert_eq!(rows, shown, "still fading");
        let rows = reconcile(&shown, keys(&["a", "c"]), &mut leaving, 1220.0, 220.0);
        assert_eq!(rows, keys(&["a", "c"]));
        assert!(leaving.is_empty());
    }

    #[test]
    fn a_row_wanted_again_stops_leaving() {
        let mut leaving = HashMap::from([("b".to_owned(), 1000.0)]);
        let rows = reconcile(
            &keys(&["a", "b"]),
            keys(&["b", "a"]),
            &mut leaving,
            1100.0,
            220.0,
        );
        assert_eq!(rows, keys(&["b", "a"]));
        assert!(leaving.is_empty());
    }

    #[test]
    fn a_fading_row_follows_the_row_it_was_under() {
        // A newcomer on top pushes the last row off a full list.
        let mut leaving = HashMap::new();
        let rows = reconcile(
            &keys(&["a", "b", "c"]),
            keys(&["new", "a", "b"]),
            &mut leaving,
            0.0,
            220.0,
        );
        assert_eq!(rows, keys(&["new", "a", "b", "c"]));
        // The first row leaves: nothing was above it, so it stays first.
        let mut leaving = HashMap::new();
        let rows = reconcile(
            &keys(&["a", "b", "c"]),
            keys(&["c", "b"]),
            &mut leaving,
            0.0,
            220.0,
        );
        assert_eq!(rows, keys(&["a", "c", "b"]));
    }

    #[test]
    fn nothing_lingers_without_a_fade() {
        let mut leaving = HashMap::new();
        let rows = reconcile(&keys(&["a", "b"]), keys(&["a"]), &mut leaving, 0.0, 0.0);
        assert_eq!(rows, keys(&["a"]));
        assert!(leaving.is_empty());
    }
}
