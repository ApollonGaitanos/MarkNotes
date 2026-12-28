//! What the app remembers between runs, as readable JSON.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::layout;
use crate::store::write_private;
use crate::window::Window;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    Editor,
    #[default]
    Split,
    Preview,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Places {
    pub favorites: Vec<PathBuf>,
    pub expanded: Vec<PathBuf>,
    /// Open notes, in tab order, and the active one.
    pub tabs: Vec<PathBuf>,
    pub last: Option<PathBuf>,
    /// Notes opened lately, latest first.
    pub recent: Vec<PathBuf>,
}

const MAX_RECENT: usize = 30;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub workspace: Option<PathBuf>,
    pub theme: ThemeChoice,
    pub view: ViewMode,
    pub animations: bool,
    pub sidebar: bool,
    /// Width of the sidebar as the user left it, also while it is hidden.
    pub sidebar_width: f32,
    /// The editor's part when the preview is beside it.
    pub split: f32,
    /// The colour chosen by the user, as red, green and blue. Honey if none.
    pub accent: Option<[u8; 3]>,
    pub window: Window,
    /// The folder where new versions are looked for, if the user has set one.
    pub releases: Option<PathBuf>,
    pub check_github: bool,
    pub auto_install: bool,
    /// Keyed by workspace folder, or by nothing while none is open.
    pub places: BTreeMap<String, Places>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            workspace: None,
            theme: ThemeChoice::default(),
            view: ViewMode::default(),
            animations: true,
            sidebar: true,
            sidebar_width: layout::SIDE,
            split: layout::HALF,
            accent: None,
            window: Window::default(),
            releases: None,
            check_github: true,
            auto_install: false,
            places: BTreeMap::new(),
        }
    }
}

/// Why the settings were not stored.
#[derive(Debug)]
pub enum NotStored {
    /// There is a file that cannot be understood. It is left as it is.
    Unreadable(String),
    Failed(std::io::Error),
}

impl<E: Into<std::io::Error>> From<E> for NotStored {
    fn from(e: E) -> Self {
        Self::Failed(e.into())
    }
}

/// The settings file, also as it was written. `None` if there is none, and an
/// explanation if there is one that is of no use. Never changes the file.
fn read(path: &Path) -> Result<Option<(Settings, Value)>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let raw: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if !raw.is_object() {
        return Err("not a JSON object".to_owned());
    }
    let settings = Settings::deserialize(&raw).map_err(|e| e.to_string())?;
    Ok(Some((settings, raw)))
}

impl Settings {
    /// The defaults if there is no usable file, and then why.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let (mut settings, why) = match read(path) {
            Ok(found) => (found.map(|f| f.0).unwrap_or_default(), None),
            Err(why) => (Self::default(), Some(why)),
        };
        // An infinite number would be saved as `null`, which cannot be read.
        settings.sidebar_width = settings.sidebar_width.clamp(0.0, 10_000.0);
        settings.split = settings.split.clamp(0.0, 1.0);
        settings.window = settings.window.sane();
        (settings, why)
    }

    /// Write only what changed here since `before`. Another window of the app
    /// may have stored its own changes in the meantime, and those stay.
    pub fn save_changes(&self, before: &Self, path: &Path) -> Result<(), NotStored> {
        let mut value = serde_json::to_value(self)?;
        if let Some((_, theirs)) = read(path).map_err(NotStored::Unreadable)? {
            let mut before = before.clone();
            // A folder that is new here may be known there already.
            for key in self.places.keys() {
                before.places.entry(key.clone()).or_default();
            }
            value = merge(&serde_json::to_value(before)?, value, theirs);
        }
        Ok(write_private(path, &serde_json::to_vec_pretty(&value)?)?)
    }
}

/// `mine`, except where only the others have changed something since `before`.
/// Objects are merged key by key; anything else counts as one value. A key that
/// they do not have is one that they do not know, not one that they removed.
fn merge(before: &Value, mine: Value, theirs: Value) -> Value {
    match (mine, theirs) {
        (Value::Object(mine), Value::Object(mut theirs)) => {
            for (key, value) in mine {
                let value = match theirs.remove(&key) {
                    Some(other) => merge(&before[&key], value, other),
                    None => value,
                };
                theirs.insert(key, value);
            }
            Value::Object(theirs)
        }
        (mine, theirs) if mine == *before => theirs,
        (mine, _) => mine,
    }
}

/// `path` after `from` became `to`, if `path` was affected.
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    // Joining an empty path would add a trailing slash.
    Some(if rest.as_os_str().is_empty() {
        to.to_owned()
    } else {
        to.join(rest)
    })
}

impl Places {
    pub fn relocate(&mut self, from: &Path, to: &Path) {
        for p in self
            .favorites
            .iter_mut()
            .chain(&mut self.expanded)
            .chain(&mut self.tabs)
            .chain(&mut self.last)
            .chain(&mut self.recent)
        {
            if let Some(new) = moved(p, from, to) {
                *p = new;
            }
        }
        // The new name may have been in the list for a note that is gone.
        let mut seen = std::collections::BTreeSet::new();
        self.recent.retain(|p| seen.insert(p.clone()));
    }

    pub fn forget(&mut self, gone: &Path) {
        self.favorites.retain(|p| !p.starts_with(gone));
        self.expanded.retain(|p| !p.starts_with(gone));
        self.tabs.retain(|p| !p.starts_with(gone));
        self.last.take_if(|p| p.starts_with(gone));
        self.recent.retain(|p| !p.starts_with(gone));
    }

    /// Put a note that was just opened at the top of the recent ones.
    pub fn visit(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(MAX_RECENT);
    }

    pub fn toggle_favorite(&mut self, path: &Path) {
        if self.favorites.iter().any(|p| p == path) {
            self.favorites.retain(|p| p != path);
        } else {
            self.favorites.push(path.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_follow_moves_and_deletes() {
        let mut p = Places {
            favorites: vec!["a/x.md".into(), "ab/y.md".into(), "a".into()],
            expanded: vec!["a".into()],
            tabs: vec!["a/x.md".into(), "ab/y.md".into()],
            last: Some("a/x.md".into()),
            recent: vec!["a/x.md".into(), "z/a/x.md".into(), "ab/y.md".into()],
        };
        p.relocate(Path::new("a"), Path::new("z/a"));
        assert_eq!(
            p.favorites,
            [PathBuf::from("z/a/x.md"), "ab/y.md".into(), "z/a".into()]
        );
        assert!(!p.favorites[2].to_string_lossy().ends_with('/'));
        assert_eq!(p.last.as_deref(), Some(Path::new("z/a/x.md")));
        assert_eq!(p.recent, [PathBuf::from("z/a/x.md"), "ab/y.md".into()]);
        p.forget(Path::new("z"));
        assert_eq!(
            p,
            Places {
                favorites: vec!["ab/y.md".into()],
                tabs: vec!["ab/y.md".into()],
                recent: vec!["ab/y.md".into()],
                ..Places::default()
            }
        );
    }

    #[test]
    fn recent_notes_are_listed_once_and_limited() {
        let mut p = Places::default();
        for name in ["a", "b", "a", "c"] {
            p.visit(Path::new(name));
        }
        assert_eq!(p.recent, ["c", "a", "b"].map(PathBuf::from));
        for i in 0..100 {
            p.visit(Path::new(&i.to_string()));
        }
        assert_eq!(p.recent.len(), MAX_RECENT);
        assert_eq!(p.recent[0], Path::new("99"));
    }

    fn loaded(path: &Path) -> Settings {
        let (settings, why) = Settings::load(path);
        assert_eq!(why, None);
        settings
    }

    #[test]
    fn an_unreadable_file_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let start = Settings::default();
        let mut new = start.clone();
        new.accent = Some([1, 2, 3]);
        let cases: [&[u8]; 8] = [
            b"",
            b"{oops",
            br#"{"accent": [1, 2, 3]"#,
            b"[]",
            b"null",
            // Readable, but not by this version.
            br#"{"theme": "Sepia", "split": 0.4}"#,
            br#"{"places": {"/a": {"favorites": 7}}}"#,
            b"{\"workspace\": \"\xff\"}",
        ];
        for bytes in cases {
            std::fs::write(&path, bytes).unwrap();
            let (settings, why) = Settings::load(&path);
            assert_eq!(settings, start);
            assert!(why.is_some(), "{bytes:?}");
            let stored = new.save_changes(&start, &path);
            assert!(matches!(stored, Err(NotStored::Unreadable(_))));
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            // Nothing beside it either.
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
        // Repaired by hand: what it says stays, with the change from here.
        std::fs::write(&path, r#"{"split": 0.4}"#).unwrap();
        new.save_changes(&start, &path).unwrap();
        let both = loaded(&path);
        assert_eq!((both.split, both.accent), (0.4, Some([1, 2, 3])));
    }

    #[test]
    fn a_file_that_cannot_be_opened_is_not_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        // A folder fails for every user, unlike a file without permissions.
        let path = dir.path().join("settings.json");
        std::fs::create_dir(&path).unwrap();
        let start = Settings::default();
        assert!(Settings::load(&path).1.is_some());
        let stored = start.save_changes(&start, &path);
        assert!(matches!(stored, Err(NotStored::Unreadable(_))));
        assert!(path.is_dir());
        // None at all is the first start, also without the folder.
        let path = dir.path().join("new/settings.json");
        assert_eq!(loaded(&path), start);
        start.save_changes(&start, &path).unwrap();
        assert_eq!(loaded(&path), start);
    }

    #[test]
    fn favorites_of_a_folder_that_is_new_here_stay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let start = Settings::default();
        let mut one = start.clone();
        let places = one.places.entry("/α".into()).or_default();
        places.favorites = vec!["α.md".into()];
        one.save_changes(&start, &path).unwrap();
        let mut two = start.clone();
        two.places.entry("/α".into()).or_default().tabs = vec!["β.md".into()];
        two.save_changes(&start, &path).unwrap();
        let places = &loaded(&path).places["/α"];
        assert_eq!(places.favorites, [Path::new("α.md")]);
        assert_eq!(places.tabs, [Path::new("β.md")]);
    }

    #[test]
    fn layout_from_older_or_odd_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"sidebar": false, "view": "Preview"}"#).unwrap();
        let old = loaded(&path);
        assert!(!old.sidebar && old.view == ViewMode::Preview);
        assert_eq!((old.sidebar_width, old.split), (layout::SIDE, layout::HALF));
        // Too large for the type, which makes it infinite.
        std::fs::write(&path, r#"{"sidebar_width": 1e300, "split": -7}"#).unwrap();
        let odd = loaded(&path);
        odd.save_changes(&odd, &path).unwrap();
        assert_eq!(loaded(&path), odd);
        assert_eq!((odd.sidebar_width, odd.split), (10_000.0, 0.0));
    }

    #[test]
    fn two_windows_do_not_undo_each_others_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let start = Settings::default();
        start.save_changes(&start, &path).unwrap();
        // One picks a colour and opens a note.
        let mut one = start.clone();
        one.accent = Some([1, 2, 3]);
        one.places.entry("/α".into()).or_default().tabs = vec!["α.md".into()];
        one.save_changes(&start, &path).unwrap();
        // The other, which does not know about it, changes something else.
        let mut two = start.clone();
        two.split = 0.7;
        two.places.entry("/β".into()).or_default().tabs = vec!["β.md".into()];
        two.save_changes(&start, &path).unwrap();
        let both = loaded(&path);
        assert_eq!((both.accent, both.split), (Some([1, 2, 3]), 0.7));
        assert_eq!(both.places.len(), 2);
        // What both change goes to the last one, also back to the default.
        let mut three = both.clone();
        three.accent = None;
        three.save_changes(&both, &path).unwrap();
        assert_eq!(loaded(&path).accent, None);
        // A version that does not know a setting leaves it out.
        std::fs::write(&path, r#"{"split": 0.4, "later": {"a": 1}}"#).unwrap();
        let mut four = both.clone();
        four.sidebar = false;
        four.save_changes(&both, &path).unwrap();
        let last = loaded(&path);
        assert_eq!((last.accent, last.split), (Some([1, 2, 3]), 0.4));
        assert!(!last.sidebar);
        assert!(std::fs::read_to_string(&path).unwrap().contains("later"));
        // Removed in the meantime.
        std::fs::remove_file(&path).unwrap();
        four.save_changes(&both, &path).unwrap();
        assert_eq!(loaded(&path), four);
    }
}
