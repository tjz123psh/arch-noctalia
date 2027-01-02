use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use gtk::pango;
use gtk::prelude::*;
use serde_json::{Map, json};

use crate::state::{AppState, NoteItem, NotesModel, NotesSnapshot};
use crate::ui;
use crate::views::{AppCtx, View};

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_TITLE_BYTES: usize = 180;
const MAX_NOTES: usize = 80;
const MAX_TRASH: usize = 80;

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
                // Matching an old snapshot is not an acknowledgement: user may have
                // typed B, sent B, and undone to A before stale A arrived.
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
}

fn is_pinned(title: &str) -> bool {
    title.starts_with("★ ")
}

fn strip_pin_prefix(title: &str) -> &str {
    title.strip_prefix("★ ").unwrap_or(title)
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

fn move_target_index(notes: &[NoteItem], from_id: &str, target_id: &str, before: bool) -> Option<usize> {
    let rest: Vec<&NoteItem> = notes.iter().filter(|n| n.id != from_id).collect();
    let at = rest.iter().position(|n| n.id == target_id)?;
    let to = at + if before { 1 } else { 2 };
    if to >= 1 && to <= notes.len() {
        Some(to)
    } else {
        None
    }
}

fn apply_markdown_tags(buffer: &gtk::TextBuffer, h1: &gtk::TextTag, h2: &gtk::TextTag) {
    let (start, end) = buffer.bounds();
    buffer.remove_tag(h1, &start, &end);
    buffer.remove_tag(h2, &start, &end);
    let text = buffer.text(&start, &end, true);
    let mut offset = 0i32;
    for line in text.split('\n') {
        let char_len = line.chars().count() as i32;
        if line.starts_with("# ") {
            let s = buffer.iter_at_offset(offset);
            let e = buffer.iter_at_offset(offset + char_len);
            buffer.apply_tag(h1, &s, &e);
        } else if line.starts_with("## ") {
            let s = buffer.iter_at_offset(offset);
            let e = buffer.iter_at_offset(offset + char_len);
            buffer.apply_tag(h2, &s, &e);
        }
        offset += char_len + 1;
    }
}

struct BufferRecord {
    buffer: gtk::TextBuffer,
    h1: gtk::TextTag,
    h2: gtk::TextTag,
    suppressed: Rc<Cell<bool>>,
    signals: Vec<glib::SignalHandlerId>,
}

struct RowWidgets {
    row: gtk::Box,
    title: gtk::Label,
    select: gtk::Button,
    up: Option<gtk::Button>,
    down: Option<gtk::Button>,
    restore: Option<gtk::Button>,
}

pub struct NotesView {
    ctx: Rc<AppCtx>,
    widget: gtk::Box,
    drafts: RefCell<NoteDraftStore>,
    buffers: RefCell<HashMap<String, BufferRecord>>,
    rows: RefCell<HashMap<String, RowWidgets>>,
    trash_rows: RefCell<HashMap<String, RowWidgets>>,
    snapshot: RefCell<NotesSnapshot>,
    notes: RefCell<Vec<NoteItem>>,
    trash: RefCell<Vec<NoteItem>>,
    active_id: RefCell<String>,
    requested_id: RefCell<String>,
    rename_id: RefCell<String>,
    deleted_id: RefCell<String>,
    awaiting_delete: Cell<bool>,
    undo_dismissed: Cell<bool>,
    ready: Cell<bool>,
    was_ready: Cell<bool>,
    shown: Cell<bool>,
    reduced_motion: Cell<bool>,
    local_error: RefCell<String>,
    pending_add: RefCell<Option<HashSet<String>>>,
    pending_add_timer: RefCell<Option<glib::SourceId>>,
    row_stagger_timer: RefCell<Option<glib::SourceId>>,
    list_button: gtk::MenuButton,
    list_popover: gtk::Popover,
    list_shell: gtk::Box,
    list_stack: gtk::Stack,
    normal_tab: gtk::Button,
    trash_tab: gtk::Button,
    list_count: gtk::Label,
    normal_list: gtk::Box,
    recycle_list: gtk::Box,
    empty_list: gtk::Box,
    empty_trash: gtk::Box,
    selector_title: gtk::Label,
    add_button: gtk::Button,
    empty_add: gtk::Button,
    pin_action: gtk::Button,
    pin_icon: gtk::Image,
    rename_action: gtk::Button,
    copy_action: gtk::Button,
    edit_popover: gtk::Popover,
    actions_button: gtk::MenuButton,
    delete_button: gtk::Button,
    rename_revealer: gtk::Revealer,
    rename_entry: gtk::Entry,
    notice_revealer: gtk::Revealer,
    notice_box: gtk::Box,
    notice_text: gtk::Label,
    body_stack: gtk::Stack,
    editor: gtk::TextView,
    count_label: gtk::Label,
    status_label: gtk::Label,
    undo_revealer: gtk::Revealer,
}

impl NotesView {
    pub fn new(ctx: Rc<AppCtx>) -> Rc<Self> {
        let page = ui::vbox(9, &["notes-page"]);
        page.set_vexpand(true);

        let header = ui::hbox(7, &["page-header"]);
        let heading = ui::label("便签", &["title"]);
        heading.set_hexpand(true);
        let add_button = ui::icon_button("plus", "新建便签", &["note-add-button"]);
        add_button.set_child(Some(&ui::icon("plus", 22)));
        header.append(&heading);
        header.append(&add_button);
        page.append(&header);

        let list_button = gtk::MenuButton::builder()
            .hexpand(true)
            .tooltip_text("切换便签与查看回收站")
            .always_show_arrow(false)
            .build();
        list_button.add_css_class("note-selector");
        let sel_row = ui::hbox(8, &[]);
        let selector_title = ui::label("便签", &["note-selector-title"]);
        selector_title.set_hexpand(true);
        sel_row.append(&selector_title);
        sel_row.append(&ui::icon("chevron-down", 15));
        list_button.set_child(Some(&sel_row));

        let list_popover = gtk::Popover::builder()
            .has_arrow(false)
            .autohide(true)
            .position(gtk::PositionType::Bottom)
            .build();
        list_popover.add_css_class("notes-picker");
        list_button.set_popover(Some(&list_popover));

        let list_shell = ui::vbox(6, &["notes-list-shell"]);
        list_shell.set_size_request(300, -1);
        let list_tabs = ui::hbox(5, &[]);
        let normal_tab = ui::button("便签", None, &["list-tab", "active"]);
        let trash_tab = ui::button("回收站", None, &["list-tab"]);
        let list_count = ui::label("", &["caption"]);
        list_count.set_hexpand(true);
        list_count.set_xalign(1.0);
        list_tabs.append(&normal_tab);
        list_tabs.append(&trash_tab);
        list_tabs.append(&list_count);
        list_shell.append(&list_tabs);

        let list_stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(120)
            .build();
        let normal_list = ui::vbox(3, &[]);
        let recycle_list = ui::vbox(3, &[]);
        let make_empty = |text: &str| {
            let b = ui::vbox(4, &["list-empty"]);
            b.append(&ui::icon("note", 18));
            let c = ui::label(text, &["caption"]);
            c.set_xalign(0.5);
            b.append(&c);
            b
        };
        let empty_list = make_empty("还没有便签");
        let empty_trash = make_empty("回收站是空的");
        normal_list.append(&empty_list);
        recycle_list.append(&empty_trash);

        let make_scroller = |child: &gtk::Box| {
            let sc = gtk::ScrolledWindow::builder()
                .hexpand(true)
                .propagate_natural_height(true)
                .max_content_height(174)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vscrollbar_policy(gtk::PolicyType::Automatic)
                .build();
            sc.add_css_class("list-scroll");
            sc.set_child(Some(child));
            sc
        };
        list_stack.add_named(&make_scroller(&normal_list), Some("notes"));
        list_stack.add_named(&make_scroller(&recycle_list), Some("trash"));
        list_stack.set_visible_child_name("notes");
        list_shell.append(&list_stack);
        list_popover.set_child(Some(&list_shell));

        let notice_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ui::duration::REVEAL)
            .build();
        let notice_box = ui::vbox(0, &["inline-notice"]);
        let notice_text = ui::paragraph("", &["caption"]);
        notice_box.append(&notice_text);
        notice_revealer.set_child(Some(&notice_box));
        page.append(&notice_revealer);

        let card = ui::card(&["notes-card", "rise", "rise-0"]);
        card.set_spacing(0);
        card.set_vexpand(true);
        page.append(&card);

        let selector_row = ui::hbox(6, &["notes-selector-row"]);
        let pin_action = ui::icon_button("non-starred-symbolic", "置顶 / 取消置顶", &["note-tool-button"]);
        let pin_icon = pin_action
            .child()
            .and_then(|c| c.first_child())
            .and_downcast::<gtk::Image>()
            .unwrap_or_else(|| ui::icon("non-starred-symbolic", 16));
        let rename_action = ui::icon_button("pencil", "重命名", &["note-tool-button"]);
        let copy_action = ui::icon_button("copy", "复制正文", &["note-tool-button"]);
        selector_row.append(&list_button);
        selector_row.append(&pin_action);
        selector_row.append(&rename_action);
        selector_row.append(&copy_action);
        card.append(&selector_row);

        let edit_popover = gtk::Popover::builder().has_arrow(false).autohide(true).build();
        let actions_box = ui::vbox(3, &["note-actions"]);
        let delete_button = ui::button("移到回收站", Some("trash"), &["note-menu-action", "danger"]);
        delete_button.set_tooltip_text(Some("移到回收站"));
        actions_box.append(&delete_button);
        edit_popover.set_child(Some(&actions_box));

        let rename_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ui::duration::REVEAL)
            .build();
        let rename_row = ui::hbox(5, &["rename-row"]);
        let rename_entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("便签名称")
            .build();
        let rename_save = ui::button("保存", None, &["primary-button"]);
        let rename_cancel = ui::icon_button("x", "取消重命名", &[]);
        rename_row.append(&rename_entry);
        rename_row.append(&rename_save);
        rename_row.append(&rename_cancel);
        rename_revealer.set_child(Some(&rename_row));
        card.append(&rename_revealer);

        let body_stack = gtk::Stack::builder()
            .vexpand(true)
            .hexpand(true)
            .hhomogeneous(false)
            .vhomogeneous(false)
            .build();
        let paper = ui::vbox(0, &["notes-paper-shell"]);
        paper.set_vexpand(true);
        let editor_scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .min_content_height(140)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .build();
        editor_scroll.add_css_class("editor-scroll");
        let editor = gtk::TextView::builder()
            .vexpand(true)
            .hexpand(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(18)
            .right_margin(18)
            .top_margin(12)
            .bottom_margin(160)
            .pixels_above_lines(2)
            .pixels_below_lines(3)
            .im_module("wayland")
            .editable(false)
            .build();
        editor.add_css_class("notes-paper");
        editor_scroll.set_child(Some(&editor));
        paper.append(&editor_scroll);
        body_stack.add_named(&paper, Some("editor"));

        let empty = ui::vbox(8, &["empty-state"]);
        empty.set_valign(gtk::Align::Center);
        let empty_icon = ui::icon("accessories-text-editor-symbolic", 30);
        empty_icon.set_halign(gtk::Align::Center);
        let empty_title = ui::label("还没有便签", &["empty-title"]);
        empty_title.set_xalign(0.5);
        let empty_hint = ui::label("写点什么，停手即自动保存", &["caption"]);
        empty_hint.set_xalign(0.5);
        let empty_add = ui::button("新建便签", Some("plus"), &["primary-button"]);
        empty_add.set_halign(gtk::Align::Center);
        empty.append(&empty_icon);
        empty.append(&empty_title);
        empty.append(&empty_hint);
        empty.append(&empty_add);
        body_stack.add_named(&empty, Some("empty"));
        body_stack.set_visible_child_name("empty");
        card.append(&body_stack);

        let footer_layer = ui::vbox(0, &["note-footer-layer"]);
        let footer = ui::hbox(10, &["note-footer"]);
        footer.set_halign(gtk::Align::Fill);
        let count_label = ui::label("0 字", &["caption"]);
        let status_label = ui::label("正在连接…", &["status-label"]);
        status_label.set_hexpand(true);
        status_label.set_xalign(1.0);
        let actions_button = gtk::MenuButton::builder()
            .tooltip_text("便签操作")
            .icon_name("view-more-symbolic")
            .always_show_arrow(false)
            .popover(&edit_popover)
            .build();
        actions_button.add_css_class("note-actions-button");
        footer.append(&count_label);
        footer.append(&status_label);
        footer.append(&actions_button);
        footer_layer.append(&footer);
        card.append(&footer_layer);

        let undo_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ui::duration::REVEAL)
            .build();
        let undo_row = ui::hbox(7, &["undo-row"]);
        let undo_text = ui::label("已移到回收站", &["caption"]);
        undo_text.set_hexpand(true);
        let undo_restore = ui::button("撤销", Some("arrow-back-up"), &["soft-button"]);
        let undo_close = ui::icon_button("x", "关闭提示", &[]);
        undo_row.append(&undo_text);
        undo_row.append(&undo_restore);
        undo_row.append(&undo_close);
        undo_revealer.set_child(Some(&undo_row));
        page.append(&undo_revealer);

        let view = Rc::new(Self {
            ctx,
            widget: page,
            drafts: RefCell::new(NoteDraftStore::new()),
            buffers: RefCell::new(HashMap::new()),
            rows: RefCell::new(HashMap::new()),
            trash_rows: RefCell::new(HashMap::new()),
            snapshot: RefCell::new(NotesSnapshot::default()),
            notes: RefCell::new(Vec::new()),
            trash: RefCell::new(Vec::new()),
            active_id: RefCell::new(String::new()),
            requested_id: RefCell::new(String::new()),
            rename_id: RefCell::new(String::new()),
            deleted_id: RefCell::new(String::new()),
            awaiting_delete: Cell::new(false),
            undo_dismissed: Cell::new(false),
            ready: Cell::new(false),
            was_ready: Cell::new(false),
            shown: Cell::new(false),
            reduced_motion: Cell::new(false),
            local_error: RefCell::new(String::new()),
            pending_add: RefCell::new(None),
            pending_add_timer: RefCell::new(None),
            row_stagger_timer: RefCell::new(None),
            list_button,
            list_popover,
            list_shell,
            list_stack,
            normal_tab,
            trash_tab,
            list_count,
            normal_list,
            recycle_list,
            empty_list,
            empty_trash,
            selector_title,
            add_button,
            empty_add,
            pin_action,
            pin_icon,
            rename_action,
            copy_action,
            edit_popover,
            actions_button,
            delete_button,
            rename_revealer,
            rename_entry,
            notice_revealer,
            notice_box,
            notice_text,
            body_stack,
            editor,
            count_label,
            status_label,
            undo_revealer,
        });

        // Wire callbacks
        {
            let v = Rc::clone(&view);
            view.add_button.connect_clicked(move |_| v.add_note());
        }
        {
            let v = Rc::clone(&view);
            view.empty_add.connect_clicked(move |_| v.add_note());
        }
        {
            let v = Rc::clone(&view);
            view.pin_action.connect_clicked(move |_| v.toggle_pin());
        }
        {
            let v = Rc::clone(&view);
            view.rename_action.connect_clicked(move |_| v.begin_rename());
        }
        {
            let v = Rc::clone(&view);
            view.copy_action.connect_clicked(move |_| v.copy_body());
        }
        {
            let v = Rc::clone(&view);
            view.delete_button.connect_clicked(move |_| {
                v.edit_popover.popdown();
                v.delete_note();
            });
        }
        {
            let v = Rc::clone(&view);
            view.normal_tab.connect_clicked(move |_| v.select_list("notes"));
        }
        {
            let v = Rc::clone(&view);
            view.trash_tab.connect_clicked(move |_| v.select_list("trash"));
        }
        {
            let v = Rc::clone(&view);
            view.list_popover.connect_show(move |_| {
                let width = v.list_button.width().max(300);
                v.list_shell.set_size_request(width, -1);
                v.stagger_rows();
            });
        }
        {
            let v = Rc::clone(&view);
            view.rename_entry.connect_activate(move |_| v.commit_rename());
        }
        {
            let v = Rc::clone(&view);
            rename_save.connect_clicked(move |_| v.commit_rename());
        }
        {
            let v = Rc::clone(&view);
            rename_cancel.connect_clicked(move |_| v.cancel_rename());
        }
        {
            let v = Rc::clone(&view);
            undo_restore.connect_clicked(move |_| {
                let id = v.deleted_id.borrow().clone();
                v.restore_note(&id);
            });
        }
        {
            let v = Rc::clone(&view);
            undo_close.connect_clicked(move |_| {
                v.undo_dismissed.set(true);
                v.undo_revealer.set_reveal_child(false);
            });
        }
        // Ctrl+S on editor
        {
            let keys = gtk::EventControllerKey::new();
            let v = Rc::clone(&view);
            keys.connect_key_pressed(move |_, key, _, mods| {
                if mods.contains(gdk::ModifierType::CONTROL_MASK)
                    && (key == gdk::Key::s || key == gdk::Key::S)
                {
                    v.flush_all();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            view.editor.add_controller(keys);
        }
        // Esc on rename entry
        {
            let keys = gtk::EventControllerKey::new();
            let v = Rc::clone(&view);
            keys.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    v.cancel_rename();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            view.rename_entry.add_controller(keys);
        }

        view
    }

    fn current_note(&self) -> Option<NoteItem> {
        let active = self.active_id.borrow();
        self.notes.borrow().iter().find(|n| n.id == *active).cloned()
    }

    fn send(&self, action: &str, values: Map<String, serde_json::Value>) -> bool {
        if self.ctx.send(action, values) {
            self.local_error.borrow_mut().clear();
            true
        } else {
            let msg = "后台暂不可用，草稿仍保留在窗口中";
            *self.local_error.borrow_mut() = msg.to_string();
            self.ctx.toast(msg, true);
            self.refresh_status();
            false
        }
    }

    fn send_draft(&self, id: &str, force: bool) -> bool {
        let (dirty, body, same_sent) = {
            let store = self.drafts.borrow();
            let Some(draft) = store.get(id) else {
                return true;
            };
            (
                draft.dirty,
                draft.body.clone(),
                draft.sent_body.as_deref() == Some(draft.body.as_str())
                    && draft.sent_generation == Some(draft.generation),
            )
        };
        if !dirty || !self.notes.borrow().iter().any(|n| n.id == id) {
            return true;
        }
        if body.len() > MAX_BODY_BYTES {
            *self.local_error.borrow_mut() =
                "正文超过 64 KiB，草稿仍保留；缩短后才能保存".to_string();
            self.refresh_status();
            return false;
        }
        if !force && same_sent {
            return true;
        }
        let mut map = Map::new();
        map.insert("id".into(), json!(id));
        map.insert("body".into(), json!(body));
        if !self.send("note-edit", map) {
            return false;
        }
        self.drafts.borrow_mut().sent(id, &body);
        true
    }

    fn flush_all(&self) -> bool {
        let dirty_ids: Vec<String> = self
            .drafts
            .borrow()
            .entries
            .iter()
            .filter(|(_, d)| d.dirty)
            .map(|(k, _)| k.clone())
            .collect();
        let mut ok = true;
        for id in dirty_ids {
            ok = self.send_draft(&id, true) && ok;
        }
        self.send("flush", Map::new());
        self.refresh_status();
        ok
    }

    fn ensure_buffer(self: &Rc<Self>, id: &str) -> Option<gtk::TextBuffer> {
        let (body, dirty) = {
            let store = self.drafts.borrow();
            let draft = store.get(id)?;
            (draft.body.clone(), draft.dirty)
        };
        if let Some(rec) = self.buffers.borrow().get(id) {
            let (s, e) = rec.buffer.bounds();
            if !dirty && rec.buffer.text(&s, &e, true).as_str() != body {
                rec.suppressed.set(true);
                rec.buffer.begin_irreversible_action();
                rec.buffer.set_text(&body);
                rec.buffer.end_irreversible_action();
                apply_markdown_tags(&rec.buffer, &rec.h1, &rec.h2);
                rec.suppressed.set(false);
            }
            return Some(rec.buffer.clone());
        }
        let table = gtk::TextTagTable::new();
        let h1 = gtk::TextTag::builder()
            .name("md_h1")
            .weight(700)
            .size(16 * pango::SCALE)
            .build();
        let h2 = gtk::TextTag::builder()
            .name("md_h2")
            .weight(700)
            .size(14 * pango::SCALE)
            .build();
        table.add(&h1);
        table.add(&h2);
        let buffer = gtk::TextBuffer::new(Some(&table));
        buffer.set_text(&body);
        buffer.set_enable_undo(true);
        apply_markdown_tags(&buffer, &h1, &h2);

        let suppressed = Rc::new(Cell::new(false));
        let action_depth = Rc::new(Cell::new(0i32));
        let mut signals = Vec::new();
        {
            let ad = Rc::clone(&action_depth);
            signals.push(buffer.connect_begin_user_action(move |_| {
                ad.set(ad.get() + 1);
            }));
        }
        {
            let ad = Rc::clone(&action_depth);
            let sup = Rc::clone(&suppressed);
            let v = Rc::clone(self);
            let id_owned = id.to_string();
            signals.push(buffer.connect_end_user_action(move |_| {
                let next = (ad.get() - 1).max(0);
                ad.set(next);
                if !sup.get() && next == 0 {
                    v.send_draft(&id_owned, false);
                    v.refresh_status();
                }
            }));
        }
        {
            let ad = Rc::clone(&action_depth);
            let sup = Rc::clone(&suppressed);
            let v = Rc::clone(self);
            let id_owned = id.to_string();
            let h1_c = h1.clone();
            let h2_c = h2.clone();
            signals.push(buffer.connect_changed(move |buf| {
                if sup.get() {
                    return;
                }
                apply_markdown_tags(buf, &h1_c, &h2_c);
                let (s, e) = buf.bounds();
                let text = buf.text(&s, &e, true);
                if !v.drafts.borrow_mut().edit(&id_owned, text.as_str()) {
                    return;
                }
                v.local_error.borrow_mut().clear();
                if ad.get() == 0 {
                    v.send_draft(&id_owned, false);
                }
                v.refresh_status();
                let mark = buf.get_insert();
                v.editor.scroll_to_mark(&mark, 0.08, false, 0.0, 0.0);
            }));
        }
        let buf_ret = buffer.clone();
        self.buffers.borrow_mut().insert(
            id.to_string(),
            BufferRecord {
                buffer,
                h1,
                h2,
                suppressed,
                signals,
            },
        );
        Some(buf_ret)
    }

    fn select_list(&self, name: &str) {
        self.list_stack.set_visible_child_name(name);
        ui::set_class(&self.normal_tab, "active", name == "notes");
        ui::set_class(&self.trash_tab, "active", name == "trash");
        let text = if name == "notes" {
            format!("{} 条", self.notes.borrow().len())
        } else {
            format!("{} 条可恢复", self.trash.borrow().len())
        };
        ui::set_label(&self.list_count, &text);
    }

    fn cancel_rename(&self) {
        self.rename_id.borrow_mut().clear();
        self.rename_revealer.set_reveal_child(false);
    }

    fn begin_rename(&self) {
        if !self.ready.get() {
            return;
        }
        let Some(note) = self.current_note() else {
            return;
        };
        *self.rename_id.borrow_mut() = note.id;
        self.rename_entry.set_text(&note.title);
        self.rename_revealer.set_reveal_child(true);
        self.rename_entry.grab_focus();
        self.rename_entry.select_region(0, -1);
    }

    fn commit_rename(&self) {
        let id = self.rename_id.borrow().clone();
        if id.is_empty() || !self.ready.get() {
            return;
        }
        let cleaned: String = self
            .rename_entry
            .text()
            .chars()
            .map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c })
            .collect();
        let name = cleaned.trim();
        if name.is_empty() || name.len() > MAX_TITLE_BYTES || name.contains('\0') {
            self.ctx.toast("名称不能为空，且最多 60 个汉字", true);
            return;
        }
        if !self.flush_all() {
            return;
        }
        let mut map = Map::new();
        map.insert("id".into(), json!(id));
        map.insert("title".into(), json!(name));
        if self.send("note-rename", map) {
            self.cancel_rename();
        }
    }

    fn toggle_pin(&self) {
        if !self.ready.get() {
            return;
        }
        let Some(note) = self.current_note() else {
            return;
        };
        let new_title = if is_pinned(&note.title) {
            strip_pin_prefix(&note.title).trim().to_string()
        } else {
            format!("★ {}", note.title).trim().to_string()
        };
        if !self.flush_all() {
            return;
        }
        let mut map = Map::new();
        map.insert("id".into(), json!(note.id));
        map.insert("title".into(), json!(new_title));
        self.send("note-rename", map);
    }

    fn select_note(self: &Rc<Self>, id: &str) {
        self.list_popover.popdown();
        if !self.ready.get()
            || !self.notes.borrow().iter().any(|n| n.id == id)
            || *self.active_id.borrow() == id
        {
            return;
        }
        if !self.flush_all() {
            self.ctx.toast("请先处理未保存的正文", true);
            return;
        }
        self.cancel_rename();
        *self.requested_id.borrow_mut() = id.to_string();
        self.show_note(id);
        let mut map = Map::new();
        map.insert("id".into(), json!(id));
        if !self.send("note-select", map) {
            self.requested_id.borrow_mut().clear();
        }
        self.sync_lists();
    }

    fn add_note(self: &Rc<Self>) {
        if !self.ready.get()
            || self.pending_add.borrow().is_some()
            || self.notes.borrow().len() >= MAX_NOTES
            || !self.flush_all()
        {
            return;
        }
        let ids: HashSet<String> = self.notes.borrow().iter().map(|n| n.id.clone()).collect();
        *self.pending_add.borrow_mut() = Some(ids);
        if !self.send("note-add", Map::new()) {
            *self.pending_add.borrow_mut() = None;
            return;
        }
        self.refresh_status();
        if let Some(old) = self.pending_add_timer.borrow_mut().take() {
            old.remove();
        }
        let v = Rc::clone(self);
        let timer = glib::timeout_add_local_once(Duration::from_secs(4), move || {
            v.pending_add_timer.borrow_mut().take();
            if v.pending_add.borrow_mut().take().is_some() {
                v.ctx.toast("后台尚未确认新便签，请稍候再试", true);
                v.refresh_status();
            }
        });
        *self.pending_add_timer.borrow_mut() = Some(timer);
    }

    fn delete_note(&self) {
        if !self.ready.get() || self.trash.borrow().len() >= MAX_TRASH || !self.flush_all() {
            return;
        }
        let Some(note) = self.current_note() else {
            return;
        };
        self.cancel_rename();
        *self.deleted_id.borrow_mut() = note.id.clone();
        self.awaiting_delete.set(true);
        self.undo_dismissed.set(false);
        let mut map = Map::new();
        map.insert("id".into(), json!(note.id));
        if !self.send("note-delete", map) {
            self.deleted_id.borrow_mut().clear();
            self.awaiting_delete.set(false);
        }
    }

    fn restore_note(&self, id: &str) {
        if !self.ready.get()
            || id.is_empty()
            || self.notes.borrow().len() >= MAX_NOTES
            || !self.flush_all()
        {
            return;
        }
        let mut map = Map::new();
        map.insert("id".into(), json!(id));
        if self.send("note-restore", map) {
            self.list_popover.popdown();
            self.requested_id.borrow_mut().clear();
            self.undo_dismissed.set(true);
            self.undo_revealer.set_reveal_child(false);
            self.select_list("notes");
        }
    }

    fn move_note(&self, id: &str, to: usize) -> bool {
        let len = self.notes.borrow().len();
        if !self.ready.get() || to < 1 || to > len || !self.flush_all() {
            return false;
        }
        let mut map = Map::new();
        map.insert("id".into(), json!(id));
        map.insert("to".into(), json!(to));
        self.send("note-move", map)
    }

    fn move_relative(&self, id: &str, delta: isize) -> bool {
        let (target_id, before) = {
            let notes = self.notes.borrow();
            let order = sorted_notes(&notes);
            let Some(at) = order.iter().position(|n| n.id == id) else {
                return false;
            };
            let next_idx = at as isize + delta;
            if next_idx < 0 || next_idx as usize >= order.len() {
                return false;
            }
            let target = &order[next_idx as usize];
            if is_pinned(&target.title) != is_pinned(&order[at].title) {
                return false;
            }
            (target.id.clone(), delta < 0)
        };
        let to = move_target_index(&self.notes.borrow(), id, &target_id, before);
        to.is_some_and(|t| self.move_note(id, t))
    }

    fn copy_body(&self) {
        let active = self.active_id.borrow();
        let body = self
            .drafts
            .borrow()
            .get(&active)
            .map(|d| d.body.clone())
            .unwrap_or_default();
        if body.is_empty() {
            self.ctx.toast("这条便签还是空的", false);
            return;
        }
        if self.ctx.copy(&body) {
            self.ctx.toast("正文已复制", false);
        } else {
            self.ctx.toast("复制未完成，请重试", true);
        }
    }

    fn show_note(self: &Rc<Self>, id: &str) {
        *self.active_id.borrow_mut() = id.to_string();
        let note = self.current_note();
        let has_buf = if note.is_some() {
            if let Some(buf) = self.ensure_buffer(id) {
                if self.editor.buffer() != buf {
                    self.editor.set_buffer(Some(&buf));
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        self.body_stack
            .set_visible_child_name(if has_buf { "editor" } else { "empty" });
        let raw_title = note
            .as_ref()
            .map(|n| n.title.as_str())
            .unwrap_or(if self.ready.get() { "选择便签" } else { "正在加载…" });
        let shown_title = strip_pin_prefix(raw_title);
        ui::set_label(&self.selector_title, shown_title);
        self.selector_title.set_tooltip_text(Some(shown_title));
        self.list_button.set_tooltip_text(Some(
            note.as_ref()
                .map(|n| n.title.as_str())
                .unwrap_or("切换便签与查看回收站"),
        ));
        self.refresh_status();
    }

    fn refresh_status(&self) {
        let note = self.current_note();
        let active = self.active_id.borrow().clone();
        let dirty = self
            .drafts
            .borrow()
            .get(&active)
            .is_some_and(|d| d.dirty);
        let snap = self.snapshot.borrow();
        let local = self.local_error.borrow();
        let problem = if !local.is_empty() {
            local.as_str()
        } else {
            snap.error.as_str()
        };
        let info = if !problem.is_empty() {
            problem
        } else if !snap.warning.is_empty() {
            snap.warning.as_str()
        } else if !self.ready.get() {
            "正在连接便签服务…"
        } else {
            ""
        };
        ui::set_label(&self.notice_text, info);
        ui::set_class(&self.notice_box, "error", !problem.is_empty());
        self.notice_revealer.set_reveal_child(!info.is_empty());

        let pending_add = self.pending_add.borrow().is_some();
        let status = if !problem.is_empty() {
            "未保存"
        } else if pending_add {
            "正在新建…"
        } else if !self.ready.get() {
            "尚未就绪"
        } else if dirty {
            "等待后台确认…"
        } else if snap.saving {
            "保存中…"
        } else {
            "已保存"
        };
        ui::set_label(&self.status_label, status);
        ui::set_class(&self.status_label, "status-error", !problem.is_empty());

        let chars = if note.is_some() {
            self.editor.buffer().char_count()
        } else {
            0
        };
        ui::set_label(&self.count_label, &format!("{chars} 字"));

        let can_edit = self.ready.get() && note.is_some() && !pending_add;
        self.editor.set_editable(can_edit);
        self.editor.set_cursor_visible(can_edit);
        let notes_len = self.notes.borrow().len();
        let trash_len = self.trash.borrow().len();
        ui::set_sensitive(&self.add_button, self.ready.get() && !pending_add && notes_len < MAX_NOTES);
        ui::set_sensitive(&self.empty_add, self.ready.get() && !pending_add && notes_len < MAX_NOTES);
        ui::set_sensitive(&self.pin_action, can_edit);
        ui::set_sensitive(&self.rename_action, can_edit);
        ui::set_sensitive(&self.copy_action, self.ready.get() && note.is_some());
        let pinned = note.as_ref().is_some_and(|n| is_pinned(&n.title));
        ui::set_class(&self.pin_action, "pinned", pinned);
        self.pin_icon.set_icon_name(Some(if pinned {
            "starred-symbolic"
        } else {
            "non-starred-symbolic"
        }));
        ui::set_sensitive(&self.actions_button, can_edit);
        ui::set_sensitive(&self.delete_button, can_edit && trash_len < MAX_TRASH);
    }

    fn stagger_rows(self: &Rc<Self>) {
        if self.reduced_motion.get() {
            return;
        }
        if let Some(id) = self.row_stagger_timer.borrow_mut().take() {
            id.remove();
        }
        let mut targets = Vec::new();
        for container in [&self.normal_list, &self.recycle_list] {
            let mut idx = 0usize;
            let mut child = container.first_child();
            while let Some(w) = child {
                child = w.next_sibling();
                if w.has_css_class("note-row") {
                    w.remove_css_class("row-in");
                    for n in 0..8 {
                        w.remove_css_class(&format!("row-in-{n}"));
                    }
                    w.add_css_class("row-in");
                    w.add_css_class(&format!("row-in-{}", idx.min(7)));
                    idx += 1;
                    targets.push(w);
                }
            }
        }
        if targets.is_empty() {
            return;
        }
        let v = Rc::clone(self);
        let timer = glib::timeout_add_local_once(Duration::from_millis(380), move || {
            v.row_stagger_timer.borrow_mut().take();
            for w in targets {
                w.remove_css_class("row-in");
            }
        });
        *self.row_stagger_timer.borrow_mut() = Some(timer);
    }

    fn build_row(self: &Rc<Self>, note: &NoteItem, recycled: bool) -> RowWidgets {
        let row = ui::hbox(3, &["note-row"]);
        let title_lbl = ui::label(&note.title, &["note-list-title"]);
        title_lbl.set_hexpand(true);
        title_lbl.set_max_width_chars(22);
        let select = gtk::Button::builder().hexpand(true).build();
        select.add_css_class("note-select-button");
        select.set_child(Some(&title_lbl));

        let id = note.id.clone();
        if !recycled {
            let grip = ui::hbox(0, &["note-grip"]);
            grip.append(&ui::icon("list-drag-handle-symbolic", 13));
            grip.set_size_request(32, 32);
            grip.set_tooltip_text(Some("拖动调整顺序，也可使用上移和下移按钮"));
            let drag = gtk::DragSource::builder()
                .actions(gdk::DragAction::MOVE)
                .build();
            let v_drag = Rc::clone(self);
            let id_drag = id.clone();
            drag.connect_prepare(move |_, _, _| {
                if !v_drag.ready.get() {
                    return None;
                }
                Some(gdk::ContentProvider::for_value(&id_drag.to_value()))
            });
            grip.add_controller(drag);
            row.append(&grip);

            let v_sel = Rc::clone(self);
            let id_sel = id.clone();
            select.connect_clicked(move |_| v_sel.select_note(&id_sel));
            row.append(&select);

            let up = ui::icon_button("arrow-up", "上移", &[]);
            let down = ui::icon_button("arrow-down", "下移", &[]);
            {
                let v = Rc::clone(self);
                let id_u = id.clone();
                up.connect_clicked(move |_| {
                    v.move_relative(&id_u, -1);
                });
            }
            {
                let v = Rc::clone(self);
                let id_d = id.clone();
                down.connect_clicked(move |_| {
                    v.move_relative(&id_d, 1);
                });
            }
            row.append(&up);
            row.append(&down);

            let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
            {
                let r = row.clone();
                let v = Rc::clone(self);
                drop.connect_enter(move |_, _, _| {
                    ui::set_class(&r, "drop-target", v.ready.get());
                    if v.ready.get() {
                        gdk::DragAction::MOVE
                    } else {
                        gdk::DragAction::empty()
                    }
                });
            }
            {
                let r = row.clone();
                drop.connect_leave(move |_| ui::set_class(&r, "drop-target", false));
            }
            {
                let r = row.clone();
                let v = Rc::clone(self);
                let target_id = id.clone();
                drop.connect_drop(move |_, value, _, y| {
                    ui::set_class(&r, "drop-target", false);
                    let Ok(from_id) = value.get::<String>() else {
                        return false;
                    };
                    if from_id == target_id {
                        return false;
                    }
                    let same_group = {
                        let notes = v.notes.borrow();
                        let a = notes.iter().find(|n| n.id == from_id);
                        let b = notes.iter().find(|n| n.id == target_id);
                        matches!((a, b), (Some(na), Some(nb)) if is_pinned(&na.title) == is_pinned(&nb.title))
                    };
                    if !same_group {
                        return false;
                    }
                    let before = y < (r.height() as f64 / 2.0);
                    let to = move_target_index(&v.notes.borrow(), &from_id, &target_id, before);
                    to.is_some_and(|t| v.move_note(&from_id, t))
                });
            }
            row.add_controller(drop);
            return RowWidgets {
                row,
                title: title_lbl,
                select,
                up: Some(up),
                down: Some(down),
                restore: None,
            };
        }

        let v_res = Rc::clone(self);
        let id_res = id.clone();
        select.connect_clicked(move |_| v_res.restore_note(&id_res));
        select.set_tooltip_text(Some("恢复这条便签"));
        row.append(&select);
        let restore = ui::icon_button("arrow-back-up", "恢复", &[]);
        let v_rb = Rc::clone(self);
        restore.connect_clicked(move |_| v_rb.restore_note(&id));
        row.append(&restore);
        RowWidgets {
            row,
            title: title_lbl,
            select,
            up: None,
            down: None,
            restore: Some(restore),
        }
    }

    fn sync_lists(self: &Rc<Self>) {
        let notes_sorted = sorted_notes(&self.notes.borrow());
        let trash_list = self.trash.borrow().clone();
        let active = self.active_id.borrow().clone();
        let ready = self.ready.get();
        let can_restore = ready && self.notes.borrow().len() < MAX_NOTES;

        self.reconcile(
            &self.normal_list,
            &self.rows,
            &notes_sorted,
            false,
            &self.empty_list,
            &active,
            ready,
            can_restore,
        );
        self.reconcile(
            &self.recycle_list,
            &self.trash_rows,
            &trash_list,
            true,
            &self.empty_trash,
            &active,
            ready,
            can_restore,
        );
        let tab = self
            .list_stack
            .visible_child_name()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "notes".to_string());
        self.select_list(&tab);
    }

    #[allow(clippy::too_many_arguments)]
    fn reconcile(
        self: &Rc<Self>,
        container: &gtk::Box,
        cache: &RefCell<HashMap<String, RowWidgets>>,
        items: &[NoteItem],
        recycled: bool,
        empty_label: &gtk::Box,
        active_id: &str,
        ready: bool,
        can_restore: bool,
    ) {
        let wanted: HashSet<&str> = items.iter().map(|n| n.id.as_str()).collect();
        let mut map = cache.borrow_mut();
        let stale: Vec<String> = map
            .keys()
            .filter(|k| !wanted.contains(k.as_str()))
            .cloned()
            .collect();
        for k in stale {
            if let Some(rw) = map.remove(&k) {
                container.remove(&rw.row);
            }
        }
        empty_label.set_visible(items.is_empty());
        let mut prev: gtk::Widget = empty_label.clone().upcast();
        for (idx, note) in items.iter().enumerate() {
            let rw = map
                .entry(note.id.clone())
                .or_insert_with(|| {
                    let built = self.build_row(note, recycled);
                    container.append(&built.row);
                    built
                });
            let disp = if note.title.is_empty() {
                "未命名便签"
            } else {
                note.title.as_str()
            };
            ui::set_label(&rw.title, disp);
            rw.title.set_tooltip_text(Some(note.title.as_str()));
            rw.select.set_tooltip_text(Some(disp));
            ui::set_class(&rw.row, "active", !recycled && note.id == active_id);
            ui::set_sensitive(&rw.select, ready && (!recycled || can_restore));
            if let Some(up) = &rw.up {
                let can_up = idx > 0
                    && is_pinned(&items[idx - 1].title) == is_pinned(&note.title);
                ui::set_sensitive(up, ready && can_up);
            }
            if let Some(down) = &rw.down {
                let can_down = idx + 1 < items.len()
                    && is_pinned(&items[idx + 1].title) == is_pinned(&note.title);
                ui::set_sensitive(down, ready && can_down);
            }
            if let Some(restore) = &rw.restore {
                ui::set_sensitive(restore, can_restore);
            }
            if rw.row.prev_sibling().as_ref() != Some(&prev) {
                container.reorder_child_after(&rw.row, Some(&prev));
            }
            prev = rw.row.clone().upcast();
        }
    }
}

impl View for Rc<NotesView> {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn update(&self, state: &AppState) {
        let reduced = state.preferences.reduced_motion || state.config.reduced_motion;
        self.reduced_motion.set(reduced);
        self.list_stack.set_transition_duration(ui::motion_ms(reduced, "fast"));
        let rev_ms = ui::motion_ms(reduced, "reveal");
        self.notice_revealer.set_transition_duration(rev_ms);
        self.rename_revealer.set_transition_duration(rev_ms);
        self.undo_revealer.set_transition_duration(rev_ms);

        let next = &state.notes;
        let next_ready = next.ready && next.model.is_some();
        if !next_ready {
            if self.was_ready.get() {
                self.drafts.borrow_mut().reconnect();
            }
            self.ready.set(false);
            self.was_ready.set(false);
            *self.snapshot.borrow_mut() = next.clone();
            self.refresh_status();
            return;
        }
        let model = next.model.as_ref().unwrap();
        if !self.drafts.borrow_mut().accept(model) {
            return;
        }
        let reconnecting = !self.was_ready.get();
        self.ready.set(true);
        self.was_ready.set(true);
        *self.snapshot.borrow_mut() = next.clone();
        *self.notes.borrow_mut() = model.notes.clone();
        *self.trash.borrow_mut() = model.trash.clone();

        let mut focus_new = false;
        let pending_ids = self.pending_add.borrow().clone();
        if let Some(ids) = pending_ids {
            let added = model.notes.iter().find(|n| !ids.contains(&n.id));
            if added.is_some() || !next.error.is_empty() {
                *self.pending_add.borrow_mut() = None;
                if let Some(id) = self.pending_add_timer.borrow_mut().take() {
                    id.remove();
                }
                if let Some(n) = added {
                    *self.requested_id.borrow_mut() = n.id.clone();
                    focus_new = true;
                    self.list_popover.popdown();
                }
            }
        }
        {
            let mut req = self.requested_id.borrow_mut();
            if !req.is_empty() && !model.notes.iter().any(|n| n.id == *req) {
                req.clear();
            }
        }
        let selected = {
            let req = self.requested_id.borrow().clone();
            if !req.is_empty() {
                req
            } else if model.notes.iter().any(|n| n.id == model.active_id) {
                model.active_id.clone()
            } else {
                model.notes.first().map(|n| n.id.clone()).unwrap_or_default()
            }
        };
        if *self.requested_id.borrow() == model.active_id {
            self.requested_id.borrow_mut().clear();
        }
        if selected != *self.active_id.borrow() {
            self.cancel_rename();
        }
        self.show_note(&selected);
        if focus_new && self.shown.get() {
            self.editor.grab_focus();
        }
        self.sync_lists();

        let deleted = self.deleted_id.borrow().clone();
        if !deleted.is_empty() && model.trash.iter().any(|n| n.id == deleted) {
            self.awaiting_delete.set(false);
            if !self.undo_dismissed.get() {
                self.undo_revealer.set_reveal_child(true);
            }
        } else if !deleted.is_empty()
            && !self.awaiting_delete.get()
            && model.notes.iter().any(|n| n.id == deleted)
        {
            self.deleted_id.borrow_mut().clear();
            self.undo_dismissed.set(false);
            self.undo_revealer.set_reveal_child(false);
        }

        if reconnecting {
            let dirty_ids: Vec<String> = self
                .drafts
                .borrow()
                .entries
                .iter()
                .filter(|(_, d)| d.dirty)
                .map(|(k, _)| k.clone())
                .collect();
            for id in dirty_ids {
                self.send_draft(&id, false);
            }
        }

        // Prune buffers for permanently gone notes that are not dirty.
        let live: HashSet<String> = model
            .notes
            .iter()
            .chain(model.trash.iter())
            .map(|n| n.id.clone())
            .collect();
        let stale: Vec<String> = {
            let drafts = self.drafts.borrow();
            self.buffers
                .borrow()
                .keys()
                .filter(|id| !live.contains(*id) && !drafts.get(id).is_some_and(|d| d.dirty))
                .cloned()
                .collect()
        };
        for id in stale {
            if let Some(rec) = self.buffers.borrow_mut().remove(&id) {
                for sig in rec.signals {
                    rec.buffer.disconnect(sig);
                }
            }
            self.drafts.borrow_mut().entries.remove(&id);
        }
        self.refresh_status();
    }

    fn on_show(&self) {
        self.shown.set(true);
        if self.ready.get() && self.current_note().is_some() {
            self.editor.grab_focus();
        }
    }

    fn on_hide(&self) {
        self.shown.set(false);
        self.flush_all();
        if let Some(id) = self.pending_add_timer.borrow_mut().take() {
            id.remove();
        }
        *self.pending_add.borrow_mut() = None;
        self.cancel_rename();
        self.edit_popover.popdown();
        self.list_popover.popdown();
    }

    fn handle_escape(&self) -> bool {
        if self.edit_popover.is_mapped() {
            self.edit_popover.popdown();
            return true;
        }
        if self.list_popover.is_mapped() {
            self.list_popover.popdown();
            return true;
        }
        if self.rename_revealer.reveals_child() {
            self.cancel_rename();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_model(rev: i64, body: &str) -> NotesModel {
        NotesModel {
            version: 1,
            revision: rev,
            next_id: 3,
            active_id: "note-1".into(),
            notes: vec![
                NoteItem { id: "note-1".into(), title: "A".into(), body: body.into(), ..Default::default() },
                NoteItem { id: "note-2".into(), title: "★ Pinned".into(), body: "".into(), ..Default::default() },
            ],
            trash: Vec::new(),
        }
    }

    #[test]
    fn stale_snapshot_cannot_ack_undo_race() {
        let mut store = NoteDraftStore::new();
        assert!(store.accept(&mk_model(1, "A")));
        assert!(store.edit("note-1", "B"));
        store.sent("note-1", "B");
        assert!(store.edit("note-1", "A"));
        // Stale revision 1 with "A" must NOT clear dirty or overwrite "A" with an old ack.
        assert!(store.accept(&mk_model(1, "A")));
        assert!(store.get("note-1").unwrap().dirty);
        // Even revision 2 arriving with "A" shouldn't ack sent_body="B" when body="A".
        assert!(store.accept(&mk_model(2, "A")));
        assert!(store.get("note-1").unwrap().dirty);
        // Once we send "A" at rev 2 and rev 3 comes back with "A", it acknowledges cleanly.
        store.sent("note-1", "A");
        assert!(store.accept(&mk_model(3, "A")));
        assert!(!store.get("note-1").unwrap().dirty);
    }

    #[test]
    fn pin_display_move_maps_to_model_index() {
        let m = mk_model(1, "x");
        let order = sorted_notes(&m.notes);
        assert_eq!(order[0].id, "note-2");
        assert_eq!(order[1].id, "note-1");
        assert_eq!(move_target_index(&m.notes, "note-2", "note-1", false), Some(2));
    }
}
