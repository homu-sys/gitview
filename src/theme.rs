use std::fs;

use ratatui::style::Color;

use crate::paths::{home_dir, state_dir};

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub(crate) accent: Color,
    pub(crate) accent_dim: Color,
    pub(crate) on_accent: Color,
    pub(crate) text: Color,
    pub(crate) text_bright: Color,
    pub(crate) muted: Color,
    pub(crate) selection_bg: Color,
    pub(crate) folder: Color,
    pub(crate) markdown: Color,
    pub(crate) rust: Color,
    pub(crate) image: Color,
    pub(crate) code: Color,
    pub(crate) config: Color,
    pub(crate) warning: Color,
}

impl Theme {
    pub(crate) fn detect() -> Self {
        matugen_theme()
            .or_else(kitty_theme)
            .unwrap_or_else(Self::neutral)
    }

    fn neutral() -> Self {
        let surface = Color::Rgb(20, 22, 18);
        let text = Color::Rgb(226, 230, 220);
        let accent = Color::Rgb(196, 218, 166);
        Self {
            accent,
            accent_dim: blend(accent, surface, 0.62),
            on_accent: Color::Black,
            text,
            text_bright: Color::Rgb(245, 247, 240),
            muted: blend(text, surface, 0.62),
            selection_bg: blend(accent, surface, 0.80),
            folder: accent,
            markdown: Color::Rgb(222, 232, 196),
            rust: Color::Rgb(226, 160, 144),
            image: Color::Rgb(196, 218, 166),
            code: Color::Rgb(180, 210, 160),
            config: Color::Rgb(210, 204, 168),
            warning: Color::Rgb(238, 184, 142),
        }
    }
}

fn matugen_theme() -> Option<Theme> {
    let path = state_dir().join("quickshell/generated/colors.json");
    let text = fs::read_to_string(path).ok()?;
    let surface = json_color(&text, "surface")?;
    let text_color =
        json_color(&text, "on_background").or_else(|| json_color(&text, "on_surface"))?;
    let text_bright = json_color(&text, "on_surface").unwrap_or(text_color);
    let primary = json_color(&text, "primary")?;
    let secondary = json_color(&text, "secondary").unwrap_or(primary);
    let error = json_color(&text, "error_container")
        .or_else(|| json_color(&text, "error"))
        .unwrap_or(primary);
    let primary_container = json_color(&text, "primary_container").unwrap_or(primary);
    let secondary_container = json_color(&text, "secondary_container").unwrap_or(secondary);
    let outline_variant = json_color(&text, "outline_variant").unwrap_or(secondary);
    let on_primary = json_color(&text, "on_primary").unwrap_or(Color::Black);

    Some(Theme {
        accent: primary,
        accent_dim: blend(primary, surface, 0.62),
        on_accent: on_primary,
        text: text_color,
        text_bright,
        muted: blend(text_color, surface, 0.62),
        selection_bg: blend(primary, surface, 0.80),
        folder: primary,
        markdown: secondary,
        rust: error,
        image: secondary_container,
        code: primary_container,
        config: outline_variant,
        warning: error,
    })
}

fn kitty_theme() -> Option<Theme> {
    for path in [
        home_dir().join(".config/kitty/themes/Matugen.conf"),
        home_dir().join(".config/kitty/current-theme.conf"),
    ] {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        let Some(surface) = conf_color(&text, "background") else {
            continue;
        };
        let Some(text_color) = conf_color(&text, "foreground") else {
            continue;
        };
        let accent = conf_color(&text, "color2")
            .or_else(|| conf_color(&text, "color4"))
            .unwrap_or(Color::Rgb(196, 218, 166));
        let secondary = conf_color(&text, "color3").unwrap_or(accent);
        let error = conf_color(&text, "color1").unwrap_or(accent);

        return Some(Theme {
            accent,
            accent_dim: blend(accent, surface, 0.62),
            on_accent: Color::Black,
            text: text_color,
            text_bright: text_color,
            muted: blend(text_color, surface, 0.62),
            selection_bg: blend(accent, surface, 0.80),
            folder: accent,
            markdown: secondary,
            rust: error,
            image: conf_color(&text, "color5").unwrap_or(secondary),
            code: conf_color(&text, "color10").unwrap_or(accent),
            config: conf_color(&text, "color11").unwrap_or(secondary),
            warning: error,
        });
    }
    None
}

fn json_color(text: &str, key: &str) -> Option<Color> {
    let needle = format!("\"{key}\"");
    let rest = &text[text.find(&needle)? + needle.len()..];
    let rest = &rest[rest.find('#')? + 1..];
    let end = rest
        .find(|character: char| !character.is_ascii_hexdigit())
        .unwrap_or(rest.len());
    parse_hex(rest.get(..end.min(6))?)
}

fn conf_color(text: &str, key: &str) -> Option<Color> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some(key) {
            return parts.next().and_then(parse_hex);
        }
    }
    None
}

fn parse_hex(value: &str) -> Option<Color> {
    let value = value.trim().trim_start_matches('#');
    let hex = value.get(..6)?;
    let red = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let green = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::Rgb(red, green, blue))
}

fn blend(from: Color, to: Color, amount: f32) -> Color {
    let (Color::Rgb(from_r, from_g, from_b), Color::Rgb(to_r, to_g, to_b)) = (from, to) else {
        return from;
    };
    let amount = amount.clamp(0.0, 1.0);
    let mix = |from: u8, to: u8| (from as f32 * (1.0 - amount) + to as f32 * amount).round() as u8;
    Color::Rgb(mix(from_r, to_r), mix(from_g, to_g), mix(from_b, to_b))
}
