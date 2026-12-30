//! Shapes that hold things: panels, stat cards, tags, icon blobs, icons.

use leptos::prelude::*;

/// An icon's SVG markup, from weaver-icons' Lucide set.
pub fn icon_svg(name: &str) -> String {
    weaver_icons::get(name)
        .map(|icon| {
            icon.svg()
                .size(22.0)
                .stroke_width(2.2)
                .color("currentColor")
                .to_string()
        })
        .unwrap_or_default()
}

/// An icon by name. Decorative: whatever it labels says it in words too.
#[component]
pub fn Icon(#[prop(into)] name: Signal<&'static str>) -> impl IntoView {
    view! { <span class="icon" aria-hidden="true" inner_html=move || icon_svg(name.get())></span> }
}

/// A card with a heading and, on the right, an optional tag, whose `tag_kind`
/// is that of a [`Tag`].
#[component]
pub fn Panel(
    #[prop(into)] title: TextProp,
    #[prop(optional, into)] tag: Option<TextProp>,
    #[prop(optional, into)] tag_kind: Signal<&'static str>,
    #[prop(optional)] class: &'static str,
    children: Children,
) -> impl IntoView {
    let label = title.clone();
    view! {
        <section class=format!("panel enter {class}") aria-label=move || label.get().to_string()>
            <div class="panel-head">
                <h2>{move || title.get()}</h2>
                {tag.map(|tag| view! { <Tag text=tag kind=tag_kind /> })}
            </div>
            {children()}
        </section>
    }
}

/// A small label. `kind` is "", "on", "new" or "bad".
#[component]
pub fn Tag(#[prop(into)] text: TextProp, #[prop(optional, into)] kind: Signal<&'static str>) -> impl IntoView {
    view! { <span class=move || format!("tag {}", kind.get())>{move || text.get()}</span> }
}

/// The shape and colour behind a row's icon, one of four; one that is off
/// or away is grey.
#[component]
pub fn Blob(
    #[prop(into)] index: Signal<usize>,
    #[prop(into)] lively: Signal<bool>,
    #[prop(into)] icon: Signal<&'static str>,
) -> impl IntoView {
    let class = move || {
        if lively.get() {
            format!("blob b{}", index.get() % 4)
        } else {
            "blob boff".to_owned()
        }
    };
    view! {
        <span class=class><Icon name=icon /></span>
    }
}

/// One card of a stat group.
#[component]
pub fn Stat(
    /// Its colour slot: "s1" to "s4".
    tone: &'static str,
    #[prop(into)] label: TextProp,
    children: Children,
) -> impl IntoView {
    view! {
        <div class=format!("stat {tone}")>
            <div class="stat-label">{move || label.get()}</div>
            {children()}
        </div>
    }
}

/// A quiet line saying there is nothing here, and what would make something.
#[component]
pub fn Empty(#[prop(into)] text: TextProp, #[prop(optional)] id: &'static str) -> impl IntoView {
    view! { <p class="empty" id=(!id.is_empty()).then_some(id)>{move || text.get()}</p> }
}
