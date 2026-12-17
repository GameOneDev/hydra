# Hydra patches to gpui_ce_macos 0.3.0

Base: gpui_ce_macos 0.3.0 from crates.io (GPUI's macOS platform: the app,
windows, events, displays), unchanged except for what is listed here. The
root `Cargo.toml` points `[patch.crates-io]` at this folder and excludes it
from the workspace. Same license (Apache-2.0, `LICENSE-APACHE`).

## src/platform.rs

`did_finish_launching` ran the app's finish-launching callback inside
`if let Some(callback) = platform.0.lock().finish_launching.take() { … }`.
The lock guard is a temporary of the `if let` scrutinee, which edition 2024
still keeps alive through the body (it drops it only before an `else`), so
the platform lock was held while the callback ran. Hydra opens its main
window in that callback, and `MacPlatform::open_window` takes the same
(non-reentrant) lock: the main thread waited on itself forever. On a Mac
the app showed a Dock icon and no window, its background threads still
running (a `sample` of the process showed the main thread in
`open_window` → `RawMutex::lock_slow`). The callback is now taken out of
the lock first and called after the guard is dropped.

`handle_menu_item` and `validate_menu_item` kept their named guard alive
when the item's tag had no action (Hydra sets no menus, so `menu_actions` is
empty) and then locked again to put the callback back: the same self-deadlock.
Both now take the callback and the action under a scoped guard and release
it on every path.

## src/window.rs

`start_window_move` held the window-state lock across
`performWindowDragWithEvent:`, whose window callbacks (`windowDidMove:`, the
titlebar's opaque rect) lock it too. The native window is now read under a
scoped guard and the drag runs without it. (Found by an audit for the bug
above; the drag's re-entry wasn't confirmed, the change is cheap hardening.)
