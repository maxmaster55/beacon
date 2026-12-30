//! One dialog for every question the app asks: confirm a removal, name a
//! device, fill in a forward. It is a native `<dialog>`, so focus is trapped
//! and Escape cancels without any code here.
//!
//! A sheet's fields are plain inputs read through `NodeRef`s when the person
//! confirms, while they are still in the page.

use leptos::html;
use leptos::prelude::*;

type OnOk = Box<dyn FnOnce() + Send + Sync>;
/// Looks at what was typed, and says what is wrong with it.
type Check = Box<dyn Fn() -> Result<(), String> + Send + Sync>;

struct Spec {
    title: String,
    ok: String,
    danger: bool,
    /// False for a sheet that only shows something: it has one button.
    cancel: bool,
    body: ViewFn,
}

#[derive(Clone, Copy)]
pub struct Sheet {
    spec: RwSignal<Option<Spec>>,
    on_ok: StoredValue<Option<OnOk>>,
    check: StoredValue<Option<Check>>,
    /// Why the sheet did not close when the person confirmed.
    wrong: RwSignal<Option<String>>,
    /// Counts sheets asked for, so closing one does not close the next.
    asked: StoredValue<u64>,
}

impl Sheet {
    pub fn new() -> Sheet {
        Sheet {
            spec: RwSignal::new(None),
            on_ok: StoredValue::new(None),
            check: StoredValue::new(None),
            wrong: RwSignal::new(None),
            asked: StoredValue::new(0),
        }
    }

    /// Shows the sheet. `on_ok` runs if the person confirms.
    pub fn ask<V: IntoView + 'static>(
        self,
        title: impl Into<String>,
        ok: &str,
        danger: bool,
        body: impl Fn() -> V + Send + Sync + 'static,
        on_ok: impl FnOnce() + Send + Sync + 'static,
    ) {
        self.open(title.into(), ok, danger, true, ViewFn::from(body), Box::new(on_ok));
    }

    /// The sheet just asked for closes only once `check` finds nothing wrong
    /// with what was typed. Until then it says what is, and stays as it is.
    pub fn once(self, check: impl Fn() -> Result<(), String> + Send + Sync + 'static) {
        self.check.set_value(Some(Box::new(check)));
    }

    /// Shows something to read, with one button to close it.
    pub fn show<V: IntoView + 'static>(
        self,
        title: impl Into<String>,
        body: impl Fn() -> V + Send + Sync + 'static,
    ) {
        self.open(title.into(), "Done", false, false, ViewFn::from(body), Box::new(|| {}));
    }

    fn open(self, title: String, ok: &str, danger: bool, cancel: bool, body: ViewFn, on_ok: OnOk) {
        self.asked.update_value(|n| *n += 1);
        self.on_ok.set_value(Some(on_ok));
        self.check.set_value(None);
        self.wrong.set(None);
        self.spec.set(Some(Spec {
            title,
            ok: ok.to_owned(),
            danger,
            cancel,
            body,
        }));
    }

    /// Asks for one line of text; `on_ok` gets it trimmed, if not empty.
    pub fn ask_text(
        self,
        title: &str,
        label: &'static str,
        value: String,
        ok: &str,
        on_ok: impl FnOnce(String) + Send + Sync + 'static,
    ) {
        let input = NodeRef::<html::Input>::new();
        self.ask(
            title,
            ok,
            false,
            move || {
                view! {
                    <label class="field">
                        <span class="field-label">{label}</span>
                        <input node_ref=input id="sheet-input" type="text" value=value.clone() autocomplete="off" required />
                    </label>
                }
            },
            move || {
                let text = input.get_untracked().map(|i| i.value()).unwrap_or_default();
                let text = text.trim();
                if !text.is_empty() {
                    on_ok(text.to_owned());
                }
            },
        );
    }

    /// A file the router writes, to read.
    pub fn show_file(self, name: String, text: String) {
        self.show(name, move || view! { <pre class="file" tabindex="0">{text.clone()}</pre> });
    }

    /// A VPN device just added: its QR code and file, shown this once.
    pub fn show_peer(self, name: String, config: String, qr_svg: String) {
        let title = format!("Connect {name}");
        self.show(title, move || {
            view! {
                <p>
                    "Scan this with the WireGuard app on " {name.clone()}
                    ", or copy the text into it. The key is shown this once and is not stored: without it the device must be added again."
                </p>
                // The code is drawn by the server from a fixed alphabet.
                <div class="qr" inner_html=qr_svg.clone()></div>
                <pre class="file" tabindex="0">{config.clone()}</pre>
                <p>"The device can connect once you apply and keep the change."</p>
            }
        });
    }

    /// Closes the sheet without running its confirm action.
    pub fn close(self) {
        if let Some(dialog) = document().get_element_by_id("sheet") {
            use wasm_bindgen::JsCast;
            dialog
                .unchecked_into::<web_sys::HtmlDialogElement>()
                .close_with_return_value("cancel");
        }
    }
}

impl Default for Sheet {
    fn default() -> Self {
        Sheet::new()
    }
}

/// The dialog itself. Put it in the page once.
#[component]
pub fn SheetHost(sheet: Sheet) -> impl IntoView {
    let dialog = NodeRef::<html::Dialog>::new();
    // Open whenever there is something to show.
    Effect::new(move |_| {
        let showing = sheet.spec.with(Option::is_some);
        if let (true, Some(dialog)) = (showing, dialog.get()) {
            dialog.set_return_value("cancel");
            if !dialog.open() {
                crate::store::store().toast.hold();
                let _ = dialog.show_modal();
            }
        }
    });
    let on_close = move |_| {
        crate::store::store().toast.release();
        let Some(element) = dialog.get_untracked() else { return };
        let confirmed = element.return_value() == "ok";
        let asked = sheet.asked.get_value();
        let action = sheet.on_ok.try_update_value(Option::take).flatten();
        if let (true, Some(action)) = (confirmed, action) {
            action();
        }
        // Unless the action asked something new, the sheet is done.
        if sheet.asked.get_value() == asked {
            sheet.spec.set(None);
        }
    };
    let on_submit = move |ev: web_sys::SubmitEvent| {
        ev.prevent_default();
        let verdict = sheet.check.with_value(|check| check.as_ref().map_or(Ok(()), |check| check()));
        if let Err(text) = verdict {
            sheet.wrong.set(Some(text));
            return;
        }
        if let Some(element) = dialog.get_untracked() {
            element.close_with_return_value("ok");
        }
    };
    let part = move |f: fn(&Spec) -> String| move || sheet.spec.with(|s| s.as_ref().map(f).unwrap_or_default());
    view! {
        <dialog class="sheet" id="sheet" node_ref=dialog on:close=on_close aria-labelledby="sheet-title">
            <form method="dialog" id="sheet-form" on:submit=on_submit>
                <h2 id="sheet-title">{part(|s| s.title.clone())}</h2>
                <div id="sheet-body" class="sheet-body">
                    {move || sheet.spec.with(|s| s.as_ref().map(|s| s.body.run()))}
                </div>
                <p class="form-note" id="sheet-wrong" role="alert" hidden=move || sheet.wrong.with(Option::is_none)>
                    {move || sheet.wrong.get().unwrap_or_default()}
                </p>
                <div class="actions end">
                    <button
                        class="more"
                        type="button"
                        id="sheet-cancel"
                        on:click=move |_| sheet.close()
                        hidden=move || sheet.spec.with(|s| !s.as_ref().is_some_and(|s| s.cancel))
                    >
                        "Cancel"
                    </button>
                    <button
                        class="primary small"
                        type="submit"
                        class:danger=move || sheet.spec.with(|s| s.as_ref().is_some_and(|s| s.danger))
                        id="sheet-ok"
                        value="ok"
                    >
                        {part(|s| s.ok.clone())}
                    </button>
                </div>
            </form>
        </dialog>
    }
}

// ---- Fields for sheets --------------------------------------------------------
//
// Unlike the settings' controls, these are not bound to the draft: the sheet
// reads them when the person confirms.

/// A text box in a sheet.
#[component]
pub fn SheetText(
    label: &'static str,
    id: &'static str,
    node_ref: NodeRef<html::Input>,
    #[prop(optional, into)] value: String,
    #[prop(optional)] placeholder: &'static str,
    #[prop(optional)] required: bool,
    #[prop(optional)] numeric: bool,
    #[prop(optional)] secret: bool,
) -> impl IntoView {
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <input
                node_ref=node_ref
                id=id
                type=if secret { "password" } else { "text" }
                value=value
                placeholder=(!placeholder.is_empty()).then_some(placeholder)
                inputmode=numeric.then_some("numeric")
                required=required
                autocomplete="off"
                spellcheck="false"
            />
        </label>
    }
}

/// A choice in a sheet. `options` are (value, label).
#[component]
pub fn SheetSelect(
    label: &'static str,
    id: &'static str,
    node_ref: NodeRef<html::Select>,
    #[prop(into)] current: String,
    options: Vec<(String, String)>,
) -> impl IntoView {
    let mut options = options;
    if !current.is_empty() && !options.iter().any(|(value, _)| *value == current) {
        options.insert(0, (current.clone(), current.clone()));
    }
    view! {
        <label class="field">
            <span class="field-label">{label}</span>
            <span class="select">
                <select node_ref=node_ref id=id>
                    {options
                        .into_iter()
                        .map(|(value, text)| {
                            let selected = value == current;
                            view! { <option value=value selected=selected>{text}</option> }
                        })
                        .collect_view()}
                </select>
            </span>
        </label>
    }
}

/// What a sheet's text box holds, trimmed.
pub fn read(input: NodeRef<html::Input>) -> String {
    input.get_untracked().map(|i| i.value().trim().to_owned()).unwrap_or_default()
}

/// What a sheet's select holds.
pub fn read_select(select: NodeRef<html::Select>) -> String {
    select.get_untracked().map(|s| s.value()).unwrap_or_default()
}
