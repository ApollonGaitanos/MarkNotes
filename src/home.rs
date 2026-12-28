//! The page of a new tab: recent notes, open notes and ways to start.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, Color32, FontId, Frame, Id, Margin, Rect, Response, RichText, ScrollArea, Sense,
    Stroke, Ui, UiBuilder, pos2, vec2,
};

use crate::app::{NotesApp, Pick, name_of};
use crate::theme::{self, Icon, Palette, icon, mix};
use crate::ui::{display_name, find_node, primary};

/// How many recent notes are shown. A few more are remembered.
const SHOWN: usize = 8;
const ROW: f32 = 36.0;
const GAP: f32 = 20.0;

/// One note in a list.
struct Item {
    path: PathBuf,
    /// Unsaved text or a problem.
    dot: Option<Color32>,
}

impl NotesApp {
    /// Recently opened notes that still exist, latest first.
    pub fn recent_notes(&self) -> Vec<PathBuf> {
        let mut recent = self.places().recent;
        // A folder may have taken the name of a note since then.
        // Files outside it are looked for when they are opened.
        let is_note =
            |p: &PathBuf| p.is_absolute() || find_node(&self.tree, p).is_some_and(|n| !n.is_dir());
        recent.retain(|p| !self.scanned || is_note(p));
        recent.truncate(SHOWN);
        recent
    }

    pub fn home_page(&mut self, ui: &mut Ui, p: Palette) {
        let recent: Vec<Item> = self
            .recent_notes()
            .into_iter()
            .map(|path| Item { path, dot: None })
            .collect();
        let open: Vec<Item> = self
            .docs
            .iter()
            .map(|d| Item {
                path: d.path.clone(),
                dot: if d.conflict.is_some() || d.failed.is_some() {
                    Some(p.danger)
                } else {
                    d.dirty.then_some(p.star)
                },
            })
            .collect();
        let mut chosen = None;
        ScrollArea::vertical()
            .id_salt("home")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let full = ui.available_width();
                let width = (full - 48.0).max(160.0);
                let top = (ui.available_height() * 0.10).clamp(16.0, 72.0);
                ui.add_space(top);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(((full - width) / 2.0).max(0.0));
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        self.home_start(ui, p);
                        ui.add_space(26.0);
                        let columns = if width >= 560.0 { 2 } else { 1 };
                        let each = (width - GAP * (columns - 1) as f32) / columns as f32;
                        let none = if self.scanned && self.tree.is_empty() {
                            "This folder has no notes yet. Create the first one."
                        } else {
                            "Notes that you open will appear here."
                        };
                        let lists = [
                            ("Recent", "Recent", &recent, none),
                            ("Open notes", "Open", &open, "No note is open."),
                        ];
                        let start = ui.cursor().min;
                        let mut bottom = start.y;
                        for (i, (title, kind, items, empty)) in lists.into_iter().enumerate() {
                            let corner = if columns == 2 {
                                pos2(start.x + i as f32 * (each + GAP), start.y)
                            } else {
                                pos2(start.x, bottom + if i > 0 { GAP } else { 0.0 })
                            };
                            let area = Rect::from_min_size(corner, vec2(each, 0.0));
                            let mut ui =
                                ui.new_child(UiBuilder::new().id_salt(kind).max_rect(area));
                            let picked = list(&mut ui, p, title, kind, items, empty);
                            chosen = chosen.take().or(picked);
                            bottom = bottom.max(ui.min_rect().bottom());
                        }
                        ui.allocate_space(vec2(width, bottom - start.y + 32.0));
                    });
                });
            });
        if let Some(path) = chosen {
            self.open(&path);
        }
    }

    /// Name of the folder and the ways to begin.
    fn home_start(&mut self, ui: &mut Ui, p: Palette) {
        let root = self.ws.as_ref().map(|w| name_of(w.root()));
        ui.add(
            egui::Label::new(
                RichText::new(root.unwrap_or_else(|| "No folder is open".to_owned()))
                    .font(FontId::new(26.0, theme::bold())),
            )
            .truncate()
            .selectable(false),
        );
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let new = primary(ui, p, "New note").on_hover_text("Ctrl+N");
            if std::mem::take(&mut self.focus_home) && self.dialog.is_none() {
                new.request_focus();
            }
            if new.clicked() {
                self.ask_new_note(self.target_dir());
            }
            if ui
                .button("Find a note")
                .on_hover_text("Find by name (Ctrl+P)")
                .clicked()
            {
                self.find_note();
            }
            if ui.button("Open file…").on_hover_text("Ctrl+O").clicked() {
                self.pick(ui.ctx(), Pick::File);
            }
            let folder = ui.button("Open folder…").on_hover_text("Ctrl+Shift+O");
            if folder.clicked() {
                self.pick(ui.ctx(), Pick::Folder);
            }
        });
    }
}

/// A titled card of notes. Returns the note that was clicked.
fn list(
    ui: &mut Ui,
    p: Palette,
    title: &str,
    kind: &str,
    items: &[Item],
    empty: &str,
) -> Option<PathBuf> {
    let mut chosen = None;
    let title = RichText::new(title).font(FontId::new(13.0, theme::bold()));
    ui.add(egui::Label::new(title.color(p.muted)).selectable(false));
    ui.add_space(2.0);
    Frame::new()
        .fill(p.side)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(10.0)
        .inner_margin(Margin::same(5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.0;
            if items.is_empty() {
                Frame::new()
                    .inner_margin(Margin::symmetric(10, 9))
                    .show(ui, |ui| ui.label(RichText::new(empty).color(p.muted)));
            }
            for item in items {
                if row(ui, p, kind, item).clicked() {
                    chosen = Some(item.path.clone());
                }
            }
        });
    chosen
}

fn row(ui: &mut Ui, p: Palette, kind: &str, item: &Item) -> Response {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let r = ui.interact(rect, Id::unique((kind, &item.path)), Sense::click());
    let shown = item.path.display().to_string();
    r.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{kind}: {shown}"))
    });
    let hot = ui
        .ctx()
        .animate_bool(r.id.with("hot"), r.hovered() || r.has_focus());
    let painter = ui.painter();
    painter.rect_filled(rect, 6.0, mix(Color32::TRANSPARENT, p.hover, hot));
    if r.has_focus() {
        theme::focus_ring(painter, rect, 6.0, p.accent);
    }
    let y = rect.center().y;
    let tint = mix(p.muted, p.accent, hot);
    icon(painter, pos2(rect.left() + 18.0, y), Icon::Note, tint, 0.0);
    let x = rect.left() + 34.0;
    let end = if let Some(dot) = item.dot {
        painter.circle_filled(pos2(rect.right() - 14.0, y), 4.0, dot);
        rect.right() - 26.0
    } else {
        rect.right() - 10.0
    };
    let mut job = egui::text::LayoutJob::simple_singleline(
        display_name(&item.path),
        theme::regular(14.0),
        p.text,
    );
    let folder = item.path.parent().unwrap_or(Path::new(""));
    if !folder.as_os_str().is_empty() {
        let format = egui::TextFormat::simple(theme::regular(12.0), p.muted);
        job.append(&folder.display().to_string(), 8.0, format);
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width((end - x).max(10.0));
    let text = ui.fonts_mut(|f| f.layout_job(job));
    let at = Align2::LEFT_CENTER.anchor_size(pos2(x, y), text.size()).min;
    ui.painter().galley(at, text, p.text);
    r.on_hover_text(shown)
}
