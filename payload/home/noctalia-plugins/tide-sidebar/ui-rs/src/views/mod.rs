pub mod home;
pub mod hotspot;
pub mod notes;
pub mod tools;
pub mod windows;

use std::rc::Rc;

use gtk4 as gtk;
use serde_json::{Map, Value};

use crate::bridge::Bridge;
use crate::palette::PaletteState;
use crate::state::AppState;

pub trait View {
    fn widget(&self) -> gtk::Widget;
    fn update(&self, state: &AppState);
    fn on_show(&self) {}
    fn on_hide(&self) {}
    fn handle_escape(&self) -> bool {
        false
    }
}

pub struct AppCtx {
    pub bridge: Rc<Bridge>,
    pub state_fn: Box<dyn Fn() -> AppState>,
    pub toast_fn: Box<dyn Fn(&str, bool)>,
    pub copy_fn: Box<dyn Fn(&str) -> bool>,
    pub clear_clipboard_fn: Box<dyn Fn(&str)>,
    pub palette_fn: Box<dyn Fn() -> PaletteState>,
}

impl AppCtx {
    pub fn send(&self, action: &str, values: Map<String, Value>) -> bool {
        self.bridge.send(action, values)
    }

    pub fn send_empty(&self, action: &str) -> bool {
        self.bridge.send(action, Map::new())
    }

    pub fn state(&self) -> AppState {
        (self.state_fn)()
    }

    pub fn toast(&self, msg: &str, is_error: bool) {
        (self.toast_fn)(msg, is_error);
    }

    pub fn copy(&self, text: &str) -> bool {
        (self.copy_fn)(text)
    }

    pub fn clear_clipboard(&self, text: &str) {
        (self.clear_clipboard_fn)(text);
    }

    pub fn palette(&self) -> PaletteState {
        (self.palette_fn)()
    }

    pub fn run_helper<F>(&self, args: &[&str], timeout_ms: u64, callback: F)
    where
        F: FnOnce(Value) + 'static,
    {
        self.bridge.run_helper(args, timeout_ms, callback);
    }
}
