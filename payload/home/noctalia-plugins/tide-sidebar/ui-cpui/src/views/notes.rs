use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use cpui::{Align, Color, IconName, Side, Ui};
use serde_json::{Map, json};

use crate::palette::Palette;
use crate::state::{AppState, NoteItem, NotesModel};
use crate::views::{ViewAction, card, icon_button, page_header, rise_dir};

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_TITLE_BYTES: usize = 180;
const MAX_NOTES: usize = 80;
const SAVE_DEBOUNCE_MS: u64 = 260;

#[derive(Clone, Debug)]
pub struct DraftEntry {
    pub body: String,
    pub server_body: String,
    pub dirty: bool,
    pub generation: u64,
    pub sent_body: Option<String>,
    pub sent_generation: Option<u64>,
    pub sent_after_revision: i64,
}

#[derive(Default)]
pub struct NoteDraftStore {
    pub entries: HashMap<String, DraftEntry>,
    pub revision: i64,
    initialized: bool,
}

impl NoteDraftStore {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            revision: -1,
            initialized: false,
        }
    }

    pub fn get(&self, id: &str) -> Option<&DraftEntry> {
        self.entries.get(id)
    }

    pub fn accept(&mut self, model: &NotesModel) -> bool {
        if model.revision < 0 || (self.initialized && model.revision < self.revision) {
            return false;
        }
        self.initialized = true;
        self.revision = model.revision;
        for note in &model.notes {
            if let Some(draft) = self.entries.get_mut(&note.id) {
                let ack = draft.sent_body.as_deref() == Some(draft.body.as_str())
                    && draft.sent_generation == Some(draft.generation)
                    && note.body == draft.body
                    && model.revision > draft.sent_after_revision;
                if ack {
                    draft.dirty = false;
                    draft.sent_body = None;
                    draft.sent_generation = None;
                } else if !draft.dirty {
                    draft.body = note.body.clone();
                }
                draft.server_body = note.body.clone();
            } else {
                self.entries.insert(
                    note.id.clone(),
                    DraftEntry {
                        body: note.body.clone(),
                        server_body: note.body.clone(),
                        dirty: false,
                        generation: 0,
                        sent_body: None,
                        sent_generation: None,
                        sent_after_revision: -1,
                    },
                );
            }
        }
        true
    }

    pub fn edit(&mut self, id: &str, body: &str) -> bool {
        let Some(draft) = self.entries.get_mut(id) else {
            return false;
        };
        if draft.body == body {
            return false;
        }
        draft.body = body.to_string();
        draft.generation += 1;
        draft.dirty = draft.sent_body.is_some() || body != draft.server_body;
        true
    }

    pub fn sent(&mut self, id: &str, body: &str) {
        if let Some(draft) = self.entries.get_mut(id) {
            draft.sent_body = Some(body.to_string());
            draft.sent_generation = Some(draft.generation);
            draft.sent_after_revision = self.revision;
            draft.dirty = true;
        }
    }

    pub fn reconnect(&mut self) {
        self.revision = -1;
        self.initialized = false;
        for draft in self.entries.values_mut() {
            draft.sent_body = None;
            draft.sent_generation = None;
            draft.sent_after_revision = -1;
        }
    }

    pub fn prune(&mut self, live_ids: &HashSet<String>) {
        self.entries
            .retain(|id, draft| live_ids.contains(id) || draft.dirty);
    }
}

/// Match both "★ 寒假..." and "★截图软件" (real user notes may omit the space).
fn is_pinned(title: &str) -> bool {
    title.starts_with('★')
}

/// Strip one or more leading pin markers so renaming a pinned note to "★Foo"
/// never produces "★ ★Foo".
fn strip_pin_prefix(mut title: &str) -> &str {
    while let Some(rest) = title.strip_prefix('★') {
        title = rest.trim_start();
    }
    title
}

fn sorted_notes(notes: &[NoteItem]) -> Vec<NoteItem> {
    let mut pinned = Vec::new();
    let mut normal = Vec::new();
    for n in notes {
        if is_pinned(&n.title) {
            pinned.push(n.clone());
        } else {
            normal.push(n.clone());
        }
    }
    pinned.extend(normal);
    pinned
}

/// Compute the 1-based target index in `raw_notes` to place `id` immediately before/after
/// `target_id`. Matches `native/views/notes.js` `moveToDisplayTarget` so pinned and unpinned
/// groups never swap past each other and snap back on the next snapshot.
fn move_to_display_target(
    raw_notes: &[NoteItem],
    id: &str,
    target_id: &str,
    before: bool,
) -> Option<usize> {
    let from = raw_notes.iter().find(|n| n.id == id)?;
    let target = raw_notes.iter().find(|n| n.id == target_id)?;
    if id == target_id || is_pinned(&from.title) != is_pinned(&target.title) {
        return None;
    }
    let rest: Vec<&NoteItem> = raw_notes.iter().filter(|n| n.id != id).collect();
    let at = rest.iter().position(|n| n.id == target_id)?;
    let to = at + if before { 1 } else { 2 };
    (1..=raw_notes.len()).contains(&to).then_some(to)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListTab {
    Active,
    Trash,
}

pub struct NotesView {
    store: NoteDraftStore,
    raw_notes: Vec<NoteItem>,
    notes: Vec<NoteItem>,
    trash: Vec<NoteItem>,
    active_id: String,
    editor_body: String,
    picker_open: bool,
    menu_open: bool,
    list_tab: ListTab,
    search: String,
    renaming: bool,
    rename_buf: String,
    pending_save_at: Option<Instant>,
    pending_add: Option<(HashSet<String>, Instant)>,
    undo_note_id: Option<String>,
    undo_until: Option<Instant>,
    last_revision: i64,
    was_ready: bool,
    entered_at: Instant,
}

impl NotesView {
    pub fn new() -> Self {
        Self {
            store: NoteDraftStore::new(),
            raw_notes: Vec::new(),
            notes: Vec::new(),
            trash: Vec::new(),
            active_id: String::new(),
            editor_body: String::new(),
            picker_open: false,
            menu_open: false,
            list_tab: ListTab::Active,
            search: String::new(),
            renaming: false,
            rename_buf: String::new(),
            pending_save_at: None,
            pending_add: None,
            undo_note_id: None,
            undo_until: None,
            last_revision: -1,
            was_ready: false,
            entered_at: Instant::now(),
        }
    }

    pub fn on_show(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn reset_anim(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn has_open_overlay(&self) -> bool {
        self.picker_open || self.menu_open
    }

    pub fn sync_state(&mut self, state: &AppState) {
        let Some(model) = state.notes.model.as_ref().filter(|_| state.notes.ready) else {
            if self.was_ready {
                self.store.reconnect();
                self.was_ready = false;
            }
            return;
        };
        self.was_ready = true;
        let rev_changed = model.revision != self.last_revision;
        if self.store.accept(model) {
            self.last_revision = model.revision;
            let prev_active = self.active_id.clone();
            self.raw_notes = model.notes.clone();
            self.notes = sorted_notes(&model.notes);
            self.trash = model.trash.clone();

            // Auto-select newly added note once confirmed by the backend.
            if let Some((old_ids, _)) = self.pending_add.as_ref() {
                if let Some(added) = self.notes.iter().find(|n| !old_ids.contains(&n.id)) {
                    self.active_id = added.id.clone();
                    self.editor_body = self
                        .store
                        .get(&self.active_id)
                        .map(|d| d.body.clone())
                        .unwrap_or_else(|| added.body.clone());
                    self.renaming = false;
                    self.pending_add = None;
                } else if !state.notes.error.is_empty() {
                    self.pending_add = None;
                }
            }

            if self.active_id.is_empty() || !self.notes.iter().any(|n| n.id == self.active_id) {
                if !model.active_id.is_empty() && self.notes.iter().any(|n| n.id == model.active_id)
                {
                    self.active_id = model.active_id.clone();
                } else {
                    self.active_id = self
                        .notes
                        .first()
                        .map(|n| n.id.clone())
                        .unwrap_or_default();
                }
                if let Some(d) = self.store.get(&self.active_id) {
                    self.editor_body = d.body.clone();
                } else {
                    self.editor_body.clear();
                }
            } else if rev_changed
                && let Some(d) = self.store.get(&self.active_id)
                && !d.dirty
                && self.editor_body != d.body
            {
                self.editor_body = d.body.clone();
            }

            if self.active_id != prev_active {
                self.renaming = false;
            }

            let live_ids: HashSet<String> = self
                .notes
                .iter()
                .chain(self.trash.iter())
                .map(|n| n.id.clone())
                .collect();
            self.store.prune(&live_ids);
        }
    }

    pub fn handle_escape(&mut self) -> bool {
        if self.renaming {
            self.renaming = false;
            return true;
        }
        false
    }

    pub fn flush_pending(&mut self, actions: &mut Vec<ViewAction>) {
        if self.active_id.is_empty() {
            self.pending_save_at = None;
            return;
        }
        let body = if self.editor_body.len() > MAX_BODY_BYTES {
            truncate_utf8(&self.editor_body, MAX_BODY_BYTES).to_string()
        } else {
            self.editor_body.clone()
        };
        if let Some(draft) = self.store.get(&self.active_id)
            && !draft.dirty
            && draft.body == body
            && self.pending_save_at.is_none()
        {
            return;
        }
        self.pending_save_at = None;
        self.store.edit(&self.active_id, &body);
        self.store.sent(&self.active_id, &body);
        let mut values = Map::new();
        values.insert("id".into(), json!(self.active_id));
        values.insert("body".into(), json!(body));
        actions.push(ViewAction::Send {
            action: "note-edit".into(),
            values,
        });
    }

    pub fn on_hide(&mut self, actions: &mut Vec<ViewAction>) {
        if self.pending_save_at.is_some() {
            self.flush_pending(actions);
        }
        self.pending_add = None;
        self.renaming = false;
        self.picker_open = false;
        self.menu_open = false;
    }

    pub fn next_wake(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut best: Option<Duration> = None;
        if let Some(t) = self.pending_save_at {
            let d = t.saturating_duration_since(now);
            best = Some(best.map_or(d, |b| b.min(d)));
        }
        if let Some((_, deadline)) = &self.pending_add {
            let d = deadline.saturating_duration_since(now);
            best = Some(best.map_or(d, |b| b.min(d)));
        }
        if let Some(u) = self.undo_until
            && u > now
        {
            let d = u.saturating_duration_since(now);
            best = Some(best.map_or(d, |b| b.min(d)));
        }
        best
    }

    pub fn tick(&mut self, actions: &mut Vec<ViewAction>) {
        let now = Instant::now();
        if let Some(due) = self.pending_save_at
            && now >= due
        {
            self.flush_pending(actions);
        }
        if let Some((_, deadline)) = &self.pending_add
            && now >= *deadline
        {
            self.pending_add = None;
            actions.push(ViewAction::Toast {
                message: "后台尚未确认新便签，请稍候再试".into(),
                is_error: true,
            });
        }
        if let Some(until) = self.undo_until
            && now >= until
        {
            self.undo_until = None;
            self.undo_note_id = None;
        }
    }

    fn request_add_note(&mut self, actions: &mut Vec<ViewAction>) {
        if self.pending_add.is_some() {
            return;
        }
        if self.notes.len() >= MAX_NOTES {
            actions.push(ViewAction::Toast {
                message: "便签数量已达上限".into(),
                is_error: true,
            });
            return;
        }
        self.flush_pending(actions);
        self.renaming = false;
        let ids: HashSet<String> = self.notes.iter().map(|n| n.id.clone()).collect();
        self.pending_add = Some((ids, Instant::now() + Duration::from_secs(4)));
        actions.push(ViewAction::Send {
            action: "note-add".into(),
            values: Map::new(),
        });
    }

    fn active_note(&self) -> Option<&NoteItem> {
        self.notes.iter().find(|n| n.id == self.active_id)
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui<'_>,
        pal: &Palette,
        state: &AppState,
        slide_dir: f32,
        reduced_motion: bool,
        actions: &mut Vec<ViewAction>,
    ) {
        self.tick(actions);

        let cur_title = self
            .active_note()
            .map(|n| n.title.clone())
            .unwrap_or_else(|| "选择便签".into());
        let cur_pinned = is_pinned(&cur_title);
        // Never duplicate "★" next to the star pin button (matches native/views/notes.js).
        let selector_title = {
            let stripped = strip_pin_prefix(&cur_title);
            if stripped.is_empty() {
                "未命名便签"
            } else {
                stripped
            }
        };

        let ms = self.entered_at.elapsed().as_secs_f32() * 1000.0;
        let (hy, ho, ha) = rise_dir(ms, 0, slide_dir, reduced_motion);
        let (cy, co, ca) = rise_dir(ms, 1, slide_dir, reduced_motion);
        let animating = ha || ca;

        ui.column().fill().gap(10).children(|ui| {
            // Header: title + crisp 32x32 "+" button
            ui.column()
                .w_fill()
                .offset(0.0, hy)
                .opacity(ho)
                .children(|ui| {
                    page_header(pal, ui, "便签", |ui| {
                        let hover = pal.row_hover;
                        let (_, add_resp) = ui
                            .row()
                            .size(32, 32)
                            .center()
                            .rounded(9)
                            .hover(move |s| s.bg(hover))
                            .children_with_response(|ui| {
                                ui.icon(IconName::Plus).size(19).text_color(pal.fg);
                            });
                        if add_resp.clicked() {
                            self.request_add_note(actions);
                        }
                    });
                });

            // Inline error / warning notice
            if !state.notes.error.is_empty() || !state.notes.warning.is_empty() {
                let is_err = !state.notes.error.is_empty();
                let msg = if is_err {
                    &state.notes.error
                } else {
                    &state.notes.warning
                };
                ui.row()
                    .w_fill()
                    .px(10)
                    .py(8)
                    .bg(if is_err {
                        pal.danger_soft
                    } else {
                        pal.accent_ghost
                    })
                    .rounded(10)
                    .border(
                        1,
                        if is_err {
                            pal.danger.alpha(0.35)
                        } else {
                            pal.accent_soft
                        },
                    )
                    .children(|ui| {
                        ui.text(msg)
                            .text_size(11)
                            .text_color(if is_err { pal.danger } else { pal.fg_dim });
                    });
            }

            // Full-height reading card: pinned toolbar, internal scrolling editor, pinned footer
            let mut picker_shown = false;
            let mut menu_shown = false;

            ui.column()
                .w_fill()
                .h_fill()
                .bg(pal.glass_read)
                .rounded(16)
                .border(1, pal.border_strong)
                .border_t(1, pal.highlight)
                .offset(0.0, cy)
                .opacity(co)
                .children(|ui| {
                    // Top toolbar: dropdown selector pill + star pin + rename + copy
                    let hover = pal.field_hover;
                    let icon_hover = pal.row_hover;
                    ui.row()
                        .w_fill()
                        .px(12)
                        .py(9)
                        .gap(6)
                        .items_center()
                        .border_b(1, pal.separator)
                        .children(|ui| {
                            let (_, sel_resp) = ui
                                .row()
                                .w_fill()
                                .h(34)
                                .px(11)
                                .gap(8)
                                .items_center()
                                .bg(pal.field)
                                .rounded(9)
                                .border(
                                    1,
                                    if self.picker_open {
                                        pal.accent_line
                                    } else {
                                        pal.border
                                    },
                                )
                                .hover(move |s| s.bg(hover))
                                .children_with_response(|ui| {
                                    ui.text(selector_title)
                                        .text_size(13)
                                        .text_color(pal.fg)
                                        .truncate();
                                    ui.spacer();
                                    ui.icon(if self.picker_open {
                                        IconName::ChevronUp
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(14)
                                    .text_color(pal.fg_dim);
                                });

                            // Floating popover switcher (never pushes the editor down)
                            picker_shown = ui
                                .popover(&sel_resp)
                                .anchor(&sel_resp)
                                .side(Side::Bottom)
                                .align(Align::Start)
                                .w(334)
                                .children(|ui| {
                                    self.picker_popover_ui(ui, pal, actions);
                                })
                                .is_some();

                            if !self.active_id.is_empty() {
                                let (_, pin_resp) = ui
                                    .row()
                                    .size(32, 32)
                                    .center()
                                    .rounded(9)
                                    .bg(if cur_pinned {
                                        pal.accent_soft
                                    } else {
                                        Color::hex(0).alpha(0.0)
                                    })
                                    .border(
                                        1,
                                        if cur_pinned {
                                            pal.accent_line.alpha(0.45)
                                        } else {
                                            Color::hex(0).alpha(0.0)
                                        },
                                    )
                                    .hover(move |s| s.bg(icon_hover))
                                    .children_with_response(|ui| {
                                        ui.icon(IconName::Star).size(15).text_color(
                                            if cur_pinned {
                                                pal.accent
                                            } else {
                                                pal.fg_dim
                                            },
                                        );
                                    });
                                if pin_resp.clicked() {
                                    self.flush_pending(actions);
                                    let base = strip_pin_prefix(&cur_title);
                                    let next_title = if cur_pinned {
                                        base.to_string()
                                    } else {
                                        format!("★ {base}")
                                    };
                                    let mut values = Map::new();
                                    values.insert("id".into(), json!(self.active_id));
                                    values.insert("title".into(), json!(next_title));
                                    actions.push(ViewAction::Send {
                                        action: "note-rename".into(),
                                        values,
                                    });
                                }

                                let (_, ren_resp) = ui
                                    .row()
                                    .size(32, 32)
                                    .center()
                                    .rounded(9)
                                    .bg(if self.renaming {
                                        pal.row_active
                                    } else {
                                        Color::hex(0).alpha(0.0)
                                    })
                                    .hover(move |s| s.bg(icon_hover))
                                    .children_with_response(|ui| {
                                        ui.icon(IconName::Edit).size(15).text_color(
                                            if self.renaming {
                                                pal.fg
                                            } else {
                                                pal.fg_dim
                                            },
                                        );
                                    });
                                if ren_resp.clicked() {
                                    self.renaming = !self.renaming;
                                    self.rename_buf = strip_pin_prefix(&cur_title).to_string();
                                }

                                let (_, copy_resp) = ui
                                    .row()
                                    .size(32, 32)
                                    .center()
                                    .rounded(9)
                                    .hover(move |s| s.bg(icon_hover))
                                    .children_with_response(|ui| {
                                        ui.icon(IconName::Copy).size(15).text_color(pal.fg_dim);
                                    });
                                if copy_resp.clicked() {
                                    if self.editor_body.is_empty() {
                                        actions.push(ViewAction::Toast {
                                            message: "这条便签还是空的".into(),
                                            is_error: false,
                                        });
                                    } else {
                                        actions.push(ViewAction::Copy(self.editor_body.clone()));
                                        actions.push(ViewAction::Toast {
                                            message: "已复制便签正文".into(),
                                            is_error: false,
                                        });
                                    }
                                }
                            }
                        });

                    // Inline rename bar (compact, separated cleanly from the paper)
                    if self.renaming {
                        ui.row()
                            .w_fill()
                            .px(12)
                            .py(8)
                            .gap(6)
                            .items_center()
                            .bg(pal.field.alpha(0.55))
                            .border_b(1, pal.separator)
                            .children(|ui| {
                                let inp = ui
                                    .text_input(&mut self.rename_buf)
                                    .w_fill()
                                    .small()
                                    .placeholder("输入便签标题...")
                                    .autofocus();
                                let submit = inp.submitted();
                                if (ui.button("保存").primary().small().clicked() || submit)
                                    && !self.active_id.is_empty()
                                {
                                    self.flush_pending(actions);
                                    let trimmed = strip_pin_prefix(self.rename_buf.trim());
                                    if !trimmed.is_empty() {
                                        let full = if cur_pinned {
                                            format!("★ {trimmed}")
                                        } else {
                                            trimmed.to_string()
                                        };
                                        let capped = truncate_utf8(&full, MAX_TITLE_BYTES);
                                        let mut values = Map::new();
                                        values.insert("id".into(), json!(self.active_id));
                                        values.insert("title".into(), json!(capped));
                                        actions.push(ViewAction::Send {
                                            action: "note-rename".into(),
                                            values,
                                        });
                                    }
                                    self.renaming = false;
                                }
                                if icon_button(ui, IconName::Close, "取消重命名", true) {
                                    self.renaming = false;
                                }
                            });
                    }

                    // Body area: fills remaining viewport height and scrolls internally
                    if self.notes.is_empty() {
                        ui.column()
                            .w_fill()
                            .h_fill()
                            .center()
                            .gap(10)
                            .children(|ui| {
                                ui.icon(IconName::FileText).size(30).text_color(pal.fg_faint);
                                ui.text("还没有便签")
                                    .text_size(14)
                                    .font_bold()
                                    .text_color(pal.fg_dim);
                                ui.text("写点什么，停手即自动保存")
                                    .text_size(11)
                                    .text_color(pal.fg_faint);
                                if ui.button("新建便签").icon(IconName::Plus).primary().small().clicked()
                                {
                                    self.request_add_note(actions);
                                }
                            });
                    } else {
                        ui.column().w_fill().h_fill().px(14).py(10).children(|ui| {
                            let area = ui
                                .textarea(&mut self.editor_body)
                                .w_fill()
                                .h_fill()
                                .unframed()
                                .placeholder("在这里记录灵感，停手即自动保存…");
                            if area.changed() {
                                if self.editor_body.len() > MAX_BODY_BYTES {
                                    self.editor_body =
                                        truncate_utf8(&self.editor_body, MAX_BODY_BYTES)
                                            .to_string();
                                    actions.push(ViewAction::Toast {
                                        message: "便签正文已达到 64 KiB 上限".into(),
                                        is_error: true,
                                    });
                                }
                                self.store.edit(&self.active_id, &self.editor_body);
                                self.pending_save_at = Some(
                                    Instant::now() + Duration::from_millis(SAVE_DEBOUNCE_MS),
                                );
                            }
                        });

                        // Pinned footer: char count, save status, "..." overflow menu popover
                        let chars = self.editor_body.chars().count();
                        let dirty = self.store.get(&self.active_id).is_some_and(|d| d.dirty);
                        let status_text = if !state.notes.ready {
                            "尚未就绪"
                        } else if dirty {
                            "等待确认…"
                        } else if state.notes.saving {
                            "保存中…"
                        } else {
                            "已保存"
                        };
                        let more_hover = pal.field_hover;
                        ui.row()
                            .w_fill()
                            .px(14)
                            .py(8)
                            .gap(10)
                            .items_center()
                            .border_t(1, pal.separator)
                            .children(|ui| {
                                ui.text(format_args!("{chars} 字"))
                                    .text_size(11)
                                    .tabular_nums(true)
                                    .text_color(pal.fg_dim);
                                ui.spacer();
                                ui.text(status_text)
                                    .text_size(11)
                                    .text_color(if dirty { pal.accent } else { pal.fg_dim });
                                let (_, more_resp) = ui
                                    .row()
                                    .size(32, 32)
                                    .center()
                                    .rounded(9)
                                    .bg(pal.field)
                                    .border(1, pal.border)
                                    .hover(move |s| s.bg(more_hover))
                                    .children_with_response(|ui| {
                                        ui.icon(IconName::More).size(15).text_color(pal.fg);
                                    });
                                menu_shown = ui
                                    .popover(&more_resp)
                                    .anchor(&more_resp)
                                    .side(Side::Top)
                                    .align(Align::End)
                                    .w(164)
                                    .children(|ui| {
                                        let danger_hover = pal.danger_soft;
                                        let (_, del_resp) = ui
                                            .row()
                                            .w_fill()
                                            .h(34)
                                            .px(10)
                                            .gap(8)
                                            .items_center()
                                            .rounded(8)
                                            .hover(move |s| s.bg(danger_hover))
                                            .children_with_response(|ui| {
                                                ui.icon(IconName::Trash)
                                                    .size(14)
                                                    .text_color(pal.danger);
                                                ui.text("移到回收站")
                                                    .text_size(12)
                                                    .text_color(pal.danger);
                                            });
                                        if del_resp.clicked() {
                                            ui.close_popover();
                                            if self.trash.len() >= MAX_NOTES {
                                                actions.push(ViewAction::Toast {
                                                    message: "回收站已达上限，请先清理后再删除".into(),
                                                    is_error: true,
                                                });
                                            } else {
                                                self.flush_pending(actions);
                                                self.renaming = false;
                                                let id = self.active_id.clone();
                                                let mut values = Map::new();
                                                values.insert("id".into(), json!(id));
                                                actions.push(ViewAction::Send {
                                                    action: "note-delete".into(),
                                                    values,
                                                });
                                                self.undo_note_id = Some(id);
                                                self.undo_until =
                                                    Some(Instant::now() + Duration::from_secs(7));
                                            }
                                        }
                                    })
                                    .is_some();
                            });
                    }
                });

            self.picker_open = picker_shown;
            self.menu_open = menu_shown;

            // Undo delete banner sits cleanly beneath the pinned card
            if let Some(undo_id) = self.undo_note_id.clone() {
                card(pal, ui, 10, 6, |ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text("已移到回收站").text_size(12).text_color(pal.fg_dim);
                        ui.spacer();
                        if ui.button("撤销").icon(IconName::Undo).small().clicked() {
                            let mut values = Map::new();
                            values.insert("id".into(), json!(undo_id));
                            actions.push(ViewAction::Send {
                                action: "note-restore".into(),
                                values,
                            });
                            self.undo_note_id = None;
                            self.undo_until = None;
                        }
                        if icon_button(ui, IconName::Close, "关闭提示", true) {
                            self.undo_note_id = None;
                            self.undo_until = None;
                        }
                    });
                });
            }
        });

        if animating {
            ui.request_repaint();
        }
    }

    fn picker_popover_ui(
        &mut self,
        ui: &mut Ui<'_>,
        pal: &Palette,
        actions: &mut Vec<ViewAction>,
    ) {
        let count_text = match self.list_tab {
            ListTab::Active => format!("{} 条", self.notes.len()),
            ListTab::Trash => format!("{} 条可恢复", self.trash.len()),
        };

        // Top tabs matching native/views/notes.js
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            for (tab, label) in [(ListTab::Active, "便签"), (ListTab::Trash, "回收站")] {
                let active = self.list_tab == tab;
                let hover = pal.row_hover;
                let (_, resp) = ui
                    .row()
                    .h(28)
                    .px(10)
                    .center()
                    .rounded(8)
                    .bg(if active {
                        pal.accent_ghost
                    } else {
                        Color::hex(0).alpha(0.0)
                    })
                    .hover(move |s| s.bg(hover))
                    .children_with_response(|ui| {
                        ui.text(label)
                            .text_size(12)
                            .text_color(if active { pal.accent } else { pal.fg_dim });
                    });
                if resp.clicked() {
                    self.list_tab = tab;
                }
            }
            ui.spacer();
            ui.text(count_text)
                .text_size(11)
                .tabular_nums(true)
                .text_color(pal.fg_dim);
        });

        if self.list_tab == ListTab::Active {
            ui.row()
                .w_fill()
                .px(8)
                .py(2)
                .gap(6)
                .items_center()
                .bg(pal.field)
                .rounded(8)
                .border(1, pal.border)
                .children(|ui| {
                    ui.icon(IconName::Search).size(13).text_color(pal.fg_dim);
                    ui.text_input(&mut self.search)
                        .w_fill()
                        .small()
                        .unframed()
                        .clearable()
                        .placeholder("搜索标题或正文...");
                });

            let q = self.search.trim().to_lowercase();
            let filtered: Vec<NoteItem> = self
                .notes
                .iter()
                .filter(|n| {
                    q.is_empty()
                        || n.title.to_lowercase().contains(&q)
                        || n.body.to_lowercase().contains(&q)
                })
                .cloned()
                .collect();

            if filtered.is_empty() {
                ui.column().w_fill().py(20).center().gap(6).children(|ui| {
                    ui.icon(IconName::FileText).size(18).text_color(pal.fg_faint);
                    ui.text(if self.notes.is_empty() {
                        "还没有便签"
                    } else {
                        "没有匹配的便签"
                    })
                    .text_size(12)
                    .text_color(pal.fg_faint);
                });
                return;
            }

            let mut pick_note: Option<NoteItem> = None;
            let mut move_req: Option<(String, usize)> = None;
            let row_hover = pal.row_hover;
            let icon_hover = pal.field_hover;
            let can_reorder = q.is_empty();

            ui.scroll().w_fill().max_h(220).children(|ui| {
                ui.column().w_fill().gap(3).children(|ui| {
                    for (disp_idx, note) in filtered.iter().enumerate() {
                        let selected = note.id == self.active_id;
                        let pinned = is_pinned(&note.title);
                        let clean_title = {
                            let s = strip_pin_prefix(&note.title);
                            if s.is_empty() { "未命名便签" } else { s }
                        };
                        let prev_same_group = can_reorder
                            && disp_idx > 0
                            && is_pinned(&filtered[disp_idx - 1].title) == pinned;
                        let next_same_group = can_reorder
                            && disp_idx + 1 < filtered.len()
                            && is_pinned(&filtered[disp_idx + 1].title) == pinned;

                        ui.key(&note.id, |ui| {
                            ui.row()
                                .w_fill()
                                .h(34)
                                .pl(6)
                                .pr(4)
                                .gap(6)
                                .items_center()
                                .rounded(8)
                                .bg(if selected {
                                    pal.accent_ghost
                                } else {
                                    Color::hex(0).alpha(0.0)
                                })
                                .hover(move |s| s.bg(row_hover))
                                .children(|ui| {
                                    ui.row()
                                        .w(2)
                                        .h(18)
                                        .rounded(1)
                                        .bg(if selected {
                                            pal.accent
                                        } else {
                                            Color::hex(0).alpha(0.0)
                                        });
                                    let (_, sel) = ui
                                        .row()
                                        .w_fill()
                                        .h_fill()
                                        .gap(6)
                                        .items_center()
                                        .children_with_response(|ui| {
                                            if pinned {
                                                ui.icon(IconName::Star)
                                                    .size(12)
                                                    .text_color(pal.accent);
                                            }
                                            ui.text(clean_title)
                                                .text_size(12)
                                                .text_color(if selected {
                                                    pal.accent
                                                } else {
                                                    pal.fg
                                                })
                                                .truncate();
                                        });
                                    if sel.clicked() {
                                        pick_note = Some(note.clone());
                                    }

                                    if can_reorder {
                                        let (_, up) = ui
                                            .row()
                                            .size(24, 24)
                                            .center()
                                            .rounded(6)
                                            .when(prev_same_group, |r| {
                                                r.hover(move |s| s.bg(icon_hover))
                                            })
                                            .children_with_response(|ui| {
                                                ui.icon(IconName::ArrowUp).size(12).text_color(
                                                    if prev_same_group {
                                                        pal.fg
                                                    } else {
                                                        pal.fg_faint.alpha(0.22)
                                                    },
                                                );
                                            });
                                        if up.clicked()
                                            && prev_same_group
                                            && let Some(to) = move_to_display_target(
                                                &self.raw_notes,
                                                &note.id,
                                                &filtered[disp_idx - 1].id,
                                                true,
                                            )
                                        {
                                            move_req = Some((note.id.clone(), to));
                                        }

                                        let (_, dn) = ui
                                            .row()
                                            .size(24, 24)
                                            .center()
                                            .rounded(6)
                                            .when(next_same_group, |r| {
                                                r.hover(move |s| s.bg(icon_hover))
                                            })
                                            .children_with_response(|ui| {
                                                ui.icon(IconName::ArrowDown).size(12).text_color(
                                                    if next_same_group {
                                                        pal.fg
                                                    } else {
                                                        pal.fg_faint.alpha(0.22)
                                                    },
                                                );
                                            });
                                        if dn.clicked()
                                            && next_same_group
                                            && let Some(to) = move_to_display_target(
                                                &self.raw_notes,
                                                &note.id,
                                                &filtered[disp_idx + 1].id,
                                                false,
                                            )
                                        {
                                            move_req = Some((note.id.clone(), to));
                                        }
                                    }
                                });
                        });
                    }
                });
            });

            if let Some(note) = pick_note {
                self.flush_pending(actions);
                self.active_id = note.id.clone();
                self.editor_body = self
                    .store
                    .get(&note.id)
                    .map(|d| d.body.clone())
                    .unwrap_or_else(|| note.body.clone());
                self.renaming = false;
                ui.close_popover();
                let mut values = Map::new();
                values.insert("id".into(), json!(note.id));
                actions.push(ViewAction::Send {
                    action: "note-select".into(),
                    values,
                });
            }
            if let Some((id, to)) = move_req {
                self.flush_pending(actions);
                let mut values = Map::new();
                values.insert("id".into(), json!(id));
                values.insert("to".into(), json!(to));
                actions.push(ViewAction::Send {
                    action: "note-move".into(),
                    values,
                });
            }
        } else if self.trash.is_empty() {
            ui.column().w_fill().py(20).center().gap(6).children(|ui| {
                ui.icon(IconName::Trash).size(18).text_color(pal.fg_faint);
                ui.text("回收站是空的")
                    .text_size(12)
                    .text_color(pal.fg_faint);
            });
        } else {
            let mut restore_id: Option<String> = None;
            let row_hover = pal.row_hover;
            ui.scroll().w_fill().max_h(220).children(|ui| {
                ui.column().w_fill().gap(3).children(|ui| {
                    for note in &self.trash {
                        let clean_title = strip_pin_prefix(&note.title);
                        ui.key(&note.id, |ui| {
                            ui.row()
                                .w_fill()
                                .h(34)
                                .px(8)
                                .gap(6)
                                .items_center()
                                .rounded(8)
                                .hover(move |s| s.bg(row_hover))
                                .children(|ui| {
                                    ui.text(if clean_title.is_empty() {
                                        "未命名便签"
                                    } else {
                                        clean_title
                                    })
                                    .text_size(12)
                                    .text_color(pal.fg_dim)
                                    .truncate();
                                    ui.spacer();
                                    if ui.button("恢复").icon(IconName::Undo).small().clicked() {
                                        restore_id = Some(note.id.clone());
                                    }
                                });
                        });
                    }
                });
            });
            if let Some(id) = restore_id {
                if self.notes.len() >= MAX_NOTES {
                    actions.push(ViewAction::Toast {
                        message: "便签数量已达上限".into(),
                        is_error: true,
                    });
                } else {
                    self.flush_pending(actions);
                    let mut values = Map::new();
                    values.insert("id".into(), json!(id));
                    actions.push(ViewAction::Send {
                        action: "note-restore".into(),
                        values,
                    });
                    self.list_tab = ListTab::Active;
                    ui.close_popover();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(rev: i64, body: &str) -> NotesModel {
        NotesModel {
            version: 1,
            revision: rev,
            next_id: 3,
            active_id: "note-1".into(),
            notes: vec![
                NoteItem {
                    id: "note-1".into(),
                    title: "A".into(),
                    body: body.into(),
                    ..Default::default()
                },
                NoteItem {
                    id: "note-2".into(),
                    title: "★ Pinned".into(),
                    body: String::new(),
                    ..Default::default()
                },
                NoteItem {
                    id: "note-3".into(),
                    title: "★NoSpace".into(),
                    body: String::new(),
                    ..Default::default()
                },
            ],
            trash: vec![],
        }
    }

    #[test]
    fn draft_store_ignores_stale_undo_snapshot_until_revision_advances() {
        let mut store = NoteDraftStore::new();
        assert!(store.accept(&model(1, "A")));
        assert!(store.edit("note-1", "B"));
        store.sent("note-1", "B");
        assert!(store.edit("note-1", "A"));
        assert!(!store.accept(&model(0, "old")));
        assert!(store.get("note-1").unwrap().dirty);
        assert!(store.accept(&model(1, "A")));
        assert!(store.get("note-1").unwrap().dirty);
        store.sent("note-1", "A");
        assert!(store.accept(&model(2, "A")));
        assert!(!store.get("note-1").unwrap().dirty);
    }

    #[test]
    fn pinned_notes_handle_missing_space_and_sort_first() {
        let m = model(1, "body");
        assert!(is_pinned("★ Pinned"));
        assert!(is_pinned("★NoSpace"));
        assert_eq!(strip_pin_prefix("★ Pinned"), "Pinned");
        assert_eq!(strip_pin_prefix("★NoSpace"), "NoSpace");
        let s = sorted_notes(&m.notes);
        assert_eq!(s[0].id, "note-2");
        assert_eq!(s[1].id, "note-3");
        assert_eq!(s[2].id, "note-1");
    }

    #[test]
    fn move_respects_pin_groups_and_uses_raw_model_indices() {
        let m = model(1, "body");
        // Cross-group move (unpinned -> pinned) must be rejected.
        assert_eq!(move_to_display_target(&m.notes, "note-1", "note-3", true), None);
        // Raw array is [note-1, note-2 (pinned), note-3 (pinned)].
        // Placing note-3 before note-2 yields [note-1, note-3, note-2] -> 1-based to = 2.
        assert_eq!(
            move_to_display_target(&m.notes, "note-3", "note-2", true),
            Some(2)
        );
        // Placing note-2 after note-3 yields [note-1, note-3, note-2] -> 1-based to = 3.
        assert_eq!(
            move_to_display_target(&m.notes, "note-2", "note-3", false),
            Some(3)
        );
    }

    #[test]
    fn strip_pin_handles_repeated_markers_and_prune_keeps_dirty() {
        assert_eq!(strip_pin_prefix("★ ★ Foo"), "Foo");
        assert_eq!(strip_pin_prefix("★★Foo"), "Foo");

        let mut store = NoteDraftStore::new();
        assert!(store.accept(&model(1, "A")));
        assert!(store.edit("note-1", "dirty"));
        let mut live = HashSet::new();
        live.insert("note-2".to_string());
        store.prune(&live);
        assert!(store.get("note-1").is_some()); // dirty entry kept
        assert!(store.get("note-2").is_some()); // live entry kept
        assert!(store.get("note-3").is_none()); // dead clean entry pruned

        store.sent("note-1", "dirty");
        store.reconnect();
        assert!(store.get("note-1").unwrap().sent_body.is_none());
    }

    #[test]
    fn pending_add_auto_selects_new_note_and_clears_rename() {
        let mut view = NotesView::new();
        let mut state = AppState::default();
        state.notes.ready = true;
        state.notes.model = Some(model(1, "A"));
        view.sync_state(&state);
        assert_eq!(view.active_id, "note-1");

        let mut actions = Vec::new();
        view.renaming = true;
        view.request_add_note(&mut actions);
        assert!(!view.renaming);
        assert!(view.pending_add.is_some());

        let mut m2 = model(2, "A");
        m2.notes.push(NoteItem {
            id: "note-4".into(),
            title: "新便签".into(),
            body: "hello".into(),
            ..Default::default()
        });
        state.notes.model = Some(m2);
        view.sync_state(&state);
        assert_eq!(view.active_id, "note-4");
        assert_eq!(view.editor_body, "hello");
        assert!(view.pending_add.is_none());
    }
}
