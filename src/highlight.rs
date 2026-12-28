//! Light colouring of Markdown source in the editor.

use eframe::egui::text::LayoutJob;
use eframe::egui::{Color32, TextFormat};

use crate::theme::{self, Palette};

/// Above this size plain text keeps typing responsive.
const MAX_BYTES: usize = 300_000;
pub const SIZE: f32 = 14.5;

pub fn job(text: &str, markdown: bool, p: Palette) -> LayoutJob {
    let mut out = LayoutJob::default();
    if !markdown || text.len() > MAX_BYTES {
        push(&mut out, text, p.text);
        return out;
    }
    let mut fence: Option<&str> = None;
    for line in text.split_inclusive('\n') {
        let body = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|m| body.starts_with(m));
        if let Some(open) = fence {
            if mark == Some(open) {
                fence = None;
            }
            push(&mut out, line, p.muted);
        } else if mark.is_some() {
            fence = mark;
            push(&mut out, line, p.muted);
        } else if body.starts_with('#') && body.trim_start_matches('#').starts_with([' ', '\n']) {
            push(&mut out, line, p.accent);
        } else if body.starts_with('>') {
            push(&mut out, line, p.muted);
        } else {
            let marker = list_marker(body);
            let lead = line.len() - body.len() + marker;
            push(&mut out, &line[..lead], p.accent);
            inline(&mut out, &line[lead..], p);
        }
    }
    out
}

fn list_marker(body: &str) -> usize {
    for m in ["- [ ] ", "- [x] ", "- [X] ", "- ", "* ", "+ "] {
        if body.starts_with(m) {
            return m.len();
        }
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && body[digits..].starts_with(". ") {
        digits + 2
    } else {
        0
    }
}

fn inline(out: &mut LayoutJob, line: &str, p: Palette) {
    let mut rest = line;
    while let Some(at) = rest.find(['`', '*', '[', '~']) {
        push(out, &rest[..at], p.text);
        rest = &rest[at..];
        let end = match rest.as_bytes()[0] {
            b'`' => rest[1..].find('`').map(|i| i + 2),
            b'[' => rest
                .find("](")
                .and_then(|i| rest[i..].find(')').map(|j| i + j + 1)),
            _ => None,
        };
        match end {
            Some(end) => {
                let color = if rest.starts_with('[') {
                    p.link
                } else {
                    p.muted
                };
                push(out, &rest[..end], color);
                rest = &rest[end..];
            }
            None => {
                push(out, &rest[..1], p.muted);
                rest = &rest[1..];
            }
        }
    }
    push(out, rest, p.text);
}

fn push(out: &mut LayoutJob, text: &str, color: Color32) {
    if text.is_empty() {
        return;
    }
    let format = TextFormat {
        font_id: theme::mono(SIZE),
        color,
        line_height: Some(SIZE * 1.6),
        ..Default::default()
    };
    out.append(text, 0.0, format);
}

#[cfg(test)]
mod tests {
    #[test]
    fn colouring_never_changes_the_text() {
        for text in [
            "",
            "# Τίτλος\n\n- [x] `κώδικας` **έντονα** [σύνδεσμος](x)\n1. α\n",
            "```\n* μέσα\n```\n> λόγια",
            "`ανοιχτό [χωρίς](τέλος *🎉~",
            "12",
        ] {
            assert_eq!(super::job(text, true, crate::theme::DARK).text, text);
        }
    }
}
