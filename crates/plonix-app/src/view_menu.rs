//! View › the screens ⌘1 to ⌘9 open, top to bottom as the sidebar lists
//! them. The sidebar's order is saved with the look (Settings › Appearance ›
//! Sidebar order, or a drag in the sidebar), so the items are slots: each
//! says, and opens, the screen at its place in the order saved right now.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use plonix_core::paths::Home;
use plonix_core::settings;
use tauri::menu::MenuItem;
use tauri::{AppHandle, Wry};

const PREFIX: &str = "go-";
/// The name each screen with a number key has in the menu.
const LABELS: [(&str, &str); 9] = [
    ("traffic", "Traffic"),
    ("bench", "Bench"),
    ("scope", "Scope"),
    ("map", "Map"),
    ("users", "Users"),
    ("access", "Access"),
    ("findings", "Findings"),
    ("agents", "Agents"),
    ("callbacks", "Callbacks"),
];

/// The nine items, and the screens they say.
static ITEMS: OnceLock<(Vec<MenuItem<Wry>>, Mutex<Vec<&'static str>>)> = OnceLock::new();

fn label(key: &str) -> &'static str {
    LABELS.iter().find(|(k, _)| *k == key).map_or("", |(_, l)| *l)
}

/// The screens in their order now.
fn order() -> Vec<&'static str> {
    match Home::resolve(None) {
        Ok(home) => settings::shortcut_screens(&home),
        Err(_) => settings::SHORTCUT_SCREENS.to_vec(),
    }
}

/// The nine items for the View menu.
pub fn items(app: &AppHandle) -> tauri::Result<Vec<MenuItem<Wry>>> {
    let keys = order();
    let mut items = Vec::new();
    for (i, key) in keys.iter().enumerate() {
        let n = i + 1;
        items.push(MenuItem::with_id(app, format!("{PREFIX}{n}"), label(key), true, Some(format!("CmdOrCtrl+{n}").as_str()))?);
    }
    let _ = ITEMS.set((items.clone(), Mutex::new(keys)));
    Ok(items)
}

/// Keeps the items' names in step with the saved order, which any window may change.
pub fn follow() {
    loop {
        if let Some((items, said)) = ITEMS.get() {
            let keys = order();
            let mut said = said.lock().unwrap();
            if *said != keys {
                for (item, key) in items.iter().zip(&keys) {
                    let _ = item.set_text(label(key));
                }
                *said = keys;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// What the page runs for one of the items: None when `id` is not one.
pub fn script(id: &str) -> Option<String> {
    let n: usize = id.strip_prefix(PREFIX)?.parse().ok()?;
    let key = *order().get(n.checked_sub(1)?)?;
    Some(format!("window.plonix && plonix.go('{key}')"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_screen_with_a_key_has_a_name() {
        for key in settings::SHORTCUT_SCREENS {
            assert!(!label(key).is_empty(), "{key}");
        }
        assert_eq!(script("go-0"), None);
        assert_eq!(script("go-10"), None);
        assert_eq!(script("go-traffic"), None);
    }
}
