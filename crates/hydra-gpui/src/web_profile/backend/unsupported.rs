//! Fork: macOS, which upstream doesn't build, has no embedded web view here.
//! `web_profile::enabled` is false there, so the built-in profile shows and
//! nothing below runs; it only lets the page compile.

use gpui::{
    App, Bounds, CursorStyle, Keystroke, Modifiers, MouseButton, Pixels, ScrollDelta, Window,
};

pub fn open(_url: &str, _script: &str, _cx: &mut App) {}

pub fn evaluate(_script: &str) {}

pub fn paint(_bounds: Bounds<Pixels>, _window: &mut Window) {}

pub fn cursor() -> CursorStyle {
    CursorStyle::Arrow
}

pub fn set_frame(_frame: Bounds<Pixels>, _window: &mut Window) {}

pub fn show(_cx: &mut App) {}

pub fn hide(_cx: &mut App) {}

pub fn mouse_move(_position: (f32, f32), _modifiers: &Modifiers) {}

pub fn leave() {}

pub fn mouse_button(
    _position: (f32, f32),
    _button: MouseButton,
    _down: bool,
    _modifiers: &Modifiers,
) {
}

pub fn scroll(_position: (f32, f32), _delta: ScrollDelta, _modifiers: &Modifiers) {}

pub fn focus(_focused: bool) {}

pub fn key(_keystroke: &Keystroke, _down: bool) {}
