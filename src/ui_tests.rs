//! Drives the whole interface with keys and clicks, on temporary folders.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Event, Key, Modifiers, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;

use crate::app::{Conflict, Dialog, Dirs, Doc, News, NotesApp, Pick, Place};
use crate::settings::{Settings, ViewMode};
use crate::update::tests::Lab;

struct Rig {
    // Dropped before the folders it uses.
    h: Harness<'static, Option<NotesApp>>,
    notes: tempfile::TempDir,
    home: tempfile::TempDir,
}

const CTRL: Modifiers = Modifiers::COMMAND;
const ALT: Modifiers = Modifiers::ALT;

impl Rig {
    fn new(files: &[(&str, &str)]) -> Self {
        let notes = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = notes.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Self::start(notes, tempfile::tempdir().unwrap())
    }

    fn start(notes: tempfile::TempDir, home: tempfile::TempDir) -> Self {
        let dirs = Dirs {
            settings: home.path().join("settings.json"),
            recovery: home.path().join("recovery"),
        };
        let root = notes.path().to_owned();
        let mut init = Some((dirs, root));
        let h = Harness::builder()
            .with_size(Vec2::new(1100.0, 700.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                move |ui, app: &mut Option<NotesApp>| {
                    if let Some((dirs, root)) = init.take() {
                        *app = Some(NotesApp::new(ui.ctx(), dirs, Some(root)));
                    }
                    app.as_mut().unwrap().show(ui);
                },
                None,
            );
        let mut rig = Self { h, notes, home };
        rig.until(|a| a.scanned);
        rig
    }

    /// Close the app as the window would, and start it again.
    fn restart(self) -> Self {
        let Self { mut h, notes, home } = self;
        h.state_mut().as_mut().unwrap().flush();
        drop(h);
        Self::start(notes, home)
    }

    fn app(&mut self) -> &mut NotesApp {
        self.h.state_mut().as_mut().unwrap()
    }

    fn steps(&mut self) {
        for _ in 0..4 {
            self.h.step();
        }
    }

    fn until(&mut self, done: impl Fn(&NotesApp) -> bool) {
        let start = Instant::now();
        loop {
            self.h.step();
            if self.h.state().as_ref().is_some_and(&done) {
                return self.steps();
            }
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn key(&mut self, m: Modifiers, k: Key) {
        self.h.key_press_modifiers(m, k);
        self.steps();
    }

    fn typed(&mut self, text: &str) {
        self.h.event(Event::Text(text.to_owned()));
        self.steps();
    }

    fn click(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.steps();
    }

    fn open(&mut self, rel: &str) {
        self.app().open(Path::new(rel));
        self.steps();
        assert_eq!(self.app().doc().unwrap().path, Path::new(rel));
    }

    fn text(&mut self) -> String {
        self.app().doc().unwrap().text.clone()
    }

    fn disk(&self, rel: &str) -> String {
        fs::read_to_string(self.notes.path().join(rel)).unwrap()
    }

    fn write(&self, rel: &str, text: &str) {
        fs::write(self.notes.path().join(rel), text).unwrap();
    }

    fn drafts(&self) -> usize {
        fs::read_dir(self.home.path().join("recovery")).map_or(0, Iterator::count)
    }
}

#[test]
fn greek_typing_is_saved_by_itself() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.click("α");
    r.typed("Καλημέρα κόσμε 🎉");
    assert!(r.app().doc().unwrap().dirty);
    r.until(|a| !a.doc().unwrap().dirty);
    assert_eq!(r.disk("α.md"), "Καλημέρα κόσμε 🎉");
    assert_eq!(r.drafts(), 0);
}

#[test]
fn formatting_keys_are_single_undo_steps() {
    let mut r = Rig::new(&[("α.md", "καλή μέρα")]);
    r.open("α.md");
    r.key(CTRL, Key::A);
    r.key(CTRL, Key::B);
    assert_eq!(r.text(), "**καλή μέρα**");
    r.key(CTRL, Key::I);
    assert_eq!(r.text(), "***καλή μέρα***");
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "**καλή μέρα**");
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "καλή μέρα");
    r.key(CTRL | Modifiers::SHIFT, Key::Z);
    assert_eq!(r.text(), "**καλή μέρα**");
    // A new edit after undo must not leave a stale redo step behind.
    r.key(CTRL, Key::Z);
    r.key(CTRL, Key::K);
    assert_eq!(r.text(), "[καλή μέρα](url)");
    r.typed("https://a.gr");
    assert_eq!(r.text(), "[καλή μέρα](https://a.gr)");
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "[καλή μέρα](url)");
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "καλή μέρα");
}

#[test]
fn toolbar_buttons_use_the_selection() {
    let mut r = Rig::new(&[("α.md", "μια λέξη εδώ")]);
    r.open("α.md");
    let ctx = r.h.ctx.clone();
    r.app().select(&ctx, 4..8);
    r.steps();
    r.click("Bold (Ctrl+B)");
    assert_eq!(r.text(), "μια **λέξη** εδώ");
    r.click("Italic (Ctrl+I)");
    assert_eq!(r.text(), "μια ***λέξη*** εδώ");
    r.typed("Χ");
    assert_eq!(r.text(), "μια ***Χ*** εδώ");
    // An edit from the toolbar after an undo drops the old redo steps.
    r.key(CTRL, Key::Z);
    r.click("Bold (Ctrl+B)");
    let now = r.text();
    r.key(CTRL, Key::Y);
    assert_eq!(r.text(), now);
}

#[test]
fn cursor_starts_at_the_top_and_jumps() {
    let mut r = Rig::new(&[("α.txt", "ένα\nδύο")]);
    r.open("α.txt");
    r.typed("<");
    r.key(CTRL, Key::End);
    r.typed(">");
    assert_eq!(r.text(), "<ένα\nδύο>");
    r.key(CTRL | Modifiers::SHIFT, Key::Home);
    r.typed("Χ");
    assert_eq!(r.text(), "Χ");
}

#[test]
fn lines_move_and_undo() {
    let mut r = Rig::new(&[("α.txt", "ένα\nδύο\nτρία\n")]);
    r.open("α.txt");
    r.key(CTRL, Key::Home);
    r.key(ALT, Key::ArrowDown);
    r.key(ALT, Key::ArrowDown);
    assert_eq!(r.text(), "δύο\nτρία\nένα\n");
    r.key(ALT, Key::ArrowUp);
    assert_eq!(r.text(), "δύο\nένα\nτρία\n");
    for _ in 0..3 {
        r.key(CTRL, Key::Z);
    }
    assert_eq!(r.text(), "ένα\nδύο\nτρία\n");
    r.key(CTRL, Key::S);
    assert_eq!(r.disk("α.txt"), "ένα\nδύο\nτρία\n");
}

#[test]
fn plain_text_gets_no_markup_or_preview() {
    let mut r = Rig::new(&[("α.txt", "λέξη"), ("β.md", "# Τίτλος")]);
    r.open("α.txt");
    r.key(CTRL, Key::A);
    r.key(CTRL, Key::B);
    r.key(CTRL, Key::K);
    assert_eq!(r.text(), "λέξη");
    let view = r.app().view();
    r.key(CTRL | Modifiers::SHIFT, Key::V);
    assert_eq!(r.app().view(), view);
    assert!(r.h.query_by_label_contains("Preview only").is_none());
    r.open("β.md");
    r.key(CTRL | Modifiers::SHIFT, Key::V);
    assert_eq!(r.app().view(), ViewMode::Preview);
    r.key(CTRL, Key::Backslash);
    assert_eq!(r.app().view(), ViewMode::Split);
}

#[test]
fn both_versions_survive_a_conflict() {
    let mut r = Rig::new(&[("α.md", "αρχικό")]);
    r.open("α.md");
    r.key(CTRL, Key::End);
    r.typed("!");
    // Same length and same modification time as the original.
    let file = r.notes.path().join("α.md");
    let time = fs::metadata(&file).unwrap().modified().unwrap();
    r.write("α.md", "ξένοοο");
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(time)
        .unwrap();
    r.key(CTRL, Key::S);
    assert_eq!(r.app().doc().unwrap().conflict, Some(Conflict::Changed));
    assert_eq!(
        (r.disk("α.md"), r.text()),
        ("ξένοοο".into(), "αρχικό!".into())
    );
    assert_eq!(r.drafts(), 1);
    r.click("Keep both");
    assert_eq!(r.disk("α.md"), "ξένοοο");
    assert_eq!(r.disk("α (copy).md"), "αρχικό!");
    assert_eq!(r.drafts(), 0);
}

#[test]
fn loading_the_other_version_can_be_undone() {
    let mut r = Rig::new(&[("α.md", "ένα")]);
    r.open("α.md");
    r.key(CTRL, Key::End);
    r.typed(" δικό μου");
    r.write("α.md", "ξένο");
    r.key(CTRL, Key::S);
    r.click("Load the file");
    assert_eq!(r.text(), "ξένο");
    assert!(!r.app().doc().unwrap().dirty);
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "ένα δικό μου");
}

#[test]
fn outside_edits_show_up_when_nothing_is_unsaved() {
    let mut r = Rig::new(&[("α.md", "ένα")]);
    r.open("α.md");
    r.write("α.md", "δύο");
    r.app().refresh();
    r.until(|a| a.doc().unwrap().text == "δύο");
    assert!(!r.app().doc().unwrap().dirty);
}

#[test]
fn a_deleted_file_can_be_written_again() {
    let mut r = Rig::new(&[("α.md", "ένα")]);
    r.open("α.md");
    fs::remove_file(r.notes.path().join("α.md")).unwrap();
    r.app().refresh();
    r.until(|a| a.doc().unwrap().conflict == Some(Conflict::Missing));
    r.click("Save it again");
    assert_eq!(r.disk("α.md"), "ένα");
}

#[test]
fn moving_a_parent_keeps_favourites_and_the_open_note() {
    let mut r = Rig::new(&[("α/β/ν.md", "ένα"), ("γ/β/άλλο.md", "x"), ("δ/x.md", "")]);
    r.open("α/β/ν.md");
    r.app().toggle_favorite(Path::new("α/β/ν.md"));
    r.key(CTRL, Key::End);
    r.typed("!");
    // «γ» already has a «β», so nothing may change.
    r.app().move_to(Path::new("α/β"), Path::new("γ"));
    r.steps();
    assert_eq!(r.app().doc().unwrap().path, Path::new("α/β/ν.md"));
    assert_eq!(r.app().places().favorites, [PathBuf::from("α/β/ν.md")]);
    assert_eq!(r.disk("γ/β/άλλο.md"), "x");

    r.app().move_to(Path::new("α/β"), Path::new("δ"));
    r.steps();
    r.typed("?");
    r.key(CTRL, Key::S);
    assert_eq!(r.disk("δ/β/ν.md"), "ένα!?");
    assert!(!r.notes.path().join("α/β").exists());
    // Undo history follows the note.
    r.key(CTRL, Key::Z);
    assert_ne!(r.text(), "ένα!?");

    let mut r = r.restart();
    let new = PathBuf::from("δ/β/ν.md");
    assert_eq!(r.app().places().favorites, std::slice::from_ref(&new));
    assert_eq!(r.app().doc().unwrap().path, new);
}

#[test]
fn saving_never_follows_a_swapped_symlink() {
    let mut r = Rig::new(&[("α/ν.md", "ένα")]);
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("ν.md"), "ένα").unwrap();
    r.open("α/ν.md");
    r.key(CTRL, Key::End);
    r.typed("!");
    fs::rename(r.notes.path().join("α"), r.notes.path().join("παλιό")).unwrap();
    std::os::unix::fs::symlink(outside.path(), r.notes.path().join("α")).unwrap();
    r.key(CTRL, Key::S);
    assert_eq!(
        fs::read_to_string(outside.path().join("ν.md")).unwrap(),
        "ένα"
    );
    assert_eq!(r.text(), "ένα!");
    assert_eq!(r.app().doc().unwrap().conflict, Some(Conflict::Missing));
}

#[test]
fn unsaved_text_is_offered_after_a_crash() {
    let mut r = Rig::new(&[("α.md", "ένα")]);
    r.open("α.md");
    r.key(CTRL, Key::End);
    r.typed(" δύο");
    assert_eq!(r.drafts(), 1);
    // Drop everything without saving.
    let Rig { h, notes, home } = r;
    drop(h);
    let mut r = Rig::start(notes, home);
    assert_eq!((r.text(), r.disk("α.md")), ("ένα".into(), "ένα".into()));
    r.click("Restore");
    assert_eq!(r.text(), "ένα δύο");
    r.key(CTRL, Key::S);
    assert_eq!((r.disk("α.md"), r.drafts()), ("ένα δύο".into(), 0));
}

#[test]
fn failed_saves_keep_the_file_and_the_text() {
    use std::os::unix::fs::PermissionsExt;
    let mut r = Rig::new(&[("α/ν.md", "ένα"), ("β.md", "")]);
    r.open("α/ν.md");
    r.key(CTRL, Key::End);
    r.typed("!");
    let dir = r.notes.path().join("α");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    r.key(CTRL, Key::S);
    let failed = r.app().doc().unwrap().failed.is_some();
    // Another note opens in its own tab; the unsaved one keeps its text.
    r.open("β.md");
    r.open("α/ν.md");
    let still = r.app().doc().unwrap().path.clone();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed);
    assert_eq!(
        (still, r.disk("α/ν.md"), r.text()),
        ("α/ν.md".into(), "ένα".into(), "ένα!".into())
    );
    r.key(CTRL, Key::S);
    assert_eq!(r.disk("α/ν.md"), "ένα!");
}

#[test]
fn notes_and_folders_are_created_and_renamed_by_keyboard() {
    let mut r = Rig::new(&[]);
    r.key(CTRL | Modifiers::SHIFT, Key::N);
    r.typed("Ιδέες");
    r.key(Modifiers::NONE, Key::Enter);
    assert!(r.notes.path().join("Ιδέες").is_dir());
    r.key(CTRL, Key::N);
    r.typed("πρώτη");
    r.key(Modifiers::NONE, Key::Enter);
    assert_eq!(r.app().doc().unwrap().path, Path::new("Ιδέες/πρώτη.md"));
    r.typed("κείμενο");
    r.key(Modifiers::NONE, Key::F2);
    r.typed("δεύτερη");
    r.key(Modifiers::NONE, Key::Enter);
    assert_eq!(r.disk("Ιδέες/δεύτερη.md"), "κείμενο");
    // The same name again is refused and the dialog stays open.
    r.key(CTRL, Key::N);
    r.typed("δεύτερη");
    r.key(Modifiers::NONE, Key::Enter);
    assert!(r.app().dialog_error.is_some());
    assert_eq!(r.disk("Ιδέες/δεύτερη.md"), "κείμενο");
    r.key(Modifiers::NONE, Key::Escape);
    assert!(r.app().dialog.is_none());
}

#[test]
fn the_sidebar_shows_only_folders_that_lead_to_markdown() {
    let mut r = Rig::new(&[
        ("βαθιά/μέσα/ν.md", ""),
        ("κείμενα/κ.txt", ""),
        ("εικόνες/ε.png", ""),
        ("ρίζα.txt", ""),
    ]);
    assert!(r.h.query_by_label("βαθιά").is_some());
    assert!(r.h.query_by_label("ρίζα.txt").is_some());
    for hidden in ["κείμενα", "εικόνες"] {
        assert!(r.h.query_by_label(hidden).is_none());
    }
    // What is hidden can still be found by name.
    r.app().filter = "κ".into();
    r.steps();
    assert!(r.h.query_by_label("κ.txt").is_some());
    r.app().filter.clear();

    // A Markdown file brings its folder, and takes it along when it goes.
    r.write("κείμενα/νέο.md", "");
    r.app().refresh();
    r.until(|a| a.tree.iter().filter(|n| n.markdown).count() == 2);
    assert!(r.h.query_by_label("κείμενα").is_some());
    r.app()
        .move_to(Path::new("κείμενα/νέο.md"), Path::new("βαθιά"));
    r.until(|a| a.tree.iter().filter(|n| n.markdown).count() == 1);
    assert!(r.h.query_by_label("κείμενα").is_none());
}

#[test]
fn a_folder_made_here_stays_in_the_sidebar_while_empty() {
    let mut r = Rig::new(&[("εικόνες/ε.png", ""), ("ν.md", "")]);
    assert!(r.h.query_by_label("εικόνες").is_none());
    // Its parent has to be shown as well.
    r.app().ask_new_folder("εικόνες".into());
    r.steps();
    r.typed("νέος");
    r.key(Modifiers::NONE, Key::Enter);
    r.until(|a| a.tree[0].children.as_ref().is_some_and(|c| !c.is_empty()));
    r.open("ν.md");
    for shown in ["εικόνες", "νέος"] {
        assert!(r.h.query_by_label(shown).is_some());
    }
    r.app()
        .relocate(Path::new("εικόνες/νέος"), Path::new(""), "άλλος")
        .unwrap();
    r.until(|a| a.tree.iter().filter(|n| n.is_dir()).count() == 2);
    assert!(r.h.query_by_label("άλλος").is_some());
    assert!(r.h.query_by_label("εικόνες").is_none());
    // Still empty at the next start, so it is like any other.
    let r = r.restart();
    assert!(r.notes.path().join("άλλος").is_dir());
    assert!(r.h.query_by_label("άλλος").is_none());
}

#[test]
fn trash_asks_first_and_escape_cancels() {
    let mut r = Rig::new(&[("α.md", "ένα")]);
    r.app().selected = Some("α.md".into());
    r.key(Modifiers::NONE, Key::Delete);
    assert_eq!(
        r.app().dialog,
        Some(Dialog::Trash {
            path: "α.md".into()
        })
    );
    // Enter lands on «Άκυρο», the safe button.
    r.key(Modifiers::NONE, Key::Enter);
    assert!(r.app().dialog.is_none());
    assert_eq!(r.disk("α.md"), "ένα");
}

#[test]
fn delete_in_the_editor_is_not_a_file_operation() {
    let mut r = Rig::new(&[("α.md", "ένα")]);
    r.open("α.md");
    r.key(CTRL, Key::Home);
    r.key(Modifiers::NONE, Key::Delete);
    assert!(r.app().dialog.is_none());
    assert_eq!(r.text(), "να");
}

#[test]
fn find_steps_through_matches() {
    let mut r = Rig::new(&[("α.md", "Σημείωση ένα\nσημειωση δύο\nάλλο")]);
    r.open("α.md");
    r.key(CTRL, Key::F);
    r.typed("σημείωση");
    assert_eq!((r.app().find.hits.len(), r.app().find.current), (2, 0));
    r.key(Modifiers::NONE, Key::Enter);
    assert_eq!(r.app().find.current, 1);
    r.key(Modifiers::NONE, Key::Enter);
    assert_eq!(r.app().find.current, 0);
    r.key(Modifiers::SHIFT, Key::Enter);
    assert_eq!(r.app().find.current, 1);
    r.key(Modifiers::SHIFT, Key::Enter);
    assert_eq!(r.app().find.current, 0);
    assert_eq!(r.text(), "Σημείωση ένα\nσημειωση δύο\nάλλο");
    r.key(Modifiers::NONE, Key::Escape);
    assert!(!r.app().find.open);
    r.typed("Χ");
    assert_eq!(r.text(), "Χ ένα\nσημειωση δύο\nάλλο");
}

#[test]
fn unsafe_links_do_nothing() {
    let mut r = Rig::new(&[("α.md", "x"), ("φ/β.md", "y")]);
    r.open("α.md");
    let ctx = r.h.ctx.clone();
    for bad in ["javascript:alert(1)", "file:///etc/passwd", "../../x.md"] {
        r.app().follow(&ctx, bad);
        assert_eq!(r.app().doc().unwrap().path, Path::new("α.md"));
        assert!(r.app().toast.is_some());
    }
    r.app().follow(&ctx, "φ/β.md");
    assert_eq!(r.app().doc().unwrap().path, Path::new("φ/β.md"));
}

#[test]
fn hostile_and_large_notes_render() {
    let evil = "<script>alert(1)</script>\n\n![x](https://example.invalid/a.png)\n\n![y](../../etc/x.png)\n\n[j](javascript:x)\n\n| a | b |\n|---|---|\n| 1 |\n";
    let big = format!("{evil}\n").repeat(400);
    let mut r = Rig::new(&[("evil.md", evil), ("big.md", &big)]);
    for view in [ViewMode::Split, ViewMode::Preview, ViewMode::Editor] {
        r.app().set_view(view);
        r.open("evil.md");
        r.open("big.md");
    }
}

#[test]
fn ime_composition_is_committed_once() {
    use eframe::egui::ImeEvent;
    let mut r = Rig::new(&[("α.md", "")]);
    r.open("α.md");
    r.h.event(Event::Ime(ImeEvent::Commit("ώρα".into())));
    r.steps();
    assert_eq!(r.text(), "ώρα");
}

impl Rig {
    /// The window's close button.
    fn close(&mut self) {
        let id = eframe::egui::ViewportId::ROOT;
        let info = self.h.input_mut().viewports.entry(id).or_default();
        info.events.push(eframe::egui::ViewportEvent::Close);
        self.h.step();
    }
}

#[test]
fn closing_saves_first() {
    let mut r = Rig::new(&[("α.md", "ένα")]);
    r.open("α.md");
    r.key(CTRL, Key::End);
    r.typed("!");
    r.close();
    assert_eq!(r.disk("α.md"), "ένα!");
    assert!(r.app().dialog.is_none());
}

#[test]
fn closing_with_a_conflict_asks_and_keeps_the_text() {
    let mut r = Rig::new(&[("α.md", "ένα")]);
    r.open("α.md");
    r.key(CTRL, Key::End);
    r.typed("!");
    r.write("α.md", "ξένο");
    r.close();
    r.steps();
    assert_eq!(r.app().dialog, Some(Dialog::Quit));
    assert_eq!((r.disk("α.md"), r.drafts()), ("ξένο".into(), 1));
    r.click("Close the app");
    let mut r = r.restart();
    r.click("Restore");
    assert_eq!(r.text(), "ένα!");
}

#[test]
fn motion_runs_and_can_be_switched_off() {
    let thumb = |r: &Rig| {
        let id = eframe::egui::Id::unique("view-thumb");
        r.h.ctx.animate_value_with_time(id, 2.0, 0.15)
    };
    let mut r = Rig::new(&[("α.md", "# Α")]);
    r.open("α.md");
    r.app().set_view(ViewMode::Editor);
    for _ in 0..30 {
        r.h.step();
    }
    r.app().set_view(ViewMode::Preview);
    r.h.step();
    r.h.step();
    let middle = thumb(&r);
    assert!(middle > 0.0 && middle < 2.0, "{middle}");

    r.app().settings.animations = false;
    let ctx = r.h.ctx.clone();
    r.app().apply_look(&ctx);
    r.app().set_view(ViewMode::Editor);
    r.h.step();
    r.h.step();
    let id = eframe::egui::Id::unique("view-thumb");
    assert_eq!(r.h.ctx.animate_value_with_time(id, 0.0, 0.0), 0.0);
}

fn preedit(text: &str) -> Event {
    Event::Ime(eframe::egui::ImeEvent::Preedit {
        text: text.to_owned(),
        active_range_chars: None,
    })
}

fn commit(text: &str) -> Event {
    Event::Ime(eframe::egui::ImeEvent::Commit(text.to_owned()))
}

#[test]
fn unfinished_composition_stays_in_its_own_note() {
    let mut r = Rig::new(&[("α.md", ""), ("β.md", "β")]);
    r.open("α.md");
    r.h.event(preedit("ωρ"));
    r.steps();
    r.open("β.md");
    r.h.event(commit("ώρα"));
    r.steps();
    // Nothing is written anywhere until the user has chosen.
    assert_eq!(
        (r.text(), find(r.app(), "α.md").text.clone()),
        ("β".into(), "ωρ".into())
    );
    r.click("In “α”, where it started");
    assert!(r.app().pending.is_empty());
    assert_eq!(
        (r.text(), find(r.app(), "β.md").text.clone()),
        ("ώρα".into(), "β".into())
    );
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "ωρ");
}

/// A composition left in «α», then two texts arriving in «β».
fn two_ambiguous_texts() -> Rig {
    let mut r = Rig::new(&[("α.md", "<>"), ("β.md", "[]")]);
    r.open("α.md");
    r.key(Modifiers::NONE, Key::ArrowRight);
    r.h.event(preedit("ωρ"));
    r.steps();
    r.open("β.md");
    r.key(Modifiers::NONE, Key::ArrowRight);
    for text in ["1", "2"] {
        r.h.event(commit(text));
        r.steps();
    }
    // Long enough for autosave: neither text may be in a buffer or a file.
    std::thread::sleep(Duration::from_millis(1000));
    r.steps();
    assert_eq!(r.app().pending.len(), 2);
    assert_eq!(
        (texts(&mut r), r.disk("β.md")),
        (("<ωρ>".into(), "[]".into()), "[]".into())
    );
    r
}

fn texts(r: &mut Rig) -> (String, String) {
    (
        find(r.app(), "α.md").text.clone(),
        find(r.app(), "β.md").text.clone(),
    )
}

#[test]
fn ambiguous_texts_wait_in_line_and_keep_their_order() {
    const A: &str = "In “α”, where it started";
    const B: &str = "In “β”";
    for (first, second, a, b) in [
        (B, B, "<ωρ>", "[12]"),
        (A, A, "<12>", "[]"),
        (A, B, "<1>", "[2]"),
        (B, A, "<2>", "[1]"),
        ("Do not write it", B, "<ωρ>", "[2]"),
    ] {
        let mut r = two_ambiguous_texts();
        r.click(first);
        assert_eq!(r.app().pending.len(), 1);
        r.click(second);
        assert_eq!(texts(&mut r), (a.into(), b.into()), "{first} / {second}");
        // Once settled, text goes to the current note without asking again.
        r.h.event(commit("3"));
        r.steps();
        assert!(r.app().pending.is_empty());
    }
}

#[test]
fn ambiguous_texts_can_be_settled_together() {
    for (button, a, b) in [
        ("In “α”, where it started", "<12>", "[]"),
        ("In “β”", "<ωρ>", "[12]"),
    ] {
        let mut r = two_ambiguous_texts();
        r.click("Same for all (2)");
        r.click(button);
        assert!(r.app().pending.is_empty());
        assert_eq!(texts(&mut r), (a.into(), b.into()));
    }
}

#[test]
fn text_typed_while_others_wait_stays_behind_them() {
    let mut r = two_ambiguous_texts();
    // A composition of its own is not ambiguous and is accepted at once.
    r.h.event(preedit("x"));
    r.steps();
    r.h.event(commit("Χ"));
    r.steps();
    assert_eq!((texts(&mut r).1, r.app().pending.len()), ("[Χ]".into(), 2));
    r.click("Same for all (2)");
    r.click("In “β”");
    assert_eq!(texts(&mut r).1, "[12Χ]");
}

#[test]
fn ambiguous_text_survives_its_closed_note_and_blocks_quitting() {
    let mut r = Rig::new(&[("α.md", ""), ("β.md", "β")]);
    r.open("β.md");
    r.open("α.md");
    r.h.event(preedit("ωρ"));
    r.steps();
    r.key(CTRL, Key::S);
    r.key(CTRL, Key::W);
    assert_eq!(ids(r.app()), ["β.md"]);
    r.h.event(commit("ώρα"));
    r.steps();
    r.close();
    r.steps();
    assert_eq!(
        (r.app().pending.len(), r.text(), r.disk("α.md")),
        (1, "β".into(), "ωρ".into())
    );
    assert!(r.h.query_by_label_contains("where it started").is_none());
    r.click("Do not write it");
    assert_eq!((r.app().pending.len(), r.text()), (0, "β".into()));
}

#[test]
fn unfinished_composition_is_not_autosaved() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.open("α.md");
    r.h.event(preedit("ωρ"));
    r.steps();
    std::thread::sleep(Duration::from_millis(1000));
    r.steps();
    assert_eq!(r.disk("α.md"), "");
    r.h.event(commit("ώρα"));
    r.steps();
    r.until(|a| !a.doc().unwrap().dirty);
    assert_eq!(r.disk("α.md"), "ώρα");
}

#[test]
fn a_folder_dropped_on_its_own_subfolder_stays_put() {
    let mut r = Rig::new(&[("α/ν.md", "ένα"), ("α/μέσα/x.md", ""), ("β/y.md", "")]);
    r.open("α/ν.md");
    r.app().toggle_favorite(Path::new("α/ν.md"));
    r.key(CTRL, Key::End);
    r.typed("!");
    let before = r.app().places();
    r.app().move_to(Path::new("α"), Path::new("α/μέσα"));
    r.steps();
    assert_eq!(r.app().places(), before);
    assert_eq!(r.app().doc().unwrap().path, Path::new("α/ν.md"));
    r.app().move_to(Path::new("α"), Path::new("β"));
    r.steps();
    r.typed("?");
    r.key(CTRL, Key::S);
    let mut r = r.restart();
    assert_eq!(r.app().places().favorites, [PathBuf::from("β/α/ν.md")]);
    assert_eq!(
        (r.text(), r.disk("β/α/ν.md")),
        ("ένα!?".into(), "ένα!?".into())
    );
    assert!(!r.notes.path().join("α").exists());
}

#[test]
fn clicking_another_note_while_composing_does_not_repeat_the_text() {
    let mut r = Rig::new(&[("α.md", ""), ("β.md", "")]);
    r.click("α");
    r.h.event(preedit("ωρ"));
    r.steps();
    r.click("β");
    assert_eq!(r.app().doc().unwrap().path, Path::new("β.md"));
    r.h.event(commit("ώρα"));
    r.steps();
    assert_eq!(
        (
            r.text(),
            find(r.app(), "α.md").text.clone(),
            r.app().pending.len()
        ),
        (String::new(), "ωρ".into(), 1)
    );
}

fn ids(app: &NotesApp) -> Vec<String> {
    app.docs
        .iter()
        .map(|d| d.path.display().to_string())
        .collect()
}

fn find<'a>(app: &'a NotesApp, path: &str) -> &'a Doc {
    app.docs.iter().find(|d| d.path == Path::new(path)).unwrap()
}

#[test]
fn late_commits_belong_to_the_note_they_started_in() {
    let mut r = Rig::new(&[("α.md", ""), ("β.md", "")]);
    r.open("α.md");
    r.open("β.md");
    r.key(CTRL, Key::Tab);
    assert_eq!(r.app().doc().unwrap().path, Path::new("α.md"));
    r.h.event(preedit("ωρ"));
    r.steps();
    r.app().cycle(true);
    r.h.step();
    // No editor asks for an input method here, so the backend resets it.
    assert!(r.h.output().platform_output.ime.is_none());
    r.steps();
    std::thread::sleep(Duration::from_millis(500));
    std::thread::sleep(Duration::from_millis(1100));
    r.h.event(commit("ώρα"));
    r.steps();
    // 1.6 s later it still does not slip into the wrong note.
    assert_eq!(
        (r.text(), find(r.app(), "α.md").text.clone()),
        (String::new(), "ωρ".into())
    );
    r.click("In “α”, where it started");
    r.key(CTRL, Key::Tab);

    // A new composition right after a switch is accepted exactly once.
    r.key(CTRL, Key::Tab);
    r.h.event(preedit("να"));
    r.steps();
    r.key(CTRL, Key::Tab);
    r.h.event(preedit("οχ"));
    r.steps();
    r.h.event(commit("όχι"));
    r.steps();
    assert_eq!(r.text(), "όχι");
    r.key(CTRL, Key::Tab);
    // winit announces an empty composition whenever it is switched on.
    r.h.event(preedit(""));
    r.steps();
    assert!(r.text().contains("ώρα") && r.text().contains("να"));
}

#[test]
fn tabs_keep_text_undo_cursor_and_view() {
    let long = "γραμμή\n".repeat(200);
    let mut r = Rig::new(&[("α.md", &long), ("β.md", "δύο"), ("γ.txt", "τρία")]);
    r.open("α.md");
    r.app().set_view(ViewMode::Editor);
    r.key(CTRL, Key::End);
    r.typed("Α");
    for _ in 0..40 {
        r.h.step();
    }
    let scroll = r.app().doc().unwrap().editor_scroll;
    let sel = r.app().doc().unwrap().sel.clone();
    assert!(scroll > 0.9);
    r.open("β.md");
    r.app().set_view(ViewMode::Preview);
    r.open("γ.txt");
    r.typed("Γ");
    r.key(CTRL | Modifiers::SHIFT, Key::Tab);
    assert_eq!(r.app().view(), ViewMode::Preview);
    r.key(CTRL | Modifiers::SHIFT, Key::Tab);
    let doc = r.app().doc().unwrap();
    assert_eq!(
        (doc.path.as_path(), doc.view, doc.sel.clone()),
        (Path::new("α.md"), ViewMode::Editor, sel)
    );
    assert!((doc.editor_scroll - scroll).abs() < 0.01);
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), long);
    // Going left from the first tab comes round to the last one.
    r.key(CTRL | Modifiers::SHIFT, Key::Tab);
    assert_eq!(r.text(), "Γτρία");
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "τρία");
    assert!(!r.text().contains('\t'));
}

/// The scenario from the review: two notes with the same name.
#[test]
fn twins_stay_apart_through_cancel_rename_conflict_and_discard() {
    let mut r = Rig::new(&[("A/n.md", "a"), ("B/n.md", "b")]);
    r.app().toggle_favorite(Path::new("A/n.md"));
    r.open("A/n.md");
    r.typed("1");
    r.open("B/n.md");
    r.typed("2");
    // From the favourites, which come first in the sidebar.
    r.h.get_all_by_label("n").next().unwrap().click();
    r.steps();
    assert_eq!(ids(r.app()), ["A/n.md", "B/n.md"]);
    assert_eq!(r.app().doc().unwrap().path, Path::new("A/n.md"));
    assert!(r.h.query_by_label("Tab: A/n.md").is_some());

    r.click("Close: Tab: B/n.md");
    assert_eq!(
        r.app().dialog,
        Some(Dialog::Close {
            path: "B/n.md".into()
        })
    );
    // Autosave waits while the question is open.
    std::thread::sleep(Duration::from_millis(1000));
    r.steps();
    assert_eq!(r.disk("B/n.md"), "b");
    r.click("Cancel");
    assert_eq!(ids(r.app()), ["A/n.md", "B/n.md"]);
    assert_eq!(
        (
            find(r.app(), "A/n.md").text.clone(),
            find(r.app(), "B/n.md").text.clone()
        ),
        ("1a".into(), "2b".into())
    );

    r.app()
        .relocate(Path::new("B"), Path::new(""), "C")
        .unwrap();
    r.steps();
    assert_eq!(ids(r.app()), ["A/n.md", "C/n.md"]);
    r.click("Tab: C/n.md");
    r.typed("3");
    r.write("C/n.md", "ξένο");
    r.key(CTRL, Key::W);
    r.click("Save");
    assert_eq!(ids(r.app()), ["A/n.md", "C/n.md"]);
    let c = find(r.app(), "C/n.md");
    assert_eq!(
        (c.text.as_str(), c.conflict),
        ("23b", Some(Conflict::Changed))
    );
    assert_eq!(r.disk("C/n.md"), "ξένο");
    assert_eq!(find(r.app(), "A/n.md").text, "1a");

    // Both have a draft; discarding one leaves the other alone.
    r.click("Tab: A/n.md");
    r.typed("9");
    let left = r.drafts();
    r.click("Close: Tab: C/n.md");
    r.click("Do not save");
    assert_eq!(ids(r.app()), ["A/n.md"]);
    assert_eq!((left, r.drafts()), (2, 1));
    assert_eq!(r.disk("C/n.md"), "ξένο");
    // Undo in the remaining tab only ever touches its own text.
    r.key(CTRL, Key::Z);
    r.key(CTRL, Key::Z);
    assert!(r.text().ends_with('a') && !r.text().contains('b'));
}

#[test]
fn closing_a_dirty_tab_with_enter_saves_it() {
    let mut r = Rig::new(&[("α.md", "ένα"), ("β.md", "δύο")]);
    r.open("α.md");
    r.open("β.md");
    r.typed("Χ");
    r.key(CTRL, Key::W);
    r.key(Modifiers::NONE, Key::Enter);
    assert_eq!(
        (ids(r.app()), r.disk("β.md")),
        (vec!["α.md".to_owned()], "Χδύο".into())
    );
    r.key(CTRL, Key::W);
    assert!(r.app().docs.is_empty() && r.app().dialog.is_none());
    r.key(CTRL, Key::W);
    // Reopening starts with a fresh undo history.
    r.open("β.md");
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "Χδύο");
}

#[test]
fn tabs_come_back_after_a_restart() {
    let mut r = Rig::new(&[("α.md", "1"), ("φ/β.txt", "2"), ("γ.md", "3")]);
    for f in ["α.md", "φ/β.txt", "γ.md"] {
        r.open(f);
    }
    r.open("φ/β.txt");
    r.app().move_to(Path::new("φ/β.txt"), Path::new(""));
    r.steps();
    fs::remove_file(r.notes.path().join("α.md")).unwrap();
    let mut r = r.restart();
    assert_eq!(ids(r.app()), ["β.txt", "γ.md"]);
    assert_eq!(r.app().doc().unwrap().path, Path::new("β.txt"));
}

#[test]
fn every_tab_is_saved_and_watched() {
    let mut r = Rig::new(&[("α.md", "1"), ("β.md", "2"), ("γ.md", "3")]);
    r.open("α.md");
    r.typed("Χ");
    r.open("β.md");
    r.typed("Χ");
    r.open("γ.md");
    r.until(|a| a.docs.iter().all(|d| !d.dirty));
    assert_eq!((r.disk("α.md"), r.disk("β.md")), ("Χ1".into(), "Χ2".into()));
    r.write("α.md", "έξω");
    r.app().refresh();
    r.until(|a| find(a, "α.md").text == "έξω");
    assert_eq!(r.app().doc().unwrap().path, Path::new("γ.md"));
    // Closing the window saves the tabs in the background too.
    r.click("Tab: β.md");
    r.typed("Υ");
    r.click("Tab: γ.md");
    r.close();
    assert!(r.disk("β.md").contains('Υ'));
}

#[test]
fn closing_tabs_picks_a_sensible_neighbour() {
    let mut r = Rig::new(&[("α/1.md", ""), ("β.md", "β"), ("α/2.md", "")]);
    for f in ["α/1.md", "β.md", "α/2.md"] {
        r.open(f);
    }
    r.app().close(0);
    assert_eq!(ids(r.app()), ["β.md", "α/2.md"]);
    assert_eq!(r.app().doc().unwrap().path, Path::new("α/2.md"));
    r.app().close(1);
    r.steps();
    assert_eq!(r.text(), "β");
}

#[test]
fn abandoned_composition_is_not_typed_over() {
    let mut r = Rig::new(&[("α.md", ""), ("β.md", "")]);
    r.open("α.md");
    r.h.event(preedit("ωρ"));
    r.steps();
    r.open("β.md");
    r.open("α.md");
    r.typed("!");
    assert_eq!(r.text(), "ωρ!");
}

#[test]
fn settings_without_tabs_reopen_the_last_note() {
    let mut r = Rig::new(&[("α.md", "1")]);
    r.app().edit_places(|p| p.last = Some("α.md".into()));
    let mut r = r.restart();
    assert_eq!(ids(r.app()), ["α.md"]);
}

#[test]
fn a_rename_cannot_create_two_tabs_for_one_path() {
    let mut r = Rig::new(&[
        ("a.md", "a"),
        ("b.md", "b"),
        ("φ/x.md", "1"),
        ("γ/x.md", "2"),
    ]);
    r.open("a.md");
    r.open("b.md");
    r.typed("!");
    fs::remove_file(r.notes.path().join("b.md")).unwrap();
    r.key(CTRL, Key::S);
    assert_eq!(r.app().doc().unwrap().conflict, Some(Conflict::Missing));
    assert!(
        r.app()
            .relocate(Path::new("a.md"), Path::new(""), "b.md")
            .is_err()
    );
    assert_eq!(ids(r.app()), ["a.md", "b.md"]);
    assert_eq!((r.disk("a.md"), r.text()), ("a".into(), "!b".into()));
    // Nor can a new note take over the path.
    r.app().ask(Dialog::NewNote {
        dir: "".into(),
        name: "b".into(),
        markdown: true,
    });
    let ctx = r.h.ctx.clone();
    r.app().confirm(&ctx);
    assert!(r.app().dialog_error.is_some() && !r.notes.path().join("b.md").exists());
    r.app().dialog = None;

    // The same for a folder whose files are open in tabs.
    r.open("γ/x.md");
    fs::remove_dir_all(r.notes.path().join("γ")).unwrap();
    assert!(
        r.app()
            .relocate(Path::new("φ"), Path::new(""), "γ")
            .is_err()
    );
    assert_eq!(r.disk("φ/x.md"), "1");
}

/// Leave an unsaved draft for `file` behind, as a crash would.
fn crash(mut r: Rig, file: &str) -> Rig {
    r.open(file);
    r.typed("!");
    assert_eq!(r.drafts(), 1);
    let Rig { h, notes, home } = r;
    drop(h);
    Rig::start(notes, home)
}

#[test]
fn recovery_on_offer_follows_a_rename() {
    for open in [true, false] {
        let mut r = crash(Rig::new(&[("φ/a.md", "ένα")]), "φ/a.md");
        assert!(r.app().doc().unwrap().recovery.is_some());
        if !open {
            r.key(CTRL, Key::W);
        }
        r.app()
            .relocate(Path::new("φ/a.md"), Path::new("φ"), "b.md")
            .unwrap();
        r.app()
            .relocate(Path::new("φ"), Path::new(""), "χ")
            .unwrap();
        let mut r = r.restart();
        r.open("χ/b.md");
        r.click("Restore");
        assert_eq!(r.text(), "!ένα");
        r.key(CTRL, Key::S);
        assert_eq!((r.disk("χ/b.md"), r.drafts()), ("!ένα".into(), 0));
    }
}

#[test]
fn a_failed_rename_leaves_the_recovery_where_it_was() {
    let mut r = crash(Rig::new(&[("a.md", "ένα"), ("b.md", "β")]), "a.md");
    assert!(
        r.app()
            .relocate(Path::new("a.md"), Path::new(""), "b.md")
            .is_err()
    );
    let mut r = r.restart();
    assert_eq!(r.app().doc().unwrap().recovery.as_deref(), Some("!ένα"));
    assert_eq!(r.drafts(), 1);
}

#[test]
fn keeping_both_versions_does_not_drop_an_unanswered_recovery() {
    let mut r = crash(Rig::new(&[("a.md", "ένα")]), "a.md");
    r.typed("?");
    r.write("a.md", "ξένο");
    r.key(CTRL, Key::S);
    r.click("Keep both");
    assert_eq!(r.disk("a (copy).md"), "?ένα");
    r.open("a.md");
    assert_eq!(r.app().doc().unwrap().recovery.as_deref(), Some("!ένα"));
}

#[test]
fn a_replaced_workspace_keeps_the_text_and_writes_nothing() {
    let base = tempfile::tempdir().unwrap();
    let mut r = Rig::new(&[("a.md", "same")]);
    r.open("a.md");
    r.typed("!");
    let root = r.notes.path().to_owned();
    let aside = base.path().join("aside");
    fs::rename(&root, &aside).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.md"), "same").unwrap();
    r.key(CTRL, Key::S);
    assert_eq!((r.disk("a.md"), r.text()), ("same".into(), "!same".into()));
    assert!(r.app().doc().unwrap().failed.is_some());
    assert_eq!(r.drafts(), 1);
}

#[test]
fn a_rejected_text_leaves_what_was_already_visible() {
    let mut r = two_ambiguous_texts();
    assert_eq!((r.disk("α.md"), r.drafts()), ("<>".into(), 1));
    r.click("Same for all (2)");
    r.click("Do not write it");
    r.steps();
    // Nothing is in doubt any more, so the note is saved as it is shown.
    assert_eq!(
        (r.disk("α.md"), r.disk("β.md")),
        ("<ωρ>".into(), "[]".into())
    );
}

#[test]
fn notes_that_differ_only_in_extension_are_both_offered() {
    let mut r = Rig::new(&[("a.md", ""), ("a.txt", "")]);
    r.open("a.md");
    r.h.event(preedit("α"));
    r.steps();
    r.open("a.txt");
    r.h.event(commit("ά"));
    r.steps();
    assert!(r.h.query_by_label("In “a.md”, where it started").is_some());
    r.click("In “a.txt”");
    assert_eq!(r.text(), "ά");
    assert_eq!(find(r.app(), "a.md").text, "α");
}

#[test]
fn a_note_over_the_limit_keeps_its_text_and_file() {
    let mut r = Rig::new(&[("a.md", "ένα")]);
    r.open("a.md");
    let big = "x\n".repeat(crate::store::MAX_NOTE_BYTES as usize / 2 + 1);
    let doc = r.app().doc_mut().unwrap();
    doc.text = big.clone();
    doc.dirty = true;
    assert!(!r.app().flush());
    let doc = r.app().doc().unwrap();
    assert!(doc.dirty && doc.failed.is_some() && doc.text == big);
    assert_eq!((r.disk("a.md"), r.drafts()), ("ένα".into(), 1));
    // Back under the limit it saves again.
    r.app().doc_mut().unwrap().text = "μικρό".into();
    assert!(r.app().flush());
    assert_eq!((r.disk("a.md"), r.drafts()), ("μικρό".into(), 0));
}

/// Two notes with a recovery on offer each, and only `a.md` in a tab.
fn two_recoveries() -> Rig {
    let mut r = Rig::new(&[("a.md", "A"), ("b.md", "B"), ("φ/x.md", "")]);
    r.open("a.md");
    r.typed("1");
    let mut r = {
        r.open("b.md");
        r.typed("2");
        assert_eq!(r.drafts(), 2);
        let Rig { h, notes, home } = r;
        drop(h);
        Rig::start(notes, home)
    };
    r.open("b.md");
    r.key(CTRL, Key::W);
    assert_eq!(ids(r.app()), ["a.md"]);
    r
}

fn both_are_offered(r: Rig) {
    let mut r = r.restart();
    for (file, text) in [("a.md", "1A"), ("b.md", "2B")] {
        r.open(file);
        assert_eq!(r.app().doc().unwrap().recovery.as_deref(), Some(text));
    }
    assert_eq!(r.drafts(), 2);
}

#[test]
fn a_refused_rename_leaves_both_recoveries_on_offer() {
    let mut r = two_recoveries();
    let top = Path::new("");
    assert!(r.app().relocate(Path::new("a.md"), top, "b.md").is_err());
    both_are_offered(r);
}

/// The name looks free here, so this one fails only in the move itself.
#[test]
fn a_rename_that_fails_late_leaves_both_recoveries_on_offer() {
    let mut r = two_recoveries();
    let file = |r: &Rig, name: &str| r.notes.path().join(name);
    fs::rename(file(&r, "b.md"), file(&r, "kept")).unwrap();
    std::os::unix::fs::symlink("kept", file(&r, "b.md")).unwrap();
    let top = Path::new("");
    assert!(r.app().relocate(Path::new("a.md"), top, "b.md").is_err());
    fs::rename(file(&r, "kept"), file(&r, "b.md")).unwrap();
    assert_eq!((r.disk("a.md"), r.disk("b.md")), ("A".into(), "B".into()));
    both_are_offered(r);
}

/// The strip from left to right, with `+` for the tab without a note and
/// brackets around the one shown.
fn strip(r: &mut Rig) -> String {
    let app = r.app();
    let name = |t: &Option<usize>| match t {
        Some(i) => app.docs[*i].path.display().to_string(),
        None => "+".to_owned(),
    };
    let shown = |t: &Option<usize>| match t {
        Some(i) => *i == app.active,
        None => app.on_home(),
    };
    let tabs = app.tabs();
    assert!(tabs.iter().filter(|t| shown(t)).count() == usize::from(!tabs.is_empty()));
    let tabs = tabs.iter().map(|t| match shown(t) {
        true => format!("[{}]", name(t)),
        false => name(t),
    });
    tabs.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_new_tab_sits_beside_the_current_one_and_can_be_left_and_closed() {
    let mut r = Rig::new(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    for file in ["a.md", "b.md", "c.md"] {
        r.open(file);
    }
    r.open("a.md");
    r.key(CTRL, Key::T);
    assert_eq!(strip(&mut r), "a.md [+] b.md c.md");
    assert!(r.h.query_by_label("Tab without a note").is_some());
    // There is only ever one.
    r.key(CTRL, Key::T);
    assert_eq!(strip(&mut r), "a.md [+] b.md c.md");
    r.key(CTRL, Key::Tab);
    assert_eq!(strip(&mut r), "a.md + [b.md] c.md");
    r.key(CTRL | Modifiers::SHIFT, Key::Tab);
    assert_eq!(strip(&mut r), "a.md [+] b.md c.md");
    r.key(CTRL | Modifiers::SHIFT, Key::Tab);
    assert_eq!(strip(&mut r), "[a.md] + b.md c.md");
    r.click("New tab (Ctrl+T)");
    assert_eq!(strip(&mut r), "a.md [+] b.md c.md");

    // Closing it shows its neighbour and touches no note.
    r.key(CTRL, Key::W);
    assert_eq!(strip(&mut r), "a.md [b.md] c.md");
    r.typed("!");
    assert_eq!(texts_of(&mut r), ["a", "!b", "c"]);

    // Notes come and go around it.
    r.key(CTRL, Key::T);
    assert_eq!(strip(&mut r), "a.md b.md [+] c.md");
    r.app().close(0);
    r.steps();
    assert_eq!(strip(&mut r), "b.md [+] c.md");
    r.app().close(1);
    r.steps();
    assert_eq!(strip(&mut r), "b.md [+]");
    r.key(CTRL, Key::S);
    r.key(CTRL, Key::Tab);
    r.key(CTRL, Key::S);
    r.key(CTRL, Key::W);
    assert_eq!(strip(&mut r), "[+]");
    r.key(CTRL, Key::W);
    assert_eq!(strip(&mut r), "");
    // Ctrl+W again, with nothing left to close.
    r.key(CTRL, Key::W);
    r.key(CTRL, Key::T);
    assert_eq!(strip(&mut r), "[+]");
}

fn texts_of(r: &mut Rig) -> Vec<String> {
    r.app().docs.iter().map(|d| d.text.clone()).collect()
}

#[test]
fn the_new_tab_becomes_the_note_that_is_chosen() {
    let mut r = Rig::new(&[("a.md", "a"), ("φ/b.md", "b"), ("c.md", "c")]);
    r.open("c.md");
    r.key(CTRL, Key::W);
    r.open("a.md");
    r.open("φ/b.md");
    r.typed("!");
    r.key(CTRL, Key::T);
    // An open note is shown in the tab it has, with its unsaved text.
    r.click("Open: φ/b.md");
    assert_eq!(strip(&mut r), "a.md [φ/b.md]");
    assert_eq!(r.text(), "!b");
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "b");
    // The same from the recent ones, if it happens to be open.
    r.key(CTRL, Key::T);
    r.click("Recent: a.md");
    assert_eq!(strip(&mut r), "[a.md] φ/b.md");
    // Any other opens in place.
    r.key(CTRL, Key::T);
    r.click("Recent: c.md");
    assert_eq!(strip(&mut r), "a.md [c.md] φ/b.md");
    // From the sidebar too, also when the new tab is only in the background.
    r.key(CTRL, Key::T);
    r.key(CTRL, Key::Tab);
    assert_eq!(strip(&mut r), "a.md c.md + [φ/b.md]");
    r.app().open(Path::new("a.md"));
    r.steps();
    assert_eq!(strip(&mut r), "[a.md] c.md + φ/b.md");
}

#[test]
fn a_new_note_starts_from_the_keyboard_in_a_new_tab() {
    let mut r = Rig::new(&[("a.md", "a")]);
    r.open("a.md");
    r.key(CTRL, Key::T);
    r.key(Modifiers::NONE, Key::Enter);
    assert!(matches!(r.app().dialog, Some(Dialog::NewNote { .. })));
    r.typed("νέα");
    r.key(Modifiers::NONE, Key::Enter);
    assert_eq!(strip(&mut r), "a.md [νέα.md]");
    r.typed("x");
    assert_eq!(texts_of(&mut r), ["a", "x"]);
}

/// With the new tab showing, no key may reach a note that is out of sight.
#[test]
fn keys_in_a_new_tab_do_not_touch_the_notes() {
    let mut r = Rig::new(&[("a.md", "ένα\nδύο"), ("b.md", "b")]);
    r.open("b.md");
    r.open("a.md");
    r.key(CTRL, Key::A);
    r.key(CTRL, Key::T);
    r.typed("x");
    for key in [
        Key::B,
        Key::I,
        Key::K,
        Key::S,
        Key::F,
        Key::X,
        Key::Z,
        Key::Backslash,
    ] {
        r.key(CTRL, key);
    }
    r.key(ALT, Key::ArrowUp);
    r.key(ALT | Modifiers::SHIFT, Key::ArrowDown);
    r.key(CTRL | Modifiers::SHIFT, Key::V);
    for key in [Key::Delete, Key::Backspace, Key::F2, Key::F3, Key::PageDown] {
        r.key(Modifiers::NONE, key);
    }
    assert_eq!(texts_of(&mut r), ["b", "ένα\nδύο"]);
    assert!(r.app().dialog.is_none());
    assert_eq!(strip(&mut r), "b.md a.md [+]");
    // Back in the note, its selection is still there.
    r.key(CTRL | Modifiers::SHIFT, Key::Tab);
    assert_eq!(r.app().selection(), 0..7);
}

/// Fast keys, a line break and deleting: the text is always right at once, and
/// the caret ends exactly where the real cursor is.
#[test]
fn the_caret_keeps_up_with_fast_typing_and_line_breaks() {
    let mut r = Rig::new(&[("a.txt", "")]);
    r.open("a.txt");
    std::thread::sleep(Duration::from_millis(200));
    r.steps();
    let start = painted_caret(&r).unwrap();
    for (i, c) in "γρήγορα".chars().enumerate() {
        r.h.event(Event::Text(c.into()));
        r.h.step();
        assert_eq!(r.app().selection(), i + 1..i + 1);
        assert!(r.app().caret.gliding());
    }
    // A new line is no place to glide to.
    r.h.key_press(Key::Enter);
    r.h.step();
    assert_eq!(painted_caret(&r), Some(start));
    r.h.key_press(Key::Backspace);
    r.h.step();
    assert_eq!(r.text(), "γρήγορα");
    assert!(!r.app().caret.gliding());
    let end = painted_caret(&r).unwrap();
    for _ in 0..7 {
        r.h.key_press(Key::Backspace);
        r.h.step();
        assert!(painted_caret(&r).unwrap() <= end);
    }
    for _ in 0..8 {
        r.h.step();
    }
    assert_eq!((r.text(), painted_caret(&r)), (String::new(), Some(start)));
}

#[test]
fn a_new_tab_keeps_unsaved_text_safe() {
    let mut r = Rig::new(&[("a.md", "a"), ("b.md", "b")]);
    r.open("a.md");
    r.typed("1");
    r.key(CTRL, Key::T);
    r.until(|a| !a.docs[0].dirty);
    assert_eq!(r.disk("a.md"), "1a");

    // A failed save brings the note forward when the window is closed.
    r.key(CTRL, Key::Tab);
    r.typed("2");
    r.write("a.md", "ξένο");
    r.key(CTRL, Key::S);
    r.key(CTRL, Key::T);
    r.close();
    r.steps();
    assert_eq!(r.app().dialog, Some(Dialog::Quit));
    assert_eq!(strip(&mut r), "[a.md] +");
    assert_eq!((r.text(), r.drafts()), ("12a".into(), 1));
}

#[test]
fn a_composition_left_for_a_new_tab_waits_for_the_user() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.open("α.md");
    r.h.event(preedit("ωρ"));
    r.steps();
    r.key(CTRL, Key::T);
    r.h.event(commit("ώρα"));
    r.steps();
    assert_eq!(
        (r.app().pending.len(), texts_of(&mut r)),
        (1, vec!["ωρ".into()])
    );
    r.click("In “α”, where it started");
    assert_eq!((strip(&mut r), r.text()), ("[α.md] +".into(), "ώρα".into()));
}

fn recents(r: &mut Rig) -> Vec<String> {
    let recent = r.app().recent_notes();
    recent.iter().map(|p| p.display().to_string()).collect()
}

#[test]
fn recent_notes_follow_the_files_and_stay_with_their_folder() {
    let mut r = Rig::new(&[("a.md", ""), ("φ/b.md", ""), ("c.txt", ""), ("d.md", "")]);
    r.key(CTRL, Key::T);
    assert!(r.h.query_by_label_contains("Recent: ").is_none());
    for file in ["a.md", "φ/b.md", "c.txt", "a.md"] {
        r.open(file);
    }
    assert_eq!(recents(&mut r), ["a.md", "c.txt", "φ/b.md"]);
    r.app()
        .relocate(Path::new("φ"), Path::new(""), "χ")
        .unwrap();
    r.app()
        .relocate(Path::new("a.md"), Path::new("χ"), "a.md")
        .unwrap();
    r.until(|a| a.recent_notes().len() == 3);
    assert_eq!(recents(&mut r), ["χ/a.md", "c.txt", "χ/b.md"]);

    // A closed note stays on the list, a deleted one does not.
    r.key(CTRL, Key::W);
    fs::remove_file(r.notes.path().join("c.txt")).unwrap();
    r.app().refresh();
    r.until(|a| a.recent_notes().len() == 2);
    assert_eq!(recents(&mut r), ["χ/a.md", "χ/b.md"]);

    let mut r = r.restart();
    assert_eq!(recents(&mut r), ["χ/a.md", "χ/b.md"]);
    // A folder with the name of a note is not that note.
    let b = r.notes.path().join("χ/b.md");
    fs::remove_file(&b).unwrap();
    fs::create_dir(&b).unwrap();
    r.app().refresh();
    r.until(|a| a.recent_notes().len() == 1);
    assert_eq!(recents(&mut r), ["χ/a.md"]);
    fs::remove_dir(&b).unwrap();
    fs::write(&b, "").unwrap();
    r.app().refresh();
    r.until(|a| a.recent_notes().len() == 2);
    // Another folder has its own.
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join("χ.md"), "").unwrap();
    r.app().open_workspace(other.path());
    r.until(|a| a.scanned);
    assert!(recents(&mut r).is_empty());
    let first = r.notes.path().to_owned();
    r.app().open_workspace(&first);
    r.until(|a| a.scanned);
    assert_eq!(recents(&mut r), ["χ/a.md", "χ/b.md"]);
}

#[test]
fn a_new_tab_is_not_reopened_and_does_not_forget_the_last_note() {
    let mut r = Rig::new(&[("a.md", ""), ("b.md", "")]);
    r.open("a.md");
    r.open("b.md");
    r.key(CTRL, Key::T);
    let mut r = r.restart();
    assert_eq!(strip(&mut r), "a.md [b.md]");
    // With every note closed, nothing comes back.
    r.key(CTRL, Key::T);
    r.app().close(0);
    r.app().close(0);
    r.steps();
    let mut r = r.restart();
    assert_eq!(strip(&mut r), "");
}

/// Horizontal place of the caret as painted, if it is lit. Nothing else is an
/// upright line of its width. (Its colour changes while a tab fades in.)
fn painted_caret(r: &Rig) -> Option<f32> {
    let width = r.h.ctx.global_style().visuals.text_cursor.stroke.width;
    r.h.output().shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::LineSegment {
            points: [a, b],
            stroke,
        } if stroke.width == width && a.x == b.x && stroke.color.a() > 0 => Some(a.x),
        _ => None,
    })
}

#[test]
fn the_caret_glides_while_typing_and_then_rests() {
    let mut r = Rig::new(&[("a.md", "αβγ\nδ"), ("b.txt", "")]);
    r.open("b.txt");
    r.open("a.md");
    // Let the tab fade in and the panes settle, which makes the caret snap.
    std::thread::sleep(Duration::from_millis(200));
    for _ in 0..5 {
        r.steps();
    }
    let start = painted_caret(&r).unwrap();
    // The empty event is what some systems send along with ordinary keys.
    r.h.event(preedit(""));
    r.h.event(Event::Text("ω".into()));
    r.h.step();
    // The text and the real cursor are there at once; only the line is late.
    assert_eq!((r.text(), r.app().selection()), ("ωαβγ\nδ".into(), 1..1));
    let mut seen = vec![start];
    for _ in 0..12 {
        seen.push(painted_caret(&r).unwrap());
        r.h.step();
    }
    let end = *seen.last().unwrap();
    assert!(end > start + 5.0, "{seen:?}");
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert!(seen[1] > start && seen[1] < end, "{seen:?}");
    assert!(!r.app().caret.gliding());
    // At rest nothing asks for the next frame, except to blink.
    let wait = r.h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(wait > Duration::from_millis(50), "{wait:?}");

    // Moving with the keys, changing tabs and leaving the editor all snap.
    r.h.key_press(Key::ArrowLeft);
    r.h.step();
    r.h.step();
    assert_eq!(painted_caret(&r), Some(start));
    r.key(CTRL, Key::Tab);
    assert_eq!(painted_caret(&r), Some(start));
    r.key(CTRL, Key::T);
    assert_eq!(painted_caret(&r), None);
}

#[test]
fn the_caret_does_not_glide_for_an_input_method_or_without_animations() {
    let mut r = Rig::new(&[("a.md", "")]);
    r.open("a.md");
    r.h.event(preedit("ω"));
    r.h.step();
    assert!(!r.app().caret.gliding());
    r.h.event(commit("ώρα"));
    r.h.step();
    assert!(!r.app().caret.gliding() && painted_caret(&r).is_some());
    // Also when it sends text without composing first.
    r.h.event(commit("ς"));
    r.h.step();
    assert!(!r.app().caret.gliding());
    r.key(Modifiers::NONE, Key::Backspace);
    r.app().settings.animations = false;
    r.h.event(Event::Text("x".into()));
    r.h.step();
    assert_eq!(r.text(), "ώραx");
    assert!(!r.app().caret.gliding() && painted_caret(&r).is_some());
}

/// Texts that arrived over different tabs do not share an answer, and none is
/// ever dropped unless the user says so.
#[test]
fn ambiguous_texts_with_different_choices_are_asked_one_by_one() {
    let mut r = Rig::new(&[("α.md", ""), ("β.md", "")]);
    r.open("α.md");
    r.h.event(preedit("α"));
    r.steps();
    r.open("β.md");
    for text in ["1", "2"] {
        r.h.event(commit(text));
        r.steps();
    }
    r.key(CTRL, Key::T);
    for text in ["3", "4"] {
        r.h.event(commit(text));
        r.steps();
    }
    r.click("Same for the first 2 of 4");
    r.click("In “β”");
    assert_eq!(texts(&mut r), ("α".into(), "12".into()));
    // Nothing was shown when these arrived, so only the origin is offered.
    assert!(r.h.query_by_label("In “β”").is_none());
    let ctx = r.h.ctx.clone();
    r.app().settle_pending(&ctx, Place::Here, true);
    assert_eq!(r.app().pending.len(), 2);
    r.click("Same for all (2)");
    r.click("In “α”, where it started");
    assert_eq!(texts(&mut r), ("34".into(), "12".into()));
    assert!(r.app().pending.is_empty());
}

const SIDE: &str = "Sidebar width";
const SPLIT: &str = "Border between text and preview";

/// The test window has a margin around the app. Places are measured from
/// where the app begins.
const EDGE: f32 = 8.0;

fn at(x: f32) -> egui::Pos2 {
    egui::pos2(x + EDGE, 400.0)
}

/// Where a divider stands, if it can be dragged.
fn edge(r: &Rig, name: &str) -> Option<f32> {
    let found = r.h.query_by_label(name)?;
    Some(found.rect().left() + 3.0 - EDGE)
}

fn press(r: &mut Rig, x: f32) {
    r.h.hover_at(at(x));
    r.h.step();
    r.h.drag_at(at(x));
    r.h.step();
}

fn release(r: &mut Rig, x: f32) {
    r.h.drop_at(at(x));
    r.steps();
}

fn pull(r: &mut Rig, name: &str, by: f32) {
    let from = edge(r, name).unwrap();
    press(r, from);
    r.h.hover_at(at(from + by));
    r.h.step();
    release(r, from + by);
}

fn double_click(r: &mut Rig, name: &str) {
    let x = edge(r, name).unwrap();
    for _ in 0..2 {
        r.h.drag_at(at(x));
        r.h.step();
        r.h.event(Event::PointerButton {
            pos: at(x),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        r.h.step();
    }
    r.steps();
}

fn resize(r: &mut Rig, width: f32, height: f32) {
    r.h.set_size(Vec2::new(width + 2.0 * EDGE, height + 2.0 * EDGE));
    r.steps();
}

/// Let animations run out.
fn settle(r: &mut Rig) {
    for _ in 0..20 {
        r.h.step();
    }
}

#[test]
fn the_middle_divider_follows_the_pointer_at_once() {
    let mut r = Rig::new(&[("α.md", "# Α\n\nκείμενο")]);
    r.open("α.md");
    let start = edge(&r, SPLIT).unwrap();
    // Taken off its centre: it moves with the pointer, not under it.
    press(&mut r, start + 4.0);
    assert_eq!(edge(&r, SPLIT), Some(start));
    for by in [1.0, 2.0, 40.0, -70.0] {
        r.h.hover_at(at(start + 4.0 + by));
        r.h.step();
        assert_eq!(edge(&r, SPLIT), Some(start + by));
        let icon = r.h.output().platform_output.cursor_icon;
        assert_eq!(icon, egui::CursorIcon::ResizeHorizontal);
    }
    // Past the limit it waits there, until the pointer is back.
    r.h.hover_at(at(-500.0));
    r.h.step();
    let least = edge(&r, SPLIT).unwrap();
    assert_eq!(least - edge(&r, SIDE).unwrap(), 200.0);
    r.h.hover_at(at(least + 4.0 + 10.0));
    r.h.step();
    assert_eq!(edge(&r, SPLIT), Some(least + 10.0));
    release(&mut r, least + 14.0);
    assert_eq!(edge(&r, SPLIT), Some(least + 10.0));
    // Let go, it stays.
    r.h.hover_at(at(900.0));
    r.steps();
    assert_eq!(edge(&r, SPLIT), Some(least + 10.0));
}

#[test]
fn the_split_is_kept_across_views_tabs_windows_and_restarts() {
    let mut r = Rig::new(&[("α.md", "# Α"), ("β.md", "# Β"), ("γ.txt", "γ")]);
    r.open("α.md");
    pull(&mut r, SPLIT, 120.0);
    let split = r.app().settings.split;
    assert!((split - (0.5 + 120.0 / 824.0)).abs() < 0.002, "{split}");
    let place = edge(&r, SPLIT);

    r.open("β.md");
    assert_eq!(edge(&r, SPLIT), place);
    r.open("γ.txt");
    assert_eq!(edge(&r, SPLIT), None);
    r.open("α.md");
    for view in [ViewMode::Preview, ViewMode::Editor] {
        r.app().set_view(view);
        settle(&mut r);
        assert_eq!(edge(&r, SPLIT), None);
        r.app().set_view(ViewMode::Split);
        settle(&mut r);
        assert_eq!(edge(&r, SPLIT), place);
    }
    // A small window has to move it, but that is not what the user asked for.
    resize(&mut r, 680.0, 420.0);
    let part = |r: &Rig| {
        let (side, split) = (edge(r, SIDE).unwrap(), edge(r, SPLIT).unwrap());
        (split - side, split)
    };
    let (editor, x) = part(&r);
    assert!(editor >= 126.0 && 680.0 - x >= 126.0, "{editor} {x}");
    // Neither is taking hold of it without moving.
    press(&mut r, x);
    release(&mut r, x);
    assert_eq!(r.app().settings.split, split);
    resize(&mut r, 1600.0, 900.0);
    let (editor, _) = part(&r);
    assert!((editor / 1340.0 - split).abs() < 0.001);
    resize(&mut r, 1084.0, 684.0);
    assert_eq!(edge(&r, SPLIT), place);

    let mut r = r.restart();
    settle(&mut r);
    assert_eq!(r.app().settings.split, split);
    assert_eq!(edge(&r, SPLIT), place);
    double_click(&mut r, SPLIT);
    assert_eq!(edge(&r, SPLIT), Some(260.0 + 412.0));
    let mut r = r.restart();
    assert_eq!(r.app().settings.split, 0.5);
}

#[test]
fn the_sidebar_is_resized_within_limits_and_remembered() {
    let mut r = Rig::new(&[("α.md", "# Α")]);
    r.open("α.md");
    assert_eq!(edge(&r, SIDE), Some(260.0));
    pull(&mut r, SIDE, 70.0);
    assert_eq!(edge(&r, SIDE), Some(330.0));
    // The panes share what is left as before.
    assert_eq!(edge(&r, SPLIT), Some(330.0 + 377.0));
    let r = r.restart();
    assert_eq!(edge(&r, SIDE), Some(330.0));
    let mut r = r;
    pull(&mut r, SIDE, 500.0);
    assert_eq!(edge(&r, SIDE), Some(460.0));
    // Pulling it all the way in does not hide it by accident.
    pull(&mut r, SIDE, -900.0);
    assert_eq!(edge(&r, SIDE), Some(190.0));
    assert!(r.app().settings.sidebar);
    double_click(&mut r, SIDE);
    assert_eq!(edge(&r, SIDE), Some(260.0));
    pull(&mut r, SIDE, 200.0);
    resize(&mut r, 680.0, 420.0);
    assert_eq!(edge(&r, SIDE), Some(360.0));
    resize(&mut r, 1084.0, 684.0);
    assert_eq!(edge(&r, SIDE), Some(460.0));
}

#[test]
fn the_sidebar_slides_away_and_comes_back_as_it_was() {
    let names: Vec<String> = (0..60).map(|i| format!("φ/{i:02}.md")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "# Α")).collect();
    let mut r = Rig::new(&files);
    r.click("φ");
    r.open("φ/00.md");
    pull(&mut r, SIDE, 60.0);
    settle(&mut r);
    // Scroll the tree.
    r.h.hover_at(at(100.0));
    r.h.event(Event::MouseWheel {
        source: egui::MouseWheelSource::Wheel,
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    settle(&mut r);
    settle(&mut r);
    let row = |r: &Rig| r.h.get_by_label("20").rect();
    let before = row(&r);
    let tabs = r.app().tabs().len();

    r.h.key_press_modifiers(CTRL | Modifiers::SHIFT, Key::E);
    r.h.step();
    r.h.step();
    // On its way: moved as a whole, not squeezed.
    let moving = row(&r);
    assert!(moving.left() < before.left() && moving.left() > before.left() - 320.0);
    assert!((moving.width() - before.width()).abs() < 1.0);
    settle(&mut r);
    assert!(r.h.query_by_label("20").is_none());
    assert_eq!(edge(&r, SIDE), None);
    assert!(!r.app().settings.sidebar);
    // The note has all the room, and the button is still there.
    assert_eq!(edge(&r, SPLIT), Some(542.0));

    let r = r.restart();
    let mut r = r;
    settle(&mut r);
    assert_eq!(edge(&r, SIDE), None);
    r.click("Show sidebar (Ctrl+Shift+E)");
    settle(&mut r);
    assert_eq!(edge(&r, SIDE), Some(320.0));
    assert_eq!(r.app().tabs().len(), tabs);
    assert!(
        r.h.query_by_label("20").is_some(),
        "the folder is still open"
    );
}

#[test]
fn the_tree_keeps_its_place_while_hidden() {
    let names: Vec<String> = (0..60).map(|i| format!("{i:02}.md")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    let mut r = Rig::new(&files);
    r.open("00.md");
    r.h.hover_at(at(100.0));
    r.h.event(Event::MouseWheel {
        source: egui::MouseWheelSource::Wheel,
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    settle(&mut r);
    settle(&mut r);
    let row = |r: &Rig| r.h.get_by_label("20").rect();
    let before = row(&r);
    assert!(before.top() < 600.0, "scrolled: {before:?}");
    for _ in 0..2 {
        r.key(CTRL | Modifiers::SHIFT, Key::E);
        settle(&mut r);
    }
    assert_eq!(row(&r), before);
}

#[test]
fn hiding_the_sidebar_without_motion_takes_one_frame() {
    let mut r = Rig::new(&[("α.md", "# Α")]);
    r.open("α.md");
    r.app().settings.animations = false;
    let ctx = r.h.ctx.clone();
    r.app().apply_look(&ctx);
    r.steps();
    for shown in [None, Some(260.0)] {
        r.h.key_press_modifiers(CTRL | Modifiers::SHIFT, Key::E);
        r.h.step();
        r.h.step();
        assert_eq!(edge(&r, SIDE), shown);
    }
}

#[test]
fn dividers_leave_the_note_and_the_keyboard_alone() {
    let mut r = Rig::new(&[("α.md", "ένα δύο τρία")]);
    r.open("α.md");
    let ctx = r.h.ctx.clone();
    r.app().select(&ctx, 4..7);
    r.steps();
    let id = r.app().doc().unwrap().editor_id();
    pull(&mut r, SPLIT, 50.0);
    pull(&mut r, SIDE, -30.0);
    double_click(&mut r, SPLIT);
    double_click(&mut r, SIDE);
    r.click("Hide sidebar (Ctrl+Shift+E)");
    settle(&mut r);
    r.click("Show sidebar (Ctrl+Shift+E)");
    r.key(CTRL | Modifiers::SHIFT, Key::E);
    r.key(CTRL | Modifiers::SHIFT, Key::E);
    assert!(ctx.memory(|m| m.has_focus(id)));
    assert_eq!(r.app().selection(), 4..7);
    assert_eq!(r.text(), "ένα δύο τρία");
    assert!(!r.app().doc().unwrap().dirty);
    r.typed("2");
    assert_eq!(r.text(), "ένα 2 τρία");
    pull(&mut r, SPLIT, -50.0);
    r.key(CTRL, Key::Z);
    assert_eq!(r.text(), "ένα δύο τρία");
    // Elsewhere a click still takes the keyboard from the note.
    settle(&mut r);
    r.h.drag_at(egui::pos2(100.0, 104.0 + EDGE));
    r.h.drop_at(egui::pos2(100.0, 104.0 + EDGE));
    r.steps();
    assert!(ctx.memory(|m| m.has_focus(egui::Id::unique("filter"))));
    assert!(!ctx.memory(|m| m.has_focus(id)));
}

#[test]
fn an_input_method_keeps_composing_while_the_layout_changes() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.open("α.md");
    r.h.event(preedit("ni"));
    r.steps();
    assert!(r.app().composing);
    pull(&mut r, SPLIT, 40.0);
    pull(&mut r, SIDE, 40.0);
    r.key(CTRL | Modifiers::SHIFT, Key::E);
    settle(&mut r);
    assert!(r.app().composing);
    assert_eq!(r.text(), "ni");
    r.h.event(commit("ν"));
    r.steps();
    assert_eq!(r.text(), "ν");
    assert!(r.app().pending.is_empty());
}

#[test]
fn a_hidden_sidebar_does_not_keep_the_keyboard() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.open("α.md");
    r.key(CTRL | Modifiers::SHIFT, Key::E);
    settle(&mut r);
    // Keys right after Ctrl+P go to the field, although it is still sliding in.
    r.h.key_press_modifiers(CTRL, Key::P);
    r.h.event(Event::Text("β".into()));
    r.h.event(Event::Text("γ".into()));
    settle(&mut r);
    assert!(r.app().settings.sidebar);
    assert_eq!(r.text().as_str().len() + r.app().filter.len(), 4);
    let typed = r.app().filter.clone();
    assert!(typed.ends_with('γ'), "{typed:?}");
    r.key(CTRL | Modifiers::SHIFT, Key::E);
    r.typed("δ");
    assert!(r.text().ends_with('δ'));
    assert_eq!(r.app().filter, typed);
}

#[test]
fn no_window_is_too_small_for_the_layout() {
    let mut r = Rig::new(&[(
        "α.md",
        "# Τίτλος\n\n| α | β |\n|---|---|\n| 1 | 2 |\n\n- [ ] κείμενο που αναδιπλώνεται\n\n```\nκώδικας\n```\n",
    )]);
    r.open("α.md");
    let ctx = r.h.ctx.clone();
    for (width, split) in [(9999.0, 1.0), (0.0, 0.0)] {
        for (w, h) in [
            (1100.0, 700.0),
            (680.0, 420.0),
            (400.0, 300.0),
            (200.0, 120.0),
            (60.0, 60.0),
            (8.0, 8.0),
            (1.0, 1.0),
        ] {
            resize(&mut r, w, h);
            for view in [ViewMode::Split, ViewMode::Preview, ViewMode::Editor] {
                r.app().settings.sidebar_width = width;
                r.app().settings.split = split;
                r.app().set_view(view);
                for open in [false, true] {
                    r.app().set_sidebar(&ctx, open);
                    settle(&mut r);
                    for name in [SIDE, SPLIT] {
                        if let Some(x) = edge(&r, name) {
                            assert!(x >= 0.0 && x <= w + 3.0, "{name} {x} in {w}");
                        }
                    }
                }
            }
            r.key(CTRL, Key::T);
            r.key(CTRL, Key::W);
            r.key(CTRL, Key::F);
            r.key(Modifiers::NONE, Key::Escape);
        }
    }
    resize(&mut r, 1084.0, 684.0);
    assert!(!r.app().doc().unwrap().dirty);
}

fn viewport(r: &mut Rig) -> &mut egui::ViewportInfo {
    let id = egui::ViewportId::ROOT;
    r.h.input_mut().viewports.entry(id).or_default()
}

fn wait(r: &mut Rig, seconds: f32) {
    for _ in 0..(seconds * 60.0) as usize {
        r.h.step();
    }
}

fn stored(r: &Rig) -> Settings {
    let (settings, why) = Settings::load(&r.home.path().join("settings.json"));
    assert_eq!(why, None);
    settings
}

#[test]
fn the_window_size_is_kept_for_the_next_start() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.open("α.md");
    r.h.set_size(Vec2::new(1500.0, 900.0));
    wait(&mut r, 0.5);
    assert_ne!(stored(&r).window.width, 1500.0);
    wait(&mut r, 1.0);
    let window = stored(&r).window;
    assert_eq!((window.width, window.height), (1500.0, 900.0));
    assert!(!window.maximized);

    // Maximized: the size to go back to stays.
    viewport(&mut r).maximized = Some(true);
    r.h.set_size(Vec2::new(2560.0, 1400.0));
    wait(&mut r, 1.5);
    let window = stored(&r).window;
    assert_eq!((window.width, window.maximized), (1500.0, true));
    let start = window.builder();
    assert_eq!(start.inner_size, Some(Vec2::new(1500.0, 900.0)));
    assert_eq!(start.maximized, Some(true));

    // Neither a hidden nor a full-screen window says anything.
    viewport(&mut r).maximized = Some(false);
    viewport(&mut r).minimized = Some(true);
    r.h.set_size(Vec2::new(700.0, 500.0));
    wait(&mut r, 1.5);
    viewport(&mut r).minimized = Some(false);
    viewport(&mut r).fullscreen = Some(true);
    wait(&mut r, 1.5);
    assert_eq!(stored(&r).window, window);
    viewport(&mut r).fullscreen = Some(false);

    // The user's zoom does not change the window.
    r.h.set_size(Vec2::new(1500.0, 900.0));
    wait(&mut r, 1.5);
    assert_eq!(stored(&r).window.width, 1500.0);
    let ctx = r.h.ctx.clone();
    ctx.set_zoom_factor(1.25);
    r.h.set_size(Vec2::new(1500.0, 900.0) / 1.25);
    wait(&mut r, 1.5);
    assert_eq!(stored(&r).window.width, 1500.0);
}

#[test]
fn a_window_too_large_for_the_screen_is_asked_to_shrink_once() {
    let mut r = Rig::new(&[("α.md", "")]);
    let asked = |r: &Rig| {
        let output = r.h.output();
        let commands = output.viewport_output.values().flat_map(|v| &v.commands);
        commands
            .filter_map(|c| match c {
                egui::ViewportCommand::InnerSize(size) => Some(*size),
                _ => None,
            })
            .next()
    };
    r.h.set_size(Vec2::new(2400.0, 700.0));
    wait(&mut r, 1.5);
    assert_eq!(stored(&r).window.width, 2400.0);
    viewport(&mut r).monitor_size = Some(Vec2::new(1920.0, 1080.0));
    r.h.step();
    assert_eq!(asked(&r), Some(Vec2::new(1728.0, 700.0)));
    r.h.set_size(Vec2::new(1728.0, 700.0));
    wait(&mut r, 1.5);
    assert_eq!(asked(&r), None);
    assert_eq!(stored(&r).window.width, 2400.0);
}

/// Left and right end of everything filled with `color`, in window points.
fn filled(r: &Rig, color: egui::Color32) -> Vec<egui::Rect> {
    let shapes = &r.h.output().shapes;
    let rects = shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Rect(rect) if rect.fill == color => Some(rect.rect),
        _ => None,
    });
    rects.collect()
}

#[test]
fn the_preview_uses_the_whole_pane() {
    let long = "λέξη ".repeat(400);
    let cells = "πολλά λόγια ".repeat(40);
    let text = format!(
        "# Τίτλος\n\n{long}\n\n```\n{}\n```\n\n| α | β |\n|---|---|\n| {cells} | {cells} |\n\n- {long}\n",
        "κώδικας ".repeat(100),
    );
    let mut r = Rig::new(&[("α.md", &text)]);
    r.open("α.md");
    let p = r.app().look.palette(true);
    r.app().settings.theme = crate::settings::ThemeChoice::Dark;
    let ctx = r.h.ctx.clone();
    r.app().apply_look(&ctx);
    // Let the tab fade in, which changes the colours.
    std::thread::sleep(Duration::from_millis(200));
    for (width, height) in [(2560.0, 1400.0), (1100.0, 4000.0), (680.0, 9000.0)] {
        resize(&mut r, width, height);
        for view in [ViewMode::Preview, ViewMode::Split] {
            r.app().set_view(view);
            settle(&mut r);
            settle(&mut r);
            let left = if view == ViewMode::Split {
                edge(&r, SPLIT).unwrap()
            } else {
                edge(&r, SIDE).unwrap()
            };
            let pane = width - left;
            let pad = (pane * 0.08).clamp(8.0, 28.0);
            let from = left + pad + EDGE;
            let to = width - pad + EDGE;
            // The line under the title.
            let rule = filled(&r, p.line);
            let rule = rule
                .iter()
                .find(|r| r.height() == 1.0 && r.left() >= from - 1.0);
            let rule = rule.expect("line under the title");
            assert!((rule.left() - from).abs() < 1.0, "{rule:?} {from}");
            assert!((rule.right() - to).abs() < 1.0, "{rule:?} {to}");
            // The code block and the head of the table.
            let blocks: Vec<_> = filled(&r, p.code)
                .into_iter()
                .filter(|b| b.left() >= from - 1.0 && b.height() > 20.0 && b.width() > 100.0)
                .collect();
            assert!(blocks.len() >= 2, "{width} {view:?}: {blocks:?}");
            for b in &blocks {
                assert!((b.left() - from).abs() < 1.0, "{b:?} {from}");
                assert!(b.right() <= to + 1.0 && b.right() > to - 10.0, "{b:?} {to}");
            }
            // The text wraps close to the right end and never beyond it.
            let rows = r.h.output().shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("λέξη λέξη") => {
                    Some(t.pos.x + t.galley.size().x)
                }
                _ => None,
            });
            let end = rows.fold(0.0, f32::max);
            assert!(end <= to + 1.0 && end > to - 60.0, "{end} {to}");
        }
    }
}

#[test]
fn the_new_tab_page_uses_the_whole_pane() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.open("α.md");
    r.key(CTRL, Key::T);
    resize(&mut r, 2000.0, 900.0);
    settle(&mut r);
    let row = r.h.get_by_label("Open: α.md").rect();
    assert!(row.right() > 2000.0 + EDGE - 48.0, "{row:?}");
}

#[test]
fn the_colour_is_chosen_with_a_live_result_and_kept() {
    let mut r = Rig::new(&[("α.md", "# Τίτλος\n\n[α](β.md)\n")]);
    r.open("α.md");
    let honey = r.app().look.palette(true).accent;
    let colours = |r: &mut Rig| {
        let dark = r.h.ctx.global_style().visuals.dark_mode;
        let p = r.app().look.palette(dark);
        // The caret and the editor's own text, not only the frame around.
        let caret = r.h.ctx.global_style().visuals.text_cursor.stroke.color;
        let title = r.app().highlight.as_ref().unwrap().3.sections[0]
            .format
            .color;
        assert_eq!((caret, title), (p.accent, p.accent));
        p.accent
    };
    r.key(CTRL, Key::Comma);
    r.click("Blue");
    let blue = colours(&mut r);
    assert_ne!(blue, honey);
    assert_eq!(stored(&r).accent, Some([0x5f, 0x9d, 0xe8]));
    // Any other, as a code. Half a code changes nothing.
    let id = egui::Id::unique("accent-hex");
    r.h.ctx.memory_mut(|m| m.request_focus(id));
    r.steps();
    r.key(CTRL, Key::A);
    r.typed("#12");
    assert_eq!(colours(&mut r), blue);
    r.typed("3456");
    assert_eq!(r.app().settings.accent, Some([0x12, 0x34, 0x56]));
    colours(&mut r);
    // The slider, with the keyboard.
    let slider = r.h.get_by_label("Hue");
    slider.focus();
    r.steps();
    r.key(Modifiers::NONE, Key::ArrowRight);
    let moved = r.app().settings.accent.unwrap();
    assert_ne!(moved, [0x12, 0x34, 0x56]);
    r.click("Close");
    assert!(r.app().dialog.is_none());
    assert_eq!(r.text(), "# Τίτλος\n\n[α](β.md)\n");
    assert!(!r.app().doc().unwrap().dirty);

    let mut r = r.restart();
    assert_eq!(r.app().settings.accent, Some(moved));
    colours(&mut r);
    r.key(CTRL, Key::Comma);
    r.click("Reset to honey");
    assert_eq!(stored(&r).accent, None);
    colours(&mut r);
    let mut r = r.restart();
    assert_eq!(r.app().look.palette(true).accent, honey);
}

#[test]
fn a_colour_survives_another_window_with_other_settings() {
    let r = Rig::new(&[("α.md", ""), ("β.md", "")]);
    let dirs = || Dirs {
        settings: r.home.path().join("settings.json"),
        recovery: r.home.path().join("recovery"),
    };
    let ctx = egui::Context::default();
    let root = Some(r.notes.path().to_owned());
    let mut first = NotesApp::new(&ctx, dirs(), root.clone());
    let mut second = NotesApp::new(&ctx, dirs(), root);
    first.settings.accent = Some([1, 200, 3]);
    first.store_settings();
    second.open(Path::new("α.md"));
    second.toggle_favorite(Path::new("β.md"));
    first.open(Path::new("β.md"));
    let kept = stored(&r);
    assert_eq!(kept.accent, Some([1, 200, 3]));
    let places = kept.places.values().next().unwrap();
    assert_eq!(places.favorites, [Path::new("β.md")]);
}

#[test]
fn the_name_is_the_same_everywhere_and_the_places_stay() {
    let mut r = Rig::new(&[("α.md", "")]);
    let title = |r: &Rig| {
        let output = r.h.output();
        let mut commands = output.viewport_output.values().flat_map(|v| &v.commands);
        commands.find_map(|c| match c {
            egui::ViewportCommand::Title(title) => Some(title.clone()),
            _ => None,
        })
    };
    r.app().open(Path::new("α.md"));
    r.h.step();
    assert_eq!(title(&r).as_deref(), Some("α.md — MarkNotes"));
    r.app().close_active();
    r.h.step();
    assert_eq!(title(&r).as_deref(), Some("MarkNotes"));
    let entry = include_str!("../packaging/markdown-notes.desktop");
    let has = |line: &str| entry.lines().any(|l| l == line);
    assert!(has(&format!("Name={}", crate::NAME)));
    // These find the settings, the window and the icon of existing users.
    assert!(has("Exec=markdown-notes %f"));
    assert!(has("Icon=markdown-notes"));
    assert!(has("StartupWMClass=markdown-notes"));
    let dir = crate::base_dir("MARKNOTES_NOT_SET", ".config");
    assert!(dir.ends_with(".config/markdown-notes"), "{dir:?}");
}

#[test]
fn a_recent_size_is_there_after_maximizing_and_a_restart() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.h.set_size(Vec2::new(1180.0, 760.0));
    wait(&mut r, 1.5);
    r.h.set_size(Vec2::new(970.0, 620.0));
    wait(&mut r, 0.7);
    assert_eq!(stored(&r).window.width, 1180.0);
    viewport(&mut r).maximized = Some(true);
    r.h.set_size(Vec2::new(2560.0, 1400.0));
    wait(&mut r, 1.5);
    let window = stored(&r).window;
    assert_eq!((window.width, window.height), (970.0, 620.0));
    assert!(window.maximized);
    let mut r = r.restart();
    let start = r.app().settings.window.builder();
    assert_eq!(start.inner_size, Some(Vec2::new(970.0, 620.0)));
    assert_eq!(start.maximized, Some(true));
}

#[test]
fn an_unreadable_settings_file_is_kept_and_the_user_is_told() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("settings.json");
    let broken = r#"{"accent": [1, 2, 3], "split": 0.4,"#;
    fs::write(&path, broken).unwrap();
    let notes = tempfile::tempdir().unwrap();
    fs::write(notes.path().join("α.md"), "α").unwrap();
    let mut r = Rig::start(notes, home);
    let same = || assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    let told = |r: &Rig| {
        let found =
            r.h.query_by_label_contains("The settings file cannot be read");
        found.is_some()
    };
    assert!(told(&r));
    // Opening a note, a colour and closing all want to store something.
    r.open("α.md");
    let ctx = r.h.ctx.clone();
    r.key(CTRL, Key::Comma);
    r.click("Blue");
    r.click("Close");
    same();
    assert!(told(&r));
    // Notes are not affected.
    r.typed("β");
    assert!(r.app().flush());
    let text = fs::read_to_string(r.notes.path().join("α.md")).unwrap();
    assert!(text.contains('β'));
    // Said once, not at every change.
    r.click("OK");
    r.app().set_view(ViewMode::Preview);
    r.steps();
    assert!(!told(&r));
    same();
    let app = r.h.state_mut().as_mut().unwrap();
    eframe::App::on_exit(app, None);
    same();
    assert_eq!(
        fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("settings")
            })
            .count(),
        1
    );
    // Repaired: both what it says and what was changed here.
    fs::write(&path, r#"{"split": 0.4}"#).unwrap();
    let app = r.h.state_mut().as_mut().unwrap();
    eframe::App::on_exit(app, None);
    let both = stored(&r);
    assert_eq!((both.split, both.accent), (0.4, Some([0x5f, 0x9d, 0xe8])));
    // Broken again later: said again.
    fs::write(&path, broken).unwrap();
    r.app().set_accent(&ctx, None);
    r.steps();
    assert!(told(&r));
    same();
    let r = r.restart();
    assert!(told(&r));
    // Without a file the app starts as new.
    fs::remove_file(&path).unwrap();
    let r = r.restart();
    assert!(!told(&r));
    assert!(path.is_file());
}

// ---- files outside the notes folder ----

/// A second folder, with its real path.
fn elsewhere(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(dir.path()).unwrap();
    for (name, text) in files {
        let file = path.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    (dir, path)
}

/// Answer the system's file dialog.
fn answer(r: &mut Rig, what: Pick, path: &Path) {
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Some(path.to_owned())).unwrap();
    r.app().picker = Some((what, rx));
    r.steps();
}

fn toast(r: &mut Rig) -> String {
    r.app().toast.clone().map(|t| t.0).unwrap_or_default()
}

#[test]
fn a_file_from_elsewhere_is_edited_where_it_is() {
    let (_keep, out) = elsewhere(&[("λευκή.md", "# Ένα"), ("notes.txt", "απλό")]);
    let mut r = Rig::new(&[("α.md", "μέσα")]);
    r.open("α.md");
    let file = out.join("λευκή.md");
    answer(&mut r, Pick::File, &file);
    assert_eq!(r.app().doc().unwrap().path, file);
    assert_eq!(r.app().docs.len(), 2);
    r.key(CTRL, Key::End);
    r.typed("!");
    r.until(|a| !a.doc().unwrap().dirty);
    assert_eq!(fs::read_to_string(&file).unwrap(), "# Ένα!");
    // Nothing was copied or moved, and the folder is still the same one.
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
    assert_eq!(fs::read_dir(r.notes.path()).unwrap().count(), 1);
    let root = fs::canonicalize(r.notes.path()).unwrap();
    assert_eq!(r.app().ws.as_ref().unwrap().root(), root);
    assert_eq!(r.app().selected, None);
    assert_eq!(r.app().target_dir(), PathBuf::new());
    // Favorites belong to the folder.
    assert!(r.h.query_by_label("Add to favorites").is_none());

    // Again: the same tab. Plain text works too.
    answer(&mut r, Pick::File, &file);
    assert_eq!(r.app().docs.len(), 2);
    answer(&mut r, Pick::File, &out.join("notes.txt"));
    assert_eq!(r.text(), "απλό");
    // A file of the folder opens as the note it is.
    let inside = r.notes.path().join("α.md");
    answer(&mut r, Pick::File, &inside);
    assert_eq!(r.app().doc().unwrap().path, Path::new("α.md"));
    assert_eq!(r.app().docs.len(), 3);

    // Tabs and recent notes come back.
    r.app().activate(1);
    let mut r = r.restart();
    assert_eq!(r.app().docs.len(), 3);
    assert_eq!(r.app().doc().unwrap().path, file);
    let recent = r.app().recent_notes();
    assert!(recent.contains(&file) && recent.contains(&PathBuf::from("α.md")));
    // Gone since then: said, and no longer listed.
    r.app().close_active();
    fs::remove_file(&file).unwrap();
    r.key(CTRL, Key::T);
    r.click(&format!("Recent: {}", file.display()));
    assert!(toast(&mut r).contains("no longer on the disk"));
    assert!(!r.app().recent_notes().contains(&file));
}

#[test]
fn a_file_from_elsewhere_has_the_same_protection() {
    let (_keep, out) = elsewhere(&[("a.md", "ένα")]);
    let file = out.join("a.md");
    let mut r = Rig::new(&[]);
    answer(&mut r, Pick::File, &file);
    // Changed by another program while nothing is unsaved.
    fs::write(&file, "δύο").unwrap();
    r.app().refresh();
    r.until(|a| a.doc().unwrap().text == "δύο");
    // And while something is.
    r.key(CTRL, Key::End);
    r.typed("!");
    fs::write(&file, "τρία").unwrap();
    r.key(CTRL, Key::S);
    assert_eq!(r.app().doc().unwrap().conflict, Some(Conflict::Changed));
    assert_eq!(fs::read_to_string(&file).unwrap(), "τρία");
    assert_eq!(r.drafts(), 1);
    r.click("Keep both");
    assert_eq!(fs::read_to_string(&file).unwrap(), "τρία");
    let copy = out.join("a (copy).md");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "δύο!");
    assert_eq!(r.app().doc().unwrap().path, copy);
    assert_eq!(r.drafts(), 0);
    // Deleted, and written again.
    fs::remove_file(&copy).unwrap();
    r.app().refresh();
    r.until(|a| a.doc().unwrap().conflict == Some(Conflict::Missing));
    r.click("Save it again");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "δύο!");
    // The whole folder is replaced by another: nothing is written there.
    let away = out.with_extension("away");
    r.typed("?");
    fs::rename(&out, &away).unwrap();
    fs::create_dir(&out).unwrap();
    fs::write(&copy, "άλλου").unwrap();
    assert!(!r.app().flush());
    assert_eq!(fs::read_to_string(&copy).unwrap(), "άλλου");
    assert_eq!(r.drafts(), 1);
    fs::remove_dir_all(&away).unwrap();
}

#[test]
fn what_cannot_be_opened_is_explained() {
    let (_keep, out) = elsewhere(&[("a.md", "ένα"), ("b.png", "x"), ("f.md/x", "")]);
    fs::write(out.join("raw.txt"), [0xff, 0xfe, 0]).unwrap();
    fs::File::create(out.join("big.txt"))
        .unwrap()
        .set_len(crate::store::MAX_NOTE_BYTES + 1)
        .unwrap();
    std::os::unix::fs::symlink(out.join("a.md"), out.join("link.md")).unwrap();
    std::os::unix::fs::symlink(out.join("b.png"), out.join("trick.md")).unwrap();
    let mut r = Rig::new(&[("α.md", "")]);
    for (name, why) in [
        ("none.md", "no longer on the disk"),
        ("b.png", "Only .md and .txt"),
        ("trick.md", "Only .md and .txt"),
        ("f.md", "not a file"),
        ("raw.txt", "not UTF-8"),
        ("big.txt", "larger than 10 MB"),
    ] {
        answer(&mut r, Pick::File, &out.join(name));
        assert!(toast(&mut r).contains(why), "{name}: {}", toast(&mut r));
        assert!(r.app().docs.is_empty(), "{name}");
    }
    // Through a link the file itself is edited, and the link stays one.
    answer(&mut r, Pick::File, &out.join("link.md"));
    assert_eq!(r.app().doc().unwrap().path, out.join("a.md"));
    r.typed("!");
    assert!(r.app().flush());
    assert_eq!(fs::read_to_string(out.join("a.md")).unwrap(), "!ένα");
    let link = fs::symlink_metadata(out.join("link.md")).unwrap();
    assert!(link.file_type().is_symlink());
    // Renaming and the trash are for the open folder.
    r.key(Modifiers::NONE, Key::F2);
    assert!(r.app().dialog.is_none());
    assert!(toast(&mut r).contains("open folder"));
}

#[test]
fn a_file_opens_without_any_folder() {
    let (_keep, out) = elsewhere(&[("a.md", "[β](b.md) [έξω](../x.md)"), ("b.md", "δύο")]);
    let home = tempfile::tempdir().unwrap();
    let start = |home: &tempfile::TempDir| {
        let dirs = Dirs {
            settings: home.path().join("settings.json"),
            recovery: home.path().join("recovery"),
        };
        let mut init = Some(dirs);
        Harness::builder()
            .with_size(Vec2::new(1100.0, 700.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                move |ui, app: &mut Option<NotesApp>| {
                    if let Some(dirs) = init.take() {
                        *app = Some(NotesApp::new(ui.ctx(), dirs, None));
                    }
                    app.as_mut().unwrap().show(ui);
                },
                None,
            )
    };
    let mut h = start(&home);
    h.step();
    assert!(h.query_by_label("Open a single file…").is_some());
    let ctx = h.ctx.clone();
    let app = h.state_mut().as_mut().unwrap();
    app.open_file(&out.join("a.md"));
    // Links stay within the folder of the file.
    app.follow(&ctx, "../x.md");
    assert_eq!(app.docs.len(), 1);
    app.follow(&ctx, "b.md");
    assert_eq!(app.doc().unwrap().path, out.join("b.md"));
    app.ask_new_note(app.target_dir());
    assert!(app.dialog.is_none());
    for _ in 0..10 {
        h.step();
    }
    assert!(h.query_by_label("No folder is open.").is_some());
    h.key_press_modifiers(CTRL, Key::T);
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label("No folder is open").is_some());
    drop(h);
    // Both tabs come back, still without a folder.
    let mut h = start(&home);
    h.step();
    let app = h.state_mut().as_mut().unwrap();
    assert_eq!((app.docs.len(), app.ws.is_none()), (2, true));
    app.close_active();
    app.close_active();
    app.close_active();
    assert!(app.docs.is_empty());
    h.step();
    h.step();
    assert!(h.query_by_label("Choose a folder").is_some());
    // A file that is open stays so when a folder is chosen, once.
    let folder = tempfile::tempdir().unwrap();
    let app = h.state_mut().as_mut().unwrap();
    app.open_file(&out.join("b.md"));
    app.open_workspace(folder.path());
    assert_eq!(app.doc().unwrap().path, out.join("b.md"));
    app.open_workspace(&out);
    assert!(app.docs.is_empty());
    app.open_workspace(folder.path());
    assert_eq!(app.docs.len(), 1);
}

#[test]
fn pictures_of_different_folders_are_not_mixed_up() {
    let (_keep, out) = elsewhere(&[("n.md", "![x](p.png)")]);
    let picture = |path: &Path, side: u32| {
        image::RgbaImage::new(side, side).save(path).unwrap();
    };
    let mut r = Rig::new(&[("n.md", "![x](p.png)")]);
    picture(&r.notes.path().join("p.png"), 20);
    picture(&out.join("p.png"), 60);
    r.app().settings.view = ViewMode::Preview;
    let width = |r: &Rig| {
        let shapes = &r.h.output().shapes;
        let sizes = shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Rect(x) if x.brush.is_some() => Some(x.rect.width()),
            egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => {
                Some(m.calc_bounds().width())
            }
            _ => None,
        });
        sizes.fold(0.0, f32::max)
    };
    r.open("n.md");
    settle(&mut r);
    assert_eq!(width(&r), 20.0);
    answer(&mut r, Pick::File, &out.join("n.md"));
    settle(&mut r);
    assert_eq!(width(&r), 60.0);
}

#[test]
fn files_and_folders_are_opened_from_the_menu() {
    let mut r = Rig::new(&[("α.md", "")]);
    r.open("α.md");
    r.click("File");
    for item in ["Open file…", "Open folder…", "Check for updates…"] {
        assert!(r.h.query_by_label_contains(item).is_some(), "{item}");
    }
    // The system dialog itself is not started here.
    let (other, _) = elsewhere(&[("β.md", "")]);
    answer(&mut r, Pick::Folder, other.path());
    r.until(|a| a.scanned);
    assert!(r.app().docs.is_empty());
    assert!(r.h.query_by_label("β").is_some());
}

#[test]
fn the_app_speaks_only_english() {
    let sources = [
        include_str!("app.rs"),
        include_str!("home.rs"),
        include_str!("main.rs"),
        include_str!("preview.rs"),
        include_str!("store.rs"),
        include_str!("settings.rs"),
        include_str!("theme.rs"),
        include_str!("ui.rs"),
        include_str!("update.rs"),
        include_str!("../packaging/markdown-notes.desktop"),
    ];
    for text in sources {
        let own = text.split("#[cfg(test)]\nmod tests").next().unwrap();
        let own = own.split("#[cfg(test)]\npub mod tests").next().unwrap();
        let greek = |c: char| ('\u{370}'..'\u{400}').contains(&c);
        let line = own.lines().find(|l| l.contains(greek));
        assert_eq!(line, None);
    }
}

// ---- updates ----

fn updater(r: &mut Rig, lab: &Lab) {
    r.app().updates.installed = Ok(lab.installed());
    r.app().updates.replace = crate::update::tests::replace;
    r.app().updates.github_check = crate::update::github::simulated;
}

fn news(r: &mut Rig) -> News {
    r.until(|a| !matches!(a.updates.news, News::Busy(_)));
    r.app().updates.news.clone()
}

#[test]
fn an_update_is_installed_only_after_the_user_agrees() {
    let lab = Lab::new();
    let app_file = lab.path("apps/notes.appimage");
    let old = fs::read(&app_file).unwrap();
    let mut r = Rig::new(&[("α.md", "ένα")]);
    updater(&mut r, &lab);
    r.open("α.md");
    r.app().ask_update();
    r.steps();
    // Nothing is looked for before a folder is set.
    assert_eq!(r.app().updates.news, News::Unknown);
    assert!(r.h.query_by_label("Check now").is_none());
    answer(&mut r, Pick::Releases, &lab.path("dist"));
    assert_eq!(news(&mut r), News::Newest);
    lab.release("99.0.0");
    r.click("Check now");
    assert!(matches!(news(&mut r), News::Found(_)));
    r.steps();
    assert_eq!(fs::read(&app_file).unwrap(), old);
    // Not now.
    r.click("Close");
    assert_eq!(fs::read(&app_file).unwrap(), old);
    assert_eq!(lab.files().len(), 1);
    // Now, with text that is not saved yet.
    r.typed("!");
    r.app().ask_update();
    r.steps();
    r.click("Check now");
    news(&mut r);
    r.steps();
    let tall = r.h.get_by_label("Close").rect().bottom();
    r.click("Install 99.0.0");
    let News::Done { backup, .. } = news(&mut r) else {
        panic!("{:?}", r.app().updates.news);
    };
    // The dialog has less to show now, and is smaller.
    r.steps();
    assert!(r.h.get_by_label("Close").rect().bottom() < tall - 100.0);
    assert_ne!(fs::read(&app_file).unwrap(), old);
    assert_eq!(fs::read(&backup).unwrap(), old);
    assert_eq!(stored(&r).releases, Some(lab.path("dist")));

    // The restart saves first, as closing always does.
    r.typed("?");
    r.steps();
    r.click("Restart now");
    let app = r.h.state_mut().as_mut().unwrap();
    eframe::App::on_exit(app, None);
    assert_eq!(crate::update::take_next(), Some(app_file));
    assert_eq!(r.disk("α.md"), "!ένα");
}

#[test]
fn a_restart_that_the_user_calls_off_does_not_happen_later() {
    let lab = Lab::new();
    let mut r = Rig::new(&[("α.md", "ένα")]);
    updater(&mut r, &lab);
    r.open("α.md");
    r.typed("!");
    r.write("α.md", "ξένο");
    let ctx = r.h.ctx.clone();
    r.app().restart(&ctx);
    viewport(&mut r).events.push(egui::ViewportEvent::Close);
    r.h.step();
    viewport(&mut r).events.clear();
    r.steps();
    assert_eq!(r.app().dialog, Some(Dialog::Quit));
    r.click("Go back");
    r.click("Overwrite with mine");
    let app = r.h.state_mut().as_mut().unwrap();
    assert!(!app.restarting());
}

#[test]
fn going_back_is_offered_and_needs_agreement() {
    let lab = Lab::new();
    let now = crate::update::Version::current();
    // Pretend that this version replaced an older one.
    lab.keep_old("0.0.1");
    // A newer one that was damaged since is named, but not offered.
    lab.keep_old("0.0.2");
    fs::write(lab.path("apps/notes.appimage.v0.0.2.bak"), "bad").unwrap();
    let mut r = Rig::new(&[]);
    updater(&mut r, &lab);
    let file = lab.path("apps/notes.appimage");
    let present = fs::read(&file).unwrap();
    r.app().ask_update();
    r.steps();
    r.until(|a| a.updates.kept.is_some());
    assert!(
        r.h.query_by_label_contains("not offered: notes.appimage.v0.0.2.bak")
            .is_some()
    );
    r.click("Go back to 0.0.1…");
    // The dialog takes a few frames to grow.
    r.steps();
    assert_eq!(fs::read(&file).unwrap(), present);
    r.click("Go back to 0.0.1");
    assert!(matches!(news(&mut r), News::Done { .. }));
    assert_ne!(fs::read(&file).unwrap(), present);
    let kept = lab.path(&format!("apps/notes.appimage.v{now}.bak"));
    assert_eq!(fs::read(kept).unwrap(), present);
}

#[test]
fn a_bad_package_is_explained_and_not_installed() {
    let lab = Lab::new();
    let mut r = Rig::new(&[]);
    // Not an AppImage: the page only says so.
    r.app().ask_update();
    r.steps();
    assert!(
        r.h.query_by_label_contains("does not run from an AppImage")
            .is_some()
    );
    assert!(r.h.query_by_label("Set folder…").is_none());
    r.click("Close");
    updater(&mut r, &lab);
    r.app().ask_update();
    let path = lab.release("99.0.0");
    fs::write(&path, "something else").unwrap();
    answer(&mut r, Pick::Package, &path);
    assert!(matches!(news(&mut r), News::Failed(_)));
    r.steps();
    assert!(r.h.query_by_label_contains("checksum differs").is_some());
    assert!(r.h.query_by_label("Install 99.0.0").is_none());
    assert_eq!(lab.files().len(), 1);
}

/// What the first version wrote knows no window size, and no folder of
/// releases. Nothing else in it may be lost.
#[test]
fn the_settings_of_the_first_version_gain_a_window_size() {
    let notes = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::write(notes.path().join("α.md"), "ένα").unwrap();
    let root = fs::canonicalize(notes.path()).unwrap();
    let old = serde_json::json!({
        "workspace": root, "theme": "Dark", "animations": false,
        "places": { root.to_string_lossy(): { "favorites": ["α.md"], "tabs": ["α.md"] } },
    });
    let file = home.path().join("settings.json");
    fs::write(&file, old.to_string()).unwrap();
    let (before, problem) = Settings::load(&file);
    assert!(problem.is_none());
    let first = before.window.builder().inner_size.unwrap();

    let mut r = Rig::start(notes, home);
    assert_eq!(r.app().docs.len(), 1);
    assert!(!r.app().settings.animations);
    let size = first + Vec2::new(300.0, 120.0);
    r.h.set_size(size);
    wait(&mut r, 1.5);
    // Read the way that `main` does before it opens the window.
    let start = stored(&r).window.builder();
    assert_eq!(start.inner_size, Some(size));
    let app = r.h.state_mut().as_mut().unwrap();
    eframe::App::on_exit(app, None);
    let mut r = r.restart();
    assert_eq!(stored(&r).window.builder().inner_size, Some(size));
    assert_eq!(r.app().places().favorites, [PathBuf::from("α.md")]);
}

/// The exact state that was found after a real run.
#[test]
fn a_window_stored_as_maximized_is_asked_for_and_stays_so() {
    let notes = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("settings.json");
    let text = r#"{"window":{"height":760.0,"maximized":true,"width":1180.0}}"#;
    fs::write(&file, text).unwrap();
    let small = Vec2::new(1180.0, 760.0);
    let asked = |file: &Path| Settings::load(file).0.window.builder();
    assert_eq!(asked(&file).maximized, Some(true));
    assert_eq!(asked(&file).inner_size, Some(small));

    // The desktop does as asked: nothing changes, also after closing.
    let mut r = Rig::start(notes, home);
    let close = |r: &mut Rig| eframe::App::on_exit(r.h.state_mut().as_mut().unwrap(), None);
    // The harness begins with a small window; this one is not that.
    let mut stored_window = stored(&r).window;
    stored_window.maximized = true;
    r.app().settings.window = stored_window;
    viewport(&mut r).maximized = Some(true);
    r.h.set_size(Vec2::new(2560.0, 1396.0));
    wait(&mut r, 5.0);
    close(&mut r);
    let start = stored(&r).window.builder();
    assert_eq!(
        (start.maximized, start.inner_size),
        (Some(true), Some(small))
    );

    // It does not: the app takes that for the user's wish. Maximizing it
    // again shortly before closing is enough for the next start.
    viewport(&mut r).maximized = Some(false);
    r.h.set_size(small);
    wait(&mut r, 5.0);
    assert_eq!(
        asked(&r.home.path().join("settings.json")).maximized,
        Some(false)
    );
    viewport(&mut r).maximized = Some(true);
    r.h.set_size(Vec2::new(2560.0, 1396.0));
    wait(&mut r, 0.5);
    close(&mut r);
    assert_eq!(
        asked(&r.home.path().join("settings.json")).maximized,
        Some(true)
    );
}

/// Files that another program hands over get the same check as picked ones.
#[test]
fn a_file_given_at_the_start_is_checked_before_anything_changes() {
    use std::os::unix::ffi::OsStrExt as _;
    let odd = |bytes: &[u8]| std::ffi::OsStr::from_bytes(bytes).to_owned();
    let (_keep, out) = elsewhere(&[
        ("a.md", "ένα"),
        ("data.csv", "a,b"),
        ("n\u{fffd}.md", "other"),
    ]);
    fs::write(out.join(odd(b"n\xff.md")), "intended").unwrap();
    std::os::unix::fs::symlink(out.join("data.csv"), out.join("trick.md")).unwrap();
    let (_keep2, notes) = elsewhere(&[("β.md", "δύο")]);
    let home = tempfile::tempdir().unwrap();
    let start = |arg: Option<PathBuf>| {
        let dirs = Dirs {
            settings: home.path().join("settings.json"),
            recovery: home.path().join("recovery"),
        };
        NotesApp::new(&egui::Context::default(), dirs, arg)
    };
    drop(start(Some(notes.clone())));
    for (name, why) in [
        (odd(b"n\xff.md"), "not valid text"),
        ("data.csv".into(), "Only .md and .txt"),
        ("trick.md".into(), "Only .md and .txt"),
    ] {
        let app = start(Some(out.join(&name)));
        assert!(app.docs.is_empty(), "{name:?}");
        assert!(app.toast.as_ref().unwrap().0.contains(why), "{name:?}");
        // The last folder is still the one that opens.
        assert_eq!(app.ws.as_ref().unwrap().root(), notes);
        assert_eq!(app.settings.workspace.as_ref(), Some(&notes));
    }
    // Picking or following a link is no way around it.
    let mut app = start(None);
    app.open_file(&out.join(odd(b"n\xff.md")));
    app.open(&out.join("data.csv"));
    assert!(app.docs.is_empty());
    // A good one opens with its folder, as before.
    let app = start(Some(out.join("a.md")));
    assert_eq!(app.doc().unwrap().path, Path::new("a.md"));
    assert_eq!(app.ws.as_ref().unwrap().root(), out);
    // A folder whose name is not text is not taken either.
    let folder = out.join(odd(b"f\xff"));
    fs::create_dir(&folder).unwrap();
    let mut app = start(None);
    app.open_workspace(&folder);
    assert_eq!(app.ws.as_ref().unwrap().root(), out);
}

#[test]
fn signed_background_updates_respect_install_preference() {
    for auto in [false, true] {
        let lab = Lab::new();
        let file = lab.path("apps/notes.appimage");
        let old = fs::read(&file).unwrap();
        let mut r = Rig::new(&[]);
        updater(&mut r, &lab);
        assert!(r.h.query_by_label("Update").is_none());
        r.app().settings.auto_install = auto;
        r.app().schedule_github();
        r.steps();
        r.until(|a| matches!(a.updates.news, News::Found(_) | News::Done { .. }));
        if !auto {
            r.click("Update");
            assert_eq!(r.app().dialog, Some(Dialog::Update));
            assert_eq!(fs::read(&file).unwrap(), old);
            r.click("Close");
            r.click("Update");
            r.click("Install 99.0.0");
        }
        assert!(matches!(news(&mut r), News::Done { .. }));
        assert_ne!(fs::read(&file).unwrap(), old);
        r.steps();
        assert!(r.h.query_by_label("Update").is_none());
        assert!(!r.app().restarting());
    }
}

#[test]
fn update_button_disappears_when_download_is_dismissed() {
    let lab = Lab::new();
    let mut r = Rig::new(&[("note.md", "test")]);
    updater(&mut r, &lab);
    r.open("note.md");
    for state in [
        News::Newest,
        News::Failed("offline".into()),
        News::Busy("Checking…"),
    ] {
        r.app().updates.news = state;
        r.steps();
        assert!(r.h.query_by_label("Update").is_none());
    }
    r.app().updates.news = News::Unknown;
    r.app().schedule_github();
    r.until(|a| matches!(a.updates.news, News::Found(_)));
    r.click("Update");
    r.click("Dismiss download");
    r.click("Close");
    assert!(r.h.query_by_label("Update").is_none());
}

#[test]
fn update_is_accessible_on_the_welcome_screen() {
    let lab = Lab::new();
    let mut r = Rig::new(&[]);
    updater(&mut r, &lab);
    r.app().ws = None;
    r.app().home = None;
    r.steps();
    assert!(r.h.query_by_label("Choose a folder").is_some());
    assert!(r.h.query_by_label("Update").is_none());
    r.app().schedule_github();
    r.until(|a| matches!(a.updates.news, News::Found(_)));
    r.click("Update");
    assert_eq!(r.app().dialog, Some(Dialog::Update));
    assert!(r.h.query_by_label("Install 99.0.0").is_some());
}
