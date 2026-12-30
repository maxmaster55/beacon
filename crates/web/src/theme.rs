//! Colour themes: instant, and remembered on this device. Until one is
//! picked, the page follows the system: Night when it asks for dark.

use leptos::prelude::*;

/// Class name, label, the swatch's colour, and its shape.
pub const THEMES: [(&str, &str, &str, &str); 6] = [
    ("th-op", "OP", "#2952E8", "10px"),
    ("th-op-night", "OP Night", "#1A1A18;box-shadow:inset 0 0 0 2px #8DA9FF", "10px"),
    ("th-grape", "Grape", "#6a3fc4", "30%"),
    ("th-lagoon", "Lagoon", "#006879", "50%"),
    ("th-tangerine", "Tangerine", "#d2691e", "50% 50% 4px 50%"),
    ("th-night", "Night", "#3b4a50", "4px 50% 50% 50%"),
];
const KEY: &str = "beacon-theme";
const LIGHT: &str = "th-op";
const DARK: &str = "th-op-night";

fn storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

fn initial() -> String {
    let saved = storage()
        .and_then(|s| s.get_item(KEY).ok().flatten())
        .filter(|name| THEMES.iter().any(|(id, ..)| id == name));
    let wants_dark = window()
        .match_media("(prefers-color-scheme: dark)")
        .ok()
        .flatten()
        .is_some_and(|query| query.matches());
    saved.unwrap_or_else(|| (if wants_dark { DARK } else { LIGHT }).to_owned())
}

/// The theme as a signal; changing it repaints the page. Call once.
pub fn track() -> RwSignal<String> {
    let theme = RwSignal::new(initial());
    Effect::new(move |_| {
        let name = theme.get();
        if let Some(root) = document().document_element() {
            let list = root.class_list();
            for (id, ..) in THEMES {
                let _ = list.toggle_with_force(id, id == name);
            }
        }
        // The browser's own bars follow the page.
        if let Ok(Some(meta)) = document().query_selector(r#"meta[name="theme-color"]"#) {
            let colour = match name.as_str() {
                "th-op" => "#E9E7E2",
                "th-op-night" => "#0D0D0C",
                "th-lagoon" => "#f4fafb",
                "th-tangerine" => "#fff8f4",
                "th-night" => "#0f1416",
                _ => "#fdf7ff",
            };
            let _ = meta.set_attribute("content", colour);
        }
    });
    theme
}

/// Picks a theme and remembers it.
pub fn choose(theme: RwSignal<String>, name: &str) {
    theme.set(name.to_owned());
    if let Some(storage) = storage() {
        let _ = storage.set_item(KEY, name);
    }
}
