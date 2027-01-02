// Palette bridge: turn Noctalia's generated GTK colours into cpui Color + Theme tokens.
// Matches native/palette.js glass opacity (0.72 under niri xray blur) and contrast tokens.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use cpui::{Color, Theme};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

#[derive(Clone, Debug)]
pub struct Palette {
    pub dark: bool,
    pub fg: Color,
    pub fg_dim: Color,
    pub fg_faint: Color,
    pub border: Color,
    pub border_strong: Color,
    pub accent: Color,
    pub accent_fg: Color,
    pub accent_soft: Color,
    pub accent_ghost: Color,
    pub accent_line: Color,
    pub danger: Color,
    pub danger_soft: Color,
    pub success: Color,
    pub success_soft: Color,
    pub warning: Color,
    pub glass: Color,
    pub glass_card: Color,
    pub glass_read: Color,
    pub popover: Color,
    pub sheen: Color,
    pub vignette: Color,
    pub highlight: Color,
    pub group: Color,
    pub field: Color,
    pub field_hover: Color,
    pub op_bg: Color,
    pub row_hover: Color,
    pub row_active: Color,
    pub separator: Color,
    pub data: Color,
    pub key_bg: Color,
    pub key_border: Color,
    pub mod_tools: Color,
    pub mod_windows: Color,
}

pub fn user_config_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg);
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".config");
    }
    PathBuf::from(".config")
}

pub fn user_cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg);
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".cache");
    }
    PathBuf::from("/tmp")
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn default_palette_candidates() -> Vec<PathBuf> {
    let cfg = user_config_dir();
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
                if name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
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

fn to_color(c: Rgb, a: f64) -> Color {
    Color {
        r: clamp(c.r / 255.0, 0.0, 1.0) as f32,
        g: clamp(c.g / 255.0, 0.0, 1.0) as f32,
        b: clamp(c.b / 255.0, 0.0, 1.0) as f32,
        a: clamp(a, 0.0, 1.0) as f32,
    }
}

fn hex_str(c: Rgb) -> String {
    let r = clamp(c.r.round(), 0.0, 255.0) as u8;
    let g = clamp(c.g.round(), 0.0, 255.0) as u8;
    let b = clamp(c.b.round(), 0.0, 255.0) as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn rgba_str(c: Rgb, a: f64) -> String {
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

pub fn build_palette(
    defines: &BTreeMap<String, String>,
    blurred: bool,
) -> (Palette, BTreeMap<String, String>) {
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
    let accent_raw = pick("accent_bg_color");
    let accent_fg = defines
        .get("accent_fg_color")
        .and_then(|v| parse_hex(v))
        .unwrap_or(bg);
    let danger_surface = defines
        .get("error_bg_color")
        .and_then(|v| parse_hex(v))
        .unwrap_or(Rgb {
            r: 242.0,
            g: 184.0,
            b: 181.0,
        });
    let danger_on_surface = defines
        .get("error_fg_color")
        .and_then(|v| parse_hex(v))
        .unwrap_or(Rgb {
            r: 0x69 as f64,
            g: 0.0,
            b: 0x05 as f64,
        });

    let dark = luminance(bg) < 0.35;
    let danger = if dark {
        danger_surface
    } else {
        danger_on_surface
    };
    let away = if dark {
        fg
    } else {
        Rgb {
            r: 0.0,
            g: 0.0,
            b: 0.0,
        }
    };
    let surf1 = mix(card, away, if dark { 0.085 } else { 0.02 });
    let surf2 = mix(card, away, if dark { 0.16 } else { 0.05 });
    let line = mix(bg, away, if dark { 0.16 } else { 0.10 });
    let line_strong = mix(bg, away, if dark { 0.26 } else { 0.18 });
    let accent = boost(accent_raw, 1.18, 0.0);
    let success = if dark {
        Rgb {
            r: 0x6f as f64,
            g: 0xd0 as f64,
            b: 0x9b as f64,
        }
    } else {
        Rgb {
            r: 0x1f as f64,
            g: 0x63 as f64,
            b: 0x3f as f64,
        }
    };
    let warning = if dark {
        Rgb {
            r: 0xe3 as f64,
            g: 0xb3 as f64,
            b: 0x41 as f64,
        }
    } else {
        Rgb {
            r: 0x9a as f64,
            g: 0x6a as f64,
            b: 0.0,
        }
    };
    let white = Rgb {
        r: 255.0,
        g: 255.0,
        b: 255.0,
    };
    let black = Rgb {
        r: 0.0,
        g: 0.0,
        b: 0.0,
    };
    let warm_shadow = Rgb {
        r: 60.0,
        g: 40.0,
        b: 30.0,
    };

    let fg_dim = mix(fg, bg, 0.34);
    let fg_faint = mix(fg, bg, if dark { 0.52 } else { 0.56 });
    let body = if dark { 0.0 } else { 0.12 };
    let shell_ink = mix(bg, fg, if dark { 0.11 } else { 0.03 });
    // Matches native/palette.js exactly so niri xray blur shines through.
    let shell_alpha = ((if blurred { 0.72f64 } else { 0.97f64 }) + body).min(0.99);
    let card_alpha = ((if blurred { 0.88f64 } else { 0.99f64 }) + body).min(0.99);
    let read_alpha = if blurred { 0.78 } else { 0.96 };

    let palette = Palette {
        dark,
        fg: to_color(fg, 1.0),
        fg_dim: to_color(fg_dim, 1.0),
        fg_faint: to_color(fg_faint, 1.0),
        border: to_color(line, 0.9),
        border_strong: to_color(line_strong, 0.95),
        accent: to_color(accent, 1.0),
        accent_fg: to_color(accent_fg, 1.0),
        accent_soft: to_color(accent, 0.18),
        accent_ghost: to_color(accent, 0.10),
        accent_line: to_color(accent, 0.55),
        danger: to_color(danger, 1.0),
        danger_soft: to_color(danger, 0.16),
        success: to_color(success, 1.0),
        success_soft: to_color(success, 0.16),
        warning: to_color(warning, 1.0),
        glass: to_color(shell_ink, shell_alpha),
        glass_card: to_color(surf1, card_alpha),
        glass_read: to_color(surf1, read_alpha),
        popover: if dark {
            to_color(mix(surf1, fg, 0.045), 1.0)
        } else {
            to_color(white, 1.0)
        },
        sheen: if dark {
            to_color(white, 0.045)
        } else {
            to_color(white, 0.25)
        },
        vignette: if dark {
            to_color(black, 0.18)
        } else {
            to_color(warm_shadow, 0.05)
        },
        highlight: if dark {
            to_color(white, 0.085)
        } else {
            to_color(white, 0.65)
        },
        group: if dark {
            to_color(white, 0.075)
        } else {
            to_color(white, 0.88)
        },
        field: if dark {
            to_color(black, 0.24)
        } else {
            to_color(black, 0.045)
        },
        field_hover: if dark {
            to_color(white, 0.10)
        } else {
            to_color(black, 0.075)
        },
        op_bg: if dark {
            to_color(white, 0.045)
        } else {
            to_color(black, 0.035)
        },
        row_hover: if dark {
            to_color(white, 0.065)
        } else {
            to_color(black, 0.04)
        },
        row_active: if dark {
            to_color(white, 0.115)
        } else {
            to_color(black, 0.075)
        },
        separator: if dark {
            to_color(white, 0.08)
        } else {
            to_color(black, 0.14)
        },
        data: to_color(fg, 0.22),
        key_bg: if dark {
            to_color(mix(surf2, fg, 0.05), 0.72)
        } else {
            to_color(mix(card, white, 0.62), 1.0)
        },
        key_border: if dark {
            to_color(line, 0.9)
        } else {
            to_color(black, 0.14)
        },
        mod_tools: to_color(accent, 1.0),
        mod_windows: to_color(mix(accent, fg, if dark { 0.42 } else { 0.35 }), 1.0),
    };

    let mut t = BTreeMap::new();
    t.insert("t_bg".into(), hex_str(bg));
    t.insert("t_fg".into(), hex_str(fg));
    t.insert("t_fg_dim".into(), hex_str(fg_dim));
    t.insert("t_accent".into(), hex_str(accent));
    t.insert("t_accent_fg".into(), hex_str(accent_fg));
    t.insert("t_danger".into(), hex_str(danger));
    t.insert("t_success".into(), hex_str(success));
    t.insert("t_success_soft".into(), rgba_str(success, 0.16));
    t.insert("t_glass_card".into(), rgba_str(surf1, card_alpha));
    (palette, t)
}

impl Palette {
    pub fn to_theme(&self) -> Theme {
        let mut theme = if self.dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        theme = theme.with_accent(self.accent).with_radius(10);
        // Transparent root so niri's blur shows cleanly inside the 24px rounded shell.
        // Popovers, menus, and tooltips use theme.surface, so keep it opaque & elevated.
        theme.background = Color::hex(0x000000).alpha(0.0);
        theme.surface = self.popover;
        theme.muted = self.group;
        theme.foreground = self.fg;
        theme.muted_foreground = self.fg_dim;
        theme.border = self.border;
        theme.border_strong = self.border_strong;
        theme.accent_foreground = self.accent_fg;
        theme.danger = self.danger;
        theme.success = self.success;
        theme.warning = self.warning;
        theme.selection = self.accent_soft;
        theme.ring = self.accent_line;
        theme.shadow = Color::hex(0x000000).alpha(if self.dark { 0.48 } else { 0.16 });
        theme
    }
}

pub fn load_palette(config_path: Option<&Path>) -> Palette {
    let paths = match config_path {
        Some(p) => vec![p.to_path_buf()],
        None => default_palette_candidates(),
    };
    let defines = read_defines(&paths);
    let blurred = std::env::var_os("NIRI_SOCKET").is_some_and(|v| !v.is_empty());
    build_palette(&defines, blurred).0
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
            .unwrap()
            .trim_end_matches(')');
        let nums: Vec<f64> = inner
            .split(',')
            .map(|s| s.trim().parse().unwrap())
            .collect();
        (
            Rgb {
                r: nums[0],
                g: nums[1],
                b: nums[2],
            },
            nums[3],
        )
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
        let (pal, tokens) = build_palette(&defines, true);
        assert_eq!(pal.dark, expect_dark, "{label}: wrong dark detection");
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
