//! Text operations behind the editor shortcuts.
//!
//! Selections are ranges of *characters*, as in egui. Offsets are converted to
//! bytes only inside this module.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub text: String,
    pub sel: Range<usize>,
}

fn byte_at(text: &str, ch: usize) -> usize {
    text.char_indices().nth(ch).map_or(text.len(), |(b, _)| b)
}

fn char_at(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

fn bytes(text: &str, sel: &Range<usize>) -> Range<usize> {
    byte_at(text, sel.start)..byte_at(text, sel.end)
}

fn done(text: String, sel: Range<usize>) -> Edit {
    let sel = char_at(&text, sel.start)..char_at(&text, sel.end);
    Edit { text, sel }
}

/// Whether a run of `run` asterisks includes the given marker:
/// `*` is italic, `**` bold and `***` both.
fn run_has(run: usize, marker: usize) -> bool {
    if marker == 2 { run >= 2 } else { run % 2 == 1 }
}

fn stars_before(s: &str) -> usize {
    s.len() - s.trim_end_matches('*').len()
}

fn stars_after(s: &str) -> usize {
    s.len() - s.trim_start_matches('*').len()
}

/// Add or remove `**` / `*` around the selection, or the word at the cursor.
pub fn toggle_emphasis(text: &str, sel: Range<usize>, marker: &str) -> Edit {
    let mut r = bytes(text, &sel);
    if r.is_empty() {
        return toggle_at_cursor(text, r.start, marker);
    }
    let picked = &text[r.clone()];
    if picked.trim().is_empty() {
        return Edit {
            text: text.to_owned(),
            sel,
        };
    }
    if picked.trim().contains('\n') {
        return toggle_lines(text, r, marker);
    }
    // `** word **` is not emphasis in Markdown, so leave spaces outside.
    r.start += picked.len() - picked.trim_start().len();
    r.end -= picked.len() - picked.trim_end().len();
    toggle_range(text, r, marker)
}

fn toggle_range(text: &str, r: Range<usize>, marker: &str) -> Edit {
    let n = marker.len();
    let (before, inner, after) = (&text[..r.start], &text[r.clone()], &text[r.end..]);
    if run_has(stars_before(before), n) && run_has(stars_after(after), n) {
        let text = format!("{}{inner}{}", &before[..before.len() - n], &after[n..]);
        return done(text, r.start - n..r.end - n);
    }
    if inner.len() > 2 * n && run_has(stars_after(inner), n) && run_has(stars_before(inner), n) {
        let core = &inner[n..inner.len() - n];
        return done(format!("{before}{core}{after}"), r.start..r.end - 2 * n);
    }
    done(
        format!("{before}{marker}{inner}{marker}{after}"),
        r.start + n..r.end + n,
    )
}

fn toggle_at_cursor(text: &str, at: usize, marker: &str) -> Edit {
    let n = marker.len();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let start = at
        - text[..at]
            .chars()
            .rev()
            .take_while(|c| word(*c))
            .map(char::len_utf8)
            .sum::<usize>();
    let end = at
        + text[at..]
            .chars()
            .take_while(|c| word(*c))
            .map(char::len_utf8)
            .sum::<usize>();
    if start < end {
        let cursor = at - start;
        let edit = toggle_range(text, start..end, marker);
        let pos = byte_at(&edit.text, edit.sel.start) + cursor;
        return done(edit.text, pos..pos);
    }
    let (before, after) = (&text[..at], &text[at..]);
    if stars_before(before) == n && stars_after(after) == n {
        return done(
            format!("{}{}", &before[..at - n], &after[n..]),
            at - n..at - n,
        );
    }
    done(format!("{before}{marker}{marker}{after}"), at + n..at + n)
}

/// Length of the list, quote or heading prefix, which must stay outside.
fn prefix_len(line: &str) -> usize {
    let mut rest = line.trim_start();
    loop {
        let next = rest
            .strip_prefix("> ")
            .or_else(|| rest.strip_prefix("- [ ] "))
            .or_else(|| rest.strip_prefix("- [x] "))
            .or_else(|| rest.strip_prefix("- "))
            .or_else(|| rest.strip_prefix("* "))
            .or_else(|| rest.strip_prefix("+ "))
            .or_else(|| {
                let t = rest.trim_start_matches('#');
                (t.len() < rest.len())
                    .then(|| t.strip_prefix(' '))
                    .flatten()
            })
            .or_else(|| {
                let t = rest.trim_start_matches(|c: char| c.is_ascii_digit());
                (t.len() < rest.len())
                    .then(|| t.strip_prefix(". "))
                    .flatten()
            });
        match next {
            Some(n) => rest = n.trim_start(),
            None => return line.len() - rest.len(),
        }
    }
}

/// Emphasis does not cross lines, so every selected line gets its own markers.
fn toggle_lines(text: &str, r: Range<usize>, marker: &str) -> Edit {
    let n = marker.len();
    let split = |line: &str| {
        let head = prefix_len(line);
        let tail = line.trim_end().len().max(head);
        (head, tail)
    };
    let wrapped = |body: &str| {
        body.len() > 2 * n && run_has(stars_after(body), n) && run_has(stars_before(body), n)
    };
    let picked = &text[r.clone()];
    let remove = picked.split('\n').all(|l| {
        let (a, b) = split(l);
        a == b || wrapped(&l[a..b])
    });
    let lines: Vec<String> = picked
        .split('\n')
        .map(|l| {
            let (a, b) = split(l);
            let body = &l[a..b];
            if body.is_empty() || (!remove && wrapped(body)) {
                l.to_owned()
            } else if remove {
                format!("{}{}{}", &l[..a], &body[n..body.len() - n], &l[b..])
            } else {
                format!("{}{marker}{body}{marker}{}", &l[..a], &l[b..])
            }
        })
        .collect();
    let new = lines.join("\n");
    let end = r.start + new.len();
    done(
        format!("{}{new}{}", &text[..r.start], &text[r.end..]),
        r.start..end,
    )
}

/// `[text](url)`, selecting whichever part is still to be typed.
pub fn insert_link(text: &str, sel: Range<usize>) -> Edit {
    let r = bytes(text, &sel);
    let (before, picked, after) = (&text[..r.start], &text[r.clone()], &text[r.end..]);
    let is_url = ["http://", "https://", "mailto:"]
        .iter()
        .any(|p| picked.trim().starts_with(p))
        && !picked.trim().contains(char::is_whitespace);
    if is_url {
        let text = format!("{before}[]({}){after}", picked.trim());
        return done(text, r.start + 1..r.start + 1);
    }
    let text = format!("{before}[{picked}](url){after}");
    if picked.is_empty() {
        return done(text, r.start + 1..r.start + 1);
    }
    let url = r.end + 3;
    done(text, url..url + 3)
}

/// Byte range of the whole lines touched by `r`, without the last newline.
fn line_span(text: &str, r: &Range<usize>) -> Range<usize> {
    // A selection ending at the start of a line does not include that line.
    let end = if r.end > r.start && text[..r.end].ends_with('\n') {
        r.end - 1
    } else {
        r.end
    };
    let start = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
    let end = text[end..].find('\n').map_or(text.len(), |i| end + i);
    start..end.max(start)
}

/// Swap the selected lines with the one above or below.
pub fn move_lines(text: &str, sel: Range<usize>, up: bool) -> Option<Edit> {
    let r = bytes(text, &sel);
    let span = line_span(text, &r);
    let block = &text[span.clone()];
    if up {
        let above_end = span.start.checked_sub(1)?;
        let above_start = text[..above_end].rfind('\n').map_or(0, |i| i + 1);
        let above = &text[above_start..above_end];
        let shift = span.start - above_start;
        let new = format!(
            "{}{block}\n{above}{}",
            &text[..above_start],
            &text[span.end..]
        );
        let end = (r.end - shift).min(new.len());
        Some(done(new, r.start - shift..end))
    } else {
        if span.end == text.len() {
            return None;
        }
        let below_start = span.end + 1;
        let below_end = text[below_start..]
            .find('\n')
            .map_or(text.len(), |i| below_start + i);
        let below = &text[below_start..below_end];
        let shift = below.len() + 1;
        let new = format!(
            "{}{below}\n{block}{}",
            &text[..span.start],
            &text[below_end..]
        );
        let end = (r.end + shift).min(new.len());
        Some(done(new, r.start + shift..end))
    }
}

/// Copy the selected lines below, leaving the selection on the copy.
pub fn duplicate_lines(text: &str, sel: Range<usize>) -> Edit {
    let r = bytes(text, &sel);
    let span = line_span(text, &r);
    let block = &text[span.clone()];
    let shift = block.len() + 1;
    let new = format!("{}\n{block}{}", &text[..span.end], &text[span.end..]);
    let end = (r.end + shift).min(new.len());
    done(new, r.start + shift..end)
}

/// Character position `lines` lines away, in the same column where possible.
pub fn page(text: &str, from: usize, lines: usize, down: bool) -> usize {
    let mut starts = vec![0];
    starts.extend(
        text.chars()
            .enumerate()
            .filter(|(_, c)| *c == '\n')
            .map(|(i, _)| i + 1),
    );
    let line = starts.partition_point(|s| *s <= from) - 1;
    let target = if down {
        (line + lines).min(starts.len() - 1)
    } else {
        line.saturating_sub(lines)
    };
    let end = starts
        .get(target + 1)
        .map_or_else(|| text.chars().count(), |next| next - 1);
    (starts[target] + from - starts[line]).min(end)
}

/// Lower case without Greek accents, one character for one character, so that
/// searching «σημειωση» finds «Σημείωση» and offsets still line up.
fn fold(c: char) -> char {
    let mut low = c.to_lowercase();
    let c = match (low.next(), low.next()) {
        (Some(l), None) => l,
        _ => c,
    };
    match c {
        'ά' => 'α',
        'έ' => 'ε',
        'ή' => 'η',
        'ί' | 'ϊ' | 'ΐ' => 'ι',
        'ό' => 'ο',
        'ύ' | 'ϋ' | 'ΰ' => 'υ',
        'ώ' => 'ω',
        'ς' => 'σ',
        c => c,
    }
}

/// Character ranges of every match.
pub fn find_all(text: &str, needle: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = needle.chars().map(fold).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let hay: Vec<char> = text.chars().map(fold).collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..].starts_with(&needle) {
            found.push(i..i + needle.len());
            i += needle.len();
        } else {
            i += 1;
        }
    }
    found
}

pub fn matches_name(name: &str, needle: &str) -> bool {
    needle.trim().is_empty() || !find_all(name, needle.trim()).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the ends of the selection (one `|` is a cursor).
    fn parse(s: &str) -> (String, Range<usize>) {
        let marks: Vec<usize> = s
            .chars()
            .enumerate()
            .filter(|(_, c)| *c == '|')
            .map(|(i, _)| i)
            .collect();
        let start = marks[0];
        let end = marks.get(1).map_or(start, |e| e - 1);
        (s.replace('|', ""), start..end)
    }

    fn render(e: &Edit) -> String {
        let mut c: Vec<char> = e.text.chars().collect();
        if e.sel.end != e.sel.start {
            c.insert(e.sel.end, '|');
        }
        c.insert(e.sel.start, '|');
        c.into_iter().collect()
    }

    fn emph(s: &str, m: &str) -> String {
        let (t, sel) = parse(s);
        render(&toggle_emphasis(&t, sel, m))
    }

    #[test]
    fn bold_and_italic_toggle() {
        assert_eq!(emph("μια |λέξη| εδώ", "**"), "μια **|λέξη|** εδώ");
        assert_eq!(emph("μια **|λέξη|** εδώ", "**"), "μια |λέξη| εδώ");
        assert_eq!(emph("|**λέξη**|", "**"), "|λέξη|");
        assert_eq!(emph("**|a|**", "*"), "***|a|***");
        assert_eq!(emph("***|a|***", "*"), "**|a|**");
        assert_eq!(emph("***|a|***", "**"), "*|a|*");
        assert_eq!(emph("*|a|*", "**"), "***|a|***");
        assert_eq!(emph("a| b |c", "*"), "a *|b|* c");
    }

    #[test]
    fn emphasis_at_the_cursor() {
        assert_eq!(emph("καλη|μέρα σας", "**"), "**καλη|μέρα** σας");
        assert_eq!(emph("**καλη|μέρα** σας", "**"), "καλη|μέρα σας");
        assert_eq!(emph("a | b", "**"), "a **|** b");
        assert_eq!(emph("a **|** b", "**"), "a | b");
        assert_eq!(emph("|", "*"), "*|*");
    }

    #[test]
    fn emphasis_over_lines_keeps_list_markers_outside() {
        let on = emph("|- ένα\n\n1. δύο|", "**");
        assert_eq!(on, "|- **ένα**\n\n1. **δύο**|");
        assert_eq!(emph(&on, "**"), "|- ένα\n\n1. δύο|");
    }

    #[test]
    fn links() {
        let link = |s: &str| {
            let (t, sel) = parse(s);
            render(&insert_link(&t, sel))
        };
        assert_eq!(link("δες |εδώ|."), "δες [εδώ](|url|).");
        assert_eq!(link("|https://a.gr|"), "[|](https://a.gr)");
        assert_eq!(link("|"), "[|](url)");
    }

    fn mv(s: &str, up: bool) -> Option<String> {
        let (t, sel) = parse(s);
        move_lines(&t, sel, up).map(|e| render(&e))
    }

    #[test]
    fn lines_move_with_their_selection() {
        assert_eq!(mv("α\nβ|β\nγ", true).unwrap(), "β|β\nα\nγ");
        assert_eq!(mv("α\nβ|β\nγ", false).unwrap(), "α\nγ\nβ|β");
        assert_eq!(mv("a\n|b\nc|\nd", true).unwrap(), "|b\nc|\na\nd");
        assert_eq!(mv("a\n|b\n|c", false).unwrap(), "a\nc\n|b|");
        assert_eq!(mv("a|\nb", true), None);
        assert_eq!(mv("a\nb|", false), None);
        assert_eq!(mv("a\nb\n|", true).unwrap(), "a\n|\nb");
        assert_eq!(mv("|", true), None);
    }

    #[test]
    fn moving_down_then_up_is_the_identity() {
        let (t, sel) = parse("ένα\n|δύο\nτρία|\n\nτέλος 🎉");
        let down = move_lines(&t, sel.clone(), false).unwrap();
        let back = move_lines(&down.text, down.sel, true).unwrap();
        assert_eq!(back, Edit { text: t, sel });
    }

    #[test]
    fn paging_keeps_the_column() {
        let t = "αβγ\nδ\nεζη\n";
        assert_eq!(page(t, 2, 1, true), 5);
        assert_eq!(page(t, 2, 2, true), 8);
        assert_eq!(page(t, 2, 9, true), 10);
        assert_eq!(page(t, 8, 9, false), 2);
        assert_eq!(page("", 0, 9, true), 0);
    }

    #[test]
    fn duplicates_lines() {
        let (t, sel) = parse("a|b\nc");
        assert_eq!(render(&duplicate_lines(&t, sel)), "ab\na|b\nc");
    }

    #[test]
    fn find_ignores_case_and_greek_accents() {
        assert_eq!(
            find_all("Σημείωση, ΣΗΜΕΙΩΣΗ 🎉 σημειώσεις", "σημειωσ"),
            [0..7, 10..17, 21..28]
        );
        assert_eq!(find_all("λόγος", "ΛΟΓΟΣ"), vec![0..5; 1]);
        assert!(find_all("abc", "").is_empty());
        assert!(matches_name("Ιδέες.md", "ιδεες"));
    }
}
