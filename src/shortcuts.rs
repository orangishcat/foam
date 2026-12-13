//! Single application shortcut router.
//!
//! Shortcuts are declared once in the menu data (`MenubarData`) and in the
//! static tab list below. Native menu items no longer register key
//! accelerators: the router handles keys only for events winit delivers, which
//! means the Slint window owns keyboard focus. A focused child webview gets its
//! keys natively and never reaches this code.

use slint::winit_030::winit::{
    event::{ElementState, KeyEvent, WindowEvent},
    keyboard::{Key, ModifiersState, NamedKey},
};
use slint::{ComponentHandle, Keys, Model, Weak};

use crate::{AppWindow, AttachmentMenu, MenubarData, NewEventUi, Screen, UiState};

pub struct Router {
    ui: Weak<AppWindow>,
    modifiers: ModifiersState,
}

impl Router {
    pub fn new(ui: Weak<AppWindow>) -> Self {
        Self {
            ui,
            modifiers: ModifiersState::empty(),
        }
    }

    /// Handle a winit window event. Returns true when the shortcut was handled
    /// and must not reach Slint.
    pub fn handle_event(&mut self, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
                false
            }
            WindowEvent::Focused(false) => {
                self.modifiers = ModifiersState::empty();
                false
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                let Some(keys) = self.keys(event) else {
                    return false;
                };
                self.dispatch(&keys)
            }
            _ => false,
        }
    }

    fn keys(&self, event: &KeyEvent) -> Option<Keys> {
        // Slint treats named keys as possibly shift-dependent, so digits must be
        // spelled as `Digit1` rather than as the literal `"1"`. Letters are
        // shift-independent and work as literal characters.
        let key = match &event.logical_key {
            Key::Character(text) if text.len() == 1 && text.chars().all(|c| c.is_ascii_digit()) => {
                digit_key_name(text)?.to_owned()
            }
            Key::Character(text) => text.to_lowercase(),
            Key::Named(named) => named_key_name(*named)?.to_owned(),
            _ => return None,
        };
        let mut parts = Vec::with_capacity(5);
        let apple = cfg!(target_os = "macos");
        let command = if apple {
            self.modifiers.super_key()
        } else {
            self.modifiers.control_key()
        };
        let meta = if apple {
            self.modifiers.control_key()
        } else {
            self.modifiers.super_key()
        };
        if command {
            parts.push("Control");
        }
        if self.modifiers.alt_key() {
            parts.push("Alt");
        }
        if self.modifiers.shift_key() {
            parts.push("Shift");
        }
        if meta {
            parts.push("Meta");
        }
        parts.push(key.as_str());
        Keys::from_parts(parts).ok()
    }

    fn dispatch(&self, keys: &Keys) -> bool {
        let Some(ui) = self.ui.upgrade() else {
            return false;
        };
        let screen = ui.global::<UiState>().get_screen();
        if screen == Screen::Onboarding {
            if let Some(action) = edit_action(keys) {
                ui.invoke_edit_onboarding_input(action);
                return true;
            }
            return false;
        }

        let attachment = ui.global::<AttachmentMenu>().get_visible();
        let dialog = ui.global::<NewEventUi>().get_visible();
        if !dialog {
            let items = ui.global::<MenubarData>().get_items();
            for (index, item) in items.iter().enumerate() {
                if item.enabled && item.shortcut == *keys {
                    ui.invoke_activate_action(index as i32);
                    return true;
                }
            }
        }
        if !attachment
            && !dialog
            && let Some(command) = static_shortcut(keys)
        {
            match command {
                StaticShortcut::Navigate(target) => ui.invoke_navigate_sidebar(target),
                StaticShortcut::Step(delta) => ui.invoke_step_sidebar(delta),
            }
            return true;
        }
        false
    }
}

enum StaticShortcut {
    Navigate(i32),
    Step(i32),
}

fn static_shortcut(keys: &Keys) -> Option<StaticShortcut> {
    for digit in 1..=9 {
        let Some(key) = digit_key_name(&digit.to_string()) else {
            continue;
        };
        if Keys::from_parts(["Control", key]).is_ok_and(|expected| expected == *keys) {
            return Some(StaticShortcut::Navigate(digit - 1));
        }
    }
    for (key, delta) in [("UpArrow", -1), ("DownArrow", 1)] {
        if Keys::from_parts(["Control", "Alt", key]).is_ok_and(|expected| expected == *keys) {
            return Some(StaticShortcut::Step(delta));
        }
    }
    None
}

fn edit_action(keys: &Keys) -> Option<i32> {
    for (parts, action) in [
        (&["Control", "X"][..], 0),
        (&["Control", "C"][..], 1),
        (&["Control", "V"][..], 2),
        (&["Control", "A"][..], 3),
    ] {
        if Keys::from_parts(parts.iter().copied()).is_ok_and(|expected| expected == *keys) {
            return Some(action);
        }
    }
    None
}

fn digit_key_name(text: &str) -> Option<&'static str> {
    Some(match text {
        "0" => "Digit0",
        "1" => "Digit1",
        "2" => "Digit2",
        "3" => "Digit3",
        "4" => "Digit4",
        "5" => "Digit5",
        "6" => "Digit6",
        "7" => "Digit7",
        "8" => "Digit8",
        "9" => "Digit9",
        _ => return None,
    })
}

fn named_key_name(key: NamedKey) -> Option<&'static str> {
    Some(match key {
        NamedKey::ArrowUp => "UpArrow",
        NamedKey::ArrowDown => "DownArrow",
        NamedKey::ArrowLeft => "LeftArrow",
        NamedKey::ArrowRight => "RightArrow",
        NamedKey::Escape => "Escape",
        NamedKey::Enter => "Return",
        NamedKey::Tab => "Tab",
        NamedKey::Space => "Space",
        NamedKey::Backspace => "Backspace",
        NamedKey::Delete => "Delete",
        NamedKey::Home => "Home",
        NamedKey::End => "End",
        NamedKey::PageUp => "PageUp",
        NamedKey::PageDown => "PageDown",
        NamedKey::Insert => "Insert",
        _ => return None,
    })
}
