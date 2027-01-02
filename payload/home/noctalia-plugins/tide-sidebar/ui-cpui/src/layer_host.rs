use std::os::fd::{AsFd, AsRawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

use cpui::{App, Context, FontSet, Key, Mods, Offscreen, PixelRect, Rect, Shortcut, Theme};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};

use crate::bridge::{clipboard_get, clipboard_set};
use crate::views::bezier_ease;

pub const SHELL_INSET: i32 = 8;
// Match original drawer durations & 144Hz (7ms) pacing from ui-rs/src/drawer.rs.
pub const DRAWER_OPEN_MS: f32 = 620.0;
pub const DRAWER_CLOSE_MS: f32 = 560.0;
// Fallback wake while sliding only if the compositor hasn't sent a frame callback.
// 18ms avoids racing real 144Hz (~6.94ms) / 60Hz (~16.67ms) wl_callback.done events.
const SLIDE_FALLBACK_MS: i32 = 18;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

static EXIT_SIGNAL: AtomicBool = AtomicBool::new(false);
static WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

pub fn notify_wake_pipe() {
    let fd = WAKE_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = 1;
        unsafe {
            let _ = libc::write(fd, (&raw const byte).cast(), 1);
        }
    }
}

extern "C" fn handle_exit(_: libc::c_int) {
    EXIT_SIGNAL.store(true, Ordering::SeqCst);
    notify_wake_pipe();
}

fn create_wake_pipe() -> (i32, i32) {
    let mut fds = [0i32; 2];
    let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
    assert_eq!(rc, 0, "pipe() failed");
    for fd in fds {
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK | libc::O_CLOEXEC);
            }
        }
    }
    (fds[0], fds[1])
}

fn drain_wake_pipe(fd: i32) {
    let mut buf = [0u8; 64];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

fn install_signal_handlers(wake_write_fd: i32) {
    WAKE_WRITE_FD.store(wake_write_fd, Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGINT, handle_exit as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_exit as *const () as libc::sighandler_t);
    }
}

fn wait_fds(wayland_fd: i32, wake_fd: i32, inotify_fd: i32, timeout_ms: i32) -> (bool, bool) {
    let mut pfds = [
        libc::pollfd {
            fd: wayland_fd,
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: wake_fd,
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: inotify_fd,
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let nfds = if inotify_fd >= 0 { 3 } else { 2 };
    let rc = unsafe { libc::poll(pfds.as_mut_ptr(), nfds, timeout_ms) };
    if rc > 0 && (pfds[1].revents & libc::POLLIN) != 0 {
        drain_wake_pipe(wake_fd);
    }
    let wl_ready = rc > 0 && (pfds[0].revents & libc::POLLIN) != 0;
    let inotify_ready = rc > 0 && nfds == 3 && (pfds[2].revents & libc::POLLIN) != 0;
    (wl_ready, inotify_ready)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlideState {
    Hidden,
    Showing,
    Open,
    Hiding,
}

#[derive(Default)]
struct PendingTextInput {
    preedit_set: bool,
    preedit_text: String,
    preedit_cursor: Option<(usize, usize)>,
    commit_set: bool,
    commit_text: String,
}

struct BufferSlot {
    buffer: Buffer,
    dirty_full: bool,
    /// Damage written to the *other* slot since this slot was last presented,
    /// so we only copy the changed regions instead of the entire 450×1064 surface.
    stale_rects: Vec<PixelRect>,
}

pub struct HostControl {
    pub want_visible: Option<bool>,
    pub want_width: Option<u32>,
    pub want_theme: Option<Theme>,
    pub quit: bool,
    pub reduced_motion: bool,
    pub need_render: bool,
    pub next_wake: Option<Duration>,
    pub surface_height: u32,
    pub is_visible: bool,
}

pub trait SidebarHostApp: App {
    fn on_init(&mut self);
    fn on_inotify(&mut self, ctrl: &mut HostControl);
    fn on_async_results(&mut self, ctrl: &mut HostControl);
    fn on_tick(&mut self, ctrl: &mut HostControl);
    fn on_escape(&mut self) -> bool;
    fn has_open_overlay(&self) -> bool {
        false
    }
    fn on_first_frame(&mut self) {}
    fn on_ctrl_digit(&mut self, digit: u32) -> bool;
    fn on_ctrl_s(&mut self) -> bool {
        false
    }
    fn on_hidden(&mut self);
    fn on_shown(&mut self);
    fn on_shutdown(&mut self);
}

pub struct LayerConfig {
    pub namespace: String,
    pub width: u32,
    pub initial_height: u32,
    pub fonts: FontSet,
    pub theme: Theme,
}

fn ease_drawer(x: f32) -> f32 {
    bezier_ease(0.32, 0.72, 0.0, 1.0, x)
}

struct LayerHost<A: SidebarHostApp> {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    ti_manager: Option<ZwpTextInputManagerV3>,
    text_input: Option<ZwpTextInputV3>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,

    namespace: String,
    layer: Option<LayerSurface>,
    pool: SlotPool,
    pool_bytes: usize,
    slots: Vec<BufferSlot>,
    next_slot: usize,
    stride: usize,
    width: u32,
    height: u32,
    current_left_margin: i32,
    first_configure: bool,
    frame_pending: bool,
    need_render: bool,
    exit: bool,
    reduced_motion: bool,
    diag: bool,

    slide: SlideState,
    slide_started: Instant,
    slide_from: i32,
    slide_to: i32,
    slide_ms: f32,
    last_slide_tick: Instant,
    modifiers: Modifiers,

    ti_focused: bool,
    ti_enabled: bool,
    last_ime_area: Option<(i32, i32, i32, i32)>,
    pending_ti: PendingTextInput,

    ctx: Context,
    base_theme: Theme,
    target: Offscreen,
    app: A,
    cpui_wake: Option<Instant>,
    app_wake: Option<Instant>,
    last_frame_output_ime: bool,
    last_frame_output_area: Option<Rect>,
}

fn aligned_stride(width: u32) -> usize {
    let bytes = width as usize * 4;
    (bytes + 255) & !255
}

fn alloc_slots(pool: &mut SlotPool, width: u32, height: u32, stride: usize) -> Vec<BufferSlot> {
    let mut slots = Vec::with_capacity(2);
    for _ in 0..2 {
        let buffer = pool
            .create_buffer(
                width as i32,
                height as i32,
                stride as i32,
                wl_shm::Format::Argb8888,
            )
            .expect("create wl_shm buffer")
            .0;
        slots.push(BufferSlot {
            buffer,
            dirty_full: true,
            stale_rects: Vec::new(),
        });
    }
    slots
}

fn bytemuck_cast_u32_mut(bytes: &mut [u8]) -> &mut [u32] {
    let len = bytes.len() / 4;
    let ptr = bytes.as_mut_ptr().cast::<u32>();
    assert!(ptr.is_aligned(), "wl_shm buffer not 4-byte aligned");
    unsafe { std::slice::from_raw_parts_mut(ptr, len) }
}

impl<A: SidebarHostApp> LayerHost<A> {
    fn ensure_pool_and_slots(&mut self, new_w: u32, new_h: u32) {
        let stride = aligned_stride(new_w);
        let needed = stride * new_h as usize * 2;
        if needed > self.pool_bytes {
            self.pool = SlotPool::new(needed, &self.shm).expect("resize SlotPool");
            self.pool_bytes = needed;
        }
        self.width = new_w;
        self.height = new_h;
        self.stride = stride;
        self.slots = alloc_slots(&mut self.pool, new_w, new_h, stride);
        self.next_slot = 0;
        self.target.resize_physical(new_w, new_h, 1.0);
    }

    fn create_layer(&mut self, qh: &QueueHandle<Self>) {
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Top,
            Some(self.namespace.clone()),
            None,
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT);
        layer.set_size(self.width, 0);
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        let start_margin = if self.reduced_motion {
            SHELL_INSET
        } else {
            -(self.width as i32) + 8
        };
        self.current_left_margin = start_margin;
        layer.set_margin(SHELL_INSET, 0, SHELL_INSET, start_margin);
        layer.commit();

        self.layer = Some(layer);
        self.first_configure = true;
        self.frame_pending = false;
        self.need_render = true;
        for slot in &mut self.slots {
            slot.dirty_full = true;
            slot.stale_rects.clear();
        }
        self.app.on_shown();
        if self.reduced_motion {
            self.slide = SlideState::Open;
        } else {
            self.slide = SlideState::Showing;
            self.slide_from = start_margin;
            self.slide_to = SHELL_INSET;
            self.slide_ms = DRAWER_OPEN_MS;
            self.slide_started = Instant::now();
            self.last_slide_tick = Instant::now();
        }
    }

    fn destroy_layer(&mut self) {
        if self.ti_enabled
            && let Some(ti) = &self.text_input
        {
            ti.disable();
            ti.commit();
        }
        self.ti_focused = false;
        self.ti_enabled = false;
        self.last_ime_area = None;
        self.ctx.input.preedit.clear();
        self.ctx.input.preedit_cursor = None;
        self.ctx.set_window_focused(false);
        self.frame_pending = false;
        self.need_render = false;
        self.cpui_wake = None;
        let was_mapped = self.layer.is_some();
        self.layer = None;
        self.slide = SlideState::Hidden;
        if was_mapped {
            self.app.on_hidden();
        }
    }

    fn ensure_text_input(&mut self, qh: &QueueHandle<Self>) {
        if self.text_input.is_some() {
            return;
        }
        if let (Some(mgr), Some(seat)) = (&self.ti_manager, &self.seat) {
            self.text_input = Some(mgr.get_text_input(seat, qh, ()));
        }
    }

    fn begin_hide(&mut self, qh: &QueueHandle<Self>) {
        if matches!(self.slide, SlideState::Hidden | SlideState::Hiding) {
            return;
        }
        if self.ti_enabled
            && let Some(ti) = &self.text_input
        {
            ti.disable();
            ti.commit();
            self.ti_enabled = false;
        }
        if self.reduced_motion {
            self.destroy_layer();
            return;
        }
        self.slide = SlideState::Hiding;
        self.slide_from = self.current_left_margin;
        self.slide_to = -(self.width as i32);
        self.slide_ms = DRAWER_CLOSE_MS;
        self.slide_started = Instant::now();
        self.last_slide_tick = Instant::now();
        self.request_frame(qh);
    }

    fn set_visible(&mut self, wanted: bool, qh: &QueueHandle<Self>) {
        if wanted {
            match self.slide {
                SlideState::Hidden => self.create_layer(qh),
                SlideState::Hiding => {
                    self.slide = SlideState::Showing;
                    self.slide_from = self.current_left_margin;
                    self.slide_to = SHELL_INSET;
                    self.slide_ms = DRAWER_OPEN_MS;
                    self.slide_started = Instant::now();
                    self.last_slide_tick = Instant::now();
                    self.app.on_shown();
                    self.request_frame(qh);
                }
                SlideState::Showing | SlideState::Open => {}
            }
        } else {
            self.begin_hide(qh);
        }
    }

    fn apply_host_control(&mut self, ctrl: HostControl, qh: &QueueHandle<Self>) {
        let motion_changed = ctrl.reduced_motion != self.reduced_motion;
        self.reduced_motion = ctrl.reduced_motion;
        if let Some(theme) = ctrl.want_theme {
            self.base_theme = theme;
            let mut eff = theme;
            eff.motion = if self.reduced_motion { 0.0 } else { theme.motion };
            self.ctx.set_theme(eff);
            self.need_render = true;
        } else if motion_changed {
            let mut eff = self.base_theme;
            eff.motion = if self.reduced_motion {
                0.0
            } else {
                self.base_theme.motion
            };
            self.ctx.set_theme(eff);
        }
        if let Some(w) = ctrl.want_width
            && w != self.width
        {
            self.ensure_pool_and_slots(w, self.height);
            if let Some(layer) = &self.layer {
                layer.set_size(w, 0);
                layer.commit();
            }
            self.need_render = true;
        }
        if ctrl.quit {
            self.app.on_shutdown();
            self.destroy_layer();
            self.exit = true;
            return;
        }
        if let Some(vis) = ctrl.want_visible {
            self.set_visible(vis, qh);
        }
        if ctrl.need_render && self.layer.is_some() {
            self.need_render = true;
            self.request_frame(qh);
        }
        self.app_wake = ctrl.next_wake.map(|d| Instant::now() + d);
    }

    fn request_frame(&mut self, qh: &QueueHandle<Self>) {
        if self.frame_pending {
            return;
        }
        if let Some(layer) = &self.layer {
            let surface = layer.wl_surface();
            surface.frame(qh, surface.clone());
            surface.commit();
            self.frame_pending = true;
        }
    }

    /// Updates the layer left margin for the 144Hz cubic-bezier(0.32, 0.72, 0.0, 1.0) slide.
    /// Does NOT commit or register a wl_callback: caller performs exactly one commit per frame.
    fn advance_slide(&mut self) -> bool {
        self.last_slide_tick = Instant::now();
        let t = (self.slide_started.elapsed().as_secs_f32() * 1000.0 / self.slide_ms.max(1.0))
            .clamp(0.0, 1.0);
        let eased = ease_drawer(t);
        let margin = (self.slide_from as f32 + (self.slide_to - self.slide_from) as f32 * eased)
            .round() as i32;

        if let Some(layer) = &self.layer
            && margin != self.current_left_margin
        {
            self.current_left_margin = margin;
            layer.set_margin(SHELL_INSET, 0, SHELL_INSET, margin);
        }

        if t >= 1.0 {
            match self.slide {
                SlideState::Showing => self.slide = SlideState::Open,
                SlideState::Hiding => self.destroy_layer(),
                _ => {}
            }
            false
        } else {
            true
        }
    }

    fn sync_ime(&mut self) {
        let Some(ti) = &self.text_input else {
            return;
        };
        if !self.ti_focused {
            return;
        }
        let want_ime = self.last_frame_output_ime;
        let area_i = self.last_frame_output_area.map(|r| {
            (
                r.x.max(0.0).round() as i32,
                r.y.max(0.0).round() as i32,
                r.w.max(1.0).round() as i32,
                r.h.max(1.0).round() as i32,
            )
        });
        let mut changed = false;
        if want_ime && !self.ti_enabled {
            ti.enable();
            self.ti_enabled = true;
            changed = true;
        } else if !want_ime && self.ti_enabled {
            ti.disable();
            self.ti_enabled = false;
            self.last_ime_area = None;
            changed = true;
        }
        if want_ime
            && area_i != self.last_ime_area
            && let Some((x, y, w, h)) = area_i
        {
            ti.set_cursor_rectangle(x, y, w, h);
            self.last_ime_area = area_i;
            changed = true;
        }
        if changed {
            ti.commit();
        }
    }

    fn render_and_present(&mut self, qh: &QueueHandle<Self>) {
        if self.layer.is_none() || self.first_configure {
            return;
        }
        self.need_render = false;

        let t0 = Instant::now();
        let out = self.ctx.frame(&mut self.target, &mut self.app);
        let frame_us = t0.elapsed().as_micros();
        self.last_frame_output_ime = out.ime;
        self.last_frame_output_area = out.ime_area;
        self.cpui_wake = out.wake;

        if let Some(ref clip) = out.clipboard {
            let _ = clipboard_set(clip);
        }

        self.sync_ime();

        let snap = self.target.snapshot();
        let copy_w = snap.width.min(self.width) as usize;
        let copy_h = snap.height.min(self.height) as usize;
        let damaged = out.damaged_rects().to_vec();

        if self.diag && frame_us > 1000 {
            if let Some(ft) = self.ctx.frame_times().last() {
                eprintln!(
                    "cpui-frame: total={:.2}ms (input={:.2} layout={:.2} paint={:.2}) dmg_rects={}",
                    ft.total.as_secs_f32() * 1000.0,
                    ft.input.as_secs_f32() * 1000.0,
                    ft.layout.as_secs_f32() * 1000.0,
                    ft.paint.as_secs_f32() * 1000.0,
                    damaged.len()
                );
            }
        }

        let idx = self.next_slot;
        let slot_dirty_full = self.slots[idx].dirty_full;
        let stale = std::mem::take(&mut self.slots[idx].stale_rects);
        if let Some(dst) = self.pool.canvas(&self.slots[idx].buffer) {
            let src_stride = snap.width as usize;
            let dst_stride_px = self.stride / 4;
            let dst_u32 = bytemuck_cast_u32_mut(dst);

            let copy_rect = |dst_u32: &mut [u32], r: &PixelRect| {
                let x0 = (r.x as usize).min(copy_w);
                let y0 = (r.y as usize).min(copy_h);
                let x1 = (r.x as usize + r.width as usize).min(copy_w);
                let y1 = (r.y as usize + r.height as usize).min(copy_h);
                for y in y0..y1 {
                    let s_off = y * src_stride + x0;
                    let d_off = y * dst_stride_px + x0;
                    dst_u32[d_off..d_off + (x1 - x0)]
                        .copy_from_slice(&snap.pixels[s_off..s_off + (x1 - x0)]);
                }
            };

            if slot_dirty_full || damaged.is_empty() {
                for y in 0..copy_h {
                    let s_off = y * src_stride;
                    let d_off = y * dst_stride_px;
                    dst_u32[d_off..d_off + copy_w]
                        .copy_from_slice(&snap.pixels[s_off..s_off + copy_w]);
                }
                self.slots[idx].dirty_full = false;
            } else {
                for r in &stale {
                    copy_rect(dst_u32, r);
                }
                for r in &damaged {
                    copy_rect(dst_u32, r);
                }
            }

            if let Some(layer) = &self.layer {
                let surface = layer.wl_surface();
                let _ = self.slots[idx].buffer.attach_to(surface);
                if slot_dirty_full || damaged.is_empty() {
                    surface.damage_buffer(0, 0, self.width as i32, self.height as i32);
                } else {
                    for r in &damaged {
                        surface.damage_buffer(
                            r.x as i32,
                            r.y as i32,
                            r.width as i32,
                            r.height as i32,
                        );
                    }
                }
                surface.frame(qh, surface.clone());
                surface.commit();
                self.frame_pending = true;
            }

            let other = (idx + 1) % self.slots.len();
            if slot_dirty_full || damaged.is_empty() {
                self.slots[other].dirty_full = true;
                self.slots[other].stale_rects.clear();
            } else if !self.slots[other].dirty_full {
                self.slots[other].stale_rects.extend_from_slice(&damaged);
                if self.slots[other].stale_rects.len() > 32 {
                    self.slots[other].dirty_full = true;
                    self.slots[other].stale_rects.clear();
                }
            }
            self.next_slot = other;
        } else {
            self.need_render = true;
        }

        if out.repaint {
            self.need_render = true;
            self.request_frame(qh);
        }
    }

    fn handle_key_event(&mut self, qh: &QueueHandle<Self>, event: KeyEvent) {
        let ctrl = self.modifiers.ctrl;
        let alt = self.modifiers.alt;
        let shift = self.modifiers.shift;
        let logo = self.modifiers.logo;

        self.ctx.input.shift = shift;
        self.ctx.input.command = ctrl;

        let ks = event.keysym;
        if ks == Keysym::Escape && self.ctx.input.preedit.is_empty() && !ctrl && !alt && !logo {
            // Let cpui popovers close cleanly on Escape before hiding the sidebar.
            if self.app.has_open_overlay() {
                self.ctx.input.push_key(Key::Escape);
                self.need_render = true;
                self.request_frame(qh);
            } else if !self.app.on_escape() {
                self.begin_hide(qh);
            } else {
                self.need_render = true;
                self.request_frame(qh);
            }
            return;
        }

        if ctrl && !alt && !logo {
            let digit = match ks {
                Keysym::_1 => Some(1),
                Keysym::_2 => Some(2),
                Keysym::_3 => Some(3),
                Keysym::_4 => Some(4),
                Keysym::_5 => Some(5),
                _ => None,
            };
            if let Some(d) = digit
                && self.app.on_ctrl_digit(d)
            {
                self.need_render = true;
                self.request_frame(qh);
                return;
            }

            let ch = match ks {
                Keysym::a | Keysym::A => Some('a'),
                Keysym::c | Keysym::C => Some('c'),
                Keysym::s | Keysym::S => Some('s'),
                Keysym::v | Keysym::V => Some('v'),
                Keysym::x | Keysym::X => Some('x'),
                Keysym::y | Keysym::Y => Some('y'),
                Keysym::z | Keysym::Z => Some('z'),
                _ => None,
            };
            if let Some(c) = ch {
                if c == 's' && !shift {
                    if self.app.on_ctrl_s() {
                        self.need_render = true;
                        self.request_frame(qh);
                        return;
                    }
                }
                let mut sc = Shortcut::new(c);
                sc.mods = Mods {
                    cmd: false,
                    ctrl: true,
                    alt: false,
                    shift,
                };
                self.ctx.input.push_shortcut(sc);
                if c == 'v'
                    && !shift
                    && let Some(text) = clipboard_get()
                {
                    self.ctx.input.push_paste(&text);
                }
                self.need_render = true;
                self.request_frame(qh);
                return;
            }
            if ks == Keysym::Left {
                self.ctx.input.push_key(Key::WordLeft);
                self.need_render = true;
                self.request_frame(qh);
                return;
            }
            if ks == Keysym::Right {
                self.ctx.input.push_key(Key::WordRight);
                self.need_render = true;
                self.request_frame(qh);
                return;
            }
        }

        let mapped = match ks {
            Keysym::BackSpace => Some(Key::Backspace),
            Keysym::Delete => Some(Key::Delete),
            Keysym::Insert => Some(Key::Insert),
            Keysym::Left => Some(Key::Left),
            Keysym::Right => Some(Key::Right),
            Keysym::Up => Some(Key::Up),
            Keysym::Down => Some(Key::Down),
            Keysym::Home => Some(Key::Home),
            Keysym::End => Some(Key::End),
            Keysym::Return | Keysym::KP_Enter => Some(Key::Enter),
            Keysym::Tab | Keysym::ISO_Left_Tab => Some(Key::Tab),
            Keysym::space => Some(Key::Space),
            Keysym::Escape => Some(Key::Escape),
            Keysym::Page_Up => Some(Key::PageUp),
            Keysym::Page_Down => Some(Key::PageDown),
            Keysym::F1 => Some(Key::F1),
            Keysym::F2 => Some(Key::F2),
            Keysym::F3 => Some(Key::F3),
            Keysym::F4 => Some(Key::F4),
            Keysym::F5 => Some(Key::F5),
            Keysym::F6 => Some(Key::F6),
            Keysym::F7 => Some(Key::F7),
            Keysym::F8 => Some(Key::F8),
            Keysym::F9 => Some(Key::F9),
            Keysym::F10 => Some(Key::F10),
            Keysym::F11 => Some(Key::F11),
            Keysym::F12 => Some(Key::F12),
            _ => None,
        };

        if let Some(key) = mapped {
            if key == Key::Space && !ctrl && !alt && !logo {
                self.ctx.input.push_key(Key::Space);
                self.ctx.input.text.push(' ');
            } else {
                self.ctx.input.push_key(key);
            }
            self.need_render = true;
            self.request_frame(qh);
            return;
        }

        if !ctrl
            && !alt
            && !logo
            && let Some(utf8) = event.utf8
            && !utf8.is_empty()
            && !utf8.chars().all(|c| c.is_control())
        {
            self.ctx.input.text.push_str(&utf8);
            self.need_render = true;
            self.request_frame(qh);
        }
    }

    fn make_ctrl(&self) -> HostControl {
        HostControl {
            want_visible: None,
            want_width: None,
            want_theme: None,
            quit: false,
            reduced_motion: self.reduced_motion,
            need_render: false,
            next_wake: None,
            surface_height: self.height,
            is_visible: self.layer.is_some() && !matches!(self.slide, SlideState::Hiding),
        }
    }
}

impl<A: SidebarHostApp> CompositorHandler for LayerHost<A> {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.frame_pending = false;
        let keep_sliding = if matches!(self.slide, SlideState::Showing | SlideState::Hiding) {
            self.advance_slide()
        } else {
            false
        };
        if self.layer.is_none() {
            return;
        }
        if self.need_render && !matches!(self.slide, SlideState::Hiding) {
            // render_and_present attaches buffer + registers one wl_callback + commits once.
            self.render_and_present(qh);
        } else if keep_sliding || self.need_render {
            self.request_frame(qh);
        } else if matches!(self.slide, SlideState::Open) {
            // Commit the final margin landing position once the slide completes.
            if let Some(layer) = &self.layer {
                layer.wl_surface().commit();
            }
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl<A: SidebarHostApp> OutputHandler for LayerHost<A> {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl<A: SidebarHostApp> LayerShellHandler for LayerHost<A> {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.destroy_layer();
    }
    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let new_w = if configure.new_size.0 > 0 {
            configure.new_size.0
        } else {
            self.width
        };
        let new_h = if configure.new_size.1 > 0 {
            configure.new_size.1
        } else {
            self.height
        };
        if new_w != self.width || new_h != self.height {
            self.ensure_pool_and_slots(new_w, new_h);
        }
        if self.first_configure {
            self.first_configure = false;
            self.app.on_first_frame();
            self.render_and_present(qh);
        }
    }
}

impl<A: SidebarHostApp> SeatHandler for LayerHost<A> {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.seat.is_none() {
            self.seat = Some(seat);
            self.ensure_text_input(qh);
        }
    }
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if self.seat.is_none() {
            self.seat = Some(seat.clone());
            self.ensure_text_input(qh);
        }
        if capability == Capability::Keyboard
            && self.keyboard.is_none()
            && let Ok(kb) = self.seat_state.get_keyboard(qh, &seat, None)
        {
            self.keyboard = Some(kb);
        }
        if capability == Capability::Pointer
            && self.pointer.is_none()
            && let Ok(ptr) = self.seat_state.get_pointer(qh, &seat)
        {
            self.pointer = Some(ptr);
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(kb) = self.keyboard.take()
        {
            kb.release();
        }
        if capability == Capability::Pointer
            && let Some(ptr) = self.pointer.take()
        {
            ptr.release();
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl<A: SidebarHostApp> KeyboardHandler for LayerHost<A> {
    fn enter(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.ctx.set_window_focused(true);
        self.need_render = true;
        self.request_frame(qh);
    }
    fn leave(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.ctx.set_window_focused(false);
        self.ctx.input.preedit.clear();
        self.ctx.input.preedit_cursor = None;
        self.need_render = true;
        self.request_frame(qh);
    }
    fn press_key(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.handle_key_event(qh, event);
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn repeat_key(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.handle_key_event(qh, event);
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.modifiers = modifiers;
        self.ctx.input.shift = modifiers.shift;
        self.ctx.input.command = modifiers.ctrl;
    }
}

impl<A: SidebarHostApp> PointerHandler for LayerHost<A> {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let mut dirty = false;
        for ev in events {
            match ev.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    self.ctx.input.pointer = Some((ev.position.0 as f32, ev.position.1 as f32));
                    dirty = true;
                }
                PointerEventKind::Leave { .. } => {
                    self.ctx.input.pointer = None;
                    dirty = true;
                }
                PointerEventKind::Press { button, .. } => {
                    self.ctx.input.pointer = Some((ev.position.0 as f32, ev.position.1 as f32));
                    match button {
                        BTN_LEFT => {
                            self.ctx.input.down = true;
                            self.ctx.input.pressed = true;
                        }
                        BTN_RIGHT => self.ctx.input.secondary = true,
                        BTN_MIDDLE => {
                            self.ctx.input.middle_down = true;
                            self.ctx.input.middle_pressed = true;
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                PointerEventKind::Release { button, .. } => {
                    match button {
                        BTN_LEFT => {
                            self.ctx.input.down = false;
                            self.ctx.input.released = true;
                        }
                        BTN_MIDDLE => {
                            self.ctx.input.middle_down = false;
                            self.ctx.input.middle_released = true;
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    let dy = if vertical.discrete != 0 {
                        self.ctx.input.scroll_notches = true;
                        vertical.discrete as f32 * 36.0
                    } else {
                        vertical.absolute as f32
                    };
                    let dx = if horizontal.discrete != 0 {
                        horizontal.discrete as f32 * 36.0
                    } else {
                        horizontal.absolute as f32
                    };
                    if dy != 0.0 || dx != 0.0 {
                        self.ctx.input.scroll += dy;
                        self.ctx.input.scroll_x += dx;
                        dirty = true;
                    }
                }
            }
        }
        if dirty {
            self.need_render = true;
            self.request_frame(qh);
        }
    }
}

impl<A: SidebarHostApp> ShmHandler for LayerHost<A> {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl<A: SidebarHostApp> Dispatch<ZwpTextInputManagerV3, ()> for LayerHost<A> {
    fn event(
        _: &mut Self,
        _: &ZwpTextInputManagerV3,
        _: <ZwpTextInputManagerV3 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl<A: SidebarHostApp> Dispatch<ZwpTextInputV3, ()> for LayerHost<A> {
    fn event(
        state: &mut Self,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                state.ti_focused = true;
                state.ti_enabled = false;
                state.last_ime_area = None;
                state.sync_ime();
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                state.ti_focused = false;
                state.ti_enabled = false;
                state.last_ime_area = None;
                state.pending_ti = PendingTextInput::default();
                state.ctx.input.preedit.clear();
                state.ctx.input.preedit_cursor = None;
                state.need_render = true;
                state.request_frame(qh);
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                state.pending_ti.preedit_set = true;
                let s = text.unwrap_or_default();
                let cursor = if cursor_begin >= 0 && cursor_end >= 0 {
                    let b = (cursor_begin as usize).min(s.len());
                    let e = (cursor_end as usize).min(s.len());
                    Some((b.min(e), b.max(e)))
                } else {
                    None
                };
                state.pending_ti.preedit_text = s;
                state.pending_ti.preedit_cursor = cursor;
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                state.pending_ti.commit_set = true;
                state.pending_ti.commit_text = text.unwrap_or_default();
            }
            zwp_text_input_v3::Event::Done { .. } => {
                let p = std::mem::take(&mut state.pending_ti);
                let mut dirty = false;
                if p.commit_set {
                    state.ctx.input.preedit.clear();
                    state.ctx.input.preedit_cursor = None;
                    if !p.commit_text.is_empty() {
                        state.ctx.input.text.push_str(&p.commit_text);
                    }
                    dirty = true;
                }
                if p.preedit_set {
                    state.ctx.input.preedit = p.preedit_text;
                    state.ctx.input.preedit_cursor = p.preedit_cursor;
                    dirty = true;
                } else if p.commit_set {
                    state.ctx.input.preedit.clear();
                    state.ctx.input.preedit_cursor = None;
                }
                if dirty {
                    state.need_render = true;
                    state.request_frame(qh);
                }
            }
            _ => {}
        }
    }
}

delegate_compositor!(@<A: SidebarHostApp> LayerHost<A>);
delegate_output!(@<A: SidebarHostApp> LayerHost<A>);
delegate_shm!(@<A: SidebarHostApp> LayerHost<A>);
delegate_seat!(@<A: SidebarHostApp> LayerHost<A>);
delegate_keyboard!(@<A: SidebarHostApp> LayerHost<A>);
delegate_pointer!(@<A: SidebarHostApp> LayerHost<A>);
delegate_layer!(@<A: SidebarHostApp> LayerHost<A>);
delegate_registry!(@<A: SidebarHostApp> LayerHost<A>);

impl<A: SidebarHostApp> ProvidesRegistryState for LayerHost<A> {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

pub fn make_waker() -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(notify_wake_pipe)
}

pub fn run<A: SidebarHostApp>(cfg: LayerConfig, app: A, inotify_fd: i32) -> Result<(), String> {
    let (wake_read_fd, wake_write_fd) = create_wake_pipe();
    install_signal_handlers(wake_write_fd);

    let conn = Connection::connect_to_env().map_err(|e| format!("wayland connect: {e}"))?;
    let (globals, mut event_queue) =
        registry_queue_init::<LayerHost<A>>(&conn).map_err(|e| format!("registry init: {e}"))?;
    let qh = event_queue.handle();

    let compositor =
        CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).map_err(|e| format!("zwlr_layer_shell_v1: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let ti_manager = globals.bind::<ZwpTextInputManagerV3, _, _>(&qh, 1..=1, ()).ok();

    let width = cfg.width;
    let height = cfg.initial_height;
    let stride = aligned_stride(width);
    let pool_bytes = stride * height as usize * 2;
    let mut pool = SlotPool::new(pool_bytes, &shm).map_err(|e| format!("SlotPool: {e}"))?;
    let slots = alloc_slots(&mut pool, width, height, stride);

    let target = Offscreen::with_fonts(width as f32, height as f32, 1.0, &cfg.fonts)
        .map_err(|e| format!("Offscreen: {e:?}"))?
        .transparent(true)
        .with_threads(4);
    let diag = std::env::var("CPUI_FRAME_DIAG").as_deref() == Ok("1");
    let base_theme = cfg.theme;
    let mut ctx = Context::new(base_theme);
    if diag {
        ctx.profile_frames(true);
    }

    let mut host = LayerHost {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        ti_manager,
        text_input: None,
        seat: None,
        keyboard: None,
        pointer: None,
        namespace: cfg.namespace,
        layer: None,
        pool,
        pool_bytes,
        slots,
        next_slot: 0,
        stride,
        width,
        height,
        current_left_margin: -(width as i32),
        first_configure: true,
        frame_pending: false,
        need_render: false,
        exit: false,
        reduced_motion: false,
        diag,
        slide: SlideState::Hidden,
        slide_started: Instant::now(),
        slide_from: 0,
        slide_to: SHELL_INSET,
        slide_ms: DRAWER_OPEN_MS,
        last_slide_tick: Instant::now(),
        modifiers: Modifiers::default(),
        ti_focused: false,
        ti_enabled: false,
        last_ime_area: None,
        pending_ti: PendingTextInput::default(),
        ctx,
        base_theme,
        target,
        app,
        cpui_wake: None,
        app_wake: None,
        last_frame_output_ime: false,
        last_frame_output_area: None,
    };

    let _ = event_queue.roundtrip(&mut host);
    host.ensure_text_input(&qh);
    host.app.on_init();
    let mut ctrl = host.make_ctrl();
    host.app.on_inotify(&mut ctrl);
    host.apply_host_control(ctrl, &qh);
    let _ = conn.flush();

    let fd = conn.as_fd().as_raw_fd();
    while !host.exit && !EXIT_SIGNAL.load(Ordering::SeqCst) {
        let mut ctrl = host.make_ctrl();
        host.app.on_async_results(&mut ctrl);
        host.app.on_tick(&mut ctrl);
        host.apply_host_control(ctrl, &qh);

        if let Some(wake) = host.cpui_wake
            && Instant::now() >= wake
        {
            host.cpui_wake = None;
            host.need_render = true;
            host.request_frame(&qh);
        }

        if host.need_render && !host.frame_pending && !host.first_configure {
            host.render_and_present(&qh);
        }

        let _ = event_queue.dispatch_pending(&mut host);
        let _ = conn.flush();

        if host.exit || EXIT_SIGNAL.load(Ordering::SeqCst) {
            break;
        }

        if let Some(guard) = conn.prepare_read() {
            let slide_active = matches!(host.slide, SlideState::Showing | SlideState::Hiding);
            let now = Instant::now();
            let next_deadline = [host.cpui_wake, host.app_wake]
                .into_iter()
                .flatten()
                .min();
            let timeout_ms = if slide_active {
                SLIDE_FALLBACK_MS
            } else {
                match next_deadline {
                    Some(wake) => wake
                        .saturating_duration_since(now)
                        .as_millis()
                        .clamp(1, 5000) as i32,
                    None => 4000,
                }
            };
            let (wl_ready, inotify_ready) = wait_fds(fd, wake_read_fd, inotify_fd, timeout_ms);
            if wl_ready {
                let _ = guard.read();
            } else {
                drop(guard);
                if slide_active
                    && host.last_slide_tick.elapsed()
                        >= Duration::from_millis(SLIDE_FALLBACK_MS as u64)
                {
                    let keep = host.advance_slide();
                    if host.layer.is_some() {
                        if keep {
                            host.request_frame(&qh);
                        } else if let Some(layer) = &host.layer {
                            layer.wl_surface().commit();
                        }
                    }
                }
            }
            if inotify_ready {
                let mut ctrl = host.make_ctrl();
                host.app.on_inotify(&mut ctrl);
                host.apply_host_control(ctrl, &qh);
            }
        }
        let _ = event_queue.dispatch_pending(&mut host);
    }

    if !host.exit {
        host.app.on_shutdown();
    }
    WAKE_WRITE_FD.store(-1, Ordering::SeqCst);
    unsafe {
        libc::close(wake_read_fd);
        libc::close(wake_write_fd);
    }
    Ok(())
}
