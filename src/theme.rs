//! Colours, fonts, motion and the few icons the app draws itself.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2,
    Rect, Shape, Stroke, pos2, vec2,
};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub chrome: Color32,
    pub side: Color32,
    pub page: Color32,
    pub code: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// For text, icons and thin lines.
    pub accent: Color32,
    /// For filled areas, with `on_fill` on top.
    pub fill: Color32,
    pub on_fill: Color32,
    pub link: Color32,
    pub star: Color32,
    pub danger: Color32,
}

const fn c(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// How strongly selected text is marked.
const SELECTION: f32 = 0.26;

/// Warm charcoal with honey.
pub const DARK: Palette = Palette {
    chrome: c(0x25221e),
    side: c(0x1d1b18),
    page: c(0x161513),
    code: c(0x24211d),
    hover: c(0x2f2b26),
    line: c(0x38332c),
    text: c(0xece8e0),
    muted: c(0xa8a094),
    accent: c(0xe6b050),
    fill: c(0xe2aa48),
    on_fill: c(0x211803),
    link: c(0xf0c678),
    star: c(0xf2b84b),
    danger: c(0xf28d80),
};

/// Warm paper. Honey is too pale for text here, so `accent` is a darker one.
pub const LIGHT: Palette = Palette {
    chrome: c(0xf3ebdd),
    side: c(0xf9f5ed),
    page: c(0xfffdf9),
    code: c(0xf4eee3),
    hover: c(0xefe6d6),
    line: c(0xe3dac9),
    text: c(0x2a261f),
    muted: c(0x6b6355),
    accent: c(0x8f5c00),
    fill: c(0xeeb54a),
    on_fill: c(0x2a1c00),
    link: c(0x855400),
    star: c(0xc98a10),
    danger: c(0xb0342c),
};

/// Colours to choose from. The first is the app's own.
pub const ACCENTS: [(&str, Option<[u8; 3]>); 7] = [
    ("Honey", None),
    ("Terracotta", Some([0xe0, 0x7a, 0x4f])),
    ("Rose", Some([0xdb, 0x6d, 0x92])),
    ("Lavender", Some([0x9d, 0x8a, 0xd9])),
    ("Blue", Some([0x5f, 0x9d, 0xe8])),
    ("Teal", Some([0x3f, 0xae, 0x9f])),
    ("Green", Some([0x86, 0xb0, 0x5a])),
];

/// The colours of both themes, with the accent the user has chosen.
#[derive(Debug, Clone, Copy)]
pub struct Look {
    dark: Palette,
    light: Palette,
}

impl Look {
    pub fn new(accent: Option<[u8; 3]>) -> Self {
        let Some([r, g, b]) = accent else {
            return Self {
                dark: DARK,
                light: LIGHT,
            };
        };
        let seed = Color32::from_rgb(r, g, b);
        Self {
            dark: tinted(DARK, seed, Color32::WHITE),
            light: tinted(LIGHT, seed, Color32::BLACK),
        }
    }

    pub fn palette(&self, dark: bool) -> Palette {
        if dark { self.dark } else { self.light }
    }
}

/// `base` with another accent. Whatever the user picks, it is moved `toward`
/// white or black as far as needed to be seen and read on these surfaces.
fn tinted(base: Palette, seed: Color32, toward: Color32) -> Palette {
    let reach = |from: Color32, enough: &dyn Fn(Color32) -> bool| {
        (0..=100)
            .map(|i| mix(from, toward, i as f32 / 100.0))
            .find(|c| enough(*c))
            .unwrap_or(toward)
    };
    let dark = toward == Color32::WHITE;
    let seen = if dark { 3.0 } else { 1.7 };
    let fill = reach(seed, &|c| contrast(c, base.page) >= seen);
    let selected = mix(base.page, fill, SELECTION);
    let accent = reach(seed, &|c| {
        [base.page, base.side, base.chrome, base.code, base.hover]
            .iter()
            .all(|paper| contrast(c, *paper) >= 4.5)
            && contrast(c, selected) >= 4.0
    });
    let star = reach(fill, &|c| {
        contrast(c, base.side) >= 2.5 && contrast(c, base.page) >= 2.5
    });
    let on_fill = [mix(Color32::BLACK, fill, 0.12), Color32::WHITE]
        .into_iter()
        .max_by(|a, b| contrast(*a, fill).total_cmp(&contrast(*b, fill)))
        .filter(|ink| contrast(*ink, fill) >= 4.5)
        .unwrap_or(Color32::BLACK);
    Palette {
        accent,
        fill,
        on_fill,
        link: mix(accent, toward, if dark { 0.25 } else { 0.08 }),
        star,
        ..base
    }
}

/// Contrast ratio as WCAG defines it.
fn contrast(a: Color32, b: Color32) -> f32 {
    let light = |c: Color32| {
        let c = egui::Rgba::from(c);
        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b() + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn italic() -> FontFamily {
    FontFamily::Name("italic".into())
}

pub fn bold_italic() -> FontFamily {
    FontFamily::Name("bold-italic".into())
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let mut add = |family: FontFamily, name: &str, data: &'static [u8]| {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(data)));
        // Keep egui's fonts behind ours: they cover symbols and emoji.
        let mut list = fonts.families.get(&family).cloned().unwrap_or_else(|| {
            fonts
                .families
                .get(&FontFamily::Proportional)
                .cloned()
                .unwrap_or_default()
        });
        list.insert(0, name.to_owned());
        fonts.families.insert(family, list);
    };
    add(
        FontFamily::Proportional,
        "sans",
        include_bytes!("../assets/fonts/NotoSans-Regular.ttf"),
    );
    add(
        FontFamily::Monospace,
        "mono",
        include_bytes!("../assets/fonts/NotoSansMono-Regular.ttf"),
    );
    add(
        bold(),
        "sans-bold",
        include_bytes!("../assets/fonts/NotoSans-Bold.ttf"),
    );
    add(
        italic(),
        "sans-italic",
        include_bytes!("../assets/fonts/NotoSans-Italic.ttf"),
    );
    add(
        bold_italic(),
        "sans-bold-italic",
        include_bytes!("../assets/fonts/NotoSans-BoldItalic.ttf"),
    );
    // The system's colour emoji font cannot be drawn by egui, so symbols come
    // from the outline version.
    fonts.font_data.insert(
        "emoji".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/NotoEmoji-Regular.ttf"
        ))),
    );
    for list in fonts.families.values_mut() {
        list.push("emoji".to_owned());
    }
    fonts
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
}

impl Look {
    /// Use these colours for everything that egui draws itself.
    pub fn apply(&self, ctx: &egui::Context) {
        for (theme, p) in [
            (egui::Theme::Dark, self.dark),
            (egui::Theme::Light, self.light),
        ] {
            ctx.style_mut_of(theme, |s| {
                s.spacing.item_spacing = vec2(8.0, 6.0);
                s.spacing.button_padding = vec2(12.0, 6.0);
                s.spacing.interact_size.y = 28.0;
                s.spacing.menu_margin = egui::Margin::same(6);
                for (style, size) in [
                    (egui::TextStyle::Body, 14.0),
                    (egui::TextStyle::Button, 14.0),
                    (egui::TextStyle::Small, 12.0),
                    (egui::TextStyle::Heading, 20.0),
                ] {
                    s.text_styles.insert(style, regular(size));
                }
                let v = &mut s.visuals;
                v.panel_fill = p.page;
                v.window_fill = p.side;
                v.window_stroke = Stroke::new(1.0, p.line);
                v.window_corner_radius = CornerRadius::same(10);
                v.menu_corner_radius = CornerRadius::same(8);
                v.extreme_bg_color = p.page;
                v.text_edit_bg_color = Some(p.page);
                v.hyperlink_color = p.link;
                v.selection.bg_fill = p.fill.gamma_multiply(SELECTION);
                v.selection.stroke = Stroke::new(1.5, p.accent);
                v.text_cursor.stroke = Stroke::new(2.0, p.accent);
                let w = &mut v.widgets;
                w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
                w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
                w.noninteractive.bg_fill = p.side;
                for (state, fill, line) in [
                    (&mut w.inactive, p.code, p.line),
                    (&mut w.hovered, p.hover, mix(p.line, p.accent, 0.55)),
                    (&mut w.active, p.line, p.accent),
                    (&mut w.open, p.hover, p.line),
                ] {
                    state.bg_fill = fill;
                    state.weak_bg_fill = fill;
                    state.bg_stroke = Stroke::new(1.0, line);
                    state.fg_stroke = Stroke::new(1.0, p.text);
                    state.corner_radius = CornerRadius::same(6);
                    state.expansion = 0.0;
                }
            });
        }
    }
}

/// Shows which control the keyboard acts on.
pub fn focus_ring(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
}

/// Quick at first, settling gently.
pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Chevron,
    Folder,
    Note,
    Star,
    StarFilled,
    NewNote,
    NewFolder,
    Sidebar,
    Search,
    Edit,
    Split,
    Eye,
    More,
    Close,
    Plus,
    Up,
    Down,
    Link,
}

pub fn check(painter: &Painter, r: Rect, color: Color32) {
    let at = |x: f32, y: f32| pos2(r.left() + r.width() * x, r.top() + r.height() * y);
    let line = vec![at(0.24, 0.52), at(0.43, 0.71), at(0.77, 0.31)];
    painter.add(Shape::line(line, Stroke::new(1.8, color)));
}

fn star_points(center: Pos2, radius: f32) -> Vec<Pos2> {
    (0..10)
        .map(|i| {
            let r = if i % 2 == 0 { radius } else { radius * 0.45 };
            let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
            center + vec2(a.cos(), a.sin()) * r
        })
        .collect()
}

/// Draw `icon` in a 16-point box around `center`, turned by `turn` radians.
pub fn icon(painter: &Painter, center: Pos2, icon: Icon, color: Color32, turn: f32) {
    let s = Stroke::new(1.4, color);
    let at = |x: f32, y: f32| center + egui::emath::Rot2::from_angle(turn) * vec2(x, y);
    let open = |pts: &[(f32, f32)]| {
        painter.add(Shape::line(
            pts.iter().map(|(x, y)| at(*x, *y)).collect(),
            s,
        ));
    };
    let closed = |pts: &[(f32, f32)]| {
        painter.add(Shape::closed_line(
            pts.iter().map(|(x, y)| at(*x, *y)).collect(),
            s,
        ));
    };
    let folder = [
        (-7.0, 5.5),
        (-7.0, -5.0),
        (-2.5, -5.0),
        (-1.0, -3.0),
        (7.0, -3.0),
        (7.0, 5.5),
    ];
    let sheet = [
        (-5.0, -7.0),
        (2.0, -7.0),
        (5.0, -4.0),
        (5.0, 7.0),
        (-5.0, 7.0),
    ];
    match icon {
        Icon::Chevron => open(&[(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)]),
        Icon::Folder => closed(&folder),
        Icon::NewFolder => {
            closed(&folder);
            open(&[(0.0, -1.2), (0.0, 3.8)]);
            open(&[(-2.5, 1.3), (2.5, 1.3)]);
        }
        Icon::Note => {
            closed(&sheet);
            open(&[(-2.5, -1.0), (2.5, -1.0)]);
            open(&[(-2.5, 2.5), (1.0, 2.5)]);
        }
        Icon::NewNote => {
            closed(&sheet);
            open(&[(0.0, -2.5), (0.0, 3.5)]);
            open(&[(-3.0, 0.5), (3.0, 0.5)]);
        }
        Icon::Star => {
            painter.add(Shape::closed_line(star_points(center, 7.0), s));
        }
        Icon::StarFilled => {
            // The star is concave, so fill it as a fan around its centre.
            let pts = star_points(center, 7.5);
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(center, color);
            for p in &pts {
                mesh.colored_vertex(*p, color);
            }
            for i in 0..10 {
                mesh.add_triangle(0, i + 1, (i + 1) % 10 + 1);
            }
            painter.add(mesh);
            painter.add(Shape::closed_line(pts, Stroke::new(1.0, color)));
        }
        Icon::Sidebar => {
            closed(&[(-7.0, -6.0), (7.0, -6.0), (7.0, 6.0), (-7.0, 6.0)]);
            open(&[(-2.5, -6.0), (-2.5, 6.0)]);
        }
        Icon::Search => {
            painter.circle_stroke(at(-1.5, -1.5), 4.8, s);
            open(&[(2.2, 2.2), (6.5, 6.5)]);
        }
        Icon::Edit => {
            closed(&[
                (-6.5, 6.5),
                (-5.5, 2.5),
                (3.5, -6.5),
                (6.5, -3.5),
                (-2.5, 5.5),
            ]);
        }
        Icon::Split => {
            closed(&[(-7.0, -6.0), (7.0, -6.0), (7.0, 6.0), (-7.0, 6.0)]);
            open(&[(0.0, -6.0), (0.0, 6.0)]);
        }
        Icon::Eye => {
            let lid = |sign: f32| -> Vec<(f32, f32)> {
                (0..=10)
                    .map(|i| {
                        let x = i as f32 / 5.0 - 1.0;
                        (x * 7.5, sign * 4.8 * (1.0 - x * x))
                    })
                    .collect()
            };
            open(&lid(1.0));
            open(&lid(-1.0));
            painter.circle_filled(center, 2.1, color);
        }
        Icon::More => {
            for x in [-5.0, 0.0, 5.0] {
                painter.circle_filled(at(x, 0.0), 1.5, color);
            }
        }
        Icon::Close => {
            open(&[(-4.0, -4.0), (4.0, 4.0)]);
            open(&[(4.0, -4.0), (-4.0, 4.0)]);
        }
        Icon::Plus => {
            open(&[(-5.0, 0.0), (5.0, 0.0)]);
            open(&[(0.0, -5.0), (0.0, 5.0)]);
        }
        Icon::Up => open(&[(-4.0, 2.0), (0.0, -2.0), (4.0, 2.0)]),
        Icon::Down => open(&[(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]),
        Icon::Link => {
            open(&[
                (-1.0, -4.0),
                (-4.0, -4.0),
                (-7.0, 0.0),
                (-4.0, 4.0),
                (-1.0, 4.0),
            ]);
            open(&[(1.0, -4.0), (4.0, -4.0), (7.0, 0.0), (4.0, 4.0), (1.0, 4.0)]);
            open(&[(-3.0, 0.0), (3.0, 0.0)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything that is written on something, with the least contrast for the
    /// app's own colours and for any other.
    fn check(name: &str, p: Palette, own: bool) {
        let selected = mix(p.page, p.fill, SELECTION);
        for (what, ink, paper, least, any) in [
            ("text", p.text, p.page, 12.0, 12.0),
            ("text on a hovered row", p.text, p.hover, 7.0, 7.0),
            ("selected text", p.text, selected, 7.0, 4.5),
            ("selected in a field", p.accent, selected, 4.0, 4.0),
            ("muted", p.muted, p.page, 4.5, 4.5),
            ("muted in the sidebar", p.muted, p.side, 4.5, 4.5),
            ("muted on a hovered row", p.muted, p.hover, 4.5, 4.5),
            ("muted on a banner", p.muted, p.code, 4.5, 4.5),
            ("muted in the bar", p.muted, p.chrome, 4.5, 4.5),
            ("heading", p.accent, p.page, 4.5, 4.5),
            ("accent on a hovered row", p.accent, p.hover, 4.5, 4.5),
            ("link", p.link, p.page, 4.5, 4.5),
            ("button", p.on_fill, p.fill, 7.0, 4.5),
            ("danger", p.danger, p.side, 4.5, 4.5),
            ("dot", p.star, p.side, 2.5, 2.5),
            ("filled area", p.fill, p.page, 1.7, 1.7),
        ] {
            let ratio = contrast(ink, paper);
            let least = if own { least } else { any };
            assert!(ratio >= least - 0.001, "{name}, {what}: {ratio:.2}");
        }
    }

    #[test]
    fn everything_written_is_easy_to_read() {
        check("dark", DARK, true);
        check("light", LIGHT, true);
    }

    #[test]
    fn any_colour_the_user_picks_stays_readable() {
        let steps = [0, 32, 64, 96, 128, 160, 192, 224, 255];
        for r in steps {
            for g in steps {
                for b in steps {
                    let look = Look::new(Some([r, g, b]));
                    check(&format!("dark {r} {g} {b}"), look.dark, false);
                    check(&format!("light {r} {g} {b}"), look.light, false);
                }
            }
        }
    }

    #[test]
    fn the_offered_colours_are_used_as_they_are() {
        assert_eq!(ACCENTS[0].1, None);
        for (name, rgb) in ACCENTS.into_iter().skip(1) {
            let [r, g, b] = rgb.unwrap();
            let look = Look::new(rgb);
            for p in [look.dark, look.light] {
                assert_eq!(p.fill, Color32::from_rgb(r, g, b), "{name}");
            }
        }
    }
}
