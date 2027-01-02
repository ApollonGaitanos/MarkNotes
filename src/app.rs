//! Application state: the open note, saving, conflicts and file operations.
//! Drawing lives in `ui.rs`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Id, text::CCursor, text::CCursorRange, text_edit::TextEditState};

use crate::caret::Caret;
use crate::edit::{self, Edit};
use crate::layout::Grab;
use crate::preview::{self, Block, Images, LinkTarget};
use crate::settings::{NotStored, Places, Settings, ThemeChoice, ViewMode, moved};
use crate::store::{self, Drafts, Encoding, Node, StoreError, Workspace};
use crate::theme::{self, Look};
use crate::update::{self, Installed, Kept, Release, Version};
use crate::window::{self, Watch};

const AUTOSAVE_AFTER: Duration = Duration::from_millis(900);
const DRAFT_EVERY: Duration = Duration::from_secs(2);
const RETRY_AFTER: Duration = Duration::from_secs(10);
const NOT_TEXT: &str = "The name of this file or its folder is not valid text.";
const INSTALLING: &str = "Installing…";
const CHECK_DISK_EVERY: Duration = Duration::from_secs(2);

pub struct Dirs {
    pub settings: PathBuf,
    pub recovery: PathBuf,
}

/// Why the open note cannot simply be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    Changed,
    Missing,
}

pub struct Doc {
    /// Stays the same when the note is renamed or moved. The editor's cursor,
    /// undo history and scroll position are stored under it.
    pub id: u64,
    /// Relative to the workspace, or absolute for a file outside it.
    pub path: PathBuf,
    /// The folder that all work on the file is confined to: the workspace, or
    /// for a file outside it the folder it is in.
    pub ws: Workspace,
    pub text: String,
    pub enc: Encoding,
    /// Exactly what the file held when we last read or wrote it.
    disk: String,
    pub dirty: bool,
    pub conflict: Option<Conflict>,
    /// Text left over from a run that ended before saving.
    pub recovery: Option<String>,
    pub blocks: Vec<Block>,
    pub heights: Vec<f32>,
    pub words: usize,
    pub failed: Option<String>,
    edited: Instant,
    drafted: Option<Instant>,
    retry: Option<Instant>,
    pub view: ViewMode,
    /// Last selection in the editor. egui drops its own when focus moves to
    /// a toolbar button or the search field.
    pub sel: std::ops::Range<usize>,
    /// Line and column of the cursor.
    pub cursor: (usize, usize),
    pub editor_scroll: f32,
    pub sync_preview: Option<f32>,
    /// Close the current undo step after the editor has seen the new text.
    pub seal_undo: bool,
    /// New contents waiting to go through the undo history.
    replace_text: Option<String>,
}

impl Doc {
    fn new(path: PathBuf, ws: Workspace, raw: String, view: ViewMode) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (enc, text) = Encoding::decode(&raw);
        let mut doc = Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            path,
            ws,
            text,
            enc,
            disk: raw,
            dirty: false,
            conflict: None,
            recovery: None,
            blocks: Vec::new(),
            heights: Vec::new(),
            words: 0,
            failed: None,
            edited: Instant::now(),
            drafted: None,
            retry: None,
            view,
            sel: 0..0,
            cursor: (1, 1),
            editor_scroll: 0.0,
            sync_preview: None,
            seal_undo: false,
            replace_text: None,
        };
        doc.derive();
        doc
    }

    pub fn is_markdown(&self) -> bool {
        store::is_markdown(&self.path)
    }

    pub fn editor_id(&self) -> Id {
        Id::unique(("editor", self.id))
    }

    /// Recompute everything that depends on the text.
    fn derive(&mut self) {
        self.words = self.text.split_whitespace().count();
        self.heights.clear();
        self.blocks = if self.is_markdown() {
            preview::parse(&self.text)
        } else {
            Vec::new()
        };
    }

    pub fn changed(&mut self) {
        self.dirty = self.enc.encode(&self.text) != self.disk;
        self.edited = Instant::now();
        self.retry = None;
        self.derive();
    }

    pub fn name(&self) -> String {
        name_of(&self.path)
    }

    /// Where the file is in `ws`.
    pub fn rel(&self) -> &Path {
        match self.path.file_name() {
            Some(name) if self.path.is_absolute() => Path::new(name),
            _ => &self.path,
        }
    }

    fn full(&self) -> PathBuf {
        self.ws.root().join(self.rel())
    }

    /// What a file at `rel` in the same folder is called in a tab.
    fn beside(&self, rel: &Path) -> PathBuf {
        if self.path.is_absolute() {
            self.ws.root().join(rel)
        } else {
            rel.to_owned()
        }
    }

    /// Replace the text as one undo step.
    fn apply(&mut self, ctx: &egui::Context, edit: Edit) {
        let id = self.editor_id();
        let mut state = TextEditState::load(ctx, id).unwrap_or_default();
        let mut undoer = state.undoer();
        undoer.add_undo(&(char_range(&self.sel), self.text.clone()));
        state.set_undoer(undoer);
        state.cursor.set_char_range(Some(char_range(&edit.sel)));
        state.store(ctx, id);
        self.sel = edit.sel;
        if self.text != edit.text {
            self.text = edit.text;
            self.changed();
            self.seal_undo = true;
        }
    }

    fn load_raw(&mut self, raw: String) {
        let (enc, text) = Encoding::decode(&raw);
        self.enc = enc;
        self.disk = raw;
        self.conflict = None;
        self.failed = None;
        // Goes through the undo history, so Ctrl+Z brings the old text back.
        self.replace_text = Some(text);
    }
}

fn slice(text: &str, r: &std::ops::Range<usize>) -> String {
    text.chars().skip(r.start).take(r.len()).collect()
}

fn char_range(r: &std::ops::Range<usize>) -> CCursorRange {
    CCursorRange::two(CCursor::new(r.start), CCursor::new(r.end))
}

/// The real path of a file that can be opened as a note, or why it cannot.
/// Everything that comes from outside the app goes through here.
fn checked(path: &Path) -> Result<PathBuf, String> {
    // Follows links, so that saving changes the file and not the link.
    let full = std::fs::canonicalize(path)
        .map_err(|e| format!("{}: {}", name_of(path), StoreError::from(e)))?;
    let name = name_of(&full);
    if !full.is_file() {
        Err(format!("“{name}” is not a file."))
    } else if full.to_str().is_none() {
        // The settings, where open tabs are kept, are text.
        Err(NOT_TEXT.to_owned())
    } else if !store::is_note(&full) {
        Err(format!(
            "“{name}” was not opened. Only .md and .txt files can be."
        ))
    } else {
        Ok(full)
    }
}

/// For showing only. It is not always the exact name, so it must not be used
/// to reach a file.
pub fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn parent_of(path: &Path) -> PathBuf {
    path.parent().unwrap_or(Path::new("")).to_owned()
}

/// What the sidebar marks for `doc`: nothing for a file outside its folder.
fn selectable(doc: &Doc) -> Option<PathBuf> {
    (!doc.path.is_absolute()).then(|| doc.path.clone())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    NewNote {
        dir: PathBuf,
        name: String,
        markdown: bool,
    },
    NewFolder {
        dir: PathBuf,
        name: String,
    },
    Rename {
        path: PathBuf,
        name: String,
    },
    Move {
        path: PathBuf,
    },
    Trash {
        path: PathBuf,
    },
    /// Close a tab that has unsaved text.
    Close {
        path: PathBuf,
    },
    Quit,
    Shortcuts,
    Update,
    Settings {
        /// The colour as the user types it.
        hex: String,
    },
}

/// What the user is asked for in the system's file dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Folder,
    File,
    /// The folder with new versions of the app.
    Releases,
    /// A new version of the app.
    Package,
}

/// What is known about new versions of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    Unknown,
    /// Looking for one, or installing it.
    Busy(&'static str),
    Newest,
    Found(Release),
    /// Going back to this one, if the user agrees.
    Back(Release),
    Failed(String),
    Done {
        version: Version,
        backup: PathBuf,
    },
}

pub struct Updates {
    /// The AppImage we run from, or why there is none.
    pub installed: Result<Installed, String>,
    pub news: News,
    /// The older versions that were kept, once they have been looked at.
    pub kept: Option<Kept>,
    looking: Option<Receiver<Kept>>,
    job: Option<Receiver<News>>,
    pub github_check: fn(Version) -> Result<Option<Release>, String>,
    next_check: Option<Instant>,
    background: bool,
    pub replace: fn(&Installed, &Release, Version) -> Result<PathBuf, String>,
    /// Start the new version when this one has closed.
    restart: bool,
}

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub query: String,
    pub hits: Vec<std::ops::Range<usize>>,
    pub current: usize,
    pub focus: bool,
}

#[derive(Clone)]
struct LeftIme {
    doc: u64,
    /// The unfinished text and where it stands in that note.
    range: std::ops::Range<usize>,
    text: String,
}

/// Text from an input method that could belong to either of two notes: the one
/// where a composition was left unfinished, or the one shown when it arrived.
/// Nothing in the events tells them apart, so it waits for the user.
pub struct Pending {
    pub text: String,
    left: LeftIme,
    /// Note shown on arrival and the cursor in it.
    here: Option<(u64, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Where the composition had started.
    Origin,
    /// The note shown when the text arrived.
    Here,
    Nowhere,
}

pub struct NotesApp {
    pub settings: Settings,
    pub dirs: Dirs,
    drafts: Drafts,
    pub ws: Option<Workspace>,
    pub tree: Vec<Node>,
    /// Folders made here since the workspace was opened. The sidebar shows
    /// them even without Markdown files, so that some can be put there.
    made: Vec<PathBuf>,
    pub scanned: bool,
    scan: Option<(Instant, Receiver<store::Result<Vec<Node>>>)>,
    rescan: bool,
    scan_failed: bool,
    next_scan: Instant,
    /// Open notes in tab order, one per path.
    pub docs: Vec<Doc>,
    /// The note shown. Equal to `docs.len()` when none is, so that nothing
    /// done to "the active note" can reach one that is out of sight.
    pub active: usize,
    /// A tab without a note, standing before the note tab with this index.
    pub home: Option<usize>,
    pub focus_home: bool,
    pub caret: Caret,
    pub selected: Option<PathBuf>,
    pub dialog: Option<Dialog>,
    pub dialog_error: Option<String>,
    /// Put the keyboard focus in the dialog's text field.
    pub dialog_focus: bool,
    pub find: Find,
    pub filter: String,
    pub focus_filter: bool,
    pub images: Images,
    pub toast: Option<(String, Instant)>,
    pub picker: Option<(Pick, Receiver<Option<PathBuf>>)>,
    /// Give the editor focus on the next frame.
    pub focus_editor: bool,
    /// Scroll the editor to this character on the next frame.
    pub reveal: Option<usize>,
    /// Bring the active tab into view.
    pub scroll_tab: bool,
    pub opened: Instant,
    pub highlight: Option<(String, bool, egui::Color32, egui::text::LayoutJob)>,
    quitting: bool,
    title: String,
    /// An input method is composing text in the active editor. Until it
    /// finishes, the unfinished text is part of the note's buffer.
    pub composing: bool,
    /// A composition left behind in another note. Until a new one starts,
    /// or the user has settled what did arrive, text may still belong to it.
    left_ime: Option<LeftIme>,
    pub pending: Vec<Pending>,
    /// The divider being dragged.
    pub grab: Option<Grab<egui::Id>>,
    /// The user is still changing a setting, such as a width or the colour.
    pub unstored: bool,
    /// What is wrong with the settings file, which is then left alone, and
    /// whether the user still has to be told.
    pub unreadable: Option<String>,
    pub warn: bool,
    window: Watch,
    /// Whether the window was maximized when that was last logged.
    logged: Option<bool>,
    pub updates: Updates,
    pub look: Look,
    /// The settings as last read or written, to tell what changed here.
    stored: Settings,
}

impl NotesApp {
    pub fn new(ctx: &egui::Context, dirs: Dirs, arg: Option<PathBuf>) -> Self {
        theme::install(ctx);
        let (settings, unreadable) = Settings::load(&dirs.settings);
        let look = Look::new(settings.accent);
        let now = Instant::now();
        let mut app = Self {
            drafts: Drafts::new(dirs.recovery.clone()),
            dirs,
            ws: None,
            tree: Vec::new(),
            made: Vec::new(),
            scanned: false,
            scan: None,
            rescan: false,
            scan_failed: false,
            next_scan: now,
            docs: Vec::new(),
            active: 0,
            home: None,
            focus_home: false,
            caret: Caret::default(),
            selected: None,
            dialog: None,
            dialog_error: None,
            dialog_focus: false,
            find: Find::default(),
            filter: String::new(),
            focus_filter: false,
            images: Images::default(),
            toast: None,
            picker: None,
            focus_editor: false,
            reveal: None,
            scroll_tab: false,
            opened: now,
            highlight: None,
            quitting: false,
            title: String::new(),
            composing: false,
            left_ime: None,
            pending: Vec::new(),
            grab: None,
            unstored: false,
            unreadable,
            warn: true,
            window: Watch::default(),
            logged: None,
            updates: Updates {
                installed: Installed::detect(),
                news: News::Unknown,
                kept: None,
                looking: None,
                job: None,
                github_check: update::github::check,
                next_check: None,
                background: false,
                replace: Installed::replace,
                restart: false,
            },
            look,
            stored: settings.clone(),
            settings,
        };
        app.apply_look(ctx);
        match arg {
            // The same check as for a file that is picked, and before the
            // folder changes.
            Some(path) if path.is_file() => match checked(&path) {
                Ok(full) => {
                    app.open_workspace(&parent_of(&full));
                    app.open(&app.short(&full));
                }
                Err(why) => {
                    app.open_last();
                    app.say(why);
                }
            },
            Some(path) => app.open_workspace(&path),
            None => app.open_last(),
        }
        if app.updates.installed.is_ok() && app.settings.check_github && app.unreadable.is_none() {
            app.updates.next_check = Some(Instant::now());
        }
        app
    }

    fn open_last(&mut self) {
        if let Some(path) = self.settings.workspace.clone() {
            self.open_workspace(&path);
        } else {
            self.restore_tabs();
        }
    }

    pub fn apply_look(&mut self, ctx: &egui::Context) {
        self.look = Look::new(self.settings.accent);
        self.look.apply(ctx);
        ctx.set_theme(match self.settings.theme {
            ThemeChoice::System => egui::ThemePreference::System,
            ThemeChoice::Light => egui::ThemePreference::Light,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
        });
        let time = if self.settings.animations { 0.15 } else { 0.0 };
        let scroll = if self.settings.animations {
            egui::style::ScrollAnimation::default()
        } else {
            egui::style::ScrollAnimation::none()
        };
        ctx.all_styles_mut(|s| {
            s.animation_time = time;
            s.scroll_animation = scroll;
        });
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    pub fn store_settings(&mut self) {
        match self
            .settings
            .save_changes(&self.stored, &self.dirs.settings)
        {
            Ok(()) => {
                self.stored = self.settings.clone();
                self.unreadable = None;
                self.warn = true;
            }
            Err(NotStored::Unreadable(why)) => self.unreadable = Some(why),
            Err(NotStored::Failed(e)) => self.say(format!("The settings were not saved: {e}")),
        }
    }

    fn places_key(&self) -> String {
        let root = self.ws.as_ref().map(|ws| ws.root().to_string_lossy());
        root.unwrap_or_default().into_owned()
    }

    pub fn places(&self) -> Places {
        let places = self.settings.places.get(&self.places_key());
        places.cloned().unwrap_or_default()
    }

    pub fn edit_places(&mut self, change: impl FnOnce(&mut Places)) {
        let key = self.places_key();
        let places = self.settings.places.entry(key).or_default();
        let before = places.clone();
        change(places);
        if *places != before {
            self.store_settings();
        }
    }

    // ---- workspace ----

    pub fn open_workspace(&mut self, root: &Path) {
        if !self.pending.is_empty() {
            return self.explain_pending();
        }
        if !self.flush() {
            return self.explain_unsaved();
        }
        match Workspace::open(root) {
            Ok(ws) if ws.root().to_str().is_none() => self.say(NOT_TEXT),
            Ok(ws) => {
                self.settings.workspace = Some(ws.root().to_owned());
                // Files that were open without a folder stay open.
                let alone = self.ws.is_none();
                let files: Vec<_> = self.docs.iter().map(|d| d.path.clone()).collect();
                self.ws = Some(ws);
                self.docs.clear();
                self.active = 0;
                self.home = None;
                self.selected = None;
                self.tree.clear();
                self.made.clear();
                self.images.clear();
                self.scanned = false;
                self.scan = None;
                self.filter.clear();
                self.refresh();
                self.store_settings();
                self.restore_tabs();
                for file in files.iter().filter(|_| alone) {
                    self.open(&self.short(file));
                }
            }
            Err(_) => self.say(format!(
                "The folder “{}” could not be opened.",
                root.display()
            )),
        }
    }

    /// Show the system's file dialog, unless one is open already.
    pub fn pick(&mut self, ctx: &egui::Context, what: Pick) {
        if self.picker.is_some() {
            return;
        }
        // Next to the note that is shown, else in the notes folder.
        let near = match self.doc() {
            Some(doc) => Some(parent_of(&doc.full())),
            None => self.ws.as_ref().map(|ws| ws.root().to_owned()),
        };
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(near) = near.filter(|_| what == Pick::File) {
                dialog = dialog.set_directory(near);
            }
            let _ = tx.send(match what {
                Pick::Folder => dialog
                    .set_title("Choose a folder for your notes")
                    .pick_folder(),
                Pick::Releases => dialog
                    .set_title("Choose the folder with new versions of the app")
                    .pick_folder(),
                Pick::Package => dialog
                    .set_title("Choose a new version of the app")
                    .add_filter("AppImage", &["AppImage", "appimage"])
                    .pick_file(),
                Pick::File => dialog
                    .set_title("Open a Markdown or text file")
                    .add_filter(
                        "Markdown and text",
                        // The dialog tells large letters from small ones.
                        &store::NOTE_KINDS
                            .map(|k| [k.to_owned(), k.to_uppercase()])
                            .concat(),
                    )
                    .pick_file(),
            });
            ctx.request_repaint();
        });
        self.picker = Some((what, rx));
    }

    fn picked(&mut self, ctx: &egui::Context, what: Pick, path: &Path) {
        match what {
            Pick::Releases => {
                self.settings.releases = Some(path.to_owned());
                self.store_settings();
                self.check_updates(ctx);
            }
            Pick::Package => {
                let path = path.to_owned();
                self.update_job(ctx, "Checking…", move |now| {
                    update::picked(&path, now).map(News::Found)
                });
            }
            Pick::Folder => self.open_workspace(path),
            Pick::File => self.open_file(path),
        }
    }

    /// Open a file from anywhere, where it is. One in the workspace opens as
    /// the note that it is.
    pub fn open_file(&mut self, path: &Path) {
        match checked(path) {
            Ok(full) => self.open(&self.short(&full)),
            Err(why) => self.say(why),
        }
    }

    // ---- new versions of the app ----

    pub fn ask_update(&mut self) {
        if self.updates.job.is_none()
            && !matches!(&self.updates.news, News::Done { .. } | News::Failed(_))
            && !matches!(&self.updates.news, News::Found(r) if r.download.is_some())
        {
            self.updates.news = News::Unknown;
        }
        self.updates.kept = None;
        self.ask(Dialog::Update);
    }

    /// Find the version to go back to. Whole files are read, so on a thread.
    pub fn look_for_kept(&mut self, ctx: &egui::Context) {
        let updates = &mut self.updates;
        let Ok(installed) = updates.installed.clone() else {
            return;
        };
        if updates.kept.is_some() || updates.looking.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(installed.kept(Version::current()));
            ctx.request_repaint();
        });
        updates.looking = Some(rx);
    }

    /// Work on a thread: a package is read whole, and may be on a slow drive.
    fn update_job(
        &mut self,
        ctx: &egui::Context,
        what: &'static str,
        job: impl FnOnce(Version) -> Result<News, String> + Send + 'static,
    ) {
        if self.updates.job.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job(Version::current()).unwrap_or_else(News::Failed));
            ctx.request_repaint();
        });
        self.updates.news = News::Busy(what);
        self.updates.job = Some(rx);
    }

    pub fn schedule_github(&mut self) {
        self.updates.next_check = self.settings.check_github.then(Instant::now);
    }

    pub fn check_github(&mut self, ctx: &egui::Context, background: bool) {
        if self.updates.job.is_some() || self.updates.installed.is_err() {
            return;
        }
        self.updates.next_check = self
            .settings
            .check_github
            .then(|| Instant::now() + Duration::from_secs(86400));
        self.updates.background = background;
        let check = self.updates.github_check;
        self.update_job(
            ctx,
            "Checking GitHub and downloading any new version…",
            move |now| Ok(check(now)?.map_or(News::Newest, News::Found)),
        );
    }

    /// Look for a newer version in the folder that the user has set.
    pub fn check_updates(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.settings.releases.clone() else {
            return;
        };
        self.update_job(ctx, "Checking…", move |now| {
            Ok(update::find(&folder, now)?.map_or(News::Newest, News::Found))
        });
    }

    /// Replace after confirmation or explicit opt-in to signed updates.
    pub fn install(&mut self, ctx: &egui::Context, release: Release) {
        let Ok(installed) = self.updates.installed.clone() else {
            return;
        };
        if release.version < Version::current() && self.settings.auto_install {
            // A rollback must survive the next startup check.
            self.settings.auto_install = false;
            self.store_settings();
        }
        let replace = self.updates.replace;
        self.update_job(ctx, INSTALLING, move |now| {
            let backup = replace(&installed, &release, now)?;
            let version = release.version;
            Ok(News::Done { version, backup })
        });
    }

    #[cfg(test)]
    pub fn restarting(&self) -> bool {
        self.updates.restart
    }

    fn installing(&self) -> bool {
        self.updates.job.is_some() && self.updates.news == News::Busy(INSTALLING)
    }

    /// Close as usual, with everything that this may ask, and then start the
    /// file that is now in the app's place.
    pub fn restart(&mut self, ctx: &egui::Context) {
        self.dialog = None;
        self.updates.restart = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn poll_updates(&mut self, ctx: &egui::Context) {
        if let Some(next) = self.updates.next_check {
            if next > Instant::now() {
                ctx.request_repaint_after(next.saturating_duration_since(Instant::now()));
            } else if self.dialog != Some(Dialog::Update)
                && self.updates.job.is_none()
                && !matches!(self.updates.news, News::Done { .. })
            {
                self.check_github(ctx, true);
            }
        }
        if let Some(looking) = &self.updates.looking {
            match looking.try_recv() {
                Ok(kept) => self.updates.kept = Some(kept),
                Err(TryRecvError::Disconnected) => self.updates.kept = Some(Kept::default()),
                Err(TryRecvError::Empty) => {}
            }
            if self.updates.kept.is_some() {
                self.updates.looking = None;
            }
        }
        let Some(job) = &self.updates.job else { return };
        let news = match job.try_recv() {
            Ok(news) => news,
            Err(TryRecvError::Disconnected) => News::Failed("The check was interrupted.".into()),
            Err(TryRecvError::Empty) => return,
        };
        self.updates.job = None;
        if std::mem::take(&mut self.updates.background) {
            match &news {
                News::Found(release)
                    if self.settings.auto_install
                        && self.settings.check_github
                        && release.download.is_some() =>
                {
                    self.install(ctx, release.clone());
                    return;
                }
                News::Failed(_) if self.dialog != Some(Dialog::Update) => {
                    self.updates.news = news;
                    return;
                }
                _ => {}
            }
        }
        // The result of an installation must not pass unseen.
        if self.dialog != Some(Dialog::Update) {
            match &news {
                News::Done { version, .. } => {
                    self.say(format!(
                        "Version {version} is installed. It starts next time."
                    ));
                }
                News::Failed(why) => self.say(why.clone()),
                _ => {}
            }
        }
        self.updates.news = news;
    }

    /// The path that a tab uses for `path`: a file has only one, so it can
    /// never be open twice.
    fn short(&self, path: &Path) -> PathBuf {
        let inside = self.ws.as_ref().and_then(|ws| {
            let rel = path.strip_prefix(ws.root()).ok()?;
            (!rel.as_os_str().is_empty()).then_some(rel)
        });
        inside.unwrap_or(path).to_owned()
    }

    /// The folder that work on `path` is confined to, and the path in it.
    fn locate(&self, path: &Path) -> store::Result<(Workspace, PathBuf)> {
        if !path.is_absolute() {
            let ws = self.ws.clone().ok_or(StoreError::Missing)?;
            return Ok((ws, path.to_owned()));
        }
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(StoreError::Outside);
        };
        let ws = Workspace::open(dir)?;
        // A folder on the way has become a link since the path was stored.
        if ws.root() != dir {
            return Err(StoreError::Outside);
        }
        Ok((ws, name.into()))
    }

    /// Ask for a fresh look at the folder.
    pub fn refresh(&mut self) {
        self.rescan = true;
        self.next_scan = Instant::now();
    }

    /// Scanning happens on a thread, so that a huge folder cannot freeze the UI.
    fn poll_scan(&mut self, ctx: &egui::Context, focused: bool) {
        if let Some((started, rx)) = &self.scan {
            match rx.try_recv() {
                Ok(result) => {
                    // Slow folders are scanned less often.
                    self.next_scan =
                        Instant::now() + (started.elapsed() * 10).max(CHECK_DISK_EVERY);
                    match result {
                        Ok(tree) => {
                            self.tree = tree;
                            self.scan_failed = false;
                        }
                        Err(e) => {
                            // Not again on every scan.
                            if !std::mem::replace(&mut self.scan_failed, true) {
                                self.say(e.to_string());
                            }
                        }
                    }
                    self.scanned = true;
                    self.scan = None;
                }
                Err(TryRecvError::Disconnected) => self.scan = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let due = self.rescan || (focused && Instant::now() >= self.next_scan);
        if self.scan.is_none() && due {
            self.rescan = false;
            self.check_disk();
            let Some(ws) = self.ws.clone() else {
                self.next_scan = Instant::now() + CHECK_DISK_EVERY;
                return;
            };
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(ws.scan());
                ctx.request_repaint();
            });
            self.scan = Some((Instant::now(), rx));
        }
    }

    // ---- tabs ----

    pub fn doc(&self) -> Option<&Doc> {
        self.docs.get(self.active)
    }

    pub fn doc_mut(&mut self) -> Option<&mut Doc> {
        self.docs.get_mut(self.active)
    }

    /// Open `rel` in a tab, or go to the tab that already has it. Either way
    /// it takes the place of an empty tab that is being shown.
    pub fn open(&mut self, rel: &Path) {
        let slot = self.home.filter(|_| self.on_home());
        if let Some(i) = self.docs.iter().position(|d| d.path == rel) {
            if slot.is_some() {
                self.home = None;
            }
            self.activate(i);
        } else {
            match self.load(rel) {
                Ok(doc) => {
                    let at = slot.unwrap_or(self.active + 1).min(self.docs.len());
                    self.leave();
                    if slot.is_some() {
                        self.home = None;
                    } else if let Some(home) = &mut self.home
                        && *home >= at
                    {
                        *home += 1;
                    }
                    self.docs.insert(at, doc);
                    self.show_active(at);
                }
                Err(e) => {
                    // Notes in the workspace are looked up in the tree, but
                    // nothing else tells that a file elsewhere is gone.
                    if rel.is_absolute() && matches!(e, StoreError::Missing) {
                        self.edit_places(|p| p.recent.retain(|r| r != rel));
                    }
                    return self.say(format!("{}: {e}", name_of(rel)));
                }
            }
        }
        self.edit_places(|p| p.visit(rel));
    }

    /// Whether the tab without a note is the one shown.
    pub fn on_home(&self) -> bool {
        self.home.is_some() && self.active == self.docs.len()
    }

    /// Show the tab without a note, adding it next to the current one. There
    /// is never a second: it would look exactly the same.
    pub fn new_tab(&mut self) {
        if self.ws.is_none() && self.docs.is_empty() {
            return;
        }
        if !self.on_home() {
            self.home = self.home.or(Some((self.active + 1).min(self.docs.len())));
            self.show_home();
        }
        self.focus_home = true;
    }

    pub fn show_home(&mut self) {
        self.leave();
        self.show_active(self.docs.len());
        self.focus_home = true;
    }

    pub fn close_home(&mut self) {
        let shown = self.on_home();
        let at = self.tabs().iter().position(Option::is_none);
        self.home = None;
        if let (true, Some(at)) = (shown, at) {
            self.show_neighbour(at);
        }
    }

    /// All tabs from left to right: the index of a note, or `None` for the
    /// tab without one.
    pub fn tabs(&self) -> Vec<Option<usize>> {
        let mut tabs: Vec<_> = (0..self.docs.len()).map(Some).collect();
        if let Some(home) = self.home {
            tabs.insert(home.min(tabs.len()), None);
        }
        tabs
    }

    /// Show the tab that took the place of a closed one.
    fn show_neighbour(&mut self, at: usize) {
        let tabs = self.tabs();
        match tabs.get(at.min(tabs.len().saturating_sub(1))) {
            Some(Some(i)) => self.show_active(*i),
            Some(None) => self.show_home(),
            None => self.show_active(0),
        }
    }

    fn load(&self, path: &Path) -> store::Result<Doc> {
        if !store::is_note(path) || path.to_str().is_none() {
            return Err(StoreError::BadName(
                "Only .md and .txt files can be opened.",
            ));
        }
        let (ws, rel) = self.locate(path)?;
        let raw = ws.read(&rel)?;
        let mut doc = Doc::new(path.to_owned(), ws, raw, self.settings.view);
        doc.recovery = self
            .drafts
            .get(&doc.full())
            .map(|d| d.text)
            .filter(|text| *text != doc.text);
        Ok(doc)
    }

    fn restore_tabs(&mut self) {
        let mut places = self.places();
        // Settings from before there were tabs only know the last note.
        if places.tabs.is_empty() {
            places.tabs.extend(places.last.clone());
        }
        for path in &mut places.tabs {
            *path = self.short(path);
            // Notes deleted in the meantime are simply not reopened.
            if !self.docs.iter().any(|d| d.path == *path)
                && let Ok(doc) = self.load(path)
            {
                self.docs.push(doc);
            }
        }
        if !self.docs.is_empty() {
            let last = places.last.map(|path| self.short(&path));
            let last = self
                .docs
                .iter()
                .position(|d| Some(&d.path) == last.as_ref());
            self.show_active(last.unwrap_or(0));
        }
        // Settings from before there was a list of recent notes.
        self.edit_places(|p| {
            for path in places.tabs {
                if !p.recent.contains(&path) {
                    p.recent.push(path);
                }
            }
        });
    }

    pub fn activate(&mut self, index: usize) {
        let Some(doc) = self.docs.get(index) else {
            return;
        };
        if index == self.active {
            self.selected = selectable(doc);
            self.focus_editor = true;
            return;
        }
        self.leave();
        self.show_active(index);
    }

    /// The next tab to the right or left, going round at the ends.
    pub fn cycle(&mut self, forward: bool) {
        let tabs = self.tabs();
        let shown = Some(self.active).filter(|i| *i < self.docs.len());
        let n = tabs.len();
        if let Some(at) = tabs.iter().position(|t| *t == shown)
            && n > 1
        {
            match tabs[(at + if forward { 1 } else { n - 1 }) % n] {
                Some(i) => self.activate(i),
                None => self.show_home(),
            }
        }
    }

    /// Unfinished input method text stays in the note it was typed in.
    fn leave(&mut self) {
        if std::mem::take(&mut self.composing)
            && let Some(doc) = self.docs.get_mut(self.active)
        {
            // While composing, the selection covers the unfinished text. Leave
            // only a cursor, or typing would replace it on the way back.
            let end = doc.sel.end;
            let range = std::mem::replace(&mut doc.sel, end..end);
            self.left_ime = Some(LeftIme {
                doc: doc.id,
                text: slice(&doc.text, &range),
                range,
            });
        }
    }

    /// Whether the text arrived in the very note where it had started.
    pub fn same_note(pending: &Pending) -> bool {
        pending.here.is_some_and(|(id, _)| id == pending.left.doc)
    }

    /// Name of the note that `place` stands for, if it is still open.
    pub fn place_name(&self, pending: &Pending, place: Place) -> Option<String> {
        let id = match place {
            Place::Origin => pending.left.doc,
            Place::Here => pending.here?.0,
            Place::Nowhere => return None,
        };
        let doc = self.docs.iter().find(|d| d.id == id)?;
        let short = doc.path.with_extension("");
        // «a.md» and «a.txt» need their extensions to be told apart.
        let twin = |d: &Doc| d.id != id && d.path.with_extension("") == short;
        let name = if self.docs.iter().any(twin) {
            &doc.path
        } else {
            &short
        };
        Some(name.display().to_string())
    }

    /// How many waiting texts, from the first on, have the very same choice of
    /// notes. Only these can share one answer.
    pub fn alike_pending(&self) -> usize {
        let notes = |p: &Pending| (p.left.doc, p.here.map(|(id, _)| id));
        let first = self.pending.first().map(notes);
        let same = |p: &&Pending| Some(notes(p)) == first;
        self.pending.iter().take_while(same).count()
    }

    /// Write the first pending text, or all that are like it, where the user
    /// said.
    pub fn settle_pending(&mut self, ctx: &egui::Context, place: Place, all: bool) {
        let count = self.alike_pending().min(if all { usize::MAX } else { 1 });
        for _ in 0..count {
            let pending = self.pending.remove(0);
            if let Err(back) = self.settle(ctx, pending, place) {
                // Nowhere to write it. Keep it and let the user choose again.
                self.pending.insert(0, back);
                break;
            }
        }
        if self.pending.is_empty() {
            // Settled by the user: later text belongs to the current note.
            self.left_ime = None;
        }
    }

    /// Gives the text back if the place chosen for it does not exist.
    fn settle(
        &mut self,
        ctx: &egui::Context,
        pending: Pending,
        place: Place,
    ) -> Result<(), Pending> {
        let id = match place {
            Place::Origin => Some(pending.left.doc),
            Place::Here => pending.here.map(|(id, _)| id),
            Place::Nowhere => return Ok(()),
        };
        let found = id.and_then(|id| Some((id, self.docs.iter().position(|d| d.id == id)?)));
        let Some((id, i)) = found else {
            return Err(pending);
        };
        let Pending { text, left, here } = pending;
        let doc = &mut self.docs[i];
        let old = match (place, here) {
            // Complete the unfinished text, if it is still there.
            (Place::Origin, _) if slice(&doc.text, &left.range) == left.text => left.range,
            (Place::Here, Some((_, at))) => {
                let at = at.min(doc.text.chars().count());
                at..at
            }
            _ => doc.sel.end..doc.sel.end,
        };
        let chars = doc.text.chars();
        let head: String = chars.clone().take(old.start).collect();
        let tail: String = chars.skip(old.end).collect();
        let end = old.start + text.chars().count();
        let edit = Edit {
            text: format!("{head}{text}{tail}"),
            sel: end..end,
        };
        doc.apply(ctx, edit);
        // What is still waiting for this note goes after what was just written.
        let shift = |at: usize| {
            if at >= old.start {
                at.max(old.end) - old.end + end
            } else {
                at
            }
        };
        for p in &mut self.pending {
            if let Some((doc, at)) = &mut p.here
                && *doc == id
            {
                *at = shift(*at);
            }
            if p.left.doc == id {
                if place == Place::Origin {
                    p.left.range = end..end;
                    p.left.text.clear();
                } else {
                    p.left.range = shift(p.left.range.start)..shift(p.left.range.end);
                }
            }
        }
        self.activate(i);
        self.update_hits();
        Ok(())
    }

    fn show_active(&mut self, index: usize) {
        self.active = index;
        self.selected = self.doc().and_then(selectable);
        self.opened = Instant::now();
        self.focus_editor = true;
        self.focus_home = false;
        self.reveal = None;
        self.scroll_tab = true;
        self.update_hits();
        self.remember_tabs();
    }

    fn remember_tabs(&mut self) {
        let tabs: Vec<_> = self.docs.iter().map(|d| d.path.clone()).collect();
        let last = self.doc().map(|d| d.path.clone());
        self.edit_places(|p| {
            // Showing the tab without a note does not change the last one.
            if last.is_some() || tabs.is_empty() {
                p.last = last;
            }
            p.tabs = tabs;
        });
    }

    pub fn close_active(&mut self) {
        if self.on_home() {
            self.close_home();
        } else {
            self.close(self.active);
        }
    }

    /// Close a tab, asking first if it has unsaved text.
    pub fn close(&mut self, index: usize) {
        match self.docs.get(index) {
            Some(doc) if doc.dirty => self.ask(Dialog::Close {
                path: doc.path.clone(),
            }),
            Some(_) => self.remove(index),
            None => {}
        }
    }

    /// Close a tab and forget its unsaved text, as the user asked.
    pub fn discard(&mut self, path: &Path) {
        let Some(i) = self.docs.iter().position(|d| d.path == path) else {
            return;
        };
        // A draft that is still on offer is older than this text: keep it.
        if self.docs[i].recovery.is_none() {
            self.drafts.remove(&self.docs[i].full());
        }
        self.remove(i);
    }

    fn remove(&mut self, index: usize) {
        let shown = index == self.active;
        if shown {
            self.leave();
        }
        let at = self.tabs().iter().position(|t| *t == Some(index));
        self.docs.remove(index);
        if let Some(home) = &mut self.home
            && *home > index
        {
            *home -= 1;
        }
        if shown {
            self.show_neighbour(at.unwrap_or(0));
        } else {
            if index < self.active {
                self.active -= 1;
            }
            self.remember_tabs();
        }
    }

    // ---- saving ----

    fn explain_pending(&mut self) {
        self.say("First choose where the waiting text goes.");
    }

    fn explain_unsaved(&mut self) {
        if let Some(i) = self.docs.iter().position(|d| d.dirty) {
            self.activate(i);
        }
        self.say("This note is not saved. First choose what to do with it.");
    }

    /// Save every tab. `false` means that some text is still unsaved.
    pub fn flush(&mut self) -> bool {
        // Not `all`: one failure must not keep the others from being saved.
        (0..self.docs.len()).filter(|i| !self.flush_at(*i)).count() == 0
    }

    pub fn flush_active(&mut self) -> bool {
        self.flush_at(self.active)
    }

    fn flush_at(&mut self, index: usize) -> bool {
        let Some(doc) = self.docs.get_mut(index) else {
            return true;
        };
        if !doc.dirty {
            return true;
        }
        if doc.conflict.is_some() {
            return false;
        }
        let raw = doc.enc.encode(&doc.text);
        match doc.ws.save(doc.rel(), &raw, &doc.disk) {
            Ok(()) => {
                doc.disk = raw;
                doc.dirty = false;
                doc.failed = None;
                doc.retry = None;
                doc.drafted = None;
                if doc.recovery.is_none() {
                    self.drafts.remove(&doc.full());
                }
                return true;
            }
            Err(StoreError::Conflict) => doc.conflict = Some(Conflict::Changed),
            Err(StoreError::Missing | StoreError::Outside) => {
                doc.conflict = Some(Conflict::Missing);
            }
            Err(e) => {
                doc.failed = Some(match e {
                    StoreError::TooBig => {
                        "The note is larger than 10 MB. Split it into smaller ones.".into()
                    }
                    e => e.to_string(),
                });
                doc.retry = Some(Instant::now() + RETRY_AFTER);
            }
        }
        self.keep_draft(index);
        false
    }

    /// Copy unsaved text to the recovery folder.
    fn keep_draft(&mut self, index: usize) {
        let Some(doc) = self.docs.get_mut(index) else {
            return;
        };
        // An older draft that is still on offer must not be written over.
        if doc.recovery.is_some() || !doc.dirty {
            return;
        }
        doc.drafted = Some(Instant::now());
        if let Err(e) = self.drafts.put(&doc.full(), &doc.text) {
            self.say(format!("No recovery copy could be kept: {e}"));
        }
    }

    fn keep_drafts(&mut self) {
        for i in 0..self.docs.len() {
            self.keep_draft(i);
        }
    }

    /// Notice edits made by other programs, in every tab.
    fn check_disk(&mut self) {
        let mut updated = None;
        for doc in &mut self.docs {
            match doc.ws.read(doc.rel()) {
                Ok(raw) if raw == doc.disk => {
                    // Gone and back again, or changed and changed back.
                    doc.conflict = None;
                }
                Ok(raw) if raw == doc.enc.encode(&doc.text) => {
                    doc.disk = raw;
                    doc.dirty = false;
                    doc.conflict = None;
                }
                Ok(_) if doc.dirty => doc.conflict = Some(Conflict::Changed),
                Ok(raw) => {
                    doc.load_raw(raw);
                    updated = Some(doc.name());
                }
                Err(StoreError::Missing | StoreError::Outside) => {
                    doc.conflict = Some(Conflict::Missing);
                }
                // The folder went together with the file.
                Err(StoreError::RootChanged) if doc.path.is_absolute() => {
                    doc.conflict = Some(Conflict::Missing);
                }
                // It exists but is no longer readable text.
                Err(StoreError::NotUtf8 | StoreError::TooBig) => {
                    doc.conflict = Some(Conflict::Changed);
                }
                Err(_) => {}
            }
        }
        if let Some(name) = updated {
            self.say(format!(
                "“{name}” was changed by another program and has been reloaded."
            ));
        }
    }

    // The next few act on the active tab, from its banner.

    /// Conflict: keep the version on disk.
    pub fn take_disk(&mut self) {
        let Some(doc) = self.docs.get_mut(self.active) else {
            return;
        };
        match doc.ws.read(doc.rel()) {
            Ok(raw) => doc.load_raw(raw),
            Err(e) => self.say(e.to_string()),
        }
    }

    /// Conflict: write our text over the version on disk, as the user asked.
    pub fn overwrite_disk(&mut self) {
        let Some(doc) = self.docs.get_mut(self.active) else {
            return;
        };
        match doc.ws.read(doc.rel()) {
            Ok(raw) => {
                doc.disk = raw;
                doc.conflict = None;
                doc.dirty = true;
                self.flush_active();
            }
            Err(e) => self.say(e.to_string()),
        }
    }

    /// Keep both versions: ours goes to a new file, which takes over the tab.
    pub fn save_copy(&mut self) {
        let Some(doc) = self.docs.get(self.active) else {
            return;
        };
        let ws = &doc.ws;
        let stem = doc.path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = doc.path.extension().unwrap_or_default().to_string_lossy();
        let mut dir = parent_of(doc.rel());
        if !ws.exists(&dir) {
            dir = PathBuf::new();
        }
        let name = ws.free_name(&dir, &format!("{stem} (copy)"), &ext);
        let raw = doc.enc.encode(&doc.text);
        match ws.create_note(&dir, &name, &raw) {
            Ok(rel) => {
                if doc.recovery.is_none() {
                    self.drafts.remove(&doc.full());
                }
                let new = doc.beside(&rel);
                let old = self.active;
                self.open(&new);
                self.remove(old);
                self.refresh();
                self.say(format!("Your text is in “{name}”."));
            }
            Err(e) => self.say(e.to_string()),
        }
    }

    /// Missing file: write it again in the same place.
    pub fn restore_missing(&mut self) {
        let Some(doc) = self.docs.get_mut(self.active) else {
            return;
        };
        let raw = doc.enc.encode(&doc.text);
        let dir = parent_of(doc.rel());
        match doc.ws.create_note(&dir, &doc.name(), &raw) {
            Ok(_) => {
                if doc.recovery.is_none() {
                    self.drafts.remove(&doc.full());
                }
                doc.disk = raw;
                doc.dirty = false;
                doc.conflict = None;
                self.refresh();
            }
            Err(StoreError::Exists(_)) => self.check_disk(),
            Err(StoreError::Missing | StoreError::Outside) => self.save_copy(),
            Err(e) => self.say(e.to_string()),
        }
    }

    pub fn close_missing(&mut self) {
        self.keep_draft(self.active);
        self.remove(self.active);
    }

    pub fn use_recovery(&mut self, accept: bool) {
        let Some(doc) = self.docs.get_mut(self.active) else {
            return;
        };
        let draft = doc.recovery.take();
        self.drafts.remove(&doc.full());
        if accept {
            doc.replace_text = draft;
        }
    }

    // ---- editing ----

    /// Selected characters, also while the focus is elsewhere.
    pub fn selection(&self) -> std::ops::Range<usize> {
        self.doc().map_or(0..0, |d| d.sel.clone())
    }

    pub fn select(&mut self, ctx: &egui::Context, sel: std::ops::Range<usize>) {
        let Some(doc) = self.doc_mut() else { return };
        let id = doc.editor_id();
        let mut state = TextEditState::load(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(char_range(&sel)));
        state.store(ctx, id);
        doc.sel = sel;
    }

    /// Apply `edit` to the active note as one undo step.
    pub fn apply(&mut self, ctx: &egui::Context, edit: Edit) {
        let Some(doc) = self.doc_mut() else { return };
        let end = edit.sel.end;
        doc.apply(ctx, edit);
        self.update_hits();
        self.reveal = Some(end);
        self.focus_editor = true;
    }

    pub fn emphasis(&mut self, ctx: &egui::Context, marker: &str) {
        self.markdown_edit(ctx, |text, sel| edit::toggle_emphasis(text, sel, marker));
    }

    pub fn link(&mut self, ctx: &egui::Context) {
        self.markdown_edit(ctx, edit::insert_link);
    }

    fn markdown_edit(
        &mut self,
        ctx: &egui::Context,
        f: impl FnOnce(&str, std::ops::Range<usize>) -> Edit,
    ) {
        let sel = self.selection();
        match self.docs.get(self.active) {
            Some(doc) if doc.is_markdown() => {
                let edit = f(&doc.text, sel);
                self.apply(ctx, edit);
            }
            Some(_) => self.say("Formatting works in .md files."),
            None => {}
        }
    }

    pub fn move_lines(&mut self, ctx: &egui::Context, up: bool) {
        let sel = self.selection();
        let edit = self.doc().and_then(|d| edit::move_lines(&d.text, sel, up));
        if let Some(edit) = edit {
            self.apply(ctx, edit);
        }
    }

    pub fn duplicate_lines(&mut self, ctx: &egui::Context) {
        let sel = self.selection();
        if let Some(edit) = self.doc().map(|d| edit::duplicate_lines(&d.text, sel)) {
            self.apply(ctx, edit);
        }
    }

    pub fn update_hits(&mut self) {
        self.find.hits = match self.docs.get(self.active) {
            Some(doc) if self.find.open => edit::find_all(&doc.text, &self.find.query),
            _ => Vec::new(),
        };
        self.find.current = self
            .find
            .current
            .min(self.find.hits.len().saturating_sub(1));
    }

    /// Select the next or previous match, starting from the cursor.
    pub fn find_step(&mut self, ctx: &egui::Context, forward: bool) {
        if self.find.hits.is_empty() {
            return;
        }
        let sel = self.selection();
        let hits = &self.find.hits;
        let index = if forward {
            let from = if sel.is_empty() {
                sel.start
            } else {
                sel.start + 1
            };
            hits.iter().position(|h| h.start >= from).unwrap_or(0)
        } else {
            hits.iter()
                .rposition(|h| h.start < sel.start)
                .unwrap_or(hits.len() - 1)
        };
        self.show_hit(ctx, index);
    }

    pub fn show_hit(&mut self, ctx: &egui::Context, index: usize) {
        let Some(hit) = self.find.hits.get(index).cloned() else {
            return;
        };
        self.find.current = index;
        self.reveal = Some(hit.end);
        self.select(ctx, hit);
    }

    /// Move the cursor to character `at`, extending the selection if asked.
    pub fn go_to(&mut self, ctx: &egui::Context, at: usize, extend: bool) {
        let sel = self.selection();
        let sel = match (extend, at < sel.start) {
            (false, _) => at..at,
            (true, true) => at..sel.end,
            (true, false) => sel.start..at,
        };
        self.reveal = Some(at);
        self.select(ctx, sel);
    }

    pub fn follow(&mut self, ctx: &egui::Context, dest: &str) {
        let Some(doc) = self.docs.get(self.active) else {
            return;
        };
        match preview::link_target(dest, doc.rel()) {
            LinkTarget::Web(url) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            LinkTarget::Note(rel) => {
                let path = self.short(&doc.beside(&rel));
                self.open(&path);
            }
            LinkTarget::Blocked => self.say("For safety, this link does not open from here."),
        }
    }

    // ---- files ----

    /// The folder new items go to: the selected one, or the selected note's.
    pub fn target_dir(&self) -> PathBuf {
        let Some(sel) = &self.selected else {
            return PathBuf::new();
        };
        let is_dir = self.ws.as_ref().is_some_and(|ws| ws.is_dir(sel));
        if is_dir { sel.clone() } else { parent_of(sel) }
    }

    /// The user stays after all.
    pub fn cancel_dialog(&mut self) {
        self.dialog = None;
        self.dialog_error = None;
        self.updates.restart = false;
        self.focus_editor = true;
    }

    pub fn ask(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        self.dialog_error = None;
        self.dialog_focus = true;
    }

    pub fn ask_new_note(&mut self, dir: PathBuf) {
        let Some(ws) = &self.ws else {
            return self.explain_no_folder();
        };
        let name = ws.free_name(&dir, "New note", "md");
        let name = name.trim_end_matches(".md").to_owned();
        self.ask(Dialog::NewNote {
            dir,
            name,
            markdown: true,
        });
    }

    pub fn ask_new_folder(&mut self, dir: PathBuf) {
        let Some(ws) = &self.ws else {
            return self.explain_no_folder();
        };
        let name = ws.free_name(&dir, "New folder", "");
        self.ask(Dialog::NewFolder { dir, name });
    }

    fn explain_no_folder(&mut self) {
        self.say("Open a folder first. New notes and folders are created in it.");
    }

    pub fn ask_rename(&mut self, path: &Path) {
        if path.is_absolute() {
            return self.say("Only notes in the open folder can be renamed here.");
        }
        self.ask(Dialog::Rename {
            path: path.to_owned(),
            name: name_of(path),
        });
    }

    /// Carry out the open dialog. It stays open if something went wrong.
    pub fn confirm(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.clone() else {
            return;
        };
        let result = match dialog {
            Dialog::NewNote {
                dir,
                name,
                markdown,
            } => {
                let name = name.trim();
                let name = if store::is_note(Path::new(name)) {
                    name.to_owned()
                } else {
                    format!("{name}.{}", if markdown { "md" } else { "txt" })
                };
                self.create_note(&dir, &name)
            }
            Dialog::NewFolder { dir, name } => self.create_folder(&dir, name.trim()),
            Dialog::Rename { path, name } => {
                let mut name = name.trim().to_owned();
                // Leaving out the extension keeps the old one.
                if let Some(ext) = path.extension()
                    && store::is_note(&path)
                    && !store::is_note(Path::new(&name))
                    && !name.is_empty()
                {
                    name = format!("{name}.{}", ext.to_string_lossy());
                }
                self.relocate(&path, &parent_of(&path), &name)
            }
            Dialog::Move { .. } => Ok(()),
            Dialog::Trash { path } => self.trash(&path),
            Dialog::Close { path } => {
                if let Some(i) = self.docs.iter().position(|d| d.path == path) {
                    if self.flush_at(i) {
                        self.remove(i);
                    } else {
                        // Stay open and show what went wrong.
                        self.activate(i);
                        self.say("It was not saved, so the tab stayed open.");
                    }
                }
                Ok(())
            }
            Dialog::Quit => {
                self.quitting = true;
                self.keep_drafts();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                Ok(())
            }
            Dialog::Shortcuts | Dialog::Settings { .. } | Dialog::Update => Ok(()),
        };
        match result {
            Ok(()) => self.dialog = None,
            Err(e) => self.dialog_error = Some(e.to_string()),
        }
    }

    fn create_note(&mut self, dir: &Path, name: &str) -> store::Result<()> {
        self.check_free(&dir.join(name), None)?;
        let Some(ws) = &self.ws else { return Ok(()) };
        let rel = ws.create_note(dir, name, "")?;
        self.expand(dir);
        self.refresh();
        self.open(&rel);
        if self.settings.view == ViewMode::Preview {
            self.set_view(ViewMode::Split);
        }
        Ok(())
    }

    fn create_folder(&mut self, dir: &Path, name: &str) -> store::Result<()> {
        let Some(ws) = &self.ws else { return Ok(()) };
        let rel = ws.create_dir(dir, name)?;
        self.expand(&rel);
        self.made.push(rel.clone());
        self.selected = Some(rel);
        self.refresh();
        Ok(())
    }

    /// Whether the sidebar shows `node`: every note, but only the folders that
    /// lead to a Markdown file or to a folder made just now.
    pub fn in_sidebar(&self, node: &Node) -> bool {
        !node.is_dir() || node.markdown || self.made.iter().any(|d| d.starts_with(&node.path))
    }

    /// Rename or move, and keep favourites and the open note pointing at it.
    pub fn relocate(&mut self, from: &Path, dir: &Path, name: &str) -> store::Result<()> {
        if !self.settle_inside(from) {
            return Err(StoreError::BadName("The open note is not saved yet."));
        }
        self.check_free(&dir.join(name), Some(from))?;
        let Some(ws) = &self.ws else { return Ok(()) };
        // Drafts are touched only if the name is free. Being killed half-way
        // can then never hide the draft of a note that exists.
        let target = dir.join(name);
        if target != from && ws.exists(&target) {
            return Err(StoreError::Exists(name.to_owned()));
        }
        // Unsaved text on offer moves along, also for notes that are not open.
        // It is copied first, so that no failure can leave a note without it.
        let (old, new) = (ws.root().join(from), ws.root().join(&target));
        let result = if old == new {
            ws.relocate(from, dir, name)
        } else {
            let moving = self.drafts.begin_move(&old, &new).map_err(StoreError::Io)?;
            let result = ws.relocate(from, dir, name);
            let ended = self.drafts.end_move(moving, result.is_ok());
            if let Err(e) = ended {
                self.say(format!("A recovery copy could not be put back: {e}"));
            }
            result
        };
        let to = result?;
        self.edit_places(|p| p.relocate(from, &to));
        if let Some(sel) = &mut self.selected
            && let Some(new) = moved(sel, from, &to)
        {
            *sel = new;
        }
        for dir in &mut self.made {
            if let Some(new) = moved(dir, from, &to) {
                *dir = new;
            }
        }
        for doc in &mut self.docs {
            if let Some(new) = moved(&doc.path, from, &to) {
                doc.path = new;
                doc.derive();
                self.images.clear();
            }
        }
        self.expand(dir);
        self.refresh();
        Ok(())
    }

    /// Refuse a path that an open tab stands for, even if its file is gone:
    /// two tabs must never share one path.
    fn check_free(&self, to: &Path, moving: Option<&Path>) -> store::Result<()> {
        let taken = self.docs.iter().any(|d| {
            d.path.starts_with(to) && !moving.is_some_and(|from| d.path.starts_with(from))
        });
        if taken {
            return Err(StoreError::BadName(
                "An open tab has this path. Close it first.",
            ));
        }
        Ok(())
    }

    pub fn move_to(&mut self, from: &Path, dir: &Path) {
        if from.parent() == Some(dir) || from == dir {
            return;
        }
        match self.relocate(from, dir, &name_of(from)) {
            Ok(()) => {
                let place = if dir.as_os_str().is_empty() {
                    "to the top folder".to_owned()
                } else {
                    format!("to “{}”", name_of(dir))
                };
                self.say(format!("“{}” was moved {place}.", name_of(from)));
            }
            Err(e) => self.say(e.to_string()),
        }
    }

    fn trash(&mut self, path: &Path) -> store::Result<()> {
        // Save first, so that the copy in the trash is complete.
        if !self.settle_inside(path) {
            return Err(StoreError::BadName("The open note is not saved yet."));
        }
        let Some(ws) = &self.ws else { return Ok(()) };
        ws.trash(path)?;
        while let Some(i) = self.docs.iter().position(|d| d.path.starts_with(path)) {
            self.remove(i);
        }
        self.selected.take_if(|p| p.starts_with(path));
        self.made.retain(|d| !d.starts_with(path));
        self.edit_places(|p| p.forget(path));
        self.refresh();
        self.say(format!("“{}” was moved to the trash.", name_of(path)));
        Ok(())
    }

    /// Save the open notes that are `path` or lie inside it.
    fn settle_inside(&mut self, path: &Path) -> bool {
        (0..self.docs.len())
            .filter(|i| self.docs[*i].path.starts_with(path) && !self.flush_at(*i))
            .count()
            == 0
    }

    fn expand(&mut self, dir: &Path) {
        let dirs: Vec<PathBuf> = dir
            .ancestors()
            .filter(|d| !d.as_os_str().is_empty())
            .map(Path::to_owned)
            .collect();
        self.edit_places(|p| {
            for d in dirs {
                if !p.expanded.contains(&d) {
                    p.expanded.push(d);
                }
            }
        });
    }

    pub fn toggle_expanded(&mut self, dir: &Path) {
        self.edit_places(|p| {
            if p.expanded.iter().any(|d| d == dir) {
                p.expanded.retain(|d| d != dir);
            } else {
                p.expanded.push(dir.to_owned());
            }
        });
    }

    pub fn toggle_favorite(&mut self, path: &Path) {
        self.edit_places(|p| p.toggle_favorite(path));
    }

    pub fn view(&self) -> ViewMode {
        self.doc().map_or(self.settings.view, |d| d.view)
    }

    /// Change the active tab's view; new tabs start with the same one.
    pub fn set_view(&mut self, view: ViewMode) {
        if let Some(doc) = self.doc_mut() {
            doc.view = view;
        }
        self.focus_editor = view != ViewMode::Preview;
        if self.settings.view != view {
            self.settings.view = view;
            self.store_settings();
        }
    }

    // ---- every frame ----

    /// Remember the size of the window, for the next start.
    fn watch_window(&mut self, ctx: &egui::Context) {
        let (view, time) = ctx.input(|i| (i.viewport().clone(), i.time));
        if view.minimized == Some(true) {
            return;
        }
        let maximized = view.maximized == Some(true);
        // Without the user's zoom, as the window is measured.
        let zoom = ctx.zoom_factor();
        let size = ctx.content_rect().size() * zoom;
        if view.fullscreen == Some(true) {
            return self.window.full_screen(size, time);
        }
        if self.logged != view.maximized {
            self.logged = view.maximized;
            let state = if maximized {
                "maximized"
            } else {
                "not maximized"
            };
            window::log(&format!("shown {state}, {}x{}", size.x, size.y));
        }
        let screen = view.monitor_size;
        if !maximized && let Some(smaller) = self.window.fit(size, screen.map(|s| s * zoom)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(smaller / zoom));
            return;
        }
        let known = self.settings.window;
        if let Some(new) = self.window.step(known, size, maximized, time) {
            self.settings.window = new;
            window::log(&format!("remembering {new}"));
            self.store_settings();
        } else if self.window.waiting() {
            ctx.request_repaint_after(Duration::from_millis(1050));
        }
    }

    /// The last things to store. The notes are not among them.
    fn close_window(&mut self) {
        if let Some(new) = self.window.last(self.settings.window) {
            self.settings.window = new;
        }
        window::log(&format!("closing, remembering {}", self.settings.window));
        // Also what could not be stored when it changed.
        if self.settings != self.stored {
            self.store_settings();
        }
    }

    /// Background work: folder picker, autosave, drafts, external changes.
    pub fn tick(&mut self, ctx: &egui::Context) {
        self.watch_window(ctx);
        if let Some((what, rx)) = &self.picker {
            let what = *what;
            match rx.try_recv() {
                Ok(choice) => {
                    self.picker = None;
                    if let Some(path) = choice {
                        self.picked(ctx, what, &path);
                    }
                }
                Err(TryRecvError::Disconnected) => self.picker = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        self.poll_updates(ctx);
        let (focused, closing) = ctx.input(|i| (i.focused, i.viewport().close_requested()));
        self.track_ime(ctx);
        self.poll_scan(ctx, focused);
        self.apply_replacement(ctx);
        for i in 0..self.docs.len() {
            let doc = &self.docs[i];
            if !doc.dirty {
                continue;
            }
            let idle = doc.edited.elapsed();
            let may_retry = doc.retry.is_none_or(|t| Instant::now() >= t);
            let draft_due = doc
                .drafted
                .is_none_or(|t| t.elapsed() >= DRAFT_EVERY && t < doc.edited);
            let composing = self.composing && i == self.active;
            // While the user decides about this tab, saving must wait too.
            let asking = matches!(&self.dialog, Some(Dialog::Close { path }) if *path == doc.path);
            // Nor is a note complete while text that may belong to it waits.
            let waiting = self.pending.iter().any(|p| p.left.doc == doc.id);
            let hold = doc.conflict.is_some() || composing || asking || waiting;
            if !hold && idle >= AUTOSAVE_AFTER && may_retry {
                self.flush_at(i);
            } else if draft_due {
                self.keep_draft(i);
            }
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        if closing && self.installing() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.say("The new version is still being installed.");
        } else if closing && !self.pending.is_empty() {
            self.updates.restart = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.explain_pending();
        } else if closing && !self.quitting && !self.flush() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if let Some(i) = self.docs.iter().position(|d| d.dirty) {
                self.activate(i);
            }
            self.ask(Dialog::Quit);
        }
        if focused && (self.ws.is_some() || !self.docs.is_empty()) {
            ctx.request_repaint_after(CHECK_DISK_EVERY);
        }
        let title = match self.docs.get(self.active) {
            Some(doc) => format!("{} — {}", doc.name(), crate::NAME),
            None => crate::NAME.to_owned(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// Follow the input method's state, before the editor sees its events.
    ///
    /// Switching tabs leaves one frame without a focused editor, which makes
    /// the window system reset the input method. Should a commit still arrive
    /// without a composition of its own, it is set aside as [`Pending`].
    fn track_ime(&mut self, ctx: &egui::Context) {
        use egui::{Event, ImeEvent};
        let focused = self
            .doc()
            .is_some_and(|d| ctx.memory(|m| m.has_focus(d.editor_id())));
        if !focused {
            // Clicking elsewhere: egui keeps the text and ends the composition,
            // but the input method may deliver it once more.
            self.leave();
        }
        let here = self.doc().map(|d| (d.id, d.sel.start));
        ctx.input_mut(|i| {
            i.events.retain(|e| {
                match e {
                    Event::Ime(ImeEvent::Preedit { text, .. }) => {
                        if !text.is_empty() {
                            // What follows belongs to the note shown now.
                            self.left_ime = None;
                        }
                        self.composing = focused && !text.is_empty();
                    }
                    Event::Ime(ImeEvent::Commit(text)) if !text.is_empty() => {
                        self.composing = false;
                        if let Some(left) = self.left_ime.clone() {
                            let text = text.clone();
                            self.pending.push(Pending { text, left, here });
                            return false;
                        }
                    }
                    Event::Ime(ImeEvent::Commit(_)) => self.composing = false,
                    _ => {}
                }
                true
            });
        });
    }

    fn apply_replacement(&mut self, ctx: &egui::Context) {
        let mut any = false;
        for doc in &mut self.docs {
            if let Some(text) = doc.replace_text.take() {
                let end = text.chars().count();
                let sel = doc.sel.start.min(end)..doc.sel.end.min(end);
                doc.apply(ctx, Edit { text, sel });
                doc.changed();
                any = true;
            }
        }
        if any {
            self.update_hits();
        }
    }
}

impl eframe::App for NotesApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.close_window();
        if !self.flush() {
            self.keep_drafts();
        }
        if let (true, Ok(installed)) = (self.updates.restart, &self.updates.installed) {
            update::start_after_exit(installed.path.clone());
        }
    }
}
