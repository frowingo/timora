//! Shows the shortcut of a command.

use gpui_kit::{
    Action, IntoElement, Keystroke, ParentElement as _, Styled as _, Window,
    component::{h_flex, kbd::Kbd},
};

/// `⇧⌘N` on macOS, `Ctrl+Shift+N` elsewhere.
pub fn text(action: &dyn Action, window: &Window) -> Option<String> {
    let binding = window.highest_precedence_binding_for_action(action)?;
    let key = binding.keystrokes().first()?;
    Some(Kbd::format(&Keystroke {
        modifiers: *key.modifiers(),
        key: key.key().into(),
        key_char: None,
    }))
}

/// One box for each key.
pub fn boxes(action: &dyn Action, window: &Window) -> Option<impl IntoElement + use<>> {
    let text = text(action, window)?;
    let keys: Vec<String> = match text.contains('+') {
        true => text.split('+').map(str::to_owned).collect(),
        // `F5` is one key.
        false if text.is_ascii() => vec![text],
        false => text.chars().map(String::from).collect(),
    };
    Some(h_flex().gap_1().children(keys.into_iter().map(Kbd::label)))
}
