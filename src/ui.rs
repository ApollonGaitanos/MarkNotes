//! Everything that is drawn: top bar, sidebar, editor, preview and dialogs.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Frame, Id, ImeEvent, Key, Layout, Margin,
    Modifiers, Rect, Response, RichText, ScrollArea, Sense, Stroke, SurrenderFocusOn, TextEdit, Ui,
    UiBuilder,
    epaint::Hsva,
    pos2,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
    text_selection::text_cursor_state::cursor_rect,
    vec2,
};

use crate::app::{Conflict, Dialog, Doc, News, NotesApp, Pick, Place, name_of};
use crate::caret::{Caret, Target};
use crate::edit;
use crate::highlight;
use crate::layout::{self, Grab};
use crate::preview::View;
use crate::settings::{Places, ThemeChoice, ViewMode};
use crate::store::{Node, is_markdown};
use crate::theme::{self, ACCENTS, Icon, Look, Palette, ease_out, icon, mix};
use crate::update::{self, Release, Version};

const ROW: f32 = 30.0;
const TOAST_SECONDS: f32 = 4.0;
const THEMES: [(ThemeChoice, &str); 3] = [
    (ThemeChoice::System, "System"),
    (ThemeChoice::Light, "Light"),
    (ThemeChoice::Dark, "Dark"),
];

/// Something chosen in the tree, carried out after it is drawn.
enum Act {
    Open(PathBuf),
    Toggle(PathBuf),
    Favorite(PathBuf),
    Ask(Dialog),
    NewNote(PathBuf),
    NewFolder(PathBuf),
    Drop(PathBuf, PathBuf),
}

struct Row<'a> {
    path: &'a Path,
    label: String,
    detail: String,
    is_dir: bool,
    depth: usize,
    missing: bool,
    /// Tells rows for the same file in different sections apart.
    section: &'static str,
}

fn icon_button(ui: &mut Ui, p: Palette, which: Icon, on: bool, tip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 30.0), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, tip));
    let hot = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    let press = ui.ctx().animate_bool(
        response.id.with("press"),
        response.is_pointer_button_down_on(),
    );
    let on_now = f32::from(u8::from(on));
    let fill = p.fill.gamma_multiply(0.10 * on_now + 0.13 * hot);
    ui.painter().rect_filled(rect.shrink(press), 6.0, fill);
    if response.has_focus() {
        theme::focus_ring(ui.painter(), rect, 6.0, p.accent);
    }
    let color = if which == Icon::StarFilled {
        p.star
    } else {
        mix(mix(p.muted, p.text, hot), p.accent, on_now)
    };
    icon(ui.painter(), rect.center(), which, color, 0.0);
    response.on_hover_text(tip)
}

fn letter_button(
    ui: &mut Ui,
    p: Palette,
    letter: &str,
    family: egui::FontFamily,
    tip: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 30.0), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    let hot = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    ui.painter()
        .rect_filled(rect, 6.0, p.fill.gamma_multiply(0.13 * hot));
    if response.has_focus() {
        theme::focus_ring(ui.painter(), rect, 6.0, p.accent);
    }
    let font = egui::FontId::new(16.0, family);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        letter,
        font,
        mix(p.muted, p.text, hot),
    );
    response.on_hover_text(tip)
}

pub fn primary(ui: &mut Ui, p: Palette, text: &str) -> Response {
    let font = theme::regular(14.0);
    let text = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, p.on_fill);
    let pad = ui.spacing().button_padding;
    let size = text.size() + pad * 2.0;
    let size = vec2(size.x, size.y.max(ui.spacing().interact_size.y));
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), text.text()));
    let hot = ui.ctx().animate_bool(r.id, r.hovered());
    let press = ui
        .ctx()
        .animate_bool(r.id.with("press"), r.is_pointer_button_down_on());
    let fill = mix(p.fill, p.text, 0.10 * hot + 0.08 * press);
    ui.painter().rect_filled(rect, 6.0, fill);
    if r.has_focus() {
        // Outside, where it stands out from the filled button.
        theme::focus_ring(ui.painter(), rect.expand(3.0), 8.0, p.accent);
    }
    let at = rect.center() - text.size() / 2.0;
    ui.painter().galley(at, text, p.on_fill);
    r
}

fn select_all(ctx: &egui::Context, id: Id, chars: usize) {
    let mut state = TextEditState::load(ctx, id).unwrap_or_default();
    let range = CCursorRange::two(CCursor::new(0), CCursor::new(chars));
    state.cursor.set_char_range(Some(range));
    state.store(ctx, id);
}

fn side_edge() -> Id {
    Id::unique("side-edge")
}

fn split_edge() -> Id {
    Id::unique("split-edge")
}

/// What the user does with a divider.
enum Pull {
    To(f32),
    Reset,
}

/// A part of `ui` that is laid out in `rect` and shows only what is in `clip`.
fn pane(ui: &mut Ui, name: &str, rect: Rect, clip: Rect) -> Ui {
    let layout = Layout::top_down(Align::Min);
    let mut pane = ui.new_child(UiBuilder::new().id_salt(name).max_rect(rect).layout(layout));
    pane.set_clip_rect(clip.intersect(ui.clip_rect()));
    pane
}

/// The line at `x` between two sides, over the height of `area`. A live one
/// can be dragged and lights up under the pointer.
fn divider(ui: &Ui, p: Palette, edge: (Id, &str), x: f32, area: Rect, live: bool) {
    let (id, label) = edge;
    let line = Stroke::new(1.0, p.line);
    ui.painter().vline(x - 0.5, area.y_range(), line);
    if !live {
        return;
    }
    // More to the right, to leave the scroll bar on the left alone.
    let grip = Rect::from_x_y_ranges(x - 3.0..=x + 6.0, area.y_range()).intersect(area);
    let r = ui.interact(grip, id, Sense::CLICK | Sense::DRAG);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Splitter, true, label));
    let held = r.is_pointer_button_down_on();
    if held || r.hovered() {
        ui.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let hot = ui.ctx().animate_bool(id.with("hot"), held || r.hovered());
    let on = ui.ctx().animate_bool(id.with("held"), held);
    if hot > 0.0 {
        let glow = p.fill.gamma_multiply(hot * (0.6 + 0.4 * on));
        let bar = Rect::from_x_y_ranges(x - 1.5..=x + 0.5, area.y_range());
        ui.painter().rect_filled(bar, 0.0, glow);
    }
}

/// What a tab shows.
struct Face {
    id: Id,
    name: String,
    /// Shown when another open note has the same name.
    folder: String,
    /// The full label for screen readers.
    label: String,
    tip: String,
    dot: Option<Color32>,
}

/// Draw one tab. Returns its response and whether its × was clicked.
fn tab(ui: &mut Ui, p: Palette, face: &Face, active: bool) -> (Response, bool) {
    let color = |on: bool| if on { p.text } else { p.muted };
    let mut job = egui::text::LayoutJob::simple_singleline(
        face.name.clone(),
        theme::regular(13.5),
        color(active),
    );
    if !face.folder.is_empty() {
        let format = egui::TextFormat::simple(theme::regular(11.5), p.muted);
        job.append(&face.folder, 7.0, format);
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(230.0);
    let text = ui.fonts_mut(|f| f.layout_job(job));
    let (_, rect) = ui.allocate_space(vec2(text.size().x + 52.0, 36.0));
    let (id, label) = (face.id, &face.label);
    let r = ui.interact(rect, id, Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, active, label));
    let cross =
        Rect::from_center_size(pos2(rect.right() - 18.0, rect.center().y), vec2(20.0, 20.0));
    let x = ui.interact(cross, id.with("close"), Sense::click());
    x.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Close: {label}"))
    });

    let ctx = ui.ctx();
    let hot = ctx.animate_bool(id.with("hot"), r.contains_pointer() || r.has_focus());
    let on = ctx.animate_bool_with_easing(id.with("on"), active, ease_out);
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, mix(mix(p.side, p.hover, hot), p.page, on));
    painter.vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, p.line));
    let half = rect.width() / 2.0 * on;
    let line = Rect::from_x_y_ranges(
        rect.center().x - half..=rect.center().x + half,
        rect.top()..=rect.top() + 2.0,
    );
    painter.rect_filled(line, 0.0, p.fill);
    if r.has_focus() {
        theme::focus_ring(painter, rect, 0.0, p.accent);
    }
    let at = pos2(rect.left() + 14.0, rect.center().y - text.size().y / 2.0);
    painter.galley(at, text, p.text);
    if let Some(dot) = face.dot
        && !x.hovered()
    {
        painter.circle_filled(cross.center(), 4.0, dot);
    } else if active || hot > 0.0 || x.has_focus() {
        if x.hovered() || x.has_focus() {
            painter.rect_filled(cross, 5.0, p.hover);
        }
        let shade = color(x.hovered()).gamma_multiply(if active { 1.0 } else { hot });
        icon(painter, cross.center(), Icon::Close, shade, 0.0);
    }
    let closed = x.on_hover_text("Close (Ctrl+W)").clicked();
    (r.on_hover_text(&face.tip), closed)
}

fn home_face() -> Face {
    Face {
        id: Id::unique("tab-home"),
        name: "New tab".to_owned(),
        folder: String::new(),
        label: "Tab without a note".to_owned(),
        tip: "Recent and open notes".to_owned(),
        dot: None,
    }
}

impl NotesApp {
    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.tick(&ctx);
        self.shortcuts(&ctx);
        self.before_dividers(&ctx);
        let p = self.look.palette(ui.visuals().dark_mode);
        if self.nothing_open() {
            self.welcome(ui, p);
        } else {
            let bar = Frame::new()
                .fill(p.chrome)
                .inner_margin(Margin::symmetric(10, 6));
            egui::Panel::top("bar")
                .frame(bar)
                .show(ui, |ui| self.top_bar(ui, p));
            let status = Frame::new()
                .fill(p.side)
                .inner_margin(Margin::symmetric(14, 4));
            egui::Panel::bottom("status")
                .frame(status)
                .show(ui, |ui| self.status_bar(ui, p));
            let area = ui.available_rect_before_wrap();
            let left = self.side_area(ui, p, area);
            let rect = Rect::from_min_max(pos2(left, area.top()), area.max);
            let mut main = pane(ui, "main", rect, rect);
            main.painter().rect_filled(rect, 0.0, p.page);
            self.main_area(&mut main, p);
            // On top of both sides.
            if left > area.left() {
                let live = self.settings.sidebar;
                let edge = (side_edge(), "Sidebar width");
                divider(ui, p, edge, left, area, live);
            }
        }
        if self.unstored && ctx.input(|i| !i.pointer.primary_down()) {
            self.unstored = false;
            self.store_settings();
        }
        self.dialogs(&ctx, p);
        self.toasts(&ctx, p);
    }

    fn nothing_open(&self) -> bool {
        self.ws.is_none() && self.docs.is_empty() && self.home.is_none()
    }

    // ---- dividers ----

    fn before_dividers(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| !i.pointer.primary_down() && !i.pointer.primary_released()) {
            self.grab = None;
        }
        // A click on a divider leaves the keyboard where it was.
        let near = [side_edge(), split_edge()].into_iter().any(|id| {
            ctx.read_response(id)
                .is_some_and(|r| r.contains_pointer() || r.clicked() || r.drag_stopped())
        });
        ctx.options_mut(|o| {
            o.input_options.surrender_focus_on = if near {
                SurrenderFocusOn::Never
            } else {
                SurrenderFocusOn::default()
            };
        });
    }

    /// What the pointer asks of the divider that stands at `edge`. Read before
    /// anything is drawn, so that both sides follow without delay.
    fn pull(&mut self, ctx: &egui::Context, id: Id, edge: f32) -> Option<Pull> {
        let r = ctx.read_response(id)?;
        if r.double_clicked() {
            self.grab = None;
            return Some(Pull::Reset);
        }
        // Not `dragged`, which waits for the pointer to move some way first.
        let held = r.is_pointer_button_down_on() || r.clicked() || r.drag_stopped();
        let (primary, press) = ctx.input(|i| {
            let p = &i.pointer;
            (p.primary_down() || p.primary_released(), p.press_origin())
        });
        let at = r.interact_pointer_pos().filter(|_| held && primary)?.x;
        let press = press.map_or(at, |p| p.x);
        let to = Grab::follow(&mut self.grab, id, edge, press, at);
        ((to - edge).abs() > 0.01).then_some(Pull::To(to))
    }

    /// Draw the sidebar at the left of `area`, as far as it is open. Returns
    /// where the rest begins.
    fn side_area(&mut self, ui: &mut Ui, p: Palette, area: Rect) -> f32 {
        let ctx = ui.ctx().clone();
        let open = self.settings.sidebar;
        let shown = ctx.animate_bool_with_easing(Id::unique("side-open"), open, ease_out);
        let mut width = layout::side_width(self.settings.sidebar_width, area.width());
        if open && shown == 1.0 {
            let wanted = match self.pull(&ctx, side_edge(), area.left() + width) {
                Some(Pull::To(x)) => Some(x - area.left()),
                Some(Pull::Reset) => Some(layout::SIDE),
                None => None,
            };
            if let Some(wanted) = wanted {
                width = layout::side_width(wanted, area.width());
                self.settings.sidebar_width = width;
                self.unstored = true;
            }
        }
        if !open && shown == 0.0 {
            // What comes next keeps the same identity either way.
            ui.skip_ahead_auto_ids(1);
            return area.left();
        }
        // It slides out whole, so nothing in it is laid out again.
        let edge = (area.left() + width * shown).round();
        let rect = Rect::from_min_max(pos2(edge - width, area.top()), pos2(edge, area.bottom()));
        let inner = Rect::from_min_max(
            rect.min + vec2(10.0, 10.0),
            pos2(
                (rect.right() - 8.0).max(rect.left() + 10.0),
                (rect.bottom() - 4.0).max(rect.top() + 10.0),
            ),
        );
        let mut side = pane(ui, "side", inner, rect.intersect(area));
        side.painter().rect_filled(rect, 0.0, p.side);
        self.sidebar(&mut side, p);
        edge
    }

    /// Show or hide the sidebar. Its width, open folders and place stay.
    pub fn set_sidebar(&mut self, ctx: &egui::Context, open: bool) {
        if self.settings.sidebar == open {
            return;
        }
        self.settings.sidebar = open;
        self.store_settings();
        // Do not leave the keyboard in a field that is out of sight.
        if !open && ctx.memory(|m| m.has_focus(Id::unique("filter"))) {
            ctx.memory_mut(|m| m.surrender_focus(Id::unique("filter")));
            self.focus_editor = self.doc().is_some() && self.view() != ViewMode::Preview;
        }
    }

    // ---- keyboard ----

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        let ctrl = Modifiers::COMMAND;
        let ctrl_shift = ctrl | Modifiers::SHIFT;
        let alt = Modifiers::ALT;
        let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        let editor = self.doc().map(|d| d.editor_id());
        let focus = ctx.memory(|m| m.focused());
        let in_editor = editor.is_some() && focus == editor;

        // Longer combinations first: egui lets Ctrl+N match Ctrl+Shift+N.
        if pressed(ctrl_shift, Key::O) {
            self.pick(ctx, Pick::Folder);
        }
        if pressed(ctrl, Key::O) {
            self.pick(ctx, Pick::File);
        }
        if pressed(Modifiers::NONE, Key::F1) {
            self.ask(Dialog::Shortcuts);
        }
        if pressed(ctrl, Key::Comma) {
            self.ask_settings();
        }
        if self.nothing_open() {
            return;
        }
        if pressed(ctrl_shift, Key::N) {
            self.ask_new_folder(self.target_dir());
        }
        if pressed(ctrl, Key::N) {
            self.ask_new_note(self.target_dir());
        }
        if pressed(ctrl_shift, Key::E) {
            self.set_sidebar(ctx, !self.settings.sidebar);
        }
        if pressed(ctrl_shift, Key::V) && self.is_md() {
            let next = if self.view() == ViewMode::Preview {
                ViewMode::Editor
            } else {
                ViewMode::Preview
            };
            self.set_view(next);
        }
        if pressed(ctrl, Key::Backslash) && self.is_md() {
            let next = if self.view() == ViewMode::Split {
                ViewMode::Editor
            } else {
                ViewMode::Split
            };
            self.set_view(next);
        }
        // Consumed here, before the editor could take the Tab as text.
        if pressed(ctrl_shift, Key::Tab) {
            self.cycle(false);
        }
        if pressed(ctrl, Key::Tab) {
            self.cycle(true);
        }
        if pressed(ctrl, Key::W) {
            self.close_active();
        }
        if pressed(ctrl, Key::T) {
            self.new_tab();
        }
        if pressed(ctrl, Key::S) {
            self.save_now();
        }
        if pressed(ctrl, Key::F) {
            self.open_find();
        }
        if pressed(ctrl, Key::P) {
            self.find_note();
        }
        if pressed(Modifiers::SHIFT, Key::F3) {
            self.find_step(ctx, false);
        }
        if pressed(Modifiers::NONE, Key::F3) {
            self.find_step(ctx, true);
        }
        if self.find.open && pressed(Modifiers::NONE, Key::Escape) {
            self.close_find();
        }
        if in_editor {
            if pressed(ctrl, Key::B) {
                self.emphasis(ctx, "**");
            }
            if pressed(ctrl, Key::I) {
                self.emphasis(ctx, "*");
            }
            if pressed(ctrl, Key::K) {
                self.link(ctx);
            }
            for (key, end) in [(Key::Home, false), (Key::End, true)] {
                let extend = pressed(ctrl_shift, key);
                if extend || pressed(ctrl, key) {
                    let last = self.doc().map_or(0, |d| d.text.chars().count());
                    self.go_to(ctx, if end { last } else { 0 }, extend);
                }
            }
            for (key, down) in [(Key::PageUp, false), (Key::PageDown, true)] {
                let extend = pressed(Modifiers::SHIFT, key);
                if extend || pressed(Modifiers::NONE, key) {
                    let sel = self.selection();
                    let from = if down { sel.end } else { sel.start };
                    let at = self
                        .doc()
                        .map_or(0, |d| edit::page(&d.text, from, 25, down));
                    self.go_to(ctx, at, extend);
                }
            }
            if pressed(alt | Modifiers::SHIFT, Key::ArrowDown) {
                self.duplicate_lines(ctx);
            }
            if pressed(alt, Key::ArrowUp) {
                self.move_lines(ctx, true);
            }
            if pressed(alt, Key::ArrowDown) {
                self.move_lines(ctx, false);
            }
        }
        let typing = ctx.text_edit_focused();
        if !typing && let Some(path) = self.selected.clone() {
            if pressed(Modifiers::NONE, Key::F2) {
                self.ask_rename(&path);
            } else if pressed(Modifiers::NONE, Key::Delete) {
                self.ask(Dialog::Trash { path });
            }
        } else if in_editor
            && pressed(Modifiers::NONE, Key::F2)
            && let Some(doc) = self.docs.get(self.active)
        {
            self.ask_rename(&doc.path.clone());
        }
    }

    /// Look for a note by its name, in the sidebar.
    pub fn find_note(&mut self) {
        if !self.settings.sidebar {
            self.settings.sidebar = true;
            self.store_settings();
        }
        self.focus_filter = true;
    }

    fn is_md(&self) -> bool {
        self.doc().is_some_and(|d| d.is_markdown())
    }

    fn save_now(&mut self) {
        if self.doc().is_some() {
            if self.flush_active() {
                self.say("Saved.");
            } else if let Some(why) = self.doc().and_then(|d| d.failed.clone()) {
                self.say(why);
            }
        }
    }

    fn open_find(&mut self) {
        let Some(doc) = self.docs.get(self.active) else {
            return;
        };
        let sel = self.selection();
        if !sel.is_empty() {
            let picked: String = doc.text.chars().skip(sel.start).take(sel.len()).collect();
            if !picked.contains('\n') {
                self.find.query = picked;
            }
        }
        if self.is_md() && self.view() == ViewMode::Preview {
            self.set_view(ViewMode::Split);
        }
        self.focus_editor = false;
        self.find.open = true;
        self.find.focus = true;
        self.update_hits();
    }

    fn close_find(&mut self) {
        self.find.open = false;
        self.find.hits.clear();
        self.focus_editor = true;
    }

    // ---- frame around the note ----

    fn update_button(&mut self, ui: &mut Ui, p: Palette) {
        if let News::Found(release) = &self.updates.news
            && release.download.is_some()
            && release.version > Version::current()
            && primary(ui, p, "Update")
                .on_hover_text(format!("Review MarkNotes {}", release.version))
                .clicked()
        {
            self.ask_update();
        }
    }

    fn welcome(&mut self, ui: &mut Ui, p: Palette) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.page))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.30).max(20.0));
                    let (rect, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                    ui.painter().rect_filled(rect, 16.0, p.chrome);
                    let sheet = Rect::from_center_size(rect.center(), vec2(26.0, 34.0));
                    ui.painter().rect_stroke(
                        sheet,
                        4.0,
                        Stroke::new(2.5, p.accent),
                        egui::StrokeKind::Middle,
                    );
                    for (i, w) in [14.0, 14.0, 8.0].into_iter().enumerate() {
                        let y = sheet.top() + 10.0 + i as f32 * 7.0;
                        let x = sheet.left() + 6.0;
                        ui.painter().hline(x..=x + w, y, Stroke::new(2.0, p.accent));
                    }
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new(crate::NAME).font(egui::FontId::new(28.0, theme::bold())),
                    );
                    ui.label(
                        RichText::new("Your notes are plain .md and .txt files in a folder.")
                            .color(p.muted),
                    );
                    ui.add_space(16.0);
                    if primary(ui, p, "Choose a folder").clicked() {
                        self.pick(ui.ctx(), Pick::Folder);
                    }
                    ui.add_space(8.0);
                    let file = ui.button("Open a single file…");
                    if file.on_hover_text("Ctrl+O").clicked() {
                        self.pick(ui.ctx(), Pick::File);
                    }
                    self.update_button(ui, p);
                });
            });
    }

    fn top_bar(&mut self, ui: &mut Ui, p: Palette) {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.horizontal(|ui| {
            let open = self.settings.sidebar;
            let tip = if open {
                "Hide sidebar (Ctrl+Shift+E)"
            } else {
                "Show sidebar (Ctrl+Shift+E)"
            };
            let toggle = icon_button(ui, p, Icon::Sidebar, open, tip);
            if toggle.contains_pointer() {
                // Clicking it leaves the keyboard where it was. The next frame
                // sets this again.
                ui.ctx().options_mut(|o| {
                    o.input_options.surrender_focus_on = SurrenderFocusOn::Never;
                });
            }
            if toggle.clicked() {
                self.set_sidebar(&ui.ctx().clone(), !open);
            }
            self.file_menu(ui);
            if icon_button(ui, p, Icon::NewNote, false, "New note (Ctrl+N)").clicked() {
                self.ask_new_note(self.target_dir());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.app_menu(ui, p);
                if self.doc().is_some() {
                    if icon_button(ui, p, Icon::Search, self.find.open, "Find in note (Ctrl+F)")
                        .clicked()
                    {
                        if self.find.open {
                            self.close_find();
                        } else {
                            self.open_find();
                        }
                    }
                    if self.is_md() {
                        self.view_switch(ui, p);
                    }
                }
                self.update_button(ui, p);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    self.note_tools(ui, p)
                });
            });
        });
    }

    fn note_tools(&mut self, ui: &mut Ui, p: Palette) {
        let Some(doc) = self.docs.get(self.active) else {
            return;
        };
        let (path, md) = (doc.path.clone(), doc.is_markdown());
        ui.add_space(6.0);
        let editable = md && self.view() != ViewMode::Preview;
        let fav = self.places().favorites.contains(&path);
        let (which, tip) = if fav {
            (Icon::StarFilled, "Remove from favorites")
        } else {
            (Icon::Star, "Add to favorites")
        };
        // Favorites are listed with the folder, so they are notes in it.
        if !path.is_absolute() && icon_button(ui, p, which, false, tip).clicked() {
            self.toggle_favorite(&path);
        }
        if editable {
            let ctx = ui.ctx().clone();
            if letter_button(ui, p, "B", theme::bold(), "Bold (Ctrl+B)").clicked() {
                self.emphasis(&ctx, "**");
            }
            if letter_button(ui, p, "I", theme::italic(), "Italic (Ctrl+I)").clicked() {
                self.emphasis(&ctx, "*");
            }
            if icon_button(ui, p, Icon::Link, false, "Link (Ctrl+K)").clicked() {
                self.link(&ctx);
            }
        }
    }

    /// Three-way switch whose highlight slides to the chosen view.
    fn view_switch(&mut self, ui: &mut Ui, p: Palette) {
        let modes = [
            (ViewMode::Editor, Icon::Edit, "Text only"),
            (ViewMode::Split, Icon::Split, "Text and preview (Ctrl+\\)"),
            (ViewMode::Preview, Icon::Eye, "Preview only (Ctrl+Shift+V)"),
        ];
        let cell = vec2(36.0, 28.0);
        let (rect, _) = ui.allocate_exact_size(vec2(cell.x * 3.0, cell.y), Sense::hover());
        ui.painter().rect_filled(rect, 7.0, p.side);
        let index = modes.iter().position(|m| m.0 == self.view()).unwrap_or(0);
        let time = ui.style().animation_time;
        let x = ui
            .ctx()
            .animate_value_with_time(Id::unique("view-thumb"), index as f32, time);
        let thumb = Rect::from_min_size(rect.min + vec2(x * cell.x, 0.0), cell);
        ui.painter().rect_filled(thumb.shrink(2.0), 6.0, p.fill);
        let mut chosen = None;
        for (i, (mode, which, tip)) in modes.into_iter().enumerate() {
            let area = Rect::from_min_size(rect.min + vec2(i as f32 * cell.x, 0.0), cell);
            let r = ui.interact(area, Id::unique(("view", i)), Sense::click());
            let on = i == index;
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, tip));
            if r.has_focus() {
                ui.painter().rect_stroke(
                    area,
                    6.0,
                    Stroke::new(1.5, p.text),
                    egui::StrokeKind::Inside,
                );
            }
            let near = 1.0 - (x - i as f32).abs().min(1.0);
            let idle = if r.hovered() { p.text } else { p.muted };
            icon(
                ui.painter(),
                area.center(),
                which,
                mix(idle, p.on_fill, near),
                0.0,
            );
            if r.on_hover_text(tip).clicked() {
                chosen = Some(mode);
            }
        }
        if let Some(mode) = chosen {
            self.set_view(mode);
        }
    }

    fn file_menu(&mut self, ui: &mut Ui) {
        let button = egui::Button::new("File")
            .frame_when_inactive(false)
            .min_size(vec2(0.0, 30.0));
        let button = ui.add(button);
        egui::Popup::menu(&button).show(|ui| {
            ui.set_min_width(230.0);
            let item = |ui: &mut Ui, text: &str, keys: &str| {
                ui.add(egui::Button::new(text).shortcut_text(keys))
                    .clicked()
            };
            if item(ui, "New note…", "Ctrl+N") {
                self.ask_new_note(self.target_dir());
            }
            if item(ui, "New folder…", "Ctrl+Shift+N") {
                self.ask_new_folder(self.target_dir());
            }
            ui.separator();
            if item(ui, "Open file…", "Ctrl+O") {
                self.pick(ui.ctx(), Pick::File);
            }
            if item(ui, "Open folder…", "Ctrl+Shift+O") {
                self.pick(ui.ctx(), Pick::Folder);
            }
            ui.separator();
            if item(ui, "Save now", "Ctrl+S") {
                self.save_now();
            }
            if item(ui, "Close tab", "Ctrl+W") {
                self.close_active();
            }
            ui.separator();
            if item(ui, "Check for updates…", "") {
                self.ask_update();
            }
        });
    }

    fn app_menu(&mut self, ui: &mut Ui, p: Palette) {
        let button = icon_button(ui, p, Icon::More, false, "More");
        egui::Popup::menu(&button).show(|ui| {
            ui.set_min_width(230.0);
            ui.label(RichText::new("Appearance").small().color(p.muted));
            let before = (self.settings.theme, self.settings.animations);
            for (choice, label) in THEMES {
                ui.radio_value(&mut self.settings.theme, choice, label);
            }
            ui.checkbox(&mut self.settings.animations, "Animations");
            if before != (self.settings.theme, self.settings.animations) {
                self.apply_look(ui.ctx());
                self.store_settings();
            }
            ui.separator();
            if ui.button("Settings… (Ctrl+,)").clicked() {
                self.ask_settings();
            }
            if ui.button("Keyboard shortcuts (F1)").clicked() {
                self.ask(Dialog::Shortcuts);
            }
        });
    }

    fn status_bar(&mut self, ui: &mut Ui, p: Palette) {
        let small = |t: String| RichText::new(t).small().color(p.muted);
        ui.horizontal(|ui| {
            ui.set_height(18.0);
            let Some(doc) = self.docs.get(self.active) else {
                let root = self.ws.as_ref().map(|w| w.root().display().to_string());
                ui.label(small(root.unwrap_or_default()));
                return;
            };
            let (text, color) = match (&doc.failed, doc.conflict, doc.dirty) {
                (_, Some(_), _) => ("Needs your choice", p.danger),
                (Some(_), ..) => ("Not saved", p.danger),
                (_, _, true) => ("Saving…", p.star),
                _ => ("Saved", p.muted),
            };
            let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.5, color);
            let status = ui.label(RichText::new(text).small().color(p.muted));
            if let Some(why) = &doc.failed {
                status.on_hover_text(why);
            }
            ui.add_space(8.0);
            ui.add(egui::Label::new(small(doc.path.display().to_string())).truncate());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let kind = if doc.is_markdown() {
                    "Markdown"
                } else {
                    "Plain text"
                };
                ui.label(small(kind.into()));
                ui.label(small(format!("Words: {}", doc.words)));
                let (line, col) = doc.cursor;
                ui.label(small(format!("Line {line}, column {col}")));
            });
        });
    }

    // ---- sidebar ----

    fn sidebar(&mut self, ui: &mut Ui, p: Palette) {
        let mut acts = Vec::new();
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            let root = self
                .ws
                .as_ref()
                .map(|w| name_of(w.root()))
                .unwrap_or_default();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if icon_button(ui, p, Icon::NewFolder, false, "New folder (Ctrl+Shift+N)").clicked()
                {
                    acts.push(Act::NewFolder(self.target_dir()));
                }
                if icon_button(ui, p, Icon::NewNote, false, "New note (Ctrl+N)").clicked() {
                    acts.push(Act::NewNote(self.target_dir()));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(6.0);
                    let text = RichText::new(root).font(egui::FontId::new(14.5, theme::bold()));
                    ui.add(egui::Label::new(text).truncate().selectable(false));
                });
            });
        });
        ui.add_space(4.0);
        let filter = ui.add(
            TextEdit::singleline(&mut self.filter)
                .id(Id::unique("filter"))
                .hint_text("Find a note (Ctrl+P)")
                .margin(Margin::symmetric(10, 6))
                .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut self.focus_filter) {
            filter.request_focus();
        }
        if filter.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.filter.clear();
        }
        ui.add_space(6.0);
        let places = self.places();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.filter.trim().is_empty() {
                    self.favorites(ui, p, &places, &mut acts);
                    self.files(ui, p, &places, &mut acts);
                } else {
                    let enter = filter.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    self.results(ui, p, &places, enter, &mut acts);
                }
            });
        for act in acts {
            self.act(act);
        }
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::Open(path) => {
                self.filter.clear();
                self.open(&path);
            }
            Act::Toggle(path) => {
                self.toggle_expanded(&path);
                self.selected = Some(path);
            }
            Act::Favorite(path) => self.toggle_favorite(&path),
            Act::Ask(dialog) => self.ask(dialog),
            Act::NewNote(dir) => self.ask_new_note(dir),
            Act::NewFolder(dir) => self.ask_new_folder(dir),
            Act::Drop(from, dir) => self.move_to(&from, &dir),
        }
    }

    fn section(ui: &mut Ui, p: Palette, title: &str) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(title).small().color(p.muted)).selectable(false));
        });
    }

    fn favorites(&self, ui: &mut Ui, p: Palette, places: &Places, acts: &mut Vec<Act>) {
        if places.favorites.is_empty() {
            return;
        }
        Self::section(ui, p, "Favorites");
        for path in &places.favorites {
            let found = find_node(&self.tree, path);
            let row = Row {
                path,
                label: display_name(path),
                detail: String::new(),
                is_dir: found.is_some_and(Node::is_dir),
                depth: 0,
                missing: self.scanned && found.is_none() && !path.is_absolute(),
                section: "fav",
            };
            self.row(ui, p, &row, places, acts);
        }
        ui.add_space(8.0);
    }

    fn files(&self, ui: &mut Ui, p: Palette, places: &Places, acts: &mut Vec<Act>) {
        Self::section(ui, p, "Files");
        if self.ws.is_none() {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("No folder is open.").color(p.muted));
            });
            return;
        }
        if self.scanned && !self.tree.iter().any(|n| self.in_sidebar(n)) {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(6.0);
                let why = if self.tree.is_empty() {
                    "This folder has no notes yet."
                } else {
                    "No folder in here has .md files yet."
                };
                ui.label(RichText::new(why).color(p.muted));
            });
            ui.add_space(6.0);
            if ui.button("New note").clicked() {
                acts.push(Act::NewNote(PathBuf::new()));
            }
        }
        self.nodes(ui, p, &self.tree, 0, places, acts);
        // The space below the tree stands for the workspace folder itself.
        let size = vec2(ui.available_width(), ui.available_height().max(48.0));
        let (rect, r) = ui.allocate_exact_size(size, Sense::click());
        if let Some(from) = r.dnd_release_payload::<PathBuf>() {
            acts.push(Act::Drop((*from).clone(), PathBuf::new()));
        }
        if r.dnd_hover_payload::<PathBuf>().is_some() {
            ui.painter()
                .rect_filled(rect, 6.0, p.fill.gamma_multiply(0.15));
        }
        r.context_menu(|ui| {
            if ui.button("New note…").clicked() {
                acts.push(Act::NewNote(PathBuf::new()));
            }
            if ui.button("New folder…").clicked() {
                acts.push(Act::NewFolder(PathBuf::new()));
            }
        });
    }

    fn nodes(
        &self,
        ui: &mut Ui,
        p: Palette,
        nodes: &[Node],
        depth: usize,
        places: &Places,
        acts: &mut Vec<Act>,
    ) {
        for node in nodes.iter().filter(|n| self.in_sidebar(n)) {
            let row = Row {
                path: &node.path,
                label: display_name(&node.path),
                detail: String::new(),
                is_dir: node.is_dir(),
                depth,
                missing: false,
                section: "tree",
            };
            self.row(ui, p, &row, places, acts);
            if let Some(children) = &node.children {
                let open = places.expanded.contains(&node.path);
                let id = Id::unique(("folder", &node.path));
                let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    id,
                    open,
                );
                state.set_open(open);
                state.show_body_unindented(ui, |ui| {
                    if children.is_empty() {
                        ui.horizontal(|ui| {
                            ui.add_space(30.0 + depth as f32 * 16.0);
                            ui.label(RichText::new("Empty folder").small().color(p.muted));
                        });
                    }
                    self.nodes(ui, p, children, depth + 1, places, acts);
                });
            }
        }
    }

    fn results(&self, ui: &mut Ui, p: Palette, places: &Places, enter: bool, acts: &mut Vec<Act>) {
        let mut found = Vec::new();
        collect(&self.tree, &self.filter, &mut found);
        if found.is_empty() {
            Self::section(ui, p, "No note has this name.");
        }
        if enter && let Some(first) = found.first() {
            acts.push(Act::Open((*first).to_owned()));
        }
        for path in found.into_iter().take(200) {
            let row = Row {
                path,
                label: display_name(path),
                detail: path
                    .parent()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default(),
                is_dir: false,
                depth: 0,
                missing: false,
                section: "found",
            };
            self.row(ui, p, &row, places, acts);
        }
    }

    fn row(&self, ui: &mut Ui, p: Palette, row: &Row<'_>, places: &Places, acts: &mut Vec<Act>) {
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
        let id = Id::unique((row.section, row.path));
        let r = ui.interact(rect, id, Sense::click_and_drag());
        let selected = self.selected.as_deref() == Some(row.path);
        let fav = places.favorites.iter().any(|f| f == row.path);
        r.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, selected, &row.label)
        });
        let ctx = ui.ctx().clone();
        let star =
            Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), vec2(24.0, 24.0));
        // Registered before drawing so that the star wins clicks over the row.
        let s = ui.interact(star, id.with("star"), Sense::click());
        s.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::CheckBox,
                true,
                fav,
                format!("Favorite: {}", row.label),
            )
        });

        let over = r.contains_pointer();
        let hot = ctx.animate_bool(id.with("hot"), over || r.has_focus());
        let on = ctx.animate_bool(id.with("on"), selected);
        let target = if row.is_dir {
            Some(row.path)
        } else {
            row.path.parent()
        };
        let dropping = target.is_some()
            && r.dnd_hover_payload::<PathBuf>()
                .is_some_and(|f| *f != row.path);
        let painter = ui.painter();
        painter.rect_filled(rect, 6.0, mix(Color32::TRANSPARENT, p.hover, hot));
        painter.rect_filled(rect, 6.0, p.fill.gamma_multiply(0.14 * on));
        let mark = Rect::from_center_size(
            pos2(rect.left() + 1.5, rect.center().y),
            vec2(3.0, 16.0 * on),
        );
        painter.rect_filled(mark, 1.5, p.fill);
        if dropping {
            painter.rect_filled(rect, 6.0, p.fill.gamma_multiply(0.30));
        }
        if r.has_focus() {
            painter.rect_stroke(
                rect,
                6.0,
                Stroke::new(1.5, p.accent),
                egui::StrokeKind::Inside,
            );
        }
        let mut x = rect.left() + 8.0 + row.depth as f32 * 16.0;
        let y = rect.center().y;
        if row.section == "tree" {
            if row.is_dir {
                let open = places.expanded.iter().any(|d| d == row.path);
                let t = ctx.animate_bool_with_easing(id.with("turn"), open, ease_out);
                icon(
                    painter,
                    pos2(x + 5.0, y),
                    Icon::Chevron,
                    p.muted,
                    t * std::f32::consts::FRAC_PI_2,
                );
            }
            x += 16.0;
        }
        let tint = if row.is_dir {
            mix(p.muted, p.accent, 0.6)
        } else {
            p.muted
        };
        icon(
            painter,
            pos2(x + 8.0, y),
            if row.is_dir { Icon::Folder } else { Icon::Note },
            tint,
            0.0,
        );
        x += 24.0;
        let color = if row.missing { p.muted } else { p.text };
        let room = (star.left() - x - 2.0).max(10.0);
        let mut job = egui::text::LayoutJob::simple_singleline(
            row.label.clone(),
            theme::regular(14.0),
            color,
        );
        if !row.detail.is_empty() {
            let format = egui::TextFormat::simple(theme::regular(12.0), p.muted);
            job.append(&row.detail, 8.0, format);
        }
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        painter.galley(pos2(x, y - galley.size().y / 2.0), galley, color);
        let show = if fav { 1.0 } else { hot };
        if show > 0.0 {
            let color = if fav || s.hovered() { p.star } else { p.muted };
            let which = if fav { Icon::StarFilled } else { Icon::Star };
            icon(
                painter,
                star.center(),
                which,
                color.gamma_multiply(show),
                0.0,
            );
        }

        if r.dragged() {
            r.dnd_set_drag_payload(row.path.to_owned());
        }
        if let (Some(from), Some(dir)) = (r.dnd_release_payload::<PathBuf>(), target) {
            acts.push(Act::Drop((*from).clone(), dir.to_owned()));
        }
        if s.on_hover_text(if fav {
            "Remove from favorites"
        } else {
            "Add to favorites"
        })
        .clicked()
        {
            acts.push(Act::Favorite(row.path.to_owned()));
        } else if r.clicked() {
            acts.push(if row.is_dir {
                Act::Toggle(row.path.to_owned())
            } else {
                Act::Open(row.path.to_owned())
            });
        }
        let path = || row.path.to_owned();
        // A favorite can be gone, or outside the folder.
        let here = !row.missing && !row.path.is_absolute();
        r.context_menu(|ui| {
            ui.set_min_width(190.0);
            if here {
                let dir = target.map(Path::to_owned).unwrap_or_default();
                if ui.button("New note here…").clicked() {
                    acts.push(Act::NewNote(dir.clone()));
                }
                if ui.button("New folder here…").clicked() {
                    acts.push(Act::NewFolder(dir));
                }
                ui.separator();
                if ui.button("Rename…").clicked() {
                    acts.push(Act::Ask(Dialog::Rename {
                        path: path(),
                        name: name_of(row.path),
                    }));
                }
                if ui.button("Move to…").clicked() {
                    acts.push(Act::Ask(Dialog::Move { path: path() }));
                }
            }
            let label = if fav {
                "Remove from favorites"
            } else {
                "Add to favorites"
            };
            if ui.button(label).clicked() {
                acts.push(Act::Favorite(path()));
            }
            if here {
                ui.separator();
                if ui
                    .button(RichText::new("Move to trash…").color(p.danger))
                    .clicked()
                {
                    acts.push(Act::Ask(Dialog::Trash { path: path() }));
                }
            }
        });
        if r.dragged()
            && let Some(pos) = ctx.pointer_interact_pos()
        {
            let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("drag"));
            let painter = ctx.layer_painter(layer);
            let text = painter.layout_no_wrap(row.label.clone(), theme::regular(13.0), p.text);
            let at = pos + vec2(14.0, 10.0);
            painter.rect_filled(
                Rect::from_min_size(at, text.size()).expand2(vec2(8.0, 5.0)),
                6.0,
                p.chrome,
            );
            painter.galley(at, text, p.text);
        }
    }

    // ---- editor and preview ----

    fn main_area(&mut self, ui: &mut Ui, p: Palette) {
        let whole = ui.max_rect();
        self.settings_banner(ui, p);
        self.pending_banner(ui, p);
        if !self.docs.is_empty() || self.home.is_some() {
            self.tab_strip(ui, p);
            // What follows touches the strip.
            ui.add_space(-ui.spacing().item_spacing.y);
        }
        if self.doc().is_some() {
            self.banners(ui, p);
            if self.find.open {
                self.find_bar(ui, p);
                // The divider below touches the bar.
                ui.add_space(-ui.spacing().item_spacing.y);
            }
        }
        // A tab that was just opened fades in.
        let time = ui.style().animation_time;
        let age = self.opened.elapsed().as_secs_f32();
        if age < time {
            ui.set_opacity(0.25 + 0.75 * ease_out(age / time));
            ui.ctx().request_repaint();
        }
        if self.doc().is_none() {
            return self.home_page(ui, p);
        }
        let target = match (self.is_md(), self.view()) {
            (false, _) | (_, ViewMode::Editor) => 2.0,
            (_, ViewMode::Split) => 1.0,
            (_, ViewMode::Preview) => 0.0,
        };
        let ctx = ui.ctx().clone();
        let view = Id::unique(("view-share", self.doc().map(|d| d.id)));
        let view = ctx.animate_value_with_time(view, target, time);
        // Not the available width, which grows when a bar above does not fit.
        let top = ui.cursor().top().min(whole.bottom());
        let area = Rect::from_min_max(pos2(whole.left(), top), whole.max);
        let mut split = layout::split(self.settings.split, area.width());
        // While the view changes there is nothing to take hold of.
        let live = target == 1.0 && view == 1.0;
        if live
            && let Some(pull) = self.pull(&ctx, split_edge(), area.left() + area.width() * split)
        {
            let wanted = match pull {
                Pull::To(x) => (x - area.left()) / area.width().max(1.0),
                Pull::Reset => layout::HALF,
            };
            split = layout::split(wanted, area.width());
            self.settings.split = split;
            self.unstored = true;
        }
        let share = layout::editor_share(split, view);
        let middle = (area.left() + area.width() * share).round();
        if share > 0.02 {
            let rect = Rect::from_min_max(area.min, pos2(middle, area.bottom()));
            let mut child = ui.new_child(UiBuilder::new().id_salt("editor-side").max_rect(rect));
            child.set_clip_rect(rect.intersect(ui.clip_rect()));
            self.editor(&mut child, p);
        }
        if share < 0.98 {
            let rect = Rect::from_min_max(pos2(middle, area.top()), area.max);
            let mut child = ui.new_child(UiBuilder::new().id_salt("preview-side").max_rect(rect));
            child.set_clip_rect(rect.intersect(ui.clip_rect()));
            self.preview(&mut child, p);
            if share > 0.02 {
                let edge = (split_edge(), "Border between text and preview");
                divider(ui, p, edge, middle, area, live);
            }
        }
    }

    /// One tab per open note, and perhaps one without, above the editor.
    fn tab_strip(&mut self, ui: &mut Ui, p: Palette) {
        const HEIGHT: f32 = 36.0;
        let mut open = None;
        let mut close = None;
        let mut add = false;
        let reveal = std::mem::take(&mut self.scroll_tab);
        let bar = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), HEIGHT));
        ui.painter().rect_filled(bar, 0.0, p.side);
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, p.line));
        ScrollArea::horizontal()
            .id_salt("tabs")
            .auto_shrink([false, true])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for which in self.tabs() {
                        let (face, active) = match which {
                            Some(i) => (self.face(&self.docs[i], p), i == self.active),
                            None => (home_face(), self.on_home()),
                        };
                        let r = tab(ui, p, &face, active);
                        if reveal && active {
                            r.0.scroll_to_me(None);
                        }
                        if r.1 || r.0.middle_clicked() {
                            close = Some(which);
                        } else if r.0.clicked() {
                            open = Some(which);
                        }
                    }
                    ui.add_space(3.0);
                    let plus = icon_button(ui, p, Icon::Plus, false, "New tab (Ctrl+T)");
                    if plus.clicked() {
                        add = true;
                    }
                });
            });
        match (close, open) {
            (Some(Some(i)), _) => self.close(i),
            (Some(None), _) => self.close_home(),
            (_, Some(Some(i))) => self.activate(i),
            (_, Some(None)) if !self.on_home() => self.show_home(),
            _ if add => self.new_tab(),
            _ => {}
        }
    }

    fn face(&self, doc: &Doc, p: Palette) -> Face {
        let name = doc.name();
        // Notes with the same name also show their folder.
        let twin = self.docs.iter().any(|d| d.id != doc.id && d.name() == name);
        let dir = doc.path.parent().map(|d| d.display().to_string());
        let dir = dir.filter(|d| twin && !d.is_empty());
        let label = match &dir {
            Some(dir) => format!("Tab: {dir}/{name}"),
            None => format!("Tab: {name}"),
        };
        let root = if twin { "top folder" } else { "" };
        Face {
            id: Id::unique(("tab", doc.id)),
            folder: dir.unwrap_or_else(|| root.to_owned()),
            label,
            tip: doc.path.display().to_string(),
            dot: if doc.conflict.is_some() || doc.failed.is_some() {
                Some(p.danger)
            } else {
                doc.dirty.then_some(p.star)
            },
            name,
        }
    }

    /// Asks where input method text goes that could belong to two notes.
    fn settings_banner(&mut self, ui: &mut Ui, p: Palette) {
        let Some(why) = self.unreadable.as_ref().filter(|_| self.warn) else {
            return;
        };
        let frame = Frame::new()
            .fill(p.code)
            .inner_margin(Margin::symmetric(16, 10));
        let done = frame.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    "The settings file cannot be read and was left as it is. \
                     Until that changes, new settings are not saved. \
                     Notes are saved as usual. Repair the file or move it away, \
                     then open the app again:",
                );
                let path = self.dirs.settings.to_string_lossy();
                ui.label(RichText::new(path).font(theme::mono(13.0)))
                    .on_hover_text(why);
                primary(ui, p, "OK").clicked()
            })
            .inner
        });
        self.warn = !done.inner;
    }

    fn pending_banner(&mut self, ui: &mut Ui, p: Palette) {
        let Some(pending) = self.pending.first() else {
            return;
        };
        let origin = self.place_name(pending, Place::Origin);
        let here = self.place_name(pending, Place::Here);
        let text = pending.text.clone();
        let (waiting, alike) = (self.pending.len(), self.alike_pending());
        let same = Id::unique("pending-same");
        let mut all = ui.data(|d| d.get_temp(same).unwrap_or(false));
        let mut chosen = None;
        let mut copy = false;
        Frame::new()
            .fill(p.code)
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "“{text}” arrived after you switched notes. Where should it go?"
                    ));
                    if let Some(name) = &origin
                        && ui
                            .button(format!("In “{name}”, where it started"))
                            .clicked()
                    {
                        chosen = Some(Place::Origin);
                    }
                    if let Some(name) = &here
                        && !Self::same_note(pending)
                        && ui.button(format!("In “{name}”")).clicked()
                    {
                        chosen = Some(Place::Here);
                    }
                    if ui
                        .button("Copy")
                        .on_hover_text("To the clipboard, to paste where you like")
                        .clicked()
                    {
                        copy = true;
                        chosen = Some(Place::Nowhere);
                    }
                    if ui.button("Do not write it").clicked() {
                        chosen = Some(Place::Nowhere);
                    }
                    if alike > 1 {
                        let more = if alike == waiting {
                            format!("Same for all ({waiting})")
                        } else {
                            format!("Same for the first {alike} of {waiting}")
                        };
                        ui.checkbox(&mut all, more);
                    }
                });
            });
        // The answer for one group must not silently carry over to the next.
        ui.data_mut(|d| d.insert_temp(same, all && alike > 1 && chosen.is_none()));
        if copy {
            let count = if all { alike } else { 1 };
            let texts = self.pending.iter().take(count).map(|p| p.text.as_str());
            ui.ctx().copy_text(texts.collect());
        }
        if let Some(place) = chosen {
            self.settle_pending(ui.ctx(), place, all && alike > 1);
            self.focus_editor = true;
        }
    }

    /// A save that failed: say why and offer a way to take the text elsewhere.
    fn failed_banner(&mut self, ui: &mut Ui, p: Palette, why: &str) {
        Frame::new()
            .fill(p.code)
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Not saved. {why}"));
                    if ui
                        .button("Copy the whole text")
                        .on_hover_text("To the clipboard, to paste in another program")
                        .clicked()
                        && let Some(doc) = self.doc()
                    {
                        ui.ctx().copy_text(doc.text.clone());
                        self.focus_editor = true;
                    }
                });
            });
    }

    fn banners(&mut self, ui: &mut Ui, p: Palette) {
        let Some(doc) = self.docs.get(self.active) else {
            return;
        };
        let (conflict, recovery) = (doc.conflict, doc.recovery.is_some());
        if let Some(why) = doc.failed.clone().filter(|_| conflict.is_none()) {
            self.failed_banner(ui, p, &why);
        }
        if conflict.is_none() && !recovery {
            return;
        }
        let mut act: Option<fn(&mut Self)> = None;
        Frame::new().fill(p.code).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| match conflict {
                Some(Conflict::Changed) => {
                    ui.label("The file was also changed by another program. Your changes are not lost.");
                    if primary(ui, p, "Keep both").on_hover_text("Your text is saved to a new file").clicked() {
                        act = Some(Self::save_copy);
                    }
                    if ui.button("Load the file").on_hover_text("Ctrl+Z brings your text back").clicked() {
                        act = Some(Self::take_disk);
                    }
                    if ui.button("Overwrite with mine").clicked() {
                        act = Some(Self::overwrite_disk);
                    }
                }
                Some(Conflict::Missing) => {
                    ui.label("The file is no longer in its place. The text is still here.");
                    if primary(ui, p, "Save it again").clicked() {
                        act = Some(Self::restore_missing);
                    }
                    if ui.button("Close").clicked() {
                        act = Some(Self::close_missing);
                    }
                }
                None => {
                    ui.label("Text was found that had not been saved in time.");
                    if primary(ui, p, "Restore").on_hover_text("Ctrl+Z brings the present text back").clicked() {
                        act = Some(|a| a.use_recovery(true));
                    }
                    if ui.button("Discard").clicked() {
                        act = Some(|a| a.use_recovery(false));
                    }
                }
            });
        });
        if let Some(act) = act {
            act(self);
            self.focus_editor = true;
        }
    }

    fn find_bar(&mut self, ui: &mut Ui, p: Palette) {
        let ctx = ui.ctx().clone();
        Frame::new()
            .fill(p.side)
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    let id = Id::unique("find");
                    // Taken before the field sees it, so that focus stays put.
                    let focused = ctx.memory(|m| m.has_focus(id));
                    let back =
                        focused && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter));
                    let next =
                        focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                    let field = ui.add(
                        TextEdit::singleline(&mut self.find.query)
                            .id(id)
                            .hint_text("Find in note")
                            .margin(Margin::symmetric(10, 5))
                            // Leaves room for the buttons and the count.
                            .desired_width((ui.available_width() - 210.0).clamp(60.0, 260.0)),
                    );
                    if std::mem::take(&mut self.find.focus) {
                        field.request_focus();
                        select_all(&ctx, id, self.find.query.chars().count());
                    }
                    if field.changed() {
                        self.update_hits();
                        let from = self.selection().start;
                        let first = self
                            .find
                            .hits
                            .iter()
                            .position(|h| h.start >= from)
                            .unwrap_or(0);
                        self.show_hit(&ctx, first);
                    }
                    let up =
                        icon_button(ui, p, Icon::Up, false, "Previous (Shift+Enter)").clicked();
                    let down = icon_button(ui, p, Icon::Down, false, "Next (Enter)").clicked();
                    if back || up {
                        self.find_step(&ctx, false);
                    } else if next || down {
                        self.find_step(&ctx, true);
                    }
                    let count = match (self.find.query.is_empty(), self.find.hits.len()) {
                        (true, _) => String::new(),
                        (_, 0) => "Not found".to_owned(),
                        (_, n) => format!("{} of {n}", self.find.current + 1),
                    };
                    ui.label(RichText::new(count).color(p.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, p, Icon::Close, false, "Close (Esc)").clicked() {
                            self.close_find();
                        }
                    });
                });
            });
    }

    fn editor(&mut self, ui: &mut Ui, p: Palette) {
        let ctx = ui.ctx().clone();
        let Some(doc) = self.docs.get_mut(self.active) else {
            return;
        };
        let (id, md) = (doc.editor_id(), doc.is_markdown());
        let cache = &mut self.highlight;
        let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, width: f32| {
            let text = text.as_str();
            let fresh = cache
                .as_ref()
                .is_some_and(|c| (c.1, c.2) == (md, p.accent) && c.0 == text);
            if !fresh {
                *cache = Some((text.to_owned(), md, p.accent, highlight::job(text, md, p)));
            }
            let mut job = cache.as_ref().map(|c| c.3.clone()).unwrap_or_default();
            job.wrap.max_width = width;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let reveal = self.reveal.take();
        let mut changed = false;
        let mut selected = None;
        let hits = &self.find;
        let caret = &mut self.caret;
        // Unfinished input method text has its own marks, drawn by egui.
        let composing = self.composing;
        let smooth = self.settings.animations;
        let output = ScrollArea::vertical()
            .id_salt(id)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let height = ui.available_height();
                let ink = ui.visuals().text_cursor.stroke;
                // egui writes selected text in this colour.
                ui.visuals_mut().selection.stroke.color = p.text;
                if !composing {
                    ui.visuals_mut().text_cursor.stroke.color = Color32::TRANSPARENT;
                }
                let out = TextEdit::multiline(&mut doc.text)
                    .id(id)
                    .frame(Frame::new().inner_margin(Margin {
                        left: 28,
                        right: 24,
                        top: 20,
                        bottom: 60,
                    }))
                    .desired_width(f32::INFINITY)
                    .min_size(vec2(0.0, height))
                    .lock_focus(true)
                    .layouter(&mut layouter)
                    .show(ui);
                changed = out.response.changed();
                // For screen readers. The text and the cursor are there already.
                ui.ctx()
                    .accesskit_node_builder(out.response.id, |node| node.set_label(doc.name()));
                let lit = ui.memory(|m| m.has_focus(id)) && ui.input(|i| i.focused);
                match out.state.cursor.range(&out.galley) {
                    Some(range) if lit && !composing => {
                        draw_caret(ui, caret, &out, range, doc.id, ink, smooth);
                    }
                    _ => caret.reset(),
                }
                let clip = ui.clip_rect();
                for (i, hit) in hits.hits.iter().enumerate().take(2000) {
                    let a = out.galley.pos_from_cursor(CCursor::new(hit.start));
                    let a = a.translate(out.galley_pos.to_vec2());
                    if a.bottom() < clip.top() || a.top() > clip.bottom() {
                        continue;
                    }
                    let b = out.galley.pos_from_cursor(CCursor::new(hit.end));
                    let b = b.translate(out.galley_pos.to_vec2());
                    let right = if (b.top() - a.top()).abs() < 1.0 {
                        b.left()
                    } else {
                        out.text_clip_rect.right()
                    };
                    let mark = Rect::from_min_max(a.left_top(), pos2(right, a.bottom()));
                    let strength = if i == hits.current { 0.45 } else { 0.2 };
                    ui.painter()
                        .rect_filled(mark, 3.0, p.star.gamma_multiply(strength));
                }
                if let Some(at) = reveal {
                    let spot = out.galley.pos_from_cursor(CCursor::new(at));
                    let spot = spot.translate(out.galley_pos.to_vec2());
                    ui.scroll_to_rect(spot.expand2(vec2(0.0, 40.0)), None);
                }
                if let Some(range) = out.cursor_range {
                    let r = range.as_sorted_char_range();
                    selected = Some(r.start.0..r.end.0);
                    let at = range.primary.index.0;
                    let mut line = 1;
                    let mut col = 1;
                    for c in doc.text.chars().take(at) {
                        if c == '\n' {
                            line += 1;
                            col = 1;
                        } else {
                            col += 1;
                        }
                    }
                    doc.cursor = (line, col);
                }
                out.response.response.clone()
            });
        if changed {
            doc.changed();
        }
        let refocus = std::mem::take(&mut self.focus_editor) && self.dialog.is_none();
        if let (Some(sel), true) = (selected, output.inner.has_focus()) {
            doc.sel = sel;
        }
        // Only a focused editor has shown the change to its undo history, which
        // is also what drops the redo steps.
        if output.inner.has_focus()
            && std::mem::take(&mut doc.seal_undo)
            && let Some(mut state) = TextEditState::load(&ctx, id)
            && let Some(range) = state.cursor.char_range()
        {
            let mut undoer = state.undoer();
            undoer.add_undo(&(range, doc.text.clone()));
            state.set_undoer(undoer);
            state.store(&ctx, id);
        }
        let room = (output.content_size.y - output.inner_rect.height()).max(1.0);
        let at = (output.state.clamped_offset().y / room).clamp(0.0, 1.0);
        if (at - doc.editor_scroll).abs() > 0.0005 {
            doc.editor_scroll = at;
            doc.sync_preview = Some(at);
        }
        if refocus && !output.inner.has_focus() {
            output.inner.request_focus();
            // Claiming the input method now keeps egui from collapsing the
            // selection on the first focused frame.
            let sel = self.selection();
            self.select(&ctx, sel);
        }
        if changed {
            self.update_hits();
        }
    }

    fn preview(&mut self, ui: &mut Ui, p: Palette) {
        let Some(doc) = self.docs.get_mut(self.active) else {
            return;
        };
        let id = Id::unique(("preview-size", doc.id));
        let note = doc.rel().to_owned();
        let last: Option<(f32, f32)> = ui.data(|d| d.get_temp(id));
        let sync = doc.sync_preview.take();
        let width = ui.available_width();
        if last.is_none_or(|(w, _)| (w - width).abs() > 0.5) {
            doc.heights.clear();
        }
        let mut area = ScrollArea::vertical()
            .id_salt(("preview", doc.id))
            .auto_shrink([false, false]);
        if let (Some(at), Some((_, room))) = (sync, last) {
            area = area.vertical_scroll_offset(at * room);
        }
        let mut clicked = None;
        let out = area.show(ui, |ui| {
            // The whole pane, with less margin where there is little room.
            let side = (width * 0.08).clamp(8.0, 28.0);
            let column = (width - 2.0 * side).max(1.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_width(column);
                    ui.add_space(22.0);
                    let mut view = View {
                        ws: &doc.ws,
                        note: &note,
                        images: &mut self.images,
                        palette: p,
                        clicked: None,
                        heights: &mut doc.heights,
                    };
                    view.show(ui, &doc.blocks);
                    clicked = view.clicked;
                    ui.add_space(60.0);
                });
            });
        });
        let room = (out.content_size.y - out.inner_rect.height()).max(0.0);
        ui.data_mut(|d| d.insert_temp(id, (width, room)));
        if let Some(dest) = clicked {
            self.follow(&ui.ctx().clone(), &dest);
        }
    }

    // ---- dialogs and messages ----

    fn dialogs(&mut self, ctx: &egui::Context, p: Palette) {
        let id = Id::unique("dialog");
        let shown = self.dialog.is_some();
        // Restart the fade for the next dialog.
        let t = ctx.animate_bool_with_easing(id, shown, ease_out);
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let mut submitted = false;
        let mut discard = false;
        let mut destination = None;
        let field_id = Id::unique("dialog-name");
        // Lighter where the result shows behind the dialog.
        let shade = if matches!(dialog, Dialog::Settings { .. }) {
            40.0
        } else {
            110.0
        };
        let backdrop = Color32::from_black_alpha((shade * t) as u8);
        let modal = egui::Modal::new(id)
.frame(Frame::window(&ctx.global_style()).inner_margin(20)).backdrop_color(backdrop).show(ctx, |ui| {
            ui.set_opacity(0.3 + 0.7 * t);
            let wide = matches!(dialog, Dialog::Shortcuts | Dialog::Update);
            ui.set_width(if wide { 470.0 } else { 380.0 });
            ui.spacing_mut().item_spacing.y = 10.0;
            let title = match &dialog {
                Dialog::NewNote { .. } => "New note".to_owned(),
                Dialog::NewFolder { .. } => "New folder".to_owned(),
                Dialog::Rename { path, .. } => format!("Rename “{}”", name_of(path)),
                Dialog::Move { path } => format!("Move “{}”", name_of(path)),
                Dialog::Trash { path } => format!("Move “{}” to the trash?", name_of(path)),
                Dialog::Close { path } => format!("Save “{}”?", name_of(path)),
                Dialog::Quit => "Some text is not saved".to_owned(),
                Dialog::Shortcuts => "Keyboard shortcuts".to_owned(),
                Dialog::Update => "Updates".to_owned(),
                Dialog::Settings { .. } => "Settings".to_owned(),
            };
            ui.label(RichText::new(title).font(egui::FontId::new(17.0, theme::bold())));
            match &mut dialog {
                Dialog::NewNote { dir, name, .. } | Dialog::NewFolder { dir, name } => {
                    let place = if dir.as_os_str().is_empty() {
                        "In the top folder".to_owned()
                    } else {
                        format!("In “{}”", dir.display())
                    };
                    ui.label(RichText::new(place).small().color(p.muted));
                    submitted = self.name_field(ui, field_id, name);
                }
                Dialog::Rename { name, .. } => submitted = self.name_field(ui, field_id, name),
                Dialog::Move { path } => {
                    ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let mut folders = vec![PathBuf::new()];
                        collect_folders(&self.tree, path, &mut folders);
                        for dir in folders {
                            let here = path.parent() == Some(&dir);
                            let label = if dir.as_os_str().is_empty() {
                                "Top folder".to_owned()
                            } else {
                                dir.display().to_string()
                            };
                            let button = egui::Button::new(label).frame(false).min_size(vec2(ui.available_width(), ROW));
                            if ui.add_enabled(!here, button).clicked() {
                                destination = Some(dir);
                            }
                        }
                    });
                }
                Dialog::Trash { path } => {
                    let folder = find_node(&self.tree, path).is_some_and(Node::is_dir);
                    ui.label(if folder {
                        "The whole folder is moved, with all files in it. You can restore it from the system trash."
                    } else {
                        "You can restore it from the system trash."
                    });
                }
                Dialog::Close { path } => {
                    ui.label(format!("The latest changes to {} are not in the file yet.", path.display()));
                }
                Dialog::Quit => {
                    ui.label("If you close now, your text is kept aside and offered when you open the note again.");
                }
                Dialog::Shortcuts => shortcuts_table(ui, p),
                Dialog::Update => {
                    let height = (ctx.content_rect().height() - 170.0).max(80.0);
                    ScrollArea::vertical().max_height(height).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        self.update_page(ui, p);
                    });
                }
                Dialog::Settings { hex } => self.settings_page(ui, p, hex),
            }
            if let Dialog::NewNote { markdown, .. } = &mut dialog {
                ui.radio_value(markdown, true, "With formatting (.md)");
                ui.radio_value(markdown, false, "Plain text (.txt)");
            }
            if let Some(error) = &self.dialog_error {
                ui.label(RichText::new(error).color(p.danger));
            }
            ui.add_space(4.0);
            // One row high, or the dialog could grow but never shrink again.
            let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                let (yes, no) = match &dialog {
                    Dialog::NewNote { .. } | Dialog::NewFolder { .. } => (Some("Create"), "Cancel"),
                    Dialog::Rename { .. } => (Some("Rename"), "Cancel"),
                    Dialog::Move { .. } => (None, "Cancel"),
                    Dialog::Trash { .. } => (Some("Move to trash"), "Cancel"),
                    Dialog::Close { .. } => (Some("Save"), "Cancel"),
                    Dialog::Quit => (Some("Close the app"), "Go back"),
                    Dialog::Shortcuts | Dialog::Settings { .. } | Dialog::Update => (None, "Close"),
                };
                let closing = matches!(dialog, Dialog::Close { .. });
                if let Some(yes) = yes {
                    let yes = primary(ui, p, yes);
                    // Saving is the safe choice here, so Enter saves.
                    if closing && std::mem::take(&mut self.dialog_focus) {
                        yes.request_focus();
                    }
                    confirm |= yes.clicked();
                }
                if closing {
                    discard = ui.button("Do not save").clicked();
                }
                let no = ui.button(no);
                let has_field = matches!(dialog, Dialog::NewNote { .. } | Dialog::NewFolder { .. } | Dialog::Rename { .. });
                if !has_field && std::mem::take(&mut self.dialog_focus) {
                    // The safe choice has the focus.
                    no.request_focus();
                }
                cancel |= no.clicked();
            });
            submitted
        });
        confirm |= modal.inner;
        cancel |= modal.should_close();
        // The app menu can open a dialog in the same frame; keep the newer one.
        if self.dialog.is_none() {
            self.dialog = Some(dialog);
        }
        if cancel {
            self.cancel_dialog();
        } else if discard {
            if let Some(Dialog::Close { path }) = self.dialog.take() {
                self.discard(&path);
            }
        } else if let Some(dir) = destination {
            if let Some(Dialog::Move { path }) = self.dialog.take() {
                self.move_to(&path, &dir);
            }
        } else if confirm {
            self.confirm(ctx);
        }
    }

    /// Returns whether Enter was pressed in the field.
    fn ask_settings(&mut self) {
        self.ask(Dialog::Settings { hex: String::new() });
    }

    /// New versions, only from this computer and only when asked.
    fn update_page(&mut self, ui: &mut Ui, p: Palette) {
        let ctx = ui.ctx().clone();
        let small = |text: String| RichText::new(text).small().color(p.muted);
        let commit = update::commit();
        let commit = commit.get(..12).unwrap_or(commit);
        ui.label(format!("This is version {}.", Version::current()));
        if !commit.is_empty() {
            ui.label(small(format!("Commit {commit}")));
        }
        let file = match &self.updates.installed {
            Ok(installed) => installed.path.clone(),
            Err(why) => {
                ui.label(RichText::new(why).color(p.muted));
                return;
            }
        };
        ui.label(small(file.display().to_string()));
        let busy = matches!(self.updates.news, News::Busy(_));
        let done = matches!(self.updates.news, News::Done { .. });
        let local_offer = matches!(&self.updates.news, News::Back(_))
            || matches!(&self.updates.news, News::Found(r) if r.download.is_none());
        if !done && !local_offer {
            ui.separator();
            ui.add_enabled_ui(!busy, |ui| {
                if ui
                    .checkbox(
                        &mut self.settings.check_github,
                        "Check GitHub at startup and daily • download new versions",
                    )
                    .changed()
                {
                    self.schedule_github();
                    self.store_settings();
                }
                ui.add_enabled_ui(self.settings.check_github, |ui| {
                    if ui
                        .checkbox(
                            &mut self.settings.auto_install,
                            "Install signed updates automatically on background checks",
                        )
                        .changed()
                    {
                        self.schedule_github();
                        self.store_settings();
                    }
                });
                if ui.button("Check GitHub now").clicked() {
                    self.check_github(&ctx, false);
                }
            });
        }
        if !done && !matches!(&self.updates.news, News::Found(r) if r.download.is_some()) {
            ui.separator();
            ui.label(small("Manual updates from a local folder".into()));
            let folder = self.settings.releases.clone();
            ui.label(match &folder {
                Some(folder) => folder.display().to_string(),
                None => "No folder is set.".to_owned(),
            });
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if folder.is_some() && primary(ui, p, "Check now").clicked() {
                        self.check_updates(&ctx);
                    }
                    if ui.button("Set folder…").clicked() {
                        self.pick(&ctx, Pick::Releases);
                    }
                    if ui.button("Choose an AppImage…").clicked() {
                        self.pick(&ctx, Pick::Package);
                    }
                });
            });
            ui.separator();
        }
        match self.updates.news.clone() {
            News::Unknown => {
                ui.label(small(
                    "Local updates always ask before installation.".into(),
                ));
            }
            News::Busy(what) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(what);
                });
            }
            News::Newest => {
                ui.label("No newer version was found.");
            }
            News::Failed(why) => {
                ui.label(RichText::new(why).color(p.danger));
            }
            News::Found(release) => {
                ui.label(format!("Version {} is available.", release.version));
                let yes = format!("Install {}", release.version);
                let signed = release.download.is_some();
                self.offer(ui, p, release, &file, &yes);
                if signed && ui.button("Dismiss download").clicked() {
                    self.updates.news = News::Unknown;
                }
            }
            News::Back(release) => {
                ui.label(format!("Go back to version {}?", release.version));
                let yes = format!("Go back to {}", release.version);
                self.offer(ui, p, release, &file, &yes);
            }
            News::Done { version, backup } => {
                ui.label(format!(
                    "Version {version} is installed. It is used from the next start."
                ));
                ui.label(small(format!(
                    "Version {} is kept in {}",
                    Version::current(),
                    backup.display()
                )));
                if primary(ui, p, "Restart now").clicked() {
                    self.restart(&ctx);
                }
            }
        }
        if busy || done || matches!(self.updates.news, News::Back(_)) {
            return;
        }
        self.look_for_kept(&ctx);
        let Some(kept) = self.updates.kept.clone() else {
            ui.label(small("Looking at the older versions…".into()));
            return;
        };
        if let Some(warning) = kept.warning() {
            ui.label(small(warning));
        }
        if let Some(old) = kept.good
            && ui.button(format!("Go back to {}…", old.version)).clicked()
        {
            self.updates.news = News::Back(old);
        }
    }

    /// Everything the user needs to agree to one release, and the button.
    fn offer(&mut self, ui: &mut Ui, p: Palette, release: Release, file: &Path, yes: &str) {
        let small = |text: String| RichText::new(text).small().color(p.muted);
        let mb = release.size as f64 / 1e6;
        if release.download.is_some() {
            ui.label(small(format!(
                "GitHub Releases • Verified Ed25519 signature • {mb:.1} MB"
            )));
        } else {
            ui.label(small(format!("{} ({mb:.1} MB)", release.package.display())));
        }
        ui.label(small(format!("SHA-256 {}", release.sha256)));
        if !release.commit.is_empty() {
            ui.label(small(format!("Commit {}", release.commit)));
        }
        ui.label(format!(
            "It replaces {}. The present version is kept beside it. \
             Notes and settings are not touched.",
            file.display()
        ));
        if release.download.is_none() {
            ui.label(small(update::TRUST.to_owned()));
        }
        if primary(ui, p, yes).clicked() {
            self.install(ui.ctx(), release);
        }
    }

    pub fn set_accent(&mut self, ctx: &egui::Context, accent: Option<[u8; 3]>) {
        if self.settings.accent != accent {
            self.settings.accent = accent;
            self.apply_look(ctx);
            ctx.request_repaint();
            // Stored when the pointer is let go.
            self.unstored = true;
        }
    }

    /// Every change shows at once in the whole window.
    fn settings_page(&mut self, ui: &mut Ui, p: Palette, hex: &mut String) {
        let ctx = ui.ctx().clone();
        let dark = ui.visuals().dark_mode;
        let title = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).small().color(p.muted));
        };
        title(ui, "Appearance");
        let before = (self.settings.theme, self.settings.animations);
        ui.horizontal(|ui| {
            for (choice, label) in THEMES {
                ui.radio_value(&mut self.settings.theme, choice, label);
            }
        });
        ui.add_space(4.0);
        title(ui, "Color");
        let now = self.settings.accent;
        let mut chosen = now;
        ui.horizontal(|ui| {
            for (name, rgb) in ACCENTS {
                let color = Look::new(rgb).palette(dark).fill;
                if swatch(ui, p, name, color, now == rgb).clicked() {
                    chosen = rgb;
                }
            }
        });
        let shown = now.unwrap_or([
            theme::DARK.fill.r(),
            theme::DARK.fill.g(),
            theme::DARK.fill.b(),
        ]);
        ui.horizontal(|ui| {
            ui.label("Custom:");
            if let Some(rgb) = hue_bar(ui, shown) {
                chosen = Some(rgb);
            }
            let id = Id::unique("accent-hex");
            if !ctx.memory(|m| m.has_focus(id)) {
                *hex = to_hex(shown);
            }
            let field = ui.add(
                TextEdit::singleline(hex)
                    .id(id)
                    .font(theme::mono(13.0))
                    .margin(Margin::symmetric(8, 5))
                    .desired_width(f32::INFINITY),
            );
            field.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Color code")
            });
            if field.changed()
                && let Some(rgb) = from_hex(hex)
            {
                chosen = Some(rgb);
            }
        });
        if ctx.memory(|m| m.has_focus(Id::unique("accent-hex"))) && from_hex(hex).is_none() {
            ui.label(
                RichText::new("Six digits, such as #5f9de8.")
                    .small()
                    .color(p.muted),
            );
        }
        sample(ui, p);
        ui.add_enabled_ui(now.is_some(), |ui| {
            if ui.button("Reset to honey").clicked() {
                chosen = None;
            }
        });
        ui.checkbox(&mut self.settings.animations, "Animations");
        if before != (self.settings.theme, self.settings.animations) {
            self.apply_look(&ctx);
            self.store_settings();
        }
        self.set_accent(&ctx, chosen);
    }

    fn name_field(&mut self, ui: &mut Ui, id: Id, name: &mut String) -> bool {
        let field = ui.add(
            TextEdit::singleline(name)
                .id(id)
                .margin(Margin::symmetric(10, 8))
                .desired_width(f32::INFINITY),
        );
        if field.changed() {
            self.dialog_error = None;
        }
        if std::mem::take(&mut self.dialog_focus) {
            field.request_focus();
            // Leave the extension out of the selection.
            let stem = Path::new(name.as_str())
                .file_stem()
                .map(|s| s.to_string_lossy().chars().count());
            let chars = if crate::store::is_note(Path::new(name.as_str())) {
                stem.unwrap_or(0)
            } else {
                name.chars().count()
            };
            select_all(ui.ctx(), id, chars);
        }
        field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    }

    fn toasts(&mut self, ctx: &egui::Context, p: Palette) {
        let Some((text, since)) = &self.toast else {
            return;
        };
        let age = since.elapsed().as_secs_f32();
        if age > TOAST_SECONDS {
            self.toast = None;
            return;
        }
        let fade = if self.settings.animations {
            0.18
        } else {
            0.001
        };
        let t = ease_out((age / fade).min(1.0)) * ((TOAST_SECONDS - age) / fade).min(1.0);
        egui::Area::new(Id::unique("toast"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -44.0 + 10.0 * (1.0 - t)))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_opacity(t);
                Frame::new()
                    .fill(p.chrome)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.set_max_width(520.0);
                        ui.label(RichText::new(text).color(p.text));
                    });
            });
        let moving = age < fade || age > TOAST_SECONDS - fade;
        let wait = if moving {
            0.0
        } else {
            TOAST_SECONDS - fade - age
        };
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(wait.max(0.0)));
    }
}

/// Draw the caret of the focused editor where egui would, except that it
/// glides while typing.
fn draw_caret(
    ui: &Ui,
    caret: &mut Caret,
    out: &egui::text_edit::TextEditOutput,
    range: CCursorRange,
    doc: u64,
    ink: Stroke,
    smooth: bool,
) {
    let row = ui.text_style_height(&egui::TextStyle::Body);
    let rect = cursor_rect(&out.galley, &range.primary, row);
    let target = Target {
        doc,
        at: rect.center_top(),
        sel: (range.primary.index.0, range.secondary.index.0),
        origin: out.galley_pos,
        area: ui.clip_rect(),
    };
    let time = ui.input(|i| i.time);
    // Text from an input method counts as placed, not as typed. Some systems
    // also send empty events along with ordinary keys; those do not count.
    let from_ime = |e: &egui::Event| match e {
        egui::Event::Ime(ImeEvent::Commit(text) | ImeEvent::Preedit { text, .. }) => {
            !text.is_empty()
        }
        _ => false,
    };
    let ime = ui.input(|i| i.events.iter().any(from_ime));
    let x = caret.step(target, out.response.changed() && !ime, time, smooth);
    let look = &ui.visuals().text_cursor;
    let (visible, wait) = caret.blink(time, look.on_duration, look.off_duration);
    if visible || !look.blink {
        let line = Rect::from_x_y_ranges(x..=x, rect.y_range());
        let line = line.translate(out.galley_pos.to_vec2());
        ui.painter()
            .line_segment([line.center_top(), line.center_bottom()], ink);
    }
    if caret.gliding() {
        ui.ctx().request_repaint();
    } else if look.blink {
        ui.ctx().request_repaint_after_secs(wait);
    }
}

fn to_hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn from_hex(text: &str) -> Option<[u8; 3]> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(digits, 16).ok()?;
    let [_, r, g, b] = n.to_be_bytes();
    Some([r, g, b])
}

/// A round button that shows a colour.
fn swatch(ui: &mut Ui, p: Palette, name: &str, color: Color32, on: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
    let hot = ui.ctx().animate_bool(r.id, r.hovered());
    let painter = ui.painter();
    painter.circle_filled(rect.center(), 10.0 + hot, color);
    if on {
        painter.circle_stroke(rect.center(), 14.0, Stroke::new(2.0, p.text));
    }
    if r.has_focus() {
        theme::focus_ring(painter, rect, 6.0, p.accent);
    }
    r.on_hover_text(name)
}

/// All hues side by side. Returns the colour when the user moves the handle.
fn hue_bar(ui: &mut Ui, rgb: [u8; 3]) -> Option<[u8; 3]> {
    let now = Hsva::from_srgb(rgb);
    // Greys have no hue to change, so they get some colour first.
    let colour = |hue: f32| Hsva::new(hue / 360.0, now.s.max(0.45), now.v.max(0.55), 1.0);
    let mut hue = now.h * 360.0;
    let r = ui
        .scope(|ui| {
            let under = ui.painter().add(egui::Shape::Noop);
            ui.spacing_mut().slider_width = 190.0;
            ui.visuals_mut().widgets.inactive.bg_fill = Color32::TRANSPARENT;
            // Not to 360, which is 0 again.
            let slider = egui::Slider::new(&mut hue, 0.0..=359.0).show_value(false);
            let r = ui.add(slider);
            let bar = Rect::from_center_size(r.rect.center(), vec2(r.rect.width(), 10.0));
            let mut mesh = egui::Mesh::default();
            for i in 0..=36_u32 {
                let x = bar.left() + bar.width() * i as f32 / 36.0;
                let color = colour(i as f32 * 359.0 / 36.0).into();
                mesh.colored_vertex(pos2(x, bar.top()), color);
                mesh.colored_vertex(pos2(x, bar.bottom()), color);
                if i > 0 {
                    let n = i * 2;
                    mesh.add_triangle(n - 2, n - 1, n);
                    mesh.add_triangle(n - 1, n, n + 1);
                }
            }
            ui.painter().set(under, mesh);
            r
        })
        .inner;
    r.widget_info(|| egui::WidgetInfo::slider(true, f64::from(hue), "Hue"));
    r.changed().then(|| colour(hue).to_srgb())
}

/// What the colour does to a note, also when the window behind shows none.
fn sample(ui: &mut Ui, p: Palette) {
    Frame::new()
        .fill(p.page)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (square, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                ui.painter().rect_filled(square, 4.0, p.fill);
                theme::check(ui.painter(), square, p.on_fill);
                let bold = egui::FontId::new(15.0, theme::bold());
                ui.label(RichText::new("Heading").font(bold).color(p.accent));
                ui.label(RichText::new("link").underline().color(p.link));
                let marked = ui.visuals().selection.bg_fill;
                ui.label(RichText::new(" selected ").background_color(marked));
            });
        });
}

fn shortcuts_table(ui: &mut Ui, p: Palette) {
    egui::Grid::new("keys")
        .num_columns(2)
        .spacing(vec2(24.0, 7.0))
        .show(ui, |ui| {
            for (keys, what) in [
                ("Ctrl+N / Ctrl+Shift+N", "New note / new folder"),
                ("Ctrl+T", "New tab, with recent notes"),
                ("Ctrl+Shift+E", "Show / hide the sidebar"),
                ("Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous tab"),
                ("Ctrl+W", "Close the tab"),
                ("Ctrl+P", "Find a note by name"),
                ("Ctrl+S", "Save now (also happens by itself)"),
                ("Ctrl+Z / Ctrl+Shift+Z", "Undo / redo"),
                ("Ctrl+B, Ctrl+I, Ctrl+K", "Bold, italic, link"),
                ("Alt+↑ / Alt+↓", "Move lines"),
                ("Alt+Shift+↓", "Duplicate lines below"),
                ("Ctrl+F, F3, Shift+F3", "Find, next, previous"),
                ("Ctrl+Shift+V", "Preview"),
                ("Ctrl+\\", "Text and preview side by side"),
                ("F2 / Delete", "Rename / trash, in the file list"),
                ("Ctrl+O", "Open a file from anywhere"),
                ("Ctrl+Shift+O", "Open another folder"),
                ("Ctrl+,", "Settings: theme and color"),
            ] {
                ui.label(RichText::new(keys).font(theme::mono(13.0)).color(p.link));
                ui.label(what);
                ui.end_row();
            }
        });
}

/// Notes are listed without `.md`; other extensions stay visible.
pub fn display_name(path: &Path) -> String {
    let name = name_of(path);
    if is_markdown(path) {
        path.file_stem()
            .map_or(name, |s| s.to_string_lossy().into_owned())
    } else {
        name
    }
}

pub fn find_node<'a>(nodes: &'a [Node], path: &Path) -> Option<&'a Node> {
    nodes.iter().find_map(|n| {
        if n.path == path {
            Some(n)
        } else if path.starts_with(&n.path) {
            find_node(n.children.as_deref()?, path)
        } else {
            None
        }
    })
}

fn collect<'a>(nodes: &'a [Node], filter: &str, out: &mut Vec<&'a Path>) {
    for n in nodes {
        match &n.children {
            Some(children) => collect(children, filter, out),
            None if edit::matches_name(&n.name, filter) => out.push(&n.path),
            None => {}
        }
    }
}

/// Every folder that `moving` could go into.
fn collect_folders(nodes: &[Node], moving: &Path, out: &mut Vec<PathBuf>) {
    for n in nodes {
        if let Some(children) = &n.children
            && !n.path.starts_with(moving)
        {
            out.push(n.path.clone());
            collect_folders(children, moving, out);
        }
    }
}
