pub mod home;
pub mod hotspot;
pub mod notes;
pub mod tools;
pub mod windows;

use cpui::{Color, IconName, Ui};

use crate::palette::Palette;

#[derive(Clone, Debug)]
pub enum ViewAction {
    Send {
        action: String,
        values: serde_json::Map<String, serde_json::Value>,
    },
    Helper {
        args: Vec<String>,
        timeout_ms: u64,
        tag: HelperTag,
    },
    Toast {
        message: String,
        is_error: bool,
    },
    Copy(String),
    ClearClipboardIfMatches(String),
    SwitchPage(String),
    RequestHide,
}

#[derive(Clone, Debug)]
pub enum HelperTag {
    HotspotPrepare { kind: String, epoch: u64 },
    HotspotReveal { epoch: u64, rev_epoch: u64 },
    Discard,
}

/// macOS-style translucent glass group with crisp outer border and 1px top inner highlight.
pub fn mac_group(pal: &Palette, ui: &mut Ui<'_>, body: impl FnOnce(&mut Ui<'_>)) {
    ui.column()
        .w_fill()
        .bg(pal.group)
        .rounded(14)
        .border(1, pal.border_strong)
        .border_t(1, pal.highlight)
        .children(body);
}

/// Standard padded card matching the original glass surface treatment.
pub fn card(pal: &Palette, ui: &mut Ui<'_>, pad: i32, gap: i32, body: impl FnOnce(&mut Ui<'_>)) {
    ui.column()
        .w_fill()
        .p(pad)
        .gap(gap)
        .bg(pal.group)
        .rounded(14)
        .border(1, pal.border_strong)
        .border_t(1, pal.highlight)
        .children(body);
}

/// Row inside a `mac_group`, optionally separated by a 1px hairline on top.
pub fn mac_row(
    pal: &Palette,
    ui: &mut Ui<'_>,
    sep: bool,
    pad_y: i32,
    body: impl FnOnce(&mut Ui<'_>),
) {
    let hover = pal.row_hover;
    ui.row()
        .w_fill()
        .px(14)
        .py(pad_y)
        .gap(10)
        .items_center()
        .when(sep, |r| r.border_t(1, pal.separator))
        .hover(move |s| s.bg(hover))
        .children(body);
}

pub fn section_header(
    pal: &Palette,
    ui: &mut Ui<'_>,
    text: &str,
    right: impl FnOnce(&mut Ui<'_>),
) {
    ui.row().w_fill().px(4).items_center().children(|ui| {
        ui.text(text)
            .text_size(11)
            .text_color(pal.fg_dim);
        ui.spacer();
        right(ui);
    });
}

pub fn section_title(pal: &Palette, ui: &mut Ui<'_>, text: &str) {
    ui.text(text)
        .text_size(12)
        .font_bold()
        .text_color(pal.fg_dim);
}

pub fn page_header(
    pal: &Palette,
    ui: &mut Ui<'_>,
    title: &str,
    right: impl FnOnce(&mut Ui<'_>),
) {
    ui.row().w_fill().px(2).items_center().gap(8).pb(2).children(|ui| {
        ui.text(title)
            .text_size(18)
            .font_bold()
            .text_color(pal.fg);
        ui.spacer();
        right(ui);
    });
}

/// Clickable styled pill/tile button with smooth hover & press color feedback.
pub fn action_chip(
    ui: &mut Ui<'_>,
    label: &str,
    bg: Color,
    hover_bg: Color,
    border: Color,
    fg: Color,
    radius: i32,
    height: i32,
    fill_w: bool,
) -> bool {
    let (_, resp) = ui
        .row()
        .when(fill_w, |r| r.w_fill())
        .h(height)
        .px(10)
        .center()
        .bg(bg)
        .rounded(radius)
        .border(1, border)
        .hover(move |s| s.bg(hover_bg))
        .children_with_response(|ui| {
            ui.text(label)
                .text_size(12)
                .text_color(fg)
                .truncate();
        });
    resp.clicked()
}

pub fn icon_button(ui: &mut Ui<'_>, icon: IconName, tooltip: &str, ghost: bool) -> bool {
    let btn = ui.button("").icon(icon).icon_only().small().tooltip(tooltip);
    if ghost { btn.ghost().clicked() } else { btn.clicked() }
}

/// Newton solver for cubic-bezier(x1, y1, x2, y2), identical to ui-rs/src/drawer.rs.
pub fn bezier_ease(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let curve = |a: f32, b: f32, t: f32| {
        3.0 * (1.0 - t).powi(2) * t * a + 3.0 * (1.0 - t) * t.powi(2) * b + t.powi(3)
    };
    let slope = |a: f32, b: f32, t: f32| {
        3.0 * (1.0 - t).powi(2) * a + 6.0 * (1.0 - t) * t * (b - a) + 3.0 * t.powi(2) * (1.0 - b)
    };
    let mut t = x;
    for _ in 0..6 {
        let dx = curve(x1, x2, t) - x;
        let d = slope(x1, x2, t);
        if dx.abs() < 1e-5 || d.abs() < 1e-6 {
            break;
        }
        t = (t - dx / d).clamp(0.0, 1.0);
    }
    curve(y1, y2, t)
}

/// Direction-aware staggered entrance matching the vertical navigation rail.
/// `dir = +1.0` (navigating down the rail): enters gliding up from below.
/// `dir = -1.0` (navigating up the rail): enters gliding down from above.
/// Returns (offset_y, opacity, animating).
pub fn rise_dir(elapsed_ms: f32, index: usize, dir: f32, reduced_motion: bool) -> (f32, f32, bool) {
    if reduced_motion {
        return (0.0, 1.0, false);
    }
    let idx = index.min(4);
    let delay = match idx {
        0 => 0.0,
        1 => 35.0,
        n => 35.0 + (n - 1) as f32 * 55.0,
    };
    let dur = 380.0 + idx as f32 * 40.0;
    let travel = (16.0 + idx as f32 * 6.0) * if dir >= 0.0 { 1.0 } else { -1.0 };
    // Keep the leading header + first card visible from frame 0 so switches never flash blank.
    let base_alpha = match idx {
        0 => 0.28,
        1 => 0.08,
        _ => 0.0,
    };
    if elapsed_ms < delay {
        return (travel, base_alpha, true);
    }
    let raw = ((elapsed_ms - delay) / dur).clamp(0.0, 1.0);
    let eased = bezier_ease(0.22, 0.61, 0.36, 1.0, raw);
    ((1.0 - eased) * travel, base_alpha + (1.0 - base_alpha) * eased, raw < 1.0)
}
