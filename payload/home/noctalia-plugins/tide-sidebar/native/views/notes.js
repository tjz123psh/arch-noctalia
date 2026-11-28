import Gtk from 'gi://Gtk?version=4.0';
import Gdk from 'gi://Gdk?version=4.0';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';

const MAX_BODY_BYTES = 64 * 1024;
const encoder = new TextEncoder();
const byteLength = text => encoder.encode(text).length;
const records = list => Array.isArray(list) ? list.filter(item => item && typeof item.id === 'string') : [];

// Pure state machine, exported so race cases can be tested without a display or real data.
export class NoteDraftStore {
    constructor() { this.entries = new Map(); this.revision = -1; }
    get(id) { return this.entries.get(id); }
    accept(model) {
        const revision = Number(model?.revision);
        if (!Number.isSafeInteger(revision) || revision < 0 || revision < this.revision) return false;
        this.revision = revision;
        for (const note of records(model.notes)) {
            const body = typeof note.body === 'string' ? note.body : '';
            let draft = this.entries.get(note.id);
            if (!draft) {
                draft = {body, serverBody: body, dirty: false, generation: 0,
                    sentBody: null, sentGeneration: -1, sentAfterRevision: -1};
                this.entries.set(note.id, draft);
            } else {
                // Matching an OLD snapshot is not an acknowledgement: the user may
                // have typed B, sent B, then undone to A before old A arrives.
                const acknowledged = draft.sentBody !== null && draft.sentBody === draft.body
                    && draft.sentGeneration === draft.generation && body === draft.body
                    && revision > draft.sentAfterRevision;
                if (acknowledged) {
                    draft.dirty = false;
                    draft.sentBody = null;
                    draft.sentGeneration = -1;
                } else if (!draft.dirty) {
                    draft.body = body;
                }
                draft.serverBody = body;
            }
        }
        return true;
    }
    edit(id, body) {
        const draft = this.entries.get(id);
        if (!draft || draft.body === body) return false;
        draft.body = body;
        draft.generation++;
        draft.dirty = draft.sentBody !== null || body !== draft.serverBody;
        return true;
    }
    sent(id, body) {
        const draft = this.entries.get(id);
        if (!draft) return;
        draft.sentBody = body;
        draft.sentGeneration = draft.generation;
        draft.sentAfterRevision = this.revision;
        draft.dirty = true;
    }
    reconnect() {
        this.revision = -1;
        for (const draft of this.entries.values()) {
            draft.sentBody = null;
            draft.sentGeneration = -1;
            draft.sentAfterRevision = -1;
        }
    }
}

export function createNotes(ctx) {
    const U = ctx.ui;
    const drafts = new NoteDraftStore();
    const buffers = new Map();
    const rows = new Map(), trashRows = new Map();
    let snapshot = {}, model = null, notes = [], trash = [];
    let activeId = '', requestedId = '', renameId = '', deletedId = '';
    let awaitingDelete = false, undoDismissed = false;
    let ready = false, wasReady = false, shown = false, localError = '';
    let pendingAdd = null, pendingAddSource = 0;
    let wasSaving = false;
    const setLabel = (widget, text) => { text = String(text ?? ''); if (widget.get_label() !== text) widget.set_label(text); };
    const mark = (widget, name, enabled) => enabled ? widget.add_css_class(name) : widget.remove_css_class(name);
    const current = () => notes.find(note => note.id === activeId);
    const textOf = buffer => { const [start, end] = buffer.get_bounds(); return buffer.get_text(start, end, true); };

    function send(action, values = {}) {
        try {
            if (ctx.send(action, values) === false) throw new Error('transport unavailable');
            localError = '';
            return true;
        } catch (_) {
            localError = '后台暂不可用，草稿仍保留在窗口中';
            ctx.toast(localError, true);
            refreshStatus();
            return false;
        }
    }
    function sendDraft(id, force = false) {
        const draft = drafts.get(id);
        if (!draft?.dirty || !notes.some(note => note.id === id)) return true;
        if (byteLength(draft.body) > MAX_BODY_BYTES) {
            localError = '正文超过 64 KiB，草稿仍保留；缩短后才能保存';
            refreshStatus();
            return false;
        }
        if (!force && draft.sentBody === draft.body && draft.sentGeneration === draft.generation) return true;
        if (!send('note-edit', {id, body: draft.body})) return false;
        drafts.sent(id, draft.body);
        return true;
    }
    function flushAll() {
        let accepted = true;
        for (const [id, draft] of drafts.entries) if (draft.dirty) accepted = sendDraft(id, true) && accepted;
        send('flush');
        refreshStatus();
        return accepted;
    }
    function createTaggedBuffer(initialText) {
        const table = new Gtk.TextTagTable();
        const tags = {
            h1: new Gtk.TextTag({name: 'md_h1', weight: Pango.Weight.BOLD, size: 16 * Pango.SCALE}),
            h2: new Gtk.TextTag({name: 'md_h2', weight: Pango.Weight.BOLD, size: 14 * Pango.SCALE}),
        };
        for (const tag of Object.values(tags)) table.add(tag);
        const buffer = new Gtk.TextBuffer({tag_table: table});
        buffer.set_text(initialText, -1);
        buffer.set_enable_undo(true);
        applyMarkdownFormatting(buffer, tags);
        return {buffer, tags};
    }

    function applyMarkdownFormatting(buffer, tags) {
        const [start, end] = buffer.get_bounds();
        for (const tag of Object.values(tags)) buffer.remove_tag(tag, start, end);
        const text = buffer.get_text(start, end, true);
        const lines = text.split('\n');
        let offset = 0;
        for (let i = 0; i < lines.length; i++) {
            const line = lines[i];
            const lineLen = line.length;
            if (/^#\s+/.test(line)) {
                buffer.apply_tag(tags.h1, buffer.get_iter_at_offset(offset), buffer.get_iter_at_offset(offset + lineLen));
            } else if (/^##\s+/.test(line)) {
                buffer.apply_tag(tags.h2, buffer.get_iter_at_offset(offset), buffer.get_iter_at_offset(offset + lineLen));
            }
            offset += lineLen + 1;
        }
    }

    function scrollToCaret() {
        const buffer = editor.get_buffer();
        if (!buffer) return;
        const mark = buffer.get_insert();
        if (!mark) return;
        editor.scroll_to_mark(mark, 0.08, false, 0, 0);
    }

    function ensureBuffer(id) {
        const draft = drafts.get(id);
        if (!draft) return null;
        let record = buffers.get(id);
        if (!record) {
            const {buffer, tags} = createTaggedBuffer(draft.body);
            record = {buffer, tags, suppressed: false, actionDepth: 0};
            buffers.set(id, record);
            record.beginSignal = buffer.connect('begin-user-action', () => record.actionDepth++);
            record.endSignal = buffer.connect('end-user-action', () => {
                record.actionDepth = Math.max(0, record.actionDepth - 1);
                if (!record.suppressed && record.actionDepth === 0) { sendDraft(id); refreshStatus(); }
            });
            record.signal = buffer.connect('changed', () => {
                if (record.suppressed) return;
                applyMarkdownFormatting(buffer, record.tags);
                const body = textOf(buffer);
                if (!drafts.edit(id, body)) return;
                localError = '';
                if (record.actionDepth === 0) sendDraft(id);
                refreshStatus();
                scrollToCaret();
            });
        } else if (!draft.dirty && textOf(record.buffer) !== draft.body) {
            record.suppressed = true;
            record.buffer.begin_irreversible_action();
            record.buffer.set_text(draft.body, -1);
            record.buffer.end_irreversible_action();
            applyMarkdownFormatting(record.buffer, record.tags);
            record.suppressed = false;
        }
        return record.buffer;
    }

    const page = U.box(Gtk.Orientation.VERTICAL, 9, ['notes-page']);
    page.set_vexpand(true);
    const header = U.box(Gtk.Orientation.HORIZONTAL, 7, ['page-header']);
    const heading = U.label('便签', ['title']); heading.set_hexpand(true);
    const listButton = new Gtk.MenuButton({hexpand: true, tooltip_text: '切换便签与查看回收站'});
    listButton.set_always_show_arrow(false);
    listButton.add_css_class('note-selector');
    const selectorRow = U.box(Gtk.Orientation.HORIZONTAL, 8);
    const selectorTitle = U.label('便签', ['note-selector-title']); selectorTitle.set_hexpand(true);
    selectorRow.append(selectorTitle);
    selectorRow.append(U.icon('chevron-down', 15));
    listButton.set_child(selectorRow);
    const addButton = U.iconButton('plus', addNote, '新建便签', ['note-add-button']);
    addButton.set_child(U.icon('plus', 24));
    header.append(heading); header.append(addButton); page.append(header);

    // Owned by MenuButton, not parented manually: popup lifetime is native GTK's.
    const listPopover = new Gtk.Popover({has_arrow: false, autohide: true, position: Gtk.PositionType.BOTTOM});
    listPopover.add_css_class('notes-picker');
    listButton.set_popover(listPopover);
    const listShell = U.box(Gtk.Orientation.VERTICAL, 6, ['notes-list-shell']);
    // A popover is sized by its content, and Gtk.ScrolledWindow does not propagate
    // natural width: the list used to collapse to a few characters wide and every
    // title was ellipsized to "新…". Keep a readable floor and then match the
    // selector's own width, which is what the dropdown lines up with.
    listShell.set_size_request(300, -1);
    let reducedMotion = false, rowStaggerSource = 0;
    function staggerRows() {
        if (reducedMotion) return;
        if (rowStaggerSource) { GLib.source_remove(rowStaggerSource); rowStaggerSource = 0; }
        const targets = [];
        for (const box of [normalList, recycleList]) {
            let index = 0;
            for (let child = box.get_first_child(); child; child = child.get_next_sibling()) {
                if (!child.has_css_class('note-row')) continue;
                child.remove_css_class('row-in');
                for (let n = 0; n < 8; n++) child.remove_css_class('row-in-' + n);
                child.add_css_class('row-in');
                child.add_css_class('row-in-' + Math.min(index, 7));
                index += 1; targets.push(child);
            }
        }
        if (!targets.length) return;
        rowStaggerSource = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 380, () => {
            rowStaggerSource = 0;
            for (const child of targets) child.remove_css_class('row-in');
            return GLib.SOURCE_REMOVE;
        });
    }
    function sizeList() {
        // Follow the current button width, not only growth: after the panel is
        // narrowed the popover must shrink instead of being clipped.
        const width = Math.max(300, listButton.get_width());
        listShell.set_size_request(width, -1);
    }
    listPopover.connect('show', () => { sizeList(); staggerRows(); });
    const listTabs = U.box(Gtk.Orientation.HORIZONTAL, 5);
    const normalTab = U.button('便签', null, () => selectList('notes'), ['list-tab', 'active']);
    const trashTab = U.button('回收站', null, () => selectList('trash'), ['list-tab']);
    const listCount = U.label('', ['caption']); listCount.set_hexpand(true); listCount.set_xalign(1);
    listTabs.append(normalTab); listTabs.append(trashTab); listTabs.append(listCount); listShell.append(listTabs);
    const listStack = new Gtk.Stack({transition_type: Gtk.StackTransitionType.CROSSFADE, transition_duration: 120});
    const normalList = U.box(Gtk.Orientation.VERTICAL, 3), recycleList = U.box(Gtk.Orientation.VERTICAL, 3);
    function listEmpty(text) {
        const box = U.box(Gtk.Orientation.VERTICAL, 4, ['list-empty']);
        box.append(U.icon('note', 18));
        const caption = U.label(text, ['caption']); caption.set_xalign(0.5); box.append(caption);
        return box;
    }
    const emptyList = listEmpty('还没有便签'), emptyTrash = listEmpty('回收站是空的');
    normalList.append(emptyList); recycleList.append(emptyTrash);
    function listScroller(child) {
        const scroller = new Gtk.ScrolledWindow({hexpand: true, propagate_natural_height: true, max_content_height: 174});
        scroller.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC);
        scroller.add_css_class('list-scroll'); scroller.set_child(child);
        return scroller;
    }
    listStack.add_named(listScroller(normalList), 'notes');
    listStack.add_named(listScroller(recycleList), 'trash');
    listStack.set_visible_child_name('notes');
    listShell.append(listStack); listPopover.set_child(listShell);

    const noticeRevealer = new Gtk.Revealer({transition_type: Gtk.RevealerTransitionType.SLIDE_DOWN, transition_duration: U.DURATION.reveal});
    const noticeBox = U.box(Gtk.Orientation.VERTICAL, 0, ['inline-notice']);
    const noticeText = U.label('', ['caption']); noticeText.set_wrap(true); noticeText.set_ellipsize(Pango.EllipsizeMode.NONE);
    noticeBox.append(noticeText); noticeRevealer.set_child(noticeBox); page.append(noticeRevealer);

    const card = U.card(['notes-card', 'rise', 'rise-0']); card.set_spacing(0); card.set_vexpand(true); page.append(card);
    // One header per card: the switcher already shows the active note's title,
    // so a second title row below it was pure duplication (and ate 30px).
    // High-frequency actions sit next to the switcher; destructive ones stay
    // behind the footer menu.
    const cardSelectorRow = U.box(Gtk.Orientation.HORIZONTAL, 6, ['notes-selector-row']);
    const pinAction = U.iconButton('non-starred-symbolic', () => togglePin(), '置顶 / 取消置顶', ['note-tool-button']);
    const pinIcon = pinAction.get_child().get_first_child();
    const renameAction = U.iconButton('pencil', () => beginRename(), '重命名', ['note-tool-button']);
    const copyAction = U.iconButton('copy', () => copyBody(), '复制正文', ['note-tool-button']);
    listButton.set_hexpand(true);
    cardSelectorRow.append(listButton);
    cardSelectorRow.append(pinAction);
    cardSelectorRow.append(renameAction);
    cardSelectorRow.append(copyAction);
    card.append(cardSelectorRow);
    const editPopover = new Gtk.Popover({has_arrow: false, autohide: true});
    const actions = U.box(Gtk.Orientation.VERTICAL, 3, ['note-actions']);
    const deleteButton = U.button('移到回收站', 'trash', () => { editPopover.popdown(); deleteNote(); }, ['note-menu-action', 'danger']);
    deleteButton.set_tooltip_text('移到回收站');
    actions.append(deleteButton); editPopover.set_child(actions);

    const renameRevealer = new Gtk.Revealer({transition_type: Gtk.RevealerTransitionType.SLIDE_DOWN, transition_duration: U.DURATION.reveal});
    const renameRow = U.box(Gtk.Orientation.HORIZONTAL, 5, ['rename-row']);
    const renameEntry = new Gtk.Entry({hexpand: true, placeholder_text: '便签名称'});
    renameEntry.connect('activate', commitRename);
    renameRow.append(renameEntry); renameRow.append(U.button('保存', null, commitRename, ['primary-button']));
    renameRow.append(U.iconButton('x', cancelRename, '取消重命名'));
    renameRevealer.set_child(renameRow); card.append(renameRevealer);

    const bodyStack = new Gtk.Stack({vexpand: true, hexpand: true, hhomogeneous: false, vhomogeneous: false});
    const paper = U.box(Gtk.Orientation.VERTICAL, 0, ['notes-paper-shell']); paper.set_vexpand(true);
    const editorScroll = new Gtk.ScrolledWindow({vexpand: true, hexpand: true, min_content_height: 140});
    editorScroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC); editorScroll.add_css_class('editor-scroll');
    const editor = new Gtk.TextView({vexpand: true, hexpand: true, wrap_mode: Gtk.WrapMode.WORD_CHAR,
        left_margin: 18, right_margin: 18, top_margin: 12, bottom_margin: 160, pixels_above_lines: 2, pixels_below_lines: 3,
        im_module: 'wayland'});
    editor.add_css_class('notes-paper'); editor.set_editable(false);
    editorScroll.set_child(editor); paper.append(editorScroll); bodyStack.add_named(paper, 'editor');
    const empty = U.box(Gtk.Orientation.VERTICAL, 8, ['empty-state']); empty.set_valign(Gtk.Align.CENTER);
    const emptyIcon = U.icon('accessories-text-editor-symbolic', 30);
    emptyIcon.set_halign(Gtk.Align.CENTER);
    const emptyTitle = U.label('还没有便签', ['empty-title']); emptyTitle.set_xalign(0.5);
    const emptyHint = U.label('写点什么，停手即自动保存', ['caption']); emptyHint.set_xalign(0.5);
    const emptyAdd = U.button('新建便签', 'plus', addNote, ['primary-button']);
    emptyAdd.set_halign(Gtk.Align.CENTER);
    empty.append(emptyIcon); empty.append(emptyTitle); empty.append(emptyHint); empty.append(emptyAdd);
    bodyStack.add_named(empty, 'empty');
    bodyStack.set_visible_child_name('empty'); card.append(bodyStack);

    // Rule above the footer, not behind it: the 8px wave used to sit under the
    // footer row (54px overlay slot) and was simply invisible after the redesign.
    const footerLayer = U.box(Gtk.Orientation.VERTICAL, 0, ['note-footer-layer']);
    const footer = U.box(Gtk.Orientation.HORIZONTAL, 10, ['note-footer']);
    footer.set_halign(Gtk.Align.FILL);
    const count = U.label('0 字', ['caption']);
    const status = U.label('正在连接…', ['status-label']); status.set_hexpand(true); status.set_xalign(1);
    const actionsButton = new Gtk.MenuButton({tooltip_text: '便签操作'});
    // A pencil here read as "edit" (the header already has one); the menu only
    // holds destructive actions, so use the overflow glyph.
    actionsButton.add_css_class('note-actions-button'); actionsButton.set_icon_name('view-more-symbolic');
    actionsButton.set_always_show_arrow(false); actionsButton.set_popover(editPopover);
    footer.append(count); footer.append(status); footer.append(actionsButton);
    footerLayer.append(footer); card.append(footerLayer);
    const undoRevealer = new Gtk.Revealer({transition_type: Gtk.RevealerTransitionType.SLIDE_DOWN, transition_duration: U.DURATION.reveal});
    const undoRow = U.box(Gtk.Orientation.HORIZONTAL, 7, ['undo-row']);
    const undoText = U.label('已移到回收站', ['caption']); undoText.set_hexpand(true);
    undoRow.append(undoText); undoRow.append(U.button('撤销', 'arrow-back-up', () => restoreNote(deletedId), ['soft-button']));
    undoRow.append(U.iconButton('x', () => { undoDismissed = true; undoRevealer.set_reveal_child(false); }, '关闭提示'));
    undoRevealer.set_child(undoRow); page.append(undoRevealer);

    function togglePin() {
        const note = current();
        if (!note || !ready) return;
        const curTitle = note.title || '';
        const isPinned = curTitle.startsWith('★ ');
        const newTitle = isPinned ? curTitle.slice(2).trim() : ('★ ' + curTitle).trim();
        if (!flushAll()) return;
        send('note-rename', {id: note.id, title: newTitle});
    }

    const keys = new Gtk.EventControllerKey();
    keys.connect('key-pressed', (_controller, keyval, _keycode, modifiers) => {
        if ((modifiers & Gdk.ModifierType.CONTROL_MASK) && (keyval === Gdk.KEY_s || keyval === Gdk.KEY_S)) {
            flushAll(); return true;
        }
        return false;
    });
    editor.add_controller(keys);
    const renameKeys = new Gtk.EventControllerKey();
    renameKeys.connect('key-pressed', (_controller, keyval) => {
        if (keyval !== Gdk.KEY_Escape) return false;
        cancelRename(); return true;
    });
    renameEntry.add_controller(renameKeys);

    function selectList(name) {
        listStack.set_visible_child_name(name);
        mark(normalTab, 'active', name === 'notes'); mark(trashTab, 'active', name === 'trash');
        setLabel(listCount, name === 'notes' ? notes.length + ' 条' : trash.length + ' 条可恢复');
    }
    function cancelRename() { renameId = ''; renameRevealer.set_reveal_child(false); }
    function beginRename() {
        if (!ready || !current()) return;
        renameId = activeId; renameEntry.set_text(String(current().title || ''));
        renameRevealer.set_reveal_child(true); renameEntry.grab_focus(); renameEntry.select_region(0, -1);
    }
    function commitRename() {
        if (!renameId || !ready) return;
        const name = renameEntry.get_text().replace(/[\r\n\t]/g, ' ').trim();
        if (!name || byteLength(name) > 180 || name.includes('\0')) {
            ctx.toast('名称不能为空，且最多 60 个汉字', true); return;
        }
        if (!flushAll()) return;
        if (send('note-rename', {id: renameId, title: name})) cancelRename();
    }
    function selectNote(id) {
        listPopover.popdown();
        if (!ready || !notes.some(note => note.id === id) || id === activeId) return;
        if (!flushAll()) { ctx.toast('请先处理未保存的正文', true); return; }
        cancelRename(); requestedId = id; showNote(id);
        if (!send('note-select', {id})) requestedId = '';
        syncLists();
    }
    function addNote() {
        if (!ready || pendingAdd || notes.length >= 80 || !flushAll()) return;
        pendingAdd = {ids: new Set(notes.map(note => note.id))};
        if (!send('note-add')) { pendingAdd = null; return; }
        refreshStatus();
        if (pendingAddSource) GLib.source_remove(pendingAddSource);
        pendingAddSource = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 4000, () => {
            pendingAddSource = 0;
            if (pendingAdd) { pendingAdd = null; ctx.toast('后台尚未确认新便签，请稍候再试', true); refreshStatus(); }
            return GLib.SOURCE_REMOVE;
        });
    }
    function deleteNote() {
        if (!ready || !current() || trash.length >= 80 || !flushAll()) return;
        cancelRename(); deletedId = activeId; awaitingDelete = true; undoDismissed = false;
        if (!send('note-delete', {id: activeId})) { deletedId = ''; awaitingDelete = false; }
    }
    function restoreNote(id) {
        if (!ready || !id || notes.length >= 80 || !flushAll()) return;
        if (send('note-restore', {id})) { listPopover.popdown(); requestedId = ''; undoDismissed = true; undoRevealer.set_reveal_child(false); selectList('notes'); }
    }
    function moveNote(id, to) {
        if (!ready || to < 1 || to > notes.length || !flushAll()) return false;
        return send('note-move', {id, to});
    }
    const isPinnedNote = note => String(note?.title || '').startsWith('★ ');
    function sortedNotes() {
        return notes.slice().sort((a, b) => {
            const aPin = isPinnedNote(a), bPin = isPinnedNote(b);
            if (aPin && !bPin) return -1;
            if (!aPin && bPin) return 1;
            return 0;
        });
    }
    // Moving a note is defined in display order (pinned group first), not in the
    // model array. The old handlers passed the model index as the 1-based target,
    // so the first unpinned note (model index 0) had a lit "up" button that the
    // service rejected; pinned rows could also move the wrong note.
    function moveToDisplayTarget(id, targetId, before) {
        const rest = notes.filter(note => note.id !== id);
        const at = rest.findIndex(note => note.id === targetId);
        if (at < 0) return false;
        const to = at + (before ? 1 : 2);
        if (to < 1 || to > notes.length) return false;
        return moveNote(id, to);
    }
    function moveRelative(id, delta) {
        const order = sortedNotes();
        const at = order.findIndex(note => note.id === id);
        const target = order[at + delta];
        if (at < 0 || !target || isPinnedNote(target) !== isPinnedNote(order[at])) return false;
        return moveToDisplayTarget(id, target.id, delta < 0);
    }
    function copyBody() {
        const draft = drafts.get(activeId);
        if (!draft?.body) { ctx.toast('这条便签还是空的'); return; }
        try { if (ctx.copy(draft.body) !== false) ctx.toast('正文已复制'); }
        catch (_) { ctx.toast('复制未完成，请重试', true); }
    }
    function showNote(id) {
        const changedNote = activeId !== (id || '');
        activeId = id || '';
        const note = current(), buffer = note && ensureBuffer(id);
        if (buffer && editor.get_buffer() !== buffer) editor.set_buffer(buffer);
        bodyStack.set_visible_child_name(buffer ? 'editor' : 'empty');
        // 便签服务把置顶状态写成标题前缀 "★ "；下拉选择器旁边已经有星标动作按钮，
        // 折叠行再显示一颗星就是两个相邻星形控件。这里只去掉显示前缀，数据仍保留。
        const shownTitle = String(note?.title || (ready ? '选择便签' : '正在加载…')).replace(/^★ /, '');
        setLabel(selectorTitle, shownTitle);
        selectorTitle.set_tooltip_text(shownTitle);
        listButton.set_tooltip_text(note?.title || '切换便签与查看回收站');
        refreshStatus();
    }
    function refreshStatus() {
        const note = current(), draft = drafts.get(activeId);
        const problem = localError || snapshot.error || '';
        const info = problem || snapshot.warning || (!ready ? '正在连接便签服务…' : '');
        setLabel(noticeText, info); mark(noticeBox, 'error', !!problem); noticeRevealer.set_reveal_child(!!info);
        const label = problem ? '未保存' : pendingAdd ? '正在新建…' : !ready ? '尚未就绪'
            : draft?.dirty ? '等待后台确认…' : snapshot.saving ? '保存中…' : '已保存';
        setLabel(status, label); mark(status, 'status-error', !!problem);

        wasSaving = snapshot.saving === true || draft?.dirty === true;
        setLabel(count, (note ? editor.get_buffer().get_char_count() : 0) + ' 字');
        editor.set_editable(ready && !!note && !pendingAdd);
        editor.set_cursor_visible(ready && !!note && !pendingAdd);
        addButton.set_sensitive(ready && !pendingAdd && notes.length < 80);
        emptyAdd.set_sensitive(ready && !pendingAdd && notes.length < 80);
        pinAction.set_sensitive(ready && !!note && !pendingAdd);
        renameAction.set_sensitive(ready && !!note && !pendingAdd);
        copyAction.set_sensitive(ready && !!note);
        const isPinned = Boolean(note) && String(note.title || '').startsWith('★ ');
        mark(pinAction, 'pinned', isPinned);
        pinIcon?.set_from_icon_name(isPinned ? 'starred-symbolic' : 'non-starred-symbolic');
        actionsButton.set_sensitive(ready && !!note && !pendingAdd);
        deleteButton.set_sensitive(ready && !!note && trash.length < 80 && !pendingAdd);
    }
    function newRow(note, recycled) {
        const row = U.box(Gtk.Orientation.HORIZONTAL, 3, ['note-row']);
        const titleLabel = U.label(note.title || '', ['note-list-title']); titleLabel.set_hexpand(true); titleLabel.set_max_width_chars(22);
        const select = new Gtk.Button({hexpand: true}); select.add_css_class('note-select-button'); select.set_child(titleLabel);
        if (!recycled) {
            const grip = U.box(Gtk.Orientation.HORIZONTAL, 0, ['note-grip']);
            grip.append(new Gtk.Image({icon_name: 'list-drag-handle-symbolic', pixel_size: 13}));
            grip.set_size_request(32, 32);
            grip.set_tooltip_text('拖动调整顺序，也可使用上移和下移按钮');
            const source = new Gtk.DragSource({actions: Gdk.DragAction.MOVE});
            source.connect('prepare', () => {
                if (!ready) return null;
                const value = new GObject.Value(); value.init(GObject.TYPE_STRING); value.set_string(note.id);
                return Gdk.ContentProvider.new_for_value(value);
            });
            grip.add_controller(source); row.append(grip);
            select.connect('clicked', () => selectNote(note.id));
            row.append(select);
            const up = U.iconButton('arrow-up', () => moveRelative(note.id, -1), '上移');
            const down = U.iconButton('arrow-down', () => moveRelative(note.id, 1), '下移');
            row.append(up); row.append(down);
            const target = Gtk.DropTarget.new(GObject.TYPE_STRING, Gdk.DragAction.MOVE);
            target.connect('enter', () => { mark(row, 'drop-target', ready); return ready ? Gdk.DragAction.MOVE : 0; });
            target.connect('leave', () => mark(row, 'drop-target', false));
            target.connect('drop', (_target, value, _x, y) => {
                mark(row, 'drop-target', false);
                const fromId = String(value);
                const fromNote = notes.find(item => item.id === fromId);
                if (!fromNote || fromNote.id === note.id) return false;
                // Pinned and unpinned notes are separate sections; a cross-group
                // drop would be undone by the stable pin sort on the next snapshot.
                if (isPinnedNote(fromNote) !== isPinnedNote(note)) return false;
                return moveToDisplayTarget(fromId, note.id, y < row.get_height() / 2);
            });
            row.add_controller(target);
            return {row, title: titleLabel, select, up, down};
        }
        select.connect('clicked', () => restoreNote(note.id));
        select.set_tooltip_text('恢复这条便签'); row.append(select);
        const restore = U.iconButton('arrow-back-up', () => restoreNote(note.id), '恢复'); row.append(restore);
        return {row, title: titleLabel, select, restore};
    }
    function reconcileRows(container, cache, items, recycled, emptyLabel) {
        const wanted = new Set(items.map(note => note.id));
        for (const [id, row] of cache) if (!wanted.has(id)) { container.remove(row.row); cache.delete(id); }
        emptyLabel.set_visible(items.length === 0);
        let previous = emptyLabel;
        items.forEach((note, index) => {
            let row = cache.get(note.id);
            if (!row) { row = newRow(note, recycled); cache.set(note.id, row); container.append(row.row); }
            setLabel(row.title, note.title || '未命名便签');
            row.title.set_tooltip_text(note.title || '');
            row.select.set_tooltip_text(note.title || '未命名便签');
            mark(row.row, 'active', !recycled && note.id === activeId);
            row.select.set_sensitive(ready && (!recycled || notes.length < 80));
            if (row.up) {
                const previousNote = items[index - 1];
                row.up.set_sensitive(ready && index > 0 && isPinnedNote(previousNote) === isPinnedNote(note));
            }
            if (row.down) {
                const nextNote = items[index + 1];
                row.down.set_sensitive(ready && index < items.length - 1 && isPinnedNote(nextNote) === isPinnedNote(note));
            }
            if (row.restore) row.restore.set_sensitive(ready && notes.length < 80);
            if (row.row.get_prev_sibling() !== previous) container.reorder_child_after(row.row, previous);
            previous = row.row;
        });
    }
    function syncLists() {
        reconcileRows(normalList, rows, sortedNotes(), false, emptyList);
        reconcileRows(recycleList, trashRows, trash, true, emptyTrash);
        selectList(listStack.get_visible_child_name() || 'notes');
    }
    function update(state) {
        const next = state?.notes || {};
        const reduced = state?.preferences?.reducedMotion === true;
        reducedMotion = reduced;
        listStack.set_transition_duration(U.motionMs(reduced, 'fast'));
        noticeRevealer.set_transition_duration(U.motionMs(reduced, 'reveal'));
        renameRevealer.set_transition_duration(U.motionMs(reduced, 'reveal'));
        undoRevealer.set_transition_duration(U.motionMs(reduced, 'reveal'));
        const nextReady = next.ready === true && !!next.model;
        if (!nextReady) {
            if (wasReady) drafts.reconnect();
            ready = false; wasReady = false; snapshot = next;
            refreshStatus(); return;
        }
        if (!drafts.accept(next.model)) return;
        const reconnecting = !wasReady;
        ready = true; wasReady = true; snapshot = next; model = next.model;
        notes = records(model.notes); trash = records(model.trash);
        let focusNew = false;
        if (pendingAdd) {
            const added = notes.find(note => !pendingAdd.ids.has(note.id));
            if (added || snapshot.error) {
                pendingAdd = null;
                if (pendingAddSource) { GLib.source_remove(pendingAddSource); pendingAddSource = 0; }
                if (added) { requestedId = added.id; focusNew = true; listPopover.popdown(); }
            }
        }
        if (requestedId && !notes.some(note => note.id === requestedId)) requestedId = '';
        const selected = requestedId || (notes.some(note => note.id === model.activeId) ? model.activeId : notes[0]?.id) || '';
        if (requestedId === model.activeId) requestedId = '';
        if (selected !== activeId) cancelRename();
        showNote(selected);
        if (focusNew && shown) editor.grab_focus();
        syncLists();
        if (deletedId && trash.some(note => note.id === deletedId)) {
            awaitingDelete = false;
            if (!undoDismissed) undoRevealer.set_reveal_child(true);
        } else if (deletedId && !awaitingDelete && notes.some(note => note.id === deletedId)) {
            deletedId = ''; undoDismissed = false; undoRevealer.set_reveal_child(false);
        }
        if (reconnecting) for (const [id, draft] of drafts.entries) if (draft.dirty) sendDraft(id);
        const live = new Set([...notes, ...trash].map(note => note.id));
        for (const [id, record] of buffers) if (!live.has(id) && !drafts.get(id)?.dirty) {
            record.buffer.disconnect(record.signal);
            record.buffer.disconnect(record.beginSignal);
            record.buffer.disconnect(record.endSignal);
            buffers.delete(id); drafts.entries.delete(id);
        }
        refreshStatus();
    }
    return {
        widget: page,
        update,
        onShow() {
            shown = true;
            if (ready && current()) editor.grab_focus();
        },
        onHide() {
            shown = false;
            flushAll();
            if (pendingAddSource) { GLib.source_remove(pendingAddSource); pendingAddSource = 0; }
            pendingAdd = null;
            cancelRename(); editPopover.popdown(); listPopover.popdown();
        },
        handleEscape() {
            if (editPopover.get_mapped()) { editPopover.popdown(); return true; }
            if (listPopover.get_mapped()) { listPopover.popdown(); return true; }
            if (renameRevealer.get_reveal_child()) { cancelRename(); return true; }
            return false;
        },
    };
}
