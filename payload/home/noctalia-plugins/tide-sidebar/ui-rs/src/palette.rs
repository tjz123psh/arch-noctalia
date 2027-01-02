// Palette bridge: turn Noctalia's generated GTK colours into sidebar tokens.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

#[derive(Clone, Debug)]
pub struct PaletteState {
    pub css: String,
    pub tokens: BTreeMap<String, String>,
    pub dark: bool,
}

impl PaletteState {
    pub fn accent_rgb(&self) -> (f64, f64, f64) {
        let value = self
            .tokens
            .get("t_accent")
            .map(String::as_str)
            .unwrap_or("#e8a08c");
        parse_hex(value)
            .map(|c| (c.r / 255.0, c.g / 255.0, c.b / 255.0))
            .unwrap_or((0.91, 0.63, 0.55))
    }
}

pub fn default_palette_candidates() -> Vec<PathBuf> {
    let cfg = gtk4::glib::user_config_dir();
    vec![
        cfg.join("gtk-4.0").join("noctalia.css"),
        cfg.join("gtk-3.0").join("noctalia.css"),
    ]
}

fn fallback(name: &str) -> &'static str {
    match name {
        "window_bg_color" => "#161311",
        "window_fg_color" => "#efe6dc",
        "card_bg_color" => "#211d19",
        "popover_bg_color" => "#211d19",
        "view_bg_color" => "#161311",
        "accent_bg_color" => "#e8a08c",
        "accent_fg_color" => "#2b1210",
        "error_bg_color" => "#f2b8b5",
        "error_fg_color" => "#690005",
        _ => "#888888",
    }
}

pub fn parse_hex(value: &str) -> Option<Rgb> {
    let mut s = value.trim().trim_end_matches(';');
    if let Some(rest) = s.strip_prefix('#') {
        s = rest;
    }
    let expanded = if s.len() == 3 {
        let mut out = String::with_capacity(6);
        for ch in s.chars() {
            out.push(ch);
            out.push(ch);
        }
        out
    } else if s.len() == 6 || s.len() == 8 {
        s[..6].to_string()
    } else {
        return None;
    };
    if !expanded.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&expanded[0..2], 16).ok()? as f64;
    let g = u8::from_str_radix(&expanded[2..4], 16).ok()? as f64;
    let b = u8::from_str_radix(&expanded[4..6], 16).ok()? as f64;
    Some(Rgb { r, g, b })
}

pub fn read_defines(paths: &[PathBuf]) -> BTreeMap<String, String> {
    for path in paths {
        if let Ok(text) = fs::read_to_string(path) {
            let mut out = BTreeMap::new();
            for line in text.lines() {
                let trimmed = line.trim();
                let Some(rest) = trimmed.strip_prefix("@define-color") else {
                    continue;
                };
                let rest = rest.trim_start();
                let mut parts = rest.split_whitespace();
                let (Some(name), Some(val_raw)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let val = val_raw.trim_end_matches(';');
                if name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    && val.starts_with('#')
                    && parse_hex(val).is_some()
                    && val_raw.ends_with(';')
                {
                    out.insert(name.to_string(), val.to_string());
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
    }
    BTreeMap::new()
}

fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}

fn hex(c: Rgb) -> String {
    let r = clamp(c.r.round(), 0.0, 255.0) as u8;
    let g = clamp(c.g.round(), 0.0, 255.0) as u8;
    let b = clamp(c.b.round(), 0.0, 255.0) as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn rgba(c: Rgb, a: f64) -> String {
    let r = clamp(c.r.round(), 0.0, 255.0) as u8;
    let g = clamp(c.g.round(), 0.0, 255.0) as u8;
    let b = clamp(c.b.round(), 0.0, 255.0) as u8;
    format!("rgba({r}, {g}, {b}, {a})")
}

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    Rgb {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
    }
}

pub fn luminance(c: Rgb) -> f64 {
    let f = |v: f64| {
        let v = v / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
}

fn boost(color: Rgb, sat_gain: f64, light_shift: f64) -> Rgb {
    let r = color.r / 255.0;
    let g = color.g / 255.0;
    let b = color.b / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let mut h = 0.0;
    let mut s = 0.0;
    let l = (max + min) / 2.0;
    let d = max - min;
    if d != 0.0 {
        s = d / (1.0 - (2.0 * l - 1.0).abs());
        h = if (max - r).abs() < f64::EPSILON {
            ((g - b) / d) % 6.0
        } else if (max - g).abs() < f64::EPSILON {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        } * 60.0;
        if h < 0.0 {
            h += 360.0;
        }
    }
    let s2 = clamp(s * sat_gain, 0.0, 1.0);
    let l2 = clamp(l + light_shift, 0.0, 1.0);
    let c = (1.0 - (2.0 * l2 - 1.0).abs()) * s2;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = l2 - c / 2.0;
    let (rr, gg, bb) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    Rgb {
        r: (rr + m) * 255.0,
        g: (gg + m) * 255.0,
        b: (bb + m) * 255.0,
    }
}

pub fn build_tokens(defines: &BTreeMap<String, String>, blurred: bool) -> (BTreeMap<String, String>, bool) {
    let pick = |name: &str| {
        defines
            .get(name)
            .and_then(|v| parse_hex(v))
            .or_else(|| parse_hex(fallback(name)))
            .unwrap()
    };
    let bg = pick("window_bg_color");
    let fg = pick("window_fg_color");
    let card = defines
        .get("card_bg_color")
        .and_then(|v| parse_hex(v))
        .unwrap_or_else(|| mix(bg, fg, 0.06));
    let popover = defines
        .get("popover_bg_color")
        .and_then(|v| parse_hex(v))
        .unwrap_or(card);
    let accent_raw = pick("accent_bg_color");
    let accent_fg = defines
        .get("accent_fg_color")
        .and_then(|v| parse_hex(v))
        .unwrap_or(bg);
    let danger_surface = defines
        .get("error_bg_color")
        .and_then(|v| parse_hex(v))
        .unwrap_or(Rgb { r: 242.0, g: 184.0, b: 181.0 });
    let danger_on_surface = defines
        .get("error_fg_color")
        .and_then(|v| parse_hex(v))
        .unwrap_or(Rgb { r: 0x69 as f64, g: 0.0, b: 0x05 as f64 });

    let dark = luminance(bg) < 0.35;
    let danger = if dark { danger_surface } else { danger_on_surface };
    let away = if dark { fg } else { Rgb { r: 0.0, g: 0.0, b: 0.0 } };
    let surf0 = mix(bg, away, if dark { 0.045 } else { 0.03 });
    let surf1 = mix(card, away, if dark { 0.085 } else { 0.02 });
    let surf2 = mix(card, away, if dark { 0.16 } else { 0.05 });
    let line = mix(bg, away, if dark { 0.16 } else { 0.10 });
    let line_strong = mix(bg, away, if dark { 0.26 } else { 0.18 });
    let accent = boost(accent_raw, 1.18, 0.0);
    let success = if dark {
        Rgb { r: 0x6f as f64, g: 0xd0 as f64, b: 0x9b as f64 }
    } else {
        Rgb { r: 0x1f as f64, g: 0x63 as f64, b: 0x3f as f64 }
    };
    let warning = if dark {
        Rgb { r: 0xe3 as f64, g: 0xb3 as f64, b: 0x41 as f64 }
    } else {
        Rgb { r: 0x9a as f64, g: 0x6a as f64, b: 0.0 }
    };
    let white = Rgb { r: 255.0, g: 255.0, b: 255.0 };
    let black = Rgb { r: 0.0, g: 0.0, b: 0.0 };
    let warm_shadow = Rgb { r: 60.0, g: 40.0, b: 30.0 };

    let highlight = if dark { rgba(white, 0.055) } else { rgba(white, 0.65) };
    let body = if dark { 0.0 } else { 0.12 };
    let shell_ink = mix(bg, fg, if dark { 0.11 } else { 0.03 });
    let shell_alpha = ((if blurred { 0.72f64 } else { 0.97f64 }) + body).min(0.99);
    let card_alpha = ((if blurred { 0.97f64 } else { 0.99f64 }) + body).min(0.99);
    let rail_alpha = ((if blurred { 0.20f64 } else { 0.94f64 }) + body).min(0.99);
    let read_alpha = if blurred { 0.92 } else { 1.0 };

    let mut t = BTreeMap::new();
    let mut set = |k: &str, v: String| { t.insert(k.to_string(), v); };

    set("t_bg", hex(bg));
    set("t_surf0", hex(surf0));
    set("t_surf1", hex(surf1));
    set("t_surf2", hex(surf2));
    set("t_popover", hex(popover));
    set("t_fg", hex(fg));
    set("t_fg_dim", hex(mix(fg, bg, 0.34)));
    set("t_fg_faint", hex(mix(fg, bg, if dark { 0.52 } else { 0.56 })));
    set("t_border", rgba(line, 0.9));
    set("t_border_strong", rgba(line_strong, 0.95));
    set("t_accent", hex(accent));
    set("t_accent_fg", hex(accent_fg));
    set("t_accent_soft", rgba(accent, 0.16));
    set("t_accent_ghost", rgba(accent, 0.08));
    set("t_accent_line", rgba(accent, 0.55));
    set("t_danger", hex(danger));
    set("t_danger_soft", rgba(danger, 0.16));
    set("t_success", hex(success));
    set("t_success_soft", rgba(success, 0.16));
    set("t_warning", hex(warning));
    set("t_highlight", highlight);
    set("t_glass", rgba(shell_ink, shell_alpha));
    set("t_glass_card", rgba(surf1, card_alpha));
    set("t_glass_rail", rgba(surf0, rail_alpha));
    set("t_glass_read", rgba(surf1, read_alpha));
    set("t_sheen", if dark { rgba(white, 0.012) } else { rgba(white, 0.25) });
    set("t_vignette", if dark { rgba(black, 0.16) } else { rgba(warm_shadow, 0.05) });
    set("t_mod_tools", hex(accent));
    set("t_mod_windows", hex(mix(accent, fg, if dark { 0.42 } else { 0.35 })));
    set("t_group", if dark { rgba(white, 0.085) } else { rgba(white, 0.88) });
    set("t_field", if dark { rgba(black, 0.22) } else { rgba(black, 0.045) });
    set("t_field_hover", if dark { rgba(white, 0.085) } else { rgba(black, 0.075) });
    set("t_op_bg", if dark { rgba(white, 0.04) } else { rgba(black, 0.035) });
    set("t_row_hover", if dark { rgba(white, 0.04) } else { rgba(black, 0.035) });
    set("t_row_active", if dark { rgba(white, 0.085) } else { rgba(black, 0.07) });
    set("t_separator", if dark { rgba(white, 0.075) } else { rgba(black, 0.14) });
    set("t_data", rgba(fg, 0.22));
    set("t_key", if dark { rgba(mix(surf2, fg, 0.05), 0.72) } else { hex(mix(card, white, 0.62)) });
    set("t_key_border", if dark { rgba(line, 0.9) } else { rgba(black, 0.14) });
    set("t_shadow", if dark { rgba(black, 0.45) } else { rgba(warm_shadow, 0.12) });
    set("t_shadow_lift", if dark { rgba(black, 0.55) } else { rgba(warm_shadow, 0.20) });
    set("t_shadow_soft", if dark { rgba(black, 0.28) } else { rgba(warm_shadow, 0.07) });
    (t, dark)
}

pub fn css_prelude(tokens: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (name, value) in tokens {
        out.push_str("@define-color ");
        out.push_str(name);
        out.push(' ');
        out.push_str(value);
        out.push_str(";\n");
    }
    out
}

pub fn palette_for(config_path: Option<&Path>) -> PaletteState {
    let paths = match config_path {
        Some(p) => vec![p.to_path_buf()],
        None => default_palette_candidates(),
    };
    let defines = read_defines(&paths);
    let blurred = std::env::var_os("NIRI_SOCKET").is_some_and(|v| !v.is_empty());
    let (tokens, dark) = build_tokens(&defines, blurred);
    let css = css_prelude(&tokens);
    PaletteState { css, tokens, dark }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_rgba(value: &str) -> (Rgb, f64) {
        if let Some(rgb) = parse_hex(value) {
            return (rgb, 1.0);
        }
        let inner = value
            .trim()
            .strip_prefix("rgba(")
            .or_else(|| value.trim().strip_prefix("rgb("))
            .unwrap()
            .trim_end_matches(')');
        let nums: Vec<f64> = inner.split(',').map(|s| s.trim().parse().unwrap()).collect();
        (Rgb { r: nums[0], g: nums[1], b: nums[2] }, *nums.get(3).unwrap_or(&1.0))
    }

    fn composite(fg: (Rgb, f64), bg: Rgb) -> Rgb {
        Rgb {
            r: fg.0.r * fg.1 + bg.r * (1.0 - fg.1),
            g: fg.0.g * fg.1 + bg.g * (1.0 - fg.1),
            b: fg.0.b * fg.1 + bg.b * (1.0 - fg.1),
        }
    }

    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let la = luminance(a);
        let lb = luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    fn check_palette(label: &str, pairs: &[(&str, &str)], expect_dark: bool) {
        let mut defines = BTreeMap::new();
        for (k, v) in pairs {
            defines.insert((*k).to_string(), (*v).to_string());
        }
        let (tokens, dark) = build_tokens(&defines, true);
        assert_eq!(dark, expect_dark, "{label}: wrong dark detection");
        let bg = parse_hex(&tokens["t_bg"]).unwrap();
        let card = composite(parse_rgba(&tokens["t_glass_card"]), bg);
        let fg = parse_hex(&tokens["t_fg"]).unwrap();
        let dim = parse_hex(&tokens["t_fg_dim"]).unwrap();
        let danger = parse_hex(&tokens["t_danger"]).unwrap();
        let accent = parse_hex(&tokens["t_accent"]).unwrap();
        let accent_fg = parse_hex(&tokens["t_accent_fg"]).unwrap();
        let success = parse_hex(&tokens["t_success"]).unwrap();
        let success_badge = composite(parse_rgba(&tokens["t_success_soft"]), card);

        assert!(contrast(fg, card) >= 7.0, "{label}: fg < 7:1");
        assert!(contrast(dim, card) >= 4.5, "{label}: dim < 4.5:1");
        assert!(contrast(danger, card) >= 4.5, "{label}: danger < 4.5:1");
        assert!(contrast(accent_fg, accent) >= 4.5, "{label}: accent_fg < 4.5:1");
        assert!(
            contrast(success, success_badge) >= 4.5,
            "{label}: lap-fastest success on soft badge {:.2}:1 < 4.5:1",
            contrast(success, success_badge)
        );
    }

    #[test]
    fn dark_light_and_fallback_meet_wcag() {
        check_palette(
            "dark",
            &[
                ("window_bg_color", "#111318"),
                ("window_fg_color", "#e1e2e9"),
                ("card_bg_color", "#1d2024"),
                ("popover_bg_color", "#1d2024"),
                ("accent_bg_color", "#a5c8ff"),
                ("accent_fg_color", "#00315e"),
                ("error_bg_color", "#ffb4ab"),
                ("error_fg_color", "#690005"),
            ],
            true,
        );
        check_palette(
            "light",
            &[
                ("window_bg_color", "#f6f1e7"),
                ("window_fg_color", "#2f2a25"),
                ("card_bg_color", "#fffaf1"),
                ("popover_bg_color", "#fffaf1"),
                ("accent_bg_color", "#8a5a3a"),
                ("accent_fg_color", "#fff8f2"),
                ("error_bg_color", "#ffdad6"),
                ("error_fg_color", "#410002"),
            ],
            false,
        );
        check_palette("fallback", &[], true);
    }
}
