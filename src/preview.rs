//! Markdown, parsed into blocks and drawn with native widgets.
//!
//! There is no web view: HTML is shown as text, remote images are never
//! fetched, and local images are only read from inside the workspace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Align, Color32, FontId, Galley, Sense, Stroke, TextFormat, Ui, vec2};
use egui::text::LayoutJob;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::store::Workspace;
use crate::theme::{self, Palette};

const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
    /// Destination of an image; `text` is then its description.
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading(u8, Vec<Span>),
    Paragraph(Vec<Span>),
    Code(String),
    Html(String),
    Quote(Vec<Block>),
    List(Option<u64>, Vec<Item>),
    Table(Vec<Align2>, Vec<Vec<Vec<Span>>>),
    Rule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align2 {
    Left,
    Center,
    Right,
}

pub fn parse(text: &str) -> Vec<Block> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut p = Builder {
        events: Parser::new_ext(text, options)
            .collect::<Vec<_>>()
            .into_iter()
            .peekable(),
    };
    p.blocks()
}

struct Builder<'a> {
    events: std::iter::Peekable<std::vec::IntoIter<Event<'a>>>,
}

fn is_inline(e: &Event<'_>) -> bool {
    matches!(
        e,
        Event::Text(_)
            | Event::Code(_)
            | Event::InlineHtml(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::Start(
                Tag::Emphasis
                    | Tag::Strong
                    | Tag::Strikethrough
                    | Tag::Link { .. }
                    | Tag::Image { .. }
            )
    )
}

impl Builder<'_> {
    /// Blocks up to and including the end tag of the enclosing container.
    fn blocks(&mut self) -> Vec<Block> {
        let mut out = Vec::new();
        while let Some(next) = self.events.peek() {
            // Tight list items hold bare text without a paragraph.
            if is_inline(next) {
                let spans = self.inlines(true);
                out.push(Block::Paragraph(spans));
                continue;
            }
            match self.events.next() {
                Some(Event::End(_)) | None => break,
                Some(Event::Rule) => out.push(Block::Rule),
                Some(Event::Html(html)) => out.push(Block::Html(html.to_string())),
                Some(Event::Start(tag)) => match tag {
                    Tag::Paragraph => out.push(Block::Paragraph(self.inlines(false))),
                    Tag::Heading { level, .. } => {
                        out.push(Block::Heading(level as u8, self.inlines(false)));
                    }
                    Tag::BlockQuote(_) => out.push(Block::Quote(self.blocks())),
                    Tag::CodeBlock(kind) => {
                        let _ = matches!(kind, CodeBlockKind::Fenced(_));
                        out.push(Block::Code(self.raw()));
                    }
                    Tag::HtmlBlock => out.push(Block::Html(self.raw())),
                    Tag::List(start) => out.push(self.list(start)),
                    Tag::Table(align) => out.push(self.table(&align)),
                    _ => out.extend(self.blocks()),
                },
                Some(_) => {}
            }
        }
        out
    }

    fn raw(&mut self) -> String {
        let mut text = String::new();
        for e in self.events.by_ref() {
            match e {
                Event::End(_) => break,
                Event::Text(t) | Event::Html(t) => text.push_str(&t),
                _ => {}
            }
        }
        text.truncate(text.trim_end_matches('\n').len());
        text
    }

    fn list(&mut self, start: Option<u64>) -> Block {
        let mut items = Vec::new();
        while let Some(e) = self.events.next() {
            match e {
                Event::Start(Tag::Item) => {
                    let mut task = None;
                    // Loose lists put the marker inside the first paragraph.
                    let para = matches!(self.events.peek(), Some(Event::Start(Tag::Paragraph)));
                    let start = if para { self.events.next() } else { None };
                    if let Some(Event::TaskListMarker(done)) = self.events.peek() {
                        task = Some(*done);
                        self.events.next();
                    }
                    let mut blocks = Vec::new();
                    if start.is_some() {
                        blocks.push(Block::Paragraph(self.inlines(false)));
                    }
                    blocks.extend(self.blocks());
                    items.push(Item { task, blocks });
                }
                Event::End(_) => break,
                _ => {}
            }
        }
        Block::List(start, items)
    }

    fn table(&mut self, align: &[Alignment]) -> Block {
        let align = align
            .iter()
            .map(|a| match a {
                Alignment::Center => Align2::Center,
                Alignment::Right => Align2::Right,
                _ => Align2::Left,
            })
            .collect();
        let mut rows = Vec::new();
        while let Some(e) = self.events.next() {
            match e {
                Event::Start(Tag::TableHead | Tag::TableRow) => rows.push(Vec::new()),
                Event::Start(Tag::TableCell) => {
                    let cell = self.inlines(false);
                    if let Some(row) = rows.last_mut() {
                        row.push(cell);
                    }
                }
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        Block::Table(align, rows)
    }

    /// Inline content. When `bare`, stop before the first block-level event;
    /// otherwise consume the end tag of the enclosing block.
    fn inlines(&mut self, bare: bool) -> Vec<Span> {
        let mut out: Vec<Span> = Vec::new();
        let mut style = Span::default();
        let mut links: Vec<Option<String>> = Vec::new();
        let (mut bold, mut italic, mut strike) = (0_u32, 0_u32, 0_u32);
        loop {
            if bare && links.is_empty() && bold + italic + strike == 0 && style.image.is_none() {
                match self.events.peek() {
                    Some(e) if is_inline(e) => {}
                    _ => break,
                }
            }
            let Some(e) = self.events.next() else { break };
            let mut push = |text: &str, code: bool| {
                out.push(Span {
                    text: text.to_owned(),
                    bold: bold > 0,
                    italic: italic > 0,
                    strike: strike > 0,
                    code,
                    link: style.link.clone(),
                    image: style.image.clone(),
                });
            };
            match e {
                Event::Text(t) | Event::InlineHtml(t) => push(&t, false),
                Event::Code(t) => push(&t, true),
                Event::SoftBreak => push(" ", false),
                Event::HardBreak => push("\n", false),
                Event::Start(Tag::Strong) => bold += 1,
                Event::End(TagEnd::Strong) => bold -= 1,
                Event::Start(Tag::Emphasis) => italic += 1,
                Event::End(TagEnd::Emphasis) => italic -= 1,
                Event::Start(Tag::Strikethrough) => strike += 1,
                Event::End(TagEnd::Strikethrough) => strike -= 1,
                Event::Start(Tag::Link { dest_url, .. }) => {
                    links.push(style.link.replace(dest_url.to_string()));
                }
                Event::End(TagEnd::Link) => style.link = links.pop().flatten(),
                Event::Start(Tag::Image { dest_url, .. }) => {
                    style.image = Some(dest_url.to_string());
                    // An image without a description still has to show up.
                    if matches!(self.events.peek(), Some(Event::End(TagEnd::Image))) {
                        out.push(Span {
                            image: style.image.clone(),
                            ..Span::default()
                        });
                    }
                }
                Event::End(TagEnd::Image) => style.image = None,
                Event::End(_) => break,
                _ => {}
            }
        }
        merge(out)
    }
}

/// Join neighbours with the same style, then turn bare web addresses into links.
fn merge(spans: Vec<Span>) -> Vec<Span> {
    let mut joined: Vec<Span> = Vec::new();
    for s in spans {
        match joined.last_mut() {
            Some(last)
                if Span {
                    text: String::new(),
                    ..last.clone()
                } == (Span {
                    text: String::new(),
                    ..s.clone()
                }) =>
            {
                last.text.push_str(&s.text);
            }
            _ => joined.push(s),
        }
    }
    joined.into_iter().flat_map(autolink).collect()
}

fn autolink(span: Span) -> Vec<Span> {
    if span.link.is_some() || span.code || span.image.is_some() {
        return vec![span];
    }
    let mut out = Vec::new();
    let mut rest = span.text.as_str();
    let piece = |text: &str, link: Option<String>| Span {
        text: text.to_owned(),
        link,
        ..span.clone()
    };
    while let Some(at) = ["https://", "http://"]
        .iter()
        .filter_map(|p| rest.find(p))
        .min()
    {
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| c.is_whitespace() || "<>\"«»".contains(c))
            .unwrap_or(tail.len());
        let mut url = tail[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '·']);
        while url.ends_with(')') && url.matches(')').count() > url.matches('(').count() {
            url = &url[..url.len() - 1];
        }
        if at > 0 {
            out.push(piece(&rest[..at], None));
        }
        out.push(piece(url, (url.len() > 8).then(|| url.to_owned())));
        rest = &rest[at + url.len()..];
    }
    if !rest.is_empty() || out.is_empty() {
        out.push(piece(rest, None));
    }
    out
}

/// What a click on a link may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    Web(String),
    Note(PathBuf),
    Blocked,
}

/// Percent-decoding for file links such as `my%20note.md`.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

/// Resolve `dest` against the note's folder without leaving the workspace.
fn local_path(dest: &str, note: &Path) -> Option<PathBuf> {
    if dest.contains(':') || dest.starts_with("//") {
        return None;
    }
    let dest = unescape(dest.split(['#', '?']).next()?);
    let mut path = if dest.starts_with('/') {
        PathBuf::new()
    } else {
        note.parent()?.to_owned()
    };
    for part in dest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if !path.pop() {
                    return None;
                }
            }
            p => path.push(p),
        }
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

pub fn link_target(dest: &str, note: &Path) -> LinkTarget {
    let lower = dest.to_ascii_lowercase();
    if ["https://", "http://", "mailto:"]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return LinkTarget::Web(dest.to_owned());
    }
    match local_path(dest, note) {
        Some(p) if crate::store::is_note(&p) => LinkTarget::Note(p),
        _ => LinkTarget::Blocked,
    }
}

#[derive(Default)]
pub struct Images {
    loaded: HashMap<PathBuf, Option<egui::TextureHandle>>,
}

impl Images {
    pub fn clear(&mut self) {
        self.loaded.clear();
    }

    fn get(
        &mut self,
        ctx: &egui::Context,
        ws: &Workspace,
        rel: PathBuf,
    ) -> Option<egui::TextureHandle> {
        // By full path: two notes can belong to different folders.
        self.loaded
            .entry(ws.root().join(&rel))
            .or_insert_with_key(|full| {
                let image = read_image(ws, &rel)?;
                let size = [image.width() as usize, image.height() as usize];
                let pixels = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                Some(ctx.load_texture(full.to_string_lossy(), pixels, egui::TextureOptions::LINEAR))
            })
            .clone()
    }
}

fn read_image(ws: &Workspace, rel: &Path) -> Option<image::RgbaImage> {
    // Refuses symbolic links, so this cannot read outside the folder.
    let file = ws.open_file(rel).ok()?;
    if file.metadata().ok()?.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::BufReader::new(file))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let image = if image.width().max(image.height()) > 2048 {
        image.thumbnail(2048, 2048)
    } else {
        image
    };
    Some(image.to_rgba8())
}

pub struct View<'a> {
    pub ws: &'a Workspace,
    pub note: &'a Path,
    pub images: &'a mut Images,
    pub palette: Palette,
    /// The link clicked during this frame.
    pub clicked: Option<String>,
    /// Heights of the top-level blocks, so that hidden ones can be skipped.
    pub heights: &'a mut Vec<f32>,
}

const BODY: f32 = 15.5;

#[derive(Clone, Copy)]
struct Base {
    size: f32,
    color: Color32,
    bold: bool,
}

impl View<'_> {
    pub fn show(&mut self, ui: &mut Ui, blocks: &[Block]) {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if self.heights.len() != blocks.len() {
            self.heights.clear();
        }
        let known = !self.heights.is_empty();
        for (i, block) in blocks.iter().enumerate() {
            if i > 0 {
                let heading = matches!(block, Block::Heading(..));
                ui.add_space(if heading { 22.0 } else { 12.0 });
            }
            let top = ui.cursor().top();
            if known {
                let height = self.heights[i];
                let clip = ui.clip_rect().expand(200.0);
                if top + height < clip.top() || top > clip.bottom() {
                    ui.add_space(height);
                    continue;
                }
            }
            ui.push_id(i, |ui| self.block(ui, block, self.palette.text));
            let height = ui.cursor().top() - top;
            if known {
                self.heights[i] = height;
            } else {
                self.heights.push(height);
            }
        }
    }

    fn blocks(&mut self, ui: &mut Ui, blocks: &[Block], color: Color32, gap: f32) {
        for (i, block) in blocks.iter().enumerate() {
            if i > 0 {
                let extra = if matches!(block, Block::Heading(..)) {
                    10.0
                } else {
                    0.0
                };
                ui.add_space(gap + extra);
            }
            ui.push_id(i, |ui| self.block(ui, block, color));
        }
    }

    fn block(&mut self, ui: &mut Ui, block: &Block, color: Color32) {
        let p = self.palette;
        let body = Base {
            size: BODY,
            color,
            bold: false,
        };
        match block {
            Block::Heading(level, spans) => {
                let size =
                    [28.0, 23.0, 19.5, 17.0, 15.5, 14.5][usize::from(*level).clamp(1, 6) - 1];
                self.inline(
                    ui,
                    spans,
                    Base {
                        size,
                        color,
                        bold: true,
                    },
                );
                if *level <= 2 {
                    ui.add_space(6.0);
                    self.rule(ui);
                }
            }
            Block::Paragraph(spans) => self.inline(ui, spans, body),
            Block::Rule => {
                ui.add_space(6.0);
                self.rule(ui);
                ui.add_space(6.0);
            }
            Block::Code(text) => self.code(ui, text, p.text),
            Block::Html(text) => self.code(ui, text, p.muted),
            Block::Quote(inner) => {
                let r = ui.horizontal_top(|ui| {
                    ui.add_space(16.0);
                    ui.vertical(|ui| self.blocks(ui, inner, p.muted, 8.0));
                });
                let mut bar = r.response.rect;
                bar.set_width(3.0);
                ui.painter().rect_filled(bar, 1.5, p.fill);
            }
            Block::List(start, items) => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        ui.add_space(5.0);
                    }
                    ui.push_id(i, |ui| {
                        self.item(ui, start.map(|s| s + i as u64), item, color)
                    });
                }
            }
            Block::Table(align, rows) => self.table(ui, align, rows, body),
        }
    }

    fn rule(&self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, self.palette.line);
    }

    fn code(&self, ui: &mut Ui, text: &str, color: Color32) {
        egui::Frame::new()
            .fill(self.palette.code)
            .corner_radius(6)
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                egui::ScrollArea::horizontal()
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let text = egui::RichText::new(text)
                            .font(theme::mono(13.5))
                            .color(color);
                        ui.add(egui::Label::new(text).extend());
                    });
            });
    }

    fn item(&mut self, ui: &mut Ui, number: Option<u64>, item: &Item, color: Color32) {
        let p = self.palette;
        ui.horizontal_top(|ui| {
            let line = BODY * 1.5;
            let width = if number.is_some() { 32.0 } else { 26.0 };
            let (rect, _) = ui.allocate_exact_size(vec2(width, line), Sense::hover());
            let painter = ui.painter();
            match (item.task, number) {
                (Some(done), _) => {
                    let center = egui::pos2(rect.left() + 9.0, rect.center().y);
                    let square = egui::Rect::from_center_size(center, vec2(15.0, 15.0));
                    if done {
                        painter.rect_filled(square, 4.0, p.fill);
                        theme::check(painter, square, p.on_fill);
                    } else {
                        let stroke = Stroke::new(1.5, p.muted);
                        painter.rect_stroke(square, 4.0, stroke, egui::StrokeKind::Inside);
                    }
                }
                (None, Some(n)) => {
                    let at = egui::pos2(rect.right() - 8.0, rect.center().y);
                    let font = theme::regular(BODY);
                    painter.text(
                        at,
                        egui::Align2::RIGHT_CENTER,
                        format!("{n}."),
                        font,
                        p.muted,
                    );
                }
                (None, None) => {
                    let at = egui::pos2(rect.left() + 10.0, rect.center().y);
                    painter.circle_filled(at, 2.7, p.muted);
                }
            }
            ui.vertical(|ui| self.blocks(ui, &item.blocks, color, 5.0));
        });
    }

    /// One laid-out piece of text and the link under each character range.
    fn layout(
        &self,
        ui: &Ui,
        spans: &[Span],
        base: Base,
        width: f32,
    ) -> (Arc<Galley>, Vec<(usize, Option<String>)>) {
        let p = self.palette;
        let mut job = LayoutJob::default();
        job.wrap.max_width = width;
        let mut links = Vec::new();
        let mut chars = 0;
        for s in spans {
            let font = if s.code {
                theme::mono(base.size * 0.9)
            } else {
                match (s.bold || base.bold, s.italic) {
                    (true, true) => FontId::new(base.size, theme::bold_italic()),
                    (true, false) => FontId::new(base.size, theme::bold()),
                    (false, true) => FontId::new(base.size, theme::italic()),
                    (false, false) => theme::regular(base.size),
                }
            };
            let link = s.link.is_some();
            let color = if link { p.link } else { base.color };
            let line = |on: bool| {
                if on {
                    Stroke::new(1.0, color)
                } else {
                    Stroke::NONE
                }
            };
            let format = TextFormat {
                font_id: font,
                color,
                background: if s.code { p.code } else { Color32::TRANSPARENT },
                underline: line(link),
                strikethrough: line(s.strike),
                line_height: Some(base.size * 1.5),
                valign: Align::Center,
                ..Default::default()
            };
            job.append(&s.text, 0.0, format);
            chars += s.text.chars().count();
            links.push((chars, s.link.clone()));
        }
        (ui.fonts_mut(|f| f.layout_job(job)), links)
    }

    fn text(&mut self, ui: &mut Ui, spans: &[Span], base: Base, width: f32, align: Align2) {
        let (galley, links) = self.layout(ui, spans, base, width);
        let room = (width - galley.size().x).max(0.0);
        let indent = match align {
            Align2::Left => 0.0,
            Align2::Center => room / 2.0,
            Align2::Right => room,
        };
        let size = vec2(indent + galley.size().x, galley.size().y);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let origin = rect.min + vec2(indent, 0.0);
        let hit = response.hover_pos().and_then(|pos| {
            let local = pos - origin;
            // Only the glyphs count, not the empty space after a line.
            let row = galley
                .rows
                .iter()
                .find(|r| r.rect().contains(local.to_pos2()))?;
            if local.x > row.rect().right() {
                return None;
            }
            let at = galley.cursor_from_pos(local).index.0;
            let i = links.partition_point(|(end, _)| *end <= at);
            links.get(i)?.1.clone()
        });
        let response = match &hit {
            Some(url) => response.on_hover_text_at_pointer(url),
            None => response,
        };
        egui::text_selection::LabelSelectionState::label_text_selection(
            ui,
            &response,
            origin,
            galley,
            base.color,
            Stroke::NONE,
        );
        if let Some(url) = hit {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if response.clicked() {
                self.clicked = Some(url);
            }
        }
    }

    fn inline(&mut self, ui: &mut Ui, spans: &[Span], base: Base) {
        let width = ui.available_width();
        for group in spans.chunk_by(|a, b| a.image.is_none() && b.image.is_none()) {
            match &group[0].image {
                Some(dest) => self.image(ui, dest, &group[0].text),
                None if group.iter().all(|s| s.text.trim().is_empty()) => {}
                None => self.text(ui, group, base, width, Align2::Left),
            }
        }
    }

    fn image(&mut self, ui: &mut Ui, dest: &str, alt: &str) {
        let texture =
            local_path(dest, self.note).and_then(|rel| self.images.get(ui.ctx(), self.ws, rel));
        if let Some(texture) = texture {
            let size = texture.resolution_vec2();
            let scale = (ui.available_width() / size.x).min(1.0);
            ui.add(
                egui::Image::new(&texture)
                    .fit_to_exact_size(size * scale)
                    .corner_radius(6)
                    .alt_text(alt),
            );
            return;
        }
        let remote = dest.contains("://") || dest.starts_with("//");
        let why = if remote {
            "Image from the web (not loaded automatically)"
        } else {
            "Image not found in the folder of the note"
        };
        let p = self.palette;
        egui::Frame::new()
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(6)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    if !alt.is_empty() {
                        ui.label(egui::RichText::new(alt).color(p.text));
                    }
                    ui.label(egui::RichText::new(why).size(12.5).color(p.muted));
                    ui.label(
                        egui::RichText::new(dest)
                            .font(theme::mono(12.0))
                            .color(p.muted),
                    );
                });
            });
    }

    fn table(&mut self, ui: &mut Ui, align: &[Align2], rows: &[Vec<Vec<Span>>], base: Base) {
        let cols = align.len();
        if cols == 0 {
            return;
        }
        let pad = vec2(12.0, 7.0);
        let base = Base { size: 14.5, ..base };
        let style = |r: usize| Base {
            bold: r == 0,
            ..base
        };
        let mut natural = vec![0.0_f32; cols];
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate().take(cols) {
                let w = self.layout(ui, cell, style(r), f32::INFINITY).0.size().x;
                natural[c] = natural[c].max(w.ceil() + 1.0);
            }
        }
        let widths = fit_columns(&natural, ui.available_width() - pad.x * 2.0 * cols as f32);
        let total = widths.iter().sum::<f32>() + pad.x * 2.0 * cols as f32;
        let p = self.palette;
        egui::ScrollArea::horizontal()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let top = ui.cursor().min;
                for (r, row) in rows.iter().enumerate() {
                    let height = row
                        .iter()
                        .zip(&widths)
                        .map(|(cell, w)| self.layout(ui, cell, style(r), *w).0.size().y)
                        .fold(base.size * 1.5, f32::max)
                        + pad.y * 2.0;
                    let (rect, _) = ui.allocate_exact_size(vec2(total, height), Sense::hover());
                    if r == 0 {
                        ui.painter().rect_filled(rect, 0.0, p.code);
                    } else {
                        ui.painter()
                            .hline(rect.x_range(), rect.top(), Stroke::new(1.0, p.line));
                    }
                    let mut x = rect.left();
                    for (c, w) in widths.iter().enumerate() {
                        if let Some(cell) = row.get(c) {
                            let area = egui::Rect::from_min_size(
                                egui::pos2(x, rect.top()) + pad,
                                vec2(*w, height),
                            );
                            let builder = egui::UiBuilder::new().id_salt((r, c)).max_rect(area);
                            let mut child = ui.new_child(builder);
                            self.text(&mut child, cell, style(r), *w, align[c]);
                        }
                        x += w + pad.x * 2.0;
                    }
                }
                let outline =
                    egui::Rect::from_min_max(top, egui::pos2(top.x + total, ui.cursor().top()));
                let stroke = Stroke::new(1.0, p.line);
                ui.painter()
                    .rect_stroke(outline, 4.0, stroke, egui::StrokeKind::Inside);
            });
    }
}

/// Shrink only the widest columns until the table fits, down to a minimum.
fn fit_columns(natural: &[f32], room: f32) -> Vec<f32> {
    const MIN: f32 = 60.0;
    if natural.iter().sum::<f32>() <= room {
        return natural.to_vec();
    }
    let (mut low, mut high) = (MIN, natural.iter().copied().fold(MIN, f32::max));
    for _ in 0..24 {
        let cap = f32::midpoint(low, high);
        if natural.iter().map(|w| w.min(cap)).sum::<f32>() > room {
            high = cap;
        } else {
            low = cap;
        }
    }
    natural.iter().map(|w| w.min(low)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(spans: &[Span]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn parses_gfm_blocks() {
        let b = parse(
            "# Τίτλος\n\n- [x] έγινε\n- [ ] όχι\n  1. μέσα\n\n| α | β |\n|:-:|--:|\n| 1 | **2** |\n\n> λόγια\n\n```rust\nfn x() {}\n```\n\n---\n",
        );
        assert!(matches!(&b[0], Block::Heading(1, s) if plain(s) == "Τίτλος"));
        let Block::List(None, items) = &b[1] else {
            panic!("{b:?}")
        };
        assert_eq!((items[0].task, items[1].task), (Some(true), Some(false)));
        assert!(matches!(items[1].blocks[1], Block::List(Some(1), _)));
        let Block::Table(align, rows) = &b[2] else {
            panic!("{b:?}")
        };
        assert_eq!(align, &[Align2::Center, Align2::Right]);
        assert_eq!((rows.len(), rows[1].len()), (2, 2));
        assert!(rows[1][1][0].bold);
        assert!(matches!(&b[3], Block::Quote(q) if q.len() == 1));
        assert!(matches!(&b[4], Block::Code(c) if c == "fn x() {}"));
        assert_eq!(b[5], Block::Rule);
    }

    #[test]
    fn loose_task_lists_keep_text_and_marker() {
        let b = parse("- [x] ένα\n\n- δύο\n\n  συνέχεια\n");
        let Block::List(_, items) = &b[0] else {
            panic!()
        };
        assert_eq!(items[0].task, Some(true));
        assert!(matches!(&items[0].blocks[..], [Block::Paragraph(s)] if plain(s) == "ένα"));
        assert_eq!(items[1].blocks.len(), 2);
    }

    #[test]
    fn styles_nest() {
        let b = parse("α **β *γ* ~~δ~~** `ε` [ζ **η**](x.md)");
        let Block::Paragraph(s) = &b[0] else { panic!() };
        assert_eq!(plain(s), "α β γ δ ε ζ η");
        assert!(s.iter().any(|s| s.text == "γ" && s.bold && s.italic));
        assert!(s.iter().any(|s| s.text == "δ" && s.bold && s.strike));
        assert!(s.iter().any(|s| s.text == "ε" && s.code));
        assert!(
            s.iter()
                .any(|s| s.text == "η" && s.bold && s.link.as_deref() == Some("x.md"))
        );
    }

    #[test]
    fn html_is_only_text() {
        let b = parse("<script>alert(1)</script>\n\nα <b onclick=x>β</b>\n");
        assert!(matches!(&b[0], Block::Html(h) if h.contains("alert(1)")));
        assert!(matches!(&b[1], Block::Paragraph(s) if plain(s).contains("<b onclick=x>")));
    }

    #[test]
    fn bare_addresses_become_links() {
        let b = parse("δες https://a.gr/x_(y). ή (http://b.gr/z), `https://c.gr`");
        let Block::Paragraph(s) = &b[0] else { panic!() };
        let links: Vec<_> = s.iter().filter_map(|s| s.link.as_deref()).collect();
        assert_eq!(links, ["https://a.gr/x_(y)", "http://b.gr/z"]);
        assert_eq!(
            plain(s),
            "δες https://a.gr/x_(y). ή (http://b.gr/z), https://c.gr"
        );
    }

    #[test]
    fn links_are_confined() {
        let note = Path::new("a/b/n.md");
        let t = |d| link_target(d, note);
        assert_eq!(t("https://x.gr"), LinkTarget::Web("https://x.gr".into()));
        assert_eq!(t("../%CE%B1%20b.md#t"), LinkTarget::Note("a/α b.md".into()));
        assert_eq!(t("/top.txt"), LinkTarget::Note("top.txt".into()));
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "../../../x.md",
            "run.sh",
            "//h/x.md",
            "data:text/html,x",
            "%zz",
            "%",
        ] {
            assert_eq!(t(bad), LinkTarget::Blocked, "{bad}");
        }
    }

    #[test]
    fn images_do_not_leave_the_workspace() {
        let inside = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let image = image::RgbaImage::new(2, 2);
        image.save(inside.path().join("ok.png")).unwrap();
        image.save(outside.path().join("no.png")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("no.png"),
            inside.path().join("link.png"),
        )
        .unwrap();
        let ws = Workspace::open(inside.path()).unwrap();
        assert!(read_image(&ws, Path::new("ok.png")).is_some());
        assert!(read_image(&ws, Path::new("link.png")).is_none());
        assert_eq!(local_path("https://x.gr/a.png", Path::new("n.md")), None);
    }

    #[test]
    fn columns_shrink_from_the_widest() {
        let w = fit_columns(&[50.0, 400.0, 100.0], 300.0);
        assert_eq!((w[0], w[2]), (50.0, 100.0));
        assert!((w[1] - 150.0).abs() < 1.0);
    }

    #[test]
    fn odd_input_does_not_panic() {
        for s in [
            "",
            "[",
            "![",
            "![](x)",
            "|a|\n|-|",
            "- \n- ",
            "**",
            "<",
            "> - [ ] \n>",
            "[^1]: x",
            "1. a\n   - b\n\n     c",
        ] {
            parse(s);
        }
    }
}
