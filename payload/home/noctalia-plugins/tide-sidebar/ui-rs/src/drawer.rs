use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;
use gtk4_layer_shell::{Edge, LayerShell};

pub const SHELL_INSET: i32 = 8;
pub const DRAWER_OPEN_MARGIN: i32 = SHELL_INSET;

pub fn drawer_closed_offset(width: i32) -> i32 {
    -(width - 1).max(0)
}

/// Newton solver for cubic-bezier(x1, y1, x2, y2).
pub fn bezier_ease(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let curve = |a: f64, b: f64, t: f64| {
        3.0 * (1.0 - t).powi(2) * t * a + 3.0 * (1.0 - t) * t.powi(2) * b + t.powi(3)
    };
    let slope = |a: f64, b: f64, t: f64| {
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

pub fn ease_drawer(x: f64) -> f64 {
    bezier_ease(0.32, 0.72, 0.0, 1.0, x)
}

pub struct DrawerController {
    window: gtk::ApplicationWindow,
    timer: RefCell<Option<glib::SourceId>>,
    generation: Cell<u64>,
}

impl DrawerController {
    pub fn new(window: gtk::ApplicationWindow) -> Rc<Self> {
        Rc::new(Self {
            window,
            timer: RefCell::new(None),
            generation: Cell::new(0),
        })
    }

    pub fn set_margin(&self, value: f64) {
        self.window.set_margin(Edge::Left, value.round() as i32);
    }

    pub fn current_margin(&self) -> f64 {
        self.window.margin(Edge::Left) as f64
    }

    pub fn cancel(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
    }

    pub fn is_animating(&self) -> bool {
        self.timer.borrow().is_some()
    }

    pub fn animate<F>(self: &Rc<Self>, from: f64, to: f64, duration_ms: u32, done: F)
    where
        F: Fn() + 'static,
    {
        self.cancel();
        self.set_margin(from);
        if duration_ms == 0 || (from - to).abs() < 0.5 {
            self.set_margin(to);
            done();
            return;
        }
        let my_gen = self.generation.get();
        let total_us = (duration_ms as f64) * 1000.0;
        let elapsed = Cell::new(0.0f64);
        let last_us = Cell::new(0i64);
        let me = Rc::clone(self);
        let id = glib::timeout_add_local(Duration::from_millis(7), move || {
            if me.generation.get() != my_gen {
                return glib::ControlFlow::Break;
            }
            let now = glib::monotonic_time();
            let prev = last_us.get();
            let delta = if prev > 0 {
                (now - prev).clamp(0, 14_000) as f64
            } else {
                7_000.0
            };
            last_us.set(now);
            let cur = (elapsed.get() + delta).min(total_us);
            elapsed.set(cur);
            let t = (cur / total_us).clamp(0.0, 1.0);
            me.set_margin(from + (to - from) * ease_drawer(t));
            if t >= 1.0 {
                me.timer.borrow_mut().take();
                done();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *self.timer.borrow_mut() = Some(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawer_offset_keeps_one_pixel_parked() {
        assert_eq!(drawer_closed_offset(450), -449);
        assert_eq!(drawer_closed_offset(0), 0);
    }

    #[test]
    fn bezier_ease_is_monotonic_and_bounded() {
        assert!((ease_drawer(0.0) - 0.0).abs() < 1e-4);
        assert!((ease_drawer(1.0) - 1.0).abs() < 1e-4);
        let mut prev = 0.0;
        for step in 1..=20 {
            let v = ease_drawer(step as f64 / 20.0);
            assert!(v >= prev && v <= 1.0001);
            prev = v;
        }
        assert!(ease_drawer(0.25) > 0.45);
    }
}
