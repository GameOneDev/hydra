//! The window's own background: what shows through where the theme's CSS
//! leaves the window transparent.
//!
//! A theme picks it with a custom property on the root element:
//!
//! ```css
//! :root {
//!   --hydra-window-material: mica;
//! }
//! ```
//!
//! A custom property is valid CSS everywhere, so the theme still loads in a
//! browser (and the Electron app), which ignore it. Values:
//!
//! | Value | The window |
//! |---|---|
//! | `opaque` (default) | Hydra's own background, nothing behind the window shows |
//! | `transparent` | the desktop shows through, unblurred |
//! | `blur` (`acrylic`) | the desktop shows through, blurred (Acrylic on Windows, vibrancy on macOS, the compositor's blur on Linux where it has one) |
//! | `mica` | Windows 11's Mica (the wallpaper, heavily blurred and tinted); `blur` elsewhere |
//! | `mica-alt` | Windows 11's Mica Alt (more tinted, for tabbed windows); `blur` elsewhere |
//!
//! Anything but `opaque` drops Hydra's opaque window color: the theme's
//! `html` / `body` / `#root` / `main` backgrounds (and its panels, the
//! sidebar and title bar) decide how much of the material shows, so a
//! theme makes them transparent or translucent itself, e.g.
//! `body { background: rgba(0, 0, 0, 0.35); }`.

/// The window's background material a theme asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WindowMaterial {
    #[default]
    Opaque,
    Transparent,
    Blur,
    Mica,
    MicaAlt,
}

/// The custom property a theme sets on `:root` / `html`.
pub const PROPERTY: &str = "--hydra-window-material";

impl WindowMaterial {
    /// Parses a value of [`PROPERTY`] (case-insensitive, `!important` and
    /// quotes allowed). An unknown value is None: the window stays opaque.
    pub fn parse(value: &str) -> Option<WindowMaterial> {
        let v = value
            .replace("!important", "")
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .trim()
            .to_ascii_lowercase();
        Some(match v.as_str() {
            "opaque" | "none" | "solid" => WindowMaterial::Opaque,
            "transparent" => WindowMaterial::Transparent,
            "blur" | "blurred" | "acrylic" => WindowMaterial::Blur,
            "mica" => WindowMaterial::Mica,
            "mica-alt" | "mica_alt" | "micaalt" | "tabbed" => WindowMaterial::MicaAlt,
            _ => return None,
        })
    }

    /// Whether the window lets what is behind it show.
    pub fn is_transparent(self) -> bool {
        self != WindowMaterial::Opaque
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_values() {
        assert_eq!(WindowMaterial::parse("mica"), Some(WindowMaterial::Mica));
        assert_eq!(
            WindowMaterial::parse(" Mica-Alt !important"),
            Some(WindowMaterial::MicaAlt)
        );
        assert_eq!(
            WindowMaterial::parse("'acrylic'"),
            Some(WindowMaterial::Blur)
        );
        assert_eq!(
            WindowMaterial::parse("transparent"),
            Some(WindowMaterial::Transparent)
        );
        assert_eq!(
            WindowMaterial::parse("opaque"),
            Some(WindowMaterial::Opaque)
        );
        assert_eq!(WindowMaterial::parse("glass"), None);
    }

    fn material(css: &str) -> WindowMaterial {
        crate::ThemeStyles::compute(&crate::css::parse(css)).window_material()
    }

    #[test]
    fn the_theme_sets_it_on_the_root() {
        assert_eq!(material("body { color: red; }"), WindowMaterial::Opaque);
        assert_eq!(
            material(":root { --hydra-window-material: mica; }"),
            WindowMaterial::Mica
        );
        assert_eq!(
            material("html { --hydra-window-material: acrylic; }"),
            WindowMaterial::Blur
        );
        // through a variable, and body over the root
        assert_eq!(
            material(":root { --glass: mica-alt; --hydra-window-material: var(--glass); }"),
            WindowMaterial::MicaAlt
        );
        assert_eq!(
            material(
                ":root { --hydra-window-material: mica; } \
                 body { --hydra-window-material: transparent; }"
            ),
            WindowMaterial::Transparent
        );
        // set deeper than body: not the window's
        assert_eq!(
            material(".sidebar { --hydra-window-material: mica; }"),
            WindowMaterial::Opaque
        );
    }
}
