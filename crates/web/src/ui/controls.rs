//! Controls bound to the draft.
//!
//! A control names the setting it edits with [`bind!`], which gives it a
//! getter, a setter and the setting's path in one go: `bind!(wan.mtu)`.
//! It shows the draft's value, and a change is written into the draft and
//! sent. Each control reads only its own setting, so a change elsewhere
//! leaves it, and whoever is typing in it, alone. The path is also put on
//! the element (`data-path`, `data-toggle`, `data-set`) for scripts.

use std::marker::PhantomData;

use beacon_proto::net::Config;
use leptos::prelude::*;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::store::store;

/// One setting in the draft: where it is and how to read and write it.
pub struct Bind<T> {
    pub path: &'static str,
    pub get: fn(&Config) -> T,
    pub set: fn(&mut Config, T),
    _marker: PhantomData<T>,
}

impl<T> Clone for Bind<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Bind<T> {}

impl<T> Bind<T> {
    pub const fn new(path: &'static str, get: fn(&Config) -> T, set: fn(&mut Config, T)) -> Self {
        Bind {
            path,
            get,
            set,
            _marker: PhantomData,
        }
    }
}

/// `bind!(wifi.guest.ssid)`: a [`Bind`] for that setting.
#[macro_export]
macro_rules! bind {
    ($head:ident $(. $tail:ident)*) => {
        $crate::ui::controls::Bind::new(
            concat!(stringify!($head) $(, ".", stringify!($tail))*),
            |c: &beacon_proto::net::Config| c.$head$(.$tail)*.clone(),
            |c: &mut beacon_proto::net::Config, v| c.$head$(.$tail)* = v,
        )
    };
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Bind<T> {
    /// The setting's value in the draft. Notifies only when it changes.
    pub fn memo(self) -> Memo<T> {
        let draft = store().draft;
        Memo::new(move |_| draft.with(|config| (self.get)(config)))
    }

    /// Writes `value` into the draft and sends it.
    pub fn write(self, value: T) {
        store().edit(|config| (self.set)(config, value));
    }
}

/// A setting's value as the word serde gives it: `Band::G5` is "g5".
pub fn word<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(word)) => word,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

/// The value a word stands for: the inverse of [`word`]. A word that is not
/// a string to serde, such as a number or `true`, is read as JSON.
pub fn from_word<T: DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(Value::from(text))
        .ok()
        .or_else(|| serde_json::from_str(text).ok())
}

/// The value of the input or select an event came from.
fn value_of(ev: &leptos::ev::Event) -> String {
    event_target_value(ev)
}

/// Puts a control's text back to what the draft holds.
fn reset(ev: &leptos::ev::Event, text: &str) {
    if let Some(target) = ev.target() {
        let _ = js_sys::Reflect::set(&target, &"value".into(), &text.into());
    }
}

// ---- Rows, switches, choices -----------------------------------------------

/// A row with a title, an explanation and something to press on the right.
#[component]
pub fn SetRow(#[prop(into)] title: TextProp, #[prop(into)] about: TextProp, children: Children) -> impl IntoView {
    view! {
        <div class="setrow">
            <div class="setrow-text">
                <b>{move || title.get()}</b>
                <p>{move || about.get()}</p>
            </div>
            {children()}
        </div>
    }
}

/// An on/off switch. What a press does is up to the caller.
#[component]
pub fn Switch(
    #[prop(into)] label: TextProp,
    #[prop(into)] on: Signal<bool>,
    #[prop(into)] toggle: Callback<()>,
) -> impl IntoView {
    view! {
        <button
            class="switch"
            type="button"
            role="switch"
            aria-checked=move || on.get().to_string()
            aria-label=move || label.get().to_string()
            on:click=move |_| toggle.run(())
        >
            <span class="track"><span class="knob"></span></span>
        </button>
    }
}

/// A row whose switch flips a true-or-false setting.
#[component]
pub fn Toggle(#[prop(into)] title: TextProp, #[prop(into)] about: TextProp, bind: Bind<bool>) -> impl IntoView {
    let on = bind.memo();
    let label = title.clone();
    view! {
        <SetRow title=title about=about>
            <Switch
                label=label
                on=on
                toggle=Callback::new(move |()| bind.write(!on.get_untracked()))
                attr:data-toggle=bind.path
            />
        </SetRow>
    }
}

/// One-of-a-few buttons. `ask` may take over a choice and return true,
/// for one that needs more before it can be made.
#[component]
pub fn Choice<T>(
    label: &'static str,
    bind: Bind<T>,
    options: &'static [(&'static str, &'static str)],
    #[prop(optional)] ask: Option<fn(&str) -> bool>,
) -> impl IntoView
where
    T: Clone + PartialEq + Serialize + DeserializeOwned + Send + Sync + 'static,
{
    let current = bind.memo();
    view! {
        <div class="filters" role="group" aria-label=label>
            {options
                .iter()
                .map(|(value, text)| {
                    let value = *value;
                    view! {
                        <button
                            class="filter"
                            type="button"
                            data-set=bind.path
                            data-value=value
                            aria-pressed=move || current.with(|c| word(c) == value).to_string()
                            on:click=move |_| {
                                if ask.is_some_and(|ask| ask(value)) {
                                    return;
                                }
                                match from_word::<T>(value) {
                                    Some(v) => bind.write(v),
                                    None => store().say("That value does not fit this setting."),
                                }
                            }
                        >
                            {*text}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

/// A group of buttons where one is pressed, for filters that are not settings.
#[component]
pub fn Filters(
    label: &'static str,
    #[prop(into)] options: Signal<Vec<(String, String)>>,
    #[prop(into)] current: Signal<String>,
    #[prop(into)] pick: Callback<String>,
    #[prop(optional)] id: &'static str,
) -> impl IntoView {
    view! {
        <div class="filters" role="group" aria-label=label id=(!id.is_empty()).then_some(id)>
            // Kept while only its words change, such as a count: a button made
            // anew would lose the keyboard's focus.
            <For each=move || options.get() key=|(value, _)| value.clone() let:option>
                {
                    let (value, _) = option;
                    let text = {
                        let value = value.clone();
                        move || {
                            options.with(|options| {
                                options.iter().find(|(v, _)| *v == value).map(|(_, text)| text.clone()).unwrap_or_default()
                            })
                        }
                    };
                    let pressed = {
                        let value = value.clone();
                        move || (current.get() == value).to_string()
                    };
                    view! {
                        <button
                            class="filter"
                            type="button"
                            data-filter=value.clone()
                            aria-pressed=pressed
                            on:click=move |_| pick.run(value.clone())
                        >
                            {text}
                        </button>
                    }
                }
            </For>
        </div>
    }
}

// ---- Text and number fields -------------------------------------------------

/// A labelled text box for a text setting. `secret` hides what is typed.
#[component]
pub fn TextField(
    label: &'static str,
    bind: Bind<String>,
    #[prop(optional)] placeholder: &'static str,
    #[prop(optional)] secret: bool,
    #[prop(optional)] max: Option<u32>,
    #[prop(optional, into)] hint: Option<TextProp>,
) -> impl IntoView {
    let value = bind.memo();
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <input
                type=if secret { "password" } else { "text" }
                data-path=bind.path
                prop:value=move || value.get()
                placeholder=(!placeholder.is_empty()).then_some(placeholder)
                maxlength=max.map(|m| m.to_string())
                autocomplete="off"
                spellcheck="false"
                on:change=move |ev| bind.write(value_of(&ev).trim().to_owned())
            />
            {hint.map(|hint| view! { <small>{move || hint.get()}</small> })}
        </label>
    }
}

/// A labelled box for a whole-number setting.
#[component]
pub fn NumberField<N>(
    label: &'static str,
    bind: Bind<N>,
    #[prop(optional, into)] hint: Option<TextProp>,
) -> impl IntoView
where
    N: Copy + PartialEq + ToString + TryFrom<u64> + Send + Sync + 'static,
{
    let value = bind.memo();
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <input
                type="text"
                inputmode="numeric"
                data-path=bind.path
                data-kind="int"
                prop:value=move || value.get().to_string()
                autocomplete="off"
                on:change=move |ev| {
                    let parsed = value_of(&ev).trim().parse::<u64>().ok().and_then(|n| N::try_from(n).ok());
                    match parsed {
                        Some(n) => bind.write(n),
                        None => {
                            store().say("Enter a whole number.");
                            reset(&ev, &value.get_untracked().to_string());
                        }
                    }
                }
            />
            {hint.map(|hint| view! { <small>{move || hint.get()}</small> })}
        </label>
    }
}

/// A speed in Mb/s as typed. Its decimals may follow a comma: on some phones
/// that is the only key for them. "1,000" could mean either, so it is refused.
fn speed(text: &str) -> Option<f64> {
    let text = match text.split_once(',') {
        Some((_, decimals)) if decimals.len() == 3 => return None,
        Some((whole, decimals)) => format!("{whole}.{decimals}"),
        None => text.to_owned(),
    };
    let plain = text.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    text.parse()
        .ok()
        .filter(|speed| plain && *speed <= 10_000.0)
}

/// A labelled box for a speed that may have decimals.
#[component]
pub fn SpeedField(label: &'static str, bind: Bind<f64>) -> impl IntoView {
    let value = bind.memo();
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <input
                type="text"
                inputmode="decimal"
                data-path=bind.path
                data-kind="decimal"
                prop:value=move || value.get().to_string()
                autocomplete="off"
                on:change=move |ev| {
                    match speed(value_of(&ev).trim()) {
                        Some(speed) => {
                            bind.write(speed);
                            // As it was understood, also when that is what it was.
                            reset(&ev, &speed.to_string());
                        }
                        None => {
                            store().say("Enter a speed in Mb/s, such as 21 or 2.8.");
                            reset(&ev, &value.get_untracked().to_string());
                        }
                    }
                }
            />
        </label>
    }
}

/// Several values in one box, separated by commas, spaces or lines.
#[component]
pub fn ListField(label: &'static str, #[prop(into)] hint: TextProp, bind: Bind<Vec<String>>) -> impl IntoView {
    let value = bind.memo();
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <input
                type="text"
                data-path=bind.path
                data-kind="list"
                prop:value=move || value.with(|list| list.join(", "))
                autocomplete="off"
                spellcheck="false"
                on:change=move |ev| {
                    let list = value_of(&ev)
                        .split([',', ' ', '\n'])
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(str::to_owned)
                        .collect();
                    bind.write(list)
                }
            />
            <small>{move || hint.get()}</small>
        </label>
    }
}

/// A choice from a list, for a setting serde writes as a word or a number.
/// `then` runs on the draft after the change, to keep it consistent.
#[component]
pub fn SelectField<T>(
    label: &'static str,
    bind: Bind<T>,
    #[prop(into)] options: Signal<Vec<(String, String)>>,
    #[prop(optional)] then: Option<fn(&mut Config)>,
) -> impl IntoView
where
    T: Clone + PartialEq + Serialize + DeserializeOwned + Send + Sync + 'static,
{
    let value = bind.memo();
    let current = Memo::new(move |_| value.with(word));
    // A value the list does not offer still has to show, or it would look
    // as if the first option were chosen.
    let shown = move || {
        let mut list = options.get();
        let now = current.get();
        if !now.is_empty() && !list.iter().any(|(value, _)| *value == now) {
            list.insert(0, (now.clone(), now));
        }
        list
    };
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <span class="select">
                <select
                    data-path=bind.path
                    on:change=move |ev| {
                        let text = value_of(&ev);
                        match from_word::<T>(&text) {
                            Some(value) => store().edit(|config| {
                                (bind.set)(config, value);
                                if let Some(then) = then {
                                    then(config);
                                }
                            }),
                            None => {
                                store().say("That value does not fit this setting.");
                                reset(&ev, &current.get_untracked());
                            }
                        }
                    }
                >
                    <For each=shown key=|option| option.clone() let:option>
                        {
                            let (value, text) = option;
                            let selected = {
                                let value = value.clone();
                                move || current.get() == value
                            };
                            view! { <option value=value prop:selected=selected>{text}</option> }
                        }
                    </For>
                </select>
            </span>
        </label>
    }
}

/// Options from a fixed list of (value, label) pairs.
pub fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(v, l)| ((*v).to_owned(), (*l).to_owned()))
        .collect()
}
