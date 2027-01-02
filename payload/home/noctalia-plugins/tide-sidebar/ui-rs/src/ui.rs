use gtk4 as gtk;
use gtk::prelude::*;
use gtk::{Align, Button, Image, Label, Orientation};

pub mod duration {
    pub const FAST: u32 = 120;
    pub const REVEAL: u32 = 160;
    pub const PAGE: u32 = 220;
    pub const TOAST: u32 = 180;
    pub const DRAWER_OPEN: u32 = 620;
    pub const DRAWER_CLOSE: u32 = 560;
}

pub fn motion_ms(reduced: bool, name: &str) -> u32 {
    if reduced {
        return 0;
    }
    match name {
        "fast" => duration::FAST,
        "reveal" => duration::REVEAL,
        "page" => duration::PAGE,
        "toast" => duration::TOAST,
        "drawer_open" => duration::DRAWER_OPEN,
        "drawer_close" => duration::DRAWER_CLOSE,
        _ => duration::REVEAL,
    }
}

pub fn resolve_icon(name: &str) -> &str {
    match name {
        "home" => "go-home-symbolic",
        "theme" => "display-brightness-symbolic",
        "moon" => "weather-clear-night-symbolic",
        "sun" => "weather-clear-symbolic",
        "terminal" => "utilities-terminal-symbolic",
        "music" => "audio-x-generic-symbolic",
        "note" => "document-edit-symbolic",
        "calculator" => "accessories-calculator-symbolic",
        "hourglass" | "timer" => "alarm-symbolic",
        "wifi" => "network-wireless-symbolic",
        "apps" => "view-grid-symbolic",
        "windows" => "focus-windows-symbolic",
        "tools" => "applications-utilities-symbolic",
        "plus" => "list-add-symbolic",
        "trash" => "user-trash-symbolic",
        "pencil" => "document-edit-symbolic",
        "history" => "document-open-recent-symbolic",
        "refresh" | "rotate-clockwise" => "view-refresh-symbolic",
        "x" | "close" => "window-close-symbolic",
        "check" => "object-select-symbolic",
        "copy" => "edit-copy-symbolic",
        "eye" => "view-reveal-symbolic",
        "eye-off" => "view-conceal-symbolic",
        "chevron-left" => "go-previous-symbolic",
        "chevron-right" => "go-next-symbolic",
        "chevron-up" | "arrow-up" => "go-up-symbolic",
        "chevron-down" | "arrow-down" => "go-down-symbolic",
        "arrow-up-right" => "go-jump-symbolic",
        "arrow-back-up" => "edit-undo-symbolic",
        "player-play" => "media-playback-start-symbolic",
        "player-pause" => "media-playback-pause-symbolic",
        "power" => "system-shutdown-symbolic",
        "grip-vertical" => "list-drag-handle-symbolic",
        other => other,
    }
}

pub fn add_classes<W: IsA<gtk::Widget>>(w: &W, names: &[&str]) {
    for name in names {
        if !name.is_empty() {
            w.add_css_class(name);
        }
    }
}

pub fn set_class<W: IsA<gtk::Widget>>(w: &W, name: &str, enabled: bool) {
    if w.has_css_class(name) != enabled {
        if enabled {
            w.add_css_class(name);
        } else {
            w.remove_css_class(name);
        }
    }
}

pub fn set_label(label: &Label, text: &str) {
    if label.label().as_str() != text {
        label.set_label(text);
    }
}

pub fn set_visible<W: IsA<gtk::Widget>>(w: &W, visible: bool) {
    if w.is_visible() != visible {
        w.set_visible(visible);
    }
}

pub fn set_sensitive<W: IsA<gtk::Widget>>(w: &W, sensitive: bool) {
    if w.is_sensitive() != sensitive {
        w.set_sensitive(sensitive);
    }
}

pub fn icon(name: &str, size: i32) -> Image {
    Image::builder()
        .icon_name(resolve_icon(name))
        .pixel_size(size)
        .build()
}

pub fn label(text: &str, names: &[&str]) -> Label {
    let lbl = Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    add_classes(&lbl, names);
    lbl
}

pub fn paragraph(text: &str, names: &[&str]) -> Label {
    let lbl = label(text, names);
    lbl.set_wrap(true);
    lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    lbl.set_ellipsize(gtk::pango::EllipsizeMode::None);
    lbl
}

pub fn hbox(spacing: i32, names: &[&str]) -> gtk::Box {
    let b = gtk::Box::new(Orientation::Horizontal, spacing);
    add_classes(&b, names);
    b
}

pub fn vbox(spacing: i32, names: &[&str]) -> gtk::Box {
    let b = gtk::Box::new(Orientation::Vertical, spacing);
    add_classes(&b, names);
    b
}

pub fn card(names: &[&str]) -> gtk::Box {
    let b = vbox(10, &["card"]);
    add_classes(&b, names);
    b
}

pub fn button(text: &str, glyph: Option<&str>, names: &[&str]) -> Button {
    let btn = Button::new();
    btn.add_css_class("glass-button");
    add_classes(&btn, names);
    let inner = gtk::Box::new(Orientation::Horizontal, 6);
    inner.set_halign(Align::Center);
    if let Some(g) = glyph {
        inner.append(&icon(g, 18));
    }
    if !text.is_empty() {
        inner.append(&Label::new(Some(text)));
    }
    btn.set_child(Some(&inner));
    btn
}

pub fn icon_button(glyph: &str, tooltip: &str, names: &[&str]) -> Button {
    let btn = button("", Some(glyph), &["icon-button"]);
    add_classes(&btn, names);
    if !tooltip.is_empty() {
        btn.set_tooltip_text(Some(tooltip));
        btn.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    }
    btn
}

pub fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let sc = gtk::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_width(false)
        .build();
    sc.add_css_class("list-scroll");
    sc.set_child(Some(child));
    sc
}
